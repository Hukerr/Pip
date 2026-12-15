//! Production-grade anti-aliased RGBA8 compositor rendering ALL 13 PixPin annotation tools,
//! non-rectangular `CaptureRegion` boolean clip masks, rounded corners (0–100 px), and
//! outer `CaptureFrameEffect` (Drop Shadow / Border).

use crate::error::RenderError;
use crate::inpaint::apply_smart_erase_inpaint;
use crate::text_raster::{
    blit_mask_transformed, dilate_alpha_mask, rasterize_text_mask, TextRasterParams,
};
use core_types::annotation::{
    format_serial_number, AnnotationKind, AnnotationScene, ArrowAnnotation,
    ArrowCommentOrientation, ArrowShape, AutoMosaicAnnotation, EndpointMarker, EraserAnnotation,
    EraserRegion, GeometryAnnotation, GeometryShape, HighlighterAnnotation, HighlighterBlend,
    HighlighterGeometry, LineCapStyle, LineDashStyle, LineJoinStyle, MagnifierCalloutAnnotation,
    MagnifierCalloutShape, MagnifierConnector, MosaicAnnotation, MosaicEffect, MosaicRegion,
    PencilAnnotation, PolylineAnnotation, SerialBadgeStyle, SerialNumberAnnotation, SizeTier,
    SpotlightAnnotation, SpotlightShape, TextAnnotation, TextWrapMode, WatermarkAnnotation,
    WatermarkLayout,
};
use core_types::command::CaptureFrameEffect;
use core_types::geometry::{
    point_in_polygon, CaptureRegion, CaptureShapeMode, PointF, RectF, RegionBoolOp, RegionShape,
};
use core_types::template::{expand_watermark_tokens, TemplateContext};
use core_types::{RgbaColor, RgbaFrame};
use std::f32::consts::PI;
use std::sync::Arc;

/// Render `scene` (all 13 PixPin tools), optional non-rectangular `region` clip mask,
/// optional rounded `corner_radius` (`0..=100` px), and optional `frame_effect` (`Shadow`/`Border`)
/// onto `base`, returning the final composited `RgbaFrame`.
pub fn composite_annotations(
    base: &RgbaFrame,
    scene: &AnnotationScene,
    region: Option<&CaptureRegion>,
    corner_radius: u8,
    frame_effect: Option<CaptureFrameEffect>,
) -> Result<RgbaFrame, RenderError> {
    if base.width == 0 || base.height == 0 {
        return Err(RenderError::InvalidInput(
            "Cannot composite onto a zero-dimension frame".into(),
        ));
    }

    let w = base.width;
    let h = base.height;
    let base_tight = pack_tight_rgba(base);
    let mut work = base_tight.clone();

    if !scene.annotations_hidden {
        let mut spotlights_rendered = false;
        let all_spotlights: Vec<&SpotlightAnnotation> = scene
            .items
            .iter()
            .filter(|it| it.visible)
            .filter_map(|it| match &it.kind {
                AnnotationKind::Spotlight(sp) => Some(sp),
                _ => None,
            })
            .collect();

        for item in &scene.items {
            if !item.visible {
                continue;
            }
            match &item.kind {
                AnnotationKind::Geometry(g) => render_geometry(&mut work, w, h, g),
                AnnotationKind::Polyline(p) => render_polyline(&mut work, w, h, p),
                AnnotationKind::Arrow(a) => render_arrow(&mut work, w, h, a),
                AnnotationKind::SerialNumber(s) => render_serial_number(&mut work, w, h, s),
                AnnotationKind::Pencil(p) => render_pencil(&mut work, w, h, p),
                AnnotationKind::Highlighter(hl) => render_highlighter(&mut work, w, h, hl),
                AnnotationKind::Mosaic(m) => render_mosaic(&mut work, w, h, m),
                AnnotationKind::AutoMosaic(am) => render_auto_mosaic(&mut work, w, h, am),
                AnnotationKind::Text(t) => render_text(&mut work, w, h, t),
                AnnotationKind::Eraser(er) => render_eraser(&mut work, &base_tight, w, h, er),
                AnnotationKind::Spotlight(_) => {
                    if !spotlights_rendered && !all_spotlights.is_empty() {
                        render_spotlights_union(&mut work, w, h, &all_spotlights);
                        spotlights_rendered = true;
                    }
                }
                AnnotationKind::MagnifierCallout(mc) => {
                    render_magnifier_callout(&mut work, &base_tight, w, h, mc);
                }
                AnnotationKind::Watermark(wm) => render_watermark(&mut work, w, h, wm),
            }
        }
    }

    // Apply non-rectangular CaptureRegion clip mask (Freehand / Polyline / MultiWindow / Subtract)
    if let Some(reg) = region {
        apply_capture_region_clip(&mut work, w, h, base.origin, reg);
    }

    // Apply anti-aliased rounded corner radius (0..=100 px)
    let eff_radius = corner_radius
        .max(region.map_or(0, |r| r.corner_radius))
        .min(100);
    if eff_radius > 0 {
        apply_corner_radius_mask(&mut work, w, h, eff_radius as f32);
    }

    // Apply outer Border or Drop Shadow effect if requested
    let (out_w, out_h, out_buf) = match frame_effect {
        Some(effect) => apply_frame_effect(&work, w, h, eff_radius as f32, effect),
        None => (w, h, work),
    };

    Ok(RgbaFrame {
        width: out_w,
        height: out_h,
        stride: out_w * 4,
        data: Arc::from(out_buf),
        origin: base.origin,
        dpi_scale: base.dpi_scale,
        hdr_applied: base.hdr_applied,
    })
}

fn pack_tight_rgba(frame: &RgbaFrame) -> Vec<u8> {
    let row_bytes = (frame.width as usize) * 4;
    if frame.stride as usize == row_bytes && frame.data.len() == row_bytes * (frame.height as usize)
    {
        return frame.data.to_vec();
    }
    let mut out = vec![0u8; row_bytes * (frame.height as usize)];
    for y in 0..frame.height as usize {
        let src_off = y * (frame.stride as usize);
        let dst_off = y * row_bytes;
        out[dst_off..dst_off + row_bytes]
            .copy_from_slice(&frame.data[src_off..src_off + row_bytes]);
    }
    out
}

// ============================================================================
// Low-level Pixel Blending & Anti-Aliased Vector Primitives
// ============================================================================

#[inline]
fn blend_pixel_over(buf: &mut [u8], w: u32, x: u32, y: u32, color: RgbaColor, cov: f32) {
    let sa = (cov * (color.a as f32 / 255.0)).clamp(0.0, 1.0);
    if sa <= 1e-4 {
        return;
    }
    let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
    let da = buf[idx + 3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return;
    }
    let dr = buf[idx] as f32;
    let dg = buf[idx + 1] as f32;
    let db = buf[idx + 2] as f32;
    let inv_sa = 1.0 - sa;
    buf[idx] = ((color.r as f32 * sa + dr * da * inv_sa) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf[idx + 1] = ((color.g as f32 * sa + dg * da * inv_sa) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf[idx + 2] = ((color.b as f32 * sa + db * da * inv_sa) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

#[inline]
fn blend_pixel_multiply(buf: &mut [u8], w: u32, x: u32, y: u32, color: RgbaColor, cov: f32) {
    let sa = (cov * (color.a as f32 / 255.0)).clamp(0.0, 1.0);
    if sa <= 1e-4 {
        return;
    }
    let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
    let dr = buf[idx] as f32;
    let dg = buf[idx + 1] as f32;
    let db = buf[idx + 2] as f32;
    let mr = (dr * color.r as f32) / 255.0;
    let mg = (dg * color.g as f32) / 255.0;
    let mb = (db * color.b as f32) / 255.0;
    buf[idx] = (dr * (1.0 - sa) + mr * sa).round().clamp(0.0, 255.0) as u8;
    buf[idx + 1] = (dg * (1.0 - sa) + mg * sa).round().clamp(0.0, 255.0) as u8;
    buf[idx + 2] = (db * (1.0 - sa) + mb * sa).round().clamp(0.0, 255.0) as u8;
}

#[inline]
fn sdf_rounded_rect(lx: f32, ly: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let r = radius.clamp(0.0, half_w.min(half_h));
    let qx = lx.abs() - (half_w - r);
    let qy = ly.abs() - (half_h - r);
    let out_d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_d = qx.max(qy).min(0.0);
    out_d + in_d - r
}

/// Approximate Euclidean signed distance to an axis-aligned ellipse of radii `(rx, ry)`.
#[inline]
fn sdf_ellipse(lx: f32, ly: f32, rx: f32, ry: f32) -> f32 {
    let rx = rx.max(0.5);
    let ry = ry.max(0.5);
    let nx = lx / rx;
    let ny = ly / ry;
    let k0 = (nx * nx + ny * ny).sqrt();
    if k0 < 1e-6 {
        return -rx.min(ry);
    }
    let gx = lx / (rx * rx);
    let gy = ly / (ry * ry);
    let k1 = (gx * gx + gy * gy).sqrt().max(1e-6);
    k0 * (k0 - 1.0) / k1
}

#[inline]
fn aa_coverage_from_sdf(sdf: f32) -> f32 {
    (0.5 - sdf).clamp(0.0, 1.0)
}

#[inline]
fn dist_point_to_segment(px: f32, py: f32, a: PointF, b: PointF) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-8 {
        return ((px - a.x).powi(2) + (py - a.y).powi(2)).sqrt();
    }
    let t = (((px - a.x) * dx + (py - a.y) * dy) / len2).clamp(0.0, 1.0);
    let cx = a.x + t * dx;
    let cy = a.y + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

#[inline]
fn dist_point_to_segment_square_cap(px: f32, py: f32, a: PointF, b: PointF, half_w: f32) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        return (px - a.x).abs().max((py - a.y).abs()) - half_w;
    }
    let ux = dx / len;
    let uy = dy / len;
    let mx = (a.x + b.x) * 0.5;
    let my = (a.y + b.y) * 0.5;
    let rx = px - mx;
    let ry = py - my;
    let along = (rx * ux + ry * uy).abs() - (len * 0.5 + half_w);
    let perp = (-rx * uy + ry * ux).abs() - half_w;
    let out = (along.max(0.0).powi(2) + perp.max(0.0).powi(2)).sqrt();
    out + along.max(perp).min(0.0)
}

fn draw_filled_disc(
    buf: &mut [u8],
    w: u32,
    h: u32,
    center: PointF,
    radius: f32,
    color: RgbaColor,
    opacity: f32,
) {
    let r = radius.max(0.5);
    let x0 = ((center.x - r - 1.5).floor() as i32).max(0);
    let y0 = ((center.y - r - 1.5).floor() as i32).max(0);
    let x1 = ((center.x + r + 1.5).ceil() as i32).min(w as i32 - 1);
    let y1 = ((center.y + r + 1.5).ceil() as i32).min(h as i32 - 1);
    for py in y0..=y1 {
        let dy = (py as f32 + 0.5) - center.y;
        for px in x0..=x1 {
            let dx = (px as f32 + 0.5) - center.x;
            let sdf = (dx * dx + dy * dy).sqrt() - r;
            let cov = aa_coverage_from_sdf(sdf) * opacity;
            if cov > 0.0 {
                blend_pixel_over(buf, w, px as u32, py as u32, color, cov);
            }
        }
    }
}

fn draw_filled_rounded_rect_rotated(
    buf: &mut [u8],
    w: u32,
    h: u32,
    bounds: RectF,
    corner_radius: f32,
    rotation_deg: f32,
    color: RgbaColor,
    opacity: f32,
) {
    if bounds.width <= 0.0 || bounds.height <= 0.0 || opacity <= 0.0 {
        return;
    }
    let cx = bounds.x + bounds.width * 0.5;
    let cy = bounds.y + bounds.height * 0.5;
    let hw = bounds.width * 0.5;
    let hh = bounds.height * 0.5;
    let rad = rotation_deg.to_radians();
    let cos_r = rad.cos();
    let sin_r = rad.sin();

    let diag = (hw * hw + hh * hh).sqrt() + 2.0;
    let x0 = ((cx - diag).floor() as i32).max(0);
    let y0 = ((cy - diag).floor() as i32).max(0);
    let x1 = ((cx + diag).ceil() as i32).min(w as i32 - 1);
    let y1 = ((cy + diag).ceil() as i32).min(h as i32 - 1);

    for py in y0..=y1 {
        let dy = (py as f32 + 0.5) - cy;
        for px in x0..=x1 {
            let dx = (px as f32 + 0.5) - cx;
            let lx = dx * cos_r + dy * sin_r;
            let ly = -dx * sin_r + dy * cos_r;
            let sdf = sdf_rounded_rect(lx, ly, hw, hh, corner_radius);
            let cov = aa_coverage_from_sdf(sdf) * opacity;
            if cov > 0.0 {
                blend_pixel_over(buf, w, px as u32, py as u32, color, cov);
            }
        }
    }
}

fn draw_filled_polygon(
    buf: &mut [u8],
    w: u32,
    h: u32,
    pts: &[PointF],
    color: RgbaColor,
    opacity: f32,
) {
    if pts.len() < 3 || opacity <= 0.0 {
        return;
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in pts {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    let x0 = (min_x.floor() as i32 - 1).max(0);
    let y0 = (min_y.floor() as i32 - 1).max(0);
    let x1 = (max_x.ceil() as i32 + 1).min(w as i32 - 1);
    let y1 = (max_y.ceil() as i32 + 1).min(h as i32 - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }

    // 4x4 stratified subpixel supersampling near edges, fast check on interior
    const OFFSETS: [f32; 4] = [0.125, 0.375, 0.625, 0.875];
    for py in y0..=y1 {
        for px in x0..=x1 {
            // Quick coarse check: test 4 corners first
            let c0 = point_in_polygon(PointF::new(px as f32 + 0.05, py as f32 + 0.05), pts);
            let c1 = point_in_polygon(PointF::new(px as f32 + 0.95, py as f32 + 0.05), pts);
            let c2 = point_in_polygon(PointF::new(px as f32 + 0.05, py as f32 + 0.95), pts);
            let c3 = point_in_polygon(PointF::new(px as f32 + 0.95, py as f32 + 0.95), pts);
            let cov = if c0 && c1 && c2 && c3 {
                1.0
            } else if !c0 && !c1 && !c2 && !c3 {
                // Could still graze a very thin vertex; test center
                if point_in_polygon(PointF::new(px as f32 + 0.5, py as f32 + 0.5), pts) {
                    0.25
                } else {
                    0.0
                }
            } else {
                let mut hits = 0u32;
                for &oy in &OFFSETS {
                    for &ox in &OFFSETS {
                        if point_in_polygon(PointF::new(px as f32 + ox, py as f32 + oy), pts) {
                            hits += 1;
                        }
                    }
                }
                hits as f32 / 16.0
            };
            if cov > 0.0 {
                blend_pixel_over(buf, w, px as u32, py as u32, color, cov * opacity);
            }
        }
    }
}

/// Dash pattern array `(on, off, ...)` in multiples of stroke width.
fn dash_pattern_lengths(dash: LineDashStyle, stroke_w: f32) -> Option<Vec<f32>> {
    let unit = stroke_w.max(2.0);
    match dash {
        LineDashStyle::Solid | LineDashStyle::Wavy => None,
        LineDashStyle::Dash => Some(vec![unit * 3.2, unit * 2.2]),
        LineDashStyle::Dot => Some(vec![unit * 0.5, unit * 1.8]),
        LineDashStyle::DashDot => Some(vec![unit * 3.2, unit * 1.6, unit * 0.5, unit * 1.6]),
        LineDashStyle::DashDotDot => Some(vec![
            unit * 3.2,
            unit * 1.5,
            unit * 0.5,
            unit * 1.4,
            unit * 0.5,
            unit * 1.5,
        ]),
    }
}

/// Split a polyline into visible dashed sub-polylines according to `dash`.
fn split_polyline_dashed(pts: &[PointF], dash: LineDashStyle, stroke_w: f32) -> Vec<Vec<PointF>> {
    if pts.len() < 2 {
        return Vec::new();
    }
    let Some(pattern) = dash_pattern_lengths(dash, stroke_w) else {
        return vec![pts.to_vec()];
    };

    let mut out: Vec<Vec<PointF>> = Vec::new();
    let mut cur_sub: Vec<PointF> = Vec::new();
    let mut pat_idx = 0usize;
    let mut drawing = true;
    let mut rem_in_phase = pattern[0];

    cur_sub.push(pts[0]);

    for seg in pts.windows(2) {
        let mut p0 = seg[0];
        let p1 = seg[1];
        let dx = p1.x - p0.x;
        let dy = p1.y - p0.y;
        let mut seg_len = (dx * dx + dy * dy).sqrt();
        if seg_len < 1e-5 {
            continue;
        }
        let ux = dx / seg_len;
        let uy = dy / seg_len;

        while seg_len > 1e-5 {
            let step = seg_len.min(rem_in_phase);
            let next_p = PointF::new(p0.x + ux * step, p0.y + uy * step);
            if drawing {
                cur_sub.push(next_p);
            }
            p0 = next_p;
            seg_len -= step;
            rem_in_phase -= step;

            if rem_in_phase <= 1e-4 {
                if drawing && cur_sub.len() >= 2 {
                    out.push(std::mem::take(&mut cur_sub));
                } else {
                    cur_sub.clear();
                }
                pat_idx = (pat_idx + 1) % pattern.len();
                drawing = pat_idx % 2 == 0;
                rem_in_phase = pattern[pat_idx];
                if drawing {
                    cur_sub.push(p0);
                }
            }
        }
    }

    if drawing && cur_sub.len() >= 2 {
        out.push(cur_sub);
    }
    out
}

/// Convert a polyline into a smooth sinusoidal wavy polyline (`LineDashStyle::Wavy`).
fn make_wavy_polyline(pts: &[PointF], stroke_w: f32) -> Vec<PointF> {
    if pts.len() < 2 {
        return pts.to_vec();
    }
    let amp = (stroke_w * 1.15).max(3.0);
    let wavelength = (stroke_w * 4.2).max(12.0);
    let step_len = (wavelength / 10.0).clamp(1.2, 3.0);

    let mut out = Vec::new();
    let mut acc_dist = 0.0f32;
    for seg in pts.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-4 {
            continue;
        }
        let nx = -dy / len;
        let ny = dx / len;
        let steps = ((len / step_len).ceil() as usize).max(1);
        for s in 0..=steps {
            if !out.is_empty() && s == 0 {
                continue;
            }
            let t = s as f32 / steps as f32;
            let d = acc_dist + t * len;
            let wave = (2.0 * PI * d / wavelength).sin() * amp;
            out.push(PointF::new(a.x + dx * t + nx * wave, a.y + dy * t + ny * wave));
        }
        acc_dist += len;
    }
    out
}

/// Centripetal Catmull-Rom spline smoothing for Polyline and Pencil tools.
fn catmull_rom_smooth(pts: &[PointF], closed: bool) -> Vec<PointF> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let n = pts.len();
    let seg_count = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(seg_count * 8 + 1);

    let get = |i: isize| -> PointF {
        if closed {
            pts[((i % n as isize) + n as isize) as usize % n]
        } else {
            pts[i.clamp(0, n as isize - 1) as usize]
        }
    };

    for i in 0..seg_count {
        let p0 = get(i as isize - 1);
        let p1 = get(i as isize);
        let p2 = get(i as isize + 1);
        let p3 = get(i as isize + 2);
        let seg_len = p1.distance_to(p2);
        let steps = ((seg_len / 3.0).ceil() as usize).clamp(4, 24);
        for s in 0..steps {
            let t = s as f32 / steps as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let x = 0.5
                * ((2.0 * p1.x)
                    + (-p0.x + p2.x) * t
                    + (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * t2
                    + (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * t3);
            let y = 0.5
                * ((2.0 * p1.y)
                    + (-p0.y + p2.y) * t
                    + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2
                    + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            out.push(PointF::new(x, y));
        }
    }
    if closed {
        out.push(pts[0]);
    } else {
        out.push(*pts.last().unwrap());
    }
    out
}

/// Draw an anti-aliased multi-segment stroke without self-over-blending at vertices (using a tight
/// local coverage buffer so semi-transparent strokes maintain uniform opacity across joints!).
#[allow(clippy::too_many_arguments)]
fn draw_polyline_stroke(
    buf: &mut [u8],
    w: u32,
    h: u32,
    pts: &[PointF],
    stroke_w: f32,
    dash: LineDashStyle,
    cap: LineCapStyle,
    join: LineJoinStyle,
    color: RgbaColor,
    opacity: f32,
) {
    if pts.is_empty() || opacity <= 0.0 || stroke_w <= 0.0 {
        return;
    }
    if pts.len() == 1 {
        draw_filled_disc(buf, w, h, pts[0], stroke_w * 0.5, color, opacity);
        return;
    }

    let prepared = if dash == LineDashStyle::Wavy {
        make_wavy_polyline(pts, stroke_w)
    } else {
        pts.to_vec()
    };
    let subpaths = split_polyline_dashed(&prepared, dash, stroke_w);
    if subpaths.is_empty() {
        return;
    }

    // Compute tight bounding box across all subpaths
    let half_w = (stroke_w * 0.5).max(0.5);
    let pad = half_w + 3.0;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for sp in &subpaths {
        for p in sp {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }

    let x0 = ((min_x - pad).floor() as i32).max(0);
    let y0 = ((min_y - pad).floor() as i32).max(0);
    let x1 = ((max_x + pad).ceil() as i32).min(w as i32 - 1);
    let y1 = ((max_y + pad).ceil() as i32).min(h as i32 - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }

    let bw = (x1 - x0 + 1) as usize;
    let bh = (y1 - y0 + 1) as usize;
    let mut cov_map = vec![0.0f32; bw * bh];

    for sp in &subpaths {
        let seg_count = sp.len().saturating_sub(1);
        for (si, seg) in sp.windows(2).enumerate() {
            let a = seg[0];
            let b = seg[1];
            let sx0 = ((a.x.min(b.x) - pad).floor() as i32).max(x0);
            let sy0 = ((a.y.min(b.y) - pad).floor() as i32).max(y0);
            let sx1 = ((a.x.max(b.x) + pad).ceil() as i32).min(x1);
            let sy1 = ((a.y.max(b.y) + pad).ceil() as i32).min(y1);
            let use_square = cap == LineCapStyle::Square && (si == 0 || si + 1 == seg_count);
            for py in sy0..=sy1 {
                let fy = py as f32 + 0.5;
                let row = ((py - y0) as usize) * bw;
                for px in sx0..=sx1 {
                    let fx = px as f32 + 0.5;
                    let sdf = if use_square {
                        dist_point_to_segment_square_cap(fx, fy, a, b, half_w)
                    } else {
                        dist_point_to_segment(fx, fy, a, b) - half_w
                    };
                    let c = aa_coverage_from_sdf(sdf);
                    if c > 0.0 {
                        let cell = &mut cov_map[row + (px - x0) as usize];
                        if c > *cell {
                            *cell = c;
                        }
                    }
                }
            }
        }

        // Optional Miter join bevel at interior vertices
        if join == LineJoinStyle::Miter && sp.len() >= 3 {
            for tri in sp.windows(3) {
                let p0 = tri[0];
                let p1 = tri[1];
                let p2 = tri[2];
                let d1x = p1.x - p0.x;
                let d1y = p1.y - p0.y;
                let l1 = (d1x * d1x + d1y * d1y).sqrt();
                let d2x = p2.x - p1.x;
                let d2y = p2.y - p1.y;
                let l2 = (d2x * d2x + d2y * d2y).sqrt();
                if l1 < 1e-4 || l2 < 1e-4 {
                    continue;
                }
                let u1x = d1x / l1;
                let u1y = d1y / l1;
                let u2x = d2x / l2;
                let u2y = d2y / l2;
                let cross = u1x * u2y - u1y * u2x;
                let side = if cross >= 0.0 { -1.0 } else { 1.0 };
                let n1x = -u1y * side;
                let n1y = u1x * side;
                let n2x = -u2y * side;
                let n2y = u2x * side;
                let bx = n1x + n2x;
                let by = n1y + n2y;
                let bl = (bx * bx + by * by).sqrt();
                if bl < 0.35 {
                    continue; // miter limit fallback to round
                }
                let miter_scale = (half_w / ((n1x * bx + n1y * by) / bl).max(0.35)).min(half_w * 3.0);
                let mx = p1.x + (bx / bl) * miter_scale;
                let my = p1.y + (by / bl) * miter_scale;
                let miter_tri = [
                    PointF::new(p1.x + n1x * half_w, p1.y + n1y * half_w),
                    PointF::new(mx, my),
                    PointF::new(p1.x + n2x * half_w, p1.y + n2y * half_w),
                    p1,
                ];
                let tx0 = ((miter_tri.iter().map(|p| p.x).fold(f32::INFINITY, f32::min)).floor() as i32 - 1).max(x0);
                let ty0 = ((miter_tri.iter().map(|p| p.y).fold(f32::INFINITY, f32::min)).floor() as i32 - 1).max(y0);
                let tx1 = ((miter_tri.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max)).ceil() as i32 + 1).min(x1);
                let ty1 = ((miter_tri.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max)).ceil() as i32 + 1).min(y1);
                for py in ty0..=ty1 {
                    let row = ((py - y0) as usize) * bw;
                    for px in tx0..=tx1 {
                        if point_in_polygon(PointF::new(px as f32 + 0.5, py as f32 + 0.5), &miter_tri) {
                            cov_map[row + (px - x0) as usize] = 1.0;
                        }
                    }
                }
            }
        }
    }

    for py in y0..=y1 {
        let row = ((py - y0) as usize) * bw;
        for px in x0..=x1 {
            let c = cov_map[row + (px - x0) as usize];
            if c > 0.0 {
                blend_pixel_over(buf, w, px as u32, py as u32, color, c * opacity);
            }
        }
    }
}

// ============================================================================
// Tool #1: Geometry (Rounded Rect, Ellipse, Sector, Arc, Ring, 5 Dashes, Rotation)
// ============================================================================

fn render_geometry(buf: &mut [u8], w: u32, h: u32, g: &GeometryAnnotation) {
    if g.bounds.width <= 0.0 || g.bounds.height <= 0.0 || g.opacity <= 0.0 {
        return;
    }
    let cx = g.bounds.x + g.bounds.width * 0.5;
    let cy = g.bounds.y + g.bounds.height * 0.5;
    let hw = g.bounds.width * 0.5;
    let hh = g.bounds.height * 0.5;
    let rad = g.rotation_deg.to_radians();
    let cos_r = rad.cos();
    let sin_r = rad.sin();
    let rot_pt = |lx: f32, ly: f32| -> PointF {
        PointF::new(cx + lx * cos_r - ly * sin_r, cy + lx * sin_r + ly * cos_r)
    };

    match g.shape {
        GeometryShape::Rectangle { corner_radius } => {
            if g.filled {
                draw_filled_rounded_rect_rotated(
                    buf,
                    w,
                    h,
                    g.bounds,
                    corner_radius,
                    g.rotation_deg,
                    g.color,
                    g.opacity,
                );
            } else if g.dash == LineDashStyle::Solid {
                // Exact SDF stroke for ultra-crisp solid rounded rect
                let sw = g.stroke_width.max(1.0);
                let half_sw = sw * 0.5;
                let diag = (hw * hw + hh * hh).sqrt() + half_sw + 2.0;
                let x0 = ((cx - diag).floor() as i32).max(0);
                let y0 = ((cy - diag).floor() as i32).max(0);
                let x1 = ((cx + diag).ceil() as i32).min(w as i32 - 1);
                let y1 = ((cy + diag).ceil() as i32).min(h as i32 - 1);
                for py in y0..=y1 {
                    let dy = (py as f32 + 0.5) - cy;
                    for px in x0..=x1 {
                        let dx = (px as f32 + 0.5) - cx;
                        let lx = dx * cos_r + dy * sin_r;
                        let ly = -dx * sin_r + dy * cos_r;
                        let sdf = sdf_rounded_rect(lx, ly, hw, hh, corner_radius).abs() - half_sw;
                        let cov = aa_coverage_from_sdf(sdf) * g.opacity;
                        if cov > 0.0 {
                            blend_pixel_over(buf, w, px as u32, py as u32, g.color, cov);
                        }
                    }
                }
            } else {
                // Tessellate rounded rect perimeter so all 5 dash styles flow smoothly around corners
                let pts = tessellate_rounded_rect(hw, hh, corner_radius)
                    .into_iter()
                    .map(|p| rot_pt(p.x, p.y))
                    .collect::<Vec<_>>();
                draw_polyline_stroke(
                    buf,
                    w,
                    h,
                    &pts,
                    g.stroke_width.max(1.0),
                    g.dash,
                    LineCapStyle::Round,
                    LineJoinStyle::Round,
                    g.color,
                    g.opacity,
                );
            }
        }

        GeometryShape::Ellipse {
            start_deg,
            sweep_deg,
            inner_ratio,
        } => {
            let full_circle = sweep_deg.abs() >= 359.9;
            let inner = inner_ratio.clamp(0.0, 0.98);
            if g.filled {
                let diag = (hw * hw + hh * hh).sqrt() + 2.0;
                let x0 = ((cx - diag).floor() as i32).max(0);
                let y0 = ((cy - diag).floor() as i32).max(0);
                let x1 = ((cx + diag).ceil() as i32).min(w as i32 - 1);
                let y1 = ((cy + diag).ceil() as i32).min(h as i32 - 1);

                let norm_start = start_deg.rem_euclid(360.0);
                let sweep = sweep_deg.clamp(-360.0, 360.0);

                for py in y0..=y1 {
                    let dy = (py as f32 + 0.5) - cy;
                    for px in x0..=x1 {
                        let dx = (px as f32 + 0.5) - cx;
                        let lx = dx * cos_r + dy * sin_r;
                        let ly = -dx * sin_r + dy * cos_r;
                        let d_outer = sdf_ellipse(lx, ly, hw, hh);
                        let mut sdf = d_outer;
                        if inner > 0.001 {
                            let d_inner = -sdf_ellipse(lx, ly, hw * inner, hh * inner);
                            sdf = sdf.max(d_inner);
                        }
                        if !full_circle {
                            let ang = (ly / hh.max(0.5))
                                .atan2(lx / hw.max(0.5))
                                .to_degrees()
                                .rem_euclid(360.0);
                            let in_wedge = if sweep >= 0.0 {
                                let rel = (ang - norm_start).rem_euclid(360.0);
                                rel <= sweep
                            } else {
                                let rel = (norm_start - ang).rem_euclid(360.0);
                                rel <= -sweep
                            };
                            if !in_wedge {
                                continue;
                            }
                        }
                        let cov = aa_coverage_from_sdf(sdf) * g.opacity;
                        if cov > 0.0 {
                            blend_pixel_over(buf, w, px as u32, py as u32, g.color, cov);
                        }
                    }
                }
            } else {
                // Stroked ellipse / arc / sector / ring / annular sector
                let sw = g.stroke_width.max(1.0);
                if full_circle && g.dash == LineDashStyle::Solid {
                    let half_sw = sw * 0.5;
                    let diag = (hw * hw + hh * hh).sqrt() + half_sw + 2.0;
                    let x0 = ((cx - diag).floor() as i32).max(0);
                    let y0 = ((cy - diag).floor() as i32).max(0);
                    let x1 = ((cx + diag).ceil() as i32).min(w as i32 - 1);
                    let y1 = ((cy + diag).ceil() as i32).min(h as i32 - 1);
                    for py in y0..=y1 {
                        let dy = (py as f32 + 0.5) - cy;
                        for px in x0..=x1 {
                            let dx = (px as f32 + 0.5) - cx;
                            let lx = dx * cos_r + dy * sin_r;
                            let ly = -dx * sin_r + dy * cos_r;
                            let mut sdf = sdf_ellipse(lx, ly, hw, hh).abs() - half_sw;
                            if inner > 0.001 {
                                let inner_sdf =
                                    sdf_ellipse(lx, ly, hw * inner, hh * inner).abs() - half_sw;
                                sdf = sdf.min(inner_sdf);
                            }
                            let cov = aa_coverage_from_sdf(sdf) * g.opacity;
                            if cov > 0.0 {
                                blend_pixel_over(buf, w, px as u32, py as u32, g.color, cov);
                            }
                        }
                    }
                } else if full_circle {
                    // Dashed full ellipse (and optional inner ring)
                    let outer_pts = tessellate_ellipse_arc(hw, hh, 0.0, 360.0)
                        .into_iter()
                        .map(|p| rot_pt(p.x, p.y))
                        .collect::<Vec<_>>();
                    draw_polyline_stroke(
                        buf,
                        w,
                        h,
                        &outer_pts,
                        sw,
                        g.dash,
                        LineCapStyle::Round,
                        LineJoinStyle::Round,
                        g.color,
                        g.opacity,
                    );
                    if inner > 0.001 {
                        let inner_pts = tessellate_ellipse_arc(hw * inner, hh * inner, 0.0, 360.0)
                            .into_iter()
                            .map(|p| rot_pt(p.x, p.y))
                            .collect::<Vec<_>>();
                        draw_polyline_stroke(
                            buf,
                            w,
                            h,
                            &inner_pts,
                            sw,
                            g.dash,
                            LineCapStyle::Round,
                            LineJoinStyle::Round,
                            g.color,
                            g.opacity,
                        );
                    }
                } else {
                    // Sector / Annular Sector outline path
                    let mut path = tessellate_ellipse_arc(hw, hh, start_deg, sweep_deg);
                    if inner > 0.001 {
                        let mut inner_arc = tessellate_ellipse_arc(
                            hw * inner,
                            hh * inner,
                            start_deg + sweep_deg,
                            -sweep_deg,
                        );
                        path.append(&mut inner_arc);
                        if let Some(&first) = path.first() {
                            path.push(first);
                        }
                    } else {
                        path.push(PointF::new(0.0, 0.0));
                        if let Some(&first) = path.first() {
                            path.push(first);
                        }
                    }
                    let world_pts: Vec<PointF> = path.into_iter().map(|p| rot_pt(p.x, p.y)).collect();
                    draw_polyline_stroke(
                        buf,
                        w,
                        h,
                        &world_pts,
                        sw,
                        g.dash,
                        LineCapStyle::Round,
                        LineJoinStyle::Round,
                        g.color,
                        g.opacity,
                    );
                }
            }
        }
    }
}

fn tessellate_rounded_rect(hw: f32, hh: f32, corner_radius: f32) -> Vec<PointF> {
    let r = corner_radius.clamp(0.0, hw.min(hh));
    if r <= 0.5 {
        return vec![
            PointF::new(-hw, -hh),
            PointF::new(hw, -hh),
            PointF::new(hw, hh),
            PointF::new(-hw, hh),
            PointF::new(-hw, -hh),
        ];
    }
    let segs = 10usize;
    let corners = [
        (hw - r, -hh + r, -PI * 0.5, 0.0),
        (hw - r, hh - r, 0.0, PI * 0.5),
        (-hw + r, hh - r, PI * 0.5, PI),
        (-hw + r, -hh + r, PI, PI * 1.5),
    ];
    let mut pts = Vec::with_capacity(corners.len() * (segs + 1) + 1);
    for (cx, cy, a0, a1) in corners {
        for i in 0..=segs {
            let t = i as f32 / segs as f32;
            let a = a0 + (a1 - a0) * t;
            pts.push(PointF::new(cx + a.cos() * r, cy + a.sin() * r));
        }
    }
    if let Some(&first) = pts.first() {
        pts.push(first);
    }
    pts
}

fn tessellate_ellipse_arc(rx: f32, ry: f32, start_deg: f32, sweep_deg: f32) -> Vec<PointF> {
    let steps = ((sweep_deg.abs() / 360.0) * 72.0).ceil().clamp(8.0, 128.0) as usize;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let a = (start_deg + sweep_deg * t).to_radians();
        pts.push(PointF::new(a.cos() * rx, a.sin() * ry));
    }
    pts
}

// ============================================================================
// Tool #2: Polyline (Catmull-Rom, Wavy + 5 Dashes, Filled Polygon, Start/End Markers)
// ============================================================================

fn render_polyline(buf: &mut [u8], w: u32, h: u32, p: &PolylineAnnotation) {
    if p.points.is_empty() || p.opacity <= 0.0 {
        return;
    }
    let path = if p.smooth_curve && p.points.len() >= 3 {
        catmull_rom_smooth(&p.points, p.filled_polygon)
    } else {
        p.points.clone()
    };

    if p.filled_polygon && path.len() >= 3 {
        draw_filled_polygon(buf, w, h, &path, p.color, p.opacity);
    }

    if !p.filled_polygon || p.stroke_width > 0.0 {
        let mut stroke_pts = path.clone();
        if p.filled_polygon && stroke_pts.len() >= 3 {
            stroke_pts.push(stroke_pts[0]);
        }
        draw_polyline_stroke(
            buf,
            w,
            h,
            &stroke_pts,
            p.stroke_width.max(1.0),
            p.dash,
            p.cap,
            p.join,
            p.color,
            p.opacity,
        );
    }

    // Start & End endpoint markers
    if path.len() >= 2 {
        let sw = p.stroke_width.max(2.0);
        if p.start_marker != EndpointMarker::None {
            let tip = path[0];
            let next = path[1];
            draw_endpoint_marker(
                buf,
                w,
                h,
                tip,
                PointF::new(tip.x - next.x, tip.y - next.y),
                sw,
                p.start_marker,
                p.color,
                p.opacity,
            );
        }
        if p.end_marker != EndpointMarker::None {
            let tip = path[path.len() - 1];
            let prev = path[path.len() - 2];
            draw_endpoint_marker(
                buf,
                w,
                h,
                tip,
                PointF::new(tip.x - prev.x, tip.y - prev.y),
                sw,
                p.end_marker,
                p.color,
                p.opacity,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_endpoint_marker(
    buf: &mut [u8],
    w: u32,
    h: u32,
    tip: PointF,
    dir: PointF,
    stroke_w: f32,
    marker: EndpointMarker,
    color: RgbaColor,
    opacity: f32,
) {
    let len = (dir.x * dir.x + dir.y * dir.y).sqrt();
    let (ux, uy) = if len > 1e-4 {
        (dir.x / len, dir.y / len)
    } else {
        (1.0, 0.0)
    };
    let nx = -uy;
    let ny = ux;
    let size = (stroke_w * 3.2).max(8.0);

    match marker {
        EndpointMarker::None => {}
        EndpointMarker::Arrow => {
            let base = PointF::new(tip.x - ux * size, tip.y - uy * size);
            let wing = size * 0.52;
            let tri = [
                tip,
                PointF::new(base.x + nx * wing, base.y + ny * wing),
                PointF::new(base.x - nx * wing, base.y - ny * wing),
            ];
            draw_filled_polygon(buf, w, h, &tri, color, opacity);
        }
        EndpointMarker::Dot => {
            draw_filled_disc(buf, w, h, tip, size * 0.42, color, opacity);
        }
        EndpointMarker::Diamond => {
            let r = size * 0.55;
            let poly = [
                PointF::new(tip.x + ux * r, tip.y + uy * r),
                PointF::new(tip.x + nx * r * 0.75, tip.y + ny * r * 0.75),
                PointF::new(tip.x - ux * r, tip.y - uy * r),
                PointF::new(tip.x - nx * r * 0.75, tip.y - ny * r * 0.75),
            ];
            draw_filled_polygon(buf, w, h, &poly, color, opacity);
        }
        EndpointMarker::Slash => {
            // 45° diagonal slash relative to line tangent
            let diagonal = size * 0.55 * std::f32::consts::FRAC_1_SQRT_2;
            let sx = (ux + nx) * diagonal;
            let sy = (uy + ny) * diagonal;
            let pts = [
                PointF::new(tip.x - sx, tip.y - sy),
                PointF::new(tip.x + sx, tip.y + sy),
            ];
            draw_polyline_stroke(
                buf,
                w,
                h,
                &pts,
                stroke_w,
                LineDashStyle::Solid,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                color,
                opacity,
            );
        }
        EndpointMarker::Cross => {
            let diagonal = size * 0.48 * std::f32::consts::FRAC_1_SQRT_2;
            let p1 = [
                PointF::new(tip.x + (ux + nx) * diagonal, tip.y + (uy + ny) * diagonal),
                PointF::new(tip.x - (ux + nx) * diagonal, tip.y - (uy + ny) * diagonal),
            ];
            let p2 = [
                PointF::new(tip.x + (ux - nx) * diagonal, tip.y + (uy - ny) * diagonal),
                PointF::new(tip.x - (ux - nx) * diagonal, tip.y - (uy - ny) * diagonal),
            ];
            for seg in [p1, p2] {
                draw_polyline_stroke(
                    buf,
                    w,
                    h,
                    &seg,
                    stroke_w,
                    LineDashStyle::Solid,
                    LineCapStyle::Round,
                    LineJoinStyle::Round,
                    color,
                    opacity,
                );
            }
        }
    }
}

// ============================================================================
// Tool #3: Arrow (All 10 Shapes, Quadratic Bezier Bend, Inline Comment Badge)
// ============================================================================

fn sample_arrow_curve(a: &ArrowAnnotation) -> (Vec<PointF>, PointF, f32) {
    if let Some(ctrl) = a.bend_control {
        let approx_len = a.start.distance_to(ctrl) + ctrl.distance_to(a.end);
        let steps = ((approx_len / 4.0).ceil() as usize).clamp(16, 96);
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let omt = 1.0 - t;
            let x = omt * omt * a.start.x + 2.0 * omt * t * ctrl.x + t * t * a.end.x;
            let y = omt * omt * a.start.y + 2.0 * omt * t * ctrl.y + t * t * a.end.y;
            pts.push(PointF::new(x, y));
        }
        let mid = PointF::new(
            0.25 * a.start.x + 0.5 * ctrl.x + 0.25 * a.end.x,
            0.25 * a.start.y + 0.5 * ctrl.y + 0.25 * a.end.y,
        );
        // Derivative at t=0.5 is simply (end - start)
        let angle = (a.end.y - a.start.y).atan2(a.end.x - a.start.x).to_degrees();
        (pts, mid, angle)
    } else {
        let mid = a.start.midpoint(a.end);
        let angle = (a.end.y - a.start.y).atan2(a.end.x - a.start.x).to_degrees();
        (vec![a.start, a.end], mid, angle)
    }
}

fn render_arrow(buf: &mut [u8], w: u32, h: u32, a: &ArrowAnnotation) {
    if a.opacity <= 0.0 || a.start.distance_to(a.end) < 0.5 {
        return;
    }
    let sw = a.stroke_width.max(1.5);
    let (curve, mid_pt, mid_angle) = sample_arrow_curve(a);
    let n = curve.len();
    let end_dir = PointF::new(curve[n - 1].x - curve[n - 2].x, curve[n - 1].y - curve[n - 2].y);
    let start_dir = PointF::new(curve[0].x - curve[1].x, curve[0].y - curve[1].y);

    let head_len = (sw * 3.8).max(11.0);
    let head_half_w = head_len * 0.58;

    match a.shape {
        ArrowShape::StraightSingle => {
            let trimmed = trim_polyline_ends(&curve, 0.0, head_len * 0.72);
            draw_polyline_stroke(
                buf,
                w,
                h,
                &trimmed,
                sw,
                a.dash,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            draw_filled_arrowhead(buf, w, h, a.end, end_dir, head_len, head_half_w, 0.2, a.color, a.opacity);
        }
        ArrowShape::StraightDouble => {
            let trimmed = trim_polyline_ends(&curve, head_len * 0.72, head_len * 0.72);
            draw_polyline_stroke(
                buf,
                w,
                h,
                &trimmed,
                sw,
                a.dash,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            draw_filled_arrowhead(buf, w, h, a.end, end_dir, head_len, head_half_w, 0.2, a.color, a.opacity);
            draw_filled_arrowhead(buf, w, h, a.start, start_dir, head_len, head_half_w, 0.2, a.color, a.opacity);
        }
        ArrowShape::LineSingle => {
            draw_polyline_stroke(
                buf,
                w,
                h,
                &curve,
                sw,
                a.dash,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            draw_chevron_arrowhead(buf, w, h, a.end, end_dir, head_len, head_half_w, sw, a.color, a.opacity);
        }
        ArrowShape::LineDouble => {
            draw_polyline_stroke(
                buf,
                w,
                h,
                &curve,
                sw,
                a.dash,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            draw_chevron_arrowhead(buf, w, h, a.end, end_dir, head_len, head_half_w, sw, a.color, a.opacity);
            draw_chevron_arrowhead(buf, w, h, a.start, start_dir, head_len, head_half_w, sw, a.color, a.opacity);
        }
        ArrowShape::SolidSingle => {
            let trimmed = trim_polyline_ends(&curve, 0.0, head_len * 0.85);
            draw_polyline_stroke(
                buf,
                w,
                h,
                &trimmed,
                sw * 1.45,
                a.dash,
                LineCapStyle::Square,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            draw_filled_arrowhead(
                buf,
                w,
                h,
                a.end,
                end_dir,
                head_len * 1.25,
                head_half_w * 1.25,
                0.0,
                a.color,
                a.opacity,
            );
        }
        ArrowShape::SolidDouble => {
            let trimmed = trim_polyline_ends(&curve, head_len * 0.85, head_len * 0.85);
            draw_polyline_stroke(
                buf,
                w,
                h,
                &trimmed,
                sw * 1.45,
                a.dash,
                LineCapStyle::Square,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            draw_filled_arrowhead(
                buf,
                w,
                h,
                a.end,
                end_dir,
                head_len * 1.25,
                head_half_w * 1.25,
                0.0,
                a.color,
                a.opacity,
            );
            draw_filled_arrowhead(
                buf,
                w,
                h,
                a.start,
                start_dir,
                head_len * 1.25,
                head_half_w * 1.25,
                0.0,
                a.color,
                a.opacity,
            );
        }
        ArrowShape::TaperedFilled | ArrowShape::TaperedOutline => {
            let poly = build_tapered_arrow_polygon(&curve, sw, head_len * 1.2, head_half_w * 1.25);
            if a.shape == ArrowShape::TaperedFilled {
                draw_filled_polygon(buf, w, h, &poly, a.color, a.opacity);
            } else {
                let mut closed = poly;
                if let Some(&first) = closed.first() {
                    closed.push(first);
                }
                draw_polyline_stroke(
                    buf,
                    w,
                    h,
                    &closed,
                    (sw * 0.55).max(1.5),
                    a.dash,
                    LineCapStyle::Round,
                    LineJoinStyle::Round,
                    a.color,
                    a.opacity,
                );
            }
        }
        ArrowShape::DimensionLine => {
            draw_polyline_stroke(
                buf,
                w,
                h,
                &curve,
                sw,
                a.dash,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            let tick = head_half_w * 1.3;
            draw_perpendicular_tick(buf, w, h, a.start, start_dir, tick, sw, a.color, a.opacity);
            draw_perpendicular_tick(buf, w, h, a.end, end_dir, tick, sw, a.color, a.opacity);
        }
        ArrowShape::DimensionArrow => {
            let trimmed = trim_polyline_ends(&curve, head_len * 0.65, head_len * 0.65);
            draw_polyline_stroke(
                buf,
                w,
                h,
                &trimmed,
                sw,
                a.dash,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                a.color,
                a.opacity,
            );
            let tick = head_half_w * 1.35;
            draw_perpendicular_tick(buf, w, h, a.start, start_dir, tick, sw, a.color, a.opacity);
            draw_perpendicular_tick(buf, w, h, a.end, end_dir, tick, sw, a.color, a.opacity);
            draw_filled_arrowhead(buf, w, h, a.end, end_dir, head_len * 0.95, head_half_w * 0.85, 0.15, a.color, a.opacity);
            draw_filled_arrowhead(buf, w, h, a.start, start_dir, head_len * 0.95, head_half_w * 0.85, 0.15, a.color, a.opacity);
        }
    }

    // Optional inline comment badge
    if let Some(comment) = &a.comment {
        if !comment.text.is_empty() {
            let font_size = comment
                .font_size
                .unwrap_or_else(|| (sw * 3.8).clamp(13.0, 28.0));
            let mask = rasterize_text_mask(&TextRasterParams {
                text: &comment.text,
                font_family: &comment.font_family,
                font_size,
                bold: comment.bold,
                italic: comment.italic,
                rtl: false,
                max_width: None,
                wrap_mode: TextWrapMode::NoWrap,
            });
            let mut rot = match comment.orientation {
                ArrowCommentOrientation::Horizontal => 0.0,
                ArrowCommentOrientation::FollowArrow => {
                    let mut d = mid_angle;
                    while d > 90.0 {
                        d -= 180.0;
                    }
                    while d < -90.0 {
                        d += 180.0;
                    }
                    d
                }
            };
            if rot.abs() < 1e-2 {
                rot = 0.0;
            }
            let pad_x = 6.0f32;
            let pad_y = 3.0f32;
            let box_w = mask.width as f32 + pad_x * 2.0;
            let box_h = mask.height as f32 + pad_y * 2.0;
            let bg_rect = RectF::new(
                mid_pt.x - box_w * 0.5,
                mid_pt.y - box_h * 0.5,
                box_w,
                box_h,
            );
            if let Some(bg) = comment.background {
                draw_filled_rounded_rect_rotated(buf, w, h, bg_rect, 4.0, rot, bg, a.opacity);
            }
            blit_mask_transformed(
                buf,
                w,
                h,
                &mask,
                comment.text_color,
                a.opacity,
                mid_pt.x - mask.width as f32 * 0.5,
                mid_pt.y - mask.height as f32 * 0.5,
                mask.width as f32 * 0.5,
                mask.height as f32 * 0.5,
                rot,
                1.0,
            );
        }
    }
}

fn trim_polyline_ends(pts: &[PointF], trim_start: f32, trim_end: f32) -> Vec<PointF> {
    if pts.len() < 2 {
        return pts.to_vec();
    }
    let mut cum = vec![0.0f32; pts.len()];
    for i in 1..pts.len() {
        cum[i] = cum[i - 1] + pts[i - 1].distance_to(pts[i]);
    }
    let total = *cum.last().unwrap_or(&0.0);
    if total <= trim_start + trim_end + 1.0 {
        let mid = pts[0].midpoint(*pts.last().unwrap());
        return vec![mid, mid];
    }
    let start_d = trim_start;
    let end_d = total - trim_end;
    let sample_at = |d: f32| -> PointF {
        for i in 1..pts.len() {
            if cum[i] >= d {
                let seg = (cum[i] - cum[i - 1]).max(1e-5);
                let t = ((d - cum[i - 1]) / seg).clamp(0.0, 1.0);
                return PointF::new(
                    pts[i - 1].x + (pts[i].x - pts[i - 1].x) * t,
                    pts[i - 1].y + (pts[i].y - pts[i - 1].y) * t,
                );
            }
        }
        *pts.last().unwrap()
    };

    let mut out = vec![sample_at(start_d)];
    for i in 1..pts.len() - 1 {
        if cum[i] > start_d && cum[i] < end_d {
            out.push(pts[i]);
        }
    }
    out.push(sample_at(end_d));
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_filled_arrowhead(
    buf: &mut [u8],
    w: u32,
    h: u32,
    tip: PointF,
    dir: PointF,
    head_len: f32,
    half_w: f32,
    barb_indent: f32,
    color: RgbaColor,
    opacity: f32,
) {
    let len = (dir.x * dir.x + dir.y * dir.y).sqrt();
    if len < 1e-4 {
        return;
    }
    let ux = dir.x / len;
    let uy = dir.y / len;
    let nx = -uy;
    let ny = ux;
    let base = PointF::new(tip.x - ux * head_len, tip.y - uy * head_len);
    let notch = PointF::new(
        tip.x - ux * head_len * (1.0 - barb_indent),
        tip.y - uy * head_len * (1.0 - barb_indent),
    );
    let poly = [
        tip,
        PointF::new(base.x + nx * half_w, base.y + ny * half_w),
        notch,
        PointF::new(base.x - nx * half_w, base.y - ny * half_w),
    ];
    draw_filled_polygon(buf, w, h, &poly, color, opacity);
}

#[allow(clippy::too_many_arguments)]
fn draw_chevron_arrowhead(
    buf: &mut [u8],
    w: u32,
    h: u32,
    tip: PointF,
    dir: PointF,
    head_len: f32,
    half_w: f32,
    stroke_w: f32,
    color: RgbaColor,
    opacity: f32,
) {
    let len = (dir.x * dir.x + dir.y * dir.y).sqrt();
    if len < 1e-4 {
        return;
    }
    let ux = dir.x / len;
    let uy = dir.y / len;
    let nx = -uy;
    let ny = ux;
    let base = PointF::new(tip.x - ux * head_len, tip.y - uy * head_len);
    let pts = [
        PointF::new(base.x + nx * half_w, base.y + ny * half_w),
        tip,
        PointF::new(base.x - nx * half_w, base.y - ny * half_w),
    ];
    draw_polyline_stroke(
        buf,
        w,
        h,
        &pts,
        stroke_w,
        LineDashStyle::Solid,
        LineCapStyle::Round,
        LineJoinStyle::Round,
        color,
        opacity,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_perpendicular_tick(
    buf: &mut [u8],
    w: u32,
    h: u32,
    pt: PointF,
    dir: PointF,
    half_len: f32,
    stroke_w: f32,
    color: RgbaColor,
    opacity: f32,
) {
    let len = (dir.x * dir.x + dir.y * dir.y).sqrt();
    if len < 1e-4 {
        return;
    }
    let nx = -dir.y / len;
    let ny = dir.x / len;
    let seg = [
        PointF::new(pt.x - nx * half_len, pt.y - ny * half_len),
        PointF::new(pt.x + nx * half_len, pt.y + ny * half_len),
    ];
    draw_polyline_stroke(
        buf,
        w,
        h,
        &seg,
        stroke_w,
        LineDashStyle::Solid,
        LineCapStyle::Round,
        LineJoinStyle::Round,
        color,
        opacity,
    );
}

fn build_tapered_arrow_polygon(
    curve: &[PointF],
    stroke_w: f32,
    head_len: f32,
    head_half_w: f32,
) -> Vec<PointF> {
    let tip = *curve.last().unwrap();
    let shaft = trim_polyline_ends(curve, 0.0, head_len * 0.82);
    let m = shaft.len();
    let tail_r = (stroke_w * 0.25).max(0.8);
    let neck_r = (stroke_w * 0.85).max(2.5);

    let mut left_side = Vec::with_capacity(m + 2);
    let mut right_side = Vec::with_capacity(m + 2);

    for i in 0..m {
        let t = if m <= 1 { 1.0 } else { i as f32 / (m - 1) as f32 };
        let r = tail_r + (neck_r - tail_r) * t;
        let (dx, dy) = if i + 1 < m {
            (shaft[i + 1].x - shaft[i].x, shaft[i + 1].y - shaft[i].y)
        } else if i > 0 {
            (shaft[i].x - shaft[i - 1].x, shaft[i].y - shaft[i - 1].y)
        } else {
            (tip.x - shaft[i].x, tip.y - shaft[i].y)
        };
        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
        let nx = -dy / len;
        let ny = dx / len;
        left_side.push(PointF::new(shaft[i].x + nx * r, shaft[i].y + ny * r));
        right_side.push(PointF::new(shaft[i].x - nx * r, shaft[i].y - ny * r));
    }

    let n = curve.len();
    let dx = curve[n - 1].x - curve[n - 2].x;
    let dy = curve[n - 1].y - curve[n - 2].y;
    let len = (dx * dx + dy * dy).sqrt().max(1e-4);
    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;
    let base = PointF::new(tip.x - ux * head_len, tip.y - uy * head_len);
    let wing_l = PointF::new(base.x + nx * head_half_w, base.y + ny * head_half_w);
    let wing_r = PointF::new(base.x - nx * head_half_w, base.y - ny * head_half_w);

    let mut poly = left_side;
    poly.push(wing_l);
    poly.push(tip);
    poly.push(wing_r);
    right_side.reverse();
    poly.extend(right_side);
    poly
}

// ============================================================================
// Tool #4: Serial Number (5 Formats, 5 Styles, Optional Arrow, Note + Guide Line)
// ============================================================================

fn render_serial_number(buf: &mut [u8], w: u32, h: u32, s: &SerialNumberAnnotation) {
    if s.opacity <= 0.0 {
        return;
    }
    let radius = s.radius.max(6.0);

    // 1. Optional pointer arrow extending from badge to `arrow_tip`
    if let Some(tip) = s.arrow_tip {
        let dist = s.position.distance_to(tip);
        if dist > radius * 0.5 {
            let arrow_mult = match s.arrow_size {
                SizeTier::Small => 0.72,
                SizeTier::Medium => 1.0,
                SizeTier::Large => 1.38,
            };
            let dx = tip.x - s.position.x;
            let dy = tip.y - s.position.y;
            let ux = dx / dist;
            let uy = dy / dist;
            let nx = -uy;
            let ny = ux;
            let base_half = (radius * 0.42 * arrow_mult).min(radius * 0.85);
            let base_pt = PointF::new(
                s.position.x + ux * (radius * 0.55),
                s.position.y + uy * (radius * 0.55),
            );
            let ptr = [
                tip,
                PointF::new(base_pt.x + nx * base_half, base_pt.y + ny * base_half),
                PointF::new(base_pt.x - nx * base_half, base_pt.y - ny * base_half),
            ];
            draw_filled_polygon(buf, w, h, &ptr, s.color, s.opacity);
        }
    }

    // 2. Badge body according to 5 PixPin styles
    let auto_fg = auto_contrast_color(s.color);
    let label_color = match s.style {
        SerialBadgeStyle::FilledCircle
        | SerialBadgeStyle::OutlinedFilledCircle
        | SerialBadgeStyle::RoundedSquare => s.foreground_color.unwrap_or(auto_fg),
        SerialBadgeStyle::HollowCircle | SerialBadgeStyle::TextOnly => {
            s.foreground_color.unwrap_or(s.color)
        }
    };

    match s.style {
        SerialBadgeStyle::FilledCircle => {
            draw_filled_disc(buf, w, h, s.position, radius, s.color, s.opacity);
        }
        SerialBadgeStyle::OutlinedFilledCircle => {
            let ring_w = (radius * 0.16).max(2.0);
            draw_filled_disc(buf, w, h, s.position, radius + ring_w, auto_fg, s.opacity);
            draw_filled_disc(buf, w, h, s.position, radius, s.color, s.opacity);
        }
        SerialBadgeStyle::HollowCircle => {
            let sw = (radius * 0.18).max(2.0);
            let g = GeometryAnnotation {
                bounds: RectF::new(
                    s.position.x - radius,
                    s.position.y - radius,
                    radius * 2.0,
                    radius * 2.0,
                ),
                shape: GeometryShape::Ellipse {
                    start_deg: 0.0,
                    sweep_deg: 360.0,
                    inner_ratio: 0.0,
                },
                filled: false,
                stroke_width: sw,
                dash: LineDashStyle::Solid,
                color: s.color,
                opacity: s.opacity,
                rotation_deg: 0.0,
            };
            render_geometry(buf, w, h, &g);
        }
        SerialBadgeStyle::TextOnly => {}
        SerialBadgeStyle::RoundedSquare => {
            let rect = RectF::new(
                s.position.x - radius,
                s.position.y - radius,
                radius * 2.0,
                radius * 2.0,
            );
            draw_filled_rounded_rect_rotated(
                buf,
                w,
                h,
                rect,
                radius * 0.35,
                0.0,
                s.color,
                s.opacity,
            );
        }
    }

    // 3. Formatted serial label centered inside badge
    let label = format_serial_number(s.number, s.format);
    let tier_mult = match s.text_size {
        SizeTier::Small => 0.85,
        SizeTier::Medium => 1.05,
        SizeTier::Large => 1.32,
    };
    let len_shrink = if label.chars().count() >= 3 {
        0.72
    } else if label.chars().count() == 2 {
        0.86
    } else {
        1.0
    };
    let font_size = (radius * 1.15 * tier_mult * len_shrink).clamp(8.0, 96.0);
    let mask = rasterize_text_mask(&TextRasterParams {
        text: &label,
        font_family: "Microsoft YaHei UI",
        font_size,
        bold: true,
        italic: false,
        rtl: false,
        max_width: None,
        wrap_mode: TextWrapMode::NoWrap,
    });
    blit_mask_transformed(
        buf,
        w,
        h,
        &mask,
        label_color,
        s.opacity,
        s.position.x - mask.width as f32 * 0.5,
        s.position.y - mask.height as f32 * 0.5,
        mask.width as f32 * 0.5,
        mask.height as f32 * 0.5,
        0.0,
        1.0,
    );

    // 4. Optional Serial Note + Guide Line
    if let Some(note) = &s.note {
        if !note.text.is_empty() {
            let note_pos = PointF::new(s.position.x + note.offset.x, s.position.y + note.offset.y);
            let note_font = (radius * 0.95).clamp(11.0, 36.0);
            let note_mask = rasterize_text_mask(&TextRasterParams {
                text: &note.text,
                font_family: "Microsoft YaHei UI",
                font_size: note_font,
                bold: false,
                italic: false,
                rtl: false,
                max_width: None,
                wrap_mode: TextWrapMode::NoWrap,
            });
            if note.show_guide_line {
                let target = PointF::new(
                    note_pos.x,
                    note_pos.y + note_mask.height as f32 * 0.5,
                );
                let d = s.position.distance_to(target);
                if d > radius {
                    let start = PointF::new(
                        s.position.x + (target.x - s.position.x) * (radius / d),
                        s.position.y + (target.y - s.position.y) * (radius / d),
                    );
                    draw_polyline_stroke(
                        buf,
                        w,
                        h,
                        &[start, target],
                        1.8,
                        LineDashStyle::Dash,
                        LineCapStyle::Round,
                        LineJoinStyle::Round,
                        s.color,
                        s.opacity * 0.85,
                    );
                }
            }
            if let Some((sw, sc)) = note.stroke {
                if sw > 0.0 {
                    let (dilated, pad) = dilate_alpha_mask(&note_mask, sw);
                    blit_mask_transformed(
                        buf,
                        w,
                        h,
                        &dilated,
                        sc,
                        s.opacity,
                        note_pos.x - pad as f32,
                        note_pos.y - pad as f32,
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                    );
                }
            }
            blit_mask_transformed(
                buf,
                w,
                h,
                &note_mask,
                s.color,
                s.opacity,
                note_pos.x,
                note_pos.y,
                0.0,
                0.0,
                0.0,
                1.0,
            );
        }
    }
}

fn auto_contrast_color(bg: RgbaColor) -> RgbaColor {
    let luma = 0.2126 * bg.r as f32 + 0.7152 * bg.g as f32 + 0.0722 * bg.b as f32;
    if luma > 165.0 {
        RgbaColor::rgb(24, 24, 24)
    } else {
        RgbaColor::WHITE
    }
}

// ============================================================================
// Tool #5: Pencil (Smoothed Freehand, 5 Dash Styles, Opacity)
// ============================================================================

fn render_pencil(buf: &mut [u8], w: u32, h: u32, p: &PencilAnnotation) {
    if p.points.is_empty() || p.opacity <= 0.0 {
        return;
    }
    if p.points.len() == 1 {
        draw_filled_disc(
            buf,
            w,
            h,
            p.points[0],
            (p.stroke_width * 0.5).max(0.5),
            p.color,
            p.opacity,
        );
        return;
    }
    let pts = if p.smoothed && p.points.len() >= 3 {
        catmull_rom_smooth(&p.points, false)
    } else {
        p.points.clone()
    };
    draw_polyline_stroke(
        buf,
        w,
        h,
        &pts,
        p.stroke_width.max(1.0),
        p.dash,
        LineCapStyle::Round,
        LineJoinStyle::Round,
        p.color,
        p.opacity,
    );
}

// ============================================================================
// Tool #6: Highlighter (Line & Rect, True Multiply vs SemiTransparent Blend)
// ============================================================================

fn render_highlighter(buf: &mut [u8], w: u32, h: u32, hl: &HighlighterAnnotation) {
    if hl.opacity <= 0.0 {
        return;
    }
    let blend_fn = match hl.blend {
        HighlighterBlend::Multiply => blend_pixel_multiply,
        HighlighterBlend::SemiTransparent => blend_pixel_over,
    };

    match hl.geometry {
        HighlighterGeometry::Line { start, end } => {
            let half_w = (hl.stroke_width * 0.5).max(1.0);
            let pad = half_w + 2.0;
            let x0 = ((start.x.min(end.x) - pad).floor() as i32).max(0);
            let y0 = ((start.y.min(end.y) - pad).floor() as i32).max(0);
            let x1 = ((start.x.max(end.x) + pad).ceil() as i32).min(w as i32 - 1);
            let y1 = ((start.y.max(end.y) + pad).ceil() as i32).min(h as i32 - 1);
            for py in y0..=y1 {
                let fy = py as f32 + 0.5;
                for px in x0..=x1 {
                    let fx = px as f32 + 0.5;
                    let sdf = dist_point_to_segment(fx, fy, start, end) - half_w;
                    let cov = aa_coverage_from_sdf(sdf) * hl.opacity;
                    if cov > 0.0 {
                        blend_fn(buf, w, px as u32, py as u32, hl.color, cov);
                    }
                }
            }
        }
        HighlighterGeometry::Rect(r) => {
            if r.width <= 0.0 || r.height <= 0.0 {
                return;
            }
            let cx = r.x + r.width * 0.5;
            let cy = r.y + r.height * 0.5;
            let hw = r.width * 0.5;
            let hh = r.height * 0.5;
            let x0 = ((r.x - 1.5).floor() as i32).max(0);
            let y0 = ((r.y - 1.5).floor() as i32).max(0);
            let x1 = ((r.right() + 1.5).ceil() as i32).min(w as i32 - 1);
            let y1 = ((r.bottom() + 1.5).ceil() as i32).min(h as i32 - 1);
            for py in y0..=y1 {
                let dy = (py as f32 + 0.5) - cy;
                for px in x0..=x1 {
                    let dx = (px as f32 + 0.5) - cx;
                    let sdf = sdf_rounded_rect(dx, dy, hw, hh, 0.0);
                    let cov = aa_coverage_from_sdf(sdf) * hl.opacity;
                    if cov > 0.0 {
                        blend_fn(buf, w, px as u32, py as u32, hl.color, cov);
                    }
                }
            }
        }
    }
}

// ============================================================================
// Tools #7 & #8: Mosaic & Auto-Mosaic (Pixelate, Separable Gaussian Blur, Solid Fill, [PRO] Smart Erase)
// ============================================================================

/// Pixelate block side length in physical pixels for a given mosaic `strength`
/// (`4..=40` UI scale; legacy `1..=100` values clamp cleanly to `4..=48`).
#[inline]
pub fn mosaic_pixel_block_px(strength: u8) -> u32 {
    (strength as u32).clamp(4, 48)
}

/// Gaussian blur standard deviation (sigma in physical pixels) for a given mosaic `strength`
/// (`4..=40` UI scale; legacy `1..=100` values clamp cleanly to `1.0..=22.0`).
#[inline]
pub fn mosaic_blur_sigma(strength: u8) -> f32 {
    ((strength.clamp(2, 48) as f32) * 0.45).clamp(1.0, 22.0)
}

/// Evaluate quadratic midpoint Bezier segments matching GPU `build_ink_path_with_tip`
/// so freehand Mosaic/Eraser brush strokes export identically to the live Direct2D preview.
fn expand_quadratic_midpoint_stroke(points: &[PointF]) -> Vec<PointF> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut out = Vec::with_capacity(points.len() * 4);
    let mut cur = points[0];
    out.push(cur);
    for i in 1..(points.len() - 1) {
        let ctrl = points[i];
        let mid = points[i].midpoint(points[i + 1]);
        let approx_len = cur.distance_to(ctrl) + ctrl.distance_to(mid);
        let steps = ((approx_len / 3.0).ceil() as usize).clamp(2, 20);
        for s in 1..=steps {
            let t = s as f32 / steps as f32;
            let u = 1.0 - t;
            let x = u * u * cur.x + 2.0 * u * t * ctrl.x + t * t * mid.x;
            let y = u * u * cur.y + 2.0 * u * t * ctrl.y + t * t * mid.y;
            out.push(PointF::new(x, y));
        }
        cur = mid;
    }
    let last = *points.last().unwrap();
    if out.last().is_none_or(|p| p.distance_to(last) > 0.25) {
        out.push(last);
    }
    out
}

struct RegionCoverage {
    x0: u32,
    y0: u32,
    bw: u32,
    bh: u32,
    cov: Vec<f32>,
}

fn rasterize_mosaic_region(region: &MosaicRegion, w: u32, h: u32) -> Option<RegionCoverage> {
    match region {
        MosaicRegion::BrushStroke { points, width } => {
            if points.is_empty() {
                return None;
            }
            let smooth_pts = expand_quadratic_midpoint_stroke(points);
            let half_w = (*width * 0.5).max(1.0);
            let pad = half_w + 2.0;
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for p in &smooth_pts {
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
            let x0 = ((min_x - pad).floor() as i32).max(0);
            let y0 = ((min_y - pad).floor() as i32).max(0);
            let x1 = ((max_x + pad).ceil() as i32).min(w as i32 - 1);
            let y1 = ((max_y + pad).ceil() as i32).min(h as i32 - 1);
            if x0 > x1 || y0 > y1 {
                return None;
            }
            let bw = (x1 - x0 + 1) as u32;
            let bh = (y1 - y0 + 1) as u32;
            let mut cov = vec![0.0f32; (bw as usize) * (bh as usize)];

            if smooth_pts.len() == 1 {
                let c = smooth_pts[0];
                for ly in 0..bh {
                    let fy = (y0 as u32 + ly) as f32 + 0.5;
                    for lx in 0..bw {
                        let fx = (x0 as u32 + lx) as f32 + 0.5;
                        let sdf = ((fx - c.x).powi(2) + (fy - c.y).powi(2)).sqrt() - half_w;
                        cov[(ly * bw + lx) as usize] = aa_coverage_from_sdf(sdf);
                    }
                }
            } else {
                for seg in smooth_pts.windows(2) {
                    let a = seg[0];
                    let b = seg[1];
                    let sx0 = ((a.x.min(b.x) - pad).floor() as i32).max(x0);
                    let sy0 = ((a.y.min(b.y) - pad).floor() as i32).max(y0);
                    let sx1 = ((a.x.max(b.x) + pad).ceil() as i32).min(x1);
                    let sy1 = ((a.y.max(b.y) + pad).ceil() as i32).min(y1);
                    for py in sy0..=sy1 {
                        let fy = py as f32 + 0.5;
                        let row = ((py - y0) as usize) * (bw as usize);
                        for px in sx0..=sx1 {
                            let fx = px as f32 + 0.5;
                            let sdf = dist_point_to_segment(fx, fy, a, b) - half_w;
                            let c = aa_coverage_from_sdf(sdf);
                            let slot = &mut cov[row + (px - x0) as usize];
                            if c > *slot {
                                *slot = c;
                            }
                        }
                    }
                }
            }

            Some(RegionCoverage {
                x0: x0 as u32,
                y0: y0 as u32,
                bw,
                bh,
                cov,
            })
        }

        MosaicRegion::Rect {
            bounds,
            corner_radius,
            rotation_deg,
        } => {
            if bounds.width <= 0.0 || bounds.height <= 0.0 {
                return None;
            }
            let cx = bounds.x + bounds.width * 0.5;
            let cy = bounds.y + bounds.height * 0.5;
            let hw = bounds.width * 0.5;
            let hh = bounds.height * 0.5;
            let rad = rotation_deg.to_radians();
            let cos_r = rad.cos();
            let sin_r = rad.sin();
            let diag = (hw * hw + hh * hh).sqrt() + 2.0;
            let x0 = ((cx - diag).floor() as i32).max(0);
            let y0 = ((cy - diag).floor() as i32).max(0);
            let x1 = ((cx + diag).ceil() as i32).min(w as i32 - 1);
            let y1 = ((cy + diag).ceil() as i32).min(h as i32 - 1);
            if x0 > x1 || y0 > y1 {
                return None;
            }
            let bw = (x1 - x0 + 1) as u32;
            let bh = (y1 - y0 + 1) as u32;
            let mut cov = vec![0.0f32; (bw as usize) * (bh as usize)];
            for ly in 0..bh {
                let dy = ((y0 as u32 + ly) as f32 + 0.5) - cy;
                for lx in 0..bw {
                    let dx = ((x0 as u32 + lx) as f32 + 0.5) - cx;
                    let rx = dx * cos_r + dy * sin_r;
                    let ry = -dx * sin_r + dy * cos_r;
                    let sdf = sdf_rounded_rect(rx, ry, hw, hh, *corner_radius);
                    cov[(ly * bw + lx) as usize] = aa_coverage_from_sdf(sdf);
                }
            }
            Some(RegionCoverage {
                x0: x0 as u32,
                y0: y0 as u32,
                bw,
                bh,
                cov,
            })
        }
    }
}

fn apply_mosaic_effect_over_coverage(
    buf: &mut [u8],
    w: u32,
    h: u32,
    rc: &RegionCoverage,
    effect: MosaicEffect,
    strength: u8,
) {
    let s = strength.clamp(1, 100);
    match effect {
        MosaicEffect::SolidFill { color } => {
            for ly in 0..rc.bh {
                let py = rc.y0 + ly;
                for lx in 0..rc.bw {
                    let c = rc.cov[(ly * rc.bw + lx) as usize];
                    if c > 0.0 {
                        blend_pixel_over(buf, w, rc.x0 + lx, py, color, c);
                    }
                }
            }
        }

        MosaicEffect::Pixelate => {
            let block = mosaic_pixel_block_px(s);
            // Compute block averages on the grid aligned to (0,0) covering [x0..x0+bw, y0..y0+bh]
            let bx0 = rc.x0 / block;
            let by0 = rc.y0 / block;
            let bx1 = (rc.x0 + rc.bw - 1) / block;
            let by1 = (rc.y0 + rc.bh - 1) / block;

            for by in by0..=by1 {
                let gy0 = by * block;
                let gy1 = ((by + 1) * block).min(h);
                for bx in bx0..=bx1 {
                    let gx0 = bx * block;
                    let gx1 = ((bx + 1) * block).min(w);
                    let mut sr = 0u64;
                    let mut sg = 0u64;
                    let mut sb = 0u64;
                    let mut sa = 0u64;
                    let mut cnt = 0u64;
                    for py in gy0..gy1 {
                        let row = (py as usize) * (w as usize) * 4;
                        for px in gx0..gx1 {
                            let idx = row + (px as usize) * 4;
                            sr += buf[idx] as u64;
                            sg += buf[idx + 1] as u64;
                            sb += buf[idx + 2] as u64;
                            sa += buf[idx + 3] as u64;
                            cnt += 1;
                        }
                    }
                    if cnt == 0 {
                        continue;
                    }
                    let avg = [
                        ((sr + cnt / 2) / cnt) as u8,
                        ((sg + cnt / 2) / cnt) as u8,
                        ((sb + cnt / 2) / cnt) as u8,
                        ((sa + cnt / 2) / cnt) as u8,
                    ];

                    let cy0 = gy0.max(rc.y0);
                    let cy1 = gy1.min(rc.y0 + rc.bh);
                    let cx0 = gx0.max(rc.x0);
                    let cx1 = gx1.min(rc.x0 + rc.bw);
                    for py in cy0..cy1 {
                        let ly = py - rc.y0;
                        let row = (py as usize) * (w as usize) * 4;
                        for px in cx0..cx1 {
                            let lx = px - rc.x0;
                            let cov = rc.cov[(ly * rc.bw + lx) as usize];
                            if cov <= 0.0 {
                                continue;
                            }
                            let idx = row + (px as usize) * 4;
                            if cov >= 0.999 {
                                buf[idx..idx + 4].copy_from_slice(&avg);
                            } else {
                                for c in 0..4 {
                                    let v = buf[idx + c] as f32 * (1.0 - cov)
                                        + avg[c] as f32 * cov;
                                    buf[idx + c] = v.round().clamp(0.0, 255.0) as u8;
                                }
                            }
                        }
                    }
                }
            }
        }

        MosaicEffect::GaussianBlur => {
            let sigma = mosaic_blur_sigma(s);
            let radius = (sigma * 3.0).ceil() as u32;
            let pad = radius.min(48);

            let rx0 = rc.x0.saturating_sub(pad);
            let ry0 = rc.y0.saturating_sub(pad);
            let rx1 = (rc.x0 + rc.bw + pad).min(w);
            let ry1 = (rc.y0 + rc.bh + pad).min(h);
            let rw = (rx1 - rx0) as usize;
            let rh = (ry1 - ry0) as usize;

            let mut roi = vec![0u8; rw * rh * 4];
            for y in 0..rh {
                let src_off = ((ry0 as usize + y) * (w as usize) + rx0 as usize) * 4;
                let dst_off = y * rw * 4;
                roi[dst_off..dst_off + rw * 4].copy_from_slice(&buf[src_off..src_off + rw * 4]);
            }

            let blurred = separable_gaussian_blur_rgba(&roi, rw, rh, sigma);

            for ly in 0..rc.bh {
                let py = rc.y0 + ly;
                let by = (py - ry0) as usize;
                for lx in 0..rc.bw {
                    let cov = rc.cov[(ly * rc.bw + lx) as usize];
                    if cov <= 0.0 {
                        continue;
                    }
                    let px = rc.x0 + lx;
                    let bx = (px - rx0) as usize;
                    let bi = (by * rw + bx) * 4;
                    let gi = ((py as usize) * (w as usize) + (px as usize)) * 4;
                    if cov >= 0.999 {
                        buf[gi..gi + 4].copy_from_slice(&blurred[bi..bi + 4]);
                    } else {
                        for c in 0..4 {
                            let v = buf[gi + c] as f32 * (1.0 - cov)
                                + blurred[bi + c] as f32 * cov;
                            buf[gi + c] = v.round().clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
        }

        MosaicEffect::SmartErase => {
            let mut full_mask = vec![false; (w as usize) * (h as usize)];
            for ly in 0..rc.bh {
                let py = rc.y0 + ly;
                let row = (py as usize) * (w as usize);
                for lx in 0..rc.bw {
                    if rc.cov[(ly * rc.bw + lx) as usize] > 0.25 {
                        full_mask[row + (rc.x0 + lx) as usize] = true;
                    }
                }
            }
            apply_smart_erase_inpaint(buf, w, h, &full_mask);
        }
    }
}

fn separable_gaussian_blur_rgba(src: &[u8], w: usize, h: usize, sigma: f32) -> Vec<u8> {
    let r = (sigma * 3.0).ceil().clamp(1.0, 48.0) as i32;
    let mut kernel = Vec::with_capacity((2 * r + 1) as usize);
    let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
    let mut sum = 0.0f32;
    for k in -r..=r {
        let v = (-(k * k) as f32 * inv_2s2).exp();
        kernel.push(v);
        sum += v;
    }
    for v in &mut kernel {
        *v /= sum;
    }

    // Horizontal pass
    let mut temp = vec![0.0f32; w * h * 4];
    for y in 0..h {
        let row_off = y * w * 4;
        for x in 0..w {
            let mut acc = [0.0f32; 4];
            for (ki, &kw) in kernel.iter().enumerate() {
                let sx = (x as i32 + ki as i32 - r).clamp(0, w as i32 - 1) as usize;
                let si = row_off + sx * 4;
                acc[0] += src[si] as f32 * kw;
                acc[1] += src[si + 1] as f32 * kw;
                acc[2] += src[si + 2] as f32 * kw;
                acc[3] += src[si + 3] as f32 * kw;
            }
            let di = row_off + x * 4;
            temp[di..di + 4].copy_from_slice(&acc);
        }
    }

    // Vertical pass
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 4];
            for (ki, &kw) in kernel.iter().enumerate() {
                let sy = (y as i32 + ki as i32 - r).clamp(0, h as i32 - 1) as usize;
                let si = (sy * w + x) * 4;
                acc[0] += temp[si] * kw;
                acc[1] += temp[si + 1] * kw;
                acc[2] += temp[si + 2] * kw;
                acc[3] += temp[si + 3] * kw;
            }
            let di = (y * w + x) * 4;
            out[di] = acc[0].round().clamp(0.0, 255.0) as u8;
            out[di + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            out[di + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            out[di + 3] = acc[3].round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn render_mosaic(buf: &mut [u8], w: u32, h: u32, m: &MosaicAnnotation) {
    if let Some(rc) = rasterize_mosaic_region(&m.region, w, h) {
        apply_mosaic_effect_over_coverage(buf, w, h, &rc, m.effect, m.strength);
    }
}

fn render_auto_mosaic(buf: &mut [u8], w: u32, h: u32, am: &AutoMosaicAnnotation) {
    for det in &am.detections {
        if !det.masked {
            continue;
        }
        let region = MosaicRegion::Rect {
            bounds: det.bounds,
            corner_radius: 2.0,
            rotation_deg: 0.0,
        };
        if let Some(rc) = rasterize_mosaic_region(&region, w, h) {
            apply_mosaic_effect_over_coverage(buf, w, h, &rc, am.effect, am.strength);
        }
    }
}

// ============================================================================
// Tool #9: Text (Multi-line, Bold/Italic/RTL, Stroke, Rounded Bg, Callout Arrow, Rotation/Scale)
// ============================================================================

fn render_text(buf: &mut [u8], w: u32, h: u32, t: &TextAnnotation) {
    if t.text.is_empty() || t.scale <= 0.01 {
        return;
    }

    let mask = rasterize_text_mask(&TextRasterParams {
        text: &t.text,
        font_family: &t.font_family,
        font_size: t.font_size.max(6.0),
        bold: t.bold,
        italic: t.italic,
        rtl: t.rtl,
        max_width: t.max_width,
        wrap_mode: t.wrap_mode,
    });
    if mask.width == 0 || mask.height == 0 {
        return;
    }

    let pad = t.background.as_ref().map_or(0.0, |b| b.padding.max(0.0));
    let scale = t.scale.max(0.05);
    let box_w = (mask.width as f32 + pad * 2.0) * scale;
    let box_h = (mask.height as f32 + pad * 2.0) * scale;
    let box_rect = RectF::new(t.position.x - pad * scale, t.position.y - pad * scale, box_w, box_h);
    let box_center = box_rect.center();

    // 1. Optional callout pointer triangle from box to `callout_tip`
    if let Some(tip) = t.callout_tip {
        let dx = tip.x - box_center.x;
        let dy = tip.y - box_center.y;
        let len = (dx * dx + dy * dy).sqrt();
        if len > 4.0 {
            let nx = -dy / len;
            let ny = dx / len;
            let base_half = (box_h.min(box_w) * 0.25).clamp(5.0, 16.0);
            let tri = [
                tip,
                PointF::new(box_center.x + nx * base_half, box_center.y + ny * base_half),
                PointF::new(box_center.x - nx * base_half, box_center.y - ny * base_half),
            ];
            let (cc, co) = if let Some(bg) = &t.background {
                (bg.color, bg.opacity)
            } else {
                (t.color, 1.0)
            };
            draw_filled_polygon(buf, w, h, &tri, cc, co);
        }
    }

    // 2. Optional rounded background box
    if let Some(bg) = &t.background {
        draw_filled_rounded_rect_rotated(
            buf,
            w,
            h,
            box_rect,
            bg.corner_radius * scale,
            t.rotation_deg,
            bg.color,
            bg.opacity,
        );
    }

    let pivot_x = mask.width as f32 * 0.5;
    let pivot_y = mask.height as f32 * 0.5;
    // Align mask center with box center when rotated/scaled
    let origin_x = box_center.x - pivot_x;
    let origin_y = box_center.y - pivot_y;

    // 3. Optional anti-aliased glyph stroke outline
    if let Some(stroke) = &t.stroke {
        if stroke.width > 0.0 {
            let (dilated, dpad) = dilate_alpha_mask(&mask, stroke.width);
            blit_mask_transformed(
                buf,
                w,
                h,
                &dilated,
                stroke.color,
                1.0,
                origin_x - dpad as f32,
                origin_y - dpad as f32,
                pivot_x + dpad as f32,
                pivot_y + dpad as f32,
                t.rotation_deg,
                scale,
            );
        }
    }

    // 4. Glyph fill
    blit_mask_transformed(
        buf,
        w,
        h,
        &mask,
        t.color,
        1.0,
        origin_x,
        origin_y,
        pivot_x,
        pivot_y,
        t.rotation_deg,
        scale,
    );
}

// ============================================================================
// Tool #10: Eraser (Annotation-Layer-Only Restore Preserving Original Base Image)
// ============================================================================

fn render_eraser(buf: &mut [u8], base_tight: &[u8], w: u32, h: u32, er: &EraserAnnotation) {
    let region = match &er.region {
        EraserRegion::BrushStroke { points, width } => MosaicRegion::BrushStroke {
            points: points.clone(),
            width: *width,
        },
        EraserRegion::Rect(r) => MosaicRegion::Rect {
            bounds: *r,
            corner_radius: 0.0,
            rotation_deg: 0.0,
        },
    };
    let Some(rc) = rasterize_mosaic_region(&region, w, h) else {
        return;
    };

    for ly in 0..rc.bh {
        let py = rc.y0 + ly;
        let row = (py as usize) * (w as usize) * 4;
        for lx in 0..rc.bw {
            let cov = rc.cov[(ly * rc.bw + lx) as usize];
            if cov <= 0.0 {
                continue;
            }
            let px = rc.x0 + lx;
            let idx = row + (px as usize) * 4;
            if cov >= 0.999 {
                buf[idx..idx + 4].copy_from_slice(&base_tight[idx..idx + 4]);
            } else {
                for c in 0..4 {
                    let v =
                        buf[idx + c] as f32 * (1.0 - cov) + base_tight[idx + c] as f32 * cov;
                    buf[idx + c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

// ============================================================================
// Tool #11: Spotlight (Multi-Region Union Mask + Shared Dim Opacity + Optional Border)
// ============================================================================

fn spotlight_sdf(sp: &SpotlightAnnotation, fx: f32, fy: f32) -> f32 {
    let cx = sp.bounds.x + sp.bounds.width * 0.5;
    let cy = sp.bounds.y + sp.bounds.height * 0.5;
    let hw = (sp.bounds.width * 0.5).max(0.5);
    let hh = (sp.bounds.height * 0.5).max(0.5);
    match sp.shape {
        SpotlightShape::Rectangle => sdf_rounded_rect(fx - cx, fy - cy, hw, hh, sp.corner_radius),
        SpotlightShape::Ellipse => sdf_ellipse(fx - cx, fy - cy, hw, hh),
    }
}

fn render_spotlights_union(buf: &mut [u8], w: u32, h: u32, spotlights: &[&SpotlightAnnotation]) {
    // Use the latest configured mask opacity (PixPin shares mask_opacity & border across spotlights)
    let mask_opacity = spotlights
        .last()
        .map_or(0.7, |s| s.mask_opacity.clamp(0.0, 1.0));
    let shared_border = spotlights.last().and_then(|s| s.border);

    for py in 0..h {
        let fy = py as f32 + 0.5;
        for px in 0..w {
            let fx = px as f32 + 0.5;
            // Union of SDFs = minimum signed distance across all spotlight shapes!
            let mut min_sdf = f32::INFINITY;
            for sp in spotlights {
                let d = spotlight_sdf(sp, fx, fy);
                if d < min_sdf {
                    min_sdf = d;
                }
            }

            let lit_cov = aa_coverage_from_sdf(min_sdf);
            let dark_cov = (1.0 - lit_cov) * mask_opacity;
            if dark_cov > 0.0 {
                blend_pixel_over(buf, w, px, py, RgbaColor::BLACK, dark_cov);
            }

            if let Some((bw, bcolor)) = shared_border {
                if bw > 0.0 {
                    let border_sdf = min_sdf.abs() - bw * 0.5;
                    let bcov = aa_coverage_from_sdf(border_sdf);
                    if bcov > 0.0 {
                        blend_pixel_over(buf, w, px, py, bcolor, bcov);
                    }
                }
            }
        }
    }
}

// ============================================================================
// Tool #12: Magnifier Callout (1.0x–8.0x Zoom, Filter Annotations, AA/Nearest, Shadow, 4 Connectors)
// ============================================================================

fn render_magnifier_callout(
    buf: &mut [u8],
    base_tight: &[u8],
    w: u32,
    h: u32,
    mc: &MagnifierCalloutAnnotation,
) {
    if mc.display_bounds.width <= 1.0 || mc.display_bounds.height <= 1.0 {
        return;
    }

    let zoom = mc.zoom.clamp(1.0, 8.0);
    let src_snapshot = if mc.filter_annotations {
        None
    } else {
        Some(buf.to_vec())
    };
    let src_buf: &[u8] = match &src_snapshot {
        Some(snap) => snap.as_slice(),
        None => base_tight,
    };

    let dc = mc.display_bounds.center();
    let dhw = mc.display_bounds.width * 0.5;
    let dhh = mc.display_bounds.height * 0.5;

    // 1. Connector between source region and display lens
    let conn_w = mc.border_width.max(1.5);
    match mc.connector {
        MagnifierConnector::Hidden => {}
        MagnifierConnector::Line => {
            let edge_pt = magnifier_border_point(mc, mc.source_center);
            draw_polyline_stroke(
                buf,
                w,
                h,
                &[mc.source_center, edge_pt],
                conn_w,
                LineDashStyle::Solid,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                mc.border_color,
                1.0,
            );
        }
        MagnifierConnector::DotLine => {
            let edge_pt = magnifier_border_point(mc, mc.source_center);
            draw_polyline_stroke(
                buf,
                w,
                h,
                &[mc.source_center, edge_pt],
                conn_w,
                LineDashStyle::Solid,
                LineCapStyle::Round,
                LineJoinStyle::Round,
                mc.border_color,
                1.0,
            );
            draw_filled_disc(
                buf,
                w,
                h,
                mc.source_center,
                (conn_w * 2.2).max(4.0),
                mc.border_color,
                1.0,
            );
        }
        MagnifierConnector::ShapeFrame => {
            // Draw source sampling frame outline matching lens shape scaled by 1/zoom
            let sw = mc.display_bounds.width / zoom;
            let sh = mc.display_bounds.height / zoom;
            let src_bounds = RectF::new(
                mc.source_center.x - sw * 0.5,
                mc.source_center.y - sh * 0.5,
                sw,
                sh,
            );
            let src_geom = GeometryAnnotation {
                bounds: src_bounds,
                shape: match mc.shape {
                    MagnifierCalloutShape::Ellipse => GeometryShape::Ellipse {
                        start_deg: 0.0,
                        sweep_deg: 360.0,
                        inner_ratio: 0.0,
                    },
                    MagnifierCalloutShape::Rectangle => GeometryShape::Rectangle {
                        corner_radius: mc.corner_radius / zoom,
                    },
                },
                filled: false,
                stroke_width: conn_w,
                dash: LineDashStyle::Solid,
                color: mc.border_color,
                opacity: 1.0,
                rotation_deg: 0.0,
            };
            render_geometry(buf, w, h, &src_geom);

            // Connect source frame edge to display frame edge
            let dx = dc.x - mc.source_center.x;
            let dy = dc.y - mc.source_center.y;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > 1.0 {
                let ux = dx / dist;
                let uy = dy / dist;
                let src_r = ((sw * 0.5) * ux).hypot((sh * 0.5) * uy);
                let p_src = PointF::new(mc.source_center.x + ux * src_r, mc.source_center.y + uy * src_r);
                let p_dst = magnifier_border_point(mc, mc.source_center);
                draw_polyline_stroke(
                    buf,
                    w,
                    h,
                    &[p_src, p_dst],
                    conn_w,
                    LineDashStyle::Solid,
                    LineCapStyle::Round,
                    LineJoinStyle::Round,
                    mc.border_color,
                    1.0,
                );
            }
        }
    }

    // 2. Optional soft drop shadow behind magnified lens
    if mc.shadow {
        let shadow_r = 10.0f32;
        let off_y = 3.0f32;
        let x0 = ((mc.display_bounds.x - shadow_r).floor() as i32).max(0);
        let y0 = ((mc.display_bounds.y - shadow_r + off_y).floor() as i32).max(0);
        let x1 = ((mc.display_bounds.right() + shadow_r).ceil() as i32).min(w as i32 - 1);
        let y1 = ((mc.display_bounds.bottom() + shadow_r + off_y).ceil() as i32).min(h as i32 - 1);
        for py in y0..=y1 {
            let dy = (py as f32 + 0.5) - (dc.y + off_y);
            for px in x0..=x1 {
                let dx = (px as f32 + 0.5) - dc.x;
                let sdf = match mc.shape {
                    MagnifierCalloutShape::Ellipse => sdf_ellipse(dx, dy, dhw, dhh),
                    MagnifierCalloutShape::Rectangle => {
                        sdf_rounded_rect(dx, dy, dhw, dhh, mc.corner_radius)
                    }
                };
                if sdf > 0.0 && sdf < shadow_r {
                    let t = 1.0 - (sdf / shadow_r);
                    let a = t * t * 0.35;
                    blend_pixel_over(buf, w, px as u32, py as u32, RgbaColor::BLACK, a);
                }
            }
        }
    }

    // 3. Zoomed interior sampling + border stroke
    let border_half = mc.border_width.max(0.0) * 0.5;
    let pad = border_half + 2.0;
    let x0 = ((mc.display_bounds.x - pad).floor() as i32).max(0);
    let y0 = ((mc.display_bounds.y - pad).floor() as i32).max(0);
    let x1 = ((mc.display_bounds.right() + pad).ceil() as i32).min(w as i32 - 1);
    let y1 = ((mc.display_bounds.bottom() + pad).ceil() as i32).min(h as i32 - 1);

    for py in y0..=y1 {
        let dy = (py as f32 + 0.5) - dc.y;
        for px in x0..=x1 {
            let dx = (px as f32 + 0.5) - dc.x;
            let sdf = match mc.shape {
                MagnifierCalloutShape::Ellipse => sdf_ellipse(dx, dy, dhw, dhh),
                MagnifierCalloutShape::Rectangle => {
                    sdf_rounded_rect(dx, dy, dhw, dhh, mc.corner_radius)
                }
            };
            let inside_cov = aa_coverage_from_sdf(sdf);
            if inside_cov > 0.0 {
                let sx = mc.source_center.x + dx / zoom - 0.5;
                let sy = mc.source_center.y + dy / zoom - 0.5;
                let sampled = if mc.anti_alias {
                    sample_rgba_bilinear(src_buf, w, h, sx, sy)
                } else {
                    sample_rgba_nearest(src_buf, w, h, sx, sy)
                };
                blend_pixel_over(buf, w, px as u32, py as u32, sampled, inside_cov);
            }
            if border_half > 0.0 {
                let bcov = aa_coverage_from_sdf(sdf.abs() - border_half);
                if bcov > 0.0 {
                    blend_pixel_over(buf, w, px as u32, py as u32, mc.border_color, bcov);
                }
            }
        }
    }
}

fn magnifier_border_point(mc: &MagnifierCalloutAnnotation, from: PointF) -> PointF {
    let dc = mc.display_bounds.center();
    let dx = from.x - dc.x;
    let dy = from.y - dc.y;
    let hw = (mc.display_bounds.width * 0.5).max(1.0);
    let hh = (mc.display_bounds.height * 0.5).max(1.0);
    match mc.shape {
        MagnifierCalloutShape::Ellipse => {
            let scale = ((dx / hw).powi(2) + (dy / hh).powi(2)).sqrt().max(1e-5);
            PointF::new(dc.x + dx / scale, dc.y + dy / scale)
        }
        MagnifierCalloutShape::Rectangle => {
            let scale = (dx.abs() / hw).max(dy.abs() / hh).max(1e-5);
            PointF::new(dc.x + dx / scale, dc.y + dy / scale)
        }
    }
}

fn sample_rgba_nearest(buf: &[u8], w: u32, h: u32, x: f32, y: f32) -> RgbaColor {
    let ix = x.round().clamp(0.0, (w - 1) as f32) as usize;
    let iy = y.round().clamp(0.0, (h - 1) as f32) as usize;
    let idx = (iy * (w as usize) + ix) * 4;
    RgbaColor::rgba(buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3])
}

fn sample_rgba_bilinear(buf: &[u8], w: u32, h: u32, x: f32, y: f32) -> RgbaColor {
    let cx = x.clamp(0.0, (w - 1) as f32);
    let cy = y.clamp(0.0, (h - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w as usize - 1);
    let y1 = (y0 + 1).min(h as usize - 1);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;

    let i00 = (y0 * w as usize + x0) * 4;
    let i10 = (y0 * w as usize + x1) * 4;
    let i01 = (y1 * w as usize + x0) * 4;
    let i11 = (y1 * w as usize + x1) * 4;

    let interp = |c: usize| -> u8 {
        let top = buf[i00 + c] as f32 + (buf[i10 + c] as f32 - buf[i00 + c] as f32) * fx;
        let bot = buf[i01 + c] as f32 + (buf[i11 + c] as f32 - buf[i01 + c] as f32) * fx;
        (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8
    };
    RgbaColor::rgba(interp(0), interp(1), interp(2), interp(3))
}

// ============================================================================
// Tool #13: Watermark (Dynamic Time Tokens, Diagonal Tile & 7 Fixed Anchors, Auto-Contrast Stroke)
// ============================================================================

fn render_watermark(buf: &mut [u8], w: u32, h: u32, wm: &WatermarkAnnotation) {
    if wm.text_template.trim().is_empty() {
        return;
    }
    let now = TemplateContext::default().now;
    let expanded = expand_watermark_tokens(&wm.text_template, now);
    if expanded.trim().is_empty() {
        return;
    }

    let font_size = wm.font_size.clamp(8.0, 80.0);
    let opacity = (wm.opacity_percent.clamp(10, 100) as f32) / 100.0;
    let mask = rasterize_text_mask(&TextRasterParams {
        text: &expanded,
        font_family: &wm.font_family,
        font_size,
        bold: false,
        italic: false,
        rtl: false,
        max_width: None,
        wrap_mode: TextWrapMode::NoWrap,
    });
    if mask.width == 0 || mask.height == 0 {
        return;
    }

    let stroke_info = if wm.auto_contrast_stroke {
        let stroke_col = auto_contrast_color(wm.color);
        let (dilated, pad) = dilate_alpha_mask(&mask, (font_size * 0.08).clamp(1.0, 2.5));
        Some((dilated, pad, stroke_col))
    } else {
        None
    };

    let draw_stamp = |dst: &mut [u8], origin_x: f32, origin_y: f32, rot: f32| {
        let px = mask.width as f32 * 0.5;
        let py = mask.height as f32 * 0.5;
        if let Some((ref dmask, pad, scol)) = stroke_info {
            blit_mask_transformed(
                dst,
                w,
                h,
                dmask,
                scol,
                opacity * 0.75,
                origin_x - pad as f32,
                origin_y - pad as f32,
                px + pad as f32,
                py + pad as f32,
                rot,
                1.0,
            );
        }
        blit_mask_transformed(
            dst,
            w,
            h,
            &mask,
            wm.color,
            opacity,
            origin_x,
            origin_y,
            px,
            py,
            rot,
            1.0,
        );
    };

    let margin = (font_size * 0.8).clamp(8.0, 32.0);
    let mw = mask.width as f32;
    let mh = mask.height as f32;
    let fw = w as f32;
    let fh = h as f32;

    match wm.layout {
        WatermarkLayout::DiagonalTile => {
            let spacing = (wm.tile_spacing as f32) * 1.8 + 16.0;
            let step_x = (mw + spacing).max(40.0);
            let step_y = (mh + spacing * 0.9 + 18.0).max(32.0);
            let mut row_idx = 0usize;
            let mut y = -mh;
            while y < fh + mh {
                let stagger = if row_idx % 2 == 1 { step_x * 0.5 } else { 0.0 };
                let mut x = -mw - stagger;
                while x < fw + mw {
                    draw_stamp(buf, x, y, -30.0);
                    x += step_x;
                }
                y += step_y;
                row_idx += 1;
            }
        }
        WatermarkLayout::TopLeft => draw_stamp(buf, margin, margin, 0.0),
        WatermarkLayout::TopCenter => draw_stamp(buf, (fw - mw) * 0.5, margin, 0.0),
        WatermarkLayout::TopRight => draw_stamp(buf, fw - mw - margin, margin, 0.0),
        WatermarkLayout::Center => draw_stamp(buf, (fw - mw) * 0.5, (fh - mh) * 0.5, 0.0),
        WatermarkLayout::BottomLeft => draw_stamp(buf, margin, fh - mh - margin, 0.0),
        WatermarkLayout::BottomCenter => draw_stamp(buf, (fw - mw) * 0.5, fh - mh - margin, 0.0),
        WatermarkLayout::BottomRight => {
            draw_stamp(buf, fw - mw - margin, fh - mh - margin, 0.0)
        }
    }
}

// ============================================================================
// Non-Rectangular CaptureRegion Clip Mask, Corner Radius, Shadow & Border
// ============================================================================

/// Round sharp vertices of a closed polygon according to `corner_radius` (`0..=10` PixPin scale),
/// returning a smoothly filleted closed polygon point list. When `corner_radius <= 0.0` or fewer
/// than 3 points are provided, returns `points` unchanged.
pub(crate) fn round_polygon_vertices(points: &[PointF], corner_radius: f32) -> Vec<PointF> {
    let n = points.len();
    if n < 3 || corner_radius <= 0.05 {
        return points.to_vec();
    }
    let radius_px = corner_radius.clamp(0.0, 20.0) * 3.0;
    let mut out = Vec::with_capacity(n * 5);
    for i in 0..n {
        let prev = points[(i + n - 1) % n];
        let curr = points[i];
        let next = points[(i + 1) % n];
        let d1 = curr.distance_to(prev);
        let d2 = curr.distance_to(next);
        if d1 < 1.0 || d2 < 1.0 {
            out.push(curr);
            continue;
        }
        let cut = radius_px.min(d1 * 0.42).min(d2 * 0.42);
        let p_in = PointF::new(
            curr.x + (prev.x - curr.x) * (cut / d1),
            curr.y + (prev.y - curr.y) * (cut / d1),
        );
        let p_out = PointF::new(
            curr.x + (next.x - curr.x) * (cut / d2),
            curr.y + (next.y - curr.y) * (cut / d2),
        );
        const STEPS: usize = 4;
        for s in 0..=STEPS {
            let t = s as f32 / STEPS as f32;
            let inv = 1.0 - t;
            let x = inv * inv * p_in.x + 2.0 * inv * t * curr.x + t * t * p_out.x;
            let y = inv * inv * p_in.y + 2.0 * inv * t * curr.y + t * t * p_out.y;
            out.push(PointF::new(x, y));
        }
    }
    out
}

fn region_contains_point_rounded(region: &CaptureRegion, pt: PointF, rounded_polys: &[Option<Vec<PointF>>]) -> bool {
    let mut inside = false;
    for ((op, shape), rpoly) in region.ops.iter().zip(rounded_polys.iter()) {
        let hit = match (shape, rpoly) {
            (RegionShape::Polygon { .. }, Some(pts)) => point_in_polygon(pt, pts),
            _ => shape.contains_point(pt),
        };
        if hit {
            inside = *op == RegionBoolOp::Add;
        }
    }
    inside
}

fn apply_capture_region_clip(
    buf: &mut [u8],
    w: u32,
    h: u32,
    frame_origin: core_types::PhysicalPoint,
    region: &CaptureRegion,
) {
    if region.ops.is_empty() {
        return;
    }
    // Skip clipping for a single plain rectangle covering the entire frame
    if region.mode == CaptureShapeMode::Rectangle && region.ops.len() == 1 {
        if matches!(region.ops[0].1, RegionShape::Rect(_)) {
            return;
        }
    }

    let bbox = region.bounding_box();
    // Auto-align coordinate frame: if `base` was cropped to `bbox` with default (0,0) origin
    // while `region` is in virtual-desktop coordinates, offset pixels by `bbox.origin()`.
    let origin = if frame_origin == core_types::PhysicalPoint::default()
        && (bbox.x != 0 || bbox.y != 0)
        && bbox.width == w
        && bbox.height == h
    {
        bbox.origin()
    } else {
        frame_origin
    };

    // Precompute filleted vertices once for any polygon with corner_radius > 0
    let rounded_polys: Vec<Option<Vec<PointF>>> = region
        .ops
        .iter()
        .map(|(_, shape)| match shape {
            RegionShape::Polygon {
                points,
                corner_radius,
            } if *corner_radius > 0.05 && points.len() >= 3 => {
                Some(round_polygon_vertices(points, *corner_radius))
            }
            _ => None,
        })
        .collect();

    const SUB: [f32; 2] = [0.25, 0.75];
    for py in 0..h {
        let wy = origin.y as f32 + py as f32;
        let row = (py as usize) * (w as usize) * 4;
        for px in 0..w {
            let wx = origin.x as f32 + px as f32;
            let mut hits = 0u32;
            for &oy in &SUB {
                for &ox in &SUB {
                    if region_contains_point_rounded(
                        region,
                        PointF::new(wx + ox, wy + oy),
                        &rounded_polys,
                    ) {
                        hits += 1;
                    }
                }
            }
            if hits == 4 {
                continue;
            }
            let idx = row + (px as usize) * 4;
            if hits == 0 {
                buf[idx + 3] = 0;
            } else {
                let cov = hits as f32 / 4.0;
                buf[idx + 3] = ((buf[idx + 3] as f32) * cov).round() as u8;
            }
        }
    }
}

fn apply_corner_radius_mask(buf: &mut [u8], w: u32, h: u32, radius: f32) {
    let hw = w as f32 * 0.5;
    let hh = h as f32 * 0.5;
    let r = radius.clamp(0.0, hw.min(hh));
    if r <= 0.5 {
        return;
    }
    let ri = r.ceil() as u32 + 2;

    for py in 0..h {
        // Fast skip: middle rows away from top/bottom rounded corners are 100% inside
        if py >= ri && py + ri < h {
            continue;
        }
        let dy = (py as f32 + 0.5) - hh;
        let row = (py as usize) * (w as usize) * 4;
        for px in 0..w {
            if px >= ri && px + ri < w {
                continue;
            }
            let dx = (px as f32 + 0.5) - hw;
            let sdf = sdf_rounded_rect(dx, dy, hw, hh, r);
            let cov = aa_coverage_from_sdf(sdf);
            if cov < 1.0 {
                let idx = row + (px as usize) * 4;
                buf[idx + 3] = ((buf[idx + 3] as f32) * cov).round() as u8;
            }
        }
    }
}

fn apply_frame_effect(
    src: &[u8],
    w: u32,
    h: u32,
    corner_radius: f32,
    effect: CaptureFrameEffect,
) -> (u32, u32, Vec<u8>) {
    match effect {
        CaptureFrameEffect::Border { width, color } => {
            let bw = width as u32;
            if bw == 0 {
                return (w, h, src.to_vec());
            }
            let out_w = w + bw * 2;
            let out_h = h + bw * 2;
            let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
            let outer_r = if corner_radius > 0.0 {
                corner_radius + bw as f32
            } else {
                0.0
            };
            let cx = out_w as f32 * 0.5;
            let cy = out_h as f32 * 0.5;
            let hw = out_w as f32 * 0.5;
            let hh = out_h as f32 * 0.5;
            for py in 0..out_h {
                let dy = (py as f32 + 0.5) - cy;
                for px in 0..out_w {
                    let dx = (px as f32 + 0.5) - cx;
                    let sdf = sdf_rounded_rect(dx, dy, hw, hh, outer_r);
                    let cov = aa_coverage_from_sdf(sdf);
                    if cov > 0.0 {
                        blend_pixel_over(&mut out, out_w, px, py, color, cov);
                    }
                }
            }
            // Composite inner image centered inside the border
            for sy in 0..h {
                for sx in 0..w {
                    let si = ((sy as usize) * (w as usize) + (sx as usize)) * 4;
                    let c = RgbaColor::rgba(src[si], src[si + 1], src[si + 2], src[si + 3]);
                    if c.a > 0 {
                        blend_pixel_over(&mut out, out_w, sx + bw, sy + bw, c, 1.0);
                    }
                }
            }
            (out_w, out_h, out)
        }

        CaptureFrameEffect::Shadow { strength, color } => {
            if strength == 0 {
                return (w, h, src.to_vec());
            }
            let sigma = (strength as f32 * 0.28).clamp(2.0, 24.0);
            let pad = (sigma * 2.5).ceil() as u32;
            let off_y = (sigma * 0.35).round() as u32;
            let out_w = w + pad * 2;
            let out_h = h + pad * 2 + off_y;

            // Build alpha silhouette canvas shifted by (pad, pad + off_y)
            let mut sil = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
            let shadow_alpha_scale = ((strength as f32 / 100.0) * 0.55 + 0.25).clamp(0.15, 0.85);
            for sy in 0..h {
                let dy = sy + pad + off_y;
                for sx in 0..w {
                    let si = ((sy as usize) * (w as usize) + (sx as usize)) * 4;
                    let sa = src[si + 3];
                    if sa > 0 {
                        let di = ((dy as usize) * (out_w as usize) + (sx + pad) as usize) * 4;
                        sil[di] = color.r;
                        sil[di + 1] = color.g;
                        sil[di + 2] = color.b;
                        sil[di + 3] = ((sa as f32) * (color.a as f32 / 255.0) * shadow_alpha_scale)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                    }
                }
            }

            let mut out = separable_gaussian_blur_rgba(&sil, out_w as usize, out_h as usize, sigma);

            // Composite original crisp frame over the blurred shadow
            for sy in 0..h {
                let dy = sy + pad;
                for sx in 0..w {
                    let si = ((sy as usize) * (w as usize) + (sx as usize)) * 4;
                    let c = RgbaColor::rgba(src[si], src[si + 1], src[si + 2], src[si + 3]);
                    if c.a > 0 {
                        blend_pixel_over(&mut out, out_w, sx + pad, dy, c, 1.0);
                    }
                }
            }

            (out_w, out_h, out)
        }
    }
}
