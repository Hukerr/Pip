//! Native Windows anti-aliased text rasterizer (TrueType / CJK / Unicode / Bold / Italic / RTL)
//! using zero-COM GDI DIBSections with immediate handle release (zero idle RAM) and a pure-Rust
//! fallback bitmap glyph engine.

use core_types::annotation::TextWrapMode;
use core_types::RgbaColor;
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT,
    DT_EDITCONTROL, DT_LEFT, DT_NOPREFIX, DT_RTLREADING, DT_WORDBREAK, FF_DONTCARE, FW_BOLD,
    FW_NORMAL, OUT_TT_PRECIS, TRANSPARENT,
};

/// Grayscale anti-aliased glyph coverage mask (`0` = transparent, `255` = opaque).
#[derive(Debug, Clone)]
pub struct GlyphMask {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

/// Parameters controlling text rasterization.
#[derive(Debug, Clone)]
pub struct TextRasterParams<'a> {
    pub text: &'a str,
    pub font_family: &'a str,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub rtl: bool,
    pub max_width: Option<f32>,
    pub wrap_mode: TextWrapMode,
}

/// Rasterize text into a tightly fitted grayscale alpha mask.
pub fn rasterize_text_mask(params: &TextRasterParams<'_>) -> GlyphMask {
    if params.text.is_empty() {
        return GlyphMask {
            width: 0,
            height: 0,
            alpha: Vec::new(),
        };
    }

    let prepared = prepare_wrapped_text(params);
    if let Some(mask) = rasterize_via_gdi(&prepared, params) {
        if mask.width > 0 && mask.height > 0 {
            return mask;
        }
    }
    rasterize_fallback_bitmap(&prepared, params.font_size.max(8.0))
}

fn prepare_wrapped_text(params: &TextRasterParams<'_>) -> String {
    let text = params.text.replace("\r\n", "\n");
    let Some(max_w) = params.max_width.filter(|w| *w > 4.0) else {
        return text;
    };
    if params.wrap_mode != TextWrapMode::Anywhere {
        return text;
    }
    // Approximate per-character wrap for `Anywhere` mode (CJK ~ 1.0em, ASCII ~ 0.56em).
    let em = params.font_size.max(8.0);
    let mut out = String::with_capacity(text.len() + 16);
    for (li, line) in text.split('\n').enumerate() {
        if li > 0 {
            out.push('\n');
        }
        let mut cur_w = 0.0f32;
        for ch in line.chars() {
            let cw = if ch.is_ascii() { em * 0.56 } else { em * 1.02 };
            if cur_w > 0.0 && cur_w + cw > max_w {
                out.push('\n');
                cur_w = 0.0;
            }
            out.push(ch);
            cur_w += cw;
        }
    }
    out
}

fn rasterize_via_gdi(text: &str, params: &TextRasterParams<'_>) -> Option<GlyphMask> {
    let font_size = params.font_size.clamp(6.0, 240.0);
    let supersample: u32 = if font_size <= 42.0 { 2 } else { 1 };
    let ss_f = supersample as f32;

    let mut wide_text: Vec<u16> = text.encode_utf16().collect();
    if wide_text.is_empty() {
        return None;
    }

    let family = if params.font_family.trim().is_empty() {
        "Microsoft YaHei UI"
    } else {
        params.font_family.trim()
    };
    let wide_family: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();

    let mut flags = DT_LEFT | DT_NOPREFIX | DT_EDITCONTROL;
    if params.rtl {
        flags |= DT_RTLREADING;
    }
    let has_word_wrap = params.max_width.is_some()
        && matches!(
            params.wrap_mode,
            TextWrapMode::WordOrAnywhere | TextWrapMode::Anywhere
        );
    if has_word_wrap {
        flags |= DT_WORDBREAK;
    }

    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }

        let font_height = -((font_size * ss_f).round() as i32).max(6);
        let weight = if params.bold { FW_BOLD.0 } else { FW_NORMAL.0 } as i32;
        let hfont = CreateFontW(
            font_height,
            0,
            0,
            0,
            weight,
            u32::from(params.italic),
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(wide_family.as_ptr()),
        );
        if hfont.is_invalid() {
            let _ = DeleteDC(hdc);
            return None;
        }

        let old_font = SelectObject(hdc, hfont.into());

        // 1. Measure text bounding box
        let mut calc_rc = RECT {
            left: 0,
            top: 0,
            right: if has_word_wrap {
                ((params.max_width.unwrap_or(2048.0) * ss_f).round() as i32).max(16)
            } else {
                0
            },
            bottom: 0,
        };
        let measured_h = DrawTextW(hdc, &mut wide_text, &mut calc_rc, flags | DT_CALCRECT);
        if measured_h <= 0 {
            SelectObject(hdc, old_font);
            let _ = DeleteObject(hfont.into());
            let _ = DeleteDC(hdc);
            return None;
        }

        let pad = (2 * supersample) as i32;
        let bmp_w = ((calc_rc.right - calc_rc.left).max(1) + pad * 2).min(8192) as u32;
        let bmp_h = ((calc_rc.bottom - calc_rc.top).max(1) + pad * 2).min(8192) as u32;

        // 2. Allocate top-down 32bpp DIBSection
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bmp_w as i32,
                biHeight: -(bmp_h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default(); 1],
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let hbmp = match CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
            Ok(b) if !b.is_invalid() && !bits_ptr.is_null() => b,
            _ => {
                SelectObject(hdc, old_font);
                let _ = DeleteObject(hfont.into());
                let _ = DeleteDC(hdc);
                return None;
            }
        };

        let old_bmp = SelectObject(hdc, hbmp.into());

        // Zero-fill DIB bits to solid black
        let total_bytes = (bmp_w as usize) * (bmp_h as usize) * 4;
        std::ptr::write_bytes(bits_ptr as *mut u8, 0, total_bytes);

        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0x00FF_FFFF));

        let mut draw_rc = RECT {
            left: pad,
            top: pad,
            right: bmp_w as i32 - pad,
            bottom: bmp_h as i32 - pad,
        };
        DrawTextW(hdc, &mut wide_text, &mut draw_rc, flags);
        let _ = GdiFlush();

        let src = std::slice::from_raw_parts(bits_ptr as *const u8, total_bytes);

        let result = if supersample == 2 {
            let out_w = (bmp_w / 2).max(1);
            let out_h = (bmp_h / 2).max(1);
            let mut alpha = vec![0u8; (out_w as usize) * (out_h as usize)];
            for oy in 0..out_h {
                for ox in 0..out_w {
                    let mut sum = 0u32;
                    for dy in 0..2 {
                        let sy = (oy * 2 + dy) as usize;
                        for dx in 0..2 {
                            let sx = (ox * 2 + dx) as usize;
                            let idx = (sy * (bmp_w as usize) + sx) * 4;
                            let luma = (src[idx] as u32 + src[idx + 1] as u32 + src[idx + 2] as u32) / 3;
                            sum += luma;
                        }
                    }
                    alpha[(oy * out_w + ox) as usize] = ((sum + 2) / 4).min(255) as u8;
                }
            }
            GlyphMask {
                width: out_w,
                height: out_h,
                alpha,
            }
        } else {
            let mut alpha = vec![0u8; (bmp_w as usize) * (bmp_h as usize)];
            for (i, px) in src.chunks_exact(4).enumerate() {
                alpha[i] = ((px[0] as u32 + px[1] as u32 + px[2] as u32) / 3) as u8;
            }
            GlyphMask {
                width: bmp_w,
                height: bmp_h,
                alpha,
            }
        };

        SelectObject(hdc, old_bmp);
        SelectObject(hdc, old_font);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteObject(hfont.into());
        let _ = DeleteDC(hdc);

        Some(result)
    }
}

/// Produce an anti-aliased dilated outline mask (for `TextStroke` and watermark auto-contrast).
/// Returns `(dilated_mask, padding_px)`.
pub fn dilate_alpha_mask(mask: &GlyphMask, radius: f32) -> (GlyphMask, i32) {
    let r = radius.clamp(0.5, 24.0);
    let pad = r.ceil() as i32;
    let out_w = mask.width + (pad as u32) * 2;
    let out_h = mask.height + (pad as u32) * 2;
    let mut out = vec![0u8; (out_w as usize) * (out_h as usize)];

    // Precompute circular kernel weights with smooth 1px AA falloff at the outer rim
    let mut kernel = Vec::new();
    for dy in -pad..=pad {
        for dx in -pad..=pad {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            if d <= r + 0.5 {
                let w = (r + 0.5 - d).clamp(0.0, 1.0);
                kernel.push((dx, dy, w));
            }
        }
    }

    let sw = mask.width as i32;
    let sh = mask.height as i32;
    let ow = out_w as usize;

    for sy in 0..sh {
        for sx in 0..sw {
            let a = mask.alpha[(sy as usize) * (mask.width as usize) + (sx as usize)];
            if a == 0 {
                continue;
            }
            let a_f = a as f32;
            let cx = sx + pad;
            let cy = sy + pad;
            for &(dx, dy, w) in &kernel {
                let nx = (cx + dx) as usize;
                let ny = (cy + dy) as usize;
                let idx = ny * ow + nx;
                let v = (a_f * w).round() as u8;
                if v > out[idx] {
                    out[idx] = v;
                }
            }
        }
    }

    (
        GlyphMask {
            width: out_w,
            height: out_h,
            alpha: out,
        },
        pad,
    )
}

/// Composite a `GlyphMask` colored with `color` and `opacity` onto an RGBA8 buffer,
/// with optional rotation (`rotation_deg`) and `scale` around `(pivot_x, pivot_y)` in local mask coords.
#[allow(clippy::too_many_arguments)]
pub fn blit_mask_transformed(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    mask: &GlyphMask,
    color: RgbaColor,
    opacity: f32,
    dst_origin_x: f32,
    dst_origin_y: f32,
    pivot_x: f32,
    pivot_y: f32,
    rotation_deg: f32,
    scale: f32,
) {
    if mask.width == 0 || mask.height == 0 || opacity <= 0.0 || color.a == 0 || scale <= 0.01 {
        return;
    }
    let eff_alpha = (color.a as f32 / 255.0) * opacity.clamp(0.0, 1.0);
    if eff_alpha <= 0.0 {
        return;
    }

    // Fast path: unrotated & unscaled
    if rotation_deg.abs() < 1e-3 && (scale - 1.0).abs() < 1e-3 {
        let ox = dst_origin_x.round() as i32;
        let oy = dst_origin_y.round() as i32;
        for my in 0..mask.height as i32 {
            let py = oy + my;
            if py < 0 || py >= dst_h as i32 {
                continue;
            }
            for mx in 0..mask.width as i32 {
                let px = ox + mx;
                if px < 0 || px >= dst_w as i32 {
                    continue;
                }
                let ma = mask.alpha[(my as usize) * (mask.width as usize) + (mx as usize)];
                if ma == 0 {
                    continue;
                }
                let cov = (ma as f32 / 255.0) * eff_alpha;
                blend_src_over(dst, dst_w, px as u32, py as u32, color, cov);
            }
        }
        return;
    }

    // General rotated/scaled path via inverse bilinear sampling
    let rad = rotation_deg.to_radians();
    let cos_r = rad.cos();
    let sin_r = rad.sin();
    let inv_scale = 1.0 / scale;

    // Transform the 4 mask corners to compute tight destination bounding box
    let mw = mask.width as f32;
    let mh = mask.height as f32;
    let corners = [(0.0, 0.0), (mw, 0.0), (mw, mh), (0.0, mh)];
    let world_pivot_x = dst_origin_x + pivot_x;
    let world_pivot_y = dst_origin_y + pivot_y;

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (cx, cy) in corners {
        let lx = (cx - pivot_x) * scale;
        let ly = (cy - pivot_y) * scale;
        let wx = world_pivot_x + lx * cos_r - ly * sin_r;
        let wy = world_pivot_y + lx * sin_r + ly * cos_r;
        min_x = min_x.min(wx);
        min_y = min_y.min(wy);
        max_x = max_x.max(wx);
        max_y = max_y.max(wy);
    }

    let x0 = (min_x.floor() as i32 - 1).max(0);
    let y0 = (min_y.floor() as i32 - 1).max(0);
    let x1 = (max_x.ceil() as i32 + 1).min(dst_w as i32 - 1);
    let y1 = (max_y.ceil() as i32 + 1).min(dst_h as i32 - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }

    for py in y0..=y1 {
        let dy = (py as f32 + 0.5) - world_pivot_y;
        for px in x0..=x1 {
            let dx = (px as f32 + 0.5) - world_pivot_x;
            // Inverse transform: rotate by -rad, then divide by scale
            let sx = (dx * cos_r + dy * sin_r) * inv_scale + pivot_x - 0.5;
            let sy = (-dx * sin_r + dy * cos_r) * inv_scale + pivot_y - 0.5;
            if sx < -0.5 || sy < -0.5 || sx >= mw + 0.5 || sy >= mh + 0.5 {
                continue;
            }
            let a = sample_mask_bilinear(mask, sx, sy);
            if a <= 0.001 {
                continue;
            }
            blend_src_over(dst, dst_w, px as u32, py as u32, color, a * eff_alpha);
        }
    }
}

fn sample_mask_bilinear(mask: &GlyphMask, x: f32, y: f32) -> f32 {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;

    let get = |ix: i32, iy: i32| -> f32 {
        if ix < 0 || iy < 0 || ix >= mask.width as i32 || iy >= mask.height as i32 {
            0.0
        } else {
            mask.alpha[(iy as usize) * (mask.width as usize) + (ix as usize)] as f32 / 255.0
        }
    };

    let c00 = get(x0, y0);
    let c10 = get(x0 + 1, y0);
    let c01 = get(x0, y0 + 1);
    let c11 = get(x0 + 1, y0 + 1);
    let top = c00 + (c10 - c00) * fx;
    let bot = c01 + (c11 - c01) * fx;
    top + (bot - top) * fy
}

#[inline]
fn blend_src_over(dst: &mut [u8], dst_w: u32, x: u32, y: u32, color: RgbaColor, sa: f32) {
    let sa = sa.clamp(0.0, 1.0);
    if sa <= 0.0 {
        return;
    }
    let idx = ((y as usize) * (dst_w as usize) + (x as usize)) * 4;
    let da = dst[idx + 3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return;
    }
    let dr = dst[idx] as f32;
    let dg = dst[idx + 1] as f32;
    let db = dst[idx + 2] as f32;
    let r = (color.r as f32 * sa + dr * da * (1.0 - sa)) / out_a;
    let g = (color.g as f32 * sa + dg * da * (1.0 - sa)) / out_a;
    let b = (color.b as f32 * sa + db * da * (1.0 - sa)) / out_a;
    dst[idx] = r.round().clamp(0.0, 255.0) as u8;
    dst[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
    dst[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
    dst[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// Pure-Rust 5x7 fallback bitmap rasterizer (only used if GDI DC creation fails).
fn rasterize_fallback_bitmap(text: &str, font_size: f32) -> GlyphMask {
    let scale = ((font_size / 8.0).round() as u32).clamp(1, 16);
    let lines: Vec<&str> = text.split('\n').collect();
    let max_chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
    let cell_w = 6 * scale;
    let cell_h = 9 * scale;
    let width = ((max_chars as u32) * cell_w + 4).max(1);
    let height = ((lines.len() as u32) * cell_h + 4).max(1);
    let mut alpha = vec![0u8; (width as usize) * (height as usize)];

    for (li, line) in lines.iter().enumerate() {
        for (ci, ch) in line.chars().enumerate() {
            let bits = fallback_glyph_5x7(ch);
            let bx = 2 + (ci as u32) * cell_w;
            let by = 2 + (li as u32) * cell_h;
            for (row, &mask_row) in bits.iter().enumerate() {
                for col in 0..5u32 {
                    if (mask_row & (1 << (4 - col))) != 0 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                let x = bx + col * scale + sx;
                                let y = by + (row as u32) * scale + sy;
                                if x < width && y < height {
                                    alpha[(y * width + x) as usize] = 255;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    GlyphMask {
        width,
        height,
        alpha,
    }
}

fn fallback_glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        _ => [0x1F, 0x11, 0x15, 0x15, 0x15, 0x11, 0x1F],
    }
}
