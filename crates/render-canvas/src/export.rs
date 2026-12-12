//! Multi-format static image & document exporter for SwiftPin:
//! - **PNG** (pure-Rust `png` crate + optional EXIF `eXIf` & `tEXt` metadata chunks)
//! - **JPEG** (Windows WIC `GUID_ContainerFormatJpeg` w/ quality `0–100` + optional APP1 EXIF)
//! - **BMP** (pure-Rust 32-bit BGRA Windows BMP)
//! - **WebP** (pure-Rust `image-webp` lossless alpha + optional RIFF `VP8X`/`EXIF`)
//! - **AVIF** (Windows WIC AVIF codec when installed on host, clean error otherwise)
//! - **TIFF** (Windows WIC `GUID_ContainerFormatTiff` 300 DPI lossless with alpha)
//! - **SVG** (vector SVG 1.1 embedding base image + crisp vector annotations)
//! - **`[PRO/PAID]` PDF** (pure-Rust native PDF 1.4 writer with compressed XObjects, margins,
//!   Fit/A4/Letter page sizes, and automatic multi-page pagination for long screenshots)
//!
//! Also supports SIMD export-time resizing (`ExportResize::Pixels` / `Percent`) via
//! `fast_image_resize` for the Modern Save Dialog live quality/size preview.

use crate::compositor::composite_annotations;
use crate::error::RenderError;
use crate::stitch_canvas::resize_rgba_frame;
use core_types::annotation::{
    format_serial_number, AnnotationKind, AnnotationScene, GeometryShape, HighlighterBlend,
    HighlighterGeometry, LineDashStyle, SerialBadgeStyle, SpotlightShape, WatermarkLayout,
};
use core_types::command::{ExportFormat, ExportOptions, ExportResize, PdfExportConfig};
use core_types::template::{expand_watermark_tokens, format_qt_datetime, TemplateContext};
use core_types::{RgbaColor, RgbaFrame};
use std::path::Path;
use windows::core::GUID;
use windows::Win32::Foundation::{HGLOBAL, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatTiff,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2, PROPBAG2,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, STATFLAG_NONAME, STATSTG,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Variant::VARIANT;

/// Windows WIC AVIF container format GUID (`{396A6D21-D997-41DC-BF3D-93C8E756B8A8}`).
const GUID_CONTAINER_FORMAT_AVIF: GUID = GUID::from_u128(0x396A6D21_D997_41DC_BF3D_93C8E756B8A8);

/// Export `frame` (with optional `scene` compositing, corner radius, shadow/border, and resize)
/// into encoded bytes in the format specified by `options`.
///
/// # Double-Compositing Guard (`P0-06`)
/// Only pass `scene: Some(sc)` when `frame` is the **raw, uncomposited** base image.
/// If `frame` has already been composited via [`composite_annotations`], pass `scene: None`
/// (and `corner_radius: 0`, `shadow_or_border: None`) so annotations and frame effects are
/// NEVER applied twice.
pub fn export_image_bytes(
    frame: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    options: &ExportOptions,
) -> Result<Vec<u8>, RenderError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(RenderError::InvalidInput(
            "Cannot export a zero-dimension frame".into(),
        ));
    }

    // SVG preserves vector annotations separately from base raster image!
    if options.format == ExportFormat::Svg {
        let base_prepared = prepare_svg_base_frame(frame, scene, options)?;
        let (final_base, scale_x, scale_y) = apply_export_resize(&base_prepared, options)?;
        return encode_svg(&final_base, scene, options, scale_x, scale_y);
    }

    // Composite annotations ONLY when `Some(sc)` with active items is passed, or when
    // explicit export-time corner_radius / shadow_or_border is requested.
    let active_scene = scene.filter(|s| !s.annotations_hidden && !s.items.is_empty());
    let composited = if active_scene.is_some()
        || options.corner_radius > 0
        || options.shadow_or_border.is_some()
    {
        let empty = AnnotationScene::default();
        composite_annotations(
            frame,
            active_scene.unwrap_or(&empty),
            None,
            options.corner_radius,
            options.shadow_or_border,
        )?
    } else {
        frame.clone()
    };

    let (resized, _, _) = apply_export_resize(&composited, options)?;

    match options.format {
        ExportFormat::Png => encode_png(&resized, options.write_exif),
        ExportFormat::Jpg => encode_jpeg_wic(&resized, options.quality, options.write_exif),
        ExportFormat::Bmp => encode_bmp(&resized),
        ExportFormat::Webp => encode_webp(&resized, options.write_exif),
        ExportFormat::Avif => encode_avif_wic(&resized, options.quality),
        ExportFormat::Tiff => encode_tiff_wic(&resized),
        ExportFormat::Svg => unreachable!(),
        ExportFormat::Pdf => encode_pdf(&resized, &options.pdf, options.quality),
    }
}

/// Export `frame` directly to `path`, creating missing parent directories if needed.
/// Returns the number of bytes written.
pub fn export_image_to_file(
    path: &Path,
    frame: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    options: &ExportOptions,
) -> Result<usize, RenderError> {
    let bytes = export_image_bytes(frame, scene, options)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, &bytes)?;
    Ok(bytes.len())
}

fn apply_export_resize(
    frame: &RgbaFrame,
    options: &ExportOptions,
) -> Result<(RgbaFrame, f32, f32), RenderError> {
    let (target_w, target_h) = match options.resize {
        ExportResize::None => (frame.width, frame.height),
        ExportResize::Pixels { width, height } => match (width, height) {
            (0, 0) => (frame.width, frame.height),
            (w, 0) => {
                let h = ((frame.height as f64) * (w as f64 / frame.width as f64))
                    .round()
                    .max(1.0) as u32;
                (w, h)
            }
            (0, h) => {
                let w = ((frame.width as f64) * (h as f64 / frame.height as f64))
                    .round()
                    .max(1.0) as u32;
                (w, h)
            }
            (w, h) => (w, h),
        },
        ExportResize::Percent(pct) => {
            if !pct.is_finite() || pct <= 0.0 {
                return Err(RenderError::InvalidInput(format!(
                    "Invalid resize percent: {pct}"
                )));
            }
            let scale = pct as f64 / 100.0;
            let w = ((frame.width as f64) * scale).round().max(1.0) as u32;
            let h = ((frame.height as f64) * scale).round().max(1.0) as u32;
            (w, h)
        }
    };

    if target_w == frame.width && target_h == frame.height {
        return Ok((frame.clone(), 1.0, 1.0));
    }
    let sx = target_w as f32 / frame.width as f32;
    let sy = target_h as f32 / frame.height as f32;
    let out = resize_rgba_frame(frame, target_w, target_h, true)?;
    Ok((out, sx, sy))
}

fn tight_rgba_bytes(frame: &RgbaFrame) -> Vec<u8> {
    let row_len = (frame.width as usize) * 4;
    if frame.stride as usize == row_len && frame.data.len() == row_len * (frame.height as usize) {
        return frame.data.to_vec();
    }
    let mut out = vec![0u8; row_len * (frame.height as usize)];
    for y in 0..frame.height as usize {
        let s = y * (frame.stride as usize);
        let d = y * row_len;
        out[d..d + row_len].copy_from_slice(&frame.data[s..s + row_len]);
    }
    out
}

/// Flatten RGBA8 over white into tightly packed 24-bit RGB8 (for PDF) or BGR8 (for JPEG).
fn flatten_to_rgb24(frame: &RgbaFrame, bgr_order: bool) -> Vec<u8> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut out = vec![0u8; w * h * 3];
    for y in 0..h {
        let src_row = &frame.data[y * (frame.stride as usize)..y * (frame.stride as usize) + w * 4];
        let dst_row = &mut out[y * w * 3..(y + 1) * w * 3];
        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(3)) {
            let a = s[3] as u16;
            let (r, g, b) = if a == 255 {
                (s[0], s[1], s[2])
            } else if a == 0 {
                (255, 255, 255)
            } else {
                let inv = 255 - a;
                (
                    ((s[0] as u16 * a + 255 * inv + 127) / 255) as u8,
                    ((s[1] as u16 * a + 255 * inv + 127) / 255) as u8,
                    ((s[2] as u16 * a + 255 * inv + 127) / 255) as u8,
                )
            };
            if bgr_order {
                d[0] = b;
                d[1] = g;
                d[2] = r;
            } else {
                d[0] = r;
                d[1] = g;
                d[2] = b;
            }
        }
    }
    out
}

// ============================================================================
// EXIF Builder (Little-Endian TIFF IFD0) + CRC32
// ============================================================================

fn build_exif_tiff_payload(width: u32, height: u32) -> Vec<u8> {
    let now = TemplateContext::default().now;
    let dt_str = format!("{}\0", format_qt_datetime("yyyy:MM:dd HH:mm:ss", now));
    let sw_str = "SwiftPin 0.1.0\0";

    // TIFF Header (8 bytes): "II", 42, offset to IFD0 = 8
    // IFD0: count (2 bytes) + 4 entries (4 * 12 = 48 bytes) + next_ifd (4 bytes) = 54 bytes
    // Data section starts at offset 8 + 54 = 62
    let data_start: u32 = 62;
    let sw_offset = data_start;
    let dt_offset = sw_offset + sw_str.len() as u32;

    let mut out = Vec::with_capacity(dt_offset as usize + dt_str.len());
    // Header
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());

    // IFD0 entry count = 4 (sorted strictly by tag ID per TIFF spec)
    out.extend_from_slice(&4u16.to_le_bytes());

    // Tag 0x0100: ImageWidth (LONG = 4, count = 1, value = width)
    write_ifd_entry(&mut out, 0x0100, 4, 1, width);
    // Tag 0x0101: ImageLength (LONG = 4, count = 1, value = height)
    write_ifd_entry(&mut out, 0x0101, 4, 1, height);
    // Tag 0x0131: Software (ASCII = 2)
    write_ifd_entry(&mut out, 0x0131, 2, sw_str.len() as u32, sw_offset);
    // Tag 0x0132: DateTime (ASCII = 2)
    write_ifd_entry(&mut out, 0x0132, 2, dt_str.len() as u32, dt_offset);

    // Next IFD offset = 0
    out.extend_from_slice(&0u32.to_le_bytes());
    debug_assert_eq!(out.len(), data_start as usize);

    // Out-of-line ASCII strings
    out.extend_from_slice(sw_str.as_bytes());
    out.extend_from_slice(dt_str.as_bytes());
    out
}

fn write_ifd_entry(out: &mut Vec<u8>, tag: u16, field_type: u16, count: u32, value_or_off: u32) {
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&field_type.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&value_or_off.to_le_bytes());
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(payload);
    let crc = crc32_ieee(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

// ============================================================================
// 1. PNG Encoder (pure Rust `png` + optional `eXIf` / `tEXt` chunk)
// ============================================================================

fn encode_png(frame: &RgbaFrame, write_exif: bool) -> Result<Vec<u8>, RenderError> {
    let tight = tight_rgba_bytes(frame);
    let mut raw_png = Vec::with_capacity(tight.len() / 2 + 128);
    {
        let mut encoder = png::Encoder::new(&mut raw_png, frame.width, frame.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        if write_exif {
            let now = TemplateContext::default().now;
            let dt = format_qt_datetime("yyyy-MM-dd HH:mm:ss", now);
            let _ = encoder.add_text_chunk("Software".into(), "SwiftPin 0.1.0".into());
            let _ = encoder.add_text_chunk("Creation Time".into(), dt);
        }
        let mut writer = encoder
            .write_header()
            .map_err(|e| RenderError::Export(format!("PNG header error: {e}")))?;
        writer
            .write_image_data(&tight)
            .map_err(|e| RenderError::Export(format!("PNG encode error: {e}")))?;
    }

    if !write_exif {
        return Ok(raw_png);
    }

    // Inject standard PNG `eXIf` chunk directly after `IHDR` (signature 8 + IHDR 25 = offset 33)
    if raw_png.len() >= 33 && &raw_png[12..16] == b"IHDR" {
        let exif = build_exif_tiff_payload(frame.width, frame.height);
        let mut with_exif = Vec::with_capacity(raw_png.len() + exif.len() + 16);
        with_exif.extend_from_slice(&raw_png[..33]);
        write_png_chunk(&mut with_exif, b"eXIf", &exif);
        with_exif.extend_from_slice(&raw_png[33..]);
        Ok(with_exif)
    } else {
        Ok(raw_png)
    }
}

/// Encode RGB8 image via `png` and return concatenated `IDAT` zlib bytes (for lossless PDF FlateDecode).
fn encode_rgb_png_idat_zlib(width: u32, height: u32, rgb24: &[u8]) -> Result<Vec<u8>, RenderError> {
    let mut png_bytes = Vec::with_capacity(rgb24.len() / 2 + 128);
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RenderError::Export(format!("PDF PNG-stream header error: {e}")))?;
        writer
            .write_image_data(rgb24)
            .map_err(|e| RenderError::Export(format!("PDF PNG-stream encode error: {e}")))?;
    }

    // Parse PNG chunks after 8-byte signature and concatenate every `IDAT` chunk payload
    let mut idat = Vec::with_capacity(png_bytes.len());
    let mut pos = 8usize;
    while pos + 12 <= png_bytes.len() {
        let len = u32::from_be_bytes([
            png_bytes[pos],
            png_bytes[pos + 1],
            png_bytes[pos + 2],
            png_bytes[pos + 3],
        ]) as usize;
        let ctype = &png_bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.saturating_add(len);
        if data_end + 4 > png_bytes.len() {
            break;
        }
        if ctype == b"IDAT" {
            idat.extend_from_slice(&png_bytes[data_start..data_end]);
        }
        pos = data_end + 4;
    }
    if idat.is_empty() {
        return Err(RenderError::Export(
            "Failed to extract IDAT stream for PDF".into(),
        ));
    }
    Ok(idat)
}

// ============================================================================
// 2, 5, 6. Windows WIC Encoders (JPEG w/ quality & EXIF, TIFF 300 DPI, AVIF)
// ============================================================================

struct ScopedWic {
    factory: Option<IWICImagingFactory>,
    com_owned: bool,
}

impl ScopedWic {
    fn create() -> Result<Self, RenderError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let com_owned = if hr.is_ok() {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            return Err(RenderError::Wic(format!("CoInitializeEx failed: {hr:?}")));
        };

        let factory: Result<IWICImagingFactory, _> =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) };
        match factory {
            Ok(f) => Ok(Self {
                factory: Some(f),
                com_owned,
            }),
            Err(e) => {
                if com_owned {
                    unsafe {
                        CoUninitialize();
                    }
                }
                Err(RenderError::Wic(format!("WIC factory creation failed: {e}")))
            }
        }
    }

    fn factory(&self) -> &IWICImagingFactory {
        self.factory.as_ref().expect("ScopedWic factory live")
    }
}

impl Drop for ScopedWic {
    fn drop(&mut self) {
        // Drop IWICImagingFactory strictly BEFORE CoUninitialize (even during stack unwinding).
        self.factory = None;
        if self.com_owned {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn with_wic_factory<T, F>(f: F) -> Result<T, RenderError>
where
    F: FnOnce(&IWICImagingFactory) -> Result<T, RenderError>,
{
    let wic = ScopedWic::create()?;
    f(wic.factory())
}

fn read_hglobal_stream(stream: &windows::Win32::System::Com::IStream) -> Result<Vec<u8>, RenderError> {
    unsafe {
        let mut stat = STATSTG::default();
        stream
            .Stat(&mut stat, STATFLAG_NONAME)
            .map_err(|e| RenderError::Wic(format!("IStream::Stat failed: {e}")))?;
        let hglobal: HGLOBAL = GetHGlobalFromStream(stream)
            .map_err(|e| RenderError::Wic(format!("GetHGlobalFromStream failed: {e}")))?;
        let alloc_size = GlobalSize(hglobal);
        let size = (stat.cbSize as usize).min(alloc_size);
        if size == 0 {
            return Ok(Vec::new());
        }
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return Err(RenderError::Wic("GlobalLock returned null".into()));
        }
        let slice = std::slice::from_raw_parts(ptr as *const u8, size);
        let bytes = slice.to_vec();
        let _ = GlobalUnlock(hglobal);
        Ok(bytes)
    }
}

fn encode_jpeg_wic(
    frame: &RgbaFrame,
    quality: u8,
    write_exif: bool,
) -> Result<Vec<u8>, RenderError> {
    let bgr = flatten_to_rgb24(frame, true);
    let stride = frame.width * 3;
    let q_f32 = (quality.clamp(1, 100) as f32) / 100.0;

    let raw_jpg = with_wic_factory(|factory| unsafe {
        let istream = CreateStreamOnHGlobal(HGLOBAL::default(), true)
            .map_err(|e| RenderError::Wic(format!("CreateStreamOnHGlobal failed: {e}")))?;

        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .map_err(|e| RenderError::Wic(format!("CreateEncoder(JPEG) failed: {e}")))?;
        encoder
            .Initialize(&istream, WICBitmapEncoderNoCache)
            .map_err(|e| RenderError::Wic(format!("JPEG encoder Initialize failed: {e}")))?;

        let mut frame_enc = None;
        let mut prop_bag: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_enc, &mut prop_bag)
            .map_err(|e| RenderError::Wic(format!("JPEG CreateNewFrame failed: {e}")))?;
        let frame_enc = frame_enc
            .ok_or_else(|| RenderError::Wic("JPEG CreateNewFrame returned null".into()))?;

        if let Some(ref bag) = prop_bag {
            let mut name_utf16: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let prop = PROPBAG2 {
                pstrName: windows::core::PWSTR(name_utf16.as_mut_ptr()),
                ..Default::default()
            };
            let val = VARIANT::from(q_f32);
            let _ = bag.Write(1, &prop, &val);
        }

        frame_enc
            .Initialize(prop_bag.as_ref())
            .map_err(|e| RenderError::Wic(format!("JPEG frame Initialize failed: {e}")))?;
        frame_enc
            .SetSize(frame.width, frame.height)
            .map_err(|e| RenderError::Wic(format!("JPEG SetSize failed: {e}")))?;

        let mut pix_fmt = GUID_WICPixelFormat24bppBGR;
        frame_enc
            .SetPixelFormat(&mut pix_fmt)
            .map_err(|e| RenderError::Wic(format!("JPEG SetPixelFormat failed: {e}")))?;
        frame_enc
            .WritePixels(frame.height, stride, &bgr)
            .map_err(|e| RenderError::Wic(format!("JPEG WritePixels failed: {e}")))?;
        frame_enc
            .Commit()
            .map_err(|e| RenderError::Wic(format!("JPEG frame Commit failed: {e}")))?;
        encoder
            .Commit()
            .map_err(|e| RenderError::Wic(format!("JPEG encoder Commit failed: {e}")))?;

        read_hglobal_stream(&istream)
    })?;

    if !write_exif || raw_jpg.len() < 4 || raw_jpg[0] != 0xFF || raw_jpg[1] != 0xD8 {
        return Ok(raw_jpg);
    }

    // Inject valid JPEG APP1 EXIF segment immediately after SOI (`FF D8`)
    let exif_tiff = build_exif_tiff_payload(frame.width, frame.height);
    let app1_payload_len = 2 + 6 + exif_tiff.len(); // length field + "Exif\0\0" + TIFF
    let mut with_exif = Vec::with_capacity(raw_jpg.len() + app1_payload_len + 2);
    with_exif.extend_from_slice(&raw_jpg[..2]);
    with_exif.extend_from_slice(&[0xFF, 0xE1]);
    with_exif.extend_from_slice(&(app1_payload_len as u16).to_be_bytes());
    with_exif.extend_from_slice(b"Exif\0\0");
    with_exif.extend_from_slice(&exif_tiff);
    with_exif.extend_from_slice(&raw_jpg[2..]);
    Ok(with_exif)
}

fn encode_tiff_wic(frame: &RgbaFrame) -> Result<Vec<u8>, RenderError> {
    let bgra = frame.to_bgra();
    with_wic_factory(|factory| unsafe {
        let istream = CreateStreamOnHGlobal(HGLOBAL::default(), true)
            .map_err(|e| RenderError::Wic(format!("CreateStreamOnHGlobal failed: {e}")))?;

        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatTiff, std::ptr::null())
            .map_err(|e| RenderError::Wic(format!("CreateEncoder(TIFF) failed: {e}")))?;
        encoder
            .Initialize(&istream, WICBitmapEncoderNoCache)
            .map_err(|e| RenderError::Wic(format!("TIFF Initialize failed: {e}")))?;

        let mut frame_enc = None;
        let mut prop_bag: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_enc, &mut prop_bag)
            .map_err(|e| RenderError::Wic(format!("TIFF CreateNewFrame failed: {e}")))?;
        let frame_enc = frame_enc
            .ok_or_else(|| RenderError::Wic("TIFF CreateNewFrame returned null".into()))?;

        frame_enc
            .Initialize(prop_bag.as_ref())
            .map_err(|e| RenderError::Wic(format!("TIFF frame Initialize failed: {e}")))?;
        frame_enc
            .SetSize(bgra.width, bgra.height)
            .map_err(|e| RenderError::Wic(format!("TIFF SetSize failed: {e}")))?;
        // PixPin TIFF spec: 300 DPI lossless with alpha
        frame_enc
            .SetResolution(300.0, 300.0)
            .map_err(|e| RenderError::Wic(format!("TIFF SetResolution(300 DPI) failed: {e}")))?;

        let mut pix_fmt = GUID_WICPixelFormat32bppBGRA;
        frame_enc
            .SetPixelFormat(&mut pix_fmt)
            .map_err(|e| RenderError::Wic(format!("TIFF SetPixelFormat failed: {e}")))?;
        frame_enc
            .WritePixels(bgra.height, bgra.stride, &bgra.data)
            .map_err(|e| RenderError::Wic(format!("TIFF WritePixels failed: {e}")))?;
        frame_enc
            .Commit()
            .map_err(|e| RenderError::Wic(format!("TIFF frame Commit failed: {e}")))?;
        encoder
            .Commit()
            .map_err(|e| RenderError::Wic(format!("TIFF encoder Commit failed: {e}")))?;

        read_hglobal_stream(&istream)
    })
}

fn encode_avif_wic(frame: &RgbaFrame, quality: u8) -> Result<Vec<u8>, RenderError> {
    let bgra = frame.to_bgra();
    let q_f32 = (quality.clamp(1, 100) as f32) / 100.0;
    with_wic_factory(|factory| unsafe {
        let istream = CreateStreamOnHGlobal(HGLOBAL::default(), true)
            .map_err(|e| RenderError::Wic(format!("CreateStreamOnHGlobal failed: {e}")))?;

        let encoder = factory
            .CreateEncoder(&GUID_CONTAINER_FORMAT_AVIF, std::ptr::null())
            .map_err(|e| {
                RenderError::Export(format!(
                    "WIC AVIF encoder is not available on this Windows system (install Microsoft AV1 Video Extension): {e}"
                ))
            })?;
        encoder
            .Initialize(&istream, WICBitmapEncoderNoCache)
            .map_err(|e| RenderError::Export(format!("AVIF Initialize failed: {e}")))?;

        let mut frame_enc = None;
        let mut prop_bag: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_enc, &mut prop_bag)
            .map_err(|e| RenderError::Export(format!("AVIF CreateNewFrame failed: {e}")))?;
        let frame_enc = frame_enc
            .ok_or_else(|| RenderError::Export("AVIF CreateNewFrame returned null".into()))?;

        if let Some(ref bag) = prop_bag {
            let mut name_utf16: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let prop = PROPBAG2 {
                pstrName: windows::core::PWSTR(name_utf16.as_mut_ptr()),
                ..Default::default()
            };
            let val = VARIANT::from(q_f32);
            let _ = bag.Write(1, &prop, &val);
        }

        frame_enc
            .Initialize(prop_bag.as_ref())
            .map_err(|e| RenderError::Export(format!("AVIF frame Initialize failed: {e}")))?;
        frame_enc
            .SetSize(bgra.width, bgra.height)
            .map_err(|e| RenderError::Export(format!("AVIF SetSize failed: {e}")))?;

        let mut pix_fmt = GUID_WICPixelFormat32bppBGRA;
        frame_enc
            .SetPixelFormat(&mut pix_fmt)
            .map_err(|e| RenderError::Export(format!("AVIF SetPixelFormat failed: {e}")))?;
        frame_enc
            .WritePixels(bgra.height, bgra.stride, &bgra.data)
            .map_err(|e| RenderError::Export(format!("AVIF WritePixels failed: {e}")))?;
        frame_enc
            .Commit()
            .map_err(|e| RenderError::Export(format!("AVIF frame Commit failed: {e}")))?;
        encoder
            .Commit()
            .map_err(|e| RenderError::Export(format!("AVIF encoder Commit failed: {e}")))?;

        read_hglobal_stream(&istream)
    })
}

// ============================================================================
// 3. BMP Encoder (Pure-Rust 32-bit BGRA Windows BMP)
// ============================================================================

fn encode_bmp(frame: &RgbaFrame) -> Result<Vec<u8>, RenderError> {
    let w = frame.width;
    let h = frame.height;
    let row_bytes = (w as usize) * 4;
    let pixel_bytes = row_bytes
        .checked_mul(h as usize)
        .ok_or_else(|| RenderError::Export("BMP image size overflow".into()))?;
    let header_size = 14usize + 40usize;
    let file_size = header_size + pixel_bytes;

    let mut out = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(header_size as u32).to_le_bytes());

    // BITMAPINFOHEADER (40 bytes, bottom-up positive height)
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // 32bpp BGRA
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes()); // ~72 DPI X
    out.extend_from_slice(&2835i32.to_le_bytes()); // ~72 DPI Y
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA rows
    for y in (0..h as usize).rev() {
        let src_row = &frame.data[y * (frame.stride as usize)..y * (frame.stride as usize) + row_bytes];
        for px in src_row.chunks_exact(4) {
            out.push(px[2]); // B
            out.push(px[1]); // G
            out.push(px[0]); // R
            out.push(px[3]); // A
        }
    }

    Ok(out)
}

// ============================================================================
// 4. WebP Encoder (Pure-Rust `image-webp` + optional RIFF VP8X/EXIF)
// ============================================================================

fn encode_webp(frame: &RgbaFrame, write_exif: bool) -> Result<Vec<u8>, RenderError> {
    let tight = tight_rgba_bytes(frame);
    let mut raw_webp = Vec::new();
    let encoder = image_webp::WebPEncoder::new(&mut raw_webp);
    encoder
        .encode(&tight, frame.width, frame.height, image_webp::ColorType::Rgba8)
        .map_err(|e| RenderError::Export(format!("WebP encode error: {e}")))?;

    if !write_exif || raw_webp.len() < 20 || &raw_webp[0..4] != b"RIFF" || &raw_webp[8..12] != b"WEBP"
    {
        return Ok(raw_webp);
    }

    // Wrap single VP8L chunk inside extended RIFF container (VP8X + VP8L + EXIF)
    let vp8_chunk = &raw_webp[12..];
    let exif = build_exif_tiff_payload(frame.width, frame.height);
    let mut out = Vec::with_capacity(12 + 18 + vp8_chunk.len() + 8 + exif.len() + 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&0u32.to_le_bytes()); // patched below
    out.extend_from_slice(b"WEBP");

    // VP8X chunk (10-byte payload): bit 3 (0x08) = EXIF, bit 4 (0x10) = ALPHA
    out.extend_from_slice(b"VP8X");
    out.extend_from_slice(&10u32.to_le_bytes());
    let flags: u8 = 0x10 | 0x08;
    out.extend_from_slice(&[flags, 0, 0, 0]);
    let w_m1 = frame.width.saturating_sub(1);
    let h_m1 = frame.height.saturating_sub(1);
    out.extend_from_slice(&[
        (w_m1 & 0xFF) as u8,
        ((w_m1 >> 8) & 0xFF) as u8,
        ((w_m1 >> 16) & 0xFF) as u8,
    ]);
    out.extend_from_slice(&[
        (h_m1 & 0xFF) as u8,
        ((h_m1 >> 8) & 0xFF) as u8,
        ((h_m1 >> 16) & 0xFF) as u8,
    ]);

    // Original VP8L chunk (already padded to even length by RIFF rules)
    out.extend_from_slice(vp8_chunk);
    if vp8_chunk.len() % 2 == 1 {
        out.push(0);
    }

    // EXIF chunk
    out.extend_from_slice(b"EXIF");
    out.extend_from_slice(&(exif.len() as u32).to_le_bytes());
    out.extend_from_slice(&exif);
    if exif.len() % 2 == 1 {
        out.push(0);
    }

    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Ok(out)
}

// ============================================================================
// 7. Vector SVG Exporter (Embedded PNG Base + Vector Annotation Elements)
// ============================================================================

/// Pre-bake pixel-modifying effects (Mosaic, AutoMosaic, Eraser, MagnifierCallout) into the
/// base image while leaving vector annotations as crisp scalable SVG shapes!
fn prepare_svg_base_frame(
    frame: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    options: &ExportOptions,
) -> Result<RgbaFrame, RenderError> {
    let Some(sc) = scene.filter(|s| !s.annotations_hidden) else {
        if options.shadow_or_border.is_some() {
            let empty = AnnotationScene::default();
            return composite_annotations(frame, &empty, None, 0, options.shadow_or_border);
        }
        return Ok(frame.clone());
    };
    let has_raster_ops = sc.items.iter().any(|it| {
        it.visible
            && matches!(
                it.kind,
                AnnotationKind::Mosaic(_)
                    | AnnotationKind::AutoMosaic(_)
                    | AnnotationKind::Eraser(_)
                    | AnnotationKind::MagnifierCallout(_)
            )
    });
    if !has_raster_ops && options.shadow_or_border.is_none() {
        return Ok(frame.clone());
    }
    let mut raster_only = AnnotationScene::default();
    for it in &sc.items {
        if it.visible
            && matches!(
                it.kind,
                AnnotationKind::Mosaic(_)
                    | AnnotationKind::AutoMosaic(_)
                    | AnnotationKind::Eraser(_)
                    | AnnotationKind::MagnifierCallout(_)
            )
        {
            raster_only.items.push(it.clone());
        }
    }
    composite_annotations(frame, &raster_only, None, 0, options.shadow_or_border)
}

fn encode_svg(
    base: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    options: &ExportOptions,
    scale_x: f32,
    scale_y: f32,
) -> Result<Vec<u8>, RenderError> {
    let png_bytes = encode_png(base, false)?;
    let b64 = encode_base64(&png_bytes);
    let w = base.width;
    let h = base.height;

    let mut svg = String::with_capacity(b64.len() + 4096);
    svg.push_str(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\n"
    ));

    let has_clip = options.corner_radius > 0;
    svg.push_str("  <defs>\n");
    if has_clip {
        let r = options.corner_radius.min(100);
        svg.push_str(&format!(
            "    <clipPath id=\"swiftpin-round\"><rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" rx=\"{r}\" ry=\"{r}\"/></clipPath>\n"
        ));
    }
    svg.push_str("  </defs>\n");

    if has_clip {
        svg.push_str("  <g clip-path=\"url(#swiftpin-round)\">\n");
    }

    svg.push_str(&format!(
        "  <image x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" href=\"data:image/png;base64,{b64}\"/>\n"
    ));

    if let Some(sc) = scene.filter(|s| !s.annotations_hidden) {
        let tf_attr = if (scale_x - 1.0).abs() > 1e-3 || (scale_y - 1.0).abs() > 1e-3 {
            format!(" transform=\"scale({scale_x:.4},{scale_y:.4})\"")
        } else {
            String::new()
        };
        svg.push_str(&format!("  <g id=\"annotations\"{tf_attr}>\n"));

        // Emit Spotlight union mask if any spotlight exists
        let spotlights: Vec<_> = sc
            .items
            .iter()
            .filter(|it| it.visible)
            .filter_map(|it| match &it.kind {
                AnnotationKind::Spotlight(sp) => Some(sp),
                _ => None,
            })
            .collect();
        if !spotlights.is_empty() {
            let mask_op = spotlights.last().map_or(0.7, |s| s.mask_opacity);
            svg.push_str("    <mask id=\"spotlight-mask\">\n");
            svg.push_str(&format!(
                "      <rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"white\"/>\n"
            ));
            for sp in &spotlights {
                match sp.shape {
                    SpotlightShape::Rectangle => svg.push_str(&format!(
                        "      <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" rx=\"{:.2}\" fill=\"black\"/>\n",
                        sp.bounds.x, sp.bounds.y, sp.bounds.width, sp.bounds.height, sp.corner_radius
                    )),
                    SpotlightShape::Ellipse => svg.push_str(&format!(
                        "      <ellipse cx=\"{:.2}\" cy=\"{:.2}\" rx=\"{:.2}\" ry=\"{:.2}\" fill=\"black\"/>\n",
                        sp.bounds.x + sp.bounds.width * 0.5,
                        sp.bounds.y + sp.bounds.height * 0.5,
                        sp.bounds.width * 0.5,
                        sp.bounds.height * 0.5
                    )),
                }
            }
            svg.push_str("    </mask>\n");
            svg.push_str(&format!(
                "    <rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"#000000\" fill-opacity=\"{mask_op:.3}\" mask=\"url(#spotlight-mask)\"/>\n"
            ));
        }

        for item in &sc.items {
            if !item.visible {
                continue;
            }
            emit_svg_annotation(&mut svg, &item.kind, w, h);
        }
        svg.push_str("  </g>\n");
    }

    if has_clip {
        svg.push_str("  </g>\n");
    }
    svg.push_str("</svg>\n");
    Ok(svg.into_bytes())
}

fn emit_svg_annotation(svg: &mut String, kind: &AnnotationKind, canvas_w: u32, canvas_h: u32) {
    match kind {
        AnnotationKind::Geometry(g) => {
            let col = svg_color(g.color);
            let op = (g.color.a as f32 / 255.0) * g.opacity;
            let fill = if g.filled { col.as_str() } else { "none" };
            let stroke = if g.filled { "none" } else { col.as_str() };
            let dash = svg_dasharray(g.dash, g.stroke_width);
            let c = g.bounds.center();
            let rot = if g.rotation_deg.abs() > 1e-3 {
                format!(" transform=\"rotate({:.2} {:.2} {:.2})\"", g.rotation_deg, c.x, c.y)
            } else {
                String::new()
            };
            match g.shape {
                GeometryShape::Rectangle { corner_radius } => {
                    svg.push_str(&format!(
                        "    <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" rx=\"{:.2}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{:.2}\" opacity=\"{op:.3}\"{dash}{rot}/>\n",
                        g.bounds.x, g.bounds.y, g.bounds.width, g.bounds.height, corner_radius, g.stroke_width
                    ));
                }
                GeometryShape::Ellipse { .. } => {
                    svg.push_str(&format!(
                        "    <ellipse cx=\"{:.2}\" cy=\"{:.2}\" rx=\"{:.2}\" ry=\"{:.2}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{:.2}\" opacity=\"{op:.3}\"{dash}{rot}/>\n",
                        c.x, c.y, g.bounds.width * 0.5, g.bounds.height * 0.5, g.stroke_width
                    ));
                }
            }
        }
        AnnotationKind::Polyline(p) => {
            if p.points.len() >= 2 {
                let col = svg_color(p.color);
                let op = (p.color.a as f32 / 255.0) * p.opacity;
                let pts: String = p
                    .points
                    .iter()
                    .map(|pt| format!("{:.2},{:.2}", pt.x, pt.y))
                    .collect::<Vec<_>>()
                    .join(" ");
                let dash = svg_dasharray(p.dash, p.stroke_width);
                if p.filled_polygon {
                    svg.push_str(&format!(
                        "    <polygon points=\"{pts}\" fill=\"{col}\" stroke=\"{col}\" stroke-width=\"{:.2}\" opacity=\"{op:.3}\"{dash}/>\n",
                        p.stroke_width
                    ));
                } else {
                    svg.push_str(&format!(
                        "    <polyline points=\"{pts}\" fill=\"none\" stroke=\"{col}\" stroke-width=\"{:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" opacity=\"{op:.3}\"{dash}/>\n",
                        p.stroke_width
                    ));
                }
            }
        }
        AnnotationKind::Arrow(a) => {
            let col = svg_color(a.color);
            let op = (a.color.a as f32 / 255.0) * a.opacity;
            let dash = svg_dasharray(a.dash, a.stroke_width);
            let d = if let Some(c) = a.bend_control {
                format!(
                    "M {:.2} {:.2} Q {:.2} {:.2} {:.2} {:.2}",
                    a.start.x, a.start.y, c.x, c.y, a.end.x, a.end.y
                )
            } else {
                format!("M {:.2} {:.2} L {:.2} {:.2}", a.start.x, a.start.y, a.end.x, a.end.y)
            };
            svg.push_str(&format!(
                "    <path d=\"{d}\" fill=\"none\" stroke=\"{col}\" stroke-width=\"{:.2}\" stroke-linecap=\"round\" opacity=\"{op:.3}\"{dash}/>\n",
                a.stroke_width
            ));
            // Triangular head at end
            let ref_pt = a.bend_control.unwrap_or(a.start);
            let dx = a.end.x - ref_pt.x;
            let dy = a.end.y - ref_pt.y;
            let len = (dx * dx + dy * dy).sqrt().max(1e-4);
            let ux = dx / len;
            let uy = dy / len;
            let nx = -uy;
            let ny = ux;
            let hl = (a.stroke_width * 3.8).max(11.0);
            let hw = hl * 0.55;
            let bx = a.end.x - ux * hl;
            let by = a.end.y - uy * hl;
            svg.push_str(&format!(
                "    <polygon points=\"{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}\" fill=\"{col}\" opacity=\"{op:.3}\"/>\n",
                a.end.x,
                a.end.y,
                bx + nx * hw,
                by + ny * hw,
                bx - nx * hw,
                by - ny * hw
            ));
        }
        AnnotationKind::SerialNumber(s) => {
            let col = svg_color(s.color);
            let fg = svg_color(s.foreground_color.unwrap_or(RgbaColor::WHITE));
            let label = escape_xml(&format_serial_number(s.number, s.format));
            let op = (s.color.a as f32 / 255.0) * s.opacity;
            match s.style {
                SerialBadgeStyle::RoundedSquare => svg.push_str(&format!(
                    "    <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" rx=\"{:.2}\" fill=\"{col}\" opacity=\"{op:.3}\"/>\n",
                    s.position.x - s.radius,
                    s.position.y - s.radius,
                    s.radius * 2.0,
                    s.radius * 2.0,
                    s.radius * 0.35
                )),
                SerialBadgeStyle::HollowCircle => svg.push_str(&format!(
                    "    <circle cx=\"{:.2}\" cy=\"{:.2}\" r=\"{:.2}\" fill=\"none\" stroke=\"{col}\" stroke-width=\"2.5\" opacity=\"{op:.3}\"/>\n",
                    s.position.x, s.position.y, s.radius
                )),
                SerialBadgeStyle::TextOnly => {}
                _ => svg.push_str(&format!(
                    "    <circle cx=\"{:.2}\" cy=\"{:.2}\" r=\"{:.2}\" fill=\"{col}\" opacity=\"{op:.3}\"/>\n",
                    s.position.x, s.position.y, s.radius
                )),
            }
            svg.push_str(&format!(
                "    <text x=\"{:.2}\" y=\"{:.2}\" fill=\"{fg}\" font-family=\"Microsoft YaHei UI, sans-serif\" font-size=\"{:.1}\" font-weight=\"bold\" text-anchor=\"middle\" dominant-baseline=\"central\" opacity=\"{op:.3}\">{label}</text>\n",
                s.position.x,
                s.position.y,
                s.radius * 1.1
            ));
        }
        AnnotationKind::Pencil(p) => {
            if p.points.len() >= 2 {
                let col = svg_color(p.color);
                let op = (p.color.a as f32 / 255.0) * p.opacity;
                let mut d = format!("M {:.2} {:.2}", p.points[0].x, p.points[0].y);
                for pt in &p.points[1..] {
                    d.push_str(&format!(" L {:.2} {:.2}", pt.x, pt.y));
                }
                let dash = svg_dasharray(p.dash, p.stroke_width);
                svg.push_str(&format!(
                    "    <path d=\"{d}\" fill=\"none\" stroke=\"{col}\" stroke-width=\"{:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" opacity=\"{op:.3}\"{dash}/>\n",
                    p.stroke_width
                ));
            }
        }
        AnnotationKind::Highlighter(hl) => {
            let col = svg_color(hl.color);
            let op = (hl.color.a as f32 / 255.0) * hl.opacity;
            let blend = if hl.blend == HighlighterBlend::Multiply {
                " style=\"mix-blend-mode:multiply\""
            } else {
                ""
            };
            match hl.geometry {
                HighlighterGeometry::Line { start, end } => svg.push_str(&format!(
                    "    <line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"{col}\" stroke-width=\"{:.2}\" stroke-linecap=\"round\" opacity=\"{op:.3}\"{blend}/>\n",
                    start.x, start.y, end.x, end.y, hl.stroke_width
                )),
                HighlighterGeometry::Rect(r) => svg.push_str(&format!(
                    "    <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"{col}\" opacity=\"{op:.3}\"{blend}/>\n",
                    r.x, r.y, r.width, r.height
                )),
            }
        }
        AnnotationKind::Text(t) => {
            let col = svg_color(t.color);
            let escaped = escape_xml(&t.text);
            let weight = if t.bold { "bold" } else { "normal" };
            let style = if t.italic { "italic" } else { "normal" };
            let fam = escape_xml(if t.font_family.is_empty() {
                "Microsoft YaHei UI"
            } else {
                &t.font_family
            });
            svg.push_str(&format!(
                "    <text x=\"{:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{:.1}\" font-weight=\"{weight}\" font-style=\"{style}\">{escaped}</text>\n",
                t.position.x,
                t.position.y + t.font_size,
                t.font_size * t.scale
            ));
        }
        AnnotationKind::Watermark(wm) => {
            let now = TemplateContext::default().now;
            let raw_txt = expand_watermark_tokens(&wm.text_template, now);
            if raw_txt.trim().is_empty() {
                return;
            }
            let txt = escape_xml(&raw_txt);
            let col = svg_color(wm.color);
            let font_sz = wm.font_size.clamp(8.0, 80.0);
            let op = wm.opacity_percent.clamp(10, 100) as f32 / 100.0;
            let fam = escape_xml(if wm.font_family.is_empty() {
                "Microsoft YaHei UI"
            } else {
                &wm.font_family
            });
            let margin = (font_sz * 0.8).clamp(8.0, 32.0);
            let fw = canvas_w as f32;
            let fh = canvas_h as f32;

            match wm.layout {
                WatermarkLayout::DiagonalTile => {
                    let est_w = (raw_txt.chars().count().max(1) as f32) * font_sz * 0.65;
                    let est_h = font_sz * 1.3;
                    let spacing = (wm.tile_spacing as f32) * 1.8 + 16.0;
                    let step_x = (est_w + spacing).max(40.0);
                    let step_y = (est_h + spacing * 0.9 + 18.0).max(32.0);
                    svg.push_str("    <g class=\"watermark-tile\">\n");
                    let mut row_idx = 0usize;
                    let mut y = 0.0f32;
                    while y < fh + est_h {
                        let stagger = if row_idx % 2 == 1 { step_x * 0.5 } else { 0.0 };
                        let mut x = -stagger;
                        while x < fw + est_w {
                            let cx = x + est_w * 0.5;
                            let cy = y + est_h * 0.5;
                            svg.push_str(&format!(
                                "      <text x=\"{cx:.2}\" y=\"{cy:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"middle\" dominant-baseline=\"central\" opacity=\"{op:.3}\" transform=\"rotate(-30 {cx:.2} {cy:.2})\">{txt}</text>\n"
                            ));
                            x += step_x;
                        }
                        y += step_y;
                        row_idx += 1;
                    }
                    svg.push_str("    </g>\n");
                }
                WatermarkLayout::TopLeft => svg.push_str(&format!(
                    "    <text x=\"{margin:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"start\" opacity=\"{op:.3}\">{txt}</text>\n",
                    margin + font_sz
                )),
                WatermarkLayout::TopCenter => svg.push_str(&format!(
                    "    <text x=\"{:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"middle\" opacity=\"{op:.3}\">{txt}</text>\n",
                    fw * 0.5,
                    margin + font_sz
                )),
                WatermarkLayout::TopRight => svg.push_str(&format!(
                    "    <text x=\"{:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"end\" opacity=\"{op:.3}\">{txt}</text>\n",
                    (fw - margin).max(0.0),
                    margin + font_sz
                )),
                WatermarkLayout::Center => svg.push_str(&format!(
                    "    <text x=\"{:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"middle\" dominant-baseline=\"central\" opacity=\"{op:.3}\">{txt}</text>\n",
                    fw * 0.5,
                    fh * 0.5
                )),
                WatermarkLayout::BottomLeft => svg.push_str(&format!(
                    "    <text x=\"{margin:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"start\" opacity=\"{op:.3}\">{txt}</text>\n",
                    (fh - margin).max(font_sz)
                )),
                WatermarkLayout::BottomCenter => svg.push_str(&format!(
                    "    <text x=\"{:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"middle\" opacity=\"{op:.3}\">{txt}</text>\n",
                    fw * 0.5,
                    (fh - margin).max(font_sz)
                )),
                WatermarkLayout::BottomRight => svg.push_str(&format!(
                    "    <text x=\"{:.2}\" y=\"{:.2}\" fill=\"{col}\" font-family=\"{fam}, sans-serif\" font-size=\"{font_sz:.1}\" text-anchor=\"end\" opacity=\"{op:.3}\">{txt}</text>\n",
                    (fw - margin).max(0.0),
                    (fh - margin).max(font_sz)
                )),
            }
        }
        AnnotationKind::Mosaic(_)
        | AnnotationKind::AutoMosaic(_)
        | AnnotationKind::Eraser(_)
        | AnnotationKind::Spotlight(_)
        | AnnotationKind::MagnifierCallout(_) => {}
    }
}

fn svg_color(c: RgbaColor) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn svg_dasharray(dash: LineDashStyle, sw: f32) -> String {
    let u = sw.max(2.0);
    match dash {
        LineDashStyle::Solid | LineDashStyle::Wavy => String::new(),
        LineDashStyle::Dash => format!(" stroke-dasharray=\"{:.1},{:.1}\"", u * 3.0, u * 2.0),
        LineDashStyle::Dot => format!(" stroke-dasharray=\"{:.1},{:.1}\"", u * 0.8, u * 1.8),
        LineDashStyle::DashDot => format!(
            " stroke-dasharray=\"{:.1},{:.1},{:.1},{:.1}\"",
            u * 3.0,
            u * 1.6,
            u * 0.8,
            u * 1.6
        ),
        LineDashStyle::DashDotDot => format!(
            " stroke-dasharray=\"{:.1},{:.1},{:.1},{:.1},{:.1},{:.1}\"",
            u * 3.0,
            u * 1.5,
            u * 0.8,
            u * 1.4,
            u * 0.8,
            u * 1.5
        ),
    }
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

// ============================================================================
// 8. `[PRO/PAID]` Native Pure-Rust PDF 1.4 Writer (Margins + Multi-Page Long-Shot Pagination)
// ============================================================================

struct PdfPageSlice {
    page_w_pt: f32,
    page_h_pt: f32,
    draw_x_pt: f32,
    draw_y_pt: f32,
    draw_w_pt: f32,
    draw_h_pt: f32,
    img_w: u32,
    img_h: u32,
    stream_bytes: Vec<u8>,
    is_jpeg: bool,
}

fn encode_pdf(
    frame: &RgbaFrame,
    pdf_cfg: &PdfExportConfig,
    quality: u8,
) -> Result<Vec<u8>, RenderError> {
    const MM_TO_PT: f32 = 72.0 / 25.4;
    const PX_TO_PT: f32 = 72.0 / 96.0;

    let margin_pt = pdf_cfg.margin_mm.max(0.0) * MM_TO_PT;
    let fit_to_image = pdf_cfg.page_width_mm <= 0.0 || pdf_cfg.page_height_mm <= 0.0;

    let mut slices: Vec<PdfPageSlice> = Vec::new();
    let use_jpeg = quality < 95;

    let encode_slice_stream = |slice_frame: &RgbaFrame| -> Result<(Vec<u8>, bool), RenderError> {
        if use_jpeg {
            if let Ok(jpg) = encode_jpeg_wic(slice_frame, quality, false) {
                return Ok((jpg, true));
            }
        }
        let rgb = flatten_to_rgb24(slice_frame, false);
        let idat = encode_rgb_png_idat_zlib(slice_frame.width, slice_frame.height, &rgb)?;
        Ok((idat, false))
    };

    if fit_to_image {
        let img_w_pt = frame.width as f32 * PX_TO_PT;
        let img_h_pt = frame.height as f32 * PX_TO_PT;
        let page_w_pt = img_w_pt + margin_pt * 2.0;
        let page_h_pt = img_h_pt + margin_pt * 2.0;
        let (stream_bytes, is_jpeg) = encode_slice_stream(frame)?;
        slices.push(PdfPageSlice {
            page_w_pt,
            page_h_pt,
            draw_x_pt: margin_pt,
            draw_y_pt: margin_pt,
            draw_w_pt: img_w_pt,
            draw_h_pt: img_h_pt,
            img_w: frame.width,
            img_h: frame.height,
            stream_bytes,
            is_jpeg,
        });
    } else {
        let page_w_pt = (pdf_cfg.page_width_mm * MM_TO_PT).max(72.0);
        let page_h_pt = (pdf_cfg.page_height_mm * MM_TO_PT).max(72.0);
        let max_margin = (page_w_pt.min(page_h_pt) * 0.4).max(0.0);
        let m = margin_pt.min(max_margin);
        let printable_w = (page_w_pt - 2.0 * m).max(16.0);
        let printable_h = (page_h_pt - 2.0 * m).max(16.0);

        let scale_fit_w = printable_w / (frame.width as f32);
        let scaled_total_h = (frame.height as f32) * scale_fit_w;

        if pdf_cfg.paginate_long_image && scaled_total_h > printable_h + 0.5 {
            // Split tall/long screenshot across multiple pages vertically!
            let max_slice_px = ((printable_h / scale_fit_w).floor() as u32).max(1);
            let mut y = 0u32;
            while y < frame.height {
                let sh = (frame.height - y).min(max_slice_px);
                let crop_rect = core_types::PhysicalRect::new(0, y as i32, frame.width, sh);
                let sub = frame
                    .crop(crop_rect)
                    .ok_or_else(|| RenderError::Export("PDF page slice crop failed".into()))?;
                let draw_w = printable_w;
                let draw_h = (sh as f32) * scale_fit_w;
                // Align slice to top of printable area (PDF origin is bottom-left!)
                let draw_y = page_h_pt - m - draw_h;
                let (stream_bytes, is_jpeg) = encode_slice_stream(&sub)?;
                slices.push(PdfPageSlice {
                    page_w_pt,
                    page_h_pt,
                    draw_x_pt: m,
                    draw_y_pt: draw_y,
                    draw_w_pt: draw_w,
                    draw_h_pt: draw_h,
                    img_w: sub.width,
                    img_h: sub.height,
                    stream_bytes,
                    is_jpeg,
                });
                y += sh;
            }
        } else {
            // Single page scaled proportionally to fit within printable_w x printable_h
            let scale = (printable_w / frame.width as f32).min(printable_h / frame.height as f32);
            let draw_w = frame.width as f32 * scale;
            let draw_h = frame.height as f32 * scale;
            let draw_x = m + (printable_w - draw_w) * 0.5;
            let draw_y = page_h_pt - m - draw_h;
            let (stream_bytes, is_jpeg) = encode_slice_stream(frame)?;
            slices.push(PdfPageSlice {
                page_w_pt,
                page_h_pt,
                draw_x_pt: draw_x,
                draw_y_pt: draw_y,
                draw_w_pt: draw_w,
                draw_h_pt: draw_h,
                img_w: frame.width,
                img_h: frame.height,
                stream_bytes,
                is_jpeg,
            });
        }
    }

    // Assemble PDF 1.4 document with exact xref table
    // Object IDs:
    //   1: Catalog
    //   2: Pages
    //   For page i (0..N):
    //     page_obj    = 3 + i * 3
    //     image_obj   = 4 + i * 3
    //     content_obj = 5 + i * 3
    let page_count = slices.len();
    let total_objects = 2 + page_count * 3;
    let mut offsets: Vec<usize> = vec![0; total_objects + 1];

    let mut pdf = Vec::with_capacity(
        slices.iter().map(|s| s.stream_bytes.len() + 512).sum::<usize>() + 1024,
    );
    // Header + binary comment (recommended by PDF spec when binary streams exist)
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // Object 1: Catalog
    offsets[1] = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // Object 2: Pages
    offsets[2] = pdf.len();
    let kids: String = (0..page_count)
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    pdf.extend_from_slice(
        format!("2 0 obj\n<< /Type /Pages /Kids [ {kids} ] /Count {page_count} >>\nendobj\n")
            .as_bytes(),
    );

    for (i, slice) in slices.iter().enumerate() {
        let page_id = 3 + i * 3;
        let img_id = 4 + i * 3;
        let content_id = 5 + i * 3;

        // Page object
        offsets[page_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{page_id} 0 obj\n\
                 << /Type /Page /Parent 2 0 R \
                 /MediaBox [0 0 {:.2} {:.2}] \
                 /Resources << /XObject << /Im0 {img_id} 0 R >> >> \
                 /Contents {content_id} 0 R >>\n\
                 endobj\n",
                slice.page_w_pt, slice.page_h_pt
            )
            .as_bytes(),
        );

        // Image XObject
        offsets[img_id] = pdf.len();
        let filter_spec = if slice.is_jpeg {
            "/Filter /DCTDecode".to_string()
        } else {
            format!(
                "/Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors 3 /BitsPerComponent 8 /Columns {} >>",
                slice.img_w
            )
        };
        pdf.extend_from_slice(
            format!(
                "{img_id} 0 obj\n\
                 << /Type /XObject /Subtype /Image \
                 /Width {} /Height {} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
                 {filter_spec} /Length {} >>\nstream\n",
                slice.img_w,
                slice.img_h,
                slice.stream_bytes.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&slice.stream_bytes);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        // Page Content Stream placing Im0 via `cm` matrix
        let content = format!(
            "q\n{:.3} 0 0 {:.3} {:.3} {:.3} cm\n/Im0 Do\nQ\n",
            slice.draw_w_pt, slice.draw_h_pt, slice.draw_x_pt, slice.draw_y_pt
        );
        offsets[content_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{content_id} 0 obj\n<< /Length {} >>\nstream\n{content}endstream\nendobj\n",
                content.len()
            )
            .as_bytes(),
        );
    }

    // XRef table
    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", total_objects + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }

    // Trailer
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            total_objects + 1
        )
        .as_bytes(),
    );

    Ok(pdf)
}
