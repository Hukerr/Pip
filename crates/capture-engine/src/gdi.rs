//! GDI `BitBlt` (`CAPTUREBLT`) fallback, `PrintWindow` (`PW_RENDERFULLCONTENT`) window capture
//! (supporting occluded windows + DWM extended frame bounds), and Win32 cursor compositing.
//!
//! All Win32 GDI handles are wrapped in RAII guards to guarantee zero handle leaks.

use crate::monitor::DpiAwarenessGuard;
use crate::{CaptureError, CapturedMonitor};
use core_types::{BgraFrame, MonitorInfo, PhysicalPoint, PhysicalRect};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetObjectW,
    ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, GetWindowRect, IsIconic, IsWindow, CURSORINFO,
    CURSOR_SHOWING, DI_NORMAL, HICON, ICONINFO, PW_RENDERFULLCONTENT,
};

struct ScreenDcGuard(HDC);
impl ScreenDcGuard {
    fn acquire() -> Result<Self, CaptureError> {
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            return Err(CaptureError::Gdi("GetDC(NULL) returned invalid HDC".into()));
        }
        Ok(Self(dc))
    }
}
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

struct MemDcGuard(HDC);
impl MemDcGuard {
    fn create(compat_with: HDC) -> Result<Self, CaptureError> {
        let dc = unsafe { CreateCompatibleDC(Some(compat_with)) };
        if dc.is_invalid() {
            return Err(CaptureError::Gdi(
                "CreateCompatibleDC returned invalid HDC".into(),
            ));
        }
        Ok(Self(dc))
    }
}
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct DibSectionGuard {
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    byte_len: usize,
}

impl DibSectionGuard {
    fn create_top_down_bgra(mem_dc: HDC, width: u32, height: u32) -> Result<Self, CaptureError> {
        if width == 0 || height == 0 {
            return Err(CaptureError::Gdi(
                "cannot create zero-sized DIB section".into(),
            ));
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| CaptureError::Gdi("DIB dimensions overflow".into()))?;

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = null_mut();
        let hbmp = unsafe {
            CreateDIBSection(
                Some(mem_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            )
        }
        .map_err(|e| CaptureError::Gdi(format!("CreateDIBSection failed: {e}")))?;

        if bits_ptr.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(hbmp.0));
            }
            return Err(CaptureError::Gdi(
                "CreateDIBSection returned null pixel buffer".into(),
            ));
        }

        let old_obj = unsafe { SelectObject(mem_dc, HGDIOBJ(hbmp.0)) };
        if old_obj.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(hbmp.0));
            }
            return Err(CaptureError::Gdi("SelectObject(DIB) failed".into()));
        }

        Ok(Self {
            mem_dc,
            hbmp,
            old_obj,
            bits: bits_ptr as *mut u8,
            byte_len,
        })
    }

    fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.byte_len) }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.byte_len) }
    }
}

impl Drop for DibSectionGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.old_obj.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_obj);
            }
            if !self.hbmp.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.hbmp.0));
            }
        }
    }
}

struct IconInfoGuard(ICONINFO);
impl Drop for IconInfoGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.0.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.0.hbmColor.0));
            }
            if !self.0.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.0.hbmMask.0));
            }
        }
    }
}

/// Force alpha byte to `255` on captured opaque desktop/window BGRA pixels using
/// 64-bit word masking (2 pixels per step, vectorizes cleanly to SSE2/AVX2).
#[inline]
pub(crate) fn force_opaque_alpha(bgra: &mut [u8]) {
    const ALPHA_MASK_U64: u64 = u64::from_le_bytes([0, 0, 0, 0xFF, 0, 0, 0, 0xFF]);
    let mut chunks = bgra.chunks_exact_mut(8);
    for chunk in &mut chunks {
        let v = u64::from_ne_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]) | ALPHA_MASK_U64;
        chunk.copy_from_slice(&v.to_ne_bytes());
    }
    for px in chunks.into_remainder().chunks_exact_mut(4) {
        px[3] = 255;
    }
}

/// Fused single-pass copy of BGRA pixels from `src` into uninitialized `dst` with alpha forced
/// to `255` — avoids zero-fill page faults and eliminates a second pass over frame memory.
#[inline]
pub(crate) fn copy_bgra_opaque_into(src: &[u8], dst: &mut [std::mem::MaybeUninit<u8>]) {
    const ALPHA_MASK_U64: u64 = u64::from_le_bytes([0, 0, 0, 0xFF, 0, 0, 0, 0xFF]);
    let len = src.len().min(dst.len());
    let src_ptr = src.as_ptr();
    let dst_ptr = dst.as_mut_ptr().cast::<u8>();
    let mut off = 0usize;
    while off + 8 <= len {
        // SAFETY: `off + 8 <= len <= src.len()` and `<= dst.len()`.
        unsafe {
            let v = std::ptr::read_unaligned(src_ptr.add(off).cast::<u64>()) | ALPHA_MASK_U64;
            std::ptr::write_unaligned(dst_ptr.add(off).cast::<u64>(), v);
        }
        off += 8;
    }
    while off + 4 <= len {
        // SAFETY: `off + 4 <= len`.
        unsafe {
            *dst_ptr.add(off) = *src_ptr.add(off);
            *dst_ptr.add(off + 1) = *src_ptr.add(off + 1);
            *dst_ptr.add(off + 2) = *src_ptr.add(off + 2);
            *dst_ptr.add(off + 3) = 255;
        }
        off += 4;
    }
    while off < len {
        // SAFETY: `off < len`.
        unsafe {
            *dst_ptr.add(off) = *src_ptr.add(off);
        }
        off += 1;
    }
}

/// Single-pass copy of BGRA bytes into a fresh `Vec<u8>` with alpha forced to `255`.
#[inline]
pub(crate) fn copy_bgra_opaque_vec(src: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(src.len());
    let spare = &mut out.spare_capacity_mut()[..src.len()];
    copy_bgra_opaque_into(src, spare);
    // SAFETY: `copy_bgra_opaque_into` initialized all `src.len()` bytes.
    unsafe {
        out.set_len(src.len());
    }
    out
}

/// Query DWM extended frame bounds (excluding invisible Windows 10/11 resize shadow border),
/// falling back to `GetWindowRect` if DWM is unavailable.
pub(crate) fn get_window_dwm_bounds(hwnd: HWND) -> Option<PhysicalRect> {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let mut rect = RECT::default();
    let dwm_ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if dwm_ok {
        let r = PhysicalRect::from_ltrb(rect.left, rect.top, rect.right, rect.bottom);
        if !r.is_empty() {
            return Some(r);
        }
    }
    if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
        let r = PhysicalRect::from_ltrb(rect.left, rect.top, rect.right, rect.bottom);
        if !r.is_empty() {
            return Some(r);
        }
    }
    None
}

/// Query raw `GetWindowRect` in unvirtualized physical coordinates.
pub(crate) fn get_window_raw_rect(hwnd: HWND) -> Option<PhysicalRect> {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
        let r = PhysicalRect::from_ltrb(rect.left, rect.top, rect.right, rect.bottom);
        if !r.is_empty() {
            return Some(r);
        }
    }
    None
}

/// Capture an arbitrary virtual-desktop rectangle (including negative X/Y coordinates)
/// using GDI `BitBlt` with `SRCCOPY | CAPTUREBLT`.
pub fn capture_rect_gdi(
    rect: PhysicalRect,
    include_cursor: bool,
) -> Result<BgraFrame, CaptureError> {
    if rect.is_empty() {
        return Err(CaptureError::Gdi("capture rectangle is empty".into()));
    }
    let _dpi = DpiAwarenessGuard::per_monitor_v2();

    let screen_dc = ScreenDcGuard::acquire()?;
    let mem_dc = MemDcGuard::create(screen_dc.0)?;
    let dib = DibSectionGuard::create_top_down_bgra(mem_dc.0, rect.width, rect.height)?;

    let rop = windows::Win32::Graphics::Gdi::ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0);
    unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            rect.width as i32,
            rect.height as i32,
            Some(screen_dc.0),
            rect.x,
            rect.y,
            rop,
        )
    }
    .map_err(|e| CaptureError::Gdi(format!("BitBlt failed: {e}")))?;

    let stride = rect.width * 4;
    let mut bytes = copy_bgra_opaque_vec(dib.as_slice());

    if include_cursor && win32_cursor_intersects_frame(rect.width, rect.height, rect.origin()) {
        composite_win32_cursor_onto_bgra(
            &mut bytes,
            rect.width,
            rect.height,
            stride,
            rect.origin(),
        );
    }

    let mut frame = BgraFrame::from_vec(rect.width, rect.height, stride, bytes)
        .ok_or_else(|| CaptureError::Gdi("failed to assemble BgraFrame".into()))?;
    frame.origin = rect.origin();
    Ok(frame)
}

/// Reusable top-down 32bpp BGRA GDI `BitBlt` surface (`MemDC` + `CreateDIBSection`) for
/// zero-allocation, zero-page-fault warm multi-monitor SDR capture!
///
/// Freed immediately by `Drop` / `CaptureSession::release_resources()`.
pub(crate) struct CachedGdiSurface {
    mem_dc: MemDcGuard,
    dib: DibSectionGuard,
    width: u32,
    height: u32,
}

// SAFETY: Win32 memory DCs (`CreateCompatibleDC`) and DIB sections (`CreateDIBSection`) are
// process-wide GDI objects with no thread affinity; Rust ownership (`&mut CachedGdiSurface`)
// guarantees strictly exclusive single-thread access during each `BitBlt`.
unsafe impl Send for CachedGdiSurface {}

impl CachedGdiSurface {
    pub(crate) fn new(width: u32, height: u32) -> Result<Self, CaptureError> {
        let screen_dc = ScreenDcGuard::acquire()?;
        let mem_dc = MemDcGuard::create(screen_dc.0)?;
        let dib = DibSectionGuard::create_top_down_bgra(mem_dc.0, width, height)?;
        Ok(Self {
            mem_dc,
            dib,
            width,
            height,
        })
    }

    /// Capture `monitor` into this warm surface (recreating the DIB only if monitor dimensions changed).
    pub(crate) fn capture_monitor(
        &mut self,
        monitor: &MonitorInfo,
        include_cursor: bool,
    ) -> Result<CapturedMonitor, CaptureError> {
        let rect = monitor.bounds;
        if rect.is_empty() {
            return Err(CaptureError::Gdi("capture rectangle is empty".into()));
        }
        let _dpi = DpiAwarenessGuard::per_monitor_v2();

        let screen_dc = ScreenDcGuard::acquire()?;
        if self.width != rect.width || self.height != rect.height {
            // Re-create DIB only on resolution change (must drop old DIB before replacing so
            // `SelectObject` restores the original stock bitmap cleanly).
            let new_mem_dc = MemDcGuard::create(screen_dc.0)?;
            let new_dib =
                DibSectionGuard::create_top_down_bgra(new_mem_dc.0, rect.width, rect.height)?;
            self.dib = new_dib;
            self.mem_dc = new_mem_dc;
            self.width = rect.width;
            self.height = rect.height;
        }

        let rop = windows::Win32::Graphics::Gdi::ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0);
        unsafe {
            BitBlt(
                self.mem_dc.0,
                0,
                0,
                rect.width as i32,
                rect.height as i32,
                Some(screen_dc.0),
                rect.x,
                rect.y,
                rop,
            )
        }
        .map_err(|e| CaptureError::Gdi(format!("BitBlt failed: {e}")))?;

        let stride = rect.width * 4;
        let mut bytes = copy_bgra_opaque_vec(self.dib.as_slice());

        if include_cursor && win32_cursor_intersects_frame(rect.width, rect.height, rect.origin()) {
            composite_win32_cursor_onto_bgra(
                &mut bytes,
                rect.width,
                rect.height,
                stride,
                rect.origin(),
            );
        }

        let mut frame = BgraFrame::from_vec(rect.width, rect.height, stride, bytes)
            .ok_or_else(|| CaptureError::Gdi("failed to assemble BgraFrame".into()))?;
        frame.origin = rect.origin();
        frame.dpi_scale = monitor.scale_factor();
        Ok(CapturedMonitor {
            monitor: monitor.clone(),
            frame,
        })
    }
}

/// Capture a single monitor via GDI `BitBlt`.
pub fn capture_monitor_gdi(
    monitor: &MonitorInfo,
    include_cursor: bool,
) -> Result<CapturedMonitor, CaptureError> {
    let mut frame = capture_rect_gdi(monitor.bounds, include_cursor)?;
    frame.origin = monitor.bounds.origin();
    frame.dpi_scale = monitor.scale_factor();
    Ok(CapturedMonitor {
        monitor: monitor.clone(),
        frame,
    })
}

/// Capture a specific window via `PrintWindow(PW_RENDERFULLCONTENT)` (works even when the window
/// is occluded behind other windows!) and crop precisely to `DWMWA_EXTENDED_FRAME_BOUNDS`.
///
/// Falls back to `PrintWindow(0)` and then screen `BitBlt` at the window's DWM bounds if needed.
pub fn capture_window_print_window(
    hwnd_raw: u64,
    include_cursor: bool,
) -> Result<BgraFrame, CaptureError> {
    if hwnd_raw == 0 {
        return Err(CaptureError::Gdi("invalid null HWND".into()));
    }
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let hwnd = HWND(hwnd_raw as *mut c_void);

    if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return Err(CaptureError::Gdi(format!(
            "HWND 0x{hwnd_raw:x} is not a valid window"
        )));
    }
    if unsafe { IsIconic(hwnd).as_bool() } {
        return Err(CaptureError::Gdi(format!(
            "HWND 0x{hwnd_raw:x} is minimized and has no drawable surface"
        )));
    }

    let raw_rect = get_window_raw_rect(hwnd)
        .ok_or_else(|| CaptureError::Gdi("GetWindowRect failed or returned empty rect".into()))?;
    let dwm_rect = get_window_dwm_bounds(hwnd).unwrap_or(raw_rect);

    let screen_dc = ScreenDcGuard::acquire()?;
    let mem_dc = MemDcGuard::create(screen_dc.0)?;
    let dib = DibSectionGuard::create_top_down_bgra(mem_dc.0, raw_rect.width, raw_rect.height)?;

    // Try PW_RENDERFULLCONTENT first (renders DWM / DirectComposition / Chromium / occluded content).
    let mut printed = unsafe {
        PrintWindow(hwnd, mem_dc.0, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool()
    };
    if !printed {
        printed = unsafe { PrintWindow(hwnd, mem_dc.0, PRINT_WINDOW_FLAGS(0)).as_bool() };
    }

    if !printed {
        // Fallback: capture visible DWM bounds directly from screen DC.
        return capture_rect_gdi(dwm_rect, include_cursor);
    }

    let raw_stride = raw_rect.width * 4;
    let raw_bytes = copy_bgra_opaque_vec(dib.as_slice());

    let mut frame = BgraFrame::from_vec(raw_rect.width, raw_rect.height, raw_stride, raw_bytes)
        .ok_or_else(|| CaptureError::Gdi("failed to construct window BgraFrame".into()))?;
    frame.origin = raw_rect.origin();

    // Strip the invisible Windows 10/11 DWM shadow/resize border if DWM bounds sit strictly inside GetWindowRect.
    if let Some(inter) = raw_rect.intersection(dwm_rect) {
        if inter != raw_rect {
            let local_crop = PhysicalRect::new(
                inter.x - raw_rect.x,
                inter.y - raw_rect.y,
                inter.width,
                inter.height,
            );
            if let Some(cropped) = frame.crop(local_crop) {
                frame = cropped;
                frame.origin = inter.origin();
            }
        }
    }

    if include_cursor
        && win32_cursor_intersects_frame(frame.width, frame.height, frame.origin)
    {
        if let Some(buf) = std::sync::Arc::get_mut(&mut frame.data) {
            composite_win32_cursor_onto_bgra(
                buf,
                frame.width,
                frame.height,
                frame.stride,
                frame.origin,
            );
        } else {
            let mut owned = frame.data.to_vec();
            composite_win32_cursor_onto_bgra(
                &mut owned,
                frame.width,
                frame.height,
                frame.stride,
                frame.origin,
            );
            if let Some(mut updated) =
                BgraFrame::from_vec(frame.width, frame.height, frame.stride, owned)
            {
                updated.origin = frame.origin;
                updated.dpi_scale = frame.dpi_scale;
                frame = updated;
            }
        }
    }

    Ok(frame)
}

/// Fast O(1) check whether the live Win32 cursor is visible and plausibly intersects
/// the monitor/window frame `(origin, width, height)` (avoids unnecessary frame clones
/// on the `N - 1` monitors that do not contain the cursor).
pub(crate) fn win32_cursor_intersects_frame(
    width: u32,
    height: u32,
    origin: PhysicalPoint,
) -> bool {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let mut ci = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetCursorInfo(&mut ci) }.is_err() {
        return false;
    }
    if (ci.flags.0 & CURSOR_SHOWING.0) == 0 || ci.hCursor.is_invalid() {
        return false;
    }
    // Generous 128px pad around screen cursor pos accounts for large HiDPI cursors & hotspot offsets.
    const PAD: i32 = 128;
    let x = ci.ptScreenPos.x;
    let y = ci.ptScreenPos.y;
    x >= origin.x.saturating_sub(PAD)
        && x < origin.x.saturating_add(width as i32).saturating_add(PAD)
        && y >= origin.y.saturating_sub(PAD)
        && y < origin.y.saturating_add(height as i32).saturating_add(PAD)
}

/// Composite the live Win32 system cursor onto a BGRA8 frame using `GetCursorInfo` + `GetIconInfo`
/// + `DrawIconEx` over a tiny cursor-sized DIB patch (properly supporting color, alpha, and
/// monochrome XOR cursors such as text I-beams with negligible CPU overhead).
pub(crate) fn composite_win32_cursor_onto_bgra(
    buf: &mut [u8],
    width: u32,
    height: u32,
    stride: u32,
    origin: PhysicalPoint,
) {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();

    let mut ci = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetCursorInfo(&mut ci) }.is_err() {
        return;
    }
    if (ci.flags.0 & CURSOR_SHOWING.0) == 0 || ci.hCursor.is_invalid() {
        return;
    }

    let hicon = HICON(ci.hCursor.0);
    let mut icon_info = ICONINFO::default();
    if unsafe { GetIconInfo(hicon, &mut icon_info) }.is_err() {
        return;
    }
    let icon_guard = IconInfoGuard(icon_info);

    // Determine exact cursor bitmap dimensions.
    let (cw, ch) = {
        let mut bmp = BITMAP::default();
        if !icon_guard.0.hbmColor.is_invalid() {
            let sz = unsafe {
                GetObjectW(
                    HGDIOBJ(icon_guard.0.hbmColor.0),
                    size_of::<BITMAP>() as i32,
                    Some((&mut bmp as *mut BITMAP).cast::<c_void>()),
                )
            };
            if sz > 0 && bmp.bmWidth > 0 && bmp.bmHeight > 0 {
                (bmp.bmWidth as u32, bmp.bmHeight as u32)
            } else {
                (32u32, 32u32)
            }
        } else if !icon_guard.0.hbmMask.is_invalid() {
            let sz = unsafe {
                GetObjectW(
                    HGDIOBJ(icon_guard.0.hbmMask.0),
                    size_of::<BITMAP>() as i32,
                    Some((&mut bmp as *mut BITMAP).cast::<c_void>()),
                )
            };
            if sz > 0 && bmp.bmWidth > 0 && bmp.bmHeight > 1 {
                (bmp.bmWidth as u32, (bmp.bmHeight / 2) as u32)
            } else {
                (32u32, 32u32)
            }
        } else {
            (32u32, 32u32)
        }
    };

    if cw == 0 || ch == 0 || cw > 512 || ch > 512 {
        return;
    }

    let cursor_rect = PhysicalRect::new(
        ci.ptScreenPos.x - icon_guard.0.xHotspot as i32,
        ci.ptScreenPos.y - icon_guard.0.yHotspot as i32,
        cw,
        ch,
    );
    let frame_rect = PhysicalRect::new(origin.x, origin.y, width, height);
    let Some(inter) = frame_rect.intersection(cursor_rect) else {
        return;
    };

    let Ok(screen_dc) = ScreenDcGuard::acquire() else {
        return;
    };
    let Ok(mem_dc) = MemDcGuard::create(screen_dc.0) else {
        return;
    };
    let Ok(mut dib) = DibSectionGuard::create_top_down_bgra(mem_dc.0, cw, ch) else {
        return;
    };

    // Copy background patch from `buf` into the mini DIB so XOR/alpha cursors composite accurately.
    let patch = dib.as_mut_slice();
    patch.fill(0);
    let patch_stride = (cw * 4) as usize;
    let copy_w_bytes = (inter.width * 4) as usize;
    let dst_x_off = ((inter.x - cursor_rect.x) as usize) * 4;
    let src_x_off = ((inter.x - origin.x) as usize) * 4;

    for row in 0..inter.height as usize {
        let src_y = (inter.y - origin.y) as usize + row;
        let dst_y = (inter.y - cursor_rect.y) as usize + row;
        let src_idx = src_y * (stride as usize) + src_x_off;
        let dst_idx = dst_y * patch_stride + dst_x_off;
        patch[dst_idx..dst_idx + copy_w_bytes]
            .copy_from_slice(&buf[src_idx..src_idx + copy_w_bytes]);
    }

    if unsafe { DrawIconEx(mem_dc.0, 0, 0, hicon, cw as i32, ch as i32, 0, None, DI_NORMAL) }
        .is_err()
    {
        return;
    }

    // Write the composited cursor patch back to `buf` with opaque alpha.
    let rendered = dib.as_slice();
    for row in 0..inter.height as usize {
        let dst_y = (inter.y - origin.y) as usize + row;
        let src_y = (inter.y - cursor_rect.y) as usize + row;
        let dst_idx = dst_y * (stride as usize) + src_x_off;
        let src_idx = src_y * patch_stride + dst_x_off;
        let dst_row = &mut buf[dst_idx..dst_idx + copy_w_bytes];
        let src_row = &rendered[src_idx..src_idx + copy_w_bytes];
        dst_row.copy_from_slice(src_row);
        force_opaque_alpha(dst_row);
    }
}
