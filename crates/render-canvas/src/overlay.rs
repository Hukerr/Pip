//! Native Win32 + Direct2D 1.1 + DirectComposition per-monitor interactive screenshot overlay
//! (`CaptureOverlay`), supporting negative virtual-desktop coordinates, mixed DPI, live
//! [`OverlayHost`] callbacks (UIA Smart Element Detection, live `F5`/cursor monitor refresh,
//! offline `[PRO]` Auto-Mosaic privacy boxes, live QR/barcode banner, Screenshot & Region
//! History), all 4 PixPin capture modes with boolean Add/Subtract, full secondary annotation
//! editing, live 1–100x GPU Magnifier Loupe, interactive Dimension/Effects Info Bar, Floating
//! Fluent GPU Toolbar, and user-customizable `BuiltInShortcutsConfig`.

use crate::compositor::{composite_annotations, round_polygon_vertices};
use crate::error::RenderError;
use crate::gpu_ctx::{GpuContext, MonitorSwapChain};
use crate::toolbar::{
    d2d_color, d2d_pt, next_serial_badge_style, render_magnifier_loupe_d2d,
    render_toolbar_and_infobar_d2d, ActiveToolStyle, ToolbarCommand, ToolbarComputeParams,
    ToolbarLayout,
};
use core_types::annotation::{
    AnnotationKind, AnnotationScene, AnnotationToolKind, ArrowAnnotation, ArrowComment,
    ArrowCommentOrientation, AutoMosaicAnnotation, EraserAnnotation, EraserRegion,
    GeometryAnnotation, GeometryShape, HighlighterAnnotation, HighlighterGeometry,
    MagnifierCalloutAnnotation, MosaicAnnotation, MosaicRegion, PencilAnnotation, PencilSnapAngle,
    PolylineAnnotation, PrivacyDetection, PrivacyKind, SerialNote, SerialNumberAnnotation,
    SpotlightAnnotation, TextAnnotation, WatermarkAnnotation,
};
use core_types::color::{format_color_template, ColorFormatEntry};
use core_types::command::{CaptureFrameEffect, ShotAction};
use core_types::config::{
    AppConfig, CaptureWheelAction, GuideDisplayTrigger, HighlighterAngleMode, QrDetectMode,
    SecondaryEditMode, UiDetectionMode,
};
use core_types::geometry::{
    hit_test_rect_handles, resize_rect_with_handle, AnchorDisplayMode, CaptureRegion,
    CaptureShapeMode, DisplayUnit, MonitorInfo, PhysicalPoint, PhysicalRect, PointF, RectF,
    RegionBoolOp, RegionShape, ResizeHandle, VirtualDesktop,
};
use core_types::ocr::BarcodeResult;
use core_types::{BgraFrame, RgbaColor, RgbaFrame};
use std::sync::Once;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_FILL_MODE_ALTERNATE,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry, ID2D1StrokeStyle,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND,
    D2D1_COMBINE_MODE_EXCLUDE, D2D1_COMBINE_MODE_UNION, D2D1_DASH_STYLE_CUSTOM,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES1, D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::DXGI_PRESENT;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_ESCAPE, VK_F5, VK_LEFT, VK_LSHIFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_RSHIFT,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassExW, SetCursor, SetCursorPos, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HMENU,
    IDC_CROSS, IDC_HAND, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MSG,
    SW_SHOWNA, WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const CF_UNICODETEXT_ID: u32 = 13;
const ANIM_TIMER_ID: usize = 1;
const UIA_THROTTLE_MS: u64 = 35;

/// Host-provided runtime services wired into [`CaptureOverlay::run_modal_with_host`].
///
/// Decouples `render-canvas` from `capture-engine`, `ocr-barcode`, and `app-shell` history stores
/// while giving the interactive overlay real live UIA detection, `F5`/cursor monitor re-capture,
/// offline Auto-Mosaic privacy detection, live QR/barcode scanning, and Screenshot/Region History.
pub trait OverlayHost {
    /// Detect UI element/window hierarchy at `pt` under `mode`.
    /// Returns bounding rects ordered from deepest UI element (`[0]`) to top-level window (`last`).
    fn detect_ui_element(
        &mut self,
        _pt: PhysicalPoint,
        _mode: UiDetectionMode,
    ) -> Option<Vec<PhysicalRect>> {
        None
    }

    /// Re-capture all desktop monitors (invoked on `F5` tap/hold refresh and `` ` `` cursor toggle).
    fn refresh_monitors(
        &mut self,
        _include_cursor: bool,
    ) -> Option<Vec<(MonitorInfo, BgraFrame)>> {
        None
    }

    /// Run offline privacy detection (phone/email/IP/URL/nickname/avatar/QR) on the selected crop.
    fn detect_auto_mosaic(&mut self, _crop: &RgbaFrame) -> Vec<PrivacyDetection> {
        Vec::new()
    }

    /// Run live QR / barcode detection on the selected crop (`Q` or `QrDetectMode::Auto`/`DirectShowPayload`).
    fn detect_barcodes(&mut self, _crop: &RgbaFrame) -> Vec<BarcodeResult> {
        Vec::new()
    }

    /// Recall a historical screenshot (`index` = 0 most recent) together with its editable `AnnotationScene`.
    fn load_screenshot_history(&mut self, _index: usize) -> Option<(RgbaFrame, AnnotationScene)> {
        None
    }

    /// Recall a historical selection rectangle (`index` = 0 most recent) for `R` / `Shift+R`.
    fn load_region_history(&mut self, _index: usize) -> Option<PhysicalRect> {
        None
    }
}

/// Default no-op host preserving full backward compatibility with [`CaptureOverlay::run_modal`].
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopOverlayHost;

impl OverlayHost for NoopOverlayHost {}

/// Result returned when the interactive screenshot overlay completes with an action or picked color.
#[derive(Debug, Clone)]
pub struct OverlayOutcome {
    pub region: CaptureRegion,
    pub scene: AnnotationScene,
    pub action: ShotAction,
    pub picked_color: Option<String>,
    /// Selected corner rounding radius (`0..=100` px).
    pub corner_radius: u8,
    /// Optional outer Shadow or Border effect toggled in the InfoBar.
    pub frame_effect: Option<CaptureFrameEffect>,
    /// Populated when the user recalled a historical screenshot (`,`/`.`) OR refreshed the
    /// live screen (`F5` / `` ` ``), so the caller uses the exact updated base pixels!
    pub base_override: Option<RgbaFrame>,
    /// Populated when the user copied/opened a QR or barcode payload from the live QR banner.
    pub qr_text: Option<String>,
}

/// Keyboard modifier flags used by [`OverlayState`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyMods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrowHandleKind {
    Start,
    End,
    Bend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecondaryChromeHit {
    Resize(ResizeHandle),
    Rotate,
    ArrowHandle(ArrowHandleKind),
    SerialDelete,
    SerialToggleArrow,
    SerialEditNote,
    SerialCycleStyle,
    SerialArrowTip,
    MagnifierSource,
    MagnifierLens,
}

#[derive(Debug, Clone)]
enum DragMode {
    None,
    PendingHoverOrCreate {
        anchor: PhysicalPoint,
        hover_rect: PhysicalRect,
    },
    CreatingRect {
        anchor: PhysicalPoint,
    },
    CreatingFreehand {
        points: Vec<PointF>,
    },
    MovingSelection {
        start_cursor: PhysicalPoint,
        start_rect: PhysicalRect,
    },
    ResizingSelection {
        handle: ResizeHandle,
        start_cursor: PhysicalPoint,
        start_rect: PhysicalRect,
    },
    DrawingAnnotation {
        tool: AnnotationToolKind,
        start_local: PointF,
        current_local: PointF,
        points: Vec<PointF>,
    },
    MovingAnnotation {
        id: u64,
        start_local: PointF,
        last_local: PointF,
        orig_snapshot: core_types::AnnotationItem,
    },
    ResizingAnnotation {
        id: u64,
        handle: ResizeHandle,
        start_local: PointF,
        orig_bounds: RectF,
        orig_scale: f32,
    },
    RotatingAnnotation {
        id: u64,
        center: PointF,
        start_angle_deg: f32,
        orig_rotation_deg: f32,
    },
    DraggingArrowHandle {
        id: u64,
        kind: ArrowHandleKind,
    },
    DraggingSerialArrowTip {
        id: u64,
    },
    DraggingMagnifierSource {
        id: u64,
        last_local: PointF,
    },
    DraggingMagnifierLens {
        id: u64,
        last_local: PointF,
    },
}

/// Complete, pure-Rust testable interactive state machine backing [`CaptureOverlay`].
#[derive(Debug, Clone)]
pub struct OverlayState {
    pub config: AppConfig,
    pub desktop: VirtualDesktop,
    pub region: CaptureRegion,
    pub scene: AnnotationScene,
    pub tool_style: ActiveToolStyle,
    pub display_unit: DisplayUnit,
    pub corner_radius: u8,
    pub frame_effect: Option<CaptureFrameEffect>,
    pub region_bool_op: RegionBoolOp,
    pub cursor_pos: PhysicalPoint,
    pub relative_coords: bool,
    pub include_cursor: bool,
    pub show_toolbar: bool,
    pub show_shortcut_hints: bool,
    pub alt_held: bool,
    pub space_held: bool,
    pub f5_held: bool,
    pub color_format_idx: usize,
    /// Active Polyline **capture** region vertices (virtual-desktop physical coords).
    pub active_polyline_verts: Vec<PointF>,
    /// Active Polyline **annotation** tool vertices (selection-local coords).
    pub active_ann_polyline_verts: Vec<PointF>,
    pub anim_phase: f32,
    pub refresh_requested: u32,
    pub frames_refreshed: bool,
    pub last_copied_coords: Option<String>,
    pub outcome: Option<OverlayOutcome>,
    pub cancelled: bool,
    pub pending_close_confirm: bool,
    pub toolbar_layout: ToolbarLayout,
    pub scene_rev: u64,
    // Live UIA smart element detection state (`P0-01`)
    pub ui_detect_mode: UiDetectionMode,
    pub hover_hierarchy: Vec<PhysicalRect>,
    pub hover_hierarchy_depth: usize,
    pub hover_rect: Option<PhysicalRect>,
    pub selected_from_hover: bool,
    last_uia_query_at: Option<Instant>,
    last_uia_query_pt: PhysicalPoint,
    // Screenshot & Region history recall state (`P0-05`)
    pub shot_history_idx: Option<usize>,
    pub history_base_override: Option<RgbaFrame>,
    pub history_origin_rect: Option<PhysicalRect>,
    pub region_history_idx: Option<usize>,
    // Live QR / Barcode banner state (`P1-05`)
    pub detected_barcodes: Vec<BarcodeResult>,
    pub qr_banner_visible: bool,
    pub qr_banner_rect: PhysicalRect,
    pub qr_copy_btn: PhysicalRect,
    pub qr_open_btn: Option<PhysicalRect>,
    pub qr_dismiss_btn: PhysicalRect,
    pub opened_qr_url: Option<String>,
    last_qr_scanned_rect: PhysicalRect,
    // Auto-Mosaic live detection tracking (`P0-03`)
    auto_mosaic_scanned_rect: PhysicalRect,
    next_multi_window_id: u64,
    // Standalone Shift color format cycling guard (Hotkey Audit #7)
    shift_held: bool,
    shift_down_alone: bool,
    // Inline text / comment / note / watermark / dimension editing states
    pub editing_text_id: Option<u64>,
    pub editing_arrow_comment_id: Option<u64>,
    pub editing_serial_note_id: Option<u64>,
    pub editing_watermark: bool,
    pub editing_dims_buf: Option<String>,
    pending_high_surrogate: Option<u16>,
    drag: DragMode,
}

impl OverlayState {
    pub fn new(
        config: AppConfig,
        desktop: VirtualDesktop,
        initial_region: Option<CaptureRegion>,
        initial_scene: Option<AnnotationScene>,
    ) -> Self {
        let tool_style = ActiveToolStyle::from_config(&config);
        let region = initial_region.unwrap_or_default();
        let corner_radius = region.corner_radius;
        let mut scene = initial_scene.unwrap_or_else(|| {
            AnnotationScene::new(
                config.annotation.serial_start_from_zero,
                config.annotation.serial_auto_renumber,
            )
        });
        let auto_wm = config.annotation.auto_add_watermark;
        let include_cursor = config.screenshot.show_cursor_by_default;
        let ui_detect_mode = config.screenshot.ui_detect_mode;
        let cursor_pos = desktop
            .primary_monitor()
            .map(|m| m.bounds.center())
            .unwrap_or_default();

        if auto_wm
            && !scene
                .items
                .iter()
                .any(|it| matches!(it.kind, AnnotationKind::Watermark(_)))
        {
            scene.push(AnnotationKind::Watermark(WatermarkAnnotation {
                text_template: tool_style.watermark_text.clone(),
                layout: tool_style.watermark_layout,
                opacity_percent: tool_style.watermark_opacity,
                font_size: tool_style.watermark_font_size,
                tile_spacing: tool_style.watermark_spacing,
                color: tool_style.shared_color,
                auto_contrast_stroke: tool_style.watermark_auto_stroke,
                font_family: tool_style.text_font_family.clone(),
            }));
        }

        let mut state = Self {
            config,
            desktop,
            region,
            scene,
            tool_style,
            display_unit: DisplayUnit::Px,
            corner_radius,
            frame_effect: None,
            region_bool_op: RegionBoolOp::Add,
            cursor_pos,
            relative_coords: false,
            include_cursor,
            show_toolbar: true,
            show_shortcut_hints: false,
            alt_held: false,
            space_held: false,
            f5_held: false,
            color_format_idx: 0,
            active_polyline_verts: Vec::new(),
            active_ann_polyline_verts: Vec::new(),
            anim_phase: 0.0,
            refresh_requested: 0,
            frames_refreshed: false,
            last_copied_coords: None,
            outcome: None,
            cancelled: false,
            pending_close_confirm: false,
            toolbar_layout: ToolbarLayout::default(),
            scene_rev: 0,
            ui_detect_mode,
            hover_hierarchy: Vec::new(),
            hover_hierarchy_depth: 0,
            hover_rect: None,
            selected_from_hover: false,
            last_uia_query_at: None,
            last_uia_query_pt: PhysicalPoint::new(i32::MIN, i32::MIN),
            shot_history_idx: None,
            history_base_override: None,
            history_origin_rect: None,
            region_history_idx: None,
            detected_barcodes: Vec::new(),
            qr_banner_visible: false,
            qr_banner_rect: PhysicalRect::default(),
            qr_copy_btn: PhysicalRect::default(),
            qr_open_btn: None,
            qr_dismiss_btn: PhysicalRect::default(),
            opened_qr_url: None,
            last_qr_scanned_rect: PhysicalRect::default(),
            auto_mosaic_scanned_rect: PhysicalRect::default(),
            next_multi_window_id: 1,
            shift_held: false,
            shift_down_alone: false,
            editing_text_id: None,
            editing_arrow_comment_id: None,
            editing_serial_note_id: None,
            editing_watermark: false,
            editing_dims_buf: None,
            pending_high_surrogate: None,
            drag: DragMode::None,
        };
        state.recompute_toolbar();
        state
    }

    pub fn is_done(&self) -> bool {
        self.outcome.is_some() || self.cancelled
    }

    pub fn is_inline_text_editing(&self) -> bool {
        self.editing_text_id.is_some()
            || self.editing_arrow_comment_id.is_some()
            || self.editing_serial_note_id.is_some()
            || self.editing_watermark
            || self.editing_dims_buf.is_some()
    }

    pub fn selection_rect(&self) -> PhysicalRect {
        self.region.bounding_box()
    }

    pub fn recompute_toolbar(&mut self) {
        let sel = self.selection_rect();
        let dpi = self
            .desktop
            .monitor_for_rect(sel)
            .map(|m| m.scale_factor())
            .unwrap_or(1.0);
        self.toolbar_layout = ToolbarLayout::compute_full(
            sel,
            &self.desktop,
            &self.tool_style,
            ToolbarComputeParams {
                show_toolbar: self.show_toolbar && !sel.is_empty(),
                show_secondary: self.config.screenshot.show_secondary_toolbar,
                show_info_bar: self.config.screenshot.show_info_bar,
                can_undo: self.scene.can_undo(),
                can_redo: self.scene.can_redo(),
                dpi_scale: dpi,
                icon_size: self.config.appearance.toolbar_icon_size,
                capture_mode: self.region.mode,
                bool_op: self.region_bool_op,
                display_unit: self.display_unit,
                corner_radius: self.corner_radius,
                frame_effect: self.frame_effect,
                editing_dims: self.editing_dims_buf.is_some(),
                editing_watermark: self.editing_watermark,
            },
        );
        self.recompute_qr_banner_layout();
    }

    fn recompute_qr_banner_layout(&mut self) {
        if !self.qr_banner_visible {
            self.qr_banner_rect = PhysicalRect::default();
            self.qr_copy_btn = PhysicalRect::default();
            self.qr_open_btn = None;
            self.qr_dismiss_btn = PhysicalRect::default();
            return;
        }
        let sel = self.selection_rect();
        let anchor = if sel.is_empty() {
            self.desktop
                .monitor_at_point(self.cursor_pos)
                .or_else(|| self.desktop.primary_monitor())
                .map(|m| m.bounds)
                .unwrap_or(self.desktop.bounds)
        } else {
            sel
        };
        let mon = self
            .desktop
            .monitor_for_rect(anchor)
            .map(|m| m.bounds)
            .unwrap_or(self.desktop.bounds);
        let s = self
            .desktop
            .monitor_for_rect(anchor)
            .map(|m| m.scale_factor())
            .unwrap_or(1.0)
            .clamp(1.0, 2.5);
        let u = |v: f32| (v * s).round().max(1.0) as u32;
        let px = |v: f32| (v * s).round() as i32;

        let has_qr = !self.detected_barcodes.is_empty();
        let has_url = self
            .detected_barcodes
            .first()
            .is_some_and(|b| b.is_url || is_http_url(&b.payload));

        let banner_h = u(34.0);
        let copy_w = if has_qr { u(108.0) } else { 0 };
        let open_w = if has_url { u(74.0) } else { 0 };
        let dismiss_w = u(24.0);
        let text_w = u(220.0);
        let pad = px(8.0);
        let gap = px(6.0);
        let banner_w = (pad * 2) as u32
            + text_w
            + copy_w
            + open_w
            + dismiss_w
            + (if has_qr { gap as u32 } else { 0 })
            + (if has_url { gap as u32 } else { 0 })
            + gap as u32;

        // Place above InfoBar if room, else below selection / top of monitor
        let mut bx = anchor.left();
        let min_x = mon.left() + px(6.0);
        let max_x = (mon.right() - banner_w as i32 - px(6.0)).max(min_x);
        bx = bx.clamp(min_x, max_x);

        let info_top = if self.toolbar_layout.info_bar_visible && !self.toolbar_layout.info_bar.is_empty()
        {
            self.toolbar_layout.info_bar.top()
        } else {
            anchor.top()
        };
        let above_y = info_top - banner_h as i32 - px(6.0);
        let by = if above_y >= mon.top() + px(4.0) {
            above_y
        } else {
            (anchor.top() + px(40.0)).min((mon.bottom() - banner_h as i32 - px(8.0)).max(mon.top() + px(4.0)))
        };

        self.qr_banner_rect = PhysicalRect::new(bx, by, banner_w, banner_h);
        let btn_h = u(24.0);
        let btn_y = by + ((banner_h as i32 - btn_h as i32) / 2);
        let mut rx = bx + banner_w as i32 - pad;

        rx -= dismiss_w as i32;
        self.qr_dismiss_btn = PhysicalRect::new(rx, btn_y, dismiss_w, btn_h);

        if has_url {
            rx -= gap + open_w as i32;
            self.qr_open_btn = Some(PhysicalRect::new(rx, btn_y, open_w, btn_h));
        } else {
            self.qr_open_btn = None;
        }

        if has_qr {
            rx -= gap + copy_w as i32;
            self.qr_copy_btn = PhysicalRect::new(rx, btn_y, copy_w, btn_h);
        } else {
            self.qr_copy_btn = PhysicalRect::default();
        }
    }

    pub fn enabled_color_formats(&self) -> Vec<ColorFormatEntry> {
        let list: Vec<ColorFormatEntry> = self
            .config
            .screenshot
            .magnifier
            .color_formats
            .iter()
            .filter(|f| f.enabled)
            .cloned()
            .collect();
        if list.is_empty() {
            ColorFormatEntry::default_list()
                .into_iter()
                .filter(|f| f.enabled)
                .collect()
        } else {
            list
        }
    }

    pub fn format_color_at_cursor(&self, color: RgbaColor) -> String {
        let formats = self.enabled_color_formats();
        let entry = &formats[self.color_format_idx % formats.len()];
        format_color_template(&entry.template, color)
    }

    pub fn format_cursor_coords(&self) -> String {
        if self.relative_coords {
            let sel = self.selection_rect();
            if !sel.is_empty() {
                return format!(
                    "相对({},{})",
                    self.cursor_pos.x - sel.x,
                    self.cursor_pos.y - sel.y
                );
            }
        }
        format!("({},{})", self.cursor_pos.x, self.cursor_pos.y)
    }

    pub fn sample_pixel(
        &self,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
        pt: PhysicalPoint,
    ) -> RgbaColor {
        for (mon, frame) in monitor_frames {
            if mon.bounds.contains(pt) {
                let lx = (pt.x - mon.bounds.x) as u32;
                let ly = (pt.y - mon.bounds.y) as u32;
                if let Some(c) = frame.pixel_at(lx, ly) {
                    return c;
                }
            }
        }
        RgbaColor::BLACK
    }

    fn set_rect_selection(&mut self, rect: PhysicalRect) {
        let clamped = rect.intersection(self.desktop.bounds).unwrap_or(rect);
        self.region = CaptureRegion {
            mode: CaptureShapeMode::Rectangle,
            ops: vec![(RegionBoolOp::Add, RegionShape::Rect(clamped))],
            corner_radius: self.corner_radius,
        };
        self.selected_from_hover = false;
        self.recompute_toolbar();
    }

    fn apply_element_margin(&self, rect: PhysicalRect) -> PhysicalRect {
        let m = self.config.screenshot.element_margin as i32;
        let adjusted = if m != 0 { rect.inflate(m) } else { rect };
        adjusted.intersection(self.desktop.bounds).unwrap_or(adjusted)
    }

    /// Query `host.detect_ui_element` to refresh hovered window/UI element hierarchy (`P0-01`).
    /// When `throttle` is true (live `WM_MOUSEMOVE`), rate-limits queries to ~35ms.
    pub fn update_hover_detection_with_host(
        &mut self,
        pt: PhysicalPoint,
        host: &mut dyn OverlayHost,
        throttle: bool,
    ) -> bool {
        let is_multi_win = self.region.mode == CaptureShapeMode::MultiWindow;
        let effective_mode = if is_multi_win {
            UiDetectionMode::WindowsOnly
        } else {
            self.ui_detect_mode
        };
        if effective_mode == UiDetectionMode::Disabled {
            let had = self.hover_rect.is_some();
            self.hover_hierarchy.clear();
            self.hover_hierarchy_depth = 0;
            self.hover_rect = None;
            return had;
        }
        // Only run live hover detection before selection is made OR in MultiWindow mode
        if !self.selection_rect().is_empty() && !is_multi_win {
            return false;
        }
        if throttle {
            if let Some(last) = self.last_uia_query_at {
                if last.elapsed() < Duration::from_millis(UIA_THROTTLE_MS)
                    && (pt.x - self.last_uia_query_pt.x).abs() <= 2
                    && (pt.y - self.last_uia_query_pt.y).abs() <= 2
                {
                    return false;
                }
                if last.elapsed() < Duration::from_millis(UIA_THROTTLE_MS) {
                    return false;
                }
            }
        }
        self.last_uia_query_at = Some(Instant::now());
        self.last_uia_query_pt = pt;

        let prev = self.hover_rect;
        if let Some(rects) = host.detect_ui_element(pt, effective_mode) {
            let cleaned: Vec<PhysicalRect> = rects
                .into_iter()
                .filter(|r| !r.is_empty())
                .map(|r| self.apply_element_margin(r))
                .filter(|r| !r.is_empty())
                .collect();
            if !cleaned.is_empty() {
                self.hover_hierarchy = cleaned;
                self.hover_hierarchy_depth = 0;
                self.hover_rect = Some(self.hover_hierarchy[0]);
                return self.hover_rect != prev;
            }
        }
        self.hover_hierarchy.clear();
        self.hover_hierarchy_depth = 0;
        self.hover_rect = None;
        self.hover_rect != prev
    }

    /// Re-capture live monitor frames via `host.refresh_monitors` (`P0-02`: `F5` and `` ` ``).
    /// Preserves current selection & annotations intact.
    pub fn refresh_monitors_with_host(
        &mut self,
        host: &mut dyn OverlayHost,
        monitor_frames: &mut Vec<(MonitorInfo, BgraFrame)>,
    ) -> bool {
        self.refresh_requested = self.refresh_requested.saturating_add(1);
        if let Some(new_frames) = host.refresh_monitors(self.include_cursor) {
            if !new_frames.is_empty() {
                *monitor_frames = new_frames;
                self.frames_refreshed = true;
                self.shot_history_idx = None;
                self.history_base_override = None;
                self.history_origin_rect = None;
                self.scene_rev = self.scene_rev.wrapping_add(1);
                return true;
            }
        }
        false
    }

    /// Build the active selection's RGBA base crop (preferring recalled history image if active).
    pub fn current_selection_crop(
        &self,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) -> Option<RgbaFrame> {
        if let Some(ref hist) = self.history_base_override {
            return Some(hist.clone());
        }
        let sel = self.selection_rect();
        if sel.is_empty() {
            let mon = self
                .desktop
                .monitor_at_point(self.cursor_pos)
                .or_else(|| self.desktop.primary_monitor())
                .map(|m| m.bounds)?;
            return crop_selection_from_monitors(monitor_frames, mon).map(|b| b.to_rgba());
        }
        crop_selection_from_monitors(monitor_frames, sel).map(|b| b.to_rgba())
    }

    /// Run offline Auto-Mosaic privacy detection via `host.detect_auto_mosaic` (`P0-03`).
    pub fn run_auto_mosaic_with_host(
        &mut self,
        host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) -> bool {
        let sel = self.selection_rect();
        if sel.is_empty() {
            return false;
        }
        let Some(crop) = self.current_selection_crop(monitor_frames) else {
            return false;
        };
        let mut detections = host.detect_auto_mosaic(&crop);
        for (idx, d) in detections.iter_mut().enumerate() {
            if d.id == 0 {
                d.id = (idx as u64) + 1;
            }
        }
        self.auto_mosaic_scanned_rect = sel;

        if let Some(existing) = self
            .scene
            .items
            .iter_mut()
            .rev()
            .find(|it| matches!(it.kind, AnnotationKind::AutoMosaic(_)))
        {
            if let AnnotationKind::AutoMosaic(ref mut am) = existing.kind {
                // Keep any manually drawn privacy boxes and replace auto-detected ones
                let manuals: Vec<PrivacyDetection> = am
                    .detections
                    .iter()
                    .filter(|d| d.kind == PrivacyKind::Manual)
                    .cloned()
                    .collect();
                let mut next_id = detections.iter().map(|d| d.id).max().unwrap_or(0) + 1;
                am.detections = detections;
                for mut m in manuals {
                    m.id = next_id;
                    next_id += 1;
                    am.detections.push(m);
                }
                am.effect = self.tool_style.mosaic_effect;
                am.strength = self.tool_style.mosaic_strength;
                am.sync_similar = self.tool_style.auto_mosaic_sync_similar;
                self.scene.selected_id = Some(existing.id);
                self.scene_rev = self.scene_rev.wrapping_add(1);
                return true;
            }
        }

        if !detections.is_empty() {
            let id = self
                .scene
                .push(AnnotationKind::AutoMosaic(AutoMosaicAnnotation {
                    detections,
                    effect: self.tool_style.mosaic_effect,
                    strength: self.tool_style.mosaic_strength,
                    sync_similar: self.tool_style.auto_mosaic_sync_similar,
                }));
            self.scene.selected_id = Some(id);
            self.scene_rev = self.scene_rev.wrapping_add(1);
            self.recompute_toolbar();
            return true;
        }
        false
    }

    /// Run live QR / barcode detection via `host.detect_barcodes` (`P1-05`).
    pub fn run_barcode_scan_with_host(
        &mut self,
        host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
        show_empty_banner: bool,
    ) -> bool {
        let sel = self.selection_rect();
        let Some(crop) = self.current_selection_crop(monitor_frames) else {
            return false;
        };
        let results = host.detect_barcodes(&crop);
        self.last_qr_scanned_rect = sel;
        self.detected_barcodes = results;
        self.qr_banner_visible = !self.detected_barcodes.is_empty() || show_empty_banner;
        self.recompute_qr_banner_layout();
        true
    }

    fn maybe_auto_scan_qr_with_host(
        &mut self,
        host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) {
        if !matches!(
            self.config.screenshot.qr_detect_mode,
            QrDetectMode::Auto | QrDetectMode::DirectShowPayload
        ) {
            return;
        }
        let sel = self.selection_rect();
        if sel.width < 24 || sel.height < 24 || sel == self.last_qr_scanned_rect {
            return;
        }
        let _ = self.run_barcode_scan_with_host(host, monitor_frames, false);
    }

    /// Recall historical screenshot `,` (older) or `.` (newer / back to live) (`P0-05`).
    pub fn step_screenshot_history_with_host(
        &mut self,
        older: bool,
        host: &mut dyn OverlayHost,
    ) -> bool {
        if older {
            let next_idx = match self.shot_history_idx {
                None => 0,
                Some(i) => i.saturating_add(1),
            };
            if let Some((frame, restored_scene)) = host.load_screenshot_history(next_idx) {
                self.commit_all_inline_edits();
                let mon = self
                    .desktop
                    .monitor_at_point(self.cursor_pos)
                    .or_else(|| self.desktop.primary_monitor())
                    .map(|m| m.bounds)
                    .unwrap_or(self.desktop.bounds);
                let rw = frame.width.min(mon.width.max(1));
                let rh = frame.height.min(mon.height.max(1));
                let rx = mon.left() + ((mon.width as i32 - rw as i32) / 2).max(0);
                let ry = mon.top() + ((mon.height as i32 - rh as i32) / 2).max(0);
                let rect = PhysicalRect::new(rx, ry, rw, rh);
                self.shot_history_idx = Some(next_idx);
                self.history_base_override = Some(frame);
                self.history_origin_rect = Some(rect);
                self.region = CaptureRegion {
                    mode: CaptureShapeMode::Rectangle,
                    ops: vec![(RegionBoolOp::Add, RegionShape::Rect(rect))],
                    corner_radius: self.corner_radius,
                };
                self.scene = restored_scene;
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
                return true;
            }
            false
        } else {
            match self.shot_history_idx {
                None => false,
                Some(0) => {
                    self.commit_all_inline_edits();
                    self.shot_history_idx = None;
                    self.history_base_override = None;
                    self.history_origin_rect = None;
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                    self.recompute_toolbar();
                    true
                }
                Some(i) => {
                    let prev_idx = i - 1;
                    if let Some((frame, restored_scene)) = host.load_screenshot_history(prev_idx) {
                        self.commit_all_inline_edits();
                        let mon = self
                            .desktop
                            .monitor_at_point(self.cursor_pos)
                            .or_else(|| self.desktop.primary_monitor())
                            .map(|m| m.bounds)
                            .unwrap_or(self.desktop.bounds);
                        let rw = frame.width.min(mon.width.max(1));
                        let rh = frame.height.min(mon.height.max(1));
                        let rx = mon.left() + ((mon.width as i32 - rw as i32) / 2).max(0);
                        let ry = mon.top() + ((mon.height as i32 - rh as i32) / 2).max(0);
                        let rect = PhysicalRect::new(rx, ry, rw, rh);
                        self.shot_history_idx = Some(prev_idx);
                        self.history_base_override = Some(frame);
                        self.history_origin_rect = Some(rect);
                        self.region = CaptureRegion {
                            mode: CaptureShapeMode::Rectangle,
                            ops: vec![(RegionBoolOp::Add, RegionShape::Rect(rect))],
                            corner_radius: self.corner_radius,
                        };
                        self.scene = restored_scene;
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                        self.recompute_toolbar();
                        return true;
                    }
                    false
                }
            }
        }
    }

    /// Recall historical selection rectangle `R` (older) / `Shift+R` (newer) (`P0-05`).
    pub fn step_region_history_with_host(
        &mut self,
        older: bool,
        host: &mut dyn OverlayHost,
    ) -> bool {
        let target_idx = if older {
            match self.region_history_idx {
                None => 0,
                Some(i) => i.saturating_add(1),
            }
        } else {
            match self.region_history_idx {
                None | Some(0) => 0,
                Some(i) => i - 1,
            }
        };
        if let Some(rect) = host.load_region_history(target_idx) {
            if !rect.is_empty() {
                self.region_history_idx = Some(target_idx);
                self.set_rect_selection(rect);
                return true;
            }
        }
        false
    }

    fn finalize_action_with_frames(
        &mut self,
        action: ShotAction,
        picked_color: Option<String>,
        qr_text: Option<String>,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) {
        self.commit_all_inline_edits();
        // Auto-close an in-progress capture polyline if >= 3 vertices placed
        if self.active_polyline_verts.len() >= 3 {
            self.finish_capture_polyline();
        }
        // Auto-commit an in-progress annotation polyline if >= 2 vertices placed
        if self.active_ann_polyline_verts.len() >= 2 {
            self.finish_annotation_polyline();
        }
        if action == ShotAction::Close && picked_color.is_none() && qr_text.is_none() {
            self.cancelled = true;
            return;
        }
        if self.region.is_empty() {
            if let Some(hr) = self.hover_rect {
                self.set_rect_selection(hr);
            } else {
                let fallback = self
                    .desktop
                    .monitor_at_point(self.cursor_pos)
                    .or_else(|| self.desktop.primary_monitor())
                    .map(|m| m.bounds)
                    .unwrap_or(self.desktop.bounds);
                self.set_rect_selection(fallback);
            }
        }
        self.region.corner_radius = self.corner_radius;
        let sel = self.selection_rect();
        let base_override = if let Some(ref hist) = self.history_base_override {
            Some(hist.clone())
        } else if self.frames_refreshed && !sel.is_empty() && !monitor_frames.is_empty() {
            crop_selection_from_monitors(monitor_frames, sel).map(|b| b.to_rgba())
        } else {
            None
        };

        self.outcome = Some(OverlayOutcome {
            region: self.region.clone(),
            scene: self.scene.clone(),
            action,
            picked_color,
            corner_radius: self.corner_radius,
            frame_effect: self.frame_effect,
            base_override,
            qr_text,
        });
    }

    fn finalize_action(&mut self, action: ShotAction, picked_color: Option<String>) {
        self.finalize_action_with_frames(action, picked_color, None, &[]);
    }

    /// Commit any in-progress inline Text annotation edit, pruning it if left empty.
    pub fn commit_text_edit(&mut self) -> bool {
        self.pending_high_surrogate = None;
        let Some(id) = self.editing_text_id.take() else {
            return false;
        };
        let is_empty = self
            .scene
            .items
            .iter()
            .find(|it| it.id == id)
            .is_some_and(|it| match &it.kind {
                AnnotationKind::Text(t) => t.text.trim().is_empty(),
                _ => false,
            });
        if is_empty {
            self.scene.remove(id);
            self.scene_rev = self.scene_rev.wrapping_add(1);
        }
        self.recompute_toolbar();
        true
    }

    fn commit_arrow_comment_edit(&mut self) -> bool {
        let Some(id) = self.editing_arrow_comment_id.take() else {
            return false;
        };
        if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == id) {
            if let AnnotationKind::Arrow(ref mut a) = it.kind {
                if a.comment
                    .as_ref()
                    .is_some_and(|c| c.text.trim().is_empty())
                {
                    a.comment = None;
                }
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        }
        true
    }

    fn commit_serial_note_edit(&mut self) -> bool {
        let Some(id) = self.editing_serial_note_id.take() else {
            return false;
        };
        if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == id) {
            if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                if sn.note.as_ref().is_some_and(|n| n.text.trim().is_empty()) {
                    sn.note = None;
                }
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        }
        true
    }

    fn commit_watermark_edit(&mut self) -> bool {
        if !self.editing_watermark {
            return false;
        }
        self.editing_watermark = false;
        self.sync_live_watermark_item();
        self.recompute_toolbar();
        true
    }

    fn commit_dims_edit(&mut self, apply: bool) -> bool {
        let Some(buf) = self.editing_dims_buf.take() else {
            return false;
        };
        if apply {
            if let Some((w_val, h_val)) = parse_dimension_input(&buf) {
                let sel = self.selection_rect();
                if !sel.is_empty() {
                    let scale = if self.display_unit == DisplayUnit::Dp {
                        self.desktop
                            .monitor_for_rect(sel)
                            .map(|m| m.scale_factor())
                            .unwrap_or(1.0)
                    } else {
                        1.0
                    };
                    let pw = ((w_val as f32 * scale).round() as u32).max(4);
                    let ph = ((h_val as f32 * scale).round() as u32).max(4);
                    self.set_rect_selection(PhysicalRect::new(sel.x, sel.y, pw, ph));
                }
            }
        }
        self.recompute_toolbar();
        true
    }

    pub fn commit_all_inline_edits(&mut self) -> bool {
        let mut changed = false;
        changed |= self.commit_text_edit();
        changed |= self.commit_arrow_comment_edit();
        changed |= self.commit_serial_note_edit();
        changed |= self.commit_watermark_edit();
        changed |= self.commit_dims_edit(true);
        changed
    }

    fn sync_live_watermark_item(&mut self) {
        let existing = self
            .scene
            .items
            .iter_mut()
            .rev()
            .find(|it| matches!(it.kind, AnnotationKind::Watermark(_)));
        if let Some(it) = existing {
            if let AnnotationKind::Watermark(ref mut wm) = it.kind {
                wm.text_template = self.tool_style.watermark_text.clone();
                wm.layout = self.tool_style.watermark_layout;
                wm.opacity_percent = self.tool_style.watermark_opacity;
                wm.font_size = self.tool_style.watermark_font_size;
                wm.tile_spacing = self.tool_style.watermark_spacing;
                wm.color = self.tool_style.current_color();
                wm.auto_contrast_stroke = self.tool_style.watermark_auto_stroke;
                wm.font_family = self.tool_style.text_font_family.clone();
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        } else if !self.tool_style.watermark_text.trim().is_empty() {
            self.scene.push(AnnotationKind::Watermark(WatermarkAnnotation {
                text_template: self.tool_style.watermark_text.clone(),
                layout: self.tool_style.watermark_layout,
                opacity_percent: self.tool_style.watermark_opacity,
                font_size: self.tool_style.watermark_font_size,
                tile_spacing: self.tool_style.watermark_spacing,
                color: self.tool_style.current_color(),
                auto_contrast_stroke: self.tool_style.watermark_auto_stroke,
                font_family: self.tool_style.text_font_family.clone(),
            }));
            self.scene_rev = self.scene_rev.wrapping_add(1);
        }
    }

    fn sync_live_auto_mosaic_style(&mut self) {
        for it in &mut self.scene.items {
            if let AnnotationKind::AutoMosaic(ref mut am) = it.kind {
                am.effect = self.tool_style.mosaic_effect;
                am.strength = self.tool_style.mosaic_strength;
                am.sync_similar = self.tool_style.auto_mosaic_sync_similar;
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        }
    }

    fn sync_live_text_style(&mut self) {
        let Some(id) = self.editing_text_id.or(self.scene.selected_id) else {
            return;
        };
        if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == id) {
            if let AnnotationKind::Text(ref mut t) = it.kind {
                t.bold = self.tool_style.text_bold;
                t.italic = self.tool_style.text_italic;
                t.font_size = self.tool_style.text_font_size;
                t.color = self.tool_style.current_color();
                t.stroke = self.tool_style.text_has_stroke.then_some(
                    core_types::annotation::TextStroke {
                        color: RgbaColor::WHITE,
                        width: 2.0,
                    },
                );
                t.background = self.tool_style.text_has_background.then_some(
                    core_types::annotation::TextBackground {
                        color: RgbaColor::rgba(20, 22, 28, 220),
                        opacity: 0.85,
                        corner_radius: 6.0,
                        padding: 6.0,
                    },
                );
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        }
    }

    /// Process a live typed Unicode character while editing any inline text field (`WM_CHAR`).
    /// Returns `true` if state changed and requires repaint.
    pub fn handle_char(&mut self, ch: char) -> bool {
        // 1. InfoBar W×H numeric dimension edit
        if let Some(ref mut buf) = self.editing_dims_buf {
            if ch == '\u{001B}' {
                return self.commit_dims_edit(false);
            }
            if ch == '\r' || ch == '\n' {
                return self.commit_dims_edit(true);
            }
            if ch == '\u{0008}' {
                return buf.pop().is_some();
            }
            if ch.is_ascii_digit() || matches!(ch, 'x' | 'X' | '*' | '×' | ',' | ' ') {
                if buf.len() < 20 {
                    buf.push(ch);
                    return true;
                }
            }
            return false;
        }

        // 2. Watermark inline text edit
        if self.editing_watermark {
            if ch == '\u{001B}' || ch == '\r' || ch == '\n' {
                return self.commit_watermark_edit();
            }
            if ch == '\u{0008}' {
                if self.tool_style.watermark_text.pop().is_some() {
                    self.sync_live_watermark_item();
                    return true;
                }
                return false;
            }
            if !ch.is_control() {
                self.tool_style.watermark_text.push(ch);
                self.sync_live_watermark_item();
                return true;
            }
            return false;
        }

        // 3. Arrow inline comment edit
        if let Some(id) = self.editing_arrow_comment_id {
            if ch == '\u{001B}' || ch == '\r' || ch == '\n' {
                return self.commit_arrow_comment_edit();
            }
            if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == id) {
                if let AnnotationKind::Arrow(ref mut a) = it.kind {
                    if let Some(ref mut c) = a.comment {
                        match ch {
                            '\u{0008}' => {
                                if c.text.pop().is_some() {
                                    self.scene_rev = self.scene_rev.wrapping_add(1);
                                    return true;
                                }
                                return false;
                            }
                            x if !x.is_control() => {
                                c.text.push(x);
                                self.scene_rev = self.scene_rev.wrapping_add(1);
                                return true;
                            }
                            _ => return false,
                        }
                    }
                }
            }
            self.editing_arrow_comment_id = None;
            return false;
        }

        // 4. SerialNumber callout note edit
        if let Some(id) = self.editing_serial_note_id {
            if ch == '\u{001B}' || ch == '\r' || ch == '\n' {
                return self.commit_serial_note_edit();
            }
            if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == id) {
                if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                    if let Some(ref mut n) = sn.note {
                        match ch {
                            '\u{0008}' => {
                                if n.text.pop().is_some() {
                                    self.scene_rev = self.scene_rev.wrapping_add(1);
                                    return true;
                                }
                                return false;
                            }
                            x if !x.is_control() => {
                                n.text.push(x);
                                self.scene_rev = self.scene_rev.wrapping_add(1);
                                return true;
                            }
                            _ => return false,
                        }
                    }
                }
            }
            self.editing_serial_note_id = None;
            return false;
        }

        // 5. Text annotation live typing
        let Some(id) = self.editing_text_id else {
            return false;
        };
        if ch == '\u{001B}' {
            return self.commit_text_edit();
        }
        let Some(item) = self.scene.items.iter_mut().find(|it| it.id == id) else {
            self.editing_text_id = None;
            return false;
        };
        let AnnotationKind::Text(ref mut text_ann) = item.kind else {
            self.editing_text_id = None;
            return false;
        };

        match ch {
            '\u{0008}' => {
                if text_ann.text.pop().is_some() {
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                    return true;
                }
                false
            }
            '\r' | '\n' => {
                text_ann.text.push('\n');
                self.scene_rev = self.scene_rev.wrapping_add(1);
                true
            }
            c if !c.is_control() => {
                text_ann.text.push(c);
                self.scene_rev = self.scene_rev.wrapping_add(1);
                true
            }
            _ => false,
        }
    }

    /// Decode a Win32 `WM_CHAR` UTF-16 code unit (supporting surrogate pairs for emoji / rare CJK)
    /// and forward the decoded `char` to [`Self::handle_char`].
    pub fn handle_utf16_code_unit(&mut self, unit: u16) -> bool {
        if !self.is_inline_text_editing() {
            self.pending_high_surrogate = None;
            return false;
        }
        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high_surrogate = Some(unit);
            return false;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(hi) = self.pending_high_surrogate.take() {
                let code = 0x10000 + (((hi as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
                if let Some(ch) = char::from_u32(code) {
                    return self.handle_char(ch);
                }
            }
            return false;
        }
        self.pending_high_surrogate = None;
        char::from_u32(unit as u32).is_some_and(|ch| self.handle_char(ch))
    }

    fn paste_text_into_active_inline_edit(&mut self, clip: &str) -> bool {
        if clip.is_empty() {
            return false;
        }
        let mut changed = false;
        for ch in clip.chars() {
            if ch == '\r' {
                continue;
            }
            changed |= self.handle_char(ch);
        }
        changed
    }

    fn matches_shared(&self, action: &str, vk: u16, mods: KeyMods, is_numpad: bool) -> bool {
        self.config.builtin_shortcuts.matches_in(
            &self.config.builtin_shortcuts.shared,
            action,
            vk,
            mods.ctrl,
            mods.shift,
            mods.alt,
            false,
            is_numpad,
        )
    }

    fn matches_shot(&self, action: &str, vk: u16, mods: KeyMods, is_numpad: bool) -> bool {
        self.config.builtin_shortcuts.matches_in(
            &self.config.builtin_shortcuts.screenshot,
            action,
            vk,
            mods.ctrl,
            mods.shift,
            mods.alt,
            false,
            is_numpad,
        )
    }

    /// Backward-compatible keyboard handler delegating to [`NoopOverlayHost`].
    pub fn handle_key_down(
        &mut self,
        vk: u16,
        mods: KeyMods,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
        copy_to_clipboard: bool,
    ) -> bool {
        let mut noop = NoopOverlayHost;
        let mut owned: Vec<(MonitorInfo, BgraFrame)> = Vec::new();
        self.handle_key_down_internal(
            vk,
            mods,
            false,
            monitor_frames,
            &mut owned,
            false,
            copy_to_clipboard,
            &mut noop,
        )
    }

    /// Full host-aware keyboard handler honoring `BuiltInShortcutsConfig`, standalone-`Shift`
    /// color cycling guard, live `F5`/`` ` `` refresh, `Tab` UI detection toggle, `,`/`.` history,
    /// `R`/`Shift+R` region history, `Q` live QR banner, `Alt+D` Stitch, `=`/`-` simulated wheel,
    /// and `Esc` `confirm_key_close`.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_key_down_with_host(
        &mut self,
        vk: u16,
        mods: KeyMods,
        is_numpad: bool,
        monitor_frames: &mut Vec<(MonitorInfo, BgraFrame)>,
        copy_to_clipboard: bool,
        host: &mut dyn OverlayHost,
    ) -> bool {
        self.handle_key_down_internal(
            vk,
            mods,
            is_numpad,
            &[],
            monitor_frames,
            true,
            copy_to_clipboard,
            host,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_key_down_internal(
        &mut self,
        vk: u16,
        mods: KeyMods,
        is_numpad: bool,
        ro_frames: &[(MonitorInfo, BgraFrame)],
        rw_frames: &mut Vec<(MonitorInfo, BgraFrame)>,
        use_rw: bool,
        copy_to_clipboard: bool,
        host: &mut dyn OverlayHost,
    ) -> bool {
        let norm_vk = normalize_shift_vk(vk);

        // Track standalone Shift WITHOUT firing color format cycling on keydown!
        if norm_vk == VK_SHIFT.0 {
            if !self.shift_held && !mods.ctrl && !mods.alt {
                self.shift_down_alone = true;
            }
            self.shift_held = true;
            return false;
        }
        // Any non-Shift key clears standalone Shift so Shift+1..0 / Shift+C / Shift+Arrow NEVER cycles color format!
        self.shift_down_alone = false;

        if vk == VK_MENU.0 {
            self.alt_held = true;
            return true;
        }
        if vk == VK_F5.0 {
            self.f5_held = true;
        }

        // Handle active inline editing targets first
        if self.is_inline_text_editing() {
            if vk == VK_ESCAPE.0 {
                if self.editing_dims_buf.is_some() {
                    return self.commit_dims_edit(false);
                }
                return self.commit_all_inline_edits();
            }
            if vk == VK_RETURN.0
                && (self.editing_dims_buf.is_some()
                    || self.editing_watermark
                    || self.editing_arrow_comment_id.is_some()
                    || self.editing_serial_note_id.is_some()
                    || mods.ctrl)
            {
                return self.commit_all_inline_edits();
            }
            // Ctrl+V paste into inline text edit
            if mods.ctrl && !mods.alt && !mods.shift && vk == b'V' as u16 {
                if copy_to_clipboard {
                    if let Some(clip) = read_text_from_clipboard() {
                        return self.paste_text_into_active_inline_edit(&clip);
                    }
                }
                return false;
            }
            // Alt+Arrow nudges active text annotation 1px
            if let Some(edit_id) = self.editing_text_id {
                if mods.alt && !mods.ctrl && !mods.shift {
                    let delta = match vk {
                        x if x == VK_LEFT.0 => Some((-1.0, 0.0)),
                        x if x == VK_RIGHT.0 => Some((1.0, 0.0)),
                        x if x == VK_UP.0 => Some((0.0, -1.0)),
                        x if x == VK_DOWN.0 => Some((0.0, 1.0)),
                        _ => None,
                    };
                    if let Some((dx, dy)) = delta {
                        if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == edit_id) {
                            it.translate(dx, dy);
                            self.scene_rev = self.scene_rev.wrapping_add(1);
                        }
                        return true;
                    }
                }
                // Allow Ctrl+T / Ctrl+S / Ctrl+Shift+S to commit text and execute immediately
                if mods.ctrl && !mods.alt && (vk == b'T' as u16 || vk == b'S' as u16) {
                    self.commit_text_edit();
                } else {
                    return false;
                }
            } else {
                // Consume keydown while editing dims / watermark / arrow comment / serial note
                return false;
            }
        }

        // Clear close-confirm prompt on any non-close key
        let is_close_chord = self.matches_shared("close", vk, mods, is_numpad)
            || vk == VK_ESCAPE.0
            || (mods.ctrl && !mods.shift && !mods.alt && vk == b'W' as u16);
        if self.pending_close_confirm && !is_close_chord {
            self.pending_close_confirm = false;
            if vk == VK_RETURN.0 {
                // Enter dismisses close-confirm prompt and resumes editing
                return true;
            }
        }

        // Esc / Ctrl+W / configured `shared.close`
        if is_close_chord {
            if !self.active_ann_polyline_verts.is_empty() {
                self.active_ann_polyline_verts.clear();
                return true;
            }
            if !self.active_polyline_verts.is_empty() {
                self.active_polyline_verts.clear();
                return true;
            }
            if !matches!(self.drag, DragMode::None) {
                self.drag = DragMode::None;
                return true;
            }
            if self.qr_banner_visible {
                self.qr_banner_visible = false;
                self.recompute_qr_banner_layout();
                return true;
            }
            if self.config.screenshot.confirm_key_close
                && !self.scene.items.is_empty()
                && !self.pending_close_confirm
            {
                self.pending_close_confirm = true;
                return true;
            }
            self.cancelled = true;
            return true;
        }

        // Space / configured `screenshot.toggle_toolbar`
        if vk == VK_SPACE.0 || self.matches_shot("toggle_toolbar", vk, mods, is_numpad) {
            if vk == VK_SPACE.0 {
                self.space_held = true;
            }
            if matches!(self.drag, DragMode::None) {
                self.show_toolbar = !self.show_toolbar;
                self.recompute_toolbar();
            }
            return true;
        }

        // If user rebound `cycle_color_format` to a non-Shift chord, honor it on keydown
        if let Some(chord) = core_types::config::BuiltInShortcutsConfig::parse_chord(
            self.config
                .builtin_shortcuts
                .shared
                .get("cycle_color_format")
                .map(String::as_str)
                .unwrap_or("Shift"),
        ) {
            if chord.vk != VK_SHIFT.0 && self.matches_shared("cycle_color_format", vk, mods, is_numpad)
            {
                let len = self.enabled_color_formats().len().max(1);
                self.color_format_idx = (self.color_format_idx + 1) % len;
                return true;
            }
        }

        // Helper closure for reading current frames slice
        let frames_slice: &[(MonitorInfo, BgraFrame)] = if use_rw { rw_frames } else { ro_frames };

        // Enter / `screenshot.copy_enter` / `shared.copy` -> Copy (or close polyline)
        if self.matches_shot("copy_enter", vk, mods, is_numpad)
            || self.matches_shared("copy", vk, mods, is_numpad)
        {
            self.finalize_action_with_frames(ShotAction::Copy, None, None, frames_slice);
            return true;
        }

        // `screenshot.pin` (default Ctrl+T)
        if self.matches_shot("pin", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::Pin, None, None, frames_slice);
            return true;
        }

        // `shared.quick_save` (default Ctrl+Shift+S) & `shared.save` (default Ctrl+S)
        if self.matches_shared("quick_save", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::QuickSave, None, None, frames_slice);
            return true;
        }
        if self.matches_shared("save", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::Save, None, None, frames_slice);
            return true;
        }

        // `shared.print` (default Ctrl+P)
        if self.matches_shared("print", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::Print, None, None, frames_slice);
            return true;
        }

        // `shared.translate` (default Ctrl+Q)
        if self.matches_shared("translate", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::Translate, None, None, frames_slice);
            return true;
        }

        // `screenshot.live_window_pin` (default Alt+W)
        if self.matches_shot("live_window_pin", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::WinRoi, None, None, frames_slice);
            return true;
        }

        // `screenshot.open_stitch` (default Alt+D) -> ShotAction::Stitch (`P0-07`)!
        if self.matches_shot("open_stitch", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::Stitch, None, None, frames_slice);
            return true;
        }

        // `screenshot.select_screen_or_all` (default Ctrl+A x1 monitor -> x2 all screens)
        if self.matches_shot("select_screen_or_all", vk, mods, is_numpad) {
            let mon_rect = self
                .desktop
                .monitor_at_point(self.cursor_pos)
                .or_else(|| self.desktop.primary_monitor())
                .map(|m| m.bounds)
                .unwrap_or(self.desktop.bounds);
            let cur = self.selection_rect();
            if cur == mon_rect {
                self.set_rect_selection(self.desktop.bounds);
            } else {
                self.set_rect_selection(mon_rect);
            }
            return true;
        }

        // `screenshot.cycle_capture_mode` (default Ctrl+Tab) & Ctrl+Shift+Tab reverse
        let is_rev_mode = mods.ctrl && mods.shift && !mods.alt && vk == VK_TAB.0;
        if is_rev_mode || self.matches_shot("cycle_capture_mode", vk, mods, is_numpad) {
            self.cycle_capture_mode(is_rev_mode);
            return true;
        }

        // `screenshot.toggle_ui_detect` (default Tab):
        // - If an annotation tool is active: cycle tool variant (and for Polyline toggle arrow endpoint!)
        // - If NO annotation tool is active: toggle DetectElements <-> WindowsOnly and re-query UIA (`P0-01`)!
        if self.matches_shot("toggle_ui_detect", vk, mods, is_numpad) {
            if let Some(active) = self.tool_style.active_tool {
                if active == AnnotationToolKind::Polyline {
                    self.tool_style.cycle_polyline_end_marker();
                } else {
                    self.tool_style.cycle_variant();
                }
                if active == AnnotationToolKind::Watermark {
                    self.sync_live_watermark_item();
                } else if active == AnnotationToolKind::AutoMosaic {
                    self.sync_live_auto_mosaic_style();
                }
                self.recompute_toolbar();
            } else {
                self.ui_detect_mode = match self.ui_detect_mode {
                    UiDetectionMode::DetectElements => UiDetectionMode::WindowsOnly,
                    UiDetectionMode::WindowsOnly | UiDetectionMode::Disabled => {
                        UiDetectionMode::DetectElements
                    }
                };
                self.update_hover_detection_with_host(self.cursor_pos, host, false);
            }
            return true;
        }

        // Undo / Clear All / Redo
        if self.matches_shared("clear_annotations", vk, mods, is_numpad) {
            self.scene.clear_all();
            self.scene_rev = self.scene_rev.wrapping_add(1);
            self.recompute_toolbar();
            return true;
        }
        if self.matches_shared("undo", vk, mods, is_numpad) {
            self.scene.undo();
            self.scene_rev = self.scene_rev.wrapping_add(1);
            self.recompute_toolbar();
            return true;
        }
        if self.matches_shared("redo", vk, mods, is_numpad) {
            self.scene.redo();
            self.scene_rev = self.scene_rev.wrapping_add(1);
            self.recompute_toolbar();
            return true;
        }

        // `shared.toggle_secondary_edit` (default Ctrl+E)
        if self.matches_shared("toggle_secondary_edit", vk, mods, is_numpad) {
            self.config.annotation.secondary_edit_mode =
                match self.config.annotation.secondary_edit_mode {
                    SecondaryEditMode::Enabled => SecondaryEditMode::Disabled,
                    _ => SecondaryEditMode::Enabled,
                };
            return true;
        }

        // Delete / Backspace -> remove selected annotation
        if vk == VK_DELETE.0 || vk == VK_BACK.0 {
            if let Some(id) = self.scene.selected_id {
                self.scene.remove(id);
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
                return true;
            }
        }

        // `screenshot.toggle_hints` (default F1)
        if self.matches_shot("toggle_hints", vk, mods, is_numpad) {
            self.show_shortcut_hints = !self.show_shortcut_hints;
            return true;
        }

        // `screenshot.refresh_frame` (default F5) -> live monitor refresh (`P0-02`)
        if self.matches_shot("refresh_frame", vk, mods, is_numpad) {
            if use_rw {
                self.refresh_monitors_with_host(host, rw_frames);
            } else {
                self.refresh_requested = self.refresh_requested.saturating_add(1);
                let _ = host.refresh_monitors(self.include_cursor);
            }
            return true;
        }

        // `screenshot.toggle_cursor` (default backtick `` ` ``) -> toggle cursor & live re-capture (`P0-02`)
        if self.matches_shot("toggle_cursor", vk, mods, is_numpad) {
            self.include_cursor = !self.include_cursor;
            if use_rw {
                self.refresh_monitors_with_host(host, rw_frames);
            } else {
                let _ = host.refresh_monitors(self.include_cursor);
            }
            return true;
        }

        // `screenshot.prev_history` (`,`) & `screenshot.next_history` (`.`) (`P0-05`)
        if self.matches_shot("prev_history", vk, mods, is_numpad) {
            return self.step_screenshot_history_with_host(true, host);
        }
        if self.matches_shot("next_history", vk, mods, is_numpad) {
            return self.step_screenshot_history_with_host(false, host);
        }

        // `screenshot.prev_region` (`R`) & `screenshot.next_region` (`Shift+R`) (`P0-05`)
        if self.matches_shot("prev_region", vk, mods, is_numpad) {
            return self.step_region_history_with_host(true, host);
        }
        if self.matches_shot("next_region", vk, mods, is_numpad) {
            return self.step_region_history_with_host(false, host);
        }

        // ALL 13 annotation tools via `BuiltInShortcutsConfig` (honoring `merge_numpad_with_main`!)
        let tool_mappings: &[(&str, AnnotationToolKind)] = &[
            ("tool_geometry", AnnotationToolKind::Geometry),
            ("tool_polyline", AnnotationToolKind::Polyline),
            ("tool_arrow", AnnotationToolKind::Arrow),
            ("tool_serial", AnnotationToolKind::SerialNumber),
            ("tool_pencil", AnnotationToolKind::Pencil),
            ("tool_highlighter", AnnotationToolKind::Highlighter),
            ("tool_mosaic", AnnotationToolKind::Mosaic),
            ("tool_auto_mosaic", AnnotationToolKind::AutoMosaic),
            ("tool_text", AnnotationToolKind::Text),
            ("tool_eraser", AnnotationToolKind::Eraser),
            ("tool_spotlight", AnnotationToolKind::Spotlight),
            ("tool_magnifier", AnnotationToolKind::MagnifierCallout),
            ("tool_watermark", AnnotationToolKind::Watermark),
        ];
        for &(key, tool) in tool_mappings {
            if self.matches_shared(key, vk, mods, is_numpad) {
                self.select_tool_with_host(tool, host, frames_slice);
                return true;
            }
        }

        // OCR / Document / Table / Formula via `BuiltInShortcutsConfig`
        let action_mappings: &[(&str, ShotAction)] = &[
            ("ocr", ShotAction::CopyOcrText),
            ("doc_ocr", ShotAction::OcrDocument),
            ("table_ocr", ShotAction::OcrTable),
            ("formula_ocr", ShotAction::LatexRecognition),
        ];
        for &(key, act) in action_mappings {
            if self.matches_shared(key, vk, mods, is_numpad) {
                self.finalize_action_with_frames(act, None, None, frames_slice);
                return true;
            }
        }

        // `shared.copy_coords` (default Alt+C)
        if self.matches_shared("copy_coords", vk, mods, is_numpad) {
            let coords = self.format_cursor_coords();
            if copy_to_clipboard {
                let _ = write_text_to_clipboard(&coords);
            }
            self.last_copied_coords = Some(coords);
            return true;
        }

        // `shared.pick_color` (default C)
        if self.matches_shared("pick_color", vk, mods, is_numpad) {
            let col = self.sample_pixel(frames_slice, self.cursor_pos);
            if self.tool_style.active_tool.is_some() {
                self.tool_style.apply_color(col);
                self.sync_live_text_style();
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                }
                self.recompute_toolbar();
            } else {
                let formatted = self.format_color_at_cursor(col);
                if copy_to_clipboard {
                    let _ = write_text_to_clipboard(&formatted);
                }
                self.finalize_action_with_frames(
                    ShotAction::Close,
                    Some(formatted),
                    None,
                    frames_slice,
                );
            }
            return true;
        }

        // `screenshot.toggle_coord_mode` (default P)
        if self.matches_shot("toggle_coord_mode", vk, mods, is_numpad) {
            self.relative_coords = !self.relative_coords;
            return true;
        }

        // `screenshot.long_shot` (default L)
        if self.matches_shot("long_shot", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::LongShot, None, None, frames_slice);
            return true;
        }

        // `screenshot.record` (default G)
        if self.matches_shot("record", vk, mods, is_numpad) {
            self.finalize_action_with_frames(ShotAction::GifShot, None, None, frames_slice);
            return true;
        }

        // `screenshot.toggle_qr` (default Q) -> Live QR detection banner (`P1-05`)!
        if self.matches_shot("toggle_qr", vk, mods, is_numpad) {
            if self.qr_banner_visible {
                self.qr_banner_visible = false;
                self.recompute_qr_banner_layout();
            } else {
                self.run_barcode_scan_with_host(host, frames_slice, true);
            }
            return true;
        }

        // `shared.wheel_up` (`=`) & `shared.wheel_down` (`-`) -> Simulated mouse wheel (Hotkey Audit #4.1)!
        if self.matches_shared("wheel_up", vk, mods, is_numpad) {
            return self.handle_mouse_wheel_with_host(1, mods, host);
        }
        if self.matches_shared("wheel_down", vk, mods, is_numpad) {
            return self.handle_mouse_wheel_with_host(-1, mods, host);
        }

        // Selected SerialNumber `A` key -> add/edit callout note (`P1-01`)
        if !mods.ctrl && !mods.shift && !mods.alt && vk == b'A' as u16 {
            if let Some(sel_id) = self.scene.selected_id {
                let is_serial = self
                    .scene
                    .items
                    .iter()
                    .find(|it| it.id == sel_id)
                    .is_some_and(|it| matches!(it.kind, AnnotationKind::SerialNumber(_)));
                if is_serial {
                    self.start_serial_note_edit(sel_id);
                    return true;
                }
            }
        }

        // Plain single-letter helpers (Z/X serial step, WASD 1px cursor nudge)
        if !mods.ctrl && !mods.shift && !mods.alt {
            match vk {
                x if x == b'Z' as u16
                    && self.tool_style.active_tool == Some(AnnotationToolKind::SerialNumber) =>
                {
                    self.scene.next_serial = self.scene.next_serial.saturating_sub(1);
                    return true;
                }
                x if x == b'X' as u16
                    && self.tool_style.active_tool == Some(AnnotationToolKind::SerialNumber) =>
                {
                    self.scene.next_serial = self.scene.next_serial.saturating_add(1);
                    return true;
                }
                x if x == b'W' as u16 => {
                    self.cursor_pos = self.cursor_pos.offset(0, -1);
                    return true;
                }
                x if x == b'S' as u16 => {
                    self.cursor_pos = self.cursor_pos.offset(0, 1);
                    return true;
                }
                x if x == b'A' as u16 => {
                    self.cursor_pos = self.cursor_pos.offset(-1, 0);
                    return true;
                }
                x if x == b'D' as u16 => {
                    self.cursor_pos = self.cursor_pos.offset(1, 0);
                    return true;
                }
                _ => {}
            }
        }

        // Arrow keys: Move 1px | Shift+Arrow: shrink edge 1px | Ctrl+Arrow: expand edge 1px
        if matches!(vk, x if x == VK_LEFT.0 || x == VK_RIGHT.0 || x == VK_UP.0 || x == VK_DOWN.0) {
            let sel = self.selection_rect();
            if !sel.is_empty() {
                let mut l = sel.left();
                let mut t = sel.top();
                let mut r = sel.right();
                let mut b = sel.bottom();
                if mods.shift && !mods.ctrl {
                    if vk == VK_LEFT.0 && r - l > 1 {
                        l += 1;
                    } else if vk == VK_RIGHT.0 && r - l > 1 {
                        r -= 1;
                    } else if vk == VK_UP.0 && b - t > 1 {
                        t += 1;
                    } else if vk == VK_DOWN.0 && b - t > 1 {
                        b -= 1;
                    }
                } else if mods.ctrl && !mods.shift {
                    if vk == VK_LEFT.0 {
                        l -= 1;
                    } else if vk == VK_RIGHT.0 {
                        r += 1;
                    } else if vk == VK_UP.0 {
                        t -= 1;
                    } else if vk == VK_DOWN.0 {
                        b += 1;
                    }
                } else {
                    let (dx, dy) = if vk == VK_LEFT.0 {
                        (-1, 0)
                    } else if vk == VK_RIGHT.0 {
                        (1, 0)
                    } else if vk == VK_UP.0 {
                        (0, -1)
                    } else {
                        (0, 1)
                    };
                    l += dx;
                    r += dx;
                    t += dy;
                    b += dy;
                }
                self.set_rect_selection(PhysicalRect::from_ltrb(l, t, r, b));
                return true;
            }
        }

        false
    }

    pub fn handle_key_up(&mut self, vk: u16) -> bool {
        let norm_vk = normalize_shift_vk(vk);
        if norm_vk == VK_SHIFT.0 {
            let was_alone = self.shift_down_alone;
            self.shift_held = false;
            self.shift_down_alone = false;
            if was_alone && !self.is_inline_text_editing() {
                let configured = self
                    .config
                    .builtin_shortcuts
                    .shared
                    .get("cycle_color_format")
                    .map(String::as_str)
                    .unwrap_or("Shift");
                let is_standalone_shift =
                    core_types::config::BuiltInShortcutsConfig::parse_chord(configured).is_some_and(
                        |c| c.vk == VK_SHIFT.0 && !c.ctrl && !c.shift && !c.alt && !c.win,
                    );
                if is_standalone_shift {
                    let len = self.enabled_color_formats().len().max(1);
                    self.color_format_idx = (self.color_format_idx + 1) % len;
                    return true;
                }
            }
            return false;
        }
        if vk == VK_MENU.0 {
            self.alt_held = false;
            return true;
        }
        if vk == VK_SPACE.0 {
            self.space_held = false;
            return true;
        }
        if vk == VK_F5.0 {
            self.f5_held = false;
            return false;
        }
        false
    }

    fn cycle_capture_mode(&mut self, reverse: bool) {
        let poly_r = self.config.screenshot.polyline_corner_radius.min(10);
        self.region.mode = if reverse {
            match self.region.mode {
                CaptureShapeMode::Rectangle => CaptureShapeMode::MultiWindow,
                CaptureShapeMode::Freehand => CaptureShapeMode::Rectangle,
                CaptureShapeMode::Polyline { .. } => CaptureShapeMode::Freehand,
                CaptureShapeMode::MultiWindow => CaptureShapeMode::Polyline {
                    corner_radius: poly_r,
                },
            }
        } else {
            match self.region.mode {
                CaptureShapeMode::Rectangle => CaptureShapeMode::Freehand,
                CaptureShapeMode::Freehand => CaptureShapeMode::Polyline {
                    corner_radius: poly_r,
                },
                CaptureShapeMode::Polyline { .. } => CaptureShapeMode::MultiWindow,
                CaptureShapeMode::MultiWindow => CaptureShapeMode::Rectangle,
            }
        };
        self.active_polyline_verts.clear();
        self.region_bool_op = RegionBoolOp::Add;
        self.recompute_toolbar();
    }

    pub fn select_tool(&mut self, tool: AnnotationToolKind) {
        let mut noop = NoopOverlayHost;
        self.select_tool_with_host(tool, &mut noop, &[]);
    }

    pub fn select_tool_with_host(
        &mut self,
        tool: AnnotationToolKind,
        host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) {
        self.commit_all_inline_edits();
        self.active_ann_polyline_verts.clear();
        if self.tool_style.active_tool == Some(tool) {
            self.tool_style.active_tool = None;
            self.editing_watermark = false;
        } else {
            self.tool_style.active_tool = Some(tool);
            match tool {
                AnnotationToolKind::Watermark => {
                    self.sync_live_watermark_item();
                    self.editing_watermark = true;
                }
                AnnotationToolKind::AutoMosaic => {
                    let sel = self.selection_rect();
                    if !sel.is_empty() && self.auto_mosaic_scanned_rect != sel {
                        self.run_auto_mosaic_with_host(host, monitor_frames);
                    }
                }
                _ => {}
            }
        }
        self.recompute_toolbar();
    }

    pub fn execute_toolbar_command(&mut self, cmd: ToolbarCommand) {
        let mut noop = NoopOverlayHost;
        let mut dummy = Vec::new();
        self.execute_toolbar_command_with_host(cmd, &mut noop, &mut dummy, false);
    }

    pub fn execute_toolbar_command_with_host(
        &mut self,
        cmd: ToolbarCommand,
        host: &mut dyn OverlayHost,
        monitor_frames: &mut Vec<(MonitorInfo, BgraFrame)>,
        use_rw: bool,
    ) {
        let frames_ro: &[(MonitorInfo, BgraFrame)] = if use_rw { monitor_frames } else { &[] };
        match cmd {
            ToolbarCommand::SelectTool(tool) => self.select_tool_with_host(tool, host, frames_ro),
            ToolbarCommand::Undo => {
                self.commit_all_inline_edits();
                self.scene.undo();
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
            ToolbarCommand::Redo => {
                self.commit_all_inline_edits();
                self.scene.redo();
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
            ToolbarCommand::ExecuteAction(action) => {
                if action == ShotAction::CopyQrCodeText {
                    // Try live QR scan first; if host detects barcodes show live banner, else emit action
                    let sel = self.selection_rect();
                    if let Some(crop) = self.current_selection_crop(frames_ro) {
                        let found = host.detect_barcodes(&crop);
                        if !found.is_empty() {
                            self.last_qr_scanned_rect = sel;
                            self.detected_barcodes = found;
                            self.qr_banner_visible = true;
                            self.recompute_qr_banner_layout();
                            return;
                        }
                    }
                }
                self.finalize_action_with_frames(action, None, None, frames_ro);
            }
            ToolbarCommand::OpenStitch => {
                self.finalize_action_with_frames(ShotAction::Stitch, None, None, frames_ro);
            }
            ToolbarCommand::PickColor(c) => {
                self.tool_style.apply_color(c);
                self.sync_live_text_style();
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::CycleVariant => {
                self.tool_style.cycle_variant();
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleFillOrMode => {
                match self.tool_style.active_tool {
                    Some(AnnotationToolKind::Geometry) => {
                        self.tool_style.geometry_filled = !self.tool_style.geometry_filled;
                    }
                    Some(AnnotationToolKind::Polyline) => {
                        self.tool_style.polyline_filled = !self.tool_style.polyline_filled;
                    }
                    Some(AnnotationToolKind::SerialNumber) => {
                        self.tool_style.cycle_serial_style();
                    }
                    Some(AnnotationToolKind::Highlighter) => {
                        self.tool_style.highlighter_is_rect = !self.tool_style.highlighter_is_rect;
                    }
                    Some(AnnotationToolKind::Mosaic) => {
                        self.tool_style.mosaic_is_rect = !self.tool_style.mosaic_is_rect;
                    }
                    Some(AnnotationToolKind::AutoMosaic) => {
                        self.tool_style.auto_mosaic_sync_similar =
                            !self.tool_style.auto_mosaic_sync_similar;
                        self.sync_live_auto_mosaic_style();
                    }
                    Some(AnnotationToolKind::Text) => {
                        self.tool_style.text_has_background = !self.tool_style.text_has_background;
                        self.sync_live_text_style();
                    }
                    Some(AnnotationToolKind::Eraser) => {
                        self.tool_style.eraser_is_rect = !self.tool_style.eraser_is_rect;
                    }
                    Some(AnnotationToolKind::Spotlight) => {
                        self.tool_style.spotlight_has_border =
                            !self.tool_style.spotlight_has_border;
                    }
                    Some(AnnotationToolKind::Watermark) => {
                        self.tool_style.watermark_auto_stroke =
                            !self.tool_style.watermark_auto_stroke;
                        self.sync_live_watermark_item();
                    }
                    _ => self.tool_style.cycle_dash_style(),
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::CycleDash => {
                self.tool_style.cycle_dash_style();
                self.recompute_toolbar();
            }
            ToolbarCommand::DecreaseSize => {
                self.tool_style.adjust_primary_param(-1);
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::Text) {
                    self.sync_live_text_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::IncreaseSize => {
                self.tool_style.adjust_primary_param(1);
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::Text) {
                    self.sync_live_text_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleUnit => {
                self.display_unit = match self.display_unit {
                    DisplayUnit::Px => DisplayUnit::Dp,
                    DisplayUnit::Dp => DisplayUnit::Px,
                };
                self.recompute_toolbar();
            }
            ToolbarCommand::EditDimensions => {
                if self.editing_dims_buf.is_some() {
                    self.commit_dims_edit(true);
                } else {
                    self.commit_all_inline_edits();
                    let sel = self.selection_rect();
                    let scale = if self.display_unit == DisplayUnit::Dp {
                        self.desktop
                            .monitor_for_rect(sel)
                            .map(|m| m.scale_factor())
                            .unwrap_or(1.0)
                    } else {
                        1.0
                    };
                    let w = (sel.width as f32 / scale).round() as u32;
                    let h = (sel.height as f32 / scale).round() as u32;
                    self.editing_dims_buf = Some(format!("{w}x{h}"));
                    self.recompute_toolbar();
                }
            }
            ToolbarCommand::CycleCaptureMode => {
                self.cycle_capture_mode(false);
            }
            ToolbarCommand::SetBoolOp(op) => {
                self.region_bool_op = op;
                self.recompute_toolbar();
            }
            ToolbarCommand::CycleCornerRadius => {
                self.corner_radius = match self.corner_radius {
                    0 => 8,
                    1..=8 => 16,
                    9..=16 => 32,
                    17..=32 => 64,
                    33..=64 => 100,
                    _ => 0,
                };
                self.region.corner_radius = self.corner_radius;
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
            ToolbarCommand::AdjustCornerRadius(delta) => {
                let next = (self.corner_radius as i32 + delta as i32).clamp(0, 100) as u8;
                self.corner_radius = next;
                self.region.corner_radius = next;
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
            ToolbarCommand::CycleFrameEffect => {
                self.frame_effect = match self.frame_effect {
                    None => Some(CaptureFrameEffect::Shadow {
                        strength: 45,
                        color: RgbaColor::rgba(0, 0, 0, 180),
                    }),
                    Some(CaptureFrameEffect::Shadow { .. }) => Some(CaptureFrameEffect::Border {
                        width: 4,
                        color: self.config.appearance.accent_color,
                    }),
                    Some(CaptureFrameEffect::Border { .. }) => None,
                };
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
            ToolbarCommand::AdjustFrameEffect(dir) => {
                let d = dir as i32;
                match self.frame_effect {
                    Some(CaptureFrameEffect::Shadow { strength, color }) => {
                        let ns = (strength as i32 + d * 10).clamp(10, 100) as u8;
                        self.frame_effect = Some(CaptureFrameEffect::Shadow {
                            strength: ns,
                            color,
                        });
                    }
                    Some(CaptureFrameEffect::Border { width, color }) => {
                        let nw = (width as i32 + d * 2).clamp(1, 20) as u8;
                        self.frame_effect = Some(CaptureFrameEffect::Border {
                            width: nw,
                            color,
                        });
                    }
                    None => {}
                }
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
            ToolbarCommand::RefreshFrame => {
                if use_rw {
                    self.refresh_monitors_with_host(host, monitor_frames);
                } else {
                    self.refresh_requested = self.refresh_requested.saturating_add(1);
                    let _ = host.refresh_monitors(self.include_cursor);
                }
            }
            ToolbarCommand::ToggleTextBold => {
                self.tool_style.text_bold = !self.tool_style.text_bold;
                self.sync_live_text_style();
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleTextItalic => {
                self.tool_style.text_italic = !self.tool_style.text_italic;
                self.sync_live_text_style();
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleTextStroke => {
                self.tool_style.text_has_stroke = !self.tool_style.text_has_stroke;
                self.sync_live_text_style();
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleAutoMosaicSync => {
                self.tool_style.auto_mosaic_sync_similar =
                    !self.tool_style.auto_mosaic_sync_similar;
                self.sync_live_auto_mosaic_style();
                self.recompute_toolbar();
            }
            ToolbarCommand::EditWatermarkText => {
                if self.editing_watermark {
                    self.commit_watermark_edit();
                } else {
                    self.commit_all_inline_edits();
                    self.sync_live_watermark_item();
                    self.editing_watermark = true;
                    self.recompute_toolbar();
                }
            }
            ToolbarCommand::ClearWatermark => {
                self.editing_watermark = false;
                let wm_ids: Vec<u64> = self
                    .scene
                    .items
                    .iter()
                    .filter(|it| matches!(it.kind, AnnotationKind::Watermark(_)))
                    .map(|it| it.id)
                    .collect();
                for id in wm_ids {
                    self.scene.remove(id);
                }
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
            ToolbarCommand::ClearAllAnnotations => {
                self.commit_all_inline_edits();
                self.scene.clear_all();
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
            }
        }
    }

    pub fn handle_mouse_down(&mut self, pt: PhysicalPoint, mods: KeyMods) -> bool {
        let mut noop = NoopOverlayHost;
        let mut dummy = Vec::new();
        self.handle_mouse_down_with_host(pt, mods, &mut noop, &mut dummy, false, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn handle_mouse_down_with_host(
        &mut self,
        pt: PhysicalPoint,
        mods: KeyMods,
        host: &mut dyn OverlayHost,
        monitor_frames: &mut Vec<(MonitorInfo, BgraFrame)>,
        use_rw: bool,
        allow_os_actions: bool,
    ) -> bool {
        self.cursor_pos = pt;
        self.shift_down_alone = false;
        self.pending_close_confirm = false;

        let frames_ro: &[(MonitorInfo, BgraFrame)] = if use_rw { monitor_frames } else { &[] };

        // 0. Live QR Banner hit-test (`P1-05`)
        if self.qr_banner_visible && self.qr_banner_rect.contains(pt) {
            if self.qr_dismiss_btn.contains(pt) {
                self.qr_banner_visible = false;
                self.recompute_qr_banner_layout();
                return true;
            }
            if let Some(first) = self.detected_barcodes.first().cloned() {
                if self.qr_copy_btn.contains(pt) {
                    if allow_os_actions {
                        let _ = write_text_to_clipboard(&first.payload);
                    }
                    self.finalize_action_with_frames(
                        ShotAction::CopyQrCodeText,
                        None,
                        Some(first.payload),
                        frames_ro,
                    );
                    return true;
                }
                if self.qr_open_btn.is_some_and(|r| r.contains(pt)) {
                    self.opened_qr_url = Some(first.payload.clone());
                    if allow_os_actions && is_http_url(&first.payload) {
                        open_url_in_browser(&first.payload);
                    }
                    self.finalize_action_with_frames(
                        ShotAction::Close,
                        None,
                        Some(first.payload),
                        frames_ro,
                    );
                    return true;
                }
            }
            return true;
        }

        // 1. Check interactive InfoBar + Fluent Toolbar + Style Popover hit-test
        if let Some(cmd) = self.toolbar_layout.hit_test(pt) {
            self.execute_toolbar_command_with_host(cmd, host, monitor_frames, use_rw);
            return true;
        }
        if self.toolbar_layout.contains_point(pt) {
            return true;
        }

        // Clicking outside InfoBar commits any pending W×H / watermark edit
        if self.editing_dims_buf.is_some() {
            self.commit_dims_edit(true);
        }
        if self.editing_watermark {
            self.commit_watermark_edit();
        }
        if self.editing_arrow_comment_id.is_some() {
            self.commit_arrow_comment_edit();
        }
        if self.editing_serial_note_id.is_some() {
            self.commit_serial_note_edit();
        }

        let sel = self.selection_rect();

        // 2. Multi-Window Capture Mode (`P0-04`): click windows to Add/Subtract
        if self.region.mode == CaptureShapeMode::MultiWindow && self.tool_style.active_tool.is_none()
        {
            let win_rect = host
                .detect_ui_element(pt, UiDetectionMode::WindowsOnly)
                .and_then(|v| v.into_iter().next())
                .map(|r| self.apply_element_margin(r))
                .or_else(|| self.hover_rect.filter(|r| r.contains(pt)));
            if let Some(wr) = win_rect {
                let id = self.next_multi_window_id;
                self.next_multi_window_id = self.next_multi_window_id.saturating_add(1);
                let op = if self.region.ops.is_empty() {
                    RegionBoolOp::Add
                } else {
                    self.region_bool_op
                };
                self.region.push(op, RegionShape::Window { hwnd: id, bounds: wr });
                self.recompute_toolbar();
                return true;
            }
            // Fallback: drag rect in MultiWindow mode if no window detected
            self.drag = DragMode::CreatingRect { anchor: pt };
            return true;
        }

        // 3. Polyline Capture Mode (`P0-04`): true click-to-place vertices (NO duplicate closing vertex!)
        if matches!(self.region.mode, CaptureShapeMode::Polyline { .. })
            && self.tool_style.active_tool.is_none()
        {
            let pf = pt.to_point_f();
            // Clicking near the opening vertex closes the polygon cleanly
            if self.active_polyline_verts.len() >= 3
                && self.active_polyline_verts[0].distance_to(pf) <= 8.0
            {
                self.finish_capture_polyline();
                return true;
            }
            // Deduplicate double-click's trailing LBUTTONDOWN within 3px
            if self
                .active_polyline_verts
                .last()
                .is_none_or(|last| last.distance_to(pf) > 3.0)
            {
                self.active_polyline_verts.push(pf);
            }
            return true;
        }

        // 4. Active annotation tool drawing, Auto-Mosaic box clicking, or secondary editing
        if let Some(tool) = self.tool_style.active_tool {
            if !sel.is_empty() {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);

                // Commit active text edit if clicking outside it
                if let Some(edit_id) = self.editing_text_id {
                    let hit_same = self
                        .scene
                        .items
                        .iter()
                        .find(|it| it.id == edit_id)
                        .is_some_and(|it| it.bounding_box().contains(local));
                    if !hit_same {
                        self.commit_text_edit();
                    } else {
                        return true;
                    }
                }

                // 4a. Auto-Mosaic interactive click toggle + synced group_key + Ctrl+Drag manual (`P0-03`)
                if tool == AnnotationToolKind::AutoMosaic {
                    if !mods.ctrl && self.toggle_auto_mosaic_at(local) {
                        return true;
                    }
                    self.drag = DragMode::DrawingAnnotation {
                        tool,
                        start_local: local,
                        current_local: local,
                        points: vec![local],
                    };
                    return true;
                }

                // 4b. Secondary editing handles on currently selected annotation (`P1-01`)
                if self.secondary_edit_allows(tool) {
                    if let Some((sel_id, chrome_hit)) =
                        self.hit_test_selected_annotation_chrome(local)
                    {
                        if self.begin_secondary_chrome_action(sel_id, chrome_hit, local) {
                            return true;
                        }
                    }

                    // Body hit-test -> move or Alt+Drag duplicate
                    let hit_filter = match self.config.annotation.secondary_edit_mode {
                        SecondaryEditMode::TextOnly => Some(AnnotationToolKind::Text),
                        _ => Some(tool),
                    };
                    if let Some(hit_id) = self.scene.hit_test(local, 6.0, hit_filter) {
                        let target_id = if mods.alt {
                            let new_id = self
                                .scene
                                .duplicate_with_offset(hit_id, 0.0, 0.0)
                                .unwrap_or(hit_id);
                            self.scene_rev = self.scene_rev.wrapping_add(1);
                            new_id
                        } else {
                            hit_id
                        };
                        self.scene.selected_id = Some(target_id);
                        if tool == AnnotationToolKind::Text && !mods.alt {
                            self.editing_text_id = Some(target_id);
                        }
                        if let Some(orig) = self
                            .scene
                            .items
                            .iter()
                            .find(|it| it.id == target_id)
                            .cloned()
                        {
                            self.drag = DragMode::MovingAnnotation {
                                id: target_id,
                                start_local: local,
                                last_local: local,
                                orig_snapshot: orig,
                            };
                        }
                        self.recompute_toolbar();
                        return true;
                    }
                }

                // 4c. Polyline annotation tool: click-to-place vertices (`P1-02`)
                if tool == AnnotationToolKind::Polyline {
                    if self
                        .active_ann_polyline_verts
                        .last()
                        .is_none_or(|last| last.distance_to(local) > 3.0)
                    {
                        self.active_ann_polyline_verts.push(local);
                    }
                    return true;
                }

                // 4d. Inline live-typed Text tool
                if tool == AnnotationToolKind::Text {
                    let text_item = TextAnnotation {
                        position: local,
                        max_width: None,
                        text: String::new(),
                        font_family: self.tool_style.text_font_family.clone(),
                        font_size: self.tool_style.text_font_size,
                        bold: self.tool_style.text_bold,
                        italic: self.tool_style.text_italic,
                        rtl: false,
                        color: self.tool_style.current_color(),
                        stroke: self.tool_style.text_has_stroke.then_some(
                            core_types::annotation::TextStroke {
                                color: RgbaColor::WHITE,
                                width: 2.0,
                            },
                        ),
                        background: self.tool_style.text_has_background.then_some(
                            core_types::annotation::TextBackground {
                                color: RgbaColor::rgba(20, 22, 28, 220),
                                opacity: 0.85,
                                corner_radius: 6.0,
                                padding: 6.0,
                            },
                        ),
                        callout_tip: None,
                        rotation_deg: 0.0,
                        scale: 1.0,
                        wrap_mode: self.tool_style.text_wrap_mode,
                    };
                    let id = self.scene.push(AnnotationKind::Text(text_item));
                    self.scene.selected_id = Some(id);
                    self.editing_text_id = Some(id);
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                    self.recompute_toolbar();
                    return true;
                }

                // 4e. Watermark click opens/toggles inline text edit bar
                if tool == AnnotationToolKind::Watermark {
                    self.sync_live_watermark_item();
                    self.editing_watermark = true;
                    self.recompute_toolbar();
                    return true;
                }

                self.drag = DragMode::DrawingAnnotation {
                    tool,
                    start_local: local,
                    current_local: local,
                    points: vec![local],
                };
                return true;
            }
        }

        // 5. Selection handle resize / interior move / click outside to expand
        if !sel.is_empty() && self.region.mode == CaptureShapeMode::Rectangle {
            if let Some(handle) =
                hit_test_rect_handles(sel, pt, 7, self.config.appearance.anchor_mode)
            {
                if handle == ResizeHandle::Move {
                    self.drag = DragMode::MovingSelection {
                        start_cursor: pt,
                        start_rect: sel,
                    };
                } else {
                    self.drag = DragMode::ResizingSelection {
                        handle,
                        start_cursor: pt,
                        start_rect: sel,
                    };
                }
                return true;
            }
            if self.config.screenshot.click_outside_to_expand {
                let expanded = sel.union(PhysicalRect::new(pt.x, pt.y, 1, 1));
                self.set_rect_selection(expanded);
                return true;
            }
        }

        // 6. Start a new selection (or click a UIA hovered element!)
        match self.region.mode {
            CaptureShapeMode::Freehand => {
                self.drag = DragMode::CreatingFreehand {
                    points: vec![pt.to_point_f()],
                };
            }
            CaptureShapeMode::Rectangle => {
                if sel.is_empty() {
                    if let Some(hr) = self.hover_rect {
                        self.drag = DragMode::PendingHoverOrCreate {
                            anchor: pt,
                            hover_rect: hr,
                        };
                        return true;
                    }
                }
                self.drag = DragMode::CreatingRect { anchor: pt };
                self.set_rect_selection(PhysicalRect::new(pt.x, pt.y, 1, 1));
            }
            _ => {
                self.drag = DragMode::CreatingRect { anchor: pt };
                self.set_rect_selection(PhysicalRect::new(pt.x, pt.y, 1, 1));
            }
        }
        true
    }

    pub fn handle_mouse_move(&mut self, pt: PhysicalPoint, mods: KeyMods) -> bool {
        let mut noop = NoopOverlayHost;
        self.handle_mouse_move_with_host(pt, mods, &mut noop, false)
    }

    pub fn handle_mouse_move_with_host(
        &mut self,
        pt: PhysicalPoint,
        mods: KeyMods,
        host: &mut dyn OverlayHost,
        throttle_uia: bool,
    ) -> bool {
        self.cursor_pos = pt;
        let sel = self.selection_rect();

        // Transition PendingHoverOrCreate into CreatingRect once cursor moves >= 4px
        if let DragMode::PendingHoverOrCreate { anchor, .. } = self.drag {
            if (pt.x - anchor.x).abs() >= 4 || (pt.y - anchor.y).abs() >= 4 {
                self.drag = DragMode::CreatingRect { anchor };
                let r = PhysicalRect::from_points(anchor, pt);
                self.set_rect_selection(r);
                return true;
            }
            return true;
        }

        match &mut self.drag {
            DragMode::None => {
                let _ = self.update_hover_detection_with_host(pt, host, throttle_uia);
                true
            }
            DragMode::PendingHoverOrCreate { .. } => true,
            DragMode::CreatingRect { anchor } => {
                let anchor = *anchor;
                let mut r = PhysicalRect::from_points(anchor, pt);
                if mods.shift {
                    let s = r.width.max(r.height).max(1);
                    let x = if pt.x < anchor.x {
                        anchor.x - s as i32
                    } else {
                        anchor.x
                    };
                    let y = if pt.y < anchor.y {
                        anchor.y - s as i32
                    } else {
                        anchor.y
                    };
                    r = PhysicalRect::new(x, y, s, s);
                }
                if self.region.mode == CaptureShapeMode::Rectangle {
                    self.set_rect_selection(r);
                }
                true
            }
            DragMode::CreatingFreehand { points } => {
                let pf = pt.to_point_f();
                if points.last().is_none_or(|last| last.distance_to(pf) >= 2.0) {
                    points.push(pf);
                }
                true
            }
            DragMode::MovingSelection {
                start_cursor,
                start_rect,
            } => {
                let mut dx = pt.x - start_cursor.x;
                let mut dy = pt.y - start_cursor.y;
                if mods.shift {
                    if dx.abs() >= dy.abs() {
                        dy = 0;
                    } else {
                        dx = 0;
                    }
                }
                let moved = start_rect.translate(dx, dy);
                self.set_rect_selection(moved);
                true
            }
            DragMode::ResizingSelection {
                handle,
                start_cursor,
                start_rect,
            } => {
                let dx = pt.x - start_cursor.x;
                let dy = pt.y - start_cursor.y;
                let h = if self.space_held {
                    ResizeHandle::Move
                } else {
                    *handle
                };
                let aspect = if mods.shift { Some(1.0) } else { None };
                let resized =
                    resize_rect_with_handle(*start_rect, h, dx, dy, aspect, mods.alt, 4);
                self.set_rect_selection(resized);
                true
            }
            DragMode::DrawingAnnotation {
                tool,
                start_local,
                current_local,
                points,
            } => {
                let tool = *tool;
                let start = *start_local;
                let mut local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                if self.config.annotation.clip_to_selection && !sel.is_empty() {
                    local.x = local.x.clamp(0.0, sel.width as f32);
                    local.y = local.y.clamp(0.0, sel.height as f32);
                }
                let constrained = apply_shift_draw_constraint(
                    tool,
                    start,
                    local,
                    mods.shift,
                    self.config.annotation.pencil_shift_snap,
                    self.config.annotation.highlighter_angle_mode,
                );
                *current_local = constrained;
                if mods.shift
                    && matches!(
                        tool,
                        AnnotationToolKind::Pencil
                            | AnnotationToolKind::Mosaic
                            | AnnotationToolKind::Eraser
                    )
                {
                    // Straight constrained line from start -> constrained
                    points.clear();
                    points.push(start);
                    points.push(constrained);
                } else if points.last().is_none_or(|p| p.distance_to(constrained) >= 2.0) {
                    points.push(constrained);
                }
                true
            }
            DragMode::MovingAnnotation {
                id,
                start_local,
                last_local,
                orig_snapshot,
            } => {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let target_id = *id;
                if mods.shift {
                    // H/V axis lock relative to drag start
                    let mut dx = local.x - start_local.x;
                    let mut dy = local.y - start_local.y;
                    if dx.abs() >= dy.abs() {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                    let mut moved = orig_snapshot.clone();
                    moved.translate(dx, dy);
                    if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                        *it = moved;
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                    *last_local = PointF::new(start_local.x + dx, start_local.y + dy);
                } else {
                    let dx = local.x - last_local.x;
                    let dy = local.y - last_local.y;
                    *last_local = local;
                    if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                        it.translate(dx, dy);
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                }
                true
            }
            DragMode::ResizingAnnotation {
                id,
                handle,
                start_local,
                orig_bounds,
                orig_scale,
            } => {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let dx = local.x - start_local.x;
                let dy = local.y - start_local.y;
                let new_bounds = resize_rectf_with_handle(*orig_bounds, *handle, dx, dy, mods.shift);
                let target_id = *id;
                let orig_b = *orig_bounds;
                let base_scale = *orig_scale;
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                    match &mut it.kind {
                        AnnotationKind::Geometry(g) => g.bounds = new_bounds,
                        AnnotationKind::Mosaic(m) => {
                            if let MosaicRegion::Rect { ref mut bounds, .. } = m.region {
                                *bounds = new_bounds;
                            }
                        }
                        AnnotationKind::Spotlight(sp) => sp.bounds = new_bounds,
                        AnnotationKind::Eraser(er) => {
                            if let EraserRegion::Rect(ref mut r) = er.region {
                                *r = new_bounds;
                            }
                        }
                        AnnotationKind::MagnifierCallout(mc) => mc.display_bounds = new_bounds,
                        AnnotationKind::Text(t) => {
                            let ratio = (new_bounds.height / orig_b.height.max(8.0)).clamp(0.3, 6.0);
                            t.scale = (base_scale * ratio).clamp(0.3, 6.0);
                            t.position = PointF::new(new_bounds.x, new_bounds.y);
                        }
                        _ => {}
                    }
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                }
                true
            }
            DragMode::RotatingAnnotation {
                id,
                center,
                start_angle_deg,
                orig_rotation_deg,
            } => {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let cur_angle = (local.y - center.y).atan2(local.x - center.x).to_degrees();
                let mut rot = *orig_rotation_deg + (cur_angle - *start_angle_deg);
                if mods.shift {
                    rot = (rot / 15.0).round() * 15.0;
                }
                let target_id = *id;
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                    match &mut it.kind {
                        AnnotationKind::Geometry(g) => g.rotation_deg = rot,
                        AnnotationKind::Text(t) => t.rotation_deg = rot,
                        AnnotationKind::Mosaic(m) => {
                            if let MosaicRegion::Rect {
                                ref mut rotation_deg,
                                ..
                            } = m.region
                            {
                                *rotation_deg = rot;
                            }
                        }
                        _ => {}
                    }
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                }
                true
            }
            DragMode::DraggingArrowHandle { id, kind } => {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let target_id = *id;
                let hkind = *kind;
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                    if let AnnotationKind::Arrow(ref mut a) = it.kind {
                        match hkind {
                            ArrowHandleKind::Start => {
                                a.start = if mods.shift {
                                    snap_point_angle(a.end, local, 45.0)
                                } else {
                                    local
                                };
                            }
                            ArrowHandleKind::End => {
                                a.end = if mods.shift {
                                    snap_point_angle(a.start, local, 45.0)
                                } else {
                                    local
                                };
                            }
                            ArrowHandleKind::Bend => {
                                // Solve quadratic Bezier control point so midpoint passes through `local`
                                let mid = a.start.midpoint(a.end);
                                if local.distance_to(mid) < 4.0 {
                                    a.bend_control = None;
                                } else {
                                    a.bend_control = Some(PointF::new(
                                        2.0 * local.x - mid.x,
                                        2.0 * local.y - mid.y,
                                    ));
                                }
                            }
                        }
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                }
                true
            }
            DragMode::DraggingSerialArrowTip { id } => {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let target_id = *id;
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                    if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                        sn.arrow_tip = Some(local);
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                }
                true
            }
            DragMode::DraggingMagnifierSource { id, last_local } => {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let dx = local.x - last_local.x;
                let dy = local.y - last_local.y;
                *last_local = local;
                let target_id = *id;
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                    if let AnnotationKind::MagnifierCallout(ref mut mc) = it.kind {
                        mc.source_center.x += dx;
                        mc.source_center.y += dy;
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                }
                true
            }
            DragMode::DraggingMagnifierLens { id, last_local } => {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let dx = local.x - last_local.x;
                let dy = local.y - last_local.y;
                *last_local = local;
                let target_id = *id;
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == target_id) {
                    if let AnnotationKind::MagnifierCallout(ref mut mc) = it.kind {
                        mc.display_bounds.x += dx;
                        mc.display_bounds.y += dy;
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                }
                true
            }
        }
    }

    pub fn handle_mouse_up(&mut self, pt: PhysicalPoint, mods: KeyMods) -> bool {
        let mut noop = NoopOverlayHost;
        self.handle_mouse_up_with_host(pt, mods, &mut noop, &[])
    }

    pub fn handle_mouse_up_with_host(
        &mut self,
        pt: PhysicalPoint,
        mods: KeyMods,
        host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) -> bool {
        self.cursor_pos = pt;
        let prev_drag = std::mem::replace(&mut self.drag, DragMode::None);
        match prev_drag {
            DragMode::PendingHoverOrCreate { hover_rect, .. } => {
                self.set_rect_selection(hover_rect);
                self.selected_from_hover = true;
                self.maybe_auto_scan_qr_with_host(host, monitor_frames);
                true
            }
            DragMode::DrawingAnnotation {
                tool,
                start_local,
                current_local,
                points,
            } => {
                if tool == AnnotationToolKind::AutoMosaic {
                    let rect = RectF::from_points(start_local, current_local);
                    if rect.width >= 3.0 && rect.height >= 3.0 {
                        self.append_manual_auto_mosaic_box(rect);
                    }
                    self.recompute_toolbar();
                    return true;
                }
                let final_end = apply_shift_draw_constraint(
                    tool,
                    start_local,
                    current_local,
                    mods.shift,
                    self.config.annotation.pencil_shift_snap,
                    self.config.annotation.highlighter_angle_mode,
                );
                if let Some(kind) =
                    self.build_annotation_from_drag(tool, start_local, final_end, points)
                {
                    let id = self.scene.push(kind);
                    self.scene.selected_id = Some(id);
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                }
                self.recompute_toolbar();
                true
            }
            DragMode::CreatingFreehand { points } => {
                if points.len() >= 3 {
                    let shape = RegionShape::Polygon {
                        points,
                        corner_radius: 0.0,
                    };
                    let op = if self.region.ops.is_empty() {
                        RegionBoolOp::Add
                    } else {
                        self.region_bool_op
                    };
                    if self.region.mode != CaptureShapeMode::Freehand {
                        self.region = CaptureRegion {
                            mode: CaptureShapeMode::Freehand,
                            ops: vec![(RegionBoolOp::Add, shape)],
                            corner_radius: self.corner_radius,
                        };
                    } else {
                        self.region.push(op, shape);
                    }
                }
                self.recompute_toolbar();
                self.maybe_auto_scan_qr_with_host(host, monitor_frames);
                true
            }
            DragMode::CreatingRect { anchor } => {
                if self.region.mode == CaptureShapeMode::MultiWindow {
                    let r = PhysicalRect::from_points(anchor, pt);
                    if r.width >= 4 && r.height >= 4 {
                        let op = if self.region.ops.is_empty() {
                            RegionBoolOp::Add
                        } else {
                            self.region_bool_op
                        };
                        self.region.push(op, RegionShape::Rect(r));
                    }
                }
                self.recompute_toolbar();
                self.maybe_auto_scan_qr_with_host(host, monitor_frames);
                true
            }
            DragMode::None => false,
            _ => {
                self.recompute_toolbar();
                self.maybe_auto_scan_qr_with_host(host, monitor_frames);
                true
            }
        }
    }

    pub fn handle_mouse_dblclick(&mut self, pt: PhysicalPoint) -> bool {
        let mut noop = NoopOverlayHost;
        self.handle_mouse_dblclick_with_host(pt, &mut noop, &[])
    }

    pub fn handle_mouse_dblclick_with_host(
        &mut self,
        pt: PhysicalPoint,
        _host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) -> bool {
        if self.toolbar_layout.contains_point(pt)
            || (self.qr_banner_visible && self.qr_banner_rect.contains(pt))
        {
            return false;
        }

        // 1. Close Polyline capture polygon WITHOUT duplicating final vertex (`P0-04`)
        if matches!(self.region.mode, CaptureShapeMode::Polyline { .. })
            && self.tool_style.active_tool.is_none()
            && self.active_polyline_verts.len() >= 3
        {
            self.finish_capture_polyline();
            return true;
        }

        // 2. Close Polyline annotation tool (`P1-02`)
        if self.tool_style.active_tool == Some(AnnotationToolKind::Polyline)
            && self.active_ann_polyline_verts.len() >= 2
        {
            self.finish_annotation_polyline();
            return true;
        }

        // 3. Double-click Arrow -> inline comment edit (`P1-01`)
        let sel = self.selection_rect();
        if !sel.is_empty()
            && !self.config.annotation.arrow_disable_dblclick_comment
            && self.secondary_edit_allows(AnnotationToolKind::Arrow)
        {
            let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
            if let Some(arrow_id) =
                self.scene
                    .hit_test(local, 10.0, Some(AnnotationToolKind::Arrow))
            {
                self.start_arrow_comment_edit(arrow_id);
                return true;
            }
        }

        // 4. Double-click on selection OR on hovered UI element immediately copies (`P0-01`)
        if self.tool_style.active_tool.is_none() {
            if !sel.is_empty() && sel.contains(pt) {
                self.finalize_action_with_frames(
                    self.config.screenshot.double_click_action,
                    None,
                    None,
                    monitor_frames,
                );
                return true;
            }
            if sel.is_empty() {
                if let Some(hr) = self.hover_rect.filter(|r| r.contains(pt)) {
                    self.set_rect_selection(hr);
                    self.finalize_action_with_frames(
                        self.config.screenshot.double_click_action,
                        None,
                        None,
                        monitor_frames,
                    );
                    return true;
                }
            }
        }
        false
    }

    pub fn handle_middle_click(&mut self, pt: PhysicalPoint) -> bool {
        if self.selection_rect().contains(pt) {
            self.finalize_action(self.config.screenshot.middle_click_action, None);
            return true;
        }
        false
    }

    pub fn handle_right_click(&mut self, pt: PhysicalPoint) -> bool {
        let mut noop = NoopOverlayHost;
        self.handle_right_click_with_host(pt, &mut noop)
    }

    pub fn handle_right_click_with_host(
        &mut self,
        pt: PhysicalPoint,
        host: &mut dyn OverlayHost,
    ) -> bool {
        if self.is_inline_text_editing() {
            return self.commit_all_inline_edits();
        }
        // Right-click closes Polyline capture (>= 3 verts) or clears (< 3 verts)
        if !self.active_polyline_verts.is_empty() {
            if self.active_polyline_verts.len() >= 3 {
                self.finish_capture_polyline();
            } else {
                self.active_polyline_verts.clear();
            }
            return true;
        }
        // Right-click closes Polyline annotation (>= 2 verts) or clears
        if !self.active_ann_polyline_verts.is_empty() {
            if self.active_ann_polyline_verts.len() >= 2 {
                self.finish_annotation_polyline();
            } else {
                self.active_ann_polyline_verts.clear();
            }
            return true;
        }

        // Right-click quick-annotate UI element (`P0-01`) when an area annotation tool is active!
        if let Some(tool) = self.tool_style.active_tool {
            let sel = self.selection_rect();
            let is_area_tool = matches!(
                tool,
                AnnotationToolKind::Geometry
                    | AnnotationToolKind::Mosaic
                    | AnnotationToolKind::AutoMosaic
                    | AnnotationToolKind::Highlighter
                    | AnnotationToolKind::Spotlight
                    | AnnotationToolKind::Eraser
            );
            if is_area_tool
                && self.config.annotation.quick_ui_annotate
                && !sel.is_empty()
                && sel.contains(pt)
            {
                if let Some(rects) = host.detect_ui_element(pt, self.ui_detect_mode) {
                    if let Some(raw_el) = rects.into_iter().find(|r| !r.is_empty()) {
                        let pad = self.config.annotation.quick_annotate_padding as i32;
                        let padded = if pad > 0 { raw_el.inflate(pad) } else { raw_el };
                        if let Some(clipped) = padded.intersection(sel) {
                            let local_r = RectF::new(
                                (clipped.x - sel.x) as f32,
                                (clipped.y - sel.y) as f32,
                                clipped.width as f32,
                                clipped.height as f32,
                            );
                            if self.quick_annotate_area(tool, local_r) {
                                return true;
                            }
                        }
                    }
                }
            }
            self.tool_style.active_tool = None;
            self.recompute_toolbar();
            return true;
        }
        self.cancelled = true;
        true
    }

    pub fn handle_mouse_wheel(&mut self, delta_steps: i32, mods: KeyMods) -> bool {
        let mut noop = NoopOverlayHost;
        self.handle_mouse_wheel_with_host(delta_steps, mods, &mut noop)
    }

    pub fn handle_mouse_wheel_with_host(
        &mut self,
        delta_steps: i32,
        mods: KeyMods,
        _host: &mut dyn OverlayHost,
    ) -> bool {
        if delta_steps == 0 {
            return false;
        }
        self.shift_down_alone = false;

        // Wheel over InfoBar corner-radius or frame-effect button adjusts smoothly!
        if self.toolbar_layout.info_bar_visible && self.toolbar_layout.info_bar.contains(self.cursor_pos)
        {
            if let Some(cmd) = self.toolbar_layout.hit_test(self.cursor_pos) {
                match cmd {
                    ToolbarCommand::CycleCornerRadius => {
                        let d = (delta_steps * 2).clamp(-20, 20) as i8;
                        self.execute_toolbar_command(ToolbarCommand::AdjustCornerRadius(d));
                        return true;
                    }
                    ToolbarCommand::CycleFrameEffect => {
                        let d = delta_steps.signum() as i8;
                        self.execute_toolbar_command(ToolbarCommand::AdjustFrameEffect(d));
                        return true;
                    }
                    _ => {}
                }
            }
        }

        // Active annotation tool parameter adjustment
        if self.tool_style.active_tool.is_some()
            && !self.config.annotation.disable_wheel_param_adjust
        {
            if mods.ctrl {
                self.tool_style.adjust_secondary_param(delta_steps);
            } else {
                self.tool_style.adjust_primary_param(delta_steps);
            }
            if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                self.sync_live_watermark_item();
            } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                self.sync_live_auto_mosaic_style();
            } else if self.tool_style.active_tool == Some(AnnotationToolKind::Text) {
                self.sync_live_text_style();
            }
            self.recompute_toolbar();
            return true;
        }

        // UI Element hierarchy traversal (`P0-01`) when wheel_action == SwitchElementHierarchy
        let sel = self.selection_rect();
        if self.config.screenshot.wheel_action == CaptureWheelAction::SwitchElementHierarchy
            && !self.hover_hierarchy.is_empty()
            && (sel.is_empty() || self.selected_from_hover)
        {
            let max_idx = self.hover_hierarchy.len() - 1;
            let next_depth = if delta_steps > 0 {
                (self.hover_hierarchy_depth + delta_steps as usize).min(max_idx)
            } else {
                self.hover_hierarchy_depth
                    .saturating_sub((-delta_steps) as usize)
            };
            if next_depth != self.hover_hierarchy_depth || self.hover_rect.is_none() {
                self.hover_hierarchy_depth = next_depth;
                let r = self.hover_hierarchy[next_depth];
                self.hover_rect = Some(r);
                if self.selected_from_hover {
                    self.set_rect_selection(r);
                    self.selected_from_hover = true;
                }
                return true;
            }
            return false;
        }

        // Uniformly grow/shrink selection when wheeling over selection
        if !sel.is_empty() && sel.contains(self.cursor_pos) {
            let grown = sel.inflate(delta_steps * 4);
            self.set_rect_selection(grown);
            return true;
        }
        false
    }

    fn finish_capture_polyline(&mut self) {
        let mut verts = std::mem::take(&mut self.active_polyline_verts);
        // Deduplicate trailing vertex if double-click landed on the same coordinate
        while verts.len() >= 2
            && verts[verts.len() - 1].distance_to(verts[verts.len() - 2]) <= 3.0
        {
            verts.pop();
        }
        if verts.len() < 3 {
            return;
        }
        let poly_r = match self.region.mode {
            CaptureShapeMode::Polyline { corner_radius } => corner_radius.min(10),
            _ => self.config.screenshot.polyline_corner_radius.min(10),
        };
        let shape = RegionShape::Polygon {
            points: verts,
            corner_radius: poly_r as f32,
        };
        let op = if self.region.ops.is_empty() {
            RegionBoolOp::Add
        } else {
            self.region_bool_op
        };
        if !matches!(self.region.mode, CaptureShapeMode::Polyline { .. }) {
            self.region = CaptureRegion {
                mode: CaptureShapeMode::Polyline {
                    corner_radius: poly_r,
                },
                ops: vec![(RegionBoolOp::Add, shape)],
                corner_radius: self.corner_radius,
            };
        } else {
            self.region.push(op, shape);
        }
        self.recompute_toolbar();
    }

    fn finish_annotation_polyline(&mut self) {
        let mut verts = std::mem::take(&mut self.active_ann_polyline_verts);
        while verts.len() >= 2
            && verts[verts.len() - 1].distance_to(verts[verts.len() - 2]) <= 3.0
        {
            verts.pop();
        }
        if verts.len() < 2 {
            return;
        }
        let s = &self.tool_style;
        let kind = AnnotationKind::Polyline(PolylineAnnotation {
            points: verts,
            smooth_curve: s.polyline_smooth,
            filled_polygon: s.polyline_filled,
            dash: s.dash,
            join: s.polyline_join,
            cap: s.polyline_cap,
            start_marker: s.polyline_start_marker,
            end_marker: s.polyline_end_marker,
            stroke_width: s.stroke_width,
            color: s.current_color(),
            opacity: s.opacity,
        });
        let id = self.scene.push(kind);
        self.scene.selected_id = Some(id);
        self.scene_rev = self.scene_rev.wrapping_add(1);
        self.recompute_toolbar();
    }

    fn quick_annotate_area(&mut self, tool: AnnotationToolKind, rect: RectF) -> bool {
        if rect.width < 2.0 || rect.height < 2.0 {
            return false;
        }
        if tool == AnnotationToolKind::AutoMosaic {
            self.append_manual_auto_mosaic_box(rect);
            self.recompute_toolbar();
            return true;
        }
        let s = &self.tool_style;
        let kind = match tool {
            AnnotationToolKind::Geometry => AnnotationKind::Geometry(GeometryAnnotation {
                bounds: rect,
                shape: if s.geometry_is_ellipse {
                    GeometryShape::Ellipse {
                        start_deg: 0.0,
                        sweep_deg: 360.0,
                        inner_ratio: 0.0,
                    }
                } else {
                    GeometryShape::Rectangle {
                        corner_radius: s.geometry_corner_radius,
                    }
                },
                filled: s.geometry_filled,
                stroke_width: s.stroke_width,
                dash: s.dash,
                color: s.current_color(),
                opacity: s.opacity,
                rotation_deg: 0.0,
            }),
            AnnotationToolKind::Mosaic => AnnotationKind::Mosaic(MosaicAnnotation {
                region: MosaicRegion::Rect {
                    bounds: rect,
                    corner_radius: 0.0,
                    rotation_deg: 0.0,
                },
                effect: s.mosaic_effect,
                strength: s.mosaic_strength,
            }),
            AnnotationToolKind::Highlighter => AnnotationKind::Highlighter(HighlighterAnnotation {
                geometry: HighlighterGeometry::Rect(rect),
                blend: s.highlighter_blend,
                stroke_width: s.highlighter_width,
                color: s.highlighter_color,
                opacity: s.opacity,
            }),
            AnnotationToolKind::Spotlight => AnnotationKind::Spotlight(SpotlightAnnotation {
                bounds: rect,
                shape: s.spotlight_shape,
                corner_radius: 0.0,
                mask_opacity: s.spotlight_opacity,
                border: s
                    .spotlight_has_border
                    .then_some((2.0, s.current_color())),
            }),
            AnnotationToolKind::Eraser => AnnotationKind::Eraser(EraserAnnotation {
                region: EraserRegion::Rect(rect),
                secondary_editable: self.config.annotation.rect_eraser_secondary_edit,
            }),
            _ => return false,
        };
        let id = self.scene.push(kind);
        self.scene.selected_id = Some(id);
        self.scene_rev = self.scene_rev.wrapping_add(1);
        self.recompute_toolbar();
        true
    }

    fn toggle_auto_mosaic_at(&mut self, local: PointF) -> bool {
        for item in self.scene.items.iter_mut().rev() {
            if !item.visible {
                continue;
            }
            if let AnnotationKind::AutoMosaic(ref mut am) = item.kind {
                if let Some(hit_idx) = am.detections.iter().position(|d| d.bounds.contains(local)) {
                    let new_masked = !am.detections[hit_idx].masked;
                    let group = am.detections[hit_idx].group_key.clone();
                    am.detections[hit_idx].masked = new_masked;
                    if am.sync_similar {
                        if let Some(ref gk) = group {
                            for det in &mut am.detections {
                                if det.group_key.as_deref() == Some(gk.as_str()) {
                                    det.masked = new_masked;
                                }
                            }
                        }
                    }
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                    return true;
                }
            }
        }
        false
    }

    fn append_manual_auto_mosaic_box(&mut self, rect: RectF) {
        if let Some(existing) = self
            .scene
            .items
            .iter_mut()
            .rev()
            .find(|it| matches!(it.kind, AnnotationKind::AutoMosaic(_)))
        {
            if let AnnotationKind::AutoMosaic(ref mut am) = existing.kind {
                let next_id = am.detections.iter().map(|d| d.id).max().unwrap_or(0) + 1;
                am.detections.push(PrivacyDetection {
                    id: next_id,
                    kind: PrivacyKind::Manual,
                    bounds: rect,
                    group_key: None,
                    masked: true,
                });
                self.scene.selected_id = Some(existing.id);
                self.scene_rev = self.scene_rev.wrapping_add(1);
                return;
            }
        }
        let id = self
            .scene
            .push(AnnotationKind::AutoMosaic(AutoMosaicAnnotation {
                detections: vec![PrivacyDetection {
                    id: 1,
                    kind: PrivacyKind::Manual,
                    bounds: rect,
                    group_key: None,
                    masked: true,
                }],
                effect: self.tool_style.mosaic_effect,
                strength: self.tool_style.mosaic_strength,
                sync_similar: self.tool_style.auto_mosaic_sync_similar,
            }));
        self.scene.selected_id = Some(id);
        self.scene_rev = self.scene_rev.wrapping_add(1);
    }

    fn secondary_edit_allows(&self, tool: AnnotationToolKind) -> bool {
        match self.config.annotation.secondary_edit_mode {
            SecondaryEditMode::Enabled => true,
            SecondaryEditMode::TextOnly => tool == AnnotationToolKind::Text,
            SecondaryEditMode::Disabled | SecondaryEditMode::CompletelyDisabled => false,
        }
    }

    fn hit_test_selected_annotation_chrome(
        &self,
        local: PointF,
    ) -> Option<(u64, SecondaryChromeHit)> {
        let sel_id = self.scene.selected_id?;
        let item = self.scene.items.iter().find(|it| it.id == sel_id)?;
        if !item.visible || !item.is_secondary_editable() {
            return None;
        }
        let near = |p: PointF, r: f32| local.distance_to(p) <= r;

        match &item.kind {
            AnnotationKind::Arrow(a) => {
                if !self.config.annotation.arrow_hide_bend_handle
                    && near(arrow_bend_handle_pos(a), 10.0)
                {
                    return Some((sel_id, SecondaryChromeHit::ArrowHandle(ArrowHandleKind::Bend)));
                }
                if near(a.start, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::ArrowHandle(ArrowHandleKind::Start)));
                }
                if near(a.end, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::ArrowHandle(ArrowHandleKind::End)));
                }
                None
            }
            AnnotationKind::SerialNumber(sn) => {
                let btns = serial_corner_buttons(sn);
                if near(btns.delete, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::SerialDelete));
                }
                if near(btns.toggle_arrow, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::SerialToggleArrow));
                }
                if near(btns.edit_note, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::SerialEditNote));
                }
                if near(btns.cycle_style, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::SerialCycleStyle));
                }
                if let Some(tip) = sn.arrow_tip {
                    if near(tip, 10.0) {
                        return Some((sel_id, SecondaryChromeHit::SerialArrowTip));
                    }
                }
                None
            }
            AnnotationKind::MagnifierCallout(mc) => {
                let src_r = magnifier_source_box_radius(mc);
                let src_rect = RectF::new(
                    mc.source_center.x - src_r,
                    mc.source_center.y - src_r,
                    src_r * 2.0,
                    src_r * 2.0,
                );
                if src_rect.contains(local) {
                    return Some((sel_id, SecondaryChromeHit::MagnifierSource));
                }
                if let Some(h) = hit_test_rectf_handles(mc.display_bounds, local, 8.0) {
                    return Some((sel_id, SecondaryChromeHit::Resize(h)));
                }
                if mc.display_bounds.contains(local) {
                    return Some((sel_id, SecondaryChromeHit::MagnifierLens));
                }
                None
            }
            AnnotationKind::Geometry(g) => {
                let rot_pt = rotate_handle_pos(g.bounds, g.rotation_deg);
                if near(rot_pt, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::Rotate));
                }
                hit_test_rectf_handles(g.bounds, local, 8.0)
                    .map(|h| (sel_id, SecondaryChromeHit::Resize(h)))
            }
            AnnotationKind::Mosaic(m) => {
                if let MosaicRegion::Rect {
                    bounds,
                    rotation_deg,
                    ..
                } = m.region
                {
                    let rot_pt = rotate_handle_pos(bounds, rotation_deg);
                    if near(rot_pt, 10.0) {
                        return Some((sel_id, SecondaryChromeHit::Rotate));
                    }
                    return hit_test_rectf_handles(bounds, local, 8.0)
                        .map(|h| (sel_id, SecondaryChromeHit::Resize(h)));
                }
                None
            }
            AnnotationKind::Spotlight(sp) => hit_test_rectf_handles(sp.bounds, local, 8.0)
                .map(|h| (sel_id, SecondaryChromeHit::Resize(h))),
            AnnotationKind::Eraser(er) => {
                if let EraserRegion::Rect(r) = er.region {
                    return hit_test_rectf_handles(r, local, 8.0)
                        .map(|h| (sel_id, SecondaryChromeHit::Resize(h)));
                }
                None
            }
            AnnotationKind::Text(t) => {
                let b = item.bounding_box();
                let rot_pt = rotate_handle_pos(b, t.rotation_deg);
                if near(rot_pt, 10.0) {
                    return Some((sel_id, SecondaryChromeHit::Rotate));
                }
                hit_test_rectf_handles(b, local, 8.0)
                    .map(|h| (sel_id, SecondaryChromeHit::Resize(h)))
            }
            _ => None,
        }
    }

    fn begin_secondary_chrome_action(
        &mut self,
        sel_id: u64,
        hit: SecondaryChromeHit,
        local: PointF,
    ) -> bool {
        match hit {
            SecondaryChromeHit::SerialDelete => {
                self.scene.remove(sel_id);
                self.scene_rev = self.scene_rev.wrapping_add(1);
                self.recompute_toolbar();
                true
            }
            SecondaryChromeHit::SerialToggleArrow => {
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == sel_id) {
                    if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                        if sn.arrow_tip.is_some() {
                            sn.arrow_tip = None;
                        } else {
                            sn.arrow_tip = Some(PointF::new(
                                sn.position.x + sn.radius * 2.6,
                                sn.position.y + sn.radius * 2.2,
                            ));
                        }
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                }
                true
            }
            SecondaryChromeHit::SerialEditNote => {
                self.start_serial_note_edit(sel_id);
                true
            }
            SecondaryChromeHit::SerialCycleStyle => {
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == sel_id) {
                    if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                        sn.style = next_serial_badge_style(sn.style);
                        self.tool_style.serial_style = sn.style;
                        self.scene_rev = self.scene_rev.wrapping_add(1);
                    }
                }
                self.recompute_toolbar();
                true
            }
            SecondaryChromeHit::SerialArrowTip => {
                self.drag = DragMode::DraggingSerialArrowTip { id: sel_id };
                true
            }
            SecondaryChromeHit::ArrowHandle(kind) => {
                self.drag = DragMode::DraggingArrowHandle { id: sel_id, kind };
                true
            }
            SecondaryChromeHit::MagnifierSource => {
                self.drag = DragMode::DraggingMagnifierSource {
                    id: sel_id,
                    last_local: local,
                };
                true
            }
            SecondaryChromeHit::MagnifierLens => {
                self.drag = DragMode::DraggingMagnifierLens {
                    id: sel_id,
                    last_local: local,
                };
                true
            }
            SecondaryChromeHit::Resize(handle) => {
                if let Some(it) = self.scene.items.iter().find(|it| it.id == sel_id) {
                    let orig_bounds = it.bounding_box();
                    let orig_scale = match &it.kind {
                        AnnotationKind::Text(t) => t.scale,
                        _ => 1.0,
                    };
                    self.drag = DragMode::ResizingAnnotation {
                        id: sel_id,
                        handle,
                        start_local: local,
                        orig_bounds,
                        orig_scale,
                    };
                    return true;
                }
                false
            }
            SecondaryChromeHit::Rotate => {
                if let Some(it) = self.scene.items.iter().find(|it| it.id == sel_id) {
                    let center = it.bounding_box().center();
                    let orig_rot = match &it.kind {
                        AnnotationKind::Geometry(g) => g.rotation_deg,
                        AnnotationKind::Text(t) => t.rotation_deg,
                        AnnotationKind::Mosaic(m) => match m.region {
                            MosaicRegion::Rect { rotation_deg, .. } => rotation_deg,
                            _ => 0.0,
                        },
                        _ => 0.0,
                    };
                    let start_angle = (local.y - center.y).atan2(local.x - center.x).to_degrees();
                    self.drag = DragMode::RotatingAnnotation {
                        id: sel_id,
                        center,
                        start_angle_deg: start_angle,
                        orig_rotation_deg: orig_rot,
                    };
                    return true;
                }
                false
            }
        }
    }

    fn start_arrow_comment_edit(&mut self, arrow_id: u64) {
        self.commit_all_inline_edits();
        if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == arrow_id) {
            if let AnnotationKind::Arrow(ref mut a) = it.kind {
                if a.comment.is_none() {
                    a.comment = Some(ArrowComment {
                        text: String::new(),
                        orientation: ArrowCommentOrientation::Horizontal,
                        font_family: self.tool_style.text_font_family.clone(),
                        font_size: None,
                        bold: false,
                        italic: false,
                        text_color: RgbaColor::WHITE,
                        background: Some(a.color),
                    });
                }
                self.scene.selected_id = Some(arrow_id);
                self.editing_arrow_comment_id = Some(arrow_id);
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        }
    }

    fn start_serial_note_edit(&mut self, serial_id: u64) {
        self.commit_all_inline_edits();
        if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == serial_id) {
            if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                if sn.note.is_none() {
                    sn.note = Some(SerialNote {
                        text: String::new(),
                        offset: PointF::new(sn.radius + 16.0, -6.0),
                        show_guide_line: true,
                        stroke: Some((1.5, RgbaColor::WHITE)),
                    });
                }
                self.scene.selected_id = Some(serial_id);
                self.editing_serial_note_id = Some(serial_id);
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        }
    }

    fn build_annotation_from_drag(
        &self,
        tool: AnnotationToolKind,
        start: PointF,
        end: PointF,
        points: Vec<PointF>,
    ) -> Option<AnnotationKind> {
        let s = &self.tool_style;
        let col = s.current_color();
        let rect = RectF::from_points(start, end);
        match tool {
            AnnotationToolKind::Geometry => {
                if rect.width < 2.0 && rect.height < 2.0 {
                    return None;
                }
                Some(AnnotationKind::Geometry(GeometryAnnotation {
                    bounds: rect,
                    shape: if s.geometry_is_ellipse {
                        GeometryShape::Ellipse {
                            start_deg: 0.0,
                            sweep_deg: 360.0,
                            inner_ratio: 0.0,
                        }
                    } else {
                        GeometryShape::Rectangle {
                            corner_radius: s.geometry_corner_radius,
                        }
                    },
                    filled: s.geometry_filled,
                    stroke_width: s.stroke_width,
                    dash: s.dash,
                    color: col,
                    opacity: s.opacity,
                    rotation_deg: 0.0,
                }))
            }
            AnnotationToolKind::Polyline => {
                if points.len() < 2 {
                    return None;
                }
                Some(AnnotationKind::Polyline(PolylineAnnotation {
                    points,
                    smooth_curve: s.polyline_smooth,
                    filled_polygon: s.polyline_filled,
                    dash: s.dash,
                    join: s.polyline_join,
                    cap: s.polyline_cap,
                    start_marker: s.polyline_start_marker,
                    end_marker: s.polyline_end_marker,
                    stroke_width: s.stroke_width,
                    color: col,
                    opacity: s.opacity,
                }))
            }
            AnnotationToolKind::Arrow => {
                if start.distance_to(end) < 2.0 {
                    return None;
                }
                Some(AnnotationKind::Arrow(ArrowAnnotation {
                    start,
                    end,
                    bend_control: None,
                    shape: s.arrow_shape,
                    dash: s.dash,
                    stroke_width: s.stroke_width,
                    color: col,
                    opacity: s.opacity,
                    comment: None,
                }))
            }
            AnnotationToolKind::SerialNumber => {
                let tip = (start.distance_to(end) > s.serial_radius * 1.2).then_some(end);
                Some(AnnotationKind::SerialNumber(SerialNumberAnnotation {
                    position: start,
                    number: self.scene.next_serial,
                    format: s.serial_format,
                    style: s.serial_style,
                    radius: s.serial_radius,
                    color: col,
                    foreground_color: s.serial_foreground,
                    opacity: s.opacity,
                    arrow_tip: tip,
                    text_size: s.serial_text_size,
                    arrow_size: s.serial_arrow_size,
                    note: None,
                }))
            }
            AnnotationToolKind::Pencil => Some(AnnotationKind::Pencil(PencilAnnotation {
                points,
                smoothed: s.pencil_smoothed,
                dash: s.dash,
                stroke_width: s.stroke_width,
                color: col,
                opacity: s.opacity,
            })),
            AnnotationToolKind::Highlighter => Some(AnnotationKind::Highlighter(
                HighlighterAnnotation {
                    geometry: if s.highlighter_is_rect {
                        HighlighterGeometry::Rect(rect)
                    } else {
                        HighlighterGeometry::Line { start, end }
                    },
                    blend: s.highlighter_blend,
                    stroke_width: s.highlighter_width,
                    color: s.highlighter_color,
                    opacity: s.opacity,
                },
            )),
            AnnotationToolKind::Mosaic => Some(AnnotationKind::Mosaic(MosaicAnnotation {
                region: if s.mosaic_is_rect {
                    MosaicRegion::Rect {
                        bounds: rect,
                        corner_radius: 0.0,
                        rotation_deg: 0.0,
                    }
                } else {
                    MosaicRegion::BrushStroke {
                        points,
                        width: s.mosaic_brush_width,
                    }
                },
                effect: s.mosaic_effect,
                strength: s.mosaic_strength,
            })),
            AnnotationToolKind::AutoMosaic => {
                if rect.width < 2.0 || rect.height < 2.0 {
                    return None;
                }
                Some(AnnotationKind::AutoMosaic(AutoMosaicAnnotation {
                    detections: vec![PrivacyDetection {
                        id: self.scene.next_id,
                        kind: PrivacyKind::Manual,
                        bounds: rect,
                        group_key: None,
                        masked: true,
                    }],
                    effect: s.mosaic_effect,
                    strength: s.mosaic_strength,
                    sync_similar: s.auto_mosaic_sync_similar,
                }))
            }
            AnnotationToolKind::Eraser => Some(AnnotationKind::Eraser(EraserAnnotation {
                region: if s.eraser_is_rect {
                    EraserRegion::Rect(rect)
                } else {
                    EraserRegion::BrushStroke {
                        points,
                        width: s.eraser_width,
                    }
                },
                secondary_editable: self.config.annotation.rect_eraser_secondary_edit,
            })),
            AnnotationToolKind::Spotlight => {
                if rect.width < 2.0 || rect.height < 2.0 {
                    return None;
                }
                Some(AnnotationKind::Spotlight(SpotlightAnnotation {
                    bounds: rect,
                    shape: s.spotlight_shape,
                    corner_radius: 0.0,
                    mask_opacity: s.spotlight_opacity,
                    border: s.spotlight_has_border.then_some((2.0, col)),
                }))
            }
            AnnotationToolKind::MagnifierCallout => {
                let rad = start.distance_to(end).clamp(24.0, 180.0);
                let disp = RectF::new(end.x - rad, end.y - rad, rad * 2.0, rad * 2.0);
                Some(AnnotationKind::MagnifierCallout(
                    MagnifierCalloutAnnotation {
                        source_center: start,
                        display_bounds: disp,
                        shape: s.magnifier_shape,
                        corner_radius: 8.0,
                        zoom: s.magnifier_zoom,
                        connector: s.magnifier_connector,
                        filter_annotations: s.magnifier_filter_annotations,
                        anti_alias: s.magnifier_aa,
                        shadow: s.magnifier_shadow,
                        border_color: col,
                        border_width: 2.5,
                    },
                ))
            }
            AnnotationToolKind::Text | AnnotationToolKind::Watermark => None,
        }
    }

    pub fn should_show_magnifier(&self) -> bool {
        let mag = &self.config.screenshot.magnifier;
        if !mag.enabled {
            return false;
        }
        match self.config.screenshot.guides_trigger {
            GuideDisplayTrigger::Disabled => false,
            GuideDisplayTrigger::Always => true,
            GuideDisplayTrigger::OnAltHold => {
                self.alt_held
                    || self.selection_rect().is_empty()
                    || matches!(
                        self.drag,
                        DragMode::CreatingRect { .. } | DragMode::ResizingSelection { .. }
                    )
            }
        }
    }

    pub fn should_show_guides(&self) -> bool {
        match self.config.screenshot.guides_trigger {
            GuideDisplayTrigger::Disabled => false,
            GuideDisplayTrigger::Always => true,
            GuideDisplayTrigger::OnAltHold => self.alt_held,
        }
    }

    pub fn preview_item(&self) -> Option<AnnotationKind> {
        if let DragMode::DrawingAnnotation {
            tool,
            start_local,
            current_local,
            points,
        } = &self.drag
        {
            self.build_annotation_from_drag(*tool, *start_local, *current_local, points.clone())
        } else {
            None
        }
    }
}

// ============================================================================
// Pure Geometry & Secondary Editing Helpers
// ============================================================================

fn normalize_shift_vk(vk: u16) -> u16 {
    if vk == VK_LSHIFT.0 || vk == VK_RSHIFT.0 {
        VK_SHIFT.0
    } else {
        vk
    }
}

fn is_http_url(s: &str) -> bool {
    let t = s.trim();
    t.starts_with("http://") || t.starts_with("https://")
}

fn parse_dimension_input(raw: &str) -> Option<(u32, u32)> {
    let cleaned = raw
        .replace(['×', 'X', 'x', '*', ','], " ");
    let mut parts = cleaned
        .split_whitespace()
        .filter_map(|p| p.parse::<u32>().ok());
    let w = parts.next()?;
    let h = parts.next()?;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

fn snap_point_angle(start: PointF, end: PointF, step_deg: f32) -> PointF {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 1e-4 || step_deg <= 0.0 {
        return end;
    }
    let angle = dy.atan2(dx).to_degrees();
    let snapped = (angle / step_deg).round() * step_deg;
    let rad = snapped.to_radians();
    PointF::new(start.x + dist * rad.cos(), start.y + dist * rad.sin())
}

fn apply_shift_draw_constraint(
    tool: AnnotationToolKind,
    start: PointF,
    end: PointF,
    shift: bool,
    pencil_snap: PencilSnapAngle,
    hl_angle: HighlighterAngleMode,
) -> PointF {
    match tool {
        AnnotationToolKind::Geometry if shift => {
            let dx = end.x - start.x;
            let dy = end.y - start.y;
            let side = dx.abs().max(dy.abs());
            PointF::new(
                start.x + if dx >= 0.0 { side } else { -side },
                start.y + if dy >= 0.0 { side } else { -side },
            )
        }
        AnnotationToolKind::Arrow if shift => snap_point_angle(start, end, 45.0),
        AnnotationToolKind::Highlighter
            if shift || hl_angle == HighlighterAngleMode::EightWayOctagonal =>
        {
            snap_point_angle(start, end, 45.0)
        }
        AnnotationToolKind::Pencil if shift => {
            let step = match pencil_snap {
                PencilSnapAngle::Free => 0.0,
                PencilSnapAngle::Deg45 => 45.0,
                PencilSnapAngle::Deg30 => 30.0,
                PencilSnapAngle::Deg15 => 15.0,
                PencilSnapAngle::Deg10 => 10.0,
                PencilSnapAngle::Deg5 => 5.0,
            };
            if step > 0.0 {
                snap_point_angle(start, end, step)
            } else {
                end
            }
        }
        AnnotationToolKind::Mosaic | AnnotationToolKind::Eraser if shift => {
            snap_point_angle(start, end, 45.0)
        }
        _ => end,
    }
}

fn arrow_bend_handle_pos(a: &ArrowAnnotation) -> PointF {
    match a.bend_control {
        None => a.start.midpoint(a.end),
        Some(c) => PointF::new(
            0.25 * a.start.x + 0.5 * c.x + 0.25 * a.end.x,
            0.25 * a.start.y + 0.5 * c.y + 0.25 * a.end.y,
        ),
    }
}

struct SerialCornerButtons {
    delete: PointF,
    toggle_arrow: PointF,
    edit_note: PointF,
    cycle_style: PointF,
}

fn serial_corner_buttons(sn: &SerialNumberAnnotation) -> SerialCornerButtons {
    let off = sn.radius + 11.0;
    SerialCornerButtons {
        edit_note: PointF::new(sn.position.x - off, sn.position.y - off),
        delete: PointF::new(sn.position.x + off, sn.position.y - off),
        cycle_style: PointF::new(sn.position.x - off, sn.position.y + off),
        toggle_arrow: PointF::new(sn.position.x + off, sn.position.y + off),
    }
}

fn magnifier_source_box_radius(mc: &MagnifierCalloutAnnotation) -> f32 {
    let min_side = mc.display_bounds.width.min(mc.display_bounds.height);
    (min_side / (2.0 * mc.zoom.max(1.0))).clamp(10.0, 56.0)
}

fn rotate_handle_pos(bounds: RectF, rotation_deg: f32) -> PointF {
    let c = bounds.center();
    let local_dx = 0.0f32;
    let local_dy = -(bounds.height * 0.5 + 22.0);
    let rad = rotation_deg.to_radians();
    let cos_r = rad.cos();
    let sin_r = rad.sin();
    PointF::new(
        c.x + local_dx * cos_r - local_dy * sin_r,
        c.y + local_dx * sin_r + local_dy * cos_r,
    )
}

fn hit_test_rectf_handles(rect: RectF, pt: PointF, radius: f32) -> Option<ResizeHandle> {
    let near = |cx: f32, cy: f32| (pt.x - cx).abs() <= radius && (pt.y - cy).abs() <= radius;
    let l = rect.x;
    let t = rect.y;
    let r = rect.right();
    let b = rect.bottom();
    let mx = (l + r) * 0.5;
    let my = (t + b) * 0.5;
    if near(l, t) {
        return Some(ResizeHandle::TopLeft);
    }
    if near(r, t) {
        return Some(ResizeHandle::TopRight);
    }
    if near(r, b) {
        return Some(ResizeHandle::BottomRight);
    }
    if near(l, b) {
        return Some(ResizeHandle::BottomLeft);
    }
    if near(mx, t) {
        return Some(ResizeHandle::Top);
    }
    if near(r, my) {
        return Some(ResizeHandle::Right);
    }
    if near(mx, b) {
        return Some(ResizeHandle::Bottom);
    }
    if near(l, my) {
        return Some(ResizeHandle::Left);
    }
    None
}

fn resize_rectf_with_handle(
    rect: RectF,
    handle: ResizeHandle,
    dx: f32,
    dy: f32,
    keep_aspect: bool,
) -> RectF {
    let mut l = rect.x;
    let mut t = rect.y;
    let mut r = rect.right();
    let mut b = rect.bottom();
    match handle {
        ResizeHandle::TopLeft => {
            l += dx;
            t += dy;
        }
        ResizeHandle::Top => t += dy,
        ResizeHandle::TopRight => {
            r += dx;
            t += dy;
        }
        ResizeHandle::Right => r += dx,
        ResizeHandle::BottomRight => {
            r += dx;
            b += dy;
        }
        ResizeHandle::Bottom => b += dy,
        ResizeHandle::BottomLeft => {
            l += dx;
            b += dy;
        }
        ResizeHandle::Left => l += dx,
        _ => {}
    }
    let min_s = 8.0f32;
    if r - l < min_s {
        if matches!(
            handle,
            ResizeHandle::Left | ResizeHandle::TopLeft | ResizeHandle::BottomLeft
        ) {
            l = r - min_s;
        } else {
            r = l + min_s;
        }
    }
    if b - t < min_s {
        if matches!(
            handle,
            ResizeHandle::Top | ResizeHandle::TopLeft | ResizeHandle::TopRight
        ) {
            t = b - min_s;
        } else {
            b = t + min_s;
        }
    }
    let mut out = RectF::new(l, t, r - l, b - t);
    if keep_aspect && rect.height > 1e-3 {
        let ratio = (rect.width / rect.height).max(0.05);
        let nh = (out.width / ratio).max(min_s);
        out.height = nh;
    }
    out
}

// ============================================================================
// Interactive Per-Monitor Native Win32 + Direct2D 1.1 + DirectComposition Overlay
// ============================================================================

/// Interactive per-monitor borderless DirectComposition/Direct2D 1.1 screenshot overlay controller.
pub struct CaptureOverlay {
    config: AppConfig,
}

/// RAII guard for a Win32 overlay `HWND`. Declared LAST in [`MonitorOverlayWindow`] so all
/// Direct2D 1.1 / DirectComposition / DXGI COM resources drop strictly BEFORE `DestroyWindow`,
/// and any error during multi-monitor setup cleans up partially created HWNDs immediately.
struct HwndGuard(HWND);

impl HwndGuard {
    fn hwnd(&self) -> HWND {
        self.0
    }
}

impl Drop for HwndGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.0);
            }
            self.0 = HWND::default();
        }
    }
}

struct MonitorOverlayWindow {
    monitor: MonitorInfo,
    frozen_bitmap: ID2D1Bitmap1,
    /// Per-monitor GPU-cached composited annotation preview bitmap (zero upload on 33ms ticks!).
    cached_preview_bmp: Option<(u64, PhysicalRect, ID2D1Bitmap1)>,
    swapchain: MonitorSwapChain,
    frame_index: usize,
    // Declared LAST so COM/D2D1/DComp objects release strictly BEFORE DestroyWindow!
    hwnd_guard: HwndGuard,
}

struct ActiveModalSession<'a> {
    state: OverlayState,
    monitor_frames: Vec<(MonitorInfo, BgraFrame)>,
    host: &'a mut dyn OverlayHost,
    windows: Vec<MonitorOverlayWindow>,
    d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    cached_scene_version: u64,
    cached_sel_rect: PhysicalRect,
    cached_preview_rgba: Option<RgbaFrame>,
    last_f5_hold_refresh: Instant,
}

static REGISTER_CLASS_ONCE: Once = Once::new();
const OVERLAY_CLASS_NAME: &str = "SwiftPinCaptureOverlayWindow\0";

impl CaptureOverlay {
    /// Construct a new overlay controller (zero Win32/GPU resources created until [`Self::run_modal`]).
    pub fn new(config: &AppConfig) -> Self {
        Self {
            config: config.clone(),
        }
    }

    /// Backward-compatible modal overlay entry point using [`NoopOverlayHost`].
    pub fn run_modal(
        &mut self,
        gpu: &mut GpuContext,
        desktop: &VirtualDesktop,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
        initial_region: Option<CaptureRegion>,
        initial_scene: Option<AnnotationScene>,
    ) -> Result<Option<OverlayOutcome>, RenderError> {
        let mut noop = NoopOverlayHost;
        self.run_modal_with_host(
            gpu,
            desktop,
            monitor_frames,
            initial_region,
            initial_scene,
            &mut noop,
        )
    }

    /// Run the interactive per-monitor capture overlay modally across all monitors in `desktop`,
    /// wired to `host` for live UIA detection, `F5`/cursor monitor refresh, Auto-Mosaic privacy
    /// detection, live QR detection, and Screenshot/Region history recall.
    pub fn run_modal_with_host(
        &mut self,
        gpu: &mut GpuContext,
        desktop: &VirtualDesktop,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
        initial_region: Option<CaptureRegion>,
        initial_scene: Option<AnnotationScene>,
        host: &mut dyn OverlayHost,
    ) -> Result<Option<OverlayOutcome>, RenderError> {
        if desktop.monitors.is_empty() || monitor_frames.is_empty() {
            return Err(RenderError::InvalidInput(
                "CaptureOverlay::run_modal requires at least one monitor frame".into(),
            ));
        }

        gpu.ensure_initialized()?;
        let d2d_factory = gpu
            .d2d1_factory()
            .ok_or_else(|| RenderError::D2D1("Missing ID2D1Factory1".into()))?
            .clone();
        let dwrite_factory = gpu
            .dwrite_factory()
            .ok_or_else(|| RenderError::DWrite("Missing IDWriteFactory".into()))?
            .clone();

        register_overlay_window_class()?;

        let mut state = OverlayState::new(
            self.config.clone(),
            desktop.clone(),
            initial_region,
            initial_scene,
        );
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                state.cursor_pos = PhysicalPoint::new(pt.x, pt.y);
            }
        }
        // Prime initial UIA element highlight under cursor & auto-QR if initial region supplied
        let _ = state.update_hover_detection_with_host(state.cursor_pos, host, false);
        if !state.selection_rect().is_empty() {
            state.maybe_auto_scan_qr_with_host(host, monitor_frames);
        }

        let owned_frames: Vec<(MonitorInfo, BgraFrame)> = monitor_frames.to_vec();
        let mut session = Box::new(ActiveModalSession {
            state,
            monitor_frames: owned_frames,
            host,
            windows: Vec::with_capacity(monitor_frames.len()),
            d2d_factory,
            dwrite_factory,
            cached_scene_version: u64::MAX,
            cached_sel_rect: PhysicalRect::default(),
            cached_preview_rgba: None,
            last_f5_hold_refresh: Instant::now(),
        });

        let session_ptr: *mut ActiveModalSession<'_> = &mut *session;

        let class_wide: Vec<u16> = OVERLAY_CLASS_NAME.encode_utf16().collect();
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| RenderError::Window(format!("GetModuleHandleW failed: {e}")))?;

        let mut primary_hwnd = HWND::default();
        let mut cursor_hwnd = HWND::default();
        let init_cursor = session.state.cursor_pos;

        for (idx, (mon, frame)) in session.monitor_frames.iter().enumerate() {
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                    PCWSTR(class_wide.as_ptr()),
                    PCWSTR::null(),
                    WS_POPUP | WS_VISIBLE,
                    mon.bounds.x,
                    mon.bounds.y,
                    mon.bounds.width as i32,
                    mon.bounds.height as i32,
                    None,
                    Some(HMENU::default()),
                    Some(hinstance.into()),
                    None,
                )
            }
            .map_err(|e| RenderError::Window(format!("CreateWindowExW failed: {e}")))?;

            let hwnd_guard = HwndGuard(hwnd);

            if idx == 0 || mon.is_primary {
                primary_hwnd = hwnd;
            }
            if mon.bounds.contains(init_cursor) {
                cursor_hwnd = hwnd;
            }

            let swapchain = gpu.create_monitor_swapchain(
                hwnd,
                mon.bounds.width,
                mon.bounds.height,
                mon.dpi_x as f32,
                mon.dpi_y as f32,
            )?;

            let frozen_bitmap = upload_bgra_bitmap(&swapchain.d2d_context, frame)?;

            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, session_ptr as isize);
                let _ = ShowWindow(hwnd, SW_SHOWNA);
            }

            session.windows.push(MonitorOverlayWindow {
                monitor: mon.clone(),
                frozen_bitmap,
                cached_preview_bmp: None,
                swapchain,
                frame_index: idx,
                hwnd_guard,
            });
        }

        // Foreground focus fix (Hotkey Audit §5.3): activate the monitor under cursor!
        let focus_hwnd = if !cursor_hwnd.is_invalid() {
            cursor_hwnd
        } else {
            primary_hwnd
        };
        unsafe {
            if !focus_hwnd.is_invalid() {
                let _ = BringWindowToTop(focus_hwnd);
                let _ = SetForegroundWindow(focus_hwnd);
                let _ = SetFocus(Some(focus_hwnd));
                let _ = SetTimer(Some(focus_hwnd), ANIM_TIMER_ID, 33, None);
            }
        }

        // Initial render across all monitors
        render_all_monitors(&mut session);

        // Modal Win32 message loop — never injects WM_QUIT into host thread's queue!
        unsafe {
            let mut msg = MSG::default();
            while !session.state.is_done() {
                let ret = GetMessageW(&mut msg, None, 0, 0).0;
                if ret == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                    session.state.cancelled = true;
                    break;
                }
                if ret < 0 {
                    session.state.cancelled = true;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !focus_hwnd.is_invalid() {
                let _ = KillTimer(Some(focus_hwnd), ANIM_TIMER_ID);
            }
            let _ = ReleaseCapture();
            session.windows.clear();
        }

        let outcome = if session.state.cancelled {
            None
        } else {
            session.state.outcome.take()
        };
        Ok(outcome)
    }
}

fn upload_bgra_bitmap(
    d2d: &ID2D1DeviceContext,
    frame: &BgraFrame,
) -> Result<ID2D1Bitmap1, RenderError> {
    let bmp_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    unsafe {
        d2d.CreateBitmap(
            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: frame.width,
                height: frame.height,
            },
            Some(frame.data.as_ptr().cast()),
            frame.stride,
            &bmp_props,
        )
    }
    .map_err(|e| RenderError::D2D1(format!("CreateBitmap(frozen frame) failed: {e}")))
}

fn reupload_monitor_bitmaps(session: &mut ActiveModalSession<'_>) {
    for win in &mut session.windows {
        let frame_opt = session
            .monitor_frames
            .iter()
            .find(|(m, _)| m.id == win.monitor.id)
            .or_else(|| session.monitor_frames.get(win.frame_index))
            .map(|(_, f)| f);
        if let Some(frame) = frame_opt {
            if let Ok(new_bmp) = upload_bgra_bitmap(&win.swapchain.d2d_context, frame) {
                win.frozen_bitmap = new_bmp;
            }
        }
        win.cached_preview_bmp = None;
    }
    session.cached_scene_version = u64::MAX;
    session.cached_preview_rgba = None;
}

fn register_overlay_window_class() -> Result<(), RenderError> {
    let mut reg_err: Option<RenderError> = None;
    REGISTER_CLASS_ONCE.call_once(|| {
        let class_wide: Vec<u16> = OVERLAY_CLASS_NAME.encode_utf16().collect();
        unsafe {
            let hinst = match GetModuleHandleW(None) {
                Ok(h) => h,
                Err(e) => {
                    reg_err = Some(RenderError::Window(format!("GetModuleHandleW failed: {e}")));
                    return;
                }
            };
            let cursor = LoadCursorW(None, IDC_CROSS).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinst.into(),
                hCursor: cursor,
                lpszClassName: PCWSTR(class_wide.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                reg_err = Some(RenderError::Window("RegisterClassExW failed".into()));
            }
        }
    });
    if let Some(e) = reg_err {
        return Err(e);
    }
    Ok(())
}

fn query_current_mods() -> KeyMods {
    unsafe {
        KeyMods {
            ctrl: (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0,
            shift: (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0,
            alt: (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0,
        }
    }
}

fn virtual_point_from_lparam(
    hwnd: HWND,
    lparam: LPARAM,
    session: &ActiveModalSession<'_>,
) -> PhysicalPoint {
    let lx = (lparam.0 & 0xFFFF) as i16 as i32;
    let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    if let Some(win) = session.windows.iter().find(|w| w.hwnd_guard.hwnd() == hwnd) {
        PhysicalPoint::new(win.monitor.bounds.x + lx, win.monitor.bounds.y + ly)
    } else {
        PhysicalPoint::new(lx, ly)
    }
}

fn update_overlay_cursor(state: &OverlayState) {
    let cursor_id = if state.toolbar_layout.contains_point(state.cursor_pos)
        || (state.qr_banner_visible && state.qr_banner_rect.contains(state.cursor_pos))
    {
        IDC_HAND
    } else if state.tool_style.active_tool.is_some() {
        IDC_CROSS
    } else {
        let sel = state.selection_rect();
        if !sel.is_empty() && state.region.mode == CaptureShapeMode::Rectangle {
            match hit_test_rect_handles(sel, state.cursor_pos, 7, state.config.appearance.anchor_mode)
            {
                Some(ResizeHandle::TopLeft | ResizeHandle::BottomRight) => IDC_SIZENWSE,
                Some(ResizeHandle::TopRight | ResizeHandle::BottomLeft) => IDC_SIZENESW,
                Some(ResizeHandle::Left | ResizeHandle::Right) => IDC_SIZEWE,
                Some(ResizeHandle::Top | ResizeHandle::Bottom) => IDC_SIZENS,
                Some(ResizeHandle::Move) => IDC_SIZEALL,
                _ => IDC_CROSS,
            }
        } else {
            IDC_CROSS
        }
    };
    unsafe {
        if let Ok(cur) = LoadCursorW(None, cursor_id) {
            SetCursor(Some(cur));
        }
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ActiveModalSession<'_>;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let session = unsafe { &mut *ptr };

    let mut need_redraw = false;
    let prev_refresh_cnt = session.state.refresh_requested;

    match msg {
        WM_PAINT => {
            render_all_monitors(session);
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_TIMER => {
            if wparam.0 == ANIM_TIMER_ID {
                if session.state.config.appearance.selection_switch_animation
                    || session.state.is_inline_text_editing()
                {
                    session.state.anim_phase = (session.state.anim_phase + 0.6) % 16.0;
                    need_redraw = true;
                }
                // Hold-F5 continuous live refresh (~100ms interval) (`P0-02`)
                if session.state.f5_held
                    && session.last_f5_hold_refresh.elapsed() >= Duration::from_millis(100)
                {
                    session.last_f5_hold_refresh = Instant::now();
                    if session
                        .state
                        .refresh_monitors_with_host(session.host, &mut session.monitor_frames)
                    {
                        reupload_monitor_bitmaps(session);
                        need_redraw = true;
                    }
                }
            }
        }
        WM_MOUSEMOVE => {
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            need_redraw = session
                .state
                .handle_mouse_move_with_host(pt, query_current_mods(), session.host, true);
            update_overlay_cursor(&session.state);
        }
        WM_LBUTTONDOWN => {
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            unsafe {
                let _ = SetCapture(hwnd);
            }
            need_redraw = session.state.handle_mouse_down_with_host(
                pt,
                query_current_mods(),
                session.host,
                &mut session.monitor_frames,
                true,
                true,
            );
        }
        WM_LBUTTONUP => {
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            unsafe {
                let _ = ReleaseCapture();
            }
            need_redraw = session.state.handle_mouse_up_with_host(
                pt,
                query_current_mods(),
                session.host,
                &session.monitor_frames,
            );
        }
        WM_LBUTTONDBLCLK => {
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            need_redraw = session.state.handle_mouse_dblclick_with_host(
                pt,
                session.host,
                &session.monitor_frames,
            );
        }
        WM_MBUTTONDOWN => {
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            need_redraw = session.state.handle_middle_click(pt);
        }
        WM_RBUTTONDOWN => {
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            need_redraw = session.state.handle_right_click_with_host(pt, session.host);
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let steps = (wheel_delta as i32) / 120;
            need_redraw = session.state.handle_mouse_wheel_with_host(
                steps,
                query_current_mods(),
                session.host,
            );
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = VIRTUAL_KEY(wparam.0 as u16).0;
            let is_extended = ((lparam.0 >> 24) & 1) != 0;
            let is_numpad = matches!(vk, 0x60..=0x6F) || (vk == VK_RETURN.0 && is_extended);
            let old_pos = session.state.cursor_pos;
            need_redraw = session.state.handle_key_down_with_host(
                vk,
                query_current_mods(),
                is_numpad,
                &mut session.monitor_frames,
                true,
                session.host,
            );
            if session.state.cursor_pos != old_pos {
                unsafe {
                    let _ = SetCursorPos(session.state.cursor_pos.x, session.state.cursor_pos.y);
                }
            }
        }
        WM_CHAR => {
            need_redraw = session.state.handle_utf16_code_unit(wparam.0 as u16);
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = VIRTUAL_KEY(wparam.0 as u16).0;
            need_redraw = session.state.handle_key_up(vk);
        }
        WM_CLOSE => {
            session.state.cancelled = true;
            return LRESULT(0);
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }

    if session.state.refresh_requested != prev_refresh_cnt {
        reupload_monitor_bitmaps(session);
        need_redraw = true;
    }

    if session.state.is_done() {
        return LRESULT(0);
    }

    if need_redraw {
        render_all_monitors(session);
    }
    LRESULT(0)
}

// ============================================================================
// Direct2D 1.1 Per-Monitor Rendering & GPU Preview Cache (`P2-02`)
// ============================================================================

fn render_all_monitors(session: &mut ActiveModalSession<'_>) {
    let sel = session.state.selection_rect();
    let preview_item = session.state.preview_item();
    let has_live_preview = preview_item.is_some();
    let has_history_base = session.state.history_base_override.is_some();
    let has_annotations = !session.state.scene.items.is_empty()
        || has_live_preview
        || has_history_base
        || session.state.corner_radius > 0
        || session.state.frame_effect.is_some();

    let fx_sig: u64 = match session.state.frame_effect {
        None => 0,
        Some(CaptureFrameEffect::Shadow { strength, .. }) => 0x100 | strength as u64,
        Some(CaptureFrameEffect::Border { width, .. }) => 0x200 | width as u64,
    };
    let scene_sig = session
        .state
        .scene_rev
        .wrapping_mul(31)
        ^ ((session.state.corner_radius as u64) << 48)
        ^ (fx_sig << 32)
        ^ (u64::from(has_history_base) << 60)
        ^ u64::from(has_live_preview);

    if has_annotations && !sel.is_empty() {
        if session.cached_scene_version != scene_sig
            || session.cached_sel_rect != sel
            || has_live_preview
        {
            let base_opt = if let Some(ref hist) = session.state.history_base_override {
                Some(hist.clone())
            } else {
                crop_selection_from_monitors(&session.monitor_frames, sel).map(|b| b.to_rgba())
            };
            if let Some(base_rgba) = base_opt {
                let mut temp_scene = session.state.scene.clone();
                if let Some(prev) = preview_item {
                    temp_scene.items.push(core_types::AnnotationItem {
                        id: u64::MAX,
                        visible: true,
                        kind: prev,
                    });
                }
                if let Ok(comp) = composite_annotations(
                    &base_rgba,
                    &temp_scene,
                    None,
                    session.state.corner_radius,
                    None,
                ) {
                    session.cached_preview_rgba = Some(comp);
                    session.cached_scene_version = scene_sig;
                    session.cached_sel_rect = sel;
                }
            }
        }
    } else {
        session.cached_preview_rgba = None;
        session.cached_scene_version = scene_sig;
    }

    for win in &mut session.windows {
        // Upload GPU preview bitmap when live-dragging an annotation OR when scene_sig/selection changes (`P2-02`)
        if let Some(ref comp) = session.cached_preview_rgba {
            let need_upload = has_live_preview
                || win
                    .cached_preview_bmp
                    .as_ref()
                    .is_none_or(|(sig, r, _)| *sig != scene_sig || *r != sel);
            if need_upload && !sel.is_empty() && sel.intersects(win.monitor.bounds) {
                win.cached_preview_bmp =
                    upload_premul_rgba_bitmap(&win.swapchain.d2d_context, comp)
                        .map(|bmp| (scene_sig, sel, bmp));
            }
        } else {
            win.cached_preview_bmp = None;
        }

        let preview_bmp_ref = win.cached_preview_bmp.as_ref().map(|(_, _, b)| b);
        render_single_monitor(
            &win.swapchain.d2d_context,
            &session.d2d_factory,
            &session.dwrite_factory,
            &win.monitor,
            &win.frozen_bitmap,
            preview_bmp_ref,
            &session.state,
            &session.monitor_frames,
        );
        unsafe {
            let _ = win.swapchain.swapchain.Present(1, DXGI_PRESENT(0));
        }
    }
}

fn upload_premul_rgba_bitmap(d2d: &ID2D1DeviceContext, comp: &RgbaFrame) -> Option<ID2D1Bitmap1> {
    let mut bgra_premul = vec![0u8; (comp.width as usize) * (comp.height as usize) * 4];
    for y in 0..comp.height as usize {
        let src_row = &comp.data
            [y * comp.stride as usize..y * comp.stride as usize + (comp.width as usize) * 4];
        let dst_row =
            &mut bgra_premul[y * (comp.width as usize) * 4..(y + 1) * (comp.width as usize) * 4];
        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            let a = s[3] as u16;
            d[0] = ((s[2] as u16 * a + 127) / 255) as u8;
            d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
            d[2] = ((s[0] as u16 * a + 127) / 255) as u8;
            d[3] = s[3];
        }
    }
    let bmp_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    unsafe {
        d2d.CreateBitmap(
            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: comp.width,
                height: comp.height,
            },
            Some(bgra_premul.as_ptr().cast()),
            comp.width * 4,
            &bmp_props,
        )
        .ok()
    }
}

pub(crate) fn crop_selection_from_monitors(
    monitor_frames: &[(MonitorInfo, BgraFrame)],
    sel: PhysicalRect,
) -> Option<BgraFrame> {
    if sel.is_empty() {
        return None;
    }
    let stride = sel.width * 4;
    let mut out = vec![0u8; (stride as usize) * (sel.height as usize)];
    for (mon, frame) in monitor_frames {
        let Some(inter) = mon.bounds.intersection(sel) else {
            continue;
        };
        for row in 0..inter.height {
            let sy = (inter.y - mon.bounds.y) as u32 + row;
            let sx = (inter.x - mon.bounds.x) as u32;
            let dy = (inter.y - sel.y) as u32 + row;
            let dx = (inter.x - sel.x) as u32;
            if sy >= frame.height || sx + inter.width > frame.width {
                continue;
            }
            let src_off = (sy as usize) * (frame.stride as usize) + (sx as usize) * 4;
            let dst_off = (dy as usize) * (stride as usize) + (dx as usize) * 4;
            let len = (inter.width as usize) * 4;
            out[dst_off..dst_off + len].copy_from_slice(&frame.data[src_off..src_off + len]);
        }
    }
    let mut frame = BgraFrame::from_vec(sel.width, sel.height, stride, out)?;
    frame.origin = sel.origin();
    Some(frame)
}

#[allow(clippy::too_many_arguments)]
fn render_single_monitor(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    monitor: &MonitorInfo,
    frozen_bitmap: &ID2D1Bitmap1,
    preview_bitmap: Option<&ID2D1Bitmap1>,
    state: &OverlayState,
    all_frames: &[(MonitorInfo, BgraFrame)],
) {
    let mon_origin = monitor.bounds.origin();
    let mw = monitor.bounds.width as f32;
    let mh = monitor.bounds.height as f32;
    let sel = state.selection_rect();
    let accent = state
        .config
        .appearance
        .selection_border_color
        .unwrap_or(state.config.appearance.accent_color);

    unsafe {
        d2d.BeginDraw();

        // 1. Frozen monitor capture 1:1
        let full_rc = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: mw,
            bottom: mh,
        };
        d2d.DrawBitmap(
            frozen_bitmap,
            Some(&full_rc),
            1.0,
            windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        );

        // 2. Cached GPU composited annotation / history preview over selection
        if let Some(pbmp) = preview_bitmap {
            if !sel.is_empty() && sel.intersects(monitor.bounds) {
                let dst_r = crate::toolbar::to_local_rect(sel, mon_origin);
                d2d.DrawBitmap(
                    pbmp,
                    Some(&dst_r),
                    1.0,
                    windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
        }

        // 3. Dark dim mask outside active selection (or outside live UIA hover highlight!)
        let mask_col = state.config.appearance.capture_mask_color;
        if let Ok(mask_brush) = d2d.CreateSolidColorBrush(&d2d_color(mask_col, 1.0), None) {
            if sel.is_empty() {
                if let Some(hr) = state.hover_rect.filter(|r| r.intersects(monitor.bounds)) {
                    if let (Ok(full_geo), Ok(hole_geo)) = (
                        factory.CreateRectangleGeometry(&full_rc),
                        factory.CreateRectangleGeometry(&crate::toolbar::to_local_rect(
                            hr, mon_origin,
                        )),
                    ) {
                        let geoms = [
                            Some(
                                windows::core::Interface::cast::<ID2D1Geometry>(&full_geo)
                                    .unwrap(),
                            ),
                            Some(
                                windows::core::Interface::cast::<ID2D1Geometry>(&hole_geo)
                                    .unwrap(),
                            ),
                        ];
                        if let Ok(group) =
                            factory.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &geoms)
                        {
                            d2d.FillGeometry(&group, &mask_brush, None);
                        }
                    } else {
                        d2d.FillRectangle(&full_rc, &mask_brush);
                    }
                } else {
                    d2d.FillRectangle(&full_rc, &mask_brush);
                }
            } else if let Ok(full_geo) = factory.CreateRectangleGeometry(&full_rc) {
                let hole_geo: Option<ID2D1Geometry> = build_selection_geometry(
                    factory,
                    &state.region,
                    sel,
                    mon_origin,
                    state.corner_radius as f32,
                );
                if let Some(hole) = hole_geo {
                    let geoms = [
                        Some(windows::core::Interface::cast::<ID2D1Geometry>(&full_geo).unwrap()),
                        Some(hole),
                    ];
                    if let Ok(group) =
                        factory.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &geoms)
                    {
                        d2d.FillGeometry(&group, &mask_brush, None);
                    }
                } else {
                    d2d.FillRectangle(&full_rc, &mask_brush);
                }
            }
        }

        // 3b. Live UIA hover highlight outline & badge (before drag OR in MultiWindow mode)
        if let Some(hr) = state.hover_rect {
            if (sel.is_empty() || state.region.mode == CaptureShapeMode::MultiWindow)
                && hr.intersects(monitor.bounds)
            {
                let hcol = if state.region.mode == CaptureShapeMode::MultiWindow
                    && state.region_bool_op == RegionBoolOp::Subtract
                {
                    RgbaColor::rgb(239, 68, 68)
                } else if state.region.mode == CaptureShapeMode::MultiWindow {
                    RgbaColor::rgb(34, 197, 94)
                } else {
                    accent
                };
                if let Ok(hb) = d2d.CreateSolidColorBrush(&d2d_color(hcol, 1.0), None) {
                    let lr = crate::toolbar::to_local_rect(hr, mon_origin);
                    d2d.DrawRectangle(&lr, &hb, 2.5, None);
                }
                if sel.is_empty() {
                    render_hover_uia_badge(d2d, dwrite, monitor, hr, state);
                }
            }
        }

        // 3c. Live Polyline capture rubber-band preview (`P0-04`)
        if !state.active_polyline_verts.is_empty() {
            render_polyline_rubber_band(
                d2d,
                factory,
                &state.active_polyline_verts,
                state.cursor_pos.to_point_f(),
                mon_origin,
                accent,
                true,
            );
        }
        // Live Freehand lasso stroke preview
        if let DragMode::CreatingFreehand { ref points } = state.drag {
            if points.len() >= 2 {
                render_polyline_rubber_band(
                    d2d,
                    factory,
                    points,
                    state.cursor_pos.to_point_f(),
                    mon_origin,
                    accent,
                    false,
                );
            }
        }
        // Live Polyline annotation tool rubber-band preview (`P1-02`)
        if !state.active_ann_polyline_verts.is_empty() && !sel.is_empty() {
            let world_pts: Vec<PointF> = state
                .active_ann_polyline_verts
                .iter()
                .map(|p| PointF::new(p.x + sel.x as f32, p.y + sel.y as f32))
                .collect();
            render_polyline_rubber_band(
                d2d,
                factory,
                &world_pts,
                state.cursor_pos.to_point_f(),
                mon_origin,
                state.tool_style.current_color(),
                false,
            );
        }

        // 4. Selection border, Shadow/Border preview, animated highlight, 8/4 handles, and guide lines
        let border_w = (state.config.appearance.selection_border_width.max(1) as f32).min(20.0);

        if !sel.is_empty() && sel.intersects(monitor.bounds) {
            let local_sel = crate::toolbar::to_local_rect(sel, mon_origin);

            // Visual preview of FrameEffect (Border or Shadow hint around selection)
            if let Some(fx) = state.frame_effect {
                match fx {
                    CaptureFrameEffect::Border { width, color } => {
                        let bw = width as f32;
                        if let Ok(fb) = d2d.CreateSolidColorBrush(&d2d_color(color, 1.0), None) {
                            let expanded = D2D_RECT_F {
                                left: local_sel.left - bw * 0.5,
                                top: local_sel.top - bw * 0.5,
                                right: local_sel.right + bw * 0.5,
                                bottom: local_sel.bottom + bw * 0.5,
                            };
                            let rr = D2D1_ROUNDED_RECT {
                                rect: expanded,
                                radiusX: state.corner_radius as f32 + bw * 0.5,
                                radiusY: state.corner_radius as f32 + bw * 0.5,
                            };
                            d2d.DrawRoundedRectangle(&rr, &fb, bw, None);
                        }
                    }
                    CaptureFrameEffect::Shadow { strength, color } => {
                        let spread = (strength as f32 * 0.25).clamp(4.0, 22.0);
                        if let Ok(sb) = d2d.CreateSolidColorBrush(&d2d_color(color, 0.35), None) {
                            let sr = D2D_RECT_F {
                                left: local_sel.left - spread * 0.4,
                                top: local_sel.top + spread * 0.2,
                                right: local_sel.right + spread * 0.4,
                                bottom: local_sel.bottom + spread * 0.8,
                            };
                            let rr = D2D1_ROUNDED_RECT {
                                rect: sr,
                                radiusX: state.corner_radius as f32 + 4.0,
                                radiusY: state.corner_radius as f32 + 4.0,
                            };
                            d2d.DrawRoundedRectangle(&rr, &sb, spread * 0.5, None);
                        }
                    }
                }
            }

            if let Ok(border_brush) = d2d.CreateSolidColorBrush(&d2d_color(accent, 1.0), None) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: local_sel,
                    radiusX: state.corner_radius as f32,
                    radiusY: state.corner_radius as f32,
                };
                d2d.DrawRoundedRectangle(&rr, &border_brush, border_w.min(4.0), None);

                if state.config.appearance.selection_switch_animation {
                    let dashes = [6.0f32, 6.0f32];
                    let style_props = D2D1_STROKE_STYLE_PROPERTIES1 {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        dashCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        miterLimit: 1.0,
                        dashStyle: D2D1_DASH_STYLE_CUSTOM,
                        dashOffset: state.anim_phase,
                        transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
                    };
                    if let Ok(dash_style) = factory.CreateStrokeStyle(&style_props, Some(&dashes)) {
                        if let Ok(white_b) = d2d.CreateSolidColorBrush(
                            &d2d_color(RgbaColor::rgba(255, 255, 255, 210), 1.0),
                            None,
                        ) {
                            let s_style: &ID2D1StrokeStyle = &dash_style;
                            d2d.DrawRoundedRectangle(&rr, &white_b, 1.5, s_style);
                        }
                    }
                }

                // 8-way or 4-way resize handles
                if state.config.appearance.anchor_mode != AnchorDisplayMode::Disabled
                    && state.region.mode == CaptureShapeMode::Rectangle
                {
                    let mx = (local_sel.left + local_sel.right) * 0.5;
                    let my = (local_sel.top + local_sel.bottom) * 0.5;
                    let mut pts = vec![
                        (local_sel.left, local_sel.top),
                        (local_sel.right, local_sel.top),
                        (local_sel.right, local_sel.bottom),
                        (local_sel.left, local_sel.bottom),
                    ];
                    if state.config.appearance.anchor_mode == AnchorDisplayMode::EightWay {
                        pts.extend_from_slice(&[
                            (mx, local_sel.top),
                            (local_sel.right, my),
                            (mx, local_sel.bottom),
                            (local_sel.left, my),
                        ]);
                    }
                    if let Ok(white_b) =
                        d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None)
                    {
                        let r = 4.5 * monitor.scale_factor().clamp(1.0, 2.0);
                        for (hx, hy) in pts {
                            let ell = D2D1_ELLIPSE {
                                point: d2d_pt!(hx, hy),
                                radiusX: r,
                                radiusY: r,
                            };
                            d2d.FillEllipse(&ell, &white_b);
                            d2d.DrawEllipse(&ell, &border_brush, 1.8, None);
                        }
                    }
                }

                // Guide lines (rule-of-thirds, selection center lines, border extension lines)
                if state.should_show_guides() {
                    if let Ok(guide_b) = d2d.CreateSolidColorBrush(
                        &d2d_color(RgbaColor::rgba(255, 255, 255, 130), 1.0),
                        None,
                    ) {
                        if state.config.screenshot.guide_center_lines {
                            let mx = (local_sel.left + local_sel.right) * 0.5;
                            let my = (local_sel.top + local_sel.bottom) * 0.5;
                            d2d.DrawLine(
                                d2d_pt!(mx, local_sel.top),
                                d2d_pt!(mx, local_sel.bottom),
                                &guide_b,
                                1.0,
                                None,
                            );
                            d2d.DrawLine(
                                d2d_pt!(local_sel.left, my),
                                d2d_pt!(local_sel.right, my),
                                &guide_b,
                                1.0,
                                None,
                            );
                        }
                        if state.config.screenshot.guide_border_lines {
                            for x in [local_sel.left, local_sel.right] {
                                d2d.DrawLine(d2d_pt!(x, 0.0), d2d_pt!(x, mh), &guide_b, 0.75, None);
                            }
                            for y in [local_sel.top, local_sel.bottom] {
                                d2d.DrawLine(d2d_pt!(0.0, y), d2d_pt!(mw, y), &guide_b, 0.75, None);
                            }
                        }
                        if state.config.screenshot.guide_rule_of_thirds {
                            let sw = local_sel.right - local_sel.left;
                            let sh = local_sel.bottom - local_sel.top;
                            for f in [1.0 / 3.0, 2.0 / 3.0] {
                                let x = local_sel.left + sw * f;
                                let y = local_sel.top + sh * f;
                                d2d.DrawLine(
                                    d2d_pt!(x, local_sel.top),
                                    d2d_pt!(x, local_sel.bottom),
                                    &guide_b,
                                    1.0,
                                    None,
                                );
                                d2d.DrawLine(
                                    d2d_pt!(local_sel.left, y),
                                    d2d_pt!(local_sel.right, y),
                                    &guide_b,
                                    1.0,
                                    None,
                                );
                            }
                        }
                    }
                }
            }

            // 4b. Auto-Mosaic interactive blue/red/green privacy boxes (`P0-03`)
            if state.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                render_auto_mosaic_boxes_d2d(d2d, factory, dwrite, state, sel, mon_origin);
            }

            // 4c. Selected annotation secondary editing handles + inline text caret (`P1-01`)
            render_selected_annotation_chrome_d2d(d2d, factory, dwrite, state, sel, mon_origin, accent);
        }

        // Cursor crosshair guide lines when guides active
        if state.should_show_guides()
            && state.config.screenshot.guide_cursor_lines
            && monitor.bounds.contains(state.cursor_pos)
        {
            if let Ok(gb) = d2d.CreateSolidColorBrush(&d2d_color(accent, 0.55), None) {
                let cx = (state.cursor_pos.x - mon_origin.x) as f32;
                let cy = (state.cursor_pos.y - mon_origin.y) as f32;
                d2d.DrawLine(d2d_pt!(cx, 0.0), d2d_pt!(cx, mh), &gb, 1.0, None);
                d2d.DrawLine(d2d_pt!(0.0, cy), d2d_pt!(mw, cy), &gb, 1.0, None);
            }
        }

        // 5. Floating Fluent GPU Toolbar + Style Popover + Interactive Dimension Info Bar
        if !sel.is_empty() {
            render_toolbar_and_infobar_d2d(
                d2d,
                dwrite,
                &state.toolbar_layout,
                mon_origin,
                monitor.bounds,
                state.cursor_pos,
                monitor.scale_factor(),
                state.config.appearance.accent_color,
                state.config.appearance.theme_mode,
                state.editing_dims_buf.as_deref(),
                state
                    .editing_watermark
                    .then_some(state.tool_style.watermark_text.as_str()),
            );
        }

        // 5b. Live QR Result Banner Pill (`P1-05`)
        if state.qr_banner_visible && state.qr_banner_rect.intersects(monitor.bounds) {
            render_qr_banner_d2d(d2d, dwrite, state, mon_origin, monitor.scale_factor(), accent);
        }

        // 5c. Non-blocking Esc Close-Confirm Banner (`P1-05`)
        if state.pending_close_confirm && monitor.bounds.contains(state.cursor_pos) {
            render_status_pill_d2d(
                d2d,
                dwrite,
                monitor,
                "已有标注，再按一次 Esc 确认放弃截图（按 Enter 继续编辑）",
                RgbaColor::rgb(220, 60, 60),
            );
        }

        // 6. Live 1–100x GPU Magnifier Loupe (`P1-06`)
        if state.should_show_magnifier() && monitor.bounds.contains(state.cursor_pos) {
            let center_col = state.sample_pixel(all_frames, state.cursor_pos);
            let fmt_col = state.format_color_at_cursor(center_col);
            let coords = state.format_cursor_coords();
            let mag = &state.config.screenshot.magnifier;
            render_magnifier_loupe_d2d(
                d2d,
                dwrite,
                mon_origin,
                monitor.bounds,
                state.cursor_pos,
                frozen_bitmap,
                preview_bitmap,
                sel,
                state.config.appearance.anchor_mode,
                accent,
                mag,
                &fmt_col,
                center_col,
                &coords,
                monitor.scale_factor(),
            );
        }

        // 7. F1 Shortcut Hints Overlay
        if state.show_shortcut_hints && monitor.bounds.contains(state.cursor_pos) {
            render_shortcut_hints_d2d(d2d, dwrite, monitor, state.cursor_pos);
        }

        let _ = d2d.EndDraw(None, None);
    }
}

fn render_hover_uia_badge(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    monitor: &MonitorInfo,
    hr: PhysicalRect,
    state: &OverlayState,
) {
    let s = monitor.scale_factor().clamp(1.0, 2.5);
    let mode_s = match state.ui_detect_mode {
        UiDetectionMode::DetectElements => "元素检测",
        UiDetectionMode::WindowsOnly => "仅窗口",
        UiDetectionMode::Disabled => "关闭",
    };
    let depth_s = if state.hover_hierarchy.len() > 1 {
        format!(
            " 层级 {}/{}",
            state.hover_hierarchy_depth + 1,
            state.hover_hierarchy.len()
        )
    } else {
        String::new()
    };
    let text = format!("{}×{}  [{mode_s}{depth_s}]  Tab切换/滚轮选层级", hr.width, hr.height);
    let lr = crate::toolbar::to_local_rect(hr, monitor.bounds.origin());
    let bw = 310.0 * s;
    let bh = 24.0 * s;
    let bx = lr.left.clamp(4.0, (monitor.bounds.width as f32 - bw - 4.0).max(4.0));
    let by = if lr.top >= bh + 6.0 {
        lr.top - bh - 6.0
    } else {
        lr.top + 6.0
    };
    let rect = D2D_RECT_F {
        left: bx,
        top: by,
        right: bx + bw,
        bottom: by + bh,
    };
    unsafe {
        if let (Ok(bg), Ok(fg)) = (
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgba(22, 24, 30, 232), 1.0), None),
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None),
        ) {
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: 5.0,
                radiusY: 5.0,
            };
            d2d.FillRoundedRectangle(&rr, &bg);
            let font_w: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
            let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
            if let Ok(tf) = dwrite.CreateTextFormat(
                PCWSTR(font_w.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                10.5 * s,
                PCWSTR(locale.as_ptr()),
            ) {
                let _ = tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = tf.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let wide: Vec<u16> = text.encode_utf16().collect();
                d2d.DrawText(
                    &wide,
                    &tf,
                    &rect,
                    &fg,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }
}

fn render_polyline_rubber_band(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    verts: &[PointF],
    cursor: PointF,
    mon_origin: PhysicalPoint,
    color: RgbaColor,
    show_close_preview: bool,
) {
    if verts.is_empty() {
        return;
    }
    let to_loc = |p: PointF| d2d_pt!(p.x - mon_origin.x as f32, p.y - mon_origin.y as f32);
    unsafe {
        let Ok(brush) = d2d.CreateSolidColorBrush(&d2d_color(color, 1.0), None) else {
            return;
        };
        let Ok(white_b) = d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None) else {
            return;
        };
        for seg in verts.windows(2) {
            d2d.DrawLine(to_loc(seg[0]), to_loc(seg[1]), &brush, 2.2, None);
        }
        // Live rubber-band line from last vertex to cursor
        let last = *verts.last().unwrap();
        let dashes = [5.0f32, 4.0f32];
        let style_props = D2D1_STROKE_STYLE_PROPERTIES1 {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 1.0,
            dashStyle: D2D1_DASH_STYLE_CUSTOM,
            dashOffset: 0.0,
            transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
        };
        let dash_style = factory.CreateStrokeStyle(&style_props, Some(&dashes)).ok();
        let style_ref: Option<&ID2D1StrokeStyle> = dash_style.as_deref();
        d2d.DrawLine(to_loc(last), to_loc(cursor), &brush, 2.0, style_ref);
        if show_close_preview && verts.len() >= 2 {
            d2d.DrawLine(to_loc(cursor), to_loc(verts[0]), &white_b, 1.2, style_ref);
        }
        for &v in verts {
            let ell = D2D1_ELLIPSE {
                point: to_loc(v),
                radiusX: 4.0,
                radiusY: 4.0,
            };
            d2d.FillEllipse(&ell, &white_b);
            d2d.DrawEllipse(&ell, &brush, 1.6, None);
        }
    }
}

fn render_auto_mosaic_boxes_d2d(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    state: &OverlayState,
    sel: PhysicalRect,
    mon_origin: PhysicalPoint,
) {
    let local_cursor = PointF::new(
        (state.cursor_pos.x - sel.x) as f32,
        (state.cursor_pos.y - sel.y) as f32,
    );
    unsafe {
        let Ok(blue_b) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgb(59, 130, 246), 1.0), None)
        else {
            return;
        };
        let Ok(red_b) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgb(239, 68, 68), 1.0), None)
        else {
            return;
        };
        let Ok(green_b) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgb(34, 197, 94), 1.0), None)
        else {
            return;
        };
        let Ok(green_tint) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgba(34, 197, 94, 48), 1.0), None)
        else {
            return;
        };
        let Ok(white_b) = d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None) else {
            return;
        };
        let dashes = [4.0f32, 3.0f32];
        let style_props = D2D1_STROKE_STYLE_PROPERTIES1 {
            dashStyle: D2D1_DASH_STYLE_CUSTOM,
            ..Default::default()
        };
        let dash_style = factory.CreateStrokeStyle(&style_props, Some(&dashes)).ok();
        let font_w: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
        let tf = dwrite
            .CreateTextFormat(
                PCWSTR(font_w.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                10.0,
                PCWSTR(locale.as_ptr()),
            )
            .ok();

        for item in &state.scene.items {
            if !item.visible {
                continue;
            }
            if let AnnotationKind::AutoMosaic(ref am) = item.kind {
                for det in &am.detections {
                    let hovered = det.bounds.contains(local_cursor);
                    let r =
                        crate::toolbar::selection_local_to_monitor_d2d(det.bounds, sel.origin(), mon_origin);
                    let (stroke_b, use_dash) = match (det.masked, hovered) {
                        (true, true) => (&red_b, false),
                        (true, false) => (&blue_b, false),
                        (false, _) => (&green_b, true),
                    };
                    if !det.masked && hovered {
                        d2d.FillRectangle(&r, &green_tint);
                    }
                    d2d.DrawRectangle(
                        &r,
                        stroke_b,
                        if hovered { 2.4 } else { 1.6 },
                        if use_dash { dash_style.as_deref() } else { None },
                    );
                    if let Some(ref text_fmt) = tf {
                        let tag = match det.kind {
                            PrivacyKind::Phone => "手机",
                            PrivacyKind::Email => "邮箱",
                            PrivacyKind::IpAddress => "IP",
                            PrivacyKind::Url => "网址",
                            PrivacyKind::Nickname => "昵称",
                            PrivacyKind::Avatar => "头像",
                            PrivacyKind::QrCode => "二维码",
                            PrivacyKind::Manual => "手动",
                        };
                        let badge = D2D_RECT_F {
                            left: r.left,
                            top: (r.top - 15.0).max(0.0),
                            right: r.left + 44.0,
                            bottom: r.top.max(15.0),
                        };
                        d2d.FillRectangle(&badge, stroke_b);
                        let w: Vec<u16> = tag.encode_utf16().collect();
                        d2d.DrawText(
                            &w,
                            text_fmt,
                            &badge,
                            &white_b,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                }
            }
        }
    }
}

fn render_selected_annotation_chrome_d2d(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    state: &OverlayState,
    sel: PhysicalRect,
    mon_origin: PhysicalPoint,
    accent: RgbaColor,
) {
    let Some(sel_id) = state.scene.selected_id else {
        return;
    };
    let Some(item) = state.scene.items.iter().find(|it| it.id == sel_id) else {
        return;
    };
    if !item.visible || !item.is_secondary_editable() {
        return;
    }

    let to_mon = |p: PointF| {
        d2d_pt!(
            p.x + (sel.x - mon_origin.x) as f32,
            p.y + (sel.y - mon_origin.y) as f32
        )
    };

    unsafe {
        let Ok(acc_b) = d2d.CreateSolidColorBrush(&d2d_color(accent, 1.0), None) else {
            return;
        };
        let Ok(white_b) = d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None) else {
            return;
        };
        let Ok(red_b) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgb(239, 68, 68), 1.0), None)
        else {
            return;
        };
        let Ok(dark_b) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgba(24, 26, 32, 235), 1.0), None)
        else {
            return;
        };
        let dashes = [4.0f32, 3.0f32];
        let style_props = D2D1_STROKE_STYLE_PROPERTIES1 {
            dashStyle: D2D1_DASH_STYLE_CUSTOM,
            ..Default::default()
        };
        let dash_style = factory.CreateStrokeStyle(&style_props, Some(&dashes)).ok();

        match &item.kind {
            AnnotationKind::Arrow(a) => {
                // Start, End, and Bezier bend midpoint handles
                for pt in [a.start, a.end] {
                    let ell = D2D1_ELLIPSE {
                        point: to_mon(pt),
                        radiusX: 5.0,
                        radiusY: 5.0,
                    };
                    d2d.FillEllipse(&ell, &white_b);
                    d2d.DrawEllipse(&ell, &acc_b, 1.8, None);
                }
                if !state.config.annotation.arrow_hide_bend_handle {
                    let bend = arrow_bend_handle_pos(a);
                    let ell = D2D1_ELLIPSE {
                        point: to_mon(bend),
                        radiusX: 5.5,
                        radiusY: 5.5,
                    };
                    d2d.FillEllipse(&ell, &acc_b);
                    d2d.DrawEllipse(&ell, &white_b, 1.6, None);
                }
            }
            AnnotationKind::SerialNumber(sn) => {
                let btns = serial_corner_buttons(sn);
                let font_w: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
                let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
                let tf = dwrite
                    .CreateTextFormat(
                        PCWSTR(font_w.as_ptr()),
                        None,
                        DWRITE_FONT_WEIGHT_BOLD,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        10.0,
                        PCWSTR(locale.as_ptr()),
                    )
                    .ok();
                if let Some(ref t) = tf {
                    let _ = t.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    let _ = t.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                }
                for (pt, sym, bg) in [
                    (btns.delete, "✕", &red_b),
                    (btns.toggle_arrow, "↗", &dark_b),
                    (btns.edit_note, "A", &dark_b),
                    (btns.cycle_style, "◎", &dark_b),
                ] {
                    let mp = to_mon(pt);
                    let ell = D2D1_ELLIPSE {
                        point: mp,
                        radiusX: 8.5,
                        radiusY: 8.5,
                    };
                    d2d.FillEllipse(&ell, bg);
                    d2d.DrawEllipse(&ell, &white_b, 1.2, None);
                    if let Some(ref t) = tf {
                        let br = D2D_RECT_F {
                            left: mp.X - 8.5,
                            top: mp.Y - 8.5,
                            right: mp.X + 8.5,
                            bottom: mp.Y + 8.5,
                        };
                        let w: Vec<u16> = sym.encode_utf16().collect();
                        d2d.DrawText(
                            &w,
                            t,
                            &br,
                            &white_b,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                }
                if let Some(tip) = sn.arrow_tip {
                    let ell = D2D1_ELLIPSE {
                        point: to_mon(tip),
                        radiusX: 5.0,
                        radiusY: 5.0,
                    };
                    d2d.FillEllipse(&ell, &white_b);
                    d2d.DrawEllipse(&ell, &acc_b, 1.8, None);
                }
            }
            AnnotationKind::MagnifierCallout(mc) => {
                // Draw sampling box handle around source_center + lens resize handles
                let sr = magnifier_source_box_radius(mc);
                let src_r = crate::toolbar::selection_local_to_monitor_d2d(
                    RectF::new(
                        mc.source_center.x - sr,
                        mc.source_center.y - sr,
                        sr * 2.0,
                        sr * 2.0,
                    ),
                    sel.origin(),
                    mon_origin,
                );
                d2d.DrawRectangle(&src_r, &acc_b, 1.8, dash_style.as_deref());
                draw_rectf_selection_box_and_handles(
                    d2d,
                    mc.display_bounds,
                    None,
                    sel.origin(),
                    mon_origin,
                    &acc_b,
                    &white_b,
                    dash_style.as_deref(),
                );
            }
            AnnotationKind::Geometry(g) => {
                draw_rectf_selection_box_and_handles(
                    d2d,
                    g.bounds,
                    Some(rotate_handle_pos(g.bounds, g.rotation_deg)),
                    sel.origin(),
                    mon_origin,
                    &acc_b,
                    &white_b,
                    dash_style.as_deref(),
                );
            }
            AnnotationKind::Mosaic(m) => {
                if let MosaicRegion::Rect {
                    bounds,
                    rotation_deg,
                    ..
                } = m.region
                {
                    draw_rectf_selection_box_and_handles(
                        d2d,
                        bounds,
                        Some(rotate_handle_pos(bounds, rotation_deg)),
                        sel.origin(),
                        mon_origin,
                        &acc_b,
                        &white_b,
                        dash_style.as_deref(),
                    );
                }
            }
            AnnotationKind::Spotlight(sp) => {
                draw_rectf_selection_box_and_handles(
                    d2d,
                    sp.bounds,
                    None,
                    sel.origin(),
                    mon_origin,
                    &acc_b,
                    &white_b,
                    dash_style.as_deref(),
                );
            }
            AnnotationKind::Eraser(er) => {
                if let EraserRegion::Rect(r) = er.region {
                    draw_rectf_selection_box_and_handles(
                        d2d,
                        r,
                        None,
                        sel.origin(),
                        mon_origin,
                        &acc_b,
                        &white_b,
                        dash_style.as_deref(),
                    );
                }
            }
            AnnotationKind::Text(t) => {
                let b = item.bounding_box();
                draw_rectf_selection_box_and_handles(
                    d2d,
                    b,
                    Some(rotate_handle_pos(b, t.rotation_deg)),
                    sel.origin(),
                    mon_origin,
                    &acc_b,
                    &white_b,
                    dash_style.as_deref(),
                );
                // Blinking caret while live typing into this Text annotation
                if state.editing_text_id == Some(sel_id) && (state.anim_phase as i32) % 6 < 4 {
                    let lr = crate::toolbar::selection_local_to_monitor_d2d(
                        b,
                        sel.origin(),
                        mon_origin,
                    );
                    let cx = (lr.right + 2.0).max(lr.left + 2.0);
                    d2d.DrawLine(
                        d2d_pt!(cx, lr.top + 2.0),
                        d2d_pt!(cx, lr.bottom - 2.0),
                        &acc_b,
                        2.0,
                        None,
                    );
                }
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rectf_selection_box_and_handles(
    d2d: &ID2D1DeviceContext,
    rect: RectF,
    rot_handle: Option<PointF>,
    sel_origin: PhysicalPoint,
    mon_origin: PhysicalPoint,
    acc_b: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    white_b: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    dash_style: Option<&ID2D1StrokeStyle>,
) {
    let r = crate::toolbar::selection_local_to_monitor_d2d(rect, sel_origin, mon_origin);
    unsafe {
        d2d.DrawRectangle(&r, acc_b, 1.4, dash_style);
        let mx = (r.left + r.right) * 0.5;
        let my = (r.top + r.bottom) * 0.5;
        let pts = [
            (r.left, r.top),
            (mx, r.top),
            (r.right, r.top),
            (r.right, my),
            (r.right, r.bottom),
            (mx, r.bottom),
            (r.left, r.bottom),
            (r.left, my),
        ];
        for (hx, hy) in pts {
            let ell = D2D1_ELLIPSE {
                point: d2d_pt!(hx, hy),
                radiusX: 4.0,
                radiusY: 4.0,
            };
            d2d.FillEllipse(&ell, white_b);
            d2d.DrawEllipse(&ell, acc_b, 1.5, None);
        }
        if let Some(rp) = rot_handle {
            let rx = rp.x + (sel_origin.x - mon_origin.x) as f32;
            let ry = rp.y + (sel_origin.y - mon_origin.y) as f32;
            d2d.DrawLine(d2d_pt!(mx, r.top), d2d_pt!(rx, ry), acc_b, 1.2, None);
            let ell = D2D1_ELLIPSE {
                point: d2d_pt!(rx, ry),
                radiusX: 5.0,
                radiusY: 5.0,
            };
            d2d.FillEllipse(&ell, acc_b);
            d2d.DrawEllipse(&ell, white_b, 1.4, None);
        }
    }
}

fn render_qr_banner_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    state: &OverlayState,
    mon_origin: PhysicalPoint,
    dpi_scale: f32,
    accent: RgbaColor,
) {
    let s = dpi_scale.clamp(1.0, 2.5);
    let r = crate::toolbar::to_local_rect(state.qr_banner_rect, mon_origin);
    let has_qr = !state.detected_barcodes.is_empty();
    let label = if let Some(first) = state.detected_barcodes.first() {
        let trimmed = first.payload.trim();
        let preview: String = if trimmed.chars().count() > 26 {
            let head: String = trimmed.chars().take(25).collect();
            format!("{head}…")
        } else {
            trimmed.to_string()
        };
        format!("二维码: {preview}")
    } else {
        "未检测到二维码 / 条码".into()
    };

    unsafe {
        let Ok(bg) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgba(24, 27, 34, 244), 1.0), None)
        else {
            return;
        };
        let Ok(border) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgba(255, 255, 255, 45), 1.0), None)
        else {
            return;
        };
        let Ok(acc) = d2d.CreateSolidColorBrush(&d2d_color(accent, 1.0), None) else {
            return;
        };
        let Ok(green) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgb(22, 163, 74), 1.0), None)
        else {
            return;
        };
        let Ok(white) = d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None) else {
            return;
        };
        let Ok(dim_btn) =
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::rgba(255, 255, 255, 24), 1.0), None)
        else {
            return;
        };

        let rr = D2D1_ROUNDED_RECT {
            rect: r,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        d2d.FillRoundedRectangle(&rr, &bg);
        d2d.DrawRoundedRectangle(&rr, &border, 1.0, None);

        let font_w: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
        let Ok(tf) = dwrite.CreateTextFormat(
            PCWSTR(font_w.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.0 * s,
            PCWSTR(locale.as_ptr()),
        ) else {
            return;
        };
        let _ = tf.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);

        let text_right = if has_qr {
            (state.qr_copy_btn.left() - mon_origin.x) as f32 - 6.0 * s
        } else {
            (state.qr_dismiss_btn.left() - mon_origin.x) as f32 - 6.0 * s
        };
        let text_r = D2D_RECT_F {
            left: r.left + 10.0 * s,
            top: r.top,
            right: text_right.max(r.left + 40.0),
            bottom: r.bottom,
        };
        let w_lbl: Vec<u16> = label.encode_utf16().collect();
        d2d.DrawText(
            &w_lbl,
            &tf,
            &text_r,
            &white,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );

        let _ = tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        if has_qr {
            let cr = crate::toolbar::to_local_rect(state.qr_copy_btn, mon_origin);
            let crr = D2D1_ROUNDED_RECT {
                rect: cr,
                radiusX: 4.0,
                radiusY: 4.0,
            };
            d2d.FillRoundedRectangle(&crr, &acc);
            let w: Vec<u16> = "复制二维码内容".encode_utf16().collect();
            d2d.DrawText(
                &w,
                &tf,
                &cr,
                &white,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        if let Some(open_rect) = state.qr_open_btn {
            let or = crate::toolbar::to_local_rect(open_rect, mon_origin);
            let orr = D2D1_ROUNDED_RECT {
                rect: or,
                radiusX: 4.0,
                radiusY: 4.0,
            };
            d2d.FillRoundedRectangle(&orr, &green);
            let w: Vec<u16> = "打开链接".encode_utf16().collect();
            d2d.DrawText(
                &w,
                &tf,
                &or,
                &white,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        let dr = crate::toolbar::to_local_rect(state.qr_dismiss_btn, mon_origin);
        let drr = D2D1_ROUNDED_RECT {
            rect: dr,
            radiusX: 4.0,
            radiusY: 4.0,
        };
        d2d.FillRoundedRectangle(&drr, &dim_btn);
        let wx: Vec<u16> = "✕".encode_utf16().collect();
        d2d.DrawText(
            &wx,
            &tf,
            &dr,
            &white,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

fn render_status_pill_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    monitor: &MonitorInfo,
    message: &str,
    bg_color: RgbaColor,
) {
    let s = monitor.scale_factor().clamp(1.0, 2.5);
    let w = 420.0 * s;
    let h = 34.0 * s;
    let x = ((monitor.bounds.width as f32 - w) * 0.5).max(8.0);
    let y = 24.0 * s;
    let r = D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    unsafe {
        if let (Ok(bg), Ok(fg)) = (
            d2d.CreateSolidColorBrush(&d2d_color(bg_color, 0.94), None),
            d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None),
        ) {
            let rr = D2D1_ROUNDED_RECT {
                rect: r,
                radiusX: 8.0,
                radiusY: 8.0,
            };
            d2d.FillRoundedRectangle(&rr, &bg);
            let font_w: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
            let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
            if let Ok(tf) = dwrite.CreateTextFormat(
                PCWSTR(font_w.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.0 * s,
                PCWSTR(locale.as_ptr()),
            ) {
                let _ = tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = tf.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let wide: Vec<u16> = message.encode_utf16().collect();
                d2d.DrawText(
                    &wide,
                    &tf,
                    &r,
                    &fg,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }
}

fn shape_to_d2d_geometry(
    factory: &ID2D1Factory1,
    shape: &RegionShape,
    mon_origin: PhysicalPoint,
) -> Option<ID2D1Geometry> {
    unsafe {
        match shape {
            RegionShape::Rect(r) | RegionShape::Window { bounds: r, .. } => {
                let lr = crate::toolbar::to_local_rect(*r, mon_origin);
                let g = factory.CreateRectangleGeometry(&lr).ok()?;
                windows::core::Interface::cast(&g).ok()
            }
            RegionShape::Polygon {
                points,
                corner_radius,
            } if points.len() >= 3 => {
                let rounded = round_polygon_vertices(points, *corner_radius);
                let path = factory.CreatePathGeometry().ok()?;
                let sink = path.Open().ok()?;
                let p0 = d2d_pt!(
                    rounded[0].x - mon_origin.x as f32,
                    rounded[0].y - mon_origin.y as f32
                );
                sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_FILLED);
                let rest: Vec<_> = rounded[1..]
                    .iter()
                    .map(|p| d2d_pt!(p.x - mon_origin.x as f32, p.y - mon_origin.y as f32))
                    .collect();
                sink.AddLines(&rest);
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                let _ = sink.Close();
                windows::core::Interface::cast(&path).ok()
            }
            _ => None,
        }
    }
}

fn build_selection_geometry(
    factory: &ID2D1Factory1,
    region: &CaptureRegion,
    sel: PhysicalRect,
    mon_origin: PhysicalPoint,
    corner_radius: f32,
) -> Option<ID2D1Geometry> {
    unsafe {
        if region.mode == CaptureShapeMode::Rectangle && region.ops.len() <= 1 {
            let rr = D2D1_ROUNDED_RECT {
                rect: crate::toolbar::to_local_rect(sel, mon_origin),
                radiusX: corner_radius,
                radiusY: corner_radius,
            };
            let g = factory.CreateRoundedRectangleGeometry(&rr).ok()?;
            return windows::core::Interface::cast(&g).ok();
        }
        // Boolean UNION (`Add`) and EXCLUDE (`Subtract`) across all region ops (`P0-04`)
        let mut acc: Option<ID2D1Geometry> = None;
        for (op, shape) in &region.ops {
            let Some(shape_geo) = shape_to_d2d_geometry(factory, shape, mon_origin) else {
                continue;
            };
            match (acc.take(), *op) {
                (None, RegionBoolOp::Add) => {
                    acc = Some(shape_geo);
                }
                (None, RegionBoolOp::Subtract) => {
                    acc = None;
                }
                (Some(prev), op_kind) => {
                    let mode = match op_kind {
                        RegionBoolOp::Add => D2D1_COMBINE_MODE_UNION,
                        RegionBoolOp::Subtract => D2D1_COMBINE_MODE_EXCLUDE,
                    };
                    if let Ok(out_path) = factory.CreatePathGeometry() {
                        if let Ok(sink) = out_path.Open() {
                            if prev
                                .CombineWithGeometry(&shape_geo, mode, None, 0.25, &sink)
                                .is_ok()
                            {
                                let _ = sink.Close();
                                acc = windows::core::Interface::cast(&out_path).ok();
                            } else {
                                let _ = sink.Close();
                                acc = Some(prev);
                            }
                        } else {
                            acc = Some(prev);
                        }
                    } else {
                        acc = Some(prev);
                    }
                }
            }
        }
        acc
    }
}

fn render_shortcut_hints_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    monitor: &MonitorInfo,
    cursor_pos: PhysicalPoint,
) {
    let s = monitor.scale_factor().clamp(1.0, 2.5);
    let w = 380.0 * s;
    let h = 285.0 * s;
    let cursor_on_left = (cursor_pos.x - monitor.bounds.x) < (monitor.bounds.width as i32 / 2);
    let x = if cursor_on_left {
        monitor.bounds.width as f32 - w - 20.0 * s
    } else {
        20.0 * s
    };
    let y = 20.0 * s;
    let r = D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };

    let hints = "SwiftPin 瞬贴 快捷键速查（按 F1 隐藏）\n\
                 Tab：切换仅窗口/元素检测  |  滚轮：切换元素层级\n\
                 方向键 / Shift / Ctrl：移动 / 收缩 / 扩展 1px\n\
                 WASD：微移光标 1px  |  Ctrl+A 连按：全屏 / 多屏\n\
                 Ctrl+Tab：切换 4 种截图模式  |  Space：显隐工具栏\n\
                 , / .：历史截图  |  R / Shift+R：历史选区\n\
                 Shift+1..0 / - / = / [：13 种标注工具  |  =/-：模拟滚轮\n\
                 Alt：放大镜与辅助线  |  C：取色  |  单按 Shift：色值格式\n\
                 P：切换坐标  |  F5(点按/长按)：刷新画面  |  `：显隐光标\n\
                 Ctrl+T：贴图  |  Enter：复制  |  Ctrl+S：保存  |  Alt+D：拼图\n\
                 L：长截图  |  G：录屏  |  Q：二维码  |  Alt+W：窗口贴图\n\
                 Shift+C：OCR  |  Ctrl+Q：翻译  |  Shift+E/Q/F：文档/表格/公式";

    unsafe {
        let Ok(bg) = d2d.CreateSolidColorBrush(
            &d2d_color(RgbaColor::rgba(20, 22, 28, 234), 1.0),
            None,
        ) else {
            return;
        };
        let Ok(fg) = d2d.CreateSolidColorBrush(&d2d_color(RgbaColor::WHITE, 1.0), None) else {
            return;
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: r,
            radiusX: 8.0,
            radiusY: 8.0,
        };
        d2d.FillRoundedRectangle(&rr, &bg);
        let font_w: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
        if let Ok(tf) = dwrite.CreateTextFormat(
            PCWSTR(font_w.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.0 * s,
            PCWSTR(locale.as_ptr()),
        ) {
            let _ = tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let inner = D2D_RECT_F {
                left: r.left + 12.0 * s,
                top: r.top + 10.0 * s,
                right: r.right - 12.0 * s,
                bottom: r.bottom - 10.0 * s,
            };
            let wide: Vec<u16> = hints.encode_utf16().collect();
            d2d.DrawText(
                &wide,
                &tf,
                &inner,
                &fg,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

/// Write UTF-16 text directly to the Windows clipboard (for `C` color pick, `Alt+C` coords, QR copy).
pub fn write_text_to_clipboard(text: &str) -> Result<(), RenderError> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * 2;
    unsafe {
        OpenClipboard(None)
            .map_err(|e| RenderError::Window(format!("OpenClipboard failed: {e}")))?;
        let res = (|| -> Result<(), RenderError> {
            let _ = EmptyClipboard();
            let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| RenderError::Window(format!("GlobalAlloc failed: {e}")))?;
            let ptr = GlobalLock(hmem);
            if ptr.is_null() {
                return Err(RenderError::Window("GlobalLock returned null".into()));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, byte_len);
            let _ = GlobalUnlock(hmem);
            let handle = windows::Win32::Foundation::HANDLE(hmem.0);
            SetClipboardData(CF_UNICODETEXT_ID, Some(handle))
                .map_err(|e| RenderError::Window(format!("SetClipboardData failed: {e}")))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

/// Read UTF-16 text from the Windows clipboard (for `Ctrl+V` inside inline Text/Watermark edit).
fn read_text_from_clipboard() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let res = (|| -> Option<String> {
            let handle = GetClipboardData(CF_UNICODETEXT_ID).ok()?;
            let hmem = HGLOBAL(handle.0);
            let ptr = GlobalLock(hmem) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 65536 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hmem);
            Some(s)
        })();
        let _ = CloseClipboard();
        res
    }
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut core::ffi::c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

/// Safely open an `http://` or `https://` QR URL in the user's default browser.
fn open_url_in_browser(url: &str) {
    if !is_http_url(url) {
        return;
    }
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = url.trim().encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            5, // SW_SHOW
        );
    }
}
