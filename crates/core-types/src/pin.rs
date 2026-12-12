//! Pin / Sticker domain types covering ALL 7 PixPin Pin types, Pin Groups, Pin History,
//! Click-Through, Thumbnail/ROI mode, and `[PRO/PAID]` inline OCR text markup highlights.

use crate::annotation::AnnotationScene;
use crate::color::RgbaColor;
use crate::frame::ImageTransform;
use crate::geometry::{PhysicalRect, PointF, RectF};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub type PinId = u64;
pub type PinGroupId = u64;

/// How transparent pixels in an Image Pin are rendered and hit-tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TransparencyHitMode {
    #[default]
    Checkerboard,
    AcceptMouse,
    IgnoreMouse,
}

/// `[PRO/PAID]` Inline OCR text highlight style applied directly on Image Pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextMarkupStyle {
    Highlight,
    WavyUnderline,
    Underline,
    Strikethrough,
}

/// `[PRO/PAID]` Inline text markup attached to OCR word regions on an Image Pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextMarkup {
    pub id: u64,
    pub style: TextMarkupStyle,
    pub color: RgbaColor,
    pub word_rects: Vec<RectF>,
    pub text: String,
}

/// Default 5-color palette for Image Pin inline text markups.
pub fn default_text_markup_palette() -> [RgbaColor; 5] {
    [
        RgbaColor::rgba(255, 235, 59, 160),  // Yellow
        RgbaColor::rgba(129, 212, 250, 160), // Sky blue
        RgbaColor::rgba(165, 214, 167, 160), // Mint green
        RgbaColor::rgba(255, 171, 145, 160), // Coral orange
        RgbaColor::rgba(206, 147, 216, 160), // Lavender
    ]
}

/// Animated container format for Dynamic Pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DynamicImageFormat {
    Gif,
    Apng,
    AnimatedWebp,
}

/// All 7 PixPin Pin content variants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PinContent {
    /// Type 1: Static screenshot / image pin with editable annotations & inline OCR markup.
    Image {
        width: u32,
        height: u32,
        image_path: Option<PathBuf>,
        scene: AnnotationScene,
        ocr_markups: Vec<TextMarkup>,
        transparency_mode: TransparencyHitMode,
        ocr_selectable: bool,
    },
    /// Type 2: Plain or HTML rich-text card pin (`F` toggles `ignore_html_format`).
    Text {
        plain_text: String,
        html: Option<String>,
        ignore_html_format: bool,
        max_width: u32,
        dpi_aware: bool,
        text_selectable: bool,
    },
    /// Type 3: Color swatch pin created from clipboard color strings.
    Color {
        raw_text: String,
        color: RgbaColor,
    },
    /// Type 4: Multi-file quick launcher / path copier pin (stores references only).
    File { paths: Vec<PathBuf> },
    /// Type 5: Animated GIF / APNG / WebP playback pin (`0.1x..=8.0x`).
    Dynamic {
        media_path: PathBuf,
        format: DynamicImageFormat,
        frame_count: u32,
        current_frame: u32,
        playing: bool,
        speed: f32,
    },
    /// Type 6: Live Window PiP pin (`Win-only`, real-time WGC mirror even when occluded).
    LiveWindow {
        source_hwnd: u64,
        source_crop: PhysicalRect,
        hide_source_window: bool,
        source_minimized: bool,
        source_closed: bool,
    },
    /// Type 7: Vector LaTeX math formula pin (supports MathML / SVG / Word `.docx` export).
    Formula {
        latex: String,
        mathml: Option<String>,
    },
}

impl PinContent {
    pub fn supports_magnifier(&self) -> bool {
        !matches!(self, PinContent::LiveWindow { .. })
    }

    pub fn supports_annotation(&self) -> bool {
        matches!(self, PinContent::Image { .. })
    }

    pub fn persists_in_history(&self) -> bool {
        !matches!(self, PinContent::LiveWindow { .. })
    }
}

/// Thumbnail / ROI window scaling mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThumbnailScaleMode {
    #[default]
    WholeWindowAndContent,
    ContentOnlyFixedWindow,
}

/// Thumbnail / ROI sub-view state (`R` or `Shift + Double-Click`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinThumbnailState {
    pub active: bool,
    pub roi_rect: Option<RectF>,
    pub scale: f32,
    pub scroll_offset: PointF,
    pub scale_mode: ThumbnailScaleMode,
}

impl Default for PinThumbnailState {
    fn default() -> Self {
        Self {
            active: false,
            roi_rect: None,
            scale: 1.0,
            scroll_offset: PointF::default(),
            scale_mode: ThumbnailScaleMode::WholeWindowAndContent,
        }
    }
}

/// Operations disabled while a pin is locked (`L`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinLockRestrictions {
    pub disable_move: bool,
    pub disable_click_close: bool,
    pub disable_key_close: bool,
    pub disable_drag_drop: bool,
}

impl Default for PinLockRestrictions {
    fn default() -> Self {
        Self {
            disable_move: true,
            disable_click_close: true,
            disable_key_close: true,
            disable_drag_drop: true,
        }
    }
}

/// Runtime and persisted state of a floating Pin window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinState {
    pub id: PinId,
    pub group_id: PinGroupId,
    pub content: PinContent,
    pub window_rect: PhysicalRect,
    pub scale: f32,
    /// `0.10..=1.00`.
    pub opacity: f32,
    pub topmost: bool,
    pub locked: bool,
    pub click_through: bool,
    pub pre_click_through_opacity: f32,
    pub show_shadow: bool,
    pub title: Option<String>,
    pub hidden: bool,
    pub transform: ImageTransform,
    pub thumbnail: PinThumbnailState,
    pub created_at_ms: i64,
    pub closed_at_ms: Option<i64>,
}

impl PinState {
    pub fn set_click_through(&mut self, enable: bool, target_opacity: f32) {
        if enable && !self.click_through {
            self.pre_click_through_opacity = self.opacity;
            let clamped = target_opacity.clamp(0.1, 1.0);
            if self.opacity > clamped {
                self.opacity = clamped;
            }
            self.click_through = true;
        } else if !enable && self.click_through {
            self.opacity = self.pre_click_through_opacity.clamp(0.1, 1.0);
            self.click_through = false;
        }
    }

    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = opacity.clamp(0.1, 1.0);
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale.clamp(0.05, 20.0);
    }
}

/// Pin group descriptor (`Ctrl + \`` cycles groups).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinGroup {
    pub id: PinGroupId,
    pub name: String,
    pub color: RgbaColor,
    pub is_default: bool,
    pub sort_order: i32,
    pub created_at_ms: i64,
}

impl Default for PinGroup {
    fn default() -> Self {
        Self {
            id: 1,
            name: "默认分组".into(),
            color: RgbaColor::BRAND_BLUE,
            is_default: true,
            sort_order: 0,
            created_at_ms: 0,
        }
    }
}

/// Closed pin retained in group history (`Ctrl + 3` restores).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinHistoryEntry {
    pub pin: PinState,
    pub closed_at_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_through_opacity_preserves_lower_user_opacity() {
        let mut pin = PinState {
            id: 1,
            group_id: 1,
            content: PinContent::Color {
                raw_text: "#0485f7".into(),
                color: RgbaColor::BRAND_BLUE,
            },
            window_rect: PhysicalRect::new(100, 100, 200, 120),
            scale: 1.0,
            opacity: 0.9,
            topmost: true,
            locked: false,
            click_through: false,
            pre_click_through_opacity: 0.9,
            show_shadow: true,
            title: None,
            hidden: false,
            transform: ImageTransform::default(),
            thumbnail: PinThumbnailState::default(),
            created_at_ms: 1000,
            closed_at_ms: None,
        };
        pin.set_click_through(true, 0.5);
        assert!(pin.click_through);
        assert!((pin.opacity - 0.5).abs() < 1e-5);
        pin.set_click_through(false, 0.5);
        assert!(!pin.click_through);
        assert!((pin.opacity - 0.9).abs() < 1e-5);

        // If user opacity was already lower (0.3), entering click-through keeps 0.3
        pin.set_opacity(0.3);
        pin.set_click_through(true, 0.5);
        assert!((pin.opacity - 0.3).abs() < 1e-5);
    }
}
