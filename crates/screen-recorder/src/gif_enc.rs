//! High-speed pure-Rust Animated GIF encoder using `quantette` (Oklab Wu + Floyd-Steinberg)
//! with `color_quant` fallback, dirty-rect delta frame cropping, unchanged-pixel transparency
//! compression, identical-frame delay coalescing, quality presets, and optional progress overlay.

use crate::draw::draw_progress_overlay;
use crate::error::RecorderError;
use core_types::{ProgressOverlayKind, ProgressOverlayStyle, RecordingQuality, RgbaFrame};
use gif::{DisposalMethod, Encoder, Frame, Repeat};
use quantette::deps::palette::Srgb;
use quantette::dither::FloydSteinberg;
use quantette::{ImageRef, PaletteSize, Pipeline};
use std::borrow::Cow;

/// Encode a sequence of `(RgbaFrame, delay_cs)` pairs (where `delay_cs` is centiseconds, 10 ms)
/// into a spec-compliant `GIF89a` animated GIF byte buffer.
///
/// Optimizations:
/// - **Dirty-rect delta cropping**: consecutive frames encode ONLY the tight changed bounding box.
/// - **Transparency delta compression**: unchanged pixels inside the dirty rect map to a reserved
///   transparent palette index with `DisposalMethod::Keep`, drastically shrinking LZW streams.
/// - **Identical-frame coalescing**: consecutive identical frames merge delays into the prior frame.
/// - **Optional Progress Overlay**: burns `ProgressOverlayStyle` (progress bar / countdown timer)
///   prior to delta computation for seekbar-less GIF players.
pub fn encode_gif_frames(
    frames: &[(RgbaFrame, u16)],
    quality: RecordingQuality,
    progress_overlay: Option<&ProgressOverlayStyle>,
) -> Result<Vec<u8>, RecorderError> {
    if frames.is_empty() {
        return Err(RecorderError::GifEncode("no frames to encode".into()));
    }

    let canvas_w = frames[0].0.width;
    let canvas_h = frames[0].0.height;
    if canvas_w == 0 || canvas_h == 0 {
        return Err(RecorderError::GifEncode(
            "frame dimensions must be non-zero".into(),
        ));
    }
    if canvas_w > u16::MAX as u32 || canvas_h > u16::MAX as u32 {
        return Err(RecorderError::GifEncode(format!(
            "frame dimensions {canvas_w}x{canvas_h} exceed GIF u16 maximum"
        )));
    }
    for (idx, (f, _)) in frames.iter().enumerate() {
        if f.width != canvas_w || f.height != canvas_h {
            return Err(RecorderError::GifEncode(format!(
                "frame {idx} dimensions {}x{} do not match canvas {canvas_w}x{canvas_h}",
                f.width, f.height
            )));
        }
    }

    let total_ms: u64 = frames
        .iter()
        .map(|(_, d)| u64::from((*d).max(1)) * 10)
        .sum();
    let has_progress = progress_overlay
        .map(|p| p.kind != ProgressOverlayKind::Hidden)
        .unwrap_or(false);

    // Quality preset tuning: (max_colors_full, diff_tolerance, use_dither, neuquant_samplefac)
    let (max_colors, diff_tol, use_dither, nq_samplefac): (u8, u8, bool, i32) = match quality {
        RecordingQuality::Light => (64, 8, false, 15),
        RecordingQuality::Standard => (192, 3, true, 10),
        RecordingQuality::Original => (255, 0, true, 5),
    };

    // Materialize tightly-packed RGBA frames (with optional progress overlay baked in).
    let mut prepared: Vec<(Vec<u8>, u16)> = Vec::with_capacity(frames.len());
    let mut elapsed_ms = 0u64;
    for (frame, delay_cs) in frames {
        let mut rgba = extract_tight_rgba(frame);
        let delay = (*delay_cs).max(1);
        if has_progress {
            if let Some(style) = progress_overlay {
                draw_progress_overlay(&mut rgba, canvas_w, canvas_h, style, elapsed_ms, total_ms);
            }
        }
        elapsed_ms = elapsed_ms.saturating_add(u64::from(delay) * 10);
        prepared.push((rgba, delay));
    }

    // Coalesce consecutive visually-identical frames so static holds cost zero extra bytes.
    let mut coalesced: Vec<(Vec<u8>, u16)> = Vec::with_capacity(prepared.len());
    for (rgba, delay) in prepared {
        if let Some((prev_rgba, prev_delay)) = coalesced.last_mut() {
            if compute_dirty_rect(prev_rgba, &rgba, canvas_w, canvas_h, diff_tol).is_none() {
                *prev_delay = prev_delay.saturating_add(delay);
                continue;
            }
        }
        coalesced.push((rgba, delay));
    }

    let mut out = Vec::with_capacity(64 * 1024);
    {
        let mut encoder = Encoder::new(&mut out, canvas_w as u16, canvas_h as u16, &[])
            .map_err(|e| RecorderError::GifEncode(format!("GIF encoder init: {e}")))?;
        encoder
            .set_repeat(Repeat::Infinite)
            .map_err(|e| RecorderError::GifEncode(format!("GIF set_repeat: {e}")))?;

        // Track reconstructed canvas RGB so dirty-rect comparisons reflect actual decoded pixels.
        let mut prev_canvas: Option<Vec<u8>> = None;

        for (frame_idx, (rgba, delay_cs)) in coalesced.iter().enumerate() {
            if frame_idx == 0 {
                let (palette_rgb, indices, reconstructed) = quantize_patch_rgba(
                    rgba,
                    canvas_w,
                    canvas_h,
                    max_colors,
                    use_dither,
                    nq_samplefac,
                    None,
                );
                let mut gif_frame = Frame {
                    delay: *delay_cs,
                    dispose: DisposalMethod::Keep,
                    transparent: None,
                    needs_user_input: false,
                    top: 0,
                    left: 0,
                    width: canvas_w as u16,
                    height: canvas_h as u16,
                    interlaced: false,
                    palette: Some(palette_rgb),
                    buffer: Cow::Owned(indices),
                };
                gif_frame.make_lzw_pre_encoded();
                encoder
                    .write_lzw_pre_encoded_frame(&gif_frame)
                    .map_err(|e| RecorderError::GifEncode(format!("write GIF frame 0: {e}")))?;
                prev_canvas = Some(reconstructed);
            } else {
                let prev = prev_canvas.as_mut().expect("frame 0 initialized canvas");
                let dirty = compute_dirty_rect(prev, rgba, canvas_w, canvas_h, diff_tol)
                    .unwrap_or((0, 0, 1, 1));
                let (dx, dy, dw, dh) = dirty;

                // Extract cropped dirty patch RGBA and unchanged-pixel mask.
                let patch_pixels = (dw as usize) * (dh as usize);
                let mut patch_rgba = Vec::with_capacity(patch_pixels * 4);
                let mut unchanged_mask = Vec::with_capacity(patch_pixels);

                for row in 0..dh {
                    let cy = (dy + row) as usize;
                    for col in 0..dw {
                        let cx = (dx + col) as usize;
                        let off = (cy * (canvas_w as usize) + cx) * 4;
                        let cur_px = &rgba[off..off + 4];
                        let old_px = &prev[off..off + 4];
                        let same = cur_px[0].abs_diff(old_px[0]) <= diff_tol
                            && cur_px[1].abs_diff(old_px[1]) <= diff_tol
                            && cur_px[2].abs_diff(old_px[2]) <= diff_tol;
                        unchanged_mask.push(same);
                        patch_rgba.extend_from_slice(cur_px);
                    }
                }

                // Reserve 1 palette slot for transparency if any pixel in the dirty patch is unchanged.
                let has_transparent = unchanged_mask.iter().any(|&u| u);
                let patch_colors = if has_transparent {
                    max_colors.min(255)
                } else {
                    max_colors
                };

                let (mut palette_rgb, mut indices, patch_reconstructed) = quantize_patch_rgba(
                    &patch_rgba,
                    dw,
                    dh,
                    patch_colors,
                    use_dither,
                    nq_samplefac,
                    if has_transparent {
                        Some(&unchanged_mask)
                    } else {
                        None
                    },
                );

                let transparent_idx = if has_transparent {
                    let t_idx = (palette_rgb.len() / 3) as u8;
                    palette_rgb.extend_from_slice(&[0, 0, 0]);
                    for (idx_slot, &is_same) in indices.iter_mut().zip(unchanged_mask.iter()) {
                        if is_same {
                            *idx_slot = t_idx;
                        }
                    }
                    Some(t_idx)
                } else {
                    None
                };

                // Update reconstructed canvas for changed pixels only.
                for row in 0..dh {
                    let cy = (dy + row) as usize;
                    for col in 0..dw {
                        let p_idx = (row as usize) * (dw as usize) + (col as usize);
                        if !unchanged_mask[p_idx] {
                            let cx = (dx + col) as usize;
                            let dst_off = (cy * (canvas_w as usize) + cx) * 4;
                            let src_off = p_idx * 4;
                            prev[dst_off..dst_off + 4]
                                .copy_from_slice(&patch_reconstructed[src_off..src_off + 4]);
                        }
                    }
                }

                let mut gif_frame = Frame {
                    delay: *delay_cs,
                    dispose: DisposalMethod::Keep,
                    transparent: transparent_idx,
                    needs_user_input: false,
                    top: dy as u16,
                    left: dx as u16,
                    width: dw as u16,
                    height: dh as u16,
                    interlaced: false,
                    palette: Some(palette_rgb),
                    buffer: Cow::Owned(indices),
                };
                gif_frame.make_lzw_pre_encoded();
                encoder
                    .write_lzw_pre_encoded_frame(&gif_frame)
                    .map_err(|e| {
                        RecorderError::GifEncode(format!("write GIF frame {frame_idx}: {e}"))
                    })?;
            }
        }
    }

    Ok(out)
}

/// Copy tightly-packed `width * height * 4` RGBA8 bytes out of an `RgbaFrame` (respecting stride).
pub(crate) fn extract_tight_rgba(frame: &RgbaFrame) -> Vec<u8> {
    let row_bytes = (frame.width as usize) * 4;
    if frame.stride as usize == row_bytes && frame.data.len() == row_bytes * (frame.height as usize)
    {
        return frame.data.to_vec();
    }
    let mut tight = vec![0u8; row_bytes * (frame.height as usize)];
    for y in 0..frame.height as usize {
        let src_off = y * (frame.stride as usize);
        let dst_off = y * row_bytes;
        tight[dst_off..dst_off + row_bytes]
            .copy_from_slice(&frame.data[src_off..src_off + row_bytes]);
    }
    tight
}

/// Find the tight bounding box `(x, y, w, h)` of pixels differing by more than `tolerance`
/// per RGB channel between `prev_rgba` and `curr_rgba`. Returns `None` if frames match.
pub(crate) fn compute_dirty_rect(
    prev_rgba: &[u8],
    curr_rgba: &[u8],
    width: u32,
    height: u32,
    tolerance: u8,
) -> Option<(u32, u32, u32, u32)> {
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut changed = false;

    for y in 0..height {
        let row_off = (y as usize) * (width as usize) * 4;
        for x in 0..width {
            let off = row_off + (x as usize) * 4;
            let diff = curr_rgba[off].abs_diff(prev_rgba[off]) > tolerance
                || curr_rgba[off + 1].abs_diff(prev_rgba[off + 1]) > tolerance
                || curr_rgba[off + 2].abs_diff(prev_rgba[off + 2]) > tolerance
                || curr_rgba[off + 3].abs_diff(prev_rgba[off + 3]) > tolerance;
            if diff {
                changed = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    if !changed {
        None
    } else {
        Some((min_x, min_y, max_x - min_x + 1, max_y - min_y + 1))
    }
}

/// Quantize an RGBA8 patch into `(rgb_palette, pixel_indices, reconstructed_rgba)`.
///
/// Uses `quantette` (perceptual Oklab Wu quantization + optional Floyd-Steinberg dithering) as
/// primary quantizer, with `color_quant::NeuQuant` fallback for edge cases.
fn quantize_patch_rgba(
    patch_rgba: &[u8],
    width: u32,
    height: u32,
    max_colors: u8,
    use_dither: bool,
    nq_samplefac: i32,
    unchanged_mask: Option<&[bool]>,
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let num_pixels = (width as usize) * (height as usize);
    let max_c = max_colors.max(2);

    // Build Srgb<u8> pixel array for quantette (replacing unchanged masked pixels with a real
    // changed pixel color so unchanged pixels do not pollute the dirty-rect palette!).
    let fallback_rgb = unchanged_mask
        .and_then(|mask| {
            mask.iter().position(|&u| !u).map(|i| {
                let o = i * 4;
                Srgb::new(patch_rgba[o], patch_rgba[o + 1], patch_rgba[o + 2])
            })
        })
        .unwrap_or_else(|| Srgb::new(patch_rgba[0], patch_rgba[1], patch_rgba[2]));

    let mut srgb_pixels = Vec::with_capacity(num_pixels);
    for i in 0..num_pixels {
        let is_masked = unchanged_mask.map(|m| m[i]).unwrap_or(false);
        if is_masked {
            srgb_pixels.push(fallback_rgb);
        } else {
            let o = i * 4;
            srgb_pixels.push(Srgb::new(
                patch_rgba[o],
                patch_rgba[o + 1],
                patch_rgba[o + 2],
            ));
        }
    }

    if let Ok(img_ref) = ImageRef::new(width, height, &srgb_pixels) {
        let dither = if use_dither && unchanged_mask.is_none() {
            Some(FloydSteinberg::new())
        } else {
            None
        };
        let indexed = Pipeline::new()
            .palette_size(PaletteSize::from_u8_clamped(max_c))
            .ditherer(dither)
            .input_image(img_ref)
            .output_srgb8_indexed_image();

        let (pal_srgb, indices) = indexed.into_parts();
        if !pal_srgb.is_empty() && pal_srgb.len() <= max_c as usize {
            let mut palette_rgb = Vec::with_capacity(pal_srgb.len() * 3);
            for c in &pal_srgb {
                palette_rgb.push(c.red);
                palette_rgb.push(c.green);
                palette_rgb.push(c.blue);
            }
            let reconstructed = reconstruct_rgba(&palette_rgb, &indices);
            return (palette_rgb, indices, reconstructed);
        }
    }

    // Fallback: color_quant NeuQuant
    let nq = color_quant::NeuQuant::new(nq_samplefac, usize::from(max_c), patch_rgba);
    let palette_rgb = nq.color_map_rgb();
    let mut indices = Vec::with_capacity(num_pixels);
    for px in patch_rgba.chunks_exact(4) {
        indices.push(nq.index_of(px) as u8);
    }
    let reconstructed = reconstruct_rgba(&palette_rgb, &indices);
    (palette_rgb, indices, reconstructed)
}

fn reconstruct_rgba(palette_rgb: &[u8], indices: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(indices.len() * 4);
    let color_count = palette_rgb.len() / 3;
    for &idx in indices {
        let ci = (idx as usize).min(color_count.saturating_sub(1)) * 3;
        if ci + 2 < palette_rgb.len() {
            out.push(palette_rgb[ci]);
            out.push(palette_rgb[ci + 1]);
            out.push(palette_rgb[ci + 2]);
            out.push(255);
        } else {
            out.extend_from_slice(&[0, 0, 0, 255]);
        }
    }
    out
}
