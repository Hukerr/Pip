//! Complete Vector Annotation Scene Graph covering ALL 13 PixPin tools,
//! full Undo/Redo command stack, hit-testing, secondary edit transforms, `Alt+Drag`
//! duplication with serial number auto-increment, and `serde` history persistence.

use crate::color::RgbaColor;
use crate::geometry::{PointF, RectF};
use serde::{Deserialize, Serialize};

/// Unique identifier for an annotation item within an `AnnotationScene`.
pub type AnnotationId = u64;

/// All 13 PixPin annotation tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AnnotationToolKind {
    Geometry,
    Polyline,
    Arrow,
    SerialNumber,
    Pencil,
    Highlighter,
    Mosaic,
    AutoMosaic,
    Text,
    Eraser,
    Spotlight,
    MagnifierCallout,
    Watermark,
}

/// Stroke dash pattern (5 standard + Wavy for Polyline).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LineDashStyle {
    #[default]
    Solid,
    Dash,
    Dot,
    DashDot,
    DashDotDot,
    Wavy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LineJoinStyle {
    #[default]
    Round,
    Miter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LineCapStyle {
    #[default]
    Round,
    Square,
}

/// Geometry tool variants (Tool #1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GeometryShape {
    Rectangle {
        corner_radius: f32,
    },
    /// Ellipse / Sector / Arc / Annular Sector / Ring driven by radial handles.
    Ellipse {
        /// Start angle in degrees (`0.0..360.0`); full ellipse when `sweep_deg >= 360.0`.
        start_deg: f32,
        sweep_deg: f32,
        /// Inner cutout ratio `0.0..1.0` (0 = full ellipse/sector, >0 = ring / annular sector).
        inner_ratio: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeometryAnnotation {
    pub bounds: RectF,
    pub shape: GeometryShape,
    pub filled: bool,
    pub stroke_width: f32,
    pub dash: LineDashStyle,
    pub color: RgbaColor,
    pub opacity: f32,
    pub rotation_deg: f32,
}

/// Polyline start/end endpoint marker (Tool #2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EndpointMarker {
    #[default]
    None,
    Arrow,
    Dot,
    Diamond,
    Slash,
    Cross,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolylineAnnotation {
    pub points: Vec<PointF>,
    pub smooth_curve: bool,
    pub filled_polygon: bool,
    pub dash: LineDashStyle,
    pub join: LineJoinStyle,
    pub cap: LineCapStyle,
    pub start_marker: EndpointMarker,
    pub end_marker: EndpointMarker,
    pub stroke_width: f32,
    pub color: RgbaColor,
    pub opacity: f32,
}

/// All 10 PixPin Arrow shapes (Tool #3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ArrowShape {
    #[default]
    StraightSingle,
    StraightDouble,
    LineSingle,
    LineDouble,
    SolidSingle,
    SolidDouble,
    TaperedOutline,
    TaperedFilled,
    DimensionLine,
    DimensionArrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ArrowCommentOrientation {
    #[default]
    Horizontal,
    FollowArrow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArrowComment {
    pub text: String,
    pub orientation: ArrowCommentOrientation,
    pub font_family: String,
    /// `None` = auto-fit font size.
    pub font_size: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    pub text_color: RgbaColor,
    pub background: Option<RgbaColor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArrowAnnotation {
    pub start: PointF,
    pub end: PointF,
    /// Optional quadratic Bezier bend handle; `None` = straight arrow.
    pub bend_control: Option<PointF>,
    pub shape: ArrowShape,
    pub dash: LineDashStyle,
    pub stroke_width: f32,
    pub color: RgbaColor,
    pub opacity: f32,
    pub comment: Option<ArrowComment>,
}

/// Serial Number formatting systems (Tool #4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SerialNumberFormat {
    #[default]
    Arabic,
    Roman,
    LowerAlpha,
    UpperAlpha,
    Chinese,
}

/// Serial Number 5 visual appearances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SerialBadgeStyle {
    #[default]
    FilledCircle,
    OutlinedFilledCircle,
    HollowCircle,
    TextOnly,
    RoundedSquare,
}

/// Relative UI sizing preset (Small / Medium / Large).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SizeTier {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerialNote {
    pub text: String,
    pub offset: PointF,
    pub show_guide_line: bool,
    pub stroke: Option<(f32, RgbaColor)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerialNumberAnnotation {
    pub position: PointF,
    pub number: u32,
    pub format: SerialNumberFormat,
    pub style: SerialBadgeStyle,
    pub radius: f32,
    pub color: RgbaColor,
    /// `None` = automatic high-contrast foreground color.
    pub foreground_color: Option<RgbaColor>,
    pub opacity: f32,
    pub arrow_tip: Option<PointF>,
    pub text_size: SizeTier,
    pub arrow_size: SizeTier,
    pub note: Option<SerialNote>,
}

/// Format a serial step value according to PixPin's 5 numbering formats.
pub fn format_serial_number(n: u32, format: SerialNumberFormat) -> String {
    match format {
        SerialNumberFormat::Arabic => n.to_string(),
        SerialNumberFormat::Roman => to_roman(n),
        SerialNumberFormat::LowerAlpha => to_excel_alpha(n, false),
        SerialNumberFormat::UpperAlpha => to_excel_alpha(n, true),
        SerialNumberFormat::Chinese => to_chinese_numeral(n),
    }
}

fn to_roman(mut n: u32) -> String {
    if n == 0 {
        return "0".into();
    }
    const MAP: &[(u32, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for &(v, sym) in MAP {
        while n >= v {
            out.push_str(sym);
            n -= v;
        }
    }
    out
}

fn to_excel_alpha(n: u32, upper: bool) -> String {
    if n == 0 {
        return "0".into();
    }
    let base = if upper { b'A' } else { b'a' };
    let mut cur = n;
    let mut chars = Vec::new();
    while cur > 0 {
        cur -= 1;
        chars.push((base + (cur % 26) as u8) as char);
        cur /= 26;
    }
    chars.reverse();
    chars.into_iter().collect()
}

fn to_chinese_numeral(n: u32) -> String {
    const DIGITS: &[char] = &['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    if n < 10 {
        return DIGITS[n as usize].to_string();
    }
    if n < 20 {
        return if n == 10 {
            "十".into()
        } else {
            format!("十{}", DIGITS[(n - 10) as usize])
        };
    }
    if n < 100 {
        let tens = DIGITS[(n / 10) as usize];
        let ones = n % 10;
        return if ones == 0 {
            format!("{tens}十")
        } else {
            format!("{tens}十{}", DIGITS[ones as usize])
        };
    }
    n.to_string()
}

/// Pencil Shift-snap angle options (Tool #5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PencilSnapAngle {
    #[default]
    Free,
    Deg45,
    Deg30,
    Deg15,
    Deg10,
    Deg5,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PencilAnnotation {
    pub points: Vec<PointF>,
    pub smoothed: bool,
    pub dash: LineDashStyle,
    pub stroke_width: f32,
    pub color: RgbaColor,
    pub opacity: f32,
}

/// Highlighter tool (Tool #6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HighlighterBlend {
    #[default]
    Multiply,
    SemiTransparent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HighlighterGeometry {
    Line { start: PointF, end: PointF },
    Rect(RectF),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HighlighterAnnotation {
    pub geometry: HighlighterGeometry,
    pub blend: HighlighterBlend,
    pub stroke_width: f32,
    pub color: RgbaColor,
    pub opacity: f32,
}

/// Mosaic effect variants (Tool #7 — SmartErase is `[PRO/PAID]` offline AI inpainting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MosaicEffect {
    #[default]
    Pixelate,
    GaussianBlur,
    SolidFill {
        color: RgbaColor,
    },
    /// `[PRO/PAID]` Local offline AI background inpainting.
    SmartErase,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MosaicRegion {
    BrushStroke { points: Vec<PointF>, width: f32 },
    Rect {
        bounds: RectF,
        corner_radius: f32,
        rotation_deg: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MosaicAnnotation {
    pub region: MosaicRegion,
    pub effect: MosaicEffect,
    /// Effect intensity `1..=100` (pixel block size or Gaussian sigma).
    pub strength: u8,
}

/// Auto-Mosaic detected privacy item categories (Tool #8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrivacyKind {
    Phone,
    Email,
    IpAddress,
    Url,
    Nickname,
    Avatar,
    QrCode,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrivacyDetection {
    pub id: u64,
    pub kind: PrivacyKind,
    pub bounds: RectF,
    /// Identical text/visual fingerprint used when `sync_similar` is enabled.
    pub group_key: Option<String>,
    pub masked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoMosaicAnnotation {
    pub detections: Vec<PrivacyDetection>,
    pub effect: MosaicEffect,
    pub strength: u8,
    pub sync_similar: bool,
}

/// Text wrap behavior (Tool #9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextWrapMode {
    #[default]
    NoWrap,
    Anywhere,
    WordOrAnywhere,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBackground {
    pub color: RgbaColor,
    pub opacity: f32,
    pub corner_radius: f32,
    pub padding: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStroke {
    pub color: RgbaColor,
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextAnnotation {
    pub position: PointF,
    pub max_width: Option<f32>,
    pub text: String,
    pub font_family: String,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub rtl: bool,
    pub color: RgbaColor,
    pub stroke: Option<TextStroke>,
    pub background: Option<TextBackground>,
    pub callout_tip: Option<PointF>,
    pub rotation_deg: f32,
    pub scale: f32,
    pub wrap_mode: TextWrapMode,
}

/// Eraser tool (Tool #10 — erases annotations only, never the base screenshot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EraserRegion {
    BrushStroke { points: Vec<PointF>, width: f32 },
    Rect(RectF),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EraserAnnotation {
    pub region: EraserRegion,
    pub secondary_editable: bool,
}

/// Spotlight tool (Tool #11 — multiple spotlights union automatically).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SpotlightShape {
    #[default]
    Rectangle,
    Ellipse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpotlightAnnotation {
    pub bounds: RectF,
    pub shape: SpotlightShape,
    pub corner_radius: f32,
    /// Shared outer dark mask opacity (`0.0..=1.0`, default `0.70`).
    pub mask_opacity: f32,
    pub border: Option<(f32, RgbaColor)>,
}

/// Magnifier Callout connector style (Tool #12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MagnifierConnector {
    #[default]
    Line,
    DotLine,
    ShapeFrame,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MagnifierCalloutShape {
    #[default]
    Ellipse,
    Rectangle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MagnifierCalloutAnnotation {
    pub source_center: PointF,
    pub display_bounds: RectF,
    pub shape: MagnifierCalloutShape,
    pub corner_radius: f32,
    /// Zoom factor `1.0..=8.0` (default `1.5`).
    pub zoom: f32,
    pub connector: MagnifierConnector,
    pub filter_annotations: bool,
    pub anti_alias: bool,
    pub shadow: bool,
    pub border_color: RgbaColor,
    pub border_width: f32,
}

/// Watermark anchor placement (Tool #13 — diagonal tile or 7 fixed horizontal positions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WatermarkLayout {
    #[default]
    DiagonalTile,
    TopLeft,
    TopCenter,
    TopRight,
    Center,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatermarkAnnotation {
    /// Raw text (may contain dynamic time tokens like `$yyyy-MM-dd$`).
    pub text_template: String,
    pub layout: WatermarkLayout,
    /// Opacity `10..=100` (default `30`).
    pub opacity_percent: u8,
    /// Font size `8..=80` (default `18`).
    pub font_size: f32,
    /// Tile spacing `0..=100` (default `20`).
    pub tile_spacing: u8,
    pub color: RgbaColor,
    pub auto_contrast_stroke: bool,
    pub font_family: String,
}

/// Unified tagged annotation payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnnotationKind {
    Geometry(GeometryAnnotation),
    Polyline(PolylineAnnotation),
    Arrow(ArrowAnnotation),
    SerialNumber(SerialNumberAnnotation),
    Pencil(PencilAnnotation),
    Highlighter(HighlighterAnnotation),
    Mosaic(MosaicAnnotation),
    AutoMosaic(AutoMosaicAnnotation),
    Text(TextAnnotation),
    Eraser(EraserAnnotation),
    Spotlight(SpotlightAnnotation),
    MagnifierCallout(MagnifierCalloutAnnotation),
    Watermark(WatermarkAnnotation),
}

/// Top-level annotation entity stored in `AnnotationScene`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationItem {
    pub id: AnnotationId,
    pub visible: bool,
    pub kind: AnnotationKind,
}

impl AnnotationItem {
    pub fn tool_kind(&self) -> AnnotationToolKind {
        match &self.kind {
            AnnotationKind::Geometry(_) => AnnotationToolKind::Geometry,
            AnnotationKind::Polyline(_) => AnnotationToolKind::Polyline,
            AnnotationKind::Arrow(_) => AnnotationToolKind::Arrow,
            AnnotationKind::SerialNumber(_) => AnnotationToolKind::SerialNumber,
            AnnotationKind::Pencil(_) => AnnotationToolKind::Pencil,
            AnnotationKind::Highlighter(_) => AnnotationToolKind::Highlighter,
            AnnotationKind::Mosaic(_) => AnnotationToolKind::Mosaic,
            AnnotationKind::AutoMosaic(_) => AnnotationToolKind::AutoMosaic,
            AnnotationKind::Text(_) => AnnotationToolKind::Text,
            AnnotationKind::Eraser(_) => AnnotationToolKind::Eraser,
            AnnotationKind::Spotlight(_) => AnnotationToolKind::Spotlight,
            AnnotationKind::MagnifierCallout(_) => AnnotationToolKind::MagnifierCallout,
            AnnotationKind::Watermark(_) => AnnotationToolKind::Watermark,
        }
    }

    pub fn is_secondary_editable(&self) -> bool {
        match &self.kind {
            AnnotationKind::Pencil(_) => false,
            AnnotationKind::Mosaic(m) => matches!(m.region, MosaicRegion::Rect { .. }),
            AnnotationKind::Eraser(e) => {
                e.secondary_editable && matches!(e.region, EraserRegion::Rect(_))
            }
            AnnotationKind::Watermark(_) => false,
            _ => true,
        }
    }

    pub fn bounding_box(&self) -> RectF {
        match &self.kind {
            AnnotationKind::Geometry(g) => g.bounds,
            AnnotationKind::Polyline(p) => points_bbox(&p.points, p.stroke_width),
            AnnotationKind::Arrow(a) => {
                let mut pts = vec![a.start, a.end];
                if let Some(c) = a.bend_control {
                    pts.push(c);
                }
                points_bbox(&pts, a.stroke_width.max(10.0))
            }
            AnnotationKind::SerialNumber(s) => {
                let mut r = RectF::new(
                    s.position.x - s.radius,
                    s.position.y - s.radius,
                    s.radius * 2.0,
                    s.radius * 2.0,
                );
                if let Some(tip) = s.arrow_tip {
                    r = r.union(RectF::new(tip.x - 4.0, tip.y - 4.0, 8.0, 8.0));
                }
                r
            }
            AnnotationKind::Pencil(p) => points_bbox(&p.points, p.stroke_width),
            AnnotationKind::Highlighter(h) => match h.geometry {
                HighlighterGeometry::Line { start, end } => {
                    points_bbox(&[start, end], h.stroke_width)
                }
                HighlighterGeometry::Rect(r) => r,
            },
            AnnotationKind::Mosaic(m) => match &m.region {
                MosaicRegion::BrushStroke { points, width } => points_bbox(points, *width),
                MosaicRegion::Rect { bounds, .. } => *bounds,
            },
            AnnotationKind::AutoMosaic(am) => am
                .detections
                .iter()
                .fold(RectF::default(), |acc, d| acc.union(d.bounds)),
            AnnotationKind::Text(t) => {
                let est_w = t
                    .max_width
                    .unwrap_or_else(|| (t.text.chars().count().max(1) as f32) * t.font_size * 0.65);
                let lines = t.text.lines().count().max(1) as f32;
                RectF::new(
                    t.position.x,
                    t.position.y,
                    est_w * t.scale,
                    lines * t.font_size * 1.3 * t.scale,
                )
            }
            AnnotationKind::Eraser(e) => match &e.region {
                EraserRegion::BrushStroke { points, width } => points_bbox(points, *width),
                EraserRegion::Rect(r) => *r,
            },
            AnnotationKind::Spotlight(s) => s.bounds,
            AnnotationKind::MagnifierCallout(m) => m.display_bounds,
            AnnotationKind::Watermark(_) => RectF::default(),
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        let shift_pt = |p: &mut PointF| {
            p.x += dx;
            p.y += dy;
        };
        let shift_rect = |r: &mut RectF| {
            r.x += dx;
            r.y += dy;
        };
        match &mut self.kind {
            AnnotationKind::Geometry(g) => shift_rect(&mut g.bounds),
            AnnotationKind::Polyline(p) => p.points.iter_mut().for_each(shift_pt),
            AnnotationKind::Arrow(a) => {
                shift_pt(&mut a.start);
                shift_pt(&mut a.end);
                if let Some(c) = &mut a.bend_control {
                    shift_pt(c);
                }
            }
            AnnotationKind::SerialNumber(s) => {
                shift_pt(&mut s.position);
                if let Some(t) = &mut s.arrow_tip {
                    shift_pt(t);
                }
            }
            AnnotationKind::Pencil(p) => p.points.iter_mut().for_each(shift_pt),
            AnnotationKind::Highlighter(h) => match &mut h.geometry {
                HighlighterGeometry::Line { start, end } => {
                    shift_pt(start);
                    shift_pt(end);
                }
                HighlighterGeometry::Rect(r) => shift_rect(r),
            },
            AnnotationKind::Mosaic(m) => match &mut m.region {
                MosaicRegion::BrushStroke { points, .. } => points.iter_mut().for_each(shift_pt),
                MosaicRegion::Rect { bounds, .. } => shift_rect(bounds),
            },
            AnnotationKind::AutoMosaic(am) => {
                for d in &mut am.detections {
                    shift_rect(&mut d.bounds);
                }
            }
            AnnotationKind::Text(t) => {
                shift_pt(&mut t.position);
                if let Some(tip) = &mut t.callout_tip {
                    shift_pt(tip);
                }
            }
            AnnotationKind::Eraser(e) => match &mut e.region {
                EraserRegion::BrushStroke { points, .. } => points.iter_mut().for_each(shift_pt),
                EraserRegion::Rect(r) => shift_rect(r),
            },
            AnnotationKind::Spotlight(s) => shift_rect(&mut s.bounds),
            AnnotationKind::MagnifierCallout(m) => {
                shift_pt(&mut m.source_center);
                shift_rect(&mut m.display_bounds);
            }
            AnnotationKind::Watermark(_) => {}
        }
    }
}

fn points_bbox(pts: &[PointF], pad: f32) -> RectF {
    if pts.is_empty() {
        return RectF::default();
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in pts {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    let half = pad * 0.5;
    RectF::new(
        min_x - half,
        min_y - half,
        (max_x - min_x) + pad,
        (max_y - min_y) + pad,
    )
}

/// Snapshot-based Undo/Redo stack preserving exact vector editing history.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UndoStack<T> {
    past: Vec<T>,
    future: Vec<T>,
    max_depth: usize,
}

impl<T: Clone> UndoStack<T> {
    pub fn new(max_depth: usize) -> Self {
        Self {
            past: Vec::new(),
            future: Vec::new(),
            max_depth: max_depth.max(1),
        }
    }

    pub fn push_checkpoint(&mut self, state: T) {
        if self.past.len() >= self.max_depth {
            self.past.remove(0);
        }
        self.past.push(state);
        self.future.clear();
    }

    pub fn undo(&mut self, current: T) -> Option<T> {
        let prev = self.past.pop()?;
        self.future.push(current);
        Some(prev)
    }

    pub fn redo(&mut self, current: T) -> Option<T> {
        let next = self.future.pop()?;
        self.past.push(current);
        Some(next)
    }

    pub fn clear(&mut self) {
        self.past.clear();
        self.future.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }
}

/// Complete serializable vector scene shared by Screenshot overlay, Image Pin editor, and Standalone Editor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotationScene {
    pub items: Vec<AnnotationItem>,
    pub selected_id: Option<AnnotationId>,
    pub next_id: AnnotationId,
    pub next_serial: u32,
    pub auto_renumber_on_delete: bool,
    pub annotations_hidden: bool,
    #[serde(skip)]
    undo_stack: UndoStack<Vec<AnnotationItem>>,
}

impl PartialEq for AnnotationScene {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
            && self.selected_id == other.selected_id
            && self.next_id == other.next_id
            && self.next_serial == other.next_serial
            && self.auto_renumber_on_delete == other.auto_renumber_on_delete
            && self.annotations_hidden == other.annotations_hidden
    }
}

impl Default for AnnotationScene {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            selected_id: None,
            next_id: 1,
            next_serial: 1,
            auto_renumber_on_delete: true,
            annotations_hidden: false,
            undo_stack: UndoStack::new(128),
        }
    }
}

impl AnnotationScene {
    pub fn new(start_serial_from_zero: bool, auto_renumber_on_delete: bool) -> Self {
        Self {
            next_serial: if start_serial_from_zero { 0 } else { 1 },
            auto_renumber_on_delete,
            ..Self::default()
        }
    }

    pub fn push(&mut self, kind: AnnotationKind) -> AnnotationId {
        self.undo_stack.push_checkpoint(self.items.clone());
        let id = self.next_id;
        self.next_id += 1;
        if let AnnotationKind::SerialNumber(ref s) = kind {
            self.next_serial = self.next_serial.max(s.number.saturating_add(1));
        }
        self.items.push(AnnotationItem {
            id,
            visible: true,
            kind,
        });
        id
    }

    pub fn update_item<F>(&mut self, id: AnnotationId, f: F) -> bool
    where
        F: FnOnce(&mut AnnotationItem),
    {
        if self.items.iter().any(|it| it.id == id) {
            self.undo_stack.push_checkpoint(self.items.clone());
            if let Some(item) = self.items.iter_mut().find(|it| it.id == id) {
                f(item);
                return true;
            }
        }
        false
    }

    pub fn remove(&mut self, id: AnnotationId) -> bool {
        let Some(pos) = self.items.iter().position(|it| it.id == id) else {
            return false;
        };
        self.undo_stack.push_checkpoint(self.items.clone());
        let removed = self.items.remove(pos);
        if self.selected_id == Some(id) {
            self.selected_id = None;
        }
        if self.auto_renumber_on_delete {
            if let AnnotationKind::SerialNumber(rem_sn) = removed.kind {
                for it in &mut self.items {
                    if let AnnotationKind::SerialNumber(sn) = &mut it.kind {
                        if sn.number > rem_sn.number {
                            sn.number -= 1;
                        }
                    }
                }
                self.recompute_next_serial();
            }
        }
        true
    }

    /// `Alt+Drag` duplicate: clones an existing annotation shifted by `(dx, dy)` and
    /// automatically assigns `max_serial + 1` when duplicating a `SerialNumber`.
    pub fn duplicate_with_offset(
        &mut self,
        id: AnnotationId,
        dx: f32,
        dy: f32,
    ) -> Option<AnnotationId> {
        let mut cloned = self.items.iter().find(|it| it.id == id)?.clone();
        self.undo_stack.push_checkpoint(self.items.clone());
        cloned.id = self.next_id;
        self.next_id += 1;
        cloned.translate(dx, dy);
        if let AnnotationKind::SerialNumber(sn) = &mut cloned.kind {
            let max_num = self
                .items
                .iter()
                .filter_map(|it| match &it.kind {
                    AnnotationKind::SerialNumber(s) => Some(s.number),
                    _ => None,
                })
                .max()
                .unwrap_or(0);
            sn.number = max_num.saturating_add(1);
            self.next_serial = sn.number.saturating_add(1);
        }
        let new_id = cloned.id;
        self.items.push(cloned);
        self.selected_id = Some(new_id);
        Some(new_id)
    }

    /// Top-most hit-test for secondary editing (optionally restricted to a specific tool kind).
    pub fn hit_test(
        &self,
        pt: PointF,
        tolerance: f32,
        filter_tool: Option<AnnotationToolKind>,
    ) -> Option<AnnotationId> {
        for item in self.items.iter().rev() {
            if !item.visible || !item.is_secondary_editable() {
                continue;
            }
            if let Some(tf) = filter_tool {
                if item.tool_kind() != tf {
                    continue;
                }
            }
            let b = item.bounding_box();
            let expanded = RectF::new(
                b.x - tolerance,
                b.y - tolerance,
                b.width + tolerance * 2.0,
                b.height + tolerance * 2.0,
            );
            if expanded.contains(pt) {
                return Some(item.id);
            }
        }
        None
    }

    pub fn undo(&mut self) -> bool {
        if !self.undo_stack.can_undo() {
            return false;
        }
        let cur = std::mem::take(&mut self.items);
        if let Some(prev) = self.undo_stack.undo(cur) {
            self.items = prev;
            self.selected_id = None;
            self.recompute_next_serial();
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if !self.undo_stack.can_redo() {
            return false;
        }
        let cur = std::mem::take(&mut self.items);
        if let Some(next) = self.undo_stack.redo(cur) {
            self.items = next;
            self.selected_id = None;
            self.recompute_next_serial();
            true
        } else {
            false
        }
    }

    /// `Ctrl+Shift+Z`: clear all annotations and clear the undo stack (matching PixPin spec).
    pub fn clear_all(&mut self) {
        self.items.clear();
        self.selected_id = None;
        self.undo_stack.clear();
        self.next_serial = 1;
    }

    pub fn can_undo(&self) -> bool {
        self.undo_stack.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.undo_stack.can_redo()
    }

    fn recompute_next_serial(&mut self) {
        let max_s = self
            .items
            .iter()
            .filter_map(|it| match &it.kind {
                AnnotationKind::SerialNumber(s) => Some(s.number),
                _ => None,
            })
            .max();
        self.next_serial = max_s.map_or(1, |m| m + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_formats_and_alt_drag_duplicate_and_auto_renumber() {
        assert_eq!(format_serial_number(4, SerialNumberFormat::Roman), "IV");
        assert_eq!(format_serial_number(27, SerialNumberFormat::UpperAlpha), "AA");
        assert_eq!(format_serial_number(12, SerialNumberFormat::Chinese), "十二");

        let mut scene = AnnotationScene::new(false, true);
        let mk_serial = |num: u32, x: f32| {
            AnnotationKind::SerialNumber(SerialNumberAnnotation {
                position: PointF::new(x, 50.0),
                number: num,
                format: SerialNumberFormat::Arabic,
                style: SerialBadgeStyle::FilledCircle,
                radius: 14.0,
                color: RgbaColor::BRAND_BLUE,
                foreground_color: None,
                opacity: 1.0,
                arrow_tip: None,
                text_size: SizeTier::Medium,
                arrow_size: SizeTier::Medium,
                note: None,
            })
        };

        let id1 = scene.push(mk_serial(1, 20.0));
        let id2 = scene.push(mk_serial(2, 60.0));
        let id3 = scene.duplicate_with_offset(id1, 80.0, 0.0).unwrap();

        let nums = |s: &AnnotationScene| -> Vec<u32> {
            s.items
                .iter()
                .filter_map(|it| match &it.kind {
                    AnnotationKind::SerialNumber(sn) => Some(sn.number),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(nums(&scene), vec![1, 2, 3]);
        assert_eq!(scene.hit_test(PointF::new(100.0, 50.0), 4.0, None), Some(id3));

        // Removing #2 auto-renumbers #3 -> #2
        assert!(scene.remove(id2));
        assert_eq!(nums(&scene), vec![1, 2]);

        // Undo restores #2 and #3
        assert!(scene.undo());
        assert_eq!(nums(&scene), vec![1, 2, 3]);

        // JSON serialization round-trip preserves editable annotations
        let json = serde_json::to_string(&scene).unwrap();
        let restored: AnnotationScene = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.items.len(), 3);
    }
}
