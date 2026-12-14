//! WinDeck Liquid Glass Direct2D 1.1 Floating Toolbar, Anchored Style Sub-Toolbar,
//! Compact Interactive Dimension InfoBar, Full 13-Tool Mouse-Wheel Parameter Matrix,
//! Pure Direct2D Monochrome Vector Icons, and Live 1–100x GPU Magnifier Loupe.

use crate::error::RenderError;
use crate::gpu_annot::{mat_mul, mat_scale_around, mat_translate, MonitorRenderCache};
use crate::gpu_ctx::GpuContext;
use core_types::annotation::{
    AnnotationToolKind, ArrowShape, EndpointMarker, HighlighterBlend, LineCapStyle, LineDashStyle,
    LineJoinStyle, MagnifierCalloutShape, MagnifierConnector, MosaicEffect, PencilSnapAngle,
    SerialBadgeStyle, SerialNumberFormat, SizeTier, SpotlightShape, TextWrapMode, WatermarkLayout,
};
use core_types::command::{CaptureFrameEffect, ShotAction};
use core_types::config::{
    AppConfig, MagnifierSettings, MosaicShape, ThemeMode, ToolbarModuleId, ToolbarModuleVisibility,
    ToolbarModulesConfig,
};
use core_types::geometry::{
    AnchorDisplayMode, CaptureShapeMode, DisplayUnit, MonitorInfo, PhysicalPoint, PhysicalRect,
    RectF, RegionBoolOp,
};
use core_types::{RgbaColor, VirtualDesktop};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::path::Path;
use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1PathGeometry,
    ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    D2D1_MAP_OPTIONS_READ, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ToolbarIconKind {
    ToolGeometryRect = 1,
    ToolGeometryEllipse = 2,
    ToolPolyline = 3,
    ToolArrow = 4,
    ToolSerial = 5,
    ToolPencil = 6,
    ToolHighlighter = 7,
    ToolMosaic = 8,
    ToolAutoMosaic = 9,
    ToolText = 10,
    ToolEraser = 11,
    ToolSpotlight = 12,
    ToolMagnifier = 13,
    ToolWatermark = 14,
    Undo = 15,
    Redo = 16,
    ClearAnnotations = 17,
    Ocr = 18,
    Translate = 19,
    TableOcr = 20,
    FormulaOcr = 21,
    DocumentOcr = 22,
    QrCode = 23,
    LongShot = 24,
    Record = 25,
    Stitch = 26,
    LiveWindowPin = 27,
    Print = 28,
    MoreDrawer = 29,
    Save = 30,
    Pin = 31,
    Close = 32,
    CopyCheck = 33,
    Refresh = 34,
    CornerRadius = 35,
    FrameEffect = 36,
    DropShadow = 37,
    SettingsGear = 38,
    MosaicBrush = 39,
    MosaicRect = 40,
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

        let default_solid_fill = common_palette
            .iter()
            .copied()
            .find(|c| c.r <= 40 && c.g <= 40 && c.b <= 40)
            .unwrap_or(RgbaColor::rgb(30, 30, 30));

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
            mosaic_is_rect: ann.default_mosaic_shape == MosaicShape::Rect,
            mosaic_effect: ann.default_mosaic_mode.to_mosaic_effect(default_solid_fill),
            mosaic_strength: 12,
            mosaic_brush_width: 28.0,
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

    pub fn mosaic_shape(&self) -> MosaicShape {
        if self.mosaic_is_rect {
            MosaicShape::Rect
        } else {
            MosaicShape::Brush
        }
    }

    pub fn set_mosaic_shape(&mut self, shape: MosaicShape) {
        self.mosaic_is_rect = shape == MosaicShape::Rect;
    }

    /// Context-aware HUD label for Mosaic intensity in `拖动方框` mode (`"模糊强度"` / `"马赛克"` / `"强度"`).
    pub fn mosaic_rect_strength_label(&self) -> &'static str {
        match self.mosaic_effect {
            MosaicEffect::GaussianBlur => "模糊强度",
            MosaicEffect::Pixelate => "马赛克",
            MosaicEffect::SolidFill { .. } | MosaicEffect::SmartErase => "强度",
        }
    }

    pub fn current_color(&self) -> RgbaColor {
        match self.active_tool {
            Some(AnnotationToolKind::Highlighter) => self.highlighter_color,
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                if let MosaicEffect::SolidFill { color } = self.mosaic_effect {
                    color
                } else if !self.shared_color_across_tools {
                    self.per_tool_colors
                        .get(&self.active_tool.unwrap())
                        .copied()
                        .unwrap_or(self.shared_color)
                } else {
                    self.shared_color
                }
            }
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
                    for _ in 0..count {
                        let step = if self.mosaic_brush_width < 20.0
                            || (self.mosaic_brush_width == 20.0 && dir < 0)
                        {
                            2.0
                        } else if self.mosaic_brush_width < 60.0
                            || (self.mosaic_brush_width == 60.0 && dir < 0)
                        {
                            4.0
                        } else {
                            8.0
                        };
                        self.mosaic_brush_width =
                            (self.mosaic_brush_width + dir as f32 * step).clamp(8.0, 120.0);
                    }
                    WheelHudReading {
                        label: "笔刷",
                        value_text: format!("{} px", self.mosaic_brush_width.round() as i32),
                        progress: (self.mosaic_brush_width - 8.0) / 112.0,
                        is_opacity_mode: false,
                    }
                } else {
                    let s = (self.mosaic_strength as i32 + steps * 2).clamp(4, 40);
                    self.mosaic_strength = s as u8;
                    WheelHudReading {
                        label: self.mosaic_rect_strength_label(),
                        value_text: format!("{}", self.mosaic_strength),
                        progress: (self.mosaic_strength as f32 - 4.0) / 36.0,
                        is_opacity_mode: false,
                    }
                }
            }
            Some(AnnotationToolKind::AutoMosaic) => {
                let s = (self.mosaic_strength as i32 + steps * 2).clamp(4, 40);
                self.mosaic_strength = s as u8;
                WheelHudReading {
                    label: "强度",
                    value_text: format!("{}", self.mosaic_strength),
                    progress: (self.mosaic_strength as f32 - 4.0) / 36.0,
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
                let s = (self.mosaic_strength as i32 + steps * 2).clamp(4, 40);
                self.mosaic_strength = s as u8;
                WheelHudReading {
                    label: "强度",
                    value_text: format!("{}", self.mosaic_strength),
                    progress: (self.mosaic_strength as f32 - 4.0) / 36.0,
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
                const V: [f32; 4] = [16.0, 28.0, 48.0, 80.0];
                self.mosaic_brush_width = V[idx];
                WheelHudReading {
                    label: "笔刷",
                    value_text: format!("{} px", self.mosaic_brush_width as i32),
                    progress: (self.mosaic_brush_width - 8.0) / 112.0,
                    is_opacity_mode: false,
                }
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                const V: [u8; 4] = [8, 12, 20, 32];
                self.mosaic_strength = V[idx];
                WheelHudReading {
                    label: if self.active_tool == Some(AnnotationToolKind::Mosaic) {
                        self.mosaic_rect_strength_label()
                    } else {
                        "强度"
                    },
                    value_text: format!("{}", self.mosaic_strength),
                    progress: (self.mosaic_strength as f32 - 4.0) / 36.0,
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
                nearest(self.mosaic_brush_width, [16.0, 28.0, 48.0, 80.0])
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                nearest(self.mosaic_strength as f32, [8.0, 12.0, 20.0, 32.0])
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
                format!("强度 {}", self.mosaic_strength)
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
                    MosaicEffect::Pixelate => "马赛克",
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
                if self.mosaic_is_rect {
                    "拖动方框"
                } else {
                    "涂抹画笔"
                }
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
    /// Live +/- icon size adjustment (`-2` / `+2` DIP) right inside the `···` Liquid Glass popover!
    AdjustToolbarIconSize(i8),
    /// Immediately close overlay with `ShotAction::OpenToolbarSettings` to open Modular Toolbar Customizer.
    OpenToolbarSettings,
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
    /// `true` for icon-above-label tiles inside the `···` Liquid Glass Overflow Popover grid.
    pub is_tile_button: bool,
    /// `true` when clicking this button inside the `···` popover should auto-close the popover.
    pub closes_more_popover: bool,
    /// `true` for icon-left + text-right pill buttons (e.g. `⚙ 定制模块`, `🖌 涂抹画笔`).
    pub is_icon_label_pill: bool,
    /// `true` when this button belongs to a recessed segmented-control track inside the Style Sub-Toolbar.
    pub is_segment_item: bool,
    /// Optional module identity for modular toolbar introspection/testing.
    pub module_id: Option<ToolbarModuleId>,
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
            is_tile_button: false,
            closes_more_popover: false,
            is_icon_label_pill: false,
            is_segment_item: false,
            module_id: None,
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
            is_tile_button: false,
            closes_more_popover: false,
            is_icon_label_pill: false,
            is_segment_item: false,
            module_id: None,
        }
    }
}

/// Parameters controlling InfoBar, Modular Primary Toolbar, Style Sub-Toolbar & `···` Popover layout.
#[derive(Debug, Clone)]
pub struct ToolbarComputeParams {
    pub show_toolbar: bool,
    /// Controls visibility of the `···` Liquid Glass Overflow Popover Grid.
    pub show_secondary: bool,
    pub show_info_bar: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub dpi_scale: f32,
    pub icon_size: SizeTier,
    /// Full modular visibility, ordering, preset & continuous `16..=36 DIP` icon size config!
    pub toolbar_modules: ToolbarModulesConfig,
    pub capture_mode: CaptureShapeMode,
    pub bool_op: RegionBoolOp,
    pub display_unit: DisplayUnit,
    pub corner_radius: u8,
    pub frame_effect: Option<CaptureFrameEffect>,
    pub editing_dims: bool,
    pub editing_watermark: bool,
}

/// Computed layout for the Modular WinDeck Liquid Glass Floating Toolbar, `···` Overflow Popover,
/// Anchored Style Sub-Toolbar (with caret pointer), and Compact Interactive InfoBar.
#[derive(Debug, Clone, Default)]
pub struct ToolbarLayout {
    pub visible: bool,
    pub info_bar_visible: bool,
    pub primary_bar: PhysicalRect,
    /// Bounding box of the `···` Liquid Glass Overflow Popover (kept as `secondary_bar` for compatibility).
    pub secondary_bar: Option<PhysicalRect>,
    /// Mirror alias of `secondary_bar` for explicit modular popover callers.
    pub more_popover: Option<PhysicalRect>,
    pub style_popover: Option<PhysicalRect>,
    pub info_bar: PhysicalRect,
    pub info_buttons: Vec<ToolbarButton>,
    pub buttons: Vec<ToolbarButton>,
    /// X coordinates (virtual desktop physical px) of subtle vertical zone dividers inside `primary_bar`.
    pub primary_dividers: Vec<i32>,
    /// X coordinates (virtual desktop physical px) of vertical group dividers inside `style_popover`.
    pub style_dividers: Vec<i32>,
    /// Recessed Liquid Glass segmented-control pill tracks inside `style_popover` (e.g., Mosaic Shape & Effect groups).
    pub style_segment_tracks: Vec<PhysicalRect>,
    /// Effective user-configured vector icon size in DIP (`16.0..=36.0`, default `22.0`).
    pub icon_size_px: f32,
    /// Caret X center (virtual desktop physical px) anchoring `style_popover` to the active tool button.
    pub popover_caret_x: Option<i32>,
    /// True when `style_popover` is stacked ABOVE `primary_bar` (caret points down `▼`).
    pub popover_above_primary: bool,
    /// Caret X center anchoring the `···` Overflow Popover to the `···` button.
    pub more_popover_caret_x: Option<i32>,
    /// True when `more_popover` is stacked ABOVE `primary_bar` (caret points down `▼`).
    pub more_popover_above_primary: bool,
    /// Horizontal hairline Y coordinate inside `more_popover` separating the tile grid from footer strip.
    pub more_popover_footer_divider_y: Option<i32>,
    /// Rect of the "图标大小" footer label inside `more_popover`.
    pub more_popover_size_label_rect: Option<PhysicalRect>,
    /// Rect of the `22px` live icon-size readout badge inside `more_popover`.
    pub more_popover_size_value_rect: Option<PhysicalRect>,
    /// True when `primary_bar` had to dock INSIDE the selection (enables proximity auto-dodge!).
    pub docked_inside_selection: bool,
}

/// Map every [`ToolbarModuleId`] to its exact pure-Direct2D icon, Chinese tooltip with hotkey,
/// command, enabled state, active state, and accent CTA flag.
struct ModuleButtonSpec {
    id: ToolbarModuleId,
    icon: ToolbarIconKind,
    tooltip: &'static str,
    command: ToolbarCommand,
    active: bool,
    enabled: bool,
    accent: bool,
}

fn resolve_module_spec(
    id: ToolbarModuleId,
    style: &ActiveToolStyle,
    can_undo: bool,
    can_redo: bool,
) -> ModuleButtonSpec {
    let geo_icon = if style.geometry_is_ellipse {
        ToolbarIconKind::ToolGeometryEllipse
    } else {
        ToolbarIconKind::ToolGeometryRect
    };
    let is_tool = |t: AnnotationToolKind| style.active_tool == Some(t);
    match id {
        ToolbarModuleId::RectEllipse => ModuleButtonSpec {
            id,
            icon: geo_icon,
            tooltip: "矩形 / 椭圆 (Shift+1)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Geometry),
            active: is_tool(AnnotationToolKind::Geometry),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Polyline => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolPolyline,
            tooltip: "折线 / 曲线 (Shift+2)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Polyline),
            active: is_tool(AnnotationToolKind::Polyline),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Arrow => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolArrow,
            tooltip: "箭头 (Shift+3)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Arrow),
            active: is_tool(AnnotationToolKind::Arrow),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::SerialNumber => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolSerial,
            tooltip: "序号 (Shift+4)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::SerialNumber),
            active: is_tool(AnnotationToolKind::SerialNumber),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Pencil => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolPencil,
            tooltip: "画笔 (Shift+5)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Pencil),
            active: is_tool(AnnotationToolKind::Pencil),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Highlighter => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolHighlighter,
            tooltip: "荧光笔 (Shift+6)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Highlighter),
            active: is_tool(AnnotationToolKind::Highlighter),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Mosaic => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolMosaic,
            tooltip: "马赛克 / 模糊 / 智能擦除 (Shift+7)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Mosaic),
            active: is_tool(AnnotationToolKind::Mosaic),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::AutoMosaic => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolAutoMosaic,
            tooltip: "自动隐私打码 [Pro] (Shift+[)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::AutoMosaic),
            active: is_tool(AnnotationToolKind::AutoMosaic),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Text => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolText,
            tooltip: "文字 (Shift+8)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Text),
            active: is_tool(AnnotationToolKind::Text),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Eraser => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolEraser,
            tooltip: "橡皮擦 (Shift+9)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Eraser),
            active: is_tool(AnnotationToolKind::Eraser),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Spotlight => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolSpotlight,
            tooltip: "聚光灯 (Shift+0)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Spotlight),
            active: is_tool(AnnotationToolKind::Spotlight),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Magnifier => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolMagnifier,
            tooltip: "放大镜标注 (Shift+=)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::MagnifierCallout),
            active: is_tool(AnnotationToolKind::MagnifierCallout),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Watermark => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ToolWatermark,
            tooltip: "水印 (Shift+-)",
            command: ToolbarCommand::SelectTool(AnnotationToolKind::Watermark),
            active: is_tool(AnnotationToolKind::Watermark),
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Undo => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Undo,
            tooltip: "撤销 (Ctrl+Z)",
            command: ToolbarCommand::Undo,
            active: false,
            enabled: can_undo,
            accent: false,
        },
        ToolbarModuleId::Redo => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Redo,
            tooltip: "重做 (Ctrl+Y)",
            command: ToolbarCommand::Redo,
            active: false,
            enabled: can_redo,
            accent: false,
        },
        ToolbarModuleId::ClearAnnotations => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::ClearAnnotations,
            tooltip: "清空全部标注 (Ctrl+Shift+Z)",
            command: ToolbarCommand::ClearAllAnnotations,
            active: false,
            enabled: can_undo,
            accent: false,
        },
        ToolbarModuleId::Ocr => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Ocr,
            tooltip: "文字识别 OCR (Shift+C)",
            command: ToolbarCommand::ExecuteAction(ShotAction::CopyOcrText),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Translate => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Translate,
            tooltip: "截图翻译 (Ctrl+Q)",
            command: ToolbarCommand::ExecuteAction(ShotAction::Translate),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::TableOcr => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::TableOcr,
            tooltip: "表格识别 (Shift+Q)",
            command: ToolbarCommand::ExecuteAction(ShotAction::OcrTable),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::FormulaOcr => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::FormulaOcr,
            tooltip: "公式识别 (Shift+F)",
            command: ToolbarCommand::ExecuteAction(ShotAction::LatexRecognition),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::DocumentOcr => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::DocumentOcr,
            tooltip: "文档识别 (Shift+E)",
            command: ToolbarCommand::ExecuteAction(ShotAction::OcrDocument),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::QrCode => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::QrCode,
            tooltip: "二维码识别 (Q)",
            command: ToolbarCommand::ExecuteAction(ShotAction::CopyQrCodeText),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::LongShot => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::LongShot,
            tooltip: "滚动长截图 (L)",
            command: ToolbarCommand::ExecuteAction(ShotAction::LongShot),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::ScreenRecord => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Record,
            tooltip: "录屏 / GIF (G)",
            command: ToolbarCommand::ExecuteAction(ShotAction::GifShot),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Stitch => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Stitch,
            tooltip: "多图拼图 (Alt+D)",
            command: ToolbarCommand::OpenStitch,
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::LiveWindowPin => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::LiveWindowPin,
            tooltip: "窗口实时贴图 (Alt+W)",
            command: ToolbarCommand::ExecuteAction(ShotAction::WinRoi),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Print => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Print,
            tooltip: "打印 (Ctrl+P)",
            command: ToolbarCommand::ExecuteAction(ShotAction::Print),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Pin => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Pin,
            tooltip: "贴图到屏幕 (Ctrl+T)",
            command: ToolbarCommand::ExecuteAction(ShotAction::Pin),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Save => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Save,
            tooltip: "保存图片 (Ctrl+S)",
            command: ToolbarCommand::ExecuteAction(ShotAction::Save),
            active: false,
            enabled: true,
            accent: false,
        },
        ToolbarModuleId::Copy => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::CopyCheck,
            tooltip: "复制到剪贴板 (Enter)",
            command: ToolbarCommand::ExecuteAction(ShotAction::Copy),
            active: false,
            enabled: true,
            accent: true,
        },
        ToolbarModuleId::Close => ModuleButtonSpec {
            id,
            icon: ToolbarIconKind::Close,
            tooltip: "取消截图 (Esc)",
            command: ToolbarCommand::ExecuteAction(ShotAction::Close),
            active: false,
            enabled: true,
            accent: false,
        },
    }
}

impl ToolbarLayout {
    /// Backward-compatible wrapper computing layout with default InfoBar & modular toolbar parameters.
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
                toolbar_modules: ToolbarModulesConfig::default(),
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

    /// Compute crisp, monitor-clamped compact InfoBar, Modular Resizable Liquid Glass Primary Toolbar
    /// (`16..=36 DIP` crisp vector icons), Anchored Style Sub-Toolbar (with caret), and Sleek
    /// `···` Liquid Glass Overflow Popover Grid (with live `[−] 22px [+]` & `⚙ 定制模块`)!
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
        let icon_px = params.toolbar_modules.clamped_icon_size();
        layout.icon_size_px = icon_px;
        let chrome_scale = (icon_px / 22.0).clamp(0.84, 1.38);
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
        // 2. Modular Resizable WinDeck Liquid Glass Primary Toolbar
        //    - cell_w = (icon_px + 16.0).round()  (22px -> 38x38 DIP, 32px -> 48x48 DIP!)
        //    - bar_h  = cell_w + 10.0
        //    - Built dynamically from `toolbar_modules.normalized_modules()` (Visible only)
        //      + sleek `···` (更多工具) pill button at the end!
        // ====================================================================
        let cell_dip = (icon_px + 16.0).round();
        let btn_w = u(cell_dip);
        let btn_h = u(cell_dip);
        let cta_w = u((cell_dip * 1.42).round().max(cell_dip + 14.0));
        let btn_gap = px((icon_px * 0.14).clamp(2.0, 4.5).round());
        let div_slot = px((icon_px * 0.45).clamp(10.0, 15.0).round());
        let pad_y = px(5.0);
        let pad_x = px(6.0);

        let normalized = params.toolbar_modules.normalized_modules();
        let visible_specs: Vec<ModuleButtonSpec> = normalized
            .iter()
            .filter(|e| e.visibility == ToolbarModuleVisibility::Visible)
            .map(|e| resolve_module_spec(e.id, style, params.can_undo, params.can_redo))
            .collect();
        let more_specs: Vec<ModuleButtonSpec> = normalized
            .iter()
            .filter(|e| e.visibility == ToolbarModuleVisibility::InMoreMenu)
            .map(|e| resolve_module_spec(e.id, style, params.can_undo, params.can_redo))
            .collect();

        // Compute primary bar width cleanly across visible module zones + trailing `···` pill
        let mut content_w: u32 = 0;
        let mut prev_zone: Option<u8> = None;
        for (idx, sp) in visible_specs.iter().enumerate() {
            let zone = sp.id.zone_index();
            if idx > 0 {
                if prev_zone.is_some_and(|pz| pz != zone) {
                    content_w += div_slot as u32;
                } else {
                    content_w += btn_gap as u32;
                }
            }
            let bw = if sp.accent { cta_w } else { btn_w };
            content_w += bw;
            prev_zone = Some(zone);
        }
        // Always include trailing `···` (更多工具 / 图标大小 / 定制模块) pill button cleanly at end!
        if !visible_specs.is_empty() {
            content_w += btn_gap as u32;
        }
        content_w += btn_w;

        let primary_w = (pad_x * 2) as u32 + content_w;
        let primary_h = u(cell_dip + 10.0);

        let row_gap = px(8.0);
        let pop_h_px = u((44.0 * chrome_scale).round().clamp(36.0, 58.0));
        let pop_h = if style.active_tool.is_some() {
            pop_h_px + row_gap as u32
        } else {
            0
        };

        // Pre-compute `···` Overflow Popover dimensions for smart above/below placement!
        let tile_icon_dip = icon_px.clamp(18.0, 32.0);
        let tile_label_dip = (10.5 + (icon_px - 16.0) * 0.14).clamp(10.5, 13.5);
        let tile_w_dip = (tile_icon_dip + 42.0).max(66.0).round();
        let tile_h_dip = (tile_icon_dip + tile_label_dip + 22.0).round();
        let tile_w = u(tile_w_dip);
        let tile_h = u(tile_h_dip);
        let tile_gap_x = px(6.0);
        let tile_gap_y = px(6.0);
        let more_pad_x = px(12.0);
        let more_pad_y = px(12.0);
        let more_cols: usize = match more_specs.len() {
            0 => 0,
            1..=4 => more_specs.len(),
            5..=8 => 4,
            9..=15 => 5,
            _ => 6,
        };
        let more_rows: usize = if more_cols == 0 {
            0
        } else {
            more_specs.len().div_ceil(more_cols)
        };
        let footer_h = u((32.0 * chrome_scale).clamp(30.0, 42.0).round());
        let footer_div_gap = px(16.0); // 8 DIP above + 8 DIP below hairline divider
        let grid_w = if more_cols > 0 {
            (more_cols as u32) * tile_w + ((more_cols - 1) as u32) * (tile_gap_x as u32)
        } else {
            0
        };
        let grid_h = if more_rows > 0 {
            (more_rows as u32) * tile_h + ((more_rows - 1) as u32) * (tile_gap_y as u32)
        } else {
            0
        };
        let footer_min_w = u((312.0 * chrome_scale).clamp(296.0, 420.0).round());
        let more_pop_w = ((more_pad_x * 2) as u32 + grid_w).max(footer_min_w);
        let more_pop_h = (more_pad_y * 2) as u32
            + grid_h
            + if more_rows > 0 { footer_div_gap as u32 } else { 0 }
            + footer_h;

        let sec_h = if params.show_secondary {
            more_pop_h + row_gap as u32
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

        let mut cx = bar_x + pad_x;
        let cy = bar_y + ((primary_h as i32 - btn_h as i32) / 2).max(pad_y);
        let mut active_tool_center_x: Option<i32> = None;

        // Emit dynamic modular primary toolbar buttons + clean zone dividers
        let mut prev_zone_emit: Option<u8> = None;
        for (idx, sp) in visible_specs.iter().enumerate() {
            let zone = sp.id.zone_index();
            if idx > 0 {
                if prev_zone_emit.is_some_and(|pz| pz != zone) {
                    layout.primary_dividers.push(cx + div_slot / 2);
                    cx += div_slot;
                } else {
                    cx += btn_gap;
                }
            }
            let bw = if sp.accent { cta_w } else { btn_w };
            let b = PhysicalRect::new(cx, cy, bw, btn_h);
            if sp.active {
                active_tool_center_x = Some(b.center().x);
            }
            let mut btn = ToolbarButton::new_icon(
                b,
                sp.icon,
                "",
                sp.tooltip,
                sp.command,
                sp.active,
                sp.enabled,
            );
            btn.accent = sp.accent;
            btn.is_danger_hover = sp.id == ToolbarModuleId::Close;
            btn.module_id = Some(sp.id);
            layout.buttons.push(btn);
            cx += bw as i32;
            prev_zone_emit = Some(zone);
        }

        // Trailing `···` (更多工具) pill button cleanly at the end of the primary bar
        if !visible_specs.is_empty() {
            cx += btn_gap;
        }
        let more_btn_rect = PhysicalRect::new(cx, cy, btn_w, btn_h);
        let more_btn_center_x = more_btn_rect.center().x;
        layout.buttons.push(ToolbarButton::new_icon(
            more_btn_rect,
            ToolbarIconKind::MoreDrawer,
            "",
            "更多工具 · 图标大小 · 定制模块",
            ToolbarCommand::ToggleSecondaryDrawer,
            params.show_secondary,
            true,
        ));

        // ====================================================================
        // 3. Anchored Floating Style Sub-Toolbar (proportionally scaled to icon_px!)
        // ====================================================================
        let mut cursor_y_down = bar_y + primary_h as i32 + row_gap;
        let mut cursor_y_up = bar_y - row_gap;
        let pad = pad_x;

        if let Some(active_tool) = style.active_tool {
            let dot_w = u((22.0 * chrome_scale).round());
            let dot_gap = px((1.5 * chrome_scale).round());
            let readout_w = u((46.0 * chrome_scale).round());
            let sw_w = u((22.0 * chrome_scale).round());
            let sw_gap = px((2.5 * chrome_scale).round());
            let ctrl_h = u((28.0 * chrome_scale).round());
            let ctrl_gap = px((3.5 * chrome_scale).round());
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
                AnnotationToolKind::Mosaic => Vec::new(),
                AnnotationToolKind::AutoMosaic => vec![
                    ModeSpec {
                        w: u(44.0 * chrome_scale),
                        label: "马赛克".into(),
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

            let show_palette = match active_tool {
                AnnotationToolKind::Eraser => false,
                AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic => {
                    matches!(style.mosaic_effect, MosaicEffect::SolidFill { .. })
                }
                _ => true,
            };

            let dots_w = 4 * dot_w + 3 * (dot_gap as u32);
            let eff_readout_w = if active_tool == AnnotationToolKind::Mosaic
                || active_tool == AnnotationToolKind::AutoMosaic
            {
                if active_tool == AnnotationToolKind::Mosaic && !style.mosaic_is_rect {
                    u((48.0 * chrome_scale).round())
                } else {
                    u((56.0 * chrome_scale).round())
                }
            } else {
                readout_w
            };
            let seg_pad = px((2.0 * chrome_scale).round()).max(2);
            let seg_gap = px((2.0 * chrome_scale).round()).max(2);
            let mosaic_shape_btn_w = u((80.0 * chrome_scale).round());
            let mosaic_fx_widths = [
                u((46.0 * chrome_scale).round()),
                u((38.0 * chrome_scale).round()),
                u((38.0 * chrome_scale).round()),
                u((38.0 * chrome_scale).round()),
            ];
            let mosaic_shape_track_w =
                (seg_pad * 2) as u32 + mosaic_shape_btn_w * 2 + seg_gap as u32;
            let mosaic_fx_track_w = (seg_pad * 2) as u32
                + mosaic_fx_widths.iter().sum::<u32>()
                + (seg_gap as u32) * 3;
            let pal_w = if show_palette {
                (palette.len() as u32) * sw_w
                    + (palette.len().saturating_sub(1) as u32) * (sw_gap as u32)
                    + (div_slot as u32)
            } else {
                0
            };
            let pop_w = if active_tool == AnnotationToolKind::Mosaic {
                (pad * 2) as u32
                    + mosaic_shape_track_w
                    + (div_slot as u32)
                    + mosaic_fx_track_w
                    + (div_slot as u32)
                    + dots_w
                    + px(4.0) as u32
                    + eff_readout_w
                    + pal_w
            } else {
                let modes_w: u32 = mode_specs.iter().map(|m| m.w).sum::<u32>()
                    + (mode_specs.len().saturating_sub(1) as u32) * (ctrl_gap as u32);
                (pad * 2) as u32
                    + dots_w
                    + px(4.0) as u32
                    + eff_readout_w
                    + (div_slot as u32)
                    + modes_w
                    + pal_w
            };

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

            if active_tool == AnnotationToolKind::Mosaic {
                let track_h = ctrl_h + (seg_pad as u32) * 2;
                let track_y = pop_y + ((pop_h_px as i32 - track_h as i32) / 2);

                // Group 1 — 覆盖方式 (Shape): `涂抹画笔` | `拖动方框` inside recessed glass pill track
                layout.style_segment_tracks.push(PhysicalRect::new(
                    px_cur,
                    track_y,
                    mosaic_shape_track_w,
                    track_h,
                ));
                let mut sx = px_cur + seg_pad;
                for (is_rect, icon, label, tip) in [
                    (
                        false,
                        ToolbarIconKind::MosaicBrush,
                        "涂抹画笔",
                        "涂抹画笔：自由涂抹打码 · 滚轮调笔刷粗细 (Tab 快速切换)",
                    ),
                    (
                        true,
                        ToolbarIconKind::MosaicRect,
                        "拖动方框",
                        "拖动方框：拖拽独立方框打码 · 可选中移动/缩放 (Tab 快速切换)",
                    ),
                ] {
                    let mut b = ToolbarButton::new_icon(
                        PhysicalRect::new(sx, py_ctrl, mosaic_shape_btn_w, ctrl_h),
                        icon,
                        label,
                        tip,
                        ToolbarCommand::SetMosaicRectMode(is_rect),
                        style.mosaic_is_rect == is_rect,
                        true,
                    );
                    b.is_icon_label_pill = true;
                    b.is_segment_item = true;
                    layout.buttons.push(b);
                    sx += mosaic_shape_btn_w as i32 + seg_gap;
                }
                px_cur += mosaic_shape_track_w as i32;
                layout.style_dividers.push(px_cur + div_slot / 2);
                px_cur += div_slot;

                // Group 2 — 效果类型 (Effect): `马赛克` | `模糊` | `纯色` | `擦除`
                layout.style_segment_tracks.push(PhysicalRect::new(
                    px_cur,
                    track_y,
                    mosaic_fx_track_w,
                    track_h,
                ));
                let mut fx_x = px_cur + seg_pad;
                let fx_items = [
                    (
                        mosaic_fx_widths[0],
                        "马赛克",
                        "GPU 像素马赛克",
                        ToolbarCommand::SetMosaicEffect(0),
                        matches!(style.mosaic_effect, MosaicEffect::Pixelate),
                    ),
                    (
                        mosaic_fx_widths[1],
                        "模糊",
                        "GPU 实时高斯模糊",
                        ToolbarCommand::SetMosaicEffect(1),
                        matches!(style.mosaic_effect, MosaicEffect::GaussianBlur),
                    ),
                    (
                        mosaic_fx_widths[2],
                        "纯色",
                        "纯色遮挡（可从右侧色板选色）",
                        ToolbarCommand::SetMosaicEffect(2),
                        matches!(style.mosaic_effect, MosaicEffect::SolidFill { .. }),
                    ),
                    (
                        mosaic_fx_widths[3],
                        "擦除",
                        "智能局部修复擦除 [Pro]",
                        ToolbarCommand::SetMosaicEffect(3),
                        matches!(style.mosaic_effect, MosaicEffect::SmartErase),
                    ),
                ];
                for (w_fx, lbl, tip, cmd, active) in fx_items {
                    let mut b = ToolbarButton::new_text(
                        PhysicalRect::new(fx_x, py_ctrl, w_fx, ctrl_h),
                        lbl,
                        tip,
                        cmd,
                        active,
                    );
                    b.is_segment_item = true;
                    layout.buttons.push(b);
                    fx_x += w_fx as i32 + seg_gap;
                }
                px_cur += mosaic_fx_track_w as i32;
                layout.style_dividers.push(px_cur + div_slot / 2);
                px_cur += div_slot;

                // Group 3 — 尺寸与强度 (4 Proportional Dots + Live Readout Pill)
                let active_tier = style.nearest_size_tier();
                let dot_tip = if !style.mosaic_is_rect {
                    "切换笔刷粗细预设（滚轮调笔刷 8–120 px · Ctrl+滚轮调强度 4–40）"
                } else {
                    "切换打码强度预设（滚轮微调 4–40 · 选中方框实时更新）"
                };
                for tier in 0u8..4 {
                    let mut b = ToolbarButton::new_text(
                        PhysicalRect::new(px_cur, py_dot, dot_w, dot_w),
                        "",
                        dot_tip,
                        ToolbarCommand::SetSizeTier(tier),
                        tier == active_tier,
                    );
                    b.size_dot_tier = Some(tier);
                    layout.buttons.push(b);
                    px_cur += dot_w as i32 + dot_gap;
                }
                px_cur += px(4.0) - dot_gap;

                let readout_tip = if !style.mosaic_is_rect {
                    "笔刷粗细（滚轮调粗细 8–120 px · Ctrl+滚轮调强度 4–40）"
                } else {
                    "打码强度（滚轮调强度 4–40 · 选中方框实时生效）"
                };
                let mut readout_btn = ToolbarButton::new_text(
                    PhysicalRect::new(px_cur, py_ctrl, eff_readout_w, ctrl_h),
                    style.primary_param_short_text(),
                    readout_tip,
                    ToolbarCommand::PrimaryParamPill,
                    false,
                );
                readout_btn.is_mono_pill = true;
                layout.buttons.push(readout_btn);
                px_cur += eff_readout_w as i32;

                // Group 4 — Curated Color Swatches when `纯色` redaction fill is active
                if show_palette {
                    layout.style_dividers.push(px_cur + div_slot / 2);
                    px_cur += div_slot;
                    let active_col = style.current_color();
                    let sw_y = pop_y + ((pop_h_px as i32 - sw_w as i32) / 2);
                    for &col in palette {
                        let mut b = ToolbarButton::new_text(
                            PhysicalRect::new(px_cur, sw_y, sw_w, sw_w),
                            "",
                            "选择纯色遮挡颜色（按 C 吸取屏幕像素色）",
                            ToolbarCommand::PickColor(col),
                            col == active_col,
                        );
                        b.swatch_color = Some(col);
                        layout.buttons.push(b);
                        px_cur += sw_w as i32 + sw_gap;
                    }
                }
            } else {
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
                    PhysicalRect::new(px_cur, py_ctrl, eff_readout_w, ctrl_h),
                    style.primary_param_short_text(),
                    "当前参数（滚动鼠标滚轮微调 · Ctrl+滚轮调透明度/强度）",
                    ToolbarCommand::PrimaryParamPill,
                    false,
                );
                readout_btn.is_mono_pill = true;
                layout.buttons.push(readout_btn);
                px_cur += eff_readout_w as i32;
                layout.style_dividers.push(px_cur + div_slot / 2);
                px_cur += div_slot;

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
                    let div_start = px_cur - ctrl_gap;
                    layout.style_dividers.push(div_start + div_slot / 2);
                    px_cur = div_start + div_slot;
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
        }

        // ====================================================================
        // 4. WinDeck Liquid Glass `···` Overflow Popover Grid + Bottom Quick-Control Strip
        //    - All `InMoreMenu` modules as crisp large icon + Chinese label tiles!
        //    - Footer strip: `图标大小  [ − ]  22px  [ + ]`  |  `⚙ 定制模块`
        // ====================================================================
        if params.show_secondary {
            let sec_min_x = monitor_bounds.left() + px(6.0);
            let sec_max_x = (monitor_bounds.right() - more_pop_w as i32 - px(6.0)).max(sec_min_x);
            let sec_x = (bar_x + primary_w as i32 - more_pop_w as i32).clamp(sec_min_x, sec_max_x);
            let (sec_y, more_above) = if flipped_above {
                let y = (cursor_y_up - more_pop_h as i32).max(monitor_bounds.top() + px(6.0));
                (y, true)
            } else if cursor_y_down + more_pop_h as i32 <= monitor_bounds.bottom() - px(6.0) {
                (cursor_y_down, false)
            } else {
                let y = (bar_y - more_pop_h as i32 - row_gap).max(monitor_bounds.top() + px(6.0));
                (y, true)
            };
            let sec_bar = PhysicalRect::new(sec_x, sec_y, more_pop_w, more_pop_h);
            layout.secondary_bar = Some(sec_bar);
            layout.more_popover = Some(sec_bar);
            layout.more_popover_above_primary = more_above;
            layout.more_popover_caret_x = Some(more_btn_center_x.clamp(
                sec_bar.left() + px(16.0),
                sec_bar.right() - px(16.0),
            ));

            // 4a. Grid tiles for every `InMoreMenu` module
            if more_cols > 0 {
                // Center grid horizontally if footer forced popover slightly wider than grid
                let inner_w = more_pop_w.saturating_sub((more_pad_x * 2) as u32);
                let grid_start_x =
                    sec_x + more_pad_x + ((inner_w.saturating_sub(grid_w)) as i32 / 2);
                let grid_start_y = sec_y + more_pad_y;

                for (i, sp) in more_specs.iter().enumerate() {
                    let row = i / more_cols;
                    let col = i % more_cols;
                    let tx = grid_start_x + (col as i32) * (tile_w as i32 + tile_gap_x);
                    let ty = grid_start_y + (row as i32) * (tile_h as i32 + tile_gap_y);
                    let mut btn = ToolbarButton::new_icon(
                        PhysicalRect::new(tx, ty, tile_w, tile_h),
                        sp.icon,
                        sp.id.short_label_zh(),
                        sp.tooltip,
                        sp.command,
                        sp.active,
                        sp.enabled,
                    );
                    btn.is_tile_button = true;
                    btn.closes_more_popover = true;
                    btn.accent = sp.accent;
                    btn.is_danger_hover = sp.id == ToolbarModuleId::Close;
                    btn.module_id = Some(sp.id);
                    layout.buttons.push(btn);
                }
            }

            // 4b. Footer hairline divider + quick-control strip (`图标大小 [−] 22px [+]  ⚙ 定制模块`)
            let footer_y = if more_rows > 0 {
                let div_y = sec_y + more_pad_y + grid_h as i32 + footer_div_gap / 2;
                layout.more_popover_footer_divider_y = Some(div_y);
                sec_y + more_pad_y + grid_h as i32 + footer_div_gap
            } else {
                sec_y + more_pad_y
            };

            let ctrl_pill_h = u((26.0 * chrome_scale).clamp(24.0, 34.0).round());
            let ctrl_y = footer_y + ((footer_h as i32 - ctrl_pill_h as i32) / 2);
            let mut fx = sec_x + more_pad_x;

            let lbl_w = u((54.0 * chrome_scale).clamp(50.0, 74.0).round());
            layout.more_popover_size_label_rect =
                Some(PhysicalRect::new(fx, ctrl_y, lbl_w, ctrl_pill_h));
            fx += lbl_w as i32 + px(6.0);

            let step_w = u((28.0 * chrome_scale).clamp(26.0, 36.0).round());
            let cur_icon_u8 = icon_px.round() as u8;
            let mut minus_btn = ToolbarButton::new_text(
                PhysicalRect::new(fx, ctrl_y, step_w, ctrl_pill_h),
                "−",
                "缩小工具栏图标 (-2px)",
                ToolbarCommand::AdjustToolbarIconSize(-2),
                false,
            );
            minus_btn.enabled = cur_icon_u8 > ToolbarModulesConfig::MIN_ICON_SIZE_PX;
            minus_btn.is_mono_pill = true;
            layout.buttons.push(minus_btn);
            fx += step_w as i32 + px(4.0);

            let val_w = u((46.0 * chrome_scale).clamp(42.0, 62.0).round());
            layout.more_popover_size_value_rect =
                Some(PhysicalRect::new(fx, ctrl_y, val_w, ctrl_pill_h));
            fx += val_w as i32 + px(4.0);

            let mut plus_btn = ToolbarButton::new_text(
                PhysicalRect::new(fx, ctrl_y, step_w, ctrl_pill_h),
                "+",
                "放大工具栏图标 (+2px)",
                ToolbarCommand::AdjustToolbarIconSize(2),
                false,
            );
            plus_btn.enabled = cur_icon_u8 < ToolbarModulesConfig::MAX_ICON_SIZE_PX;
            plus_btn.is_mono_pill = true;
            layout.buttons.push(plus_btn);

            // Right-aligned `⚙ 定制模块` button
            let cfg_w = u((96.0 * chrome_scale).clamp(90.0, 128.0).round());
            let cfg_x = (sec_bar.right() - more_pad_x - cfg_w as i32)
                .max(fx + step_w as i32 + px(8.0));
            let mut cfg_btn = ToolbarButton::new_icon(
                PhysicalRect::new(cfg_x, ctrl_y, cfg_w, ctrl_pill_h),
                ToolbarIconKind::SettingsGear,
                "定制模块",
                "打开液态玻璃设置自定义工具栏模块与排序",
                ToolbarCommand::OpenToolbarSettings,
                false,
                true,
            );
            cfg_btn.is_icon_label_pill = true;
            cfg_btn.closes_more_popover = true;
            layout.buttons.push(cfg_btn);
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
        self.hit_test_button(pt).map(|b| b.command)
    }

    pub fn hit_test_button(&self, pt: PhysicalPoint) -> Option<&ToolbarButton> {
        if self.info_bar_visible {
            for btn in &self.info_buttons {
                if btn.enabled && btn.bounds.contains(pt) {
                    return Some(btn);
                }
            }
        }
        if self.visible {
            for btn in &self.buttons {
                if btn.enabled && btn.bounds.contains(pt) {
                    return Some(btn);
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

        // 3. Subtle upper-rim glass specular sheen (stays neatly inside the top bevel on tall cards!)
        let panel_h = (rect.bottom - rect.top).max(1.0);
        let is_tall_card = panel_h > 90.0 * s;
        let sheen_h = if is_tall_card {
            (11.0 * s).min(panel_h * 0.25)
        } else {
            (panel_h * 0.46).max(6.0)
        };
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
        d2d.FillRoundedRectangle(
            &sheen_rr,
            cache.brush(sheen, opacity_mult * if is_tall_card { 0.55 } else { 1.0 }),
        );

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

/// Retrieve or build once a canonical `0..16` unit-space `ID2D1PathGeometry` for complex vector
/// toolbar icons, eliminating per-frame `CreatePathGeometry` COM allocations at ANY icon size!
fn get_or_build_unit_icon_path(
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
    icon: ToolbarIconKind,
) -> Option<ID2D1PathGeometry> {
    let key = icon as u8;
    if let Some(p) = cache.toolbar_icon_paths.get(&key) {
        return Some(p.clone());
    }
    let path = unsafe { factory.CreatePathGeometry().ok()? };
    let sink = unsafe { path.Open().ok()? };
    let p = |x: f32, y: f32| d2d_pt!(x, y);
    let built = unsafe {
        match icon {
            ToolbarIconKind::ToolPencil => {
                sink.BeginFigure(p(2.5, 13.5), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(4.5, 9.5));
                sink.AddLine(p(11.2, 2.8));
                sink.AddLine(p(13.2, 4.8));
                sink.AddLine(p(6.5, 11.5));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                true
            }
            ToolbarIconKind::ToolHighlighter => {
                sink.BeginFigure(p(4.0, 11.2), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(9.8, 3.0));
                sink.AddLine(p(13.0, 5.4));
                sink.AddLine(p(7.2, 11.8));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                true
            }
            ToolbarIconKind::ToolAutoMosaic => {
                sink.BeginFigure(p(8.0, 2.0), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(13.2, 4.2));
                sink.AddLine(p(12.6, 9.4));
                sink.AddLine(p(8.0, 14.0));
                sink.AddLine(p(3.4, 9.4));
                sink.AddLine(p(2.8, 4.2));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                true
            }
            ToolbarIconKind::ToolEraser => {
                sink.BeginFigure(p(4.0, 12.8), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(8.8, 12.8));
                sink.AddLine(p(13.6, 8.0));
                sink.AddLine(p(9.6, 4.0));
                sink.AddLine(p(2.8, 10.8));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                true
            }
            ToolbarIconKind::Undo => {
                sink.BeginFigure(p(3.6, 6.4), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(10.0, 6.4));
                sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                    point: p(10.0, 12.6),
                    size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                        width: 3.1,
                        height: 3.1,
                    },
                    rotationAngle: 0.0,
                    sweepDirection:
                        windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                });
                sink.AddLine(p(7.2, 12.6));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                true
            }
            ToolbarIconKind::Redo => {
                sink.BeginFigure(p(12.4, 6.4), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(6.0, 6.4));
                sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                    point: p(6.0, 12.6),
                    size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                        width: 3.1,
                        height: 3.1,
                    },
                    rotationAngle: 0.0,
                    sweepDirection:
                        windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                });
                sink.AddLine(p(8.8, 12.6));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                true
            }
            ToolbarIconKind::Refresh => {
                sink.BeginFigure(p(12.8, 7.2), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                    point: p(11.6, 11.8),
                    size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                        width: 4.8,
                        height: 4.8,
                    },
                    rotationAngle: 0.0,
                    sweepDirection:
                        windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_LARGE,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                true
            }
            ToolbarIconKind::CornerRadius => {
                sink.BeginFigure(p(3.5, 13.0), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(3.5, 7.5));
                sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                    point: p(7.5, 3.5),
                    size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                        width: 4.0,
                        height: 4.0,
                    },
                    rotationAngle: 0.0,
                    sweepDirection:
                        windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                });
                sink.AddLine(p(13.0, 3.5));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                true
            }
            ToolbarIconKind::DocumentOcr => {
                sink.BeginFigure(p(3.4, 2.2), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(9.6, 2.2));
                sink.AddLine(p(12.8, 5.4));
                sink.AddLine(p(12.8, 13.8));
                sink.AddLine(p(3.4, 13.8));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                true
            }
            ToolbarIconKind::FormulaOcr => {
                // Crisp Sigma (Σ) mathematical formula glyph
                sink.BeginFigure(p(12.4, 4.2), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p(12.4, 2.8));
                sink.AddLine(p(3.6, 2.8));
                sink.AddLine(p(8.6, 8.0));
                sink.AddLine(p(3.6, 13.2));
                sink.AddLine(p(12.4, 13.2));
                sink.AddLine(p(12.4, 11.8));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                true
            }
            _ => false,
        }
    };
    let _ = unsafe { sink.Close() };
    if built {
        let base_path: ID2D1PathGeometry = path.into();
        cache.toolbar_icon_paths.insert(key, base_path.clone());
        Some(base_path)
    } else {
        None
    }
}

/// Draw a cached canonical `0..16` icon path scaled to `(ox, oy, u)` with crisp stroke width `sw_phys`.
#[inline]
unsafe fn draw_cached_unit_icon_path(
    d2d: &ID2D1DeviceContext,
    path: &ID2D1PathGeometry,
    ox: f32,
    oy: f32,
    u: f32,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    sw_phys: f32,
    ss: Option<&ID2D1StrokeStyle>,
) {
    let xf = mat_mul(mat_scale_around(u, u, 0.0, 0.0), mat_translate(ox, oy));
    let xf_d2d = crate::gpu_annot::to_d2d_mat!(xf);
    let id_d2d = crate::gpu_annot::to_d2d_mat!(crate::gpu_annot::mat_identity());
    unsafe {
        d2d.SetTransform(&xf_d2d);
        d2d.DrawGeometry(path, brush, (sw_phys / u.max(0.25)).max(0.8), ss);
        d2d.SetTransform(&id_d2d);
    }
}

/// Render a razor-sharp pure Direct2D monochrome vector icon scaled cleanly to `icon_px_dip`
/// (`16..=36 DIP` on primary toolbar & popover tiles!) centered inside `btn_rect`.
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
    icon_px_dip: f32,
) {
    let s = dpi_scale.clamp(1.0, 3.0);
    let min_cell = (btn_rect.right - btn_rect.left)
        .min(btn_rect.bottom - btn_rect.top)
        .max(12.0);
    let desired_px = icon_px_dip.clamp(12.0, 36.0) * s;
    let side = desired_px.min(min_cell * 0.80).max(12.0 * s);
    let ox = (btn_rect.left + btn_rect.right - side) * 0.5;
    let oy = (btn_rect.top + btn_rect.bottom - side) * 0.5;
    let u = side / 16.0;
    let pt = |x: f32, y: f32| d2d_pt!(ox + x * u, oy + y * u);
    // Crisp proportional stroke width: `(icon_px / 13.0).clamp(1.35, 2.5)` DIP!
    let eff_dip = side / s;
    let sw = (eff_dip / 13.0).clamp(1.35, 2.5) * s;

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
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw * 0.94, ss);
                }
            }
            ToolbarIconKind::ToolHighlighter => {
                d2d.DrawLine(
                    pt(2.5, 13.5),
                    pt(13.5, 13.5),
                    cache.brush(color, alpha_mult * 0.42),
                    2.5 * u,
                    ss,
                );
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw * 0.94, ss);
                }
            }
            ToolbarIconKind::ToolMosaic => {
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
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw * 0.94, ss);
                }
                let b3 = cache.brush(color, alpha_mult);
                for (rx, ry) in [(5.5, 5.8), (8.2, 8.2)] {
                    let r = D2D_RECT_F {
                        left: ox + rx * u,
                        top: oy + ry * u,
                        right: ox + (rx + 2.4) * u,
                        bottom: oy + (ry + 2.4) * u,
                    };
                    d2d.FillRectangle(&r, b3);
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
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw * 0.94, ss);
                }
                let b3 = cache.brush(color, alpha_mult);
                d2d.DrawLine(pt(6.2, 7.4), pt(10.2, 11.4), b3, sw * 0.85, ss);
                d2d.DrawLine(pt(2.5, 13.2), pt(13.5, 13.2), b3, sw * 0.8, ss);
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
                d2d.DrawRoundedRectangle(
                    &frame,
                    cache.brush(color, alpha_mult * 0.55),
                    sw * 0.85,
                    dash.as_deref(),
                );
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
                d2d.DrawLine(pt(2.5, 7.5), pt(7.5, 2.5), b, sw, ss);
                d2d.DrawLine(pt(4.5, 12.5), pt(12.5, 4.5), b, sw, ss);
                d2d.DrawLine(pt(8.5, 13.5), pt(13.5, 8.5), b, sw, ss);
            }
            ToolbarIconKind::Undo => {
                d2d.DrawLine(pt(3.2, 6.4), pt(6.4, 3.4), b, sw, ss);
                d2d.DrawLine(pt(3.2, 6.4), pt(6.4, 9.4), b, sw, ss);
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw, ss);
                }
            }
            ToolbarIconKind::Redo => {
                d2d.DrawLine(pt(12.8, 6.4), pt(9.6, 3.4), b, sw, ss);
                d2d.DrawLine(pt(12.8, 6.4), pt(9.6, 9.4), b, sw, ss);
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw, ss);
                }
            }
            ToolbarIconKind::ClearAnnotations => {
                // Crisp modern trash bin with top handle & vertical ribs
                d2d.DrawLine(pt(2.6, 4.4), pt(13.4, 4.4), b, sw, ss);
                d2d.DrawLine(pt(6.2, 2.4), pt(9.8, 2.4), b, sw, ss);
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 4.0 * u,
                        top: oy + 4.4 * u,
                        right: ox + 12.0 * u,
                        bottom: oy + 13.6 * u,
                    },
                    radiusX: 1.4 * u,
                    radiusY: 1.4 * u,
                };
                d2d.DrawRoundedRectangle(&body, b, sw * 0.94, ss);
                d2d.DrawLine(pt(6.6, 7.0), pt(6.6, 11.2), b, sw * 0.85, ss);
                d2d.DrawLine(pt(9.4, 7.0), pt(9.4, 11.2), b, sw * 0.85, ss);
            }
            ToolbarIconKind::Ocr => {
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
            ToolbarIconKind::Translate => {
                // Crisp bilingual `文` + `A` translation emblem
                d2d.DrawLine(pt(2.4, 4.4), pt(8.4, 4.4), b, sw * 0.92, ss);
                d2d.DrawLine(pt(5.4, 2.6), pt(5.4, 4.4), b, sw * 0.92, ss);
                d2d.DrawLine(pt(7.2, 4.4), pt(3.2, 10.6), b, sw * 0.9, ss);
                d2d.DrawLine(pt(3.8, 5.8), pt(7.8, 10.4), b, sw * 0.9, ss);
                // Crisp `A` on lower-right
                d2d.DrawLine(pt(8.6, 13.4), pt(11.2, 6.6), b, sw * 0.94, ss);
                d2d.DrawLine(pt(13.8, 13.4), pt(11.2, 6.6), b, sw * 0.94, ss);
                d2d.DrawLine(pt(9.5, 11.2), pt(12.9, 11.2), b, sw * 0.85, ss);
            }
            ToolbarIconKind::TableOcr => {
                // Rounded 3x3 spreadsheet grid with header bar
                let frame = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.2 * u,
                        top: oy + 2.6 * u,
                        right: ox + 13.8 * u,
                        bottom: oy + 13.4 * u,
                    },
                    radiusX: 1.8 * u,
                    radiusY: 1.8 * u,
                };
                d2d.DrawRoundedRectangle(&frame, b, sw * 0.95, ss);
                d2d.DrawLine(pt(2.4, 6.2), pt(13.6, 6.2), b, sw * 0.9, ss);
                d2d.DrawLine(pt(2.4, 9.8), pt(13.6, 9.8), b, sw * 0.82, ss);
                d2d.DrawLine(pt(6.2, 6.2), pt(6.2, 13.2), b, sw * 0.82, ss);
                d2d.DrawLine(pt(10.0, 6.2), pt(10.0, 13.2), b, sw * 0.82, ss);
            }
            ToolbarIconKind::FormulaOcr => {
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw, ss);
                }
            }
            ToolbarIconKind::DocumentOcr => {
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw * 0.94, ss);
                }
                let b3 = cache.brush(color, alpha_mult);
                d2d.DrawLine(pt(9.6, 2.4), pt(9.6, 5.4), b3, sw * 0.85, ss);
                d2d.DrawLine(pt(9.6, 5.4), pt(12.6, 5.4), b3, sw * 0.85, ss);
                d2d.DrawLine(pt(5.4, 8.2), pt(10.6, 8.2), b3, sw * 0.85, ss);
                d2d.DrawLine(pt(5.4, 10.8), pt(9.4, 10.8), b3, sw * 0.85, ss);
            }
            ToolbarIconKind::QrCode => {
                // Three QR finder corner squares + crisp data blocks
                for (fx, fy) in [(2.4, 2.4), (9.4, 2.4), (2.4, 9.4)] {
                    let r = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: ox + fx * u,
                            top: oy + fy * u,
                            right: ox + (fx + 4.2) * u,
                            bottom: oy + (fy + 4.2) * u,
                        },
                        radiusX: 0.7 * u,
                        radiusY: 0.7 * u,
                    };
                    d2d.DrawRoundedRectangle(&r, b, sw * 0.88, ss);
                }
                for (dx, dy) in [(9.6, 9.6), (12.0, 9.6), (9.6, 12.0), (12.0, 12.0)] {
                    let sq = D2D_RECT_F {
                        left: ox + dx * u,
                        top: oy + dy * u,
                        right: ox + (dx + 1.6) * u,
                        bottom: oy + (dy + 1.6) * u,
                    };
                    d2d.FillRectangle(&sq, b);
                }
            }
            ToolbarIconKind::LongShot => {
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
            ToolbarIconKind::Stitch => {
                // Two stacked rounded frames joined vertically (Multi-image Stitch)
                let top_r = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.8 * u,
                        top: oy + 2.2 * u,
                        right: ox + 13.2 * u,
                        bottom: oy + 7.2 * u,
                    },
                    radiusX: 1.4 * u,
                    radiusY: 1.4 * u,
                };
                let bot_r = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.8 * u,
                        top: oy + 8.8 * u,
                        right: ox + 13.2 * u,
                        bottom: oy + 13.8 * u,
                    },
                    radiusX: 1.4 * u,
                    radiusY: 1.4 * u,
                };
                d2d.DrawRoundedRectangle(&top_r, b, sw * 0.92, ss);
                d2d.DrawRoundedRectangle(&bot_r, b, sw * 0.92, ss);
                d2d.DrawLine(pt(6.2, 7.2), pt(6.2, 8.8), b, sw * 0.88, ss);
                d2d.DrawLine(pt(9.8, 7.2), pt(9.8, 8.8), b, sw * 0.88, ss);
            }
            ToolbarIconKind::LiveWindowPin => {
                // App window frame with titlebar dots + live indicator dot
                let win = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.2 * u,
                        top: oy + 2.8 * u,
                        right: ox + 13.8 * u,
                        bottom: oy + 13.2 * u,
                    },
                    radiusX: 1.8 * u,
                    radiusY: 1.8 * u,
                };
                d2d.DrawRoundedRectangle(&win, b, sw * 0.94, ss);
                d2d.DrawLine(pt(2.4, 5.8), pt(13.6, 5.8), b, sw * 0.82, ss);
                let live_dot = D2D1_ELLIPSE {
                    point: pt(10.6, 9.6),
                    radiusX: 1.8 * u,
                    radiusY: 1.8 * u,
                };
                d2d.FillEllipse(&live_dot, cache.brush(RgbaColor::rgb(52, 199, 89), alpha_mult));
            }
            ToolbarIconKind::Print => {
                // Crisp modern printer with top feed + bottom output tray
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.4 * u,
                        top: oy + 5.8 * u,
                        right: ox + 13.6 * u,
                        bottom: oy + 11.2 * u,
                    },
                    radiusX: 1.6 * u,
                    radiusY: 1.6 * u,
                };
                d2d.DrawRoundedRectangle(&body, b, sw * 0.92, ss);
                let top_paper = D2D_RECT_F {
                    left: ox + 4.8 * u,
                    top: oy + 2.4 * u,
                    right: ox + 11.2 * u,
                    bottom: oy + 5.8 * u,
                };
                d2d.DrawRectangle(&top_paper, b, sw * 0.85, ss);
                let bot_paper = D2D_RECT_F {
                    left: ox + 4.8 * u,
                    top: oy + 9.4 * u,
                    right: ox + 11.2 * u,
                    bottom: oy + 13.6 * u,
                };
                d2d.DrawRectangle(&bot_paper, b, sw * 0.85, ss);
            }
            ToolbarIconKind::MoreDrawer => {
                for cx_dot in [3.8, 8.0, 12.2] {
                    let dot = D2D1_ELLIPSE {
                        point: pt(cx_dot, 8.0),
                        radiusX: 1.45 * u,
                        radiusY: 1.45 * u,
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
                d2d.DrawLine(pt(9.5, 2.6), pt(13.4, 6.5), b, sw, ss);
                d2d.DrawLine(pt(10.5, 3.6), pt(6.5, 7.6), b, sw, ss);
                d2d.DrawLine(pt(12.4, 5.5), pt(8.4, 9.5), b, sw, ss);
                d2d.DrawLine(pt(5.2, 6.4), pt(9.6, 10.8), b, sw, ss);
                d2d.DrawLine(pt(6.8, 9.2), pt(2.8, 13.2), b, sw, ss);
            }
            ToolbarIconKind::Close => {
                d2d.DrawLine(pt(3.8, 3.8), pt(12.2, 12.2), b, sw * 1.18, ss);
                d2d.DrawLine(pt(12.2, 3.8), pt(3.8, 12.2), b, sw * 1.18, ss);
            }
            ToolbarIconKind::CopyCheck => {
                d2d.DrawLine(pt(3.0, 8.4), pt(6.6, 12.0), b, sw * 1.25, ss);
                d2d.DrawLine(pt(6.6, 12.0), pt(13.2, 4.4), b, sw * 1.25, ss);
            }
            ToolbarIconKind::Refresh => {
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw * 0.92, ss);
                }
                let b3 = cache.brush(color, alpha_mult);
                d2d.DrawLine(pt(12.8, 3.6), pt(12.8, 7.4), b3, sw * 0.92, ss);
                d2d.DrawLine(pt(9.2, 7.4), pt(12.8, 7.4), b3, sw * 0.92, ss);
            }
            ToolbarIconKind::CornerRadius => {
                if let Some(path) = get_or_build_unit_icon_path(factory, cache, icon) {
                    let b2 = cache.brush(color, alpha_mult);
                    draw_cached_unit_icon_path(d2d, &path, ox, oy, u, b2, sw, ss);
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
            ToolbarIconKind::SettingsGear => {
                // Crisp precision 8-tooth settings gear (center ring + 8 radial teeth)
                let ring = D2D1_ELLIPSE {
                    point: pt(8.0, 8.0),
                    radiusX: 4.2 * u,
                    radiusY: 4.2 * u,
                };
                d2d.DrawEllipse(&ring, b, sw * 0.95, ss);
                let hub = D2D1_ELLIPSE {
                    point: pt(8.0, 8.0),
                    radiusX: 1.7 * u,
                    radiusY: 1.7 * u,
                };
                d2d.DrawEllipse(&hub, b, sw * 0.85, ss);
                for k in 0..8 {
                    let ang = (k as f32) * std::f32::consts::FRAC_PI_4;
                    let (sa, ca) = ang.sin_cos();
                    let p0 = pt(8.0 + ca * 4.3, 8.0 + sa * 4.3);
                    let p1 = pt(8.0 + ca * 6.2, 8.0 + sa * 6.2);
                    d2d.DrawLine(p0, p1, b, sw * 1.05, ss);
                }
            }
            ToolbarIconKind::MosaicBrush => {
                // Crisp paint brush handle + soft rounded bristle head + brush stroke dab
                d2d.DrawLine(pt(13.2, 2.8), pt(7.8, 8.2), b, sw * 1.15, ss);
                // Ferrule collar
                d2d.DrawLine(pt(6.6, 7.0), pt(9.0, 9.4), b, sw * 0.9, ss);
                // Rounded brush bristle tip
                let tip = D2D1_ELLIPSE {
                    point: pt(5.3, 10.6),
                    radiusX: 2.3 * u,
                    radiusY: 2.1 * u,
                };
                d2d.FillEllipse(&tip, cache.brush(color, alpha_mult * 0.88));
                // Tapered bottom-left paint swoop
                d2d.DrawLine(pt(3.8, 12.2), pt(2.2, 13.4), b, sw * 0.95, ss);
                // Subtle mosaic dab dots along lower-right
                for (dx, dy) in [(9.8, 12.6), (12.6, 12.6)] {
                    let d = D2D1_ELLIPSE {
                        point: pt(dx, dy),
                        radiusX: 0.95 * u,
                        radiusY: 0.95 * u,
                    };
                    d2d.FillEllipse(&d, cache.brush(color, alpha_mult * 0.65));
                }
            }
            ToolbarIconKind::MosaicRect => {
                // Crisp dashed selection rectangle + 2x2 interior mosaic blocks
                let dash = cache.get_ui_dash_style(factory, 2.2, 1.8);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.0 * u,
                        top: oy + 2.6 * u,
                        right: ox + 14.0 * u,
                        bottom: oy + 13.4 * u,
                    },
                    radiusX: 1.8 * u,
                    radiusY: 1.8 * u,
                };
                d2d.DrawRoundedRectangle(
                    &rr,
                    cache.brush(color, alpha_mult),
                    sw * 0.94,
                    dash.as_deref(),
                );
                let mb = cache.brush(color, alpha_mult * 0.85);
                for (rx, ry) in [(5.0, 5.2), (8.2, 5.2), (5.0, 8.2), (8.2, 8.2)] {
                    let filled = (rx < 7.0) == (ry < 7.0);
                    let cell = D2D_RECT_F {
                        left: ox + rx * u,
                        top: oy + ry * u,
                        right: ox + (rx + 2.8) * u,
                        bottom: oy + (ry + 2.8) * u,
                    };
                    if filled {
                        d2d.FillRectangle(&cell, mb);
                    } else {
                        d2d.FillRectangle(&cell, cache.brush(color, alpha_mult * 0.28));
                    }
                }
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
    let s = dpi_scale.clamp(1.0, 3.0);
    let op = toolbar_opacity.clamp(0.12, 1.0);
    let icon_px = if layout.icon_size_px >= 12.0 {
        layout.icon_size_px.clamp(16.0, 36.0)
    } else {
        ToolbarModulesConfig::DEFAULT_ICON_SIZE_PX as f32
    };
    let chrome_scale = (icon_px / 22.0).clamp(0.84, 1.38);
    let text_col = if dark {
        RgbaColor::rgb(242, 245, 250)
    } else {
        RgbaColor::rgb(22, 26, 36)
    };
    let muted_col = if dark {
        RgbaColor::rgb(166, 176, 196)
    } else {
        RgbaColor::rgb(96, 108, 128)
    };
    let hover_col = if dark {
        RgbaColor::rgba(255, 255, 255, 26)
    } else {
        RgbaColor::rgba(15, 23, 42, 18)
    };
    let tile_bg = if dark {
        RgbaColor::rgba(255, 255, 255, 11)
    } else {
        RgbaColor::rgba(15, 23, 42, 8)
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

    let ui_font_sz = (11.5 * chrome_scale * s).clamp(10.0, 30.0);
    let tile_font_sz = ((10.5 + (icon_px - 16.0) * 0.14).clamp(10.5, 13.5) * s).clamp(10.0, 28.0);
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
    let Some(tile_fmt) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        tile_font_sz,
        DWRITE_FONT_WEIGHT_MEDIUM,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) else {
        return;
    };
    let Some(lead_muted_fmt) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        (11.0 * chrome_scale * s).clamp(10.0, 26.0),
        DWRITE_FONT_WEIGHT_MEDIUM,
        false,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) else {
        return;
    };
    let Some(info_fmt) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        (11.0 * s).clamp(10.0, 26.0),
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
        (11.0 * chrome_scale * s).clamp(10.0, 28.0),
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) else {
        return;
    };
    let Some(info_mono_fmt) = cache.get_text_format(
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
                draw_toolbar_icon_d2d(d2d, factory, dwrite, cache, r, icon, fg_col, 1.0, s, 14.5);
            } else {
                let fmt = if btn.is_mono_pill { &info_mono_fmt } else { &info_fmt };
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

    // 2. Modular Resizable Primary Toolbar, Anchored Style Sub-Toolbar (+ Caret),
    //    and `···` Liquid Glass Overflow Popover Grid (+ Caret + Footer Quick-Control Strip!)
    if layout.visible {
        if layout.primary_bar.intersects(mon_bounds) {
            let pr = to_local_rect(layout.primary_bar, mon_origin);
            let bar_r = (((pr.bottom - pr.top) / s) * 0.28).clamp(10.0, 16.0) * s;
            draw_liquid_glass_panel(d2d, cache, pr, bar_r, s, dark, op);
            // Subtle vertical hairline dividers between modular zones
            let div_inset = ((pr.bottom - pr.top) * 0.22).max(8.0 * s);
            let div_top = pr.top + div_inset;
            let div_bot = pr.bottom - div_inset;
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
                draw_liquid_glass_panel(d2d, cache, sr, 13.0 * s, s, dark, op);

                // Pointer caret anchoring `···` Popover cleanly to the `···` button (when directly adjacent)
                if layout.style_popover.is_none() {
                    if let Some(cx_world) = layout.more_popover_caret_x {
                        let cx = (cx_world - mon_origin.x) as f32;
                        let cw = 6.5 * s;
                        let ch = 6.0 * s;
                        let (base_y, tip_y) = if layout.more_popover_above_primary {
                            (sr.bottom - 0.5, sr.bottom + ch)
                        } else {
                            (sr.top + 0.5, sr.top - ch)
                        };
                        if let Ok(path) = unsafe { factory.CreatePathGeometry() } {
                            if let Ok(sink) = unsafe { path.Open() } {
                                unsafe {
                                    sink.BeginFigure(
                                        d2d_pt!(cx - cw, base_y),
                                        D2D1_FIGURE_BEGIN_FILLED,
                                    );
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

                // Hairline divider separating tile grid from footer quick-control strip
                if let Some(div_y_world) = layout.more_popover_footer_divider_y {
                    let ly = (div_y_world - mon_origin.y) as f32 + 0.5;
                    unsafe {
                        d2d.DrawLine(
                            d2d_pt!(sr.left + 12.0 * s, ly),
                            d2d_pt!(sr.right - 12.0 * s, ly),
                            cache.brush(divider_col, op),
                            1.0,
                            None,
                        );
                    }
                }

                // Footer label `"图标大小"` + recessed `22px` live readout pill
                if let Some(lbl_r) = layout.more_popover_size_label_rect {
                    let lr = to_local_rect(lbl_r, mon_origin);
                    cache.draw_text_cached(d2d, "图标大小", &lead_muted_fmt, &lr, muted_col, op);
                }
                if let Some(val_r) = layout.more_popover_size_value_rect {
                    let vr = to_local_rect(val_r, mon_origin);
                    let vrr = D2D1_ROUNDED_RECT {
                        rect: vr,
                        radiusX: 6.0 * s,
                        radiusY: 6.0 * s,
                    };
                    unsafe {
                        d2d.FillRoundedRectangle(&vrr, cache.brush(pill_recess, op));
                        d2d.DrawRoundedRectangle(&vrr, cache.brush(divider_col, op), 1.0, None);
                    }
                    let txt = format!("{}px", icon_px.round() as u8);
                    cache.draw_text_cached(d2d, &txt, &mono_fmt, &vr, text_col, op);
                }
            }
        }

        if let Some(pop) = layout.style_popover {
            if pop.intersects(mon_bounds) {
                let pr = to_local_rect(pop, mon_origin);
                draw_liquid_glass_panel(d2d, cache, pr, 10.0 * s, s, dark, op);

                // Recessed Liquid Glass segmented-control tracks (e.g., Mosaic Shape & Effect groups)
                let seg_track_bg = if dark {
                    RgbaColor::rgba(0, 0, 0, 72)
                } else {
                    RgbaColor::rgba(15, 23, 42, 16)
                };
                let seg_track_rim = if dark {
                    RgbaColor::rgba(255, 255, 255, 26)
                } else {
                    RgbaColor::rgba(15, 23, 42, 22)
                };
                for &track in &layout.style_segment_tracks {
                    if !track.intersects(mon_bounds) {
                        continue;
                    }
                    let tr = to_local_rect(track, mon_origin);
                    let trr = D2D1_ROUNDED_RECT {
                        rect: tr,
                        radiusX: (8.5 * chrome_scale).clamp(7.0, 12.0) * s,
                        radiusY: (8.5 * chrome_scale).clamp(7.0, 12.0) * s,
                    };
                    unsafe {
                        d2d.FillRoundedRectangle(&trr, cache.brush(seg_track_bg, op));
                        d2d.DrawRoundedRectangle(&trr, cache.brush(seg_track_rim, op), 1.0, None);
                    }
                }

                // Crisp 1px vertical hairline dividers between Style Sub-Toolbar sections
                let div_inset = ((pr.bottom - pr.top) * 0.24).max(7.0 * s);
                let div_top = pr.top + div_inset;
                let div_bot = pr.bottom - div_inset;
                let sdb = cache.brush(divider_col, op);
                for &dx in &layout.style_dividers {
                    let lx = (dx - mon_origin.x) as f32 + 0.5;
                    unsafe {
                        d2d.DrawLine(d2d_pt!(lx, div_top), d2d_pt!(lx, div_bot), sdb, 1.0, None);
                    }
                }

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

            // C. `···` Popover Large Icon + Chinese Label Tile Button
            if btn.is_tile_button {
                let trr = D2D1_ROUNDED_RECT {
                    rect: r,
                    radiusX: 9.0 * s,
                    radiusY: 9.0 * s,
                };
                unsafe {
                    if btn.is_danger_hover {
                        if hovered {
                            let hover_red = if dark {
                                RgbaColor::rgb(255, 69, 58)
                            } else {
                                RgbaColor::rgb(232, 17, 35)
                            };
                            d2d.FillRoundedRectangle(&trr, cache.brush(hover_red, op));
                        } else {
                            d2d.FillRoundedRectangle(
                                &trr,
                                cache.brush(RgbaColor::rgba(255, 86, 78, 36), op),
                            );
                            d2d.DrawRoundedRectangle(
                                &trr,
                                cache.brush(RgbaColor::rgba(255, 86, 78, 87), op),
                                1.0,
                                None,
                            );
                        }
                    } else if btn.active {
                        d2d.FillRoundedRectangle(&trr, cache.brush(active_soft, op));
                        d2d.DrawRoundedRectangle(&trr, cache.brush(accent, op * 0.88), 1.1, None);
                    } else if hovered {
                        d2d.FillRoundedRectangle(&trr, cache.brush(hover_col, op));
                        d2d.DrawRoundedRectangle(
                            &trr,
                            cache.brush(
                                if dark {
                                    RgbaColor::rgba(255, 255, 255, 58)
                                } else {
                                    RgbaColor::rgba(15, 23, 42, 42)
                                },
                                op,
                            ),
                            1.0,
                            None,
                        );
                    } else {
                        d2d.FillRoundedRectangle(&trr, cache.brush(tile_bg, op));
                    }
                }
                let fg_col = if btn.is_danger_hover {
                    if hovered {
                        RgbaColor::WHITE
                    } else if dark {
                        RgbaColor::rgb(255, 86, 78)
                    } else {
                        RgbaColor::rgb(209, 36, 47)
                    }
                } else if btn.active {
                    if dark { RgbaColor::WHITE } else { accent }
                } else if btn.enabled {
                    text_col
                } else {
                    RgbaColor::rgba(text_col.r, text_col.g, text_col.b, 95)
                };
                let label_col = if btn.is_danger_hover {
                    fg_col
                } else if btn.active {
                    fg_col
                } else if btn.enabled {
                    if dark {
                        RgbaColor::rgb(218, 224, 236)
                    } else {
                        RgbaColor::rgb(42, 50, 66)
                    }
                } else {
                    RgbaColor::rgba(text_col.r, text_col.g, text_col.b, 90)
                };
                let tile_h_f = (r.bottom - r.top).max(20.0);
                let icon_box = D2D_RECT_F {
                    left: r.left + 4.0 * s,
                    top: r.top + 5.0 * s,
                    right: r.right - 4.0 * s,
                    bottom: r.top + tile_h_f * 0.63,
                };
                let label_box = D2D_RECT_F {
                    left: r.left + 2.0 * s,
                    top: r.top + tile_h_f * 0.62,
                    right: r.right - 2.0 * s,
                    bottom: r.bottom - 3.0 * s,
                };
                if let Some(icon) = btn.icon_kind {
                    draw_toolbar_icon_d2d(
                        d2d,
                        factory,
                        dwrite,
                        cache,
                        icon_box,
                        icon,
                        fg_col,
                        op,
                        s,
                        icon_px.clamp(18.0, 30.0),
                    );
                }
                if !btn.label.is_empty() {
                    cache.draw_text_cached(d2d, &btn.label, &tile_fmt, &label_box, label_col, op);
                }
                continue;
            }

            // D. Icon + Text Horizontal Pill Button (e.g., `🖌 涂抹画笔`, `⬚ 拖动方框`, `⚙ 定制模块`)
            if btn.is_icon_label_pill {
                let rx = if btn.is_segment_item {
                    (6.5 * chrome_scale).clamp(5.5, 10.0) * s
                } else {
                    7.0 * s
                };
                let rr = D2D1_ROUNDED_RECT {
                    rect: r,
                    radiusX: rx,
                    radiusY: rx,
                };
                unsafe {
                    if btn.is_segment_item {
                        if btn.active {
                            let seg_fill = if dark {
                                RgbaColor::rgba(accent.r, accent.g, accent.b, 224)
                            } else {
                                RgbaColor::rgba(accent.r, accent.g, accent.b, 232)
                            };
                            d2d.FillRoundedRectangle(&rr, cache.brush(seg_fill, op));
                            // Subtle top specular highlight on active segment
                            d2d.DrawLine(
                                d2d_pt!(r.left + rx, r.top + 1.0),
                                d2d_pt!(r.right - rx, r.top + 1.0),
                                cache.brush(RgbaColor::rgba(255, 255, 255, 92), op),
                                1.0,
                                None,
                            );
                        } else if hovered {
                            d2d.FillRoundedRectangle(&rr, cache.brush(hover_col, op));
                        }
                    } else {
                        let bg = if hovered { active_soft } else { pill_recess };
                        let rim = if hovered { accent } else { divider_col };
                        d2d.FillRoundedRectangle(&rr, cache.brush(bg, op));
                        d2d.DrawRoundedRectangle(&rr, cache.brush(rim, op * 0.9), 1.0, None);
                    }
                }
                let fg_col = if btn.is_segment_item {
                    if btn.active {
                        RgbaColor::WHITE
                    } else if hovered {
                        text_col
                    } else if dark {
                        RgbaColor::rgb(206, 214, 228)
                    } else {
                        RgbaColor::rgb(52, 62, 78)
                    }
                } else if hovered {
                    if dark { RgbaColor::WHITE } else { accent }
                } else {
                    text_col
                };
                let h_f = (r.bottom - r.top).max(16.0);
                let icon_w = if btn.is_segment_item {
                    (17.0 * chrome_scale * s).min(h_f)
                } else {
                    h_f.min(24.0 * chrome_scale * s)
                };
                let left_pad = if btn.is_segment_item { 6.5 * s } else { 6.0 * s };
                let icon_box = D2D_RECT_F {
                    left: r.left + left_pad,
                    top: r.top,
                    right: r.left + left_pad + icon_w,
                    bottom: r.bottom,
                };
                let text_box = D2D_RECT_F {
                    left: icon_box.right + 1.0 * s,
                    top: r.top,
                    right: r.right - 5.0 * s,
                    bottom: r.bottom,
                };
                if let Some(icon) = btn.icon_kind {
                    let ico_col = if btn.is_segment_item {
                        fg_col
                    } else if hovered {
                        accent
                    } else {
                        fg_col
                    };
                    draw_toolbar_icon_d2d(
                        d2d,
                        factory,
                        dwrite,
                        cache,
                        icon_box,
                        icon,
                        ico_col,
                        op,
                        s,
                        if btn.is_segment_item {
                            (13.5 * chrome_scale).clamp(12.0, 18.0)
                        } else {
                            (14.5 * chrome_scale).clamp(13.0, 20.0)
                        },
                    );
                }
                cache.draw_text_cached(d2d, &btn.label, &ui_fmt, &text_box, fg_col, op);
                continue;
            }

            // E. Standard Pill / Primary Copy CTA / Danger Close Pill / Monospace Readout Pill / Text Segment Item
            let rx = if btn.accent || btn.is_danger_hover {
                (9.0 * chrome_scale).clamp(8.0, 12.0) * s
            } else if btn.is_segment_item {
                (6.5 * chrome_scale).clamp(5.5, 10.0) * s
            } else {
                (7.5 * chrome_scale).clamp(6.5, 11.0) * s
            };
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
                } else if btn.is_danger_hover {
                    if hovered {
                        // Vibrant Apple/Win11 danger red hover fill + subtle top specular highlight
                        let danger_hover = if dark {
                            RgbaColor::rgb(255, 69, 58)
                        } else {
                            RgbaColor::rgb(232, 17, 35)
                        };
                        d2d.FillRoundedRectangle(&rr, cache.brush(danger_hover, op));
                        d2d.DrawLine(
                            d2d_pt!(r.left + rx, r.top + 1.0),
                            d2d_pt!(r.right - rx, r.top + 1.0),
                            cache.brush(RgbaColor::rgba(255, 255, 255, 82), op),
                            1.0,
                            None,
                        );
                    } else {
                        // Liquid Glass translucent rose pill `rgba(255,86,78,0.14)` + 1px border `rgba(255,86,78,0.34)`
                        d2d.FillRoundedRectangle(
                            &rr,
                            cache.brush(RgbaColor::rgba(255, 86, 78, 36), op),
                        );
                        d2d.DrawRoundedRectangle(
                            &rr,
                            cache.brush(RgbaColor::rgba(255, 86, 78, 87), op),
                            1.0,
                            None,
                        );
                    }
                } else if btn.is_segment_item && btn.active {
                    let seg_fill = if dark {
                        RgbaColor::rgba(accent.r, accent.g, accent.b, 86)
                    } else {
                        RgbaColor::rgba(accent.r, accent.g, accent.b, 42)
                    };
                    d2d.FillRoundedRectangle(&rr, cache.brush(seg_fill, op));
                    d2d.DrawRoundedRectangle(&rr, cache.brush(accent, op * 0.92), 1.0, None);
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
            } else if btn.is_danger_hover {
                if hovered {
                    RgbaColor::WHITE
                } else if dark {
                    RgbaColor::rgb(255, 86, 78)
                } else {
                    RgbaColor::rgb(209, 36, 47)
                }
            } else if btn.active {
                if dark { RgbaColor::WHITE } else { accent }
            } else if btn.enabled {
                if btn.is_segment_item && !hovered {
                    if dark {
                        RgbaColor::rgb(206, 214, 228)
                    } else {
                        RgbaColor::rgb(52, 62, 78)
                    }
                } else {
                    text_col
                }
            } else {
                RgbaColor::rgba(text_col.r, text_col.g, text_col.b, 95)
            };

            if let Some(icon) = btn.icon_kind {
                let draw_px = if btn.bounds.height as f32 >= (icon_px + 10.0) * s {
                    icon_px
                } else {
                    (15.0 * chrome_scale).clamp(13.0, 22.0)
                };
                draw_toolbar_icon_d2d(d2d, factory, dwrite, cache, r, icon, fg_col, op, s, draw_px);
            } else if !btn.label.is_empty() {
                let fmt = if btn.is_mono_pill && btn.label.is_ascii() {
                    &mono_fmt
                } else {
                    &ui_fmt
                };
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

    // 5. Sleek Liquid Glass Hover Tooltip Pill (proportionally scaled with icon_px)
    if let Some((btn, br)) = hovered_tip {
        let char_units: f32 = btn
            .tooltip
            .chars()
            .map(|c| if c.is_ascii() { 0.60 } else { 1.05 })
            .sum();
        let tip_w = (char_units * ui_font_sz + 22.0 * s).clamp(80.0 * s, 400.0 * s);
        let tip_h = (25.0 * chrome_scale).clamp(24.0, 34.0) * s;
        let mon_w = mon_bounds.width as f32;
        let mon_h = mon_bounds.height as f32;
        let cx = (br.left + br.right) * 0.5;
        let tx = (cx - tip_w * 0.5).clamp(6.0, (mon_w - tip_w - 6.0).max(6.0));
        let primary_local = to_local_rect(layout.primary_bar, mon_origin);
        let above_y = br.top - tip_h - 6.0 * s;
        let below_y = (br.bottom + 6.0 * s).min((mon_h - tip_h - 6.0).max(6.0));
        let prefer_below = btn.is_icon_label_pill
            || (btn.is_tile_button
                && above_y < primary_local.bottom + 2.0 * s
                && above_y + tip_h > primary_local.top - 2.0 * s);
        let ty = if br.top >= tip_h + 8.0 * s && !prefer_below {
            above_y
        } else {
            below_y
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

// Every handle lies on at least one selection edge. Only edges within reach of a
// rounded corner need a geometry clip in addition to the rectangular scissor.
fn loupe_selection_needs_clip(view: &D2D1_ROUNDED_RECT, rect: D2D_RECT_F, padding: f32) -> bool {
    let near_corner = |p: f32, lo: f32, hi: f32| {
        (p >= lo - padding && p <= lo + view.radiusX + padding)
            || (p >= hi - view.radiusX - padding && p <= hi + padding)
    };
    let v = view.rect;
    near_corner(rect.left, v.left, v.right)
        || near_corner(rect.right, v.left, v.right)
        || near_corner(rect.top, v.top, v.bottom)
        || near_corner(rect.bottom, v.top, v.bottom)
}

// Intersect a grid line with the quarter circle at each end of the viewport.
fn loupe_grid_inset(distance: f32, radius: f32) -> f32 {
    if distance >= radius {
        0.0
    } else {
        radius - (distance * (2.0 * radius - distance)).max(0.0).sqrt()
    }
}

/// GPU Magnifier Loupe with a rounded bitmap fill and a cached clip for monitor edges
/// and selection details crossing the corners.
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

    // 2. Keep the translucent bezel visible through the rounded corners.
    let inner_rr = D2D1_ROUNDED_RECT {
        rect: view_rect,
        radiusX: 8.0 * s,
        radiusY: 8.0 * s,
    };
    let show_handles = mag.show_capture_handles && anchor_mode != AnchorDisplayMode::Disabled;
    let handle_radius = 4.0 * s;
    let selection_rect = (!selection.is_empty() && (mag.show_capture_border || show_handles))
        .then(|| D2D_RECT_F {
            left: to_loupe_x((selection.left() - mon_origin.x) as f32),
            top: to_loupe_y((selection.top() - mon_origin.y) as f32),
            right: to_loupe_x((selection.right() - mon_origin.x) as f32),
            bottom: to_loupe_y((selection.bottom() - mon_origin.y) as f32),
        });
    let needs_clip = selection_rect.is_some_and(|rect| {
        let padding = if show_handles { handle_radius + 1.0 } else { 1.0 };
        loupe_selection_needs_clip(&inner_rr, rect, padding)
    });
    let fully_inside = src_left >= 0.0 && src_top >= 0.0 && src_right <= mon_w && src_bottom <= mon_h;
    let brush = if fully_inside && !needs_clip {
        cache.loupe_bitmap_brush(d2d, frozen_bitmap)
    } else {
        None
    };
    let interp = if mag.smooth_scaling {
        D2D1_INTERPOLATION_MODE_LINEAR
    } else {
        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
    };
    unsafe {
        // 3. Map bitmap pixels through the same transform as the grid and selection.
        let mut layered = false;
        if let Some(brush) = brush {
            brush.SetInterpolationMode1(interp);
            brush.SetTransform(&crate::gpu_annot::to_d2d_mat!([
                cell_px, 0.0, 0.0, cell_px, to_loupe_x(0.0), to_loupe_y(0.0),
            ]));
            d2d.FillRoundedRectangle(&inner_rr, brush);
            d2d.PushAxisAlignedClip(&view_rect, D2D1_ANTIALIAS_MODE_ALIASED);
        } else {
            // Clip the backdrop, partial bitmap and overlays together. Moving the loupe
            // only changes the mask translation, never the geometry cache key.
            if let Some(g) = cache.loupe_clip_geometry(factory, view_px, inner_rr.radiusX) {
                let mut lp = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: view_rect,
                    geometricMask: ManuallyDrop::new(Some(g.clone())),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: crate::gpu_annot::to_d2d_mat!(mat_translate(grid_x, grid_y)),
                    opacity: 1.0,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                };
                d2d.PushLayer(&lp, None);
                ManuallyDrop::drop(&mut lp.geometricMask);
                ManuallyDrop::drop(&mut lp.opacityBrush);
                layered = true;
            } else {
                d2d.PushAxisAlignedClip(&view_rect, D2D1_ANTIALIAS_MODE_ALIASED);
            }

            d2d.FillRectangle(&view_rect, cache.brush(RgbaColor::rgb(12, 14, 20), 1.0));
            let src_rc = D2D_RECT_F {
                left: src_left.clamp(0.0, mon_w),
                top: src_top.clamp(0.0, mon_h),
                right: src_right.clamp(0.0, mon_w),
                bottom: src_bottom.clamp(0.0, mon_h),
            };
            if src_rc.right > src_rc.left && src_rc.bottom > src_rc.top {
                let dst_rc = D2D_RECT_F {
                    left: to_loupe_x(src_rc.left),
                    top: to_loupe_y(src_rc.top),
                    right: to_loupe_x(src_rc.right),
                    bottom: to_loupe_y(src_rc.bottom),
                };
                d2d.DrawBitmap(frozen_bitmap, Some(&dst_rc), 1.0, interp, Some(&src_rc), None);
            }
        }

        // 4. Optional magnified capture selection border
        if let Some(b_rect) = selection_rect.filter(|_| mag.show_capture_border) {
            d2d.DrawRectangle(&b_rect, cache.brush(accent, 1.0), 1.5, None);
        }

        // 5. Optional magnified capture handles
        if let Some(rect) = selection_rect.filter(|_| show_handles) {
            let (sl, st, sr, sb) = (rect.left, rect.top, rect.right, rect.bottom);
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
            for &(lx_h, ly_h) in hpts {
                if lx_h >= view_rect.left - handle_radius
                    && lx_h <= view_rect.right + handle_radius
                    && ly_h >= view_rect.top - handle_radius
                    && ly_h <= view_rect.bottom + handle_radius
                {
                    let ell = D2D1_ELLIPSE {
                        point: d2d_pt!(lx_h, ly_h),
                        radiusX: handle_radius,
                        radiusY: handle_radius,
                    };
                    d2d.FillEllipse(&ell, &cache.white_brush);
                    d2d.DrawEllipse(&ell, cache.brush(accent, 1.0), 1.4, None);
                }
            }
        }

        // 6. Subtle pixel grid when cell_px >= 5 DIP
        if mag.show_grid && cell_px >= 5.0 * s {
            let gb = cache.brush(RgbaColor::rgba(255, 255, 255, 36), 1.0);
            let radius = if layered { 0.0 } else { inner_rr.radiusX };
            let x_start = src_left.ceil() as i32;
            let x_end = src_right.floor() as i32;
            for xi in x_start..=x_end {
                let x = to_loupe_x(xi as f32);
                let inset = loupe_grid_inset((x - view_rect.left).min(view_rect.right - x), radius);
                d2d.DrawLine(
                    d2d_pt!(x, view_rect.top + inset),
                    d2d_pt!(x, view_rect.bottom - inset),
                    gb, 0.5, None,
                );
            }
            let y_start = src_top.ceil() as i32;
            let y_end = src_bottom.floor() as i32;
            for yi in y_start..=y_end {
                let y = to_loupe_y(yi as f32);
                let inset = loupe_grid_inset((y - view_rect.top).min(view_rect.bottom - y), radius);
                d2d.DrawLine(
                    d2d_pt!(view_rect.left + inset, y),
                    d2d_pt!(view_rect.right - inset, y),
                    gb, 0.5, None,
                );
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

        if layered {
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

/// Offline 150% HiDPI showcase renderer for the Modular Liquid Glass Capture Toolbar & `···` Popover.
///
/// Renders a crisp headless Direct2D 1.1 preview PNG over a sleek dark/light desktop backdrop with
/// an active luminous selection frame, InfoBar, resizable Modular Primary Toolbar (`16..=36 DIP`
/// icons), and (when `show_more_popover == true`) the anchored `···` Liquid Glass Overflow Popover
/// Grid + live `图标大小 [ − ] 22px [ + ]` & `⚙ 定制模块` quick-control strip!
pub fn render_toolbar_preview_png(
    config: &AppConfig,
    show_more_popover: bool,
    out_path: &Path,
) -> Result<(), RenderError> {
    let mut gpu = GpuContext::new_lazy();
    gpu.ensure_initialized()?;

    let d2d = gpu
        .d2d1_context()
        .ok_or_else(|| RenderError::D2D1("missing D2D1 context".into()))?
        .clone();
    let factory = gpu
        .d2d1_factory()
        .ok_or_else(|| RenderError::D2D1("missing D2D1 factory".into()))?
        .clone();
    let dwrite = gpu
        .dwrite_factory()
        .ok_or_else(|| RenderError::DWrite("missing DWrite factory".into()))?
        .clone();

    let s = 1.5f32; // Crisp 150% HiDPI showcase!
    let w = 1520u32;
    let h = 960u32;
    let dark = !matches!(config.appearance.theme_mode, ThemeMode::Light);
    let accent = config.appearance.accent_color;

    let mon = MonitorInfo {
        id: 1,
        device_name: r"\\.\DISPLAY1".into(),
        adapter_index: 0,
        output_index: 0,
        bounds: PhysicalRect::new(0, 0, w, h),
        work_area: PhysicalRect::new(0, 0, w, h),
        dpi_x: 144,
        dpi_y: 144,
        is_primary: true,
        is_hdr: false,
        refresh_hz: 144,
    };
    let desktop = VirtualDesktop::from_monitors(vec![mon.clone()]);

    // Place a clean selection frame in upper-middle so Primary Bar + `···` Popover both sit cleanly below it!
    let sel = PhysicalRect::new(180, 88, 1160, 250);
    let style = ActiveToolStyle::from_config(config);
    let layout = ToolbarLayout::compute_full(
        sel,
        &desktop,
        &style,
        ToolbarComputeParams {
            show_toolbar: true,
            show_secondary: show_more_popover,
            show_info_bar: true,
            can_undo: true,
            can_redo: false,
            dpi_scale: s,
            icon_size: config.appearance.toolbar_icon_size,
            toolbar_modules: config.screenshot.toolbar_modules.clone(),
            capture_mode: CaptureShapeMode::Rectangle,
            bool_op: RegionBoolOp::Add,
            display_unit: DisplayUnit::Px,
            corner_radius: 12,
            frame_effect: None,
            editing_dims: false,
            editing_watermark: false,
        },
    );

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
    let staging_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: ManuallyDrop::new(None),
    };

    let target_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &target_props)
    }
    .map_err(|e| RenderError::D2D1(format!("CreateBitmap(target) failed: {e}")))?;
    let staging_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &staging_props)
    }
    .map_err(|e| RenderError::D2D1(format!("CreateBitmap(staging) failed: {e}")))?;

    let mut cache = MonitorRenderCache::new(&d2d)
        .map_err(|e| RenderError::D2D1(format!("MonitorRenderCache::new failed: {e}")))?;

    // Hover `⚙ 定制模块` in the preview so its subtle hover ring shines cleanly with zero obstruction
    let hover_pt = if show_more_popover {
        layout
            .buttons
            .iter()
            .find(|b| b.command == ToolbarCommand::OpenToolbarSettings)
            .map(|b| b.bounds.center())
            .unwrap_or(PhysicalPoint::new(-100, -100))
    } else {
        layout
            .buttons
            .iter()
            .find(|b| b.module_id == Some(ToolbarModuleId::Translate))
            .map(|b| b.bounds.center())
            .unwrap_or(PhysicalPoint::new(-100, -100))
    };

    unsafe {
        d2d.SetTarget(&target_bmp);
        d2d.SetDpi(96.0, 96.0);
        d2d.BeginDraw();
        d2d.SetTransform(&crate::gpu_annot::to_d2d_mat!(
            crate::gpu_annot::mat_identity()
        ));

        // 1. Sleek layered desktop backdrop
        let bg_base = if dark {
            RgbaColor::rgb(13, 18, 30)
        } else {
            RgbaColor::rgb(228, 236, 248)
        };
        d2d.Clear(Some(&d2d_color(bg_base, 1.0)));

        // Ambient wallpaper aurora orbs
        let orb1 = D2D1_ELLIPSE {
            point: d2d_pt!(w as f32 * 0.22, h as f32 * 0.25),
            radiusX: 460.0,
            radiusY: 320.0,
        };
        d2d.FillEllipse(&orb1, cache.brush(RgbaColor::rgb(46, 118, 255), if dark { 0.16 } else { 0.14 }));
        let orb2 = D2D1_ELLIPSE {
            point: d2d_pt!(w as f32 * 0.78, h as f32 * 0.72),
            radiusX: 520.0,
            radiusY: 340.0,
        };
        d2d.FillEllipse(&orb2, cache.brush(RgbaColor::rgb(139, 92, 246), if dark { 0.14 } else { 0.12 }));

        // Subtle mock desktop window card inside selection region so selection clearly pops!
        let card_r = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: (sel.left() + 26) as f32,
                top: (sel.top() + 24) as f32,
                right: (sel.right() - 26) as f32,
                bottom: (sel.bottom() - 24) as f32,
            },
            radiusX: 16.0,
            radiusY: 16.0,
        };
        let card_fill = if dark {
            RgbaColor::rgba(28, 36, 54, 232)
        } else {
            RgbaColor::rgba(255, 255, 255, 238)
        };
        d2d.FillRoundedRectangle(&card_r, cache.brush(card_fill, 1.0));
        d2d.DrawRoundedRectangle(
            &card_r,
            cache.brush(
                if dark {
                    RgbaColor::rgba(255, 255, 255, 34)
                } else {
                    RgbaColor::rgba(15, 23, 42, 24)
                },
                1.0,
            ),
            1.2,
            None,
        );
        // Mock window traffic lights + code/UI skeleton lines inside card
        for (idx, col) in [
            RgbaColor::rgb(255, 95, 86),
            RgbaColor::rgb(255, 189, 46),
            RgbaColor::rgb(39, 201, 63),
        ]
        .iter()
        .enumerate()
        {
            let dot = D2D1_ELLIPSE {
                point: d2d_pt!(
                    card_r.rect.left + 26.0 + idx as f32 * 20.0,
                    card_r.rect.top + 24.0
                ),
                radiusX: 5.5,
                radiusY: 5.5,
            };
            d2d.FillEllipse(&dot, cache.brush(*col, 0.92));
        }
        let line_col = if dark {
            RgbaColor::rgba(226, 232, 240, 210)
        } else {
            RgbaColor::rgba(30, 41, 59, 210)
        };
        if let Some(title_fmt) = cache.get_text_format(
            &dwrite,
            "Microsoft YaHei UI",
            26.0,
            DWRITE_FONT_WEIGHT_BOLD,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        ) {
            let tr = D2D_RECT_F {
                left: card_r.rect.left + 36.0,
                top: card_r.rect.top + 56.0,
                right: card_r.rect.right - 36.0,
                bottom: card_r.rect.top + 104.0,
            };
            let title = format!(
                "SwiftPin v{} · 模块化可调大小液态玻璃工具栏（{} · {}px 图标）",
                env!("CARGO_PKG_VERSION"),
                config.screenshot.toolbar_modules.preset.display_name_zh(),
                config.screenshot.toolbar_modules.clamped_icon_size().round() as u8
            );
            cache.draw_text_cached(&d2d, &title, &title_fmt, &tr, line_col, 1.0);
        }
        if let Some(sub_fmt) = cache.get_text_format(
            &dwrite,
            "Microsoft YaHei UI",
            17.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        ) {
            let sr = D2D_RECT_F {
                left: card_r.rect.left + 36.0,
                top: card_r.rect.top + 114.0,
                right: card_r.rect.right - 36.0,
                bottom: card_r.rect.top + 154.0,
            };
            let vis_cnt = config.screenshot.toolbar_modules.visible_modules().len();
            let more_cnt = config.screenshot.toolbar_modules.more_menu_modules().len();
            let sub = format!(
                "主栏精简 {vis_cnt} 项高频工具 + ··· 溢出菜单收纳 {more_cnt} 项进阶功能 · 支持 16–36px 实时无级缩放与纯矢量高清渲染"
            );
            let sub_col = if dark {
                RgbaColor::rgb(148, 163, 184)
            } else {
                RgbaColor::rgb(71, 85, 105)
            };
            cache.draw_text_cached(&d2d, &sub, &sub_fmt, &sr, sub_col, 1.0);
        }

        // 2. Dim mask outside selection (4 zero-alloc rectangles)
        let mask_col = RgbaColor::rgba(6, 10, 18, if dark { 142 } else { 96 });
        let sl = sel.left() as f32;
        let st = sel.top() as f32;
        let sr_x = sel.right() as f32;
        let sb = sel.bottom() as f32;
        let mb = cache.brush(mask_col, 1.0);
        d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: w as f32, bottom: st }, mb);
        d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: sb, right: w as f32, bottom: h as f32 }, mb);
        d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: st, right: sl, bottom: sb }, mb);
        d2d.FillRectangle(&D2D_RECT_F { left: sr_x, top: st, right: w as f32, bottom: sb }, mb);

        // 3. Luminous Liquid Glass selection border + 8 crisp circular handles
        let sel_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: sl, top: st, right: sr_x, bottom: sb },
            radiusX: 12.0,
            radiusY: 12.0,
        };
        d2d.DrawRoundedRectangle(&sel_rr, cache.brush(accent, 0.24), 7.5, None);
        d2d.DrawRoundedRectangle(&sel_rr, cache.brush(accent, 1.0), 2.4, None);
        for (hx, hy) in [
            (sl, st),
            ((sl + sr_x) * 0.5, st),
            (sr_x, st),
            (sr_x, (st + sb) * 0.5),
            (sr_x, sb),
            ((sl + sr_x) * 0.5, sb),
            (sl, sb),
            (sl, (st + sb) * 0.5),
        ] {
            let h_ell = D2D1_ELLIPSE {
                point: d2d_pt!(hx, hy),
                radiusX: 5.0,
                radiusY: 5.0,
            };
            d2d.FillEllipse(&h_ell, cache.brush(RgbaColor::WHITE, 1.0));
            d2d.DrawEllipse(&h_ell, cache.brush(accent, 1.0), 2.0, None);
        }

        // 4. Render live InfoBar + Modular Resizable Toolbar + `···` Liquid Glass Popover!
        render_toolbar_and_infobar_d2d_cached(
            &d2d,
            &factory,
            &dwrite,
            &mut cache,
            &layout,
            mon.bounds.origin(),
            mon.bounds,
            hover_pt,
            s,
            accent,
            config.appearance.theme_mode,
            None,
            None,
            1.0,
        );

        d2d.EndDraw(None, None)
            .map_err(|e| RenderError::D2D1(format!("EndDraw(toolbar preview) failed: {e}")))?;

        staging_bmp
            .CopyFromBitmap(None, &target_bmp, None)
            .map_err(|e| RenderError::D2D1(format!("CopyFromBitmap failed: {e}")))?;
        let mapped = staging_bmp
            .Map(D2D1_MAP_OPTIONS_READ)
            .map_err(|e| RenderError::D2D1(format!("Map(staging) failed: {e}")))?;

        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for row in 0..(h as usize) {
            let src_ptr = mapped.bits.add(row * (mapped.pitch as usize));
            let src_row = std::slice::from_raw_parts(src_ptr, (w as usize) * 4);
            let dst_row = &mut rgba[row * (w as usize) * 4..(row + 1) * (w as usize) * 4];
            for (spx, dpx) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                let a = spx[3];
                if a == 255 {
                    dpx[0] = spx[2];
                    dpx[1] = spx[1];
                    dpx[2] = spx[0];
                    dpx[3] = 255;
                } else if a == 0 {
                    dpx[0] = 0;
                    dpx[1] = 0;
                    dpx[2] = 0;
                    dpx[3] = 0;
                } else {
                    let af = a as f32 / 255.0;
                    dpx[0] = ((spx[2] as f32 / af).min(255.0)).round() as u8;
                    dpx[1] = ((spx[1] as f32 / af).min(255.0)).round() as u8;
                    dpx[2] = ((spx[0] as f32 / af).min(255.0)).round() as u8;
                    dpx[3] = a;
                }
            }
        }
        let _ = staging_bmp.Unmap();

        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    RenderError::Export(format!("create_dir_all failed: {e}"))
                })?;
            }
        }
        let file = std::fs::File::create(out_path)
            .map_err(|e| RenderError::Export(format!("create preview png failed: {e}")))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RenderError::Export(format!("png header failed: {e}")))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| RenderError::Export(format!("png write failed: {e}")))?;
    }

    drop(cache);
    drop(staging_bmp);
    drop(target_bmp);
    drop(dwrite);
    drop(factory);
    drop(d2d);
    gpu.release_resources();
    Ok(())
}

/// Offline 150% HiDPI showcase renderer for the dual-mode Mosaic / Blur (`涂抹画笔 | 拖动方框`)
/// experience: renders a real frozen desktop card through the full Direct2D 1.1 GPU annotation
/// pipeline with BOTH multiple independent Mosaic/Blur/Solid Rectangles AND smooth freehand
/// Brush Mosaic/Blur strokes, plus the anchored Liquid Glass Mosaic Style Sub-Toolbar, live
/// cursor preview, and transient mode HUD toast!
pub fn render_mosaic_preview_png(
    config: &AppConfig,
    rect_mode: bool,
    solid_fill: bool,
    out_path: &Path,
) -> Result<(), RenderError> {
    use crate::gpu_annot::{
        prepare_scene_gpu_caches, render_cursor_tool_preview_d2d, render_scene_gpu,
        render_wheel_hud_d2d, WheelHudState,
    };
    use core_types::annotation::{
        AnnotationKind, AnnotationScene, MosaicAnnotation, MosaicRegion,
    };
    use core_types::geometry::PointF;

    let mut gpu = GpuContext::new_lazy();
    gpu.ensure_initialized()?;

    let d2d = gpu
        .d2d1_context()
        .ok_or_else(|| RenderError::D2D1("missing D2D1 context".into()))?
        .clone();
    let factory = gpu
        .d2d1_factory()
        .ok_or_else(|| RenderError::D2D1("missing D2D1 factory".into()))?
        .clone();
    let dwrite = gpu
        .dwrite_factory()
        .ok_or_else(|| RenderError::DWrite("missing DWrite factory".into()))?
        .clone();

    let s = 1.5f32;
    let w = 1520u32;
    let h = 960u32;
    let dark = !matches!(config.appearance.theme_mode, ThemeMode::Light);
    let accent = config.appearance.accent_color;

    let mon = MonitorInfo {
        id: 1,
        device_name: r"\\.\DISPLAY1".into(),
        adapter_index: 0,
        output_index: 0,
        bounds: PhysicalRect::new(0, 0, w, h),
        work_area: PhysicalRect::new(0, 0, w, h),
        dpi_x: 144,
        dpi_y: 144,
        is_primary: true,
        is_hdr: false,
        refresh_hz: 144,
    };
    let desktop = VirtualDesktop::from_monitors(vec![mon.clone()]);
    let sel = PhysicalRect::new(140, 82, 1240, 540);

    let mut style = ActiveToolStyle::from_config(config);
    style.active_tool = Some(AnnotationToolKind::Mosaic);
    style.mosaic_is_rect = rect_mode;
    style.mosaic_brush_width = 28.0;
    style.mosaic_strength = 14;
    style.mosaic_effect = if solid_fill {
        MosaicEffect::SolidFill {
            color: style
                .common_palette
                .iter()
                .copied()
                .find(|c| c.r <= 40 && c.g <= 40 && c.b <= 40)
                .unwrap_or(RgbaColor::rgb(30, 30, 30)),
        }
    } else if rect_mode {
        MosaicEffect::GaussianBlur
    } else {
        MosaicEffect::Pixelate
    };

    let layout = ToolbarLayout::compute_full(
        sel,
        &desktop,
        &style,
        ToolbarComputeParams {
            show_toolbar: true,
            show_secondary: false,
            show_info_bar: true,
            can_undo: true,
            can_redo: false,
            dpi_scale: s,
            icon_size: config.appearance.toolbar_icon_size,
            toolbar_modules: config.screenshot.toolbar_modules.clone(),
            capture_mode: CaptureShapeMode::Rectangle,
            bool_op: RegionBoolOp::Add,
            display_unit: DisplayUnit::Px,
            corner_radius: 12,
            frame_effect: None,
            editing_dims: false,
            editing_watermark: false,
        },
    );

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
    let staging_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: ManuallyDrop::new(None),
    };

    let frozen_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &target_props)
    }
    .map_err(|e| RenderError::D2D1(format!("CreateBitmap(frozen) failed: {e}")))?;
    let target_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &target_props)
    }
    .map_err(|e| RenderError::D2D1(format!("CreateBitmap(target) failed: {e}")))?;
    let staging_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &staging_props)
    }
    .map_err(|e| RenderError::D2D1(format!("CreateBitmap(staging) failed: {e}")))?;

    let mut cache = MonitorRenderCache::new(&d2d)
        .map_err(|e| RenderError::D2D1(format!("MonitorRenderCache::new failed: {e}")))?;

    // Pass 1: Render crisp mock sensitive desktop content into `frozen_bmp` so real GPU
    // Pixelate & GaussianBlur operate on genuine high-contrast UI/text pixels!
    unsafe {
        d2d.SetTarget(&frozen_bmp);
        d2d.SetDpi(96.0, 96.0);
        d2d.BeginDraw();
        d2d.SetTransform(&crate::gpu_annot::to_d2d_mat!(
            crate::gpu_annot::mat_identity()
        ));

        let bg_base = if dark {
            RgbaColor::rgb(13, 18, 30)
        } else {
            RgbaColor::rgb(228, 236, 248)
        };
        d2d.Clear(Some(&d2d_color(bg_base, 1.0)));

        let orb1 = D2D1_ELLIPSE {
            point: d2d_pt!(w as f32 * 0.20, h as f32 * 0.24),
            radiusX: 460.0,
            radiusY: 320.0,
        };
        d2d.FillEllipse(&orb1, cache.brush(RgbaColor::rgb(46, 118, 255), 0.16));
        let orb2 = D2D1_ELLIPSE {
            point: d2d_pt!(w as f32 * 0.80, h as f32 * 0.72),
            radiusX: 520.0,
            radiusY: 340.0,
        };
        d2d.FillEllipse(&orb2, cache.brush(RgbaColor::rgb(139, 92, 246), 0.14));

        // High-contrast mock credentials/chat card inside selection
        let card_l = (sel.left() + 24) as f32;
        let card_t = (sel.top() + 20) as f32;
        let card_r = (sel.right() - 24) as f32;
        let card_b = (sel.bottom() - 20) as f32;
        let card_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: card_l,
                top: card_t,
                right: card_r,
                bottom: card_b,
            },
            radiusX: 16.0,
            radiusY: 16.0,
        };
        d2d.FillRoundedRectangle(
            &card_rr,
            cache.brush(
                if dark {
                    RgbaColor::rgba(26, 33, 50, 242)
                } else {
                    RgbaColor::rgba(255, 255, 255, 246)
                },
                1.0,
            ),
        );
        d2d.DrawRoundedRectangle(
            &card_rr,
            cache.brush(RgbaColor::rgba(255, 255, 255, 36), 1.0),
            1.2,
            None,
        );

        let fg = if dark {
            RgbaColor::rgb(238, 244, 255)
        } else {
            RgbaColor::rgb(20, 28, 42)
        };
        let muted = if dark {
            RgbaColor::rgb(148, 163, 184)
        } else {
            RgbaColor::rgb(82, 96, 118)
        };

        if let Some(hdr_fmt) = cache.get_text_format(
            &dwrite,
            "Microsoft YaHei UI",
            24.0,
            DWRITE_FONT_WEIGHT_BOLD,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        ) {
            let hr = D2D_RECT_F {
                left: card_l + 30.0,
                top: card_t + 18.0,
                right: card_r - 30.0,
                bottom: card_t + 62.0,
            };
            cache.draw_text_cached(
                &d2d,
                "隐私打码实景演示 · 拖动多方框 (Pixelate / Blur / Solid) + 自由涂抹画笔",
                &hdr_fmt,
                &hr,
                fg,
                1.0,
            );
        }

        // Left column: 3 structured credential rows (targets for 3 independent Rect boxes!)
        let row_specs = [
            ("手机号", "138-8888-6666", "拖动方框 · 像素马赛克", RgbaColor::rgb(59, 130, 246)),
            ("企业邮箱", "alice.chen@swiftpin.app", "拖动方框 · GPU 高斯模糊", RgbaColor::rgb(16, 185, 129)),
            ("API 密钥", "sk-live-9481-ABCD-7720", "拖动方框 · 纯色遮挡", RgbaColor::rgb(245, 158, 11)),
        ];
        if let Some(row_fmt) = cache.get_text_format(
            &dwrite,
            "Microsoft YaHei UI",
            20.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        ) {
            if let Some(tag_fmt) = cache.get_text_format(
                &dwrite,
                "Microsoft YaHei UI",
                14.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                false,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            ) {
                for (idx, (k, v, hint, badge_col)) in row_specs.iter().enumerate() {
                    let ry = card_t + 84.0 + idx as f32 * 124.0;
                    let row_r = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: card_l + 30.0,
                            top: ry,
                            right: card_l + 575.0,
                            bottom: ry + 96.0,
                        },
                        radiusX: 10.0,
                        radiusY: 10.0,
                    };
                    d2d.FillRoundedRectangle(
                        &row_r,
                        cache.brush(RgbaColor::rgba(255, 255, 255, if dark { 14 } else { 18 }), 1.0),
                    );
                    let accent_bar = D2D_RECT_F {
                        left: card_l + 30.0,
                        top: ry + 14.0,
                        right: card_l + 36.0,
                        bottom: ry + 82.0,
                    };
                    d2d.FillRectangle(&accent_bar, cache.brush(*badge_col, 0.95));
                    let kr = D2D_RECT_F {
                        left: card_l + 52.0,
                        top: ry + 8.0,
                        right: card_l + 555.0,
                        bottom: ry + 36.0,
                    };
                    cache.draw_text_cached(&d2d, &format!("{k}  ({hint})"), &tag_fmt, &kr, muted, 1.0);
                    let vr = D2D_RECT_F {
                        left: card_l + 52.0,
                        top: ry + 42.0,
                        right: card_l + 555.0,
                        bottom: ry + 86.0,
                    };
                    cache.draw_text_cached(&d2d, v, &row_fmt, &vr, fg, 1.0);
                }
            }
        }

        // Right column: vibrant UI grid + readable text rows (targets for smooth freehand Brush strokes!)
        let right_l = card_l + 610.0;
        let right_t = card_t + 84.0;
        let right_r = card_r - 30.0;
        let right_b = card_b - 28.0;
        let right_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: right_l,
                top: right_t,
                right: right_r,
                bottom: right_b,
            },
            radiusX: 12.0,
            radiusY: 12.0,
        };
        d2d.FillRoundedRectangle(&right_rr, cache.brush(RgbaColor::rgba(15, 23, 42, 165), 1.0));

        // Vibrant color tiles behind Brush #1 so pixelation vs crisp surroundings is unmistakable
        let colors = [
            RgbaColor::rgb(239, 68, 68),
            RgbaColor::rgb(245, 158, 11),
            RgbaColor::rgb(34, 197, 94),
            RgbaColor::rgb(59, 130, 246),
            RgbaColor::rgb(168, 85, 247),
            RgbaColor::rgb(236, 72, 153),
        ];
        for r_i in 0..5 {
            for c_i in 0..10 {
                let col = colors[(r_i * 3 + c_i) % colors.len()];
                let tile = D2D_RECT_F {
                    left: right_l + 24.0 + c_i as f32 * 50.0,
                    top: right_t + 26.0 + r_i as f32 * 30.0,
                    right: right_l + 68.0 + c_i as f32 * 50.0,
                    bottom: right_t + 50.0 + r_i as f32 * 30.0,
                };
                d2d.FillRectangle(&tile, cache.brush(col, 0.92));
            }
        }
        if let Some(txt_fmt) = cache.get_text_format(
            &dwrite,
            "Microsoft YaHei UI",
            19.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            false,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        ) {
            for (i, line) in [
                "自由涂抹画笔 · 像素马赛克 (仅笔迹轨迹打码)",
                "周围文字保持 100% 锐利清晰，绝无全包围框泄露！",
                "自由涂抹画笔 · GPU 高斯模糊 (144 FPS 零延迟)",
                "支持多条画笔与多个方框自由混排 + Ctrl+Z 撤销",
            ]
            .iter()
            .enumerate()
            {
                let lr = D2D_RECT_F {
                    left: right_l + 24.0,
                    top: right_t + 196.0 + i as f32 * 44.0,
                    right: right_r - 20.0,
                    bottom: right_t + 236.0 + i as f32 * 44.0,
                };
                cache.draw_text_cached(&d2d, line, &txt_fmt, &lr, fg, 1.0);
            }
        }

        d2d.EndDraw(None, None)
            .map_err(|e| RenderError::D2D1(format!("EndDraw(frozen) failed: {e}")))?;
    }

    // Build real AnnotationScene showcasing 3 independent Rects + 2 smooth freehand Brush strokes!
    let mut scene = AnnotationScene::default();
    // Rect #1: Pixelate over phone number
    scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
        region: MosaicRegion::Rect {
            bounds: RectF::new(72.0, 140.0, 320.0, 48.0),
            corner_radius: 6.0,
            rotation_deg: 0.0,
        },
        effect: MosaicEffect::Pixelate,
        strength: 12,
    }));
    // Rect #2: GPU GaussianBlur over email
    let rect2_bounds = RectF::new(72.0, 264.0, 380.0, 48.0);
    let _rect2_id = scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
        region: MosaicRegion::Rect {
            bounds: rect2_bounds,
            corner_radius: 6.0,
            rotation_deg: 0.0,
        },
        effect: MosaicEffect::GaussianBlur,
        strength: 14,
    }));
    // Rect #3: SolidFill over API key
    scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
        region: MosaicRegion::Rect {
            bounds: RectF::new(72.0, 388.0, 360.0, 48.0),
            corner_radius: 6.0,
            rotation_deg: 0.0,
        },
        effect: MosaicEffect::SolidFill {
            color: RgbaColor::rgb(28, 28, 30),
        },
        strength: 12,
    }));
    // Brush #1: Freehand curved Pixelate brush stroke across vibrant tiles!
    scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
        region: MosaicRegion::BrushStroke {
            points: vec![
                PointF::new(675.0, 145.0),
                PointF::new(780.0, 185.0),
                PointF::new(895.0, 140.0),
                PointF::new(1025.0, 210.0),
                PointF::new(1110.0, 175.0),
            ],
            width: 32.0,
        },
        effect: MosaicEffect::Pixelate,
        strength: 12,
    }));
    // Brush #2: Freehand curved GaussianBlur brush stroke across text row 3!
    scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
        region: MosaicRegion::BrushStroke {
            points: vec![
                PointF::new(675.0, 405.0),
                PointF::new(795.0, 392.0),
                PointF::new(930.0, 412.0),
                PointF::new(1070.0, 398.0),
            ],
            width: 34.0,
        },
        effect: MosaicEffect::GaussianBlur,
        strength: 14,
    }));

    // Prepare GPU caches (pixelate tiles + GaussianBlur ROIs) before final render pass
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

    let cursor_local = if rect_mode {
        PointF::new(sel.left() as f32 + 462.0, sel.top() as f32 + 308.0)
    } else {
        PointF::new(sel.left() as f32 + 1025.0, sel.top() as f32 + 210.0)
    };
    let hud_toast = WheelHudState::new_toast(
        "",
        if rect_mode {
            "马赛克 · 拖动方框"
        } else {
            "马赛克 · 涂抹画笔"
        },
        accent,
    );
    let hud_sample_now = hud_toast.updated_at + std::time::Duration::from_millis(160);

    unsafe {
        d2d.SetTarget(&target_bmp);
        d2d.SetDpi(96.0, 96.0);
        d2d.BeginDraw();
        d2d.SetTransform(&crate::gpu_annot::to_d2d_mat!(
            crate::gpu_annot::mat_identity()
        ));

        // 1. Copy base frozen desktop
        d2d.DrawBitmap(
            &frozen_bmp,
            None,
            1.0,
            D2D1_INTERPOLATION_MODE_LINEAR,
            None,
            None,
        );

        // 2. Render all 5 Mosaic annotations (3 Rects + 2 Brush strokes) on the GPU!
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
            None,
        );
        d2d.SetTransform(&crate::gpu_annot::to_d2d_mat!(
            crate::gpu_annot::mat_identity()
        ));

        // 3. Dim mask outside selection
        let mask_col = RgbaColor::rgba(6, 10, 18, if dark { 142 } else { 96 });
        let sl = sel.left() as f32;
        let st = sel.top() as f32;
        let sr_x = sel.right() as f32;
        let sb = sel.bottom() as f32;
        let mb = cache.brush(mask_col, 1.0);
        d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: w as f32, bottom: st }, mb);
        d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: sb, right: w as f32, bottom: h as f32 }, mb);
        d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: st, right: sl, bottom: sb }, mb);
        d2d.FillRectangle(&D2D_RECT_F { left: sr_x, top: st, right: w as f32, bottom: sb }, mb);

        // 4. Luminous selection border
        let sel_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: sl, top: st, right: sr_x, bottom: sb },
            radiusX: 12.0,
            radiusY: 12.0,
        };
        d2d.DrawRoundedRectangle(&sel_rr, cache.brush(accent, 0.24), 7.5, None);
        d2d.DrawRoundedRectangle(&sel_rr, cache.brush(accent, 1.0), 2.4, None);

        // 5. Show selection chrome on Rect #2 in rect_mode so independent editability shines!
        if rect_mode {
            let r2 = selection_local_to_monitor_d2d(rect2_bounds, sel.origin(), mon.bounds.origin());
            let dash = cache.get_ui_dash_style(&factory, 4.0, 3.0);
            d2d.DrawRectangle(&r2, cache.brush(accent, 1.0), 1.8, dash.as_deref());
            for (hx, hy) in [
                (r2.left, r2.top),
                ((r2.left + r2.right) * 0.5, r2.top),
                (r2.right, r2.top),
                (r2.right, (r2.top + r2.bottom) * 0.5),
                (r2.right, r2.bottom),
                ((r2.left + r2.right) * 0.5, r2.bottom),
                (r2.left, r2.bottom),
                (r2.left, (r2.top + r2.bottom) * 0.5),
            ] {
                let h_ell = D2D1_ELLIPSE {
                    point: d2d_pt!(hx, hy),
                    radiusX: 4.5,
                    radiusY: 4.5,
                };
                d2d.FillEllipse(&h_ell, cache.brush(RgbaColor::WHITE, 1.0));
                d2d.DrawEllipse(&h_ell, cache.brush(accent, 1.0), 1.6, None);
            }
        }

        // 6. Live cursor preview ring (Brush) or dashed marquee badge (Rect) + transient HUD toast
        render_cursor_tool_preview_d2d(
            &d2d,
            &factory,
            &dwrite,
            &mut cache,
            cursor_local,
            s,
            AnnotationToolKind::Mosaic,
            &style,
            1,
            true,
        );
        render_wheel_hud_d2d(
            &d2d,
            &dwrite,
            &mut cache,
            &hud_toast,
            cursor_local,
            w as f32,
            h as f32,
            s,
            if rect_mode { 10.0 } else { style.mosaic_brush_width * 0.5 },
            dark,
            accent,
            hud_sample_now,
        );

        // 7. Primary Liquid Glass Toolbar + Anchored Mosaic Style Sub-Toolbar!
        render_toolbar_and_infobar_d2d_cached(
            &d2d,
            &factory,
            &dwrite,
            &mut cache,
            &layout,
            mon.bounds.origin(),
            mon.bounds,
            PhysicalPoint::new(-100, -100),
            s,
            accent,
            config.appearance.theme_mode,
            None,
            None,
            1.0,
        );

        d2d.EndDraw(None, None)
            .map_err(|e| RenderError::D2D1(format!("EndDraw(mosaic preview) failed: {e}")))?;

        staging_bmp
            .CopyFromBitmap(None, &target_bmp, None)
            .map_err(|e| RenderError::D2D1(format!("CopyFromBitmap failed: {e}")))?;
        let mapped = staging_bmp
            .Map(D2D1_MAP_OPTIONS_READ)
            .map_err(|e| RenderError::D2D1(format!("Map(staging) failed: {e}")))?;

        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for row in 0..(h as usize) {
            let src_ptr = mapped.bits.add(row * (mapped.pitch as usize));
            let src_row = std::slice::from_raw_parts(src_ptr, (w as usize) * 4);
            let dst_row = &mut rgba[row * (w as usize) * 4..(row + 1) * (w as usize) * 4];
            for (spx, dpx) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                let a = spx[3];
                if a == 255 {
                    dpx[0] = spx[2];
                    dpx[1] = spx[1];
                    dpx[2] = spx[0];
                    dpx[3] = 255;
                } else if a == 0 {
                    dpx[0] = 0;
                    dpx[1] = 0;
                    dpx[2] = 0;
                    dpx[3] = 0;
                } else {
                    let af = a as f32 / 255.0;
                    dpx[0] = ((spx[2] as f32 / af).min(255.0)).round() as u8;
                    dpx[1] = ((spx[1] as f32 / af).min(255.0)).round() as u8;
                    dpx[2] = ((spx[0] as f32 / af).min(255.0)).round() as u8;
                    dpx[3] = a;
                }
            }
        }
        let _ = staging_bmp.Unmap();

        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    RenderError::Export(format!("create_dir_all failed: {e}"))
                })?;
            }
        }
        let file = std::fs::File::create(out_path)
            .map_err(|e| RenderError::Export(format!("create mosaic preview png failed: {e}")))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RenderError::Export(format!("png header failed: {e}")))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| RenderError::Export(format!("png write failed: {e}")))?;
    }

    drop(cache);
    drop(staging_bmp);
    drop(target_bmp);
    drop(frozen_bmp);
    drop(dwrite);
    drop(factory);
    drop(d2d);
    gpu.release_resources();
    Ok(())
}
