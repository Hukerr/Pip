//! Long Screenshot (Scrolling Capture) and Multi-Image Stitching Canvas domain types.

use crate::color::RgbaColor;
use crate::geometry::PointF;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Official PixPin super-long threshold (above 29,000 px switches to save-only mode).
pub const SUPER_LONG_THRESHOLD_PX: u32 = 29_000;
pub const MAX_PNG_LONG_PX: u32 = 2_000_000;
pub const MAX_JPG_LONG_PX: u32 = 65_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScrollDirection {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LongShotStartAction {
    #[default]
    Vertical,
    Horizontal,
    ShowStartStopButton,
    ManualStart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongShotConfig {
    pub default_start: LongShotStartAction,
    pub direction: ScrollDirection,
    pub auto_scroll: bool,
    /// `[PRO/PAID]` Automatically trim excess tail when scrolling backward.
    pub auto_trim_on_reverse: bool,
    pub respond_to_hotkeys: bool,
    pub exclude_toolbar_from_capture: bool,
    pub super_long_threshold: u32,
}

impl Default for LongShotConfig {
    fn default() -> Self {
        Self {
            default_start: LongShotStartAction::Vertical,
            direction: ScrollDirection::Vertical,
            auto_scroll: false,
            auto_trim_on_reverse: false,
            respond_to_hotkeys: true,
            exclude_toolbar_from_capture: true,
            super_long_threshold: SUPER_LONG_THRESHOLD_PX,
        }
    }
}

impl LongShotConfig {
    pub fn is_super_long(&self, width: u32, height: u32) -> bool {
        width > self.super_long_threshold || height > self.super_long_threshold
    }
}

/// Non-destructive manual trim operations during or after long screenshot capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LongShotTrimOp {
    /// `J`: trim top (vertical) or left (horizontal) up to current viewport offset.
    TrimBefore(u32),
    /// `K`: trim bottom (vertical) or right (horizontal) after current viewport end.
    TrimAfter(u32),
    /// Delete an interior horizontal/vertical band in the editor.
    DeleteMiddleBand { start: u32, end: u32 },
}

/// Alignment within Vertical or Horizontal image stitching mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StitchAlign {
    Start,
    #[default]
    Center,
    End,
}

/// Three Image Stitching (`Alt+D`) canvas layout modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StitchLayoutMode {
    Vertical(StitchAlign),
    Horizontal(StitchAlign),
    Free,
}

impl Default for StitchLayoutMode {
    fn default() -> Self {
        Self::Vertical(StitchAlign::Center)
    }
}

/// Background fill option for the Image Stitching canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StitchBackground {
    #[default]
    Transparent,
    AutoEdgeSample,
    White,
    Black,
    Custom(RgbaColor),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StitchMargins {
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub left: u32,
}

/// Configuration for the Image Stitching window (`Alt+D`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StitchCanvasConfig {
    pub layout: StitchLayoutMode,
    pub fixed_width: Option<u32>,
    pub fixed_height: Option<u32>,
    pub lock_aspect_ratio: bool,
    pub uniform_gap: u32,
    /// Optional per-gap overrides between item `i` and `i + 1`.
    pub individual_gaps: Vec<u32>,
    pub margins: StitchMargins,
    pub background: StitchBackground,
    pub snap_guides: bool,
    pub close_after_output: bool,
}

impl Default for StitchCanvasConfig {
    fn default() -> Self {
        Self {
            layout: StitchLayoutMode::default(),
            fixed_width: None,
            fixed_height: None,
            lock_aspect_ratio: true,
            uniform_gap: 0,
            individual_gaps: Vec::new(),
            margins: StitchMargins::default(),
            background: StitchBackground::Transparent,
            snap_guides: true,
            close_after_output: false,
        }
    }
}

/// Single image element placed on a Stitch Canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StitchItem {
    pub id: u64,
    pub source_path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub position: PointF,
    pub scale: f32,
    pub z_order: i32,
}
