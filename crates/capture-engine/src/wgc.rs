//! Windows.Graphics.Capture (WGC) single-frame capture for windows (including occluded windows)
//! and monitors (middle fallback tier between DXGI Desktop Duplication and GDI `BitBlt`).
//!
//! Uses `Direct3D11CaptureFramePool::CreateFreeThreaded` so no UI `DispatcherQueue` message
//! pump is required on the calling thread, and releases all COM/WinRT/D3D11 resources
//! immediately before returning (zero idle footprint).

use crate::gdi::{copy_bgra_opaque_into, get_window_dwm_bounds, get_window_raw_rect};
use crate::monitor::{find_hmonitor_for_monitor, DpiAwarenessGuard};
use crate::CaptureError;
use core_types::{BgraFrame, MonitorInfo, PhysicalPoint, PhysicalRect};
use std::ffi::c_void;
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::{
    CoIncrementMTAUsage, CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow};
use windows::core::{IInspectable, Interface, Ref};

const WGC_WINDOW_FRAME_TIMEOUT: Duration = Duration::from_millis(450);
const WGC_MONITOR_FALLBACK_TIMEOUT: Duration = Duration::from_millis(45);

/// Pin the process-global WinRT Multithreaded Apartment (MTA) lazily on first WGC usage so
/// transient worker threads calling `CoUninitialize()` NEVER drop the process MTA refcount
/// to zero while `Windows.Graphics.Capture`'s background DWM threadpool is still tearing down
/// `Direct3D11CaptureFramePool` / `GraphicsCaptureSession` COM objects (prevents `0xc0000005`
/// access violation after parallel WGC captures!). Zero overhead when WGC is never invoked.
fn ensure_process_mta_pinned() {
    static MTA_PINNED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let _ = MTA_PINNED.get_or_init(|| unsafe { CoIncrementMTAUsage().is_ok() });
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_mta() -> Self {
        ensure_process_mta_pinned();
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // S_OK or S_FALSE means we incremented COM init count; RPC_E_CHANGED_MODE means
        // the calling thread is already STA (still valid for free-threaded WGC!).
        let should_uninit = hr.is_ok();
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            tracing::debug!(?hr, "CoInitializeEx returned unexpected HRESULT");
        }
        Self { should_uninit }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Returns `true` if Windows.Graphics.Capture is supported on the running OS.
pub fn is_wgc_supported() -> bool {
    let _com = ComGuard::init_mta();
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

pub(crate) fn create_winrt_device_from_d3d11(
    device: &ID3D11Device,
) -> Result<IDirect3DDevice, CaptureError> {
    let _com = ComGuard::init_mta();
    let dxgi_device: IDXGIDevice = device
        .cast()
        .map_err(|e| CaptureError::Wgc(format!("QI IDXGIDevice failed: {e}")))?;

    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
        .map_err(|e| CaptureError::Wgc(format!("CreateDirect3D11DeviceFromDXGIDevice: {e}")))?;
    inspectable
        .cast()
        .map_err(|e| CaptureError::Wgc(format!("cast IDirect3DDevice failed: {e}")))
}

fn create_d3d11_and_winrt_device()
-> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), CaptureError> {
    let feature_levels = [D3D_FEATURE_LEVEL_11_0];
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;

    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(|e| CaptureError::Wgc(format!("D3D11CreateDevice failed: {e}")))?;

    let device = device.ok_or_else(|| CaptureError::Wgc("null ID3D11Device".into()))?;
    let context = context.ok_or_else(|| CaptureError::Wgc("null ID3D11DeviceContext".into()))?;
    let winrt_device = create_winrt_device_from_d3d11(&device)?;

    Ok((device, context, winrt_device))
}

fn readback_d3d11_texture_bgra(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    src_tex: &ID3D11Texture2D,
) -> Result<(u32, u32, Vec<u8>), CaptureError> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe {
        src_tex.GetDesc(&mut desc);
    }
    if desc.Width == 0 || desc.Height == 0 {
        return Err(CaptureError::Wgc("WGC frame texture has zero dimensions".into()));
    }

    let mut staging_desc = desc;
    staging_desc.Usage = D3D11_USAGE_STAGING;
    staging_desc.BindFlags = 0;
    staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    staging_desc.MiscFlags = 0;
    staging_desc.MipLevels = 1;
    staging_desc.ArraySize = 1;
    staging_desc.SampleDesc.Count = 1;
    staging_desc.SampleDesc.Quality = 0;

    let mut staging_opt: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging_opt)) }
        .map_err(|e| CaptureError::Wgc(format!("CreateTexture2D(staging) failed: {e}")))?;
    let staging = staging_opt.ok_or_else(|| CaptureError::Wgc("null staging texture".into()))?;

    unsafe {
        context.CopyResource(&staging, src_tex);
    }

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
        .map_err(|e| CaptureError::Wgc(format!("Map(staging) failed: {e}")))?;

    let w = desc.Width;
    let h = desc.Height;
    let row_bytes = (w as usize) * 4;
    let total_bytes = row_bytes * (h as usize);
    let src_pitch = mapped.RowPitch as usize;
    let mut out = if !mapped.pData.is_null() && src_pitch >= row_bytes {
        let mut buf: Vec<u8> = Vec::with_capacity(total_bytes);
        let spare = &mut buf.spare_capacity_mut()[..total_bytes];
        let src_base = mapped.pData as *const u8;
        for row in 0..h as usize {
            let src_slice = unsafe {
                std::slice::from_raw_parts(src_base.add(row * src_pitch), row_bytes)
            };
            copy_bgra_opaque_into(
                src_slice,
                &mut spare[row * row_bytes..(row + 1) * row_bytes],
            );
        }
        // SAFETY: Every row in `0..h` has been initialized by `copy_bgra_opaque_into`.
        unsafe {
            buf.set_len(total_bytes);
        }
        buf
    } else {
        vec![0u8; total_bytes]
    };

    unsafe {
        context.Unmap(&staging, 0);
    }

    if mapped.pData.is_null() || src_pitch < row_bytes {
        crate::gdi::force_opaque_alpha(&mut out);
    }
    Ok((w, h, out))
}

fn capture_item_single_frame_with_device(
    item: &GraphicsCaptureItem,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    winrt_device: &IDirect3DDevice,
    include_cursor: bool,
    timeout: Duration,
) -> Result<(u32, u32, Vec<u8>), CaptureError> {
    let size = item
        .Size()
        .map_err(|e| CaptureError::Wgc(format!("GraphicsCaptureItem::Size failed: {e}")))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(CaptureError::Wgc(format!(
            "GraphicsCaptureItem has invalid size {}x{}",
            size.Width, size.Height
        )));
    }

    let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|e| CaptureError::Wgc(format!("CreateFreeThreaded failed: {e}")))?;

    let session = frame_pool
        .CreateCaptureSession(item)
        .map_err(|e| CaptureError::Wgc(format!("CreateCaptureSession failed: {e}")))?;

    // Best-effort configuration (newer Win10 2004 / Win11 APIs).
    let _ = session.SetIsCursorCaptureEnabled(include_cursor);
    let _ = session.SetIsBorderRequired(false);

    let (tx, rx) = crossbeam_channel::bounded::<()>(1);
    let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
        move |_sender: Ref<Direct3D11CaptureFramePool>, _args: Ref<IInspectable>| {
            let _ = tx.try_send(());
            Ok(())
        },
    );

    let token = frame_pool
        .FrameArrived(&handler)
        .map_err(|e| CaptureError::Wgc(format!("FrameArrived subscribe failed: {e}")))?;

    let start_res = session.StartCapture();
    if let Err(e) = start_res {
        let _ = frame_pool.RemoveFrameArrived(token);
        let _ = session.Close();
        let _ = frame_pool.Close();
        return Err(CaptureError::Wgc(format!("StartCapture failed: {e}")));
    }

    let wait_res = rx.recv_timeout(timeout);

    let capture_res = match wait_res {
        Ok(()) => {
            let frame = frame_pool
                .TryGetNextFrame()
                .map_err(|e| CaptureError::Wgc(format!("TryGetNextFrame failed: {e}")))?;
            let surface = frame
                .Surface()
                .map_err(|e| CaptureError::Wgc(format!("frame.Surface() failed: {e}")))?;
            let access: IDirect3DDxgiInterfaceAccess = surface
                .cast()
                .map_err(|e| CaptureError::Wgc(format!("QI IDirect3DDxgiInterfaceAccess: {e}")))?;
            let tex: ID3D11Texture2D = unsafe { access.GetInterface() }
                .map_err(|e| CaptureError::Wgc(format!("GetInterface<ID3D11Texture2D>: {e}")))?;
            let res = readback_d3d11_texture_bgra(device, context, &tex);
            let _ = frame.Close();
            res
        }
        Err(_) => Err(CaptureError::Wgc(
            "timed out waiting for first WGC frame".into(),
        )),
    };

    let _ = frame_pool.RemoveFrameArrived(token);
    let _ = session.Close();
    let _ = frame_pool.Close();
    drop(session);
    drop(frame_pool);

    capture_res
}

fn capture_item_single_frame(
    item: &GraphicsCaptureItem,
    include_cursor: bool,
    timeout: Duration,
) -> Result<(u32, u32, Vec<u8>), CaptureError> {
    let (device, context, winrt_device) = create_d3d11_and_winrt_device()?;
    let res = capture_item_single_frame_with_device(
        item,
        &device,
        &context,
        &winrt_device,
        include_cursor,
        timeout,
    );
    drop(winrt_device);
    drop(context);
    drop(device);
    res
}

/// Capture a specific window via Windows.Graphics.Capture (`IGraphicsCaptureItemInterop::CreateForWindow`).
///
/// Works even when the target window is occluded behind other windows. Crops to
/// `DWMWA_EXTENDED_FRAME_BOUNDS` when WGC includes the invisible Windows resize shadow border.
pub fn capture_window_wgc(hwnd_raw: u64, include_cursor: bool) -> Result<BgraFrame, CaptureError> {
    if hwnd_raw == 0 {
        return Err(CaptureError::Wgc("invalid null HWND".into()));
    }
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let _com = ComGuard::init_mta();

    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return Err(CaptureError::Wgc(
            "Windows.Graphics.Capture is not supported on this OS".into(),
        ));
    }

    let hwnd = HWND(hwnd_raw as *mut c_void);
    if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return Err(CaptureError::Wgc(format!(
            "HWND 0x{hwnd_raw:x} is not a valid window"
        )));
    }
    if unsafe { IsIconic(hwnd).as_bool() } {
        return Err(CaptureError::Wgc(format!(
            "HWND 0x{hwnd_raw:x} is minimized"
        )));
    }

    let raw_rect = get_window_raw_rect(hwnd);
    let dwm_rect = get_window_dwm_bounds(hwnd).or(raw_rect);

    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| CaptureError::Wgc(format!("IGraphicsCaptureItemInterop factory: {e}")))?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd) }
        .map_err(|e| CaptureError::Wgc(format!("CreateForWindow(0x{hwnd_raw:x}) failed: {e}")))?;

    let (w, h, bytes) =
        capture_item_single_frame(&item, include_cursor, WGC_WINDOW_FRAME_TIMEOUT)?;
    let mut frame = BgraFrame::from_vec(w, h, w * 4, bytes)
        .ok_or_else(|| CaptureError::Wgc("failed to construct WGC BgraFrame".into()))?;

    // Determine exact origin & crop invisible DWM border if WGC returned the raw GetWindowRect size.
    if let (Some(raw), Some(dwm)) = (raw_rect, dwm_rect) {
        if raw.width == w && raw.height == h {
            frame.origin = raw.origin();
            if let Some(inter) = raw.intersection(dwm) {
                if inter != raw {
                    let local = PhysicalRect::new(
                        inter.x - raw.x,
                        inter.y - raw.y,
                        inter.width,
                        inter.height,
                    );
                    if let Some(cropped) = frame.crop(local) {
                        frame = cropped;
                        frame.origin = inter.origin();
                    }
                }
            }
        } else {
            frame.origin = dwm.origin();
        }
    } else if let Some(dwm) = dwm_rect {
        frame.origin = dwm.origin();
    } else {
        frame.origin = PhysicalPoint::default();
    }

    Ok(frame)
}

/// Capture an entire monitor via WGC reusing a warm adapter `ID3D11Device` + `IDirect3DDevice`
/// (avoids spawning a brand-new cold `ID3D11Device` per static monitor!).
pub(crate) fn capture_monitor_wgc_with_device(
    monitor: &MonitorInfo,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    winrt_device: &IDirect3DDevice,
    include_cursor: bool,
) -> Result<BgraFrame, CaptureError> {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let _com = ComGuard::init_mta();

    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return Err(CaptureError::Wgc(
            "Windows.Graphics.Capture is not supported".into(),
        ));
    }

    let hmonitor = find_hmonitor_for_monitor(monitor).ok_or_else(|| {
        CaptureError::MonitorNotFound(format!("HMONITOR not found for {}", monitor.device_name))
    })?;

    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| CaptureError::Wgc(format!("IGraphicsCaptureItemInterop factory: {e}")))?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(hmonitor) }
        .map_err(|e| CaptureError::Wgc(format!("CreateForMonitor failed: {e}")))?;

    let (w, h, bytes) = capture_item_single_frame_with_device(
        &item,
        device,
        context,
        winrt_device,
        include_cursor,
        WGC_MONITOR_FALLBACK_TIMEOUT,
    )?;
    let mut frame = BgraFrame::from_vec(w, h, w * 4, bytes)
        .ok_or_else(|| CaptureError::Wgc("failed to construct WGC monitor frame".into()))?;
    frame.origin = monitor.bounds.origin();
    frame.dpi_scale = monitor.scale_factor();
    Ok(frame)
}

/// Capture an entire monitor via Windows.Graphics.Capture (`IGraphicsCaptureItemInterop::CreateForMonitor`).
///
/// Serves as the GPU-accelerated middle fallback when DXGI Desktop Duplication is unavailable
/// for a specific virtual/IDD display or protected session before dropping down to GDI `BitBlt`.
pub fn capture_monitor_wgc(
    monitor: &MonitorInfo,
    include_cursor: bool,
) -> Result<BgraFrame, CaptureError> {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let _com = ComGuard::init_mta();

    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return Err(CaptureError::Wgc(
            "Windows.Graphics.Capture is not supported".into(),
        ));
    }

    let hmonitor = find_hmonitor_for_monitor(monitor).ok_or_else(|| {
        CaptureError::MonitorNotFound(format!("HMONITOR not found for {}", monitor.device_name))
    })?;

    let interop: IGraphicsCaptureItemInterop =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| CaptureError::Wgc(format!("IGraphicsCaptureItemInterop factory: {e}")))?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(hmonitor) }
        .map_err(|e| CaptureError::Wgc(format!("CreateForMonitor failed: {e}")))?;

    let (w, h, bytes) =
        capture_item_single_frame(&item, include_cursor, WGC_MONITOR_FALLBACK_TIMEOUT)?;
    let mut frame = BgraFrame::from_vec(w, h, w * 4, bytes)
        .ok_or_else(|| CaptureError::Wgc("failed to construct WGC monitor frame".into()))?;
    frame.origin = monitor.bounds.origin();
    frame.dpi_scale = monitor.scale_factor();
    Ok(frame)
}
