//! Pure GPU Direct2D 1.1 + DirectWrite Annotation Renderer & Zero-Alloc [`MonitorRenderCache`].
//!
//! Eliminates Killer #1 (CPU `composite_annotations()` + 158 MiB/move heap churn + PCIe texture
//! uploads) and Killer #8 (100–200 COM allocs/frame) by rendering ALL 13 PixPin annotation tools,
//! live cursor brush rings, ghost serial badges, and transient Liquid Glass wheel HUD pills
//! directly onto each monitor's `ID2D1DeviceContext` in `< 0.35 ms/frame`.

use crate::compositor::{mosaic_blur_sigma, mosaic_pixel_block_px};
use crate::toolbar::{d2d_color, d2d_pt, to_local_rect};
use core_types::annotation::{
    format_serial_number, AnnotationId, AnnotationKind, AnnotationScene,
    AnnotationToolKind, ArrowAnnotation, ArrowCommentOrientation, ArrowShape, AutoMosaicAnnotation,
    EndpointMarker, EraserAnnotation, EraserRegion, GeometryAnnotation, GeometryShape,
    HighlighterAnnotation, HighlighterBlend, HighlighterGeometry, LineCapStyle, LineDashStyle,
    LineJoinStyle, MagnifierCalloutAnnotation, MagnifierCalloutShape, MagnifierConnector,
    MosaicAnnotation, MosaicEffect, MosaicRegion, PencilAnnotation, PolylineAnnotation,
    SerialBadgeStyle, SerialNumberAnnotation, SizeTier, SpotlightAnnotation, SpotlightShape,
    TextAnnotation, TextWrapMode, WatermarkAnnotation, WatermarkLayout,
};
use core_types::geometry::{MonitorInfo, PhysicalPoint, PhysicalRect, PointF, RectF};
use core_types::template::{expand_watermark_tokens, TemplateContext};
use core_types::{RgbaColor, RgbaFrame};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::hash::{Hash, Hasher};
use std::mem::ManuallyDrop;
use std::time::Instant;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT,
    D2D1_BLEND_MODE_MULTIPLY, D2D1_COLOR_F, D2D1_COMPOSITE_MODE_SOURCE_OVER,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
    D2D1_FILL_MODE_WINDING, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1Blend, CLSID_D2D1Crop, CLSID_D2D1GaussianBlur, ID2D1Bitmap, ID2D1Bitmap1,
    ID2D1BitmapBrush1, ID2D1DeviceContext, ID2D1Effect, ID2D1Factory1, ID2D1Geometry,
    ID2D1Image, ID2D1PathGeometry, ID2D1SolidColorBrush, ID2D1StrokeStyle, ID2D1StrokeStyle1,
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_BRUSH_PROPERTIES1,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_BLEND_PROP_MODE, D2D1_CAP_STYLE_FLAT,
    D2D1_CAP_STYLE_ROUND, D2D1_CAP_STYLE_SQUARE, D2D1_COMBINE_MODE_EXCLUDE,
    D2D1_COMBINE_MODE_UNION, D2D1_CROP_PROP_RECT, D2D1_DASH_STYLE_CUSTOM, D2D1_DASH_STYLE_SOLID,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_EXTEND_MODE_WRAP,
    D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE,
    D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_MITER, D2D1_LINE_JOIN_ROUND,
    D2D1_PROPERTY_TYPE_ENUM, D2D1_PROPERTY_TYPE_FLOAT, D2D1_PROPERTY_TYPE_VECTOR4,
    D2D1_QUADRATIC_BEZIER_SEGMENT, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
    D2D1_STROKE_TRANSFORM_TYPE_NORMAL, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_READING_DIRECTION_RIGHT_TO_LEFT, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_CHARACTER, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

// ============================================================================
// Pure-Rust 2D Affine Matrix, Ink Smoothing & Geometry Math (100% Testable!)
// ============================================================================

/// Compact row-major 3x2 affine transform `[m11, m12, m21, m22, m31, m32]` matching D2D's `Matrix3x2`.
pub type Mat2D = [f32; 6];

#[inline]
pub const fn mat_identity() -> Mat2D {
    [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
}

#[inline]
pub const fn mat_translate(tx: f32, ty: f32) -> Mat2D {
    [1.0, 0.0, 0.0, 1.0, tx, ty]
}

#[inline]
pub fn mat_rotate_around(deg: f32, cx: f32, cy: f32) -> Mat2D {
    let rad = deg.to_radians();
    let (s, c) = rad.sin_cos();
    let tx = cx - cx * c + cy * s;
    let ty = cy - cx * s - cy * c;
    [c, s, -s, c, tx, ty]
}

#[inline]
pub fn mat_scale_around(sx: f32, sy: f32, cx: f32, cy: f32) -> Mat2D {
    [sx, 0.0, 0.0, sy, cx - sx * cx, cy - sy * cy]
}

/// Row-vector multiply `a * b` (applies `a` first, then `b`, matching Direct2D `Matrix3x2`).
#[inline]
pub fn mat_mul(a: Mat2D, b: Mat2D) -> Mat2D {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// Convert [`Mat2D`] to `windows_numerics::Matrix3x2` without requiring a direct `windows-numerics` crate dep.
macro_rules! to_d2d_mat {
    ($m:expr) => {{
        let _src: [f32; 6] = $m;
        let mut _out =
            windows::Win32::Graphics::Direct2D::D2D1_BRUSH_PROPERTIES::default().transform;
        _out.M11 = _src[0];
        _out.M12 = _src[1];
        _out.M21 = _src[2];
        _out.M22 = _src[3];
        _out.M31 = _src[4];
        _out.M32 = _src[5];
        _out
    }};
}
pub(crate) use to_d2d_mat;

/// Stage-1 Ink Smoothing: low-latency EMA tremor damping (`0.65 * raw + 0.35 * prev`).
#[inline]
pub fn smooth_ink_ema(prev: PointF, raw: PointF) -> PointF {
    PointF::new(prev.x * 0.35 + raw.x * 0.65, prev.y * 0.35 + raw.y * 0.65)
}

/// Stage-2 Ink Smoothing: convert a sequence of points into smooth cubic Bezier segments
/// `(c1, c2, end)` using Catmull-Rom tangents so the curve passes strictly through every vertex.
pub fn catmull_rom_to_cubic_beziers(points: &[PointF]) -> Vec<(PointF, PointF, PointF)> {
    if points.len() < 2 {
        return Vec::new();
    }
    let n = points.len();
    let mut segs = Vec::with_capacity(n - 1);
    for i in 0..(n - 1) {
        let p0 = if i == 0 { points[0] } else { points[i - 1] };
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = if i + 2 < n { points[i + 2] } else { points[n - 1] };
        let c1 = PointF::new(p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0);
        let c2 = PointF::new(p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0);
        segs.push((c1, c2, p2));
    }
    segs
}

/// Stage-3 Ink Commit: Ramer-Douglas-Peucker polyline simplification removing redundant
/// collinear points while preserving crisp curves (`epsilon = 0.75` px typical).
pub fn rdp_simplify(points: &[PointF], epsilon: f32) -> Vec<PointF> {
    if points.len() <= 2 || epsilon <= 0.0 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;

    let mut stack = vec![(0usize, points.len() - 1)];
    let eps2 = epsilon * epsilon;
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let a = points[start];
        let b = points[end];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len2 = dx * dx + dy * dy;

        let mut max_d2 = -1.0f32;
        let mut max_idx = start;
        for (i, p) in points.iter().enumerate().take(end).skip(start + 1) {
            let d2 = if len2 < 1e-8 {
                let ex = p.x - a.x;
                let ey = p.y - a.y;
                ex * ex + ey * ey
            } else {
                let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0);
                let px = a.x + t * dx;
                let py = a.y + t * dy;
                let ex = p.x - px;
                let ey = p.y - py;
                ex * ex + ey * ey
            };
            if d2 > max_d2 {
                max_d2 = d2;
                max_idx = i;
            }
        }
        if max_d2 > eps2 {
            keep[max_idx] = true;
            stack.push((start, max_idx));
            stack.push((max_idx, end));
        }
    }

    points
        .iter()
        .enumerate()
        .filter_map(|(i, &p)| keep[i].then_some(p))
        .collect()
}

/// Proportional CleanShot-X-style swept-chevron arrowhead metrics.
#[derive(Debug, Clone, Copy)]
pub struct ArrowHeadMetrics {
    pub head_len: f32,
    pub head_half_w: f32,
    pub notch_depth: f32,
    pub shaft_stop: f32,
}

#[inline]
pub fn arrow_head_metrics(stroke_width: f32) -> ArrowHeadMetrics {
    let w = stroke_width.max(1.0);
    let head_len = (w * 3.4 + 7.5).clamp(11.0, 56.0);
    ArrowHeadMetrics {
        head_len,
        head_half_w: head_len * 0.46,
        notch_depth: head_len * 0.22,
        shaft_stop: head_len * 0.74,
    }
}

/// Build an organic tapered arrow silhouette polygon (supports straight AND quadratic Bezier bend).
pub fn build_tapered_arrow_polygon(
    start: PointF,
    end: PointF,
    bend_control: Option<PointF>,
    stroke_width: f32,
) -> Vec<PointF> {
    let m = arrow_head_metrics(stroke_width);
    let samples = if bend_control.is_some() { 24usize } else { 8usize };
    let mut spine = Vec::with_capacity(samples + 1);
    for i in 0..=samples {
        let t = i as f32 / samples as f32;
        spine.push(eval_quad_or_line(start, end, bend_control, t));
    }

    let mut total_len = 0.0f32;
    let mut cum_len = Vec::with_capacity(spine.len());
    cum_len.push(0.0);
    for w in spine.windows(2) {
        total_len += w[0].distance_to(w[1]);
        cum_len.push(total_len);
    }
    if total_len < 1.0 {
        return Vec::new();
    }

    let head_len = m.head_len.min(total_len * 0.65);
    let head_half_w = m.head_half_w.min(head_len * 0.52);
    let neck_dist = (total_len - head_len * 0.78).max(total_len * 0.15);

    let (tx, ty) = unit_vec(
        end.x - bend_control.unwrap_or(start).x,
        end.y - bend_control.unwrap_or(start).y,
    );
    let (nx, ny) = (-ty, tx);

    let tail_hw = (stroke_width * 0.28).max(0.8);
    let neck_hw = (stroke_width * 0.92).max(2.0).min(head_half_w * 0.55);

    let mut left_side = Vec::new();
    let mut right_side = Vec::new();
    for (idx, &p) in spine.iter().enumerate() {
        let d = cum_len[idx];
        if d > neck_dist {
            break;
        }
        let frac = (d / neck_dist.max(1.0)).clamp(0.0, 1.0);
        let hw = tail_hw + (neck_hw - tail_hw) * frac;
        let prev = spine[idx.saturating_sub(1)];
        let next = spine[(idx + 1).min(spine.len() - 1)];
        let (dx, dy) = unit_vec(next.x - prev.x, next.y - prev.y);
        let (px, py) = (-dy, dx);
        left_side.push(PointF::new(p.x + px * hw, p.y + py * hw));
        right_side.push(PointF::new(p.x - px * hw, p.y - py * hw));
    }

    let base_cx = end.x - tx * head_len;
    let base_cy = end.y - ty * head_len;
    let neck_cx = end.x - tx * (head_len * 0.78);
    let neck_cy = end.y - ty * (head_len * 0.78);

    let mut poly = Vec::with_capacity(left_side.len() + right_side.len() + 5);
    poly.extend_from_slice(&left_side);
    poly.push(PointF::new(neck_cx + nx * neck_hw, neck_cy + ny * neck_hw));
    poly.push(PointF::new(
        base_cx + nx * head_half_w,
        base_cy + ny * head_half_w,
    ));
    poly.push(end);
    poly.push(PointF::new(
        base_cx - nx * head_half_w,
        base_cy - ny * head_half_w,
    ));
    poly.push(PointF::new(neck_cx - nx * neck_hw, neck_cy - ny * neck_hw));
    for &p in right_side.iter().rev() {
        poly.push(p);
    }
    poly
}

/// Generate a sinusoidal wavy polyline along `points` for `LineDashStyle::Wavy`.
pub fn build_wavy_points(points: &[PointF], stroke_width: f32) -> Vec<PointF> {
    if points.len() < 2 {
        return points.to_vec();
    }
    let amp = (stroke_width * 1.15).clamp(2.5, 14.0);
    let wave_len = (stroke_width * 4.5).clamp(12.0, 48.0);
    let mut out = Vec::new();
    let mut dist_acc = 0.0f32;
    for seg in points.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let len = a.distance_to(b);
        if len < 0.5 {
            continue;
        }
        let (ux, uy) = ((b.x - a.x) / len, (b.y - a.y) / len);
        let (nx, ny) = (-uy, ux);
        let steps = ((len / 3.0).ceil() as usize).clamp(2, 240);
        for s in 0..=steps {
            if !out.is_empty() && s == 0 {
                continue;
            }
            let local_d = (s as f32 / steps as f32) * len;
            let phase = ((dist_acc + local_d) / wave_len) * 2.0 * PI;
            let off = phase.sin() * amp;
            out.push(PointF::new(
                a.x + ux * local_d + nx * off,
                a.y + uy * local_d + ny * off,
            ));
        }
        dist_acc += len;
    }
    if out.is_empty() {
        points.to_vec()
    } else {
        out
    }
}

/// Compute the tight padded ROI (`PhysicalRect` in selection-local coords) for a `MosaicRegion`,
/// used by async SmartErase so Telea FMM inpainting NEVER scans the full 4K frame!
pub fn compute_smart_erase_roi(
    region: &MosaicRegion,
    sel_w: u32,
    sel_h: u32,
    pad: u32,
) -> Option<PhysicalRect> {
    if sel_w == 0 || sel_h == 0 {
        return None;
    }
    let bbox = match region {
        MosaicRegion::BrushStroke { points, width } => {
            if points.is_empty() {
                return None;
            }
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for p in points {
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
            let r = width * 0.5 + 2.0;
            RectF::new(min_x - r, min_y - r, (max_x - min_x) + r * 2.0, (max_y - min_y) + r * 2.0)
        }
        MosaicRegion::Rect {
            bounds,
            rotation_deg,
            ..
        } => {
            if rotation_deg.abs() < 0.01 {
                *bounds
            } else {
                let c = bounds.center();
                let rad = rotation_deg.to_radians();
                let (s, cs) = rad.sin_cos();
                let hw = bounds.width * 0.5;
                let hh = bounds.height * 0.5;
                let ex = (hw * cs).abs() + (hh * s).abs();
                let ey = (hw * s).abs() + (hh * cs).abs();
                RectF::new(c.x - ex, c.y - ey, ex * 2.0, ey * 2.0)
            }
        }
    };
    let p = pad as i32;
    let x0 = (bbox.x.floor() as i32 - p).max(0);
    let y0 = (bbox.y.floor() as i32 - p).max(0);
    let x1 = (bbox.right().ceil() as i32 + p).min(sel_w as i32);
    let y1 = (bbox.bottom().ceil() as i32 + p).min(sel_h as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(PhysicalRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32))
}

#[inline]
fn eval_quad_or_line(start: PointF, end: PointF, ctrl: Option<PointF>, t: f32) -> PointF {
    match ctrl {
        None => PointF::new(start.x + (end.x - start.x) * t, start.y + (end.y - start.y) * t),
        Some(c) => {
            let u = 1.0 - t;
            PointF::new(
                u * u * start.x + 2.0 * u * t * c.x + t * t * end.x,
                u * u * start.y + 2.0 * u * t * c.y + t * t * end.y,
            )
        }
    }
}

#[inline]
fn unit_vec(dx: f32, dy: f32) -> (f32, f32) {
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-5 {
        (1.0, 0.0)
    } else {
        (dx / len, dy / len)
    }
}

/// Transient cursor-adjacent Liquid Glass HUD pill state shown during mouse-wheel / `[`/`]` adjustments.
#[derive(Debug, Clone)]
pub struct WheelHudState {
    pub label: &'static str,
    pub value_text: String,
    pub progress: f32,
    pub accent_color: RgbaColor,
    pub is_opacity_mode: bool,
    pub show_progress: bool,
    pub updated_at: Instant,
}

impl WheelHudState {
    pub const FADE_IN_MS: f32 = 80.0;
    pub const HOLD_MS: f32 = 900.0;
    pub const FADE_OUT_MS: f32 = 220.0;
    pub const TOTAL_MS: f32 = Self::FADE_IN_MS + Self::HOLD_MS + Self::FADE_OUT_MS;

    pub fn new(
        label: &'static str,
        value_text: String,
        progress: f32,
        accent_color: RgbaColor,
        is_opacity_mode: bool,
    ) -> Self {
        Self {
            label,
            value_text,
            progress: progress.clamp(0.0, 1.0),
            accent_color,
            is_opacity_mode,
            show_progress: true,
            updated_at: Instant::now(),
        }
    }

    /// Compact Liquid Glass cursor mode-switch toast (e.g., `"马赛克 · 拖动方框"` / `"马赛克 · 涂抹画笔"`).
    pub fn new_toast(
        label: &'static str,
        value_text: impl Into<String>,
        accent_color: RgbaColor,
    ) -> Self {
        Self {
            label,
            value_text: value_text.into(),
            progress: 1.0,
            accent_color,
            is_opacity_mode: false,
            show_progress: false,
            updated_at: Instant::now(),
        }
    }

    /// Returns `(opacity, y_offset_dip)` at `now`, or `None` once fully faded out (`> 1200 ms`).
    pub fn sample(&self, now: Instant) -> Option<(f32, f32)> {
        let elapsed_ms = now.saturating_duration_since(self.updated_at).as_secs_f32() * 1000.0;
        if elapsed_ms >= Self::TOTAL_MS {
            return None;
        }
        if elapsed_ms < Self::FADE_IN_MS {
            let t = (elapsed_ms / Self::FADE_IN_MS).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t) * (1.0 - t);
            Some((ease, (1.0 - ease) * 4.0))
        } else if elapsed_ms < Self::FADE_IN_MS + Self::HOLD_MS {
            Some((1.0, 0.0))
        } else {
            let t = ((elapsed_ms - Self::FADE_IN_MS - Self::HOLD_MS) / Self::FADE_OUT_MS)
                .clamp(0.0, 1.0);
            let ease = 1.0 - t * t;
            Some((ease, 0.0))
        }
    }

    /// True if the HUD is currently visible (not expired).
    pub fn is_active_at(&self, now: Instant) -> bool {
        self.sample(now).is_some()
    }
}

/// Inline text editing state rendered directly by DirectWrite `IDWriteTextLayout`.
#[derive(Debug, Clone)]
pub struct InlineTextEditRenderInfo<'a> {
    pub editing_id: u64,
    pub cursor_utf16: usize,
    pub anchor_utf16: Option<usize>,
    pub caret_visible: bool,
    pub ime_comp_str: &'a str,
    pub ime_comp_cursor: usize,
}

// ============================================================================
// Zero-Alloc Per-Monitor GPU Cache (`MonitorRenderCache`)
// ============================================================================

/// Zero-copy borrowed preview for an in-progress live annotation drag.
///
/// Eliminates ALL `Vec<PointF>` and `AnnotationKind` heap cloning on high-frequency `WM_MOUSEMOVE`
/// events AND connects freehand strokes straight to the exact `live_tip` cursor pixel (zero EMA lag!).
pub enum LivePreviewRef<'a> {
    Pencil {
        points: &'a [PointF],
        live_tip: PointF,
        smoothed: bool,
        dash: LineDashStyle,
        stroke_width: f32,
        color: RgbaColor,
        opacity: f32,
    },
    Polyline {
        points: &'a [PointF],
        live_tip: PointF,
        smooth_curve: bool,
        filled_polygon: bool,
        dash: LineDashStyle,
        join: LineJoinStyle,
        cap: LineCapStyle,
        start_marker: EndpointMarker,
        end_marker: EndpointMarker,
        stroke_width: f32,
        color: RgbaColor,
        opacity: f32,
    },
    MosaicBrush {
        points: &'a [PointF],
        live_tip: PointF,
        width: f32,
        effect: MosaicEffect,
        strength: u8,
    },
    EraserBrush {
        points: &'a [PointF],
        live_tip: PointF,
        width: f32,
    },
    /// Lightweight fixed-size annotations (Geometry, Arrow, Highlighter, SerialNumber,
    /// MosaicRect, AutoMosaic, EraserRect, Spotlight, MagnifierCallout).
    Owned(AnnotationKind),
}

pub enum CachedGpuAnnotation {
    Path {
        hash: u64,
        geo: ID2D1PathGeometry,
    },
    BlurRoi {
        hash: u64,
        src_rect: D2D_RECT_F,
        bmp: ID2D1Bitmap1,
    },
    MultiplyRoi {
        hash: u64,
        src_rect: D2D_RECT_F,
        bmp: ID2D1Bitmap1,
    },
    Text {
        hash: u64,
        layout: IDWriteTextLayout,
        metrics: DWRITE_TEXT_METRICS,
    },
    Serial {
        hash: u64,
        label: IDWriteTextLayout,
        label_metrics: DWRITE_TEXT_METRICS,
        note: Option<(IDWriteTextLayout, DWRITE_TEXT_METRICS)>,
    },
}

/// Pre-allocated per-monitor Direct2D 1.1 / DirectWrite resource cache.
///
/// Reuses ONE mutable `scratch_brush` via `SetColor()` (~5 ns, 0 COM allocations!) and caches
/// all text formats, stroke styles, compiled vector geometries, tiny pixelate tiles, dirty-ROI
/// blur bitmaps, watermark wrap brushes, and async SmartErase tiles.
pub struct MonitorRenderCache {
    pub scratch_brush: ID2D1SolidColorBrush,
    pub white_brush: ID2D1SolidColorBrush,
    pub black_brush: ID2D1SolidColorBrush,
    pub text_formats: HashMap<(u64, u16, u16, bool, u8, u8), IDWriteTextFormat>,
    pub stroke_styles: HashMap<(u8, u8, u8, u16), ID2D1StrokeStyle1>,
    pub annot_cache: HashMap<AnnotationId, CachedGpuAnnotation>,
    pub widened_masks: HashMap<(AnnotationId, u64), ID2D1PathGeometry>,
    pub pixelate_tiles: HashMap<(u8, PhysicalRect, bool), ID2D1Bitmap1>,
    pub inpaint_patches: HashMap<AnnotationId, (D2D_RECT_F, ID2D1Bitmap1)>,
    pub spotlight_cache: Option<(u64, ID2D1PathGeometry, ID2D1PathGeometry)>,
    pub watermark_cache: Option<(u64, ID2D1Bitmap1, ID2D1BitmapBrush1)>,
    pub history_override_bmp: Option<(u64, ID2D1Bitmap1)>,
    pub crop_fx: Option<ID2D1Effect>,
    pub blur_fx: Option<ID2D1Effect>,
    pub blend_fx: Option<ID2D1Effect>,
    /// Reusable per-monitor scratch GPU bitmaps eliminating per-mouse-move `CreateBitmap`
    /// allocations during live GaussianBlur / Multiply Highlighter drags!
    pub preview_blur_scratch: Option<(u32, u32, ID2D1Bitmap1)>,
    pub preview_multiply_fg_scratch: Option<(u32, u32, ID2D1Bitmap1)>,
    pub preview_multiply_base_scratch: Option<(u32, u32, ID2D1Bitmap1)>,
    pub preview_multiply_out_scratch: Option<(u32, u32, ID2D1Bitmap1)>,
    /// Cached `(hash, dst_local_rect, src_subrect_in_scratch)` for the active live preview.
    pub preview_blur_roi: Option<(u64, D2D_RECT_F, D2D_RECT_F)>,
    pub preview_multiply_roi: Option<(u64, D2D_RECT_F, D2D_RECT_F)>,
    /// Telemetry counter tracking how many times scratch GPU bitmaps were allocated (for tests).
    pub scratch_alloc_count: u32,
    /// Cached DirectWrite layout for the actively edited text annotation (avoids rebuild on caret blink).
    pub editing_text_cache: Option<(AnnotationId, u64, IDWriteTextLayout, DWRITE_TEXT_METRICS, usize)>,
    /// Cached canonical `0..16` unit-space `ID2D1PathGeometry` for complex vector toolbar icons.
    pub toolbar_icon_paths: HashMap<u8, ID2D1PathGeometry>,
    /// Frozen source and its reusable brush for the rounded magnifier viewport.
    pub loupe_brush: Option<(ID2D1Bitmap1, ID2D1BitmapBrush1)>,
    /// Local fallback clip keyed by viewport side and corner radius, independent of cursor position.
    pub loupe_clip: Option<(f32, f32, ID2D1Geometry)>,
    pub utf16_scratch: Vec<u16>,
}

impl MonitorRenderCache {
    pub fn new(d2d: &ID2D1DeviceContext) -> windows::core::Result<Self> {
        unsafe {
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let scratch_brush =
                d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None)?;
            let white_brush =
                d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None)?;
            let black_brush =
                d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::BLACK, 1.0), None)?;
            Ok(Self {
                scratch_brush,
                white_brush,
                black_brush,
                text_formats: HashMap::with_capacity(24),
                stroke_styles: HashMap::with_capacity(16),
                annot_cache: HashMap::with_capacity(32),
                widened_masks: HashMap::with_capacity(16),
                pixelate_tiles: HashMap::with_capacity(4),
                inpaint_patches: HashMap::new(),
                spotlight_cache: None,
                watermark_cache: None,
                history_override_bmp: None,
                crop_fx: None,
                blur_fx: None,
                blend_fx: None,
                preview_blur_scratch: None,
                preview_multiply_fg_scratch: None,
                preview_multiply_base_scratch: None,
                preview_multiply_out_scratch: None,
                preview_blur_roi: None,
                preview_multiply_roi: None,
                scratch_alloc_count: 0,
                editing_text_cache: None,
                toolbar_icon_paths: HashMap::with_capacity(16),
                loupe_brush: None,
                loupe_clip: None,
                utf16_scratch: Vec::with_capacity(256),
            })
        }
    }

    /// Ensure a reusable GPU target scratch bitmap has at least `(need_w, need_h)` pixels,
    /// growing in 128px buckets so live drags perform **ZERO per-move GPU allocations**!
    fn ensure_scratch_target_bitmap(
        slot: &mut Option<(u32, u32, ID2D1Bitmap1)>,
        alloc_counter: &mut u32,
        d2d: &ID2D1DeviceContext,
        need_w: u32,
        need_h: u32,
    ) -> windows::core::Result<ID2D1Bitmap1> {
        let req_w = need_w.max(1);
        let req_h = need_h.max(1);
        if let Some((cap_w, cap_h, ref bmp)) = *slot {
            if cap_w >= req_w && cap_h >= req_h {
                return Ok(bmp.clone());
            }
        }
        let (old_w, old_h) = slot.as_ref().map(|(w, h, _)| (*w, *h)).unwrap_or((0, 0));
        let alloc_w = ((req_w.max(256) + 127) & !127).max(old_w);
        let alloc_h = ((req_h.max(256) + 127) & !127).max(old_h);
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: ManuallyDrop::new(None),
        };
        let bmp = unsafe {
            d2d.CreateBitmap(
                D2D_SIZE_U {
                    width: alloc_w,
                    height: alloc_h,
                },
                None,
                0,
                &props,
            )?
        };
        *alloc_counter = alloc_counter.saturating_add(1);
        *slot = Some((alloc_w, alloc_h, bmp.clone()));
        Ok(bmp)
    }

    /// Mutate the cached scratch brush in ~5 ns (zero COM allocation!).
    #[inline]
    pub fn brush(&self, color: RgbaColor, alpha_mult: f32) -> &ID2D1SolidColorBrush {
        unsafe {
            self.scratch_brush.SetColor(&d2d_color(color, alpha_mult));
        }
        &self.scratch_brush
    }

    /// Clear dynamic per-frame / per-bitmap caches (e.g. on `F5` live screen refresh).
    pub fn clear_bitmap_dependent_caches(&mut self) {
        self.pixelate_tiles.clear();
        self.inpaint_patches.clear();
        self.history_override_bmp = None;
        self.loupe_brush = None;
        self.preview_blur_roi = None;
        self.preview_multiply_roi = None;
        self.annot_cache.retain(|_, v| {
            !matches!(
                v,
                CachedGpuAnnotation::BlurRoi { .. } | CachedGpuAnnotation::MultiplyRoi { .. }
            )
        });
    }

    pub(crate) fn loupe_bitmap_brush(
        &mut self,
        d2d: &ID2D1DeviceContext,
        bitmap: &ID2D1Bitmap1,
    ) -> Option<&ID2D1BitmapBrush1> {
        if self.loupe_brush.as_ref().is_none_or(|(src, _)| src != bitmap) {
            // Only the opaque monitor capture can replace the dark backdrop in one fill.
            if unsafe { bitmap.GetPixelFormat().alphaMode } != D2D1_ALPHA_MODE_IGNORE {
                return None;
            }
            let brush = unsafe { d2d.CreateBitmapBrush(bitmap, None, None).ok()? };
            self.loupe_brush = Some((bitmap.clone(), brush));
        }
        self.loupe_brush.as_ref().map(|(_, brush)| brush)
    }

    pub(crate) fn loupe_clip_geometry(
        &mut self,
        factory: &ID2D1Factory1,
        side: f32,
        radius: f32,
    ) -> Option<&ID2D1Geometry> {
        if self.loupe_clip.as_ref().is_none_or(|&(w, r, _)| (w, r) != (side, radius)) {
            let local = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: side,
                    bottom: side,
                },
                radiusX: radius,
                radiusY: radius,
            };
            let clip = unsafe { factory.CreateRoundedRectangleGeometry(&local).ok()? };
            self.loupe_clip = Some((side, radius, clip.into()));
        }
        self.loupe_clip.as_ref().map(|(_, _, clip)| clip)
    }

    /// Fetch or lazily cache a DirectWrite `IDWriteTextFormat`.
    #[allow(clippy::too_many_arguments)]
    pub fn get_text_format(
        &mut self,
        dwrite: &IDWriteFactory,
        font_family: &str,
        size_px: f32,
        weight: DWRITE_FONT_WEIGHT,
        italic: bool,
        h_align: DWRITE_TEXT_ALIGNMENT,
        v_align: DWRITE_PARAGRAPH_ALIGNMENT,
    ) -> Option<IDWriteTextFormat> {
        let sz = size_px.clamp(6.0, 240.0);
        let key = (
            hash_str(font_family),
            (sz * 10.0).round() as u16,
            weight.0 as u16,
            italic,
            h_align.0 as u8,
            v_align.0 as u8,
        );
        if let Some(fmt) = self.text_formats.get(&key) {
            return Some(fmt.clone());
        }
        let mut family_w: Vec<u16> = font_family.encode_utf16().collect();
        family_w.push(0);
        let locale_w: [u16; 6] = [b'z' as u16, b'h' as u16, b'-' as u16, b'C' as u16, b'N' as u16, 0];
        let style = if italic {
            DWRITE_FONT_STYLE_ITALIC
        } else {
            DWRITE_FONT_STYLE_NORMAL
        };
        let fmt = unsafe {
            dwrite
                .CreateTextFormat(
                    PCWSTR(family_w.as_ptr()),
                    None,
                    weight,
                    style,
                    DWRITE_FONT_STRETCH_NORMAL,
                    sz,
                    PCWSTR(locale_w.as_ptr()),
                )
                .ok()?
        };
        unsafe {
            let _ = fmt.SetTextAlignment(h_align);
            let _ = fmt.SetParagraphAlignment(v_align);
        }
        if self.text_formats.len() > 96 {
            self.text_formats.clear();
        }
        self.text_formats.insert(key, fmt.clone());
        Some(fmt)
    }

    /// Fetch or lazily cache an `ID2D1StrokeStyle1` for dash/cap/join combinations.
    pub fn get_stroke_style(
        &mut self,
        factory: &ID2D1Factory1,
        dash: LineDashStyle,
        cap: LineCapStyle,
        join: LineJoinStyle,
    ) -> Option<ID2D1StrokeStyle1> {
        let d_code = match dash {
            LineDashStyle::Solid | LineDashStyle::Wavy => 0u8,
            LineDashStyle::Dash => 1,
            LineDashStyle::Dot => 2,
            LineDashStyle::DashDot => 3,
            LineDashStyle::DashDotDot => 4,
        };
        let c_code = match cap {
            LineCapStyle::Round => 0u8,
            LineCapStyle::Square => 1,
        };
        let j_code = match join {
            LineJoinStyle::Round => 0u8,
            LineJoinStyle::Miter => 1,
        };
        let key = (d_code, c_code, j_code, 0u16);
        if let Some(st) = self.stroke_styles.get(&key) {
            return Some(st.clone());
        }
        let d2d_cap = match cap {
            LineCapStyle::Round => D2D1_CAP_STYLE_ROUND,
            LineCapStyle::Square => D2D1_CAP_STYLE_SQUARE,
        };
        let d2d_join = match join {
            LineJoinStyle::Round => D2D1_LINE_JOIN_ROUND,
            LineJoinStyle::Miter => D2D1_LINE_JOIN_MITER,
        };
        let custom_dashes: Option<&[f32]> = match dash {
            LineDashStyle::Solid | LineDashStyle::Wavy => None,
            LineDashStyle::Dash => Some(&[3.2, 2.2]),
            LineDashStyle::Dot => Some(&[0.5, 1.8]),
            LineDashStyle::DashDot => Some(&[3.2, 1.6, 0.5, 1.6]),
            LineDashStyle::DashDotDot => Some(&[3.2, 1.5, 0.5, 1.4, 0.5, 1.5]),
        };
        let props = D2D1_STROKE_STYLE_PROPERTIES1 {
            startCap: d2d_cap,
            endCap: d2d_cap,
            dashCap: d2d_cap,
            lineJoin: d2d_join,
            miterLimit: 4.0,
            dashStyle: if custom_dashes.is_some() {
                D2D1_DASH_STYLE_CUSTOM
            } else {
                D2D1_DASH_STYLE_SOLID
            },
            dashOffset: 0.0,
            transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
        };
        let st = unsafe { factory.CreateStrokeStyle(&props, custom_dashes).ok()? };
        self.stroke_styles.insert(key, st.clone());
        Some(st)
    }

    /// Fetch or lazily cache a custom dash style (e.g. `[4.0, 3.0]` for UI guides/eraser ring).
    pub fn get_ui_dash_style(
        &mut self,
        factory: &ID2D1Factory1,
        dash_on: f32,
        dash_off: f32,
    ) -> Option<ID2D1StrokeStyle1> {
        let code = (((dash_on * 10.0) as u16) << 8) | ((dash_off * 10.0) as u16 & 0xFF);
        let key = (99u8, 0u8, 0u8, code);
        if let Some(st) = self.stroke_styles.get(&key) {
            return Some(st.clone());
        }
        let dashes = [dash_on, dash_off];
        let props = D2D1_STROKE_STYLE_PROPERTIES1 {
            startCap: D2D1_CAP_STYLE_FLAT,
            endCap: D2D1_CAP_STYLE_FLAT,
            dashCap: D2D1_CAP_STYLE_FLAT,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 2.0,
            dashStyle: D2D1_DASH_STYLE_CUSTOM,
            dashOffset: 0.0,
            transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
        };
        let st = unsafe { factory.CreateStrokeStyle(&props, Some(&dashes)).ok()? };
        self.stroke_styles.insert(key, st.clone());
        Some(st)
    }

    /// Draw text into `rect` reusing `utf16_scratch` and `scratch_brush` (zero heap alloc!).
    pub fn draw_text_cached(
        &mut self,
        d2d: &ID2D1DeviceContext,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: &D2D_RECT_F,
        color: RgbaColor,
        alpha_mult: f32,
    ) {
        self.utf16_scratch.clear();
        self.utf16_scratch.extend(text.encode_utf16());
        unsafe {
            self.scratch_brush.SetColor(&d2d_color(color, alpha_mult));
            d2d.DrawText(
                &self.utf16_scratch,
                fmt,
                rect,
                &self.scratch_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    fn ensure_blur_effects(&mut self, d2d: &ID2D1DeviceContext) -> bool {
        if self.crop_fx.is_none() {
            self.crop_fx = unsafe { d2d.CreateEffect(&CLSID_D2D1Crop).ok() };
        }
        if self.blur_fx.is_none() {
            self.blur_fx = unsafe { d2d.CreateEffect(&CLSID_D2D1GaussianBlur).ok() };
        }
        self.crop_fx.is_some() && self.blur_fx.is_some()
    }

    fn ensure_blend_effects(&mut self, d2d: &ID2D1DeviceContext) -> bool {
        if self.crop_fx.is_none() {
            self.crop_fx = unsafe { d2d.CreateEffect(&CLSID_D2D1Crop).ok() };
        }
        if self.blend_fx.is_none() {
            self.blend_fx = unsafe { d2d.CreateEffect(&CLSID_D2D1Blend).ok() };
        }
        self.crop_fx.is_some() && self.blend_fx.is_some()
    }
}

// ============================================================================
// Pre-BeginDraw GPU Offscreen Cache Preparation (Mosaic, Blur ROI, Multiply, Watermark)
// ============================================================================

/// Prepare offscreen GPU bitmaps (`pixelate_tiles`, dirty-ROI `BlurRoi` / `MultiplyRoi`,
/// `watermark_cache`, `history_override_bmp`) **strictly BEFORE `d2d.BeginDraw()`** so
/// `SetTarget` never violates Direct2D 1.1 state rules. Always restores `target_bitmap` before returning.
#[allow(clippy::too_many_arguments)]
pub fn prepare_scene_gpu_caches(
    d2d: &ID2D1DeviceContext,
    target_bitmap: &ID2D1Bitmap1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    frozen_bitmap: &ID2D1Bitmap1,
    monitor: &MonitorInfo,
    sel: PhysicalRect,
    scene: &AnnotationScene,
    preview_item: Option<&LivePreviewRef<'_>>,
    history_override: Option<(u64, &RgbaFrame)>,
) {
    if sel.is_empty() || !sel.intersects(monitor.bounds) {
        return;
    }

    // 1. Optional recalled screenshot history base bitmap (uploaded ONCE per hash!)
    if let Some((hist_hash, hist_frame)) = history_override {
        let need_upload = cache
            .history_override_bmp
            .as_ref()
            .is_none_or(|(h, _)| *h != hist_hash);
        if need_upload {
            if let Some(bmp) = upload_rgba_to_d2d_bitmap(d2d, hist_frame) {
                cache.history_override_bmp = Some((hist_hash, bmp));
            }
        }
    } else {
        cache.history_override_bmp = None;
    }

    if scene.annotations_hidden {
        return;
    }

    let mon_origin = monitor.bounds.origin();
    let mon_w = monitor.bounds.width as f32;
    let mon_h = monitor.bounds.height as f32;
    let sel_on_mon = to_local_rect(sel, mon_origin);

    // Choose source bitmap (history override if active, else frozen desktop bitmap)
    let source_is_history = cache.history_override_bmp.is_some();
    let src_bmp: ID2D1Bitmap1 = cache
        .history_override_bmp
        .as_ref()
        .map(|(_, b)| b.clone())
        .unwrap_or_else(|| frozen_bitmap.clone());
    let src_bounds = if source_is_history {
        D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: sel.width as f32,
            bottom: sel.height as f32,
        }
    } else {
        sel_on_mon
    };
    let src_offset_x = if source_is_history {
        0.0
    } else {
        (sel.x - mon_origin.x) as f32
    };
    let src_offset_y = if source_is_history {
        0.0
    } else {
        (sel.y - mon_origin.y) as f32
    };
    let src_max_w = if source_is_history {
        sel.width as f32
    } else {
        mon_w
    };
    let src_max_h = if source_is_history {
        sel.height as f32
    } else {
        mon_h
    };

    // Prune stale pixelate tiles when selection moves/resizes or history source toggles
    cache
        .pixelate_tiles
        .retain(|&(_, r, h), _| r == sel && h == source_is_history);

    let mut target_switched = false;

    // 2. Committed scene items (ZERO cloning!)
    for item in scene.items.iter().filter(|it| it.visible) {
        match &item.kind {
            AnnotationKind::Mosaic(m) => {
                match m.effect {
                    MosaicEffect::Pixelate => {
                        let key = (m.strength, sel, source_is_history);
                        if !cache.pixelate_tiles.contains_key(&key) {
                            if let Ok(tile) = unsafe {
                                build_pixelate_tile_gpu(d2d, &src_bmp, src_bounds, m.strength)
                            } {
                                target_switched = true;
                                cache.pixelate_tiles.insert(key, tile);
                            }
                        }
                    }
                    MosaicEffect::GaussianBlur => {
                        let hash = hash_mosaic_blur(m, sel, source_is_history);
                        let cached_ok = matches!(
                            cache.annot_cache.get(&item.id),
                            Some(CachedGpuAnnotation::BlurRoi { hash: h, .. }) if *h == hash
                        );
                        if !cached_ok {
                            if let Some(roi_local) = mosaic_region_bbox(&m.region) {
                                let roi_src = D2D_RECT_F {
                                    left: (roi_local.x + src_offset_x).clamp(0.0, src_max_w),
                                    top: (roi_local.y + src_offset_y).clamp(0.0, src_max_h),
                                    right: (roi_local.right() + src_offset_x).clamp(0.0, src_max_w),
                                    bottom: (roi_local.bottom() + src_offset_y)
                                        .clamp(0.0, src_max_h),
                                };
                                if roi_src.right - roi_src.left >= 1.0
                                    && roi_src.bottom - roi_src.top >= 1.0
                                    && cache.ensure_blur_effects(d2d)
                                {
                                    let crop_fx = cache.crop_fx.as_ref().unwrap().clone();
                                    let blur_fx = cache.blur_fx.as_ref().unwrap().clone();
                                    if let Ok((src_r, bmp)) = unsafe {
                                        build_gaussian_blur_roi_gpu(
                                            d2d, &crop_fx, &blur_fx, &src_bmp, roi_src, src_max_w,
                                            src_max_h, m.strength,
                                        )
                                    } {
                                        target_switched = true;
                                        let local_dst = D2D_RECT_F {
                                            left: src_r.left - src_offset_x,
                                            top: src_r.top - src_offset_y,
                                            right: src_r.right - src_offset_x,
                                            bottom: src_r.bottom - src_offset_y,
                                        };
                                        cache.annot_cache.insert(
                                            item.id,
                                            CachedGpuAnnotation::BlurRoi {
                                                hash,
                                                src_rect: local_dst,
                                                bmp,
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    }
                    MosaicEffect::SolidFill { .. } | MosaicEffect::SmartErase => {}
                }
            }
            AnnotationKind::AutoMosaic(am) => {
                let any_masked = am.detections.iter().any(|d| d.masked);
                if !any_masked {
                    continue;
                }
                match am.effect {
                    MosaicEffect::Pixelate => {
                        let key = (am.strength, sel, source_is_history);
                        if !cache.pixelate_tiles.contains_key(&key) {
                            if let Ok(tile) = unsafe {
                                build_pixelate_tile_gpu(d2d, &src_bmp, src_bounds, am.strength)
                            } {
                                target_switched = true;
                                cache.pixelate_tiles.insert(key, tile);
                            }
                        }
                    }
                    MosaicEffect::GaussianBlur => {
                        let hash = hash_auto_mosaic_blur(am, sel, source_is_history);
                        let cached_ok = matches!(
                            cache.annot_cache.get(&item.id),
                            Some(CachedGpuAnnotation::BlurRoi { hash: h, .. }) if *h == hash
                        );
                        if !cached_ok {
                            let union = am
                                .detections
                                .iter()
                                .filter(|d| d.masked)
                                .fold(RectF::default(), |acc, d| acc.union(d.bounds));
                            if union.width >= 1.0
                                && union.height >= 1.0
                                && cache.ensure_blur_effects(d2d)
                            {
                                let roi_src = D2D_RECT_F {
                                    left: (union.x + src_offset_x).clamp(0.0, src_max_w),
                                    top: (union.y + src_offset_y).clamp(0.0, src_max_h),
                                    right: (union.right() + src_offset_x).clamp(0.0, src_max_w),
                                    bottom: (union.bottom() + src_offset_y).clamp(0.0, src_max_h),
                                };
                                let crop_fx = cache.crop_fx.as_ref().unwrap().clone();
                                let blur_fx = cache.blur_fx.as_ref().unwrap().clone();
                                if let Ok((src_r, bmp)) = unsafe {
                                    build_gaussian_blur_roi_gpu(
                                        d2d, &crop_fx, &blur_fx, &src_bmp, roi_src, src_max_w,
                                        src_max_h, am.strength,
                                    )
                                } {
                                    target_switched = true;
                                    let local_dst = D2D_RECT_F {
                                        left: src_r.left - src_offset_x,
                                        top: src_r.top - src_offset_y,
                                        right: src_r.right - src_offset_x,
                                        bottom: src_r.bottom - src_offset_y,
                                    };
                                    cache.annot_cache.insert(
                                        item.id,
                                        CachedGpuAnnotation::BlurRoi {
                                            hash,
                                            src_rect: local_dst,
                                            bmp,
                                        },
                                    );
                                }
                            }
                        }
                    }
                    MosaicEffect::SolidFill { .. } | MosaicEffect::SmartErase => {}
                }
            }
            AnnotationKind::Highlighter(hl) if hl.blend == HighlighterBlend::Multiply => {
                let hash = hash_highlighter(hl, sel, source_is_history);
                let cached_ok = matches!(
                    cache.annot_cache.get(&item.id),
                    Some(CachedGpuAnnotation::MultiplyRoi { hash: h, .. }) if *h == hash
                );
                if !cached_ok && cache.ensure_blend_effects(d2d) {
                    let bbox = highlighter_bbox(hl);
                    let roi_src = D2D_RECT_F {
                        left: (bbox.x + src_offset_x).clamp(0.0, src_max_w),
                        top: (bbox.y + src_offset_y).clamp(0.0, src_max_h),
                        right: (bbox.right() + src_offset_x).clamp(0.0, src_max_w),
                        bottom: (bbox.bottom() + src_offset_y).clamp(0.0, src_max_h),
                    };
                    if roi_src.right - roi_src.left >= 1.0 && roi_src.bottom - roi_src.top >= 1.0 {
                        let crop_fx = cache.crop_fx.as_ref().unwrap().clone();
                        let blend_fx = cache.blend_fx.as_ref().unwrap().clone();
                        if let Ok((src_r, bmp)) = unsafe {
                            build_multiply_highlighter_roi_gpu(
                                d2d,
                                &crop_fx,
                                &blend_fx,
                                &src_bmp,
                                hl,
                                roi_src,
                                src_offset_x,
                                src_offset_y,
                                cache,
                            )
                        } {
                            target_switched = true;
                            let local_dst = D2D_RECT_F {
                                left: src_r.left - src_offset_x,
                                top: src_r.top - src_offset_y,
                                right: src_r.right - src_offset_x,
                                bottom: src_r.bottom - src_offset_y,
                            };
                            cache.annot_cache.insert(
                                item.id,
                                CachedGpuAnnotation::MultiplyRoi {
                                    hash,
                                    src_rect: local_dst,
                                    bmp,
                                },
                            );
                        }
                    }
                }
            }
            AnnotationKind::Watermark(wm) => {
                let hash = hash_watermark(wm);
                let cached_ok = cache
                    .watermark_cache
                    .as_ref()
                    .is_some_and(|(h, _, _)| *h == hash);
                if !cached_ok {
                    if let Ok((bmp, brush)) =
                        unsafe { build_watermark_stamp_gpu(d2d, dwrite, cache, wm) }
                    {
                        target_switched = true;
                        cache.watermark_cache = Some((hash, bmp, brush));
                    }
                }
            }
            _ => {}
        }
    }

    // 3. Live Preview offscreen prep using REUSABLE per-monitor scratch GPU bitmaps (0 alloc/move!)
    if let Some(prev) = preview_item {
        match prev {
            LivePreviewRef::MosaicBrush {
                points,
                live_tip,
                width,
                effect,
                strength,
            } => match effect {
                MosaicEffect::Pixelate => {
                    let key = (*strength, sel, source_is_history);
                    if !cache.pixelate_tiles.contains_key(&key) {
                        if let Ok(tile) = unsafe {
                            build_pixelate_tile_gpu(d2d, &src_bmp, src_bounds, *strength)
                        } {
                            target_switched = true;
                            cache.pixelate_tiles.insert(key, tile);
                        }
                    }
                }
                MosaicEffect::GaussianBlur => {
                    let bbox = points_bounds_with_tip(points, Some(*live_tip), *width + 4.0);
                    let hash = hash_preview_blur_brush(points, *live_tip, *width, *strength, sel, source_is_history);
                    let cached_ok = cache
                        .preview_blur_roi
                        .as_ref()
                        .is_some_and(|(h, _, _)| *h == hash);
                    if !cached_ok && bbox.width >= 1.0 && bbox.height >= 1.0 && cache.ensure_blur_effects(d2d) {
                        let roi_src = D2D_RECT_F {
                            left: (bbox.x + src_offset_x).clamp(0.0, src_max_w),
                            top: (bbox.y + src_offset_y).clamp(0.0, src_max_h),
                            right: (bbox.right() + src_offset_x).clamp(0.0, src_max_w),
                            bottom: (bbox.bottom() + src_offset_y).clamp(0.0, src_max_h),
                        };
                        if roi_src.right - roi_src.left >= 1.0 && roi_src.bottom - roi_src.top >= 1.0 {
                            let crop_fx = cache.crop_fx.as_ref().unwrap().clone();
                            let blur_fx = cache.blur_fx.as_ref().unwrap().clone();
                            if let Ok((src_r, sub_r)) = unsafe {
                                render_gaussian_blur_roi_into_scratch(
                                    d2d, &crop_fx, &blur_fx, &src_bmp, roi_src, src_max_w,
                                    src_max_h, *strength, cache,
                                )
                            } {
                                target_switched = true;
                                let local_dst = D2D_RECT_F {
                                    left: src_r.left - src_offset_x,
                                    top: src_r.top - src_offset_y,
                                    right: src_r.right - src_offset_x,
                                    bottom: src_r.bottom - src_offset_y,
                                };
                                cache.preview_blur_roi = Some((hash, local_dst, sub_r));
                            }
                        }
                    }
                }
                MosaicEffect::SolidFill { .. } | MosaicEffect::SmartErase => {}
            },
            LivePreviewRef::Owned(AnnotationKind::Mosaic(m)) => match m.effect {
                MosaicEffect::Pixelate => {
                    let key = (m.strength, sel, source_is_history);
                    if !cache.pixelate_tiles.contains_key(&key) {
                        if let Ok(tile) = unsafe {
                            build_pixelate_tile_gpu(d2d, &src_bmp, src_bounds, m.strength)
                        } {
                            target_switched = true;
                            cache.pixelate_tiles.insert(key, tile);
                        }
                    }
                }
                MosaicEffect::GaussianBlur => {
                    let hash = hash_mosaic_blur(m, sel, source_is_history);
                    let cached_ok = cache
                        .preview_blur_roi
                        .as_ref()
                        .is_some_and(|(h, _, _)| *h == hash);
                    if !cached_ok {
                        if let Some(roi_local) = mosaic_region_bbox(&m.region) {
                            let roi_src = D2D_RECT_F {
                                left: (roi_local.x + src_offset_x).clamp(0.0, src_max_w),
                                top: (roi_local.y + src_offset_y).clamp(0.0, src_max_h),
                                right: (roi_local.right() + src_offset_x).clamp(0.0, src_max_w),
                                bottom: (roi_local.bottom() + src_offset_y).clamp(0.0, src_max_h),
                            };
                            if roi_src.right - roi_src.left >= 1.0
                                && roi_src.bottom - roi_src.top >= 1.0
                                && cache.ensure_blur_effects(d2d)
                            {
                                let crop_fx = cache.crop_fx.as_ref().unwrap().clone();
                                let blur_fx = cache.blur_fx.as_ref().unwrap().clone();
                                if let Ok((src_r, sub_r)) = unsafe {
                                    render_gaussian_blur_roi_into_scratch(
                                        d2d, &crop_fx, &blur_fx, &src_bmp, roi_src, src_max_w,
                                        src_max_h, m.strength, cache,
                                    )
                                } {
                                    target_switched = true;
                                    let local_dst = D2D_RECT_F {
                                        left: src_r.left - src_offset_x,
                                        top: src_r.top - src_offset_y,
                                        right: src_r.right - src_offset_x,
                                        bottom: src_r.bottom - src_offset_y,
                                    };
                                    cache.preview_blur_roi = Some((hash, local_dst, sub_r));
                                }
                            }
                        }
                    }
                }
                MosaicEffect::SolidFill { .. } | MosaicEffect::SmartErase => {}
            },
            LivePreviewRef::Owned(AnnotationKind::AutoMosaic(am)) => {
                if am.detections.iter().any(|d| d.masked) {
                    match am.effect {
                        MosaicEffect::Pixelate => {
                            let key = (am.strength, sel, source_is_history);
                            if !cache.pixelate_tiles.contains_key(&key) {
                                if let Ok(tile) = unsafe {
                                    build_pixelate_tile_gpu(d2d, &src_bmp, src_bounds, am.strength)
                                } {
                                    target_switched = true;
                                    cache.pixelate_tiles.insert(key, tile);
                                }
                            }
                        }
                        MosaicEffect::GaussianBlur => {
                            let hash = hash_auto_mosaic_blur(am, sel, source_is_history);
                            let cached_ok = cache
                                .preview_blur_roi
                                .as_ref()
                                .is_some_and(|(h, _, _)| *h == hash);
                            if !cached_ok {
                                let union = am
                                    .detections
                                    .iter()
                                    .filter(|d| d.masked)
                                    .fold(RectF::default(), |acc, d| acc.union(d.bounds));
                                if union.width >= 1.0
                                    && union.height >= 1.0
                                    && cache.ensure_blur_effects(d2d)
                                {
                                    let roi_src = D2D_RECT_F {
                                        left: (union.x + src_offset_x).clamp(0.0, src_max_w),
                                        top: (union.y + src_offset_y).clamp(0.0, src_max_h),
                                        right: (union.right() + src_offset_x).clamp(0.0, src_max_w),
                                        bottom: (union.bottom() + src_offset_y).clamp(0.0, src_max_h),
                                    };
                                    let crop_fx = cache.crop_fx.as_ref().unwrap().clone();
                                    let blur_fx = cache.blur_fx.as_ref().unwrap().clone();
                                    if let Ok((src_r, sub_r)) = unsafe {
                                        render_gaussian_blur_roi_into_scratch(
                                            d2d, &crop_fx, &blur_fx, &src_bmp, roi_src, src_max_w,
                                            src_max_h, am.strength, cache,
                                        )
                                    } {
                                        target_switched = true;
                                        let local_dst = D2D_RECT_F {
                                            left: src_r.left - src_offset_x,
                                            top: src_r.top - src_offset_y,
                                            right: src_r.right - src_offset_x,
                                            bottom: src_r.bottom - src_offset_y,
                                        };
                                        cache.preview_blur_roi = Some((hash, local_dst, sub_r));
                                    }
                                }
                            }
                        }
                        MosaicEffect::SolidFill { .. } | MosaicEffect::SmartErase => {}
                    }
                }
            }
            LivePreviewRef::Owned(AnnotationKind::Highlighter(hl))
                if hl.blend == HighlighterBlend::Multiply =>
            {
                let hash = hash_highlighter(hl, sel, source_is_history);
                let cached_ok = cache
                    .preview_multiply_roi
                    .as_ref()
                    .is_some_and(|(h, _, _)| *h == hash);
                if !cached_ok && cache.ensure_blend_effects(d2d) {
                    let bbox = highlighter_bbox(hl);
                    let roi_src = D2D_RECT_F {
                        left: (bbox.x + src_offset_x).clamp(0.0, src_max_w),
                        top: (bbox.y + src_offset_y).clamp(0.0, src_max_h),
                        right: (bbox.right() + src_offset_x).clamp(0.0, src_max_w),
                        bottom: (bbox.bottom() + src_offset_y).clamp(0.0, src_max_h),
                    };
                    if roi_src.right - roi_src.left >= 1.0 && roi_src.bottom - roi_src.top >= 1.0 {
                        let crop_fx = cache.crop_fx.as_ref().unwrap().clone();
                        let blend_fx = cache.blend_fx.as_ref().unwrap().clone();
                        if let Ok((src_r, sub_r)) = unsafe {
                            render_multiply_highlighter_roi_into_scratch(
                                d2d,
                                &crop_fx,
                                &blend_fx,
                                &src_bmp,
                                hl,
                                roi_src,
                                src_offset_x,
                                src_offset_y,
                                cache,
                            )
                        } {
                            target_switched = true;
                            let local_dst = D2D_RECT_F {
                                left: src_r.left - src_offset_x,
                                top: src_r.top - src_offset_y,
                                right: src_r.right - src_offset_x,
                                bottom: src_r.bottom - src_offset_y,
                            };
                            cache.preview_multiply_roi = Some((hash, local_dst, sub_r));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if target_switched {
        unsafe {
            d2d.SetTarget(target_bitmap);
            d2d.SetTransform(&to_d2d_mat!(mat_identity()));
            d2d.SetDpi(96.0, 96.0);
        }
    }
}

/// Upload an `RgbaFrame` (tight or strided, straight alpha) to a premultiplied BGRA `ID2D1Bitmap1`.
pub fn upload_rgba_to_d2d_bitmap(
    d2d: &ID2D1DeviceContext,
    frame: &RgbaFrame,
) -> Option<ID2D1Bitmap1> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_row = &frame.data[y * frame.stride as usize..y * frame.stride as usize + w * 4];
        let dst_row = &mut bgra[y * w * 4..(y + 1) * w * 4];
        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            let a = s[3] as u16;
            d[0] = ((s[2] as u16 * a + 127) / 255) as u8;
            d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
            d[2] = ((s[0] as u16 * a + 127) / 255) as u8;
            d[3] = s[3];
        }
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: ManuallyDrop::new(None),
    };
    unsafe {
        d2d.CreateBitmap(
            D2D_SIZE_U {
                width: frame.width,
                height: frame.height,
            },
            Some(bgra.as_ptr().cast()),
            frame.width * 4,
            &props,
        )
        .ok()
    }
}

/// Downsample `src_region` of `src_bitmap` ONCE into a tiny target bitmap (`w/block x h/block`),
/// e.g. `240×135` (~129 KB VRAM at 4K) in `< 0.08 ms` on the GPU.
unsafe fn build_pixelate_tile_gpu(
    d2d: &ID2D1DeviceContext,
    src_bitmap: &ID2D1Bitmap1,
    src_region: D2D_RECT_F,
    strength: u8,
) -> windows::core::Result<ID2D1Bitmap1> {
    let block = mosaic_pixel_block_px(strength) as f32;
    let sel_w = (src_region.right - src_region.left).max(1.0);
    let sel_h = (src_region.bottom - src_region.top).max(1.0);
    let small_w = (sel_w / block).ceil().max(1.0) as u32;
    let small_h = (sel_h / block).ceil().max(1.0) as u32;

    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        colorContext: ManuallyDrop::new(None),
    };
    let tile = unsafe {
        d2d.CreateBitmap(
            D2D_SIZE_U {
                width: small_w,
                height: small_h,
            },
            None,
            0,
            &props,
        )?
    };

    unsafe {
        d2d.SetTarget(&tile);
        d2d.BeginDraw();
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        let dst = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: small_w as f32,
            bottom: small_h as f32,
        };
        d2d.DrawBitmap(
            src_bitmap,
            Some(&dst),
            1.0,
            D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR,
            Some(&src_region),
            None,
        );
        let _ = d2d.EndDraw(None, None);
    }
    Ok(tile)
}

/// Execute GPU `CLSID_D2D1Crop` -> `CLSID_D2D1GaussianBlur` strictly on the padded ROI of one
/// mosaic item (NEVER full-screen!) and bake into a tiny cached `ID2D1Bitmap1`.
#[allow(clippy::too_many_arguments)]
unsafe fn build_gaussian_blur_roi_gpu(
    d2d: &ID2D1DeviceContext,
    crop_fx: &ID2D1Effect,
    blur_fx: &ID2D1Effect,
    src_bitmap: &ID2D1Bitmap1,
    roi_src: D2D_RECT_F,
    max_w: f32,
    max_h: f32,
    strength: u8,
) -> windows::core::Result<(D2D_RECT_F, ID2D1Bitmap1)> {
    let sigma = mosaic_blur_sigma(strength);
    let pad = (sigma * 3.0).ceil().min(48.0);
    let padded = D2D_RECT_F {
        left: (roi_src.left - pad).floor().max(0.0),
        top: (roi_src.top - pad).floor().max(0.0),
        right: (roi_src.right + pad).ceil().min(max_w),
        bottom: (roi_src.bottom + pad).ceil().min(max_h),
    };
    let out_x = roi_src.left.floor().max(0.0);
    let out_y = roi_src.top.floor().max(0.0);
    let out_w = (roi_src.right.ceil().min(max_w) - out_x).max(1.0) as u32;
    let out_h = (roi_src.bottom.ceil().min(max_h) - out_y).max(1.0) as u32;

    let crop_vec: [f32; 4] = [padded.left, padded.top, padded.right, padded.bottom];
    let src_img: ID2D1Image = src_bitmap.cast()?;
    unsafe {
        crop_fx.SetInput(0, &src_img, true);
        crop_fx.SetValue(
            D2D1_CROP_PROP_RECT.0 as u32,
            D2D1_PROPERTY_TYPE_VECTOR4,
            as_raw_bytes(&crop_vec),
        )?;
        let crop_out = crop_fx.GetOutput()?;
        blur_fx.SetInput(0, &crop_out, true);
        blur_fx.SetValue(
            D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
            D2D1_PROPERTY_TYPE_FLOAT,
            &sigma.to_ne_bytes(),
        )?;
        blur_fx.SetValue(
            D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
            D2D1_PROPERTY_TYPE_ENUM,
            &(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32).to_ne_bytes(),
        )?;
        // D2D1_BORDER_MODE_HARD = 1u32
        blur_fx.SetValue(
            D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
            D2D1_PROPERTY_TYPE_ENUM,
            &1u32.to_ne_bytes(),
        )?;
    }

    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        colorContext: ManuallyDrop::new(None),
    };
    let cached_roi = unsafe {
        d2d.CreateBitmap(
            D2D_SIZE_U {
                width: out_w,
                height: out_h,
            },
            None,
            0,
            &props,
        )?
    };
    let src_rect = D2D_RECT_F {
        left: out_x,
        top: out_y,
        right: out_x + out_w as f32,
        bottom: out_y + out_h as f32,
    };
    let blur_img = unsafe { blur_fx.GetOutput()? };
    unsafe {
        d2d.SetTarget(&cached_roi);
        d2d.BeginDraw();
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        d2d.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        let origin = d2d_pt!(0.0, 0.0);
        d2d.DrawImage(
            &blur_img,
            Some(&origin),
            Some(&src_rect),
            D2D1_INTERPOLATION_MODE_LINEAR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
        let _ = d2d.EndDraw(None, None);
    }
    Ok((src_rect, cached_roi))
}

/// Render Gaussian Blur ROI directly into the per-monitor reusable scratch GPU bitmap
/// (ZERO per-mouse-move `CreateBitmap` allocations during live preview drags!).
#[allow(clippy::too_many_arguments)]
unsafe fn render_gaussian_blur_roi_into_scratch(
    d2d: &ID2D1DeviceContext,
    crop_fx: &ID2D1Effect,
    blur_fx: &ID2D1Effect,
    src_bitmap: &ID2D1Bitmap1,
    roi_src: D2D_RECT_F,
    max_w: f32,
    max_h: f32,
    strength: u8,
    cache: &mut MonitorRenderCache,
) -> windows::core::Result<(D2D_RECT_F, D2D_RECT_F)> {
    let sigma = mosaic_blur_sigma(strength);
    let pad = (sigma * 3.0).ceil().min(48.0);
    let padded = D2D_RECT_F {
        left: (roi_src.left - pad).floor().max(0.0),
        top: (roi_src.top - pad).floor().max(0.0),
        right: (roi_src.right + pad).ceil().min(max_w),
        bottom: (roi_src.bottom + pad).ceil().min(max_h),
    };
    let out_x = roi_src.left.floor().max(0.0);
    let out_y = roi_src.top.floor().max(0.0);
    let out_w = (roi_src.right.ceil().min(max_w) - out_x).max(1.0) as u32;
    let out_h = (roi_src.bottom.ceil().min(max_h) - out_y).max(1.0) as u32;

    let crop_vec: [f32; 4] = [padded.left, padded.top, padded.right, padded.bottom];
    let src_img: ID2D1Image = src_bitmap.cast()?;
    unsafe {
        crop_fx.SetInput(0, &src_img, true);
        crop_fx.SetValue(
            D2D1_CROP_PROP_RECT.0 as u32,
            D2D1_PROPERTY_TYPE_VECTOR4,
            as_raw_bytes(&crop_vec),
        )?;
        let crop_out = crop_fx.GetOutput()?;
        blur_fx.SetInput(0, &crop_out, true);
        blur_fx.SetValue(
            D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
            D2D1_PROPERTY_TYPE_FLOAT,
            &sigma.to_ne_bytes(),
        )?;
        blur_fx.SetValue(
            D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
            D2D1_PROPERTY_TYPE_ENUM,
            &(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32).to_ne_bytes(),
        )?;
        blur_fx.SetValue(
            D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
            D2D1_PROPERTY_TYPE_ENUM,
            &1u32.to_ne_bytes(),
        )?;
    }

    let scratch_bmp = MonitorRenderCache::ensure_scratch_target_bitmap(
        &mut cache.preview_blur_scratch,
        &mut cache.scratch_alloc_count,
        d2d,
        out_w,
        out_h,
    )?;
    let src_rect = D2D_RECT_F {
        left: out_x,
        top: out_y,
        right: out_x + out_w as f32,
        bottom: out_y + out_h as f32,
    };
    let sub_rect = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: out_w as f32,
        bottom: out_h as f32,
    };
    let blur_img = unsafe { blur_fx.GetOutput()? };
    unsafe {
        d2d.SetTarget(&scratch_bmp);
        d2d.BeginDraw();
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        d2d.PushAxisAlignedClip(&sub_rect, D2D1_ANTIALIAS_MODE_ALIASED);
        d2d.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        let origin = d2d_pt!(0.0, 0.0);
        d2d.DrawImage(
            &blur_img,
            Some(&origin),
            Some(&src_rect),
            D2D1_INTERPOLATION_MODE_LINEAR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
        d2d.PopAxisAlignedClip();
        let _ = d2d.EndDraw(None, None);
    }
    Ok((src_rect, sub_rect))
}

/// Shared multiply-highlighter GPU pass writing into `out_bmp` using reusable `fg`/`base` scratch bitmaps.
#[allow(clippy::too_many_arguments)]
unsafe fn execute_multiply_highlighter_gpu(
    d2d: &ID2D1DeviceContext,
    blend_fx: &ID2D1Effect,
    src_bitmap: &ID2D1Bitmap1,
    hl: &HighlighterAnnotation,
    src_rect: D2D_RECT_F,
    out_w: u32,
    out_h: u32,
    src_offset_x: f32,
    src_offset_y: f32,
    out_bmp: &ID2D1Bitmap1,
    cache: &mut MonitorRenderCache,
) -> windows::core::Result<()> {
    let fg_bmp = MonitorRenderCache::ensure_scratch_target_bitmap(
        &mut cache.preview_multiply_fg_scratch,
        &mut cache.scratch_alloc_count,
        d2d,
        out_w,
        out_h,
    )?;
    let base_roi = MonitorRenderCache::ensure_scratch_target_bitmap(
        &mut cache.preview_multiply_base_scratch,
        &mut cache.scratch_alloc_count,
        d2d,
        out_w,
        out_h,
    )?;
    let out_x = src_rect.left;
    let out_y = src_rect.top;
    let dst0 = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: out_w as f32,
        bottom: out_h as f32,
    };

    // Pass 1: draw highlighter shape into reusable fg_bmp (clipped strictly to dst0)
    unsafe {
        d2d.SetTarget(&fg_bmp);
        d2d.BeginDraw();
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        d2d.PushAxisAlignedClip(&dst0, D2D1_ANTIALIAS_MODE_ALIASED);
        d2d.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        d2d.SetTransform(&to_d2d_mat!(mat_translate(
            src_offset_x - out_x,
            src_offset_y - out_y
        )));
        cache.scratch_brush.SetColor(&d2d_color(hl.color, hl.opacity));
        match hl.geometry {
            HighlighterGeometry::Line { start, end } => {
                d2d.DrawLine(
                    d2d_pt!(start.x, start.y),
                    d2d_pt!(end.x, end.y),
                    &cache.scratch_brush,
                    hl.stroke_width.max(2.0),
                    None,
                );
            }
            HighlighterGeometry::Rect(r) => {
                d2d.FillRectangle(&rectf_to_d2d(r), &cache.scratch_brush);
            }
        }
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        d2d.PopAxisAlignedClip();
        let _ = d2d.EndDraw(None, None);
    }

    // Pass 2: blit cropped base ROI into reusable base_roi at (0,0..out_w,out_h)
    unsafe {
        d2d.SetTarget(&base_roi);
        d2d.BeginDraw();
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        d2d.PushAxisAlignedClip(&dst0, D2D1_ANTIALIAS_MODE_ALIASED);
        d2d.DrawBitmap(
            src_bitmap,
            Some(&dst0),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            Some(&src_rect),
            None,
        );
        d2d.PopAxisAlignedClip();
        let _ = d2d.EndDraw(None, None);

        let base_img: ID2D1Image = base_roi.cast()?;
        let fg_img: ID2D1Image = fg_bmp.cast()?;
        blend_fx.SetInput(0, &base_img, true);
        blend_fx.SetInput(1, &fg_img, true);
        blend_fx.SetValue(
            D2D1_BLEND_PROP_MODE.0 as u32,
            D2D1_PROPERTY_TYPE_ENUM,
            &(D2D1_BLEND_MODE_MULTIPLY.0 as u32).to_ne_bytes(),
        )?;
        let blended_img = blend_fx.GetOutput()?;

        d2d.SetTarget(out_bmp);
        d2d.BeginDraw();
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        d2d.PushAxisAlignedClip(&dst0, D2D1_ANTIALIAS_MODE_ALIASED);
        d2d.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        let origin = d2d_pt!(0.0, 0.0);
        d2d.DrawImage(
            &blended_img,
            Some(&origin),
            Some(&dst0),
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
        d2d.PopAxisAlignedClip();
        let _ = d2d.EndDraw(None, None);
    }
    Ok(())
}

/// True GPU Multiply blend for a committed Highlighter strictly over its tight AABB.
#[allow(clippy::too_many_arguments)]
unsafe fn build_multiply_highlighter_roi_gpu(
    d2d: &ID2D1DeviceContext,
    _crop_fx: &ID2D1Effect,
    blend_fx: &ID2D1Effect,
    src_bitmap: &ID2D1Bitmap1,
    hl: &HighlighterAnnotation,
    roi_src: D2D_RECT_F,
    src_offset_x: f32,
    src_offset_y: f32,
    cache: &mut MonitorRenderCache,
) -> windows::core::Result<(D2D_RECT_F, ID2D1Bitmap1)> {
    let out_x = roi_src.left.floor().max(0.0);
    let out_y = roi_src.top.floor().max(0.0);
    let out_w = (roi_src.right.ceil() - out_x).max(1.0) as u32;
    let out_h = (roi_src.bottom.ceil() - out_y).max(1.0) as u32;
    let src_rect = D2D_RECT_F {
        left: out_x,
        top: out_y,
        right: out_x + out_w as f32,
        bottom: out_y + out_h as f32,
    };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        colorContext: ManuallyDrop::new(None),
    };
    let out_bmp = unsafe {
        d2d.CreateBitmap(
            D2D_SIZE_U {
                width: out_w,
                height: out_h,
            },
            None,
            0,
            &props,
        )?
    };
    unsafe {
        execute_multiply_highlighter_gpu(
            d2d,
            blend_fx,
            src_bitmap,
            hl,
            src_rect,
            out_w,
            out_h,
            src_offset_x,
            src_offset_y,
            &out_bmp,
            cache,
        )?;
    }
    Ok((src_rect, out_bmp))
}

/// True GPU Multiply blend for a LIVE-PREVIEW Highlighter using ONLY reusable scratch GPU bitmaps
/// (ZERO `CreateBitmap` allocations per mouse move!).
#[allow(clippy::too_many_arguments)]
unsafe fn render_multiply_highlighter_roi_into_scratch(
    d2d: &ID2D1DeviceContext,
    _crop_fx: &ID2D1Effect,
    blend_fx: &ID2D1Effect,
    src_bitmap: &ID2D1Bitmap1,
    hl: &HighlighterAnnotation,
    roi_src: D2D_RECT_F,
    src_offset_x: f32,
    src_offset_y: f32,
    cache: &mut MonitorRenderCache,
) -> windows::core::Result<(D2D_RECT_F, D2D_RECT_F)> {
    let out_x = roi_src.left.floor().max(0.0);
    let out_y = roi_src.top.floor().max(0.0);
    let out_w = (roi_src.right.ceil() - out_x).max(1.0) as u32;
    let out_h = (roi_src.bottom.ceil() - out_y).max(1.0) as u32;
    let src_rect = D2D_RECT_F {
        left: out_x,
        top: out_y,
        right: out_x + out_w as f32,
        bottom: out_y + out_h as f32,
    };
    let sub_rect = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: out_w as f32,
        bottom: out_h as f32,
    };
    let out_bmp = MonitorRenderCache::ensure_scratch_target_bitmap(
        &mut cache.preview_multiply_out_scratch,
        &mut cache.scratch_alloc_count,
        d2d,
        out_w,
        out_h,
    )?;
    unsafe {
        execute_multiply_highlighter_gpu(
            d2d,
            blend_fx,
            src_bitmap,
            hl,
            src_rect,
            out_w,
            out_h,
            src_offset_x,
            src_offset_y,
            &out_bmp,
            cache,
        )?;
    }
    Ok((src_rect, sub_rect))
}

/// Build a cached watermark stamp `ID2D1Bitmap1` + wrap `ID2D1BitmapBrush1` once per watermark change.
unsafe fn build_watermark_stamp_gpu(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    wm: &WatermarkAnnotation,
) -> windows::core::Result<(ID2D1Bitmap1, ID2D1BitmapBrush1)> {
    let expanded = expand_watermark_tokens(&wm.text_template, TemplateContext::default().now);
    let text = if expanded.trim().is_empty() {
        "SwiftPin".to_string()
    } else {
        expanded
    };
    let family = if wm.font_family.trim().is_empty() {
        "Microsoft YaHei UI"
    } else {
        wm.font_family.as_str()
    };
    let fmt = cache
        .get_text_format(
            dwrite,
            family,
            wm.font_size.clamp(8.0, 80.0),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
        )
        .ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))?;
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout = unsafe { dwrite.CreateTextLayout(&wide, &fmt, 2048.0, 512.0)? };
    let mut metrics = DWRITE_TEXT_METRICS::default();
    unsafe {
        layout.GetMetrics(&mut metrics)?;
    }

    let gap_x = if wm.layout == WatermarkLayout::DiagonalTile {
        28.0 + wm.tile_spacing as f32 * 2.2
    } else {
        8.0
    };
    let gap_y = if wm.layout == WatermarkLayout::DiagonalTile {
        24.0 + wm.tile_spacing as f32 * 1.8
    } else {
        8.0
    };
    let bmp_w = (metrics.widthIncludingTrailingWhitespace.ceil() + gap_x)
        .clamp(16.0, 2048.0) as u32;
    let bmp_h = (metrics.height.ceil() + gap_y).clamp(16.0, 512.0) as u32;

    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        colorContext: ManuallyDrop::new(None),
    };
    let bmp = unsafe {
        d2d.CreateBitmap(
            D2D_SIZE_U {
                width: bmp_w,
                height: bmp_h,
            },
            None,
            0,
            &props,
        )?
    };
    let opacity = (wm.opacity_percent.clamp(10, 100) as f32) / 100.0;
    let ox = if wm.layout == WatermarkLayout::DiagonalTile {
        gap_x * 0.5
    } else {
        4.0
    };
    let oy = if wm.layout == WatermarkLayout::DiagonalTile {
        gap_y * 0.5
    } else {
        4.0
    };

    unsafe {
        d2d.SetTarget(&bmp);
        d2d.BeginDraw();
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        d2d.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        if wm.auto_contrast_stroke {
            let lum = 0.299 * wm.color.r as f32 + 0.587 * wm.color.g as f32 + 0.114 * wm.color.b as f32;
            let stroke_col = if lum > 140.0 {
                RgbaColor::BLACK
            } else {
                RgbaColor::WHITE
            };
            cache
                .scratch_brush
                .SetColor(&d2d_color(stroke_col, opacity * 0.65));
            for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                d2d.DrawTextLayout(
                    d2d_pt!(ox + dx, oy + dy),
                    &layout,
                    &cache.scratch_brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
        cache.scratch_brush.SetColor(&d2d_color(wm.color, opacity));
        d2d.DrawTextLayout(
            d2d_pt!(ox, oy),
            &layout,
            &cache.scratch_brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
        let _ = d2d.EndDraw(None, None);
    }

    let bb_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
        extendModeX: D2D1_EXTEND_MODE_WRAP,
        extendModeY: D2D1_EXTEND_MODE_WRAP,
        interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
    };
    let bmp_base: ID2D1Bitmap = bmp.cast()?;
    let brush = unsafe { d2d.CreateBitmapBrush(&bmp_base, Some(&bb_props), None)? };
    Ok((bmp, brush))
}

// ============================================================================
// Main GPU Annotation Pass (All 13 Tools directly on ID2D1DeviceContext!)
// ============================================================================

/// Render ALL visible annotations in `scene` (+ optional live-drag `preview_item`) directly onto
/// `d2d` on the GPU, clipped cleanly to the selection region (`sel_clip_geo` or axis-aligned rect).
///
/// Executes inside `d2d.BeginDraw()` .. `d2d.EndDraw()`, in `< 0.35 ms` at 4K!
#[allow(clippy::too_many_arguments)]
pub fn render_scene_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    frozen_bitmap: &ID2D1Bitmap1,
    monitor: &MonitorInfo,
    sel: PhysicalRect,
    sel_clip_geo: Option<&ID2D1Geometry>,
    scene: &AnnotationScene,
    preview_item: Option<&LivePreviewRef<'_>>,
    drop_shadow: bool,
    inline_text_edit: Option<&InlineTextEditRenderInfo<'_>>,
) {
    if sel.is_empty() || !sel.intersects(monitor.bounds) {
        return;
    }
    let mon_origin = monitor.bounds.origin();
    let sel_local_on_mon = to_local_rect(sel, mon_origin);
    let sel_offset = mat_translate((sel.x - mon_origin.x) as f32, (sel.y - mon_origin.y) as f32);

    // 1. Push selection clip (exact non-rectangular / rounded clip via Layer, or fast AxisAlignedClip!)
    let used_layer_clip = if let Some(geo) = sel_clip_geo {
        unsafe { push_layer_clipped(d2d, &sel_local_on_mon, Some(geo), 1.0) };
        true
    } else {
        unsafe {
            d2d.PushAxisAlignedClip(&sel_local_on_mon, D2D1_ANTIALIAS_MODE_ALIASED);
        }
        false
    };

    // 2. If history screenshot override is active, blit it 1:1 inside selection clip!
    if let Some((_, ref hist_bmp)) = cache.history_override_bmp {
        unsafe {
            d2d.SetTransform(&to_d2d_mat!(mat_identity()));
            d2d.DrawBitmap(
                hist_bmp,
                Some(&sel_local_on_mon),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
    }

    if !scene.annotations_hidden {
        unsafe {
            d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            d2d.SetTransform(&to_d2d_mat!(sel_offset));
        }

        // Gather all visible spotlights (including preview) for union exclusion mask
        let mut all_spotlights: Vec<&SpotlightAnnotation> = scene
            .items
            .iter()
            .filter(|it| it.visible)
            .filter_map(|it| match &it.kind {
                AnnotationKind::Spotlight(sp) => Some(sp),
                _ => None,
            })
            .collect();
        if let Some(LivePreviewRef::Owned(AnnotationKind::Spotlight(sp))) = preview_item {
            all_spotlights.push(sp);
        }
        let mut spotlights_rendered = false;

        // 2a. Render committed scene items (ZERO cloning!)
        for item in scene.items.iter().filter(|it| it.visible) {
            match &item.kind {
                AnnotationKind::Geometry(g) => {
                    draw_geometry_gpu(d2d, factory, cache, sel_offset, g, drop_shadow);
                }
                AnnotationKind::Polyline(p) => {
                    draw_polyline_gpu(d2d, factory, cache, item.id, p);
                }
                AnnotationKind::Arrow(a) => {
                    draw_arrow_gpu(d2d, factory, dwrite, cache, sel_offset, a, drop_shadow);
                }
                AnnotationKind::SerialNumber(sn) => {
                    draw_serial_gpu(d2d, factory, dwrite, cache, item.id, sn, drop_shadow);
                }
                AnnotationKind::Pencil(p) => {
                    draw_pencil_gpu(d2d, factory, cache, item.id, false, p);
                }
                AnnotationKind::Highlighter(hl) => {
                    draw_highlighter_gpu(d2d, cache, item.id, false, hl);
                }
                AnnotationKind::Mosaic(m) => {
                    draw_mosaic_gpu(
                        d2d,
                        factory,
                        cache,
                        item.id,
                        false,
                        sel,
                        m,
                    );
                }
                AnnotationKind::AutoMosaic(am) => {
                    draw_auto_mosaic_gpu(d2d, factory, cache, item.id, false, sel, am);
                }
                AnnotationKind::Text(t) => {
                    let edit_info = inline_text_edit.filter(|e| e.editing_id == item.id);
                    draw_text_gpu(
                        d2d,
                        factory,
                        dwrite,
                        cache,
                        item.id,
                        sel_offset,
                        t,
                        drop_shadow,
                        edit_info,
                    );
                }
                AnnotationKind::Eraser(er) => {
                    draw_eraser_gpu(
                        d2d,
                        factory,
                        cache,
                        item.id,
                        false,
                        frozen_bitmap,
                        sel,
                        mon_origin,
                        er,
                    );
                }
                AnnotationKind::Spotlight(_) => {
                    if !spotlights_rendered && !all_spotlights.is_empty() {
                        draw_spotlights_union_gpu(d2d, factory, cache, sel, &all_spotlights);
                        spotlights_rendered = true;
                    }
                }
                AnnotationKind::MagnifierCallout(mc) => {
                    draw_magnifier_callout_gpu(
                        d2d,
                        factory,
                        cache,
                        frozen_bitmap,
                        sel,
                        mon_origin,
                        mc,
                    );
                }
                AnnotationKind::Watermark(wm) => {
                    draw_watermark_gpu(d2d, cache, sel, wm);
                }
            }
            unsafe {
                d2d.SetTransform(&to_d2d_mat!(sel_offset));
            }
        }

        // 2b. Render active live-drag preview directly from zero-copy borrow (0 Vec<PointF> clone!)
        if let Some(prev) = preview_item {
            match prev {
                LivePreviewRef::Pencil {
                    points,
                    live_tip,
                    smoothed,
                    dash,
                    stroke_width,
                    color,
                    opacity,
                } => {
                    draw_pencil_live_gpu(
                        d2d,
                        factory,
                        cache,
                        points,
                        *live_tip,
                        *smoothed,
                        *dash,
                        *stroke_width,
                        *color,
                        *opacity,
                    );
                }
                LivePreviewRef::Polyline {
                    points,
                    live_tip,
                    smooth_curve,
                    filled_polygon,
                    dash,
                    join,
                    cap,
                    start_marker,
                    end_marker,
                    stroke_width,
                    color,
                    opacity,
                } => {
                    draw_polyline_live_gpu(
                        d2d,
                        factory,
                        cache,
                        points,
                        *live_tip,
                        *smooth_curve,
                        *filled_polygon,
                        *dash,
                        *join,
                        *cap,
                        *start_marker,
                        *end_marker,
                        *stroke_width,
                        *color,
                        *opacity,
                    );
                }
                LivePreviewRef::MosaicBrush {
                    points,
                    live_tip,
                    width,
                    effect,
                    strength,
                } => {
                    draw_mosaic_brush_live_gpu(
                        d2d,
                        factory,
                        cache,
                        sel,
                        points,
                        *live_tip,
                        *width,
                        *effect,
                        *strength,
                    );
                }
                LivePreviewRef::EraserBrush {
                    points,
                    live_tip,
                    width,
                } => {
                    draw_eraser_brush_live_gpu(
                        d2d,
                        factory,
                        cache,
                        frozen_bitmap,
                        sel,
                        mon_origin,
                        points,
                        *live_tip,
                        *width,
                    );
                }
                LivePreviewRef::Owned(kind) => match kind {
                    AnnotationKind::Geometry(g) => {
                        draw_geometry_gpu(d2d, factory, cache, sel_offset, g, drop_shadow);
                    }
                    AnnotationKind::Polyline(p) => {
                        draw_polyline_gpu(d2d, factory, cache, u64::MAX, p);
                    }
                    AnnotationKind::Arrow(a) => {
                        draw_arrow_gpu(d2d, factory, dwrite, cache, sel_offset, a, drop_shadow);
                    }
                    AnnotationKind::SerialNumber(sn) => {
                        draw_serial_gpu(d2d, factory, dwrite, cache, u64::MAX, sn, drop_shadow);
                    }
                    AnnotationKind::Pencil(p) => {
                        draw_pencil_gpu(d2d, factory, cache, u64::MAX, true, p);
                    }
                    AnnotationKind::Highlighter(hl) => {
                        draw_highlighter_gpu(d2d, cache, u64::MAX, true, hl);
                    }
                    AnnotationKind::Mosaic(m) => {
                        draw_mosaic_gpu(d2d, factory, cache, u64::MAX, true, sel, m);
                    }
                    AnnotationKind::AutoMosaic(am) => {
                        draw_auto_mosaic_gpu(d2d, factory, cache, u64::MAX, true, sel, am);
                    }
                    AnnotationKind::Text(t) => {
                        draw_text_gpu(
                            d2d,
                            factory,
                            dwrite,
                            cache,
                            u64::MAX,
                            sel_offset,
                            t,
                            drop_shadow,
                            None,
                        );
                    }
                    AnnotationKind::Eraser(er) => {
                        draw_eraser_gpu(
                            d2d,
                            factory,
                            cache,
                            u64::MAX,
                            true,
                            frozen_bitmap,
                            sel,
                            mon_origin,
                            er,
                        );
                    }
                    AnnotationKind::Spotlight(_) => {
                        if !spotlights_rendered && !all_spotlights.is_empty() {
                            draw_spotlights_union_gpu(d2d, factory, cache, sel, &all_spotlights);
                        }
                    }
                    AnnotationKind::MagnifierCallout(mc) => {
                        draw_magnifier_callout_gpu(
                            d2d,
                            factory,
                            cache,
                            frozen_bitmap,
                            sel,
                            mon_origin,
                            mc,
                        );
                    }
                    AnnotationKind::Watermark(wm) => {
                        draw_watermark_gpu(d2d, cache, sel, wm);
                    }
                },
            }
            unsafe {
                d2d.SetTransform(&to_d2d_mat!(sel_offset));
            }
        }
    }

    unsafe {
        d2d.SetTransform(&to_d2d_mat!(mat_identity()));
        if used_layer_clip {
            d2d.PopLayer();
        } else {
            d2d.PopAxisAlignedClip();
        }
    }
}

// ============================================================================
// Tool #1: Geometry (Rect / RoundedRect / Ellipse / Sector / Arc / Ring)
// ============================================================================

fn draw_geometry_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    sel_offset: Mat2D,
    g: &GeometryAnnotation,
    drop_shadow: bool,
) {
    if g.bounds.width < 0.5 || g.bounds.height < 0.5 || g.opacity <= 0.001 {
        return;
    }
    let c = g.bounds.center();
    let xf = if g.rotation_deg.abs() > 0.01 {
        mat_mul(mat_rotate_around(g.rotation_deg, c.x, c.y), sel_offset)
    } else {
        sel_offset
    };
    let stroke_style = cache.get_stroke_style(
        factory,
        g.dash,
        LineCapStyle::Round,
        LineJoinStyle::Round,
    );
    let ss_ref: Option<&ID2D1StrokeStyle> = stroke_style.as_deref();
    let sw = g.stroke_width.max(1.0);

    unsafe {
        d2d.SetTransform(&to_d2d_mat!(xf));
        match g.shape {
            GeometryShape::Rectangle { corner_radius } => {
                let r = corner_radius.clamp(0.0, g.bounds.width.min(g.bounds.height) * 0.5);
                let mut rect = rectf_to_d2d(g.bounds);
                // Crisp half-pixel snap for unrotated axis-aligned odd strokes
                if g.rotation_deg.abs() <= 0.01 && !g.filled && (sw.round() as i32) % 2 == 1 {
                    rect.left = rect.left.floor() + 0.5;
                    rect.top = rect.top.floor() + 0.5;
                    rect.right = rect.right.floor() + 0.5;
                    rect.bottom = rect.bottom.floor() + 0.5;
                }
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: r,
                    radiusY: r,
                };
                if drop_shadow && g.opacity > 0.3 {
                    let sh_rect = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: rect.left,
                            top: rect.top + 2.0,
                            right: rect.right,
                            bottom: rect.bottom + 2.0,
                        },
                        radiusX: r,
                        radiusY: r,
                    };
                    let sh_b = cache.brush(RgbaColor::BLACK, 0.22 * g.opacity);
                    if g.filled {
                        d2d.FillRoundedRectangle(&sh_rect, sh_b);
                    } else {
                        d2d.DrawRoundedRectangle(&sh_rect, sh_b, sw + 1.5, ss_ref);
                    }
                }
                let b = cache.brush(g.color, g.opacity);
                if g.filled {
                    d2d.FillRoundedRectangle(&rr, b);
                } else {
                    d2d.DrawRoundedRectangle(&rr, b, sw, ss_ref);
                }
            }
            GeometryShape::Ellipse {
                start_deg,
                sweep_deg,
                inner_ratio,
            } => {
                let rx = g.bounds.width * 0.5;
                let ry = g.bounds.height * 0.5;
                let full_sweep = sweep_deg.abs() >= 359.5;
                let ir = inner_ratio.clamp(0.0, 0.96);
                if full_sweep && ir <= 0.001 {
                    let ell = D2D1_ELLIPSE {
                        point: d2d_pt!(c.x, c.y),
                        radiusX: rx,
                        radiusY: ry,
                    };
                    if drop_shadow && g.opacity > 0.3 {
                        let sh = D2D1_ELLIPSE {
                            point: d2d_pt!(c.x, c.y + 2.0),
                            radiusX: rx,
                            radiusY: ry,
                        };
                        let sh_b = cache.brush(RgbaColor::BLACK, 0.22 * g.opacity);
                        if g.filled {
                            d2d.FillEllipse(&sh, sh_b);
                        } else {
                            d2d.DrawEllipse(&sh, sh_b, sw + 1.5, ss_ref);
                        }
                    }
                    let b = cache.brush(g.color, g.opacity);
                    if g.filled {
                        d2d.FillEllipse(&ell, b);
                    } else {
                        d2d.DrawEllipse(&ell, b, sw, ss_ref);
                    }
                } else if let Some(path) =
                    build_sector_or_ring_path(factory, c, rx, ry, start_deg, sweep_deg, ir, g.filled)
                {
                    if drop_shadow && g.opacity > 0.3 {
                        d2d.SetTransform(&to_d2d_mat!(mat_mul(mat_translate(0.0, 2.0), xf)));
                        let sh_b = cache.brush(RgbaColor::BLACK, 0.22 * g.opacity);
                        if g.filled {
                            d2d.FillGeometry(&path, sh_b, None);
                        } else {
                            d2d.DrawGeometry(&path, sh_b, sw + 1.5, ss_ref);
                        }
                        d2d.SetTransform(&to_d2d_mat!(xf));
                    }
                    let b = cache.brush(g.color, g.opacity);
                    if g.filled {
                        d2d.FillGeometry(&path, b, None);
                    } else {
                        d2d.DrawGeometry(&path, b, sw, ss_ref);
                    }
                }
            }
        }
    }
}

fn build_sector_or_ring_path(
    factory: &ID2D1Factory1,
    center: PointF,
    rx: f32,
    ry: f32,
    start_deg: f32,
    sweep_deg: f32,
    inner_ratio: f32,
    filled: bool,
) -> Option<ID2D1PathGeometry> {
    let path = unsafe { factory.CreatePathGeometry().ok()? };
    let sink = unsafe { path.Open().ok()? };
    let sweep = sweep_deg.clamp(-360.0, 360.0);
    let abs_sweep = sweep.abs();
    let full_ring = abs_sweep >= 359.5 && inner_ratio > 0.001;

    unsafe {
        if full_ring {
            // Outer full circle (two 180° arcs) + inner cutout circle (opposite direction)
            let p_l = d2d_pt!(center.x - rx, center.y);
            let p_r = d2d_pt!(center.x + rx, center.y);
            sink.BeginFigure(p_l, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: p_r,
                size: D2D_SIZE_F { width: rx, height: ry },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: p_l,
                size: D2D_SIZE_F { width: rx, height: ry },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);

            let irx = rx * inner_ratio;
            let iry = ry * inner_ratio;
            let ip_l = d2d_pt!(center.x - irx, center.y);
            let ip_r = d2d_pt!(center.x + irx, center.y);
            sink.BeginFigure(ip_l, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: ip_r,
                size: D2D_SIZE_F { width: irx, height: iry },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: ip_l,
                size: D2D_SIZE_F { width: irx, height: iry },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        } else {
            let a0 = start_deg.to_radians();
            let a1 = (start_deg + sweep).to_radians();
            let ox0 = center.x + rx * a0.cos();
            let oy0 = center.y + ry * a0.sin();
            let ox1 = center.x + rx * a1.cos();
            let oy1 = center.y + ry * a1.sin();
            let dir_fwd = if sweep >= 0.0 {
                D2D1_SWEEP_DIRECTION_CLOCKWISE
            } else {
                D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
            };
            let dir_rev = if sweep >= 0.0 {
                D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
            } else {
                D2D1_SWEEP_DIRECTION_CLOCKWISE
            };
            let arc_sz = if abs_sweep > 180.0 {
                D2D1_ARC_SIZE_LARGE
            } else {
                D2D1_ARC_SIZE_SMALL
            };

            if inner_ratio > 0.001 {
                let irx = rx * inner_ratio;
                let iry = ry * inner_ratio;
                let ix0 = center.x + irx * a0.cos();
                let iy0 = center.y + iry * a0.sin();
                let ix1 = center.x + irx * a1.cos();
                let iy1 = center.y + iry * a1.sin();
                sink.BeginFigure(d2d_pt!(ox0, oy0), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: d2d_pt!(ox1, oy1),
                    size: D2D_SIZE_F { width: rx, height: ry },
                    rotationAngle: 0.0,
                    sweepDirection: dir_fwd,
                    arcSize: arc_sz,
                });
                sink.AddLine(d2d_pt!(ix1, iy1));
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: d2d_pt!(ix0, iy0),
                    size: D2D_SIZE_F { width: irx, height: iry },
                    rotationAngle: 0.0,
                    sweepDirection: dir_rev,
                    arcSize: arc_sz,
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            } else if filled {
                sink.BeginFigure(d2d_pt!(center.x, center.y), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(d2d_pt!(ox0, oy0));
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: d2d_pt!(ox1, oy1),
                    size: D2D_SIZE_F { width: rx, height: ry },
                    rotationAngle: 0.0,
                    sweepDirection: dir_fwd,
                    arcSize: arc_sz,
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            } else {
                sink.BeginFigure(d2d_pt!(ox0, oy0), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: d2d_pt!(ox1, oy1),
                    size: D2D_SIZE_F { width: rx, height: ry },
                    rotationAngle: 0.0,
                    sweepDirection: dir_fwd,
                    arcSize: arc_sz,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
        }
        let _ = sink.Close();
    }
    Some(path.into())
}

// ============================================================================
// Tool #2: Polyline (Catmull-Rom smooth, Wavy, Filled Polygon, 6 Markers)
// ============================================================================

fn draw_polyline_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    p: &PolylineAnnotation,
) {
    if p.points.len() < 2 || p.opacity <= 0.001 {
        return;
    }
    let hash = hash_polyline(p);
    let path = match cache.annot_cache.get(&item_id) {
        Some(CachedGpuAnnotation::Path { hash: h, geo }) if *h == hash => geo.clone(),
        _ => {
            let Some(built) = build_polyline_path(
                factory,
                &p.points,
                p.smooth_curve,
                p.dash == LineDashStyle::Wavy,
                p.filled_polygon,
                p.stroke_width,
            ) else {
                return;
            };
            if item_id != u64::MAX {
                cache.annot_cache.insert(
                    item_id,
                    CachedGpuAnnotation::Path {
                        hash,
                        geo: built.clone(),
                    },
                );
            }
            built
        }
    };

    let stroke_style = cache.get_stroke_style(factory, p.dash, p.cap, p.join);
    let ss_ref: Option<&ID2D1StrokeStyle> = stroke_style.as_deref();
    let sw = p.stroke_width.max(1.0);
    let brush = cache.brush(p.color, p.opacity);

    unsafe {
        if p.filled_polygon {
            d2d.FillGeometry(&path, brush, None);
        } else {
            d2d.DrawGeometry(&path, brush, sw, ss_ref);
        }
    }

    // Start & End markers
    if p.start_marker != EndpointMarker::None {
        let dir = unit_vec(p.points[0].x - p.points[1].x, p.points[0].y - p.points[1].y);
        draw_endpoint_marker_gpu(d2d, factory, cache, p.points[0], dir, p.start_marker, sw, p.color, p.opacity);
    }
    if p.end_marker != EndpointMarker::None {
        let n = p.points.len();
        let dir = unit_vec(
            p.points[n - 1].x - p.points[n - 2].x,
            p.points[n - 1].y - p.points[n - 2].y,
        );
        draw_endpoint_marker_gpu(
            d2d,
            factory,
            cache,
            p.points[n - 1],
            dir,
            p.end_marker,
            sw,
            p.color,
            p.opacity,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_polyline_live_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    points: &[PointF],
    live_tip: PointF,
    smooth_curve: bool,
    filled_polygon: bool,
    dash: LineDashStyle,
    join: LineJoinStyle,
    cap: LineCapStyle,
    start_marker: EndpointMarker,
    end_marker: EndpointMarker,
    stroke_width: f32,
    color: RgbaColor,
    opacity: f32,
) {
    if points.is_empty() || opacity <= 0.001 {
        return;
    }
    let Some(path) = build_ink_path_with_tip(factory, points, Some(live_tip), smooth_curve) else {
        return;
    };
    let stroke_style = cache.get_stroke_style(factory, dash, cap, join);
    let ss_ref: Option<&ID2D1StrokeStyle> = stroke_style.as_deref();
    let sw = stroke_width.max(1.0);
    let brush = cache.brush(color, opacity);
    unsafe {
        if filled_polygon && points.len() >= 3 {
            d2d.FillGeometry(&path, brush, None);
        } else {
            d2d.DrawGeometry(&path, brush, sw, ss_ref);
        }
    }
    if start_marker != EndpointMarker::None && points.len() >= 2 {
        let dir = unit_vec(points[0].x - points[1].x, points[0].y - points[1].y);
        draw_endpoint_marker_gpu(d2d, factory, cache, points[0], dir, start_marker, sw, color, opacity);
    }
    if end_marker != EndpointMarker::None {
        if let Some(&prev) = points.last() {
            let base = if prev.distance_to(live_tip) > 0.5 {
                prev
            } else if points.len() >= 2 {
                points[points.len() - 2]
            } else {
                prev
            };
            let dir = unit_vec(live_tip.x - base.x, live_tip.y - base.y);
            draw_endpoint_marker_gpu(d2d, factory, cache, live_tip, dir, end_marker, sw, color, opacity);
        }
    }
}

fn build_polyline_path(
    factory: &ID2D1Factory1,
    points: &[PointF],
    smooth_curve: bool,
    wavy: bool,
    closed_filled: bool,
    stroke_width: f32,
) -> Option<ID2D1PathGeometry> {
    if points.len() < 2 {
        return None;
    }
    let path = unsafe { factory.CreatePathGeometry().ok()? };
    let sink = unsafe { path.Open().ok()? };
    let begin = if closed_filled {
        D2D1_FIGURE_BEGIN_FILLED
    } else {
        D2D1_FIGURE_BEGIN_HOLLOW
    };
    let end = if closed_filled {
        D2D1_FIGURE_END_CLOSED
    } else {
        D2D1_FIGURE_END_OPEN
    };

    unsafe {
        if wavy && !closed_filled {
            let wpts = build_wavy_points(points, stroke_width);
            sink.BeginFigure(d2d_pt!(wpts[0].x, wpts[0].y), begin);
            for pt in &wpts[1..] {
                sink.AddLine(d2d_pt!(pt.x, pt.y));
            }
            sink.EndFigure(end);
        } else if smooth_curve && points.len() >= 3 {
            sink.BeginFigure(d2d_pt!(points[0].x, points[0].y), begin);
            for (c1, c2, p2) in catmull_rom_to_cubic_beziers(points) {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(c1.x, c1.y),
                    point2: d2d_pt!(c2.x, c2.y),
                    point3: d2d_pt!(p2.x, p2.y),
                });
            }
            sink.EndFigure(end);
        } else {
            sink.BeginFigure(d2d_pt!(points[0].x, points[0].y), begin);
            for pt in &points[1..] {
                sink.AddLine(d2d_pt!(pt.x, pt.y));
            }
            sink.EndFigure(end);
        }
        let _ = sink.Close();
    }
    Some(path.into())
}

#[allow(clippy::too_many_arguments)]
fn draw_endpoint_marker_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &MonitorRenderCache,
    tip: PointF,
    dir: (f32, f32),
    marker: EndpointMarker,
    stroke_w: f32,
    color: RgbaColor,
    opacity: f32,
) {
    let (tx, ty) = dir;
    let (nx, ny) = (-ty, tx);
    let sz = (stroke_w * 2.4 + 5.0).clamp(6.0, 26.0);
    let b = cache.brush(color, opacity);
    unsafe {
        match marker {
            EndpointMarker::None => {}
            EndpointMarker::Dot => {
                let ell = D2D1_ELLIPSE {
                    point: d2d_pt!(tip.x, tip.y),
                    radiusX: sz * 0.45,
                    radiusY: sz * 0.45,
                };
                d2d.FillEllipse(&ell, b);
            }
            EndpointMarker::Arrow => {
                let p1 = PointF::new(tip.x - tx * sz + nx * sz * 0.55, tip.y - ty * sz + ny * sz * 0.55);
                let p2 = PointF::new(tip.x - tx * sz * 0.72, tip.y - ty * sz * 0.72);
                let p3 = PointF::new(tip.x - tx * sz - nx * sz * 0.55, tip.y - ty * sz - ny * sz * 0.55);
                if let Some(poly) = build_polygon_path(factory, &[tip, p1, p2, p3]) {
                    d2d.FillGeometry(&poly, b, None);
                }
            }
            EndpointMarker::Diamond => {
                let r = sz * 0.6;
                let pts = [
                    PointF::new(tip.x + tx * r, tip.y + ty * r),
                    PointF::new(tip.x + nx * r * 0.65, tip.y + ny * r * 0.65),
                    PointF::new(tip.x - tx * r, tip.y - ty * r),
                    PointF::new(tip.x - nx * r * 0.65, tip.y - ny * r * 0.65),
                ];
                if let Some(poly) = build_polygon_path(factory, &pts) {
                    d2d.FillGeometry(&poly, b, None);
                }
            }
            EndpointMarker::Slash => {
                let r = sz * 0.65;
                let a = d2d_pt!(tip.x + (nx + tx * 0.4) * r, tip.y + (ny + ty * 0.4) * r);
                let c = d2d_pt!(tip.x - (nx + tx * 0.4) * r, tip.y - (ny + ty * 0.4) * r);
                d2d.DrawLine(a, c, b, stroke_w.max(1.5), None);
            }
            EndpointMarker::Cross => {
                let r = sz * 0.55;
                let d1x = (tx + nx) * 0.707 * r;
                let d1y = (ty + ny) * 0.707 * r;
                let d2x = (tx - nx) * 0.707 * r;
                let d2y = (ty - ny) * 0.707 * r;
                d2d.DrawLine(
                    d2d_pt!(tip.x - d1x, tip.y - d1y),
                    d2d_pt!(tip.x + d1x, tip.y + d1y),
                    b,
                    stroke_w.max(1.5),
                    None,
                );
                d2d.DrawLine(
                    d2d_pt!(tip.x - d2x, tip.y - d2y),
                    d2d_pt!(tip.x + d2x, tip.y + d2y),
                    b,
                    stroke_w.max(1.5),
                    None,
                );
            }
        }
    }
}

// ============================================================================
// Tool #3: Arrow (All 10 Shapes + Quadratic Bezier Bend + Inline Comment Pill)
// ============================================================================

fn draw_arrow_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    sel_offset: Mat2D,
    a: &ArrowAnnotation,
    drop_shadow: bool,
) {
    if a.start.distance_to(a.end) < 1.0 || a.opacity <= 0.001 {
        return;
    }
    let sw = a.stroke_width.max(1.0);
    let m = arrow_head_metrics(sw);
    let stroke_style = cache.get_stroke_style(
        factory,
        a.dash,
        LineCapStyle::Round,
        LineJoinStyle::Round,
    );
    let ss_ref: Option<&ID2D1StrokeStyle> = stroke_style.as_deref();

    let draw_pass = |is_shadow: bool, cache: &mut MonitorRenderCache| {
        let b = if is_shadow {
            cache.brush(RgbaColor::BLACK, 0.24 * a.opacity)
        } else {
            cache.brush(a.color, a.opacity)
        };
        let eff_sw = if is_shadow { sw + 1.5 } else { sw };
        unsafe {
            if is_shadow {
                d2d.SetTransform(&to_d2d_mat!(mat_mul(mat_translate(0.0, 2.2), sel_offset)));
            } else {
                d2d.SetTransform(&to_d2d_mat!(sel_offset));
            }
        }

        match a.shape {
            ArrowShape::TaperedFilled | ArrowShape::TaperedOutline => {
                let poly = build_tapered_arrow_polygon(a.start, a.end, a.bend_control, sw);
                if let Some(geo) = build_polygon_path(factory, &poly) {
                    unsafe {
                        if a.shape == ArrowShape::TaperedFilled {
                            d2d.FillGeometry(&geo, b, None);
                        } else {
                            d2d.DrawGeometry(&geo, b, eff_sw.min(3.5).max(1.5), ss_ref);
                        }
                    }
                }
            }
            _ => {
                let has_end_head = matches!(
                    a.shape,
                    ArrowShape::StraightSingle
                        | ArrowShape::StraightDouble
                        | ArrowShape::LineSingle
                        | ArrowShape::LineDouble
                        | ArrowShape::SolidSingle
                        | ArrowShape::SolidDouble
                        | ArrowShape::DimensionArrow
                );
                let has_start_head = matches!(
                    a.shape,
                    ArrowShape::StraightDouble
                        | ArrowShape::LineDouble
                        | ArrowShape::SolidDouble
                        | ArrowShape::DimensionArrow
                );
                let is_open_line_head =
                    matches!(a.shape, ArrowShape::LineSingle | ArrowShape::LineDouble);
                let is_solid_tri =
                    matches!(a.shape, ArrowShape::SolidSingle | ArrowShape::SolidDouble);
                let is_dimension =
                    matches!(a.shape, ArrowShape::DimensionLine | ArrowShape::DimensionArrow);

                // Compute exact tangent vectors at start and end
                let end_dir = unit_vec(
                    a.end.x - a.bend_control.unwrap_or(a.start).x,
                    a.end.y - a.bend_control.unwrap_or(a.start).y,
                );
                let start_dir = unit_vec(
                    a.start.x - a.bend_control.unwrap_or(a.end).x,
                    a.start.y - a.bend_control.unwrap_or(a.end).y,
                );

                // Trim shaft cleanly inside arrowhead notch so shaft NEVER pokes past tip!
                let total_est = a.start.distance_to(a.end).max(1.0);
                let trim = if is_open_line_head {
                    sw * 0.45
                } else {
                    m.shaft_stop.min(total_est * 0.35)
                };
                let t0 = if has_start_head {
                    (trim / total_est).clamp(0.0, 0.35)
                } else {
                    0.0
                };
                let t1 = if has_end_head {
                    (1.0 - trim / total_est).clamp(0.65, 1.0)
                } else {
                    1.0
                };

                if let Some(shaft) =
                    build_sub_quad_or_line_path(factory, a.start, a.end, a.bend_control, t0, t1)
                {
                    unsafe {
                        d2d.DrawGeometry(&shaft, b, eff_sw, ss_ref);
                    }
                }

                // Draw arrowheads
                let draw_head = |tip: PointF, dir: (f32, f32)| {
                    let (tx, ty) = dir;
                    let (nx, ny) = (-ty, tx);
                    let wing_l = PointF::new(
                        tip.x - tx * m.head_len + nx * m.head_half_w,
                        tip.y - ty * m.head_len + ny * m.head_half_w,
                    );
                    let wing_r = PointF::new(
                        tip.x - tx * m.head_len - nx * m.head_half_w,
                        tip.y - ty * m.head_len - ny * m.head_half_w,
                    );
                    if is_open_line_head {
                        unsafe {
                            d2d.DrawLine(
                                d2d_pt!(wing_l.x, wing_l.y),
                                d2d_pt!(tip.x, tip.y),
                                b,
                                eff_sw,
                                None,
                            );
                            d2d.DrawLine(
                                d2d_pt!(wing_r.x, wing_r.y),
                                d2d_pt!(tip.x, tip.y),
                                b,
                                eff_sw,
                                None,
                            );
                        }
                    } else if is_solid_tri {
                        if let Some(tri) = build_polygon_path(factory, &[tip, wing_l, wing_r]) {
                            unsafe {
                                d2d.FillGeometry(&tri, b, None);
                            }
                        }
                    } else {
                        // Swept-chevron barbed CleanShot X head!
                        let notch = PointF::new(
                            tip.x - tx * (m.head_len - m.notch_depth),
                            tip.y - ty * (m.head_len - m.notch_depth),
                        );
                        if let Some(chev) =
                            build_polygon_path(factory, &[tip, wing_l, notch, wing_r])
                        {
                            unsafe {
                                d2d.FillGeometry(&chev, b, None);
                            }
                        }
                    }
                };

                if has_end_head {
                    draw_head(a.end, end_dir);
                }
                if has_start_head {
                    draw_head(a.start, start_dir);
                }
                if is_dimension {
                    let tick = (m.head_half_w * 1.15).max(8.0);
                    let (nx_e, ny_e) = (-end_dir.1, end_dir.0);
                    let (nx_s, ny_s) = (-start_dir.1, start_dir.0);
                    unsafe {
                        d2d.DrawLine(
                            d2d_pt!(a.start.x - nx_s * tick, a.start.y - ny_s * tick),
                            d2d_pt!(a.start.x + nx_s * tick, a.start.y + ny_s * tick),
                            b,
                            eff_sw,
                            None,
                        );
                        d2d.DrawLine(
                            d2d_pt!(a.end.x - nx_e * tick, a.end.y - ny_e * tick),
                            d2d_pt!(a.end.x + nx_e * tick, a.end.y + ny_e * tick),
                            b,
                            eff_sw,
                            None,
                        );
                    }
                }
            }
        }
    };

    if drop_shadow && a.opacity > 0.3 {
        draw_pass(true, cache);
    }
    draw_pass(false, cache);

    // Inline Arrow Comment Pill (DirectWrite)
    if let Some(ref comment) = a.comment {
        if !comment.text.is_empty() {
            let mid = eval_quad_or_line(a.start, a.end, a.bend_control, 0.5);
            let font_sz = comment.font_size.unwrap_or_else(|| (sw * 2.2 + 9.0).clamp(12.0, 22.0));
            let family = if comment.font_family.trim().is_empty() {
                "Microsoft YaHei UI"
            } else {
                comment.font_family.as_str()
            };
            let weight = if comment.bold {
                DWRITE_FONT_WEIGHT_BOLD
            } else {
                DWRITE_FONT_WEIGHT_SEMI_BOLD
            };
            if let Some(fmt) = cache.get_text_format(
                dwrite,
                family,
                font_sz,
                weight,
                comment.italic,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            ) {
                let wide: Vec<u16> = comment.text.encode_utf16().collect();
                if let Ok(layout) = unsafe { dwrite.CreateTextLayout(&wide, &fmt, 600.0, 200.0) } {
                    let mut metrics = DWRITE_TEXT_METRICS::default();
                    if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() {
                        let pad_x = 8.0;
                        let pad_y = 4.0;
                        let pw = metrics.widthIncludingTrailingWhitespace + pad_x * 2.0;
                        let ph = metrics.height + pad_y * 2.0;
                        let angle = match comment.orientation {
                            ArrowCommentOrientation::Horizontal => 0.0,
                            ArrowCommentOrientation::FollowArrow => {
                                let mut deg = (a.end.y - a.start.y)
                                    .atan2(a.end.x - a.start.x)
                                    .to_degrees();
                                if deg > 90.0 {
                                    deg -= 180.0;
                                } else if deg < -90.0 {
                                    deg += 180.0;
                                }
                                deg
                            }
                        };
                        let xf = if angle.abs() > 0.1 {
                            mat_mul(mat_rotate_around(angle, mid.x, mid.y), sel_offset)
                        } else {
                            sel_offset
                        };
                        let pill = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: mid.x - pw * 0.5,
                                top: mid.y - ph * 0.5,
                                right: mid.x + pw * 0.5,
                                bottom: mid.y + ph * 0.5,
                            },
                            radiusX: (ph * 0.5).min(8.0),
                            radiusY: (ph * 0.5).min(8.0),
                        };
                        unsafe {
                            d2d.SetTransform(&to_d2d_mat!(xf));
                            if let Some(bg) = comment.background {
                                d2d.FillRoundedRectangle(&pill, cache.brush(bg, a.opacity));
                            }
                            d2d.DrawTextLayout(
                                d2d_pt!(pill.rect.left, pill.rect.top + pad_y),
                                &layout,
                                cache.brush(comment.text_color, a.opacity),
                                D2D1_DRAW_TEXT_OPTIONS_NONE,
                            );
                        }
                    }
                }
            }
        }
    }
}

fn build_sub_quad_or_line_path(
    factory: &ID2D1Factory1,
    start: PointF,
    end: PointF,
    ctrl: Option<PointF>,
    t0: f32,
    t1: f32,
) -> Option<ID2D1PathGeometry> {
    if t1 <= t0 + 1e-4 {
        return None;
    }
    let path = unsafe { factory.CreatePathGeometry().ok()? };
    let sink = unsafe { path.Open().ok()? };
    unsafe {
        match ctrl {
            None => {
                let p0 = eval_quad_or_line(start, end, None, t0);
                let p1 = eval_quad_or_line(start, end, None, t1);
                sink.BeginFigure(d2d_pt!(p0.x, p0.y), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(d2d_pt!(p1.x, p1.y));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            Some(c) => {
                // Exact de Casteljau sub-curve on [t0, t1]
                let p0 = eval_quad_or_line(start, end, Some(c), t0);
                let p1 = eval_quad_or_line(start, end, Some(c), t1);
                // Sub-curve control point via blossom B(t0, t1)
                let q0 = PointF::new(start.x + (c.x - start.x) * t0, start.y + (c.y - start.y) * t0);
                let q1 = PointF::new(c.x + (end.x - c.x) * t0, c.y + (end.y - c.y) * t0);
                let sub_c = PointF::new(q0.x + (q1.x - q0.x) * t1, q0.y + (q1.y - q0.y) * t1);
                sink.BeginFigure(d2d_pt!(p0.x, p0.y), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: d2d_pt!(sub_c.x, sub_c.y),
                    point2: d2d_pt!(p1.x, p1.y),
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
        }
        let _ = sink.Close();
    }
    Some(path.into())
}

// ============================================================================
// Tool #4: Serial Number (5 Formats × 5 Styles + Pointer Arrow + Note)
// ============================================================================

fn draw_serial_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    sn: &SerialNumberAnnotation,
    drop_shadow: bool,
) {
    if sn.opacity <= 0.001 {
        return;
    }
    let r = sn.radius.max(8.0);
    let c = sn.position;

    // 1. Optional tethered pointer wedge arrow (`sn.arrow_tip`)
    if let Some(tip) = sn.arrow_tip {
        let dist = c.distance_to(tip);
        if dist > r * 0.9 {
            let (ux, uy) = unit_vec(tip.x - c.x, tip.y - c.y);
            let (nx, ny) = (-uy, ux);
            let spread = match sn.arrow_size {
                SizeTier::Small => r * 0.34,
                SizeTier::Medium => r * 0.48,
                SizeTier::Large => r * 0.64,
            };
            let base = PointF::new(c.x + ux * (r * 0.55), c.y + uy * (r * 0.55));
            let poly = [
                tip,
                PointF::new(base.x + nx * spread, base.y + ny * spread),
                PointF::new(base.x - nx * spread, base.y - ny * spread),
            ];
            if let Some(geo) = build_polygon_path(factory, &poly) {
                unsafe {
                    d2d.FillGeometry(&geo, cache.brush(sn.color, sn.opacity), None);
                }
            }
        }
    }

    // 2. Subtle drop shadow under badge
    if drop_shadow && sn.style != SerialBadgeStyle::TextOnly && sn.opacity > 0.3 {
        let sh_b = cache.brush(RgbaColor::BLACK, 0.25 * sn.opacity);
        unsafe {
            match sn.style {
                SerialBadgeStyle::RoundedSquare => {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: c.x - r,
                            top: c.y - r + 2.0,
                            right: c.x + r,
                            bottom: c.y + r + 2.0,
                        },
                        radiusX: r * 0.42,
                        radiusY: r * 0.42,
                    };
                    d2d.FillRoundedRectangle(&rr, sh_b);
                }
                _ => {
                    let ell = D2D1_ELLIPSE {
                        point: d2d_pt!(c.x, c.y + 2.0),
                        radiusX: r + 0.5,
                        radiusY: r + 0.5,
                    };
                    d2d.FillEllipse(&ell, sh_b);
                }
            }
        }
    }

    // 3. Badge body (all 5 SerialBadgeStyles!)
    let fg_col = sn.foreground_color.unwrap_or_else(|| {
        match sn.style {
            SerialBadgeStyle::HollowCircle | SerialBadgeStyle::TextOnly => sn.color,
            _ => {
                let lum = 0.299 * sn.color.r as f32
                    + 0.587 * sn.color.g as f32
                    + 0.114 * sn.color.b as f32;
                if lum > 175.0 {
                    RgbaColor::rgb(20, 22, 28)
                } else {
                    RgbaColor::WHITE
                }
            }
        }
    });

    unsafe {
        let ell = D2D1_ELLIPSE {
            point: d2d_pt!(c.x, c.y),
            radiusX: r,
            radiusY: r,
        };
        match sn.style {
            SerialBadgeStyle::FilledCircle => {
                d2d.FillEllipse(&ell, cache.brush(sn.color, sn.opacity));
            }
            SerialBadgeStyle::OutlinedFilledCircle => {
                d2d.FillEllipse(&ell, cache.brush(RgbaColor::WHITE, sn.opacity));
                let inner = D2D1_ELLIPSE {
                    point: ell.point,
                    radiusX: (r - 2.2).max(2.0),
                    radiusY: (r - 2.2).max(2.0),
                };
                d2d.FillEllipse(&inner, cache.brush(sn.color, sn.opacity));
                d2d.DrawEllipse(&ell, cache.brush(sn.color, sn.opacity), 1.5, None);
            }
            SerialBadgeStyle::HollowCircle => {
                d2d.FillEllipse(&ell, cache.brush(RgbaColor::rgba(255, 255, 255, 210), sn.opacity));
                d2d.DrawEllipse(&ell, cache.brush(sn.color, sn.opacity), 2.4, None);
            }
            SerialBadgeStyle::TextOnly => {}
            SerialBadgeStyle::RoundedSquare => {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: c.x - r,
                        top: c.y - r,
                        right: c.x + r,
                        bottom: c.y + r,
                    },
                    radiusX: r * 0.42,
                    radiusY: r * 0.42,
                };
                d2d.FillRoundedRectangle(&rr, cache.brush(sn.color, sn.opacity));
            }
        }
    }

    // 4. Cached DirectWrite label & optional note
    let hash = hash_serial(sn);
    let (label_layout, label_metrics, note_opt) = match cache.annot_cache.get(&item_id) {
        Some(CachedGpuAnnotation::Serial {
            hash: h,
            label,
            label_metrics,
            note,
        }) if *h == hash => (label.clone(), *label_metrics, note.clone()),
        _ => {
            let label_str = format_serial_number(sn.number, sn.format);
            let tier_mult = match sn.text_size {
                SizeTier::Small => 0.86,
                SizeTier::Medium => 1.05,
                SizeTier::Large => 1.24,
            };
            let len_shrink = if label_str.chars().count() >= 3 {
                0.72
            } else if label_str.chars().count() == 2 {
                0.86
            } else {
                1.0
            };
            let font_sz = (r * tier_mult * len_shrink).clamp(9.0, 48.0);
            let Some(fmt) = cache.get_text_format(
                dwrite,
                "Segoe UI Variable Text",
                font_sz,
                DWRITE_FONT_WEIGHT_BOLD,
                false,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            ) else {
                return;
            };
            let wide: Vec<u16> = label_str.encode_utf16().collect();
            let Ok(layout) = (unsafe { dwrite.CreateTextLayout(&wide, &fmt, 200.0, 100.0) })
            else {
                return;
            };
            let mut lm = DWRITE_TEXT_METRICS::default();
            let _ = unsafe { layout.GetMetrics(&mut lm) };

            let note_built = sn.note.as_ref().and_then(|n| {
                if n.text.is_empty() {
                    return None;
                }
                let nfmt = cache.get_text_format(
                    dwrite,
                    "Microsoft YaHei UI",
                    (r * 0.95).clamp(12.0, 28.0),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    false,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                )?;
                let nw: Vec<u16> = n.text.encode_utf16().collect();
                let nl = unsafe { dwrite.CreateTextLayout(&nw, &nfmt, 480.0, 200.0).ok()? };
                let mut nm = DWRITE_TEXT_METRICS::default();
                let _ = unsafe { nl.GetMetrics(&mut nm) };
                Some((nl, nm))
            });

            if item_id != u64::MAX {
                cache.annot_cache.insert(
                    item_id,
                    CachedGpuAnnotation::Serial {
                        hash,
                        label: layout.clone(),
                        label_metrics: lm,
                        note: note_built.clone(),
                    },
                );
            }
            (layout, lm, note_built)
        }
    };

    let lx = c.x - label_metrics.widthIncludingTrailingWhitespace * 0.5;
    let ly = c.y - label_metrics.height * 0.5;
    unsafe {
        d2d.DrawTextLayout(
            d2d_pt!(lx, ly),
            &label_layout,
            cache.brush(fg_col, sn.opacity),
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }

    // 5. Optional tethered SerialNote + dashed guide line
    if let (Some(note), Some((nl, _))) = (&sn.note, &note_opt) {
        let nx = c.x + note.offset.x;
        let ny = c.y + note.offset.y;
        if note.show_guide_line {
            let dash = cache.get_ui_dash_style(factory, 4.0, 3.0);
            unsafe {
                d2d.DrawLine(
                    d2d_pt!(c.x, c.y),
                    d2d_pt!(nx, ny + 8.0),
                    cache.brush(sn.color, sn.opacity * 0.8),
                    1.4,
                    dash.as_deref(),
                );
            }
        }
        unsafe {
            if let Some((sw_n, scol)) = note.stroke {
                let off = sw_n.clamp(0.8, 3.0);
                let sb = cache.brush(scol, sn.opacity);
                for (dx, dy) in [
                    (-off, 0.0),
                    (off, 0.0),
                    (0.0, -off),
                    (0.0, off),
                    (-off * 0.7, -off * 0.7),
                    (off * 0.7, -off * 0.7),
                    (-off * 0.7, off * 0.7),
                    (off * 0.7, off * 0.7),
                ] {
                    d2d.DrawTextLayout(
                        d2d_pt!(nx + dx, ny + dy),
                        nl,
                        sb,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            }
            d2d.DrawTextLayout(
                d2d_pt!(nx, ny),
                nl,
                cache.brush(sn.color, sn.opacity),
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }
}

// ============================================================================
// Tool #5: Pencil (Quadratic Midpoint / Catmull-Rom Ink Path)
// ============================================================================

fn draw_pencil_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    is_preview: bool,
    p: &PencilAnnotation,
) {
    if p.points.is_empty() || p.opacity <= 0.001 {
        return;
    }
    let sw = p.stroke_width.max(1.0);
    if p.points.len() == 1 {
        let ell = D2D1_ELLIPSE {
            point: d2d_pt!(p.points[0].x, p.points[0].y),
            radiusX: sw * 0.5,
            radiusY: sw * 0.5,
        };
        unsafe {
            d2d.FillEllipse(&ell, cache.brush(p.color, p.opacity));
        }
        return;
    }

    let hash = hash_pencil(p);
    let path = if !is_preview {
        match cache.annot_cache.get(&item_id) {
            Some(CachedGpuAnnotation::Path { hash: h, geo }) if *h == hash => geo.clone(),
            _ => {
                let Some(built) = build_ink_path(factory, &p.points, p.smoothed) else {
                    return;
                };
                cache.annot_cache.insert(
                    item_id,
                    CachedGpuAnnotation::Path {
                        hash,
                        geo: built.clone(),
                    },
                );
                built
            }
        }
    } else {
        let Some(built) = build_ink_path(factory, &p.points, p.smoothed) else {
            return;
        };
        built
    };

    let stroke_style =
        cache.get_stroke_style(factory, p.dash, LineCapStyle::Round, LineJoinStyle::Round);
    let ss_ref: Option<&ID2D1StrokeStyle> = stroke_style.as_deref();

    unsafe {
        if p.opacity < 0.99 {
            // Single-layer uniform opacity avoids self-intersection alpha blobs!
            let bbox = points_bounds(&p.points, sw + 4.0);
            let br = rectf_to_d2d(bbox);
            push_layer_clipped(d2d, &br, None, p.opacity);
            d2d.DrawGeometry(&path, cache.brush(p.color, 1.0), sw, ss_ref);
            d2d.PopLayer();
        } else {
            d2d.DrawGeometry(&path, cache.brush(p.color, 1.0), sw, ss_ref);
        }
    }
}

/// Zero-copy live Pencil preview drawing smoothed interior points PLUS a crisp live segment
/// straight to the exact `live_tip` cursor pixel (zero EMA tip lag, zero `Vec<PointF>` clone!).
#[allow(clippy::too_many_arguments)]
fn draw_pencil_live_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    points: &[PointF],
    live_tip: PointF,
    smoothed: bool,
    dash: LineDashStyle,
    stroke_width: f32,
    color: RgbaColor,
    opacity: f32,
) {
    if points.is_empty() || opacity <= 0.001 {
        return;
    }
    let sw = stroke_width.max(1.0);
    if points.len() == 1 && points[0].distance_to(live_tip) < 0.5 {
        let ell = D2D1_ELLIPSE {
            point: d2d_pt!(live_tip.x, live_tip.y),
            radiusX: sw * 0.5,
            radiusY: sw * 0.5,
        };
        unsafe {
            d2d.FillEllipse(&ell, cache.brush(color, opacity));
        }
        return;
    }
    let Some(path) = build_ink_path_with_tip(factory, points, Some(live_tip), smoothed) else {
        return;
    };
    let stroke_style =
        cache.get_stroke_style(factory, dash, LineCapStyle::Round, LineJoinStyle::Round);
    let ss_ref: Option<&ID2D1StrokeStyle> = stroke_style.as_deref();
    unsafe {
        if opacity < 0.99 {
            let bbox = points_bounds_with_tip(points, Some(live_tip), sw + 4.0);
            let br = rectf_to_d2d(bbox);
            push_layer_clipped(d2d, &br, None, opacity);
            d2d.DrawGeometry(&path, cache.brush(color, 1.0), sw, ss_ref);
            d2d.PopLayer();
        } else {
            d2d.DrawGeometry(&path, cache.brush(color, 1.0), sw, ss_ref);
        }
    }
}

fn build_ink_path(
    factory: &ID2D1Factory1,
    points: &[PointF],
    smoothed: bool,
) -> Option<ID2D1PathGeometry> {
    build_ink_path_with_tip(factory, points, None, smoothed)
}

/// Build a smooth Direct2D ink path through `points` PLUS an optional crisp live segment straight
/// to `live_tip` (exact current cursor pixel) so freehand strokes NEVER trail behind the cursor!
fn build_ink_path_with_tip(
    factory: &ID2D1Factory1,
    points: &[PointF],
    live_tip: Option<PointF>,
    smoothed: bool,
) -> Option<ID2D1PathGeometry> {
    let has_distinct_tip = live_tip
        .is_some_and(|tip| points.last().is_none_or(|last| last.distance_to(tip) > 0.25));
    let eff_len = points.len() + usize::from(has_distinct_tip);
    if eff_len < 2 || points.is_empty() {
        return None;
    }
    let path = unsafe { factory.CreatePathGeometry().ok()? };
    let sink = unsafe { path.Open().ok()? };
    unsafe {
        sink.BeginFigure(d2d_pt!(points[0].x, points[0].y), D2D1_FIGURE_BEGIN_HOLLOW);
        if smoothed && points.len() >= 3 {
            // Quadratic midpoint Bezier ink smoothing for interior points
            for i in 1..(points.len() - 1) {
                let ctrl = points[i];
                let mid = points[i].midpoint(points[i + 1]);
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: d2d_pt!(ctrl.x, ctrl.y),
                    point2: d2d_pt!(mid.x, mid.y),
                });
            }
            let last = *points.last().unwrap();
            sink.AddLine(d2d_pt!(last.x, last.y));
        } else {
            for pt in &points[1..] {
                sink.AddLine(d2d_pt!(pt.x, pt.y));
            }
        }
        // Crisp zero-lag live tail connecting straight to exact current cursor pixel!
        if has_distinct_tip {
            if let Some(tip) = live_tip {
                sink.AddLine(d2d_pt!(tip.x, tip.y));
            }
        }
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        let _ = sink.Close();
    }
    Some(path.into())
}

// ============================================================================
// Tool #6: Highlighter (SemiTransparent & GPU Multiply Blend)
// ============================================================================

fn draw_highlighter_gpu(
    d2d: &ID2D1DeviceContext,
    cache: &MonitorRenderCache,
    item_id: AnnotationId,
    is_preview: bool,
    hl: &HighlighterAnnotation,
) {
    if hl.opacity <= 0.001 {
        return;
    }
    if hl.blend == HighlighterBlend::Multiply {
        if is_preview {
            if let (Some((_, dst_local, sub_rect)), Some((_, _, bmp))) = (
                cache.preview_multiply_roi.as_ref(),
                cache.preview_multiply_out_scratch.as_ref(),
            ) {
                unsafe {
                    d2d.DrawBitmap(
                        bmp,
                        Some(dst_local),
                        1.0,
                        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        Some(sub_rect),
                        None,
                    );
                }
                return;
            }
        } else if let Some(CachedGpuAnnotation::MultiplyRoi { src_rect, bmp, .. }) =
            cache.annot_cache.get(&item_id)
        {
            unsafe {
                d2d.DrawBitmap(
                    bmp,
                    Some(src_rect),
                    1.0,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                    None,
                );
            }
            return;
        }
    }
    // SemiTransparent (or fast fallback)
    let alpha = if hl.blend == HighlighterBlend::Multiply {
        (hl.opacity * 0.45).clamp(0.15, 0.55)
    } else {
        hl.opacity
    };
    let b = cache.brush(hl.color, alpha);
    unsafe {
        match hl.geometry {
            HighlighterGeometry::Line { start, end } => {
                d2d.DrawLine(
                    d2d_pt!(start.x, start.y),
                    d2d_pt!(end.x, end.y),
                    b,
                    hl.stroke_width.max(2.0),
                    None,
                );
            }
            HighlighterGeometry::Rect(r) => {
                d2d.FillRectangle(&rectf_to_d2d(r), b);
            }
        }
    }
}

// ============================================================================
// Tools #7 & #8: Mosaic, GaussianBlur, SmartErase & Auto-Mosaic
// ============================================================================

fn draw_mosaic_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    is_preview: bool,
    sel: PhysicalRect,
    m: &MosaicAnnotation,
) {
    let Some(mask_geo) = build_mosaic_region_geometry(factory, cache, item_id, is_preview, &m.region)
    else {
        return;
    };
    let Some(bbox) = mosaic_region_bbox(&m.region) else {
        return;
    };
    let bounds_d2d = rectf_to_d2d(bbox);
    let source_is_history = cache.history_override_bmp.is_some();

    match m.effect {
        MosaicEffect::SolidFill { color } => unsafe {
            d2d.FillGeometry(&mask_geo, cache.brush(color, 1.0), None);
        },
        MosaicEffect::Pixelate => {
            if let Some(tile) = cache
                .pixelate_tiles
                .get(&(m.strength, sel, source_is_history))
            {
                let sel_dst = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: sel.width as f32,
                    bottom: sel.height as f32,
                };
                unsafe {
                    push_layer_clipped(d2d, &bounds_d2d, Some(&mask_geo), 1.0);
                    d2d.DrawBitmap(
                        tile,
                        Some(&sel_dst),
                        1.0,
                        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        None,
                        None,
                    );
                    d2d.PopLayer();
                }
            }
        }
        MosaicEffect::GaussianBlur => {
            if is_preview {
                if let (Some((_, dst_local, sub_rect)), Some((_, _, bmp))) = (
                    cache.preview_blur_roi.as_ref(),
                    cache.preview_blur_scratch.as_ref(),
                ) {
                    unsafe {
                        push_layer_clipped(d2d, &bounds_d2d, Some(&mask_geo), 1.0);
                        d2d.DrawBitmap(
                            bmp,
                            Some(dst_local),
                            1.0,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            Some(sub_rect),
                            None,
                        );
                        d2d.PopLayer();
                    }
                }
            } else if let Some(CachedGpuAnnotation::BlurRoi { src_rect, bmp, .. }) =
                cache.annot_cache.get(&item_id)
            {
                unsafe {
                    push_layer_clipped(d2d, &bounds_d2d, Some(&mask_geo), 1.0);
                    d2d.DrawBitmap(
                        bmp,
                        Some(src_rect),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                    d2d.PopLayer();
                }
            }
        }
        MosaicEffect::SmartErase => {
            // Committed & async-inpainted tiny ROI tile ready? Draw in 0.008 ms!
            if !is_preview {
                if let Some((roi_dst, bmp)) = cache.inpaint_patches.get(&item_id) {
                    unsafe {
                        push_layer_clipped(d2d, &bounds_d2d, Some(&mask_geo), 1.0);
                        d2d.DrawBitmap(
                            bmp,
                            Some(roi_dst),
                            1.0,
                            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                            None,
                            None,
                        );
                        d2d.PopLayer();
                    }
                    return;
                }
            }
            // During live drag or while async worker is finishing (~5-12ms): violet GPU mask preview!
            unsafe {
                d2d.FillGeometry(
                    &mask_geo,
                    cache.brush(RgbaColor::rgb(168, 85, 247), 0.42),
                    None,
                );
                d2d.DrawGeometry(
                    &mask_geo,
                    cache.brush(RgbaColor::rgb(192, 132, 252), 0.85),
                    1.2,
                    None,
                );
            }
        }
    }

    // Crisp dual-contrast dashed outline ONLY while actively dragging out a `MosaicRegion::Rect`
    if is_preview
        && matches!(m.region, MosaicRegion::Rect { .. })
        && !matches!(m.effect, MosaicEffect::SmartErase)
    {
        let dash = cache.get_ui_dash_style(factory, 4.0, 3.0);
        unsafe {
            d2d.DrawGeometry(
                &mask_geo,
                cache.brush(RgbaColor::BLACK, 0.55),
                2.0,
                dash.as_deref(),
            );
            d2d.DrawGeometry(
                &mask_geo,
                cache.brush(RgbaColor::WHITE, 0.92),
                1.2,
                dash.as_deref(),
            );
        }
    }
}

/// Zero-copy live Mosaic brush stroke preview (connects straight to `live_tip`, uses scratch blur GPU bitmap!).
#[allow(clippy::too_many_arguments)]
fn draw_mosaic_brush_live_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    sel: PhysicalRect,
    points: &[PointF],
    live_tip: PointF,
    width: f32,
    effect: MosaicEffect,
    strength: u8,
) {
    if points.is_empty() {
        return;
    }
    let w = width.max(2.0);
    let mask_geo: ID2D1Geometry = if points.len() == 1 && points[0].distance_to(live_tip) < 0.5 {
        let ell = D2D1_ELLIPSE {
            point: d2d_pt!(live_tip.x, live_tip.y),
            radiusX: w * 0.5,
            radiusY: w * 0.5,
        };
        let Ok(eg) = (unsafe { factory.CreateEllipseGeometry(&ell) }) else {
            return;
        };
        let Ok(g) = eg.cast() else { return };
        g
    } else if let Some(widened) = build_widened_stroke_path_with_tip(factory, cache, points, Some(live_tip), w) {
        let Ok(g) = widened.cast() else { return };
        g
    } else {
        return;
    };
    let bbox = points_bounds_with_tip(points, Some(live_tip), w + 4.0);
    let bounds_d2d = rectf_to_d2d(bbox);
    let source_is_history = cache.history_override_bmp.is_some();
    match effect {
        MosaicEffect::SolidFill { color } => unsafe {
            d2d.FillGeometry(&mask_geo, cache.brush(color, 1.0), None);
        },
        MosaicEffect::Pixelate => {
            if let Some(tile) = cache
                .pixelate_tiles
                .get(&(strength, sel, source_is_history))
            {
                let sel_dst = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: sel.width as f32,
                    bottom: sel.height as f32,
                };
                unsafe {
                    push_layer_clipped(d2d, &bounds_d2d, Some(&mask_geo), 1.0);
                    d2d.DrawBitmap(
                        tile,
                        Some(&sel_dst),
                        1.0,
                        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        None,
                        None,
                    );
                    d2d.PopLayer();
                }
            }
        }
        MosaicEffect::GaussianBlur => {
            if let (Some((_, dst_local, sub_rect)), Some((_, _, bmp))) = (
                cache.preview_blur_roi.as_ref(),
                cache.preview_blur_scratch.as_ref(),
            ) {
                unsafe {
                    push_layer_clipped(d2d, &bounds_d2d, Some(&mask_geo), 1.0);
                    d2d.DrawBitmap(
                        bmp,
                        Some(dst_local),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        Some(sub_rect),
                        None,
                    );
                    d2d.PopLayer();
                }
            }
        }
        MosaicEffect::SmartErase => unsafe {
            d2d.FillGeometry(&mask_geo, cache.brush(RgbaColor::rgb(168, 85, 247), 0.42), None);
            d2d.DrawGeometry(&mask_geo, cache.brush(RgbaColor::rgb(192, 132, 252), 0.85), 1.2, None);
        },
    }
}

fn draw_auto_mosaic_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    is_preview: bool,
    sel: PhysicalRect,
    am: &AutoMosaicAnnotation,
) {
    let masked: Vec<RectF> = am
        .detections
        .iter()
        .filter(|d| d.masked && d.bounds.width >= 1.0 && d.bounds.height >= 1.0)
        .map(|d| d.bounds)
        .collect();
    if masked.is_empty() {
        return;
    }

    match am.effect {
        MosaicEffect::SolidFill { color } => {
            let b = cache.brush(color, 1.0);
            unsafe {
                for r in &masked {
                    d2d.FillRectangle(&rectf_to_d2d(*r), b);
                }
            }
        }
        MosaicEffect::Pixelate => {
            let source_is_history = cache.history_override_bmp.is_some();
            if let Some(tile) = cache
                .pixelate_tiles
                .get(&(am.strength, sel, source_is_history))
            {
                let sel_dst = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: sel.width as f32,
                    bottom: sel.height as f32,
                };
                unsafe {
                    for r in &masked {
                        let dr = rectf_to_d2d(*r);
                        d2d.PushAxisAlignedClip(&dr, D2D1_ANTIALIAS_MODE_ALIASED);
                        d2d.DrawBitmap(
                            tile,
                            Some(&sel_dst),
                            1.0,
                            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                            None,
                            None,
                        );
                        d2d.PopAxisAlignedClip();
                    }
                }
            }
        }
        MosaicEffect::GaussianBlur => {
            if is_preview {
                if let (Some((_, dst_local, sub_rect)), Some((_, _, bmp))) = (
                    cache.preview_blur_roi.as_ref(),
                    cache.preview_blur_scratch.as_ref(),
                ) {
                    unsafe {
                        for r in &masked {
                            let dr = rectf_to_d2d(*r);
                            d2d.PushAxisAlignedClip(&dr, D2D1_ANTIALIAS_MODE_ALIASED);
                            d2d.DrawBitmap(
                                bmp,
                                Some(dst_local),
                                1.0,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                Some(sub_rect),
                                None,
                            );
                            d2d.PopAxisAlignedClip();
                        }
                    }
                }
            } else if let Some(CachedGpuAnnotation::BlurRoi { src_rect, bmp, .. }) =
                cache.annot_cache.get(&item_id)
            {
                unsafe {
                    for r in &masked {
                        let dr = rectf_to_d2d(*r);
                        d2d.PushAxisAlignedClip(&dr, D2D1_ANTIALIAS_MODE_ALIASED);
                        d2d.DrawBitmap(
                            bmp,
                            Some(src_rect),
                            1.0,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        );
                        d2d.PopAxisAlignedClip();
                    }
                }
            }
        }
        MosaicEffect::SmartErase => {
            let _ = factory;
            if let Some((roi_dst, bmp)) = cache.inpaint_patches.get(&item_id) {
                unsafe {
                    for r in &masked {
                        let dr = rectf_to_d2d(*r);
                        d2d.PushAxisAlignedClip(&dr, D2D1_ANTIALIAS_MODE_ALIASED);
                        d2d.DrawBitmap(
                            bmp,
                            Some(roi_dst),
                            1.0,
                            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                            None,
                            None,
                        );
                        d2d.PopAxisAlignedClip();
                    }
                }
            } else {
                let b = cache.brush(RgbaColor::rgb(168, 85, 247), 0.42);
                unsafe {
                    for r in &masked {
                        d2d.FillRectangle(&rectf_to_d2d(*r), b);
                    }
                }
            }
        }
    }
}

fn build_mosaic_region_geometry(
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    is_preview: bool,
    region: &MosaicRegion,
) -> Option<ID2D1Geometry> {
    match region {
        MosaicRegion::Rect {
            bounds,
            corner_radius,
            rotation_deg,
        } => {
            if bounds.width < 0.5 || bounds.height < 0.5 {
                return None;
            }
            let r = corner_radius.clamp(0.0, bounds.width.min(bounds.height) * 0.5);
            let rr = D2D1_ROUNDED_RECT {
                rect: rectf_to_d2d(*bounds),
                radiusX: r,
                radiusY: r,
            };
            let base_geo = unsafe { factory.CreateRoundedRectangleGeometry(&rr).ok()? };
            if rotation_deg.abs() > 0.01 {
                let c = bounds.center();
                let xf = to_d2d_mat!(mat_rotate_around(*rotation_deg, c.x, c.y));
                let transformed = unsafe { factory.CreateTransformedGeometry(&base_geo, &xf).ok()? };
                transformed.cast::<ID2D1Geometry>().ok()
            } else {
                base_geo.cast::<ID2D1Geometry>().ok()
            }
        }
        MosaicRegion::BrushStroke { points, width } => {
            if points.is_empty() {
                return None;
            }
            let w = width.max(2.0);
            if points.len() == 1 {
                let ell = D2D1_ELLIPSE {
                    point: d2d_pt!(points[0].x, points[0].y),
                    radiusX: w * 0.5,
                    radiusY: w * 0.5,
                };
                return unsafe {
                    factory
                        .CreateEllipseGeometry(&ell)
                        .ok()?
                        .cast::<ID2D1Geometry>()
                        .ok()
                };
            }
            let h = hash_points_and_width(points, w);
            if !is_preview {
                if let Some(cached) = cache.widened_masks.get(&(item_id, h)) {
                    return cached.cast::<ID2D1Geometry>().ok();
                }
            }
            let widened = build_widened_stroke_path(factory, cache, points, w)?;
            if !is_preview {
                cache.widened_masks.insert((item_id, h), widened.clone());
            }
            widened.cast::<ID2D1Geometry>().ok()
        }
    }
}

fn build_widened_stroke_path(
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    points: &[PointF],
    width: f32,
) -> Option<ID2D1PathGeometry> {
    build_widened_stroke_path_with_tip(factory, cache, points, None, width)
}

fn build_widened_stroke_path_with_tip(
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    points: &[PointF],
    live_tip: Option<PointF>,
    width: f32,
) -> Option<ID2D1PathGeometry> {
    let raw = build_ink_path_with_tip(factory, points, live_tip, true)?;
    let round_style = cache.get_stroke_style(
        factory,
        LineDashStyle::Solid,
        LineCapStyle::Round,
        LineJoinStyle::Round,
    );
    let ss_ref: Option<&ID2D1StrokeStyle> = round_style.as_deref();
    let widened = unsafe { factory.CreatePathGeometry().ok()? };
    let sink = unsafe { widened.Open().ok()? };
    unsafe {
        // Non-zero winding keeps self-intersecting brush strokes (scrubbing back & forth) 100% solid!
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        let _ = raw.Widen(width.max(2.0), ss_ref, None, 0.5, &sink);
        let _ = sink.Close();
    }
    Some(widened.into())
}

// ============================================================================
// Tool #9: Text (DirectWrite IDWriteTextLayout + Caret + Selection + CJK IME!)
// ============================================================================

/// Build a DirectWrite `IDWriteTextLayout` for `t` (optionally splicing uncommitted `ime_comp_str`
/// at `cursor_utf16` with an underline!). Shared between GPU rendering and IME/hit-testing in `overlay.rs`.
pub fn build_text_annotation_layout(
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    t: &TextAnnotation,
    edit_info: Option<&InlineTextEditRenderInfo<'_>>,
) -> Option<(IDWriteTextLayout, DWRITE_TEXT_METRICS, usize)> {
    let family = if t.font_family.trim().is_empty() {
        "Microsoft YaHei UI"
    } else {
        t.font_family.as_str()
    };
    let weight = if t.bold {
        DWRITE_FONT_WEIGHT_BOLD
    } else {
        DWRITE_FONT_WEIGHT_NORMAL
    };
    let fmt = cache.get_text_format(
        dwrite,
        family,
        t.font_size.clamp(8.0, 144.0),
        weight,
        t.italic,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    )?;

    let mut utf16: Vec<u16> = t.text.encode_utf16().collect();
    let mut ime_range: Option<DWRITE_TEXT_RANGE> = None;
    let mut effective_caret = utf16.len();

    if let Some(info) = edit_info {
        let pos = info.cursor_utf16.min(utf16.len());
        if !info.ime_comp_str.is_empty() {
            let comp_u16: Vec<u16> = info.ime_comp_str.encode_utf16().collect();
            let comp_len = comp_u16.len();
            utf16.splice(pos..pos, comp_u16);
            ime_range = Some(DWRITE_TEXT_RANGE {
                startPosition: pos as u32,
                length: comp_len as u32,
            });
            effective_caret = pos + info.ime_comp_cursor.min(comp_len);
        } else {
            effective_caret = pos;
        }
    }

    let max_w = t.max_width.unwrap_or(4096.0).max(24.0);
    let layout = unsafe { dwrite.CreateTextLayout(&utf16, &fmt, max_w, 4096.0).ok()? };
    unsafe {
        let wrap = match (t.max_width.is_some(), t.wrap_mode) {
            (false, _) | (_, TextWrapMode::NoWrap) => DWRITE_WORD_WRAPPING_NO_WRAP,
            (true, TextWrapMode::Anywhere) => DWRITE_WORD_WRAPPING_CHARACTER,
            (true, TextWrapMode::WordOrAnywhere) => DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
        };
        let _ = layout.SetWordWrapping(wrap);
        if t.rtl {
            let _ = layout.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT);
        }
        if let Some(range) = ime_range {
            let _ = layout.SetUnderline(true, range);
        }
    }
    let mut metrics = DWRITE_TEXT_METRICS::default();
    unsafe {
        layout.GetMetrics(&mut metrics).ok()?;
    }
    Some((layout, metrics, effective_caret))
}

/// Query exact caret position `(x, y, height)` in text-layout-local coordinates via DirectWrite
/// `HitTestTextPosition`. Used both for rendering the blinking caret AND anchoring Windows IME!
pub fn query_text_caret_local(layout: &IDWriteTextLayout, caret_utf16: usize) -> (f32, f32, f32) {
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    let mut hm = DWRITE_HIT_TEST_METRICS::default();
    unsafe {
        if layout
            .HitTestTextPosition(caret_utf16 as u32, false, &mut cx, &mut cy, &mut hm)
            .is_ok()
        {
            return (cx, cy, hm.height.max(12.0));
        }
    }
    (0.0, 0.0, 18.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_text_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    sel_offset: Mat2D,
    t: &TextAnnotation,
    drop_shadow: bool,
    edit_info: Option<&InlineTextEditRenderInfo<'_>>,
) {
    let is_editing = edit_info.is_some();
    if t.text.is_empty() && !is_editing {
        return;
    }

    let (layout, metrics, effective_caret) = if let Some(info) = edit_info {
        let edit_hash = hash_text_edit(t, info);
        if let Some((cid, chash, ref lay, met, eff_c)) = cache.editing_text_cache {
            if cid == item_id && chash == edit_hash {
                (lay.clone(), met, eff_c)
            } else {
                let Some((lay, met, eff_c)) =
                    build_text_annotation_layout(dwrite, cache, t, edit_info)
                else {
                    return;
                };
                cache.editing_text_cache = Some((item_id, edit_hash, lay.clone(), met, eff_c));
                (lay, met, eff_c)
            }
        } else {
            let Some((lay, met, eff_c)) =
                build_text_annotation_layout(dwrite, cache, t, edit_info)
            else {
                return;
            };
            cache.editing_text_cache = Some((item_id, edit_hash, lay.clone(), met, eff_c));
            (lay, met, eff_c)
        }
    } else {
        let hash = hash_text(t);
        match cache.annot_cache.get(&item_id) {
            Some(CachedGpuAnnotation::Text {
                hash: h,
                layout,
                metrics,
            }) if *h == hash => (layout.clone(), *metrics, 0),
            _ => {
                let Some((layout, metrics, c)) =
                    build_text_annotation_layout(dwrite, cache, t, None)
                else {
                    return;
                };
                if item_id != u64::MAX {
                    cache.annot_cache.insert(
                        item_id,
                        CachedGpuAnnotation::Text {
                            hash,
                            layout: layout.clone(),
                            metrics,
                        },
                    );
                }
                (layout, metrics, c)
            }
        }
    };

    let tw = metrics
        .widthIncludingTrailingWhitespace
        .max(t.font_size * 0.5);
    let th = metrics.height.max(t.font_size * 1.2);
    let sc = t.scale.clamp(0.25, 8.0);
    let cx = t.position.x + tw * 0.5 * sc;
    let cy = t.position.y + th * 0.5 * sc;

    let mut local_xf = mat_scale_around(sc, sc, t.position.x, t.position.y);
    if t.rotation_deg.abs() > 0.01 {
        local_xf = mat_mul(local_xf, mat_rotate_around(t.rotation_deg, cx, cy));
    }
    let xf = mat_mul(local_xf, sel_offset);

    unsafe {
        d2d.SetTransform(&to_d2d_mat!(xf));

        // 1. Optional Callout pointer tail + Rounded Background pill
        if let Some(ref bg) = t.background {
            let pad = bg.padding.max(0.0);
            let box_r = D2D_RECT_F {
                left: t.position.x - pad,
                top: t.position.y - pad,
                right: t.position.x + tw + pad,
                bottom: t.position.y + th + pad,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect: box_r,
                radiusX: bg.corner_radius,
                radiusY: bg.corner_radius,
            };
            if let Some(tip) = t.callout_tip {
                let bc = PointF::new(
                    (box_r.left + box_r.right) * 0.5,
                    (box_r.top + box_r.bottom) * 0.5,
                );
                let (ux, uy) = unit_vec(tip.x - bc.x, tip.y - bc.y);
                let (nx, ny) = (-uy, ux);
                let tri = [
                    tip,
                    PointF::new(bc.x + nx * 9.0, bc.y + ny * 9.0),
                    PointF::new(bc.x - nx * 9.0, bc.y - ny * 9.0),
                ];
                if let Some(geo) = build_polygon_path(factory, &tri) {
                    d2d.FillGeometry(&geo, cache.brush(bg.color, bg.opacity), None);
                }
            }
            if drop_shadow {
                let sh_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: box_r.left,
                        top: box_r.top + 2.5,
                        right: box_r.right,
                        bottom: box_r.bottom + 2.5,
                    },
                    radiusX: bg.corner_radius,
                    radiusY: bg.corner_radius,
                };
                d2d.FillRoundedRectangle(&sh_rr, cache.brush(RgbaColor::BLACK, 0.25 * bg.opacity));
            }
            d2d.FillRoundedRectangle(&rr, cache.brush(bg.color, bg.opacity));
        }

        // 2. Selection highlight ranges (when actively editing with Shift+Arrows / Ctrl+A)
        if let Some(info) = edit_info {
            if let Some(anchor) = info.anchor_utf16 {
                let s0 = anchor.min(info.cursor_utf16);
                let s1 = anchor.max(info.cursor_utf16);
                if s1 > s0 {
                    let mut ranges = [DWRITE_HIT_TEST_METRICS::default(); 16];
                    let mut count = 0u32;
                    let _ = layout.HitTestTextRange(
                        s0 as u32,
                        (s1 - s0) as u32,
                        t.position.x,
                        t.position.y,
                        Some(&mut ranges),
                        &mut count,
                    );
                    let sel_b = cache.brush(RgbaColor::rgba(56, 152, 255, 92), 1.0);
                    for hm in ranges.iter().take((count as usize).min(ranges.len())) {
                        let r = D2D_RECT_F {
                            left: hm.left,
                            top: hm.top,
                            right: hm.left + hm.width,
                            bottom: hm.top + hm.height,
                        };
                        d2d.FillRectangle(&r, sel_b);
                    }
                }
            }
        }

        // 3. Optional TextStroke outline (8-directional crisp outline)
        let origin = d2d_pt!(t.position.x, t.position.y);
        if let Some(ref st) = t.stroke {
            let off = st.width.clamp(0.8, 4.0);
            let sb = cache.brush(st.color, 1.0);
            for (dx, dy) in [
                (-off, 0.0),
                (off, 0.0),
                (0.0, -off),
                (0.0, off),
                (-off * 0.72, -off * 0.72),
                (off * 0.72, -off * 0.72),
                (-off * 0.72, off * 0.72),
                (off * 0.72, off * 0.72),
            ] {
                d2d.DrawTextLayout(
                    d2d_pt!(t.position.x + dx, t.position.y + dy),
                    &layout,
                    sb,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }

        // 4. Primary DirectWrite text layout fill
        d2d.DrawTextLayout(
            origin,
            &layout,
            cache.brush(t.color, 1.0),
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );

        // 5. Exact DirectWrite blinking caret
        if let Some(info) = edit_info {
            if info.caret_visible {
                let (cx_l, cy_l, ch_l) = query_text_caret_local(&layout, effective_caret);
                let x = t.position.x + cx_l;
                let y0 = t.position.y + cy_l + 1.0;
                let y1 = t.position.y + cy_l + ch_l - 1.0;
                d2d.DrawLine(
                    d2d_pt!(x, y0),
                    d2d_pt!(x, y1),
                    cache.brush(RgbaColor::rgb(56, 152, 255), 1.0),
                    1.8,
                    None,
                );
            }
        }
    }
}

// ============================================================================
// Tool #10: Eraser (GPU Layer Clip Blit Restoring Original Pixels!)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_eraser_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    item_id: AnnotationId,
    is_preview: bool,
    frozen_bitmap: &ID2D1Bitmap1,
    sel: PhysicalRect,
    mon_origin: PhysicalPoint,
    er: &EraserAnnotation,
) {
    let (mask_geo, bbox) = match &er.region {
        EraserRegion::Rect(r) => {
            if r.width < 0.5 || r.height < 0.5 {
                return;
            }
            let dr = rectf_to_d2d(*r);
            let Ok(rg) = (unsafe { factory.CreateRectangleGeometry(&dr) }) else {
                return;
            };
            let Ok(g) = rg.cast::<ID2D1Geometry>() else {
                return;
            };
            (g, *r)
        }
        EraserRegion::BrushStroke { points, width } => {
            if points.is_empty() {
                return;
            }
            let w = width.max(2.0);
            let h = hash_points_and_width(points, w);
            let geo: ID2D1Geometry = if points.len() == 1 {
                let ell = D2D1_ELLIPSE {
                    point: d2d_pt!(points[0].x, points[0].y),
                    radiusX: w * 0.5,
                    radiusY: w * 0.5,
                };
                let Ok(eg) = (unsafe { factory.CreateEllipseGeometry(&ell) }) else {
                    return;
                };
                let Ok(g) = eg.cast() else { return };
                g
            } else if !is_preview {
                if let Some(cached) = cache.widened_masks.get(&(item_id, h)) {
                    let Ok(g) = cached.cast() else { return };
                    g
                } else if let Some(built) = build_widened_stroke_path(factory, cache, points, w) {
                    cache.widened_masks.insert((item_id, h), built.clone());
                    let Ok(g) = built.cast() else { return };
                    g
                } else {
                    return;
                }
            } else if let Some(built) = build_widened_stroke_path(factory, cache, points, w) {
                let Ok(g) = built.cast() else { return };
                g
            } else {
                return;
            };
            (geo, points_bounds(points, w + 4.0))
        }
    };

    let clip_bounds = rectf_to_d2d(bbox);
    let sel_dst = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: sel.width as f32,
        bottom: sel.height as f32,
    };

    unsafe {
        push_layer_clipped(d2d, &clip_bounds, Some(&mask_geo), 1.0);
        if let Some((_, ref hist_bmp)) = cache.history_override_bmp {
            d2d.DrawBitmap(
                hist_bmp,
                Some(&sel_dst),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
        } else {
            let src = to_local_rect(sel, mon_origin);
            d2d.DrawBitmap(
                frozen_bitmap,
                Some(&sel_dst),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                Some(&src),
                None,
            );
        }
        d2d.PopLayer();
    }
}

/// Zero-copy live Eraser brush stroke preview connecting straight to `live_tip`.
#[allow(clippy::too_many_arguments)]
fn draw_eraser_brush_live_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    frozen_bitmap: &ID2D1Bitmap1,
    sel: PhysicalRect,
    mon_origin: PhysicalPoint,
    points: &[PointF],
    live_tip: PointF,
    width: f32,
) {
    if points.is_empty() {
        return;
    }
    let w = width.max(2.0);
    let mask_geo: ID2D1Geometry = if points.len() == 1 && points[0].distance_to(live_tip) < 0.5 {
        let ell = D2D1_ELLIPSE {
            point: d2d_pt!(live_tip.x, live_tip.y),
            radiusX: w * 0.5,
            radiusY: w * 0.5,
        };
        let Ok(eg) = (unsafe { factory.CreateEllipseGeometry(&ell) }) else {
            return;
        };
        let Ok(g) = eg.cast() else { return };
        g
    } else if let Some(built) =
        build_widened_stroke_path_with_tip(factory, cache, points, Some(live_tip), w)
    {
        let Ok(g) = built.cast() else { return };
        g
    } else {
        return;
    };
    let bbox = points_bounds_with_tip(points, Some(live_tip), w + 4.0);
    let clip_bounds = rectf_to_d2d(bbox);
    let sel_dst = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: sel.width as f32,
        bottom: sel.height as f32,
    };
    unsafe {
        push_layer_clipped(d2d, &clip_bounds, Some(&mask_geo), 1.0);
        if let Some((_, ref hist_bmp)) = cache.history_override_bmp {
            d2d.DrawBitmap(
                hist_bmp,
                Some(&sel_dst),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
        } else {
            let src = to_local_rect(sel, mon_origin);
            d2d.DrawBitmap(
                frozen_bitmap,
                Some(&sel_dst),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                Some(&src),
                None,
            );
        }
        d2d.PopLayer();
    }
}

// ============================================================================
// Tool #11: Spotlight (GPU Cached Union + Exclusion Mask)
// ============================================================================

fn draw_spotlights_union_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    sel: PhysicalRect,
    spotlights: &[&SpotlightAnnotation],
) {
    if spotlights.is_empty() {
        return;
    }
    let hash = hash_spotlights(sel, spotlights);
    let (dim_geo, union_geo) = match &cache.spotlight_cache {
        Some((h, d, u)) if *h == hash => (d.clone(), u.clone()),
        _ => {
            let Some((d, u)) = build_spotlights_geometry(factory, sel, spotlights) else {
                return;
            };
            cache.spotlight_cache = Some((hash, d.clone(), u.clone()));
            (d, u)
        }
    };

    let mask_opacity = spotlights
        .last()
        .map(|s| s.mask_opacity)
        .unwrap_or(0.70)
        .clamp(0.05, 0.98);
    unsafe {
        d2d.FillGeometry(&dim_geo, cache.brush(RgbaColor::BLACK, mask_opacity), None);
        if let Some((bw, col)) = spotlights.iter().rev().find_map(|s| s.border) {
            d2d.DrawGeometry(&union_geo, cache.brush(col, 1.0), bw.max(1.0), None);
        }
    }
}

fn build_spotlights_geometry(
    factory: &ID2D1Factory1,
    sel: PhysicalRect,
    spotlights: &[&SpotlightAnnotation],
) -> Option<(ID2D1PathGeometry, ID2D1PathGeometry)> {
    let mut union_acc: Option<ID2D1Geometry> = None;
    unsafe {
        for sp in spotlights {
            if sp.bounds.width < 1.0 || sp.bounds.height < 1.0 {
                continue;
            }
            let sp_geo: ID2D1Geometry = match sp.shape {
                SpotlightShape::Rectangle => {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: rectf_to_d2d(sp.bounds),
                        radiusX: sp.corner_radius,
                        radiusY: sp.corner_radius,
                    };
                    factory
                        .CreateRoundedRectangleGeometry(&rr)
                        .ok()?
                        .cast()
                        .ok()?
                }
                SpotlightShape::Ellipse => {
                    let c = sp.bounds.center();
                    let ell = D2D1_ELLIPSE {
                        point: d2d_pt!(c.x, c.y),
                        radiusX: sp.bounds.width * 0.5,
                        radiusY: sp.bounds.height * 0.5,
                    };
                    factory.CreateEllipseGeometry(&ell).ok()?.cast().ok()?
                }
            };
            union_acc = match union_acc.take() {
                None => Some(sp_geo),
                Some(prev) => {
                    let out = factory.CreatePathGeometry().ok()?;
                    let sink = out.Open().ok()?;
                    let _ = prev.CombineWithGeometry(&sp_geo, D2D1_COMBINE_MODE_UNION, None, 0.25, &sink);
                    let _ = sink.Close();
                    Some(out.cast().ok()?)
                }
            };
        }
        let union_geo = union_acc?;
        let union_path = factory.CreatePathGeometry().ok()?;
        let usink = union_path.Open().ok()?;
        let _ = union_geo.Simplify(
            windows::Win32::Graphics::Direct2D::D2D1_GEOMETRY_SIMPLIFICATION_OPTION_CUBICS_AND_LINES,
            None,
            0.25,
            &usink,
        );
        let _ = usink.Close();

        let full_r = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: sel.width as f32,
            bottom: sel.height as f32,
        };
        let full_geo = factory.CreateRectangleGeometry(&full_r).ok()?;
        let dim_path = factory.CreatePathGeometry().ok()?;
        let dsink = dim_path.Open().ok()?;
        let _ = full_geo.CombineWithGeometry(
            &union_geo,
            D2D1_COMBINE_MODE_EXCLUDE,
            None,
            0.25,
            &dsink,
        );
        let _ = dsink.Close();
        Some((dim_path.into(), union_path.into()))
    }
}

// ============================================================================
// Tool #12: Magnifier Callout (Pure GPU DrawBitmap Crop & Zoom!)
// ============================================================================

fn draw_magnifier_callout_gpu(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    frozen_bitmap: &ID2D1Bitmap1,
    sel: PhysicalRect,
    mon_origin: PhysicalPoint,
    mc: &MagnifierCalloutAnnotation,
) {
    let db = mc.display_bounds;
    if db.width < 4.0 || db.height < 4.0 {
        return;
    }
    let lens_c = db.center();
    let zoom = mc.zoom.clamp(1.0, 8.0);
    let src_w = db.width / zoom;
    let src_h = db.height / zoom;

    // 1. Connector line / dot-line / shape frame
    if mc.connector != MagnifierConnector::Hidden {
        let cb = cache.brush(mc.border_color, 0.92);
        let bw = mc.border_width.clamp(1.0, 6.0);
        unsafe {
            match mc.connector {
                MagnifierConnector::Hidden => {}
                MagnifierConnector::Line => {
                    d2d.DrawLine(
                        d2d_pt!(mc.source_center.x, mc.source_center.y),
                        d2d_pt!(lens_c.x, lens_c.y),
                        cb,
                        bw * 0.85,
                        None,
                    );
                }
                MagnifierConnector::DotLine => {
                    let dot_style = cache.get_ui_dash_style(factory, 2.5, 4.0);
                    d2d.DrawLine(
                        d2d_pt!(mc.source_center.x, mc.source_center.y),
                        d2d_pt!(lens_c.x, lens_c.y),
                        cache.brush(mc.border_color, 0.92),
                        bw * 0.85,
                        dot_style.as_deref(),
                    );
                    let ell = D2D1_ELLIPSE {
                        point: d2d_pt!(mc.source_center.x, mc.source_center.y),
                        radiusX: 3.5,
                        radiusY: 3.5,
                    };
                    d2d.FillEllipse(&ell, cache.brush(mc.border_color, 1.0));
                }
                MagnifierConnector::ShapeFrame => {
                    let sbox = D2D_RECT_F {
                        left: mc.source_center.x - src_w * 0.5,
                        top: mc.source_center.y - src_h * 0.5,
                        right: mc.source_center.x + src_w * 0.5,
                        bottom: mc.source_center.y + src_h * 0.5,
                    };
                    d2d.DrawLine(
                        d2d_pt!(mc.source_center.x, mc.source_center.y),
                        d2d_pt!(lens_c.x, lens_c.y),
                        cb,
                        bw * 0.75,
                        None,
                    );
                    d2d.DrawRectangle(&sbox, cb, (bw * 0.8).max(1.2), None);
                }
            }
        }
    }

    // 2. Optional soft drop shadow under lens
    let dst_d2d = rectf_to_d2d(db);
    let clip_geo: Option<ID2D1Geometry> = unsafe {
        match mc.shape {
            MagnifierCalloutShape::Ellipse => {
                let ell = D2D1_ELLIPSE {
                    point: d2d_pt!(lens_c.x, lens_c.y),
                    radiusX: db.width * 0.5,
                    radiusY: db.height * 0.5,
                };
                if mc.shadow {
                    let sh = D2D1_ELLIPSE {
                        point: d2d_pt!(lens_c.x, lens_c.y + 4.0),
                        radiusX: db.width * 0.5 + 2.0,
                        radiusY: db.height * 0.5 + 2.0,
                    };
                    d2d.FillEllipse(&sh, cache.brush(RgbaColor::BLACK, 0.28));
                }
                factory.CreateEllipseGeometry(&ell).ok().and_then(|g| g.cast().ok())
            }
            MagnifierCalloutShape::Rectangle => {
                let rr = D2D1_ROUNDED_RECT {
                    rect: dst_d2d,
                    radiusX: mc.corner_radius,
                    radiusY: mc.corner_radius,
                };
                if mc.shadow {
                    let sh = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: dst_d2d.left - 1.5,
                            top: dst_d2d.top + 3.0,
                            right: dst_d2d.right + 1.5,
                            bottom: dst_d2d.bottom + 5.0,
                        },
                        radiusX: mc.corner_radius + 2.0,
                        radiusY: mc.corner_radius + 2.0,
                    };
                    d2d.FillRoundedRectangle(&sh, cache.brush(RgbaColor::BLACK, 0.28));
                }
                factory
                    .CreateRoundedRectangleGeometry(&rr)
                    .ok()
                    .and_then(|g| g.cast().ok())
            }
        }
    };

    let Some(geo) = clip_geo else {
        return;
    };

    // 3. Pure GPU crop-and-zoom blit directly from frozen_bitmap (or history_override_bmp)!
    let interp = if mc.anti_alias {
        D2D1_INTERPOLATION_MODE_LINEAR
    } else {
        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
    };
    unsafe {
        push_layer_clipped(d2d, &dst_d2d, Some(&geo), 1.0);
        if let Some((_, ref hist_bmp)) = cache.history_override_bmp {
            let src_r = D2D_RECT_F {
                left: (mc.source_center.x - src_w * 0.5).clamp(0.0, sel.width as f32),
                top: (mc.source_center.y - src_h * 0.5).clamp(0.0, sel.height as f32),
                right: (mc.source_center.x + src_w * 0.5).clamp(0.0, sel.width as f32),
                bottom: (mc.source_center.y + src_h * 0.5).clamp(0.0, sel.height as f32),
            };
            if src_r.right > src_r.left && src_r.bottom > src_r.top {
                d2d.DrawBitmap(hist_bmp, Some(&dst_d2d), 1.0, interp, Some(&src_r), None);
            }
        } else {
            let sx = mc.source_center.x + (sel.x - mon_origin.x) as f32;
            let sy = mc.source_center.y + (sel.y - mon_origin.y) as f32;
            let bmp_sz = frozen_bitmap.GetSize();
            let src_r = D2D_RECT_F {
                left: (sx - src_w * 0.5).clamp(0.0, bmp_sz.width),
                top: (sy - src_h * 0.5).clamp(0.0, bmp_sz.height),
                right: (sx + src_w * 0.5).clamp(0.0, bmp_sz.width),
                bottom: (sy + src_h * 0.5).clamp(0.0, bmp_sz.height),
            };
            if src_r.right > src_r.left && src_r.bottom > src_r.top {
                d2d.DrawBitmap(frozen_bitmap, Some(&dst_d2d), 1.0, interp, Some(&src_r), None);
            }
        }
        d2d.PopLayer();

        // 4. Crisp lens rim border
        d2d.DrawGeometry(
            &geo,
            cache.brush(mc.border_color, 1.0),
            mc.border_width.max(1.5),
            None,
        );
    }
}

// ============================================================================
// Tool #13: Watermark (Cached Stamp Bitmap + Wrap ID2D1BitmapBrush1!)
// ============================================================================

fn draw_watermark_gpu(
    d2d: &ID2D1DeviceContext,
    cache: &MonitorRenderCache,
    sel: PhysicalRect,
    wm: &WatermarkAnnotation,
) {
    let Some((_, ref stamp_bmp, ref tile_brush)) = cache.watermark_cache else {
        return;
    };
    let sw = sel.width as f32;
    let sh = sel.height as f32;
    unsafe {
        if wm.layout == WatermarkLayout::DiagonalTile {
            tile_brush.SetTransform(&to_d2d_mat!(mat_rotate_around(-30.0, sw * 0.5, sh * 0.5)));
            let full = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: sw,
                bottom: sh,
            };
            d2d.FillRectangle(&full, tile_brush);
        } else {
            let bsz = stamp_bmp.GetSize();
            let pad = 12.0;
            let x = match wm.layout {
                WatermarkLayout::TopLeft | WatermarkLayout::BottomLeft => pad,
                WatermarkLayout::TopCenter
                | WatermarkLayout::Center
                | WatermarkLayout::BottomCenter => (sw - bsz.width) * 0.5,
                WatermarkLayout::TopRight | WatermarkLayout::BottomRight => {
                    (sw - bsz.width - pad).max(pad)
                }
                WatermarkLayout::DiagonalTile => pad,
            };
            let y = match wm.layout {
                WatermarkLayout::TopLeft
                | WatermarkLayout::TopCenter
                | WatermarkLayout::TopRight => pad,
                WatermarkLayout::Center => (sh - bsz.height) * 0.5,
                WatermarkLayout::BottomLeft
                | WatermarkLayout::BottomCenter
                | WatermarkLayout::BottomRight => (sh - bsz.height - pad).max(pad),
                WatermarkLayout::DiagonalTile => pad,
            };
            let dst = D2D_RECT_F {
                left: x,
                top: y,
                right: x + bsz.width,
                bottom: y + bsz.height,
            };
            d2d.DrawBitmap(
                stamp_bmp,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
    }
}

// ============================================================================
// Live On-Cursor Brush Ring / Ghost Serial Badge & Transient Liquid Glass HUD Pill
// ============================================================================

/// Render the live true-scale dual-contrast cursor preview ring (or live ghost serial badge /
/// live `Aa` font size preview) centered right on the cursor inside the active selection!
#[allow(clippy::too_many_arguments)]
pub fn render_cursor_tool_preview_d2d(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    cursor_local: PointF,
    dpi_scale: f32,
    tool: AnnotationToolKind,
    style: &crate::toolbar::ActiveToolStyle,
    next_serial: u32,
    wheel_hud_active: bool,
) {
    let s = dpi_scale.clamp(1.0, 2.5);
    let col = style.current_color();
    let cx = cursor_local.x;
    let cy = cursor_local.y;

    match tool {
        AnnotationToolKind::Pencil
        | AnnotationToolKind::Highlighter
        | AnnotationToolKind::Eraser
        | AnnotationToolKind::Mosaic
            if tool != AnnotationToolKind::Mosaic || !style.mosaic_is_rect =>
        {
            let diameter = match tool {
                AnnotationToolKind::Pencil => style.stroke_width,
                AnnotationToolKind::Highlighter => style.highlighter_width,
                AnnotationToolKind::Eraser => style.eraser_width,
                AnnotationToolKind::Mosaic => style.mosaic_brush_width,
                _ => style.stroke_width,
            };
            let r = (diameter * 0.5).max(2.5);
            let outer_ell = D2D1_ELLIPSE {
                point: d2d_pt!(cx, cy),
                radiusX: r + 0.75 * s,
                radiusY: r + 0.75 * s,
            };
            let inner_ell = D2D1_ELLIPSE {
                point: d2d_pt!(cx, cy),
                radiusX: r,
                radiusY: r,
            };
            let dash = if tool == AnnotationToolKind::Eraser {
                cache.get_ui_dash_style(factory, 3.5, 3.0)
            } else {
                None
            };
            unsafe {
                // Soft interior tint so user immediately sees color/mode
                match tool {
                    AnnotationToolKind::Pencil => {
                        d2d.FillEllipse(&inner_ell, cache.brush(col, 0.16 * style.opacity));
                    }
                    AnnotationToolKind::Highlighter => {
                        d2d.FillEllipse(&inner_ell, cache.brush(col, 0.28 * style.opacity));
                    }
                    AnnotationToolKind::Mosaic => {
                        let tint = match style.mosaic_effect {
                            MosaicEffect::SolidFill { color } => (color, 0.24),
                            MosaicEffect::SmartErase => (RgbaColor::rgb(168, 85, 247), 0.22),
                            _ => (RgbaColor::WHITE, 0.14),
                        };
                        d2d.FillEllipse(&inner_ell, cache.brush(tint.0, tint.1));
                        // Subtle mosaic crosshair inside brush ring
                        if r >= 7.0 {
                            let h = r * 0.52;
                            let gb = cache.brush(RgbaColor::rgba(255, 255, 255, 120), 1.0);
                            d2d.DrawLine(d2d_pt!(cx - h, cy), d2d_pt!(cx + h, cy), gb, 1.0, None);
                            d2d.DrawLine(d2d_pt!(cx, cy - h), d2d_pt!(cx, cy + h), gb, 1.0, None);
                        }
                    }
                    _ => {}
                }
                // Dual-contrast rings (legible on pure white AND pure black!)
                d2d.DrawEllipse(
                    &outer_ell,
                    cache.brush(RgbaColor::BLACK, 0.72),
                    1.3 * s,
                    dash.as_deref(),
                );
                d2d.DrawEllipse(
                    &inner_ell,
                    cache.brush(RgbaColor::WHITE, 0.94),
                    1.2 * s,
                    dash.as_deref(),
                );
                // Center precision dot for large brushes
                if r >= 8.0 * s {
                    let dot = D2D1_ELLIPSE {
                        point: d2d_pt!(cx, cy),
                        radiusX: 1.5 * s,
                        radiusY: 1.5 * s,
                    };
                    d2d.FillEllipse(&dot, cache.brush(RgbaColor::BLACK, 0.8));
                    let dot_in = D2D1_ELLIPSE {
                        point: dot.point,
                        radiusX: 0.9 * s,
                        radiusY: 0.9 * s,
                    };
                    d2d.FillEllipse(&dot_in, cache.brush(RgbaColor::WHITE, 0.95));
                }
            }
        }
        AnnotationToolKind::Mosaic if style.mosaic_is_rect => {
            // Crisp dual-contrast mini dashed marquee badge beside cursor so Box-Drag mode is unmistakable!
            let dash = cache.get_ui_dash_style(factory, 2.4, 2.0);
            let bx = cx + 10.0 * s;
            let by = cy + 10.0 * s;
            let bw = 14.0 * s;
            let bh = 10.5 * s;
            let r_outer = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bx,
                    top: by,
                    right: bx + bw,
                    bottom: by + bh,
                },
                radiusX: 1.5 * s,
                radiusY: 1.5 * s,
            };
            unsafe {
                let tint = match style.mosaic_effect {
                    MosaicEffect::SolidFill { color } => (color, 0.45),
                    MosaicEffect::SmartErase => (RgbaColor::rgb(168, 85, 247), 0.32),
                    _ => (RgbaColor::WHITE, 0.22),
                };
                d2d.FillRoundedRectangle(&r_outer, cache.brush(tint.0, tint.1));
                d2d.DrawRoundedRectangle(
                    &r_outer,
                    cache.brush(RgbaColor::BLACK, 0.72),
                    2.0 * s,
                    dash.as_deref(),
                );
                d2d.DrawRoundedRectangle(
                    &r_outer,
                    cache.brush(RgbaColor::WHITE, 0.94),
                    1.1 * s,
                    dash.as_deref(),
                );
            }
        }
        AnnotationToolKind::SerialNumber => {
            // Live 65%-opacity ghost preview of the exact next serial badge!
            let ghost = SerialNumberAnnotation {
                position: cursor_local,
                number: next_serial,
                format: style.serial_format,
                style: style.serial_style,
                radius: style.serial_radius,
                color: col,
                foreground_color: style.serial_foreground,
                opacity: (style.opacity * 0.65).clamp(0.25, 0.72),
                arrow_tip: None,
                text_size: style.serial_text_size,
                arrow_size: style.serial_arrow_size,
                note: None,
            };
            draw_serial_gpu(d2d, factory, dwrite, cache, u64::MAX, &ghost, false);
        }
        AnnotationToolKind::Geometry
        | AnnotationToolKind::Arrow
        | AnnotationToolKind::Polyline => {
            if wheel_hud_active {
                let r = (style.stroke_width * 0.5).max(2.0);
                let ell = D2D1_ELLIPSE {
                    point: d2d_pt!(cx, cy),
                    radiusX: r,
                    radiusY: r,
                };
                let outer = D2D1_ELLIPSE {
                    point: ell.point,
                    radiusX: r + 1.0 * s,
                    radiusY: r + 1.0 * s,
                };
                unsafe {
                    d2d.FillEllipse(&ell, cache.brush(col, style.opacity * 0.85));
                    d2d.DrawEllipse(&outer, cache.brush(RgbaColor::BLACK, 0.70), 1.2 * s, None);
                    d2d.DrawEllipse(&ell, cache.brush(RgbaColor::WHITE, 0.92), 1.1 * s, None);
                }
            }
        }
        AnnotationToolKind::Text => {
            if wheel_hud_active {
                let family = if style.text_font_family.trim().is_empty() {
                    "Microsoft YaHei UI"
                } else {
                    style.text_font_family.as_str()
                };
                let weight = if style.text_bold {
                    DWRITE_FONT_WEIGHT_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                };
                if let Some(fmt) = cache.get_text_format(
                    dwrite,
                    family,
                    style.text_font_size,
                    weight,
                    style.text_italic,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                ) {
                    let gx = cx + 14.0 * s;
                    let gy = cy - style.text_font_size * 0.55;
                    let gr = D2D_RECT_F {
                        left: gx,
                        top: gy,
                        right: gx + style.text_font_size * 2.2,
                        bottom: gy + style.text_font_size * 1.4,
                    };
                    cache.draw_text_cached(d2d, "Aa", &fmt, &gr, col, 0.65);
                }
            }
        }
        _ => {}
    }
}

/// Render the sleek WinDeck Liquid Glass transient parameter HUD pill beside the cursor
/// (`"线宽 6 px"` / `"字号 20 pt"` / `"透明度 80%"` / `"强度 40%"` / `"倍率 2.0×"`).
#[allow(clippy::too_many_arguments)]
pub fn render_wheel_hud_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    hud: &WheelHudState,
    cursor_local: PointF,
    mon_w: f32,
    mon_h: f32,
    dpi_scale: f32,
    ring_radius: f32,
    dark: bool,
    accent: RgbaColor,
    now: Instant,
) {
    let Some((alpha, y_glide)) = hud.sample(now) else {
        return;
    };
    let s = dpi_scale.clamp(1.0, 2.5);
    let pill_h = 28.0 * s;
    let label_units: f32 = hud
        .label
        .chars()
        .map(|c| if c.is_ascii() { 0.62 } else { 1.05 })
        .sum();
    let val_units: f32 = hud
        .value_text
        .chars()
        .map(|c| if c.is_ascii() { 0.64 } else { 1.05 })
        .sum();
    let bar_w = if hud.show_progress { 38.0 * s } else { 0.0 };
    let extra_w = if hud.show_progress { 48.0 * s } else { 36.0 * s };
    let pill_w = ((label_units + val_units) * 11.5 * s + bar_w + extra_w)
        .clamp(112.0 * s, 280.0 * s);

    let off_x = (18.0 * s).max(ring_radius + 12.0 * s);
    let mut x = cursor_local.x + off_x;
    if x + pill_w > mon_w - 8.0 * s {
        x = (cursor_local.x - off_x - pill_w).max(8.0 * s);
    }
    let mut y = cursor_local.y - pill_h - 10.0 * s + y_glide * s;
    if y < 8.0 * s {
        y = (cursor_local.y + 18.0 * s + y_glide * s).min((mon_h - pill_h - 8.0 * s).max(8.0 * s));
    }

    let rect = D2D_RECT_F {
        left: x,
        top: y,
        right: x + pill_w,
        bottom: y + pill_h,
    };
    let rx = pill_h * 0.5;
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: rx,
        radiusY: rx,
    };

    let bg = if dark {
        RgbaColor::rgba(18, 21, 29, 232)
    } else {
        RgbaColor::rgba(250, 251, 254, 242)
    };
    let rim = if dark {
        RgbaColor::rgba(255, 255, 255, 42)
    } else {
        RgbaColor::rgba(15, 23, 42, 28)
    };
    let spec = if dark {
        RgbaColor::rgba(255, 255, 255, 72)
    } else {
        RgbaColor::rgba(255, 255, 255, 245)
    };
    let muted = if dark {
        RgbaColor::rgb(164, 174, 192)
    } else {
        RgbaColor::rgb(90, 100, 118)
    };
    let ink = if dark {
        RgbaColor::rgb(245, 247, 252)
    } else {
        RgbaColor::rgb(20, 24, 34)
    };
    let track_col = if dark {
        RgbaColor::rgba(255, 255, 255, 36)
    } else {
        RgbaColor::rgba(15, 23, 42, 28)
    };

    unsafe {
        // Multi-ring soft elevation shadow
        for (expand, dy, sh_a) in [(4.0, 4.0, 0.16), (2.0, 2.0, 0.24)] {
            let sh = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: rect.left - expand * s * 0.5,
                    top: rect.top + dy * s,
                    right: rect.right + expand * s * 0.5,
                    bottom: rect.bottom + dy * s + expand * s * 0.5,
                },
                radiusX: rx + expand * s * 0.3,
                radiusY: rx + expand * s * 0.3,
            };
            d2d.FillRoundedRectangle(&sh, cache.brush(RgbaColor::BLACK, sh_a * alpha));
        }

        // Glass pill base + border + specular top edge
        d2d.FillRoundedRectangle(&rr, cache.brush(bg, alpha));
        d2d.DrawRoundedRectangle(&rr, cache.brush(rim, alpha), 1.0, None);
        d2d.DrawLine(
            d2d_pt!(rect.left + rx, rect.top + 1.0),
            d2d_pt!(rect.right - rx, rect.top + 1.0),
            cache.brush(spec, alpha),
            1.0,
            None,
        );

        // 1. Active color / opacity dot
        let dot_cx = rect.left + 13.0 * s;
        let dot_cy = rect.top + pill_h * 0.5;
        let dot_ell = D2D1_ELLIPSE {
            point: d2d_pt!(dot_cx, dot_cy),
            radiusX: 4.0 * s,
            radiusY: 4.0 * s,
        };
        if hud.is_opacity_mode {
            d2d.FillEllipse(&dot_ell, cache.brush(RgbaColor::WHITE, 0.25 * alpha));
            d2d.FillEllipse(&dot_ell, cache.brush(hud.accent_color, hud.progress.max(0.15) * alpha));
            d2d.DrawEllipse(&dot_ell, cache.brush(RgbaColor::WHITE, 0.7 * alpha), 1.0, None);
        } else {
            d2d.FillEllipse(&dot_ell, cache.brush(hud.accent_color, alpha));
            d2d.DrawEllipse(&dot_ell, cache.brush(RgbaColor::WHITE, 0.35 * alpha), 0.9, None);
        }

        // 2. Micro progress bar (far right; hidden on mode-switch toast pills)
        if hud.show_progress {
            let bar_r = rect.right - 11.0 * s;
            let bar_l = bar_r - bar_w;
            let bar_h = 3.5 * s;
            let bar_t = dot_cy - bar_h * 0.5;
            let track_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bar_l,
                    top: bar_t,
                    right: bar_r,
                    bottom: bar_t + bar_h,
                },
                radiusX: bar_h * 0.5,
                radiusY: bar_h * 0.5,
            };
            d2d.FillRoundedRectangle(&track_rr, cache.brush(track_col, alpha));
            let fill_w = (bar_w * hud.progress.clamp(0.0, 1.0)).max(bar_h);
            let fill_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bar_l,
                    top: bar_t,
                    right: (bar_l + fill_w).min(bar_r),
                    bottom: bar_t + bar_h,
                },
                radiusX: bar_h * 0.5,
                radiusY: bar_h * 0.5,
            };
            d2d.FillRoundedRectangle(&fill_rr, cache.brush(accent, alpha));
        }
    }

    // 3. Label + Tabular Monospace (or Crisp CJK UI) Value
    let text_l = rect.left + 22.0 * s;
    let text_r = if hud.show_progress {
        rect.right - bar_w - 17.0 * s
    } else {
        rect.right - 12.0 * s
    };
    let label_w = if hud.label.is_empty() {
        0.0
    } else {
        (label_units * 11.0 * s + 6.0 * s).min((text_r - text_l) * 0.55)
    };
    if !hud.label.is_empty() {
        if let Some(lbl_fmt) = cache.get_text_format(
            dwrite,
            "Microsoft YaHei UI",
            11.0 * s,
            DWRITE_FONT_WEIGHT_MEDIUM,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        ) {
            let lr = D2D_RECT_F {
                left: text_l,
                top: rect.top,
                right: text_l + label_w,
                bottom: rect.bottom,
            };
            cache.draw_text_cached(d2d, hud.label, &lbl_fmt, &lr, muted, alpha);
        }
    }
    let val_font = if hud.value_text.is_ascii() {
        "Cascadia Mono"
    } else {
        "Microsoft YaHei UI"
    };
    if let Some(val_fmt) = cache.get_text_format(
        dwrite,
        val_font,
        11.5 * s,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        false,
        if hud.label.is_empty() {
            DWRITE_TEXT_ALIGNMENT_LEADING
        } else {
            DWRITE_TEXT_ALIGNMENT_TRAILING
        },
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) {
        let vr = D2D_RECT_F {
            left: text_l + label_w,
            top: rect.top,
            right: text_r,
            bottom: rect.bottom,
        };
        cache.draw_text_cached(d2d, &hud.value_text, &val_fmt, &vr, ink, alpha);
    }
}

// ============================================================================
// Internal Helpers & Hashing
// ============================================================================

#[inline]
fn rectf_to_d2d(r: RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

#[inline]
fn as_raw_bytes<T: Copy>(v: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((v as *const T).cast::<u8>(), std::mem::size_of::<T>()) }
}

unsafe fn push_layer_clipped(
    d2d: &ID2D1DeviceContext,
    bounds: &D2D_RECT_F,
    mask: Option<&ID2D1Geometry>,
    opacity: f32,
) {
    let mut params = D2D1_LAYER_PARAMETERS1 {
        contentBounds: *bounds,
        geometricMask: ManuallyDrop::new(mask.cloned()),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: to_d2d_mat!(mat_identity()),
        opacity,
        opacityBrush: ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
    };
    unsafe {
        d2d.PushLayer(&params, None);
        ManuallyDrop::drop(&mut params.geometricMask);
        ManuallyDrop::drop(&mut params.opacityBrush);
    }
}

fn build_polygon_path(factory: &ID2D1Factory1, pts: &[PointF]) -> Option<ID2D1PathGeometry> {
    if pts.len() < 3 {
        return None;
    }
    let path = unsafe { factory.CreatePathGeometry().ok()? };
    let sink = unsafe { path.Open().ok()? };
    unsafe {
        sink.BeginFigure(d2d_pt!(pts[0].x, pts[0].y), D2D1_FIGURE_BEGIN_FILLED);
        for p in &pts[1..] {
            sink.AddLine(d2d_pt!(p.x, p.y));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        let _ = sink.Close();
    }
    Some(path.into())
}

fn points_bounds(pts: &[PointF], pad: f32) -> RectF {
    if pts.is_empty() {
        return RectF::default();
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
    let half = pad * 0.5;
    RectF::new(
        min_x - half,
        min_y - half,
        (max_x - min_x) + pad,
        (max_y - min_y) + pad,
    )
}

fn mosaic_region_bbox(region: &MosaicRegion) -> Option<RectF> {
    match region {
        MosaicRegion::BrushStroke { points, width } => {
            if points.is_empty() {
                None
            } else {
                Some(points_bounds(points, width + 4.0))
            }
        }
        MosaicRegion::Rect {
            bounds,
            rotation_deg,
            ..
        } => {
            if bounds.width < 0.5 || bounds.height < 0.5 {
                return None;
            }
            if rotation_deg.abs() < 0.01 {
                Some(*bounds)
            } else {
                let c = bounds.center();
                let (s, cs) = rotation_deg.to_radians().sin_cos();
                let hw = bounds.width * 0.5;
                let hh = bounds.height * 0.5;
                let ex = (hw * cs).abs() + (hh * s).abs();
                let ey = (hw * s).abs() + (hh * cs).abs();
                Some(RectF::new(c.x - ex, c.y - ey, ex * 2.0, ey * 2.0))
            }
        }
    }
}

fn highlighter_bbox(hl: &HighlighterAnnotation) -> RectF {
    match hl.geometry {
        HighlighterGeometry::Line { start, end } => {
            points_bounds(&[start, end], hl.stroke_width + 4.0)
        }
        HighlighterGeometry::Rect(r) => r,
    }
}

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn hash_f32(h: &mut DefaultHasher, v: f32) {
    v.to_bits().hash(h);
}

fn hash_points(h: &mut DefaultHasher, pts: &[PointF]) {
    pts.len().hash(h);
    for p in pts {
        hash_f32(h, p.x);
        hash_f32(h, p.y);
    }
}

fn hash_points_and_width(pts: &[PointF], w: f32) -> u64 {
    let mut h = DefaultHasher::new();
    hash_points(&mut h, pts);
    hash_f32(&mut h, w);
    h.finish()
}

fn hash_polyline(p: &PolylineAnnotation) -> u64 {
    let mut h = DefaultHasher::new();
    hash_points(&mut h, &p.points);
    p.smooth_curve.hash(&mut h);
    p.filled_polygon.hash(&mut h);
    (p.dash == LineDashStyle::Wavy).hash(&mut h);
    hash_f32(&mut h, p.stroke_width);
    h.finish()
}

fn hash_pencil(p: &PencilAnnotation) -> u64 {
    let mut h = DefaultHasher::new();
    hash_points(&mut h, &p.points);
    p.smoothed.hash(&mut h);
    h.finish()
}

fn points_bounds_with_tip(pts: &[PointF], tip: Option<PointF>, pad: f32) -> RectF {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in pts.iter().chain(tip.iter()) {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    if !min_x.is_finite() {
        return RectF::default();
    }
    RectF::new(
        min_x - pad,
        min_y - pad,
        (max_x - min_x + pad * 2.0).max(1.0),
        (max_y - min_y + pad * 2.0).max(1.0),
    )
}

fn hash_text_edit(t: &TextAnnotation, info: &InlineTextEditRenderInfo<'_>) -> u64 {
    let mut h = DefaultHasher::new();
    hash_text(t).hash(&mut h);
    info.cursor_utf16.hash(&mut h);
    info.ime_comp_str.hash(&mut h);
    info.ime_comp_cursor.hash(&mut h);
    h.finish()
}

fn hash_preview_blur_brush(
    points: &[PointF],
    live_tip: PointF,
    width: f32,
    strength: u8,
    sel: PhysicalRect,
    is_hist: bool,
) -> u64 {
    let mut h = DefaultHasher::new();
    strength.hash(&mut h);
    sel.hash(&mut h);
    is_hist.hash(&mut h);
    hash_points(&mut h, points);
    hash_f32(&mut h, live_tip.x);
    hash_f32(&mut h, live_tip.y);
    hash_f32(&mut h, width);
    h.finish()
}

fn hash_text(t: &TextAnnotation) -> u64 {
    let mut h = DefaultHasher::new();
    t.text.hash(&mut h);
    t.font_family.hash(&mut h);
    hash_f32(&mut h, t.font_size);
    t.bold.hash(&mut h);
    t.italic.hash(&mut h);
    t.rtl.hash(&mut h);
    t.max_width.map(f32::to_bits).hash(&mut h);
    (t.wrap_mode as u8).hash(&mut h);
    h.finish()
}

fn hash_serial(sn: &SerialNumberAnnotation) -> u64 {
    let mut h = DefaultHasher::new();
    sn.number.hash(&mut h);
    (sn.format as u8).hash(&mut h);
    hash_f32(&mut h, sn.radius);
    (sn.text_size as u8).hash(&mut h);
    if let Some(ref n) = sn.note {
        n.text.hash(&mut h);
    }
    h.finish()
}

fn hash_mosaic_blur(m: &MosaicAnnotation, sel: PhysicalRect, is_hist: bool) -> u64 {
    let mut h = DefaultHasher::new();
    m.strength.hash(&mut h);
    sel.hash(&mut h);
    is_hist.hash(&mut h);
    match &m.region {
        MosaicRegion::BrushStroke { points, width } => {
            0u8.hash(&mut h);
            hash_points(&mut h, points);
            hash_f32(&mut h, *width);
        }
        MosaicRegion::Rect {
            bounds,
            corner_radius,
            rotation_deg,
        } => {
            1u8.hash(&mut h);
            hash_f32(&mut h, bounds.x);
            hash_f32(&mut h, bounds.y);
            hash_f32(&mut h, bounds.width);
            hash_f32(&mut h, bounds.height);
            hash_f32(&mut h, *corner_radius);
            hash_f32(&mut h, *rotation_deg);
        }
    }
    h.finish()
}

fn hash_auto_mosaic_blur(am: &AutoMosaicAnnotation, sel: PhysicalRect, is_hist: bool) -> u64 {
    let mut h = DefaultHasher::new();
    am.strength.hash(&mut h);
    sel.hash(&mut h);
    is_hist.hash(&mut h);
    for d in &am.detections {
        if d.masked {
            d.id.hash(&mut h);
            hash_f32(&mut h, d.bounds.x);
            hash_f32(&mut h, d.bounds.y);
            hash_f32(&mut h, d.bounds.width);
            hash_f32(&mut h, d.bounds.height);
        }
    }
    h.finish()
}

fn hash_highlighter(hl: &HighlighterAnnotation, sel: PhysicalRect, is_hist: bool) -> u64 {
    let mut h = DefaultHasher::new();
    sel.hash(&mut h);
    is_hist.hash(&mut h);
    hl.color.hash(&mut h);
    hash_f32(&mut h, hl.opacity);
    hash_f32(&mut h, hl.stroke_width);
    match hl.geometry {
        HighlighterGeometry::Line { start, end } => {
            0u8.hash(&mut h);
            hash_f32(&mut h, start.x);
            hash_f32(&mut h, start.y);
            hash_f32(&mut h, end.x);
            hash_f32(&mut h, end.y);
        }
        HighlighterGeometry::Rect(r) => {
            1u8.hash(&mut h);
            hash_f32(&mut h, r.x);
            hash_f32(&mut h, r.y);
            hash_f32(&mut h, r.width);
            hash_f32(&mut h, r.height);
        }
    }
    h.finish()
}

fn hash_spotlights(sel: PhysicalRect, spotlights: &[&SpotlightAnnotation]) -> u64 {
    let mut h = DefaultHasher::new();
    sel.hash(&mut h);
    spotlights.len().hash(&mut h);
    for sp in spotlights {
        hash_f32(&mut h, sp.bounds.x);
        hash_f32(&mut h, sp.bounds.y);
        hash_f32(&mut h, sp.bounds.width);
        hash_f32(&mut h, sp.bounds.height);
        (sp.shape as u8).hash(&mut h);
        hash_f32(&mut h, sp.corner_radius);
    }
    h.finish()
}

fn hash_watermark(wm: &WatermarkAnnotation) -> u64 {
    let mut h = DefaultHasher::new();
    wm.text_template.hash(&mut h);
    (wm.layout as u8).hash(&mut h);
    wm.opacity_percent.hash(&mut h);
    hash_f32(&mut h, wm.font_size);
    wm.tile_spacing.hash(&mut h);
    wm.color.hash(&mut h);
    wm.auto_contrast_stroke.hash(&mut h);
    wm.font_family.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_ctx::GpuContext;
    use crate::toolbar::{
        render_magnifier_loupe_d2d_cached, render_toolbar_and_infobar_d2d_cached, ActiveToolStyle,
        LoupeQuadrant, ToolbarComputeParams, ToolbarLayout,
    };
    use core_types::annotation::{
        ArrowComment, PrivacyDetection, PrivacyKind, SerialNote, SerialNumberFormat,
        TextBackground, TextStroke,
    };
    use core_types::config::{AppConfig, MagnifierSettings, ThemeMode};
    use core_types::geometry::{
        AnchorDisplayMode, CaptureShapeMode, DisplayUnit, RegionBoolOp, VirtualDesktop,
    };

    #[test]
    fn loupe_reuses_brush_and_translated_edge_clip() -> windows::core::Result<()> {
        use windows::Win32::Graphics::Direct2D::{
            D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ,
        };

        let mut gpu = GpuContext::new_lazy();
        gpu.ensure_initialized().unwrap();
        let d2d = gpu.d2d1_context().unwrap();
        let factory = gpu.d2d1_factory().unwrap();
        let dwrite = gpu.dwrite_factory().unwrap();
        let mut cache = MonitorRenderCache::new(d2d)?;
        let size = D2D_SIZE_U { width: 640, height: 512 };
        let bounds = PhysicalRect::new(0, 0, size.width, size.height);
        let mut props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        // Isolated red source pixels on blue make a one-cell sampling error visible.
        let mut pixels = vec![[255u8, 0, 0, 255]; (size.width * size.height) as usize];
        for x in [0, 1, 64, 128] {
            pixels[64 * size.width as usize + x] = [0, 0, 255, 255];
        }
        unsafe {
            let frozen = d2d.CreateBitmap(size, Some(pixels.as_ptr().cast()), size.width * 4, &props)?;
            props.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
            props.bitmapOptions = D2D1_BITMAP_OPTIONS_TARGET;
            let target = d2d.CreateBitmap(size, None, 0, &props)?;
            props.bitmapOptions = D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;
            let staging = d2d.CreateBitmap(size, None, 0, &props)?;
            let inside = PhysicalRect::new(61, 61, 7, 7);
            let render = |cache: &mut MonitorRenderCache,
                          x: i32,
                          scale: f32,
                          selection: PhysicalRect,
                          smooth_scaling: bool| -> windows::core::Result<()> {
                let mag = MagnifierSettings {
                    zoom_factor: 12,
                    show_grid: true,
                    show_crosshair: true,
                    show_capture_border: true,
                    show_capture_handles: true,
                    smooth_scaling,
                    ..Default::default()
                };
                d2d.SetTarget(&target);
                d2d.BeginDraw();
                d2d.Clear(Some(&d2d_color(RgbaColor::BLACK, 1.0)));
                render_magnifier_loupe_d2d_cached(
                    d2d, factory, dwrite, cache, bounds.origin(), bounds, PhysicalPoint::new(x, 64),
                    &frozen, selection, AnchorDisplayMode::EightWay, RgbaColor::WHITE,
                    ThemeMode::Dark, &mag, "", RgbaColor::BLACK, "", scale,
                    &mut LoupeQuadrant::default(), &[],
                );
                d2d.EndDraw(None, None)?;
                d2d.SetTarget(None);
                staging.CopyFromBitmap(None, &target, None)?;
                let mapped = staging.Map(D2D1_MAP_OPTIONS_READ)?;
                let pixel = |x: usize, y: usize| {
                    assert!(x < size.width as usize && y < size.height as usize);
                    mapped.bits.add(y * mapped.pitch as usize + x * 4).cast::<[u8; 4]>().read()
                };
                // Lower-right quadrant, 20 DIP offset, 12/7 DIP horizontal/vertical bezel.
                let left = x as usize + (32.0 * scale) as usize;
                let top = 64 + (27.0 * scale) as usize;
                let half = (90.0 * scale) as usize;
                let center = pixel(left + half, top + half);
                let corner = pixel(left, top);
                let outside = pixel(left + half / 2, top + half + 3);
                // Neither source color has green. Probe the white overlays at 12x, 96 DPI.
                let [grid, crosshair, border, handle] = [(12, 9), (20, 90), (48, 57), (49, 49)]
                    .map(|(dx, dy)| pixel(left + dx, top + dy)[1]);
                staging.Unmap()?;
                if selection == inside {
                    assert!((1..=36).contains(&grid), "grid {grid}");
                    assert!(crosshair > 50, "crosshair {crosshair}");
                    assert!(border > 100, "border {border}");
                    assert_eq!(handle, 255, "white handle interior");
                }
                if smooth_scaling {
                    // Half a destination pixel from the red texel center at 18 px per cell.
                    assert!(center[0] > 0 && center[2] > 240, "linear sample {center:?}");
                } else {
                    assert_eq!(center, [0, 0, 255, 255]);
                }
                assert!(corner[0] < 100, "rounded corner must show the bezel");
                if x == 0 {
                    assert_eq!(outside, [20, 14, 12, 255], "monitor edge backdrop");
                }
                Ok(())
            };
            let empty = PhysicalRect::default();
            render(&mut cache, 64, 1.0, inside, false)?;
            let brush = cache.loupe_brush.as_ref().unwrap().1.clone();
            render(&mut cache, 128, 1.5, empty, true)?;
            assert_eq!(cache.loupe_brush.as_ref().unwrap().1, brush);
            assert!(cache.loupe_clip.is_none());

            // At 12×, the top-left handle is centered exactly on the viewport corner.
            let crossing = PhysicalRect::new(57, 57, 15, 15);
            render(&mut cache, 64, 1.0, crossing, false)?;
            let clip = cache.loupe_clip.as_ref().unwrap().2.clone();
            render(&mut cache, 0, 1.0, empty, false)?;
            render(&mut cache, 1, 1.0, empty, false)?;
            assert_eq!(cache.loupe_clip.as_ref().unwrap().2, clip);
            render(&mut cache, 1, 1.5, empty, false)?;
            assert_ne!(cache.loupe_clip.as_ref().unwrap().2, clip);
            cache.clear_bitmap_dependent_caches();
            assert!(cache.loupe_brush.is_none());
        }
        Ok(())
    }

    /// End-to-end live Direct2D 1.1 GPU render smoke test executing ALL 13 annotation tools,
    /// cached offscreen pixelate/blur/multiply/watermark passes, Liquid Glass floating toolbar,
    /// GPU Magnifier Loupe, live cursor brush ring, and transient Wheel HUD pill directly onto
    /// a real offscreen `ID2D1Bitmap1` render target!
    #[test]
    fn gpu_direct2d_all_13_annotations_and_liquid_glass_hud_render_smoke() {
        let mut gpu = GpuContext::new_lazy();
        gpu.ensure_initialized()
            .expect("GpuContext must initialize on Windows host");
        let d2d = gpu.d2d1_context().unwrap().clone();
        let factory = gpu.d2d1_factory().unwrap().clone();
        let dwrite = gpu.dwrite_factory().unwrap().clone();

        let w = 640u32;
        let h = 480u32;
        let mon = MonitorInfo {
            id: 1,
            device_name: r"\\.\DISPLAY1".into(),
            adapter_index: 0,
            output_index: 0,
            bounds: PhysicalRect::new(0, 0, w, h),
            work_area: PhysicalRect::new(0, 0, w, h),
            dpi_x: 96,
            dpi_y: 96,
            is_primary: true,
            is_hdr: false,
            refresh_hz: 60,
        };
        let desktop = VirtualDesktop::from_monitors(vec![mon.clone()]);
        let sel = PhysicalRect::new(40, 40, 520, 360);

        // Create offscreen D2D1 render target + frozen desktop bitmap
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: ManuallyDrop::new(None),
        };
        let target_bmp = unsafe {
            d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &target_props)
                .expect("CreateBitmap(target)")
        };
        let frozen_frame = RgbaFrame::new_solid(w, h, RgbaColor::rgb(42, 58, 84));
        let frozen_bmp =
            upload_rgba_to_d2d_bitmap(&d2d, &frozen_frame).expect("upload frozen bitmap");
        let mut cache = MonitorRenderCache::new(&d2d).expect("MonitorRenderCache::new");

        // Build scene containing ALL 13 annotation tools!
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Geometry(GeometryAnnotation {
            shape: GeometryShape::Rectangle {
                corner_radius: 10.0,
            },
            bounds: RectF::new(12.0, 12.0, 120.0, 80.0),
            stroke_width: 4.0,
            color: RgbaColor::rgb(239, 68, 68),
            opacity: 0.9,
            filled: false,
            dash: LineDashStyle::Dash,
            rotation_deg: 12.0,
        }));
        scene.push(AnnotationKind::Geometry(GeometryAnnotation {
            shape: GeometryShape::Ellipse {
                start_deg: 0.0,
                sweep_deg: 220.0,
                inner_ratio: 0.5,
            },
            bounds: RectF::new(150.0, 16.0, 90.0, 90.0),
            stroke_width: 3.0,
            color: RgbaColor::rgb(59, 130, 246),
            opacity: 0.85,
            filled: true,
            dash: LineDashStyle::Solid,
            rotation_deg: 0.0,
        }));
        scene.push(AnnotationKind::Polyline(PolylineAnnotation {
            points: vec![
                PointF::new(20.0, 130.0),
                PointF::new(70.0, 160.0),
                PointF::new(130.0, 125.0),
            ],
            stroke_width: 3.0,
            color: RgbaColor::rgb(16, 185, 129),
            opacity: 1.0,
            dash: LineDashStyle::Wavy,
            cap: LineCapStyle::Round,
            join: LineJoinStyle::Round,
            start_marker: EndpointMarker::Dot,
            end_marker: EndpointMarker::Arrow,
            smooth_curve: true,
            filled_polygon: false,
        }));
        scene.push(AnnotationKind::Arrow(ArrowAnnotation {
            start: PointF::new(160.0, 140.0),
            end: PointF::new(300.0, 180.0),
            bend_control: Some(PointF::new(230.0, 110.0)),
            shape: ArrowShape::TaperedFilled,
            stroke_width: 4.0,
            color: RgbaColor::rgb(245, 158, 11),
            opacity: 1.0,
            dash: LineDashStyle::Solid,
            comment: Some(ArrowComment {
                text: "GPU箭头".into(),
                orientation: ArrowCommentOrientation::Horizontal,
                font_family: "Microsoft YaHei UI".into(),
                font_size: Some(13.0),
                bold: true,
                italic: false,
                text_color: RgbaColor::WHITE,
                background: Some(RgbaColor::rgb(24, 28, 36)),
            }),
        }));
        scene.push(AnnotationKind::SerialNumber(SerialNumberAnnotation {
            position: PointF::new(340.0, 70.0),
            number: 1,
            format: SerialNumberFormat::Arabic,
            style: SerialBadgeStyle::FilledCircle,
            radius: 15.0,
            text_size: SizeTier::Medium,
            arrow_size: SizeTier::Medium,
            color: RgbaColor::rgb(239, 68, 68),
            foreground_color: None,
            opacity: 1.0,
            arrow_tip: Some(PointF::new(380.0, 95.0)),
            note: Some(SerialNote {
                text: "步骤说明".into(),
                offset: PointF::new(28.0, -14.0),
                show_guide_line: true,
                stroke: Some((1.5, RgbaColor::WHITE)),
            }),
        }));
        scene.push(AnnotationKind::Pencil(PencilAnnotation {
            points: vec![
                PointF::new(20.0, 210.0),
                PointF::new(45.0, 225.0),
                PointF::new(80.0, 200.0),
                PointF::new(115.0, 235.0),
            ],
            stroke_width: 4.0,
            color: RgbaColor::rgb(168, 85, 247),
            opacity: 1.0,
            dash: LineDashStyle::Solid,
            smoothed: true,
        }));
        scene.push(AnnotationKind::Highlighter(HighlighterAnnotation {
            geometry: HighlighterGeometry::Line {
                start: PointF::new(140.0, 220.0),
                end: PointF::new(280.0, 220.0),
            },
            blend: HighlighterBlend::Multiply,
            stroke_width: 18.0,
            color: RgbaColor::rgb(255, 230, 0),
            opacity: 0.55,
        }));
        scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::Rect {
                bounds: RectF::new(20.0, 250.0, 90.0, 50.0),
                corner_radius: 4.0,
                rotation_deg: 0.0,
            },
            effect: MosaicEffect::Pixelate,
            strength: 40,
        }));
        scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::BrushStroke {
                points: vec![PointF::new(130.0, 270.0), PointF::new(210.0, 285.0)],
                width: 24.0,
            },
            effect: MosaicEffect::GaussianBlur,
            strength: 35,
        }));
        scene.push(AnnotationKind::AutoMosaic(AutoMosaicAnnotation {
            detections: vec![PrivacyDetection {
                id: 1,
                kind: PrivacyKind::Phone,
                bounds: RectF::new(230.0, 255.0, 80.0, 24.0),
                masked: true,
                group_key: Some("phone_1".into()),
            }],
            effect: MosaicEffect::Pixelate,
            strength: 45,
            sync_similar: true,
        }));
        let tid = scene.push(AnnotationKind::Text(TextAnnotation {
            position: PointF::new(340.0, 150.0),
            max_width: Some(150.0),
            text: "Hello 中文".into(),
            font_family: "Microsoft YaHei UI".into(),
            font_size: 18.0,
            bold: true,
            italic: false,
            rtl: false,
            color: RgbaColor::WHITE,
            stroke: Some(TextStroke {
                color: RgbaColor::BLACK,
                width: 1.5,
            }),
            background: Some(TextBackground {
                color: RgbaColor::rgba(18, 22, 30, 220),
                opacity: 0.85,
                corner_radius: 6.0,
                padding: 6.0,
            }),
            callout_tip: Some(PointF::new(320.0, 190.0)),
            rotation_deg: 0.0,
            scale: 1.0,
            wrap_mode: TextWrapMode::WordOrAnywhere,
        }));
        scene.push(AnnotationKind::Eraser(EraserAnnotation {
            region: EraserRegion::BrushStroke {
                points: vec![PointF::new(35.0, 260.0), PointF::new(65.0, 280.0)],
                width: 12.0,
            },
            secondary_editable: false,
        }));
        scene.push(AnnotationKind::Spotlight(SpotlightAnnotation {
            bounds: RectF::new(330.0, 220.0, 140.0, 90.0),
            shape: SpotlightShape::Rectangle,
            corner_radius: 8.0,
            mask_opacity: 0.6,
            border: Some((2.0, RgbaColor::WHITE)),
        }));
        scene.push(AnnotationKind::MagnifierCallout(MagnifierCalloutAnnotation {
            source_center: PointF::new(80.0, 80.0),
            display_bounds: RectF::new(410.0, 20.0, 90.0, 90.0),
            zoom: 2.5,
            shape: MagnifierCalloutShape::Ellipse,
            corner_radius: 8.0,
            filter_annotations: true,
            anti_alias: false,
            shadow: true,
            connector: MagnifierConnector::Line,
            border_color: RgbaColor::WHITE,
            border_width: 2.0,
        }));
        scene.push(AnnotationKind::Watermark(WatermarkAnnotation {
            text_template: "SwiftPin $yyyy$".into(),
            layout: WatermarkLayout::DiagonalTile,
            opacity_percent: 25,
            font_size: 16.0,
            tile_spacing: 24,
            color: RgbaColor::WHITE,
            auto_contrast_stroke: true,
            font_family: "Microsoft YaHei UI".into(),
        }));

        let edit_info = InlineTextEditRenderInfo {
            editing_id: tid,
            cursor_utf16: 6,
            anchor_utf16: Some(0),
            caret_visible: true,
            ime_comp_str: "测试",
            ime_comp_cursor: 2,
        };

        let cfg = AppConfig::default();
        let mut style = ActiveToolStyle::from_config(&cfg);
        style.active_tool = Some(AnnotationToolKind::Pencil);
        let layout = ToolbarLayout::compute_full(
            sel,
            &desktop,
            &style,
            ToolbarComputeParams {
                can_undo: true,
                can_redo: false,
                show_toolbar: true,
                show_secondary: true,
                show_info_bar: true,
                dpi_scale: 1.0,
                icon_size: SizeTier::Medium,
                toolbar_modules: cfg.screenshot.toolbar_modules.clone(),
                display_unit: DisplayUnit::Px,
                corner_radius: 8,
                frame_effect: None,
                capture_mode: CaptureShapeMode::Rectangle,
                bool_op: RegionBoolOp::Add,
                editing_dims: false,
                editing_watermark: false,
            },
        );
        let hud = WheelHudState::new(
            "线宽",
            "6 px".into(),
            0.35,
            RgbaColor::rgb(239, 68, 68),
            false,
        );
        let mut quad = LoupeQuadrant::default();

        // Run 3 frames (1st warms caches, 2nd & 3rd exercise cached zero-alloc fast path!)
        for _ in 0..3 {
            prepare_scene_gpu_caches(
                &d2d,
                &target_bmp,
                &dwrite,
                &mut cache,
                &frozen_bmp,
                &mon,
                sel,
                &scene,
                None,
                None,
            );
            unsafe {
                d2d.SetTarget(&target_bmp);
                d2d.BeginDraw();
                d2d.SetTransform(&to_d2d_mat!(mat_identity()));
                render_scene_gpu(
                    &d2d,
                    &factory,
                    &dwrite,
                    &mut cache,
                    &frozen_bmp,
                    &mon,
                    sel,
                    None,
                    &scene,
                    None,
                    true,
                    Some(&edit_info),
                );
                d2d.SetTransform(&to_d2d_mat!(mat_identity()));
                render_toolbar_and_infobar_d2d_cached(
                    &d2d,
                    &factory,
                    &dwrite,
                    &mut cache,
                    &layout,
                    mon.bounds.origin(),
                    mon.bounds,
                    PhysicalPoint::new(200, 200),
                    1.0,
                    RgbaColor::rgb(59, 130, 246),
                    ThemeMode::Dark,
                    None,
                    None,
                    1.0,
                );
                render_magnifier_loupe_d2d_cached(
                    &d2d,
                    &factory,
                    &dwrite,
                    &mut cache,
                    mon.bounds.origin(),
                    mon.bounds,
                    PhysicalPoint::new(200, 200),
                    &frozen_bmp,
                    sel,
                    AnchorDisplayMode::EightWay,
                    RgbaColor::rgb(59, 130, 246),
                    ThemeMode::Dark,
                    &MagnifierSettings::default(),
                    "#2A3A54",
                    RgbaColor::rgb(42, 58, 84),
                    "(200, 200)",
                    1.0,
                    &mut quad,
                    &[],
                );
                render_cursor_tool_preview_d2d(
                    &d2d,
                    &factory,
                    &dwrite,
                    &mut cache,
                    PointF::new(220.0, 220.0),
                    1.0,
                    AnnotationToolKind::Pencil,
                    &style,
                    2,
                    true,
                );
                render_wheel_hud_d2d(
                    &d2d,
                    &dwrite,
                    &mut cache,
                    &hud,
                    PointF::new(220.0, 220.0),
                    w as f32,
                    h as f32,
                    1.0,
                    4.0,
                    true,
                    RgbaColor::rgb(59, 130, 246),
                    Instant::now(),
                );
                d2d.EndDraw(None, None)
                    .expect("D2D1 EndDraw must succeed cleanly for all 13 GPU annotation tools!");
            }
        }
        assert!(!cache.pixelate_tiles.is_empty());
        assert!(cache.watermark_cache.is_some());
        assert!(cache.spotlight_cache.is_some());
        assert!(!cache.annot_cache.is_empty());

        // Drop all D2D resources before releasing GPU context
        drop(cache);
        drop(frozen_bmp);
        drop(target_bmp);
        drop(dwrite);
        drop(factory);
        drop(d2d);
        gpu.release_resources();
    }
}
