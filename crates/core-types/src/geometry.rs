//! Signed physical/logical geometry, multi-monitor DPI math, resize handle hit-testing,
//! and boolean region geometry (Rectangle, Freehand Lasso, Polyline Polygon, Multi-Window).

use serde::{Deserialize, Serialize};

/// Signed physical screen pixel coordinate (supports negative multi-monitor origins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub struct PhysicalPoint {
    pub x: i32,
    pub y: i32,
}

impl PhysicalPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub const fn offset(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
        }
    }

    pub const fn to_point_f(self) -> PointF {
        PointF {
            x: self.x as f32,
            y: self.y as f32,
        }
    }
}

/// Physical pixel extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub struct PhysicalSize {
    pub width: u32,
    pub height: u32,
}

impl PhysicalSize {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn area(self) -> u64 {
        (self.width as u64) * (self.height as u64)
    }
}

/// Signed physical pixel rectangle on the virtual desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PhysicalRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Construct from possibly unsorted corner coordinates (left/top/right/bottom).
    pub fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        let l = left.min(right);
        let t = top.min(bottom);
        let r = left.max(right);
        let b = top.max(bottom);
        Self {
            x: l,
            y: t,
            width: r.abs_diff(l),
            height: b.abs_diff(t),
        }
    }

    pub fn from_points(a: PhysicalPoint, b: PhysicalPoint) -> Self {
        Self::from_ltrb(a.x, a.y, b.x, b.y)
    }

    pub const fn left(self) -> i32 {
        self.x
    }

    pub const fn top(self) -> i32 {
        self.y
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    pub const fn origin(self) -> PhysicalPoint {
        PhysicalPoint {
            x: self.x,
            y: self.y,
        }
    }

    pub const fn size(self) -> PhysicalSize {
        PhysicalSize {
            width: self.width,
            height: self.height,
        }
    }

    pub const fn center(self) -> PhysicalPoint {
        PhysicalPoint {
            x: self.x.saturating_add((self.width / 2) as i32),
            y: self.y.saturating_add((self.height / 2) as i32),
        }
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn contains(self, pt: PhysicalPoint) -> bool {
        pt.x >= self.x && pt.x < self.right() && pt.y >= self.y && pt.y < self.bottom()
    }

    pub fn intersects(self, other: Self) -> bool {
        self.intersection(other).is_some()
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let l = self.left().max(other.left());
        let t = self.top().max(other.top());
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        if r > l && b > t {
            Some(Self::from_ltrb(l, t, r, b))
        } else {
            None
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let l = self.left().min(other.left());
        let t = self.top().min(other.top());
        let r = self.right().max(other.right());
        let b = self.bottom().max(other.bottom());
        Self::from_ltrb(l, t, r, b)
    }

    /// Inflate or deflate symmetrically by `margin` pixels (negative shrinks, clamped to >= 1x1).
    pub fn inflate(self, margin: i32) -> Self {
        let l = self.left().saturating_sub(margin);
        let t = self.top().saturating_sub(margin);
        let r = self.right().saturating_add(margin);
        let b = self.bottom().saturating_add(margin);
        if r <= l || b <= t {
            let c = self.center();
            return Self::new(c.x, c.y, 1, 1);
        }
        Self::from_ltrb(l, t, r, b)
    }

    pub const fn translate(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
            width: self.width,
            height: self.height,
        }
    }

    pub fn clamp_to(self, bounds: Self) -> Self {
        self.intersection(bounds).unwrap_or_default()
    }

    pub const fn to_rect_f(self) -> RectF {
        RectF {
            x: self.x as f32,
            y: self.y as f32,
            width: self.width as f32,
            height: self.height as f32,
        }
    }
}

/// Floating-point 2D point (canvas / vector annotation / DPI logical space).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

impl PointF {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn distance_to(self, other: Self) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn midpoint(self, other: Self) -> Self {
        Self {
            x: (self.x + other.x) * 0.5,
            y: (self.y + other.y) * 0.5,
        }
    }
}

/// Floating-point rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_points(a: PointF, b: PointF) -> Self {
        let x = a.x.min(b.x);
        let y = a.y.min(b.y);
        Self {
            x,
            y,
            width: (a.x - b.x).abs(),
            height: (a.y - b.y).abs(),
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn center(self) -> PointF {
        PointF::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn contains(self, pt: PointF) -> bool {
        pt.x >= self.x && pt.x <= self.right() && pt.y >= self.y && pt.y <= self.bottom()
    }

    pub fn union(self, other: Self) -> Self {
        if self.width <= 0.0 || self.height <= 0.0 {
            return other;
        }
        if other.width <= 0.0 || other.height <= 0.0 {
            return self;
        }
        let x1 = self.x.min(other.x);
        let y1 = self.y.min(other.y);
        let x2 = self.right().max(other.right());
        let y2 = self.bottom().max(other.bottom());
        Self::new(x1, y1, x2 - x1, y2 - y1)
    }

    pub fn to_physical_round(self) -> PhysicalRect {
        let x = self.x.round() as i32;
        let y = self.y.round() as i32;
        let w = self.width.max(0.0).round() as u32;
        let h = self.height.max(0.0).round() as u32;
        PhysicalRect::new(x, y, w, h)
    }
}

/// DPI-independent logical coordinates (1 dp = 1 px at 96 DPI).
pub type LogicalPoint = PointF;
pub type LogicalRect = RectF;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LogicalSize {
    pub width: f32,
    pub height: f32,
}

/// Display unit selector for the screenshot info bar (`px` vs `dp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DisplayUnit {
    #[default]
    Px,
    Dp,
}

/// Descriptor for a single physical or virtual monitor discovered via Win32 + DXGI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: u32,
    pub device_name: String,
    pub adapter_index: u32,
    pub output_index: u32,
    pub bounds: PhysicalRect,
    pub work_area: PhysicalRect,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub is_primary: bool,
    pub is_hdr: bool,
    pub refresh_hz: u32,
}

impl MonitorInfo {
    pub fn scale_factor(&self) -> f32 {
        let dpi = if self.dpi_x == 0 { 96 } else { self.dpi_x };
        dpi as f32 / 96.0
    }

    pub fn px_to_dp(&self, px: f32) -> f32 {
        px / self.scale_factor()
    }

    pub fn dp_to_px(&self, dp: f32) -> f32 {
        dp * self.scale_factor()
    }
}

/// Complete multi-monitor virtual desktop topology (supports negative coordinates & mixed DPI).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualDesktop {
    pub bounds: PhysicalRect,
    pub monitors: Vec<MonitorInfo>,
}

impl VirtualDesktop {
    pub fn from_monitors(monitors: Vec<MonitorInfo>) -> Self {
        let mut bounds = PhysicalRect::default();
        for m in &monitors {
            bounds = bounds.union(m.bounds);
        }
        Self { bounds, monitors }
    }

    pub fn primary_monitor(&self) -> Option<&MonitorInfo> {
        self.monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| self.monitors.first())
    }

    pub fn monitor_at_point(&self, pt: PhysicalPoint) -> Option<&MonitorInfo> {
        self.monitors.iter().find(|m| m.bounds.contains(pt))
    }

    /// Returns the monitor with the largest intersecting area with `rect`.
    pub fn monitor_for_rect(&self, rect: PhysicalRect) -> Option<&MonitorInfo> {
        self.monitors
            .iter()
            .filter_map(|m| m.bounds.intersection(rect).map(|i| (i.size().area(), m)))
            .max_by_key(|(area, _)| *area)
            .map(|(_, m)| m)
            .or_else(|| self.primary_monitor())
    }

    pub fn px_to_dp_at(&self, pt: PhysicalPoint, px: f32) -> f32 {
        self.monitor_at_point(pt)
            .or_else(|| self.primary_monitor())
            .map(|m| m.px_to_dp(px))
            .unwrap_or(px)
    }

    pub fn dp_to_px_at(&self, pt: PhysicalPoint, dp: f32) -> f32 {
        self.monitor_at_point(pt)
            .or_else(|| self.primary_monitor())
            .map(|m| m.dp_to_px(dp))
            .unwrap_or(dp)
    }
}

/// Anchor display mode for screenshot selection box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AnchorDisplayMode {
    #[default]
    EightWay,
    FourWay,
    Disabled,
}

/// Interactive handle hit-test result for selection/annotation bounding boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    Move,
    Rotate,
}

/// Hit-test a physical selection rectangle's resize handles and interior.
pub fn hit_test_rect_handles(
    rect: PhysicalRect,
    pt: PhysicalPoint,
    handle_radius: i32,
    mode: AnchorDisplayMode,
) -> Option<ResizeHandle> {
    let r = handle_radius.max(2);
    let near = |cx: i32, cy: i32| (pt.x - cx).abs() <= r && (pt.y - cy).abs() <= r;

    let l = rect.left();
    let t = rect.top();
    let ri = rect.right();
    let b = rect.bottom();
    let mx = l + (rect.width as i32) / 2;
    let my = t + (rect.height as i32) / 2;

    if mode != AnchorDisplayMode::Disabled {
        if near(l, t) {
            return Some(ResizeHandle::TopLeft);
        }
        if near(ri, t) {
            return Some(ResizeHandle::TopRight);
        }
        if near(ri, b) {
            return Some(ResizeHandle::BottomRight);
        }
        if near(l, b) {
            return Some(ResizeHandle::BottomLeft);
        }
        if mode == AnchorDisplayMode::EightWay {
            if near(mx, t) {
                return Some(ResizeHandle::Top);
            }
            if near(ri, my) {
                return Some(ResizeHandle::Right);
            }
            if near(mx, b) {
                return Some(ResizeHandle::Bottom);
            }
            if near(l, my) {
                return Some(ResizeHandle::Left);
            }
        }
    }

    // Edge band hit-testing even when anchors are hidden
    if (pt.x - l).abs() <= r && pt.y >= t && pt.y <= b {
        return Some(ResizeHandle::Left);
    }
    if (pt.x - ri).abs() <= r && pt.y >= t && pt.y <= b {
        return Some(ResizeHandle::Right);
    }
    if (pt.y - t).abs() <= r && pt.x >= l && pt.x <= ri {
        return Some(ResizeHandle::Top);
    }
    if (pt.y - b).abs() <= r && pt.x >= l && pt.x <= ri {
        return Some(ResizeHandle::Bottom);
    }

    if rect.contains(pt) {
        Some(ResizeHandle::Move)
    } else {
        None
    }
}

/// Apply a drag delta to a rectangle handle, supporting optional aspect-ratio lock (`Shift`)
/// and center-symmetric scaling (`Alt`).
pub fn resize_rect_with_handle(
    rect: PhysicalRect,
    handle: ResizeHandle,
    dx: i32,
    dy: i32,
    aspect_ratio: Option<f64>,
    center_symmetric: bool,
    min_size: u32,
) -> PhysicalRect {
    let min_s = min_size.max(1) as i32;
    if handle == ResizeHandle::Move {
        return rect.translate(dx, dy);
    }
    let mut l = rect.left();
    let mut t = rect.top();
    let mut r = rect.right();
    let mut b = rect.bottom();

    match handle {
        ResizeHandle::TopLeft => {
            l += dx;
            t += dy;
            if center_symmetric {
                r -= dx;
                b -= dy;
            }
        }
        ResizeHandle::Top => {
            t += dy;
            if center_symmetric {
                b -= dy;
            }
        }
        ResizeHandle::TopRight => {
            r += dx;
            t += dy;
            if center_symmetric {
                l -= dx;
                b -= dy;
            }
        }
        ResizeHandle::Right => {
            r += dx;
            if center_symmetric {
                l -= dx;
            }
        }
        ResizeHandle::BottomRight => {
            r += dx;
            b += dy;
            if center_symmetric {
                l -= dx;
                t -= dy;
            }
        }
        ResizeHandle::Bottom => {
            b += dy;
            if center_symmetric {
                t -= dy;
            }
        }
        ResizeHandle::BottomLeft => {
            l += dx;
            b += dy;
            if center_symmetric {
                r -= dx;
                t -= dy;
            }
        }
        ResizeHandle::Left => {
            l += dx;
            if center_symmetric {
                r -= dx;
            }
        }
        ResizeHandle::Move | ResizeHandle::Rotate => {}
    }

    // Enforce minimum size while keeping the opposite anchor fixed
    if r - l < min_s {
        match handle {
            ResizeHandle::Left | ResizeHandle::TopLeft | ResizeHandle::BottomLeft => l = r - min_s,
            _ => r = l + min_s,
        }
    }
    if b - t < min_s {
        match handle {
            ResizeHandle::Top | ResizeHandle::TopLeft | ResizeHandle::TopRight => t = b - min_s,
            _ => b = t + min_s,
        }
    }

    let mut out = PhysicalRect::from_ltrb(l, t, r, b);
    if let Some(ratio) = aspect_ratio.filter(|x| x.is_finite() && *x > 0.0) {
        let w = out.width as f64;
        let h = out.height as f64;
        let (nw, nh) = match handle {
            ResizeHandle::Top | ResizeHandle::Bottom => {
                ((h * ratio).round().max(min_s as f64) as u32, out.height)
            }
            ResizeHandle::Left | ResizeHandle::Right => {
                (out.width, (w / ratio).round().max(min_s as f64) as u32)
            }
            _ => {
                if w / h > ratio {
                    (out.width, (w / ratio).round().max(min_s as f64) as u32)
                } else {
                    ((h * ratio).round().max(min_s as f64) as u32, out.height)
                }
            }
        };
        if center_symmetric {
            let cx = rect.center().x;
            let cy = rect.center().y;
            out = PhysicalRect::new(cx - (nw / 2) as i32, cy - (nh / 2) as i32, nw, nh);
        } else {
            let nx = match handle {
                ResizeHandle::Left | ResizeHandle::TopLeft | ResizeHandle::BottomLeft => {
                    rect.right() - nw as i32
                }
                _ => out.x,
            };
            let ny = match handle {
                ResizeHandle::Top | ResizeHandle::TopLeft | ResizeHandle::TopRight => {
                    rect.bottom() - nh as i32
                }
                _ => out.y,
            };
            out = PhysicalRect::new(nx, ny, nw, nh);
        }
    }
    out
}

/// Zoom anchor reference point (used by Pin Manager & Canvas).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ZoomAnchor {
    TopLeft,
    #[default]
    Cursor,
    Center,
    NearestCorner,
    Disabled,
}

/// Four PixPin screenshot selection modes (`Ctrl+Tab` cycles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CaptureShapeMode {
    #[default]
    Rectangle,
    Freehand,
    Polyline {
        /// Corner rounding 0..=10 (default 5).
        corner_radius: u8,
    },
    MultiWindow,
}

/// Boolean operation for Freehand, Polyline, and Multi-Window capture regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionBoolOp {
    Add,
    Subtract,
}

/// Primitive capture shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RegionShape {
    Rect(PhysicalRect),
    /// Closed polygon or freehand lasso path in virtual-desktop pixel coordinates.
    Polygon {
        points: Vec<PointF>,
        corner_radius: f32,
    },
    /// Individual window contour in Multi-Window mode.
    Window {
        hwnd: u64,
        bounds: PhysicalRect,
    },
}

impl RegionShape {
    pub fn bounding_box(&self) -> PhysicalRect {
        match self {
            RegionShape::Rect(r) | RegionShape::Window { bounds: r, .. } => *r,
            RegionShape::Polygon { points, .. } => {
                if points.is_empty() {
                    return PhysicalRect::default();
                }
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for p in points {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
                PhysicalRect::from_ltrb(
                    min_x.floor() as i32,
                    min_y.floor() as i32,
                    max_x.ceil() as i32,
                    max_y.ceil() as i32,
                )
            }
        }
    }

    pub fn contains_point(&self, pt: PointF) -> bool {
        match self {
            RegionShape::Rect(r) | RegionShape::Window { bounds: r, .. } => {
                r.to_rect_f().contains(pt)
            }
            RegionShape::Polygon { points, .. } => point_in_polygon(pt, points),
        }
    }
}

/// Even-odd ray-casting point-in-polygon test.
pub fn point_in_polygon(pt: PointF, polygon: &[PointF]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let pi = polygon[i];
        let pj = polygon[j];
        let crosses = ((pi.y > pt.y) != (pj.y > pt.y))
            && (pt.x < (pj.x - pi.x) * (pt.y - pi.y) / (pj.y - pi.y + f32::EPSILON) + pi.x);
        if crosses {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Composite capture region supporting rectangular, freehand, polyline, multi-window,
/// and arbitrary boolean Add/Subtract overlays.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaptureRegion {
    pub mode: CaptureShapeMode,
    pub ops: Vec<(RegionBoolOp, RegionShape)>,
    /// Optional corner rounding (0..=100 px) for rectangular output.
    pub corner_radius: u8,
}

impl CaptureRegion {
    pub fn from_rect(rect: PhysicalRect) -> Self {
        Self {
            mode: CaptureShapeMode::Rectangle,
            ops: vec![(RegionBoolOp::Add, RegionShape::Rect(rect))],
            corner_radius: 0,
        }
    }

    pub fn push(&mut self, op: RegionBoolOp, shape: RegionShape) {
        self.ops.push((op, shape));
    }

    pub fn is_empty(&self) -> bool {
        self.bounding_box().is_empty()
    }

    pub fn bounding_box(&self) -> PhysicalRect {
        let mut bbox = PhysicalRect::default();
        for (op, shape) in &self.ops {
            if *op == RegionBoolOp::Add {
                bbox = bbox.union(shape.bounding_box());
            }
        }
        bbox
    }

    pub fn contains_point(&self, pt: PointF) -> bool {
        let mut inside = false;
        for (op, shape) in &self.ops {
            if shape.contains_point(pt) {
                inside = *op == RegionBoolOp::Add;
            }
        }
        inside
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_monitor_negative_coords_and_mixed_dpi() {
        let vd = VirtualDesktop::from_monitors(vec![
            MonitorInfo {
                id: 1,
                device_name: r"\\.\DISPLAY1".into(),
                adapter_index: 0,
                output_index: 0,
                bounds: PhysicalRect::new(0, 0, 3840, 2160),
                work_area: PhysicalRect::new(0, 0, 3840, 2088),
                dpi_x: 144,
                dpi_y: 144,
                is_primary: true,
                is_hdr: false,
                refresh_hz: 60,
            },
            MonitorInfo {
                id: 2,
                device_name: r"\\.\DISPLAY3".into(),
                adapter_index: 0,
                output_index: 2,
                bounds: PhysicalRect::new(-1920, 1080, 1920, 1080),
                work_area: PhysicalRect::new(-1920, 1080, 1920, 1032),
                dpi_x: 96,
                dpi_y: 96,
                is_primary: false,
                is_hdr: false,
                refresh_hz: 60,
            },
            MonitorInfo {
                id: 3,
                device_name: r"\\.\DISPLAY6".into(),
                adapter_index: 1,
                output_index: 1,
                bounds: PhysicalRect::new(978, -1080, 1920, 1080),
                work_area: PhysicalRect::new(978, -1080, 1920, 1032),
                dpi_x: 96,
                dpi_y: 96,
                is_primary: false,
                is_hdr: false,
                refresh_hz: 60,
            },
        ]);

        assert_eq!(vd.bounds, PhysicalRect::from_ltrb(-1920, -1080, 3840, 2160));
        assert_eq!(
            vd.monitor_at_point(PhysicalPoint::new(-500, 1500))
                .unwrap()
                .id,
            2
        );
        assert_eq!(
            vd.monitor_at_point(PhysicalPoint::new(1500, -500))
                .unwrap()
                .id,
            3
        );
        assert!((vd.px_to_dp_at(PhysicalPoint::new(100, 100), 150.0) - 100.0).abs() < 1e-4);
        assert!((vd.px_to_dp_at(PhysicalPoint::new(-100, 1500), 150.0) - 150.0).abs() < 1e-4);
    }

    #[test]
    fn boolean_capture_region_add_and_subtract() {
        let mut reg = CaptureRegion::from_rect(PhysicalRect::new(0, 0, 100, 100));
        reg.push(
            RegionBoolOp::Subtract,
            RegionShape::Rect(PhysicalRect::new(25, 25, 50, 50)),
        );
        assert!(reg.contains_point(PointF::new(10.0, 10.0)));
        assert!(!reg.contains_point(PointF::new(50.0, 50.0)));
        assert_eq!(reg.bounding_box(), PhysicalRect::new(0, 0, 100, 100));
    }

    #[test]
    fn resize_handle_aspect_lock_and_center_symmetric() {
        let base = PhysicalRect::new(100, 100, 200, 100);
        let hit = hit_test_rect_handles(
            base,
            PhysicalPoint::new(300, 200),
            6,
            AnchorDisplayMode::EightWay,
        );
        assert_eq!(hit, Some(ResizeHandle::BottomRight));

        let resized =
            resize_rect_with_handle(base, ResizeHandle::BottomRight, 40, 10, Some(2.0), false, 10);
        assert_eq!(resized.width, 240);
        assert_eq!(resized.height, 120);

        let sym = resize_rect_with_handle(base, ResizeHandle::Right, 20, 0, None, true, 10);
        assert_eq!(sym.center(), base.center());
        assert_eq!(sym.width, 240);
    }
}
