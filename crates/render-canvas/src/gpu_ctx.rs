//! Lazy-initialized Direct3D 11 + Direct2D 1.1 + DirectWrite + DirectComposition + WIC GPU context.
//!
//! Zero idle RAM guarantee:
//! - [`GpuContext::new_lazy`] performs ZERO Win32/COM/GPU calls and touches ZERO delay-loaded DLLs.
//! - [`GpuContext::ensure_initialized`] creates all GPU/COM handles on demand.
//! - [`GpuContext::release_resources`] and [`Drop`] release every COM interface cleanly in reverse
//!   creation order so idle RAM drops back below 5 MB.

use crate::error::RenderError;
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, HWND, RPC_E_CHANGED_MODE, WAIT_OBJECT_0};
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
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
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
    IDXGIDevice, IDXGIDevice3, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, IDXGISwapChain2,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};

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
    com_owned: bool,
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
    /// `true` when created with `DXGI_ALPHA_MODE_IGNORE` (unlocks Windows DWM DirectFlip /
    /// Hardware Independent Flip, eliminating 1–2 VBlank alpha-blend compositor latency).
    pub alpha_mode_opaque: bool,
}

impl MonitorSwapChain {
    /// Non-blocking drain of the DXGI waitable latency handle (`timeout = 0 ms`).
    /// Never stalls the UI thread or delays cursor sampling.
    #[inline]
    pub fn drain_frame_latency_nonblocking(&self) -> bool {
        if let Some(h) = self.latency_handle {
            if !h.is_invalid() {
                return unsafe { WaitForSingleObjectEx(h, 0, false) } == WAIT_OBJECT_0;
            }
        }
        true
    }

    /// Non-blocking flip-model Present (`SyncInterval = 0`) so multi-monitor overlays NEVER
    /// serialize `N × 16.67 ms` VBlank stalls on the UI thread! DWM DirectComposition still
    /// composites each monitor strictly at its native refresh rate without tearing.
    #[inline]
    pub fn present_nonblocking(&self) {
        let _ = self.drain_frame_latency_nonblocking();
        unsafe {
            let _ = self.swapchain.Present(0, DXGI_PRESENT(0));
        }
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
}

impl Default for GpuContext {
    fn default() -> Self {
        Self::new_lazy()
    }
}

impl GpuContext {
    /// Create an empty lazy context. Touches ZERO GPU or COM DLLs.
    pub fn new_lazy() -> Self {
        Self { handles: None }
    }

    /// Returns `true` if GPU/COM resources are currently live.
    pub fn is_initialized(&self) -> bool {
        self.handles.is_some()
    }

    /// Lazily create D3D11 (`BGRA_SUPPORT`), Direct2D 1.1, DirectWrite, DirectComposition, and WIC.
    pub fn ensure_initialized(&mut self) -> Result<(), RenderError> {
        if self.handles.is_some() {
            return Ok(());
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

        let init_result = Self::create_handles(com_owned);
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

    fn create_handles(com_owned: bool) -> Result<GpuHandles, RenderError> {
        // 2. Create D3D11 device with BGRA support (Hardware primary, WARP fallback).
        let feature_levels: [D3D_FEATURE_LEVEL; 4] = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut d3d11_device: Option<ID3D11Device> = None;
        let mut d3d11_context: Option<ID3D11DeviceContext> = None;
        let mut chosen_level = D3D_FEATURE_LEVEL_11_0;

        let mut hr = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d11_device),
                Some(&mut chosen_level),
                Some(&mut d3d11_context),
            )
        };
        if hr.is_err() {
            hr = unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d11_device),
                    Some(&mut chosen_level),
                    Some(&mut d3d11_context),
                )
            };
        }
        hr.map_err(|e| RenderError::D3D11(format!("D3D11CreateDevice failed: {e}")))?;

        let d3d11_device = d3d11_device
            .ok_or_else(|| RenderError::D3D11("D3D11CreateDevice returned null device".into()))?;
        let d3d11_context = d3d11_context
            .ok_or_else(|| RenderError::D3D11("D3D11CreateDevice returned null context".into()))?;

        let dxgi_device: IDXGIDevice = d3d11_device
            .cast()
            .map_err(|e| RenderError::D3D11(format!("QueryInterface IDXGIDevice failed: {e}")))?;

        // 3. Direct2D 1.1 Factory + Device + DeviceContext
        let factory_opts = D2D1_FACTORY_OPTIONS {
            debugLevel: D2D1_DEBUG_LEVEL_NONE,
        };
        let d2d1_factory: ID2D1Factory1 = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, Some(&factory_opts))
        }
        .map_err(|e| RenderError::D2D1(format!("D2D1CreateFactory failed: {e}")))?;

        let d2d1_device = unsafe { d2d1_factory.CreateDevice(&dxgi_device) }
            .map_err(|e| RenderError::D2D1(format!("ID2D1Factory1::CreateDevice failed: {e}")))?;

        let d2d1_context = unsafe { d2d1_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
            .map_err(|e| {
                RenderError::D2D1(format!("ID2D1Device::CreateDeviceContext failed: {e}"))
            })?;

        // 4. DirectWrite Factory
        let dwrite_factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|e| RenderError::DWrite(format!("DWriteCreateFactory failed: {e}")))?;

        // 5. DirectComposition Device
        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device) }
            .map_err(|e| RenderError::DComp(format!("DCompositionCreateDevice failed: {e}")))?;

        // 6. WIC Imaging Factory
        let wic_factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| RenderError::Wic(format!("CoCreateInstance(WIC) failed: {e}")))?;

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

    /// Create a compact per-monitor DirectComposition + DXGI `FLIP_DISCARD` (`DXGI_ALPHA_MODE_IGNORE`
    /// for DWM DirectFlip / Hardware Independent Flip!) swapchain + D2D1.1 context bound to `hwnd`
    /// (`WS_EX_NOREDIRECTIONBITMAP`) and commit immediately.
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

        // Opaque full-screen capture overlay: DXGI_ALPHA_MODE_IGNORE + FLIP_DISCARD unlocks Windows
        // DWM Hardware Independent Flip / DirectFlip (eliminates 1-2 VBlank DWM alpha-blend lag!).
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

        let (swapchain, waitable_enabled, alpha_mode_opaque) = match unsafe {
            dxgi_factory.CreateSwapChainForComposition(&h.d3d11_device, &desc, None)
        } {
            Ok(sc) => (sc, true, true),
            Err(_) => {
                // Fallback 1: FLIP_DISCARD + IGNORE without waitable flag (older drivers/WARP)
                let no_wait_desc = DXGI_SWAP_CHAIN_DESC1 { Flags: 0, ..desc };
                match unsafe {
                    dxgi_factory.CreateSwapChainForComposition(&h.d3d11_device, &no_wait_desc, None)
                } {
                    Ok(sc) => (sc, false, true),
                    Err(_) => {
                        // Fallback 2: FLIP_SEQUENTIAL + PREMULTIPLIED
                        let fallback_desc = DXGI_SWAP_CHAIN_DESC1 {
                            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                            Flags: 0,
                            ..desc
                        };
                        let sc = unsafe {
                            dxgi_factory.CreateSwapChainForComposition(
                                &h.d3d11_device,
                                &fallback_desc,
                                None,
                            )
                        }
                        .map_err(|e| {
                            RenderError::DComp(format!("CreateSwapChainForComposition failed: {e}"))
                        })?;
                        (sc, false, false)
                    }
                }
            }
        };

        let latency_handle = if waitable_enabled {
            if let Ok(sc2) = swapchain.cast::<IDXGISwapChain2>() {
                unsafe {
                    let _ = sc2.SetMaximumFrameLatency(1);
                    let handle = sc2.GetFrameLatencyWaitableObject();
                    if handle.is_invalid() {
                        None
                    } else {
                        Some(handle)
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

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
