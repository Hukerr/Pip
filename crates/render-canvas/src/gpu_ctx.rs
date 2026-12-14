//! Lazy-initialized Direct3D 11 + Direct2D 1.1 + DirectWrite + DirectComposition + WIC GPU context.
//!
//! Zero idle RAM guarantee:
//! - [`GpuContext::new_lazy`] performs ZERO Win32/COM/GPU calls and touches ZERO delay-loaded DLLs.
//! - [`GpuContext::ensure_initialized`] creates all GPU/COM handles on demand.
//! - [`GpuContext::release_resources`] and [`Drop`] release every COM interface cleanly in reverse
//!   creation order so idle RAM drops back below 5 MB.

use crate::error::RenderError;
use core_types::{BgraFrame, MonitorInfo, PhysicalRect};
use std::collections::BTreeMap;
use windows::core::{HRESULT, Interface};
use windows::Win32::Foundation::{CloseHandle, E_POINTER, HANDLE, HMODULE, HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEBUG_LEVEL_NONE, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_OPTIONS,
    D2D1_FACTORY_TYPE_MULTI_THREADED,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIDevice1, IDXGIDevice3, IDXGIFactory1,
    IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_ADAPTER_FLAG_REMOTE, DXGI_ADAPTER_FLAG_SOFTWARE,
    IDXGISwapChain2, DXGI_ERROR_WAS_STILL_DRAWING, DXGI_PRESENT_DO_NOT_WAIT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};

// capture-engine uses EnumAdapters1/EnumOutputs ordinals, not MonitorInfo::id.
// Either missing ordinal means the monitor cannot nominate a render adapter.
const NO_DXGI_INDEX: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdapterSelection {
    Default,
    NoPhysicalOutput,
    Display(u32),
    DisplayFailed(u32, HRESULT),
}

#[derive(Default)]
struct AdapterScore {
    selected: u64,
    pixels: u64,
    primary: bool,
}

/// One DComp device serves the entire overlay. Favor a preselection, otherwise
/// minimize cross-adapter pixels. Never chase the cursor or the frame order.
fn preferred_adapter<'a>(
    monitors: impl Iterator<Item = &'a MonitorInfo>,
    region: PhysicalRect,
    mut physical: impl FnMut(&MonitorInfo) -> bool,
) -> Option<u32> {
    let mut scores = BTreeMap::<u32, AdapterScore>::new();
    for m in monitors {
        if m.adapter_index == NO_DXGI_INDEX
            || m.output_index == NO_DXGI_INDEX
            || m.bounds.is_empty()
            || !physical(m)
        {
            continue;
        }
        let score = scores.entry(m.adapter_index).or_default();
        if let Some(overlap) = m.bounds.intersection(region) {
            score.selected = score.selected.saturating_add(overlap.size().area());
        }
        score.pixels = score.pixels.saturating_add(m.bounds.size().area());
        score.primary |= m.is_primary;
    }
    scores
        .into_iter()
        .max_by_key(|&(index, ref s)| (s.selected, s.pixels, s.primary, std::cmp::Reverse(index)))
        .map(|(index, _)| index)
}

fn wide_name(value: &[u16]) -> String {
    let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

fn physical_adapter(flags: u32, description: &str) -> bool {
    // IDD and composition-only drivers don't always advertise SOFTWARE or REMOTE.
    let name = description.to_ascii_lowercase();
    flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32 == 0
        && !name.trim().is_empty()
        && !["virtual", "indirect", "idd", "remote", "composit", "basic render", "basic display"]
            .iter().any(|word| name.contains(word))
}

// Only probe outputs referenced by captured frames. Keep the validated mappings
// for this DXGI factory's lifetime, including negative results for virtual outputs.
struct DisplayLookup {
    factory: IDXGIFactory1,
    outputs: BTreeMap<(u32, u32), Option<String>>,
}

impl DisplayLookup {
    fn new() -> Option<Self> {
        let factory = unsafe { CreateDXGIFactory1() }.ok()?;
        Some(Self { factory, outputs: BTreeMap::new() })
    }

    fn preferred(&mut self, frames: &[(MonitorInfo, BgraFrame)], region: PhysicalRect) -> Option<u32> {
        preferred_adapter(frames.iter().map(|(m, _)| m), region, |m| self.matches(m))
    }

    fn matches(&mut self, m: &MonitorInfo) -> bool {
        let (a, o) = (m.adapter_index, m.output_index);
        let name = self.outputs.entry((a, o))
            .or_insert_with(|| Self::physical_output(&self.factory, a, o));
        // Adapter ordinals can be recycled on hotplug. Never bind a stale mapping.
        name.as_ref().is_some_and(|n| !n.is_empty() && n.eq_ignore_ascii_case(&m.device_name))
    }

    fn physical_output(factory: &IDXGIFactory1, adapter: u32, output: u32) -> Option<String> {
        let adapter = unsafe { factory.EnumAdapters1(adapter) }.ok()?;
        let desc = unsafe { adapter.GetDesc1() }.ok()?;
        if !physical_adapter(desc.Flags, &wide_name(&desc.Description)) {
            return None;
        }
        let output = unsafe { adapter.EnumOutputs(output).and_then(|o| o.GetDesc()) }.ok()?;
        output.AttachedToDesktop.as_bool().then(|| wide_name(&output.DeviceName))
    }
}

/// Active COM/GPU handle bundle created on demand by [`GpuContext::ensure_initialized`].
///
/// Field declaration order matters: Rust drops struct fields in declaration order,
/// so child objects are listed BEFORE their parent factories/devices to guarantee clean teardown.
struct GpuHandles {
    d2d1_context: ID2D1DeviceContext,
    d2d1_device: ID2D1Device,
    d2d1_factory: ID2D1Factory1,
    dcomp_device: IDCompositionDevice,
    dwrite_factory: IDWriteFactory,
    wic_factory: IWICImagingFactory,
    dxgi_device: IDXGIDevice,
    d3d11_context: ID3D11DeviceContext,
    d3d11_device: ID3D11Device,
    displays: Option<DisplayLookup>,
    selection: AdapterSelection,
    hardware_failure: Option<HRESULT>,
    com_owned: bool,
}

impl AdapterSelection {
    // A fallback is a valid warm result for the same request. Retry only for
    // another target, a changed DXGI factory, device loss or after idle teardown.
    fn serves(self, preferred: Option<u32>) -> bool {
        match self {
            Self::Display(index) | Self::DisplayFailed(index, _) => preferred == Some(index),
            Self::Default | Self::NoPhysicalOutput => preferred.is_none(),
        }
    }
}

impl GpuHandles {
    fn can_reuse(&mut self, frames: &[(MonitorInfo, BgraFrame)], region: PhysicalRect) -> bool {
        if unsafe { self.d3d11_device.GetDeviceRemovedReason() }.is_err()
            || self.displays.as_ref().is_some_and(|d| !unsafe { d.factory.IsCurrent() }.as_bool())
        {
            return false;
        }
        // A pin/image editor or offscreen caller may have warmed the default GPU.
        if self.selection == AdapterSelection::Default {
            self.displays = DisplayLookup::new();
        }
        let preferred = self.displays.as_mut().and_then(|d| d.preferred(frames, region));
        if self.selection.serves(preferred) {
            if preferred.is_none() {
                self.selection = AdapterSelection::NoPhysicalOutput;
            }
            return true;
        }
        if let (Some(index), Some(displays)) = (preferred, &self.displays) {
            // Compare locally only. Never put the LUID in diagnostics.
            let current = unsafe { self.dxgi_device.GetAdapter().and_then(|a| a.GetDesc()) };
            let target = unsafe { displays.factory.EnumAdapters1(index).and_then(|a| a.GetDesc1()) };
            if let (Ok(current), Ok(target)) = (current, target) {
                if current.AdapterLuid == target.AdapterLuid {
                    self.selection = AdapterSelection::Display(index);
                    return true;
                }
            }
        }
        false
    }
}

// A successful D3D11 device alone is insufficient: D2D and DirectComposition
// must work on it too. Each attempt owns and drops its own partial resources.
fn create_with_fallback<T>(
    preferred: Option<u32>,
    mut create: impl FnMut(Option<u32>, D3D_DRIVER_TYPE) -> Result<T, (HRESULT, RenderError)>,
) -> Result<(T, AdapterSelection, Option<HRESULT>), RenderError> {
    let selection = if let Some(index) = preferred {
        match create(Some(index), D3D_DRIVER_TYPE_UNKNOWN) {
            Ok(device) => return Ok((device, AdapterSelection::Display(index), None)),
            Err((code, _)) => {
                tracing::warn!(index, ?code, "Display adapter unavailable, trying default hardware");
                AdapterSelection::DisplayFailed(index, code)
            }
        }
    } else {
        AdapterSelection::NoPhysicalOutput
    };
    match create(None, D3D_DRIVER_TYPE_HARDWARE) {
        Ok(device) => Ok((device, selection, None)),
        Err((code, _)) => {
            tracing::warn!(?code, "Default hardware unavailable, falling back to WARP");
            let device = create(None, D3D_DRIVER_TYPE_WARP).map_err(|(_, err)| err)?;
            Ok((device, selection, Some(code)))
        }
    }
}

impl Drop for GpuHandles {
    fn drop(&mut self) {
        // Explicit COM release happens as struct fields drop; if we initialized COM on this thread,
        // wait until after the fields drop? Wait: Rust executes `Drop::drop` BEFORE dropping fields!
        // Therefore `com_owned` uninitialization is handled in `GpuContext::release_resources`
        // AFTER `self.handles = None;` so every COM interface is released strictly BEFORE CoUninitialize!
    }
}

/// Swapchain + DirectComposition visual/target bundle for a single per-monitor overlay HWND.
///
/// Field declaration order guarantees COM child handles drop strictly BEFORE parent devices
/// and BEFORE any owning `HWND` is destroyed.
pub struct MonitorSwapChain {
    pub target_bitmap: ID2D1Bitmap1,
    pub d2d_context: ID2D1DeviceContext,
    pub visual: IDCompositionVisual,
    pub target: IDCompositionTarget,
    pub swapchain: IDXGISwapChain1,
    pub latency_handle: Option<HANDLE>,
    pub width: u32,
    pub height: u32,
    pub alpha_mode_opaque: bool,
}

impl MonitorSwapChain {
    /// Check and consume the readiness signal before drawing a single frame.
    /// Do not poll again after the wait has succeeded.
    pub fn drain_frame_latency_nonblocking(&self) -> bool {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::WaitForSingleObjectEx;
        self.latency_handle.is_none_or(|h| unsafe {
            WaitForSingleObjectEx(h, 0, false) == WAIT_OBJECT_0
        })
    }

    /// Query actual settings once when producing the session report.
    pub(crate) fn presentation_info(&self) -> (&'static str, Option<u32>) {
        let Ok(desc) = (unsafe { self.swapchain.GetDesc1() }) else {
            return ("未知", None);
        };
        let effect = match desc.SwapEffect {
            DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL => "FLIP_SEQUENTIAL",
            DXGI_SWAP_EFFECT_FLIP_DISCARD => "FLIP_DISCARD",
            _ => "未知",
        };
        let limit = if desc.Flags & DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32 != 0 {
            self.swapchain.cast::<IDXGISwapChain2>()
                .and_then(|chain| unsafe { chain.GetMaximumFrameLatency() })
        } else {
            unsafe { self.swapchain.GetDevice::<IDXGIDevice1>() }
                .and_then(|device| unsafe { device.GetMaximumFrameLatency() })
        };
        (effect, limit.ok())
    }

    /// The caller must acquire the latency signal *before drawing*. A busy queue did
    /// not accept the frame, so retain the acquired slot and retry the dirty monitor.
    #[inline]
    pub fn present_nonblocking(&self) -> Result<bool, RenderError> {
        let hr = unsafe { self.swapchain.Present(0, DXGI_PRESENT_DO_NOT_WAIT) };
        if hr == DXGI_ERROR_WAS_STILL_DRAWING {
            return Ok(false);
        }
        hr.ok().map_err(|_| RenderError::DComp(format!("DXGI Present failed: {hr:?}")))?;
        Ok(true)
    }
}

impl Drop for MonitorSwapChain {
    fn drop(&mut self) {
        // Unbind the D2D target bitmap BEFORE fields drop so DXGI swapchain buffers release cleanly.
        unsafe {
            self.d2d_context.SetTarget(None);
            if let Some(h) = self.latency_handle.take() {
                if !h.is_invalid() {
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}

/// Lazy-initialized D3D11 + Direct2D 1.1 + DirectWrite + DirectComposition + WIC GPU context.
pub struct GpuContext {
    handles: Option<GpuHandles>,
    pub(crate) last_overlay_report: Option<String>,
}

impl Default for GpuContext {
    fn default() -> Self {
        Self::new_lazy()
    }
}

impl GpuContext {
    /// Create an empty lazy context. Touches ZERO GPU or COM DLLs.
    pub fn new_lazy() -> Self {
        Self { handles: None, last_overlay_report: None }
    }

    /// Last completed or cancelled overlay, retained across idle GPU teardown.
    pub fn last_overlay_diagnostics(&self) -> Option<&str> {
        self.last_overlay_report.as_deref()
    }

    /// Returns `true` if GPU/COM resources are currently live.
    pub fn is_initialized(&self) -> bool {
        self.handles.is_some()
    }

    /// Lazily create D3D11 (`BGRA_SUPPORT`), Direct2D 1.1, DirectWrite, DirectComposition, and WIC.
    pub fn ensure_initialized(&mut self) -> Result<(), RenderError> {
        self.ensure_for_overlay(&[], PhysicalRect::default())
    }

    /// Only the session boundary can change adapters, before factories are cloned
    /// and before any HWND or swapchain is created. Empty targets pin a live device.
    pub(crate) fn ensure_for_overlay(
        &mut self,
        frames: &[(MonitorInfo, BgraFrame)],
        region: PhysicalRect,
    ) -> Result<(), RenderError> {
        if let Some(h) = self.handles.as_mut() {
            if frames.is_empty() || h.can_reuse(frames, region) {
                return Ok(());
            }
            self.release_resources();
        }

        // 1. Initialize COM on this thread if not already initialized.
        let com_hr = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
        };
        let com_owned = if com_hr.is_ok() {
            true
        } else if com_hr == RPC_E_CHANGED_MODE {
            // Already initialized in MTA mode on this thread (e.g. test worker); safe to proceed.
            false
        } else {
            return Err(RenderError::Wic(format!(
                "CoInitializeEx failed: {com_hr:?}"
            )));
        };

        let init_result = Self::create_handles(com_owned, frames, region);
        match init_result {
            Ok(h) => {
                self.handles = Some(h);
                Ok(())
            }
            Err(err) => {
                if com_owned {
                    unsafe {
                        CoUninitialize();
                    }
                }
                Err(err)
            }
        }
    }

    fn create_handles(
        com_owned: bool,
        frames: &[(MonitorInfo, BgraFrame)],
        region: PhysicalRect,
    ) -> Result<GpuHandles, RenderError> {
        let mut displays = if frames.is_empty() { None } else { DisplayLookup::new() };
        let preferred = displays.as_mut().and_then(|d| d.preferred(frames, region));
        let (mut handles, selection, hardware_failure) = create_with_fallback(preferred, |index, driver| {
            let adapter = match (index, &displays) {
                (Some(i), Some(d)) => Some(unsafe { d.factory.EnumAdapters1(i) }
                    .and_then(|a| a.cast::<IDXGIAdapter>())
                    .map_err(|e| (e.code(), RenderError::D3D11(format!("EnumAdapters1 failed: {e}"))))?),
                _ => None,
            };
            Self::try_create_handles(com_owned, adapter.as_ref(), driver)
        })?;
        handles.displays = displays;
        if !frames.is_empty() {
            handles.selection = selection;
        }
        handles.hardware_failure = hardware_failure;
        Ok(handles)
    }

    fn try_create_handles(
        com_owned: bool,
        adapter: Option<&IDXGIAdapter>,
        driver: D3D_DRIVER_TYPE,
    ) -> Result<GpuHandles, (HRESULT, RenderError)> {
        // 2. An explicit adapter requires UNKNOWN. HARDWARE and WARP require null.
        let feature_levels: [D3D_FEATURE_LEVEL; 4] = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut d3d11_device: Option<ID3D11Device> = None;
        let mut d3d11_context: Option<ID3D11DeviceContext> = None;
        let mut chosen_level = D3D_FEATURE_LEVEL_11_0;

        unsafe {
            D3D11CreateDevice(
                adapter,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d11_device),
                Some(&mut chosen_level),
                Some(&mut d3d11_context),
            )
        }
        .map_err(|e| (e.code(), RenderError::D3D11(format!("D3D11CreateDevice failed: {e}"))))?;

        let d3d11_device = d3d11_device.ok_or_else(|| {
            (E_POINTER, RenderError::D3D11("D3D11CreateDevice returned null device".into()))
        })?;
        let d3d11_context = d3d11_context.ok_or_else(|| {
            (E_POINTER, RenderError::D3D11("D3D11CreateDevice returned null context".into()))
        })?;

        let dxgi_device: IDXGIDevice = d3d11_device
            .cast()
            .map_err(|e| (e.code(), RenderError::D3D11(format!("QueryInterface IDXGIDevice failed: {e}"))))?;

        // 3. Direct2D 1.1 Factory + Device + DeviceContext
        let factory_opts = D2D1_FACTORY_OPTIONS {
            debugLevel: D2D1_DEBUG_LEVEL_NONE,
        };
        let d2d1_factory: ID2D1Factory1 = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, Some(&factory_opts))
        }
        .map_err(|e| (e.code(), RenderError::D2D1(format!("D2D1CreateFactory failed: {e}"))))?;

        let d2d1_device = unsafe { d2d1_factory.CreateDevice(&dxgi_device) }
            .map_err(|e| (e.code(), RenderError::D2D1(format!("ID2D1Factory1::CreateDevice failed: {e}"))))?;

        let d2d1_context = unsafe { d2d1_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
            .map_err(|e| {
                (e.code(), RenderError::D2D1(format!("ID2D1Device::CreateDeviceContext failed: {e}")))
            })?;

        // 4. DirectWrite Factory
        let dwrite_factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|e| (e.code(), RenderError::DWrite(format!("DWriteCreateFactory failed: {e}"))))?;

        // 5. DirectComposition Device
        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device) }
            .map_err(|e| (e.code(), RenderError::DComp(format!("DCompositionCreateDevice failed: {e}"))))?;

        // 6. WIC Imaging Factory
        let wic_factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| (e.code(), RenderError::Wic(format!("CoCreateInstance(WIC) failed: {e}"))))?;

        tracing::debug!(
            feature_level = ?chosen_level,
            "GpuContext initialized (D3D11 + D2D1.1 + DWrite + DComp + WIC)"
        );

        Ok(GpuHandles {
            d2d1_context,
            d2d1_device,
            d2d1_factory,
            dcomp_device,
            dwrite_factory,
            wic_factory,
            dxgi_device,
            d3d11_context,
            d3d11_device,
            displays: None,
            selection: AdapterSelection::Default,
            hardware_failure: None,
            com_owned,
        })
    }

    /// Release every COM/GPU handle cleanly and uninitialize COM if owned by this context.
    pub fn release_resources(&mut self) {
        if let Some(handles) = self.handles.take() {
            let com_owned = handles.com_owned;
            unsafe {
                handles.d3d11_context.ClearState();
                handles.d3d11_context.Flush();
                if let Ok(dxgi3) = handles.dxgi_device.cast::<IDXGIDevice3>() {
                    dxgi3.Trim();
                }
            }
            // Drop all COM handles BEFORE calling CoUninitialize!
            drop(handles);
            if com_owned {
                unsafe {
                    CoUninitialize();
                }
            }
            tracing::debug!("GpuContext resources released");
        }
    }

    pub fn d3d11_device(&self) -> Option<&ID3D11Device> {
        self.handles.as_ref().map(|h| &h.d3d11_device)
    }

    pub fn d3d11_context(&self) -> Option<&ID3D11DeviceContext> {
        self.handles.as_ref().map(|h| &h.d3d11_context)
    }

    pub fn dxgi_device(&self) -> Option<&IDXGIDevice> {
        self.handles.as_ref().map(|h| &h.dxgi_device)
    }

    /// Actual D3D11 adapter, selection path and hardware failure if WARP was needed.
    pub(crate) fn renderer_info(&self) -> (String, AdapterSelection, Option<HRESULT>) {
        let Some(h) = self.handles.as_ref() else {
            return (String::new(), AdapterSelection::Default, None);
        };
        let name = unsafe { h.dxgi_device.GetAdapter().and_then(|adapter| adapter.GetDesc()) }
            .map(|desc| wide_name(&desc.Description))
            .unwrap_or_else(|_| "未知".to_string());
        (name, h.selection, h.hardware_failure)
    }

    pub fn d2d1_factory(&self) -> Option<&ID2D1Factory1> {
        self.handles.as_ref().map(|h| &h.d2d1_factory)
    }

    pub fn d2d1_device(&self) -> Option<&ID2D1Device> {
        self.handles.as_ref().map(|h| &h.d2d1_device)
    }

    pub fn d2d1_context(&self) -> Option<&ID2D1DeviceContext> {
        self.handles.as_ref().map(|h| &h.d2d1_context)
    }

    pub fn dwrite_factory(&self) -> Option<&IDWriteFactory> {
        self.handles.as_ref().map(|h| &h.dwrite_factory)
    }

    pub fn dcomp_device(&self) -> Option<&IDCompositionDevice> {
        self.handles.as_ref().map(|h| &h.dcomp_device)
    }

    pub fn wic_factory(&self) -> Option<&IWICImagingFactory> {
        self.handles.as_ref().map(|h| &h.wic_factory)
    }

    /// Issue ONE single batched `IDCompositionDevice::Commit()` across all attached monitor visuals.
    pub fn commit_dcomp(&self) -> Result<(), RenderError> {
        if let Some(h) = self.handles.as_ref() {
            unsafe {
                h.dcomp_device
                    .Commit()
                    .map_err(|e| RenderError::DComp(format!("DComp Commit failed: {e}")))?;
            }
        }
        Ok(())
    }

    /// Create a DirectComposition swapchain for an overlay HWND and commit immediately.
    pub fn create_monitor_swapchain(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
        dpi_x: f32,
        dpi_y: f32,
    ) -> Result<MonitorSwapChain, RenderError> {
        let sc = self.create_monitor_swapchain_deferred(hwnd, width, height, dpi_x, dpi_y)?;
        self.commit_dcomp()?;
        Ok(sc)
    }

    // Non-waitable chains share the device queue. A single slot for the whole
    // desktop would make simultaneous updates compete for the same slot.
    pub(crate) fn configure_fallback_latency(&self, outputs: usize) {
        let Some(h) = self.handles.as_ref().filter(|_| outputs > 0) else { return };
        let limit = outputs.min(16) as u32; // DXGI accepts 1..=16.
        if let Err(err) = h.dxgi_device.cast::<IDXGIDevice1>()
            .and_then(|device| unsafe { device.SetMaximumFrameLatency(limit) })
        {
            tracing::warn!(?err, "Cannot set device frame latency");
        }
    }

    /// Same as [`Self::create_monitor_swapchain`], but defers `IDCompositionDevice::Commit()` so
    /// multi-monitor startup can render Frame 0 across ALL monitors and issue ONE batched
    /// `DComp::Commit()` strictly BEFORE showing overlay windows (zero blank flash, zero N× DWM IPC).
    pub fn create_monitor_swapchain_deferred(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
        dpi_x: f32,
        dpi_y: f32,
    ) -> Result<MonitorSwapChain, RenderError> {
        self.ensure_initialized()?;
        let h = self.handles.as_ref().unwrap();
        let w = width.max(1);
        let h_px = height.max(1);

        let adapter = unsafe { h.dxgi_device.GetAdapter() }
            .map_err(|e| RenderError::D3D11(format!("IDXGIDevice::GetAdapter failed: {e}")))?;
        let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent() }
            .map_err(|e| RenderError::D3D11(format!("IDXGIAdapter::GetParent(IDXGIFactory2) failed: {e}")))?;

        // Prefer an opaque flip chain. Actual presentation mode is decided by DWM.
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h_px,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        };

        // Some composition drivers only accept FLIP_SEQUENTIAL. Try its waitable
        // variants before giving up per-chain pacing, including for alpha visuals.
        let mut selected = None;
        let mut last_error = None;
        'chain: for flags in [desc.Flags, 0] {
            for (effect, alpha) in [
                (DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_ALPHA_MODE_IGNORE),
                (DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_ALPHA_MODE_IGNORE),
                (DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_ALPHA_MODE_PREMULTIPLIED),
            ] {
                let candidate = DXGI_SWAP_CHAIN_DESC1 {
                    Flags: flags,
                    SwapEffect: effect,
                    AlphaMode: alpha,
                    ..desc
                };
                match unsafe {
                    dxgi_factory.CreateSwapChainForComposition(&h.d3d11_device, &candidate, None)
                } {
                    Ok(sc) => {
                        selected = Some((sc, candidate));
                        break 'chain;
                    }
                    Err(err) => last_error = Some(err),
                }
            }
        }
        let (swapchain, actual) = selected.ok_or_else(|| {
            RenderError::DComp(format!("CreateSwapChainForComposition failed: {last_error:?}"))
        })?;
        let alpha_mode_opaque = actual.AlphaMode == DXGI_ALPHA_MODE_IGNORE;
        let back_buffer: IDXGISurface = unsafe { swapchain.GetBuffer(0) }
            .map_err(|e| RenderError::D2D1(format!("SwapChain::GetBuffer(0) failed: {e}")))?;

        let d2d_context = unsafe { h.d2d1_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
            .map_err(|e| RenderError::D2D1(format!("CreateDeviceContext failed: {e}")))?;

        let primary_alpha = if alpha_mode_opaque {
            D2D1_ALPHA_MODE_IGNORE
        } else {
            D2D1_ALPHA_MODE_PREMULTIPLIED
        };
        let bmp_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: primary_alpha,
            },
            dpiX: dpi_x.max(96.0),
            dpiY: dpi_y.max(96.0),
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };

        let target_bitmap = match unsafe {
            d2d_context.CreateBitmapFromDxgiSurface(&back_buffer, Some(&bmp_props))
        } {
            Ok(bmp) => bmp,
            Err(_) if alpha_mode_opaque => {
                let fallback_props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    ..bmp_props
                };
                unsafe {
                    d2d_context.CreateBitmapFromDxgiSurface(&back_buffer, Some(&fallback_props))
                }
                .map_err(|e| {
                    RenderError::D2D1(format!("CreateBitmapFromDxgiSurface failed: {e}"))
                })?
            }
            Err(e) => {
                return Err(RenderError::D2D1(format!(
                    "CreateBitmapFromDxgiSurface failed: {e}"
                )));
            }
        };

        unsafe {
            d2d_context.SetTarget(&target_bitmap);
            // Draw in exact physical pixels so mixed-DPI monitors align 1:1 with captured BgraFrame.
            d2d_context.SetDpi(96.0, 96.0);
        }

        let target = unsafe { h.dcomp_device.CreateTargetForHwnd(hwnd, true) }
            .map_err(|e| RenderError::DComp(format!("CreateTargetForHwnd failed: {e}")))?;
        let visual = unsafe { h.dcomp_device.CreateVisual() }
            .map_err(|e| RenderError::DComp(format!("CreateVisual failed: {e}")))?;
        unsafe {
            visual
                .SetContent(&swapchain)
                .map_err(|e| RenderError::DComp(format!("SetContent failed: {e}")))?;
            target
                .SetRoot(&visual)
                .map_err(|e| RenderError::DComp(format!("SetRoot failed: {e}")))?;
        }

        // Acquire the owned handle only after all fallible setup, so early returns
        // cannot leak it. Non-waitable chains use the device-wide DXGI 1.1 limit.
        let latency_handle = if actual.Flags != 0 {
            swapchain.cast::<IDXGISwapChain2>().ok().and_then(|sc| unsafe {
                if let Err(err) = sc.SetMaximumFrameLatency(1) {
                    tracing::warn!(?err, "Cannot set swapchain frame latency");
                }
                let handle = sc.GetFrameLatencyWaitableObject();
                (!handle.is_invalid()).then_some(handle)
            })
        } else {
            None
        };

        Ok(MonitorSwapChain {
            d2d_context,
            target_bitmap,
            swapchain,
            visual,
            target,
            latency_handle,
            width: w,
            height: h_px,
            alpha_mode_opaque,
        })
    }
}

impl Drop for GpuContext {
    fn drop(&mut self) {
        self.release_resources();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};

    fn monitor(adapter: u32, output: u32, bounds: PhysicalRect) -> MonitorInfo {
        MonitorInfo {
            id: 42, // Not a DXGI ordinal.
            device_name: String::new(),
            adapter_index: adapter,
            output_index: output,
            bounds,
            work_area: bounds,
            dpi_x: 96,
            dpi_y: 96,
            is_primary: false,
            is_hdr: false,
            refresh_hz: 60,
        }
    }

    #[test]
    fn rank_captured_area_per_adapter_unless_a_region_targets_another_gpu() {
        let mut screens = [
            monitor(1, 0, PhysicalRect::new(-1600, 0, 1600, 900)),
            monitor(0, 2, PhysicalRect::new(0, 0, 1920, 1080)),
            monitor(1, 1, PhysicalRect::new(1920, 0, 1600, 900)),
        ];
        screens[1].is_primary = true;
        let all = PhysicalRect::default();
        assert_eq!(preferred_adapter(screens.iter(), all, |_| true), Some(1));
        assert_eq!(preferred_adapter(screens.iter().rev(), all, |_| true), Some(1));
        let across = PhysicalRect::new(-100, 10, 500, 100);
        assert_eq!(preferred_adapter(screens.iter(), across, |_| true), Some(0));
        assert_eq!(preferred_adapter(screens[1..2].iter(), all, |_| true), Some(0));
    }

    #[test]
    fn ties_favor_primary_then_lower_ordinal_independent_of_order() {
        let mut screens = [
            monitor(3, 0, PhysicalRect::new(-800, 0, 800, 600)),
            monitor(1, 0, PhysicalRect::new(0, 0, 800, 600)),
        ];
        let all = PhysicalRect::default();
        assert_eq!(preferred_adapter(screens.iter(), all, |_| true), Some(1));
        assert_eq!(preferred_adapter(screens.iter().rev(), all, |_| true), Some(1));
        screens[0].is_primary = true;
        assert_eq!(preferred_adapter(screens.iter(), all, |_| true), Some(3));
    }

    #[test]
    fn missing_ordinals_are_never_probed_and_unverified_outputs_cannot_win() {
        let large = PhysicalRect::new(0, 0, 3840, 2160);
        let screens = [
            monitor(NO_DXGI_INDEX, 1, large),
            monitor(1, NO_DXGI_INDEX, large),
            monitor(0, 0, PhysicalRect::default()),
            monitor(3, 1, large),
            monitor(2, 0, PhysicalRect::new(-800, 0, 800, 600)),
        ];
        let valid = |m: &MonitorInfo| {
            assert!(matches!(m.adapter_index, 2 | 3));
            m.adapter_index == 2
        };
        assert_eq!(preferred_adapter(screens.iter(), large, valid), Some(2));
        assert_eq!(preferred_adapter(screens[..4].iter(), large, valid), None);
    }

    #[test]
    fn screen_out_software_remote_and_unflagged_virtual_adapters() {
        assert!(physical_adapter(0, "Intel(R) Graphics"));
        assert!(physical_adapter(0, "NVIDIA GeForce"));
        assert!(!physical_adapter(DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, "GPU"));
        assert!(!physical_adapter(DXGI_ADAPTER_FLAG_REMOTE.0 as u32, "GPU"));
        for name in ["OrayIddDriver Device", "Virtual Display Adapter", "Composition Adapter",
                     "Microsoft Basic Render Driver", "Indirect Display", ""] {
            assert!(!physical_adapter(0, name), "{name}");
        }
    }

    #[test]
    fn preferred_then_default_then_warp_stop_at_first_working_device() {
        let attempts = [
            (Some(2), D3D_DRIVER_TYPE_UNKNOWN),
            (None, D3D_DRIVER_TYPE_HARDWARE),
            (None, D3D_DRIVER_TYPE_WARP),
        ];
        for success in 0..attempts.len() {
            let mut calls = Vec::new();
            let (_, selection, hardware_failure) = create_with_fallback(Some(2), |index, driver| {
                calls.push((index, driver));
                if calls.len() == success + 1 {
                    Ok(())
                } else if index.is_some() {
                    Err((E_INVALIDARG, RenderError::DComp("composition rejected".into())))
                } else {
                    Err((E_FAIL, RenderError::D3D11("hardware failed".into())))
                }
            }).unwrap();
            assert_eq!(calls, attempts[..=success]);
            assert_eq!(selection, if success == 0 {
                AdapterSelection::Display(2)
            } else {
                AdapterSelection::DisplayFailed(2, E_INVALIDARG)
            });
            assert_eq!(hardware_failure, (success == 2).then_some(E_FAIL));
            assert!(selection.serves(Some(2)));
            assert!(!selection.serves(Some(1)));
        }
    }

    #[test]
    fn no_preference_uses_default_hardware_and_propagates_final_failure() {
        let (_, selection, failure) = create_with_fallback(None, |index, driver| {
            assert_eq!((index, driver), (None, D3D_DRIVER_TYPE_HARDWARE));
            Ok(())
        }).unwrap();
        assert!(selection.serves(None));
        assert!(!selection.serves(Some(0)));
        assert_eq!(failure, None);

        let mut calls = Vec::new();
        let err = create_with_fallback::<()>(None, |index, driver| {
            calls.push((index, driver));
            Err((E_FAIL, RenderError::D3D11(format!("{driver:?}"))))
        }).unwrap_err();
        assert_eq!(calls, [(None, D3D_DRIVER_TYPE_HARDWARE), (None, D3D_DRIVER_TYPE_WARP)]);
        assert!(matches!(err, RenderError::D3D11(msg) if msg == format!("{D3D_DRIVER_TYPE_WARP:?}")));
    }
}
