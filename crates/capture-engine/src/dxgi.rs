//! Multi-GPU DXGI Desktop Duplication capture engine (`CaptureSession`), HDR tone-mapping
//! (`Standard` vs `Video`), DXGI pointer shape compositing, parallel per-adapter multi-monitor
//! capture, cross-monitor region stitching, and strict zero-idle-RAM lifecycle management.

use crate::gdi::{
    capture_monitor_gdi, capture_rect_gdi, capture_window_print_window,
    composite_win32_cursor_onto_bgra, force_opaque_alpha, win32_cursor_intersects_frame,
};
use crate::monitor::{enumerate_virtual_desktop, NO_DXGI_INDEX};
use crate::wgc::{capture_monitor_wgc, capture_window_wgc};
use crate::{CaptureError, CapturedMonitor};
use core_types::config::CaptureEngineMode;
use core_types::{BgraFrame, HdrFilterMode, MonitorInfo, PhysicalPoint, PhysicalRect, VirtualDesktop};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use windows::Win32::Foundation::{E_ACCESSDENIED, HMODULE};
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
        HdrFilterMode::Standard => {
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

    fn acquire_frame(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        monitor: &MonitorInfo,
        hdr_filter: HdrFilterMode,
        include_cursor: bool,
    ) -> Result<BgraFrame, DuplAcquireErr> {
        let dupl = self
            .duplication
            .as_ref()
            .ok_or(DuplAcquireErr::AccessLost)?
            .clone();

        // Fast 1-frame wait (16 ms) on cold/static monitors instead of 260 ms multi-retry stalls;
        // allow 1 follow-up 16 ms attempt ONLY when attempt 0 returned a pointer-only event.
        const COLD_WAIT_MS: u32 = 16;
        for attempt in 0..2 {
            let timeout_ms = if attempt == 0 {
                COLD_WAIT_MS
            } else if self.last_frame.is_some() {
                0
            } else {
                COLD_WAIT_MS
            };

            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource_opt: Option<IDXGIResource> = None;

            let hr = unsafe {
                dupl.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource_opt)
            };

            match hr {
                Ok(()) => {
                    let _release_guard = ReleaseFrameGuard(dupl.clone());
                    Self::update_pointer_metadata(&dupl, &mut self.pointer, &frame_info);

                    // The first event after DuplicateOutput can occasionally be pointer-only
                    // with LastPresentTime == 0; allow a single immediate retry for the real image.
                    let has_image = frame_info.LastPresentTime != 0
                        || frame_info.AccumulatedFrames > 0
                        || attempt >= 1;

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

                    // Ensure reusable staging texture matches desktop format/dimensions.
                    let _ = self.ensure_staging(device, &desc)?;
                    let staging = self.staging.as_ref().unwrap();

                    unsafe {
                        context.CopyResource(staging, &desktop_tex);
                    }

                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    unsafe { context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
                        .map_err(|e| {
                            if e.code() == DXGI_ERROR_DEVICE_REMOVED
                                || e.code() == DXGI_ERROR_DEVICE_RESET
                            {
                                DuplAcquireErr::DeviceLost
                            } else {
                                DuplAcquireErr::Fatal(format!("Map(staging) failed: {e}"))
                            }
                        })?;

                    let (mut pixels, hdr_applied) = readback_mapped_pixels(
                        &mapped,
                        desc.Width,
                        desc.Height,
                        desc.Format,
                        hdr_filter,
                    );

                    unsafe {
                        context.Unmap(staging, 0);
                    }

                    let stride = desc.Width * 4;
                    let origin = monitor.bounds.origin();

                    // Zero-clone in-place cursor compositing: mutate `pixels` BEFORE wrapping
                    // into `Arc<[u8]>` so we NEVER allocate a redundant 33–66 MiB frame copy!
                    let cursor_composited = if include_cursor {
                        self.composite_cursor_in_place(
                            &mut pixels,
                            desc.Width,
                            desc.Height,
                            stride,
                            origin,
                        )
                    } else {
                        false
                    };

                    let mut frame =
                        BgraFrame::from_vec(desc.Width, desc.Height, stride, pixels).ok_or_else(
                            || DuplAcquireErr::Fatal("failed to construct BgraFrame".into()),
                        )?;
                    frame.origin = origin;
                    frame.dpi_scale = monitor.scale_factor();
                    frame.hdr_applied = hdr_applied;

                    if cursor_composited {
                        // Do not retain cursor-baked pixels in `last_frame`; avoids cloning!
                        self.last_frame = None;
                    } else {
                        // Zero-copy Arc ref bump (freed immediately by `park_warm()`).
                        self.last_frame = Some(frame.clone());
                    }
                    return Ok(frame);
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if let Some(cached) = self.last_frame.clone() {
                        return Ok(self.apply_optional_cursor_cached(cached, include_cursor));
                    }
                    // Static monitor: fail fast after 16 ms so parallel WGC/GDI fallback runs immediately!
                    return Err(DuplAcquireErr::TimeoutNoFrameYet);
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST || e.code() == DXGI_ERROR_INVALID_CALL => {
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
            Ok(self.apply_optional_cursor_cached(cached, include_cursor))
        } else {
            Err(DuplAcquireErr::TimeoutNoFrameYet)
        }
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

fn readback_mapped_pixels(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    hdr_filter: HdrFilterMode,
) -> (Vec<u8>, bool) {
    let w = width as usize;
    let h = height as usize;
    let out_stride = w * 4;
    let mut out = vec![0u8; out_stride * h];
    if mapped.pData.is_null() {
        return (out, false);
    }

    let src_pitch = mapped.RowPitch as usize;
    let src_base = mapped.pData as *const u8;

    match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => {
            if src_pitch >= out_stride {
                for y in 0..h {
                    let src = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), out_stride)
                    };
                    let dst = &mut out[y * out_stride..(y + 1) * out_stride];
                    dst.copy_from_slice(src);
                    force_opaque_alpha(dst);
                }
            }
            (out, false)
        }
        DXGI_FORMAT_R8G8B8A8_UNORM => {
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
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            let need_src_bytes = w * 8;
            if src_pitch >= need_src_bytes {
                for y in 0..h {
                    let src = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), need_src_bytes)
                    };
                    let dst = &mut out[y * out_stride..(y + 1) * out_stride];
                    for (s, d) in src.chunks_exact(8).zip(dst.chunks_exact_mut(4)) {
                        let rf = f16_to_f32(u16::from_le_bytes([s[0], s[1]]));
                        let gf = f16_to_f32(u16::from_le_bytes([s[2], s[3]]));
                        let bf = f16_to_f32(u16::from_le_bytes([s[4], s[5]]));
                        let (r8, g8, b8) = tone_map_scrgb_to_srgb(rf, gf, bf, hdr_filter);
                        d[0] = b8;
                        d[1] = g8;
                        d[2] = r8;
                        d[3] = 255;
                    }
                }
            }
            (out, true)
        }
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            if src_pitch >= out_stride {
                for y in 0..h {
                    let src = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), out_stride)
                    };
                    let dst = &mut out[y * out_stride..(y + 1) * out_stride];
                    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                        let packed = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                        let r10 = (packed & 0x3FF) as f32 / 1023.0;
                        let g10 = ((packed >> 10) & 0x3FF) as f32 / 1023.0;
                        let b10 = ((packed >> 20) & 0x3FF) as f32 / 1023.0;
                        let (r8, g8, b8) = tone_map_scrgb_to_srgb(
                            pq_to_scrgb_linear(r10),
                            pq_to_scrgb_linear(g10),
                            pq_to_scrgb_linear(b10),
                            hdr_filter,
                        );
                        d[0] = b8;
                        d[1] = g8;
                        d[2] = r8;
                        d[3] = 255;
                    }
                }
            }
            (out, true)
        }
        _ => {
            // Fallback raw 32-bit copy if an exotic 4-byte format ever appears.
            if src_pitch >= out_stride {
                for y in 0..h {
                    let src = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), out_stride)
                    };
                    let dst = &mut out[y * out_stride..(y + 1) * out_stride];
                    dst.copy_from_slice(src);
                    force_opaque_alpha(dst);
                }
            }
            (out, false)
        }
    }
}

struct AdapterPool {
    adapter_index: u32,
    adapter: IDXGIAdapter1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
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
            outputs: HashMap::new(),
        })
    }

    fn park_warm(&mut self) {
        for dupl in self.outputs.values_mut() {
            dupl.park_warm();
        }
    }

    fn release_all(&mut self) {
        self.outputs.clear();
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

    fn capture_output(
        &mut self,
        monitor: &MonitorInfo,
        hdr_filter: HdrFilterMode,
        include_cursor: bool,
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
                dupl.acquire_frame(&self.device, &self.context, monitor, hdr_filter, include_cursor)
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
}

impl CaptureSession {
    /// Create a dormant `CaptureSession` with zero GPU/COM allocations.
    pub fn new(engine_mode: CaptureEngineMode, hdr_filter: HdrFilterMode) -> Self {
        Self {
            engine_mode,
            hdr_filter,
            desktop: None,
            adapters: HashMap::new(),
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

    /// Returns the number of warm reusable D3D11 staging textures retained across adapters.
    pub fn warm_staging_count(&self) -> usize {
        self.adapters
            .values()
            .map(|pool| pool.outputs.values().filter(|d| d.staging.is_some()).count())
            .sum()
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

    /// Capture a single monitor using the configured engine pipeline (`DXGI -> WGC -> GDI`).
    fn capture_single_monitor(
        &mut self,
        monitor: &MonitorInfo,
        include_cursor: bool,
    ) -> Result<CapturedMonitor, CaptureError> {
        if self.engine_mode == CaptureEngineMode::CompatibilityGdi
            || monitor.adapter_index == NO_DXGI_INDEX
            || monitor.output_index == NO_DXGI_INDEX
        {
            return capture_monitor_gdi(monitor, include_cursor);
        }

        // Primary: DXGI Desktop Duplication on owning GPU adapter.
        let dxgi_res = (|| -> Result<BgraFrame, CaptureError> {
            let idx = monitor.adapter_index;
            if !self.adapters.contains_key(&idx) {
                let pool = AdapterPool::create(idx)?;
                self.adapters.insert(idx, pool);
            }
            let pool = self.adapters.get_mut(&idx).unwrap();
            pool.capture_output(monitor, self.hdr_filter, include_cursor)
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
                    "DXGI capture fell back to WGC/GDI"
                );
                // Tier 2: WGC monitor capture.
                if let Ok(frame) = capture_monitor_wgc(monitor, include_cursor) {
                    return Ok(CapturedMonitor {
                        monitor: monitor.clone(),
                        frame,
                    });
                }
                // Tier 3: GDI BitBlt fallback (handles static/UAC/RDP/virtual IDD displays).
                capture_monitor_gdi(monitor, include_cursor)
            }
        }
    }

    /// Capture a slice of monitors, parallelizing across distinct physical GPU adapters AND
    /// running any static-monitor WGC/GDI fallbacks concurrently via `std::thread::scope`!
    fn capture_monitor_subset(
        &mut self,
        targets: &[MonitorInfo],
        include_cursor: bool,
    ) -> Result<Vec<CapturedMonitor>, CaptureError> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }

        if self.engine_mode == CaptureEngineMode::CompatibilityGdi {
            if targets.len() == 1 {
                return Ok(vec![capture_monitor_gdi(&targets[0], include_cursor)?]);
            }
            let results: Vec<Result<CapturedMonitor, CaptureError>> = std::thread::scope(|scope| {
                let handles: Vec<_> = targets
                    .iter()
                    .map(|m| scope.spawn(move || capture_monitor_gdi(m, include_cursor)))
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("gdi capture worker panicked"))
                    .collect()
            });
            return results.into_iter().collect();
        }

        if targets.len() == 1 {
            return Ok(vec![self.capture_single_monitor(&targets[0], include_cursor)?]);
        }

        // Group monitors by owning DXGI adapter index (keeping original order via index).
        let mut by_adapter: BTreeMap<u32, Vec<(usize, MonitorInfo)>> = BTreeMap::new();
        let mut non_dxgi: Vec<(usize, MonitorInfo)> = Vec::new();
        for (i, m) in targets.iter().enumerate() {
            if m.adapter_index == NO_DXGI_INDEX || m.output_index == NO_DXGI_INDEX {
                non_dxgi.push((i, m.clone()));
            } else {
                by_adapter
                    .entry(m.adapter_index)
                    .or_default()
                    .push((i, m.clone()));
            }
        }

        let hdr_filter = self.hdr_filter;
        let mut indexed_results: Vec<Option<CapturedMonitor>> = vec![None; targets.len()];
        let mut fallbacks: Vec<(usize, MonitorInfo)> = Vec::new();

        // Phase 1: Fast DXGI pass (16 ms cap per static output) across ALL GPU adapters AND
        // non-DXGI GDI displays concurrently via `std::thread::scope`!
        let mut work_groups: Vec<(u32, Option<AdapterPool>, Vec<(usize, MonitorInfo)>)> =
            by_adapter
                .into_iter()
                .map(|(adapter_idx, list)| (adapter_idx, self.adapters.remove(&adapter_idx), list))
                .collect();

        let (group_outputs, non_dxgi_outputs): (
            Vec<(
                u32,
                Option<AdapterPool>,
                Vec<(usize, Option<CapturedMonitor>, Option<MonitorInfo>)>,
            )>,
            Vec<(usize, Result<CapturedMonitor, CaptureError>)>,
        ) = std::thread::scope(|scope| {
            let mut adapter_handles = Vec::with_capacity(work_groups.len());
            for (adapter_idx, mut pool_opt, list) in work_groups.drain(..) {
                adapter_handles.push(scope.spawn(move || {
                    let mut out = Vec::with_capacity(list.len());
                    if pool_opt.is_none() {
                        if let Ok(p) = AdapterPool::create(adapter_idx) {
                            pool_opt = Some(p);
                        }
                    }
                    for (orig_idx, mon) in list {
                        let dxgi_ok = pool_opt.as_mut().and_then(|pool| {
                            pool.capture_output(&mon, hdr_filter, include_cursor).ok()
                        });
                        if let Some(frame) = dxgi_ok {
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
                    (adapter_idx, pool_opt, out)
                }));
            }

            let mut gdi_handles = Vec::with_capacity(non_dxgi.len());
            for (orig_idx, mon) in non_dxgi {
                gdi_handles.push(scope.spawn(move || {
                    (orig_idx, capture_monitor_gdi(&mon, include_cursor))
                }));
            }

            let g_out = adapter_handles
                .into_iter()
                .map(|h| h.join().expect("adapter capture worker panicked"))
                .collect();
            let n_out = gdi_handles
                .into_iter()
                .map(|h| h.join().expect("non-dxgi capture worker panicked"))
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

        for (orig_idx, res) in non_dxgi_outputs {
            indexed_results[orig_idx] = Some(res?);
        }

        // Phase 2: Run all static-monitor WGC -> GDI fallbacks concurrently in parallel!
        if !fallbacks.is_empty() {
            let fallback_outputs: Vec<(usize, Result<CapturedMonitor, CaptureError>)> =
                if fallbacks.len() == 1 {
                    let (orig_idx, mon) = fallbacks.pop().unwrap();
                    let res = capture_monitor_wgc(&mon, include_cursor)
                        .map(|frame| CapturedMonitor {
                            monitor: mon.clone(),
                            frame,
                        })
                        .or_else(|_| capture_monitor_gdi(&mon, include_cursor));
                    vec![(orig_idx, res)]
                } else {
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = fallbacks
                            .into_iter()
                            .map(|(orig_idx, mon)| {
                                scope.spawn(move || {
                                    let res = capture_monitor_wgc(&mon, include_cursor)
                                        .map(|frame| CapturedMonitor {
                                            monitor: mon.clone(),
                                            frame,
                                        })
                                        .or_else(|_| capture_monitor_gdi(&mon, include_cursor));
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

    /// Release all D3D11/DXGI devices, staging textures, and cached frames immediately
    /// (including `IDXGIDevice3::Trim()`) to return resident RAM back to idle baseline (`< 5 MB`).
    pub fn release_resources(&mut self) {
        for pool in self.adapters.values_mut() {
            pool.release_all();
        }
        self.adapters.clear();
        self.desktop = None;
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.release_resources();
    }
}
