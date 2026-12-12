//! Inline OCR Text Selection & `[PRO/PAID]` Text Markup Quick-Menu on Image and Text Pins.
//!
//! Covers:
//! - Hit-testing & continuous reading-order drag selection over `OcrResult` word bounding boxes
//! - Double-click selection respecting `OcrDoubleClickScope::Paragraph` vs `SingleLine`
//! - `Ctrl+A` select all, `E` toggle selectable mode, `Alt+Drag` bypass text to move pin
//! - `[PRO/PAID]` floating Text Markup Quick-Menu with 4 styles (`Highlight`, `WavyUnderline`,
//!   `Underline`, `Strikethrough`) in 5 customizable palette colors + direct BGRA rendering!

use crate::cards::{draw_rect_outline_bgra, fill_rect_blend_bgra, render_text_lines_onto_bgra};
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
        TextMarkupStyle::WavyUnderline => "波浪线",
        TextMarkupStyle::Underline => "下划线",
        TextMarkupStyle::Strikethrough => "删除线",
    }
}

impl MarkupMenuAction {
    /// Idiomatic Simplified Chinese button label for the `[PRO/PAID]` quick-menu.
    pub fn label(&self) -> &'static str {
        match self {
            Self::CopySelectedText => "复制",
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

    /// Build floating quick-menu positioned cleanly above (or below) `selection_bounds`.
    pub fn build(
        selection_bounds: RectF,
        surface_width: f32,
        surface_height: f32,
        palette: [RgbaColor; 5],
        active_style: TextMarkupStyle,
        selected_color_index: usize,
    ) -> Self {
        let compact = surface_width < 394.0;
        let menu_w = if compact { 300.0f32 } else { 382.0f32 };
        let menu_h = 36.0f32;
        let margin = if compact { 2.0f32 } else { 6.0f32 };

        let cx = selection_bounds.center().x;
        let x = if surface_width <= menu_w {
            0.0
        } else {
            (cx - menu_w * 0.5).clamp(margin, (surface_width - menu_w - margin).max(0.0))
        };
        let y = if selection_bounds.y >= menu_h + margin * 2.0 {
            selection_bounds.y - menu_h - margin
        } else {
            (selection_bounds.bottom() + margin)
                .min((surface_height - menu_h - margin).max(0.0))
        };

        let anchor_bounds = RectF::new(x, y, menu_w, menu_h);
        let sel_idx = selected_color_index.min(4);
        let active_color = palette[sel_idx];

        let mut buttons = Vec::with_capacity(10);
        if compact {
            // Compact 300px pill: Copy + 4 styles + 5 color swatches all fit without clipping!
            buttons.push(MarkupMenuButton {
                bounds: RectF::new(x + 4.0, y + 5.0, 32.0, 26.0),
                action: MarkupMenuAction::CopySelectedText,
            });
            let mut bx = x + 38.0;
            for style in Self::STYLE_ORDER {
                let bw = if matches!(style, TextMarkupStyle::Highlight) {
                    32.0
                } else {
                    42.0
                };
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, y + 5.0, bw, 26.0),
                    action: MarkupMenuAction::ApplyMarkup {
                        style,
                        color: active_color,
                    },
                });
                bx += bw + 2.0;
            }
            bx += 2.0;
            for &color in &palette {
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, y + 10.0, 16.0, 16.0),
                    action: MarkupMenuAction::ApplyMarkup {
                        style: active_style,
                        color,
                    },
                });
                bx += 18.0;
            }
        } else {
            // Copy button (`复制`)
            buttons.push(MarkupMenuButton {
                bounds: RectF::new(x + 6.0, y + 5.0, 40.0, 26.0),
                action: MarkupMenuAction::CopySelectedText,
            });

            // 4 style buttons (`高亮`, `波浪线`, `下划线`, `删除线`)
            let mut bx = x + 52.0;
            for style in Self::STYLE_ORDER {
                let bw = if matches!(style, TextMarkupStyle::Highlight) {
                    40.0
                } else {
                    50.0
                };
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, y + 5.0, bw, 26.0),
                    action: MarkupMenuAction::ApplyMarkup {
                        style,
                        color: active_color,
                    },
                });
                bx += bw + 4.0;
            }

            // 5 color swatch dots
            bx += 4.0;
            for &color in &palette {
                buttons.push(MarkupMenuButton {
                    bounds: RectF::new(bx, y + 8.0, 20.0, 20.0),
                    action: MarkupMenuAction::ApplyMarkup {
                        style: active_style,
                        color,
                    },
                });
                bx += 23.0;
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

    /// Render the floating `[PRO/PAID]` OCR text markup quick-menu onto a crisp BGRA pill
    /// using `"Microsoft YaHei UI"` (`复制`, `高亮`, `波浪线`, `下划线`, `删除线` + 5 colors).
    pub fn render_bgra(&self) -> BgraFrame {
        let w = self.anchor_bounds.width.ceil().max(64.0) as u32;
        let h = self.anchor_bounds.height.ceil().max(28.0) as u32;
        let ox = self.anchor_bounds.x;
        let oy = self.anchor_bounds.y;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];

        fill_rect_blend_bgra(
            &mut pixels,
            w,
            h,
            0,
            0,
            w,
            h,
            RgbaColor::rgba(30, 32, 38, 240),
        );
        draw_rect_outline_bgra(
            &mut pixels,
            w,
            h,
            0,
            0,
            w,
            h,
            1,
            RgbaColor::rgba(255, 255, 255, 48),
        );

        let mut text_items = Vec::new();
        for (idx, btn) in self.buttons.iter().enumerate() {
            let lx = (btn.bounds.x - ox).round().max(0.0) as u32;
            let ly = (btn.bounds.y - oy).round().max(0.0) as u32;
            let bw = btn.bounds.width.round().max(1.0) as u32;
            let bh = btn.bounds.height.round().max(1.0) as u32;

            if idx >= 5 {
                // Color swatch dot
                if let MarkupMenuAction::ApplyMarkup { color, .. } = btn.action {
                    let opaque = color.with_alpha(255);
                    fill_rect_blend_bgra(&mut pixels, w, h, lx, ly, bw, bh, opaque);
                    let border = if idx - 5 == self.selected_color_index {
                        RgbaColor::WHITE
                    } else {
                        RgbaColor::rgba(255, 255, 255, 90)
                    };
                    draw_rect_outline_bgra(&mut pixels, w, h, lx, ly, bw, bh, 1, border);
                }
            } else {
                let is_active = matches!(
                    btn.action,
                    MarkupMenuAction::ApplyMarkup { style, .. } if style == self.active_style
                );
                if is_active {
                    fill_rect_blend_bgra(
                        &mut pixels,
                        w,
                        h,
                        lx,
                        ly,
                        bw,
                        bh,
                        RgbaColor::rgba(4, 133, 247, 190),
                    );
                }
                let text_pad_x = if self.anchor_bounds.width <= 310.0 { 3 } else { 6 };
                text_items.push((
                    (lx + text_pad_x) as i32,
                    (ly + 6) as i32,
                    btn.label().to_string(),
                    if self.anchor_bounds.width <= 310.0 { 11 } else { 12 },
                    idx == 0 || is_active,
                    false,
                    RgbaColor::WHITE,
                ));
            }
        }

        render_text_lines_onto_bgra(&mut pixels, w, h, "Microsoft YaHei UI", &text_items);
        BgraFrame::from_vec(w, h, w * 4, pixels)
            .unwrap_or_else(|| BgraFrame::new_solid(w, h, RgbaColor::rgb(30, 32, 38)))
    }

    /// Composite the rendered floating `[PRO]` quick-menu pill directly onto a target pin surface.
    pub fn composite_onto_bgra(&self, target: &mut BgraFrame) {
        let pill = self.render_bgra();
        let dx = self.anchor_bounds.x.round() as i32;
        let dy = self.anchor_bounds.y.round() as i32;
        crate::cards::blit_bgra_over(target, &pill, dx, dy);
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
