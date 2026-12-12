//! Pure-Rust spec-compliant Animated WebP (RIFF `WEBP` + `VP8X` + `ANIM` + `ANMF` + `VP8L`)
//! and APNG (`acTL` + `fcTL` + `IDAT`/`fdAT`) encoders with zero external runtime dependencies.

use crate::error::RecorderError;
use crate::gif_enc::{compute_dirty_rect, extract_tight_rgba};
use core_types::RgbaFrame;

/// Write a 24-bit unsigned little-endian integer (WebP VP8X/ANMF wire format).
#[inline]
fn push_u24_le(buf: &mut Vec<u8>, value: u32) {
    buf.push((value & 0xFF) as u8);
    buf.push(((value >> 8) & 0xFF) as u8);
    buf.push(((value >> 16) & 0xFF) as u8);
}

/// Extract the raw `VP8L` chunk (4-byte FourCC + 4-byte LE size + payload + even pad byte)
/// from a single-frame lossless WebP buffer produced by `image-webp`.
fn extract_vp8l_chunk(single_webp: &[u8]) -> Result<&[u8], RecorderError> {
    if single_webp.len() < 20
        || &single_webp[0..4] != b"RIFF"
        || &single_webp[8..12] != b"WEBP"
    {
        return Err(RecorderError::WebpEncode(
            "unexpected single-frame WebP container header".into(),
        ));
    }

    let mut pos = 12usize;
    while pos + 8 <= single_webp.len() {
        let fourcc = &single_webp[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            single_webp[pos + 4],
            single_webp[pos + 5],
            single_webp[pos + 6],
            single_webp[pos + 7],
        ]) as usize;
        let padded_len = (chunk_len + 1) & !1;
        let chunk_end = pos + 8 + padded_len;
        if chunk_end > single_webp.len() {
            // Handle case where final odd chunk didn't have trailing pad byte in slice.
            if pos + 8 + chunk_len <= single_webp.len() && fourcc == b"VP8L" {
                return Ok(&single_webp[pos..pos + 8 + chunk_len]);
            }
            return Err(RecorderError::WebpEncode("truncated WebP chunk".into()));
        }
        if fourcc == b"VP8L" {
            return Ok(&single_webp[pos..chunk_end]);
        }
        pos = chunk_end;
    }

    Err(RecorderError::WebpEncode(
        "VP8L bitstream chunk not found in encoded WebP frame".into(),
    ))
}

/// Crop an RGBA8 sub-rectangle from a tight canvas buffer.
fn crop_rgba_subrect(
    canvas: &[u8],
    canvas_w: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let mut sub = vec![0u8; (w as usize) * (h as usize) * 4];
    let row_bytes = (w as usize) * 4;
    for row in 0..h as usize {
        let src_off = ((y as usize + row) * (canvas_w as usize) + x as usize) * 4;
        let dst_off = row * row_bytes;
        sub[dst_off..dst_off + row_bytes].copy_from_slice(&canvas[src_off..src_off + row_bytes]);
    }
    sub
}

/// Encode `(RgbaFrame, delay_ms)` frames into a spec-compliant Animated WebP byte buffer:
/// `RIFF <size> WEBP` -> `VP8X` (ANIM + ALPHA flags) -> `ANIM` -> `ANMF` (with `VP8L` lossless
/// sub-chunks, dirty-rect delta cropping aligned to even WebP `ANMF` coordinates).
pub fn encode_animated_webp_frames(
    frames: &[(RgbaFrame, u32)],
) -> Result<Vec<u8>, RecorderError> {
    if frames.is_empty() {
        return Err(RecorderError::WebpEncode("no frames to encode".into()));
    }

    let canvas_w = frames[0].0.width;
    let canvas_h = frames[0].0.height;
    if canvas_w == 0 || canvas_h == 0 {
        return Err(RecorderError::WebpEncode(
            "frame dimensions must be non-zero".into(),
        ));
    }
    if canvas_w > 16_384 || canvas_h > 16_384 {
        return Err(RecorderError::WebpEncode(format!(
            "frame dimensions {canvas_w}x{canvas_h} exceed WebP VP8L 16384px limit"
        )));
    }
    for (idx, (f, _)) in frames.iter().enumerate() {
        if f.width != canvas_w || f.height != canvas_h {
            return Err(RecorderError::WebpEncode(format!(
                "frame {idx} dimensions {}x{} do not match canvas {canvas_w}x{canvas_h}",
                f.width, f.height
            )));
        }
    }

    let mut chunks = Vec::with_capacity(frames.len() * 8 * 1024);

    // 1. VP8X extended file header chunk (10-byte payload).
    // Bit 1 (0x02) = Animation, Bit 4 (0x10) = Alpha -> 0x12.
    chunks.extend_from_slice(b"VP8X");
    chunks.extend_from_slice(&10u32.to_le_bytes());
    chunks.push(0x12);
    chunks.extend_from_slice(&[0u8, 0u8, 0u8]); // reserved
    push_u24_le(&mut chunks, canvas_w - 1);
    push_u24_le(&mut chunks, canvas_h - 1);

    // 2. ANIM global animation parameters chunk (6-byte payload):
    // 4-byte BGRA background color + 2-byte loop count (0 = infinite).
    chunks.extend_from_slice(b"ANIM");
    chunks.extend_from_slice(&6u32.to_le_bytes());
    chunks.extend_from_slice(&[0u8, 0u8, 0u8, 0u8]);
    chunks.extend_from_slice(&0u16.to_le_bytes());

    // 3. Per-frame ANMF chunks containing lossless VP8L frame data.
    let mut prev_rgba: Option<Vec<u8>> = None;
    let mut single_frame_buf = Vec::new();

    for (idx, (frame, delay_ms)) in frames.iter().enumerate() {
        let tight = extract_tight_rgba(frame);
        let duration_ms = (*delay_ms).clamp(1, 0x00FF_FFFF);

        // Compute sub-frame coordinates: frame 0 is full canvas; subsequent frames crop to the
        // dirty bounding box with even (x, y) as required by ANMF (stores x/2, y/2).
        let (fx, fy, fw, fh, sub_pixels) = if idx == 0 {
            (0u32, 0u32, canvas_w, canvas_h, tight.clone())
        } else if let Some(prev) = prev_rgba.as_deref() {
            match compute_dirty_rect(prev, &tight, canvas_w, canvas_h, 0) {
                Some((dx, dy, dw, dh)) => {
                    let ex = dx & !1;
                    let ey = dy & !1;
                    let ew = (dx + dw - ex).min(canvas_w - ex);
                    let eh = (dy + dh - ey).min(canvas_h - ey);
                    let sub = crop_rgba_subrect(&tight, canvas_w, ex, ey, ew, eh);
                    (ex, ey, ew, eh, sub)
                }
                None => {
                    // Unchanged frame: emit minimal 2x2 patch at (0,0) preserving exact frame count
                    // and duration timing.
                    let mw = canvas_w.min(2);
                    let mh = canvas_h.min(2);
                    let sub = crop_rgba_subrect(&tight, canvas_w, 0, 0, mw, mh);
                    (0, 0, mw, mh, sub)
                }
            }
        } else {
            (0u32, 0u32, canvas_w, canvas_h, tight.clone())
        };

        single_frame_buf.clear();
        image_webp::WebPEncoder::new(&mut single_frame_buf)
            .encode(&sub_pixels, fw, fh, image_webp::ColorType::Rgba8)
            .map_err(|e| {
                RecorderError::WebpEncode(format!("VP8L encode frame {idx} failed: {e}"))
            })?;

        let vp8l_chunk = extract_vp8l_chunk(&single_frame_buf)?;
        // Ensure VP8L payload is at least 8 bytes so ANMF size >= 32 (required by image-webp &
        // strict WebP parsers even for 1-color solid frames).
        let raw_vp8l_len = u32::from_le_bytes([
            vp8l_chunk[4],
            vp8l_chunk[5],
            vp8l_chunk[6],
            vp8l_chunk[7],
        ]) as usize;
        let vp8l_payload = &vp8l_chunk[8..8 + raw_vp8l_len];
        let effective_vp8l_len = raw_vp8l_len.max(8);
        let vp8l_padded_len = (effective_vp8l_len + 1) & !1;

        // ANMF payload: 16-byte header + 8-byte VP8L chunk header + padded VP8L payload.
        let anmf_payload_len = 16 + 8 + vp8l_padded_len;
        chunks.extend_from_slice(b"ANMF");
        chunks.extend_from_slice(&(anmf_payload_len as u32).to_le_bytes());

        push_u24_le(&mut chunks, fx / 2);
        push_u24_le(&mut chunks, fy / 2);
        push_u24_le(&mut chunks, fw - 1);
        push_u24_le(&mut chunks, fh - 1);
        push_u24_le(&mut chunks, duration_ms);
        // Flags: bit 0 = disposal (0 = do not dispose), bit 1 = blending (1 = do not blend / overwrite).
        chunks.push(0b0000_0010);

        chunks.extend_from_slice(b"VP8L");
        chunks.extend_from_slice(&(effective_vp8l_len as u32).to_le_bytes());
        chunks.extend_from_slice(vp8l_payload);
        for _ in raw_vp8l_len..vp8l_padded_len {
            chunks.push(0);
        }

        prev_rgba = Some(tight);
    }

    // Wrap in RIFF WEBP header: RIFF size = 4 ("WEBP") + chunks.len().
    let riff_size = (4 + chunks.len()) as u32;
    let mut out = Vec::with_capacity(12 + chunks.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&chunks);
    Ok(out)
}

/// Encode `(RgbaFrame, delay_ms)` frames into a spec-compliant APNG byte buffer (`acTL`, `fcTL`,
/// `IDAT`, `fdAT`) using the pure-Rust `png` crate.
pub fn encode_apng_frames(frames: &[(RgbaFrame, u32)]) -> Result<Vec<u8>, RecorderError> {
    if frames.is_empty() {
        return Err(RecorderError::ApngEncode("no frames to encode".into()));
    }

    let width = frames[0].0.width;
    let height = frames[0].0.height;
    if width == 0 || height == 0 {
        return Err(RecorderError::ApngEncode(
            "frame dimensions must be non-zero".into(),
        ));
    }
    for (idx, (f, _)) in frames.iter().enumerate() {
        if f.width != width || f.height != height {
            return Err(RecorderError::ApngEncode(format!(
                "frame {idx} dimensions {}x{} do not match canvas {width}x{height}",
                f.width, f.height
            )));
        }
    }

    let mut out = Vec::with_capacity(frames.len() * 8 * 1024);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder
            .set_animated(frames.len() as u32, 0)
            .map_err(|e| RecorderError::ApngEncode(format!("APNG set_animated: {e}")))?;
        encoder
            .set_dispose_op(png::DisposeOp::None)
            .map_err(|e| RecorderError::ApngEncode(format!("APNG set_dispose_op: {e}")))?;
        encoder
            .set_blend_op(png::BlendOp::Source)
            .map_err(|e| RecorderError::ApngEncode(format!("APNG set_blend_op: {e}")))?;

        let (first_num, first_den) = ms_to_apng_delay(frames[0].1);
        encoder
            .set_frame_delay(first_num, first_den)
            .map_err(|e| RecorderError::ApngEncode(format!("APNG initial delay: {e}")))?;

        let mut writer = encoder
            .write_header()
            .map_err(|e| RecorderError::ApngEncode(format!("APNG write_header: {e}")))?;

        for (idx, (frame, delay_ms)) in frames.iter().enumerate() {
            let (num, den) = ms_to_apng_delay(*delay_ms);
            writer
                .set_frame_delay(num, den)
                .map_err(|e| RecorderError::ApngEncode(format!("APNG delay frame {idx}: {e}")))?;
            let tight = extract_tight_rgba(frame);
            writer
                .write_image_data(&tight)
                .map_err(|e| RecorderError::ApngEncode(format!("APNG write frame {idx}: {e}")))?;
        }

        writer
            .finish()
            .map_err(|e| RecorderError::ApngEncode(format!("APNG finish: {e}")))?;
    }

    Ok(out)
}

/// Convert milliseconds to `(delay_num, delay_den)` `u16` fraction for APNG `fcTL`.
#[inline]
fn ms_to_apng_delay(delay_ms: u32) -> (u16, u16) {
    let ms = delay_ms.max(1);
    if ms <= u16::MAX as u32 {
        (ms as u16, 1000)
    } else {
        // Fallback to centiseconds (up to ~655 seconds per frame).
        let cs = (ms / 10).min(u16::MAX as u32) as u16;
        (cs.max(1), 100)
    }
}
