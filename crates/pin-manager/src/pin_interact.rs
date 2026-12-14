//! Inline OCR Text Selection & `[PRO/PAID]` Text Markup Quick-Menu on Image and Text Pins.
//!
//! Covers:
//! - Hit-testing & continuous reading-order drag selection over `OcrResult` word bounding boxes
//! - Double-click selection respecting `OcrDoubleClickScope::Paragraph` vs `SingleLine`
//! - `Ctrl+A` select all, `E` toggle selectable mode, `Alt+Drag` bypass text to move pin
//! - `[PRO/PAID]` floating Text Markup Quick-Menu with 4 styles (`Highlight`, `WavyUnderline`,
//!   `Underline`, `Strikethrough`) in 5 customizable palette colors + direct BGRA rendering!

use crate::cards::render_text_lines_onto_bgra;
use crate::formula::{blend_pixel_bgra, draw_thick_line_bgra};
use core_types::config::OcrDoubleClickScope;
use core_types::{
    BgraFrame, ImageTransform, OcrResult, PhysicalRect, PinThumbnailState, PointF, RectF,
    RgbaColor, TextMarkup, TextMarkupStyle,
};

/// Flattened reference to a single word inside an attached `OcrResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWordEntry {
    pub flat_idx: usize,
    pub block_idx: usize,
    pub line_idx: usize,
    pub word_idx: usize,
    pub text: String,
    pub bounds: RectF,
}

/// Outcome of a mouse-down over a pin that has inline OCR/text selection enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerOcrOutcome {
    /// Text selection drag started on/near OCR word(s).
    StartedSelection,
    /// `Alt` was held: bypass text selection so the user can move the pin cleanly.
    BypassToMovePin,
    /// Selection is disabled or pointer is not on a word (caller may drag/move pin).
    NotHandled,
}

/// Action chosen from the `[PRO/PAID]` floating Text Markup Quick-Menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkupMenuAction {
    CopySelectedText,
    TranslateSelectedText,
    ApplyMarkup {
        style: TextMarkupStyle,
        color: RgbaColor,
    },
    ClearSelection,
}

/// Idiomatic Simplified Chinese label for a `[PRO/PAID]` inline text markup style.
pub fn text_markup_style_label(style: TextMarkupStyle) -> &'static str {
    match style {
        TextMarkupStyle::Highlight => "高亮",
        TextMarkupStyle::WavyUnderline => "波浪",
        TextMarkupStyle::Underline => "下划线",
        TextMarkupStyle::Strikethrough => "删除线",
    }
}

impl MarkupMenuAction {
    /// Idiomatic Simplified Chinese button label for the `[PRO/PAID]` quick-menu.
    pub fn label(&self) -> &'static str {
        match self {
            Self::CopySelectedText => "复制",
            Self::TranslateSelectedText => "翻译",
            Self::ApplyMarkup { style, .. } => text_markup_style_label(*style),
            Self::ClearSelection => "取消选择",
        }
    }
}

/// Layout button inside the `[PRO/PAID]` Text Markup Quick-Menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkupMenuButton {
    pub bounds: RectF,
    pub action: MarkupMenuAction,
}

impl MarkupMenuButton {
    /// Simplified Chinese button label (`复制`, `高亮`, `波浪线`, `下划线`, `删除线`).
    pub fn label(&self) -> &'static str {
        self.action.label()
    }
}

/// Floating `[PRO/PAID]` Quick-Menu anchored next to an active OCR text selection.
#[derive(Debug, Clone, PartialEq)]
pub struct TextMarkupQuickMenu {
    pub anchor_bounds: RectF,
    pub active_style: TextMarkupStyle,
    pub palette: [RgbaColor; 5],
    pub selected_color_index: usize,
    pub buttons: Vec<MarkupMenuButton>,
}

impl TextMarkupQuickMenu {
    pub const STYLE_ORDER: [TextMarkupStyle; 4] = [
        TextMarkupStyle::Highlight,
        TextMarkupStyle::WavyUnderline,
        TextMarkupStyle::Underline,
        TextMarkupStyle::Strikethrough,
    ];

    /// Build floating WinDeck Liquid Glass quick-menu positioned cleanly above (or below)
    /// `selection_bounds`, with 3-tier responsive layout + strict viewport clamping so it
    /// NEVER clips off the edge of small pins!
    ///
    /// Button layout (11 buttons):
    /// `[0]` `复制`, `[1]` `翻译`, `[2..6]` `高亮` · `波浪` · `下划线` · `删除线`, `[6..11]` 5 color dots.
    pub fn build(
        selection_bounds: RectF,
        surface_width: f32,
        surface_height: f32,
        palette: [RgbaColor; 5],
        active_style: TextMarkupStyle,
        selected_color_index: usize,
    ) -> Self {
        let sw = surface_width.max(1.0);
        let sh = surface_height.max(1.0);

        // 3 responsive tiers so wide, medium, and narrow/small pins ALL stay 100% unclipped:
        // Tier 0 (Standard single-row): sw >= 436 -> 424 x 36
        // Tier 1 (Compact single-row):  sw >= 336 -> 332 x 34
        // Tier 2 (Small-pin 2-row):     sw <  336 -> clamped width (<= sw) x 62
        let tier = if sw >= 436.0 {
            0u8
        } else if sw >= 336.0 {
            1u8
        } else {
            2u8
        };

        let (raw_w, raw_h, margin) = match tier {
            0 => (424.0f32, 36.0f32, 6.0f32),
            1 => (332.0f32, 34.0f32, 4.0f32),
            _ => ((sw - 4.0).clamp(1.0, 224.0), 62.0f32, 2.0f32),
        };
        let menu_w = raw_w.min(sw);
        let menu_h = raw_h.min(sh);

        let max_x = (sw - menu_w - margin).max(0.0);
        let min_x = margin.min(max_x);
        let cx = selection_bounds.center().x;
        let x = if sw <= menu_w + 0.5 {
            0.0
        } else {
            (cx - menu_w * 0.5).clamp(min_x, max_x)
        };

        let max_y = (sh - menu_h - margin).max(0.0);
        let min_y = margin.min(max_y);
        let preferred_y = if selection_bounds.y >= menu_h + margin * 2.0 {
            selection_bounds.y - menu_h - margin
        } else {
            selection_bounds.bottom() + margin
        };
        let y = if sh <= menu_h + 0.5 {
            0.0
        } else {
            preferred_y.clamp(min_y, max_y)
        };

        let anchor_bounds = RectF::new(x, y, menu_w, menu_h);
        let sel_idx = selected_color_index.min(4);
        let active_color = palette[sel_idx];

        let mut buttons = Vec::with_capacity(11);
        match tier {
            0 => {
                // Standard WinDeck Liquid Glass single-row pill (`424 × 36`)
                let by = y + 5.0;
                let bh = 26.0;
                let mut bx = x + 7.0;
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, by, 38.0, bh),
                    action: MarkupMenuAction::CopySelectedText,
                });
                bx += 42.0;
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, by, 38.0, bh),
                    action: MarkupMenuAction::TranslateSelectedText,
                });
                bx += 48.0; // space + hairline divider

                for style in Self::STYLE_ORDER {
                    let bw = match style {
                        TextMarkupStyle::Highlight | TextMarkupStyle::WavyUnderline => 38.0,
                        TextMarkupStyle::Underline | TextMarkupStyle::Strikethrough => 48.0,
                    };
                    buttons.push(MarkupMenuButton {
                        bounds: RectF::new(bx, by, bw, bh),
                        action: MarkupMenuAction::ApplyMarkup {
                            style,
                            color: active_color,
                        },
                    });
                    bx += bw + 4.0;
                }

                bx += 6.0; // hairline divider before 5 color dots
                for &color in &palette {
                    buttons.push(MarkupMenuButton {
                        bounds: RectF::new(bx, y + 9.0, 18.0, 18.0),
                        action: MarkupMenuAction::ApplyMarkup {
                            style: active_style,
                            color,
                        },
                    });
                    bx += 21.0;
                }
            }
            1 => {
                // Compact single-row WinDeck Liquid Glass pill (`332 × 34`)
                let by = y + 4.0;
                let bh = 26.0;
                let mut bx = x + 5.0;
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, by, 32.0, bh),
                    action: MarkupMenuAction::CopySelectedText,
                });
                bx += 34.0;
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, by, 32.0, bh),
                    action: MarkupMenuAction::TranslateSelectedText,
                });
                bx += 38.0; // compact divider

                for style in Self::STYLE_ORDER {
                    let bw = match style {
                        TextMarkupStyle::Highlight | TextMarkupStyle::WavyUnderline => 31.0,
                        TextMarkupStyle::Underline | TextMarkupStyle::Strikethrough => 40.0,
                    };
                    buttons.push(MarkupMenuButton {
                        bounds: RectF::new(bx, by, bw, bh),
                        action: MarkupMenuAction::ApplyMarkup {
                            style,
                            color: active_color,
                        },
                    });
                    bx += bw + 2.0;
                }

                bx += 4.0;
                for &color in &palette {
                    buttons.push(MarkupMenuButton {
                        bounds: RectF::new(bx, y + 9.0, 15.0, 15.0),
                        action: MarkupMenuAction::ApplyMarkup {
                            style: active_style,
                            color,
                        },
                    });
                    bx += 17.0;
                }
            }
            _ => {
                // Small-pin 2-row Liquid Glass pill: strictly fits within `menu_w × menu_h`!
                let pad_x = 5.0f32.min(menu_w * 0.04);
                let inner_w = (menu_w - pad_x * 2.0).max(16.0);
                let row1_h = ((menu_h - 10.0) * 0.5).clamp(10.0, 25.0);
                let row1_y = y + 4.0;
                let row2_y = (row1_y + row1_h + 4.0).min((y + menu_h - row1_h - 2.0).max(y));

                // Row 1: [复制] [翻译] + 5 circular color dots proportionally scaled into `inner_w`
                let action_w = (inner_w * 0.21).clamp(16.0, 40.0);
                let gap = 3.0f32.min(inner_w * 0.02);
                let mut bx = x + pad_x;
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, row1_y, action_w, row1_h),
                    action: MarkupMenuAction::CopySelectedText,
                });
                bx += action_w + gap;
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, row1_y, action_w, row1_h),
                    action: MarkupMenuAction::TranslateSelectedText,
                });
                bx += action_w + gap * 2.0;

                // Row 2: [高亮] [波浪] [下划线] [删除线] distributed across `inner_w`
                let weights = [0.22f32, 0.22, 0.28, 0.28];
                let style_avail = (inner_w - gap * 3.0).max(16.0);
                let mut sx = x + pad_x;
                for (&style, &wt) in Self::STYLE_ORDER.iter().zip(weights.iter()) {
                    let bw = (style_avail * wt).max(4.0);
                    buttons.push(MarkupMenuButton {
                        bounds: RectF::new(sx, row2_y, bw, row1_h),
                        action: MarkupMenuAction::ApplyMarkup {
                            style,
                            color: active_color,
                        },
                    });
                    sx += bw + gap;
                }

                // Append 5 color swatch dots on Row 1 right side (indices 6..11 preserved!)
                let dots_avail = (x + menu_w - pad_x - bx).max(15.0);
                let dot_step = dots_avail / 5.0;
                let dot_d = (dot_step - 2.0).clamp(6.0, 16.0).min(row1_h);
                let dot_y = row1_y + (row1_h - dot_d) * 0.5;
                for (i, &color) in palette.iter().enumerate() {
                    let dx = bx + (i as f32) * dot_step + (dot_step - dot_d).max(0.0) * 0.5;
                    buttons.push(MarkupMenuButton {
                        bounds: RectF::new(dx, dot_y, dot_d, dot_d),
                        action: MarkupMenuAction::ApplyMarkup {
                            style: active_style,
                            color,
                        },
                    });
                }
            }
        }

        Self {
            anchor_bounds,
            active_style,
            palette,
            selected_color_index: sel_idx,
            buttons,
        }
    }

    pub fn hit_test(&self, pt: PointF) -> Option<MarkupMenuAction> {
        self.buttons
            .iter()
            .find(|b| b.bounds.contains(pt))
            .map(|b| b.action)
    }

    /// Render the floating WinDeck Liquid Glass `[PRO/PAID]` OCR quick-menu pill onto a crisp
    /// anti-aliased BGRA capsule (`复制` · `翻译` · `高亮` · `波浪` · `下划线` · `删除线` + 5 circular color dots).
    pub fn render_bgra(&self) -> BgraFrame {
        let w = self.anchor_bounds.width.ceil().max(64.0) as u32;
        let h = self.anchor_bounds.height.ceil().max(28.0) as u32;
        let ox = self.anchor_bounds.x;
        let oy = self.anchor_bounds.y;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        let radius = 10.0f32.min((h as f32) * 0.45);

        // 1. WinDeck Liquid Glass dark frosted capsule with subtle vertical luminance sheen
        fill_rounded_rect_glass_bgra(
            &mut pixels,
            w,
            h,
            0.0,
            0.0,
            w as f32,
            h as f32,
            radius,
            RgbaColor::rgba(34, 41, 56, 240),
            RgbaColor::rgba(19, 23, 33, 242),
        );
        // Subtle outer glass rim + crisp top specular highlight
        stroke_rounded_rect_bgra(
            &mut pixels,
            w,
            h,
            0.5,
            0.5,
            (w as f32 - 1.0).max(1.0),
            (h as f32 - 1.0).max(1.0),
            radius,
            RgbaColor::rgba(255, 255, 255, 42),
        );
        let rim_x0 = (radius as u32).min(w / 2);
        let rim_x1 = w.saturating_sub(rim_x0);
        if rim_x1 > rim_x0 && h >= 4 {
            for x in rim_x0..rim_x1 {
                let idx = (1usize * w as usize + x as usize) * 4;
                blend_pixel_bgra(
                    &mut pixels[idx..idx + 4],
                    RgbaColor::rgba(255, 255, 255, 58),
                    58.0 / 255.0,
                );
            }
        }

        // Hairline vertical dividers on single-row layouts between [复制|翻译] | [4 styles] | [5 dots]
        let is_single_row = h <= 42;
        if is_single_row && self.buttons.len() >= 7 {
            let div1_x = ((self.buttons[1].bounds.right() + self.buttons[2].bounds.x) * 0.5 - ox)
                .round() as i32;
            let div2_x = ((self.buttons[5].bounds.right() + self.buttons[6].bounds.x) * 0.5 - ox)
                .round() as i32;
            for div_x in [div1_x, div2_x] {
                if div_x > 2 && (div_x as u32) < w.saturating_sub(2) {
                    for y in 7..h.saturating_sub(7) {
                        let idx = (y as usize * w as usize + div_x as usize) * 4;
                        blend_pixel_bgra(
                            &mut pixels[idx..idx + 4],
                            RgbaColor::rgba(255, 255, 255, 36),
                            36.0 / 255.0,
                        );
                    }
                }
            }
        }

        let compact_text = w < 360;
        let font_px = if w < 230 {
            10
        } else if compact_text {
            11
        } else {
            12
        };

        let mut text_items = Vec::with_capacity(6);
        for (idx, btn) in self.buttons.iter().enumerate() {
            let lx = (btn.bounds.x - ox).max(0.0);
            let ly = (btn.bounds.y - oy).max(0.0);
            let bw = btn.bounds.width.max(1.0);
            let bh = btn.bounds.height.max(1.0);

            if idx >= 6 {
                // Crisp anti-aliased circular color swatch dot + active selection ring
                if let MarkupMenuAction::ApplyMarkup { color, .. } = btn.action {
                    let cx = lx + bw * 0.5;
                    let cy = ly + bh * 0.5;
                    let dot_r = (bw.min(bh) * 0.5 - 1.5).max(2.5);
                    let is_selected = idx - 6 == self.selected_color_index;
                    if is_selected {
                        fill_circle_aa_bgra(
                            &mut pixels,
                            w,
                            h,
                            cx,
                            cy,
                            dot_r + 1.6,
                            RgbaColor::rgba(255, 255, 255, 235),
                        );
                        fill_circle_aa_bgra(
                            &mut pixels,
                            w,
                            h,
                            cx,
                            cy,
                            dot_r + 0.3,
                            RgbaColor::rgba(22, 26, 36, 255),
                        );
                    } else {
                        fill_circle_aa_bgra(
                            &mut pixels,
                            w,
                            h,
                            cx,
                            cy,
                            dot_r + 0.8,
                            RgbaColor::rgba(255, 255, 255, 85),
                        );
                    }
                    fill_circle_aa_bgra(
                        &mut pixels,
                        w,
                        h,
                        cx,
                        cy,
                        (dot_r - if is_selected { 0.4 } else { 0.0 }).max(2.0),
                        color.with_alpha(255),
                    );
                }
            } else {
                let is_translate = matches!(btn.action, MarkupMenuAction::TranslateSelectedText);
                let is_active = matches!(
                    btn.action,
                    MarkupMenuAction::ApplyMarkup { style, .. } if style == self.active_style
                );
                let btn_r = 6.0f32.min(bh * 0.4);
                if is_active {
                    fill_rounded_rect_glass_bgra(
                        &mut pixels,
                        w,
                        h,
                        lx,
                        ly,
                        bw,
                        bh,
                        btn_r,
                        RgbaColor::rgba(68, 162, 255, 224),
                        RgbaColor::rgba(36, 128, 240, 224),
                    );
                    stroke_rounded_rect_bgra(
                        &mut pixels,
                        w,
                        h,
                        lx + 0.5,
                        ly + 0.5,
                        (bw - 1.0).max(1.0),
                        (bh - 1.0).max(1.0),
                        btn_r,
                        RgbaColor::rgba(195, 230, 255, 110),
                    );
                } else if is_translate {
                    fill_rounded_rect_glass_bgra(
                        &mut pixels,
                        w,
                        h,
                        lx,
                        ly,
                        bw,
                        bh,
                        btn_r,
                        RgbaColor::rgba(56, 152, 255, 58),
                        RgbaColor::rgba(56, 152, 255, 36),
                    );
                    stroke_rounded_rect_bgra(
                        &mut pixels,
                        w,
                        h,
                        lx + 0.5,
                        ly + 0.5,
                        (bw - 1.0).max(1.0),
                        (bh - 1.0).max(1.0),
                        btn_r,
                        RgbaColor::rgba(110, 185, 255, 105),
                    );
                } else if idx == 0 {
                    fill_rounded_rect_glass_bgra(
                        &mut pixels,
                        w,
                        h,
                        lx,
                        ly,
                        bw,
                        bh,
                        btn_r,
                        RgbaColor::rgba(255, 255, 255, 26),
                        RgbaColor::rgba(255, 255, 255, 14),
                    );
                }

                let label = btn.label();
                let est_w = (label.chars().count() as f32) * (font_px as f32 * 0.92);
                let text_x = (lx + ((bw - est_w) * 0.5).max(2.0)).round() as i32;
                let text_y = (ly + ((bh - font_px as f32) * 0.5).max(1.0) - 0.5).round() as i32;
                let text_color = if is_translate {
                    RgbaColor::rgb(174, 218, 255)
                } else {
                    RgbaColor::WHITE
                };
                text_items.push((
                    text_x,
                    text_y,
                    label.to_string(),
                    font_px,
                    idx <= 1 || is_active,
                    false,
                    text_color,
                ));
            }
        }

        render_text_lines_onto_bgra(&mut pixels, w, h, "Microsoft YaHei UI", &text_items);
        BgraFrame::from_vec(w, h, w * 4, pixels)
            .unwrap_or_else(|| BgraFrame::new_solid(w, h, RgbaColor::rgb(24, 29, 41)))
    }

    /// Composite the rendered floating `[PRO]` quick-menu pill directly onto a target pin surface.
    pub fn composite_onto_bgra(&self, target: &mut BgraFrame) {
        let pill = self.render_bgra();
        let dx = self.anchor_bounds.x.round() as i32;
        let dy = self.anchor_bounds.y.round() as i32;
        crate::cards::blit_bgra_over(target, &pill, dx, dy);
    }
}

/// Anti-aliased SDF rounded rectangle fill with subtle vertical WinDeck Liquid Glass gradient.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_rounded_rect_glass_bgra(
    pixels: &mut [u8],
    surf_w: u32,
    surf_h: u32,
    rx0: f32,
    ry0: f32,
    rw: f32,
    rh: f32,
    radius: f32,
    top_color: RgbaColor,
    bot_color: RgbaColor,
) {
    if rw <= 0.0 || rh <= 0.0 || surf_w == 0 || surf_h == 0 {
        return;
    }
    let rad = radius.clamp(0.0, (rw * 0.5).min(rh * 0.5));
    let x_start = rx0.floor().max(0.0) as u32;
    let y_start = ry0.floor().max(0.0) as u32;
    let x_end = (rx0 + rw).ceil().min(surf_w as f32).max(0.0) as u32;
    let y_end = (ry0 + rh).ceil().min(surf_h as f32).max(0.0) as u32;
    let half_w = rw * 0.5;
    let half_h = rh * 0.5;
    let cx = rx0 + half_w;
    let cy = ry0 + half_h;
    let inner_w = (half_w - rad).max(0.0);
    let inner_h = (half_h - rad).max(0.0);

    for y in y_start..y_end {
        let t = ((y as f32 + 0.5 - ry0) / rh.max(1.0)).clamp(0.0, 1.0);
        let col = RgbaColor::rgba(
            (top_color.r as f32 + (bot_color.r as f32 - top_color.r as f32) * t).round() as u8,
            (top_color.g as f32 + (bot_color.g as f32 - top_color.g as f32) * t).round() as u8,
            (top_color.b as f32 + (bot_color.b as f32 - top_color.b as f32) * t).round() as u8,
            (top_color.a as f32 + (bot_color.a as f32 - top_color.a as f32) * t).round() as u8,
        );
        let base_a = col.a as f32 / 255.0;
        let dy = ((y as f32 + 0.5) - cy).abs() - inner_h;
        let qy = dy.max(0.0);
        let row_off = (y as usize) * (surf_w as usize) * 4;
        for x in x_start..x_end {
            let dx = ((x as f32 + 0.5) - cx).abs() - inner_w;
            let qx = dx.max(0.0);
            let sdf = (qx * qx + qy * qy).sqrt() + dx.max(dy).min(0.0) - rad;
            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            if cov > 0.001 {
                let idx = row_off + (x as usize) * 4;
                blend_pixel_bgra(&mut pixels[idx..idx + 4], col, base_a * cov);
            }
        }
    }
}

/// Anti-aliased 1px SDF rounded rectangle stroke.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_rounded_rect_bgra(
    pixels: &mut [u8],
    surf_w: u32,
    surf_h: u32,
    rx0: f32,
    ry0: f32,
    rw: f32,
    rh: f32,
    radius: f32,
    color: RgbaColor,
) {
    if rw <= 0.0 || rh <= 0.0 || surf_w == 0 || surf_h == 0 || color.a == 0 {
        return;
    }
    let rad = radius.clamp(0.0, (rw * 0.5).min(rh * 0.5));
    let x_start = (rx0 - 1.0).floor().max(0.0) as u32;
    let y_start = (ry0 - 1.0).floor().max(0.0) as u32;
    let x_end = (rx0 + rw + 1.0).ceil().min(surf_w as f32).max(0.0) as u32;
    let y_end = (ry0 + rh + 1.0).ceil().min(surf_h as f32).max(0.0) as u32;
    let half_w = rw * 0.5;
    let half_h = rh * 0.5;
    let cx = rx0 + half_w;
    let cy = ry0 + half_h;
    let inner_w = (half_w - rad).max(0.0);
    let inner_h = (half_h - rad).max(0.0);
    let base_a = color.a as f32 / 255.0;

    for y in y_start..y_end {
        let dy = ((y as f32 + 0.5) - cy).abs() - inner_h;
        let qy = dy.max(0.0);
        let row_off = (y as usize) * (surf_w as usize) * 4;
        for x in x_start..x_end {
            let dx = ((x as f32 + 0.5) - cx).abs() - inner_w;
            let qx = dx.max(0.0);
            let sdf = (qx * qx + qy * qy).sqrt() + dx.max(dy).min(0.0) - rad;
            let cov = (1.0 - sdf.abs()).clamp(0.0, 1.0);
            if cov > 0.001 {
                let idx = row_off + (x as usize) * 4;
                blend_pixel_bgra(&mut pixels[idx..idx + 4], color, base_a * cov);
            }
        }
    }
}

/// Anti-aliased filled circle helper for crisp circular palette swatch dots.
fn fill_circle_aa_bgra(
    pixels: &mut [u8],
    surf_w: u32,
    surf_h: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    color: RgbaColor,
) {
    if radius <= 0.0 || surf_w == 0 || surf_h == 0 || color.a == 0 {
        return;
    }
    let x0 = (cx - radius - 1.0).floor().max(0.0) as u32;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as u32;
    let x1 = (cx + radius + 1.0).ceil().min(surf_w as f32).max(0.0) as u32;
    let y1 = (cy + radius + 1.0).ceil().min(surf_h as f32).max(0.0) as u32;
    let base_a = color.a as f32 / 255.0;
    for y in y0..y1 {
        let dy = (y as f32 + 0.5) - cy;
        let row_off = (y as usize) * (surf_w as usize) * 4;
        for x in x0..x1 {
            let dx = (x as f32 + 0.5) - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.001 {
                let idx = row_off + (x as usize) * 4;
                blend_pixel_bgra(&mut pixels[idx..idx + 4], color, base_a * cov);
            }
        }
    }
}

/// Interactive inline OCR text selection state machine attached to an Image or Text Pin.
#[derive(Debug, Clone)]
pub struct OcrSelectionController {
    ocr: Option<OcrResult>,
    words: Vec<OcrWordEntry>,
    pub selectable_enabled: bool,
    pub active_style: TextMarkupStyle,
    pub selected_color_index: usize,
    anchor_idx: Option<usize>,
    focus_idx: Option<usize>,
    selected_indices: Vec<usize>,
    dragging: bool,
    drag_start: Option<PointF>,
    drag_current: Option<PointF>,
    pub quick_menu: Option<TextMarkupQuickMenu>,
}

impl Default for OcrSelectionController {
    fn default() -> Self {
        Self::new(false)
    }
}

impl OcrSelectionController {
    pub fn new(selectable_enabled: bool) -> Self {
        Self {
            ocr: None,
            words: Vec::new(),
            selectable_enabled,
            active_style: TextMarkupStyle::Highlight,
            selected_color_index: 0,
            anchor_idx: None,
            focus_idx: None,
            selected_indices: Vec::new(),
            dragging: false,
            drag_start: None,
            drag_current: None,
            quick_menu: None,
        }
    }

    pub fn attach_ocr(&mut self, ocr: OcrResult) {
        let mut flat = Vec::new();
        for (bi, block) in ocr.blocks.iter().enumerate() {
            for (li, line) in block.lines.iter().enumerate() {
                if line.words.is_empty() && !line.text.is_empty() {
                    let idx = flat.len();
                    flat.push(OcrWordEntry {
                        flat_idx: idx,
                        block_idx: bi,
                        line_idx: li,
                        word_idx: 0,
                        text: line.text.clone(),
                        bounds: line.bounds,
                    });
                } else {
                    for (wi, word) in line.words.iter().enumerate() {
                        let idx = flat.len();
                        flat.push(OcrWordEntry {
                            flat_idx: idx,
                            block_idx: bi,
                            line_idx: li,
                            word_idx: wi,
                            text: word.text.clone(),
                            bounds: word.bounds,
                        });
                    }
                }
            }
        }
        self.ocr = Some(ocr);
        self.words = flat;
        self.clear_selection();
    }

    pub fn ocr_result(&self) -> Option<&OcrResult> {
        self.ocr.as_ref()
    }

    pub fn words(&self) -> &[OcrWordEntry] {
        &self.words
    }

    pub fn has_ocr(&self) -> bool {
        !self.words.is_empty()
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// `E` shortcut toggles inline text selectability.
    pub fn toggle_selectable(&mut self) -> bool {
        self.selectable_enabled = !self.selectable_enabled;
        if !self.selectable_enabled {
            self.clear_selection();
        }
        self.selectable_enabled
    }

    pub fn set_selectable(&mut self, enabled: bool) {
        self.selectable_enabled = enabled;
        if !enabled {
            self.clear_selection();
        }
    }

    pub fn is_effectively_selectable(
        &self,
        thumbnail_active: bool,
        thumbnail_text_selectable: bool,
    ) -> bool {
        if !self.selectable_enabled || self.words.is_empty() {
            return false;
        }
        if thumbnail_active && !thumbnail_text_selectable {
            return false;
        }
        true
    }

    /// Hit-test a point in pre-transform image coordinates against OCR words (with slight tolerance).
    pub fn hit_test_word(&self, pt: PointF) -> Option<usize> {
        // Exact hit first
        if let Some(w) = self.words.iter().find(|w| w.bounds.contains(pt)) {
            return Some(w.flat_idx);
        }
        // Small 3px hit-expansion pad so clicking between letters still grabs the word
        const PAD: f32 = 3.0;
        self.words
            .iter()
            .find(|w| {
                pt.x >= w.bounds.x - PAD
                    && pt.x <= w.bounds.right() + PAD
                    && pt.y >= w.bounds.y - PAD
                    && pt.y <= w.bounds.bottom() + PAD
            })
            .map(|w| w.flat_idx)
    }

    fn nearest_word_index(&self, pt: PointF) -> Option<usize> {
        self.words
            .iter()
            .min_by(|a, b| {
                let da = point_to_rect_dist_sq(pt, a.bounds);
                let db = point_to_rect_dist_sq(pt, b.bounds);
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|w| w.flat_idx)
    }

    /// Handle pointer down in image space.
    /// `Alt+Drag` explicitly bypasses text selection to move the pin!
    pub fn on_pointer_down(
        &mut self,
        image_pt: PointF,
        alt_held: bool,
        thumbnail_active: bool,
        thumbnail_text_selectable: bool,
    ) -> PointerOcrOutcome {
        if alt_held {
            self.dragging = false;
            return PointerOcrOutcome::BypassToMovePin;
        }
        if !self.is_effectively_selectable(thumbnail_active, thumbnail_text_selectable) {
            return PointerOcrOutcome::NotHandled;
        }
        if let Some(hit) = self.hit_test_word(image_pt) {
            self.dragging = true;
            self.drag_start = Some(image_pt);
            self.drag_current = Some(image_pt);
            self.anchor_idx = Some(hit);
            self.focus_idx = Some(hit);
            self.selected_indices = vec![hit];
            self.quick_menu = None;
            PointerOcrOutcome::StartedSelection
        } else {
            self.clear_selection();
            PointerOcrOutcome::NotHandled
        }
    }

    /// Handle pointer drag move in image space; returns `true` if selection changed.
    pub fn on_pointer_move(&mut self, image_pt: PointF) -> bool {
        if !self.dragging {
            return false;
        }
        self.drag_current = Some(image_pt);
        let Some(anchor) = self.anchor_idx else {
            return false;
        };
        let target = self
            .hit_test_word(image_pt)
            .or_else(|| self.nearest_word_index(image_pt))
            .unwrap_or(anchor);
        self.focus_idx = Some(target);
        let lo = anchor.min(target);
        let hi = anchor.max(target);
        let new_sel: Vec<usize> = (lo..=hi).collect();
        if new_sel != self.selected_indices {
            self.selected_indices = new_sel;
            true
        } else {
            false
        }
    }

    /// Handle pointer release; populates the `[PRO/PAID]` quick-menu when enabled and non-empty.
    pub fn on_pointer_up(
        &mut self,
        image_pt: PointF,
        show_quick_menu: bool,
        palette: [RgbaColor; 5],
    ) -> Option<&TextMarkupQuickMenu> {
        if !self.dragging {
            return self.quick_menu.as_ref();
        }
        self.on_pointer_move(image_pt);
        self.dragging = false;
        self.refresh_quick_menu(show_quick_menu, palette)
    }

    /// Double-click word selection honoring `OcrDoubleClickScope::SingleLine` vs `Paragraph`.
    pub fn on_double_click(
        &mut self,
        image_pt: PointF,
        scope: OcrDoubleClickScope,
        show_quick_menu: bool,
        palette: [RgbaColor; 5],
        thumbnail_active: bool,
        thumbnail_text_selectable: bool,
    ) -> bool {
        if !self.is_effectively_selectable(thumbnail_active, thumbnail_text_selectable) {
            return false;
        }
        let Some(hit_idx) = self.hit_test_word(image_pt) else {
            return false;
        };
        let hit = &self.words[hit_idx];
        let target_block = hit.block_idx;
        let target_line = hit.line_idx;

        self.selected_indices = self
            .words
            .iter()
            .filter(|w| match scope {
                OcrDoubleClickScope::Paragraph => w.block_idx == target_block,
                OcrDoubleClickScope::SingleLine => {
                    w.block_idx == target_block && w.line_idx == target_line
                }
            })
            .map(|w| w.flat_idx)
            .collect();
        self.anchor_idx = self.selected_indices.first().copied();
        self.focus_idx = self.selected_indices.last().copied();
        self.dragging = false;
        self.refresh_quick_menu(show_quick_menu, palette);
        !self.selected_indices.is_empty()
    }

    /// `Ctrl+A`: select all OCR words on the pin.
    pub fn select_all(&mut self, show_quick_menu: bool, palette: [RgbaColor; 5]) -> bool {
        if self.words.is_empty() {
            return false;
        }
        self.selected_indices = (0..self.words.len()).collect();
        self.anchor_idx = Some(0);
        self.focus_idx = Some(self.words.len() - 1);
        self.dragging = false;
        self.refresh_quick_menu(show_quick_menu, palette);
        true
    }

    pub fn clear_selection(&mut self) {
        self.dragging = false;
        self.drag_start = None;
        self.drag_current = None;
        self.anchor_idx = None;
        self.focus_idx = None;
        self.selected_indices.clear();
        self.quick_menu = None;
    }

    pub fn selected_indices(&self) -> &[usize] {
        &self.selected_indices
    }

    pub fn selected_word_rects(&self) -> Vec<RectF> {
        self.selected_indices
            .iter()
            .filter_map(|&i| self.words.get(i).map(|w| w.bounds))
            .collect()
    }

    pub fn selection_union_bounds(&self) -> Option<RectF> {
        let mut iter = self
            .selected_indices
            .iter()
            .filter_map(|&i| self.words.get(i).map(|w| w.bounds));
        let first = iter.next()?;
        Some(iter.fold(first, |acc, r| acc.union(r)))
    }

    /// Extract selected OCR text preserving spaces between ASCII words and newlines between lines.
    pub fn selected_text(&self) -> String {
        self.join_word_indices(&self.selected_indices)
    }

    /// Extract ALL recognized OCR text across the entire pin (used by `Shift+RightClick` when no
    /// partial word selection is active).
    pub fn all_text(&self) -> String {
        let all: Vec<usize> = (0..self.words.len()).collect();
        self.join_word_indices(&all)
    }

    fn join_word_indices(&self, indices: &[usize]) -> String {
        let mut out = String::new();
        let mut prev: Option<&OcrWordEntry> = None;
        for &idx in indices {
            let Some(word) = self.words.get(idx) else {
                continue;
            };
            if let Some(p) = prev {
                if p.block_idx != word.block_idx || p.line_idx != word.line_idx {
                    out.push('\n');
                } else if needs_word_space(&p.text, &word.text) {
                    out.push(' ');
                }
            }
            out.push_str(&word.text);
            prev = Some(word);
        }
        out
    }

    /// Construct a `[PRO/PAID]` `TextMarkup` object directly from the current selection.
    pub fn create_markup_from_selection(
        &mut self,
        markup_id: u64,
        style: TextMarkupStyle,
        color: RgbaColor,
    ) -> Option<TextMarkup> {
        let rects = self.selected_word_rects();
        if rects.is_empty() {
            return None;
        }
        let text = self.selected_text();
        self.active_style = style;
        Some(TextMarkup {
            id: markup_id,
            style,
            color,
            word_rects: rects,
            text,
        })
    }

    /// Update active style & color swatch selection and refresh quick-menu pill visuals.
    pub fn sync_quick_menu_style_and_color(
        &mut self,
        style: TextMarkupStyle,
        color: RgbaColor,
        show_quick_menu: bool,
        palette: [RgbaColor; 5],
    ) {
        self.active_style = style;
        if let Some(idx) = palette.iter().position(|c| *c == color) {
            self.selected_color_index = idx;
        }
        let _ = self.refresh_quick_menu(show_quick_menu, palette);
    }

    fn refresh_quick_menu(
        &mut self,
        show_quick_menu: bool,
        palette: [RgbaColor; 5],
    ) -> Option<&TextMarkupQuickMenu> {
        if !show_quick_menu {
            self.quick_menu = None;
            return None;
        }
        let bounds = self.selection_union_bounds()?;
        let (sw, sh) = self
            .ocr
            .as_ref()
            .map_or((800.0, 600.0), |o| (o.image_width.max(1) as f32, o.image_height.max(1) as f32));
        self.quick_menu = Some(TextMarkupQuickMenu::build(
            bounds,
            sw,
            sh,
            palette,
            self.active_style,
            self.selected_color_index,
        ));
        self.quick_menu.as_ref()
    }
}

/// Hit-test existing `[PRO/PAID]` text markups in image coordinates (topmost first).
pub fn hit_test_text_markup(markups: &[TextMarkup], image_pt: PointF) -> Option<u64> {
    markups
        .iter()
        .rev()
        .find(|m| m.word_rects.iter().any(|r| r.contains(image_pt)))
        .map(|m| m.id)
}

/// Map a point in pin client coordinates (`0..window_rect.width`, `0..window_rect.height`) back
/// to pre-transform base image coordinates, accounting for thumbnail ROI pan/scale and transforms.
pub fn client_to_image_point(
    client_pt: PointF,
    window_rect: PhysicalRect,
    base_width: u32,
    base_height: u32,
    transform: &ImageTransform,
    thumbnail: &PinThumbnailState,
) -> PointF {
    let win_w = window_rect.width.max(1) as f32;
    let win_h = window_rect.height.max(1) as f32;

    let steps = transform.rotation_steps % 4;
    let (tf_w, tf_h) = if steps % 2 == 1 {
        (base_height.max(1) as f32, base_width.max(1) as f32)
    } else {
        (base_width.max(1) as f32, base_height.max(1) as f32)
    };

    // Map client point into post-transform image space
    let (mut tx, mut ty) = if thumbnail.active {
        if let Some(roi) = thumbnail.roi_rect {
            let u = (client_pt.x / win_w).clamp(0.0, 1.0);
            let v = (client_pt.y / win_h).clamp(0.0, 1.0);
            (
                roi.x + u * roi.width + thumbnail.scroll_offset.x,
                roi.y + v * roi.height + thumbnail.scroll_offset.y,
            )
        } else {
            let s = thumbnail.scale.max(0.05);
            (
                client_pt.x / s + thumbnail.scroll_offset.x,
                client_pt.y / s + thumbnail.scroll_offset.y,
            )
        }
    } else {
        (client_pt.x * (tf_w / win_w), client_pt.y * (tf_h / win_h))
    };

    // Invert flips (applied after rotation in BgraFrame::apply_transform)
    if transform.flip_h {
        tx = tf_w - tx;
    }
    if transform.flip_v {
        ty = tf_h - ty;
    }

    // Invert clockwise 90-degree rotation steps
    let bw = base_width.max(1) as f32;
    let bh = base_height.max(1) as f32;
    let (bx, by) = match steps {
        1 => (ty, bh - tx),
        2 => (bw - tx, bh - ty),
        3 => (bw - ty, tx),
        _ => (tx, ty),
    };
    PointF::new(bx.clamp(0.0, bw), by.clamp(0.0, bh))
}

/// Map a rectangle in pre-transform base image coordinates (e.g., an `OcrWord` bounding box or
/// `[PRO]` `TextMarkupQuickMenu` anchor) forward into pin window client pixel coordinates
/// (`0..window_rect.width`, `0..window_rect.height`), accounting for transforms, thumbnail ROI,
/// and zoom scale. Returns `None` if the mapped rectangle lies completely outside the client area.
pub fn image_rect_to_client_rect(
    image_rect: RectF,
    window_rect: PhysicalRect,
    base_width: u32,
    base_height: u32,
    transform: &ImageTransform,
    thumbnail: &PinThumbnailState,
) -> Option<RectF> {
    let win_w = window_rect.width.max(1) as f32;
    let win_h = window_rect.height.max(1) as f32;
    let bw = base_width.max(1) as f32;
    let bh = base_height.max(1) as f32;
    let steps = transform.rotation_steps % 4;
    let (tf_w, tf_h) = if steps % 2 == 1 { (bh, bw) } else { (bw, bh) };

    let map_point = |bx: f32, by: f32| -> (f32, f32) {
        // Forward clockwise 90-degree rotation (exact inverse of client_to_image_point)
        let (mut tx, mut ty) = match steps {
            1 => (bh - by, bx),
            2 => (bw - bx, bh - by),
            3 => (by, bw - bx),
            _ => (bx, by),
        };
        if transform.flip_h {
            tx = tf_w - tx;
        }
        if transform.flip_v {
            ty = tf_h - ty;
        }
        if thumbnail.active {
            if let Some(roi) = thumbnail.roi_rect {
                let eff_x = (roi.x + thumbnail.scroll_offset.x)
                    .clamp(0.0, (tf_w - roi.width).max(0.0));
                let eff_y = (roi.y + thumbnail.scroll_offset.y)
                    .clamp(0.0, (tf_h - roi.height).max(0.0));
                let rw = roi.width.min(tf_w - eff_x).max(1.0);
                let rh = roi.height.min(tf_h - eff_y).max(1.0);
                ((tx - eff_x) * (win_w / rw), (ty - eff_y) * (win_h / rh))
            } else {
                let s = thumbnail.scale.max(0.05);
                (
                    (tx - thumbnail.scroll_offset.x) * s,
                    (ty - thumbnail.scroll_offset.y) * s,
                )
            }
        } else {
            (tx * (win_w / tf_w), ty * (win_h / tf_h))
        }
    };

    let (x0, y0) = map_point(image_rect.x, image_rect.y);
    let (x1, y1) = map_point(image_rect.right(), image_rect.bottom());
    let min_x = x0.min(x1).clamp(0.0, win_w);
    let min_y = y0.min(y1).clamp(0.0, win_h);
    let max_x = x0.max(x1).clamp(0.0, win_w);
    let max_y = y0.max(y1).clamp(0.0, win_h);
    if max_x <= min_x + 0.25 || max_y <= min_y + 0.25 {
        None
    } else {
        Some(RectF::new(min_x, min_y, max_x - min_x, max_y - min_y))
    }
}

/// Fast branchless `(x + 128 + ((x + 128) >> 8)) >> 8` matching `crate::window::div255_round`.
#[inline(always)]
fn fast_div255(x: u32) -> u8 {
    let t = x + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// Blend translucent brand-blue OCR drag selection highlight rectangles directly onto a
/// premultiplied BGRA8 scaled surface (such as `CachedDib` bits) with ZERO full-image
/// allocations or base-image re-composites!
pub fn blend_ocr_selection_rects_premul_bgra(
    dst_premul: &mut [u8],
    dst_stride_bytes: usize,
    width: u32,
    height: u32,
    client_rects: &[RectF],
) {
    if width == 0 || height == 0 || client_rects.is_empty() {
        return;
    }
    // Brand blue translucent highlight: RgbaColor::rgba(4, 133, 247, 92) premultiplied
    const SEL_A: u32 = 92;
    const INV_A: u32 = 255 - SEL_A;
    let sb_p = fast_div255(247 * SEL_A);
    let sg_p = fast_div255(133 * SEL_A);
    let sr_p = fast_div255(4 * SEL_A);
    let sa_u8 = SEL_A as u8;

    for &rect in client_rects {
        let x0 = rect.x.floor().max(0.0).min(width as f32) as usize;
        let y0 = rect.y.floor().max(0.0).min(height as f32) as usize;
        let x1 = rect.right().ceil().max(0.0).min(width as f32) as usize;
        let y1 = rect.bottom().ceil().max(0.0).min(height as f32) as usize;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        for y in y0..y1 {
            let row_off = y * dst_stride_bytes;
            let row_end = row_off + x1 * 4;
            if row_end > dst_premul.len() {
                break;
            }
            let slice = &mut dst_premul[row_off + x0 * 4..row_end];
            for px in slice.chunks_exact_mut(4) {
                px[0] = sb_p.saturating_add(fast_div255(px[0] as u32 * INV_A));
                px[1] = sg_p.saturating_add(fast_div255(px[1] as u32 * INV_A));
                px[2] = sr_p.saturating_add(fast_div255(px[2] as u32 * INV_A));
                px[3] = sa_u8.saturating_add(fast_div255(px[3] as u32 * INV_A));
            }
        }
    }
}

/// Alpha-blend a straight-alpha BGRA overlay frame (e.g. rendered `[PRO]` `TextMarkupQuickMenu`
/// pill) directly onto a premultiplied BGRA8 scaled surface inside `target_rect`, returning the
/// exact clipped pixel rect touched so clearing selection restores only that rect.
pub fn blit_straight_bgra_onto_premul_scaled(
    dst_premul: &mut [u8],
    dst_stride_bytes: usize,
    dst_w: u32,
    dst_h: u32,
    src: &BgraFrame,
    target_rect: RectF,
) -> Option<PhysicalRect> {
    if dst_w == 0 || dst_h == 0 || src.width == 0 || src.height == 0 {
        return None;
    }
    let rx0 = target_rect.x.floor().max(0.0).min(dst_w as f32) as u32;
    let ry0 = target_rect.y.floor().max(0.0).min(dst_h as f32) as u32;
    let rx1 = target_rect.right().ceil().max(0.0).min(dst_w as f32) as u32;
    let ry1 = target_rect.bottom().ceil().max(0.0).min(dst_h as f32) as u32;
    if rx1 <= rx0 || ry1 <= ry0 {
        return None;
    }
    let rw = (target_rect.width.max(1.0)) as f64;
    let rh = (target_rect.height.max(1.0)) as f64;
    let sw = src.width as f64;
    let sh = src.height as f64;
    let src_stride = src.stride as usize;

    for dy in ry0..ry1 {
        let v = (((dy as f64 + 0.5) - target_rect.y as f64) / rh).clamp(0.0, 0.999999);
        let sy = ((v * sh) as u32).min(src.height - 1) as usize;
        let srow = sy * src_stride;
        let drow = (dy as usize) * dst_stride_bytes;
        if drow + (rx1 as usize) * 4 > dst_premul.len() {
            break;
        }
        for dx in rx0..rx1 {
            let u = (((dx as f64 + 0.5) - target_rect.x as f64) / rw).clamp(0.0, 0.999999);
            let sx = ((u * sw) as u32).min(src.width - 1) as usize;
            let sidx = srow + sx * 4;
            let sa = src.data[sidx + 3] as u32;
            if sa == 0 {
                continue;
            }
            let didx = drow + (dx as usize) * 4;
            if sa == 255 {
                dst_premul[didx] = src.data[sidx];
                dst_premul[didx + 1] = src.data[sidx + 1];
                dst_premul[didx + 2] = src.data[sidx + 2];
                dst_premul[didx + 3] = 255;
            } else {
                let inv = 255 - sa;
                let sb_p = fast_div255(src.data[sidx] as u32 * sa);
                let sg_p = fast_div255(src.data[sidx + 1] as u32 * sa);
                let sr_p = fast_div255(src.data[sidx + 2] as u32 * sa);
                dst_premul[didx] = sb_p.saturating_add(fast_div255(dst_premul[didx] as u32 * inv));
                dst_premul[didx + 1] =
                    sg_p.saturating_add(fast_div255(dst_premul[didx + 1] as u32 * inv));
                dst_premul[didx + 2] =
                    sr_p.saturating_add(fast_div255(dst_premul[didx + 2] as u32 * inv));
                dst_premul[didx + 3] =
                    (sa as u8).saturating_add(fast_div255(dst_premul[didx + 3] as u32 * inv));
            }
        }
    }
    Some(PhysicalRect::new(
        rx0 as i32,
        ry0 as i32,
        rx1 - rx0,
        ry1 - ry0,
    ))
}

/// Render all `[PRO/PAID]` `TextMarkup` items (`Highlight`, `WavyUnderline`, `Underline`,
/// `Strikethrough`) plus active OCR selection rects directly onto a BGRA8 image surface.
pub fn render_text_markups_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    stride: u32,
    markups: &[TextMarkup],
    selection_rects: &[RectF],
) {
    if width == 0 || height == 0 || stride < width * 4 {
        return;
    }
    let compact = stride == width * 4;

    for markup in markups {
        let color = markup.color;
        for &rect in &markup.word_rects {
            match markup.style {
                TextMarkupStyle::Highlight => {
                    render_highlight_rect_bgra(pixels, width, height, stride, rect, color);
                }
                TextMarkupStyle::Underline => {
                    if compact {
                        let y = (rect.bottom() - 1.5).clamp(0.0, (height - 1) as f32);
                        let line_col = color.with_alpha(color.a.max(220));
                        draw_thick_line_bgra(
                            pixels,
                            width,
                            height,
                            rect.x,
                            y,
                            rect.right(),
                            y,
                            2.0,
                            line_col,
                        );
                    }
                }
                TextMarkupStyle::Strikethrough => {
                    if compact {
                        let y = (rect.y + rect.height * 0.5).clamp(0.0, (height - 1) as f32);
                        let line_col = color.with_alpha(color.a.max(220));
                        draw_thick_line_bgra(
                            pixels,
                            width,
                            height,
                            rect.x,
                            y,
                            rect.right(),
                            y,
                            2.0,
                            line_col,
                        );
                    }
                }
                TextMarkupStyle::WavyUnderline => {
                    if compact {
                        render_wavy_underline_bgra(pixels, width, height, rect, color);
                    }
                }
            }
        }
    }

    // Active OCR drag selection overlay (brand blue translucent)
    let sel_color = RgbaColor::rgba(4, 133, 247, 92);
    for &rect in selection_rects {
        render_alpha_rect_bgra(pixels, width, height, stride, rect, sel_color);
    }
}

fn render_highlight_rect_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    stride: u32,
    rect: RectF,
    color: RgbaColor,
) {
    let x0 = rect.x.floor().max(0.0) as u32;
    let y0 = rect.y.floor().max(0.0) as u32;
    let x1 = rect.right().ceil().min(width as f32).max(0.0) as u32;
    let y1 = rect.bottom().ceil().min(height as f32).max(0.0) as u32;
    let alpha = (color.a as f32 / 255.0).clamp(0.15, 0.85);

    // Multiply-tinted translucent fluorescent highlight so underlying dark text stays crisp!
    for y in y0..y1 {
        let row_off = (y as usize) * (stride as usize);
        for x in x0..x1 {
            let idx = row_off + (x as usize) * 4;
            let db = pixels[idx] as f32 / 255.0;
            let dg = pixels[idx + 1] as f32 / 255.0;
            let dr = pixels[idx + 2] as f32 / 255.0;
            let sb = color.b as f32 / 255.0;
            let sg = color.g as f32 / 255.0;
            let sr = color.r as f32 / 255.0;

            let mb = db * (1.0 - alpha) + (db * sb * 0.65 + sb * 0.35) * alpha;
            let mg = dg * (1.0 - alpha) + (dg * sg * 0.65 + sg * 0.35) * alpha;
            let mr = dr * (1.0 - alpha) + (dr * sr * 0.65 + sr * 0.35) * alpha;

            pixels[idx] = (mb * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = (mg * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = (mr * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = pixels[idx + 3].max(color.a);
        }
    }
}

fn render_alpha_rect_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    stride: u32,
    rect: RectF,
    color: RgbaColor,
) {
    let x0 = rect.x.floor().max(0.0) as u32;
    let y0 = rect.y.floor().max(0.0) as u32;
    let x1 = rect.right().ceil().min(width as f32).max(0.0) as u32;
    let y1 = rect.bottom().ceil().min(height as f32).max(0.0) as u32;
    let alpha = color.a as f32 / 255.0;
    for y in y0..y1 {
        let row_off = (y as usize) * (stride as usize);
        for x in x0..x1 {
            let idx = row_off + (x as usize) * 4;
            blend_pixel_bgra(&mut pixels[idx..idx + 4], color, alpha);
        }
    }
}

fn render_wavy_underline_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    rect: RectF,
    color: RgbaColor,
) {
    let base_y = (rect.bottom() - 2.0).clamp(1.0, (height.saturating_sub(2)) as f32);
    let amp = 1.8f32;
    let freq = 0.85f32;
    let line_col = color.with_alpha(color.a.max(225));

    let x_start = rect.x.max(0.0);
    let x_end = rect.right().min(width as f32);
    if x_end <= x_start + 1.0 {
        return;
    }
    let step = 2.0f32;
    let mut x = x_start;
    let mut prev = (x, base_y + ((x - x_start) * freq).sin() * amp);
    while x < x_end {
        let nx = (x + step).min(x_end);
        let next = (nx, base_y + ((nx - x_start) * freq).sin() * amp);
        draw_thick_line_bgra(
            pixels, width, height, prev.0, prev.1, next.0, next.1, 1.6, line_col,
        );
        prev = next;
        x = nx;
    }
}

fn point_to_rect_dist_sq(pt: PointF, r: RectF) -> f32 {
    let dx = if pt.x < r.x {
        r.x - pt.x
    } else if pt.x > r.right() {
        pt.x - r.right()
    } else {
        0.0
    };
    let dy = if pt.y < r.y {
        r.y - pt.y
    } else if pt.y > r.bottom() {
        pt.y - r.bottom()
    } else {
        0.0
    };
    dx * dx + dy * dy
}

fn needs_word_space(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().last() else {
        return false;
    };
    let Some(rc) = right.chars().next() else {
        return false;
    };
    if matches!(rc, '.' | ',' | '!' | '?' | ':' | ';' | ')' | ']' | '}') {
        return false;
    }
    if matches!(lc, '(' | '[' | '{') {
        return false;
    }
    let is_cjk = |c: char| (c as u32) >= 0x2E80;
    !(is_cjk(lc) && is_cjk(rc))
}
