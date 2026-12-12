//! Multi-Image Stitch Canvas (`Alt+D`) renderer and SIMD RGBA frame resizer (`fast_image_resize`).
//!
//! Supports:
//! - Vertical layout (Start / Center / End align)
//! - Horizontal layout (Start / Center / End align)
//! - Free layout (z-ordered, positioned, per-item scale)
//! - Fixed width / fixed height constraints with aspect ratio locking
//! - Uniform gap or per-gap overrides + 4-side independent margins
//! - Transparent / Auto edge-color detection / White / Black / Custom background fill

use crate::error::RenderError;
use core_types::{
    RgbaColor, RgbaFrame, StitchAlign, StitchBackground, StitchCanvasConfig, StitchItem,
    StitchLayoutMode,
};
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use std::collections::HashMap;
use std::sync::Arc;

/// High-quality SIMD RGBA8 frame resize using `fast_image_resize` (Lanczos3 / CatmullRom)
/// with alpha premultiplication so transparent boundaries stay free of dark fringes.
pub fn resize_rgba_frame(
    frame: &RgbaFrame,
    dst_w: u32,
    dst_h: u32,
    use_lanczos: bool,
) -> Result<RgbaFrame, RenderError> {
    if frame.width == 0 || frame.height == 0 || dst_w == 0 || dst_h == 0 {
        return Err(RenderError::InvalidInput(
            "Cannot resize zero-dimension image".into(),
        ));
    }
    if frame.width == dst_w && frame.height == dst_h {
        return Ok(frame.clone());
    }

    // Pack tight RGBA buffer with premultiplied alpha for clean transparent filtering
    let mut src_premul = vec![0u8; (frame.width as usize) * (frame.height as usize) * 4];
    for y in 0..frame.height as usize {
        let src_row = &frame.data
            [y * (frame.stride as usize)..y * (frame.stride as usize) + (frame.width as usize) * 4];
        let dst_row =
            &mut src_premul[y * (frame.width as usize) * 4..(y + 1) * (frame.width as usize) * 4];
        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            let a = s[3] as u16;
            if a == 255 {
                d.copy_from_slice(s);
            } else if a == 0 {
                d.copy_from_slice(&[0, 0, 0, 0]);
            } else {
                d[0] = ((s[0] as u16 * a + 127) / 255) as u8;
                d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
                d[2] = ((s[2] as u16 * a + 127) / 255) as u8;
                d[3] = s[3];
            }
        }
    }

    let src_img = ImageRef::new(frame.width, frame.height, &src_premul, PixelType::U8x4)
        .map_err(|e| RenderError::Export(format!("fast_image_resize ImageRef error: {e}")))?;
    let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
    let filter = if use_lanczos {
        FilterType::Lanczos3
    } else {
        FilterType::CatmullRom
    };
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    let mut resizer = Resizer::new();
    resizer
        .resize(&src_img, &mut dst_img, &opts)
        .map_err(|e| RenderError::Export(format!("fast_image_resize failed: {e}")))?;

    let mut out = dst_img.into_vec();
    // Unpremultiply alpha back to straight RGBA8
    for px in out.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a > 0 && a < 255 {
            px[0] = (((px[0] as u16) * 255 + a / 2) / a).min(255) as u8;
            px[1] = (((px[1] as u16) * 255 + a / 2) / a).min(255) as u8;
            px[2] = (((px[2] as u16) * 255 + a / 2) / a).min(255) as u8;
        } else if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        }
    }

    Ok(RgbaFrame {
        width: dst_w,
        height: dst_h,
        stride: dst_w * 4,
        data: Arc::from(out),
        origin: frame.origin,
        dpi_scale: frame.dpi_scale,
        hdr_applied: frame.hdr_applied,
    })
}

/// Detect dominant edge background color across all input frames (for `StitchBackground::AutoEdgeSample`).
fn detect_auto_edge_color(items: &[(StitchItem, RgbaFrame)]) -> RgbaColor {
    // Quantize RGB into 4-bit buckets (16x16x16 = 4096 bins) to find the dominant edge mode,
    // then average the exact RGB values within the winning bucket for crisp color fidelity.
    let mut buckets: HashMap<(u8, u8, u8), (u64, u64, u64, u64)> = HashMap::new();

    for (_, frame) in items {
        if frame.width == 0 || frame.height == 0 {
            continue;
        }
        let w = frame.width;
        let h = frame.height;
        let step_x = (w / 128).max(1);
        let step_y = (h / 128).max(1);

        let mut sample = |x: u32, y: u32| {
            if let Some(c) = frame.pixel_at(x, y) {
                if c.a >= 200 {
                    let key = (c.r >> 4, c.g >> 4, c.b >> 4);
                    let entry = buckets.entry(key).or_insert((0, 0, 0, 0));
                    entry.0 += 1;
                    entry.1 += c.r as u64;
                    entry.2 += c.g as u64;
                    entry.3 += c.b as u64;
                }
            }
        };

        // Top & bottom borders
        let mut x = 0;
        while x < w {
            sample(x, 0);
            sample(x, h - 1);
            x += step_x;
        }
        // Left & right borders
        let mut y = 0;
        while y < h {
            sample(0, y);
            sample(w - 1, y);
            y += step_y;
        }
    }

    buckets
        .into_values()
        .max_by_key(|(cnt, _, _, _)| *cnt)
        .filter(|(cnt, _, _, _)| *cnt > 0)
        .map(|(cnt, r, g, b)| {
            RgbaColor::rgb(
                ((r + cnt / 2) / cnt) as u8,
                ((g + cnt / 2) / cnt) as u8,
                ((b + cnt / 2) / cnt) as u8,
            )
        })
        .unwrap_or(RgbaColor::WHITE)
}

struct PlacedItem {
    x: i32,
    y: i32,
    frame: RgbaFrame,
}

/// Render a Multi-Image Stitch Canvas (`Alt+D`) in Vertical, Horizontal, or Free layout mode.
pub fn render_stitch_canvas(
    items: &[(StitchItem, RgbaFrame)],
    config: &StitchCanvasConfig,
) -> Result<RgbaFrame, RenderError> {
    if items.is_empty() {
        return Err(RenderError::InvalidInput(
            "Stitch canvas requires at least one image item".into(),
        ));
    }

    for (idx, (_, frame)) in items.iter().enumerate() {
        if frame.width == 0 || frame.height == 0 {
            return Err(RenderError::InvalidInput(format!(
                "Stitch item {idx} has zero dimension ({}x{})",
                frame.width, frame.height
            )));
        }
    }

    let bg_color = match config.background {
        StitchBackground::Transparent => RgbaColor::TRANSPARENT,
        StitchBackground::AutoEdgeSample => detect_auto_edge_color(items),
        StitchBackground::White => RgbaColor::WHITE,
        StitchBackground::Black => RgbaColor::BLACK,
        StitchBackground::Custom(c) => c,
    };

    let gap_after = |idx: usize| -> u32 {
        config
            .individual_gaps
            .get(idx)
            .copied()
            .unwrap_or(config.uniform_gap)
    };

    let m = config.margins;
    let (canvas_w, canvas_h, placed): (u32, u32, Vec<PlacedItem>) = match config.layout {
        StitchLayoutMode::Vertical(align) => {
            // Compute target inner width if fixed_width is set
            let fixed_inner_w = config
                .fixed_width
                .map(|fw| fw.saturating_sub(m.left.saturating_add(m.right)).max(1));

            let mut resized_frames = Vec::with_capacity(items.len());
            for (meta, frame) in items {
                let scale = if meta.scale.is_finite() && meta.scale > 0.01 {
                    meta.scale
                } else {
                    1.0
                };
                let base_w = ((frame.width as f32) * scale).round().max(1.0) as u32;
                let base_h = ((frame.height as f32) * scale).round().max(1.0) as u32;
                let (tw, th) = if let Some(inner_w) = fixed_inner_w {
                    if config.lock_aspect_ratio {
                        let ratio = inner_w as f64 / frame.width as f64;
                        (inner_w, ((frame.height as f64) * ratio).round().max(1.0) as u32)
                    } else {
                        (inner_w, base_h)
                    }
                } else {
                    (base_w, base_h)
                };
                let rf = resize_rgba_frame(frame, tw, th, true)?;
                resized_frames.push(rf);
            }

            let content_w = fixed_inner_w
                .unwrap_or_else(|| resized_frames.iter().map(|f| f.width).max().unwrap_or(1));
            let mut content_h = 0u32;
            for (i, f) in resized_frames.iter().enumerate() {
                content_h = content_h.saturating_add(f.height);
                if i + 1 < resized_frames.len() {
                    content_h = content_h.saturating_add(gap_after(i));
                }
            }

            let mut cw = config
                .fixed_width
                .unwrap_or_else(|| content_w.saturating_add(m.left).saturating_add(m.right))
                .max(1);
            let mut ch = config
                .fixed_height
                .unwrap_or_else(|| content_h.saturating_add(m.top).saturating_add(m.bottom))
                .max(1);

            // If fixed_height was specified without fixed_width and lock_aspect_ratio is true,
            // scale uniformly to fit fixed_height cleanly.
            if let Some(fh) = config.fixed_height {
                if config.fixed_width.is_none() && ch == fh && content_h > 0 {
                    let avail_h = fh.saturating_sub(m.top.saturating_add(m.bottom)).max(1);
                    if config.lock_aspect_ratio && content_h != avail_h {
                        let total_gaps: u32 = (0..resized_frames.len().saturating_sub(1))
                            .map(gap_after)
                            .sum();
                        let img_h_sum: u32 = resized_frames.iter().map(|f| f.height).sum();
                        let target_img_h = avail_h.saturating_sub(total_gaps).max(1);
                        let factor = target_img_h as f64 / img_h_sum.max(1) as f64;
                        let mut scaled = Vec::with_capacity(resized_frames.len());
                        for f in resized_frames {
                            let nw = ((f.width as f64) * factor).round().max(1.0) as u32;
                            let nh = ((f.height as f64) * factor).round().max(1.0) as u32;
                            scaled.push(resize_rgba_frame(&f, nw, nh, true)?);
                        }
                        resized_frames = scaled;
                        let new_cw = resized_frames.iter().map(|f| f.width).max().unwrap_or(1);
                        cw = new_cw.saturating_add(m.left).saturating_add(m.right).max(1);
                    }
                }
                ch = fh.max(1);
            }

            let inner_w = cw.saturating_sub(m.left.saturating_add(m.right));
            let mut cur_y = m.top as i32;
            let mut placed = Vec::with_capacity(resized_frames.len());
            for (i, f) in resized_frames.into_iter().enumerate() {
                let x = match align {
                    StitchAlign::Start => m.left as i32,
                    StitchAlign::Center => {
                        m.left as i32 + ((inner_w as i32 - f.width as i32) / 2)
                    }
                    StitchAlign::End => m.left as i32 + (inner_w as i32 - f.width as i32),
                };
                let fh = f.height as i32;
                placed.push(PlacedItem { x, y: cur_y, frame: f });
                cur_y += fh + if i + 1 < items.len() { gap_after(i) as i32 } else { 0 };
            }
            (cw, ch, placed)
        }

        StitchLayoutMode::Horizontal(align) => {
            let fixed_inner_h = config
                .fixed_height
                .map(|fh| fh.saturating_sub(m.top.saturating_add(m.bottom)).max(1));

            let mut resized_frames = Vec::with_capacity(items.len());
            for (meta, frame) in items {
                let scale = if meta.scale.is_finite() && meta.scale > 0.01 {
                    meta.scale
                } else {
                    1.0
                };
                let base_w = ((frame.width as f32) * scale).round().max(1.0) as u32;
                let base_h = ((frame.height as f32) * scale).round().max(1.0) as u32;
                let (tw, th) = if let Some(inner_h) = fixed_inner_h {
                    if config.lock_aspect_ratio {
                        let ratio = inner_h as f64 / frame.height as f64;
                        (((frame.width as f64) * ratio).round().max(1.0) as u32, inner_h)
                    } else {
                        (base_w, inner_h)
                    }
                } else {
                    (base_w, base_h)
                };
                let rf = resize_rgba_frame(frame, tw, th, true)?;
                resized_frames.push(rf);
            }

            let content_h = fixed_inner_h
                .unwrap_or_else(|| resized_frames.iter().map(|f| f.height).max().unwrap_or(1));
            let mut content_w = 0u32;
            for (i, f) in resized_frames.iter().enumerate() {
                content_w = content_w.saturating_add(f.width);
                if i + 1 < resized_frames.len() {
                    content_w = content_w.saturating_add(gap_after(i));
                }
            }

            let mut cw = config
                .fixed_width
                .unwrap_or_else(|| content_w.saturating_add(m.left).saturating_add(m.right))
                .max(1);
            let mut ch = config
                .fixed_height
                .unwrap_or_else(|| content_h.saturating_add(m.top).saturating_add(m.bottom))
                .max(1);

            if let Some(fw) = config.fixed_width {
                if config.fixed_height.is_none() && cw == fw && content_w > 0 {
                    let avail_w = fw.saturating_sub(m.left.saturating_add(m.right)).max(1);
                    if config.lock_aspect_ratio && content_w != avail_w {
                        let total_gaps: u32 = (0..resized_frames.len().saturating_sub(1))
                            .map(gap_after)
                            .sum();
                        let img_w_sum: u32 = resized_frames.iter().map(|f| f.width).sum();
                        let target_img_w = avail_w.saturating_sub(total_gaps).max(1);
                        let factor = target_img_w as f64 / img_w_sum.max(1) as f64;
                        let mut scaled = Vec::with_capacity(resized_frames.len());
                        for f in resized_frames {
                            let nw = ((f.width as f64) * factor).round().max(1.0) as u32;
                            let nh = ((f.height as f64) * factor).round().max(1.0) as u32;
                            scaled.push(resize_rgba_frame(&f, nw, nh, true)?);
                        }
                        resized_frames = scaled;
                        let new_ch = resized_frames.iter().map(|f| f.height).max().unwrap_or(1);
                        ch = new_ch.saturating_add(m.top).saturating_add(m.bottom).max(1);
                    }
                }
                cw = fw.max(1);
            }

            let inner_h = ch.saturating_sub(m.top.saturating_add(m.bottom));
            let mut cur_x = m.left as i32;
            let mut placed = Vec::with_capacity(resized_frames.len());
            for (i, f) in resized_frames.into_iter().enumerate() {
                let y = match align {
                    StitchAlign::Start => m.top as i32,
                    StitchAlign::Center => {
                        m.top as i32 + ((inner_h as i32 - f.height as i32) / 2)
                    }
                    StitchAlign::End => m.top as i32 + (inner_h as i32 - f.height as i32),
                };
                let fw = f.width as i32;
                placed.push(PlacedItem { x: cur_x, y, frame: f });
                cur_x += fw + if i + 1 < items.len() { gap_after(i) as i32 } else { 0 };
            }
            (cw, ch, placed)
        }

        StitchLayoutMode::Free => {
            // Sort by z_order (stable)
            let mut order: Vec<usize> = (0..items.len()).collect();
            order.sort_by_key(|&i| items[i].0.z_order);

            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut prepared = Vec::with_capacity(order.len());

            for idx in order {
                let (meta, frame) = &items[idx];
                let scale = if meta.scale.is_finite() && meta.scale > 0.01 {
                    meta.scale
                } else {
                    1.0
                };
                let tw = ((frame.width as f32) * scale).round().max(1.0) as u32;
                let th = ((frame.height as f32) * scale).round().max(1.0) as u32;
                let rf = resize_rgba_frame(frame, tw, th, true)?;
                min_x = min_x.min(meta.position.x);
                min_y = min_y.min(meta.position.y);
                max_x = max_x.max(meta.position.x + tw as f32);
                max_y = max_y.max(meta.position.y + th as f32);
                prepared.push((meta.position, rf));
            }

            let origin_x = min_x.floor() as i32;
            let origin_y = min_y.floor() as i32;
            let span_w = (max_x - min_x).ceil().max(1.0) as u32;
            let span_h = (max_y - min_y).ceil().max(1.0) as u32;
            let cw = config
                .fixed_width
                .unwrap_or_else(|| span_w.saturating_add(m.left).saturating_add(m.right))
                .max(1);
            let ch = config
                .fixed_height
                .unwrap_or_else(|| span_h.saturating_add(m.top).saturating_add(m.bottom))
                .max(1);

            let mut placed = Vec::with_capacity(prepared.len());
            for (pos, rf) in prepared {
                let x = pos.x.round() as i32 - origin_x + m.left as i32;
                let y = pos.y.round() as i32 - origin_y + m.top as i32;
                placed.push(PlacedItem { x, y, frame: rf });
            }
            (cw, ch, placed)
        }
    };

    // Allocate canvas filled with background color
    let stride = canvas_w
        .checked_mul(4)
        .ok_or_else(|| RenderError::InvalidInput("Stitch canvas width overflow".into()))?;
    let total_bytes = (stride as usize)
        .checked_mul(canvas_h as usize)
        .ok_or_else(|| RenderError::InvalidInput("Stitch canvas size overflow".into()))?;
    let mut canvas = vec![0u8; total_bytes];
    if bg_color.a > 0 {
        for px in canvas.chunks_exact_mut(4) {
            px[0] = bg_color.r;
            px[1] = bg_color.g;
            px[2] = bg_color.b;
            px[3] = bg_color.a;
        }
    }

    // Composite all placed items via exact SrcOver blending
    for item in placed {
        blit_rgba_src_over(&mut canvas, canvas_w, canvas_h, &item.frame, item.x, item.y);
    }

    Ok(RgbaFrame {
        width: canvas_w,
        height: canvas_h,
        stride,
        data: Arc::from(canvas),
        origin: core_types::PhysicalPoint::default(),
        dpi_scale: items[0].1.dpi_scale,
        hdr_applied: false,
    })
}

fn blit_rgba_src_over(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &RgbaFrame,
    dst_x: i32,
    dst_y: i32,
) {
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + src.width as i32).min(dst_w as i32);
    let y1 = (dst_y + src.height as i32).min(dst_h as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    for py in y0..y1 {
        let sy = (py - dst_y) as usize;
        let src_row_off = sy * (src.stride as usize);
        let dst_row_off = (py as usize) * (dst_w as usize) * 4;
        for px in x0..x1 {
            let sx = (px - dst_x) as usize;
            let si = src_row_off + sx * 4;
            let sa_u8 = src.data[si + 3];
            if sa_u8 == 0 {
                continue;
            }
            let di = dst_row_off + (px as usize) * 4;
            if sa_u8 == 255 {
                dst[di..di + 4].copy_from_slice(&src.data[si..si + 4]);
            } else {
                let sa = sa_u8 as f32 / 255.0;
                let da = dst[di + 3] as f32 / 255.0;
                let out_a = sa + da * (1.0 - sa);
                if out_a > 1e-6 {
                    let sr = src.data[si] as f32;
                    let sg = src.data[si + 1] as f32;
                    let sb = src.data[si + 2] as f32;
                    let dr = dst[di] as f32;
                    let dg = dst[di + 1] as f32;
                    let db = dst[di + 2] as f32;
                    dst[di] = ((sr * sa + dr * da * (1.0 - sa)) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    dst[di + 1] = ((sg * sa + dg * da * (1.0 - sa)) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    dst[di + 2] = ((sb * sa + db * da * (1.0 - sa)) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    dst[di + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}
