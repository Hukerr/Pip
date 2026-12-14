//! Card formatters & high-DPI renderers for Color Pins, Text/HTML Pins, File Pins,
//! and Image Pin pixel composition (checkerboard, transforms, vector annotations, chrome).

use crate::error::PinError;
use crate::formula::{blend_pixel_bgra, draw_thick_line_bgra};
use crate::pin_interact::render_text_markups_bgra;
use core_types::annotation::{
    AnnotationKind, HighlighterGeometry, MosaicRegion,
};
use core_types::config::{PinSettings, PinTitlePosition};
use core_types::{
    AnnotationScene, BgraFrame, ImageTransform, OcrBlock, OcrLine, OcrResult, OcrWord, RectF,
    RgbaColor, TextMarkup, TransparencyHitMode,
};
use std::path::{Path, PathBuf};

// ============================================================================
// 1. Color Pin Formatter & Card Renderer
// ============================================================================

/// One-click copy format choices exposed in the Color Pin context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorCopyKind {
    RawText,
    HashHex,
    HexUpper,
    HexLower,
    Rgb255,
    RgbPlain,
    RgbFloat,
    Hsv,
    Hsl,
    Cmyk,
    Cmyk255,
}

impl ColorCopyKind {
    /// Idiomatic Simplified Chinese label for the Color Pin copy context menu.
    pub fn label(&self) -> &'static str {
        match self {
            Self::RawText => "复制原值",
            Self::HashHex => "复制 #HEX",
            Self::HexUpper => "复制 HEX",
            Self::HexLower => "复制 hex（小写）",
            Self::Rgb255 => "复制 RGB",
            Self::RgbPlain => "复制 RGB 纯数值",
            Self::RgbFloat => "复制 RGB (0–1)",
            Self::Hsv => "复制 HSV",
            Self::Hsl => "复制 HSL",
            Self::Cmyk => "复制 CMYK",
            Self::Cmyk255 => "复制 CMYK (0–255)",
        }
    }
}

/// Formatted swatch card metadata for a Color Pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorCardInfo {
    pub raw_text: String,
    pub color: RgbaColor,
    pub hash_hex: String,
    pub hex_upper: String,
    pub hex_lower: String,
    pub rgb_255: String,
    pub rgb_plain: String,
    pub rgb_float: String,
    pub hsv: String,
    pub hsl: String,
    pub cmyk: String,
    pub cmyk_255: String,
}

impl ColorCardInfo {
    pub fn from_color(raw_text: impl Into<String>, color: RgbaColor) -> Self {
        let raw_text = raw_text.into();
        let hash_hex = if color.a < 255 {
            format!("#{:02X}{:02X}{:02X}{:02X}", color.r, color.g, color.b, color.a)
        } else {
            color.to_hex_upper()
        };
        let hex_upper = hash_hex.trim_start_matches('#').to_string();
        let hex_lower = hex_upper.to_ascii_lowercase();

        let rgb_255 = if color.a < 255 {
            format!(
                "rgba({}, {}, {}, {:.2})",
                color.r,
                color.g,
                color.b,
                color.a as f32 / 255.0
            )
        } else {
            format!("rgb({}, {}, {})", color.r, color.g, color.b)
        };
        let rgb_plain = if color.a < 255 {
            format!("{}, {}, {}, {}", color.r, color.g, color.b, color.a)
        } else {
            format!("{}, {}, {}", color.r, color.g, color.b)
        };
        let rgb_float = if color.a < 255 {
            format!(
                "{:.2}, {:.2}, {:.2}, {:.2}",
                color.r as f32 / 255.0,
                color.g as f32 / 255.0,
                color.b as f32 / 255.0,
                color.a as f32 / 255.0
            )
        } else {
            format!(
                "{:.2}, {:.2}, {:.2}",
                color.r as f32 / 255.0,
                color.g as f32 / 255.0,
                color.b as f32 / 255.0
            )
        };

        let hsv_c = color.to_hsv();
        let hsv = format!(
            "hsv({:.0}, {:.0}%, {:.0}%)",
            hsv_c.h.round(),
            hsv_c.s.round(),
            hsv_c.v.round()
        );
        let hsl_c = color.to_hsl();
        let hsl = format!(
            "hsl({:.0}, {:.0}%, {:.0}%)",
            hsl_c.h.round(),
            hsl_c.s.round(),
            hsl_c.l.round()
        );
        let cmyk_c = color.to_cmyk();
        let cmyk = format!(
            "cmyk({:.0}%, {:.0}%, {:.0}%, {:.0}%)",
            cmyk_c.c.round(),
            cmyk_c.m.round(),
            cmyk_c.y.round(),
            cmyk_c.k.round()
        );
        let cmyk_255 = format!(
            "{:.0}, {:.0}, {:.0}, {:.0}",
            (cmyk_c.c * 2.55).round(),
            (cmyk_c.m * 2.55).round(),
            (cmyk_c.y * 2.55).round(),
            (cmyk_c.k * 2.55).round()
        );

        Self {
            raw_text,
            color,
            hash_hex,
            hex_upper,
            hex_lower,
            rgb_255,
            rgb_plain,
            rgb_float,
            hsv,
            hsl,
            cmyk,
            cmyk_255,
        }
    }

    pub fn copy_value(&self, kind: ColorCopyKind) -> &str {
        match kind {
            ColorCopyKind::RawText => &self.raw_text,
            ColorCopyKind::HashHex => &self.hash_hex,
            ColorCopyKind::HexUpper => &self.hex_upper,
            ColorCopyKind::HexLower => &self.hex_lower,
            ColorCopyKind::Rgb255 => &self.rgb_255,
            ColorCopyKind::RgbPlain => &self.rgb_plain,
            ColorCopyKind::RgbFloat => &self.rgb_float,
            ColorCopyKind::Hsv => &self.hsv,
            ColorCopyKind::Hsl => &self.hsl,
            ColorCopyKind::Cmyk => &self.cmyk,
            ColorCopyKind::Cmyk255 => &self.cmyk_255,
        }
    }

    pub fn display_lines(&self) -> Vec<String> {
        vec![
            format!("原值: {}", self.raw_text),
            format!("HEX:  {}  ({})", self.hash_hex, self.hex_upper),
            format!("RGB:  {}", self.rgb_255),
            format!("HSV:  {}", self.hsv),
            format!("HSL:  {}", self.hsl),
            format!("CMYK: {}", self.cmyk),
        ]
    }
}

/// Render a crisp swatch card for a Color Pin.
pub fn render_color_card(raw_text: &str, color: RgbaColor, dpi_scale: f32) -> BgraFrame {
    let scale = dpi_scale.clamp(1.0, 4.0);
    let info = ColorCardInfo::from_color(raw_text, color);
    let lines = info.display_lines();

    let logical_w = 340.0f32;
    let logical_h = 156.0f32;
    let width = (logical_w * scale).round() as u32;
    let height = (logical_h * scale).round() as u32;
    let pad = (12.0 * scale).round() as u32;
    let swatch_size = (88.0 * scale).round() as u32;

    let bg = RgbaColor::rgb(250, 250, 252);
    let border = RgbaColor::rgb(214, 218, 224);
    let fg = RgbaColor::rgb(28, 32, 38);

    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    fill_solid_bgra(&mut pixels, bg);

    // Draw checkerboard inside swatch rect (visible when color.a < 255)
    let sx = pad;
    let sy = (height.saturating_sub(swatch_size)) / 2;
    fill_checkerboard_rect_bgra(
        &mut pixels,
        width,
        height,
        sx,
        sy,
        swatch_size,
        swatch_size,
        (8.0 * scale).round().max(4.0) as u32,
    );
    // Blend swatch color over checkerboard
    fill_rect_blend_bgra(&mut pixels, width, height, sx, sy, swatch_size, swatch_size, color);
    draw_rect_outline_bgra(&mut pixels, width, height, sx, sy, swatch_size, swatch_size, 1, border);
    draw_rect_outline_bgra(&mut pixels, width, height, 0, 0, width, height, 1, border);

    let text_x = (sx + swatch_size + pad) as i32;
    let line_h = (21.0 * scale).round() as i32;
    let font_px = (13.0 * scale).round() as i32;
    let mut y = (14.0 * scale).round() as i32;

    let text_lines: Vec<(i32, i32, String, i32, bool, bool, RgbaColor)> = lines
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            let cy = y;
            y += line_h;
            (text_x, cy, text, font_px, i == 0, false, fg)
        })
        .collect();

    render_text_lines_onto_bgra(
        &mut pixels,
        width,
        height,
        "Microsoft YaHei UI",
        &text_lines,
    );

    let mut frame = BgraFrame::from_vec(width, height, width * 4, pixels)
        .unwrap_or_else(|| BgraFrame::new_solid(width, height, bg));
    frame.dpi_scale = scale;
    frame
}

// ============================================================================
// 2. Text / Rich HTML Pin Formatter & Card Renderer
// ============================================================================

/// Inline typography style parsed from HTML fragments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextRunStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub font_size_scale: f32,
    pub foreground: Option<RgbaColor>,
    pub background: Option<RgbaColor>,
}

impl Default for TextRunStyle {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            underline: false,
            strikethrough: false,
            code: false,
            font_size_scale: 1.0,
            foreground: None,
            background: None,
        }
    }
}

/// Styled run produced by lightweight HTML parser for Text Pins.
#[derive(Debug, Clone, PartialEq)]
pub struct StyledTextRun {
    pub text: String,
    pub style: TextRunStyle,
}

/// Check PixPin's >2048 character confirmation guard for Text Pins.
pub fn needs_long_text_confirmation(text: &str, settings: &PinSettings) -> bool {
    settings.confirm_long_text_over_2048 && text.chars().count() > 2048
}

/// Strip HTML formatting to clean plain text (`F` key on Text Pin).
pub fn strip_html_to_plain(html: &str) -> String {
    let runs = parse_html_to_runs(html);
    let mut out = String::new();
    for r in runs {
        out.push_str(&r.text);
    }
    out.trim().to_string()
}

/// Parse clipboard HTML fragment into styled text runs without any WebView/browser engine.
pub fn parse_html_to_runs(html: &str) -> Vec<StyledTextRun> {
    let mut runs = Vec::new();
    let mut stack = vec![TextRunStyle::default()];
    let mut current = String::new();
    let mut skip_depth = 0usize;

    let flush = |buf: &mut String, style: TextRunStyle, out: &mut Vec<StyledTextRun>| {
        if !buf.is_empty() {
            let decoded = decode_html_entities(buf);
            if !decoded.is_empty() {
                out.push(StyledTextRun {
                    text: decoded,
                    style,
                });
            }
            buf.clear();
        }
    };

    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let style = *stack.last().unwrap_or(&TextRunStyle::default());
            if skip_depth == 0 {
                flush(&mut current, style, &mut runs);
            } else {
                current.clear();
            }
            if let Some(rel_end) = html[i..].find('>') {
                let tag_raw = &html[i + 1..i + rel_end].trim();
                i += rel_end + 1;

                if tag_raw.starts_with('!') || tag_raw.starts_with('?') {
                    continue;
                }
                let is_close = tag_raw.starts_with('/');
                let body = tag_raw.trim_start_matches('/').trim_end_matches('/').trim();
                let tag_name = body
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();

                if matches!(tag_name.as_str(), "script" | "style" | "head") {
                    if is_close {
                        skip_depth = skip_depth.saturating_sub(1);
                    } else if !tag_raw.ends_with('/') {
                        skip_depth += 1;
                    }
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }

                if is_close {
                    if matches!(
                        tag_name.as_str(),
                        "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre"
                    ) && !runs.last().is_some_and(|r| r.text.ends_with('\n'))
                    {
                        runs.push(StyledTextRun {
                            text: "\n".into(),
                            style: TextRunStyle::default(),
                        });
                    }
                    if stack.len() > 1 {
                        stack.pop();
                    }
                } else {
                    match tag_name.as_str() {
                        "br" => {
                            runs.push(StyledTextRun {
                                text: "\n".into(),
                                style: *stack.last().unwrap(),
                            });
                        }
                        "hr" => {
                            runs.push(StyledTextRun {
                                text: "\n────────\n".into(),
                                style: TextRunStyle::default(),
                            });
                        }
                        "li" => {
                            let mut next = *stack.last().unwrap();
                            apply_inline_style_attr(body, &mut next);
                            runs.push(StyledTextRun {
                                text: "• ".into(),
                                style: next,
                            });
                            if !tag_raw.ends_with('/') {
                                stack.push(next);
                            }
                        }
                        _ => {
                            let mut next = *stack.last().unwrap();
                            match tag_name.as_str() {
                                "b" | "strong" => next.bold = true,
                                "i" | "em" => next.italic = true,
                                "u" => next.underline = true,
                                "s" | "del" | "strike" => next.strikethrough = true,
                                "code" | "pre" | "kbd" => next.code = true,
                                "h1" => {
                                    next.bold = true;
                                    next.font_size_scale = 1.5;
                                }
                                "h2" => {
                                    next.bold = true;
                                    next.font_size_scale = 1.3;
                                }
                                "h3" => {
                                    next.bold = true;
                                    next.font_size_scale = 1.15;
                                }
                                _ => {}
                            }
                            apply_inline_style_attr(body, &mut next);
                            if !tag_raw.ends_with('/') {
                                stack.push(next);
                            }
                        }
                    }
                }
            } else {
                current.push('<');
                i += 1;
            }
        } else {
            let ch = html[i..].chars().next().unwrap();
            if skip_depth == 0 {
                current.push(ch);
            }
            i += ch.len_utf8();
        }
    }
    let style = *stack.last().unwrap_or(&TextRunStyle::default());
    if skip_depth == 0 {
        flush(&mut current, style, &mut runs);
    }
    runs
}

fn apply_inline_style_attr(tag_body: &str, style: &mut TextRunStyle) {
    let lower = tag_body.to_ascii_lowercase();
    let Some(pos) = lower.find("style=") else {
        return;
    };
    let rest = &tag_body[pos + 6..].trim_start();
    let quote = rest.chars().next();
    let css = match quote {
        Some('"') => rest[1..].split('"').next().unwrap_or(""),
        Some('\'') => rest[1..].split('\'').next().unwrap_or(""),
        _ => rest.split_whitespace().next().unwrap_or(""),
    };
    for decl in css.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "color" => {
                if let Some(c) = core_types::parse_color_text(val) {
                    style.foreground = Some(c);
                }
            }
            "background" | "background-color" => {
                if let Some(c) = core_types::parse_color_text(val) {
                    style.background = Some(c);
                }
            }
            "font-weight" => {
                if val.eq_ignore_ascii_case("bold")
                    || val.parse::<u16>().is_ok_and(|w| w >= 600)
                {
                    style.bold = true;
                }
            }
            "font-style" => {
                if val.eq_ignore_ascii_case("italic") {
                    style.italic = true;
                }
            }
            "text-decoration" => {
                let lv = val.to_ascii_lowercase();
                if lv.contains("underline") {
                    style.underline = true;
                }
                if lv.contains("line-through") {
                    style.strikethrough = true;
                }
            }
            _ => {}
        }
    }
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            let mut entity = String::new();
            let mut found_semi = false;
            while let Some(&nc) = chars.peek() {
                if nc == ';' {
                    chars.next();
                    found_semi = true;
                    break;
                }
                if nc.is_whitespace() || entity.len() > 12 {
                    break;
                }
                entity.push(nc);
                chars.next();
            }
            if found_semi {
                match entity.as_str() {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" => out.push('\''),
                    "nbsp" => out.push(' '),
                    num if num.starts_with("#x") || num.starts_with("#X") => {
                        if let Some(ch) = u32::from_str_radix(&num[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                        {
                            out.push(ch);
                        }
                    }
                    num if num.starts_with('#') => {
                        if let Some(ch) = num[1..].parse::<u32>().ok().and_then(char::from_u32) {
                            out.push(ch);
                        }
                    }
                    other => {
                        out.push('&');
                        out.push_str(other);
                        out.push(';');
                    }
                }
            } else {
                out.push('&');
                out.push_str(&entity);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Render a Text Pin (plain or HTML) onto a DPI-aware `BgraFrame` and also emit word-level
/// bounding boxes (`OcrResult`) powering direct text selection (`E`, `Ctrl+A`, drag-select).
pub fn render_text_card(
    plain: &str,
    html: Option<&str>,
    ignore_html_format: bool,
    settings: &PinSettings,
    dpi_scale: f32,
) -> (BgraFrame, OcrResult) {
    let scale = if settings.text_dpi_aware {
        dpi_scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let use_html = !ignore_html_format && settings.render_html_styles && html.is_some();
    let max_w_logical = if use_html {
        if settings.html_max_width == 0 {
            800.0
        } else {
            settings.html_max_width as f32
        }
    } else if settings.plain_text_max_width == 0 {
        800.0
    } else {
        settings.plain_text_max_width as f32
    };

    let runs = if use_html {
        parse_html_to_runs(html.unwrap_or(plain))
    } else {
        vec![StyledTextRun {
            text: plain.to_string(),
            style: TextRunStyle::default(),
        }]
    };

    let base_fs = (settings.text_font_size.max(10) as f32) * scale;
    let pad = (settings.text_padding as f32 * scale).max(6.0);
    let max_content_w = (max_w_logical * scale - pad * 2.0).max(120.0);

    #[derive(Clone)]
    struct PlacedWord {
        text: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        style: TextRunStyle,
    }

    let mut lines_words: Vec<Vec<PlacedWord>> = vec![Vec::new()];
    let mut cur_x = pad;
    let mut cur_y = pad;
    let line_h = (base_fs * 1.42).ceil();
    let mut max_line_right = pad + 80.0 * scale;

    for run in &runs {
        let fs = base_fs * run.style.font_size_scale;
        for (seg_idx, seg) in run.text.split('\n').enumerate() {
            if seg_idx > 0 {
                cur_x = pad;
                cur_y += line_h;
                lines_words.push(Vec::new());
            }
            for token in split_preserving_words(seg) {
                let tok_w = estimate_card_text_width(&token, fs);
                if cur_x > pad && (cur_x - pad) + tok_w > max_content_w {
                    cur_x = pad;
                    cur_y += line_h;
                    lines_words.push(Vec::new());
                }
                if !token.trim().is_empty() {
                    lines_words.last_mut().unwrap().push(PlacedWord {
                        text: token.clone(),
                        x: cur_x,
                        y: cur_y,
                        w: tok_w,
                        h: fs * 1.15,
                        style: run.style,
                    });
                }
                cur_x += tok_w;
                max_line_right = max_line_right.max(cur_x);
            }
        }
    }

    let width = ((max_line_right + pad).ceil() as u32).clamp(64, 4096);
    let height = ((cur_y + line_h + pad).ceil() as u32).clamp(36, 4096);

    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    fill_solid_bgra(&mut pixels, settings.text_background);
    draw_rect_outline_bgra(
        &mut pixels,
        width,
        height,
        0,
        0,
        width,
        height,
        1,
        RgbaColor::rgb(212, 216, 222),
    );

    let mut draw_items = Vec::new();
    let mut ocr_lines = Vec::new();

    for line in &lines_words {
        if line.is_empty() {
            continue;
        }
        let mut words = Vec::new();
        let mut line_text = String::new();
        let mut line_bounds = RectF::default();

        for w in line {
            let fg = w.style.foreground.unwrap_or(settings.text_foreground);
            if let Some(bg) = w.style.background {
                fill_rect_blend_bgra(
                    &mut pixels,
                    width,
                    height,
                    w.x.round() as u32,
                    w.y.round() as u32,
                    w.w.ceil() as u32,
                    w.h.ceil() as u32,
                    bg,
                );
            }
            let fs_px = (base_fs * w.style.font_size_scale).round() as i32;
            draw_items.push((
                w.x.round() as i32,
                w.y.round() as i32,
                w.text.clone(),
                fs_px,
                w.style.bold,
                w.style.italic,
                fg,
            ));
            if w.style.underline {
                let uy = w.y + w.h - 1.5;
                draw_thick_line_bgra(&mut pixels, width, height, w.x, uy, w.x + w.w, uy, 1.2 * scale, fg);
            }
            if w.style.strikethrough {
                let sy = w.y + w.h * 0.5;
                draw_thick_line_bgra(&mut pixels, width, height, w.x, sy, w.x + w.w, sy, 1.2 * scale, fg);
            }

            let wb = RectF::new(w.x, w.y, w.w, w.h);
            line_bounds = line_bounds.union(wb);
            if !line_text.is_empty() {
                line_text.push(' ');
            }
            line_text.push_str(&w.text);
            words.push(OcrWord {
                text: w.text.clone(),
                bounds: wb,
                confidence: 1.0,
            });
        }

        ocr_lines.push(OcrLine {
            text: line_text,
            bounds: line_bounds,
            words,
            is_vertical: false,
        });
    }

    render_text_lines_onto_bgra(
        &mut pixels,
        width,
        height,
        &settings.text_font_family,
        &draw_items,
    );

    let block_bounds = ocr_lines
        .iter()
        .fold(RectF::default(), |acc, l| acc.union(l.bounds));
    let ocr = OcrResult {
        language_tag: "text-pin".into(),
        image_width: width,
        image_height: height,
        blocks: if ocr_lines.is_empty() {
            Vec::new()
        } else {
            vec![OcrBlock {
                bounds: block_bounds,
                lines: ocr_lines,
            }]
        },
    };

    let mut frame = BgraFrame::from_vec(width, height, width * 4, pixels)
        .unwrap_or_else(|| BgraFrame::new_solid(width, height, settings.text_background));
    frame.dpi_scale = scale;
    (frame, ocr)
}

fn split_preserving_words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in line.chars() {
        if ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(" ".into());
        } else if !ch.is_ascii() && (ch as u32) >= 0x2E80 {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(ch.to_string());
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn estimate_card_text_width(text: &str, font_size: f32) -> f32 {
    let mut w = 0.0f32;
    for ch in text.chars() {
        let f = if ch == ' ' {
            0.32
        } else if !ch.is_ascii() && (ch as u32) >= 0x2E80 {
            1.0
        } else if matches!(ch, 'i' | 'l' | 'I' | '.' | ',' | ':' | ';') {
            0.35
        } else {
            0.56
        };
        w += font_size * f;
    }
    w
}

// ============================================================================
// 3. File Pin Card & Actions
// ============================================================================

/// Metadata entry for one referenced path in a File Pin (never copies file contents).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePinEntry {
    pub path: PathBuf,
    pub display_name: String,
    pub extension: String,
    pub size_bytes: Option<u64>,
    pub size_label: String,
    pub is_dir: bool,
}

/// Computed layout for a File Pin card capped at 1/3 screen height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePinCardLayout {
    pub visible_entries: Vec<FilePinEntry>,
    pub total_count: usize,
    pub overflow_count: usize,
    pub overflow_label: Option<String>,
    pub card_width: u32,
    pub card_height: u32,
    pub header_height: u32,
    pub padding: u32,
    pub row_height: u32,
}

impl FilePinCardLayout {
    /// Hit-test a Y coordinate in card pixel space (`0..card_height`) to the clicked file row index.
    pub fn hit_test_row(&self, card_y: f32) -> Option<usize> {
        let start_y = (self.header_height + self.padding) as f32;
        if card_y < start_y || self.row_height == 0 {
            return None;
        }
        let idx = ((card_y - start_y) / (self.row_height as f32)).floor() as usize;
        if idx < self.visible_entries.len() {
            Some(idx)
        } else {
            None
        }
    }
}

/// Context-menu actions supported by a File Pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilePinAction {
    OpenDefault(usize),
    CopySingleFile(usize),
    CopyAllFiles,
    CopySinglePath(usize),
    CopyAllPaths,
    RevealInExplorer(usize),
}

impl FilePinAction {
    /// Idiomatic Simplified Chinese label for the File Pin context menu.
    pub fn label(&self) -> &'static str {
        match self {
            Self::OpenDefault(_) => "打开文件",
            Self::CopySingleFile(_) => "复制文件",
            Self::CopyAllFiles => "复制全部文件",
            Self::CopySinglePath(_) => "复制路径",
            Self::CopyAllPaths => "复制全部路径",
            Self::RevealInExplorer(_) => "在资源管理器中显示",
        }
    }
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn inspect_file_entries(paths: &[PathBuf]) -> Vec<FilePinEntry> {
    paths
        .iter()
        .map(|p| {
            let display_name = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| p.display().to_string());
            let extension = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_uppercase())
                .unwrap_or_default();
            let meta = std::fs::metadata(p).ok();
            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
            let size_bytes = meta.as_ref().filter(|m| !m.is_dir()).map(|m| m.len());
            let size_label = if is_dir {
                "文件夹".into()
            } else if let Some(sz) = size_bytes {
                format_file_size(sz)
            } else {
                "--".into()
            };
            FilePinEntry {
                path: p.clone(),
                display_name,
                extension,
                size_bytes,
                size_label,
                is_dir,
            }
        })
        .collect()
}

/// Build and render a File Pin card capped at 1/3 screen height (`...N items` overflow footer).
pub fn render_file_card(
    paths: &[PathBuf],
    screen_height_px: u32,
    dpi_scale: f32,
) -> (BgraFrame, FilePinCardLayout) {
    let scale = dpi_scale.clamp(1.0, 4.0);
    let all_entries = inspect_file_entries(paths);
    let total_count = all_entries.len();

    let max_card_h = (screen_height_px / 3).max((120.0 * scale).round() as u32);
    let row_h = (30.0 * scale).round() as u32;
    let header_h = (28.0 * scale).round() as u32;
    let footer_h = (26.0 * scale).round() as u32;
    let pad = (10.0 * scale).round() as u32;

    let max_rows_without_footer = max_card_h
        .saturating_sub(header_h + pad * 2)
        / row_h.max(1);
    let max_rows_with_footer = max_card_h
        .saturating_sub(header_h + footer_h + pad * 2)
        / row_h.max(1);

    let (visible_count, overflow_count) = if total_count <= max_rows_without_footer as usize {
        (total_count, 0)
    } else {
        let vis = (max_rows_with_footer as usize).max(1).min(total_count);
        (vis, total_count.saturating_sub(vis))
    };

    let visible_entries = all_entries[..visible_count].to_vec();
    let overflow_label = if overflow_count > 0 {
        Some(format!("...共 {total_count} 项（另有 {overflow_count} 项）"))
    } else {
        None
    };

    let card_width = (380.0 * scale).round() as u32;
    let raw_h = header_h
        + pad * 2
        + (visible_entries.len().max(1) as u32) * row_h
        + if overflow_label.is_some() { footer_h } else { 0 };
    let card_height = raw_h.min(max_card_h).max((72.0 * scale).round() as u32);

    let bg = RgbaColor::rgb(252, 252, 254);
    let header_bg = RgbaColor::rgb(241, 245, 249);
    let border = RgbaColor::rgb(209, 215, 224);
    let fg = RgbaColor::rgb(30, 35, 42);
    let muted = RgbaColor::rgb(100, 112, 128);

    let mut pixels = vec![0u8; (card_width as usize) * (card_height as usize) * 4];
    fill_solid_bgra(&mut pixels, bg);
    fill_rect_blend_bgra(&mut pixels, card_width, card_height, 0, 0, card_width, header_h, header_bg);
    draw_rect_outline_bgra(&mut pixels, card_width, card_height, 0, 0, card_width, card_height, 1, border);

    let mut draw_items = Vec::new();
    let font_px = (13.0 * scale).round() as i32;
    draw_items.push((
        pad as i32,
        (6.0 * scale).round() as i32,
        format!("文件（共 {total_count} 项）"),
        font_px,
        true,
        false,
        fg,
    ));

    let badge_w = (32.0 * scale).round() as u32;
    let badge_h = (18.0 * scale).round() as u32;
    for (idx, entry) in visible_entries.iter().enumerate() {
        let ry = header_h + pad + (idx as u32) * row_h;
        let badge_color = if entry.is_dir {
            RgbaColor::rgb(245, 158, 11)
        } else {
            RgbaColor::BRAND_BLUE
        };
        fill_rect_blend_bgra(
            &mut pixels,
            card_width,
            card_height,
            pad,
            ry + (4.0 * scale).round() as u32,
            badge_w,
            badge_h,
            badge_color,
        );
        let badge_txt = if entry.is_dir {
            "目录".to_string()
        } else if entry.extension.is_empty() {
            "文件".to_string()
        } else {
            entry.extension.chars().take(4).collect()
        };
        draw_items.push((
            (pad + (3.0 * scale).round() as u32) as i32,
            (ry + (6.0 * scale).round() as u32) as i32,
            badge_txt,
            (9.0 * scale).round() as i32,
            true,
            false,
            RgbaColor::WHITE,
        ));
        let name_trunc: String = entry.display_name.chars().take(28).collect();
        draw_items.push((
            (pad + badge_w + (8.0 * scale).round() as u32) as i32,
            (ry + (5.0 * scale).round() as u32) as i32,
            name_trunc,
            font_px,
            false,
            false,
            fg,
        ));
        draw_items.push((
            (card_width.saturating_sub((82.0 * scale).round() as u32)) as i32,
            (ry + (5.0 * scale).round() as u32) as i32,
            entry.size_label.clone(),
            (11.0 * scale).round() as i32,
            false,
            false,
            muted,
        ));
    }

    if let Some(ref footer) = overflow_label {
        let fy = card_height.saturating_sub(footer_h);
        draw_items.push((
            pad as i32,
            (fy + (4.0 * scale).round() as u32) as i32,
            footer.clone(),
            (12.0 * scale).round() as i32,
            true,
            false,
            muted,
        ));
    }

    render_text_lines_onto_bgra(
        &mut pixels,
        card_width,
        card_height,
        "Microsoft YaHei UI",
        &draw_items,
    );

    let mut frame = BgraFrame::from_vec(card_width, card_height, card_width * 4, pixels)
        .unwrap_or_else(|| BgraFrame::new_solid(card_width, card_height, bg));
    frame.dpi_scale = scale;

    let layout = FilePinCardLayout {
        visible_entries,
        total_count,
        overflow_count,
        overflow_label,
        card_width,
        card_height,
        header_height: header_h,
        padding: pad,
        row_height: row_h,
    };
    (frame, layout)
}

/// Execute a File Pin context-menu action (Open, Reveal in Explorer, or format path copy payload).
pub fn execute_file_pin_action(
    paths: &[PathBuf],
    action: FilePinAction,
) -> Result<String, PinError> {
    match action {
        FilePinAction::CopySinglePath(idx) => {
            let p = paths
                .get(idx)
                .ok_or_else(|| PinError::InvalidState(format!("file index {idx} out of range")))?;
            Ok(p.display().to_string())
        }
        FilePinAction::CopyAllPaths => Ok(paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\r\n")),
        FilePinAction::CopySingleFile(idx) => {
            let p = paths
                .get(idx)
                .ok_or_else(|| PinError::InvalidState(format!("file index {idx} out of range")))?;
            Ok(p.display().to_string())
        }
        FilePinAction::CopyAllFiles => Ok(paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n")),
        FilePinAction::OpenDefault(idx) => {
            let p = paths
                .get(idx)
                .ok_or_else(|| PinError::InvalidState(format!("file index {idx} out of range")))?;
            shell_open_path(p)?;
            Ok(p.display().to_string())
        }
        FilePinAction::RevealInExplorer(idx) => {
            let p = paths
                .get(idx)
                .ok_or_else(|| PinError::InvalidState(format!("file index {idx} out of range")))?;
            reveal_path_in_explorer(p)?;
            Ok(p.display().to_string())
        }
    }
}

#[cfg(target_os = "windows")]
fn shell_open_path(path: &Path) -> Result<(), PinError> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = format!("{}\0", path.display()).encode_utf16().collect();
    let res = unsafe {
        ShellExecuteW(
            None,
            windows::core::PCWSTR(verb.as_ptr()),
            windows::core::PCWSTR(target.as_ptr()),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(PinError::InvalidState(format!(
            "ShellExecuteW failed for {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn shell_open_path(_path: &Path) -> Result<(), PinError> {
    Ok(())
}

#[cfg(target_os = "windows")]
fn reveal_path_in_explorer(path: &Path) -> Result<(), PinError> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
    let args: Vec<u16> = format!("/select,\"{}\"\0", path.display())
        .encode_utf16()
        .collect();
    let res = unsafe {
        ShellExecuteW(
            None,
            windows::core::PCWSTR(verb.as_ptr()),
            windows::core::PCWSTR(exe.as_ptr()),
            windows::core::PCWSTR(args.as_ptr()),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(PinError::InvalidState(format!(
            "explorer reveal failed for {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn reveal_path_in_explorer(_path: &Path) -> Result<(), PinError> {
    Ok(())
}

// ============================================================================
// 4. Image Pin Compositor & Pin Window Chrome Overlay
// ============================================================================

/// Composite an Image Pin's base pixels with its `ImageTransform`, transparency checkerboard,
/// vector annotations (unless hidden via `H`), `[PRO]` OCR text markups, and active selection.
#[allow(clippy::too_many_arguments)]
pub fn composite_image_pin_surface(
    base: &BgraFrame,
    transform: &ImageTransform,
    transparency_mode: TransparencyHitMode,
    scene: &AnnotationScene,
    annotations_hidden: bool,
    markups: &[TextMarkup],
    selection_rects: &[RectF],
) -> BgraFrame {
    let needs_checker = transparency_mode == TransparencyHitMode::Checkerboard;
    let needs_annots = !annotations_hidden && !scene.items.is_empty();
    let needs_markups = !markups.is_empty() || !selection_rects.is_empty();

    // Zero-copy fast path: when no pixel overlays are active, avoid cloning 33 MiB of raw pixels!
    if !needs_checker && !needs_annots && !needs_markups {
        return if transform.is_identity() {
            base.clone()
        } else {
            base.apply_transform(transform)
        };
    }

    // First apply markups & annotations in pre-transform image coordinates so rotation/flip tracks them!
    let mut pixels = base.data.to_vec();
    let w = base.width;
    let h = base.height;
    let stride = base.stride;

    if needs_checker {
        composite_over_checkerboard_bgra(&mut pixels, w, h, stride, 8);
    }

    if needs_annots {
        render_pin_annotations_bgra(&mut pixels, w, h, stride, scene);
    }

    if needs_markups {
        render_text_markups_bgra(&mut pixels, w, h, stride, markups, selection_rects);
    }

    let combined = BgraFrame::from_vec(w, h, stride, pixels).unwrap_or_else(|| base.clone());
    if transform.is_identity() {
        combined
    } else {
        combined.apply_transform(transform)
    }
}

/// Overlay ONLY static content chrome (drop shadow edge, click-through green halo, status banner,
/// and optional `F2` title pill) WITHOUT baking the transient focus/lock perimeter border ring.
/// Keeping the border separate lets focus/lock switches repaint only the 2px perimeter in `< 0.5 ms`!
#[allow(clippy::too_many_arguments)]
pub fn apply_pin_static_chrome_bgra(
    surface: &BgraFrame,
    click_through_halo: Option<RgbaColor>,
    show_shadow: bool,
    title: Option<&str>,
    title_position: PinTitlePosition,
    status_banner: Option<&str>,
) -> BgraFrame {
    let clean_title = title.filter(|t| !t.trim().is_empty());
    let has_shadow = show_shadow && surface.width >= 4 && surface.height >= 4;
    if !has_shadow && click_through_halo.is_none() && clean_title.is_none() && status_banner.is_none() {
        return surface.clone();
    }
    apply_pin_chrome_bgra(
        surface,
        None,
        0,
        click_through_halo,
        show_shadow,
        clean_title,
        title_position,
        status_banner,
    )
}

/// Paint a focus or lock perimeter border ring directly onto a `BgraFrame` (only touches `O(W + H)`
/// perimeter pixels; returns immediately with zero work when `border_color` is `None`).
pub fn paint_pin_border_in_place_bgra(
    surface: &mut BgraFrame,
    border_color: Option<RgbaColor>,
    border_width: u32,
) {
    let Some(bc) = border_color else {
        return;
    };
    if border_width == 0 || surface.width == 0 || surface.height == 0 {
        return;
    }
    let w = surface.width;
    let h = surface.height;
    let pixels = std::sync::Arc::make_mut(&mut surface.data);
    draw_rect_outline_bgra(
        pixels,
        w,
        h,
        0,
        0,
        w,
        h,
        border_width.min(w / 2).min(h / 2),
        bc,
    );
}

#[inline(always)]
fn premul_div255(x: u32) -> u8 {
    let t = x + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// Blend a filled rectangle directly onto a strided premultiplied BGRA8 buffer (e.g. `CachedDib`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_rect_premul_bgra(
    dst_premul: &mut [u8],
    dst_stride_bytes: usize,
    width: u32,
    height: u32,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    color: RgbaColor,
) {
    if rw == 0 || rh == 0 || color.a == 0 || width == 0 || height == 0 {
        return;
    }
    let x0 = rx.min(width) as usize;
    let y0 = ry.min(height) as usize;
    let x1 = rx.saturating_add(rw).min(width) as usize;
    let y1 = ry.saturating_add(rh).min(height) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let a = color.a as u32;
    if a == 255 {
        let solid = [color.b, color.g, color.r, 255u8];
        for y in y0..y1 {
            let row_off = y * dst_stride_bytes;
            let end = row_off + x1 * 4;
            if end > dst_premul.len() {
                break;
            }
            for px in dst_premul[row_off + x0 * 4..end].chunks_exact_mut(4) {
                px.copy_from_slice(&solid);
            }
        }
    } else {
        let inv = 255 - a;
        let sb_p = premul_div255(color.b as u32 * a);
        let sg_p = premul_div255(color.g as u32 * a);
        let sr_p = premul_div255(color.r as u32 * a);
        let sa_u8 = a as u8;
        for y in y0..y1 {
            let row_off = y * dst_stride_bytes;
            let end = row_off + x1 * 4;
            if end > dst_premul.len() {
                break;
            }
            for px in dst_premul[row_off + x0 * 4..end].chunks_exact_mut(4) {
                px[0] = sb_p.saturating_add(premul_div255(px[0] as u32 * inv));
                px[1] = sg_p.saturating_add(premul_div255(px[1] as u32 * inv));
                px[2] = sr_p.saturating_add(premul_div255(px[2] as u32 * inv));
                px[3] = sa_u8.saturating_add(premul_div255(px[3] as u32 * inv));
            }
        }
    }
}

/// Paint ONLY the thin outer focus/lock perimeter ring directly onto a premultiplied BGRA8
/// DIB buffer (`O(W + H)` pixels, `< 0.05 ms` even at 4K, zero heap allocation!).
pub fn paint_premul_border_bgra(
    dst_premul: &mut [u8],
    dst_stride_bytes: usize,
    width: u32,
    height: u32,
    border_color: RgbaColor,
    border_width: u32,
) {
    if width == 0 || height == 0 || border_width == 0 || border_color.a == 0 {
        return;
    }
    let t = border_width.min(width / 2).min(height / 2).max(1);
    fill_rect_premul_bgra(dst_premul, dst_stride_bytes, width, height, 0, 0, width, t, border_color);
    fill_rect_premul_bgra(
        dst_premul,
        dst_stride_bytes,
        width,
        height,
        0,
        height.saturating_sub(t),
        width,
        t,
        border_color,
    );
    let inner_h = height.saturating_sub(t * 2);
    if inner_h > 0 {
        fill_rect_premul_bgra(
            dst_premul,
            dst_stride_bytes,
            width,
            height,
            0,
            t,
            t,
            inner_h,
            border_color,
        );
        fill_rect_premul_bgra(
            dst_premul,
            dst_stride_bytes,
            width,
            height,
            width.saturating_sub(t),
            t,
            t,
            inner_h,
            border_color,
        );
    }
}

/// Paint static 1px shadow + optional 4px click-through halo directly onto premultiplied DIB bits
/// (used by fast zero-alloc Thumbnail/ROI viewport resampling!).
pub(crate) fn paint_premul_static_edges_bgra(
    dst_premul: &mut [u8],
    dst_stride_bytes: usize,
    width: u32,
    height: u32,
    show_shadow: bool,
    click_through_halo: Option<RgbaColor>,
) {
    if show_shadow && width >= 4 && height >= 4 {
        let shadow_col = RgbaColor::rgba(0, 0, 0, 56);
        fill_rect_premul_bgra(
            dst_premul,
            dst_stride_bytes,
            width,
            height,
            0,
            height - 1,
            width,
            1,
            shadow_col,
        );
        fill_rect_premul_bgra(
            dst_premul,
            dst_stride_bytes,
            width,
            height,
            width - 1,
            0,
            1,
            height - 1,
            shadow_col,
        );
    }
    if let Some(halo) = click_through_halo {
        let t = 4.min(width / 2).min(height / 2);
        if t > 0 {
            paint_premul_border_bgra(dst_premul, dst_stride_bytes, width, height, halo, t);
        }
    }
}

/// Restore ONLY the `ring`-pixel outer perimeter of a premultiplied BGRA8 DIB directly from
/// `clean_content` (and optional `src_roi` when in Thumbnail/ROI mode), touching ONLY `O(W + H)`
/// perimeter pixels so focus loss / border color swap finishes in `< 0.5 ms` with ZERO full
/// image re-composite or 66 MiB copy!
#[allow(clippy::too_many_arguments)]
pub fn restore_premul_perimeter_from_content(
    dst_premul: &mut [u8],
    dst_stride_bytes: usize,
    win_w: u32,
    win_h: u32,
    clean_content: &BgraFrame,
    src_roi: Option<RectF>,
    ring: u32,
    show_shadow_if_roi: bool,
    click_through_halo_if_roi: Option<RgbaColor>,
) {
    if win_w == 0 || win_h == 0 || ring == 0 || clean_content.width == 0 || clean_content.height == 0 {
        return;
    }
    let t = ring.min(win_w / 2).min(win_h / 2).max(1);
    let src_stride = clean_content.stride as usize;
    let sw = clean_content.width;
    let sh = clean_content.height;

    let (roi_x, roi_y, roi_w, roi_h) = if let Some(r) = src_roi {
        (
            r.x.clamp(0.0, (sw - 1) as f32) as f64,
            r.y.clamp(0.0, (sh - 1) as f32) as f64,
            r.width.max(1.0).min(sw as f32) as f64,
            r.height.max(1.0).min(sh as f32) as f64,
        )
    } else {
        (0.0, 0.0, sw as f64, sh as f64)
    };
    let is_1to1 = src_roi.is_none() && win_w == sw && win_h == sh;
    let scale_x = roi_w / (win_w as f64);
    let scale_y = roi_h / (win_h as f64);
    let max_sx = (sw - 1) as usize;
    let max_sy = (sh - 1) as usize;

    let write_px = |dst_buf: &mut [u8], dx: u32, dy: u32| {
        let (sx, sy) = if is_1to1 {
            (dx as usize, dy as usize)
        } else {
            let sx = ((roi_x + (dx as f64 + 0.5) * scale_x).floor() as isize)
                .clamp(0, max_sx as isize) as usize;
            let sy = ((roi_y + (dy as f64 + 0.5) * scale_y).floor() as isize)
                .clamp(0, max_sy as isize) as usize;
            (sx, sy)
        };
        let sidx = sy * src_stride + sx * 4;
        let didx = (dy as usize) * dst_stride_bytes + (dx as usize) * 4;
        if sidx + 4 <= clean_content.data.len() && didx + 4 <= dst_buf.len() {
            let a = clean_content.data[sidx + 3] as u32;
            dst_buf[didx] = premul_div255(clean_content.data[sidx] as u32 * a);
            dst_buf[didx + 1] = premul_div255(clean_content.data[sidx + 1] as u32 * a);
            dst_buf[didx + 2] = premul_div255(clean_content.data[sidx + 2] as u32 * a);
            dst_buf[didx + 3] = a as u8;
        }
    };

    // Top `t` rows
    for dy in 0..t {
        for dx in 0..win_w {
            write_px(dst_premul, dx, dy);
        }
    }
    // Bottom `t` rows
    let bot_start = win_h.saturating_sub(t).max(t);
    for dy in bot_start..win_h {
        for dx in 0..win_w {
            write_px(dst_premul, dx, dy);
        }
    }
    // Left & right `t` columns on interior rows
    for dy in t..bot_start {
        for dx in 0..t {
            write_px(dst_premul, dx, dy);
        }
        let right_start = win_w.saturating_sub(t).max(t);
        for dx in right_start..win_w {
            write_px(dst_premul, dx, dy);
        }
    }

    if src_roi.is_some() {
        paint_premul_static_edges_bgra(
            dst_premul,
            dst_stride_bytes,
            win_w,
            win_h,
            show_shadow_if_roi,
            click_through_halo_if_roi,
        );
    }
}

/// Paint a live right-drag ROI selection dim mask + crisp brand-blue selection outline directly
/// onto a premultiplied BGRA8 scaled DIB buffer (ZERO base image re-composite!).
pub fn paint_roi_drag_overlay_premul_bgra(
    dst_premul: &mut [u8],
    dst_stride_bytes: usize,
    width: u32,
    height: u32,
    roi_client: RectF,
) {
    if width == 0 || height == 0 {
        return;
    }
    let rx = roi_client.x.floor().max(0.0).min(width as f32) as u32;
    let ry = roi_client.y.floor().max(0.0).min(height as f32) as u32;
    let rx2 = roi_client.right().ceil().max(rx as f32).min(width as f32) as u32;
    let ry2 = roi_client.bottom().ceil().max(ry as f32).min(height as f32) as u32;
    let rw = rx2.saturating_sub(rx);
    let rh = ry2.saturating_sub(ry);
    if rw == 0 || rh == 0 {
        return;
    }

    let dim = RgbaColor::rgba(0, 0, 0, 110);
    if ry > 0 {
        fill_rect_premul_bgra(dst_premul, dst_stride_bytes, width, height, 0, 0, width, ry, dim);
    }
    if ry2 < height {
        fill_rect_premul_bgra(
            dst_premul,
            dst_stride_bytes,
            width,
            height,
            0,
            ry2,
            width,
            height - ry2,
            dim,
        );
    }
    if rx > 0 {
        fill_rect_premul_bgra(dst_premul, dst_stride_bytes, width, height, 0, ry, rx, rh, dim);
    }
    if rx2 < width {
        fill_rect_premul_bgra(
            dst_premul,
            dst_stride_bytes,
            width,
            height,
            rx2,
            ry,
            width - rx2,
            rh,
            dim,
        );
    }

    // Crisp 2px brand-blue border around the selected ROI sub-rect
    let t = 2.min(rw).min(rh);
    let bc = RgbaColor::BRAND_BLUE;
    fill_rect_premul_bgra(dst_premul, dst_stride_bytes, width, height, rx, ry, rw, t, bc);
    fill_rect_premul_bgra(
        dst_premul,
        dst_stride_bytes,
        width,
        height,
        rx,
        ry + rh - t,
        rw,
        t,
        bc,
    );
    let inner_h = rh.saturating_sub(t * 2);
    if inner_h > 0 {
        fill_rect_premul_bgra(dst_premul, dst_stride_bytes, width, height, rx, ry + t, t, inner_h, bc);
        fill_rect_premul_bgra(
            dst_premul,
            dst_stride_bytes,
            width,
            height,
            rx + rw - t,
            ry + t,
            t,
            inner_h,
            bc,
        );
    }
}

/// Overlay focus border, lock border, click-through green halo, drop shadow edge,
/// and optional `F2` title pill onto a pin's output surface.
#[allow(clippy::too_many_arguments)]
pub fn apply_pin_chrome_bgra(
    surface: &BgraFrame,
    border_color: Option<RgbaColor>,
    border_width: u32,
    click_through_halo: Option<RgbaColor>,
    show_shadow: bool,
    title: Option<&str>,
    title_position: PinTitlePosition,
    status_banner: Option<&str>,
) -> BgraFrame {
    let w = surface.width;
    let h = surface.height;
    let mut pixels = surface.data.to_vec();

    if show_shadow && w >= 4 && h >= 4 {
        // Subtle 1px ambient dark shadow perimeter along right & bottom edges
        let shadow_col = RgbaColor::rgba(0, 0, 0, 56);
        fill_rect_blend_bgra(&mut pixels, w, h, 0, h - 1, w, 1, shadow_col);
        fill_rect_blend_bgra(&mut pixels, w, h, w - 1, 0, 1, h.saturating_sub(1), shadow_col);
    }
    if let Some(halo) = click_through_halo {
        draw_rect_outline_bgra(&mut pixels, w, h, 0, 0, w, h, 4.min(w / 2).min(h / 2), halo);
    }
    if let Some(bc) = border_color
        && border_width > 0
    {
        draw_rect_outline_bgra(
            &mut pixels,
            w,
            h,
            0,
            0,
            w,
            h,
            border_width.min(w / 2).min(h / 2),
            bc,
        );
    }

    if let Some(banner) = status_banner {
        let lines: Vec<&str> = banner.lines().filter(|l| !l.trim().is_empty()).collect();
        let line_count = lines.len().max(1) as u32;
        let line_h = 18u32;
        let bh = (line_count * line_h + 10).min(h);
        let by = h.saturating_sub(bh) / 2;
        fill_rect_blend_bgra(
            &mut pixels,
            w,
            h,
            0,
            by,
            w,
            bh,
            RgbaColor::rgba(20, 24, 30, 218),
        );
        let banner_items: Vec<(i32, i32, String, i32, bool, bool, RgbaColor)> = lines
            .into_iter()
            .enumerate()
            .map(|(idx, line)| {
                let is_primary = idx == 0;
                (
                    8,
                    (by + 5 + (idx as u32) * line_h) as i32,
                    line.to_string(),
                    if is_primary { 13 } else { 11 },
                    is_primary,
                    false,
                    if is_primary {
                        RgbaColor::WHITE
                    } else {
                        RgbaColor::rgb(190, 204, 224)
                    },
                )
            })
            .collect();
        render_text_lines_onto_bgra(
            &mut pixels,
            w,
            h,
            "Microsoft YaHei UI",
            &banner_items,
        );
    }

    if let Some(title_text) = title.filter(|t| !t.trim().is_empty()) {
        let pill_h = 22u32.min(h);
        let est_text_w: u32 = title_text
            .chars()
            .map(|c| if c.is_ascii() { 8u32 } else { 14u32 })
            .sum();
        let pill_w = ((est_text_w + 20).min(w)).max(48.min(w));
        let px = (w.saturating_sub(pill_w)) / 2;
        let py = match title_position {
            PinTitlePosition::TopCenter => 4.min(h.saturating_sub(pill_h)),
            PinTitlePosition::BottomCenter => h.saturating_sub(pill_h + 4),
        };
        fill_rect_blend_bgra(
            &mut pixels,
            w,
            h,
            px,
            py,
            pill_w,
            pill_h,
            RgbaColor::rgba(24, 24, 28, 200),
        );
        render_text_lines_onto_bgra(
            &mut pixels,
            w,
            h,
            "Microsoft YaHei UI",
            &[(
                (px + 8) as i32,
                (py + 3) as i32,
                title_text.to_string(),
                13,
                false,
                false,
                RgbaColor::WHITE,
            )],
        );
    }

    let mut out = BgraFrame::from_vec(w, h, surface.stride, pixels)
        .unwrap_or_else(|| surface.clone());
    out.origin = surface.origin;
    out.dpi_scale = surface.dpi_scale;
    out
}

/// Alpha-blend `src` BGRA frame over `dst` at signed offset `(dst_x, dst_y)` with bounds clipping.
pub(crate) fn blit_bgra_over(dst: &mut BgraFrame, src: &BgraFrame, dst_x: i32, dst_y: i32) {
    if dst.width == 0 || dst.height == 0 || src.width == 0 || src.height == 0 {
        return;
    }
    let dw = dst.width as i32;
    let dh = dst.height as i32;
    let sw = src.width as i32;
    let sh = src.height as i32;
    let dst_stride = dst.stride as usize;
    let src_stride = src.stride as usize;
    let dst_buf = std::sync::Arc::make_mut(&mut dst.data);

    let y0 = dst_y.max(0);
    let y1 = (dst_y + sh).min(dh);
    let x0 = dst_x.max(0);
    let x1 = (dst_x + sw).min(dw);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    for y in y0..y1 {
        let sy = (y - dst_y) as usize;
        let srow = sy * src_stride;
        let drow = (y as usize) * dst_stride;
        for x in x0..x1 {
            let sx = (x - dst_x) as usize;
            let sidx = srow + sx * 4;
            let didx = drow + (x as usize) * 4;
            let a = src.data[sidx + 3];
            if a == 0 {
                continue;
            }
            if a == 255 {
                dst_buf[didx..didx + 4].copy_from_slice(&src.data[sidx..sidx + 4]);
            } else {
                let col = RgbaColor::rgba(
                    src.data[sidx + 2],
                    src.data[sidx + 1],
                    src.data[sidx],
                    a,
                );
                blend_pixel_bgra(&mut dst_buf[didx..didx + 4], col, a as f32 / 255.0);
            }
        }
    }
}

/// Draw a live translucent dim mask + crisp brand-blue selection frame for right-drag ROI cropping.
pub(crate) fn draw_roi_selection_overlay_bgra(frame: &mut BgraFrame, roi: RectF) {
    let w = frame.width;
    let h = frame.height;
    if w == 0 || h == 0 || frame.stride != w * 4 {
        return;
    }
    let rx = roi.x.floor().max(0.0) as u32;
    let ry = roi.y.floor().max(0.0) as u32;
    let rx2 = roi.right().ceil().min(w as f32).max(rx as f32) as u32;
    let ry2 = roi.bottom().ceil().min(h as f32).max(ry as f32) as u32;
    let rw = rx2.saturating_sub(rx);
    let rh = ry2.saturating_sub(ry);
    if rw == 0 || rh == 0 {
        return;
    }

    let pixels = std::sync::Arc::make_mut(&mut frame.data);
    let dim = RgbaColor::rgba(0, 0, 0, 110);
    // Top band
    if ry > 0 {
        fill_rect_blend_bgra(pixels, w, h, 0, 0, w, ry, dim);
    }
    // Bottom band
    if ry2 < h {
        fill_rect_blend_bgra(pixels, w, h, 0, ry2, w, h - ry2, dim);
    }
    // Left band
    if rx > 0 {
        fill_rect_blend_bgra(pixels, w, h, 0, ry, rx, rh, dim);
    }
    // Right band
    if rx2 < w {
        fill_rect_blend_bgra(pixels, w, h, rx2, ry, w - rx2, rh, dim);
    }
    // Bright border around the selected ROI sub-rect
    draw_rect_outline_bgra(
        pixels,
        w,
        h,
        rx,
        ry,
        rw,
        rh,
        2.min(rw).min(rh),
        RgbaColor::BRAND_BLUE,
    );
}

fn render_pin_annotations_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    stride: u32,
    scene: &AnnotationScene,
) {
    // Fast direct software renderer for vector annotations carried on an Image Pin.
    // Assumes compact stride == width * 4 when invoking line helpers.
    if stride != width * 4 {
        return;
    }
    for item in &scene.items {
        if !item.visible {
            continue;
        }
        match &item.kind {
            AnnotationKind::Geometry(g) => {
                let c = g.color.with_alpha((g.color.a as f32 * g.opacity).round() as u8);
                let x = g.bounds.x.max(0.0) as u32;
                let y = g.bounds.y.max(0.0) as u32;
                let rw = g.bounds.width.max(1.0) as u32;
                let rh = g.bounds.height.max(1.0) as u32;
                if g.filled {
                    fill_rect_blend_bgra(pixels, width, height, x, y, rw, rh, c);
                } else {
                    draw_rect_outline_bgra(
                        pixels,
                        width,
                        height,
                        x,
                        y,
                        rw,
                        rh,
                        g.stroke_width.round().max(1.0) as u32,
                        c,
                    );
                }
            }
            AnnotationKind::Arrow(a) => {
                let c = a.color.with_alpha((a.color.a as f32 * a.opacity).round() as u8);
                draw_thick_line_bgra(
                    pixels,
                    width,
                    height,
                    a.start.x,
                    a.start.y,
                    a.end.x,
                    a.end.y,
                    a.stroke_width.max(1.5),
                    c,
                );
            }
            AnnotationKind::Pencil(p) => {
                let c = p.color.with_alpha((p.color.a as f32 * p.opacity).round() as u8);
                for seg in p.points.windows(2) {
                    draw_thick_line_bgra(
                        pixels,
                        width,
                        height,
                        seg[0].x,
                        seg[0].y,
                        seg[1].x,
                        seg[1].y,
                        p.stroke_width.max(1.0),
                        c,
                    );
                }
            }
            AnnotationKind::Polyline(p) => {
                let c = p.color.with_alpha((p.color.a as f32 * p.opacity).round() as u8);
                for seg in p.points.windows(2) {
                    draw_thick_line_bgra(
                        pixels,
                        width,
                        height,
                        seg[0].x,
                        seg[0].y,
                        seg[1].x,
                        seg[1].y,
                        p.stroke_width.max(1.0),
                        c,
                    );
                }
            }
            AnnotationKind::Highlighter(h) => {
                let c = h.color.with_alpha((h.color.a as f32 * h.opacity * 0.5).round() as u8);
                match h.geometry {
                    HighlighterGeometry::Line { start, end } => {
                        draw_thick_line_bgra(
                            pixels,
                            width,
                            height,
                            start.x,
                            start.y,
                            end.x,
                            end.y,
                            h.stroke_width.max(6.0),
                            c,
                        );
                    }
                    HighlighterGeometry::Rect(r) => {
                        fill_rect_blend_bgra(
                            pixels,
                            width,
                            height,
                            r.x.max(0.0) as u32,
                            r.y.max(0.0) as u32,
                            r.width.max(1.0) as u32,
                            r.height.max(1.0) as u32,
                            c,
                        );
                    }
                }
            }
            AnnotationKind::Mosaic(m) => {
                if let MosaicRegion::Rect { bounds, .. } = &m.region {
                    let block = (m.strength as u32 / 5).max(4);
                    pixelate_rect_bgra(
                        pixels,
                        width,
                        height,
                        bounds.x.max(0.0) as u32,
                        bounds.y.max(0.0) as u32,
                        bounds.width.max(1.0) as u32,
                        bounds.height.max(1.0) as u32,
                        block,
                    );
                }
            }
            AnnotationKind::Text(t) => {
                render_text_lines_onto_bgra(
                    pixels,
                    width,
                    height,
                    &t.font_family,
                    &[(
                        t.position.x.round() as i32,
                        t.position.y.round() as i32,
                        t.text.clone(),
                        (t.font_size * t.scale).round().max(10.0) as i32,
                        t.bold,
                        t.italic,
                        t.color,
                    )],
                );
            }
            AnnotationKind::SerialNumber(s) => {
                let r = s.radius.round().max(8.0) as u32;
                let x = (s.position.x - s.radius).max(0.0) as u32;
                let y = (s.position.y - s.radius).max(0.0) as u32;
                fill_rect_blend_bgra(pixels, width, height, x, y, r * 2, r * 2, s.color);
            }
            _ => {}
        }
    }
}

// ============================================================================
// Low-level BGRA pixel drawing & Win32 GDI text helper
// ============================================================================

fn fill_solid_bgra(pixels: &mut [u8], color: RgbaColor) {
    for px in pixels.chunks_exact_mut(4) {
        px[0] = color.b;
        px[1] = color.g;
        px[2] = color.r;
        px[3] = color.a;
    }
}

fn fill_checkerboard_rect_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    cell: u32,
) {
    let cell = cell.max(2);
    let x_end = (rx + rw).min(width);
    let y_end = (ry + rh).min(height);
    for y in ry..y_end {
        for x in rx..x_end {
            let light = (((x - rx) / cell) + ((y - ry) / cell)) % 2 == 0;
            let v = if light { 238u8 } else { 200u8 };
            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            pixels[idx] = v;
            pixels[idx + 1] = v;
            pixels[idx + 2] = v;
            pixels[idx + 3] = 255;
        }
    }
}

pub(crate) fn composite_over_checkerboard_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    stride: u32,
    cell: u32,
) {
    let cell = cell.max(2);
    for y in 0..height {
        let row_off = (y as usize) * (stride as usize);
        for x in 0..width {
            let idx = row_off + (x as usize) * 4;
            let a = pixels[idx + 3];
            if a < 255 {
                let light = ((x / cell) + (y / cell)) % 2 == 0;
                let bg = if light { 240.0f32 } else { 204.0f32 };
                let alpha = a as f32 / 255.0;
                let inv = 1.0 - alpha;
                pixels[idx] = (pixels[idx] as f32 * alpha + bg * inv).round() as u8;
                pixels[idx + 1] = (pixels[idx + 1] as f32 * alpha + bg * inv).round() as u8;
                pixels[idx + 2] = (pixels[idx + 2] as f32 * alpha + bg * inv).round() as u8;
                pixels[idx + 3] = 255;
            }
        }
    }
}

pub(crate) fn fill_rect_blend_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    color: RgbaColor,
) {
    let x_end = rx.saturating_add(rw).min(width);
    let y_end = ry.saturating_add(rh).min(height);
    let alpha = color.a as f32 / 255.0;
    for y in ry.min(height)..y_end {
        for x in rx.min(width)..x_end {
            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            blend_pixel_bgra(&mut pixels[idx..idx + 4], color, alpha);
        }
    }
}

pub(crate) fn draw_rect_outline_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    thickness: u32,
    color: RgbaColor,
) {
    if rw == 0 || rh == 0 || thickness == 0 {
        return;
    }
    let t = thickness.min(rw).min(rh);
    fill_rect_blend_bgra(pixels, width, height, rx, ry, rw, t, color);
    fill_rect_blend_bgra(pixels, width, height, rx, ry + rh - t, rw, t, color);
    fill_rect_blend_bgra(pixels, width, height, rx, ry + t, t, rh.saturating_sub(t * 2), color);
    fill_rect_blend_bgra(
        pixels,
        width,
        height,
        rx + rw - t,
        ry + t,
        t,
        rh.saturating_sub(t * 2),
        color,
    );
}

fn pixelate_rect_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    block: u32,
) {
    let x_end = rx.saturating_add(rw).min(width);
    let y_end = ry.saturating_add(rh).min(height);
    let step = block.max(2);
    let mut y = ry.min(height);
    while y < y_end {
        let mut x = rx.min(width);
        while x < x_end {
            let sx = (x + step / 2).min(x_end - 1);
            let sy = (y + step / 2).min(y_end - 1);
            let sidx = ((sy as usize) * (width as usize) + (sx as usize)) * 4;
            let sample = [pixels[sidx], pixels[sidx + 1], pixels[sidx + 2], pixels[sidx + 3]];
            for by in y..(y + step).min(y_end) {
                for bx in x..(x + step).min(x_end) {
                    let didx = ((by as usize) * (width as usize) + (bx as usize)) * 4;
                    pixels[didx..didx + 4].copy_from_slice(&sample);
                }
            }
            x += step;
        }
        y += step;
    }
}

/// Render styled text lines onto an existing BGRA pixel buffer using Windows GDI ClearType
/// (cleanly preserving opaque alpha).
pub(crate) fn render_text_lines_onto_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    font_family: &str,
    items: &[(i32, i32, String, i32, bool, bool, RgbaColor)],
) {
    if items.is_empty() || width == 0 || height == 0 {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
            SelectObject, SetBkMode, SetTextColor, TextOutW, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, FF_DONTCARE,
            OUT_TT_PRECIS, TRANSPARENT,
        };

        unsafe {
            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                return;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            else {
                let _ = DeleteDC(hdc);
                return;
            };
            if hbm.is_invalid() || bits_ptr.is_null() {
                let _ = DeleteDC(hdc);
                return;
            }
            let old_bm = SelectObject(hdc, hbm.into());
            let dst = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, pixels.len());
            dst.copy_from_slice(pixels);

            // Set DIB sentinel alpha = 0xFF prior to GDI TextOutW: GDI clears byte 3 to 0x00 on
            // every pixel touched by glyph rendering (even pure-black text on transparent black).
            for px in dst.chunks_exact_mut(4) {
                px[3] = 0xFF;
            }

            let _ = SetBkMode(hdc, TRANSPARENT);
            let effective_family = if font_family.trim().is_empty() {
                "Microsoft YaHei UI"
            } else {
                font_family.trim()
            };
            let face: Vec<u16> = format!("{effective_family}\0").encode_utf16().collect();

            for (x, y, text, font_px, bold, italic, color) in items {
                let hfont = CreateFontW(
                    -(*font_px).max(8),
                    0,
                    0,
                    0,
                    if *bold { 700 } else { 400 },
                    u32::from(*italic),
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_TT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    FF_DONTCARE.0 as u32,
                    windows::core::PCWSTR(face.as_ptr()),
                );
                if !hfont.is_invalid() {
                    let old_f = SelectObject(hdc, hfont.into());
                    let cref = COLORREF(
                        (color.r as u32) | ((color.g as u32) << 8) | ((color.b as u32) << 16),
                    );
                    let _ = SetTextColor(hdc, cref);
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let _ = TextOutW(hdc, *x, *y, &wide);
                    let _ = SelectObject(hdc, old_f);
                    let _ = DeleteObject(hfont.into());
                }
            }

            // Copy rendered RGB back and restore opaque alpha (255) on glyph-touched pixels
            // (including transparent PNG areas where oa == 0), while keeping exact original alpha
            // on untouched pixels.
            for (dst_px, orig_px) in dst.chunks_exact(4).zip(pixels.chunks_exact_mut(4)) {
                let rgb_changed =
                    dst_px[0] != orig_px[0] || dst_px[1] != orig_px[1] || dst_px[2] != orig_px[2];
                let gdi_touched = dst_px[3] != 0xFF || rgb_changed;
                let oa = orig_px[3];
                orig_px[0] = dst_px[0];
                orig_px[1] = dst_px[1];
                orig_px[2] = dst_px[2];
                orig_px[3] = if gdi_touched { 255 } else { oa };
            }

            let _ = SelectObject(hdc, old_bm);
            let _ = DeleteObject(hbm.into());
            let _ = DeleteDC(hdc);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (pixels, width, height, font_family, items);
    }
}
