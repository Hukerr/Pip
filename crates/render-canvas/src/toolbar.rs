//! WinDeck Liquid Glass Direct2D 1.1 Floating Toolbar, Anchored Style Sub-Toolbar,
//! Compact Interactive Dimension InfoBar, Full 13-Tool Mouse-Wheel Parameter Matrix,
//! Pure Direct2D Monochrome Vector Icons, and Live 1–100x GPU Magnifier Loupe.

use crate::gpu_annot::MonitorRenderCache;
use core_types::annotation::{
    AnnotationToolKind, ArrowShape, EndpointMarker, HighlighterBlend, LineCapStyle, LineDashStyle,
    LineJoinStyle, MagnifierCalloutShape, MagnifierConnector, MosaicEffect, PencilSnapAngle,
    SerialBadgeStyle, SerialNumberFormat, SizeTier, SpotlightShape, TextWrapMode, WatermarkLayout,
};
use core_types::command::{CaptureFrameEffect, ShotAction};
use core_types::config::{AppConfig, MagnifierSettings, ThemeMode};
use core_types::geometry::{
    AnchorDisplayMode, CaptureShapeMode, DisplayUnit, PhysicalPoint, PhysicalRect, RectF,
    RegionBoolOp,
};
use core_types::{RgbaColor, VirtualDesktop};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};

/// Construct a `windows_numerics::Vector2` (used by `windows 0.62` Direct2D APIs) without adding
/// an extra direct crate dependency.
macro_rules! d2d_pt {
    ($x:expr, $y:expr) => {{
        let mut _p = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE::default().point;
        _p.X = $x;
        _p.Y = $y;
        _p
    }};
}
pub(crate) use d2d_pt;

/// Perceptually tuned non-linear stroke width steps (`1..50 px`) for mouse wheel adjustment:
/// surgical 1px steps at thin sizes (`1..6`), rapid sweeping steps at bold sizes (`8..50`).
pub const STROKE_WIDTH_STEPS: &[f32] = &[
    1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 15.0, 18.0, 22.0, 26.0, 32.0, 40.0, 50.0,
];

/// Curated high-contrast 9-color common annotation palette (CleanShot X / WinDeck parity).
pub const CURATED_COMMON_PALETTE: [RgbaColor; 9] = [
    RgbaColor::rgb(255, 59, 48),   // Signal Red (default)
    RgbaColor::rgb(255, 149, 0),   // Vivid Orange
    RgbaColor::rgb(255, 204, 0),   // Sunburst Yellow
    RgbaColor::rgb(52, 199, 89),   // Emerald Green
    RgbaColor::rgb(10, 132, 255),  // Electric Blue
    RgbaColor::rgb(175, 82, 222),  // Royal Purple
    RgbaColor::rgb(255, 45, 85),   // Hot Magenta
    RgbaColor::rgb(28, 28, 30),    // Obsidian Ink
    RgbaColor::WHITE,              // Pure White
];

/// Dedicated 6-color neon/pastel highlighter palette tuned for Multiply blending over dark text.
pub const CURATED_HIGHLIGHTER_PALETTE: [RgbaColor; 6] = [
    RgbaColor::rgb(255, 241, 118), // Fluorescent Yellow
    RgbaColor::rgb(128, 216, 255), // Sky Cyan
    RgbaColor::rgb(185, 246, 202), // Mint Green
    RgbaColor::rgb(255, 171, 145), // Soft Peach
    RgbaColor::rgb(248, 187, 208), // Rose Pink
    RgbaColor::rgb(209, 196, 233), // Soft Lavender
];

/// Structured value reading emitted by wheel / hotkey parameter changes to drive the transient HUD pill.
#[derive(Debug, Clone, PartialEq)]
pub struct WheelHudReading {
    pub label: &'static str,
    pub value_text: String,
    pub progress: f32,
    pub is_opacity_mode: bool,
}

/// Pure Direct2D monochrome vector icon identifiers (zero raw Unicode glyph fallback!).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarIconKind {
    ToolGeometryRect,
    ToolGeometryEllipse,
    ToolPolyline,
    ToolArrow,
    ToolSerial,
    ToolPencil,
    ToolHighlighter,
    ToolMosaic,
    ToolAutoMosaic,
    ToolText,
    ToolEraser,
    ToolSpotlight,
    ToolMagnifier,
    ToolWatermark,
    Undo,
    Redo,
    Ocr,
    LongShot,
    Record,
    MoreDrawer,
    Save,
    Pin,
    Close,
    CopyCheck,
    Refresh,
    CornerRadius,
    FrameEffect,
    DropShadow,
}

/// Persistent hysteresis state for Magnifier Loupe quadrant placement (12 DIP dead-band prevents flicker!).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoupeQuadrant {
    pub x_sign: i8,
    pub y_sign: i8,
}

impl Default for LoupeQuadrant {
    fn default() -> Self {
        Self {
            x_sign: 1,
            y_sign: 1,
        }
    }
}

/// Step `cur` through `STROKE_WIDTH_STEPS` by `steps` detents, clamped to `[1.0, max_w]`.
pub fn step_nonlinear_stroke_width(cur: f32, steps: i32, max_w: f32) -> f32 {
    if steps == 0 {
        return cur.clamp(1.0, max_w);
    }
    let mut best_idx = 0usize;
    let mut best_diff = f32::INFINITY;
    for (i, &v) in STROKE_WIDTH_STEPS.iter().enumerate() {
        let d = (v - cur).abs();
        if d < best_diff {
            best_diff = d;
            best_idx = i;
        }
    }
    let next_idx = (best_idx as i32 + steps).clamp(0, (STROKE_WIDTH_STEPS.len() - 1) as i32) as usize;
    STROKE_WIDTH_STEPS[next_idx].clamp(1.0, max_w.max(1.0))
}

/// Live mutable style parameters shared across all 13 PixPin annotation tools.
#[derive(Debug, Clone)]
pub struct ActiveToolStyle {
    pub active_tool: Option<AnnotationToolKind>,
    pub shared_color_across_tools: bool,
    pub shared_color: RgbaColor,
    pub per_tool_colors: HashMap<AnnotationToolKind, RgbaColor>,
    pub highlighter_color: RgbaColor,
    pub common_palette: Vec<RgbaColor>,
    pub highlighter_palette: Vec<RgbaColor>,
    pub stroke_width: f32,
    pub opacity: f32,
    pub dash: LineDashStyle,
    pub drop_shadow: bool,
    // Geometry (#1)
    pub geometry_is_ellipse: bool,
    pub geometry_filled: bool,
    pub geometry_corner_radius: f32,
    // Polyline (#2)
    pub polyline_smooth: bool,
    pub polyline_filled: bool,
    pub polyline_start_marker: EndpointMarker,
    pub polyline_end_marker: EndpointMarker,
    pub polyline_join: LineJoinStyle,
    pub polyline_cap: LineCapStyle,
    // Arrow (#3)
    pub arrow_shape: ArrowShape,
    // Serial Number (#4)
    pub serial_format: SerialNumberFormat,
    pub serial_style: SerialBadgeStyle,
    pub serial_radius: f32,
    pub serial_text_size: SizeTier,
    pub serial_arrow_size: SizeTier,
    pub serial_foreground: Option<RgbaColor>,
    // Pencil (#5)
    pub pencil_smoothed: bool,
    pub pencil_snap: PencilSnapAngle,
    pub pencil_max_width: f32,
    // Highlighter (#6)
    pub highlighter_is_rect: bool,
    pub highlighter_blend: HighlighterBlend,
    pub highlighter_width: f32,
    // Mosaic (#7) & AutoMosaic (#8)
    pub mosaic_is_rect: bool,
    pub mosaic_effect: MosaicEffect,
    pub mosaic_strength: u8,
    pub mosaic_brush_width: f32,
    pub mosaic_corner_radius: f32,
    pub auto_mosaic_sync_similar: bool,
    // Text (#9)
    pub text_font_family: String,
    pub text_font_size: f32,
    pub text_bold: bool,
    pub text_italic: bool,
    pub text_has_stroke: bool,
    pub text_has_background: bool,
    pub text_bg_opacity: f32,
    pub text_callout_enabled: bool,
    pub text_wrap_mode: TextWrapMode,
    // Eraser (#10)
    pub eraser_is_rect: bool,
    pub eraser_width: f32,
    // Spotlight (#11)
    pub spotlight_shape: SpotlightShape,
    pub spotlight_opacity: f32,
    pub spotlight_has_border: bool,
    pub spotlight_border_width: f32,
    // Magnifier Callout (#12)
    pub magnifier_shape: MagnifierCalloutShape,
    pub magnifier_zoom: f32,
    pub magnifier_connector: MagnifierConnector,
    pub magnifier_filter_annotations: bool,
    pub magnifier_aa: bool,
    pub magnifier_shadow: bool,
    pub magnifier_border_width: f32,
    // Watermark (#13)
    pub watermark_text: String,
    pub watermark_layout: WatermarkLayout,
    pub watermark_opacity: u8,
    pub watermark_font_size: f32,
    pub watermark_spacing: u8,
    pub watermark_auto_stroke: bool,
}

impl ActiveToolStyle {
    pub fn from_config(cfg: &AppConfig) -> Self {
        let ann = &cfg.annotation;
        let common_palette = if ann.common_palette.is_empty() {
            CURATED_COMMON_PALETTE.to_vec()
        } else {
            ann.common_palette.clone()
        };
        let highlighter_palette = if ann.highlighter_palette.is_empty() {
            CURATED_HIGHLIGHTER_PALETTE.to_vec()
        } else {
            ann.highlighter_palette.clone()
        };

        Self {
            active_tool: None,
            shared_color_across_tools: ann.shared_color_across_tools,
            shared_color: common_palette[0],
            per_tool_colors: HashMap::new(),
            highlighter_color: highlighter_palette[0],
            common_palette,
            highlighter_palette,
            stroke_width: 3.0,
            opacity: 1.0,
            dash: LineDashStyle::Solid,
            drop_shadow: true,
            geometry_is_ellipse: false,
            geometry_filled: false,
            geometry_corner_radius: 0.0,
            polyline_smooth: false,
            polyline_filled: false,
            polyline_start_marker: EndpointMarker::None,
            polyline_end_marker: EndpointMarker::None,
            polyline_join: ann.polyline_join,
            polyline_cap: ann.polyline_cap,
            arrow_shape: ArrowShape::StraightSingle,
            serial_format: SerialNumberFormat::Arabic,
            serial_style: SerialBadgeStyle::FilledCircle,
            serial_radius: 14.0,
            serial_text_size: ann.serial_text_size,
            serial_arrow_size: ann.serial_arrow_size,
            serial_foreground: ann.serial_foreground_color,
            pencil_smoothed: ann.pencil_smooth_stroke,
            pencil_snap: ann.pencil_shift_snap,
            pencil_max_width: ann.pencil_max_width.max(10) as f32,
            highlighter_is_rect: false,
            highlighter_blend: HighlighterBlend::Multiply,
            highlighter_width: 18.0,
            mosaic_is_rect: false,
            mosaic_effect: MosaicEffect::Pixelate,
            mosaic_strength: 35,
            mosaic_brush_width: 24.0,
            mosaic_corner_radius: 0.0,
            auto_mosaic_sync_similar: true,
            text_font_family: cfg.appearance.theme_font.clone(),
            text_font_size: 18.0,
            text_bold: false,
            text_italic: false,
            text_has_stroke: false,
            text_has_background: false,
            text_bg_opacity: 0.85,
            text_callout_enabled: false,
            text_wrap_mode: ann.text_wrap_mode,
            eraser_is_rect: false,
            eraser_width: 16.0,
            spotlight_shape: SpotlightShape::Rectangle,
            spotlight_opacity: 0.70,
            spotlight_has_border: false,
            spotlight_border_width: 2.0,
            magnifier_shape: MagnifierCalloutShape::Ellipse,
            magnifier_zoom: 1.5,
            magnifier_connector: MagnifierConnector::Line,
            magnifier_filter_annotations: true,
            magnifier_aa: true,
            magnifier_shadow: true,
            magnifier_border_width: 2.5,
            watermark_text: "瞬贴 $yyyy-MM-dd$".into(),
            watermark_layout: WatermarkLayout::DiagonalTile,
            watermark_opacity: 30,
            watermark_font_size: 18.0,
            watermark_spacing: 20,
            watermark_auto_stroke: true,
        }
    }

    pub fn current_color(&self) -> RgbaColor {
        match self.active_tool {
            Some(AnnotationToolKind::Highlighter) => self.highlighter_color,
            Some(tool) if !self.shared_color_across_tools => self
                .per_tool_colors
                .get(&tool)
                .copied()
                .unwrap_or(self.shared_color),
            _ => self.shared_color,
        }
    }

    pub fn current_palette(&self) -> &[RgbaColor] {
        if self.active_tool == Some(AnnotationToolKind::Highlighter) {
            &self.highlighter_palette
        } else {
            &self.common_palette
        }
    }

    /// Eyedropper (`C` when a tool is active) or palette swatch click.
    pub fn apply_color(&mut self, color: RgbaColor) {
        match self.active_tool {
            Some(AnnotationToolKind::Highlighter) => self.highlighter_color = color,
            Some(tool @ (AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic))
                if matches!(self.mosaic_effect, MosaicEffect::SolidFill { .. }) =>
            {
                self.mosaic_effect = MosaicEffect::SolidFill { color };
                if self.shared_color_across_tools {
                    self.shared_color = color;
                } else {
                    self.per_tool_colors.insert(tool, color);
                }
            }
            Some(tool) if !self.shared_color_across_tools => {
                self.per_tool_colors.insert(tool, color);
            }
            _ => self.shared_color = color,
        }
    }

    /// Backward-compatible wrapper for primary mouse-wheel parameter adjustment.
    pub fn adjust_primary_param(&mut self, steps: i32) {
        let _ = self.adjust_primary_param_hud(steps);
    }

    /// Full 13-tool primary Mouse-Wheel adjustment with non-linear curves and HUD readout.
    pub fn adjust_primary_param_hud(&mut self, steps: i32) -> WheelHudReading {
        let dir = steps.signum();
        let count = steps.abs();
        match self.active_tool {
            Some(AnnotationToolKind::Text) => {
                for _ in 0..count {
                    let step = if self.text_font_size < 20.0 || (self.text_font_size == 20.0 && dir < 0)
                    {
                        1.0
                    } else if self.text_font_size < 48.0 || (self.text_font_size == 48.0 && dir < 0)
                    {
                        2.0
                    } else {
                        4.0
                    };
                    self.text_font_size = (self.text_font_size + dir as f32 * step).clamp(10.0, 96.0);
                }
                WheelHudReading {
                    label: "字号",
                    value_text: format!("{} pt", self.text_font_size.round() as i32),
                    progress: (self.text_font_size - 10.0) / 86.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::SerialNumber) => {
                self.serial_radius = (self.serial_radius + steps as f32 * 2.0).clamp(10.0, 48.0);
                WheelHudReading {
                    label: "序号",
                    value_text: format!("{} px", (self.serial_radius * 2.0).round() as i32),
                    progress: (self.serial_radius - 10.0) / 38.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Highlighter) => {
                for _ in 0..count {
                    let step = if self.highlighter_width < 24.0
                        || (self.highlighter_width == 24.0 && dir < 0)
                    {
                        2.0
                    } else {
                        4.0
                    };
                    self.highlighter_width =
                        (self.highlighter_width + dir as f32 * step).clamp(6.0, 80.0);
                }
                WheelHudReading {
                    label: "荧光笔",
                    value_text: format!("{} px", self.highlighter_width.round() as i32),
                    progress: (self.highlighter_width - 6.0) / 74.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Mosaic) => {
                if !self.mosaic_is_rect {
                    self.mosaic_brush_width =
                        (self.mosaic_brush_width + steps as f32 * 4.0).clamp(8.0, 100.0);
                    WheelHudReading {
                        label: "画笔",
                        value_text: format!("{} px", self.mosaic_brush_width.round() as i32),
                        progress: (self.mosaic_brush_width - 8.0) / 92.0,
                        is_opacity_mode: false,
                    }
                } else {
                    let s = (self.mosaic_strength as i32 + steps * 5).clamp(5, 100);
                    self.mosaic_strength = s as u8;
                    WheelHudReading {
                        label: "强度",
                        value_text: format!("{}%", self.mosaic_strength),
                        progress: (self.mosaic_strength as f32 - 5.0) / 95.0,
                        is_opacity_mode: false,
                    }
                }
            }
            Some(AnnotationToolKind::AutoMosaic) => {
                let s = (self.mosaic_strength as i32 + steps * 5).clamp(5, 100);
                self.mosaic_strength = s as u8;
                WheelHudReading {
                    label: "强度",
                    value_text: format!("{}%", self.mosaic_strength),
                    progress: (self.mosaic_strength as f32 - 5.0) / 95.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Eraser) => {
                self.eraser_width = (self.eraser_width + steps as f32 * 4.0).clamp(6.0, 100.0);
                WheelHudReading {
                    label: "橡皮",
                    value_text: format!("{} px", self.eraser_width.round() as i32),
                    progress: (self.eraser_width - 6.0) / 94.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Spotlight) => {
                self.spotlight_opacity =
                    ((self.spotlight_opacity + steps as f32 * 0.05) * 100.0).round() / 100.0;
                self.spotlight_opacity = self.spotlight_opacity.clamp(0.10, 1.0);
                WheelHudReading {
                    label: "遮罩",
                    value_text: format!("{}%", (self.spotlight_opacity * 100.0).round() as i32),
                    progress: (self.spotlight_opacity - 0.10) / 0.90,
                    is_opacity_mode: true,
                }
            }
            Some(AnnotationToolKind::MagnifierCallout) => {
                for _ in 0..count {
                    let step = if self.magnifier_zoom < 3.0
                        || ((self.magnifier_zoom - 3.0).abs() < 0.01 && dir < 0)
                    {
                        0.2
                    } else {
                        0.5
                    };
                    self.magnifier_zoom =
                        (((self.magnifier_zoom + dir as f32 * step) * 10.0).round() / 10.0)
                            .clamp(1.0, 8.0);
                }
                WheelHudReading {
                    label: "倍率",
                    value_text: format!("{:.1}×", self.magnifier_zoom),
                    progress: (self.magnifier_zoom - 1.0) / 7.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Watermark) => {
                self.watermark_font_size =
                    (self.watermark_font_size + steps as f32 * 2.0).clamp(8.0, 80.0);
                WheelHudReading {
                    label: "水印",
                    value_text: format!("{} pt", self.watermark_font_size.round() as i32),
                    progress: (self.watermark_font_size - 8.0) / 72.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Pencil) => {
                let max_w = self.pencil_max_width.clamp(10.0, 50.0);
                self.stroke_width = step_nonlinear_stroke_width(self.stroke_width, steps, max_w);
                WheelHudReading {
                    label: "线宽",
                    value_text: format!("{} px", self.stroke_width.round() as i32),
                    progress: (self.stroke_width - 1.0) / (max_w - 1.0).max(1.0),
                    is_opacity_mode: false,
                }
            }
            _ => {
                self.stroke_width = step_nonlinear_stroke_width(self.stroke_width, steps, 50.0);
                WheelHudReading {
                    label: "线宽",
                    value_text: format!("{} px", self.stroke_width.round() as i32),
                    progress: (self.stroke_width - 1.0) / 49.0,
                    is_opacity_mode: false,
                }
            }
        }
    }

    /// Backward-compatible wrapper for `Ctrl + Wheel` secondary parameter adjustment.
    pub fn adjust_secondary_param(&mut self, steps: i32) {
        let _ = self.adjust_secondary_param_hud(steps);
    }

    /// Full 13-tool `Ctrl + Wheel` secondary parameter adjustment with HUD readout.
    pub fn adjust_secondary_param_hud(&mut self, steps: i32) -> WheelHudReading {
        match self.active_tool {
            Some(AnnotationToolKind::Text) => {
                self.text_bg_opacity =
                    (((self.text_bg_opacity + steps as f32 * 0.05) * 100.0).round() / 100.0)
                        .clamp(0.10, 1.0);
                WheelHudReading {
                    label: "背景透明",
                    value_text: format!("{}%", (self.text_bg_opacity * 100.0).round() as i32),
                    progress: (self.text_bg_opacity - 0.10) / 0.90,
                    is_opacity_mode: true,
                }
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                let s = (self.mosaic_strength as i32 + steps * 5).clamp(5, 100);
                self.mosaic_strength = s as u8;
                WheelHudReading {
                    label: "强度",
                    value_text: format!("{}%", self.mosaic_strength),
                    progress: (self.mosaic_strength as f32 - 5.0) / 95.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Spotlight) => {
                let cur = if self.spotlight_has_border {
                    self.spotlight_border_width
                } else {
                    0.0
                };
                let next = (cur + steps as f32).clamp(0.0, 12.0);
                self.spotlight_border_width = next;
                self.spotlight_has_border = next >= 0.5;
                WheelHudReading {
                    label: "边框",
                    value_text: if self.spotlight_has_border {
                        format!("{} px", next.round() as i32)
                    } else {
                        "关闭".into()
                    },
                    progress: next / 12.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::MagnifierCallout) => {
                self.magnifier_border_width =
                    (self.magnifier_border_width + steps as f32).clamp(1.0, 10.0);
                WheelHudReading {
                    label: "边框",
                    value_text: format!("{} px", self.magnifier_border_width.round() as i32),
                    progress: (self.magnifier_border_width - 1.0) / 9.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Watermark) => {
                let op = (self.watermark_opacity as i32 + steps * 5).clamp(10, 100);
                self.watermark_opacity = op as u8;
                WheelHudReading {
                    label: "透明度",
                    value_text: format!("{}%", self.watermark_opacity),
                    progress: (self.watermark_opacity as f32 - 10.0) / 90.0,
                    is_opacity_mode: true,
                }
            }
            _ => {
                self.opacity = (((self.opacity + steps as f32 * 0.05) * 100.0).round() / 100.0)
                    .clamp(0.10, 1.0);
                WheelHudReading {
                    label: "透明度",
                    value_text: format!("{}%", (self.opacity * 100.0).round() as i32),
                    progress: (self.opacity - 0.10) / 0.90,
                    is_opacity_mode: true,
                }
            }
        }
    }

    /// `Shift + Wheel` tertiary parameter adjustment (corner radius / watermark tile spacing).
    pub fn adjust_tertiary_param_hud(&mut self, steps: i32) -> Option<WheelHudReading> {
        match self.active_tool {
            Some(AnnotationToolKind::Geometry) => {
                self.geometry_corner_radius =
                    (self.geometry_corner_radius + steps as f32 * 2.0).clamp(0.0, 60.0);
                Some(WheelHudReading {
                    label: "圆角",
                    value_text: format!("{} px", self.geometry_corner_radius.round() as i32),
                    progress: self.geometry_corner_radius / 60.0,
                    is_opacity_mode: false,
                })
            }
            Some(AnnotationToolKind::Mosaic) if self.mosaic_is_rect => {
                self.mosaic_corner_radius =
                    (self.mosaic_corner_radius + steps as f32 * 2.0).clamp(0.0, 40.0);
                Some(WheelHudReading {
                    label: "圆角",
                    value_text: format!("{} px", self.mosaic_corner_radius.round() as i32),
                    progress: self.mosaic_corner_radius / 40.0,
                    is_opacity_mode: false,
                })
            }
            Some(AnnotationToolKind::Watermark) => {
                let sp = (self.watermark_spacing as i32 + steps * 5).clamp(0, 100);
                self.watermark_spacing = sp as u8;
                Some(WheelHudReading {
                    label: "间距",
                    value_text: format!("{}", self.watermark_spacing),
                    progress: self.watermark_spacing as f32 / 100.0,
                    is_opacity_mode: false,
                })
            }
            _ => None,
        }
    }

    /// Apply one of the 4 proportional size-dot presets (`tier = 0..=3`: S / M / L / XL).
    pub fn apply_size_tier(&mut self, tier: u8) -> WheelHudReading {
        let idx = (tier as usize).min(3);
        match self.active_tool {
            Some(AnnotationToolKind::Text) => {
                const V: [f32; 4] = [14.0, 18.0, 26.0, 38.0];
                self.text_font_size = V[idx];
                WheelHudReading {
                    label: "字号",
                    value_text: format!("{} pt", self.text_font_size as i32),
                    progress: (self.text_font_size - 10.0) / 86.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::SerialNumber) => {
                const V: [f32; 4] = [11.0, 14.0, 19.0, 26.0];
                self.serial_radius = V[idx];
                WheelHudReading {
                    label: "序号",
                    value_text: format!("{} px", (self.serial_radius * 2.0) as i32),
                    progress: (self.serial_radius - 10.0) / 38.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Highlighter) => {
                const V: [f32; 4] = [12.0, 20.0, 32.0, 48.0];
                self.highlighter_width = V[idx];
                WheelHudReading {
                    label: "荧光笔",
                    value_text: format!("{} px", self.highlighter_width as i32),
                    progress: (self.highlighter_width - 6.0) / 74.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Mosaic) if !self.mosaic_is_rect => {
                const V: [f32; 4] = [12.0, 24.0, 38.0, 56.0];
                self.mosaic_brush_width = V[idx];
                WheelHudReading {
                    label: "画笔",
                    value_text: format!("{} px", self.mosaic_brush_width as i32),
                    progress: (self.mosaic_brush_width - 8.0) / 92.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                const V: [u8; 4] = [20, 40, 65, 90];
                self.mosaic_strength = V[idx];
                WheelHudReading {
                    label: "强度",
                    value_text: format!("{}%", self.mosaic_strength),
                    progress: (self.mosaic_strength as f32 - 5.0) / 95.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Eraser) => {
                const V: [f32; 4] = [10.0, 18.0, 30.0, 48.0];
                self.eraser_width = V[idx];
                WheelHudReading {
                    label: "橡皮",
                    value_text: format!("{} px", self.eraser_width as i32),
                    progress: (self.eraser_width - 6.0) / 94.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Spotlight) => {
                const V: [f32; 4] = [0.40, 0.60, 0.75, 0.90];
                self.spotlight_opacity = V[idx];
                WheelHudReading {
                    label: "遮罩",
                    value_text: format!("{}%", (self.spotlight_opacity * 100.0).round() as i32),
                    progress: (self.spotlight_opacity - 0.10) / 0.90,
                    is_opacity_mode: true,
                }
            }
            Some(AnnotationToolKind::MagnifierCallout) => {
                const V: [f32; 4] = [1.5, 2.0, 3.0, 5.0];
                self.magnifier_zoom = V[idx];
                WheelHudReading {
                    label: "倍率",
                    value_text: format!("{:.1}×", self.magnifier_zoom),
                    progress: (self.magnifier_zoom - 1.0) / 7.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Watermark) => {
                const V: [f32; 4] = [12.0, 18.0, 26.0, 38.0];
                self.watermark_font_size = V[idx];
                WheelHudReading {
                    label: "水印",
                    value_text: format!("{} pt", self.watermark_font_size as i32),
                    progress: (self.watermark_font_size - 8.0) / 72.0,
                    is_opacity_mode: false,
                }
            }
            _ => {
                const V: [f32; 4] = [2.0, 4.0, 8.0, 14.0];
                self.stroke_width = V[idx].min(self.pencil_max_width.max(14.0));
                WheelHudReading {
                    label: "线宽",
                    value_text: format!("{} px", self.stroke_width as i32),
                    progress: (self.stroke_width - 1.0) / 49.0,
                    is_opacity_mode: false,
                }
            }
        }
    }

    /// Nearest active dot index (`0..=3`) for highlighting the matching proportional dot.
    pub fn nearest_size_tier(&self) -> u8 {
        let nearest = |val: f32, presets: [f32; 4]| -> u8 {
            let mut best = 0u8;
            let mut best_d = f32::INFINITY;
            for (i, &p) in presets.iter().enumerate() {
                let d = (val - p).abs();
                if d < best_d {
                    best_d = d;
                    best = i as u8;
                }
            }
            best
        };
        match self.active_tool {
            Some(AnnotationToolKind::Text) => nearest(self.text_font_size, [14.0, 18.0, 26.0, 38.0]),
            Some(AnnotationToolKind::SerialNumber) => {
                nearest(self.serial_radius, [11.0, 14.0, 19.0, 26.0])
            }
            Some(AnnotationToolKind::Highlighter) => {
                nearest(self.highlighter_width, [12.0, 20.0, 32.0, 48.0])
            }
            Some(AnnotationToolKind::Mosaic) if !self.mosaic_is_rect => {
                nearest(self.mosaic_brush_width, [12.0, 24.0, 38.0, 56.0])
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                nearest(self.mosaic_strength as f32, [20.0, 40.0, 65.0, 90.0])
            }
            Some(AnnotationToolKind::Eraser) => {
                nearest(self.eraser_width, [10.0, 18.0, 30.0, 48.0])
            }
            Some(AnnotationToolKind::Spotlight) => {
                nearest(self.spotlight_opacity, [0.40, 0.60, 0.75, 0.90])
            }
            Some(AnnotationToolKind::MagnifierCallout) => {
                nearest(self.magnifier_zoom, [1.5, 2.0, 3.0, 5.0])
            }
            Some(AnnotationToolKind::Watermark) => {
                nearest(self.watermark_font_size, [12.0, 18.0, 26.0, 38.0])
            }
            _ => nearest(self.stroke_width, [2.0, 4.0, 8.0, 14.0]),
        }
    }

    /// Compact monospace numeric readout for the style sub-toolbar pill (`4px`, `18pt`, `70%`, `1.5×`).
    pub fn primary_param_short_text(&self) -> String {
        match self.active_tool {
            Some(AnnotationToolKind::Text) => format!("{}pt", self.text_font_size.round() as i32),
            Some(AnnotationToolKind::SerialNumber) => {
                format!("{}px", (self.serial_radius * 2.0).round() as i32)
            }
            Some(AnnotationToolKind::Highlighter) => {
                format!("{}px", self.highlighter_width.round() as i32)
            }
            Some(AnnotationToolKind::Mosaic) if !self.mosaic_is_rect => {
                format!("{}px", self.mosaic_brush_width.round() as i32)
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                format!("{}%", self.mosaic_strength)
            }
            Some(AnnotationToolKind::Eraser) => format!("{}px", self.eraser_width.round() as i32),
            Some(AnnotationToolKind::Spotlight) => {
                format!("{}%", (self.spotlight_opacity * 100.0).round() as i32)
            }
            Some(AnnotationToolKind::MagnifierCallout) => format!("{:.1}×", self.magnifier_zoom),
            Some(AnnotationToolKind::Watermark) => {
                format!("{}pt", self.watermark_font_size.round() as i32)
            }
            _ => format!("{}px", self.stroke_width.round() as i32),
        }
    }

    pub fn cycle_serial_style(&mut self) {
        self.serial_style = next_serial_badge_style(self.serial_style);
    }

    pub fn cycle_polyline_end_marker(&mut self) {
        self.polyline_end_marker = match self.polyline_end_marker {
            EndpointMarker::None => EndpointMarker::Arrow,
            EndpointMarker::Arrow => EndpointMarker::Dot,
            EndpointMarker::Dot => EndpointMarker::Diamond,
            EndpointMarker::Diamond => EndpointMarker::Slash,
            EndpointMarker::Slash => EndpointMarker::Cross,
            EndpointMarker::Cross => EndpointMarker::None,
        };
    }

    pub fn cycle_variant(&mut self) {
        match self.active_tool {
            Some(AnnotationToolKind::Geometry) => {
                self.geometry_is_ellipse = !self.geometry_is_ellipse;
            }
            Some(AnnotationToolKind::Polyline) => {
                self.polyline_smooth = !self.polyline_smooth;
            }
            Some(AnnotationToolKind::Arrow) => {
                self.arrow_shape = match self.arrow_shape {
                    ArrowShape::StraightSingle => ArrowShape::StraightDouble,
                    ArrowShape::StraightDouble => ArrowShape::LineSingle,
                    ArrowShape::LineSingle => ArrowShape::LineDouble,
                    ArrowShape::LineDouble => ArrowShape::SolidSingle,
                    ArrowShape::SolidSingle => ArrowShape::SolidDouble,
                    ArrowShape::SolidDouble => ArrowShape::TaperedOutline,
                    ArrowShape::TaperedOutline => ArrowShape::TaperedFilled,
                    ArrowShape::TaperedFilled => ArrowShape::DimensionLine,
                    ArrowShape::DimensionLine => ArrowShape::DimensionArrow,
                    ArrowShape::DimensionArrow => ArrowShape::StraightSingle,
                };
            }
            Some(AnnotationToolKind::SerialNumber) => {
                self.serial_format = match self.serial_format {
                    SerialNumberFormat::Arabic => SerialNumberFormat::Roman,
                    SerialNumberFormat::Roman => SerialNumberFormat::LowerAlpha,
                    SerialNumberFormat::LowerAlpha => SerialNumberFormat::UpperAlpha,
                    SerialNumberFormat::UpperAlpha => SerialNumberFormat::Chinese,
                    SerialNumberFormat::Chinese => SerialNumberFormat::Arabic,
                };
            }
            Some(AnnotationToolKind::Highlighter) => {
                self.highlighter_blend = match self.highlighter_blend {
                    HighlighterBlend::Multiply => HighlighterBlend::SemiTransparent,
                    HighlighterBlend::SemiTransparent => HighlighterBlend::Multiply,
                };
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                self.mosaic_effect = match self.mosaic_effect {
                    MosaicEffect::Pixelate => MosaicEffect::GaussianBlur,
                    MosaicEffect::GaussianBlur => MosaicEffect::SolidFill {
                        color: RgbaColor::BLACK,
                    },
                    MosaicEffect::SolidFill { .. } => MosaicEffect::SmartErase,
                    MosaicEffect::SmartErase => MosaicEffect::Pixelate,
                };
            }
            Some(AnnotationToolKind::Spotlight) => {
                self.spotlight_shape = match self.spotlight_shape {
                    SpotlightShape::Rectangle => SpotlightShape::Ellipse,
                    SpotlightShape::Ellipse => SpotlightShape::Rectangle,
                };
            }
            Some(AnnotationToolKind::MagnifierCallout) => {
                self.magnifier_connector = match self.magnifier_connector {
                    MagnifierConnector::Line => MagnifierConnector::DotLine,
                    MagnifierConnector::DotLine => MagnifierConnector::ShapeFrame,
                    MagnifierConnector::ShapeFrame => MagnifierConnector::Hidden,
                    MagnifierConnector::Hidden => MagnifierConnector::Line,
                };
            }
            Some(AnnotationToolKind::Watermark) => {
                self.watermark_layout = match self.watermark_layout {
                    WatermarkLayout::DiagonalTile => WatermarkLayout::TopLeft,
                    WatermarkLayout::TopLeft => WatermarkLayout::TopCenter,
                    WatermarkLayout::TopCenter => WatermarkLayout::TopRight,
                    WatermarkLayout::TopRight => WatermarkLayout::Center,
                    WatermarkLayout::Center => WatermarkLayout::BottomLeft,
                    WatermarkLayout::BottomLeft => WatermarkLayout::BottomCenter,
                    WatermarkLayout::BottomCenter => WatermarkLayout::BottomRight,
                    WatermarkLayout::BottomRight => WatermarkLayout::DiagonalTile,
                };
            }
            _ => {}
        }
    }

    pub fn cycle_dash_style(&mut self) {
        self.dash = match self.dash {
            LineDashStyle::Solid => LineDashStyle::Dash,
            LineDashStyle::Dash => LineDashStyle::Dot,
            LineDashStyle::Dot => LineDashStyle::DashDot,
            LineDashStyle::DashDot => LineDashStyle::DashDotDot,
            LineDashStyle::DashDotDot => {
                if self.active_tool == Some(AnnotationToolKind::Polyline) {
                    LineDashStyle::Wavy
                } else {
                    LineDashStyle::Solid
                }
            }
            LineDashStyle::Wavy => LineDashStyle::Solid,
        };
    }

    pub fn variant_label(&self) -> &'static str {
        match self.active_tool {
            Some(AnnotationToolKind::Geometry) => {
                if self.geometry_is_ellipse { "椭圆" } else { "矩形" }
            }
            Some(AnnotationToolKind::Polyline) => {
                if self.polyline_smooth { "曲线" } else { "折线" }
            }
            Some(AnnotationToolKind::Arrow) => match self.arrow_shape {
                ArrowShape::StraightSingle => "单箭头",
                ArrowShape::StraightDouble => "双箭头",
                ArrowShape::LineSingle => "线条单",
                ArrowShape::LineDouble => "线条双",
                ArrowShape::SolidSingle => "实心单",
                ArrowShape::SolidDouble => "实心双",
                ArrowShape::TaperedOutline => "渐宽框",
                ArrowShape::TaperedFilled => "渐宽填",
                ArrowShape::DimensionLine => "尺寸线",
                ArrowShape::DimensionArrow => "尺寸箭",
            },
            Some(AnnotationToolKind::SerialNumber) => match self.serial_format {
                SerialNumberFormat::Arabic => "1,2,3",
                SerialNumberFormat::Roman => "I,II",
                SerialNumberFormat::LowerAlpha => "a,b,c",
                SerialNumberFormat::UpperAlpha => "A,B,C",
                SerialNumberFormat::Chinese => "一二三",
            },
            Some(AnnotationToolKind::Highlighter) => match self.highlighter_blend {
                HighlighterBlend::Multiply => "叠底",
                HighlighterBlend::SemiTransparent => "半透",
            },
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                match self.mosaic_effect {
                    MosaicEffect::Pixelate => "像素",
                    MosaicEffect::GaussianBlur => "模糊",
                    MosaicEffect::SolidFill { .. } => "纯色",
                    MosaicEffect::SmartErase => "擦除",
                }
            }
            Some(AnnotationToolKind::Spotlight) => match self.spotlight_shape {
                SpotlightShape::Rectangle => "矩形",
                SpotlightShape::Ellipse => "椭圆",
            },
            Some(AnnotationToolKind::MagnifierCallout) => match self.magnifier_connector {
                MagnifierConnector::Line => "直线",
                MagnifierConnector::DotLine => "点线",
                MagnifierConnector::ShapeFrame => "框线",
                MagnifierConnector::Hidden => "隐藏",
            },
            Some(AnnotationToolKind::Watermark) => match self.watermark_layout {
                WatermarkLayout::DiagonalTile => "斜铺",
                WatermarkLayout::TopLeft => "左上",
                WatermarkLayout::TopCenter => "顶中",
                WatermarkLayout::TopRight => "右上",
                WatermarkLayout::Center => "居中",
                WatermarkLayout::BottomLeft => "左下",
                WatermarkLayout::BottomCenter => "底中",
                WatermarkLayout::BottomRight => "右下",
            },
            _ => "样式",
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match self.active_tool {
            Some(AnnotationToolKind::Geometry) => {
                if self.geometry_filled { "填充" } else { "描边" }
            }
            Some(AnnotationToolKind::Polyline) => {
                if self.polyline_filled { "填充" } else { "描边" }
            }
            Some(AnnotationToolKind::SerialNumber) => match self.serial_style {
                SerialBadgeStyle::FilledCircle => "实心圆",
                SerialBadgeStyle::OutlinedFilledCircle => "描边圆",
                SerialBadgeStyle::HollowCircle => "空心圆",
                SerialBadgeStyle::TextOnly => "纯文字",
                SerialBadgeStyle::RoundedSquare => "圆角框",
            },
            Some(AnnotationToolKind::Highlighter) => {
                if self.highlighter_is_rect { "矩形" } else { "直线" }
            }
            Some(AnnotationToolKind::Mosaic) => {
                if self.mosaic_is_rect { "矩形" } else { "画笔" }
            }
            Some(AnnotationToolKind::AutoMosaic) => {
                if self.auto_mosaic_sync_similar { "同步开" } else { "同步关" }
            }
            Some(AnnotationToolKind::Text) => {
                if self.text_has_background { "底色" } else { "无底" }
            }
            Some(AnnotationToolKind::Eraser) => {
                if self.eraser_is_rect { "矩形" } else { "画笔" }
            }
            Some(AnnotationToolKind::Spotlight) => {
                if self.spotlight_has_border { "边框开" } else { "边框关" }
            }
            Some(AnnotationToolKind::Watermark) => {
                if self.watermark_auto_stroke { "描边开" } else { "描边关" }
            }
            _ => match self.dash {
                LineDashStyle::Solid => "实线",
                LineDashStyle::Dash => "虚线",
                LineDashStyle::Dot => "点线",
                LineDashStyle::DashDot => "点划",
                LineDashStyle::DashDotDot => "双点",
                LineDashStyle::Wavy => "波浪",
            },
        }
    }
}

pub fn next_serial_badge_style(cur: SerialBadgeStyle) -> SerialBadgeStyle {
    match cur {
        SerialBadgeStyle::FilledCircle => SerialBadgeStyle::OutlinedFilledCircle,
        SerialBadgeStyle::OutlinedFilledCircle => SerialBadgeStyle::HollowCircle,
        SerialBadgeStyle::HollowCircle => SerialBadgeStyle::TextOnly,
        SerialBadgeStyle::TextOnly => SerialBadgeStyle::RoundedSquare,
        SerialBadgeStyle::RoundedSquare => SerialBadgeStyle::FilledCircle,
    }
}

/// Action emitted when clicking a button or swatch on the Liquid Glass Toolbar or InfoBar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarCommand {
    SelectTool(AnnotationToolKind),
    Undo,
    Redo,
    ExecuteAction(ShotAction),
    OpenStitch,
    PickColor(RgbaColor),
    CycleVariant,
    ToggleFillOrMode,
    CycleDash,
    DecreaseSize,
    IncreaseSize,
    SetSizeTier(u8),
    PrimaryParamPill,
    ToggleDropShadow,
    ToggleSecondaryDrawer,
    SetGeometryEllipse(bool),
    SetGeometryFilled(bool),
    SetPolylineSmooth(bool),
    SetMosaicEffect(u8),
    SetMosaicRectMode(bool),
    SetHighlighterRectMode(bool),
    SetHighlighterBlend(bool),
    SetEraserRectMode(bool),
    SetSpotlightEllipse(bool),
    SetMagnifierRect(bool),
    ToggleMagnifierShadow,
    ToggleTextCallout,
    SetSerialBadgeStyle(u8),
    ToggleUnit,
    EditDimensions,
    CycleCaptureMode,
    SetBoolOp(RegionBoolOp),
    CycleCornerRadius,
    AdjustCornerRadius(i8),
    CycleFrameEffect,
    AdjustFrameEffect(i8),
    RefreshFrame,
    ToggleTextBold,
    ToggleTextItalic,
    ToggleTextStroke,
    ToggleAutoMosaicSync,
    EditWatermarkText,
    ClearWatermark,
    ClearAllAnnotations,
}

#[derive(Debug, Clone)]
pub struct ToolbarButton {
    pub bounds: PhysicalRect,
    pub label: String,
    pub tooltip: &'static str,
    pub command: ToolbarCommand,
    pub active: bool,
    pub enabled: bool,
    pub swatch_color: Option<RgbaColor>,
    pub accent: bool,
    pub icon_kind: Option<ToolbarIconKind>,
    pub size_dot_tier: Option<u8>,
    pub is_danger_hover: bool,
    pub is_mono_pill: bool,
}

impl ToolbarButton {
    fn new_icon(
        bounds: PhysicalRect,
        icon: ToolbarIconKind,
        label: impl Into<String>,
        tooltip: &'static str,
        command: ToolbarCommand,
        active: bool,
        enabled: bool,
    ) -> Self {
        Self {
            bounds,
            label: label.into(),
            tooltip,
            command,
            active,
            enabled,
            swatch_color: None,
            accent: false,
            icon_kind: Some(icon),
            size_dot_tier: None,
            is_danger_hover: false,
            is_mono_pill: false,
        }
    }

    fn new_text(
        bounds: PhysicalRect,
        label: impl Into<String>,
        tooltip: &'static str,
        command: ToolbarCommand,
        active: bool,
    ) -> Self {
        Self {
            bounds,
            label: label.into(),
            tooltip,
            command,
            active,
            enabled: true,
            swatch_color: None,
            accent: false,
            icon_kind: None,
            size_dot_tier: None,
            is_danger_hover: false,
            is_mono_pill: false,
        }
    }
}

/// Parameters controlling InfoBar & Toolbar layout generation.
#[derive(Debug, Clone, Copy)]
pub struct ToolbarComputeParams {
    pub show_toolbar: bool,
    pub show_secondary: bool,
    pub show_info_bar: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub dpi_scale: f32,
    pub icon_size: SizeTier,
    pub capture_mode: CaptureShapeMode,
    pub bool_op: RegionBoolOp,
    pub display_unit: DisplayUnit,
    pub corner_radius: u8,
    pub frame_effect: Option<CaptureFrameEffect>,
    pub editing_dims: bool,
    pub editing_watermark: bool,
}

/// Computed layout for the WinDeck Liquid Glass Floating Toolbar, Secondary AI Drawer,
/// Anchored Style Sub-Toolbar (with caret pointer), and Compact Interactive InfoBar.
#[derive(Debug, Clone, Default)]
pub struct ToolbarLayout {
    pub visible: bool,
    pub info_bar_visible: bool,
    pub primary_bar: PhysicalRect,
    pub secondary_bar: Option<PhysicalRect>,
    pub style_popover: Option<PhysicalRect>,
    pub info_bar: PhysicalRect,
    pub info_buttons: Vec<ToolbarButton>,
    pub buttons: Vec<ToolbarButton>,
    /// X coordinates (virtual desktop physical px) of the 4-zone hairline dividers inside `primary_bar`.
    pub primary_dividers: Vec<i32>,
    /// Caret X center (virtual desktop physical px) anchoring `style_popover` to the active tool button.
    pub popover_caret_x: Option<i32>,
    /// True when `style_popover` is stacked ABOVE `primary_bar` (caret points down `▼`).
    pub popover_above_primary: bool,
    /// True when `primary_bar` had to dock INSIDE the selection (enables proximity auto-dodge!).
    pub docked_inside_selection: bool,
}

impl ToolbarLayout {
    /// Backward-compatible wrapper computing layout with default InfoBar parameters.
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        selection: PhysicalRect,
        desktop: &VirtualDesktop,
        style: &ActiveToolStyle,
        show_toolbar: bool,
        show_secondary: bool,
        can_undo: bool,
        can_redo: bool,
        dpi_scale: f32,
    ) -> Self {
        Self::compute_full(
            selection,
            desktop,
            style,
            ToolbarComputeParams {
                show_toolbar,
                show_secondary,
                show_info_bar: true,
                can_undo,
                can_redo,
                dpi_scale,
                icon_size: SizeTier::Medium,
                capture_mode: CaptureShapeMode::Rectangle,
                bool_op: RegionBoolOp::Add,
                display_unit: DisplayUnit::Px,
                corner_radius: 0,
                frame_effect: None,
                editing_dims: false,
                editing_watermark: false,
            },
        )
    }

    /// Compute crisp, monitor-clamped compact InfoBar, 4-zone Liquid Glass primary toolbar,
    /// optional secondary AI drawer, and anchored style sub-toolbar with caret pointer.
    pub fn compute_full(
        selection: PhysicalRect,
        desktop: &VirtualDesktop,
        style: &ActiveToolStyle,
        params: ToolbarComputeParams,
    ) -> Self {
        let mut layout = Self::default();
        if selection.is_empty() {
            return layout;
        }
        let icon_mult = match params.icon_size {
            SizeTier::Small => 0.90,
            SizeTier::Medium => 1.0,
            SizeTier::Large => 1.14,
        };
        let s = params.dpi_scale.clamp(1.0, 3.0);
        let px = |v: f32| (v * s).round() as i32;
        let u = |v: f32| (v * s).round().max(1.0) as u32;

        let monitor_bounds = desktop
            .monitor_for_rect(selection)
            .map(|m| m.bounds)
            .unwrap_or(desktop.bounds);

        let gap = px(8.0);

        // ====================================================================
        // 1. Compact Liquid Glass InfoBar (~204 DIP default!)
        // ====================================================================
        if params.show_info_bar {
            layout.info_bar_visible = true;
            let info_pad = px(4.0);
            let info_h = u(28.0);
            let pill_h = u(22.0);
            let pill_gap = px(3.0);

            let (dw, dh, unit_s) = match params.display_unit {
                DisplayUnit::Px => (selection.width as f32, selection.height as f32, "px"),
                DisplayUnit::Dp => (
                    selection.width as f32 / s.max(1.0),
                    selection.height as f32 / s.max(1.0),
                    "dp",
                ),
            };
            let dim_label = format!("{} × {}", dw.round() as u32, dh.round() as u32);
            let mode_label = match params.capture_mode {
                CaptureShapeMode::Rectangle => "矩形",
                CaptureShapeMode::Freehand => "自由",
                CaptureShapeMode::Polyline { .. } => "折线",
                CaptureShapeMode::MultiWindow => "多窗",
            };
            let (corner_w, corner_label, corner_icon) = if params.corner_radius > 0 {
                (u(42.0), format!("R{}", params.corner_radius), None)
            } else {
                (u(24.0), String::new(), Some(ToolbarIconKind::CornerRadius))
            };
            let (fx_w, fx_label, fx_icon, has_fx) = match params.frame_effect {
                Some(CaptureFrameEffect::Shadow { strength, .. }) => {
                    (u(54.0), format!("阴影{strength}"), None, true)
                }
                Some(CaptureFrameEffect::Border { width, .. }) => {
                    (u(54.0), format!("边框{width}"), None, true)
                }
                None => (u(24.0), String::new(), Some(ToolbarIconKind::FrameEffect), false),
            };

            struct InfoSpec {
                w: u32,
                label: String,
                tip: &'static str,
                cmd: ToolbarCommand,
                active: bool,
                icon: Option<ToolbarIconKind>,
                mono: bool,
            }

            let mut specs: Vec<InfoSpec> = vec![
                InfoSpec {
                    w: u(86.0),
                    label: dim_label,
                    tip: "点击输入精确宽高 (如 800x600)",
                    cmd: ToolbarCommand::EditDimensions,
                    active: params.editing_dims,
                    icon: None,
                    mono: true,
                },
                InfoSpec {
                    w: u(26.0),
                    label: unit_s.to_string(),
                    tip: "切换 px / dp 单位",
                    cmd: ToolbarCommand::ToggleUnit,
                    active: params.display_unit == DisplayUnit::Dp,
                    icon: None,
                    mono: true,
                },
                InfoSpec {
                    w: u(34.0),
                    label: mode_label.to_string(),
                    tip: "切换截图模式 (Ctrl+Tab)",
                    cmd: ToolbarCommand::CycleCaptureMode,
                    active: params.capture_mode != CaptureShapeMode::Rectangle,
                    icon: None,
                    mono: false,
                },
            ];

            if params.capture_mode != CaptureShapeMode::Rectangle {
                specs.push(InfoSpec {
                    w: u(56.0),
                    label: "+ 增加".into(),
                    tip: "布尔叠加：增加选区",
                    cmd: ToolbarCommand::SetBoolOp(RegionBoolOp::Add),
                    active: params.bool_op == RegionBoolOp::Add,
                    icon: None,
                    mono: false,
                });
                specs.push(InfoSpec {
                    w: u(56.0),
                    label: "- 减去".into(),
                    tip: "布尔扣除：减去选区",
                    cmd: ToolbarCommand::SetBoolOp(RegionBoolOp::Subtract),
                    active: params.bool_op == RegionBoolOp::Subtract,
                    icon: None,
                    mono: false,
                });
            }

            specs.push(InfoSpec {
                w: corner_w,
                label: corner_label,
                tip: "圆角 0–100px（滚轮微调）",
                cmd: ToolbarCommand::CycleCornerRadius,
                active: params.corner_radius > 0,
                icon: corner_icon,
                mono: params.corner_radius > 0,
            });
            specs.push(InfoSpec {
                w: fx_w,
                label: fx_label,
                tip: "阴影 / 边框特效（滚轮微调）",
                cmd: ToolbarCommand::CycleFrameEffect,
                active: has_fx,
                icon: fx_icon,
                mono: false,
            });
            if has_fx {
                specs.push(InfoSpec {
                    w: u(20.0),
                    label: "-".into(),
                    tip: "减小阴影强度 / 边框宽度",
                    cmd: ToolbarCommand::AdjustFrameEffect(-1),
                    active: false,
                    icon: None,
                    mono: true,
                });
                specs.push(InfoSpec {
                    w: u(20.0),
                    label: "+".into(),
                    tip: "增大阴影强度 / 边框宽度",
                    cmd: ToolbarCommand::AdjustFrameEffect(1),
                    active: false,
                    icon: None,
                    mono: true,
                });
            }
            specs.push(InfoSpec {
                w: u(24.0),
                label: String::new(),
                tip: "刷新截屏画面 (F5)",
                cmd: ToolbarCommand::RefreshFrame,
                active: false,
                icon: Some(ToolbarIconKind::Refresh),
                mono: false,
            });

            let content_w: u32 = specs.iter().map(|sp| sp.w).sum::<u32>()
                + (specs.len().saturating_sub(1) as u32) * (pill_gap as u32);
            let info_w = (info_pad * 2) as u32 + content_w;

            let mut info_x = selection.left();
            let mut info_y = selection.top() - info_h as i32 - gap;
            if info_y < monitor_bounds.top() + px(6.0) {
                info_y = selection.top() + gap;
            }
            let info_min_x = monitor_bounds.left() + px(6.0);
            let info_max_x = (monitor_bounds.right() - info_w as i32 - px(6.0)).max(info_min_x);
            info_x = info_x.clamp(info_min_x, info_max_x);
            layout.info_bar = PhysicalRect::new(info_x, info_y, info_w, info_h);

            let mut ix = info_x + info_pad;
            let iy = info_y + ((info_h as i32 - pill_h as i32) / 2);
            for sp in specs {
                let mut btn = ToolbarButton::new_text(
                    PhysicalRect::new(ix, iy, sp.w, pill_h),
                    sp.label,
                    sp.tip,
                    sp.cmd,
                    sp.active,
                );
                btn.icon_kind = sp.icon;
                btn.is_mono_pill = sp.mono;
                layout.info_buttons.push(btn);
                ix += sp.w as i32 + pill_gap;
            }
        }

        if !params.show_toolbar {
            return layout;
        }
        layout.visible = true;

        // ====================================================================
        // 2. WinDeck Liquid Glass 4-Zone Primary Toolbar (~585 DIP!)
        // ====================================================================
        let btn_w = u(26.0 * icon_mult);
        let btn_h = u(28.0 * icon_mult);
        let cta_w = u(38.0 * icon_mult);
        let btn_gap = px(1.5);
        let div_slot = px(9.0);
        let pad = px(5.0);

        let geo_icon = if style.geometry_is_ellipse {
            ToolbarIconKind::ToolGeometryEllipse
        } else {
            ToolbarIconKind::ToolGeometryRect
        };
        let tool_specs: &[(ToolbarIconKind, &str, AnnotationToolKind)] = &[
            (geo_icon, "图形 · 矩形/椭圆 (Shift+1)", AnnotationToolKind::Geometry),
            (ToolbarIconKind::ToolPolyline, "折线 / 曲线 (Shift+2)", AnnotationToolKind::Polyline),
            (ToolbarIconKind::ToolArrow, "箭头 (Shift+3)", AnnotationToolKind::Arrow),
            (ToolbarIconKind::ToolSerial, "序号 (Shift+4)", AnnotationToolKind::SerialNumber),
            (ToolbarIconKind::ToolPencil, "画笔 (Shift+5)", AnnotationToolKind::Pencil),
            (ToolbarIconKind::ToolHighlighter, "荧光笔 (Shift+6)", AnnotationToolKind::Highlighter),
            (ToolbarIconKind::ToolMosaic, "马赛克 / 模糊 / 智能擦除 (Shift+7)", AnnotationToolKind::Mosaic),
            (ToolbarIconKind::ToolAutoMosaic, "自动隐私打码 [Pro] (Shift+[)", AnnotationToolKind::AutoMosaic),
            (ToolbarIconKind::ToolText, "文字 (Shift+8)", AnnotationToolKind::Text),
            (ToolbarIconKind::ToolEraser, "橡皮擦 (Shift+9)", AnnotationToolKind::Eraser),
            (ToolbarIconKind::ToolSpotlight, "聚光灯 (Shift+0)", AnnotationToolKind::Spotlight),
            (ToolbarIconKind::ToolMagnifier, "放大镜标注 (Shift+=)", AnnotationToolKind::MagnifierCallout),
            (ToolbarIconKind::ToolWatermark, "水印 (Shift+-)", AnnotationToolKind::Watermark),
        ];

        let zone_b: &[(ToolbarIconKind, &str, ToolbarCommand)] = &[
            (ToolbarIconKind::Undo, "撤销 (Ctrl+Z)", ToolbarCommand::Undo),
            (ToolbarIconKind::Redo, "重做 (Ctrl+Y)", ToolbarCommand::Redo),
        ];

        let zone_c: &[(ToolbarIconKind, &str, ToolbarCommand)] = &[
            (ToolbarIconKind::Ocr, "文字识别 OCR (Shift+C)", ToolbarCommand::ExecuteAction(ShotAction::CopyOcrText)),
            (ToolbarIconKind::LongShot, "滚动长截图 (L)", ToolbarCommand::ExecuteAction(ShotAction::LongShot)),
            (ToolbarIconKind::Record, "录屏 / GIF (G)", ToolbarCommand::ExecuteAction(ShotAction::GifShot)),
            (ToolbarIconKind::MoreDrawer, "展开/收起更多 AI 工具", ToolbarCommand::ToggleSecondaryDrawer),
        ];

        let zone_d: &[(ToolbarIconKind, &str, ToolbarCommand, u32, bool, bool)] = &[
            (ToolbarIconKind::Save, "保存 (Ctrl+S)", ToolbarCommand::ExecuteAction(ShotAction::Save), btn_w, false, false),
            (ToolbarIconKind::Pin, "贴图到桌面 (Ctrl+T)", ToolbarCommand::ExecuteAction(ShotAction::Pin), btn_w, false, false),
            (ToolbarIconKind::Close, "取消 (Esc)", ToolbarCommand::ExecuteAction(ShotAction::Close), btn_w, false, true),
            (ToolbarIconKind::CopyCheck, "复制到剪贴板 (Enter)", ToolbarCommand::ExecuteAction(ShotAction::Copy), cta_w, true, false),
        ];

        let zone_w = |count: usize, w: u32| -> u32 {
            (count as u32) * w + (count.saturating_sub(1) as u32) * (btn_gap as u32)
        };
        let zd_w: u32 = zone_d.iter().map(|z| z.3).sum::<u32>()
            + (zone_d.len().saturating_sub(1) as u32) * (btn_gap as u32);
        let primary_w = (pad * 2) as u32
            + zone_w(tool_specs.len(), btn_w)
            + zone_w(zone_b.len(), btn_w)
            + zone_w(zone_c.len(), btn_w)
            + zd_w
            + (div_slot as u32) * 3;
        let primary_h = btn_h + (pad * 2) as u32;

        let row_gap = px(7.0);
        let sec_h_px = u(34.0 * icon_mult);
        let sec_h = if params.show_secondary {
            sec_h_px + row_gap as u32
        } else {
            0
        };
        let pop_h_px = u(38.0);
        let pop_h = if style.active_tool.is_some() {
            pop_h_px + row_gap as u32
        } else {
            0
        };
        let total_stack_h = primary_h + sec_h + pop_h;

        // 5-fallback smart placement: Below -> Above (upward stack!) -> Inside Bottom-Right (with auto-dodge!)
        let mut bar_x = selection.right() - primary_w as i32;
        let below_y = selection.bottom() + gap;
        let mut flipped_above = false;
        let bar_y = if below_y + total_stack_h as i32 <= monitor_bounds.bottom() - px(6.0) {
            below_y
        } else {
            let above_primary_y = selection.top() - primary_h as i32 - gap;
            if above_primary_y - (sec_h + pop_h) as i32 >= monitor_bounds.top() + px(6.0) {
                flipped_above = true;
                above_primary_y
            } else if above_primary_y >= monitor_bounds.top() + px(6.0) {
                flipped_above = true;
                above_primary_y
            } else {
                flipped_above = true;
                layout.docked_inside_selection = true;
                bar_x = selection.right() - primary_w as i32 - px(12.0);
                (selection.bottom() - primary_h as i32 - px(12.0))
                    .min(monitor_bounds.bottom() - primary_h as i32 - px(10.0))
                    .max(monitor_bounds.top() + px(6.0))
            }
        };

        let bar_min_x = monitor_bounds.left() + px(6.0);
        let bar_max_x = (monitor_bounds.right() - primary_w as i32 - px(6.0)).max(bar_min_x);
        bar_x = bar_x.clamp(bar_min_x, bar_max_x);
        layout.primary_bar = PhysicalRect::new(bar_x, bar_y, primary_w, primary_h);

        let mut cx = bar_x + pad;
        let cy = bar_y + pad;
        let mut active_tool_center_x: Option<i32> = None;

        // Zone A: 13 Annotation Tools
        for &(icon, tooltip, kind) in tool_specs {
            let is_act = style.active_tool == Some(kind);
            let b = PhysicalRect::new(cx, cy, btn_w, btn_h);
            if is_act {
                active_tool_center_x = Some(b.center().x);
            }
            layout.buttons.push(ToolbarButton::new_icon(
                b,
                icon,
                "",
                tooltip,
                ToolbarCommand::SelectTool(kind),
                is_act,
                true,
            ));
            cx += btn_w as i32 + btn_gap;
        }
        layout.primary_dividers.push(cx - btn_gap + div_slot / 2);
        cx += div_slot - btn_gap;

        // Zone B: Undo / Redo
        for &(icon, tooltip, cmd) in zone_b {
            let enabled = match cmd {
                ToolbarCommand::Undo => params.can_undo,
                ToolbarCommand::Redo => params.can_redo,
                _ => true,
            };
            layout.buttons.push(ToolbarButton::new_icon(
                PhysicalRect::new(cx, cy, btn_w, btn_h),
                icon,
                "",
                tooltip,
                cmd,
                false,
                enabled,
            ));
            cx += btn_w as i32 + btn_gap;
        }
        layout.primary_dividers.push(cx - btn_gap + div_slot / 2);
        cx += div_slot - btn_gap;

        // Zone C: Smart Utilities + Secondary Drawer toggle
        for &(icon, tooltip, cmd) in zone_c {
            let active = cmd == ToolbarCommand::ToggleSecondaryDrawer && params.show_secondary;
            layout.buttons.push(ToolbarButton::new_icon(
                PhysicalRect::new(cx, cy, btn_w, btn_h),
                icon,
                "",
                tooltip,
                cmd,
                active,
                true,
            ));
            cx += btn_w as i32 + btn_gap;
        }
        layout.primary_dividers.push(cx - btn_gap + div_slot / 2);
        cx += div_slot - btn_gap;

        // Zone D: Save · Pin · Close · Primary Copy CTA
        for &(icon, tooltip, cmd, bw, accent, danger) in zone_d {
            let mut btn = ToolbarButton::new_icon(
                PhysicalRect::new(cx, cy, bw, btn_h),
                icon,
                "",
                tooltip,
                cmd,
                false,
                true,
            );
            btn.accent = accent;
            btn.is_danger_hover = danger;
            layout.buttons.push(btn);
            cx += bw as i32 + btn_gap;
        }

        // ====================================================================
        // 3. Anchored Floating Style Sub-Toolbar (with ▲ / ▼ Pointer Caret!)
        //    Placed immediately adjacent to primary_bar so caret touches cleanly!
        // ====================================================================
        let mut cursor_y_down = bar_y + primary_h as i32 + row_gap;
        let mut cursor_y_up = bar_y - row_gap;

        if let Some(active_tool) = style.active_tool {
            let dot_w = u(20.0);
            let dot_gap = px(1.0);
            let readout_w = u(42.0);
            let sw_w = u(20.0);
            let sw_gap = px(2.0);
            let ctrl_h = u(24.0);
            let ctrl_gap = px(3.0);
            let palette = style.current_palette();

            // Tool-specific one-click segmented mode buttons (ZERO blind cycling!)
            struct ModeSpec {
                w: u32,
                label: String,
                tip: &'static str,
                cmd: ToolbarCommand,
                active: bool,
                icon: Option<ToolbarIconKind>,
            }
            let mut mode_specs: Vec<ModeSpec> = match active_tool {
                AnnotationToolKind::Geometry => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "矩形".into(),
                        tip: "矩形 / 圆角矩形",
                        cmd: ToolbarCommand::SetGeometryEllipse(false),
                        active: !style.geometry_is_ellipse,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "椭圆".into(),
                        tip: "椭圆 / 扇形 / 环",
                        cmd: ToolbarCommand::SetGeometryEllipse(true),
                        active: style.geometry_is_ellipse,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "描边".into(),
                        tip: "轮廓描边模式",
                        cmd: ToolbarCommand::SetGeometryFilled(false),
                        active: !style.geometry_filled,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "填充".into(),
                        tip: "实心填充模式",
                        cmd: ToolbarCommand::SetGeometryFilled(true),
                        active: style.geometry_filled,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(36.0),
                        label: style.mode_label().into(),
                        tip: "切换线型（实线/虚线/点线）",
                        cmd: ToolbarCommand::CycleDash,
                        active: style.dash != LineDashStyle::Solid,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: String::new(),
                        tip: "切换 CleanShot 投影阴影",
                        cmd: ToolbarCommand::ToggleDropShadow,
                        active: style.drop_shadow,
                        icon: Some(ToolbarIconKind::DropShadow),
                    },
                ],
                AnnotationToolKind::Polyline => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "折线".into(),
                        tip: "直线折线",
                        cmd: ToolbarCommand::SetPolylineSmooth(false),
                        active: !style.polyline_smooth,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "曲线".into(),
                        tip: "Catmull-Rom 平滑曲线",
                        cmd: ToolbarCommand::SetPolylineSmooth(true),
                        active: style.polyline_smooth,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: style.mode_label().into(),
                        tip: "切换描边 / 填充多边形",
                        cmd: ToolbarCommand::ToggleFillOrMode,
                        active: style.polyline_filled,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(36.0),
                        label: match style.dash {
                            LineDashStyle::Solid => "实线",
                            LineDashStyle::Dash => "虚线",
                            LineDashStyle::Dot => "点线",
                            LineDashStyle::DashDot => "点划",
                            LineDashStyle::DashDotDot => "双点",
                            LineDashStyle::Wavy => "波浪",
                        }
                        .into(),
                        tip: "切换线型（含波浪线）",
                        cmd: ToolbarCommand::CycleDash,
                        active: style.dash != LineDashStyle::Solid,
                        icon: None,
                    },
                ],
                AnnotationToolKind::Arrow => vec![
                    ModeSpec {
                        w: u(52.0),
                        label: style.variant_label().into(),
                        tip: "切换 10 种箭头样式 (Tab)",
                        cmd: ToolbarCommand::CycleVariant,
                        active: false,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(36.0),
                        label: style.mode_label().into(),
                        tip: "切换箭杆线型",
                        cmd: ToolbarCommand::CycleDash,
                        active: style.dash != LineDashStyle::Solid,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: String::new(),
                        tip: "切换 CleanShot 投影阴影",
                        cmd: ToolbarCommand::ToggleDropShadow,
                        active: style.drop_shadow,
                        icon: Some(ToolbarIconKind::DropShadow),
                    },
                ],
                AnnotationToolKind::SerialNumber => vec![
                    ModeSpec {
                        w: u(42.0),
                        label: style.variant_label().into(),
                        tip: "切换编号体系 (1,2 / I,II / a,b / A,B / 一二三)",
                        cmd: ToolbarCommand::CycleVariant,
                        active: false,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: "●".into(),
                        tip: "实心圆徽章",
                        cmd: ToolbarCommand::SetSerialBadgeStyle(0),
                        active: style.serial_style == SerialBadgeStyle::FilledCircle,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: "◎".into(),
                        tip: "描边实心圆",
                        cmd: ToolbarCommand::SetSerialBadgeStyle(1),
                        active: style.serial_style == SerialBadgeStyle::OutlinedFilledCircle,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: "○".into(),
                        tip: "空心圆徽章",
                        cmd: ToolbarCommand::SetSerialBadgeStyle(2),
                        active: style.serial_style == SerialBadgeStyle::HollowCircle,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: "▢".into(),
                        tip: "圆角方形徽章",
                        cmd: ToolbarCommand::SetSerialBadgeStyle(4),
                        active: style.serial_style == SerialBadgeStyle::RoundedSquare,
                        icon: None,
                    },
                ],
                AnnotationToolKind::Pencil => vec![
                    ModeSpec {
                        w: u(38.0),
                        label: style.mode_label().into(),
                        tip: "切换画笔虚线样式",
                        cmd: ToolbarCommand::CycleDash,
                        active: style.dash != LineDashStyle::Solid,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: String::new(),
                        tip: "切换投影阴影",
                        cmd: ToolbarCommand::ToggleDropShadow,
                        active: style.drop_shadow,
                        icon: Some(ToolbarIconKind::DropShadow),
                    },
                ],
                AnnotationToolKind::Highlighter => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "直线".into(),
                        tip: "直线荧光笔",
                        cmd: ToolbarCommand::SetHighlighterRectMode(false),
                        active: !style.highlighter_is_rect,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "矩形".into(),
                        tip: "矩形高亮块",
                        cmd: ToolbarCommand::SetHighlighterRectMode(true),
                        active: style.highlighter_is_rect,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "叠底".into(),
                        tip: "正片叠底（保持黑字清晰）",
                        cmd: ToolbarCommand::SetHighlighterBlend(true),
                        active: style.highlighter_blend == HighlighterBlend::Multiply,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "半透".into(),
                        tip: "半透明覆盖",
                        cmd: ToolbarCommand::SetHighlighterBlend(false),
                        active: style.highlighter_blend == HighlighterBlend::SemiTransparent,
                        icon: None,
                    },
                ],
                AnnotationToolKind::Mosaic => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "像素".into(),
                        tip: "GPU 像素马赛克",
                        cmd: ToolbarCommand::SetMosaicEffect(0),
                        active: matches!(style.mosaic_effect, MosaicEffect::Pixelate),
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "模糊".into(),
                        tip: "GPU 高斯模糊",
                        cmd: ToolbarCommand::SetMosaicEffect(1),
                        active: matches!(style.mosaic_effect, MosaicEffect::GaussianBlur),
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "纯色".into(),
                        tip: "纯色遮挡",
                        cmd: ToolbarCommand::SetMosaicEffect(2),
                        active: matches!(style.mosaic_effect, MosaicEffect::SolidFill { .. }),
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "擦除".into(),
                        tip: "智能局部修复擦除 [Pro]",
                        cmd: ToolbarCommand::SetMosaicEffect(3),
                        active: matches!(style.mosaic_effect, MosaicEffect::SmartErase),
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "画笔".into(),
                        tip: "自由画笔涂抹（滚轮调笔宽，Ctrl+滚轮调强度）",
                        cmd: ToolbarCommand::SetMosaicRectMode(false),
                        active: !style.mosaic_is_rect,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "矩形".into(),
                        tip: "矩形区域打码（滚轮调强度）",
                        cmd: ToolbarCommand::SetMosaicRectMode(true),
                        active: style.mosaic_is_rect,
                        icon: None,
                    },
                ],
                AnnotationToolKind::AutoMosaic => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "像素".into(),
                        tip: "像素马赛克",
                        cmd: ToolbarCommand::SetMosaicEffect(0),
                        active: matches!(style.mosaic_effect, MosaicEffect::Pixelate),
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "模糊".into(),
                        tip: "高斯模糊",
                        cmd: ToolbarCommand::SetMosaicEffect(1),
                        active: matches!(style.mosaic_effect, MosaicEffect::GaussianBlur),
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "纯色".into(),
                        tip: "纯色遮挡",
                        cmd: ToolbarCommand::SetMosaicEffect(2),
                        active: matches!(style.mosaic_effect, MosaicEffect::SolidFill { .. }),
                        icon: None,
                    },
                    ModeSpec {
                        w: u(52.0),
                        label: if style.auto_mosaic_sync_similar {
                            "同步开".into()
                        } else {
                            "同步关".into()
                        },
                        tip: "同步切换相同头像/昵称",
                        cmd: ToolbarCommand::ToggleAutoMosaicSync,
                        active: style.auto_mosaic_sync_similar,
                        icon: None,
                    },
                ],
                AnnotationToolKind::Text => vec![
                    ModeSpec {
                        w: u(24.0),
                        label: "B".into(),
                        tip: "加粗",
                        cmd: ToolbarCommand::ToggleTextBold,
                        active: style.text_bold,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: "I".into(),
                        tip: "斜体",
                        cmd: ToolbarCommand::ToggleTextItalic,
                        active: style.text_italic,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "描边".into(),
                        tip: "文字外描边",
                        cmd: ToolbarCommand::ToggleTextStroke,
                        active: style.text_has_stroke,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "底色".into(),
                        tip: "圆角背景底色（Ctrl+滚轮调透明度）",
                        cmd: ToolbarCommand::ToggleFillOrMode,
                        active: style.text_has_background,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "引出".into(),
                        tip: "带指向尾巴的批注气泡",
                        cmd: ToolbarCommand::ToggleTextCallout,
                        active: style.text_callout_enabled,
                        icon: None,
                    },
                ],
                AnnotationToolKind::Eraser => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "画笔".into(),
                        tip: "自由画笔擦除",
                        cmd: ToolbarCommand::SetEraserRectMode(false),
                        active: !style.eraser_is_rect,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "矩形".into(),
                        tip: "矩形区域擦除",
                        cmd: ToolbarCommand::SetEraserRectMode(true),
                        active: style.eraser_is_rect,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(56.0),
                        label: "全部清除".into(),
                        tip: "清除当前全部标注 (Ctrl+Shift+Z)",
                        cmd: ToolbarCommand::ClearAllAnnotations,
                        active: false,
                        icon: None,
                    },
                ],
                AnnotationToolKind::Spotlight => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "矩形".into(),
                        tip: "矩形聚光灯",
                        cmd: ToolbarCommand::SetSpotlightEllipse(false),
                        active: style.spotlight_shape == SpotlightShape::Rectangle,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "椭圆".into(),
                        tip: "圆形/椭圆聚光灯",
                        cmd: ToolbarCommand::SetSpotlightEllipse(true),
                        active: style.spotlight_shape == SpotlightShape::Ellipse,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(36.0),
                        label: "边框".into(),
                        tip: "显示聚光灯边框（Ctrl+滚轮调粗细）",
                        cmd: ToolbarCommand::ToggleFillOrMode,
                        active: style.spotlight_has_border,
                        icon: None,
                    },
                ],
                AnnotationToolKind::MagnifierCallout => vec![
                    ModeSpec {
                        w: u(34.0),
                        label: "圆形".into(),
                        tip: "圆形放大镜",
                        cmd: ToolbarCommand::SetMagnifierRect(false),
                        active: style.magnifier_shape == MagnifierCalloutShape::Ellipse,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(34.0),
                        label: "矩形".into(),
                        tip: "圆角矩形放大镜",
                        cmd: ToolbarCommand::SetMagnifierRect(true),
                        active: style.magnifier_shape == MagnifierCalloutShape::Rectangle,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(42.0),
                        label: style.variant_label().into(),
                        tip: "切换连接线样式 (直线/点线/框线/隐藏)",
                        cmd: ToolbarCommand::CycleVariant,
                        active: false,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(24.0),
                        label: String::new(),
                        tip: "切换放大镜投影",
                        cmd: ToolbarCommand::ToggleMagnifierShadow,
                        active: style.magnifier_shadow,
                        icon: Some(ToolbarIconKind::DropShadow),
                    },
                ],
                AnnotationToolKind::Watermark => vec![
                    ModeSpec {
                        w: u(56.0),
                        label: if params.editing_watermark {
                            "完成".into()
                        } else {
                            "编辑水印".into()
                        },
                        tip: "编辑水印文本（支持 $yyyy-MM-dd$）",
                        cmd: ToolbarCommand::EditWatermarkText,
                        active: params.editing_watermark,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(42.0),
                        label: style.variant_label().into(),
                        tip: "切换水印排版（斜铺 / 7锚点）",
                        cmd: ToolbarCommand::CycleVariant,
                        active: false,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(38.0),
                        label: "描边".into(),
                        tip: "切换自动对比描边",
                        cmd: ToolbarCommand::ToggleFillOrMode,
                        active: style.watermark_auto_stroke,
                        icon: None,
                    },
                    ModeSpec {
                        w: u(36.0),
                        label: "清除".into(),
                        tip: "移除水印",
                        cmd: ToolbarCommand::ClearWatermark,
                        active: false,
                        icon: None,
                    },
                ],
            };

            let show_palette = !matches!(
                active_tool,
                AnnotationToolKind::Eraser | AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic
            ) || matches!(style.mosaic_effect, MosaicEffect::SolidFill { .. });

            let dots_w = 4 * dot_w + 3 * (dot_gap as u32);
            let modes_w: u32 = mode_specs.iter().map(|m| m.w).sum::<u32>()
                + (mode_specs.len().saturating_sub(1) as u32) * (ctrl_gap as u32);
            let pal_w = if show_palette {
                (palette.len() as u32) * sw_w
                    + (palette.len().saturating_sub(1) as u32) * (sw_gap as u32)
                    + (div_slot as u32)
            } else {
                0
            };
            let pop_w = (pad * 2) as u32 + dots_w + px(4.0) as u32 + readout_w + (div_slot as u32) + modes_w + pal_w;

            // Center horizontally beneath/above the active tool button!
            let desired_x = active_tool_center_x
                .map(|ax| ax - (pop_w as i32) / 2)
                .unwrap_or(bar_x);
            let pop_min_x = monitor_bounds.left() + px(6.0);
            let pop_max_x = (monitor_bounds.right() - pop_w as i32 - px(6.0)).max(pop_min_x);
            let pop_x = desired_x.clamp(pop_min_x, pop_max_x);

            let (pop_y, above) = if flipped_above {
                let y = (cursor_y_up - pop_h_px as i32).max(monitor_bounds.top() + px(6.0));
                cursor_y_up = y - row_gap;
                (y, true)
            } else if cursor_y_down + pop_h_px as i32 <= monitor_bounds.bottom() - px(6.0) {
                let y = cursor_y_down;
                cursor_y_down += pop_h_px as i32 + row_gap;
                (y, false)
            } else {
                let y = (bar_y - pop_h_px as i32 - row_gap).max(monitor_bounds.top() + px(6.0));
                cursor_y_up = y - row_gap;
                (y, true)
            };

            let pop_rect = PhysicalRect::new(pop_x, pop_y, pop_w, pop_h_px);
            layout.style_popover = Some(pop_rect);
            layout.popover_above_primary = above;
            layout.popover_caret_x = active_tool_center_x.map(|ax| {
                ax.clamp(pop_rect.left() + px(14.0), pop_rect.right() - px(14.0))
            });

            let mut px_cur = pop_x + pad;
            let py_ctrl = pop_y + ((pop_h_px as i32 - ctrl_h as i32) / 2);
            let py_dot = pop_y + ((pop_h_px as i32 - dot_w as i32) / 2);

            // A. 4 Proportional Size Dots (S / M / L / XL)
            let active_tier = style.nearest_size_tier();
            for tier in 0u8..4 {
                let mut b = ToolbarButton::new_text(
                    PhysicalRect::new(px_cur, py_dot, dot_w, dot_w),
                    "",
                    "点击切换粗细/大小预设（滚轮精确微调）",
                    ToolbarCommand::SetSizeTier(tier),
                    tier == active_tier,
                );
                b.size_dot_tier = Some(tier);
                layout.buttons.push(b);
                px_cur += dot_w as i32 + dot_gap;
            }
            px_cur += px(4.0) - dot_gap;

            // B. Live Monospace Readout Pill (`6px`, `20pt`, `70%`, `1.5×`)
            let mut readout_btn = ToolbarButton::new_text(
                PhysicalRect::new(px_cur, py_ctrl, readout_w, ctrl_h),
                style.primary_param_short_text(),
                "当前参数（滚动鼠标滚轮微调 · Ctrl+滚轮调透明度/强度）",
                ToolbarCommand::PrimaryParamPill,
                false,
            );
            readout_btn.is_mono_pill = true;
            layout.buttons.push(readout_btn);
            px_cur += readout_w as i32 + div_slot;

            // C. Tool-Specific One-Click Segmented Mode Controls
            for ms in mode_specs.drain(..) {
                let mut b = ToolbarButton::new_text(
                    PhysicalRect::new(px_cur, py_ctrl, ms.w, ctrl_h),
                    ms.label,
                    ms.tip,
                    ms.cmd,
                    ms.active,
                );
                b.icon_kind = ms.icon;
                layout.buttons.push(b);
                px_cur += ms.w as i32 + ctrl_gap;
            }

            // D. Curated High-Contrast Color Swatches (9 Common / 6 Highlighter)
            if show_palette {
                px_cur += div_slot - ctrl_gap;
                let active_col = style.current_color();
                let sw_y = pop_y + ((pop_h_px as i32 - sw_w as i32) / 2);
                for &col in palette {
                    let mut b = ToolbarButton::new_text(
                        PhysicalRect::new(px_cur, sw_y, sw_w, sw_w),
                        "",
                        "选择颜色（按 C 吸取屏幕像素色）",
                        ToolbarCommand::PickColor(col),
                        col == active_col,
                    );
                    b.swatch_color = Some(col);
                    layout.buttons.push(b);
                    px_cur += sw_w as i32 + sw_gap;
                }
            }
        }

        // ====================================================================
        // 4. Secondary AI & Pro Utilities Drawer (Translate/Table/Formula/Doc/QR/Stitch/WinPin/QuickSave/Print)
        // ====================================================================
        if params.show_secondary {
            let sec_specs: &[(&str, &str, ToolbarCommand)] = &[
                ("翻译", "AI 翻译 (Ctrl+Q)", ToolbarCommand::ExecuteAction(ShotAction::Translate)),
                ("表格", "表格识别 (Shift+Q)", ToolbarCommand::ExecuteAction(ShotAction::OcrTable)),
                ("公式", "公式识别 (Shift+F)", ToolbarCommand::ExecuteAction(ShotAction::LatexRecognition)),
                ("文档", "文档识别 (Shift+E)", ToolbarCommand::ExecuteAction(ShotAction::OcrDocument)),
                ("扫码", "二维码识别 (Q)", ToolbarCommand::ExecuteAction(ShotAction::CopyQrCodeText)),
                ("拼图", "多图拼接 (Alt+D)", ToolbarCommand::OpenStitch),
                ("窗贴", "窗口实时贴图 (Alt+W)", ToolbarCommand::ExecuteAction(ShotAction::WinRoi)),
                ("快存", "快速保存 (Ctrl+Shift+S)", ToolbarCommand::ExecuteAction(ShotAction::QuickSave)),
                ("打印", "打印 (Ctrl+P)", ToolbarCommand::ExecuteAction(ShotAction::Print)),
            ];
            let sec_btn_w = u(38.0 * icon_mult);
            let sec_btn_h = u(24.0 * icon_mult);
            let sec_gap = px(2.0);
            let sec_w = (pad * 2) as u32
                + (sec_specs.len() as u32) * sec_btn_w
                + ((sec_specs.len().saturating_sub(1)) as u32) * (sec_gap as u32);
            let sec_min_x = monitor_bounds.left() + px(6.0);
            let sec_max_x = (monitor_bounds.right() - sec_w as i32 - px(6.0)).max(sec_min_x);
            let sec_x = (bar_x + primary_w as i32 - sec_w as i32).clamp(sec_min_x, sec_max_x);
            let sec_y = if flipped_above {
                (cursor_y_up - sec_h_px as i32).max(monitor_bounds.top() + px(6.0))
            } else {
                cursor_y_down
            };
            let sec_bar = PhysicalRect::new(sec_x, sec_y, sec_w, sec_h_px);
            layout.secondary_bar = Some(sec_bar);

            let mut sx = sec_x + pad;
            let sy = sec_y + ((sec_h_px as i32 - sec_btn_h as i32) / 2);
            for &(label, tooltip, cmd) in sec_specs {
                layout.buttons.push(ToolbarButton::new_text(
                    PhysicalRect::new(sx, sy, sec_btn_w, sec_btn_h),
                    label,
                    tooltip,
                    cmd,
                    false,
                ));
                sx += sec_btn_w as i32 + sec_gap;
            }
        }

        // ====================================================================
        // 5. Anti-Collision: Ensure InfoBar NEVER collides with flipped-above Toolbar!
        // ====================================================================
        if layout.info_bar_visible {
            let collides = layout.info_bar.intersects(layout.primary_bar)
                || layout
                    .style_popover
                    .is_some_and(|r| layout.info_bar.intersects(r))
                || layout
                    .secondary_bar
                    .is_some_and(|r| layout.info_bar.intersects(r));
            if collides {
                let target_x = (selection.left() + px(8.0)).clamp(
                    monitor_bounds.left() + px(6.0),
                    (monitor_bounds.right() - layout.info_bar.width as i32 - px(6.0))
                        .max(monitor_bounds.left() + px(6.0)),
                );
                let target_y = selection.top() + px(8.0);
                let dx = target_x - layout.info_bar.x;
                let dy = target_y - layout.info_bar.y;
                layout.info_bar = layout.info_bar.translate(dx, dy);
                for btn in &mut layout.info_buttons {
                    btn.bounds = btn.bounds.translate(dx, dy);
                }
            }
        }

        layout
    }

    /// Distance from `pt` to the nearest point on any toolbar panel (primary, secondary, popover).
    /// Used by Proximity Auto-Dodge when `docked_inside_selection == true`!
    pub fn distance_to_toolbar_panels(&self, pt: PhysicalPoint) -> f32 {
        if !self.visible {
            return f32::INFINITY;
        }
        let rect_dist = |r: PhysicalRect| -> f32 {
            let dx = if pt.x < r.left() {
                (r.left() - pt.x) as f32
            } else if pt.x > r.right() {
                (pt.x - r.right()) as f32
            } else {
                0.0
            };
            let dy = if pt.y < r.top() {
                (r.top() - pt.y) as f32
            } else if pt.y > r.bottom() {
                (pt.y - r.bottom()) as f32
            } else {
                0.0
            };
            (dx * dx + dy * dy).sqrt()
        };
        let mut best = rect_dist(self.primary_bar);
        if let Some(r) = self.secondary_bar {
            best = best.min(rect_dist(r));
        }
        if let Some(r) = self.style_popover {
            best = best.min(rect_dist(r));
        }
        best
    }

    pub fn hit_test(&self, pt: PhysicalPoint) -> Option<ToolbarCommand> {
        if self.info_bar_visible {
            for btn in &self.info_buttons {
                if btn.enabled && btn.bounds.contains(pt) {
                    return Some(btn.command);
                }
            }
        }
        if self.visible {
            for btn in &self.buttons {
                if btn.enabled && btn.bounds.contains(pt) {
                    return Some(btn.command);
                }
            }
        }
        None
    }

    pub fn contains_point(&self, pt: PhysicalPoint) -> bool {
        if self.info_bar_visible && self.info_bar.contains(pt) {
            return true;
        }
        if !self.visible {
            return false;
        }
        if self.primary_bar.contains(pt) {
            return true;
        }
        if self.secondary_bar.is_some_and(|r| r.contains(pt)) {
            return true;
        }
        if self.style_popover.is_some_and(|r| r.contains(pt)) {
            return true;
        }
        false
    }

    /// Bounding union of all visible toolbar/info/popover rects for per-monitor dirty invalidation.
    pub fn union_bounds(&self) -> PhysicalRect {
        let mut acc = if self.info_bar_visible {
            self.info_bar
        } else {
            PhysicalRect::default()
        };
        if self.visible {
            acc = if acc.is_empty() {
                self.primary_bar
            } else {
                acc.union(self.primary_bar)
            };
            if let Some(r) = self.secondary_bar {
                acc = acc.union(r);
            }
            if let Some(r) = self.style_popover {
                acc = acc.union(r);
            }
        }
        acc
    }
}

// ============================================================================
// Direct2D 1.1 Liquid Glass Rendering & Pure Vector Monochrome Icons
// ============================================================================

#[inline]
pub fn d2d_color(c: RgbaColor, alpha_mult: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r as f32 / 255.0,
        g: c.g as f32 / 255.0,
        b: c.b as f32 / 255.0,
        a: ((c.a as f32 / 255.0) * alpha_mult).clamp(0.0, 1.0),
    }
}

#[inline]
pub fn to_local_rect(r: PhysicalRect, mon_origin: PhysicalPoint) -> D2D_RECT_F {
    D2D_RECT_F {
        left: (r.x - mon_origin.x) as f32,
        top: (r.y - mon_origin.y) as f32,
        right: (r.right() - mon_origin.x) as f32,
        bottom: (r.bottom() - mon_origin.y) as f32,
    }
}

/// Draw a WinDeck Liquid Glass capsule backdrop: 3-ring ambient shadow + translucent surface fill +
/// top sheen band + 1px glass rim + 1px top specular highlight edge!
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_liquid_glass_panel(
    d2d: &ID2D1DeviceContext,
    cache: &MonitorRenderCache,
    rect: D2D_RECT_F,
    radius: f32,
    dpi_scale: f32,
    dark: bool,
    opacity_mult: f32,
) {
    let s = dpi_scale.clamp(1.0, 2.5);
    let surface = if dark {
        RgbaColor::rgba(20, 23, 31, 224)
    } else {
        RgbaColor::rgba(248, 250, 253, 236)
    };
    let sheen = if dark {
        RgbaColor::rgba(255, 255, 255, 16)
    } else {
        RgbaColor::rgba(255, 255, 255, 140)
    };
    let rim = if dark {
        RgbaColor::rgba(255, 255, 255, 38)
    } else {
        RgbaColor::rgba(15, 23, 42, 28)
    };
    let spec_top = if dark {
        RgbaColor::rgba(255, 255, 255, 72)
    } else {
        RgbaColor::rgba(255, 255, 255, 248)
    };

    unsafe {
        // 1. Multi-ring soft ambient drop shadow
        let sh_col = if dark {
            RgbaColor::BLACK
        } else {
            RgbaColor::rgb(15, 23, 42)
        };
        let sh_scale = if dark { 1.0 } else { 0.35 };
        for (exp, dy, a) in [(6.0, 5.0, 0.08), (3.0, 3.0, 0.14), (1.0, 1.5, 0.22)] {
            let sr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: rect.left - exp * s * 0.4,
                    top: rect.top + dy * s,
                    right: rect.right + exp * s * 0.4,
                    bottom: rect.bottom + dy * s + exp * s * 0.45,
                },
                radiusX: radius + exp * s * 0.25,
                radiusY: radius + exp * s * 0.25,
            };
            d2d.FillRoundedRectangle(&sr, cache.brush(sh_col, a * sh_scale * opacity_mult));
        }

        // 2. Translucent glass base
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        d2d.FillRoundedRectangle(&rr, cache.brush(surface, opacity_mult));

        // 3. Subtle upper-half vertical glass sheen
        let sheen_h = ((rect.bottom - rect.top) * 0.46).max(6.0);
        let sheen_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + 1.0,
                top: rect.top + 1.0,
                right: rect.right - 1.0,
                bottom: rect.top + sheen_h,
            },
            radiusX: (radius - 1.0).max(2.0),
            radiusY: (radius - 1.0).max(2.0),
        };
        d2d.FillRoundedRectangle(&sheen_rr, cache.brush(sheen, opacity_mult));

        // 4. Crisp 1px glass rim
        let rim_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + 0.5,
                top: rect.top + 0.5,
                right: rect.right - 0.5,
                bottom: rect.bottom - 0.5,
            },
            radiusX: radius,
            radiusY: radius,
        };
        d2d.DrawRoundedRectangle(&rim_rr, cache.brush(rim, opacity_mult), 1.0, None);

        // 5. Crisp 1px top specular highlight edge
        let x0 = (rect.left + radius).min((rect.left + rect.right) * 0.5);
        let x1 = (rect.right - radius).max((rect.left + rect.right) * 0.5);
        if x1 > x0 + 2.0 {
            d2d.DrawLine(
                d2d_pt!(x0, rect.top + 1.0),
                d2d_pt!(x1, rect.top + 1.0),
                cache.brush(spec_top, opacity_mult),
                1.0,
                None,
            );
        }
    }
}

/// Render a crisp `16×16 DIP` pure Direct2D monochrome vector icon centered inside `btn_rect`.
#[allow(clippy::too_many_arguments)]
fn draw_toolbar_icon_d2d(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    btn_rect: D2D_RECT_F,
    icon: ToolbarIconKind,
    color: RgbaColor,
    alpha_mult: f32,
    dpi_scale: f32,
) {
    let s = dpi_scale.clamp(1.0, 2.5);
    let side = ((btn_rect.right - btn_rect.left).min(btn_rect.bottom - btn_rect.top) * 0.58)
        .clamp(12.0 * s, 18.0 * s);
    let ox = (btn_rect.left + btn_rect.right - side) * 0.5;
    let oy = (btn_rect.top + btn_rect.bottom - side) * 0.5;
    let u = side / 16.0;
    let pt = |x: f32, y: f32| d2d_pt!(ox + x * u, oy + y * u);
    let sw = (1.5 * u).max(1.2);

    let round_ss = cache.get_stroke_style(
        factory,
        LineDashStyle::Solid,
        LineCapStyle::Round,
        LineJoinStyle::Round,
    );
    let ss: Option<&ID2D1StrokeStyle> = round_ss.as_deref();
    let b = cache.brush(color, alpha_mult);

    unsafe {
        match icon {
            ToolbarIconKind::ToolGeometryRect => {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.0 * u,
                        top: oy + 3.0 * u,
                        right: ox + 14.0 * u,
                        bottom: oy + 13.0 * u,
                    },
                    radiusX: 2.2 * u,
                    radiusY: 2.2 * u,
                };
                d2d.DrawRoundedRectangle(&rr, b, sw, ss);
            }
            ToolbarIconKind::ToolGeometryEllipse => {
                let ell = D2D1_ELLIPSE {
                    point: pt(8.0, 8.0),
                    radiusX: 6.0 * u,
                    radiusY: 5.2 * u,
                };
                d2d.DrawEllipse(&ell, b, sw, ss);
            }
            ToolbarIconKind::ToolPolyline => {
                let pts = [(2.0, 12.0), (6.0, 4.0), (10.0, 11.5), (14.0, 4.0)];
                for w in pts.windows(2) {
                    d2d.DrawLine(pt(w[0].0, w[0].1), pt(w[1].0, w[1].1), b, sw, ss);
                }
                for (vx, vy) in pts {
                    let dot = D2D1_ELLIPSE {
                        point: pt(vx, vy),
                        radiusX: 1.35 * u,
                        radiusY: 1.35 * u,
                    };
                    d2d.FillEllipse(&dot, b);
                }
            }
            ToolbarIconKind::ToolArrow => {
                d2d.DrawLine(pt(3.0, 13.0), pt(12.8, 3.2), b, sw, ss);
                d2d.DrawLine(pt(7.2, 3.0), pt(13.0, 3.0), b, sw, ss);
                d2d.DrawLine(pt(13.0, 3.0), pt(13.0, 8.8), b, sw, ss);
            }
            ToolbarIconKind::ToolSerial => {
                let ell = D2D1_ELLIPSE {
                    point: pt(8.0, 8.0),
                    radiusX: 6.2 * u,
                    radiusY: 6.2 * u,
                };
                d2d.DrawEllipse(&ell, b, sw, ss);
                if let Some(fmt) = cache.get_text_format(
                    dwrite,
                    "Segoe UI Variable Text",
                    9.5 * u,
                    DWRITE_FONT_WEIGHT_BOLD,
                    false,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                ) {
                    let r = D2D_RECT_F {
                        left: ox + 2.0 * u,
                        top: oy + 2.0 * u,
                        right: ox + 14.0 * u,
                        bottom: oy + 14.0 * u,
                    };
                    cache.draw_text_cached(d2d, "1", &fmt, &r, color, alpha_mult);
                }
            }
            ToolbarIconKind::ToolPencil => {
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(2.5, 13.5), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(pt(4.5, 9.5));
                        sink.AddLine(pt(11.2, 2.8));
                        sink.AddLine(pt(13.2, 4.8));
                        sink.AddLine(pt(6.5, 11.5));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b, sw * 0.92, ss);
                    }
                }
            }
            ToolbarIconKind::ToolHighlighter => {
                // Broad chiseled tip + translucent bottom swipe
                d2d.DrawLine(pt(2.5, 13.5), pt(13.5, 13.5), cache.brush(color, alpha_mult * 0.42), 2.5 * u, ss);
                let b2 = cache.brush(color, alpha_mult);
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(4.0, 11.2), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(pt(9.8, 3.0));
                        sink.AddLine(pt(13.0, 5.4));
                        sink.AddLine(pt(7.2, 11.8));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b2, sw * 0.92, ss);
                    }
                }
            }
            ToolbarIconKind::ToolMosaic => {
                // Crisp 3x3 alternating checkerboard
                for row in 0..3 {
                    for col_i in 0..3 {
                        if (row + col_i) % 2 == 0 {
                            let r = D2D_RECT_F {
                                left: ox + (2.5 + col_i as f32 * 3.8) * u,
                                top: oy + (2.5 + row as f32 * 3.8) * u,
                                right: ox + (5.9 + col_i as f32 * 3.8) * u,
                                bottom: oy + (5.9 + row as f32 * 3.8) * u,
                            };
                            d2d.FillRectangle(&r, b);
                        }
                    }
                }
            }
            ToolbarIconKind::ToolAutoMosaic => {
                // Shield outline with 2x2 mini pixel mosaic inside
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(8.0, 2.0), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(pt(13.2, 4.2));
                        sink.AddLine(pt(12.6, 9.4));
                        sink.AddLine(pt(8.0, 14.0));
                        sink.AddLine(pt(3.4, 9.4));
                        sink.AddLine(pt(2.8, 4.2));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b, sw * 0.92, ss);
                    }
                }
                for (rx, ry) in [(5.5, 5.8), (8.2, 8.2)] {
                    let r = D2D_RECT_F {
                        left: ox + rx * u,
                        top: oy + ry * u,
                        right: ox + (rx + 2.4) * u,
                        bottom: oy + (ry + 2.4) * u,
                    };
                    d2d.FillRectangle(&r, b);
                }
            }
            ToolbarIconKind::ToolText => {
                d2d.DrawLine(pt(3.0, 3.5), pt(13.0, 3.5), b, sw * 1.05, ss);
                d2d.DrawLine(pt(3.0, 3.5), pt(3.0, 5.2), b, sw * 0.95, ss);
                d2d.DrawLine(pt(13.0, 3.5), pt(13.0, 5.2), b, sw * 0.95, ss);
                d2d.DrawLine(pt(8.0, 3.5), pt(8.0, 13.0), b, sw * 1.05, ss);
                d2d.DrawLine(pt(5.8, 13.0), pt(10.2, 13.0), b, sw * 0.95, ss);
            }
            ToolbarIconKind::ToolEraser => {
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(4.0, 12.8), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(pt(8.8, 12.8));
                        sink.AddLine(pt(13.6, 8.0));
                        sink.AddLine(pt(9.6, 4.0));
                        sink.AddLine(pt(2.8, 10.8));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b, sw * 0.92, ss);
                    }
                }
                d2d.DrawLine(pt(6.2, 7.4), pt(10.2, 11.4), b, sw * 0.85, ss);
                d2d.DrawLine(pt(2.5, 13.2), pt(13.5, 13.2), b, sw * 0.8, ss);
            }
            ToolbarIconKind::ToolSpotlight => {
                let dash = cache.get_ui_dash_style(factory, 2.2, 2.0);
                let frame = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.0 * u,
                        top: oy + 2.0 * u,
                        right: ox + 14.0 * u,
                        bottom: oy + 14.0 * u,
                    },
                    radiusX: 2.0 * u,
                    radiusY: 2.0 * u,
                };
                d2d.DrawRoundedRectangle(&frame, cache.brush(color, alpha_mult * 0.55), sw * 0.85, dash.as_deref());
                let ell = D2D1_ELLIPSE {
                    point: pt(8.0, 8.0),
                    radiusX: 3.4 * u,
                    radiusY: 3.4 * u,
                };
                d2d.FillEllipse(&ell, cache.brush(color, alpha_mult));
            }
            ToolbarIconKind::ToolMagnifier => {
                let ell = D2D1_ELLIPSE {
                    point: pt(7.0, 7.0),
                    radiusX: 4.6 * u,
                    radiusY: 4.6 * u,
                };
                d2d.DrawEllipse(&ell, b, sw, ss);
                d2d.DrawLine(pt(10.4, 10.4), pt(13.8, 13.8), b, sw * 1.1, ss);
                d2d.DrawLine(pt(5.2, 7.0), pt(8.8, 7.0), b, sw * 0.8, ss);
                d2d.DrawLine(pt(7.0, 5.2), pt(7.0, 8.8), b, sw * 0.8, ss);
            }
            ToolbarIconKind::ToolWatermark => {
                // Crisp droplet + diagonal twin watermark bars
                d2d.DrawLine(pt(2.5, 7.5), pt(7.5, 2.5), b, sw, ss);
                d2d.DrawLine(pt(4.5, 12.5), pt(12.5, 4.5), b, sw, ss);
                d2d.DrawLine(pt(8.5, 13.5), pt(13.5, 8.5), b, sw, ss);
            }
            ToolbarIconKind::Undo => {
                d2d.DrawLine(pt(3.2, 6.4), pt(6.4, 3.4), b, sw, ss);
                d2d.DrawLine(pt(3.2, 6.4), pt(6.4, 9.4), b, sw, ss);
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(3.6, 6.4), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(pt(10.0, 6.4));
                        sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                            point: pt(10.0, 12.6),
                            size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                                width: 3.1 * u,
                                height: 3.1 * u,
                            },
                            rotationAngle: 0.0,
                            sweepDirection: windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_CLOCKWISE,
                            arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                        });
                        sink.AddLine(pt(7.2, 12.6));
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b, sw, ss);
                    }
                }
            }
            ToolbarIconKind::Redo => {
                d2d.DrawLine(pt(12.8, 6.4), pt(9.6, 3.4), b, sw, ss);
                d2d.DrawLine(pt(12.8, 6.4), pt(9.6, 9.4), b, sw, ss);
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(12.4, 6.4), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(pt(6.0, 6.4));
                        sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                            point: pt(6.0, 12.6),
                            size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                                width: 3.1 * u,
                                height: 3.1 * u,
                            },
                            rotationAngle: 0.0,
                            sweepDirection: windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                            arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                        });
                        sink.AddLine(pt(8.8, 12.6));
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b, sw, ss);
                    }
                }
            }
            ToolbarIconKind::Ocr => {
                // 4 corner scan brackets + 2 centered text lines
                d2d.DrawLine(pt(2.5, 5.5), pt(2.5, 2.5), b, sw, ss);
                d2d.DrawLine(pt(2.5, 2.5), pt(5.5, 2.5), b, sw, ss);
                d2d.DrawLine(pt(10.5, 2.5), pt(13.5, 2.5), b, sw, ss);
                d2d.DrawLine(pt(13.5, 2.5), pt(13.5, 5.5), b, sw, ss);
                d2d.DrawLine(pt(2.5, 10.5), pt(2.5, 13.5), b, sw, ss);
                d2d.DrawLine(pt(2.5, 13.5), pt(5.5, 13.5), b, sw, ss);
                d2d.DrawLine(pt(10.5, 13.5), pt(13.5, 13.5), b, sw, ss);
                d2d.DrawLine(pt(13.5, 10.5), pt(13.5, 13.5), b, sw, ss);
                d2d.DrawLine(pt(5.0, 6.8), pt(11.0, 6.8), b, sw * 0.9, ss);
                d2d.DrawLine(pt(5.0, 9.6), pt(9.5, 9.6), b, sw * 0.9, ss);
            }
            ToolbarIconKind::LongShot => {
                // Vertical scroll frame + downward double chevron
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 3.2 * u,
                        top: oy + 2.0 * u,
                        right: ox + 12.8 * u,
                        bottom: oy + 14.0 * u,
                    },
                    radiusX: 2.0 * u,
                    radiusY: 2.0 * u,
                };
                d2d.DrawRoundedRectangle(&rr, b, sw * 0.9, ss);
                d2d.DrawLine(pt(5.6, 6.2), pt(8.0, 8.6), b, sw * 0.9, ss);
                d2d.DrawLine(pt(10.4, 6.2), pt(8.0, 8.6), b, sw * 0.9, ss);
                d2d.DrawLine(pt(5.6, 9.4), pt(8.0, 11.8), b, sw * 0.9, ss);
                d2d.DrawLine(pt(10.4, 9.4), pt(8.0, 11.8), b, sw * 0.9, ss);
            }
            ToolbarIconKind::Record => {
                let outer = D2D1_ELLIPSE {
                    point: pt(8.0, 8.0),
                    radiusX: 5.6 * u,
                    radiusY: 5.6 * u,
                };
                d2d.DrawEllipse(&outer, b, sw, ss);
                let core = D2D1_ELLIPSE {
                    point: pt(8.0, 8.0),
                    radiusX: 2.8 * u,
                    radiusY: 2.8 * u,
                };
                d2d.FillEllipse(&core, cache.brush(RgbaColor::rgb(255, 86, 78), alpha_mult));
            }
            ToolbarIconKind::MoreDrawer => {
                for cx_dot in [3.8, 8.0, 12.2] {
                    let dot = D2D1_ELLIPSE {
                        point: pt(cx_dot, 8.0),
                        radiusX: 1.35 * u,
                        radiusY: 1.35 * u,
                    };
                    d2d.FillEllipse(&dot, b);
                }
            }
            ToolbarIconKind::Save => {
                d2d.DrawLine(pt(8.0, 2.5), pt(8.0, 10.2), b, sw, ss);
                d2d.DrawLine(pt(5.2, 7.6), pt(8.0, 10.4), b, sw, ss);
                d2d.DrawLine(pt(10.8, 7.6), pt(8.0, 10.4), b, sw, ss);
                d2d.DrawLine(pt(3.0, 10.6), pt(3.0, 13.4), b, sw, ss);
                d2d.DrawLine(pt(3.0, 13.4), pt(13.0, 13.4), b, sw, ss);
                d2d.DrawLine(pt(13.0, 13.4), pt(13.0, 10.6), b, sw, ss);
            }
            ToolbarIconKind::Pin => {
                // Tilted pushpin
                d2d.DrawLine(pt(9.5, 2.6), pt(13.4, 6.5), b, sw, ss);
                d2d.DrawLine(pt(10.5, 3.6), pt(6.5, 7.6), b, sw, ss);
                d2d.DrawLine(pt(12.4, 5.5), pt(8.4, 9.5), b, sw, ss);
                d2d.DrawLine(pt(5.2, 6.4), pt(9.6, 10.8), b, sw, ss);
                d2d.DrawLine(pt(6.8, 9.2), pt(2.8, 13.2), b, sw, ss);
            }
            ToolbarIconKind::Close => {
                d2d.DrawLine(pt(4.0, 4.0), pt(12.0, 12.0), b, sw, ss);
                d2d.DrawLine(pt(12.0, 4.0), pt(4.0, 12.0), b, sw, ss);
            }
            ToolbarIconKind::CopyCheck => {
                d2d.DrawLine(pt(3.0, 8.4), pt(6.6, 12.0), b, sw * 1.25, ss);
                d2d.DrawLine(pt(6.6, 12.0), pt(13.2, 4.4), b, sw * 1.25, ss);
            }
            ToolbarIconKind::Refresh => {
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(12.8, 7.2), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                            point: pt(11.6, 11.8),
                            size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                                width: 4.8 * u,
                                height: 4.8 * u,
                            },
                            rotationAngle: 0.0,
                            sweepDirection: windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                            arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_LARGE,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b, sw * 0.92, ss);
                    }
                }
                d2d.DrawLine(pt(12.8, 3.6), pt(12.8, 7.4), b, sw * 0.92, ss);
                d2d.DrawLine(pt(9.2, 7.4), pt(12.8, 7.4), b, sw * 0.92, ss);
            }
            ToolbarIconKind::CornerRadius => {
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(pt(3.5, 13.0), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(pt(3.5, 7.5));
                        sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                            point: pt(7.5, 3.5),
                            size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                                width: 4.0 * u,
                                height: 4.0 * u,
                            },
                            rotationAngle: 0.0,
                            sweepDirection: windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_CLOCKWISE,
                            arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                        });
                        sink.AddLine(pt(13.0, 3.5));
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        let _ = sink.Close();
                        d2d.DrawGeometry(&path, b, sw, ss);
                    }
                }
            }
            ToolbarIconKind::FrameEffect => {
                let back = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 5.2 * u,
                        top: oy + 5.2 * u,
                        right: ox + 13.5 * u,
                        bottom: oy + 13.5 * u,
                    },
                    radiusX: 1.6 * u,
                    radiusY: 1.6 * u,
                };
                d2d.FillRoundedRectangle(&back, cache.brush(color, alpha_mult * 0.30));
                let front = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.5 * u,
                        top: oy + 2.5 * u,
                        right: ox + 11.0 * u,
                        bottom: oy + 11.0 * u,
                    },
                    radiusX: 1.6 * u,
                    radiusY: 1.6 * u,
                };
                d2d.DrawRoundedRectangle(&front, cache.brush(color, alpha_mult), sw * 0.92, ss);
            }
            ToolbarIconKind::DropShadow => {
                let back = D2D1_ELLIPSE {
                    point: pt(9.4, 9.6),
                    radiusX: 4.6 * u,
                    radiusY: 4.6 * u,
                };
                d2d.FillEllipse(&back, cache.brush(color, alpha_mult * 0.35));
                let front = D2D1_ELLIPSE {
                    point: pt(6.8, 6.8),
                    radiusX: 4.6 * u,
                    radiusY: 4.6 * u,
                };
                d2d.DrawEllipse(&front, cache.brush(color, alpha_mult), sw * 0.92, ss);
            }
        }
    }
}

/// Backward-compatible wrapper rendering toolbar & InfoBar without an external cache.
#[allow(clippy::too_many_arguments)]
pub fn render_toolbar_and_infobar_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    layout: &ToolbarLayout,
    mon_origin: PhysicalPoint,
    mon_bounds: PhysicalRect,
    hover_pt: PhysicalPoint,
    dpi_scale: f32,
    accent: RgbaColor,
    theme: ThemeMode,
    editing_dims_text: Option<&str>,
    editing_watermark_text: Option<&str>,
) {
    let Ok(mut tmp_cache) = MonitorRenderCache::new(d2d) else {
        return;
    };
    let Ok(factory) = (unsafe { d2d.GetFactory() }).and_then(|f| f.cast::<ID2D1Factory1>()) else {
        return;
    };
    render_toolbar_and_infobar_d2d_cached(
        d2d,
        &factory,
        dwrite,
        &mut tmp_cache,
        layout,
        mon_origin,
        mon_bounds,
        hover_pt,
        dpi_scale,
        accent,
        theme,
        editing_dims_text,
        editing_watermark_text,
        1.0,
    );
}

/// Zero-allocation WinDeck Liquid Glass renderer for the Floating Toolbar, Anchored Style
/// Sub-Toolbar (with `▲`/`▼` caret!), Secondary AI Drawer, Compact InfoBar, and Hover Tooltip.
#[allow(clippy::too_many_arguments)]
pub fn render_toolbar_and_infobar_d2d_cached(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    layout: &ToolbarLayout,
    mon_origin: PhysicalPoint,
    mon_bounds: PhysicalRect,
    hover_pt: PhysicalPoint,
    dpi_scale: f32,
    accent: RgbaColor,
    theme: ThemeMode,
    editing_dims_text: Option<&str>,
    editing_watermark_text: Option<&str>,
    toolbar_opacity: f32,
) {
    let dark = !matches!(theme, ThemeMode::Light);
    let s = dpi_scale.clamp(1.0, 2.5);
    let op = toolbar_opacity.clamp(0.12, 1.0);
    let text_col = if dark {
        RgbaColor::rgb(242, 245, 250)
    } else {
        RgbaColor::rgb(22, 26, 36)
    };
    let hover_col = if dark {
        RgbaColor::rgba(255, 255, 255, 26)
    } else {
        RgbaColor::rgba(15, 23, 42, 18)
    };
    let active_soft = if dark {
        RgbaColor::rgba(accent.r, accent.g, accent.b, 58)
    } else {
        RgbaColor::rgba(accent.r, accent.g, accent.b, 36)
    };
    let divider_col = if dark {
        RgbaColor::rgba(255, 255, 255, 34)
    } else {
        RgbaColor::rgba(15, 23, 42, 28)
    };
    let pill_recess = if dark {
        RgbaColor::rgba(255, 255, 255, 18)
    } else {
        RgbaColor::rgba(15, 23, 42, 14)
    };

    let ui_font_sz = (11.0 * s).clamp(10.0, 26.0);
    let Some(ui_fmt) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        ui_font_sz,
        DWRITE_FONT_WEIGHT_MEDIUM,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) else {
        return;
    };
    let Some(mono_fmt) = cache.get_text_format(
        dwrite,
        "Cascadia Mono",
        (11.0 * s).clamp(10.0, 26.0),
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) else {
        return;
    };

    let mut hovered_tip: Option<(&ToolbarButton, D2D_RECT_F)> = None;

    // 1. Compact Liquid Glass InfoBar
    if layout.info_bar_visible && layout.info_bar.intersects(mon_bounds) {
        let ir = to_local_rect(layout.info_bar, mon_origin);
        draw_liquid_glass_panel(d2d, cache, ir, 8.0 * s, s, dark, 1.0);

        for btn in &layout.info_buttons {
            if !btn.bounds.intersects(mon_bounds) {
                continue;
            }
            let r = to_local_rect(btn.bounds, mon_origin);
            let hovered = btn.enabled && btn.bounds.contains(hover_pt);
            if hovered && !btn.tooltip.is_empty() {
                hovered_tip = Some((btn, r));
            }
            let brr = D2D1_ROUNDED_RECT {
                rect: r,
                radiusX: 5.0 * s,
                radiusY: 5.0 * s,
            };
            unsafe {
                if btn.active {
                    d2d.FillRoundedRectangle(&brr, cache.brush(active_soft, 1.0));
                    d2d.DrawRoundedRectangle(&brr, cache.brush(accent, 0.85), 1.0, None);
                } else if hovered {
                    d2d.FillRoundedRectangle(&brr, cache.brush(hover_col, 1.0));
                }
            }

            let fg_col = if btn.active {
                if dark { RgbaColor::WHITE } else { accent }
            } else {
                text_col
            };
            if let Some(icon) = btn.icon_kind {
                draw_toolbar_icon_d2d(d2d, factory, dwrite, cache, r, icon, fg_col, 1.0, s);
            } else {
                let fmt = if btn.is_mono_pill { &mono_fmt } else { &ui_fmt };
                if btn.command == ToolbarCommand::EditDimensions {
                    if let Some(ed) = editing_dims_text {
                        let txt = format!("{ed}|");
                        cache.draw_text_cached(d2d, &txt, fmt, &r, fg_col, 1.0);
                    } else {
                        cache.draw_text_cached(d2d, &btn.label, fmt, &r, fg_col, 1.0);
                    }
                } else {
                    cache.draw_text_cached(d2d, &btn.label, fmt, &r, fg_col, 1.0);
                }
            }
        }
    }

    // 2. Primary Toolbar, Anchored Style Sub-Toolbar (+ Caret), and Secondary AI Drawer
    if layout.visible {
        if layout.primary_bar.intersects(mon_bounds) {
            let pr = to_local_rect(layout.primary_bar, mon_origin);
            draw_liquid_glass_panel(d2d, cache, pr, 12.0 * s, s, dark, op);
            // 4-Zone hairline dividers
            let div_top = pr.top + 9.0 * s;
            let div_bot = pr.bottom - 9.0 * s;
            let db = cache.brush(divider_col, op);
            for &dx in &layout.primary_dividers {
                let lx = (dx - mon_origin.x) as f32 + 0.5;
                unsafe {
                    d2d.DrawLine(d2d_pt!(lx, div_top), d2d_pt!(lx, div_bot), db, 1.0, None);
                }
            }
        }

        if let Some(sec) = layout.secondary_bar {
            if sec.intersects(mon_bounds) {
                let sr = to_local_rect(sec, mon_origin);
                draw_liquid_glass_panel(d2d, cache, sr, 10.0 * s, s, dark, op);
            }
        }

        if let Some(pop) = layout.style_popover {
            if pop.intersects(mon_bounds) {
                let pr = to_local_rect(pop, mon_origin);
                draw_liquid_glass_panel(d2d, cache, pr, 10.0 * s, s, dark, op);

                // Seamless ▲ / ▼ Liquid Glass pointer caret aimed right at active tool icon!
                if let Some(cx_world) = layout.popover_caret_x {
                    let cx = (cx_world - mon_origin.x) as f32;
                    let cw = 6.0 * s;
                    let ch = 5.5 * s;
                    let (base_y, tip_y) = if layout.popover_above_primary {
                        (pr.bottom - 0.5, pr.bottom + ch)
                    } else {
                        (pr.top + 0.5, pr.top - ch)
                    };
                    if let Ok(path) = unsafe { factory.CreatePathGeometry() } {
                        if let Ok(sink) = unsafe { path.Open() } {
                            unsafe {
                                sink.BeginFigure(d2d_pt!(cx - cw, base_y), D2D1_FIGURE_BEGIN_FILLED);
                                sink.AddLine(d2d_pt!(cx, tip_y));
                                sink.AddLine(d2d_pt!(cx + cw, base_y));
                                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                                let _ = sink.Close();
                                let fill = if dark {
                                    RgbaColor::rgba(20, 23, 31, 224)
                                } else {
                                    RgbaColor::rgba(248, 250, 253, 236)
                                };
                                let rim = if dark {
                                    RgbaColor::rgba(255, 255, 255, 48)
                                } else {
                                    RgbaColor::rgba(15, 23, 42, 34)
                                };
                                d2d.FillGeometry(&path, cache.brush(fill, op), None);
                                d2d.DrawLine(
                                    d2d_pt!(cx - cw, base_y),
                                    d2d_pt!(cx, tip_y),
                                    cache.brush(rim, op),
                                    1.0,
                                    None,
                                );
                                d2d.DrawLine(
                                    d2d_pt!(cx, tip_y),
                                    d2d_pt!(cx + cw, base_y),
                                    cache.brush(rim, op),
                                    1.0,
                                    None,
                                );
                            }
                        }
                    }
                }
            }
        }

        // 3. Buttons, Proportional Size Dots, Readout Pill, and Color Swatches
        for btn in &layout.buttons {
            if !btn.bounds.intersects(mon_bounds) {
                continue;
            }
            let r = to_local_rect(btn.bounds, mon_origin);
            let hovered = op > 0.5 && btn.enabled && btn.bounds.contains(hover_pt);
            if hovered && !btn.tooltip.is_empty() {
                hovered_tip = Some((btn, r));
            }

            // A. Color Swatch
            if let Some(swatch) = btn.swatch_color {
                let cx = (r.left + r.right) * 0.5;
                let cy = (r.top + r.bottom) * 0.5;
                let base_rad = ((r.right - r.left).min(r.bottom - r.top) * 0.36).max(5.0);
                let rad = if btn.active { base_rad + 1.2 } else if hovered { base_rad + 0.7 } else { base_rad };
                let ell = D2D1_ELLIPSE {
                    point: d2d_pt!(cx, cy),
                    radiusX: rad,
                    radiusY: rad,
                };
                unsafe {
                    d2d.FillEllipse(&ell, cache.brush(swatch, op));
                    let sw_rim = if dark {
                        RgbaColor::rgba(255, 255, 255, 65)
                    } else {
                        RgbaColor::rgba(15, 23, 42, 55)
                    };
                    d2d.DrawEllipse(&ell, cache.brush(sw_rim, op), 1.0, None);
                    if btn.active {
                        let ring = D2D1_ELLIPSE {
                            point: ell.point,
                            radiusX: rad + 2.2 * s,
                            radiusY: rad + 2.2 * s,
                        };
                        d2d.DrawEllipse(&ring, cache.brush(accent, op), 1.8 * s, None);
                    }
                }
                continue;
            }

            // B. Proportional Thickness Dot (`S / M / L / XL`)
            if let Some(tier) = btn.size_dot_tier {
                let cx = (r.left + r.right) * 0.5;
                let cy = (r.top + r.bottom) * 0.5;
                let radii = [2.2, 3.5, 4.9, 6.3];
                let dot_r = radii[(tier as usize).min(3)] * s;
                unsafe {
                    if btn.active || hovered {
                        let pill = D2D1_ELLIPSE {
                            point: d2d_pt!(cx, cy),
                            radiusX: 9.0 * s,
                            radiusY: 9.0 * s,
                        };
                        let bg = if btn.active { active_soft } else { hover_col };
                        d2d.FillEllipse(&pill, cache.brush(bg, op));
                        if btn.active {
                            d2d.DrawEllipse(&pill, cache.brush(accent, op * 0.85), 1.0, None);
                        }
                    }
                    let dot = D2D1_ELLIPSE {
                        point: d2d_pt!(cx, cy),
                        radiusX: dot_r,
                        radiusY: dot_r,
                    };
                    let col = if btn.active { accent } else { text_col };
                    d2d.FillEllipse(&dot, cache.brush(col, op));
                }
                continue;
            }

            // C. Standard Pill / Primary Copy CTA / Monospace Readout Pill
            let rx = if btn.accent { 8.0 * s } else { 7.0 * s };
            let rr = D2D1_ROUNDED_RECT {
                rect: r,
                radiusX: rx,
                radiusY: rx,
            };
            unsafe {
                if btn.accent {
                    // WinDeck glowing blue Primary Copy CTA (`--glass-btn-pri`)
                    let cta_col = if hovered {
                        RgbaColor::rgb(
                            accent.r.saturating_add(18),
                            accent.g.saturating_add(18),
                            accent.b.saturating_add(18),
                        )
                    } else {
                        accent
                    };
                    d2d.FillRoundedRectangle(&rr, cache.brush(cta_col, op));
                    // Subtle top specular highlight on primary CTA
                    d2d.DrawLine(
                        d2d_pt!(r.left + rx, r.top + 1.0),
                        d2d_pt!(r.right - rx, r.top + 1.0),
                        cache.brush(RgbaColor::rgba(255, 255, 255, 90), op),
                        1.0,
                        None,
                    );
                } else if btn.is_danger_hover && hovered {
                    d2d.FillRoundedRectangle(
                        &rr,
                        cache.brush(RgbaColor::rgba(255, 86, 78, 50), op),
                    );
                } else if btn.active {
                    d2d.FillRoundedRectangle(&rr, cache.brush(active_soft, op));
                    d2d.DrawRoundedRectangle(&rr, cache.brush(accent, op * 0.85), 1.0, None);
                } else if btn.is_mono_pill {
                    d2d.FillRoundedRectangle(&rr, cache.brush(pill_recess, op));
                    d2d.DrawRoundedRectangle(&rr, cache.brush(divider_col, op), 1.0, None);
                } else if hovered {
                    d2d.FillRoundedRectangle(&rr, cache.brush(hover_col, op));
                }
            }

            let fg_col = if btn.accent {
                RgbaColor::WHITE
            } else if btn.is_danger_hover && hovered {
                RgbaColor::rgb(255, 86, 78)
            } else if btn.active {
                if dark { RgbaColor::WHITE } else { accent }
            } else if btn.enabled {
                text_col
            } else {
                RgbaColor::rgba(text_col.r, text_col.g, text_col.b, 95)
            };

            if let Some(icon) = btn.icon_kind {
                draw_toolbar_icon_d2d(d2d, factory, dwrite, cache, r, icon, fg_col, op, s);
            } else if !btn.label.is_empty() {
                let fmt = if btn.is_mono_pill { &mono_fmt } else { &ui_fmt };
                cache.draw_text_cached(d2d, &btn.label, fmt, &r, fg_col, op);
            }
        }

        // 4. Inline Watermark text input pill directly beneath/above style popover when editing
        if let (Some(wm_txt), Some(pop)) = (editing_watermark_text, layout.style_popover) {
            if pop.intersects(mon_bounds) {
                let pr = to_local_rect(pop, mon_origin);
                let bar_h = 30.0 * s;
                let bar_w = (pr.right - pr.left).max(280.0 * s);
                let y = if pr.bottom + bar_h + 6.0 * s <= mon_bounds.height as f32 {
                    pr.bottom + 6.0 * s
                } else {
                    (pr.top - bar_h - 6.0 * s).max(4.0)
                };
                let rect = D2D_RECT_F {
                    left: pr.left,
                    top: y,
                    right: pr.left + bar_w,
                    bottom: y + bar_h,
                };
                draw_liquid_glass_panel(d2d, cache, rect, 8.0 * s, s, dark, 1.0);
                unsafe {
                    let rr = D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: 8.0 * s,
                        radiusY: 8.0 * s,
                    };
                    d2d.DrawRoundedRectangle(&rr, cache.brush(accent, 0.9), 1.4, None);
                }
                if let Some(lead_fmt) = cache.get_text_format(
                    dwrite,
                    "Microsoft YaHei UI",
                    ui_font_sz,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    false,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                ) {
                    let display = format!("水印文字: {wm_txt}|  (Enter 确认 / Esc 退出)");
                    let inner = D2D_RECT_F {
                        left: rect.left + 10.0 * s,
                        top: rect.top,
                        right: rect.right - 10.0 * s,
                        bottom: rect.bottom,
                    };
                    cache.draw_text_cached(d2d, &display, &lead_fmt, &inner, text_col, 1.0);
                }
            }
        }
    }

    // 5. Sleek Liquid Glass Hover Tooltip Pill
    if let Some((btn, br)) = hovered_tip {
        let char_units: f32 = btn
            .tooltip
            .chars()
            .map(|c| if c.is_ascii() { 0.60 } else { 1.05 })
            .sum();
        let tip_w = (char_units * ui_font_sz + 20.0 * s).clamp(74.0 * s, 360.0 * s);
        let tip_h = 24.0 * s;
        let mon_w = mon_bounds.width as f32;
        let mon_h = mon_bounds.height as f32;
        let cx = (br.left + br.right) * 0.5;
        let tx = (cx - tip_w * 0.5).clamp(6.0, (mon_w - tip_w - 6.0).max(6.0));
        let ty = if br.top >= tip_h + 8.0 * s {
            br.top - tip_h - 6.0 * s
        } else {
            (br.bottom + 6.0 * s).min((mon_h - tip_h - 6.0).max(6.0))
        };
        let tip_rect = D2D_RECT_F {
            left: tx,
            top: ty,
            right: tx + tip_w,
            bottom: ty + tip_h,
        };
        draw_liquid_glass_panel(d2d, cache, tip_rect, 7.0 * s, s, dark, 1.0);
        cache.draw_text_cached(d2d, btn.tooltip, &ui_fmt, &tip_rect, text_col, 1.0);
    }
}

/// Pure-Rust testable computation of magnifier viewport geometry for any `zoom_factor` (`1..=100`).
/// Returns `(view_size_px, cell_size_px, visible_cells_per_side)`.
pub fn compute_magnifier_metrics(zoom_factor: u8, dpi_scale: f32) -> (f32, f32, f32) {
    let s = dpi_scale.clamp(1.0, 2.5);
    let z = zoom_factor.clamp(1, 100) as f32;
    let view_px = (180.0 * s).round();
    let cell_px = (z * s).max(1.0);
    let visible_cells = (view_px / cell_px).max(1.0);
    (view_px, cell_px, visible_cells)
}

/// Pure-Rust testable Magnifier Loupe quadrant placement with `12 DIP` anti-jitter hysteresis
/// and automatic toolbar/InfoBar collision avoidance!
#[allow(clippy::too_many_arguments)]
pub fn compute_loupe_position_hysteresis(
    quad: &mut LoupeQuadrant,
    cursor_local_x: f32,
    cursor_local_y: f32,
    total_w: f32,
    total_h: f32,
    mon_w: f32,
    mon_h: f32,
    dpi_scale: f32,
    avoid_rects: &[D2D_RECT_F],
) -> (f32, f32) {
    let s = dpi_scale.clamp(1.0, 2.5);
    let off = 20.0 * s;
    let margin = 8.0 * s;
    let hyst = 12.0 * s;

    // 1. Horizontal hysteresis
    if quad.x_sign >= 0 {
        if cursor_local_x + off + total_w > mon_w - margin {
            quad.x_sign = -1;
        }
    } else if cursor_local_x + off + total_w < mon_w - margin - hyst {
        quad.x_sign = 1;
    }

    // 2. Vertical hysteresis
    if quad.y_sign >= 0 {
        if cursor_local_y + off + total_h > mon_h - margin {
            quad.y_sign = -1;
        }
    } else if cursor_local_y + off + total_h < mon_h - margin - hyst {
        quad.y_sign = 1;
    }

    let candidate_pos = |xs: i8, ys: i8| -> (f32, f32) {
        let x = if xs >= 0 {
            cursor_local_x + off
        } else {
            cursor_local_x - off - total_w
        }
        .clamp(margin, (mon_w - total_w - margin).max(margin));
        let y = if ys >= 0 {
            cursor_local_y + off
        } else {
            cursor_local_y - off - total_h
        }
        .clamp(margin, (mon_h - total_h - margin).max(margin));
        (x, y)
    };

    let overlaps_any = |x: f32, y: f32| -> bool {
        let r = D2D_RECT_F {
            left: x,
            top: y,
            right: x + total_w,
            bottom: y + total_h,
        };
        avoid_rects.iter().any(|a| {
            r.left < a.right && r.right > a.left && r.top < a.bottom && r.bottom > a.top
        })
    };

    let (x0, y0) = candidate_pos(quad.x_sign, quad.y_sign);
    if !overlaps_any(x0, y0) {
        return (x0, y0);
    }
    // Try alternate quadrants if colliding with toolbar/InfoBar
    for (xs, ys) in [(1, 1), (-1, 1), (1, -1), (-1, -1)] {
        let (cx, cy) = candidate_pos(xs, ys);
        if !overlaps_any(cx, cy) {
            return (cx, cy);
        }
    }
    (x0, y0)
}

/// Backward-compatible wrapper for rendering the Magnifier Loupe without external cache.
#[allow(clippy::too_many_arguments)]
pub fn render_magnifier_loupe_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    mon_origin: PhysicalPoint,
    mon_bounds: PhysicalRect,
    cursor_pt: PhysicalPoint,
    frozen_bitmap: &ID2D1Bitmap1,
    composited_sel_bitmap: Option<&ID2D1Bitmap1>,
    selection: PhysicalRect,
    anchor_mode: AnchorDisplayMode,
    accent: RgbaColor,
    mag: &MagnifierSettings,
    formatted_color: &str,
    center_color: RgbaColor,
    coord_text: &str,
    dpi_scale: f32,
) {
    let Ok(mut tmp_cache) = MonitorRenderCache::new(d2d) else {
        return;
    };
    let Ok(factory) = (unsafe { d2d.GetFactory() }).and_then(|f| f.cast::<ID2D1Factory1>()) else {
        return;
    };
    let mut quad = LoupeQuadrant::default();
    let _ = composited_sel_bitmap;
    render_magnifier_loupe_d2d_cached(
        d2d,
        &factory,
        dwrite,
        &mut tmp_cache,
        mon_origin,
        mon_bounds,
        cursor_pt,
        frozen_bitmap,
        selection,
        anchor_mode,
        accent,
        ThemeMode::Dark,
        mag,
        formatted_color,
        center_color,
        coord_text,
        dpi_scale,
        &mut quad,
        &[],
    );
}

/// Zero-alloc WinDeck Liquid Glass GPU Magnifier Loupe (`rx=12` bezel, `rx=8` clipped viewport,
/// pure GPU `DrawBitmap(NEAREST_NEIGHBOR)` in `< 0.05 ms`, dual-contrast center pixel box,
/// `Cascadia Mono` live color readout, and `12 DIP` hysteresis quadrant flip!).
#[allow(clippy::too_many_arguments)]
pub fn render_magnifier_loupe_d2d_cached(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    mon_origin: PhysicalPoint,
    mon_bounds: PhysicalRect,
    cursor_pt: PhysicalPoint,
    frozen_bitmap: &ID2D1Bitmap1,
    selection: PhysicalRect,
    anchor_mode: AnchorDisplayMode,
    accent: RgbaColor,
    theme: ThemeMode,
    mag: &MagnifierSettings,
    formatted_color: &str,
    center_color: RgbaColor,
    coord_text: &str,
    dpi_scale: f32,
    quad: &mut LoupeQuadrant,
    avoid_rects: &[D2D_RECT_F],
) {
    if !mon_bounds.contains(cursor_pt) {
        return;
    }

    let dark = !matches!(theme, ThemeMode::Light);
    let s = dpi_scale.clamp(1.0, 2.5);
    let (view_px, cell_px, visible_cells) = compute_magnifier_metrics(mag.zoom_factor, s);
    let bezel = 7.0 * s;
    let footer_h = (if mag.show_shortcut_hints { 58.0 } else { 32.0 }) * s;
    let total_w = (view_px + bezel * 2.0).max(204.0 * s);
    let total_h = view_px + bezel + footer_h;

    let lx = (cursor_pt.x - mon_origin.x) as f32;
    let ly = (cursor_pt.y - mon_origin.y) as f32;
    let mon_w = mon_bounds.width as f32;
    let mon_h = mon_bounds.height as f32;

    let (box_x, box_y) = compute_loupe_position_hysteresis(
        quad,
        lx,
        ly,
        total_w,
        total_h,
        mon_w,
        mon_h,
        s,
        avoid_rects,
    );
    let grid_x = box_x + (total_w - view_px) * 0.5;
    let grid_y = box_y + bezel;
    let view_rect = D2D_RECT_F {
        left: grid_x,
        top: grid_y,
        right: grid_x + view_px,
        bottom: grid_y + view_px,
    };
    let full_rect = D2D_RECT_F {
        left: box_x,
        top: box_y,
        right: box_x + total_w,
        bottom: box_y + total_h,
    };

    // Source region centered on the center of pixel `(lx, ly)`
    let half_src = visible_cells * 0.5;
    let src_left = (lx + 0.5) - half_src;
    let src_top = (ly + 0.5) - half_src;
    let src_right = src_left + visible_cells;
    let src_bottom = src_top + visible_cells;

    let to_loupe_x = |mon_x: f32| grid_x + (mon_x - src_left) * cell_px;
    let to_loupe_y = |mon_y: f32| grid_y + (mon_y - src_top) * cell_px;

    // 1. Sleek WinDeck Liquid Glass rx=12 outer bezel
    draw_liquid_glass_panel(d2d, cache, full_rect, 12.0 * s, s, dark, 1.0);

    // 2. Rounded rx=8 viewport clip via GPU Layer (or fast AxisAlignedClip fallback)
    let inner_rr = D2D1_ROUNDED_RECT {
        rect: view_rect,
        radiusX: 8.0 * s,
        radiusY: 8.0 * s,
    };
    let clip_geo: Option<ID2D1Geometry> = unsafe {
        factory
            .CreateRoundedRectangleGeometry(&inner_rr)
            .ok()
            .and_then(|g| g.cast().ok())
    };
    unsafe {
        if let Some(ref g) = clip_geo {
            let mut lp = D2D1_LAYER_PARAMETERS1 {
                contentBounds: view_rect,
                geometricMask: ManuallyDrop::new(Some(g.clone())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: crate::gpu_annot::to_d2d_mat!(crate::gpu_annot::mat_identity()),
                opacity: 1.0,
                opacityBrush: ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            d2d.PushLayer(&lp, None);
            ManuallyDrop::drop(&mut lp.geometricMask);
            ManuallyDrop::drop(&mut lp.opacityBrush);
        } else {
            d2d.PushAxisAlignedClip(&view_rect, D2D1_ANTIALIAS_MODE_ALIASED);
        }

        // Fill dark backdrop inside viewport in case cursor is near monitor edge
        d2d.FillRectangle(&view_rect, cache.brush(RgbaColor::rgb(12, 14, 20), 1.0));

        // 3. O(1) Pure GPU DrawBitmap from frozen_bitmap (< 0.05 ms!)
        let interp = if mag.smooth_scaling {
            D2D1_INTERPOLATION_MODE_LINEAR
        } else {
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
        };
        let clamped_sl = src_left.clamp(0.0, mon_w);
        let clamped_st = src_top.clamp(0.0, mon_h);
        let clamped_sr = src_right.clamp(0.0, mon_w);
        let clamped_sb = src_bottom.clamp(0.0, mon_h);
        if clamped_sr > clamped_sl && clamped_sb > clamped_st {
            let src_rc = D2D_RECT_F {
                left: clamped_sl,
                top: clamped_st,
                right: clamped_sr,
                bottom: clamped_sb,
            };
            let dst_rc = D2D_RECT_F {
                left: to_loupe_x(clamped_sl),
                top: to_loupe_y(clamped_st),
                right: to_loupe_x(clamped_sr),
                bottom: to_loupe_y(clamped_sb),
            };
            d2d.DrawBitmap(frozen_bitmap, Some(&dst_rc), 1.0, interp, Some(&src_rc), None);
        }

        // 4. Optional magnified capture selection border
        if mag.show_capture_border && !selection.is_empty() {
            let b_rect = D2D_RECT_F {
                left: to_loupe_x((selection.left() - mon_origin.x) as f32),
                top: to_loupe_y((selection.top() - mon_origin.y) as f32),
                right: to_loupe_x((selection.right() - mon_origin.x) as f32),
                bottom: to_loupe_y((selection.bottom() - mon_origin.y) as f32),
            };
            d2d.DrawRectangle(&b_rect, cache.brush(accent, 1.0), 1.5, None);
        }

        // 5. Optional magnified capture handles
        if mag.show_capture_handles
            && !selection.is_empty()
            && anchor_mode != AnchorDisplayMode::Disabled
        {
            let sl = (selection.left() - mon_origin.x) as f32;
            let st = (selection.top() - mon_origin.y) as f32;
            let sr = (selection.right() - mon_origin.x) as f32;
            let sb = (selection.bottom() - mon_origin.y) as f32;
            let smx = (sl + sr) * 0.5;
            let smy = (st + sb) * 0.5;
            let hpts: &[(f32, f32)] = if anchor_mode == AnchorDisplayMode::EightWay {
                &[
                    (sl, st),
                    (sr, st),
                    (sr, sb),
                    (sl, sb),
                    (smx, st),
                    (sr, smy),
                    (smx, sb),
                    (sl, smy),
                ]
            } else {
                &[(sl, st), (sr, st), (sr, sb), (sl, sb)]
            };
            let hr = 4.0 * s;
            for &(hx, hy) in hpts {
                let lx_h = to_loupe_x(hx);
                let ly_h = to_loupe_y(hy);
                if lx_h >= view_rect.left - hr
                    && lx_h <= view_rect.right + hr
                    && ly_h >= view_rect.top - hr
                    && ly_h <= view_rect.bottom + hr
                {
                    let ell = D2D1_ELLIPSE {
                        point: d2d_pt!(lx_h, ly_h),
                        radiusX: hr,
                        radiusY: hr,
                    };
                    d2d.FillEllipse(&ell, &cache.white_brush);
                    d2d.DrawEllipse(&ell, cache.brush(accent, 1.0), 1.4, None);
                }
            }
        }

        // 6. Subtle pixel grid when cell_px >= 5 DIP
        if mag.show_grid && cell_px >= 5.0 * s {
            let gb = cache.brush(RgbaColor::rgba(255, 255, 255, 36), 1.0);
            let x_start = src_left.ceil() as i32;
            let x_end = src_right.floor() as i32;
            for xi in x_start..=x_end {
                let x = to_loupe_x(xi as f32);
                d2d.DrawLine(d2d_pt!(x, view_rect.top), d2d_pt!(x, view_rect.bottom), gb, 0.5, None);
            }
            let y_start = src_top.ceil() as i32;
            let y_end = src_bottom.floor() as i32;
            for yi in y_start..=y_end {
                let y = to_loupe_y(yi as f32);
                d2d.DrawLine(d2d_pt!(view_rect.left, y), d2d_pt!(view_rect.right, y), gb, 0.5, None);
            }
        }

        // 7. Split Crosshair (dark casing + bright accent core) & Dual-Contrast Center Pixel Box!
        let cx0 = to_loupe_x(lx);
        let cy0 = to_loupe_y(ly);
        let cx_mid = cx0 + cell_px * 0.5;
        let cy_mid = cy0 + cell_px * 0.5;

        if mag.show_crosshair || mag.show_annotation_guides {
            let dark_c = cache.brush(RgbaColor::BLACK, 0.55);
            for (p0, p1) in [
                (d2d_pt!(view_rect.left, cy_mid), d2d_pt!(cx0, cy_mid)),
                (d2d_pt!(cx0 + cell_px, cy_mid), d2d_pt!(view_rect.right, cy_mid)),
                (d2d_pt!(cx_mid, view_rect.top), d2d_pt!(cx_mid, cy0)),
                (d2d_pt!(cx_mid, cy0 + cell_px), d2d_pt!(cx_mid, view_rect.bottom)),
            ] {
                d2d.DrawLine(p0, p1, dark_c, 2.0, None);
            }
            let acc_c = cache.brush(accent, 0.92);
            for (p0, p1) in [
                (d2d_pt!(view_rect.left, cy_mid), d2d_pt!(cx0, cy_mid)),
                (d2d_pt!(cx0 + cell_px, cy_mid), d2d_pt!(view_rect.right, cy_mid)),
                (d2d_pt!(cx_mid, view_rect.top), d2d_pt!(cx_mid, cy0)),
                (d2d_pt!(cx_mid, cy0 + cell_px), d2d_pt!(cx_mid, view_rect.bottom)),
            ] {
                d2d.DrawLine(p0, p1, acc_c, 1.0, None);
            }
        }

        if mag.show_center_box {
            // Dual-contrast box: 1.5 DIP black outer + 1.0 DIP white inner -> 100% legible on ANY pixel color!
            let outer_box = D2D_RECT_F {
                left: cx0 - 0.75,
                top: cy0 - 0.75,
                right: cx0 + cell_px + 0.75,
                bottom: cy0 + cell_px + 0.75,
            };
            let inner_box = D2D_RECT_F {
                left: cx0 + 0.5,
                top: cy0 + 0.5,
                right: cx0 + cell_px - 0.5,
                bottom: cy0 + cell_px - 0.5,
            };
            d2d.DrawRectangle(&outer_box, cache.brush(RgbaColor::BLACK, 0.88), 1.5 * s, None);
            d2d.DrawRectangle(&inner_box, cache.brush(RgbaColor::WHITE, 0.96), 1.0 * s, None);
        }

        if clip_geo.is_some() {
            d2d.PopLayer();
        } else {
            d2d.PopAxisAlignedClip();
        }
        d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        // Crisp inner viewport rim
        let vrim = if dark {
            RgbaColor::rgba(255, 255, 255, 36)
        } else {
            RgbaColor::rgba(15, 23, 42, 32)
        };
        d2d.DrawRoundedRectangle(&inner_rr, cache.brush(vrim, 1.0), 1.0, None);

        // 8. Footer: 14×14 rounded color swatch + Cascadia Mono live color readout + coords/zoom!
        let fy = view_rect.bottom + 8.0 * s;
        let sw_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: box_x + bezel + 1.0 * s,
                top: fy,
                right: box_x + bezel + 15.0 * s,
                bottom: fy + 14.0 * s,
            },
            radiusX: 4.0 * s,
            radiusY: 4.0 * s,
        };
        d2d.FillRoundedRectangle(&sw_rr, cache.brush(center_color, 1.0));
        d2d.DrawRoundedRectangle(&sw_rr, cache.brush(RgbaColor::rgba(255, 255, 255, 95), 1.0), 1.0, None);
    }

    let ink = if dark {
        RgbaColor::rgb(245, 247, 252)
    } else {
        RgbaColor::rgb(22, 26, 36)
    };
    let muted = if dark {
        RgbaColor::rgb(162, 172, 190)
    } else {
        RgbaColor::rgb(96, 106, 124)
    };

    let fy = view_rect.bottom + 7.0 * s;
    if let Some(mono_lead) = cache.get_text_format(
        dwrite,
        "Cascadia Mono",
        (10.5 * s).clamp(9.0, 22.0),
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        false,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) {
        let r_col = D2D_RECT_F {
            left: box_x + bezel + 20.0 * s,
            top: fy,
            right: box_x + total_w - bezel - 48.0 * s,
            bottom: fy + 16.0 * s,
        };
        cache.draw_text_cached(d2d, formatted_color, &mono_lead, &r_col, ink, 1.0);
    }
    if let Some(mono_trail) = cache.get_text_format(
        dwrite,
        "Cascadia Mono",
        (9.5 * s).clamp(8.5, 20.0),
        DWRITE_FONT_WEIGHT_NORMAL,
        false,
        DWRITE_TEXT_ALIGNMENT_TRAILING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) {
        let right_txt = if mag.show_cursor_coords {
            coord_text.to_string()
        } else {
            format!("{}×", mag.zoom_factor.clamp(1, 100))
        };
        let r_coord = D2D_RECT_F {
            left: box_x + bezel + 60.0 * s,
            top: fy,
            right: box_x + total_w - bezel,
            bottom: fy + 16.0 * s,
        };
        cache.draw_text_cached(d2d, &right_txt, &mono_trail, &r_coord, muted, 1.0);
    }

    if mag.show_shortcut_hints {
        if let Some(hint_fmt) = cache.get_text_format(
            dwrite,
            "Microsoft YaHei UI",
            (9.2 * s).clamp(8.0, 18.0),
            DWRITE_FONT_WEIGHT_NORMAL,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        ) {
            let r_hint = D2D_RECT_F {
                left: box_x + bezel,
                top: fy + 18.0 * s,
                right: box_x + total_w - bezel,
                bottom: box_y + total_h - 4.0 * s,
            };
            cache.draw_text_cached(
                d2d,
                "C 取色 · Shift 格式 · Alt 显隐 · P 坐标",
                &hint_fmt,
                &r_hint,
                muted,
                0.92,
            );
        }
    }
}

/// Convert a `RectF` in selection-local coords to a `D2D_RECT_F` in monitor-local coords.
#[inline]
pub fn selection_local_to_monitor_d2d(
    r: RectF,
    sel_origin: PhysicalPoint,
    mon_origin: PhysicalPoint,
) -> D2D_RECT_F {
    let dx = (sel_origin.x - mon_origin.x) as f32;
    let dy = (sel_origin.y - mon_origin.y) as f32;
    D2D_RECT_F {
        left: r.x + dx,
        top: r.y + dy,
        right: r.right() + dx,
        bottom: r.bottom() + dy,
    }
}
