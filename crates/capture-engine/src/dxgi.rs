//! Multi-GPU DXGI Desktop Duplication capture engine (`CaptureSession`), HDR tone-mapping
//! (`Standard` vs `Video`), DXGI pointer shape compositing, parallel per-adapter multi-monitor
//! capture, cross-monitor region stitching, and strict zero-idle-RAM lifecycle management.

use crate::gdi::{
    capture_monitor_gdi, capture_rect_gdi, capture_window_print_window,
    composite_win32_cursor_onto_bgra, copy_bgra_opaque_into, force_opaque_alpha,
    win32_cursor_intersects_frame, CachedGdiSurface,
};
use crate::monitor::{enumerate_virtual_desktop, DpiAwarenessGuard, NO_DXGI_INDEX};
use crate::wgc::{
    capture_monitor_wgc, capture_monitor_wgc_with_device, capture_window_wgc,
    create_winrt_device_from_d3d11,
};
use crate::{CaptureError, CapturedMonitor};
use core_types::config::CaptureEngineMode;
use core_types::{BgraFrame, HdrFilterMode, MonitorInfo, PhysicalPoint, PhysicalRect, VirtualDesktop};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::{E_ACCESSDENIED, HMODULE, POINT};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice3, IDXGIFactory1, IDXGIOutput1,
    IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_INVALID_CALL,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
};
use windows::core::Interface;

mod hdr;

// ============================================================================
// Pure-Rust HDR Tone-Mapping (`Standard` vs `Video`) & Half-Float Conversion
// ============================================================================

/// Decode an IEEE-754 binary16 (half-precision float) bit pattern into `f32`.
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;

    let f_bits = if exp == 0 {
        if mant == 0 {
            sign << 31
        } else {
            // Subnormal half-float -> normalize into binary32
            let mut m = mant;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            let f_exp = ((e + 127) as u32) << 23;
            (sign << 31) | f_exp | (m << 13)
        }
    } else if exp == 31 {
        // Inf or NaN
        (sign << 31) | (0xFF << 23) | (mant << 13)
    } else {
        let f_exp = (exp + 112) << 23;
        (sign << 31) | f_exp | (mant << 13)
    };
    f32::from_bits(f_bits)
}

/// Convert linear light `[0.0..=1.0]` to 8-bit sRGB using IEC 61966-2-1 transfer function.
#[inline]
pub fn linear_to_srgb_u8(linear: f32) -> u8 {
    let c = if linear.is_finite() {
        linear.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let srgb = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

/// SMPTE ST.2084 (PQ) EOTF converting normalized HDR10 `[0..1]` code value to scRGB linear
/// (where `1.0` = 80 nits SDR reference white, `125.0` = 10,000 nits peak).
#[inline]
pub fn pq_to_scrgb_linear(v: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = (2523.0 / 4096.0) * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = (2413.0 / 4096.0) * 32.0;
    const C3: f32 = (2392.0 / 4096.0) * 32.0;

    let vp = v.clamp(0.0, 1.0).powf(1.0 / M2);
    let num = (vp - C1).max(0.0);
    let den = (C2 - C3 * vp).max(1e-6);
    let norm = (num / den).powf(1.0 / M1);
    // 10,000 nits / 80 nits = 125.0 scRGB units
    norm * 125.0
}

// Both scalar and table-based conversion must apply the same scale to all three channels.
#[inline]
fn reinhard(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    // Extended Reinhard luminance roll-off with white point L_white = 4.0 (320 nits).
    // Keeps desktop SDR tones (0..1) clean and bright while compressing HDR peaks cleanly.
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if lum <= 1e-6 {
        (0.0, 0.0, 0.0)
    } else {
        const WHITE_SQ: f32 = 16.0; // 4.0^2
        let mapped_lum = (lum * (1.0 + lum / WHITE_SQ)) / (1.0 + lum);
        let scale = mapped_lum / lum;
        (r * scale, g * scale, b * scale)
    }
}

/// Tone-map linear scRGB HDR `(r, g, b)` into 8-bit sRGB `(r, g, b)` according to `HdrFilterMode`.
///
/// - `HdrFilterMode::Standard`: SDR-preserving extended Reinhard luminance tone-map that keeps
///   standard desktop UI crisp without gray washout while smoothly rolling off bright highlights.
/// - `HdrFilterMode::Video`: ACES filmic video curve tuned for HDR video & games with wider
///   highlight headroom and rich filmic contrast.
#[inline]
pub fn tone_map_scrgb_to_srgb(r: f32, g: f32, b: f32, mode: HdrFilterMode) -> (u8, u8, u8) {
    let r = if r.is_finite() { r.max(0.0) } else { 0.0 };
    let g = if g.is_finite() { g.max(0.0) } else { 0.0 };
    let b = if b.is_finite() { b.max(0.0) } else { 0.0 };

    let (mr, mg, mb) = match mode {
        HdrFilterMode::Standard => reinhard(r, g, b),
        HdrFilterMode::Video => {
            // Narkowicz ACES Filmic approximation tuned for HDR video/game luminance range.
            let aces = |x: f32| -> f32 {
                let x = x * 0.65;
                let a = 2.51;
                let b = 0.03;
                let c = 2.43;
                let d = 0.59;
                let e = 0.14;
                ((x * (a * x + b)) / (x * (c * x + d) + e)).clamp(0.0, 1.0)
            };
            (aces(r), aces(g), aces(b))
        }
    };

    (
        linear_to_srgb_u8(mr),
        linear_to_srgb_u8(mg),
        linear_to_srgb_u8(mb),
    )
}

// ============================================================================
// DXGI Hardware Pointer Shape Caching & Compositing
// ============================================================================

#[derive(Debug, Clone, Default)]
struct CachedPointer {
    visible: bool,
    pos_x: i32,
    pos_y: i32,
    shape_type: u32,
    width: u32,
    height: u32,
    pitch: u32,
    data: Vec<u8>,
}

impl CachedPointer {
    fn has_shape(&self) -> bool {
        self.visible && self.width > 0 && self.height > 0 && !self.data.is_empty()
    }

    fn intersects_frame(&self, frame_w: u32, frame_h: u32) -> bool {
        if !self.has_shape() {
            return false;
        }
        let mono_t = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
        let cursor_h = if self.shape_type == mono_t {
            self.height / 2
        } else {
            self.height
        };
        if self.width == 0 || cursor_h == 0 {
            return false;
        }
        let x0 = self.pos_x;
        let y0 = self.pos_y;
        let x1 = x0.saturating_add(self.width as i32);
        let y1 = y0.saturating_add(cursor_h as i32);
        x1 > 0 && y1 > 0 && x0 < frame_w as i32 && y0 < frame_h as i32
    }

    /// Composite the cached DXGI hardware pointer shape onto a monitor-local BGRA8 buffer.
    fn composite_onto_bgra(&self, dst: &mut [u8], frame_w: u32, frame_h: u32, frame_stride: u32) {
        if !self.has_shape() {
            return;
        }
        let shape_type = self.shape_type;
        let mono_t = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
        let color_t = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 as u32;
        let masked_t = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32;

        let cursor_h = if shape_type == mono_t {
            self.height / 2
        } else {
            self.height
        };
        let cursor_w = self.width;
        if cursor_w == 0 || cursor_h == 0 {
            return;
        }

        for cy in 0..cursor_h as i32 {
            let dy = self.pos_y + cy;
            if dy < 0 || dy >= frame_h as i32 {
                continue;
            }
            for cx in 0..cursor_w as i32 {
                let dx = self.pos_x + cx;
                if dx < 0 || dx >= frame_w as i32 {
                    continue;
                }
                let dst_idx = (dy as usize) * (frame_stride as usize) + (dx as usize) * 4;
                if dst_idx + 3 >= dst.len() {
                    continue;
                }

                if shape_type == mono_t {
                    let byte_idx = (cy as usize) * (self.pitch as usize) + (cx as usize / 8);
                    let xor_idx =
                        ((cy as usize) + (cursor_h as usize)) * (self.pitch as usize) + (cx as usize / 8);
                    if xor_idx >= self.data.len() {
                        continue;
                    }
                    let mask = 0x80u8 >> (cx & 7);
                    let and_bit = (self.data[byte_idx] & mask) != 0;
                    let xor_bit = (self.data[xor_idx] & mask) != 0;

                    let and_val = if and_bit { 0xFFu8 } else { 0x00u8 };
                    let xor_val = if xor_bit { 0xFFu8 } else { 0x00u8 };
                    dst[dst_idx] = (dst[dst_idx] & and_val) ^ xor_val;
                    dst[dst_idx + 1] = (dst[dst_idx + 1] & and_val) ^ xor_val;
                    dst[dst_idx + 2] = (dst[dst_idx + 2] & and_val) ^ xor_val;
                    dst[dst_idx + 3] = 255;
                } else if shape_type == color_t {
                    let src_idx = (cy as usize) * (self.pitch as usize) + (cx as usize) * 4;
                    if src_idx + 3 >= self.data.len() {
                        continue;
                    }
                    let sb = self.data[src_idx] as u32;
                    let sg = self.data[src_idx + 1] as u32;
                    let sr = self.data[src_idx + 2] as u32;
                    let sa = self.data[src_idx + 3] as u32;
                    if sa == 0 {
                        continue;
                    }
                    if sa == 255 {
                        dst[dst_idx] = sb as u8;
                        dst[dst_idx + 1] = sg as u8;
                        dst[dst_idx + 2] = sr as u8;
                        dst[dst_idx + 3] = 255;
                    } else {
                        let inv_a = 255 - sa;
                        // DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR is 32bpp ARGB DIB (straight alpha).
                        let ob = ((sb * sa + dst[dst_idx] as u32 * inv_a) / 255).min(255);
                        let og = ((sg * sa + dst[dst_idx + 1] as u32 * inv_a) / 255).min(255);
                        let or = ((sr * sa + dst[dst_idx + 2] as u32 * inv_a) / 255).min(255);
                        dst[dst_idx] = ob as u8;
                        dst[dst_idx + 1] = og as u8;
                        dst[dst_idx + 2] = or as u8;
                        dst[dst_idx + 3] = 255;
                    }
                } else if shape_type == masked_t {
                    let src_idx = (cy as usize) * (self.pitch as usize) + (cx as usize) * 4;
                    if src_idx + 3 >= self.data.len() {
                        continue;
                    }
                    let sb = self.data[src_idx];
                    let sg = self.data[src_idx + 1];
                    let sr = self.data[src_idx + 2];
                    let mask_flag = self.data[src_idx + 3];
                    if mask_flag == 0 {
                        dst[dst_idx] = sb;
                        dst[dst_idx + 1] = sg;
                        dst[dst_idx + 2] = sr;
                    } else {
                        dst[dst_idx] ^= sb;
                        dst[dst_idx + 1] ^= sg;
                        dst[dst_idx + 2] ^= sr;
                    }
                    dst[dst_idx + 3] = 255;
                }
            }
        }
    }
}

// ============================================================================
// Per-Output Duplicator & Per-Adapter D3D11 Pool
// ============================================================================

struct ReleaseFrameGuard(IDXGIOutputDuplication);
impl Drop for ReleaseFrameGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}

struct UnmapGuard<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);

impl Drop for UnmapGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: Created only after a successful Map of subresource 0.
        unsafe { self.0.Unmap(self.1, 0) };
    }
}

struct OutputDuplicator {
    duplication: Option<IDXGIOutputDuplication>,
    staging: Option<ID3D11Texture2D>,
    staging_w: u32,
    staging_h: u32,
    staging_fmt: DXGI_FORMAT,
    last_frame: Option<BgraFrame>,
    pointer: CachedPointer,
}

enum DuplAcquireErr {
    AccessLost,
    DeviceLost,
    TimeoutNoFrameYet,
    Fatal(String),
}

impl OutputDuplicator {
    fn create_duplication_handle(
        device: &ID3D11Device,
        adapter: &IDXGIAdapter1,
        output_index: u32,
        is_hdr: bool,
    ) -> Result<IDXGIOutputDuplication, CaptureError> {
        let output = unsafe { adapter.EnumOutputs(output_index) }
            .map_err(|e| CaptureError::Dxgi(format!("EnumOutputs({output_index}) failed: {e}")))?;

        let duplication = if is_hdr {
            // Prefer IDXGIOutput5::DuplicateOutput1 on HDR monitors to read linear scRGB HDR
            // directly when supported, falling back to B8G8R8A8_UNORM / DuplicateOutput.
            let supported = [
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                DXGI_FORMAT_B8G8R8A8_UNORM,
            ];
            output
                .cast::<IDXGIOutput5>()
                .ok()
                .and_then(|o5| unsafe { o5.DuplicateOutput1(device, 0, &supported).ok() })
                .or_else(|| {
                    output
                        .cast::<IDXGIOutput1>()
                        .ok()
                        .and_then(|o1| unsafe { o1.DuplicateOutput(device).ok() })
                })
                .ok_or_else(|| {
                    CaptureError::Dxgi(format!(
                        "DuplicateOutput1/DuplicateOutput failed on HDR output {output_index}"
                    ))
                })?
        } else {
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| CaptureError::Dxgi(format!("QI IDXGIOutput1 failed: {e}")))?;
            unsafe { output1.DuplicateOutput(device) }.map_err(|e| {
                if e.code() == E_ACCESSDENIED {
                    CaptureError::AccessDenied(format!(
                        "DuplicateOutput denied (secure desktop/UAC): {e}"
                    ))
                } else {
                    CaptureError::Dxgi(format!("DuplicateOutput({output_index}) failed: {e}"))
                }
            })?
        };

        Ok(duplication)
    }

    fn create(
        device: &ID3D11Device,
        adapter: &IDXGIAdapter1,
        output_index: u32,
        is_hdr: bool,
    ) -> Result<Self, CaptureError> {
        let duplication = Self::create_duplication_handle(device, adapter, output_index, is_hdr)?;
        Ok(Self {
            duplication: Some(duplication),
            staging: None,
            staging_w: 0,
            staging_h: 0,
            staging_fmt: DXGI_FORMAT_B8G8R8A8_UNORM,
            last_frame: None,
            pointer: CachedPointer::default(),
        })
    }

    fn ensure_duplication(
        &mut self,
        device: &ID3D11Device,
        adapter: &IDXGIAdapter1,
        output_index: u32,
        is_hdr: bool,
    ) -> Result<(), CaptureError> {
        if self.duplication.is_none() {
            self.duplication =
                Some(Self::create_duplication_handle(device, adapter, output_index, is_hdr)?);
        }
        Ok(())
    }

    /// Release `IDXGIOutputDuplication` and `last_frame` pixel buffer while keeping
    /// the reusable D3D11 staging texture warm across the idle TTL.
    fn park_warm(&mut self) {
        self.duplication = None;
        self.last_frame = None;
    }

    fn ensure_staging(
        &mut self,
        device: &ID3D11Device,
        src_desc: &D3D11_TEXTURE2D_DESC,
    ) -> Result<&ID3D11Texture2D, DuplAcquireErr> {
        let needs_new = self.staging.is_none()
            || self.staging_w != src_desc.Width
            || self.staging_h != src_desc.Height
            || self.staging_fmt != src_desc.Format;

        if needs_new {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: src_desc.Width,
                Height: src_desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: src_desc.Format,
                SampleDesc: src_desc.SampleDesc,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) }.map_err(|e| {
                if e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET {
                    DuplAcquireErr::DeviceLost
                } else {
                    DuplAcquireErr::Fatal(format!("CreateTexture2D(staging) failed: {e}"))
                }
            })?;
            self.staging = tex_opt;
            self.staging_w = src_desc.Width;
            self.staging_h = src_desc.Height;
            self.staging_fmt = src_desc.Format;
        }

        self.staging
            .as_ref()
            .ok_or_else(|| DuplAcquireErr::Fatal("staging texture missing".into()))
    }

    fn update_pointer_metadata(
        duplication: &IDXGIOutputDuplication,
        pointer: &mut CachedPointer,
        info: &DXGI_OUTDUPL_FRAME_INFO,
    ) {
        if info.LastMouseUpdateTime != 0 {
            pointer.visible = info.PointerPosition.Visible.as_bool();
            pointer.pos_x = info.PointerPosition.Position.x;
            pointer.pos_y = info.PointerPosition.Position.y;
        }
        if info.PointerShapeBufferSize > 0 {
            let buf_size = info.PointerShapeBufferSize;
            let mut shape_buf = vec![0u8; buf_size as usize];
            let mut required: u32 = 0;
            let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let res = unsafe {
                duplication.GetFramePointerShape(
                    buf_size,
                    shape_buf.as_mut_ptr().cast::<c_void>(),
                    &mut required,
                    &mut shape_info,
                )
            };
            if res.is_ok() {
                shape_buf.truncate(required as usize);
                pointer.shape_type = shape_info.Type;
                pointer.width = shape_info.Width;
                pointer.height = shape_info.Height;
                pointer.pitch = shape_info.Pitch;
                pointer.data = shape_buf;
            }
        }
    }

    /// Stage A (GPU-only, non-stalling): Acquire next DXGI frame, update pointer metadata,
    /// ensure reusable staging texture, submit `CopyResource(staging, desktop_tex)` to the GPU
    /// command buffer, and release the DXGI frame immediately — WITHOUT blocking on `Map()`!
    ///
    /// Returns `Ok(Some(cached_frame))` if `last_frame` was reused directly, or
    /// `Ok(None)` when fresh pixels have been queued into `self.staging` ready for `readback_staging()`.
    fn acquire_to_staging(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        include_cursor: bool,
        timeout_ms: u32,
    ) -> Result<Option<BgraFrame>, DuplAcquireErr> {
        use std::time::{Duration, Instant};

        let dupl = self
            .duplication
            .as_ref()
            .ok_or(DuplAcquireErr::AccessLost)?
            .clone();

        let deadline = if timeout_ms > 0 {
            Some(Instant::now() + Duration::from_millis(timeout_ms as u64))
        } else {
            None
        };

        for attempt in 0..3 {
            let wait_ms = match deadline {
                None => 0,
                Some(dl) => {
                    if attempt == 0 {
                        timeout_ms
                    } else {
                        let now = Instant::now();
                        if now >= dl {
                            0
                        } else {
                            (dl - now).as_millis().max(1) as u32
                        }
                    }
                }
            };

            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource_opt: Option<IDXGIResource> = None;

            let hr = unsafe {
                dupl.AcquireNextFrame(wait_ms, &mut frame_info, &mut resource_opt)
            };

            match hr {
                Ok(()) => {
                    let _release_guard = ReleaseFrameGuard(dupl.clone());
                    Self::update_pointer_metadata(&dupl, &mut self.pointer, &frame_info);

                    // Skip pure pointer-only packets on attempt 0/1 if budget remains,
                    // otherwise accept the full desktop texture.
                    let has_image = frame_info.LastPresentTime != 0
                        || frame_info.AccumulatedFrames > 0
                        || attempt >= 2;

                    if !has_image {
                        continue;
                    }

                    let resource = resource_opt.ok_or_else(|| {
                        DuplAcquireErr::Fatal("AcquireNextFrame returned null resource".into())
                    })?;
                    let desktop_tex: ID3D11Texture2D = resource.cast().map_err(|e| {
                        DuplAcquireErr::Fatal(format!("QI ID3D11Texture2D failed: {e}"))
                    })?;

                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe {
                        desktop_tex.GetDesc(&mut desc);
                    }
                    if desc.Width == 0 || desc.Height == 0 {
                        return Err(DuplAcquireErr::Fatal(
                            "DXGI desktop texture has zero dimensions".into(),
                        ));
                    }

                    let _ = self.ensure_staging(device, &desc)?;
                    let staging = self.staging.as_ref().unwrap();

                    unsafe {
                        context.CopyResource(staging, &desktop_tex);
                    }
                    return Ok(None);
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if let Some(cached) = self.last_frame.clone() {
                        return Ok(Some(
                            self.apply_optional_cursor_cached(cached, include_cursor),
                        ));
                    }
                    return Err(DuplAcquireErr::TimeoutNoFrameYet);
                }
                Err(e)
                    if e.code() == DXGI_ERROR_ACCESS_LOST
                        || e.code() == DXGI_ERROR_INVALID_CALL =>
                {
                    return Err(DuplAcquireErr::AccessLost);
                }
                Err(e)
                    if e.code() == DXGI_ERROR_DEVICE_REMOVED
                        || e.code() == DXGI_ERROR_DEVICE_RESET =>
                {
                    return Err(DuplAcquireErr::DeviceLost);
                }
                Err(e) => {
                    return Err(DuplAcquireErr::Fatal(format!(
                        "AcquireNextFrame failed: {e}"
                    )));
                }
            }
        }

        if let Some(cached) = self.last_frame.clone() {
            Ok(Some(
                self.apply_optional_cursor_cached(cached, include_cursor),
            ))
        } else {
            Err(DuplAcquireErr::TimeoutNoFrameYet)
        }
    }

    /// Stage B (CPU readback): `Map(staging)` -> fused 64-bit single-pass opaque readback ->
    /// `Unmap(staging)` -> optional in-place cursor compositing.
    fn readback_staging(
        &mut self,
        context: &ID3D11DeviceContext,
        monitor: &MonitorInfo,
        hdr_filter: HdrFilterMode,
        include_cursor: bool,
    ) -> Result<BgraFrame, DuplAcquireErr> {
        let staging = self
            .staging
            .as_ref()
            .ok_or_else(|| DuplAcquireErr::Fatal("staging texture missing".into()))?
            .clone();
        let width = self.staging_w;
        let height = self.staging_h;
        let format = self.staging_fmt;

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.map_err(
            |e| {
                if e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET {
                    DuplAcquireErr::DeviceLost
                } else {
                    DuplAcquireErr::Fatal(format!("Map(staging) failed: {e}"))
                }
            },
        )?;

        let (mut pixels, hdr_applied) = {
            let _unmap = UnmapGuard(context, &staging);
            // SAFETY: The staging descriptor matches this mapping. All scoped row workers
            // finish before readback returns and the guard unmaps the texture.
            unsafe { readback_mapped_pixels(&mapped, width, height, format, hdr_filter) }
        };

        let stride = width * 4;
        let origin = monitor.bounds.origin();

        let cursor_composited = if include_cursor {
            self.composite_cursor_in_place(&mut pixels, width, height, stride, origin)
        } else {
            false
        };

        let mut frame = BgraFrame::from_vec(width, height, stride, pixels)
            .ok_or_else(|| DuplAcquireErr::Fatal("failed to construct BgraFrame".into()))?;
        frame.origin = origin;
        frame.dpi_scale = monitor.scale_factor();
        frame.hdr_applied = hdr_applied;

        if cursor_composited {
            self.last_frame = None;
        } else {
            self.last_frame = Some(frame.clone());
        }
        Ok(frame)
    }

    fn acquire_frame(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        monitor: &MonitorInfo,
        hdr_filter: HdrFilterMode,
        include_cursor: bool,
        timeout_ms: u32,
    ) -> Result<BgraFrame, DuplAcquireErr> {
        if let Some(cached) = self.acquire_to_staging(device, context, include_cursor, timeout_ms)? {
            return Ok(cached);
        }
        self.readback_staging(context, monitor, hdr_filter, include_cursor)
    }

    /// Composite cursor directly into an owned BGRA buffer ONLY if the cursor intersects this
    /// monitor. Returns `true` if cursor pixels were written, `false` if untouched.
    fn composite_cursor_in_place(
        &self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        stride: u32,
        origin: PhysicalPoint,
    ) -> bool {
        if self.pointer.has_shape() {
            if self.pointer.intersects_frame(width, height) {
                self.pointer
                    .composite_onto_bgra(pixels, width, height, stride);
                return true;
            }
            return false;
        }
        if win32_cursor_intersects_frame(width, height, origin) {
            composite_win32_cursor_onto_bgra(pixels, width, height, stride, origin);
            return true;
        }
        false
    }

    /// Apply optional cursor to a cached `last_frame`, skipping any allocation on monitors
    /// that do not intersect the cursor (4 of 5 displays on a 5-monitor setup!).
    fn apply_optional_cursor_cached(
        &mut self,
        mut frame: BgraFrame,
        include_cursor: bool,
    ) -> BgraFrame {
        if !include_cursor {
            return frame;
        }
        let cursor_hits = if self.pointer.has_shape() {
            self.pointer.intersects_frame(frame.width, frame.height)
        } else {
            win32_cursor_intersects_frame(frame.width, frame.height, frame.origin)
        };
        if !cursor_hits {
            return frame;
        }

        // Drop our own cache ref first so `Arc::get_mut` can mutate in place with 0 bytes cloned
        // whenever no external caller still holds the previous frame!
        self.last_frame = None;
        if let Some(buf) = std::sync::Arc::get_mut(&mut frame.data) {
            let _ = self.composite_cursor_in_place(
                buf,
                frame.width,
                frame.height,
                frame.stride,
                frame.origin,
            );
            return frame;
        }

        // Copy-on-write fallback ONLY when external caller still shares `frame.data`.
        let mut owned = frame.data.to_vec();
        let _ = self.composite_cursor_in_place(
            &mut owned,
            frame.width,
            frame.height,
            frame.stride,
            frame.origin,
        );
        let mut out = BgraFrame::from_vec(frame.width, frame.height, frame.stride, owned)
            .unwrap_or(frame.clone());
        out.origin = frame.origin;
        out.dpi_scale = frame.dpi_scale;
        out.hdr_applied = frame.hdr_applied;
        out
    }
}

/// # Safety
/// A non-null mapping must remain readable for the active pixels of each row at
/// `RowPitch` intervals for the duration of this call, with the given texture format.
unsafe fn readback_mapped_pixels(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    hdr_filter: HdrFilterMode,
) -> (Vec<u8>, bool) {
    let w = width as usize;
    let h = height as usize;
    let out_stride = w * 4;
    let total_bytes = out_stride * h;
    if mapped.pData.is_null() {
        return (vec![0u8; total_bytes], false);
    }

    let src_pitch = mapped.RowPitch as usize;
    let src_base = mapped.pData as *const u8;

    match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => {
            if src_pitch >= out_stride {
                let mut out: Vec<u8> = Vec::with_capacity(total_bytes);
                let spare = &mut out.spare_capacity_mut()[..total_bytes];
                // Parallelize 4K+ (> 4M px) readback + soft page faults across 4 CPU cores
                // without oversubscribing when capturing multiple 1080p outputs concurrently!
                if w * h >= 4_000_000 && h >= 8 {
                    let threads = 4usize;
                    let rows_per_band = h.div_ceil(threads);
                    let src_addr = src_base as usize;
                    std::thread::scope(|scope| {
                        for (band_idx, dst_band) in
                            spare.chunks_mut(rows_per_band * out_stride).enumerate()
                        {
                            let y_start = band_idx * rows_per_band;
                            let band_rows = dst_band.len() / out_stride;
                            scope.spawn(move || {
                                let base = src_addr as *const u8;
                                for local_y in 0..band_rows {
                                    let y = y_start + local_y;
                                    let src = unsafe {
                                        std::slice::from_raw_parts(
                                            base.add(y * src_pitch),
                                            out_stride,
                                        )
                                    };
                                    copy_bgra_opaque_into(
                                        src,
                                        &mut dst_band
                                            [local_y * out_stride..(local_y + 1) * out_stride],
                                    );
                                }
                            });
                        }
                    });
                } else {
                    for y in 0..h {
                        let src = unsafe {
                            std::slice::from_raw_parts(src_base.add(y * src_pitch), out_stride)
                        };
                        copy_bgra_opaque_into(
                            src,
                            &mut spare[y * out_stride..(y + 1) * out_stride],
                        );
                    }
                }
                // SAFETY: Every row in `0..h` has been initialized by `copy_bgra_opaque_into`.
                unsafe {
                    out.set_len(total_bytes);
                }
                (out, false)
            } else {
                (vec![0u8; total_bytes], false)
            }
        }
        DXGI_FORMAT_R8G8B8A8_UNORM => {
            let mut out = vec![0u8; total_bytes];
            if src_pitch >= out_stride {
                for y in 0..h {
                    let src = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), out_stride)
                    };
                    let dst = &mut out[y * out_stride..(y + 1) * out_stride];
                    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                        d[3] = 255;
                    }
                }
            }
            (out, false)
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R10G10B10A2_UNORM => {
            let row_bytes = if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                w * 8
            } else {
                out_stride
            };
            if src_pitch < row_bytes || total_bytes == 0 {
                return (vec![0u8; total_bytes], true);
            }
            // Borrow only active bytes. Padding (including after the last row) need not
            // be initialized, and no raw mapping pointer crosses a thread boundary.
            let rows: Vec<_> = (0..h)
                .map(|y| unsafe {
                    std::slice::from_raw_parts(src_base.add(y * src_pitch), row_bytes)
                })
                .collect();
            (hdr::convert(&rows, w, format, hdr_filter), true)
        }
        _ => {
            // Fallback raw 32-bit copy if an exotic 4-byte format ever appears.
            if src_pitch >= out_stride {
                let mut out: Vec<u8> = Vec::with_capacity(total_bytes);
                let spare = &mut out.spare_capacity_mut()[..total_bytes];
                for y in 0..h {
                    let src = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), out_stride)
                    };
                    copy_bgra_opaque_into(
                        src,
                        &mut spare[y * out_stride..(y + 1) * out_stride],
                    );
                }
                // SAFETY: Every row in `0..h` has been initialized by `copy_bgra_opaque_into`.
                unsafe {
                    out.set_len(total_bytes);
                }
                (out, false)
            } else {
                (vec![0u8; total_bytes], false)
            }
        }
    }
}

#[derive(Clone)]
struct SharedD3d11 {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
}

// SAFETY: `device` has `ID3D11Multithread::SetMultithreadProtected(true)` enabled on creation,
// so concurrent `CreateTexture2D` / `CopyResource` / `Map` / `Unmap` on distinct staging textures
// across per-output worker threads are serialized safely by the D3D11 runtime while CPU pixel
// readback runs 100% in parallel across cores.
unsafe impl Send for SharedD3d11 {}
unsafe impl Sync for SharedD3d11 {}

// SAFETY: Each `OutputDuplicator` owns a unique output's `IDXGIOutputDuplication` and staging
// texture, moved exclusively to a single scoped worker thread during parallel multi-output capture.
unsafe impl Send for OutputDuplicator {}

#[derive(Clone)]
struct SharedWgcDevice {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
}

// SAFETY: `device` has `ID3D11Multithread::SetMultithreadProtected(true)` enabled on creation,
// and `IDirect3DDevice` wraps the free-threaded MTA WinRT Direct3D device.
unsafe impl Send for SharedWgcDevice {}
unsafe impl Sync for SharedWgcDevice {}

fn live_cursor_point() -> Option<PhysicalPoint> {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        Some(PhysicalPoint::new(pt.x, pt.y))
    } else {
        None
    }
}

fn fallback_capture_static_monitor(
    mon: &MonitorInfo,
    engine_mode: CaptureEngineMode,
    warm_wgc: Option<&SharedWgcDevice>,
    include_cursor: bool,
) -> Result<CapturedMonitor, CaptureError> {
    // Fast parallel GDI BitBlt for static SDR monitors in `Auto` mode (~4–10 ms, zero WGC
    // frame-arrival wait, zero cold D3D11Device / WinRT overhead).
    if engine_mode == CaptureEngineMode::Auto && !mon.is_hdr {
        if let Ok(cm) = capture_monitor_gdi(mon, include_cursor) {
            return Ok(cm);
        }
    }

    // HDR displays or explicit `PerformanceDxgiWgc` mode (or if GDI failed):
    // reuse the warm adapter `ID3D11Device` + `IDirect3DDevice` (NEVER spawn a cold device!).
    let wgc_res = if let Some(shared) = warm_wgc {
        capture_monitor_wgc_with_device(
            mon,
            &shared.device,
            &shared.context,
            &shared.winrt_device,
            include_cursor,
        )
    } else {
        capture_monitor_wgc(mon, include_cursor)
    };
    if let Ok(frame) = wgc_res {
        return Ok(CapturedMonitor {
            monitor: mon.clone(),
            frame,
        });
    }

    capture_monitor_gdi(mon, include_cursor)
}

struct AdapterPool {
    adapter_index: u32,
    adapter: IDXGIAdapter1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: Option<IDirect3DDevice>,
    outputs: HashMap<u32, OutputDuplicator>,
}

// SAFETY: Each `AdapterPool` owns an independent D3D11 device + immediate context + DXGI
// output duplications bound to a distinct GPU adapter. When capturing multiple GPUs in parallel
// via `std::thread::scope`, each worker thread holds exclusive `&mut AdapterPool` access so
// no immediate context is ever accessed concurrently from two threads.
unsafe impl Send for AdapterPool {}

impl AdapterPool {
    fn create(adapter_index: u32) -> Result<Self, CaptureError> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
            .map_err(|e| CaptureError::Dxgi(format!("CreateDXGIFactory1 failed: {e}")))?;
        let adapter = unsafe { factory.EnumAdapters1(adapter_index) }.map_err(|e| {
            CaptureError::Dxgi(format!("EnumAdapters1({adapter_index}) failed: {e}"))
        })?;
        let base_adapter: IDXGIAdapter = adapter
            .cast()
            .map_err(|e| CaptureError::Dxgi(format!("cast IDXGIAdapter failed: {e}")))?;

        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;

        // CRITICAL: Must pass D3D_DRIVER_TYPE_UNKNOWN when supplying an explicit IDXGIAdapter!
        unsafe {
            D3D11CreateDevice(
                &base_adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| {
            CaptureError::Dxgi(format!(
                "D3D11CreateDevice(adapter={adapter_index}) failed: {e}"
            ))
        })?;

        let device = device.ok_or_else(|| CaptureError::Dxgi("null ID3D11Device".into()))?;
        let context =
            context.ok_or_else(|| CaptureError::Dxgi("null ID3D11DeviceContext".into()))?;

        // Enable D3D11 multithread protection because `AdapterPool` is created inside scoped
        // worker threads, parked on the caller thread (`park_warm`), and reused on subsequent
        // scoped worker threads across warm re-captures!
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        Ok(Self {
            adapter_index,
            adapter,
            device,
            context,
            winrt_device: None,
            outputs: HashMap::new(),
        })
    }

    fn get_or_init_wgc_device(&mut self) -> Option<SharedWgcDevice> {
        if self.winrt_device.is_none() {
            self.winrt_device = create_winrt_device_from_d3d11(&self.device).ok();
        }
        self.winrt_device.as_ref().map(|wd| SharedWgcDevice {
            device: self.device.clone(),
            context: self.context.clone(),
            winrt_device: wd.clone(),
        })
    }

    fn park_warm(&mut self) {
        for dupl in self.outputs.values_mut() {
            dupl.park_warm();
        }
    }

    fn release_all(&mut self) {
        self.outputs.clear();
        self.winrt_device = None;
        unsafe {
            self.context.ClearState();
            self.context.Flush();
            if let Ok(dxgi3) = self.device.cast::<IDXGIDevice3>() {
                dxgi3.Trim();
            }
        }
    }

    fn recreate_device(&mut self) -> Result<(), CaptureError> {
        self.release_all();
        let fresh = Self::create(self.adapter_index)?;
        *self = fresh;
        Ok(())
    }

    /// Capture multiple outputs belonging to this GPU adapter **truly concurrently** across
    /// per-output worker threads (leveraging `ID3D11Multithread::SetMultithreadProtected(true)`):
    /// 1. Stage 1: Open/ensure `IDXGIOutputDuplication` for ALL target outputs upfront (~1–2 ms)
    ///    so DWM initializes every output simultaneously in `dwm.exe`.
    /// 2. Stage 2: Move each distinct `OutputDuplicator` to its own scoped worker thread:
    ///    - Try non-blocking `AcquireNextFrame(0)` FIRST (0 ms stall!).
    ///    - If awaiting initial DWM handoff, wait on this output's own kernel event up to `24 ms`
    ///      (wakes immediately in ~2–8 ms — ZERO round-robin / sequential stalls!).
    ///    - Submit `CopyResource(staging, desktop_tex)` + `Flush()` + `ReleaseFrame()`, then
    ///      `Map` + fused 64-bit single-pass readback ALL outputs in parallel across CPU cores!
    fn capture_outputs_pipelined(
        &mut self,
        monitors: Vec<(usize, MonitorInfo)>,
        hdr_filter: HdrFilterMode,
        include_cursor: bool,
    ) -> Vec<(usize, Option<CapturedMonitor>, Option<MonitorInfo>)> {
        const INITIAL_HANDOFF_WAIT_MS: u32 = 32;

        // Stage 1: Open/ensure IDXGIOutputDuplication for ALL outputs upfront (~1–2 ms total)
        // so DWM prepares initial frames for every display simultaneously.
        let mut work_items: Vec<(usize, MonitorInfo, Option<OutputDuplicator>)> =
            Vec::with_capacity(monitors.len());
        for (orig_idx, mon) in monitors {
            let out_idx = mon.output_index;
            let dupl_opt = if let Some(mut dupl) = self.outputs.remove(&out_idx) {
                if dupl
                    .ensure_duplication(&self.device, &self.adapter, out_idx, mon.is_hdr)
                    .is_ok()
                {
                    Some(dupl)
                } else {
                    // Put back to preserve warm staging even if duplication temporarily failed.
                    self.outputs.insert(out_idx, dupl);
                    None
                }
            } else {
                OutputDuplicator::create(&self.device, &self.adapter, out_idx, mon.is_hdr).ok()
            };
            work_items.push((orig_idx, mon, dupl_opt));
        }

        let shared = SharedD3d11 {
            device: self.device.clone(),
            context: self.context.clone(),
        };

        // Stage 2: Acquire + GPU `CopyResource(staging, desktop_tex)` + `ReleaseFrame()`
        // concurrently across ALL outputs — NEVER calling blocking `Map()` inside this stage so
        // no output holds the D3D11 multithread critical section while others enqueue CopyResource!
        let staged_items: Vec<(
            usize,
            MonitorInfo,
            Option<OutputDuplicator>,
            Result<Option<BgraFrame>, DuplAcquireErr>,
        )> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(work_items.len());
            for (orig_idx, mon, dupl_opt) in work_items {
                let d3d = shared.clone();
                handles.push(scope.spawn(move || {
                    let d3d = d3d;
                    let Some(mut dupl) = dupl_opt else {
                        return (orig_idx, mon, None, Err(DuplAcquireErr::AccessLost));
                    };

                    // First try non-blocking `AcquireNextFrame(0)` (0 ms stall); if freshly opened
                    // and awaiting DWM's initial handoff, wait on this output's own kernel event!
                    let mut stage_res =
                        dupl.acquire_to_staging(&d3d.device, &d3d.context, include_cursor, 0);
                    if matches!(stage_res, Err(DuplAcquireErr::TimeoutNoFrameYet)) {
                        stage_res = dupl.acquire_to_staging(
                            &d3d.device,
                            &d3d.context,
                            include_cursor,
                            INITIAL_HANDOFF_WAIT_MS,
                        );
                    }
                    (orig_idx, mon, Some(dupl), stage_res)
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().expect("dxgi output worker panicked"))
                .collect()
        });

        // Stage 3: Single GPU Flush so all queued DMAs finish together, then Map + fused 64-bit
        // single-pass readback for every staged output (4K frames parallelize across 4 CPU cores!).
        let has_staged = staged_items
            .iter()
            .any(|(_, _, _, res)| matches!(res, Ok(None)));
        if has_staged {
            unsafe {
                self.context.Flush();
            }
        }

        let mut device_lost = false;
        let mut out = Vec::with_capacity(staged_items.len());
        let mut retry_access_lost: Vec<(usize, MonitorInfo)> = Vec::new();

        for (orig_idx, mon, dupl_opt, res) in staged_items {
            let out_idx = mon.output_index;
            if let Some(dupl) = dupl_opt {
                self.outputs.insert(out_idx, dupl);
            }
            match res {
                Ok(Some(cached_frame)) => {
                    out.push((
                        orig_idx,
                        Some(CapturedMonitor {
                            monitor: mon,
                            frame: cached_frame,
                        }),
                        None,
                    ));
                }
                Ok(None) => {
                    let rb_res = self
                        .outputs
                        .get_mut(&out_idx)
                        .ok_or(DuplAcquireErr::AccessLost)
                        .and_then(|dupl| {
                            dupl.readback_staging(&self.context, &mon, hdr_filter, include_cursor)
                        });
                    match rb_res {
                        Ok(frame) => {
                            out.push((
                                orig_idx,
                                Some(CapturedMonitor {
                                    monitor: mon,
                                    frame,
                                }),
                                None,
                            ));
                        }
                        Err(DuplAcquireErr::DeviceLost) => {
                            device_lost = true;
                            out.push((orig_idx, None, Some(mon)));
                        }
                        Err(_) => {
                            out.push((orig_idx, None, Some(mon)));
                        }
                    }
                }
                Err(DuplAcquireErr::AccessLost) => {
                    if let Some(d) = self.outputs.get_mut(&out_idx) {
                        d.park_warm();
                    }
                    retry_access_lost.push((orig_idx, mon));
                }
                Err(DuplAcquireErr::DeviceLost) => {
                    device_lost = true;
                    out.push((orig_idx, None, Some(mon)));
                }
                Err(_) => {
                    out.push((orig_idx, None, Some(mon)));
                }
            }
        }

        if device_lost {
            let _ = self.recreate_device();
        } else if !retry_access_lost.is_empty() {
            for (orig_idx, mon) in retry_access_lost {
                if let Ok(frame) =
                    self.capture_output(&mon, hdr_filter, include_cursor, INITIAL_HANDOFF_WAIT_MS)
                {
                    out.push((
                        orig_idx,
                        Some(CapturedMonitor {
                            monitor: mon,
                            frame,
                        }),
                        None,
                    ));
                } else {
                    out.push((orig_idx, None, Some(mon)));
                }
            }
        }

        out
    }

    fn capture_output(
        &mut self,
        monitor: &MonitorInfo,
        hdr_filter: HdrFilterMode,
        include_cursor: bool,
        timeout_ms: u32,
    ) -> Result<BgraFrame, CaptureError> {
        let out_idx = monitor.output_index;

        for retry in 0..2 {
            if let Some(dupl) = self.outputs.get_mut(&out_idx) {
                dupl.ensure_duplication(&self.device, &self.adapter, out_idx, monitor.is_hdr)?;
            } else {
                let dupl = OutputDuplicator::create(
                    &self.device,
                    &self.adapter,
                    out_idx,
                    monitor.is_hdr,
                )?;
                self.outputs.insert(out_idx, dupl);
            }

            let res = {
                let dupl = self.outputs.get_mut(&out_idx).unwrap();
                dupl.acquire_frame(
                    &self.device,
                    &self.context,
                    monitor,
                    hdr_filter,
                    include_cursor,
                    timeout_ms,
                )
            };

            match res {
                Ok(frame) => return Ok(frame),
                Err(DuplAcquireErr::AccessLost) if retry == 0 => {
                    tracing::debug!(
                        adapter = self.adapter_index,
                        output = out_idx,
                        "DXGI_ERROR_ACCESS_LOST — recreating output duplication (preserving staging)"
                    );
                    if let Some(dupl) = self.outputs.get_mut(&out_idx) {
                        dupl.park_warm();
                    }
                    continue;
                }
                Err(DuplAcquireErr::DeviceLost) if retry == 0 => {
                    tracing::warn!(
                        adapter = self.adapter_index,
                        "DXGI device removed/reset — recreating D3D11 adapter pool"
                    );
                    self.recreate_device()?;
                    continue;
                }
                Err(DuplAcquireErr::TimeoutNoFrameYet) => {
                    return Err(CaptureError::Dxgi(format!(
                        "DXGI_ERROR_WAIT_TIMEOUT on cold output {} ({})",
                        out_idx, monitor.device_name
                    )));
                }
                Err(DuplAcquireErr::AccessLost) => {
                    return Err(CaptureError::Dxgi(format!(
                        "DXGI_ERROR_ACCESS_LOST persisted on {}",
                        monitor.device_name
                    )));
                }
                Err(DuplAcquireErr::DeviceLost) => {
                    return Err(CaptureError::Dxgi(format!(
                        "DXGI device lost on adapter {}",
                        self.adapter_index
                    )));
                }
                Err(DuplAcquireErr::Fatal(msg)) => {
                    return Err(CaptureError::Dxgi(msg));
                }
            }
        }

        Err(CaptureError::Dxgi(format!(
            "DXGI capture retries exhausted for {}",
            monitor.device_name
        )))
    }
}

// ============================================================================
// Pure Cross-Monitor Stitching Helper (Negative-Coord & Multi-GPU Safe)
// ============================================================================

/// Stitch one or more captured monitor frames into an arbitrary virtual-desktop `PhysicalRect`
/// (supports negative X/Y coordinates, non-rectangular multi-GPU layouts, and dead-space overhangs).
pub fn stitch_monitors_into_region(
    rect: PhysicalRect,
    monitors: &[CapturedMonitor],
) -> Result<BgraFrame, CaptureError> {
    if rect.is_empty() {
        return Err(CaptureError::Other("capture region is empty".into()));
    }
    if monitors.is_empty() {
        return Err(CaptureError::MonitorNotFound(format!(
            "no monitors intersect region {:?}",
            rect
        )));
    }

    // Fast path: single monitor completely covers `rect`.
    if monitors.len() == 1 {
        let cm = &monitors[0];
        if let Some(inter) = cm.monitor.bounds.intersection(rect) {
            if inter == rect {
                let local = PhysicalRect::new(
                    rect.x - cm.monitor.bounds.x,
                    rect.y - cm.monitor.bounds.y,
                    rect.width,
                    rect.height,
                );
                if let Some(mut cropped) = cm.frame.crop(local) {
                    cropped.origin = rect.origin();
                    cropped.dpi_scale = cm.monitor.scale_factor();
                    cropped.hdr_applied = cm.frame.hdr_applied;
                    return Ok(cropped);
                }
            }
        }
    }

    let out_stride = rect
        .width
        .checked_mul(4)
        .ok_or_else(|| CaptureError::Other("region width overflow".into()))?;
    let total_bytes = (out_stride as usize)
        .checked_mul(rect.height as usize)
        .ok_or_else(|| CaptureError::Other("region buffer size overflow".into()))?;

    // Initialize dead space outside active displays to opaque black BGRA (0, 0, 0, 255).
    let mut out = vec![0u8; total_bytes];
    force_opaque_alpha(&mut out);

    let mut best_area: u64 = 0;
    let mut dpi_scale = 1.0f32;
    let mut hdr_applied = false;
    let mut copied_any = false;

    for cm in monitors {
        let Some(inter) = cm.monitor.bounds.intersection(rect) else {
            continue;
        };
        let area = inter.size().area();
        if area > best_area {
            best_area = area;
            dpi_scale = cm.monitor.scale_factor();
        }
        hdr_applied |= cm.frame.hdr_applied;

        let src_x = (inter.x - cm.monitor.bounds.x) as u32;
        let src_y = (inter.y - cm.monitor.bounds.y) as u32;
        let dst_x = (inter.x - rect.x) as u32;
        let dst_y = (inter.y - rect.y) as u32;

        // Guard against any minor dimension mismatch between monitor bounds and captured frame.
        let copy_w = inter.width.min(cm.frame.width.saturating_sub(src_x));
        let copy_h = inter.height.min(cm.frame.height.saturating_sub(src_y));
        if copy_w == 0 || copy_h == 0 {
            continue;
        }
        copied_any = true;

        let row_bytes = (copy_w as usize) * 4;
        for row in 0..copy_h as usize {
            let s_off = ((src_y as usize) + row) * (cm.frame.stride as usize)
                + (src_x as usize) * 4;
            let d_off =
                ((dst_y as usize) + row) * (out_stride as usize) + (dst_x as usize) * 4;
            out[d_off..d_off + row_bytes]
                .copy_from_slice(&cm.frame.data[s_off..s_off + row_bytes]);
        }
    }

    if !copied_any {
        return Err(CaptureError::MonitorNotFound(format!(
            "no captured monitor pixels intersect region {:?}",
            rect
        )));
    }

    let mut frame = BgraFrame::from_vec(rect.width, rect.height, out_stride, out)
        .ok_or_else(|| CaptureError::Other("failed to assemble stitched BgraFrame".into()))?;
    frame.origin = rect.origin();
    frame.dpi_scale = dpi_scale;
    frame.hdr_applied = hdr_applied;
    Ok(frame)
}

// ============================================================================
// Public `CaptureSession`
// ============================================================================

/// Multi-GPU capture session (DXGI Desktop Duplication primary -> WGC -> GDI `BitBlt` fallback).
///
/// Follows strict zero-idle-RAM discipline: `CaptureSession::new()` allocates NO D3D11/DXGI
/// objects. Resources are lazily created per GPU adapter on capture and torn down cleanly via
/// `release_resources()` and `Drop`.
pub struct CaptureSession {
    engine_mode: CaptureEngineMode,
    hdr_filter: HdrFilterMode,
    desktop: Option<VirtualDesktop>,
    adapters: HashMap<u32, AdapterPool>,
    /// Reusable per-monitor persistent GDI DIB surfaces (`device_name -> CachedGdiSurface`)
    /// for `< 15–25 ms` zero-stall parallel SDR captures without 35ms/monitor `DuplicateOutput` IPC.
    /// Dropped completely in `release_resources()`.
    gdi_surfaces: HashMap<String, CachedGdiSurface>,
}

impl CaptureSession {
    /// Create a dormant `CaptureSession` with zero GPU/COM allocations.
    pub fn new(engine_mode: CaptureEngineMode, hdr_filter: HdrFilterMode) -> Self {
        Self {
            engine_mode,
            hdr_filter,
            desktop: None,
            adapters: HashMap::new(),
            gdi_surfaces: HashMap::new(),
        }
    }

    pub fn engine_mode(&self) -> CaptureEngineMode {
        self.engine_mode
    }

    pub fn set_engine_mode(&mut self, mode: CaptureEngineMode) {
        if self.engine_mode != mode {
            self.engine_mode = mode;
            if mode == CaptureEngineMode::CompatibilityGdi {
                self.release_resources();
            }
        }
    }

    pub fn hdr_filter(&self) -> HdrFilterMode {
        self.hdr_filter
    }

    pub fn set_hdr_filter(&mut self, filter: HdrFilterMode) {
        self.hdr_filter = filter;
    }

    /// Returns `true` if any D3D11/DXGI adapter pools are currently resident in memory.
    pub fn has_active_gpu_resources(&self) -> bool {
        !self.adapters.is_empty()
    }

    /// Returns `true` if any `IDXGIOutputDuplication` handle is currently held open.
    pub fn has_active_duplications(&self) -> bool {
        self.adapters
            .values()
            .any(|pool| pool.outputs.values().any(|d| d.duplication.is_some()))
    }

    /// Returns `true` if any output duplicator currently holds a cached `last_frame` pixel buffer.
    pub fn has_cached_frames(&self) -> bool {
        self.adapters
            .values()
            .any(|pool| pool.outputs.values().any(|d| d.last_frame.is_some()))
    }

    /// Returns the number of warm reusable capture staging surfaces (DXGI staging textures +
    /// persistent SDR GDI DIB surfaces) retained across `park_warm()`.
    pub fn warm_staging_count(&self) -> usize {
        let dxgi_staging: usize = self
            .adapters
            .values()
            .map(|pool| pool.outputs.values().filter(|d| d.staging.is_some()).count())
            .sum();
        dxgi_staging + self.gdi_surfaces.len()
    }

    /// Return the cached `VirtualDesktop` topology if already enumerated.
    pub fn cached_desktop(&self) -> Option<&VirtualDesktop> {
        self.desktop.as_ref()
    }

    /// Invalidate cached desktop topology without tearing down warm D3D11 devices
    /// (call on `WM_DISPLAYCHANGE`).
    pub fn invalidate_desktop_topology(&mut self) {
        self.desktop = None;
    }

    /// Park the capture session in warm standby across the idle grace TTL:
    /// releases all `IDXGIOutputDuplication` handles (so fullscreen games & Windows 11 MPO run
    /// unhindered) and drops all cached `last_frame` CPU buffers (immediately freeing 100+ MiB
    /// RAM), while KEEPING per-adapter `ID3D11Device`, `ID3D11DeviceContext`, and reusable
    /// staging `ID3D11Texture2D` textures warm for instant `< 22 ms` re-trigger!
    pub fn park_warm(&mut self) {
        for pool in self.adapters.values_mut() {
            pool.park_warm();
        }
    }

    /// Re-enumerate virtual desktop topology (call after WM_DISPLAYCHANGE).
    pub fn refresh_monitors(&mut self) -> Result<&VirtualDesktop, CaptureError> {
        let vd = enumerate_virtual_desktop()?;
        self.desktop = Some(vd);
        Ok(self.desktop.as_ref().unwrap())
    }

    fn ensure_desktop(&mut self) -> Result<VirtualDesktop, CaptureError> {
        if let Some(ref vd) = self.desktop {
            return Ok(vd.clone());
        }
        let vd = enumerate_virtual_desktop()?;
        self.desktop = Some(vd.clone());
        Ok(vd)
    }

    fn capture_monitor_with_warm_gdi(
        &mut self,
        monitor: &MonitorInfo,
        include_cursor: bool,
    ) -> Result<CapturedMonitor, CaptureError> {
        let key = monitor.device_name.clone();
        if let Some(surface) = self.gdi_surfaces.get_mut(&key) {
            return surface.capture_monitor(monitor, include_cursor);
        }
        let mut surface = CachedGdiSurface::new(monitor.bounds.width, monitor.bounds.height)?;
        let res = surface.capture_monitor(monitor, include_cursor);
        if res.is_ok() {
            self.gdi_surfaces.insert(key, surface);
        }
        res
    }

    /// Capture a single monitor using the configured engine pipeline:
    /// non-blocking DXGI `AcquireNextFrame(0)` first (with short <= 24 ms kernel-event wait for
    /// initial DWM handoff) -> fast warm-device WGC (`45 ms`) / warm-DIB GDI fallback!
    fn capture_single_monitor(
        &mut self,
        monitor: &MonitorInfo,
        include_cursor: bool,
    ) -> Result<CapturedMonitor, CaptureError> {
        if self.engine_mode == CaptureEngineMode::CompatibilityGdi
            || monitor.adapter_index == NO_DXGI_INDEX
            || monitor.output_index == NO_DXGI_INDEX
        {
            return self
                .capture_monitor_with_warm_gdi(monitor, include_cursor)
                .or_else(|_| capture_monitor_gdi(monitor, include_cursor));
        }

        // Primary: Pipelined DXGI Desktop Duplication (non-blocking AcquireNextFrame(0) first,
        // then single short kernel-event wait <= 24 ms — wakes in ~2–8 ms with GPU DMA readback!).
        let dxgi_res = (|| -> Result<BgraFrame, CaptureError> {
            let idx = monitor.adapter_index;
            if !self.adapters.contains_key(&idx) {
                let pool = AdapterPool::create(idx)?;
                self.adapters.insert(idx, pool);
            }
            let pool = self.adapters.get_mut(&idx).unwrap();
            // Non-blocking 0ms attempt first; if freshly opened, one short 24ms kernel-event wait.
            match pool.capture_output(monitor, self.hdr_filter, include_cursor, 0) {
                Ok(frame) => Ok(frame),
                Err(_) => pool.capture_output(monitor, self.hdr_filter, include_cursor, 24),
            }
        })();

        match dxgi_res {
            Ok(frame) => Ok(CapturedMonitor {
                monitor: monitor.clone(),
                frame,
            }),
            Err(dxgi_err) => {
                tracing::debug!(
                    display = %monitor.device_name,
                    %dxgi_err,
                    "DXGI capture fell back to static path"
                );
                if self.engine_mode == CaptureEngineMode::Auto && !monitor.is_hdr {
                    if let Ok(cm) = self.capture_monitor_with_warm_gdi(monitor, include_cursor) {
                        return Ok(cm);
                    }
                }
                let warm_wgc = self
                    .adapters
                    .get_mut(&monitor.adapter_index)
                    .and_then(|pool| pool.get_or_init_wgc_device());
                fallback_capture_static_monitor(
                    monitor,
                    self.engine_mode,
                    warm_wgc.as_ref(),
                    include_cursor,
                )
            }
        }
    }

    /// Capture a slice of monitors, prioritizing the cursor monitor first:
    /// - All DXGI adapters run concurrently via `std::thread::scope` using two-stage pipelined
    ///   `DuplicateOutput` + non-blocking `AcquireNextFrame(0)` sweep + ONE shared short deadline
    ///   (`<= 28 ms`), capturing all 5 monitors via GPU DMA readback in `< 35–55 ms`!
    /// - Any monitor that still timed out / failed DXGI falls back concurrently (reusing warm
    ///   adapter `ID3D11Device` + `IDirect3DDevice` for WGC `45 ms` or parallel warm-DIB GDI)!
    fn capture_monitor_subset(
        &mut self,
        targets: &[MonitorInfo],
        include_cursor: bool,
    ) -> Result<Vec<CapturedMonitor>, CaptureError> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }

        if targets.len() == 1 {
            return Ok(vec![self.capture_single_monitor(&targets[0], include_cursor)?]);
        }

        let cursor_pt = live_cursor_point();

        let mut by_adapter: BTreeMap<u32, Vec<(usize, MonitorInfo)>> = BTreeMap::new();
        let mut fast_gdi: Vec<(usize, MonitorInfo, Option<CachedGdiSurface>)> = Vec::new();
        for (i, m) in targets.iter().enumerate() {
            if self.engine_mode == CaptureEngineMode::CompatibilityGdi
                || m.adapter_index == NO_DXGI_INDEX
                || m.output_index == NO_DXGI_INDEX
            {
                let surface = self.gdi_surfaces.remove(&m.device_name);
                fast_gdi.push((i, m.clone(), surface));
            } else {
                by_adapter
                    .entry(m.adapter_index)
                    .or_default()
                    .push((i, m.clone()));
            }
        }

        // Prioritize the monitor containing the live cursor (then primary monitor) first!
        fast_gdi.sort_by_key(|(_, m, _)| {
            let has_cursor = cursor_pt.is_some_and(|pt| m.bounds.contains(pt));
            (!has_cursor, !m.is_primary)
        });
        for list in by_adapter.values_mut() {
            list.sort_by_key(|(_, m)| {
                let has_cursor = cursor_pt.is_some_and(|pt| m.bounds.contains(pt));
                (!has_cursor, !m.is_primary)
            });
        }

        let hdr_filter = self.hdr_filter;
        let engine_mode = self.engine_mode;
        let mut indexed_results: Vec<Option<CapturedMonitor>> = vec![None; targets.len()];
        let mut fallbacks: Vec<(usize, MonitorInfo)> = Vec::new();

        // Phase 1: Pipelined DXGI (`DuplicateOutput` all upfront -> `AcquireNextFrame(0)` sweep ->
        // shared 28 ms kernel-event budget) across ALL GPU adapters AND non-DXGI GDI displays in parallel!
        let mut work_groups: Vec<(u32, Option<AdapterPool>, Vec<(usize, MonitorInfo)>)> =
            by_adapter
                .into_iter()
                .map(|(adapter_idx, list)| (adapter_idx, self.adapters.remove(&adapter_idx), list))
                .collect();

        let (group_outputs, gdi_outputs): (
            Vec<(
                u32,
                Option<AdapterPool>,
                Vec<(usize, Option<CapturedMonitor>, Option<MonitorInfo>)>,
            )>,
            Vec<(
                usize,
                MonitorInfo,
                Option<CachedGdiSurface>,
                Result<CapturedMonitor, CaptureError>,
            )>,
        ) = std::thread::scope(|scope| {
            let mut adapter_handles = Vec::with_capacity(work_groups.len());
            for (adapter_idx, mut pool_opt, list) in work_groups.drain(..) {
                adapter_handles.push(scope.spawn(move || {
                    if pool_opt.is_none() {
                        if let Ok(p) = AdapterPool::create(adapter_idx) {
                            pool_opt = Some(p);
                        }
                    }
                    let out = if let Some(ref mut pool) = pool_opt {
                        pool.capture_outputs_pipelined(list, hdr_filter, include_cursor)
                    } else {
                        list.into_iter()
                            .map(|(orig_idx, mon)| (orig_idx, None, Some(mon)))
                            .collect()
                    };
                    (adapter_idx, pool_opt, out)
                }));
            }

            let mut gdi_handles = Vec::with_capacity(fast_gdi.len());
            for (orig_idx, mon, mut surface_opt) in fast_gdi {
                gdi_handles.push(scope.spawn(move || {
                    let res = if let Some(ref mut surf) = surface_opt {
                        surf.capture_monitor(&mon, include_cursor)
                    } else {
                        match CachedGdiSurface::new(mon.bounds.width, mon.bounds.height) {
                            Ok(mut surf) => {
                                let r = surf.capture_monitor(&mon, include_cursor);
                                if r.is_ok() {
                                    surface_opt = Some(surf);
                                }
                                r
                            }
                            Err(_) => capture_monitor_gdi(&mon, include_cursor),
                        }
                    };
                    (orig_idx, mon, surface_opt, res)
                }));
            }

            let g_out = adapter_handles
                .into_iter()
                .map(|h| h.join().expect("adapter capture worker panicked"))
                .collect();
            let n_out = gdi_handles
                .into_iter()
                .map(|h| h.join().expect("gdi capture worker panicked"))
                .collect();
            (g_out, n_out)
        });

        for (adapter_idx, pool_opt, items) in group_outputs {
            if let Some(pool) = pool_opt {
                self.adapters.insert(adapter_idx, pool);
            }
            for (orig_idx, captured_opt, fallback_mon) in items {
                if let Some(cm) = captured_opt {
                    indexed_results[orig_idx] = Some(cm);
                } else if let Some(mon) = fallback_mon {
                    fallbacks.push((orig_idx, mon));
                }
            }
        }

        for (orig_idx, mon, surface_opt, res) in gdi_outputs {
            if let Some(surf) = surface_opt {
                self.gdi_surfaces.insert(mon.device_name.clone(), surf);
            }
            indexed_results[orig_idx] = Some(res?);
        }

        // Phase 2: Run ALL static-monitor fallbacks concurrently in parallel!
        // Reuses warm adapter `ID3D11Device` + `IDirect3DDevice` (NEVER spawns a cold D3D11Device!)
        // for HDR / `PerformanceDxgiWgc`, and fast parallel GDI `BitBlt` for static SDR monitors!
        if !fallbacks.is_empty() {
            fallbacks.sort_by_key(|(_, m)| {
                let has_cursor = cursor_pt.is_some_and(|pt| m.bounds.contains(pt));
                (!has_cursor, !m.is_primary)
            });

            let mut wgc_by_adapter: HashMap<u32, SharedWgcDevice> = HashMap::new();
            for (_, mon) in &fallbacks {
                let needs_wgc_first =
                    mon.is_hdr || engine_mode == CaptureEngineMode::PerformanceDxgiWgc;
                if needs_wgc_first
                    && mon.adapter_index != NO_DXGI_INDEX
                    && !wgc_by_adapter.contains_key(&mon.adapter_index)
                {
                    if let Some(shared) = self
                        .adapters
                        .get_mut(&mon.adapter_index)
                        .and_then(|pool| pool.get_or_init_wgc_device())
                    {
                        wgc_by_adapter.insert(mon.adapter_index, shared);
                    }
                }
            }

            let fallback_outputs: Vec<(usize, Result<CapturedMonitor, CaptureError>)> =
                if fallbacks.len() == 1 {
                    let (orig_idx, mon) = fallbacks.pop().unwrap();
                    let shared = wgc_by_adapter.get(&mon.adapter_index);
                    let res = fallback_capture_static_monitor(
                        &mon,
                        engine_mode,
                        shared,
                        include_cursor,
                    );
                    vec![(orig_idx, res)]
                } else {
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = fallbacks
                            .into_iter()
                            .map(|(orig_idx, mon)| {
                                let shared = wgc_by_adapter.get(&mon.adapter_index).cloned();
                                scope.spawn(move || {
                                    let res = fallback_capture_static_monitor(
                                        &mon,
                                        engine_mode,
                                        shared.as_ref(),
                                        include_cursor,
                                    );
                                    (orig_idx, res)
                                })
                            })
                            .collect();
                        handles
                            .into_iter()
                            .map(|h| h.join().expect("fallback capture worker panicked"))
                            .collect()
                    })
                };

            for (orig_idx, res) in fallback_outputs {
                indexed_results[orig_idx] = Some(res?);
            }
        }

        Ok(indexed_results.into_iter().flatten().collect())
    }

    /// Capture the single monitor under `cursor_pt` via the lowest-latency path (reuses cached
    /// desktop topology, non-blocking DXGI `AcquireNextFrame(0)` first, instant static fallback).
    pub fn capture_monitor_fast_for_cursor(
        &mut self,
        cursor_pt: PhysicalPoint,
        include_cursor: bool,
    ) -> Result<CapturedMonitor, CaptureError> {
        let vd = self.ensure_desktop()?;
        let mon = vd
            .monitor_at_point(cursor_pt)
            .or_else(|| vd.primary_monitor())
            .cloned()
            .ok_or_else(|| {
                CaptureError::MonitorNotFound(format!(
                    "no monitor found for cursor point ({}, {})",
                    cursor_pt.x, cursor_pt.y
                ))
            })?;
        self.capture_single_monitor(&mon, include_cursor)
    }

    /// Capture all monitors in parallel across all DXGI adapters.
    pub fn capture_all_monitors(
        &mut self,
        include_cursor: bool,
    ) -> Result<Vec<CapturedMonitor>, CaptureError> {
        let vd = self.ensure_desktop()?;
        self.capture_monitor_subset(&vd.monitors, include_cursor)
    }

    /// Capture all monitors described by an already-enumerated `VirtualDesktop`,
    /// avoiding a duplicate `enumerate_virtual_desktop()` call on capture open!
    pub fn capture_all_monitors_with_desktop(
        &mut self,
        desktop: &VirtualDesktop,
        include_cursor: bool,
    ) -> Result<Vec<CapturedMonitor>, CaptureError> {
        self.desktop = Some(desktop.clone());
        self.capture_monitor_subset(&desktop.monitors, include_cursor)
    }

    /// Capture the single monitor containing physical virtual-desktop point `pt`.
    pub fn capture_monitor_at(
        &mut self,
        pt: PhysicalPoint,
        include_cursor: bool,
    ) -> Result<CapturedMonitor, CaptureError> {
        let vd = self.ensure_desktop()?;
        let mon = vd
            .monitor_at_point(pt)
            .cloned()
            .ok_or_else(|| {
                CaptureError::MonitorNotFound(format!(
                    "no monitor contains physical point ({}, {})",
                    pt.x, pt.y
                ))
            })?;
        self.capture_single_monitor(&mon, include_cursor)
    }

    /// Capture an arbitrary virtual-desktop rectangle stitched seamlessly across all
    /// intersecting monitors (including cross-GPU displays and negative X/Y coordinates).
    pub fn capture_region(
        &mut self,
        rect: PhysicalRect,
        include_cursor: bool,
    ) -> Result<BgraFrame, CaptureError> {
        if rect.is_empty() {
            return Err(CaptureError::Other("capture region is empty".into()));
        }

        if self.engine_mode == CaptureEngineMode::CompatibilityGdi {
            let mut frame = capture_rect_gdi(rect, include_cursor)?;
            if let Ok(vd) = self.ensure_desktop() {
                if let Some(mon) = vd.monitor_for_rect(rect) {
                    frame.dpi_scale = mon.scale_factor();
                }
            }
            return Ok(frame);
        }

        let vd = self.ensure_desktop()?;
        let intersecting: Vec<MonitorInfo> = vd
            .monitors
            .iter()
            .filter(|m| m.bounds.intersects(rect))
            .cloned()
            .collect();

        if intersecting.is_empty() {
            return Err(CaptureError::MonitorNotFound(format!(
                "capture region {:?} does not intersect any display",
                rect
            )));
        }

        let captured = self.capture_monitor_subset(&intersecting, include_cursor)?;
        stitch_monitors_into_region(rect, &captured)
    }

    /// Capture a specific window via Windows.Graphics.Capture (supports occluded windows!),
    /// falling back cleanly to `PrintWindow(PW_RENDERFULLCONTENT)` + DWM bounds / GDI.
    pub fn capture_window(
        &mut self,
        hwnd: u64,
        include_cursor: bool,
    ) -> Result<BgraFrame, CaptureError> {
        if self.engine_mode == CaptureEngineMode::CompatibilityGdi {
            return capture_window_print_window(hwnd, include_cursor);
        }
        match capture_window_wgc(hwnd, include_cursor) {
            Ok(frame) => Ok(frame),
            Err(wgc_err) => {
                tracing::debug!(
                    hwnd = format_args!("0x{hwnd:x}"),
                    %wgc_err,
                    "WGC window capture fell back to PrintWindow/GDI"
                );
                capture_window_print_window(hwnd, include_cursor)
            }
        }
    }

    /// Release all D3D11/DXGI devices, staging textures, persistent GDI DIB surfaces, and
    /// cached frames immediately (including `IDXGIDevice3::Trim()`) to return resident RAM
    /// back to idle baseline (`< 5 MB`).
    pub fn release_resources(&mut self) {
        for pool in self.adapters.values_mut() {
            pool.release_all();
        }
        self.adapters.clear();
        self.gdi_surfaces.clear();
        self.desktop = None;
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.release_resources();
    }
}

#[cfg(test)]
mod hdr_tests {
    use super::*;

    const HALF: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
    const PQ: DXGI_FORMAT = DXGI_FORMAT_R10G10B10A2_UNORM;
    const FILTERS: [HdrFilterMode; 2] = [HdrFilterMode::Standard, HdrFilterMode::Video];

    fn readback(
        src: &[u8],
        width: u32,
        height: u32,
        pitch: u32,
        format: DXGI_FORMAT,
        filter: HdrFilterMode,
    ) -> (Vec<u8>, bool) {
        let active = width * if format == HALF { 8 } else { 4 };
        if height > 0 {
            assert!(src.len() >= ((height - 1) * pitch + active) as usize);
        }
        let mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: src.as_ptr().cast_mut().cast(),
            RowPitch: pitch,
            ..Default::default()
        };
        // SAFETY: The backing slice covers every active row and outlives all workers.
        unsafe { readback_mapped_pixels(&mapped, width, height, format, filter) }
    }

    fn scalar([r, g, b]: [f32; 3], filter: HdrFilterMode) -> [u8; 4] {
        let (r, g, b) = tone_map_scrgb_to_srgb(r, g, b, filter);
        [b, g, r, 255]
    }

    #[test]
    fn half_matches_scalar_for_all_bit_patterns_and_padded_rows() {
        // Each channel visits every encoding, including signed zero, subnormals,
        // infinities and NaNs. Odd pitch and no final padding expose overreads.
        for filter in FILTERS {
            let mut src = Vec::new();
            let mut expected = Vec::new();
            for i in 0..=u16::MAX {
                if i != 0 && i % 256 == 0 {
                    src.extend([0xab; 3]);
                }
                let rgb = [i, i.rotate_left(5), i.wrapping_mul(40503)];
                for code in rgb {
                    src.extend(code.to_le_bytes());
                }
                src.extend((!i).to_le_bytes());
                expected.extend(scalar(rgb.map(f16_to_f32), filter));
            }

            let (pixels, hdr) = readback(&src, 256, 256, 256 * 8 + 3, HALF, filter);
            assert!(hdr);
            assert_eq!(pixels, expected, "{filter:?}");
        }
    }

    #[test]
    fn pq_matches_scalar_for_all_codes_and_alpha_bits() {
        for filter in FILTERS {
            let mut src = vec![0xab];
            let mut expected = Vec::new();
            for i in 0..1024u32 {
                if i != 0 && i % 32 == 0 {
                    src.extend([0xff; 4]);
                }
                let rgb = [i, 1023 - i, (i * 619) & 1023];
                let [r, g, b] = rgb;
                let packed = r | (g << 10) | (b << 20) | ((i & 3) << 30);
                src.extend(packed.to_le_bytes());
                let linear = rgb.map(|v| pq_to_scrgb_linear(v as f32 / 1023.0));
                expected.extend(scalar(linear, filter));
            }

            // A subregion may start unaligned and retain the full source pitch.
            let (pixels, hdr) = readback(&src[1..], 32, 32, 33 * 4, PQ, filter);
            assert!(hdr);
            assert_eq!(pixels, expected, "{filter:?}");
        }
    }

    #[test]
    fn standard_matches_scalar_near_every_srgb_rounding_boundary() {
        let encode = hdr::srgb_encoder();
        // Independently estimate each midpoint using the inverse transfer curve,
        // then check neighboring f32s on both sides of the actual rounded result.
        for i in 0..255 {
            let s = (i as f64 + 0.5) / 255.0;
            let x = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            let center = (x as f32).to_bits();
            for bits in center - 32..=center + 32 {
                let v = f32::from_bits(bits);
                assert_eq!(encode(v), linear_to_srgb_u8(v), "linear = {v:?}");
            }
        }
    }

    #[test]
    fn missing_or_short_mapping_preserves_readback_flags() {
        for (format, pitch) in [(HALF, 15), (PQ, 7)] {
            let filter = HdrFilterMode::Standard;
            let null = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: A null mapping is handled without dereferencing the pointer.
            let blank = unsafe { readback_mapped_pixels(&null, 2, 1, format, filter) };
            assert_eq!(blank, (vec![0; 8], false));
            assert_eq!(
                readback(&[0xff; 16], 2, 1, pitch, format, filter),
                (vec![0; 8], true)
            );
            assert_eq!(readback(&[], 0, 1, 0, format, filter), (vec![], true));
        }
    }

    #[test]
    fn sdr_rows_keep_their_channel_order_and_skip_hdr() {
        let src = [1, 2, 3, 0, 0xab, 4, 5, 6, 42];
        let read = |format| readback(&src, 1, 2, 5, format, HdrFilterMode::Video);
        assert_eq!(
            read(DXGI_FORMAT_B8G8R8A8_UNORM),
            (vec![1, 2, 3, 255, 4, 5, 6, 255], false)
        );
        assert_eq!(
            read(DXGI_FORMAT_R8G8B8A8_UNORM),
            (vec![3, 2, 1, 255, 6, 5, 4, 255], false)
        );
    }

    #[test]
    fn large_odd_height_keeps_rows_in_order_across_bands() {
        let width = 2001;
        let black = [0u8; 4].repeat(width);
        let white = [0xffu8; 4].repeat(width);
        let rows: Vec<_> = (0..1001)
            .map(|i| if i % 2 == 0 { &black[..] } else { &white[..] })
            .collect();
        let out = hdr::convert(&rows, width, PQ, HdrFilterMode::Video);
        let black = [0, 0, 0, 255].repeat(width);
        assert_eq!(out.len(), rows.len() * width * 4);
        for (i, row) in out.chunks_exact(width * 4).enumerate() {
            assert_eq!(row, if i % 2 == 0 { &black } else { &white });
        }
    }
}
