//! Floating Fluent Direct2D 1.1 GPU Toolbar, Style Popover, Interactive Dimension Info Bar,
//! and Live 1–100x GPU Magnifier Loupe layout & rendering for [`crate::overlay::CaptureOverlay`].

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
use windows::core::PCWSTR;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_ROUNDED_RECT,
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
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};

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
    pub auto_mosaic_sync_similar: bool,
    // Text (#9)
    pub text_font_family: String,
    pub text_font_size: f32,
    pub text_bold: bool,
    pub text_italic: bool,
    pub text_has_stroke: bool,
    pub text_has_background: bool,
    pub text_wrap_mode: TextWrapMode,
    // Eraser (#10)
    pub eraser_is_rect: bool,
    pub eraser_width: f32,
    // Spotlight (#11)
    pub spotlight_shape: SpotlightShape,
    pub spotlight_opacity: f32,
    pub spotlight_has_border: bool,
    // Magnifier Callout (#12)
    pub magnifier_shape: MagnifierCalloutShape,
    pub magnifier_zoom: f32,
    pub magnifier_connector: MagnifierConnector,
    pub magnifier_filter_annotations: bool,
    pub magnifier_aa: bool,
    pub magnifier_shadow: bool,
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
            vec![
                RgbaColor::rgb(239, 68, 68),
                RgbaColor::rgb(249, 115, 22),
                RgbaColor::rgb(234, 179, 8),
                RgbaColor::rgb(34, 197, 94),
                RgbaColor::BRAND_BLUE,
                RgbaColor::rgb(168, 85, 247),
                RgbaColor::rgb(30, 30, 30),
                RgbaColor::WHITE,
            ]
        } else {
            ann.common_palette.clone()
        };
        let highlighter_palette = if ann.highlighter_palette.is_empty() {
            vec![
                RgbaColor::rgb(255, 235, 59),
                RgbaColor::rgb(129, 212, 250),
                RgbaColor::rgb(165, 214, 167),
                RgbaColor::rgb(255, 171, 145),
                RgbaColor::rgb(244, 143, 177),
            ]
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
            auto_mosaic_sync_similar: true,
            text_font_family: cfg.appearance.theme_font.clone(),
            text_font_size: 18.0,
            text_bold: false,
            text_italic: false,
            text_has_stroke: false,
            text_has_background: false,
            text_wrap_mode: ann.text_wrap_mode,
            eraser_is_rect: false,
            eraser_width: 12.0,
            spotlight_shape: SpotlightShape::Rectangle,
            spotlight_opacity: 0.70,
            spotlight_has_border: false,
            magnifier_shape: MagnifierCalloutShape::Ellipse,
            magnifier_zoom: 1.5,
            magnifier_connector: MagnifierConnector::Line,
            magnifier_filter_annotations: true,
            magnifier_aa: true,
            magnifier_shadow: false,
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

    /// Mouse wheel primary parameter adjustment for the active tool.
    pub fn adjust_primary_param(&mut self, steps: i32) {
        let delta = steps as f32;
        match self.active_tool {
            Some(AnnotationToolKind::Text) => {
                self.text_font_size = (self.text_font_size + delta * 2.0).clamp(8.0, 120.0);
            }
            Some(AnnotationToolKind::SerialNumber) => {
                self.serial_radius = (self.serial_radius + delta * 1.5).clamp(8.0, 48.0);
            }
            Some(AnnotationToolKind::Highlighter) => {
                self.highlighter_width = (self.highlighter_width + delta * 2.0).clamp(4.0, 80.0);
            }
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                let s = (self.mosaic_strength as i32 + steps * 5).clamp(5, 100);
                self.mosaic_strength = s as u8;
            }
            Some(AnnotationToolKind::Eraser) => {
                self.eraser_width = (self.eraser_width + delta * 2.0).clamp(4.0, 100.0);
            }
            Some(AnnotationToolKind::Spotlight) => {
                self.spotlight_opacity = (self.spotlight_opacity + delta * 0.05).clamp(0.1, 1.0);
            }
            Some(AnnotationToolKind::MagnifierCallout) => {
                self.magnifier_zoom = ((self.magnifier_zoom + delta * 0.1) * 10.0).round() / 10.0;
                self.magnifier_zoom = self.magnifier_zoom.clamp(1.0, 8.0);
            }
            Some(AnnotationToolKind::Watermark) => {
                self.watermark_font_size =
                    (self.watermark_font_size + delta * 2.0).clamp(8.0, 80.0);
            }
            Some(AnnotationToolKind::Pencil) => {
                self.stroke_width = (self.stroke_width + delta).clamp(1.0, self.pencil_max_width);
            }
            _ => {
                self.stroke_width = (self.stroke_width + delta).clamp(1.0, 40.0);
            }
        }
    }

    /// `Ctrl + Wheel` secondary parameter adjustment (opacity / stroke / spacing).
    pub fn adjust_secondary_param(&mut self, steps: i32) {
        let delta = steps as f32;
        match self.active_tool {
            Some(AnnotationToolKind::Watermark) => {
                let op = (self.watermark_opacity as i32 + steps * 5).clamp(10, 100);
                self.watermark_opacity = op as u8;
            }
            _ => {
                self.opacity = (self.opacity + delta * 0.05).clamp(0.1, 1.0);
            }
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
                if self.geometry_is_ellipse {
                    "椭圆"
                } else {
                    "矩形"
                }
            }
            Some(AnnotationToolKind::Polyline) => {
                if self.polyline_smooth {
                    "曲线"
                } else {
                    "折线"
                }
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
                HighlighterBlend::Multiply => "正片叠底",
                HighlighterBlend::SemiTransparent => "半透明",
            },
            Some(AnnotationToolKind::Mosaic | AnnotationToolKind::AutoMosaic) => {
                match self.mosaic_effect {
                    MosaicEffect::Pixelate => "马赛克",
                    MosaicEffect::GaussianBlur => "模糊",
                    MosaicEffect::SolidFill { .. } => "纯色填充",
                    MosaicEffect::SmartErase => "智能擦除",
                }
            }
            Some(AnnotationToolKind::Spotlight) => match self.spotlight_shape {
                SpotlightShape::Rectangle => "矩形",
                SpotlightShape::Ellipse => "椭圆",
            },
            Some(AnnotationToolKind::MagnifierCallout) => match self.magnifier_connector {
                MagnifierConnector::Line => "直线",
                MagnifierConnector::DotLine => "点线",
                MagnifierConnector::ShapeFrame => "形状",
                MagnifierConnector::Hidden => "隐藏",
            },
            Some(AnnotationToolKind::Watermark) => match self.watermark_layout {
                WatermarkLayout::DiagonalTile => "斜向平铺",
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
                if self.geometry_filled {
                    "填充"
                } else {
                    "描边"
                }
            }
            Some(AnnotationToolKind::Polyline) => {
                if self.polyline_filled {
                    "填充"
                } else {
                    "描边"
                }
            }
            Some(AnnotationToolKind::SerialNumber) => match self.serial_style {
                SerialBadgeStyle::FilledCircle => "实心圆",
                SerialBadgeStyle::OutlinedFilledCircle => "描边圆",
                SerialBadgeStyle::HollowCircle => "空心圆",
                SerialBadgeStyle::TextOnly => "纯文字",
                SerialBadgeStyle::RoundedSquare => "圆角框",
            },
            Some(AnnotationToolKind::Highlighter) => {
                if self.highlighter_is_rect {
                    "矩形"
                } else {
                    "直线"
                }
            }
            Some(AnnotationToolKind::Mosaic) => {
                if self.mosaic_is_rect {
                    "矩形"
                } else {
                    "画笔"
                }
            }
            Some(AnnotationToolKind::AutoMosaic) => {
                if self.auto_mosaic_sync_similar {
                    "同步开"
                } else {
                    "同步关"
                }
            }
            Some(AnnotationToolKind::Text) => {
                if self.text_has_background {
                    "背景开"
                } else {
                    "背景关"
                }
            }
            Some(AnnotationToolKind::Eraser) => {
                if self.eraser_is_rect {
                    "矩形"
                } else {
                    "画笔"
                }
            }
            Some(AnnotationToolKind::Spotlight) => {
                if self.spotlight_has_border {
                    "边框开"
                } else {
                    "边框关"
                }
            }
            Some(AnnotationToolKind::Watermark) => {
                if self.watermark_auto_stroke {
                    "描边开"
                } else {
                    "描边关"
                }
            }
            _ => match self.dash {
                LineDashStyle::Solid => "实线",
                LineDashStyle::Dash => "虚线",
                LineDashStyle::Dot => "点线",
                LineDashStyle::DashDot => "点划线",
                LineDashStyle::DashDotDot => "双点划",
                LineDashStyle::Wavy => "波浪线",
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

/// Action emitted when clicking a button or swatch on the Fluent Floating Toolbar or Info Bar.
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

/// Computed layout for the Floating Fluent Toolbar (primary bar + optional secondary bar + popover + interactive InfoBar).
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

    /// Compute crisp, monitor-clamped interactive InfoBar, primary/secondary toolbars, and
    /// context-sensitive style popover in virtual-desktop physical coordinates.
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
            SizeTier::Large => 1.15,
        };
        let s = params.dpi_scale.clamp(1.0, 3.0);
        let px = |v: f32| (v * s).round() as i32;
        let u = |v: f32| (v * s).round().max(1.0) as u32;

        let monitor_bounds = desktop
            .monitor_for_rect(selection)
            .map(|m| m.bounds)
            .unwrap_or(desktop.bounds);

        // 1. Interactive Dimension & Effects Info Bar (above top-left of selection, or tucked inside)
        let gap = px(8.0);
        if params.show_info_bar {
            layout.info_bar_visible = true;
            let info_pad = px(4.0);
            let info_h = u(28.0);
            let pill_h = u(22.0);
            let pill_gap = px(4.0);

            let (dw, dh, unit_s) = match params.display_unit {
                DisplayUnit::Px => (selection.width as f32, selection.height as f32, "px"),
                DisplayUnit::Dp => (
                    selection.width as f32 / s.max(1.0),
                    selection.height as f32 / s.max(1.0),
                    "dp",
                ),
            };
            let dim_label = format!("{}×{}", dw.round() as u32, dh.round() as u32);
            let mode_label = match params.capture_mode {
                CaptureShapeMode::Rectangle => "矩形",
                CaptureShapeMode::Freehand => "自由",
                CaptureShapeMode::Polyline { .. } => "折线",
                CaptureShapeMode::MultiWindow => "多窗",
            };
            let corner_label = if params.corner_radius > 0 {
                format!("圆角 {}", params.corner_radius)
            } else {
                "圆角".into()
            };
            let (fx_label, has_fx) = match params.frame_effect {
                Some(CaptureFrameEffect::Shadow { strength, .. }) => {
                    (format!("阴影 {strength}"), true)
                }
                Some(CaptureFrameEffect::Border { width, .. }) => {
                    (format!("边框 {width}px"), true)
                }
                None => ("阴影/边框".into(), false),
            };

            let mut specs: Vec<(u32, String, &'static str, ToolbarCommand, bool)> = vec![
                (
                    u(84.0),
                    dim_label,
                    "点击输入精确宽高 (如 800x600)",
                    ToolbarCommand::EditDimensions,
                    params.editing_dims,
                ),
                (
                    u(28.0),
                    unit_s.to_string(),
                    "切换 px / dp 单位",
                    ToolbarCommand::ToggleUnit,
                    params.display_unit == DisplayUnit::Dp,
                ),
                (
                    u(42.0),
                    mode_label.to_string(),
                    "切换截图模式 (Ctrl+Tab)",
                    ToolbarCommand::CycleCaptureMode,
                    params.capture_mode != CaptureShapeMode::Rectangle,
                ),
            ];

            // Visible [+ 增加区域] / [- 减去区域] boolean toggles for non-rect modes (`P0-04`)
            if params.capture_mode != CaptureShapeMode::Rectangle {
                specs.push((
                    u(66.0),
                    "+ 增加区域".into(),
                    "布尔叠加：增加选区",
                    ToolbarCommand::SetBoolOp(RegionBoolOp::Add),
                    params.bool_op == RegionBoolOp::Add,
                ));
                specs.push((
                    u(66.0),
                    "- 减去区域".into(),
                    "布尔扣除：减去选区",
                    ToolbarCommand::SetBoolOp(RegionBoolOp::Subtract),
                    params.bool_op == RegionBoolOp::Subtract,
                ));
            }

            // Rounded corners (0..=100px) & Shadow/Border controls (`P0-08`)
            specs.push((
                u(56.0),
                corner_label,
                "切换圆角 (0-100px，滚轮微调)",
                ToolbarCommand::CycleCornerRadius,
                params.corner_radius > 0,
            ));
            specs.push((
                u(66.0),
                fx_label,
                "切换阴影 / 边框特效",
                ToolbarCommand::CycleFrameEffect,
                has_fx,
            ));
            if has_fx {
                specs.push((
                    u(22.0),
                    "-".into(),
                    "减小阴影强度 / 边框宽度",
                    ToolbarCommand::AdjustFrameEffect(-1),
                    false,
                ));
                specs.push((
                    u(22.0),
                    "+".into(),
                    "增大阴影强度 / 边框宽度",
                    ToolbarCommand::AdjustFrameEffect(1),
                    false,
                ));
            }
            specs.push((
                u(40.0),
                "刷新".into(),
                "刷新截屏画面 (F5)",
                ToolbarCommand::RefreshFrame,
                false,
            ));

            let content_w: u32 = specs.iter().map(|s| s.0).sum::<u32>()
                + (specs.len().saturating_sub(1) as u32) * (pill_gap as u32);
            let info_w = (info_pad * 2) as u32 + content_w;

            let mut info_x = selection.left();
            let mut info_y = selection.top() - info_h as i32 - gap;
            if info_y < monitor_bounds.top() + px(4.0) {
                info_y = selection.top() + gap;
            }
            let info_min_x = monitor_bounds.left() + px(4.0);
            let info_max_x = (monitor_bounds.right() - info_w as i32 - px(4.0)).max(info_min_x);
            info_x = info_x.clamp(info_min_x, info_max_x);
            layout.info_bar = PhysicalRect::new(info_x, info_y, info_w, info_h);

            let mut ix = info_x + info_pad;
            let iy = info_y + ((info_h as i32 - pill_h as i32) / 2);
            for (bw, label, tooltip, cmd, active) in specs {
                layout.info_buttons.push(ToolbarButton {
                    bounds: PhysicalRect::new(ix, iy, bw, pill_h),
                    label,
                    tooltip,
                    command: cmd,
                    active,
                    enabled: true,
                    swatch_color: None,
                    accent: false,
                });
                ix += bw as i32 + pill_gap;
            }
        }

        if !params.show_toolbar {
            return layout;
        }
        layout.visible = true;

        // 2. Primary Toolbar: ALL 13 PixPin tools + Undo/Redo + core actions
        let tool_btn_w = u(30.0 * icon_mult);
        let cjk_btn_w = u(38.0 * icon_mult);
        let btn_h = u(30.0 * icon_mult);
        let btn_gap = px(3.0);
        let pad = px(6.0);

        // Crisp Unicode/CJK-safe symbols (no monochrome-clipped color emoji!)
        let tool_specs: &[(&str, &str, AnnotationToolKind)] = &[
            ("□", "矩形/椭圆 (Shift+1)", AnnotationToolKind::Geometry),
            ("∿", "折线 (Shift+2)", AnnotationToolKind::Polyline),
            ("↗", "箭头 (Shift+3)", AnnotationToolKind::Arrow),
            ("①", "序号 (Shift+4)", AnnotationToolKind::SerialNumber),
            ("✎", "铅笔 (Shift+5)", AnnotationToolKind::Pencil),
            ("▌", "荧光笔 (Shift+6)", AnnotationToolKind::Highlighter),
            ("▦", "马赛克 / 智能擦除 (Shift+7)", AnnotationToolKind::Mosaic),
            ("隐", "自动马赛克 [Pro] (Shift+[)", AnnotationToolKind::AutoMosaic),
            ("T", "文字 (Shift+8)", AnnotationToolKind::Text),
            ("⌫", "橡皮擦 (Shift+9)", AnnotationToolKind::Eraser),
            ("◉", "聚光灯 (Shift+0)", AnnotationToolKind::Spotlight),
            ("⊕", "放大镜标注 (Shift+=)", AnnotationToolKind::MagnifierCallout),
            ("印", "水印 (Shift+-)", AnnotationToolKind::Watermark),
        ];

        let primary_actions: &[(&str, &str, ToolbarCommand, bool, u32)] = &[
            ("↶", "撤销 (Ctrl+Z)", ToolbarCommand::Undo, false, tool_btn_w),
            ("↷", "重做 (Ctrl+Y)", ToolbarCommand::Redo, false, tool_btn_w),
            (
                "OCR",
                "文字识别 (Shift+C)",
                ToolbarCommand::ExecuteAction(ShotAction::CopyOcrText),
                false,
                cjk_btn_w,
            ),
            (
                "长图",
                "长截图 (L)",
                ToolbarCommand::ExecuteAction(ShotAction::LongShot),
                false,
                cjk_btn_w,
            ),
            (
                "录屏",
                "录屏 (G)",
                ToolbarCommand::ExecuteAction(ShotAction::GifShot),
                false,
                cjk_btn_w,
            ),
            (
                "保存",
                "保存 (Ctrl+S)",
                ToolbarCommand::ExecuteAction(ShotAction::Save),
                false,
                cjk_btn_w,
            ),
            (
                "贴图",
                "贴图 (Ctrl+T)",
                ToolbarCommand::ExecuteAction(ShotAction::Pin),
                false,
                cjk_btn_w,
            ),
            (
                "复制",
                "复制 (Enter)",
                ToolbarCommand::ExecuteAction(ShotAction::Copy),
                true,
                cjk_btn_w,
            ),
            (
                "✕",
                "关闭 (Esc)",
                ToolbarCommand::ExecuteAction(ShotAction::Close),
                false,
                tool_btn_w,
            ),
        ];

        let tools_w = (tool_specs.len() as u32) * tool_btn_w
            + (tool_specs.len().saturating_sub(1) as u32) * (btn_gap as u32);
        let actions_w: u32 = primary_actions.iter().map(|a| a.4).sum::<u32>()
            + (primary_actions.len().saturating_sub(1) as u32) * (btn_gap as u32);
        let primary_w = (pad * 2) as u32 + tools_w + actions_w + u(12.0);
        let primary_h = btn_h + (pad * 2) as u32;

        let row_gap = px(6.0);
        let sec_h = if params.show_secondary {
            primary_h + row_gap as u32
        } else {
            0
        };
        let pop_h_px = u(36.0);
        let pop_h = if style.active_tool.is_some() {
            pop_h_px + row_gap as u32
        } else {
            0
        };
        let total_stack_h = primary_h + sec_h + pop_h;

        // Place below selection bottom-right; if overflowing bottom, flip ABOVE selection
        // and stack secondary_bar & style_popover UPWARD so they NEVER overlap the selection (`P2-01`)!
        let mut bar_x = selection.right() - primary_w as i32;
        let below_y = selection.bottom() + gap;
        let mut flipped_above = false;
        let bar_y = if below_y + total_stack_h as i32 <= monitor_bounds.bottom() - px(4.0) {
            below_y
        } else {
            let above_primary_y = selection.top() - primary_h as i32 - gap;
            if above_primary_y - (sec_h + pop_h) as i32 >= monitor_bounds.top() + px(4.0) {
                flipped_above = true;
                above_primary_y
            } else if above_primary_y >= monitor_bounds.top() + px(4.0) {
                flipped_above = true;
                above_primary_y
            } else {
                // Selection spans nearly full monitor height: tuck cleanly near bottom inside monitor
                flipped_above = true;
                (monitor_bounds.bottom() - primary_h as i32 - px(8.0))
                    .max(monitor_bounds.top() + px(4.0))
            }
        };

        let bar_min_x = monitor_bounds.left() + px(4.0);
        let bar_max_x = (monitor_bounds.right() - primary_w as i32 - px(4.0)).max(bar_min_x);
        bar_x = bar_x.clamp(bar_min_x, bar_max_x);
        layout.primary_bar = PhysicalRect::new(bar_x, bar_y, primary_w, primary_h);

        let mut cx = bar_x + pad;
        let cy = bar_y + pad;
        for &(label, tooltip, kind) in tool_specs {
            layout.buttons.push(ToolbarButton {
                bounds: PhysicalRect::new(cx, cy, tool_btn_w, btn_h),
                label: label.into(),
                tooltip,
                command: ToolbarCommand::SelectTool(kind),
                active: style.active_tool == Some(kind),
                enabled: true,
                swatch_color: None,
                accent: false,
            });
            cx += tool_btn_w as i32 + btn_gap;
        }
        cx += px(8.0); // subtle visual separator between tools and actions

        for &(label, tooltip, cmd, accent, bw) in primary_actions {
            let enabled = match cmd {
                ToolbarCommand::Undo => params.can_undo,
                ToolbarCommand::Redo => params.can_redo,
                _ => true,
            };
            layout.buttons.push(ToolbarButton {
                bounds: PhysicalRect::new(cx, cy, bw, btn_h),
                label: label.into(),
                tooltip,
                command: cmd,
                active: false,
                enabled,
                swatch_color: None,
                accent,
            });
            cx += bw as i32 + btn_gap;
        }

        // 3. Secondary Action Row (Translate, Table, Formula, Doc, QR, Stitch, WinPin, QuickSave, Print)
        let mut cursor_y_down = bar_y + primary_h as i32 + row_gap;
        let mut cursor_y_up = bar_y - row_gap;
        if params.show_secondary {
            let sec_specs: &[(&str, &str, ToolbarCommand)] = &[
                (
                    "翻译",
                    "AI 翻译 (Ctrl+Q)",
                    ToolbarCommand::ExecuteAction(ShotAction::Translate),
                ),
                (
                    "表格",
                    "表格识别 (Shift+Q)",
                    ToolbarCommand::ExecuteAction(ShotAction::OcrTable),
                ),
                (
                    "公式",
                    "公式识别 (Shift+F)",
                    ToolbarCommand::ExecuteAction(ShotAction::LatexRecognition),
                ),
                (
                    "文档",
                    "文档识别 (Shift+E)",
                    ToolbarCommand::ExecuteAction(ShotAction::OcrDocument),
                ),
                (
                    "扫码",
                    "二维码识别 (Q)",
                    ToolbarCommand::ExecuteAction(ShotAction::CopyQrCodeText),
                ),
                ("拼图", "拼图 (Alt+D)", ToolbarCommand::OpenStitch),
                (
                    "窗贴",
                    "窗口贴图 (Alt+W)",
                    ToolbarCommand::ExecuteAction(ShotAction::WinRoi),
                ),
                (
                    "快存",
                    "快速保存 (Ctrl+Shift+S)",
                    ToolbarCommand::ExecuteAction(ShotAction::QuickSave),
                ),
                (
                    "打印",
                    "打印 (Ctrl+P)",
                    ToolbarCommand::ExecuteAction(ShotAction::Print),
                ),
            ];
            let sec_btn_w = u(40.0 * icon_mult);
            let sec_w = (pad * 2) as u32
                + (sec_specs.len() as u32) * sec_btn_w
                + ((sec_specs.len().saturating_sub(1)) as u32) * (btn_gap as u32);
            let sec_min_x = monitor_bounds.left() + px(4.0);
            let sec_max_x = (monitor_bounds.right() - sec_w as i32 - px(4.0)).max(sec_min_x);
            let sec_x = (bar_x + primary_w as i32 - sec_w as i32).clamp(sec_min_x, sec_max_x);
            let sec_y = if flipped_above {
                let y = (cursor_y_up - primary_h as i32).max(monitor_bounds.top() + px(4.0));
                cursor_y_up = y - row_gap;
                y
            } else {
                let y = cursor_y_down;
                cursor_y_down += primary_h as i32 + row_gap;
                y
            };
            let sec_bar = PhysicalRect::new(sec_x, sec_y, sec_w, primary_h);
            layout.secondary_bar = Some(sec_bar);

            let mut sx = sec_x + pad;
            let sy = sec_y + pad;
            for &(label, tooltip, cmd) in sec_specs {
                layout.buttons.push(ToolbarButton {
                    bounds: PhysicalRect::new(sx, sy, sec_btn_w, btn_h),
                    label: label.into(),
                    tooltip,
                    command: cmd,
                    active: false,
                    enabled: true,
                    swatch_color: None,
                    accent: false,
                });
                sx += sec_btn_w as i32 + btn_gap;
            }
        }

        // 4. Context-Sensitive Style Popover (when an annotation tool is selected)
        if let Some(active_tool) = style.active_tool {
            let sw_size = u(20.0);
            let palette = style.current_palette();
            let ctrl_w = u(62.0);

            // Extra per-tool action buttons
            let extra_btns: Vec<(u32, String, &'static str, ToolbarCommand, bool)> = match active_tool {
                AnnotationToolKind::Text => vec![
                    (u(24.0), "B".into(), "加粗", ToolbarCommand::ToggleTextBold, style.text_bold),
                    (u(24.0), "I".into(), "斜体", ToolbarCommand::ToggleTextItalic, style.text_italic),
                    (
                        u(38.0),
                        "描边".into(),
                        "文字描边",
                        ToolbarCommand::ToggleTextStroke,
                        style.text_has_stroke,
                    ),
                ],
                AnnotationToolKind::Watermark => vec![
                    (
                        u(66.0),
                        if params.editing_watermark {
                            "完成编辑".into()
                        } else {
                            "编辑水印".into()
                        },
                        "点击行内编辑水印文本 (支持 $yyyy-MM-dd$)",
                        ToolbarCommand::EditWatermarkText,
                        params.editing_watermark,
                    ),
                    (
                        u(42.0),
                        "清除".into(),
                        "移除水印",
                        ToolbarCommand::ClearWatermark,
                        false,
                    ),
                ],
                AnnotationToolKind::Eraser => vec![(
                    u(60.0),
                    "全部清除".into(),
                    "清除当前全部标注 (Ctrl+Shift+Z)",
                    ToolbarCommand::ClearAllAnnotations,
                    false,
                )],
                AnnotationToolKind::AutoMosaic => vec![(
                    u(62.0),
                    if style.auto_mosaic_sync_similar {
                        "同步同类".into()
                    } else {
                        "单独切换".into()
                    },
                    "点击隐私框时同步切换相同头像/昵称",
                    ToolbarCommand::ToggleAutoMosaicSync,
                    style.auto_mosaic_sync_similar,
                )],
                _ => Vec::new(),
            };
            let extra_w: u32 = extra_btns.iter().map(|b| b.0 + u(4.0)).sum();

            let pop_w = (pad * 2) as u32
                + u(26.0) * 2
                + ctrl_w * 2
                + extra_w
                + (palette.len() as u32) * (sw_size + u(4.0))
                + u(28.0);
            let pop_min_x = monitor_bounds.left() + px(4.0);
            let pop_max_x = (monitor_bounds.right() - pop_w as i32 - px(4.0)).max(pop_min_x);
            let pop_x = bar_x.clamp(pop_min_x, pop_max_x);
            let pop_y = if flipped_above {
                (cursor_y_up - pop_h_px as i32).max(monitor_bounds.top() + px(4.0))
            } else if cursor_y_down + pop_h_px as i32 <= monitor_bounds.bottom() - px(4.0) {
                cursor_y_down
            } else {
                (bar_y - pop_h_px as i32 - row_gap).max(monitor_bounds.top() + px(4.0))
            };
            layout.style_popover = Some(PhysicalRect::new(pop_x, pop_y, pop_w, pop_h_px));

            let mut px_cur = pop_x + pad;
            let py_mid = pop_y + ((pop_h_px as i32 - u(24.0) as i32) / 2);

            // Size - / +
            layout.buttons.push(ToolbarButton {
                bounds: PhysicalRect::new(px_cur, py_mid, u(24.0), u(24.0)),
                label: "-".into(),
                tooltip: "减小线宽 / 尺寸（Ctrl+滚轮调透明度）",
                command: ToolbarCommand::DecreaseSize,
                active: false,
                enabled: true,
                swatch_color: None,
                accent: false,
            });
            px_cur += u(28.0) as i32;

            layout.buttons.push(ToolbarButton {
                bounds: PhysicalRect::new(px_cur, py_mid, u(24.0), u(24.0)),
                label: "+".into(),
                tooltip: "增大线宽 / 尺寸（Ctrl+滚轮调透明度）",
                command: ToolbarCommand::IncreaseSize,
                active: false,
                enabled: true,
                swatch_color: None,
                accent: false,
            });
            px_cur += u(30.0) as i32;

            // Variant cycler
            layout.buttons.push(ToolbarButton {
                bounds: PhysicalRect::new(px_cur, py_mid, ctrl_w, u(24.0)),
                label: style.variant_label().into(),
                tooltip: "切换工具样式 (Tab)",
                command: ToolbarCommand::CycleVariant,
                active: false,
                enabled: true,
                swatch_color: None,
                accent: false,
            });
            px_cur += ctrl_w as i32 + px(4.0);

            // Fill / Stroke / Mode toggle
            layout.buttons.push(ToolbarButton {
                bounds: PhysicalRect::new(px_cur, py_mid, ctrl_w, u(24.0)),
                label: style.mode_label().into(),
                tooltip: "切换填充 / 描边 / 边框 / 样式",
                command: ToolbarCommand::ToggleFillOrMode,
                active: style.geometry_filled
                    || style.polyline_filled
                    || style.mosaic_is_rect
                    || style.text_has_background
                    || style.spotlight_has_border
                    || (active_tool == AnnotationToolKind::AutoMosaic
                        && style.auto_mosaic_sync_similar),
                enabled: true,
                swatch_color: None,
                accent: false,
            });
            px_cur += ctrl_w as i32 + px(4.0);

            // Extra per-tool controls
            for (ew, elabel, etip, ecmd, eact) in extra_btns {
                layout.buttons.push(ToolbarButton {
                    bounds: PhysicalRect::new(px_cur, py_mid, ew, u(24.0)),
                    label: elabel,
                    tooltip: etip,
                    command: ecmd,
                    active: eact,
                    enabled: true,
                    swatch_color: None,
                    accent: false,
                });
                px_cur += ew as i32 + px(4.0);
            }
            px_cur += px(4.0);

            // Color swatches
            let active_col = style.current_color();
            let sw_y = pop_y + ((pop_h_px as i32 - sw_size as i32) / 2);
            for &col in palette {
                layout.buttons.push(ToolbarButton {
                    bounds: PhysicalRect::new(px_cur, sw_y, sw_size, sw_size),
                    label: String::new(),
                    tooltip: "选择颜色（按 C 吸取像素色）",
                    command: ToolbarCommand::PickColor(col),
                    active: col == active_col,
                    enabled: true,
                    swatch_color: Some(col),
                    accent: false,
                });
                px_cur += (sw_size + u(4.0)) as i32;
            }
        }

        layout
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
}

// ============================================================================
// Direct2D 1.1 Fluent GPU Drawing Helpers (Monitor-Local Coordinates)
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

/// Draw the Floating Fluent GPU Toolbar, Style Popover, and Interactive Dimension Info Bar onto `d2d`
/// for the monitor rooted at `mon_origin`.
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
    let dark = !matches!(theme, ThemeMode::Light);
    let surface = if dark {
        RgbaColor::rgba(28, 30, 36, 238)
    } else {
        RgbaColor::rgba(248, 250, 252, 242)
    };
    let border_col = if dark {
        RgbaColor::rgba(255, 255, 255, 36)
    } else {
        RgbaColor::rgba(0, 0, 0, 28)
    };
    let text_col = if dark {
        RgbaColor::rgb(242, 244, 248)
    } else {
        RgbaColor::rgb(26, 29, 36)
    };
    let hover_col = if dark {
        RgbaColor::rgba(255, 255, 255, 30)
    } else {
        RgbaColor::rgba(0, 0, 0, 18)
    };

    unsafe {
        let Ok(surface_brush) = d2d.CreateSolidColorBrush(&d2d_color(surface, 1.0), None) else {
            return;
        };
        let Ok(border_brush) = d2d.CreateSolidColorBrush(&d2d_color(border_col, 1.0), None) else {
            return;
        };
        let Ok(text_brush) = d2d.CreateSolidColorBrush(&d2d_color(text_col, 1.0), None) else {
            return;
        };
        let Ok(dim_text_brush) = d2d.CreateSolidColorBrush(&d2d_color(text_col, 0.45), None) else {
            return;
        };
        let Ok(hover_brush) = d2d.CreateSolidColorBrush(&d2d_color(hover_col, 1.0), None) else {
            return;
        };
        let Ok(accent_brush) = d2d.CreateSolidColorBrush(&d2d_color(accent, 1.0), None) else {
            return;
        };
        let Ok(white_brush) = d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None)
        else {
            return;
        };

        let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
        let font_sz = (11.5 * dpi_scale.clamp(1.0, 2.5)).clamp(10.0, 28.0);
        let Ok(text_fmt) = dwrite.CreateTextFormat(
            PCWSTR(font_name.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font_sz,
            PCWSTR(locale.as_ptr()),
        ) else {
            return;
        };
        let _ = text_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = text_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let mut hovered_tip: Option<(&ToolbarButton, D2D_RECT_F)> = None;

        // 1. Interactive Dimension & Effects Info Bar
        if layout.info_bar_visible && layout.info_bar.intersects(mon_bounds) {
            let rr = D2D1_ROUNDED_RECT {
                rect: to_local_rect(layout.info_bar, mon_origin),
                radiusX: 6.0,
                radiusY: 6.0,
            };
            d2d.FillRoundedRectangle(&rr, &surface_brush);
            d2d.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);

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
                    radiusX: 4.0,
                    radiusY: 4.0,
                };
                if btn.active {
                    d2d.FillRoundedRectangle(&brr, &accent_brush);
                } else if hovered {
                    d2d.FillRoundedRectangle(&brr, &hover_brush);
                }
                let display_label = if btn.command == ToolbarCommand::EditDimensions {
                    if let Some(ed) = editing_dims_text {
                        format!("{ed}|")
                    } else {
                        btn.label.clone()
                    }
                } else {
                    btn.label.clone()
                };
                let wide: Vec<u16> = display_label.encode_utf16().collect();
                let fg = if btn.active {
                    &white_brush
                } else {
                    &text_brush
                };
                d2d.DrawText(
                    &wide,
                    &text_fmt,
                    &r,
                    fg,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }

        if layout.visible {
            // 2. Panel backdrops (Primary bar, Secondary bar, Style Popover)
            let panels = [
                Some(layout.primary_bar),
                layout.secondary_bar,
                layout.style_popover,
            ];
            for panel in panels.into_iter().flatten() {
                if !panel.intersects(mon_bounds) {
                    continue;
                }
                let rr = D2D1_ROUNDED_RECT {
                    rect: to_local_rect(panel, mon_origin),
                    radiusX: 8.0,
                    radiusY: 8.0,
                };
                d2d.FillRoundedRectangle(&rr, &surface_brush);
                d2d.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
            }

            // Reusable swatch brush
            let swatch_brush = d2d
                .CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None)
                .ok();

            // 3. Buttons & Swatches
            for btn in &layout.buttons {
                if !btn.bounds.intersects(mon_bounds) {
                    continue;
                }
                let r = to_local_rect(btn.bounds, mon_origin);
                let hovered = btn.enabled && btn.bounds.contains(hover_pt);
                if hovered && !btn.tooltip.is_empty() {
                    hovered_tip = Some((btn, r));
                }

                if let Some(swatch) = btn.swatch_color {
                    let cx = (r.left + r.right) * 0.5;
                    let cy = (r.top + r.bottom) * 0.5;
                    let rad = ((r.right - r.left).min(r.bottom - r.top) * 0.42).max(4.0);
                    let ell = D2D1_ELLIPSE {
                        point: d2d_pt!(cx, cy),
                        radiusX: rad,
                        radiusY: rad,
                    };
                    if let Some(ref sb) = swatch_brush {
                        sb.SetColor(&d2d_color(swatch, 1.0));
                        d2d.FillEllipse(&ell, sb);
                    }
                    if btn.active {
                        let ring = D2D1_ELLIPSE {
                            point: ell.point,
                            radiusX: rad + 2.0,
                            radiusY: rad + 2.0,
                        };
                        d2d.DrawEllipse(&ring, &accent_brush, 2.0, None);
                    } else {
                        d2d.DrawEllipse(&ell, &border_brush, 1.0, None);
                    }
                    continue;
                }

                let rr = D2D1_ROUNDED_RECT {
                    rect: r,
                    radiusX: 5.0,
                    radiusY: 5.0,
                };
                if btn.active || btn.accent {
                    d2d.FillRoundedRectangle(&rr, &accent_brush);
                } else if hovered {
                    d2d.FillRoundedRectangle(&rr, &hover_brush);
                }

                let wide: Vec<u16> = btn.label.encode_utf16().collect();
                let fg = if btn.active || btn.accent {
                    &white_brush
                } else if btn.enabled {
                    &text_brush
                } else {
                    &dim_text_brush
                };
                d2d.DrawText(
                    &wide,
                    &text_fmt,
                    &r,
                    fg,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            // Inline Watermark text input pill directly beneath/above style popover when editing
            if let (Some(wm_txt), Some(pop)) = (editing_watermark_text, layout.style_popover) {
                if pop.intersects(mon_bounds) {
                    let s = dpi_scale.clamp(1.0, 2.5);
                    let pr = to_local_rect(pop, mon_origin);
                    let bar_h = 30.0 * s;
                    let bar_w = (pr.right - pr.left).max(280.0 * s);
                    let y = if pr.bottom + bar_h + 6.0 <= mon_bounds.height as f32 {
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
                    let rr = D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    };
                    d2d.FillRoundedRectangle(&rr, &surface_brush);
                    d2d.DrawRoundedRectangle(&rr, &accent_brush, 1.5, None);
                    let display = format!("水印文字: {wm_txt}|  (Enter 确认 / Esc 退出)");
                    let wide: Vec<u16> = display.encode_utf16().collect();
                    let inner = D2D_RECT_F {
                        left: rect.left + 8.0 * s,
                        top: rect.top,
                        right: rect.right - 8.0 * s,
                        bottom: rect.bottom,
                    };
                    let _ = text_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    d2d.DrawText(
                        &wide,
                        &text_fmt,
                        &inner,
                        &text_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                    let _ = text_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                }
            }
        }

        // 4. Hovered button Chinese tooltip pill
        if let Some((btn, br)) = hovered_tip {
            let s = dpi_scale.clamp(1.0, 2.5);
            let char_units: f32 = btn
                .tooltip
                .chars()
                .map(|c| if c.is_ascii() { 0.62 } else { 1.08 })
                .sum();
            let tip_w = (char_units * font_sz + 18.0 * s).clamp(72.0 * s, 340.0 * s);
            let tip_h = 24.0 * s;
            let mon_w = mon_bounds.width as f32;
            let mon_h = mon_bounds.height as f32;
            let cx = (br.left + br.right) * 0.5;
            let tx = (cx - tip_w * 0.5).clamp(4.0, (mon_w - tip_w - 4.0).max(4.0));
            let ty = if br.top >= tip_h + 8.0 * s {
                br.top - tip_h - 6.0 * s
            } else {
                (br.bottom + 6.0 * s).min((mon_h - tip_h - 4.0).max(4.0))
            };
            let tip_rect = D2D_RECT_F {
                left: tx,
                top: ty,
                right: tx + tip_w,
                bottom: ty + tip_h,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect: tip_rect,
                radiusX: 5.0,
                radiusY: 5.0,
            };
            d2d.FillRoundedRectangle(&rr, &surface_brush);
            d2d.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
            let wide: Vec<u16> = btn.tooltip.encode_utf16().collect();
            d2d.DrawText(
                &wide,
                &text_fmt,
                &tip_rect,
                &text_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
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

/// Render the Live GPU Magnifier Loupe honoring full `1..=100x` zoom, `smooth_scaling`,
/// and ALL 8 `MagnifierSettings` content flags with O(1) GPU bitmap blitting (zero per-cell brush loop!).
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
    if !mon_bounds.contains(cursor_pt) {
        return;
    }

    let s = dpi_scale.clamp(1.0, 2.5);
    let (view_px, cell_px, visible_cells) = compute_magnifier_metrics(mag.zoom_factor, s);
    let footer_h = (if mag.show_shortcut_hints { 68.0 } else { 42.0 }) * s;
    let total_w = view_px.max(216.0 * s);
    let total_h = view_px + footer_h;

    let lx = (cursor_pt.x - mon_origin.x) as f32;
    let ly = (cursor_pt.y - mon_origin.y) as f32;
    let mon_w = mon_bounds.width as f32;
    let mon_h = mon_bounds.height as f32;

    let off = 22.0 * s;
    let mut box_x = lx + off;
    let mut box_y = ly + off;
    if box_x + total_w > mon_w - 6.0 {
        box_x = (lx - off - total_w).max(6.0);
    }
    if box_y + total_h > mon_h - 6.0 {
        box_y = (ly - off - total_h).max(6.0);
    }
    let grid_x = box_x + (total_w - view_px) * 0.5;
    let view_rect = D2D_RECT_F {
        left: grid_x,
        top: box_y,
        right: grid_x + view_px,
        bottom: box_y + view_px,
    };
    let full_rect = D2D_RECT_F {
        left: box_x,
        top: box_y,
        right: box_x + total_w,
        bottom: box_y + total_h,
    };

    // Source region centered on the center of pixel (lx, ly)
    let half_src = visible_cells * 0.5;
    let src_left = (lx + 0.5) - half_src;
    let src_top = (ly + 0.5) - half_src;
    let src_right = src_left + visible_cells;
    let src_bottom = src_top + visible_cells;

    let to_loupe_x = |mon_x: f32| grid_x + (mon_x - src_left) * cell_px;
    let to_loupe_y = |mon_y: f32| box_y + (mon_y - src_top) * cell_px;

    unsafe {
        let Ok(bg_brush) = d2d.CreateSolidColorBrush(
            &d2d_color(RgbaColor::rgba(22, 24, 30, 242), 1.0),
            None,
        ) else {
            return;
        };
        let Ok(border_brush) = d2d.CreateSolidColorBrush(
            &d2d_color(RgbaColor::rgba(255, 255, 255, 70), 1.0),
            None,
        ) else {
            return;
        };
        let Ok(grid_brush) = d2d.CreateSolidColorBrush(&d2d_color(mag.grid_color, 1.0), None)
        else {
            return;
        };
        let Ok(accent_brush) = d2d.CreateSolidColorBrush(&d2d_color(accent, 1.0), None) else {
            return;
        };
        let Ok(white_brush) = d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None)
        else {
            return;
        };
        let Ok(hint_brush) = d2d.CreateSolidColorBrush(
            &d2d_color(RgbaColor::rgb(175, 182, 196), 1.0),
            None,
        ) else {
            return;
        };

        let rr = D2D1_ROUNDED_RECT {
            rect: full_rect,
            radiusX: 6.0,
            radiusY: 6.0,
        };
        d2d.FillRoundedRectangle(&rr, &bg_brush);

        // Clip magnifier viewport
        d2d.PushAxisAlignedClip(&view_rect, D2D1_ANTIALIAS_MODE_ALIASED);

        // 1. O(1) GPU blit from frozen monitor bitmap honoring `smooth_scaling`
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

        // 2. Optional magnified annotations overlay (`mag.show_annotations`)
        if mag.show_annotations {
            if let Some(comp_bmp) = composited_sel_bitmap {
                if !selection.is_empty() {
                    let sel_l = (selection.left() - mon_origin.x) as f32;
                    let sel_t = (selection.top() - mon_origin.y) as f32;
                    let sel_r = (selection.right() - mon_origin.x) as f32;
                    let sel_b = (selection.bottom() - mon_origin.y) as f32;
                    let il = src_left.max(sel_l);
                    let it = src_top.max(sel_t);
                    let ir = src_right.min(sel_r);
                    let ib = src_bottom.min(sel_b);
                    if ir > il && ib > it {
                        let s_rc = D2D_RECT_F {
                            left: il - sel_l,
                            top: it - sel_t,
                            right: ir - sel_l,
                            bottom: ib - sel_t,
                        };
                        let d_rc = D2D_RECT_F {
                            left: to_loupe_x(il),
                            top: to_loupe_y(it),
                            right: to_loupe_x(ir),
                            bottom: to_loupe_y(ib),
                        };
                        d2d.DrawBitmap(comp_bmp, Some(&d_rc), 1.0, interp, Some(&s_rc), None);
                    }
                }
            }
        }

        // 3. Optional magnified capture selection border (`mag.show_capture_border`)
        if mag.show_capture_border && !selection.is_empty() {
            let sl = to_loupe_x((selection.left() - mon_origin.x) as f32);
            let st = to_loupe_y((selection.top() - mon_origin.y) as f32);
            let sr = to_loupe_x((selection.right() - mon_origin.x) as f32);
            let sb = to_loupe_y((selection.bottom() - mon_origin.y) as f32);
            let b_rect = D2D_RECT_F {
                left: sl,
                top: st,
                right: sr,
                bottom: sb,
            };
            d2d.DrawRectangle(&b_rect, &accent_brush, 1.5, None);
        }

        // 4. Optional magnified capture resize handles (`mag.show_capture_handles`)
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
            let mut hpts = vec![(sl, st), (sr, st), (sr, sb), (sl, sb)];
            if anchor_mode == AnchorDisplayMode::EightWay {
                hpts.extend_from_slice(&[(smx, st), (sr, smy), (smx, sb), (sl, smy)]);
            }
            let hr = 4.0 * s;
            for (hx, hy) in hpts {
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
                    d2d.FillEllipse(&ell, &white_brush);
                    d2d.DrawEllipse(&ell, &accent_brush, 1.4, None);
                }
            }
        }

        // 5. Optional pixel grid (`mag.show_grid`) when zoom >= 4x
        if mag.show_grid && cell_px >= 4.0 * s {
            let x_start = src_left.ceil() as i32;
            let x_end = src_right.floor() as i32;
            for xi in x_start..=x_end {
                let x = to_loupe_x(xi as f32);
                d2d.DrawLine(
                    d2d_pt!(x, view_rect.top),
                    d2d_pt!(x, view_rect.bottom),
                    &grid_brush,
                    0.5,
                    None,
                );
            }
            let y_start = src_top.ceil() as i32;
            let y_end = src_bottom.floor() as i32;
            for yi in y_start..=y_end {
                let y = to_loupe_y(yi as f32);
                d2d.DrawLine(
                    d2d_pt!(view_rect.left, y),
                    d2d_pt!(view_rect.right, y),
                    &grid_brush,
                    0.5,
                    None,
                );
            }
        }

        // 6. Optional annotation alignment guide inside loupe (`mag.show_annotation_guides`)
        let cx0 = to_loupe_x(lx);
        let cy0 = to_loupe_y(ly);
        let cx_mid = cx0 + cell_px * 0.5;
        let cy_mid = cy0 + cell_px * 0.5;

        if mag.show_annotation_guides && !mag.show_crosshair {
            if let Ok(gb) = d2d.CreateSolidColorBrush(&d2d_color(accent, 0.45), None) {
                d2d.DrawLine(
                    d2d_pt!(view_rect.left, cy_mid),
                    d2d_pt!(view_rect.right, cy_mid),
                    &gb,
                    0.75,
                    None,
                );
                d2d.DrawLine(
                    d2d_pt!(cx_mid, view_rect.top),
                    d2d_pt!(cx_mid, view_rect.bottom),
                    &gb,
                    0.75,
                    None,
                );
            }
        }

        // 7. Crosshair (`mag.show_crosshair`) & Center Pixel Box (`mag.show_center_box`)
        if mag.show_crosshair {
            d2d.DrawLine(
                d2d_pt!(view_rect.left, cy_mid),
                d2d_pt!(cx0, cy_mid),
                &accent_brush,
                1.0,
                None,
            );
            d2d.DrawLine(
                d2d_pt!(cx0 + cell_px, cy_mid),
                d2d_pt!(view_rect.right, cy_mid),
                &accent_brush,
                1.0,
                None,
            );
            d2d.DrawLine(
                d2d_pt!(cx_mid, view_rect.top),
                d2d_pt!(cx_mid, cy0),
                &accent_brush,
                1.0,
                None,
            );
            d2d.DrawLine(
                d2d_pt!(cx_mid, cy0 + cell_px),
                d2d_pt!(cx_mid, view_rect.bottom),
                &accent_brush,
                1.0,
                None,
            );
        }
        if mag.show_center_box {
            let center_box = D2D_RECT_F {
                left: cx0,
                top: cy0,
                right: cx0 + cell_px,
                bottom: cy0 + cell_px,
            };
            d2d.DrawRectangle(&center_box, &accent_brush, 1.5, None);
        }

        d2d.PopAxisAlignedClip();
        d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        // 8. Footer info: color swatch + formatted color + optional coords (`mag.show_cursor_coords`) + hints
        let fy = box_y + view_px + 6.0 * s;
        let sw_r = D2D_RECT_F {
            left: box_x + 8.0 * s,
            top: fy + 2.0 * s,
            right: box_x + 20.0 * s,
            bottom: fy + 14.0 * s,
        };
        if let Ok(cb) = d2d.CreateSolidColorBrush(&d2d_color(center_color, 1.0), None) {
            d2d.FillRectangle(&sw_r, &cb);
        }
        d2d.DrawRectangle(&sw_r, &border_brush, 1.0, None);

        let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
        if let Ok(tf) = dwrite.CreateTextFormat(
            PCWSTR(font_name.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            (10.5 * s).clamp(9.0, 22.0),
            PCWSTR(locale.as_ptr()),
        ) {
            let _ = tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let line1 = if mag.show_cursor_coords {
                format!("{formatted_color}  {coord_text}")
            } else {
                format!("{formatted_color}  {}x", mag.zoom_factor.clamp(1, 100))
            };
            let w1: Vec<u16> = line1.encode_utf16().collect();
            let r1 = D2D_RECT_F {
                left: box_x + 26.0 * s,
                top: fy,
                right: box_x + total_w - 6.0 * s,
                bottom: fy + 18.0 * s,
            };
            d2d.DrawText(
                &w1,
                &tf,
                &r1,
                &white_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );

            if mag.show_shortcut_hints {
                if let Ok(hint_tf) = dwrite.CreateTextFormat(
                    PCWSTR(font_name.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    (9.5 * s).clamp(8.5, 20.0),
                    PCWSTR(locale.as_ptr()),
                ) {
                    let _ = hint_tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    let w2: Vec<u16> = "按 Alt 显隐  C 复制颜色\nShift 切换格式  P 切换坐标"
                        .encode_utf16()
                        .collect();
                    let r2 = D2D_RECT_F {
                        left: box_x + 8.0 * s,
                        top: fy + 22.0 * s,
                        right: box_x + total_w - 6.0 * s,
                        bottom: box_y + total_h - 4.0 * s,
                    };
                    d2d.DrawText(
                        &w2,
                        &hint_tf,
                        &r2,
                        &hint_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }
        }

        d2d.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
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
