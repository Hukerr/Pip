//! Lightweight pure-Rust anti-aliased 2D software rasterizer and crisp bitmap font
//! shared by recording progress overlays (`gif_enc.rs`) and post-compositing HUDs (`rec_hud.rs`).

use core_types::{ProgressOverlayKind, ProgressOverlayStyle, RgbaColor};

/// Alpha-blend a single source pixel `(r, g, b, a)` over an RGBA8 destination buffer.
#[inline]
pub(crate) fn blend_pixel(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    color: RgbaColor,
    coverage: f32,
) {
    if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
        return;
    }
    let eff_alpha = ((color.a as f32) / 255.0) * coverage.clamp(0.0, 1.0);
    if eff_alpha <= 0.001 {
        return;
    }
    let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
    if idx + 3 >= buf.len() {
        return;
    }

    if eff_alpha >= 0.999 {
        buf[idx] = color.r;
        buf[idx + 1] = color.g;
        buf[idx + 2] = color.b;
        buf[idx + 3] = 255;
        return;
    }

    let inv = 1.0 - eff_alpha;
    let dst_a = (buf[idx + 3] as f32) / 255.0;
    let out_a = eff_alpha + dst_a * inv;
    if out_a <= 1e-5 {
        return;
    }
    let r = (color.r as f32 * eff_alpha + buf[idx] as f32 * dst_a * inv) / out_a;
    let g = (color.g as f32 * eff_alpha + buf[idx + 1] as f32 * dst_a * inv) / out_a;
    let b = (color.b as f32 * eff_alpha + buf[idx + 2] as f32 * dst_a * inv) / out_a;
    buf[idx] = r.round().clamp(0.0, 255.0) as u8;
    buf[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
    buf[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
    buf[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// Draw an anti-aliased filled rectangle.
pub(crate) fn fill_rect(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: RgbaColor,
) {
    if w <= 0 || h <= 0 || color.a == 0 {
        return;
    }
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(width as i32);
    let y1 = (y + h).min(height as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            blend_pixel(buf, width, height, px, py, color, 1.0);
        }
    }
}

/// Signed distance from point `(px, py)` to a rounded box centered at `(cx, cy)` with half-extents
/// `(hx, hy)` and corner radius `r`.
#[inline]
pub(crate) fn sdf_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r).max(0.0);
    let qy = (py - cy).abs() - (hy - r).max(0.0);
    let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

/// Draw an anti-aliased filled rounded rectangle with an optional border stroke.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_rounded_rect(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: RgbaColor,
    border: Option<(f32, RgbaColor)>,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let bw = border.map(|(bw, _)| bw.max(0.0)).unwrap_or(0.0);

    let min_x = ((x - bw - 1.5).floor() as i32).max(0);
    let min_y = ((y - bw - 1.5).floor() as i32).max(0);
    let max_x = ((x + w + bw + 1.5).ceil() as i32).min(width as i32 - 1);
    let max_y = ((y + h + bw + 1.5).ceil() as i32).min(height as i32 - 1);

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let d = sdf_rounded_box(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hx, hy, r);
            if fill.a > 0 {
                let fill_cov = (0.5 - d).clamp(0.0, 1.0);
                if fill_cov > 0.0 {
                    blend_pixel(buf, width, height, px, py, fill, fill_cov);
                }
            }
            if let Some((stroke_w, stroke_col)) = border {
                if stroke_w > 0.0 && stroke_col.a > 0 {
                    // Stroke sits from d = -stroke_w/2 to +stroke_w/2 around perimeter.
                    let dist_to_edge = d.abs() - stroke_w * 0.5;
                    let stroke_cov = (0.5 - dist_to_edge).clamp(0.0, 1.0);
                    if stroke_cov > 0.0 {
                        blend_pixel(buf, width, height, px, py, stroke_col, stroke_cov);
                    }
                }
            }
        }
    }
}

/// Draw an anti-aliased filled circle.
pub(crate) fn fill_circle(
    buf: &mut [u8],
    width: u32,
    height: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    color: RgbaColor,
) {
    if radius <= 0.0 || color.a == 0 {
        return;
    }
    let min_x = ((cx - radius - 1.5).floor() as i32).max(0);
    let min_y = ((cy - radius - 1.5).floor() as i32).max(0);
    let max_x = ((cx + radius + 1.5).ceil() as i32).min(width as i32 - 1);
    let max_y = ((cy + radius + 1.5).ceil() as i32).min(height as i32 - 1);

    for py in min_y..=max_y {
        let dy = py as f32 + 0.5 - cy;
        for px in min_x..=max_x {
            let dx = px as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(buf, width, height, px, py, color, cov);
            }
        }
    }
}

/// Draw an anti-aliased circular ring (used for mouse click ripple effects).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_ring(
    buf: &mut [u8],
    width: u32,
    height: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    color: RgbaColor,
) {
    if radius <= 0.0 || thickness <= 0.0 || color.a == 0 {
        return;
    }
    let half_t = thickness * 0.5;
    let outer = radius + half_t + 1.5;
    let min_x = ((cx - outer).floor() as i32).max(0);
    let min_y = ((cy - outer).floor() as i32).max(0);
    let max_x = ((cx + outer).ceil() as i32).min(width as i32 - 1);
    let max_y = ((cy + outer).ceil() as i32).min(height as i32 - 1);

    for py in min_y..=max_y {
        let dy = py as f32 + 0.5 - cy;
        for px in min_x..=max_x {
            let dx = px as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let edge = (dist - radius).abs() - half_t;
            let cov = (0.5 - edge).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(buf, width, height, px, py, color, cov);
            }
        }
    }
}

/// Draw an anti-aliased line segment with round caps.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_line(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    color: RgbaColor,
) {
    if thickness <= 0.0 || color.a == 0 {
        return;
    }
    let half_t = thickness * 0.5;
    let pad = half_t + 1.5;
    let min_x = (x0.min(x1) - pad).floor().max(0.0) as i32;
    let min_y = (y0.min(y1) - pad).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + pad).ceil().min(width as f32 - 1.0) as i32;
    let max_y = (y0.max(y1) + pad).ceil().min(height as f32 - 1.0) as i32;

    let vx = x1 - x0;
    let vy = y1 - y0;
    let len_sq = vx * vx + vy * vy;

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let t = if len_sq < 1e-6 {
                0.0
            } else {
                (((fx - x0) * vx + (fy - y0) * vy) / len_sq).clamp(0.0, 1.0)
            };
            let proj_x = x0 + t * vx;
            let proj_y = y0 + t * vy;
            let dist = ((fx - proj_x).powi(2) + (fy - proj_y).powi(2)).sqrt();
            let cov = (half_t + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(buf, width, height, px, py, color, cov);
            }
        }
    }
}

/// Draw a filled convex/simple polygon using supersampled edge coverage (used for crisp cursor).
pub(crate) fn fill_polygon(
    buf: &mut [u8],
    width: u32,
    height: u32,
    pts: &[(f32, f32)],
    color: RgbaColor,
) {
    if pts.len() < 3 || color.a == 0 {
        return;
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(x, y) in pts {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }

    let x0 = (min_x.floor() as i32).max(0);
    let y0 = (min_y.floor() as i32).max(0);
    let x1 = (max_x.ceil() as i32).min(width as i32 - 1);
    let y1 = (max_y.ceil() as i32).min(height as i32 - 1);

    const SUB: usize = 2;
    for py in y0..=y1 {
        for px in x0..=x1 {
            let mut hits = 0u32;
            for sy in 0..SUB {
                let fy = py as f32 + (sy as f32 + 0.5) / SUB as f32;
                for sx in 0..SUB {
                    let fx = px as f32 + (sx as f32 + 0.5) / SUB as f32;
                    if point_in_poly(fx, fy, pts) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                blend_pixel(buf, width, height, px, py, color, hits as f32 / (SUB * SUB) as f32);
            }
        }
    }
}

fn point_in_poly(px: f32, py: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        let intersect = ((yi > py) != (yj > py))
            && (px < (xj - xi) * (py - yi) / (yj - yi + f32::EPSILON) + xi);
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Draw a classic high-contrast Windows pointer cursor (white fill + dark outline) at `(x, y)`.
pub(crate) fn draw_cursor_arrow(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x: f32,
    y: f32,
    scale: f32,
) {
    let s = scale.clamp(0.4, 4.0);
    // Standard pointer silhouette scaled by `s`
    let base: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 17.0),
        (4.2, 13.0),
        (7.4, 19.5),
        (9.8, 18.3),
        (6.6, 11.8),
        (12.2, 11.8),
    ];
    let pts: Vec<(f32, f32)> = base.iter().map(|&(dx, dy)| (x + dx * s, y + dy * s)).collect();

    // Subtle drop shadow
    let shadow: Vec<(f32, f32)> = pts.iter().map(|&(px, py)| (px + 1.2 * s, py + 1.5 * s)).collect();
    fill_polygon(buf, width, height, &shadow, RgbaColor::rgba(0, 0, 0, 90));

    // White arrow interior
    fill_polygon(buf, width, height, &pts, RgbaColor::WHITE);

    // Crisp black outline
    for i in 0..pts.len() {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[(i + 1) % pts.len()];
        draw_line(
            buf,
            width,
            height,
            x0,
            y0,
            x1,
            y1,
            (1.2 * s).max(1.0),
            RgbaColor::rgba(20, 20, 24, 240),
        );
    }
}

/// 5x7 crisp bitmap font lookup for ASCII & common HUD symbols.
/// Each row has 5 bits (MSB bit 4 = leftmost pixel, LSB bit 0 = rightmost pixel).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0b00000, 0b00100],
        ' ' => [0; 7],
        '↑' => [0b00100, 0b01110, 0b10101, 0b00100, 0b00100, 0b00100, 0b00100],
        '↓' => [0b00100, 0b00100, 0b00100, 0b00100, 0b10101, 0b01110, 0b00100],
        '←' => [0b00000, 0b00100, 0b01000, 0b11111, 0b01000, 0b00100, 0b00000],
        '→' => [0b00000, 0b00100, 0b00010, 0b11111, 0b00010, 0b00100, 0b00000],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

/// Measure pixel `(width, height)` of rendered text at the given `font_size`.
pub(crate) fn measure_text(text: &str, font_size: f32) -> (i32, i32) {
    let scale = ((font_size / 7.0).round() as i32).clamp(1, 8);
    let count = text.chars().count() as i32;
    if count == 0 {
        return (0, 7 * scale);
    }
    let w = count * 6 * scale - scale;
    let h = 7 * scale;
    (w, h)
}

/// Render crisp scaled bitmap text onto an RGBA8 buffer.
pub(crate) fn draw_text(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    text: &str,
    font_size: f32,
    color: RgbaColor,
) {
    if text.is_empty() || color.a == 0 {
        return;
    }
    let scale = ((font_size / 7.0).round() as i32).clamp(1, 8);
    let mut pen_x = x;
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits & (1 << (4 - rx))) != 0 {
                    fill_rect(
                        buf,
                        width,
                        height,
                        pen_x + rx * scale,
                        y + (ry as i32) * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        pen_x += 6 * scale;
    }
}

/// Draw PixPin's progress bar or countdown timer overlay (`ProgressOverlayStyle`) onto an RGBA8 frame.
pub(crate) fn draw_progress_overlay(
    buf: &mut [u8],
    width: u32,
    height: u32,
    style: &ProgressOverlayStyle,
    elapsed_ms: u64,
    total_ms: u64,
) {
    if width == 0 || height == 0 {
        return;
    }
    match style.kind {
        ProgressOverlayKind::Hidden => {}
        ProgressOverlayKind::ProgressBar => {
            let bar_h = (style.size.round() as i32).clamp(2, (height as i32 / 3).max(2));
            let y = (height as i32) - bar_h;
            fill_rect(buf, width, height, 0, y, width as i32, bar_h, style.background);
            let progress = if total_ms == 0 {
                1.0
            } else {
                (elapsed_ms as f64 / total_ms as f64).clamp(0.0, 1.0)
            };
            let fill_w = ((width as f64) * progress).round() as i32;
            if fill_w > 0 {
                fill_rect(buf, width, height, 0, y, fill_w, bar_h, style.foreground);
            }
        }
        ProgressOverlayKind::CountdownText => {
            let remaining_ms = total_ms.saturating_sub(elapsed_ms);
            let total_tenths = (remaining_ms + 50) / 100;
            let secs = total_tenths / 10;
            let tenths = total_tenths % 10;
            let label = if secs >= 60 {
                format!("{:02}:{:02}", secs / 60, secs % 60)
            } else {
                format!("{secs}.{tenths}s")
            };

            let font_size = style.size.clamp(7.0, 42.0).max(10.0);
            let (tw, th) = measure_text(&label, font_size);
            let pad_x = (font_size * 0.45).round() as i32;
            let pad_y = (font_size * 0.30).round() as i32;
            let pill_w = tw + pad_x * 2;
            let pill_h = th + pad_y * 2;
            let margin = 8i32;
            let px = (width as i32 - pill_w - margin).max(2);
            let py = (height as i32 - pill_h - margin).max(2);

            fill_rounded_rect(
                buf,
                width,
                height,
                px as f32,
                py as f32,
                pill_w as f32,
                pill_h as f32,
                (pill_h as f32 * 0.28).min(8.0),
                style.background,
                None,
            );
            draw_text(
                buf,
                width,
                height,
                px + pad_x,
                py + pad_y,
                &label,
                font_size,
                style.foreground,
            );
        }
    }
}
