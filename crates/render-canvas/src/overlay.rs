//! Native Win32 + Direct2D 1.1 + DirectComposition per-monitor interactive screenshot overlay
//! (`CaptureOverlay`), supporting negative virtual-desktop coordinates, mixed DPI, live
//! [`OverlayHost`] callbacks (UIA Smart Element Detection, live `F5`/cursor monitor refresh,
//! offline Auto-Mosaic privacy boxes, live QR/barcode banner, Screenshot & Region
//! History), all 4 PixPin capture modes with boolean Add/Subtract, full secondary annotation
//! editing, live 1–100x GPU Magnifier Loupe, interactive Dimension/Effects Info Bar, Floating
//! Fluent GPU Toolbar, and user-customizable `BuiltInShortcutsConfig`.

use crate::compositor::round_polygon_vertices;
use crate::error::RenderError;
use crate::frame_pacing::{FrameClock, FrameWait, MAX_OUTPUTS};
use crate::gpu_annot::{
    self, build_text_annotation_layout, compute_smart_erase_roi, query_text_caret_local,
    rdp_simplify, smooth_ink_ema, upload_rgba_to_d2d_bitmap, InlineTextEditRenderInfo,
    LivePreviewRef, MonitorRenderCache, WheelHudState,
};
use crate::gpu_ctx::{GpuContext, MonitorSwapChain};
use crate::overlay_diagnostics::{FrameStats, report_header};
use crate::inpaint::apply_smart_erase_inpaint;
use crate::toolbar::{
    d2d_pt, draw_liquid_glass_panel, next_serial_badge_style,
    render_magnifier_loupe_d2d_cached, render_toolbar_and_infobar_d2d_cached, ActiveToolStyle,
    LoupeQuadrant, ToolbarCommand, ToolbarComputeParams, ToolbarLayout, WheelHudReading,
};
use core_types::annotation::{
    format_serial_number, AnnotationId, AnnotationKind, AnnotationScene, AnnotationToolKind,
    ArrowAnnotation, ArrowComment, ArrowCommentOrientation, AutoMosaicAnnotation, EraserAnnotation,
    EraserRegion, GeometryAnnotation, GeometryShape, HighlighterAnnotation, HighlighterBlend,
    HighlighterGeometry, MagnifierCalloutAnnotation, MagnifierCalloutShape, MosaicAnnotation,
    MosaicEffect, MosaicRegion, PencilAnnotation, PencilSnapAngle, PolylineAnnotation,
    PrivacyDetection, PrivacyKind, SerialBadgeStyle, SerialNote, SerialNumberAnnotation,
    SpotlightAnnotation, SpotlightShape, TextAnnotation, WatermarkAnnotation,
};
use core_types::color::{format_color_template, ColorFormatEntry};
use core_types::command::{CaptureFrameEffect, ShotAction};
use core_types::config::{
    AppConfig, CaptureWheelAction, GuideDisplayTrigger, HandleDisplayPolicy, HighlighterAngleMode,
    PencilCursorStyle, QrDetectMode,
    SecondaryEditMode, ToolbarModulesConfig, UiDetectionMode,
};
use core_types::geometry::{
    hit_test_rect_handles, resize_rect_with_handle, AnchorDisplayMode, CaptureRegion,
    CaptureShapeMode, DisplayUnit, MonitorInfo, PhysicalPoint, PhysicalRect, PointF, RectF,
    RegionBoolOp, RegionShape, ResizeHandle, VirtualDesktop,
};
use core_types::ocr::BarcodeResult;
use core_types::{BgraFrame, RgbaColor, RgbaFrame};
use parking_lot::Mutex;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_FILL_MODE_ALTERNATE, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry, ID2D1StrokeStyle,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_COMBINE_MODE_EXCLUDE,
    D2D1_COMBINE_MODE_UNION, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, ImmSetCandidateWindow,
    ImmSetCompositionWindow, CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR,
    GCS_CURSORPOS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_LSHIFT, VK_MENU, VK_OEM_4, VK_OEM_6,
    VK_RETURN, VK_RIGHT, VK_RSHIFT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetWindowLongPtrW, KillTimer, LoadCursorW, PeekMessageW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetCursor, SetCursorPos, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, CS_DBLCLKS, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HCURSOR, HMENU, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MSG, PM_NOREMOVE, PM_REMOVE,
    SW_SHOWNOACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_IME_COMPOSITION,
    WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const CF_UNICODETEXT_ID: u32 = 13;
const ANIM_TICK_TIMER_ID: usize = 1;
const CARET_TIMER_ID: usize = 2;
const F5_HOLD_TIMER_ID: usize = 3;

/// Posted by an async UIA worker to wake the overlay when refined hover hierarchy rects are ready.
pub const WM_APP_UIA_READY: u32 = WM_APP + 41;
/// Posted by an async QR/barcode worker to wake the overlay when background scan results are ready.
pub const WM_APP_QR_READY: u32 = WM_APP + 42;
/// Posted internally when an async tiny-ROI SmartErase inpaint patch finishes.
pub const WM_APP_INPAINT_READY: u32 = WM_APP + 43;
/// Posted by an async Auto-Mosaic worker when background OCR/privacy detection completes.
pub const WM_APP_AUTOMOSAIC_READY: u32 = WM_APP + 44;

/// Per-monitor dirty bitmask tracker eliminating multi-monitor full-screen redraw storms!
///
/// Only monitors whose bit is set in `dirty_mask` execute Direct2D draw calls and `Present(0)`.
/// At rest, `dirty_mask == 0` -> **0% GPU & 0% CPU**.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirtyMonitorTracker {
    dirty_mask: u32,
}

impl DirtyMonitorTracker {
    pub fn new() -> Self {
        Self { dirty_mask: 0 }
    }

    #[inline]
    pub fn mark_all(&mut self, count: usize) {
        self.dirty_mask = if count >= 32 {
            u32::MAX
        } else if count == 0 {
            0
        } else {
            (1u32 << count) - 1
        };
    }

    #[inline]
    pub fn mark_index(&mut self, idx: usize) {
        if idx < 32 {
            self.dirty_mask |= 1u32 << idx;
        }
    }

    #[inline]
    pub fn mark_rect(&mut self, monitor_bounds: &[PhysicalRect], rect: PhysicalRect) {
        if rect.is_empty() {
            return;
        }
        for (i, &mb) in monitor_bounds.iter().enumerate().take(32) {
            if mb.intersects(rect) {
                self.dirty_mask |= 1u32 << i;
            }
        }
    }

    #[inline]
    pub fn mark_point(&mut self, monitor_bounds: &[PhysicalRect], pt: PhysicalPoint) {
        for (i, &mb) in monitor_bounds.iter().enumerate().take(32) {
            if mb.contains(pt) {
                self.dirty_mask |= 1u32 << i;
            }
        }
    }

    #[inline]
    pub fn is_dirty(&self, idx: usize) -> bool {
        idx < 32 && (self.dirty_mask & (1u32 << idx)) != 0
    }

    #[inline]
    pub fn is_any_dirty(&self) -> bool {
        self.dirty_mask != 0
    }

    #[inline]
    pub fn dirty_count(&self) -> u32 {
        self.dirty_mask.count_ones()
    }

    #[inline]
    pub fn take_mask(&mut self) -> u32 {
        let m = self.dirty_mask;
        self.dirty_mask = 0;
        m
    }

    #[inline]
    pub fn clear(&mut self) {
        self.dirty_mask = 0;
    }
}

/// Host-provided runtime services wired into [`CaptureOverlay::run_modal_with_host`].
///
/// Decouples `render-canvas` from `capture-engine`, `ocr-barcode`, and `app-shell` history stores
/// while giving the interactive overlay real live UIA detection, `F5`/cursor monitor re-capture,
/// offline Auto-Mosaic privacy detection, zero-freeze async QR/barcode scanning, and History recall.
pub trait OverlayHost {
    /// A capture launched for a specific action uses it on Enter or double-click.
    /// Explicit toolbar commands and Ctrl+C always keep their own meaning.
    fn confirmation_action(&self) -> Option<ShotAction> {
        None
    }

    /// Detect UI element/window hierarchy at `pt` under `mode`.
    /// Returns bounding rects ordered from deepest UI element (`[0]`) to top-level window (`last`).
    fn detect_ui_element(
        &mut self,
        _pt: PhysicalPoint,
        _mode: UiDetectionMode,
    ) -> Option<Vec<PhysicalRect>> {
        None
    }

    /// Invoked right after overlay HWNDs are created so the host can pass `excluded_hwnds` and
    /// `notify_hwnd` (`WM_APP_UIA_READY` / `WM_APP_QR_READY`) into its background UIA / QR workers!
    fn on_overlay_windows_created(&mut self, _overlay_hwnds: &[isize], _notify_hwnd: isize) {}

    /// Invoked when overlay HWNDs are destroyed so the host can clear excluded/notify HWNDs cleanly.
    fn on_overlay_windows_destroyed(&mut self) {}

    /// Poll latest async UIA hierarchy when [`WM_APP_UIA_READY`] arrives on the overlay window.
    /// Defaults to `None` (overlay falls back cleanly to `detect_ui_element`).
    fn poll_async_uia(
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

    /// Non-blocking async Auto-Mosaic privacy detection request fired on `Shift+[` or clicking
    /// Auto-Mosaic, eliminating the 300–1200 ms WinRT OCR UI freeze!
    ///
    /// Return `true` when the host accepted the background scan and will post
    /// `PostMessageW(notify_hwnd, WM_APP_AUTOMOSAIC_READY, WPARAM(seq), 0)` upon completion.
    fn request_async_auto_mosaic(
        &mut self,
        _seq: u64,
        _crop: RgbaFrame,
        _notify_hwnd: isize,
    ) -> bool {
        false
    }

    /// Poll completed async Auto-Mosaic detections `(seq, detections)` when
    /// [`WM_APP_AUTOMOSAIC_READY`] arrives.
    fn poll_async_auto_mosaic(&mut self) -> Option<(u64, Vec<PrivacyDetection>)> {
        None
    }

    /// Synchronous QR / barcode detection fallback (used in headless unit tests and explicit sync fallback).
    fn detect_barcodes(&mut self, _crop: &RgbaFrame) -> Vec<BarcodeResult> {
        Vec::new()
    }

    /// Non-blocking async QR / barcode scan request fired on `WM_LBUTTONUP` / `Q` (eliminates Killer #5!).
    ///
    /// Return `true` when the host accepted the background scan and will post
    /// `PostMessageW(notify_hwnd, WM_APP_QR_READY, WPARAM(seq), 0)` upon completion.
    fn request_async_barcodes(
        &mut self,
        _seq: u64,
        _crop: RgbaFrame,
        _notify_hwnd: isize,
    ) -> bool {
        false
    }

    /// Poll completed async barcode scan results `(seq, results)` when [`WM_APP_QR_READY`] arrives.
    fn poll_async_barcodes(&mut self) -> Option<(u64, Vec<BarcodeResult>)> {
        None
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
    /// Populated when the user scaled toolbar icons via `[−]`/`[+]` inside the `···` popover
    /// (`16..=36` DIP) so `app-shell` persists it automatically to `config.toml`.
    pub updated_toolbar_icon_size: Option<u8>,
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
    CornerRadius,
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
        orig_snapshot: core_types::AnnotationItem,
    },
    AdjustingCorner {
        id: u64,
        orig_snapshot: core_types::AnnotationItem,
    },
    RotatingAnnotation {
        id: u64,
        center: PointF,
        start_angle_deg: f32,
        orig_rotation_deg: f32,
        orig_snapshot: core_types::AnnotationItem,
    },
    DraggingArrowHandle {
        id: u64,
        kind: ArrowHandleKind,
        orig_snapshot: core_types::AnnotationItem,
    },
    DraggingSerialArrowTip {
        id: u64,
        orig_snapshot: core_types::AnnotationItem,
    },
    DraggingMagnifierSource {
        id: u64,
        last_local: PointF,
        orig_snapshot: core_types::AnnotationItem,
    },
    DraggingMagnifierLens {
        id: u64,
        last_local: PointF,
        orig_snapshot: core_types::AnnotationItem,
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
    pending_tool: Option<AnnotationToolKind>,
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
    refresh_key: Option<u16>,
    win_held: bool,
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
    pub hover_suppress_origin: Option<PhysicalPoint>,
    pub fixed_editor_mode: bool,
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
    // DirectWrite text caret, selection & native Windows CJK IME state
    pub text_cursor_utf16: usize,
    pub text_anchor_utf16: Option<usize>,
    pub text_caret_visible: bool,
    pub ime_comp_str: String,
    pub ime_comp_cursor: usize,
    // Sub-detent precision wheel accumulator, live HUD pill & 400ms undo coalescing
    pub wheel_accum: i32,
    wheel_accum_at: Option<Instant>,
    pub wheel_hud: Option<WheelHudState>,
    wheel_undo_coalesce_at: Option<Instant>,
    wheel_undo_coalesce_id: Option<AnnotationId>,
    // Smooth hover spring, hover handle/annotation state, proximity auto-dodge & loupe hysteresis
    pub visual_hover_rect: Option<RectF>,
    last_anim_tick_at: Option<Instant>,
    pub hovered_resize_handle: Option<ResizeHandle>,
    pub hovered_annotation_id: Option<AnnotationId>,
    pub toolbar_dodge_alpha: f32,
    pub show_secondary_drawer: bool,
    pub loupe_quadrant: LoupeQuadrant,
    space_drag_last_pt: Option<PhysicalPoint>,
    // Async host wakeup & pending SmartErase job queue
    pub notify_hwnd: isize,
    pub qr_scan_seq: u64,
    pending_qr_show_empty: bool,
    pub auto_mosaic_scan_seq: u64,
    auto_mosaic_pending_rect: PhysicalRect,
    pending_smart_erase_ids: Vec<AnnotationId>,
    /// Populated when the user clicks `[−]`/`[+]` inside the `···` popover (`16..=36` DIP).
    pub updated_toolbar_icon_size: Option<u8>,
    /// Deferred single-per-frame toolbar layout recompute (enabled in live modal `PeekMessageW` loop).
    pub defer_toolbar_recompute: bool,
    toolbar_dirty: bool,
    drag: DragMode,
}

impl OverlayState {
    pub fn new(
        config: AppConfig,
        desktop: VirtualDesktop,
        initial_region: Option<CaptureRegion>,
        initial_scene: Option<AnnotationScene>,
    ) -> Self {
        let fixed_editor_mode = initial_scene.is_some();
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
        let show_secondary_drawer = config.screenshot.show_secondary_toolbar;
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
            pending_tool: None,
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
            refresh_key: None,
            win_held: false,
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
            hover_suppress_origin: None,
            fixed_editor_mode,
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
            text_cursor_utf16: 0,
            text_anchor_utf16: None,
            text_caret_visible: true,
            ime_comp_str: String::new(),
            ime_comp_cursor: 0,
            wheel_accum: 0,
            wheel_accum_at: None,
            wheel_hud: None,
            wheel_undo_coalesce_at: None,
            wheel_undo_coalesce_id: None,
            visual_hover_rect: None,
            last_anim_tick_at: None,
            hovered_resize_handle: None,
            hovered_annotation_id: None,
            toolbar_dodge_alpha: 1.0,
            show_secondary_drawer,
            loupe_quadrant: LoupeQuadrant::default(),
            space_drag_last_pt: None,
            notify_hwnd: 0,
            qr_scan_seq: 0,
            pending_qr_show_empty: false,
            auto_mosaic_scan_seq: 0,
            auto_mosaic_pending_rect: PhysicalRect::default(),
            pending_smart_erase_ids: Vec::new(),
            updated_toolbar_icon_size: None,
            defer_toolbar_recompute: false,
            toolbar_dirty: false,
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

    /// Mark toolbar layout dirty; when inside the live `PeekMessageW` burst loop
    /// (`defer_toolbar_recompute == true`), defers layout calculation so `recompute_toolbar()`
    /// runs AT MOST ONCE per rendered frame instead of up to 64× per mouse burst!
    #[inline]
    pub fn mark_toolbar_dirty(&mut self) {
        if self.defer_toolbar_recompute {
            self.toolbar_dirty = true;
        } else {
            self.recompute_toolbar();
        }
    }

    /// Flush any deferred toolbar layout recomputation (at most once per frame, or right before click hit-test).
    #[inline]
    pub fn flush_toolbar_if_dirty(&mut self) -> bool {
        if self.toolbar_dirty {
            self.toolbar_dirty = false;
            self.recompute_toolbar();
            true
        } else {
            false
        }
    }

    pub fn recompute_toolbar(&mut self) {
        self.toolbar_dirty = false;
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
                show_secondary: self.show_secondary_drawer,
                show_info_bar: self.config.screenshot.show_info_bar,
                can_undo: self.scene.can_undo(),
                can_redo: self.scene.can_redo(),
                dpi_scale: dpi,
                icon_size: self.config.appearance.toolbar_icon_size,
                toolbar_modules: self.config.screenshot.toolbar_modules.clone(),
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
        let enabled_count = self
            .config
            .screenshot
            .magnifier
            .color_formats
            .iter()
            .filter(|f| f.enabled)
            .count();
        if enabled_count > 0 {
            let target = self.color_format_idx % enabled_count;
            if let Some(entry) = self
                .config
                .screenshot
                .magnifier
                .color_formats
                .iter()
                .filter(|f| f.enabled)
                .nth(target)
            {
                return format_color_template(&entry.template, color);
            }
        }
        let formats = self.enabled_color_formats();
        let entry = &formats[self.color_format_idx % formats.len()];
        format_color_template(&entry.template, color)
    }

    /// True if any short-lived animation (hover spring, transient wheel HUD pill, or proximity
    /// auto-dodge fade) requires a 16ms frame tick. Returns `false` at rest -> **0% idle GPU**!
    pub fn needs_anim_tick(&self, now: Instant) -> bool {
        if let Some(ref hud) = self.wheel_hud {
            if hud.is_active_at(now) {
                return true;
            }
        }
        if let (Some(vis), Some(tgt)) = (self.visual_hover_rect, self.hover_rect) {
            let tl = tgt.x as f32;
            let tt = tgt.y as f32;
            let tw = tgt.width as f32;
            let th = tgt.height as f32;
            if (vis.x - tl).abs() > 0.35
                || (vis.y - tt).abs() > 0.35
                || (vis.width - tw).abs() > 0.35
                || (vis.height - th).abs() > 0.35
            {
                return true;
            }
        }
        let target_alpha = self.target_toolbar_dodge_alpha();
        (self.toolbar_dodge_alpha - target_alpha).abs() > 0.015
    }

    /// Target toolbar opacity (`0.18` when actively drawing within `36 DIP` of an inside-docked
    /// toolbar, else `1.0`).
    pub fn target_toolbar_dodge_alpha(&self) -> f32 {
        if !self.toolbar_layout.visible || !self.toolbar_layout.docked_inside_selection {
            return 1.0;
        }
        if !matches!(self.drag, DragMode::DrawingAnnotation { .. }) {
            return 1.0;
        }
        let dpi = self
            .desktop
            .monitor_at_point(self.cursor_pos)
            .map(|m| m.scale_factor())
            .unwrap_or(1.0);
        let threshold = 36.0 * dpi.clamp(1.0, 2.5);
        if self.toolbar_layout.distance_to_toolbar_panels(self.cursor_pos) <= threshold {
            0.18
        } else {
            1.0
        }
    }

    /// True when the toolbar is currently faded and pointer-pass-through due to Proximity Auto-Dodge.
    pub fn is_toolbar_dodging(&self) -> bool {
        self.toolbar_dodge_alpha < 0.5 || self.target_toolbar_dodge_alpha() < 0.5
    }

    /// Step short-lived UI springs (`visual_hover_rect`, `toolbar_dodge_alpha`, `wheel_hud` expiry).
    /// Returns `true` if visuals changed and need a GPU repaint.
    pub fn step_animations(&mut self, now: Instant) -> bool {
        let dt = self
            .last_anim_tick_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32().clamp(0.001, 0.05))
            .unwrap_or(0.016);
        self.last_anim_tick_at = Some(now);
        let mut changed = false;

        // 1. Hover rect fast critically-damped snap (λ=45, or instant snap when animation disabled
        //    or during active selection drag — ZERO sluggish 15.6ms spring lag!)
        if let Some(tgt) = self.hover_rect {
            let tr = RectF::new(tgt.x as f32, tgt.y as f32, tgt.width as f32, tgt.height as f32);
            let instant_snap = !self.config.appearance.selection_switch_animation
                || matches!(
                    self.drag,
                    DragMode::CreatingRect { .. }
                        | DragMode::MovingSelection { .. }
                        | DragMode::ResizingSelection { .. }
                );
            let dpi = self
                .desktop
                .monitor_for_rect(tgt)
                .map(|m| m.scale_factor())
                .unwrap_or(1.0);
            if let Some(vis) = self.visual_hover_rect {
                let c_dist = vis.center().distance_to(tr.center());
                if instant_snap || c_dist > 400.0 * dpi {
                    if vis != tr {
                        self.visual_hover_rect = Some(tr);
                        changed = true;
                    }
                } else {
                    let k = 1.0 - (-45.0 * dt).exp();
                    let nx = vis.x + (tr.x - vis.x) * k;
                    let ny = vis.y + (tr.y - vis.y) * k;
                    let nw = vis.width + (tr.width - vis.width) * k;
                    let nh = vis.height + (tr.height - vis.height) * k;
                    if (nx - tr.x).abs() < 0.35
                        && (ny - tr.y).abs() < 0.35
                        && (nw - tr.width).abs() < 0.35
                        && (nh - tr.height).abs() < 0.35
                    {
                        if vis != tr {
                            self.visual_hover_rect = Some(tr);
                            changed = true;
                        }
                    } else {
                        self.visual_hover_rect = Some(RectF::new(nx, ny, nw, nh));
                        changed = true;
                    }
                }
            } else {
                self.visual_hover_rect = Some(tr);
                changed = true;
            }
        } else if self.visual_hover_rect.take().is_some() {
            changed = true;
        }

        // 2. Proximity auto-dodge opacity lerp (~120ms settle)
        let tgt_a = self.target_toolbar_dodge_alpha();
        if (self.toolbar_dodge_alpha - tgt_a).abs() > 0.015 {
            let k = 1.0 - (-22.0 * dt).exp();
            self.toolbar_dodge_alpha += (tgt_a - self.toolbar_dodge_alpha) * k;
            if (self.toolbar_dodge_alpha - tgt_a).abs() <= 0.015 {
                self.toolbar_dodge_alpha = tgt_a;
            }
            changed = true;
        }

        // 3. Transient Liquid Glass Wheel HUD Pill lifecycle (80ms in / 900ms hold / 220ms out)
        if let Some(ref hud) = self.wheel_hud {
            if hud.is_active_at(now) {
                changed = true;
            } else {
                self.wheel_hud = None;
                changed = true;
            }
        }

        if !self.needs_anim_tick(now) {
            self.last_anim_tick_at = None;
        }
        changed
    }

    /// Trigger or refresh the transient cursor-adjacent Liquid Glass HUD pill.
    pub fn show_wheel_hud(&mut self, reading: WheelHudReading) {
        self.wheel_hud = Some(WheelHudState::new(
            reading.label,
            reading.value_text,
            reading.progress,
            self.tool_style.current_color(),
            reading.is_opacity_mode,
        ));
    }

    /// Trigger a sleek transient cursor HUD toast when switching Mosaic coverage shape
    /// (`"马赛克 · 拖动方框"` / `"马赛克 · 涂抹画笔"`).
    pub fn show_mosaic_shape_toast(&mut self) {
        let msg = if self.tool_style.mosaic_is_rect {
            "马赛克 · 拖动方框"
        } else {
            "马赛克 · 涂抹画笔"
        };
        self.wheel_hud = Some(WheelHudState::new_toast(
            "",
            msg,
            self.config.appearance.accent_color,
        ));
    }

    pub fn pending_smart_erase_ids(&self) -> &[AnnotationId] {
        &self.pending_smart_erase_ids
    }

    fn clear_selected_mosaic_if_any(&mut self) {
        if let Some(sel_id) = self.scene.selected_id {
            let is_mosaic = self
                .scene
                .items
                .iter()
                .any(|it| it.id == sel_id && matches!(it.kind, AnnotationKind::Mosaic(_)));
            if is_mosaic {
                self.scene.selected_id = None;
            }
        }
    }

    /// Apply async UIA hierarchy pushed via [`WM_APP_UIA_READY`].
    pub fn apply_async_uia(&mut self, rects: Vec<PhysicalRect>) -> bool {
        if let Some(origin) = self.hover_suppress_origin {
            if (self.cursor_pos.x - origin.x).abs() < 4
                && (self.cursor_pos.y - origin.y).abs() < 4
            {
                let had = self.hover_rect.is_some() || self.visual_hover_rect.is_some();
                self.hover_hierarchy.clear();
                self.hover_hierarchy_depth = 0;
                self.hover_rect = None;
                self.visual_hover_rect = None;
                return had;
            }
            self.hover_suppress_origin = None;
        }
        let is_multi_win = self.region.mode == CaptureShapeMode::MultiWindow;
        if !self.selection_rect().is_empty() && !is_multi_win {
            return false;
        }
        let cleaned: Vec<PhysicalRect> = rects
            .into_iter()
            .filter(|r| !r.is_empty())
            .map(|r| self.apply_element_margin(r))
            .filter(|r| !r.is_empty())
            .collect();
        if cleaned.is_empty() {
            return false;
        }
        let prev = self.hover_rect;
        self.hover_hierarchy = cleaned;
        self.hover_hierarchy_depth = 0;
        let first = self.hover_hierarchy[0];
        self.hover_rect = Some(first);
        if self.visual_hover_rect.is_none() {
            self.visual_hover_rect = Some(RectF::new(
                first.x as f32,
                first.y as f32,
                first.width as f32,
                first.height as f32,
            ));
        }
        self.hover_rect != prev
    }

    /// Apply async barcode scan results pushed via [`WM_APP_QR_READY`]. Ignores stale sequences.
    pub fn apply_async_barcodes(&mut self, seq: u64, results: Vec<BarcodeResult>) -> bool {
        if seq != self.qr_scan_seq {
            return false;
        }
        let show_empty = self.pending_qr_show_empty;
        self.pending_qr_show_empty = false;
        self.detected_barcodes = results;
        self.qr_banner_visible = !self.detected_barcodes.is_empty() || show_empty;
        self.recompute_qr_banner_layout();
        true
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
        self.mark_toolbar_dirty();
    }

    fn apply_element_margin(&self, rect: PhysicalRect) -> PhysicalRect {
        let m = self.config.screenshot.element_margin as i32;
        let adjusted = if m != 0 { rect.inflate(m) } else { rect };
        adjusted.intersection(self.desktop.bounds).unwrap_or(adjusted)
    }

    /// Query `host.detect_ui_element` to refresh hovered window/UI element hierarchy (`P0-01`).
    /// Layer-1 cached `EnumWindows` hit-testing runs at **0 ms throttle** (full native 144–240 Hz!),
    /// while async STA UIA polling stays strictly non-blocking on its background worker thread.
    pub fn update_hover_detection_with_host(
        &mut self,
        pt: PhysicalPoint,
        host: &mut dyn OverlayHost,
        throttle: bool,
    ) -> bool {
        if let Some(origin) = self.hover_suppress_origin {
            if (pt.x - origin.x).abs() < 4 && (pt.y - origin.y).abs() < 4 {
                let had = self.hover_rect.is_some() || self.visual_hover_rect.is_some();
                self.hover_hierarchy.clear();
                self.hover_hierarchy_depth = 0;
                self.hover_rect = None;
                self.visual_hover_rect = None;
                return had;
            }
            self.hover_suppress_origin = None;
        }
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
            self.visual_hover_rect = None;
            return had;
        }
        // Only run live hover detection before selection is made OR in MultiWindow mode
        if !self.selection_rect().is_empty() && !is_multi_win {
            return false;
        }
        // 0 ms time cap: only skip duplicate identical pixel queries when `throttle == true`!
        if throttle && pt == self.last_uia_query_pt {
            return false;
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
                let first = self.hover_hierarchy[0];
                self.hover_rect = Some(first);
                if self.visual_hover_rect.is_none()
                    || !self.config.appearance.selection_switch_animation
                {
                    self.visual_hover_rect = Some(RectF::new(
                        first.x as f32,
                        first.y as f32,
                        first.width as f32,
                        first.height as f32,
                    ));
                }
                return self.hover_rect != prev;
            }
        }
        self.hover_hierarchy.clear();
        self.hover_hierarchy_depth = 0;
        self.hover_rect = None;
        self.visual_hover_rect = None;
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

    /// Run offline Auto-Mosaic privacy detection via `host` (`P0-03`).
    /// When `self.notify_hwnd != 0` (live Win32 overlay), prefers non-blocking
    /// `host.request_async_auto_mosaic` so WinRT OCR NEVER freezes the UI thread for 300–1200 ms!
    pub fn run_auto_mosaic_with_host(
        &mut self,
        host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) -> bool {
        let sel = self.selection_rect();
        if sel.is_empty() || !self.config.annotation.auto_mosaic_privacy_enabled {
            return false;
        }
        let Some(crop) = self.current_selection_crop(monitor_frames) else {
            return false;
        };
        if self.notify_hwnd != 0 {
            self.auto_mosaic_scan_seq = self.auto_mosaic_scan_seq.wrapping_add(1);
            self.auto_mosaic_pending_rect = sel;
            if host.request_async_auto_mosaic(
                self.auto_mosaic_scan_seq,
                crop.clone(),
                self.notify_hwnd,
            ) {
                self.auto_mosaic_scanned_rect = sel;
                return true;
            }
        }
        let detections = host.detect_auto_mosaic(&crop);
        self.apply_auto_mosaic_detections(sel, detections)
    }

    /// Apply completed async Auto-Mosaic privacy detections pushed via [`WM_APP_AUTOMOSAIC_READY`].
    /// Ignores stale sequence numbers cleanly.
    pub fn apply_async_auto_mosaic(
        &mut self,
        seq: u64,
        detections: Vec<PrivacyDetection>,
    ) -> bool {
        if seq != self.auto_mosaic_scan_seq {
            return false;
        }
        let sel = self.selection_rect();
        if sel.is_empty() || sel != self.auto_mosaic_pending_rect {
            return false;
        }
        self.apply_auto_mosaic_detections(sel, detections)
    }

    fn apply_auto_mosaic_detections(
        &mut self,
        sel: PhysicalRect,
        mut detections: Vec<PrivacyDetection>,
    ) -> bool {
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

    /// Run live QR / barcode detection via `host` (`P1-05`).
    /// When `self.notify_hwnd != 0` (live Win32 overlay), prefers non-blocking
    /// `host.request_async_barcodes` so the UI thread NEVER freezes!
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
        self.last_qr_scanned_rect = sel;
        if self.notify_hwnd != 0 {
            self.qr_scan_seq = self.qr_scan_seq.wrapping_add(1);
            self.pending_qr_show_empty = show_empty_banner;
            if host.request_async_barcodes(self.qr_scan_seq, crop.clone(), self.notify_hwnd) {
                return true;
            }
            // If this is an automatic post-drag scan (not explicit Q) and host didn't wire async,
            // do NOT freeze WM_LBUTTONUP for 150-800ms on the UI thread!
            if !show_empty_banner {
                return false;
            }
        }
        let results = host.detect_barcodes(&crop);
        self.detected_barcodes = results;
        self.qr_banner_visible = !self.detected_barcodes.is_empty() || show_empty_banner;
        self.recompute_qr_banner_layout();
        true
    }

    fn on_selection_ready(
        &mut self,
        host: &mut dyn OverlayHost,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
    ) {
        if !self.selection_rect().is_empty() && let Some(tool) = self.pending_tool.take() {
            self.select_tool_with_host(tool, host, monitor_frames);
        }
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
        if action == ShotAction::Close && picked_color.is_none() && qr_text.is_none() {
            // Immediate 1-click capture cancellation (bypasses confirm_key_close,
            // open popovers, inline edits, and multi-step right-click undo).
            self.pending_close_confirm = false;
            self.show_secondary_drawer = false;
            self.outcome = None;
            self.cancelled = true;
            return;
        }
        self.commit_all_inline_edits();
        // Auto-close an in-progress capture polyline if >= 3 vertices placed
        if self.active_polyline_verts.len() >= 3 {
            self.finish_capture_polyline();
        }
        // Auto-commit an in-progress annotation polyline if >= 2 vertices placed
        if self.active_ann_polyline_verts.len() >= 2 {
            self.finish_annotation_polyline();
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
            updated_toolbar_icon_size: self.updated_toolbar_icon_size,
        });
    }

    fn finalize_action(&mut self, action: ShotAction, picked_color: Option<String>) {
        self.finalize_action_with_frames(action, picked_color, None, &[]);
    }

    /// Commit any in-progress inline Text annotation edit, pruning it if left empty.
    pub fn commit_text_edit(&mut self) -> bool {
        self.pending_high_surrogate = None;
        self.ime_comp_str.clear();
        self.ime_comp_cursor = 0;
        self.text_anchor_utf16 = None;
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
                        color: RgbaColor::rgba(20, 22, 28, 225),
                        opacity: self.tool_style.text_bg_opacity,
                        corner_radius: 6.0,
                        padding: 6.0,
                    },
                );
                if self.tool_style.text_callout_enabled {
                    if t.callout_tip.is_none() {
                        t.callout_tip = Some(PointF::new(t.position.x - 24.0, t.position.y + 38.0));
                    }
                    if t.background.is_none() {
                        self.tool_style.text_has_background = true;
                        t.background = Some(core_types::annotation::TextBackground {
                            color: RgbaColor::rgba(20, 22, 28, 225),
                            opacity: self.tool_style.text_bg_opacity,
                            corner_radius: 6.0,
                            padding: 6.0,
                        });
                    }
                } else {
                    t.callout_tip = None;
                }
                self.scene_rev = self.scene_rev.wrapping_add(1);
            }
        }
    }

    /// Live-sync style changes (color swatch, fill/outline, dash, mosaic mode, wheel resize)
    /// directly onto the currently selected annotation with 400ms undo coalescing!
    fn sync_selected_annotation_live(&mut self, coalesce_undo: bool) {
        let Some(sel_id) = self.scene.selected_id else {
            return;
        };
        let style = self.tool_style.clone();
        let col = style.current_color();
        let apply = move |it: &mut core_types::AnnotationItem| match &mut it.kind {
            AnnotationKind::Geometry(g) => {
                g.stroke_width = style.stroke_width;
                g.opacity = style.opacity;
                g.color = col;
                g.filled = style.geometry_filled;
                g.dash = style.dash;
                if let GeometryShape::Rectangle { ref mut corner_radius } = g.shape {
                    *corner_radius = style.geometry_corner_radius;
                }
            }
            AnnotationKind::Polyline(p) => {
                p.stroke_width = style.stroke_width;
                p.opacity = style.opacity;
                p.color = col;
                p.smooth_curve = style.polyline_smooth;
                p.filled_polygon = style.polyline_filled;
                p.dash = style.dash;
            }
            AnnotationKind::Arrow(a) => {
                a.stroke_width = style.stroke_width;
                a.opacity = style.opacity;
                a.color = col;
                a.shape = style.arrow_shape;
                a.dash = style.dash;
            }
            AnnotationKind::SerialNumber(sn) => {
                sn.radius = style.serial_radius;
                sn.opacity = style.opacity;
                sn.color = col;
                sn.style = style.serial_style;
                sn.format = style.serial_format;
            }
            AnnotationKind::Pencil(p) => {
                p.stroke_width = style.stroke_width;
                p.opacity = style.opacity;
                p.color = col;
                p.dash = style.dash;
            }
            AnnotationKind::Highlighter(hl) => {
                hl.stroke_width = style.highlighter_width;
                hl.opacity = style.opacity;
                hl.color = style.highlighter_color;
                hl.blend = style.highlighter_blend;
            }
            AnnotationKind::Mosaic(m) => {
                m.strength = style.mosaic_strength;
                m.effect = style.mosaic_effect;
                match &mut m.region {
                    MosaicRegion::BrushStroke { width, .. } => {
                        *width = style.mosaic_brush_width;
                    }
                    MosaicRegion::Rect { corner_radius, .. } => {
                        *corner_radius = style.mosaic_corner_radius;
                    }
                }
            }
            AnnotationKind::AutoMosaic(am) => {
                am.strength = style.mosaic_strength;
                am.effect = style.mosaic_effect;
                am.sync_similar = style.auto_mosaic_sync_similar;
            }
            AnnotationKind::Text(t) => {
                t.font_size = style.text_font_size;
                t.bold = style.text_bold;
                t.italic = style.text_italic;
                t.color = col;
                if let Some(ref mut bg) = t.background {
                    bg.opacity = style.text_bg_opacity;
                }
            }
            AnnotationKind::Eraser(er) => {
                if let EraserRegion::BrushStroke { ref mut width, .. } = er.region {
                    *width = style.eraser_width;
                }
            }
            AnnotationKind::Spotlight(sp) => {
                sp.mask_opacity = style.spotlight_opacity;
                sp.shape = style.spotlight_shape;
                sp.border = style
                    .spotlight_has_border
                    .then_some((style.spotlight_border_width.max(1.0), col));
            }
            AnnotationKind::MagnifierCallout(mc) => {
                mc.zoom = style.magnifier_zoom;
                mc.shape = style.magnifier_shape;
                mc.connector = style.magnifier_connector;
                mc.shadow = style.magnifier_shadow;
                mc.border_color = col;
                mc.border_width = style.magnifier_border_width;
            }
            AnnotationKind::Watermark(wm) => {
                wm.font_size = style.watermark_font_size;
                wm.opacity_percent = style.watermark_opacity;
                wm.tile_spacing = style.watermark_spacing;
                wm.layout = style.watermark_layout;
                wm.color = col;
                wm.auto_contrast_stroke = style.watermark_auto_stroke;
            }
        };

        let now = Instant::now();
        let need_checkpoint = if coalesce_undo {
            self.wheel_undo_coalesce_id != Some(sel_id)
                || self
                    .wheel_undo_coalesce_at
                    .is_none_or(|t| now.saturating_duration_since(t) > Duration::from_millis(400))
        } else {
            true
        };

        let mutated = if need_checkpoint {
            let ok = self.scene.update_item(sel_id, apply);
            if ok && coalesce_undo {
                self.wheel_undo_coalesce_at = Some(now);
                self.wheel_undo_coalesce_id = Some(sel_id);
            }
            ok
        } else if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == sel_id) {
            apply(it);
            self.wheel_undo_coalesce_at = Some(now);
            true
        } else {
            false
        };

        if mutated {
            self.scene_rev = self.scene_rev.wrapping_add(1);
        }
    }

    /// Synchronize `tool_style` when selecting an existing vector annotation so the floating
    /// Style Sub-Toolbar reflects its color, stroke width, font size, and mode!
    fn sync_tool_style_from_item(&mut self, id: AnnotationId) {
        let Some(item) = self.scene.items.iter().find(|it| it.id == id).cloned() else {
            return;
        };
        match item.kind {
            AnnotationKind::Geometry(g) => {
                self.tool_style.stroke_width = g.stroke_width;
                self.tool_style.opacity = g.opacity;
                self.tool_style.dash = g.dash;
                self.tool_style.geometry_filled = g.filled;
                self.tool_style.geometry_is_ellipse = matches!(g.shape, GeometryShape::Ellipse { .. });
                if let GeometryShape::Rectangle { corner_radius } = g.shape {
                    self.tool_style.geometry_corner_radius = corner_radius;
                }
                self.tool_style.apply_color(g.color);
            }
            AnnotationKind::Arrow(a) => {
                self.tool_style.stroke_width = a.stroke_width;
                self.tool_style.opacity = a.opacity;
                self.tool_style.dash = a.dash;
                self.tool_style.arrow_shape = a.shape;
                self.tool_style.apply_color(a.color);
            }
            AnnotationKind::Text(t) => {
                self.tool_style.text_font_size = t.font_size;
                self.tool_style.text_bold = t.bold;
                self.tool_style.text_italic = t.italic;
                self.tool_style.text_has_stroke = t.stroke.is_some();
                self.tool_style.text_has_background = t.background.is_some();
                if let Some(bg) = t.background {
                    self.tool_style.text_bg_opacity = bg.opacity;
                }
                self.tool_style.text_callout_enabled = t.callout_tip.is_some();
                self.tool_style.apply_color(t.color);
            }
            AnnotationKind::SerialNumber(sn) => {
                self.tool_style.serial_radius = sn.radius;
                self.tool_style.serial_style = sn.style;
                self.tool_style.serial_format = sn.format;
                self.tool_style.opacity = sn.opacity;
                self.tool_style.apply_color(sn.color);
            }
            AnnotationKind::Spotlight(sp) => {
                self.tool_style.spotlight_opacity = sp.mask_opacity;
                self.tool_style.spotlight_shape = sp.shape;
                self.tool_style.spotlight_has_border = sp.border.is_some();
                if let Some((bw, col)) = sp.border {
                    self.tool_style.spotlight_border_width = bw;
                    self.tool_style.apply_color(col);
                }
            }
            AnnotationKind::MagnifierCallout(mc) => {
                self.tool_style.magnifier_zoom = mc.zoom;
                self.tool_style.magnifier_shape = mc.shape;
                self.tool_style.magnifier_connector = mc.connector;
                self.tool_style.magnifier_shadow = mc.shadow;
                self.tool_style.magnifier_border_width = mc.border_width;
                self.tool_style.apply_color(mc.border_color);
            }
            AnnotationKind::Mosaic(m) => {
                self.tool_style.mosaic_strength = m.strength;
                self.tool_style.mosaic_effect = m.effect;
                match m.region {
                    MosaicRegion::BrushStroke { width, .. } => {
                        self.tool_style.mosaic_is_rect = false;
                        self.tool_style.mosaic_brush_width = width;
                    }
                    MosaicRegion::Rect { corner_radius, .. } => {
                        self.tool_style.mosaic_is_rect = true;
                        self.tool_style.mosaic_corner_radius = corner_radius;
                    }
                }
            }
            _ => {}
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

        // 5. Text annotation live typing with exact UTF-16 caret & selection range!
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

        let mut u16_buf: Vec<u16> = text_ann.text.encode_utf16().collect();
        let cur = self.text_cursor_utf16.min(u16_buf.len());
        let sel_range = self.text_anchor_utf16.map(|a| {
            let ac = a.min(u16_buf.len());
            (ac.min(cur), ac.max(cur))
        });

        let changed = match ch {
            '\u{0008}' => {
                if let Some((s0, s1)) = sel_range.filter(|(a, b)| b > a) {
                    u16_buf.drain(s0..s1);
                    self.text_cursor_utf16 = s0;
                    self.text_anchor_utf16 = None;
                    true
                } else if cur > 0 {
                    // Delete full UTF-16 surrogate pair if deleting a trail surrogate
                    let del_start = if cur >= 2
                        && (0xDC00..=0xDFFF).contains(&u16_buf[cur - 1])
                        && (0xD800..=0xDBFF).contains(&u16_buf[cur - 2])
                    {
                        cur - 2
                    } else {
                        cur - 1
                    };
                    u16_buf.drain(del_start..cur);
                    self.text_cursor_utf16 = del_start;
                    true
                } else {
                    false
                }
            }
            '\r' | '\n' => {
                let insert_at = if let Some((s0, s1)) = sel_range.filter(|(a, b)| b > a) {
                    u16_buf.drain(s0..s1);
                    self.text_anchor_utf16 = None;
                    s0
                } else {
                    cur
                };
                u16_buf.insert(insert_at, b'\n' as u16);
                self.text_cursor_utf16 = insert_at + 1;
                true
            }
            c if !c.is_control() => {
                let insert_at = if let Some((s0, s1)) = sel_range.filter(|(a, b)| b > a) {
                    u16_buf.drain(s0..s1);
                    self.text_anchor_utf16 = None;
                    s0
                } else {
                    cur
                };
                let mut enc = [0u16; 2];
                let slice = c.encode_utf16(&mut enc);
                u16_buf.splice(insert_at..insert_at, slice.iter().copied());
                self.text_cursor_utf16 = insert_at + slice.len();
                true
            }
            _ => false,
        };
        if changed {
            text_ann.text = String::from_utf16_lossy(&u16_buf);
            self.text_caret_visible = true;
            self.scene_rev = self.scene_rev.wrapping_add(1);
        }
        changed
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
            self.win_held,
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
            self.win_held,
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
            // Alt+Arrow nudges active text annotation 1px; navigation/selection/clipboard inside Text edit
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
                // Ctrl+A / Ctrl+C / Ctrl+X / Arrow / Home / End / Delete inside inline Text edit!
                if mods.ctrl && !mods.alt && !mods.shift && vk == b'A' as u16 {
                    if let Some(len) = self.editing_text_utf16_len(edit_id) {
                        self.text_anchor_utf16 = Some(0);
                        self.text_cursor_utf16 = len;
                        self.text_caret_visible = true;
                        return true;
                    }
                }
                if mods.ctrl && !mods.alt && !mods.shift && (vk == b'C' as u16 || vk == b'X' as u16) {
                    if let Some(sel_txt) = self.extract_selected_inline_text(edit_id, vk == b'X' as u16) {
                        if copy_to_clipboard {
                            let _ = write_text_to_clipboard(&sel_txt);
                        }
                        return true;
                    }
                }
                if !mods.alt
                    && matches!(
                        vk,
                        x if x == VK_LEFT.0
                            || x == VK_RIGHT.0
                            || x == VK_HOME.0
                            || x == VK_END.0
                            || x == VK_DELETE.0
                    )
                {
                    return self.handle_inline_text_nav_key(edit_id, vk, mods);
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
            || (mods.ctrl && !mods.shift && !mods.alt && !self.win_held && vk == b'W' as u16);
        if self.pending_close_confirm && !is_close_chord {
            self.pending_close_confirm = false;
            if vk == VK_RETURN.0 {
                // Enter dismisses close-confirm prompt and resumes editing
                return true;
            }
        }

        // Configured close (default Esc) or Ctrl+W.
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
                self.abort_active_drag(self.cursor_pos);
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

        // Space still pans an active drag, independently of the toolbar shortcut.
        if vk == VK_SPACE.0 && !mods.ctrl && !mods.shift && !mods.alt && !self.win_held {
            if !self.space_held {
                self.space_drag_last_pt = Some(self.cursor_pos);
            }
            self.space_held = true;
            if !matches!(self.drag, DragMode::None) {
                return true;
            }
        }
        if self.matches_shot("toggle_toolbar", vk, mods, is_numpad) {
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

        let confirm = self.matches_shot("copy_enter", vk, mods, is_numpad);
        if confirm || self.matches_shared("copy", vk, mods, is_numpad) {
            let action = if confirm {
                host.confirmation_action().unwrap_or(ShotAction::Copy)
            } else {
                ShotAction::Copy
            };
            self.finalize_action_with_frames(action, None, None, frames_slice);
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
            self.on_selection_ready(host, frames_slice);
            return true;
        }

        // `screenshot.cycle_capture_mode` (default Ctrl+Tab) & Ctrl+Shift+Tab reverse
        let is_rev_mode = mods.ctrl && mods.shift && !mods.alt && vk == VK_TAB.0;
        if is_rev_mode || self.matches_shot("cycle_capture_mode", vk, mods, is_numpad) {
            self.cycle_capture_mode(is_rev_mode);
            return true;
        }

        // `screenshot.toggle_ui_detect` (default Tab):
        // - If Mosaic tool is active: toggle `涂抹画笔` <-> `拖动方框` instantaneously + HUD toast!
        // - If another annotation tool is active: cycle tool variant (and for Polyline toggle arrow endpoint!)
        // - If NO annotation tool is active: toggle DetectElements <-> WindowsOnly and re-query UIA (`P0-01`)!
        if self.matches_shot("toggle_ui_detect", vk, mods, is_numpad) {
            if let Some(active) = self.tool_style.active_tool {
                if active == AnnotationToolKind::Mosaic {
                    self.tool_style.mosaic_is_rect = !self.tool_style.mosaic_is_rect;
                    if !self.tool_style.mosaic_is_rect {
                        self.clear_selected_mosaic_if_any();
                    }
                    self.show_mosaic_shape_toast();
                } else if active == AnnotationToolKind::Polyline {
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
            self.refresh_key = Some(vk);
            self.f5_held = true;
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

        // `shared.wheel_up` (`=`) & `shared.wheel_down` (`-`) + `[` / `]` keyboard wheel mirrors!
        if self.matches_shared("wheel_up", vk, mods, is_numpad) {
            return self.handle_mouse_wheel_with_host(1, mods, host);
        }
        if self.matches_shared("wheel_down", vk, mods, is_numpad) {
            return self.handle_mouse_wheel_with_host(-1, mods, host);
        }
        if !mods.shift && !mods.alt && self.tool_style.active_tool.is_some() {
            if vk == VK_OEM_4.0 {
                return self.handle_mouse_wheel_with_host(-1, mods, host);
            }
            if vk == VK_OEM_6.0 {
                return self.handle_mouse_wheel_with_host(1, mods, host);
            }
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
        if self.refresh_key == Some(vk) {
            self.refresh_key = None;
            self.f5_held = false;
        }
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
            self.space_drag_last_pt = None;
            return true;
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
        self.pending_tool = None;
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
                self.sync_selected_annotation_live(false);
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::CycleVariant => {
                self.tool_style.cycle_variant();
                self.sync_selected_annotation_live(false);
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
                        if !self.tool_style.mosaic_is_rect {
                            self.clear_selected_mosaic_if_any();
                        }
                        self.show_mosaic_shape_toast();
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
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::CycleDash => {
                self.tool_style.cycle_dash_style();
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::DecreaseSize => {
                let reading = self.tool_style.adjust_primary_param_hud(-1);
                self.show_wheel_hud(reading);
                self.sync_selected_annotation_live(true);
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
                let reading = self.tool_style.adjust_primary_param_hud(1);
                self.show_wheel_hud(reading);
                self.sync_selected_annotation_live(true);
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::Text) {
                    self.sync_live_text_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::SetSizeTier(tier) => {
                let reading = self.tool_style.apply_size_tier(tier);
                self.show_wheel_hud(reading);
                self.sync_selected_annotation_live(false);
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::Text) {
                    self.sync_live_text_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::PrimaryParamPill => {
                let next_tier = (self.tool_style.nearest_size_tier() + 1) % 4;
                let reading = self.tool_style.apply_size_tier(next_tier);
                self.show_wheel_hud(reading);
                self.sync_selected_annotation_live(false);
                if self.tool_style.active_tool == Some(AnnotationToolKind::Watermark) {
                    self.sync_live_watermark_item();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                } else if self.tool_style.active_tool == Some(AnnotationToolKind::Text) {
                    self.sync_live_text_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleDropShadow => {
                self.tool_style.drop_shadow = !self.tool_style.drop_shadow;
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleSecondaryDrawer => {
                self.show_secondary_drawer = !self.show_secondary_drawer;
                self.recompute_toolbar();
            }
            ToolbarCommand::SetGeometryEllipse(is_ell) => {
                self.tool_style.geometry_is_ellipse = is_ell;
                self.recompute_toolbar();
            }
            ToolbarCommand::SetGeometryFilled(filled) => {
                self.tool_style.geometry_filled = filled;
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::SetPolylineSmooth(smooth) => {
                self.tool_style.polyline_smooth = smooth;
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::SetMosaicEffect(idx) => {
                self.tool_style.mosaic_effect = match idx {
                    0 => MosaicEffect::Pixelate,
                    1 => MosaicEffect::GaussianBlur,
                    2 => MosaicEffect::SolidFill {
                        color: self.tool_style.current_color(),
                    },
                    _ => MosaicEffect::SmartErase,
                };
                self.sync_selected_annotation_live(false);
                if matches!(self.tool_style.mosaic_effect, MosaicEffect::SmartErase) {
                    if let Some(sel_id) = self.scene.selected_id {
                        let is_mosaic = self.scene.items.iter().any(|it| {
                            it.id == sel_id && matches!(it.kind, AnnotationKind::Mosaic(_))
                        });
                        if is_mosaic && !self.pending_smart_erase_ids.contains(&sel_id) {
                            self.pending_smart_erase_ids.push(sel_id);
                        }
                    }
                }
                if self.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                    self.sync_live_auto_mosaic_style();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::SetMosaicRectMode(is_rect) => {
                let changed = self.tool_style.mosaic_is_rect != is_rect;
                self.tool_style.mosaic_is_rect = is_rect;
                if !is_rect {
                    self.clear_selected_mosaic_if_any();
                }
                if changed {
                    self.show_mosaic_shape_toast();
                }
                self.recompute_toolbar();
            }
            ToolbarCommand::SetHighlighterRectMode(is_rect) => {
                self.tool_style.highlighter_is_rect = is_rect;
                self.recompute_toolbar();
            }
            ToolbarCommand::SetHighlighterBlend(is_mult) => {
                self.tool_style.highlighter_blend = if is_mult {
                    HighlighterBlend::Multiply
                } else {
                    HighlighterBlend::SemiTransparent
                };
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::SetEraserRectMode(is_rect) => {
                self.tool_style.eraser_is_rect = is_rect;
                self.recompute_toolbar();
            }
            ToolbarCommand::SetSpotlightEllipse(is_ell) => {
                self.tool_style.spotlight_shape = if is_ell {
                    SpotlightShape::Ellipse
                } else {
                    SpotlightShape::Rectangle
                };
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::SetMagnifierRect(is_rect) => {
                self.tool_style.magnifier_shape = if is_rect {
                    MagnifierCalloutShape::Rectangle
                } else {
                    MagnifierCalloutShape::Ellipse
                };
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleMagnifierShadow => {
                self.tool_style.magnifier_shadow = !self.tool_style.magnifier_shadow;
                self.sync_selected_annotation_live(false);
                self.recompute_toolbar();
            }
            ToolbarCommand::ToggleTextCallout => {
                self.tool_style.text_callout_enabled = !self.tool_style.text_callout_enabled;
                self.sync_live_text_style();
                self.recompute_toolbar();
            }
            ToolbarCommand::SetSerialBadgeStyle(idx) => {
                self.tool_style.serial_style = match idx {
                    0 => SerialBadgeStyle::FilledCircle,
                    1 => SerialBadgeStyle::OutlinedFilledCircle,
                    2 => SerialBadgeStyle::HollowCircle,
                    3 => SerialBadgeStyle::TextOnly,
                    _ => SerialBadgeStyle::RoundedSquare,
                };
                self.sync_selected_annotation_live(false);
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
            ToolbarCommand::AdjustToolbarIconSize(delta) => {
                let cur = self.config.screenshot.toolbar_modules.icon_size_px as i16;
                let next = (cur + delta as i16).clamp(
                    ToolbarModulesConfig::MIN_ICON_SIZE_PX as i16,
                    ToolbarModulesConfig::MAX_ICON_SIZE_PX as i16,
                ) as u8;
                self.config.screenshot.toolbar_modules.set_icon_size_px(next);
                self.config.sync_toolbar_icon_size_from_px();
                self.updated_toolbar_icon_size = Some(next);
                self.recompute_toolbar();
            }
            ToolbarCommand::OpenToolbarSettings => {
                self.show_secondary_drawer = false;
                self.finalize_action_with_frames(
                    ShotAction::OpenToolbarSettings,
                    None,
                    None,
                    frames_ro,
                );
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

        // 1. Check interactive InfoBar + Liquid Glass Toolbar + Style Popover + `···` Popover hit-test
        //    (Flush deferred layout first so click hit-testing always sees exact button rects!)
        self.flush_toolbar_if_dirty();
        let dodge_pass_through = self.is_toolbar_dodging()
            && self.toolbar_layout.docked_inside_selection
            && !self.toolbar_layout.info_bar.contains(pt);
        if !dodge_pass_through {
            if let Some((cmd, close_more)) = self
                .toolbar_layout
                .hit_test_button(pt)
                .map(|b| (b.command, b.closes_more_popover))
            {
                if close_more {
                    self.show_secondary_drawer = false;
                }
                self.execute_toolbar_command_with_host(cmd, host, monitor_frames, use_rw);
                if close_more && !self.is_done() {
                    self.recompute_toolbar();
                }
                return true;
            }
            if self.toolbar_layout.contains_point(pt) {
                return true;
            }
            // Clicking outside an open `···` popover cleanly dismisses it before continuing?
            // Keep smooth UX: clicking canvas dismisses the `···` popover while proceeding cleanly.
            if self.show_secondary_drawer {
                self.show_secondary_drawer = false;
                self.recompute_toolbar();
            }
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
                //     Note: In Mosaic Brush mode (`!mosaic_is_rect`), skip rect body hit-testing so
                //     freehand painting never accidentally drags an existing Mosaic Rect or flips modes!
                let allow_secondary = self.secondary_edit_allows(tool)
                    && !(tool == AnnotationToolKind::Mosaic && !self.tool_style.mosaic_is_rect);
                if allow_secondary {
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
                        self.sync_tool_style_from_item(target_id);
                        if tool == AnnotationToolKind::Text && !mods.alt {
                            self.editing_text_id = Some(target_id);
                            self.text_cursor_utf16 =
                                self.editing_text_utf16_len(target_id).unwrap_or(0);
                            self.text_anchor_utf16 = None;
                            self.text_caret_visible = true;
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
                    let bg_opt = (self.tool_style.text_has_background
                        || self.tool_style.text_callout_enabled)
                        .then_some(core_types::annotation::TextBackground {
                            color: RgbaColor::rgba(20, 22, 28, 225),
                            opacity: self.tool_style.text_bg_opacity,
                            corner_radius: 6.0,
                            padding: 6.0,
                        });
                    let callout_tip = self
                        .tool_style
                        .text_callout_enabled
                        .then_some(PointF::new(local.x - 24.0, local.y + 38.0));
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
                        background: bg_opt,
                        callout_tip,
                        rotation_deg: 0.0,
                        scale: 1.0,
                        wrap_mode: self.tool_style.text_wrap_mode,
                    };
                    let id = self.scene.push(AnnotationKind::Text(text_item));
                    self.scene.selected_id = Some(id);
                    self.editing_text_id = Some(id);
                    self.text_cursor_utf16 = 0;
                    self.text_anchor_utf16 = None;
                    self.text_caret_visible = true;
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

                self.scene.selected_id = None;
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
        let prev_pt = self.cursor_pos;
        self.cursor_pos = pt;
        let sel = self.selection_rect();

        // Transition PendingHoverOrCreate into CreatingRect once cursor moves >= 4px
        if let DragMode::PendingHoverOrCreate { anchor, .. } = self.drag {
            if (pt.x - anchor.x).abs() >= 4 || (pt.y - anchor.y).abs() >= 4 {
                self.drag = DragMode::CreatingRect { anchor };
            } else {
                return true;
            }
        }

        // Update hovered resize handle & hovered secondary-editable annotation when idle
        if matches!(self.drag, DragMode::None) {
            if !sel.is_empty() && self.tool_style.active_tool.is_none() && self.region.mode == CaptureShapeMode::Rectangle {
                self.hovered_resize_handle = hit_test_rect_handles(
                    sel,
                    pt,
                    9,
                    self.config.appearance.anchor_mode,
                )
                .filter(|&h| h != ResizeHandle::Move);
            } else {
                self.hovered_resize_handle = None;
            }
            if !sel.is_empty()
                && !self.toolbar_layout.contains_point(pt)
                && self.tool_style.active_tool.is_some_and(|t| {
                    self.secondary_edit_allows(t)
                        && !(t == AnnotationToolKind::Mosaic && !self.tool_style.mosaic_is_rect)
                })
            {
                let local = PointF::new((pt.x - sel.x) as f32, (pt.y - sel.y) as f32);
                let filter = match self.config.annotation.secondary_edit_mode {
                    SecondaryEditMode::TextOnly => Some(AnnotationToolKind::Text),
                    _ => self.tool_style.active_tool,
                };
                self.hovered_annotation_id = self.scene.hit_test(local, 6.0, filter);
            } else {
                self.hovered_annotation_id = None;
            }
        } else {
            self.hovered_resize_handle = None;
            self.hovered_annotation_id = None;
        }

        match &mut self.drag {
            DragMode::None => {
                let _ = self.update_hover_detection_with_host(pt, host, throttle_uia);
                true
            }
            DragMode::PendingHoverOrCreate { .. } => true,
            DragMode::CreatingRect { anchor } => {
                if self.space_held && !sel.is_empty() {
                    // Space+Drag move-in-flight: slide both selection & anchor seamlessly!
                    let ref_pt = self.space_drag_last_pt.unwrap_or(prev_pt);
                    let dx = pt.x - ref_pt.x;
                    let dy = pt.y - ref_pt.y;
                    *anchor = anchor.offset(dx, dy);
                    self.space_drag_last_pt = Some(pt);
                    if self.region.mode == CaptureShapeMode::Rectangle {
                        self.set_rect_selection(sel.translate(dx, dy));
                    }
                    return true;
                }
                self.space_drag_last_pt = None;
                let anchor = *anchor;
                let mut r = if mods.alt {
                    // Alt+Drag symmetric center-scale around anchor!
                    let mut hw = (pt.x - anchor.x).abs().max(1);
                    let mut hh = (pt.y - anchor.y).abs().max(1);
                    if mods.shift {
                        let s = hw.max(hh);
                        hw = s;
                        hh = s;
                    }
                    PhysicalRect::new(anchor.x - hw, anchor.y - hh, (hw * 2) as u32, (hh * 2) as u32)
                } else {
                    let mut rect = PhysicalRect::from_points(anchor, pt);
                    if mods.shift {
                        let s = rect.width.max(rect.height).max(1);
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
                        rect = PhysicalRect::new(x, y, s, s);
                    }
                    rect
                };
                if r.width == 0 {
                    r.width = 1;
                }
                if r.height == 0 {
                    r.height = 1;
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
                if self.space_held && !sel.is_empty() {
                    // Space+Drag move-in-flight while resizing: zero jump on release!
                    let ref_pt = self.space_drag_last_pt.unwrap_or(prev_pt);
                    let dx = pt.x - ref_pt.x;
                    let dy = pt.y - ref_pt.y;
                    *start_cursor = start_cursor.offset(dx, dy);
                    *start_rect = start_rect.translate(dx, dy);
                    self.space_drag_last_pt = Some(pt);
                    self.set_rect_selection(sel.translate(dx, dy));
                    return true;
                }
                self.space_drag_last_pt = None;
                let dx = pt.x - start_cursor.x;
                let dy = pt.y - start_cursor.y;
                let aspect = if mods.shift {
                    Some((start_rect.width as f64) / (start_rect.height.max(1) as f64))
                } else {
                    None
                };
                let resized =
                    resize_rect_with_handle(*start_rect, *handle, dx, dy, aspect, mods.alt, 4);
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
                let mosaic_is_rect = self.tool_style.mosaic_is_rect;
                let eraser_is_rect = self.tool_style.eraser_is_rect;
                let constrained = apply_shift_draw_constraint(
                    tool,
                    start,
                    local,
                    mods.shift,
                    self.config.annotation.pencil_shift_snap,
                    self.config.annotation.highlighter_angle_mode,
                    mosaic_is_rect,
                    eraser_is_rect,
                );
                *current_local = constrained;
                let is_freehand_brush = matches!(tool, AnnotationToolKind::Pencil)
                    || (tool == AnnotationToolKind::Mosaic && !mosaic_is_rect)
                    || (tool == AnnotationToolKind::Eraser && !eraser_is_rect);
                if is_freehand_brush {
                    if mods.shift {
                        points.clear();
                        points.push(start);
                        points.push(constrained);
                    } else if points.last().is_none_or(|p| p.distance_to(constrained) >= 2.0) {
                        // Stage-1 Ink EMA tremor damping for silky freehand Pencil strokes
                        let pushed = if tool == AnnotationToolKind::Pencil
                            && self.tool_style.pencil_smoothed
                        {
                            if let Some(&prev) = points.last() {
                                smooth_ink_ema(prev, constrained)
                            } else {
                                constrained
                            }
                        } else {
                            constrained
                        };
                        points.push(pushed);
                    }
                }
                // Update proximity auto-dodge immediately when drawing near an inside-docked toolbar
                let tgt_dodge = self.target_toolbar_dodge_alpha();
                if tgt_dodge < 0.5 && self.toolbar_dodge_alpha > 0.5 {
                    self.toolbar_dodge_alpha = 0.18;
                } else if tgt_dodge > 0.5 && self.toolbar_dodge_alpha < 0.5 {
                    self.toolbar_dodge_alpha = 1.0;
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
            DragMode::AdjustingCorner { id, .. } => {
                if let Some(item) = self.scene.items.iter_mut().find(|item| item.id == *id)
                    && let AnnotationKind::Geometry(g) = &mut item.kind
                    && let GeometryShape::Rectangle { corner_radius } = &mut g.shape
                {
                    let max = g.bounds.width.min(g.bounds.height) * 0.5;
                    *corner_radius = ((pt.x - sel.x) as f32 - g.bounds.x - 14.0).clamp(0.0, max);
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                }
                true
            }
            DragMode::ResizingAnnotation {
                id,
                handle,
                start_local,
                orig_bounds,
                orig_scale,
                ..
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
                ..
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
            DragMode::DraggingArrowHandle { id, kind, .. } => {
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
            DragMode::DraggingSerialArrowTip { id, .. } => {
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
            DragMode::DraggingMagnifierSource { id, last_local, .. } => {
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
            DragMode::DraggingMagnifierLens { id, last_local, .. } => {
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
            DragMode::AdjustingCorner { id, orig_snapshot } => {
                if let Some(item) = self.scene.items.iter_mut().find(|item| item.id == id)
                    && *item != orig_snapshot
                {
                    let edited = std::mem::replace(item, orig_snapshot);
                    self.scene.update_item(id, |item| *item = edited);
                    self.sync_tool_style_from_item(id);
                }
                self.recompute_toolbar();
                true
            }
            DragMode::PendingHoverOrCreate { hover_rect, .. } => {
                self.set_rect_selection(hover_rect);
                self.selected_from_hover = true;
                self.hover_suppress_origin = None;
                self.on_selection_ready(host, monitor_frames);
                true
            }
            DragMode::DrawingAnnotation {
                tool,
                start_local,
                current_local,
                mut points,
            } => {
                if tool == AnnotationToolKind::AutoMosaic {
                    let rect = RectF::from_points(start_local, current_local);
                    if rect.width >= 3.0 && rect.height >= 3.0 {
                        self.append_manual_auto_mosaic_box(rect);
                    }
                    self.recompute_toolbar();
                    return true;
                }
                let mosaic_is_rect = self.tool_style.mosaic_is_rect;
                let eraser_is_rect = self.tool_style.eraser_is_rect;
                let final_end = apply_shift_draw_constraint(
                    tool,
                    start_local,
                    current_local,
                    mods.shift,
                    self.config.annotation.pencil_shift_snap,
                    self.config.annotation.highlighter_angle_mode,
                    mosaic_is_rect,
                    eraser_is_rect,
                );
                // Append exact release cursor pixel so freehand strokes terminate precisely under cursor!
                let is_freehand_brush = matches!(tool, AnnotationToolKind::Pencil)
                    || (tool == AnnotationToolKind::Mosaic && !mosaic_is_rect)
                    || (tool == AnnotationToolKind::Eraser && !eraser_is_rect);
                if is_freehand_brush && points.last().is_none_or(|p| p.distance_to(final_end) > 0.5)
                {
                    points.push(final_end);
                }
                // Stage-3 Ink Commit: RDP simplification on Pencil strokes removes 60-75% redundant points!
                let committed_pts = if tool == AnnotationToolKind::Pencil && self.tool_style.pencil_smoothed {
                    rdp_simplify(&points, 0.75)
                } else {
                    points
                };
                if let Some(kind) =
                    self.build_annotation_from_drag(tool, start_local, final_end, committed_pts)
                {
                    let is_smart_erase = matches!(
                        &kind,
                        AnnotationKind::Mosaic(m) if matches!(m.effect, MosaicEffect::SmartErase)
                    );
                    let id = self.scene.push(kind);
                    let is_editable = self
                        .scene
                        .items
                        .last()
                        .is_some_and(|it| it.id == id && it.is_secondary_editable());
                    self.scene.selected_id = is_editable.then_some(id);
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                    if is_smart_erase {
                        self.pending_smart_erase_ids.push(id);
                    }
                }
                // Let `step_animations` smoothly fade `toolbar_dodge_alpha` back to 1.0 (~120ms)
                // instead of snapping abruptly, so rapid consecutive strokes pass cleanly underneath!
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
                self.on_selection_ready(host, monitor_frames);
                true
            }
            DragMode::CreatingRect { anchor } => {
                if self.region.mode == CaptureShapeMode::Rectangle
                    && (pt.x - anchor.x).abs() < 2
                    && (pt.y - anchor.y).abs() < 2
                {
                    self.clear_selection_for_reselect(pt);
                    return true;
                }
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
                self.hover_suppress_origin = None;
                self.recompute_toolbar();
                self.on_selection_ready(host, monitor_frames);
                true
            }
            DragMode::MovingAnnotation { id, .. }
            | DragMode::ResizingAnnotation { id, .. }
            | DragMode::RotatingAnnotation { id, .. } => {
                let is_smart_erase = self.scene.items.iter().any(|it| {
                    it.id == id
                        && matches!(
                            &it.kind,
                            AnnotationKind::Mosaic(m) if matches!(m.effect, MosaicEffect::SmartErase)
                        )
                });
                if is_smart_erase && !self.pending_smart_erase_ids.contains(&id) {
                    self.pending_smart_erase_ids.push(id);
                }
                self.recompute_toolbar();
                true
            }
            DragMode::None => false,
            _ => {
                self.recompute_toolbar();
                self.on_selection_ready(host, monitor_frames);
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
        host: &mut dyn OverlayHost,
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

        // 4. Confirm the selection or the hovered UI element.
        if self.tool_style.active_tool.is_none() {
            let action = host.confirmation_action().unwrap_or(self.config.screenshot.double_click_action);
            if !sel.is_empty() && sel.contains(pt) {
                self.finalize_action_with_frames(action, None, None, monitor_frames);
                return true;
            }
            if sel.is_empty() {
                if let Some(hr) = self.hover_rect.filter(|r| r.contains(pt)) {
                    self.set_rect_selection(hr);
                    self.finalize_action_with_frames(action, None, None, monitor_frames);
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

    pub fn would_right_click_cancel(&self) -> bool {
        if self.is_inline_text_editing()
            || !self.active_polyline_verts.is_empty()
            || !self.active_ann_polyline_verts.is_empty()
            || !matches!(self.drag, DragMode::None)
            || self.tool_style.active_tool.is_some()
        {
            return false;
        }
        if !self.fixed_editor_mode
            && (!self.region.is_empty() || !self.selection_rect().is_empty())
        {
            return false;
        }
        true
    }

    pub fn clear_selection_for_reselect(&mut self, pt: PhysicalPoint) {
        self.region = CaptureRegion {
            mode: self.region.mode,
            ops: Vec::new(),
            corner_radius: self.corner_radius,
        };
        self.region_bool_op = RegionBoolOp::Add;
        self.selected_from_hover = false;
        self.region_history_idx = None;
        self.shot_history_idx = None;
        self.history_base_override = None;
        self.history_origin_rect = None;
        self.hovered_resize_handle = None;
        self.hovered_annotation_id = None;
        self.pending_close_confirm = false;
        self.qr_banner_visible = false;
        self.detected_barcodes.clear();
        self.last_qr_scanned_rect = PhysicalRect::default();
        self.auto_mosaic_scanned_rect = PhysicalRect::default();
        self.pending_smart_erase_ids.clear();
        self.wheel_undo_coalesce_at = None;
        self.wheel_undo_coalesce_id = None;
        self.pending_qr_show_empty = false;
        self.qr_scan_seq = self.qr_scan_seq.wrapping_add(1);
        self.space_drag_last_pt = None;
        self.toolbar_dodge_alpha = 1.0;

        self.scene.clear_all();
        if self.config.annotation.auto_add_watermark {
            self.sync_live_watermark_item();
        }
        self.scene_rev = self.scene_rev.wrapping_add(1);

        self.hover_rect = None;
        self.visual_hover_rect = None;
        self.hover_hierarchy.clear();
        self.hover_hierarchy_depth = 0;
        self.hover_suppress_origin = Some(pt);
        self.last_uia_query_at = None;

        self.recompute_qr_banner_layout();
        self.recompute_toolbar();
    }

    pub fn abort_active_drag(&mut self, pt: PhysicalPoint) {
        let prev = std::mem::replace(&mut self.drag, DragMode::None);
        match prev {
            DragMode::None => {}
            DragMode::PendingHoverOrCreate { .. }
            | DragMode::CreatingRect { .. }
            | DragMode::CreatingFreehand { .. } => {
                self.space_drag_last_pt = None;
                let sel = self.selection_rect();
                if self.region.mode == CaptureShapeMode::Rectangle
                    || self.region.ops.is_empty()
                    || (sel.width <= 1 && sel.height <= 1)
                {
                    self.clear_selection_for_reselect(pt);
                } else {
                    self.recompute_toolbar();
                }
            }
            DragMode::MovingSelection { start_rect, .. }
            | DragMode::ResizingSelection { start_rect, .. } => {
                self.set_rect_selection(start_rect);
                self.space_drag_last_pt = None;
            }
            DragMode::DrawingAnnotation { .. } => {
                self.toolbar_dodge_alpha = 1.0;
            }
            DragMode::MovingAnnotation {
                id, orig_snapshot, ..
            }
            | DragMode::AdjustingCorner { id, orig_snapshot }
            | DragMode::ResizingAnnotation {
                id, orig_snapshot, ..
            }
            | DragMode::RotatingAnnotation {
                id, orig_snapshot, ..
            }
            | DragMode::DraggingArrowHandle {
                id, orig_snapshot, ..
            }
            | DragMode::DraggingSerialArrowTip {
                id, orig_snapshot, ..
            }
            | DragMode::DraggingMagnifierSource {
                id, orig_snapshot, ..
            }
            | DragMode::DraggingMagnifierLens {
                id, orig_snapshot, ..
            } => {
                if let Some(it) = self.scene.items.iter_mut().find(|it| it.id == id) {
                    *it = orig_snapshot;
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                }
                self.toolbar_dodge_alpha = 1.0;
                self.recompute_toolbar();
            }
        }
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
        // 1. Inline text / dims / watermark / comment / serial-note editing active
        if self.is_inline_text_editing() {
            return self.commit_all_inline_edits();
        }
        // 2. Right-click closes Polyline capture (>= 3 verts) or clears (< 3 verts)
        if !self.active_polyline_verts.is_empty() {
            if self.active_polyline_verts.len() >= 3 {
                self.finish_capture_polyline();
            } else {
                self.active_polyline_verts.clear();
            }
            return true;
        }
        // 3. Right-click closes Polyline annotation (>= 2 verts) or clears
        if !self.active_ann_polyline_verts.is_empty() {
            if self.active_ann_polyline_verts.len() >= 2 {
                self.finish_annotation_polyline();
            } else {
                self.active_ann_polyline_verts.clear();
            }
            return true;
        }
        // 4. Active drag in progress
        if !matches!(self.drag, DragMode::None) {
            self.abort_active_drag(pt);
            return true;
        }

        // 5. Right-click quick-annotate UI element (`P0-01`) when an area annotation tool is active,
        //    otherwise deselect active annotation tool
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

        // 6. Active capture selection in screenshot capture mode -> clear selection for re-select
        if !self.fixed_editor_mode
            && (!self.region.is_empty() || !self.selection_rect().is_empty())
        {
            self.clear_selection_for_reselect(pt);
            return true;
        }

        // 7. Empty state (or fixed-canvas editor with no drag/tool/inline-edit/polyline) -> cancel
        self.cancelled = true;
        true
    }

    /// Accumulate raw Win32 `WM_MOUSEWHEEL` deltas (`120` = 1 notched detent) so BOTH notched
    /// mice AND Windows Precision Touchpads / free-spin wheels (`±15..±60`) work smoothly!
    pub fn handle_raw_wheel_delta(
        &mut self,
        raw_delta: i32,
        mods: KeyMods,
        host: &mut dyn OverlayHost,
    ) -> bool {
        if raw_delta == 0 {
            return false;
        }
        let now = Instant::now();
        if self
            .wheel_accum_at
            .is_some_and(|t| now.saturating_duration_since(t) > Duration::from_millis(300))
            || (self.wheel_accum != 0 && self.wheel_accum.signum() != raw_delta.signum())
        {
            self.wheel_accum = 0;
        }
        self.wheel_accum = self.wheel_accum.saturating_add(raw_delta);
        self.wheel_accum_at = Some(now);
        let steps = self.wheel_accum / 120;
        if steps != 0 {
            self.wheel_accum -= steps * 120;
            return self.handle_mouse_wheel_with_host(steps, mods, host);
        }
        false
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

        // 1. Wheel over InfoBar corner-radius or frame-effect chip adjusts smoothly + pops HUD pill!
        if self.toolbar_layout.info_bar_visible && self.toolbar_layout.info_bar.contains(self.cursor_pos)
        {
            if let Some(cmd) = self.toolbar_layout.hit_test(self.cursor_pos) {
                match cmd {
                    ToolbarCommand::CycleCornerRadius => {
                        let d = (delta_steps * 2).clamp(-20, 20) as i8;
                        self.execute_toolbar_command(ToolbarCommand::AdjustCornerRadius(d));
                        self.show_wheel_hud(WheelHudReading {
                            label: "圆角",
                            value_text: format!("{} px", self.corner_radius),
                            progress: self.corner_radius as f32 / 100.0,
                            is_opacity_mode: false,
                        });
                        return true;
                    }
                    ToolbarCommand::CycleFrameEffect => {
                        let d = delta_steps.signum() as i8;
                        self.execute_toolbar_command(ToolbarCommand::AdjustFrameEffect(d));
                        if let Some(fx) = self.frame_effect {
                            let reading = match fx {
                                CaptureFrameEffect::Shadow { strength, .. } => WheelHudReading {
                                    label: "阴影",
                                    value_text: format!("{strength}%"),
                                    progress: (strength as f32 - 10.0) / 90.0,
                                    is_opacity_mode: false,
                                },
                                CaptureFrameEffect::Border { width, .. } => WheelHudReading {
                                    label: "边框",
                                    value_text: format!("{width} px"),
                                    progress: (width as f32 - 1.0) / 19.0,
                                    is_opacity_mode: false,
                                },
                            };
                            self.show_wheel_hud(reading);
                        }
                        return true;
                    }
                    _ => {}
                }
            }
        }

        // 2. Active annotation tool OR selected annotation live wheel editing (Full 13-Tool Matrix!)
        let selected_item_tool = self.scene.selected_id.and_then(|sel_id| {
            self.scene
                .items
                .iter()
                .find(|it| it.id == sel_id && it.visible && it.is_secondary_editable())
                .map(|it| it.tool_kind())
        });
        let selected_is_mosaic_rect = self.scene.selected_id.is_some_and(|sel_id| {
            self.scene.items.iter().any(|it| {
                it.id == sel_id
                    && it.visible
                    && matches!(
                        &it.kind,
                        AnnotationKind::Mosaic(m) if matches!(m.region, MosaicRegion::Rect { .. })
                    )
            })
        });
        if let Some(effective_tool) = selected_item_tool.or(self.tool_style.active_tool) {
            if !self.config.annotation.disable_wheel_param_adjust {
                let saved_active = self.tool_style.active_tool;
                let saved_mosaic_rect = self.tool_style.mosaic_is_rect;
                self.tool_style.active_tool = Some(effective_tool);
                if selected_is_mosaic_rect {
                    self.tool_style.mosaic_is_rect = true;
                }

                let reading = if effective_tool == AnnotationToolKind::SerialNumber && mods.ctrl {
                    // Serial Number Ctrl+Wheel: adjusts next sequence number (and selected serial badge with coalesced Undo!)
                    let mut display_num = (self.scene.next_serial as i32 + delta_steps).clamp(0, 999) as u32;
                    self.scene.next_serial = display_num;
                    if let Some(sel_id) = self.scene.selected_id {
                        let is_sn = self.scene.items.iter().any(|it| {
                            it.id == sel_id && matches!(it.kind, AnnotationKind::SerialNumber(_))
                        });
                        if is_sn {
                            let now = Instant::now();
                            let need_checkpoint = self.wheel_undo_coalesce_id != Some(sel_id)
                                || self.wheel_undo_coalesce_at.is_none_or(|t| {
                                    now.saturating_duration_since(t) > Duration::from_millis(400)
                                });
                            let mut new_sn_num = None;
                            if need_checkpoint {
                                let _ = self.scene.update_item(sel_id, |it| {
                                    if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                                        sn.number =
                                            (sn.number as i32 + delta_steps).clamp(0, 999) as u32;
                                        new_sn_num = Some(sn.number);
                                    }
                                });
                                self.wheel_undo_coalesce_id = Some(sel_id);
                                self.wheel_undo_coalesce_at = Some(now);
                            } else if let Some(it) =
                                self.scene.items.iter_mut().find(|it| it.id == sel_id)
                            {
                                if let AnnotationKind::SerialNumber(ref mut sn) = it.kind {
                                    sn.number =
                                        (sn.number as i32 + delta_steps).clamp(0, 999) as u32;
                                    new_sn_num = Some(sn.number);
                                }
                                self.wheel_undo_coalesce_at = Some(now);
                            }
                            if let Some(n) = new_sn_num {
                                display_num = n;
                                self.scene.next_serial = n.saturating_add(1);
                                self.scene_rev = self.scene_rev.wrapping_add(1);
                            }
                        }
                    }
                    let label_num =
                        format_serial_number(display_num, self.tool_style.serial_format);
                    WheelHudReading {
                        label: "序号",
                        value_text: format!("序号 {label_num}"),
                        progress: (display_num.min(20) as f32) / 20.0,
                        is_opacity_mode: false,
                    }
                } else if mods.ctrl {
                    let r = self.tool_style.adjust_secondary_param_hud(delta_steps);
                    self.sync_selected_annotation_live(true);
                    r
                } else if mods.shift {
                    let r = self
                        .tool_style
                        .adjust_tertiary_param_hud(delta_steps)
                        .unwrap_or_else(|| self.tool_style.adjust_primary_param_hud(delta_steps));
                    self.sync_selected_annotation_live(true);
                    r
                } else {
                    let r = self.tool_style.adjust_primary_param_hud(delta_steps);
                    self.sync_selected_annotation_live(true);
                    r
                };

                if effective_tool == AnnotationToolKind::Watermark {
                    self.sync_live_watermark_item();
                } else if effective_tool == AnnotationToolKind::AutoMosaic {
                    self.sync_live_auto_mosaic_style();
                } else if effective_tool == AnnotationToolKind::Text {
                    self.sync_live_text_style();
                }

                self.tool_style.active_tool = saved_active;
                if selected_is_mosaic_rect && saved_active != Some(AnnotationToolKind::Mosaic) {
                    self.tool_style.mosaic_is_rect = saved_mosaic_rect;
                }
                self.show_wheel_hud(reading);
                self.recompute_toolbar();
                return true;
            }
        }

        // 3. Alt held (magnifier loupe forced open, no active tool) -> smooth wheel zoom for Magnifier Loupe!
        if self.alt_held && self.should_show_magnifier() {
            let z0 = self.config.screenshot.magnifier.zoom_factor as i32;
            let step = if z0 < 12 { 1 } else if z0 < 30 { 2 } else { 5 };
            let next_z = (z0 + delta_steps * step).clamp(1, 100) as u8;
            self.config.screenshot.magnifier.zoom_factor = next_z;
            self.show_wheel_hud(WheelHudReading {
                label: "放大镜",
                value_text: format!("{next_z}×"),
                progress: (next_z as f32 - 1.0) / 99.0,
                is_opacity_mode: false,
            });
            return true;
        }

        // 4. UI Element hierarchy traversal (`P0-01`) when wheel_action == SwitchElementHierarchy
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

        // 5. Uniformly grow/shrink selection when wheeling over selection
        if !sel.is_empty() && sel.contains(self.cursor_pos) {
            let grown = sel.inflate(delta_steps * 4);
            self.set_rect_selection(grown);
            return true;
        }
        false
    }

    fn editing_text_utf16_len(&self, id: u64) -> Option<usize> {
        self.scene.items.iter().find(|it| it.id == id).and_then(|it| match &it.kind {
            AnnotationKind::Text(t) => Some(t.text.encode_utf16().count()),
            _ => None,
        })
    }

    fn extract_selected_inline_text(&mut self, id: u64, cut: bool) -> Option<String> {
        let anchor = self.text_anchor_utf16?;
        let item = self.scene.items.iter_mut().find(|it| it.id == id)?;
        let AnnotationKind::Text(ref mut t) = item.kind else {
            return None;
        };
        let mut u16_buf: Vec<u16> = t.text.encode_utf16().collect();
        let c = self.text_cursor_utf16.min(u16_buf.len());
        let a = anchor.min(u16_buf.len());
        let (s0, s1) = (a.min(c), a.max(c));
        if s1 <= s0 {
            return None;
        }
        let extracted = String::from_utf16_lossy(&u16_buf[s0..s1]);
        if cut {
            u16_buf.drain(s0..s1);
            t.text = String::from_utf16_lossy(&u16_buf);
            self.text_cursor_utf16 = s0;
            self.text_anchor_utf16 = None;
            self.text_caret_visible = true;
            self.scene_rev = self.scene_rev.wrapping_add(1);
        }
        Some(extracted)
    }

    fn handle_inline_text_nav_key(&mut self, id: u64, vk: u16, mods: KeyMods) -> bool {
        let Some(item) = self.scene.items.iter_mut().find(|it| it.id == id) else {
            return false;
        };
        let AnnotationKind::Text(ref mut t) = item.kind else {
            return false;
        };
        let mut u16_buf: Vec<u16> = t.text.encode_utf16().collect();
        let len = u16_buf.len();
        let cur = self.text_cursor_utf16.min(len);

        if vk == VK_DELETE.0 {
            if let Some(a) = self.text_anchor_utf16 {
                let (s0, s1) = (a.min(cur).min(len), a.max(cur).min(len));
                if s1 > s0 {
                    u16_buf.drain(s0..s1);
                    t.text = String::from_utf16_lossy(&u16_buf);
                    self.text_cursor_utf16 = s0;
                    self.text_anchor_utf16 = None;
                    self.text_caret_visible = true;
                    self.scene_rev = self.scene_rev.wrapping_add(1);
                    return true;
                }
            }
            if cur < len {
                let del_end = if cur + 1 < len
                    && (0xD800..=0xDBFF).contains(&u16_buf[cur])
                    && (0xDC00..=0xDFFF).contains(&u16_buf[cur + 1])
                {
                    cur + 2
                } else {
                    cur + 1
                };
                u16_buf.drain(cur..del_end);
                t.text = String::from_utf16_lossy(&u16_buf);
                self.text_caret_visible = true;
                self.scene_rev = self.scene_rev.wrapping_add(1);
                return true;
            }
            return false;
        }

        let next_pos = match vk {
            x if x == VK_LEFT.0 => {
                if cur == 0 {
                    0
                } else if cur >= 2
                    && (0xDC00..=0xDFFF).contains(&u16_buf[cur - 1])
                    && (0xD800..=0xDBFF).contains(&u16_buf[cur - 2])
                {
                    cur - 2
                } else {
                    cur - 1
                }
            }
            x if x == VK_RIGHT.0 => {
                if cur >= len {
                    len
                } else if cur + 1 < len
                    && (0xD800..=0xDBFF).contains(&u16_buf[cur])
                    && (0xDC00..=0xDFFF).contains(&u16_buf[cur + 1])
                {
                    cur + 2
                } else {
                    cur + 1
                }
            }
            x if x == VK_HOME.0 => 0,
            x if x == VK_END.0 => len,
            _ => cur,
        };
        if mods.shift {
            if self.text_anchor_utf16.is_none() {
                self.text_anchor_utf16 = Some(cur);
            }
        } else {
            self.text_anchor_utf16 = None;
        }
        self.text_cursor_utf16 = next_pos;
        self.text_caret_visible = true;
        true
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

    fn corner_handle(&self, geometry: &GeometryAnnotation) -> Option<PointF> {
        let GeometryShape::Rectangle { corner_radius } = geometry.shape else {
            return None;
        };
        let bounds = geometry.bounds;
        let policy = self.config.annotation.geometry_corner_handle;
        if policy == HandleDisplayPolicy::Hidden || bounds.width < 56.0 || bounds.height < 36.0 {
            return None;
        }
        let selection = self.selection_rect();
        let cursor = PointF::new(
            (self.cursor_pos.x - selection.x) as f32,
            (self.cursor_pos.y - selection.y) as f32,
        );
        if policy == HandleDisplayPolicy::OnHover && !bounds.contains(cursor)
            && !matches!(self.drag, DragMode::AdjustingCorner { .. })
        {
            return None;
        }
        let radius = corner_radius.clamp(0.0, bounds.width.min(bounds.height) * 0.5);
        Some(PointF::new(bounds.x + 14.0 + radius, bounds.y + 14.0))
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
                if self.corner_handle(g).is_some_and(|point| near(point, 7.0)) {
                    return Some((sel_id, SecondaryChromeHit::CornerRadius));
                }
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
            SecondaryChromeHit::CornerRadius => {
                if let Some(item) = self.scene.items.iter().find(|item| item.id == sel_id) {
                    self.drag = DragMode::AdjustingCorner { id: sel_id, orig_snapshot: item.clone() };
                    return true;
                }
                false
            }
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
                if let Some(orig) = self.scene.items.iter().find(|it| it.id == sel_id).cloned() {
                    self.drag = DragMode::DraggingSerialArrowTip {
                        id: sel_id,
                        orig_snapshot: orig,
                    };
                    return true;
                }
                false
            }
            SecondaryChromeHit::ArrowHandle(kind) => {
                if let Some(orig) = self.scene.items.iter().find(|it| it.id == sel_id).cloned() {
                    self.drag = DragMode::DraggingArrowHandle {
                        id: sel_id,
                        kind,
                        orig_snapshot: orig,
                    };
                    return true;
                }
                false
            }
            SecondaryChromeHit::MagnifierSource => {
                if let Some(orig) = self.scene.items.iter().find(|it| it.id == sel_id).cloned() {
                    self.drag = DragMode::DraggingMagnifierSource {
                        id: sel_id,
                        last_local: local,
                        orig_snapshot: orig,
                    };
                    return true;
                }
                false
            }
            SecondaryChromeHit::MagnifierLens => {
                if let Some(orig) = self.scene.items.iter().find(|it| it.id == sel_id).cloned() {
                    self.drag = DragMode::DraggingMagnifierLens {
                        id: sel_id,
                        last_local: local,
                        orig_snapshot: orig,
                    };
                    return true;
                }
                false
            }
            SecondaryChromeHit::Resize(handle) => {
                if let Some(it) = self.scene.items.iter().find(|it| it.id == sel_id) {
                    let orig_bounds = it.bounding_box();
                    let orig_scale = match &it.kind {
                        AnnotationKind::Text(t) => t.scale,
                        _ => 1.0,
                    };
                    let orig_snapshot = it.clone();
                    self.drag = DragMode::ResizingAnnotation {
                        id: sel_id,
                        handle,
                        start_local: local,
                        orig_bounds,
                        orig_scale,
                        orig_snapshot,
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
                    let orig_snapshot = it.clone();
                    self.drag = DragMode::RotatingAnnotation {
                        id: sel_id,
                        center,
                        start_angle_deg: start_angle,
                        orig_rotation_deg: orig_rot,
                        orig_snapshot,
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
            AnnotationToolKind::Mosaic => {
                if s.mosaic_is_rect && (rect.width < 2.0 || rect.height < 2.0) {
                    return None;
                }
                Some(AnnotationKind::Mosaic(MosaicAnnotation {
                    region: if s.mosaic_is_rect {
                        MosaicRegion::Rect {
                            bounds: rect,
                            corner_radius: s.mosaic_corner_radius,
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
                }))
            }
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
                    border: s
                        .spotlight_has_border
                        .then_some((s.spotlight_border_width.max(1.0), col)),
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
                        border_width: s.magnifier_border_width,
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

    /// Fast O(1) check whether an active annotation drag preview exists (ZERO `Vec<PointF>` cloning!).
    #[inline]
    pub fn has_active_draw_preview(&self) -> bool {
        matches!(self.drag, DragMode::DrawingAnnotation { .. })
    }

    /// True when the active drag records every intermediate cursor sample (multi-point freehand strokes).
    #[inline]
    pub fn is_freehand_stroke_drag(&self) -> bool {
        match self.drag {
            DragMode::CreatingFreehand { .. } => true,
            DragMode::DrawingAnnotation {
                tool: AnnotationToolKind::Pencil,
                ..
            } => true,
            DragMode::DrawingAnnotation {
                tool: AnnotationToolKind::Mosaic,
                ..
            } => !self.tool_style.mosaic_is_rect,
            DragMode::DrawingAnnotation {
                tool: AnnotationToolKind::Eraser,
                ..
            } => !self.tool_style.eraser_is_rect,
            _ => false,
        }
    }

    /// Zero-copy borrowed preview for the live GPU renderer: borrows `&[PointF]` directly from
    /// `DragMode::DrawingAnnotation` with ZERO `Vec<PointF>` heap cloning AND connects directly to
    /// the exact `current_local` cursor pixel (zero EMA tip lag!).
    pub fn live_preview_ref(&self) -> Option<LivePreviewRef<'_>> {
        let DragMode::DrawingAnnotation {
            tool,
            start_local,
            current_local,
            points,
        } = &self.drag
        else {
            return None;
        };
        let s = &self.tool_style;
        let col = s.current_color();
        match *tool {
            AnnotationToolKind::Pencil => Some(LivePreviewRef::Pencil {
                points: points.as_slice(),
                live_tip: *current_local,
                smoothed: s.pencil_smoothed,
                dash: s.dash,
                stroke_width: s.stroke_width,
                color: col,
                opacity: s.opacity,
            }),
            AnnotationToolKind::Polyline => {
                if points.is_empty() {
                    return None;
                }
                Some(LivePreviewRef::Polyline {
                    points: points.as_slice(),
                    live_tip: *current_local,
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
                })
            }
            AnnotationToolKind::Mosaic if !s.mosaic_is_rect => Some(LivePreviewRef::MosaicBrush {
                points: points.as_slice(),
                live_tip: *current_local,
                width: s.mosaic_brush_width,
                effect: s.mosaic_effect,
                strength: s.mosaic_strength,
            }),
            AnnotationToolKind::Eraser if !s.eraser_is_rect => Some(LivePreviewRef::EraserBrush {
                points: points.as_slice(),
                live_tip: *current_local,
                width: s.eraser_width,
            }),
            other => self
                .build_annotation_from_drag(other, *start_local, *current_local, Vec::new())
                .map(LivePreviewRef::Owned),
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

#[allow(clippy::too_many_arguments)]
fn apply_shift_draw_constraint(
    tool: AnnotationToolKind,
    start: PointF,
    end: PointF,
    shift: bool,
    pencil_snap: PencilSnapAngle,
    hl_angle: HighlighterAngleMode,
    mosaic_is_rect: bool,
    eraser_is_rect: bool,
) -> PointF {
    let constrain_square = |start: PointF, end: PointF| {
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        let side = dx.abs().max(dy.abs());
        PointF::new(
            start.x + if dx >= 0.0 { side } else { -side },
            start.y + if dy >= 0.0 { side } else { -side },
        )
    };
    match tool {
        AnnotationToolKind::Geometry if shift => constrain_square(start, end),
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
        AnnotationToolKind::Mosaic if shift => {
            if mosaic_is_rect {
                constrain_square(start, end)
            } else {
                snap_point_angle(start, end, 45.0)
            }
        }
        AnnotationToolKind::Eraser if shift => {
            if eraser_is_rect {
                constrain_square(start, end)
            } else {
                snap_point_angle(start, end, 45.0)
            }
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
    pub previous_tool: Option<AnnotationToolKind>,
    pub next_serial: Option<u32>,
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
    /// Per-monitor zero-alloc Direct2D 1.1 / DirectWrite resource cache (`MonitorRenderCache`).
    cache: MonitorRenderCache,
    swapchain: MonitorSwapChain,
    clock: FrameClock,
    stats: FrameStats,
    frame_index: usize,
    // Declared LAST so COM/D2D1/DComp/cache objects release strictly BEFORE DestroyWindow!
    hwnd_guard: HwndGuard,
}

#[derive(Default)]
struct CachedOverlayCursors {
    hand: Option<HCURSOR>,
    cross: Option<HCURSOR>,
    ibeam: Option<HCURSOR>,
    nwse: Option<HCURSOR>,
    nesw: Option<HCURSOR>,
    we: Option<HCURSOR>,
    ns: Option<HCURSOR>,
    all: Option<HCURSOR>,
}

impl CachedOverlayCursors {
    fn load() -> Self {
        unsafe {
            Self {
                hand: LoadCursorW(None, IDC_HAND).ok(),
                cross: LoadCursorW(None, IDC_CROSS).ok(),
                ibeam: LoadCursorW(None, IDC_IBEAM).ok(),
                nwse: LoadCursorW(None, IDC_SIZENWSE).ok(),
                nesw: LoadCursorW(None, IDC_SIZENESW).ok(),
                we: LoadCursorW(None, IDC_SIZEWE).ok(),
                ns: LoadCursorW(None, IDC_SIZENS).ok(),
                all: LoadCursorW(None, IDC_SIZEALL).ok(),
            }
        }
    }

    fn get(&self, kind: u8) -> Option<HCURSOR> {
        match kind {
            1 => self.hand,
            2 => self.ibeam,
            3 => self.nwse,
            4 => self.nesw,
            5 => self.we,
            6 => self.ns,
            7 => self.all,
            _ => self.cross,
        }
    }
}

struct ActiveModalSession<'a> {
    state: OverlayState,
    monitor_frames: Vec<(MonitorInfo, BgraFrame)>,
    monitor_bounds: Vec<PhysicalRect>,
    host: &'a mut dyn OverlayHost,
    windows: Vec<MonitorOverlayWindow>,
    d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    dirty: DirtyMonitorTracker,
    focus_hwnd: HWND,
    anim_timer_armed: bool,
    caret_timer_armed: bool,
    f5_timer_armed: bool,
    pending_input_sync: bool,
    last_f5_hold_refresh: Instant,
    prev_cursor_pos: PhysicalPoint,
    prev_hover_rect: Option<PhysicalRect>,
    prev_visual_hover_rect: Option<PhysicalRect>,
    prev_sel_rect: PhysicalRect,
    prev_toolbar_union: PhysicalRect,
    prev_qr_rect: PhysicalRect,
    prev_qr_visible: bool,
    prev_scene_rev: u64,
    prev_hud_active: bool,
    prev_confirm_banner: bool,
    prev_shortcut_hints: bool,
    cursors: CachedOverlayCursors,
    last_cursor_kind: u8,
    lbutton_down: bool,
    rbutton_down: bool,
    rbutton_pending_cancel: bool,
    completed_inpaint_patches: Arc<Mutex<Vec<(AnnotationId, D2D_RECT_F, RgbaFrame)>>>,
}

static REGISTER_CLASS_ONCE: Once = Once::new();
const OVERLAY_CLASS_NAME: &str = "SwiftPinCaptureOverlayWindow\0";

impl CaptureOverlay {
    /// Construct a new overlay controller (zero Win32/GPU resources created until [`Self::run_modal`]).
    pub fn new(config: &AppConfig) -> Self {
        Self {
            config: config.clone(),
            previous_tool: None,
            next_serial: None,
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
    /// wired to `host` for async UIA detection, `F5`/cursor monitor refresh, Auto-Mosaic privacy
    /// detection, zero-freeze async QR detection, and Screenshot/Region history recall.
    pub fn run_modal_with_host(
        &mut self,
        gpu: &mut GpuContext,
        desktop: &VirtualDesktop,
        monitor_frames: &[(MonitorInfo, BgraFrame)],
        initial_region: Option<CaptureRegion>,
        initial_scene: Option<AnnotationScene>,
        host: &mut dyn OverlayHost,
    ) -> Result<Option<OverlayOutcome>, RenderError> {
        gpu.last_overlay_report = None;
        let result = self.run_session(gpu, desktop, monitor_frames, initial_region, initial_scene, host);
        if let Err(err) = &result {
            let mut report = gpu.last_overlay_report.take().unwrap_or_else(|| report_header(gpu));
            report.push_str(&format!("截图窗口失败  {err}\n"));
            gpu.last_overlay_report = Some(report);
            // Release only after the session's windows and their COM objects have dropped.
            gpu.release_resources();
        }
        result
    }

    fn run_session(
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

        if monitor_frames.len() > MAX_OUTPUTS {
            return Err(RenderError::InvalidInput("Too many monitors for overlay".into()));
        }
        if initial_scene.is_some() {
            gpu.ensure_initialized()?; // Image and pin editors use synthetic monitor indices.
        } else {
            let region = initial_region.as_ref().map(CaptureRegion::bounding_box).unwrap_or_default();
            gpu.ensure_for_overlay(monitor_frames, region)?;
        }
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
        if !state.fixed_editor_mode {
            if self.config.annotation.remember_last_tool {
                state.pending_tool = self.previous_tool;
            }
            if self.config.annotation.serial_global_counter && let Some(next) = self.next_serial {
                state.scene.next_serial = next;
            }
        }
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                state.cursor_pos = PhysicalPoint::new(pt.x, pt.y);
            }
        }

        let owned_frames: Vec<(MonitorInfo, BgraFrame)> = monitor_frames.to_vec();
        let monitor_bounds: Vec<PhysicalRect> =
            owned_frames.iter().map(|(m, _)| m.bounds).collect();
        let init_cursor = state.cursor_pos;
        let init_sel = state.selection_rect();
        let init_tb = state.toolbar_layout.union_bounds();
        let init_scene_rev = state.scene_rev;

        let mut session = Box::new(ActiveModalSession {
            state,
            monitor_frames: owned_frames,
            monitor_bounds,
            host,
            windows: Vec::with_capacity(monitor_frames.len()),
            d2d_factory,
            dwrite_factory,
            dirty: DirtyMonitorTracker::new(),
            focus_hwnd: HWND::default(),
            anim_timer_armed: false,
            caret_timer_armed: false,
            f5_timer_armed: false,
            pending_input_sync: false,
            last_f5_hold_refresh: Instant::now(),
            prev_cursor_pos: init_cursor,
            prev_hover_rect: None,
            prev_visual_hover_rect: None,
            prev_sel_rect: init_sel,
            prev_toolbar_union: init_tb,
            prev_qr_rect: PhysicalRect::default(),
            prev_qr_visible: false,
            prev_scene_rev: init_scene_rev,
            prev_hud_active: false,
            prev_confirm_banner: false,
            prev_shortcut_hints: false,
            cursors: CachedOverlayCursors::load(),
            last_cursor_kind: 0,
            lbutton_down: false,
            rbutton_down: false,
            rbutton_pending_cancel: false,
            completed_inpaint_patches: Arc::new(Mutex::new(Vec::new())),
        });

        let session_ptr: *mut ActiveModalSession<'_> = &mut *session;

        let class_wide: Vec<u16> = OVERLAY_CLASS_NAME.encode_utf16().collect();
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| RenderError::Window(format!("GetModuleHandleW failed: {e}")))?;

        let mut primary_hwnd = HWND::default();
        let mut cursor_hwnd = HWND::default();
        let mut overlay_hwnds: Vec<isize> = Vec::with_capacity(session.monitor_frames.len());

        for (idx, (mon, frame)) in session.monitor_frames.iter().enumerate() {
            // Keep windows hidden until every output has accepted its first frame.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                    PCWSTR(class_wide.as_ptr()),
                    PCWSTR::null(),
                    WS_POPUP,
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
            overlay_hwnds.push(hwnd.0 as isize);

            if idx == 0 || mon.is_primary {
                primary_hwnd = hwnd;
            }
            if mon.bounds.contains(init_cursor) {
                cursor_hwnd = hwnd;
            }

            // Defer DComp::Commit() so ALL monitors share ONE single batched DComp::Commit()!
            let swapchain = gpu.create_monitor_swapchain_deferred(
                hwnd,
                mon.bounds.width,
                mon.bounds.height,
                mon.dpi_x as f32,
                mon.dpi_y as f32,
            )?;

            let frozen_bitmap = upload_bgra_bitmap(&swapchain.d2d_context, frame)?;
            let cache = MonitorRenderCache::new(&swapchain.d2d_context)
                .map_err(|e| RenderError::D2D1(format!("MonitorRenderCache::new failed: {e}")))?;

            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, session_ptr as isize);
            }

            session.windows.push(MonitorOverlayWindow {
                monitor: mon.clone(),
                frozen_bitmap,
                cache,
                swapchain,
                clock: FrameClock::new(mon.refresh_hz),
                stats: FrameStats::new(),
                frame_index: idx,
                hwnd_guard,
            });
        }

        let fallback_count = session.windows.iter()
            .filter(|win| win.swapchain.latency_handle.is_none())
            .count();
        gpu.configure_fallback_latency(fallback_count);

        // Foreground focus fix (Hotkey Audit §5.3): activate the monitor under cursor!
        let focus_hwnd = if !cursor_hwnd.is_invalid() {
            cursor_hwnd
        } else {
            primary_hwnd
        };
        session.focus_hwnd = focus_hwnd;
        session.state.notify_hwnd = focus_hwnd.0 as isize;

        // Register excluded overlay HWNDs & async notification target with host BEFORE first UIA/QR call!
        session
            .host
            .on_overlay_windows_created(&overlay_hwnds, focus_hwnd.0 as isize);

        // Prime initial UIA element highlight under cursor & async QR if initial region supplied
        let _ = session
            .state
            .update_hover_detection_with_host(session.state.cursor_pos, session.host, false);
        if !session.state.selection_rect().is_empty() {
            session
                .state
                .on_selection_ready(session.host, &session.monitor_frames);
        }
        snapshot_session_prev_state(&mut session);

        session.dirty.mark_all(session.windows.len());
        let mut frame_wait = FrameWait::new();
        let mut shown = false;
        // Always detach the HWNDs, timers and host even on device loss.
        let result = (|| -> Result<(), RenderError> {
            while !session.state.is_done() {
                // SAFETY: the boxed session outlives the pump and is used only on this thread.
                unsafe { pump_overlay_messages(session_ptr, &overlay_hwnds) };
                if session.state.is_done() {
                    break;
                }
                session.state.flush_toolbar_if_dirty();
                let now = Instant::now();
                let animated = session.state.needs_anim_tick(now) && session.state.step_animations(now);
                if session.pending_input_sync || animated {
                    session.pending_input_sync = false;
                    update_overlay_cursor(&mut session);
                    mark_dirty_monitors_from_state_delta(&mut session, true);
                }
                spawn_pending_smart_erase_jobs(&mut session);
                sync_on_demand_timers(&mut session);

                if session.dirty.is_any_dirty() {
                    render_dirty_monitors(&mut session)?;
                }
                if !shown && session.windows.iter().all(|win| win.clock.presented) {
                    // The visual tree is immutable after SetRoot. Subsequent buffer
                    // flips need only Present, including invalidations from WM_PAINT.
                    gpu.commit_dcomp()?;
                    unsafe {
                        for &hwnd in &overlay_hwnds {
                            let _ = ShowWindow(HWND(hwnd as *mut _), SW_SHOWNOACTIVATE);
                        }
                        if !focus_hwnd.is_invalid() {
                            let _ = BringWindowToTop(focus_hwnd);
                            let _ = SetForegroundWindow(focus_hwnd);
                            let _ = SetFocus(Some(focus_hwnd));
                        }
                    }
                    shown = true;
                    session.state.defer_toolbar_recompute = true;
                    continue;
                }
                if session.state.is_done() || session.pending_input_sync {
                    continue;
                }
                let dirty = session.windows.iter().enumerate()
                    .filter(|(idx, _)| session.dirty.is_dirty(*idx))
                    .map(|(idx, win)| (idx, &win.clock, win.swapchain.latency_handle));
                if let Some(idx) = frame_wait.wait(dirty)? {
                    session.windows[idx].clock.signal();
                }
            }
            Ok(())
        })();

        unsafe {
            disarm_all_timers(&mut session);
            for win in &session.windows {
                SetWindowLongPtrW(win.hwnd_guard.hwnd(), GWLP_USERDATA, 0);
            }
            let _ = ReleaseCapture();
            session.host.on_overlay_windows_destroyed();
        }
        let mut report = report_header(gpu);
        for (idx, win) in session.windows.iter().enumerate() {
            win.stats.append_report(&mut report, idx, &win.monitor, &win.swapchain, win.clock.wait_failed);
        }
        gpu.last_overlay_report = Some(report);
        session.windows.clear();
        result?;

        let outcome = if session.state.cancelled {
            None
        } else {
            self.previous_tool = session.state.tool_style.active_tool;
            self.next_serial = Some(session.state.scene.next_serial);
            session.state.outcome.take()
        };
        Ok(outcome)
    }
}

/// Bound both the length and elapsed time of a burst. Never discard a sample
/// across an HWND, modifier, button or stroke boundary, or at the end of a batch.
///
/// # Safety
/// `session` must remain live on this UI thread. Both PeekMessageW and DispatchMessageW
/// can call overlay_wnd_proc, so never keep a session reference across either call.
unsafe fn pump_overlay_messages(session: *mut ActiveModalSession<'_>, hwnds: &[isize]) {
    const BATCH: usize = 128;
    let start = Instant::now();
    for i in 0..BATCH {
        let mut msg = MSG::default();
        if !unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            break;
        }
        if msg.message == WM_QUIT {
            unsafe { PostQuitMessage(msg.wParam.0 as i32) };
            unsafe { (*session).state.cancelled = true };
            break;
        }
        let last = i + 1 == BATCH || start.elapsed() >= Duration::from_millis(2);
        if !last && msg.message == WM_MOUSEMOVE && hwnds.contains(&(msg.hwnd.0 as isize))
            && !unsafe { (*session).state.is_freehand_stroke_drag() }
        {
            let mut next = MSG::default();
            if unsafe { PeekMessageW(&mut next, None, 0, 0, PM_NOREMOVE) }.as_bool()
                && next.message == WM_MOUSEMOVE && next.hwnd == msg.hwnd && next.wParam == msg.wParam
            {
                continue;
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if unsafe { (*session).state.is_done() } || last {
            break;
        }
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
        win.cache.clear_bitmap_dependent_caches();
    }
    session.dirty.mark_all(session.windows.len());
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

fn update_overlay_cursor(session: &mut ActiveModalSession<'_>) {
    let state = &session.state;
    let over_toolbar =
        !state.is_toolbar_dodging() && state.toolbar_layout.contains_point(state.cursor_pos);
    let kind: u8 = if over_toolbar
        || (state.qr_banner_visible && state.qr_banner_rect.contains(state.cursor_pos))
    {
        1 // IDC_HAND
    } else if state.is_inline_text_editing()
        || state.tool_style.active_tool == Some(AnnotationToolKind::Text)
    {
        2 // IDC_IBEAM
    } else if state.tool_style.active_tool == Some(AnnotationToolKind::Pencil)
        && state.config.annotation.pencil_cursor == PencilCursorStyle::DotOnly
        && state.selection_rect().contains(state.cursor_pos)
    {
        8 // The brush preview supplies the cursor inside the selection.
    } else if state.tool_style.active_tool.is_some() {
        0 // IDC_CROSS
    } else {
        let sel = state.selection_rect();
        if !sel.is_empty() && state.region.mode == CaptureShapeMode::Rectangle {
            match hit_test_rect_handles(sel, state.cursor_pos, 7, state.config.appearance.anchor_mode)
            {
                Some(ResizeHandle::TopLeft | ResizeHandle::BottomRight) => 3,
                Some(ResizeHandle::TopRight | ResizeHandle::BottomLeft) => 4,
                Some(ResizeHandle::Left | ResizeHandle::Right) => 5,
                Some(ResizeHandle::Top | ResizeHandle::Bottom) => 6,
                Some(ResizeHandle::Move) => 7,
                _ => 0,
            }
        } else {
            0
        }
    };
    if kind != session.last_cursor_kind {
        session.last_cursor_kind = kind;
        if kind == 8 {
            unsafe { SetCursor(None); }
        } else if let Some(cur) = session.cursors.get(kind) {
            unsafe {
                SetCursor(Some(cur));
            }
        }
    }
}

fn expand_physical_rect(r: PhysicalRect, pad: i32) -> PhysicalRect {
    if r.is_empty() {
        return r;
    }
    PhysicalRect::new(
        r.x - pad,
        r.y - pad,
        r.width.saturating_add((pad * 2).max(0) as u32),
        r.height.saturating_add((pad * 2).max(0) as u32),
    )
}

fn rectf_to_physical_padded(r: RectF, pad: i32) -> PhysicalRect {
    let x = r.x.floor() as i32 - pad;
    let y = r.y.floor() as i32 - pad;
    let w = (r.width.ceil().max(1.0) as u32).saturating_add((pad * 2).max(0) as u32);
    let h = (r.height.ceil().max(1.0) as u32).saturating_add((pad * 2).max(0) as u32);
    PhysicalRect::new(x, y, w, h)
}

fn cursor_halo_rect(pt: PhysicalPoint) -> PhysicalRect {
    // Covers loupe, brush ring, ghost serial badge, hover tooltip, and transient wheel HUD pill
    PhysicalRect::new(pt.x - 320, pt.y - 320, 640, 640)
}

fn snapshot_session_prev_state(session: &mut ActiveModalSession<'_>) {
    session.prev_cursor_pos = session.state.cursor_pos;
    session.prev_hover_rect = session.state.hover_rect;
    session.prev_visual_hover_rect = session
        .state
        .visual_hover_rect
        .map(|r| rectf_to_physical_padded(r, 12));
    session.prev_sel_rect = session.state.selection_rect();
    session.prev_toolbar_union = session.state.toolbar_layout.union_bounds();
    session.prev_qr_rect = session.state.qr_banner_rect;
    session.prev_qr_visible = session.state.qr_banner_visible;
    session.prev_scene_rev = session.state.scene_rev;
    session.prev_hud_active = session.state.wheel_hud.is_some();
    session.prev_confirm_banner = session.state.pending_close_confirm;
    session.prev_shortcut_hints = session.state.show_shortcut_hints;
}

/// Mark ONLY the affected monitor(s) dirty in `session.dirty` (eliminates 5-monitor redraw storms!).
fn mark_dirty_monitors_from_state_delta(session: &mut ActiveModalSession<'_>, force_hint: bool) {
    let bounds = &session.monitor_bounds;
    let cur_cursor = session.state.cursor_pos;
    let cur_hover = session.state.hover_rect;
    let cur_vis_hover = session
        .state
        .visual_hover_rect
        .map(|r| rectf_to_physical_padded(r, 12));
    let cur_sel = session.state.selection_rect();
    let cur_tb = session.state.toolbar_layout.union_bounds();
    let cur_qr_vis = session.state.qr_banner_visible;
    let cur_qr = session.state.qr_banner_rect;
    let cur_scene_rev = session.state.scene_rev;
    let cur_hud_active = session.state.wheel_hud.is_some();
    let cur_confirm = session.state.pending_close_confirm;
    let cur_hints = session.state.show_shortcut_hints;

    let mut marked_any = false;

    if cur_cursor != session.prev_cursor_pos {
        session.dirty.mark_point(bounds, session.prev_cursor_pos);
        session.dirty.mark_point(bounds, cur_cursor);
        session.dirty.mark_rect(bounds, cursor_halo_rect(session.prev_cursor_pos));
        session.dirty.mark_rect(bounds, cursor_halo_rect(cur_cursor));
        marked_any = true;
    }

    if cur_hover != session.prev_hover_rect {
        if let Some(r) = session.prev_hover_rect {
            session.dirty.mark_rect(bounds, expand_physical_rect(r, 48));
        }
        if let Some(r) = cur_hover {
            session.dirty.mark_rect(bounds, expand_physical_rect(r, 48));
        }
        marked_any = true;
    }

    if cur_vis_hover != session.prev_visual_hover_rect {
        if let Some(r) = session.prev_visual_hover_rect {
            session.dirty.mark_rect(bounds, expand_physical_rect(r, 48));
        }
        if let Some(r) = cur_vis_hover {
            session.dirty.mark_rect(bounds, expand_physical_rect(r, 48));
        }
        marked_any = true;
    }

    if cur_sel != session.prev_sel_rect {
        if session.prev_sel_rect.is_empty() != cur_sel.is_empty() {
            // Transitioning between no-selection and active-selection dims/undims all monitors!
            session.dirty.mark_all(session.windows.len());
        } else {
            session
                .dirty
                .mark_rect(bounds, expand_physical_rect(session.prev_sel_rect, 64));
            session
                .dirty
                .mark_rect(bounds, expand_physical_rect(cur_sel, 64));
        }
        marked_any = true;
    }

    if cur_tb != session.prev_toolbar_union {
        session
            .dirty
            .mark_rect(bounds, expand_physical_rect(session.prev_toolbar_union, 24));
        session
            .dirty
            .mark_rect(bounds, expand_physical_rect(cur_tb, 24));
        marked_any = true;
    }

    if cur_qr_vis != session.prev_qr_visible || cur_qr != session.prev_qr_rect {
        session
            .dirty
            .mark_rect(bounds, expand_physical_rect(session.prev_qr_rect, 16));
        session
            .dirty
            .mark_rect(bounds, expand_physical_rect(cur_qr, 16));
        marked_any = true;
    }

    if cur_scene_rev != session.prev_scene_rev
        || session.state.has_active_draw_preview()
        || !session.state.active_polyline_verts.is_empty()
        || !session.state.active_ann_polyline_verts.is_empty()
    {
        if !cur_sel.is_empty() {
            session
                .dirty
                .mark_rect(bounds, expand_physical_rect(cur_sel, 48));
        } else {
            session.dirty.mark_point(bounds, cur_cursor);
        }
        marked_any = true;
    }

    if cur_hud_active || session.prev_hud_active {
        session.dirty.mark_point(bounds, cur_cursor);
        session.dirty.mark_rect(bounds, cursor_halo_rect(cur_cursor));
        marked_any = true;
    }

    if cur_confirm != session.prev_confirm_banner || cur_hints != session.prev_shortcut_hints {
        session.dirty.mark_point(bounds, session.prev_cursor_pos);
        session.dirty.mark_point(bounds, cur_cursor);
        marked_any = true;
    }

    if force_hint && !marked_any {
        session.dirty.mark_point(bounds, cur_cursor);
        if !cur_sel.is_empty() {
            session
                .dirty
                .mark_rect(bounds, expand_physical_rect(cur_sel, 48));
        }
        if !cur_tb.is_empty() {
            session
                .dirty
                .mark_rect(bounds, expand_physical_rect(cur_tb, 24));
        }
    }

    snapshot_session_prev_state(session);
}

/// Dynamically arm/disarm on-demand timers — **0 timers active at rest => 0% GPU & 0% CPU!**
fn sync_on_demand_timers(session: &mut ActiveModalSession<'_>) {
    if session.focus_hwnd.is_invalid() {
        return;
    }
    let now = Instant::now();
    let need_anim = session.state.needs_anim_tick(now);
    let need_caret = session.state.is_inline_text_editing();
    let need_f5 = session.state.f5_held;

    unsafe {
        if need_anim && !session.anim_timer_armed {
            let _ = SetTimer(Some(session.focus_hwnd), ANIM_TICK_TIMER_ID, 8, None);
            session.anim_timer_armed = true;
        } else if !need_anim && session.anim_timer_armed {
            let _ = KillTimer(Some(session.focus_hwnd), ANIM_TICK_TIMER_ID);
            session.anim_timer_armed = false;
        }

        if need_caret && !session.caret_timer_armed {
            let _ = SetTimer(Some(session.focus_hwnd), CARET_TIMER_ID, 530, None);
            session.caret_timer_armed = true;
        } else if !need_caret && session.caret_timer_armed {
            let _ = KillTimer(Some(session.focus_hwnd), CARET_TIMER_ID);
            session.caret_timer_armed = false;
        }

        if need_f5 && !session.f5_timer_armed {
            let _ = SetTimer(Some(session.focus_hwnd), F5_HOLD_TIMER_ID, 100, None);
            session.f5_timer_armed = true;
        } else if !need_f5 && session.f5_timer_armed {
            let _ = KillTimer(Some(session.focus_hwnd), F5_HOLD_TIMER_ID);
            session.f5_timer_armed = false;
        }
    }
}

fn disarm_all_timers(session: &mut ActiveModalSession<'_>) {
    if session.focus_hwnd.is_invalid() {
        return;
    }
    unsafe {
        if session.anim_timer_armed {
            let _ = KillTimer(Some(session.focus_hwnd), ANIM_TICK_TIMER_ID);
            session.anim_timer_armed = false;
        }
        if session.caret_timer_armed {
            let _ = KillTimer(Some(session.focus_hwnd), CARET_TIMER_ID);
            session.caret_timer_armed = false;
        }
        if session.f5_timer_armed {
            let _ = KillTimer(Some(session.focus_hwnd), F5_HOLD_TIMER_ID);
            session.f5_timer_armed = false;
        }
    }
}

/// Anchor Windows native CJK IME composition & candidate popups strictly to the DirectWrite caret!
fn sync_ime_composition_window(hwnd: HWND, session: &mut ActiveModalSession<'_>) {
    let Some(win_idx) = session
        .windows
        .iter()
        .position(|w| w.hwnd_guard.hwnd() == hwnd)
    else {
        return;
    };
    let sel = session.state.selection_rect();
    let mon_origin = session.windows[win_idx].monitor.bounds.origin();

    let caret_win_pt: Option<(i32, i32, i32)> = if let Some(tid) = session.state.editing_text_id {
        if let Some(AnnotationKind::Text(t)) = session
            .state
            .scene
            .items
            .iter()
            .find(|it| it.id == tid)
            .map(|it| &it.kind)
        {
            let info = InlineTextEditRenderInfo {
                editing_id: tid,
                cursor_utf16: session.state.text_cursor_utf16,
                anchor_utf16: session.state.text_anchor_utf16,
                caret_visible: true,
                ime_comp_str: &session.state.ime_comp_str,
                ime_comp_cursor: session.state.ime_comp_cursor,
            };
            let built = build_text_annotation_layout(
                &session.dwrite_factory,
                &mut session.windows[win_idx].cache,
                t,
                Some(&info),
            );
            let (cx_l, cy_l, ch_l) = built
                .map(|(layout, _, eff)| query_text_caret_local(&layout, eff))
                .unwrap_or((0.0, 0.0, t.font_size.max(16.0)));
            let wx = (sel.x - mon_origin.x) as f32 + t.position.x + cx_l;
            let wy = (sel.y - mon_origin.y) as f32 + t.position.y + cy_l;
            Some((wx.round() as i32, wy.round() as i32, ch_l.ceil().max(16.0) as i32))
        } else {
            None
        }
    } else if session.state.editing_watermark && !sel.is_empty() {
        let wx = (sel.x - mon_origin.x) + (sel.width as i32 / 2);
        let wy = (sel.y - mon_origin.y) + (sel.height as i32 / 2);
        Some((wx, wy, 24))
    } else if session.state.editing_dims_buf.is_some() && !session.state.toolbar_layout.info_bar.is_empty() {
        let ib = session.state.toolbar_layout.info_bar;
        Some((ib.x - mon_origin.x + 12, ib.y - mon_origin.y + 4, 22))
    } else {
        None
    };

    let Some((x, y, h)) = caret_win_pt else {
        return;
    };

    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc.is_invalid() {
            return;
        }
        let comp_form = COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: POINT { x, y },
            rcArea: RECT::default(),
        };
        let _ = ImmSetCompositionWindow(himc, &comp_form);

        let cand_form = CANDIDATEFORM {
            dwIndex: 0,
            dwStyle: CFS_EXCLUDE,
            ptCurrentPos: POINT { x, y: y + h },
            rcArea: RECT {
                left: x,
                top: y,
                right: x + 2,
                bottom: y + h,
            },
        };
        let _ = ImmSetCandidateWindow(himc, &cand_form);
        let _ = ImmReleaseContext(hwnd, himc);
    }
}

/// Spawn background tiny-ROI SmartErase Telea inpainting threads strictly on commit (NEVER per move!).
fn spawn_pending_smart_erase_jobs(session: &mut ActiveModalSession<'_>) {
    if session.state.pending_smart_erase_ids.is_empty() {
        return;
    }
    let sel = session.state.selection_rect();
    if sel.is_empty() {
        session.state.pending_smart_erase_ids.clear();
        return;
    }
    let ids: Vec<AnnotationId> = session.state.pending_smart_erase_ids.drain(..).collect();
    let notify_hwnd_raw = session.focus_hwnd.0 as isize;

    for id in ids {
        for win in &mut session.windows {
            win.cache.inpaint_patches.remove(&id);
        }
        let Some((region, strength)) = session
            .state
            .scene
            .items
            .iter()
            .find(|it| it.id == id)
            .and_then(|it| match &it.kind {
                AnnotationKind::Mosaic(m) if m.effect == MosaicEffect::SmartErase => {
                    Some((m.region.clone(), m.strength))
                }
                _ => None,
            })
        else {
            continue;
        };

        let Some(roi) = compute_smart_erase_roi(&region, sel.width, sel.height, 24) else {
            continue;
        };

        // Crop ONLY the tight ROI (typically < 150 KB instead of 33 MB 4K!)
        let roi_rgba_opt: Option<RgbaFrame> = if let Some(ref hist) = session.state.history_base_override {
            crop_rgba_subrect(hist, roi)
        } else {
            let world_roi = PhysicalRect::new(sel.x + roi.x, sel.y + roi.y, roi.width, roi.height);
            crop_selection_from_monitors(&session.monitor_frames, world_roi).map(|b| b.to_rgba())
        };
        let Some(roi_rgba) = roi_rgba_opt else {
            continue;
        };

        // Translate MosaicRegion into ROI-local coordinates
        let local_region = match region {
            MosaicRegion::BrushStroke { points, width } => MosaicRegion::BrushStroke {
                points: points
                    .into_iter()
                    .map(|p| PointF::new(p.x - roi.x as f32, p.y - roi.y as f32))
                    .collect(),
                width,
            },
            MosaicRegion::Rect {
                bounds,
                corner_radius,
                rotation_deg,
            } => MosaicRegion::Rect {
                bounds: RectF::new(
                    bounds.x - roi.x as f32,
                    bounds.y - roi.y as f32,
                    bounds.width,
                    bounds.height,
                ),
                corner_radius,
                rotation_deg,
            },
        };
        let roi_d2d = D2D_RECT_F {
            left: roi.x as f32,
            top: roi.y as f32,
            right: (roi.x + roi.width as i32) as f32,
            bottom: (roi.y + roi.height as i32) as f32,
        };
        let sink = Arc::clone(&session.completed_inpaint_patches);

        std::thread::spawn(move || {
            let _ = strength;
            let w = roi_rgba.width;
            let h = roi_rgba.height;
            let mut buf = roi_rgba.data.to_vec();
            let mask = rasterize_smart_erase_roi_mask(&local_region, w, h);
            apply_smart_erase_inpaint(&mut buf, w, h, &mask);
            let Some(inpainted) = RgbaFrame::from_vec(w, h, w * 4, buf) else {
                return;
            };
            sink.lock().push((id, roi_d2d, inpainted));
            if notify_hwnd_raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(notify_hwnd_raw as *mut std::ffi::c_void)),
                        WM_APP_INPAINT_READY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    }
}

fn rasterize_smart_erase_roi_mask(region: &MosaicRegion, w: u32, h: u32) -> Vec<bool> {
    let mut mask = vec![false; (w as usize) * (h as usize)];
    if w == 0 || h == 0 {
        return mask;
    }
    match region {
        MosaicRegion::BrushStroke { points, width } => {
            if points.is_empty() {
                return mask;
            }
            let r = (*width * 0.5).max(1.0);
            let r2 = r * r;
            if points.len() == 1 {
                let c = points[0];
                let x0 = ((c.x - r).floor() as i32).max(0);
                let y0 = ((c.y - r).floor() as i32).max(0);
                let x1 = ((c.x + r).ceil() as i32).min(w as i32 - 1);
                let y1 = ((c.y + r).ceil() as i32).min(h as i32 - 1);
                for py in y0..=y1 {
                    let dy = (py as f32 + 0.5) - c.y;
                    let row = (py as usize) * (w as usize);
                    for px in x0..=x1 {
                        let dx = (px as f32 + 0.5) - c.x;
                        if dx * dx + dy * dy <= r2 {
                            mask[row + px as usize] = true;
                        }
                    }
                }
            } else {
                for seg in points.windows(2) {
                    let a = seg[0];
                    let b = seg[1];
                    let abx = b.x - a.x;
                    let aby = b.y - a.y;
                    let len2 = abx * abx + aby * aby;
                    let x0 = ((a.x.min(b.x) - r).floor() as i32).max(0);
                    let y0 = ((a.y.min(b.y) - r).floor() as i32).max(0);
                    let x1 = ((a.x.max(b.x) + r).ceil() as i32).min(w as i32 - 1);
                    let y1 = ((a.y.max(b.y) + r).ceil() as i32).min(h as i32 - 1);
                    for py in y0..=y1 {
                        let fy = py as f32 + 0.5;
                        let row = (py as usize) * (w as usize);
                        for px in x0..=x1 {
                            let fx = px as f32 + 0.5;
                            let t = if len2 > 1e-6 {
                                (((fx - a.x) * abx + (fy - a.y) * aby) / len2).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let dx = fx - (a.x + t * abx);
                            let dy = fy - (a.y + t * aby);
                            if dx * dx + dy * dy <= r2 {
                                mask[row + px as usize] = true;
                            }
                        }
                    }
                }
            }
        }
        MosaicRegion::Rect {
            bounds,
            corner_radius,
            rotation_deg,
        } => {
            let cx = bounds.x + bounds.width * 0.5;
            let cy = bounds.y + bounds.height * 0.5;
            let hw = (bounds.width * 0.5).max(0.5);
            let hh = (bounds.height * 0.5).max(0.5);
            let cr = corner_radius.clamp(0.0, hw.min(hh));
            let (sin_r, cos_r) = rotation_deg.to_radians().sin_cos();
            let ex = hw * cos_r.abs() + hh * sin_r.abs();
            let ey = hw * sin_r.abs() + hh * cos_r.abs();
            let x0 = ((cx - ex).floor() as i32).max(0);
            let y0 = ((cy - ey).floor() as i32).max(0);
            let x1 = ((cx + ex).ceil() as i32).min(w as i32 - 1);
            let y1 = ((cy + ey).ceil() as i32).min(h as i32 - 1);
            for py in y0..=y1 {
                let dy = (py as f32 + 0.5) - cy;
                let row = (py as usize) * (w as usize);
                for px in x0..=x1 {
                    let dx = (px as f32 + 0.5) - cx;
                    let rx = dx * cos_r + dy * sin_r;
                    let ry = -dx * sin_r + dy * cos_r;
                    let qx = rx.abs() - (hw - cr);
                    let qy = ry.abs() - (hh - cr);
                    let sdf = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                        + qx.max(qy).min(0.0)
                        - cr;
                    if sdf <= 0.0 {
                        mask[row + px as usize] = true;
                    }
                }
            }
        }
    }
    mask
}

fn crop_rgba_subrect(src: &RgbaFrame, r: PhysicalRect) -> Option<RgbaFrame> {
    if r.is_empty() || r.x < 0 || r.y < 0 {
        return None;
    }
    let sx = r.x as u32;
    let sy = r.y as u32;
    if sx >= src.width || sy >= src.height {
        return None;
    }
    let w = r.width.min(src.width - sx);
    let h = r.height.min(src.height - sy);
    let stride = w * 4;
    let mut out = vec![0u8; (stride as usize) * (h as usize)];
    for row in 0..h {
        let src_off = ((sy + row) as usize) * (src.stride as usize) + (sx as usize) * 4;
        let dst_off = (row as usize) * (stride as usize);
        let len = (w as usize) * 4;
        out[dst_off..dst_off + len].copy_from_slice(&src.data[src_off..src_off + len]);
    }
    RgbaFrame::from_vec(w, h, stride, out)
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

    let mut need_redraw = false;
    let prev_refresh_cnt = unsafe { (*ptr).state.refresh_requested };

    match msg {
        WM_SETCURSOR => {
            let session = unsafe { &mut *ptr };
            session.last_cursor_kind = u8::MAX;
            update_overlay_cursor(session);
            return LRESULT(1);
        }
        WM_PAINT => {
            // Validate here. Rendering inside the window proc would bypass
            // frame pacing and could re-enter D2D while already presenting.
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
            }
            {
                let session = unsafe { &mut *ptr };
                if let Some(idx) = session.windows.iter().position(|w| w.hwnd_guard.hwnd() == hwnd) {
                    session.dirty.mark_index(idx);
                }
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            let session = unsafe { &mut *ptr };
            let now = Instant::now();
            match wparam.0 {
                ANIM_TICK_TIMER_ID => {
                    if session.state.step_animations(now) {
                        // Mark only affected monitor(s): hover spring, dodge toolbar, or wheel HUD
                        mark_dirty_monitors_from_state_delta(session, true);
                    }
                    sync_on_demand_timers(session);
                    return LRESULT(0);
                }
                CARET_TIMER_ID => {
                    if session.state.is_inline_text_editing() {
                        session.state.text_caret_visible = !session.state.text_caret_visible;
                        let sel = session.state.selection_rect();
                        if !sel.is_empty() {
                            session.dirty.mark_rect(&session.monitor_bounds, sel);
                        } else {
                            session
                                .dirty
                                .mark_point(&session.monitor_bounds, session.state.cursor_pos);
                        }
                    }
                    sync_on_demand_timers(session);
                    return LRESULT(0);
                }
                F5_HOLD_TIMER_ID => {
                    if session.state.f5_held
                        && session.last_f5_hold_refresh.elapsed() >= Duration::from_millis(95)
                    {
                        session.last_f5_hold_refresh = now;
                        if session
                            .state
                            .refresh_monitors_with_host(session.host, &mut session.monitor_frames)
                        {
                            reupload_monitor_bitmaps(session);
                        }
                    }
                    sync_on_demand_timers(session);
                    return LRESULT(0);
                }
                _ => return LRESULT(0),
            }
        }
        WM_APP_UIA_READY => {
            let session = unsafe { &mut *ptr };
            if let Some(rects) = session
                .host
                .poll_async_uia(session.state.cursor_pos, session.state.ui_detect_mode)
            {
                need_redraw = session.state.apply_async_uia(rects);
            }
        }
        WM_APP_QR_READY => {
            let session = unsafe { &mut *ptr };
            if let Some((seq, results)) = session.host.poll_async_barcodes() {
                need_redraw = session.state.apply_async_barcodes(seq, results);
            }
        }
        WM_APP_AUTOMOSAIC_READY => {
            let session = unsafe { &mut *ptr };
            if let Some((seq, detections)) = session.host.poll_async_auto_mosaic() {
                need_redraw = session.state.apply_async_auto_mosaic(seq, detections);
            }
        }
        WM_APP_INPAINT_READY => {
            let session = unsafe { &mut *ptr };
            let patches: Vec<_> = {
                let mut guard = session.completed_inpaint_patches.lock();
                guard.drain(..).collect()
            };
            if !patches.is_empty() {
                let sel = session.state.selection_rect();
                for (id, roi_d2d, patch_rgba) in patches {
                    for (idx, win) in session.windows.iter_mut().enumerate() {
                        if !sel.is_empty() && sel.intersects(win.monitor.bounds) {
                            if let Some(bmp) =
                                upload_rgba_to_d2d_bitmap(&win.swapchain.d2d_context, &patch_rgba)
                            {
                                win.cache.inpaint_patches.insert(id, (roi_d2d, bmp));
                                session.dirty.mark_index(idx);
                            }
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let session = unsafe { &mut *ptr };
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            let moved = session
                .state
                .handle_mouse_move_with_host(pt, query_current_mods(), session.host, true);
            if moved {
                // Defer cursor update + toolbar layout + dirty delta sync until the end of the
                // `PeekMessageW` burst so they execute ONCE per frame instead of 64×!
                session.pending_input_sync = true;
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            unsafe {
                let _ = SetCapture(hwnd);
            }
            {
                let session = unsafe { &mut *ptr };
                let pt = virtual_point_from_lparam(hwnd, lparam, session);
                session.lbutton_down = true;
                session.rbutton_pending_cancel = false;
                need_redraw = session.state.handle_mouse_down_with_host(
                    pt,
                    query_current_mods(),
                    session.host,
                    &mut session.monitor_frames,
                    true,
                    true,
                );
                update_overlay_cursor(session);
                if session.state.is_inline_text_editing() {
                    sync_ime_composition_window(hwnd, session);
                }
            }
        }
        WM_LBUTTONUP => {
            let should_release = {
                let session = unsafe { &mut *ptr };
                let pt = virtual_point_from_lparam(hwnd, lparam, session);
                session.lbutton_down = false;
                need_redraw = session.state.handle_mouse_up_with_host(
                    pt,
                    query_current_mods(),
                    session.host,
                    &session.monitor_frames,
                );
                !session.rbutton_down
            };
            if should_release {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            {
                let session = unsafe { &mut *ptr };
                update_overlay_cursor(session);
            }
        }
        WM_LBUTTONDBLCLK => {
            let session = unsafe { &mut *ptr };
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            need_redraw = session.state.handle_mouse_dblclick_with_host(
                pt,
                session.host,
                &session.monitor_frames,
            );
            if session.state.is_inline_text_editing() {
                sync_ime_composition_window(hwnd, session);
            }
        }
        WM_MBUTTONDOWN => {
            let session = unsafe { &mut *ptr };
            let pt = virtual_point_from_lparam(hwnd, lparam, session);
            need_redraw = session.state.handle_middle_click(pt);
        }
        WM_RBUTTONDOWN => {
            unsafe {
                let _ = SetCapture(hwnd);
            }
            {
                let session = unsafe { &mut *ptr };
                let pt = virtual_point_from_lparam(hwnd, lparam, session);
                session.rbutton_down = true;
                if session.state.would_right_click_cancel() {
                    session.rbutton_pending_cancel = true;
                } else {
                    need_redraw = session.state.handle_right_click_with_host(pt, session.host);
                    session.rbutton_pending_cancel = false;
                }
                update_overlay_cursor(session);
            }
        }
        WM_RBUTTONUP => {
            let (pt, pending_cancel, should_release) = {
                let session = unsafe { &mut *ptr };
                let pt = virtual_point_from_lparam(hwnd, lparam, session);
                session.rbutton_down = false;
                let pending_cancel = std::mem::take(&mut session.rbutton_pending_cancel);
                let should_release =
                    !session.lbutton_down && matches!(session.state.drag, DragMode::None);
                (pt, pending_cancel, should_release)
            };
            if should_release {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            {
                let session = unsafe { &mut *ptr };
                if pending_cancel {
                    need_redraw = session.state.handle_right_click_with_host(pt, session.host);
                }
                update_overlay_cursor(session);
            }
        }
        WM_CAPTURECHANGED => {
            let session = unsafe { &mut *ptr };
            session.lbutton_down = false;
            session.rbutton_down = false;
            session.rbutton_pending_cancel = false;
            if !matches!(session.state.drag, DragMode::None) {
                session.state.abort_active_drag(session.state.cursor_pos);
                need_redraw = true;
            }
            update_overlay_cursor(session);
        }
        WM_MOUSEWHEEL => {
            // Precision sub-detent 120-unit accumulator supporting both notched wheels AND precision touchpads!
            let session = unsafe { &mut *ptr };
            let raw_delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            need_redraw = session.state.handle_raw_wheel_delta(
                raw_delta,
                query_current_mods(),
                session.host,
            );
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let new_cursor_pos = {
                let session = unsafe { &mut *ptr };
                session.rbutton_pending_cancel = false;
                let vk = VIRTUAL_KEY(wparam.0 as u16).0;
                let is_extended = ((lparam.0 >> 24) & 1) != 0;
                let is_numpad = matches!(vk, 0x60..=0x6F) || (vk == VK_RETURN.0 && is_extended);
                let old_pos = session.state.cursor_pos;
                session.state.win_held = unsafe { GetKeyState(0x5B) < 0 || GetKeyState(0x5C) < 0 };
                need_redraw = session.state.handle_key_down_with_host(
                    vk,
                    query_current_mods(),
                    is_numpad,
                    &mut session.monitor_frames,
                    true,
                    session.host,
                );
                if session.state.is_inline_text_editing() {
                    sync_ime_composition_window(hwnd, session);
                }
                (session.state.cursor_pos != old_pos).then_some(session.state.cursor_pos)
            };
            if let Some(pos) = new_cursor_pos {
                unsafe {
                    let _ = SetCursorPos(pos.x, pos.y);
                }
            }
        }
        WM_CHAR => {
            let session = unsafe { &mut *ptr };
            need_redraw = session.state.handle_utf16_code_unit(wparam.0 as u16);
            if session.state.is_inline_text_editing() {
                sync_ime_composition_window(hwnd, session);
            }
        }
        WM_IME_STARTCOMPOSITION => {
            {
                let session = unsafe { &mut *ptr };
                if session.state.is_inline_text_editing() {
                    sync_ime_composition_window(hwnd, session);
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_IME_COMPOSITION => {
            {
                let session = unsafe { &mut *ptr };
                if session.state.is_inline_text_editing() {
                    let flags = lparam.0 as u32;
                    unsafe {
                        let himc = ImmGetContext(hwnd);
                        if !himc.is_invalid() {
                            if (flags & GCS_COMPSTR.0) != 0 {
                                let bytes = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0);
                                if bytes > 0 {
                                    let mut buf = vec![0u16; (bytes as usize) / 2];
                                    let read = ImmGetCompositionStringW(
                                        himc,
                                        GCS_COMPSTR,
                                        Some(buf.as_mut_ptr().cast()),
                                        bytes as u32,
                                    );
                                    if read > 0 {
                                        buf.truncate((read as usize) / 2);
                                        session.state.ime_comp_str = String::from_utf16_lossy(&buf);
                                    }
                                } else {
                                    session.state.ime_comp_str.clear();
                                }
                            }
                            if (flags & GCS_CURSORPOS.0) != 0 {
                                let pos = ImmGetCompositionStringW(himc, GCS_CURSORPOS, None, 0);
                                if pos >= 0 {
                                    session.state.ime_comp_cursor = (pos as usize) & 0xFFFF;
                                }
                            }
                            // GCS_RESULTSTR (0x0800): committed text arrives via WM_CHAR right after DefWindowProcW!
                            if (flags & 0x0800) != 0 {
                                session.state.ime_comp_str.clear();
                                session.state.ime_comp_cursor = 0;
                            }
                            let _ = ImmReleaseContext(hwnd, himc);
                        }
                    }
                    sync_ime_composition_window(hwnd, session);
                    let sel = session.state.selection_rect();
                    if !sel.is_empty() {
                        session.dirty.mark_rect(&session.monitor_bounds, sel);
                    }
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_IME_ENDCOMPOSITION => {
            {
                let session = unsafe { &mut *ptr };
                session.state.ime_comp_str.clear();
                session.state.ime_comp_cursor = 0;
                let sel = session.state.selection_rect();
                if !sel.is_empty() {
                    session.dirty.mark_rect(&session.monitor_bounds, sel);
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let session = unsafe { &mut *ptr };
            let vk = VIRTUAL_KEY(wparam.0 as u16).0;
            need_redraw = session.state.handle_key_up(vk);
        }
        WM_CLOSE => {
            let session = unsafe { &mut *ptr };
            session.state.cancelled = true;
            return LRESULT(0);
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }

    {
        let session = unsafe { &mut *ptr };
        if session.state.refresh_requested != prev_refresh_cnt {
            reupload_monitor_bitmaps(session);
            need_redraw = true;
        }

        if session.state.is_done() {
            return LRESULT(0);
        }

        if need_redraw {
            mark_dirty_monitors_from_state_delta(session, true);
        }
    }
    LRESULT(0)
}

// ============================================================================
// Pure GPU Direct2D 1.1 Per-Monitor Rendering (< 0.35 ms/frame, 0% Idle GPU!)
// ============================================================================

fn history_override_signature(state: &OverlayState) -> Option<(u64, &RgbaFrame)> {
    let frame = state.history_base_override.as_ref()?;
    let mut h: u64 = 0xcbf29ce484222325;
    let mix = |acc: &mut u64, v: u64| {
        *acc ^= v;
        *acc = acc.wrapping_mul(0x100000001b3);
    };
    mix(&mut h, state.shot_history_idx.unwrap_or(usize::MAX) as u64);
    mix(&mut h, frame.width as u64);
    mix(&mut h, frame.height as u64);
    if !frame.data.is_empty() {
        mix(&mut h, frame.data[0] as u64);
        mix(&mut h, frame.data[frame.data.len() / 2] as u64);
        mix(&mut h, frame.data[frame.data.len() - 1] as u64);
    }
    Some((h, frame))
}

fn render_dirty_monitors(session: &mut ActiveModalSession<'_>) -> Result<(), RenderError> {
    // Take only this batch. Invalidations during drawing must survive the flip.
    let mask = session.dirty.take_mask();
    for idx in 0..session.windows.len() {
        if mask & (1 << idx) == 0 {
            continue;
        }
        let win = &mut session.windows[idx];
        let started = Instant::now();
        if !win.clock.acquire(started, win.swapchain.latency_handle) {
            win.stats.defer(started);
            session.dirty.mark_index(idx);
            continue;
        }
        render_monitor_by_index(session, idx)?;
        let win = &mut session.windows[idx];
        let present = Instant::now();
        let accepted = win.swapchain.present_nonblocking()?;
        let end = Instant::now();
        win.stats.record(started, present, end, accepted);
        win.clock.submitted(started, end, accepted)?;
        if !accepted {
            session.dirty.mark_index(idx);
        }
    }
    Ok(())
}

fn render_monitor_by_index(session: &mut ActiveModalSession<'_>, idx: usize) -> Result<(), RenderError> {
    let now = Instant::now();
    let sel = session.state.selection_rect();
    let mut loupe_quad = session.state.loupe_quadrant;

    {
        // Zero-copy live preview borrow directly from `DragMode::DrawingAnnotation` (0 Vec<PointF> clone!)
        let preview_ref = session.state.live_preview_ref();
        let history_override = history_override_signature(&session.state);
        let win = &mut session.windows[idx];

        // 1. Pre-BeginDraw GPU offscreen cache prep (reuses scratch bitmaps for live Blur/Multiply!)
        gpu_annot::prepare_scene_gpu_caches(
            &win.swapchain.d2d_context,
            &win.swapchain.target_bitmap,
            &session.dwrite_factory,
            &mut win.cache,
            &win.frozen_bitmap,
            &win.monitor,
            sel,
            &session.state.scene,
            preview_ref.as_ref(),
            history_override,
        );

        // 2. Pure GPU single-monitor render pass (ZERO CPU composite, ZERO stale-cursor wait!)
        render_single_monitor(
            &win.swapchain.d2d_context,
            &session.d2d_factory,
            &session.dwrite_factory,
            &mut win.cache,
            &win.monitor,
            &win.frozen_bitmap,
            &session.state,
            &mut loupe_quad,
            preview_ref.as_ref(),
            &session.monitor_frames,
            now,
        )?;
    }

    session.state.loupe_quadrant = loupe_quad;
    Ok(())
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

/// Zero-allocation 4-rectangle dark dim mask around a rectangular hole (`hole`) on a monitor
/// of size `(mw, mh)` — eliminates 3 COM `ID2D1Geometry` allocations & polygon tessellation/frame!
#[inline]
unsafe fn fill_dim_mask_around_rect(
    d2d: &ID2D1DeviceContext,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
    mw: f32,
    mh: f32,
    hole: D2D_RECT_F,
) {
    let l = hole.left.clamp(0.0, mw);
    let t = hole.top.clamp(0.0, mh);
    let r = hole.right.clamp(l, mw);
    let b = hole.bottom.clamp(t, mh);
    unsafe {
        if t > 0.0 {
            d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: mw, bottom: t }, brush);
        }
        if b < mh {
            d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: b, right: mw, bottom: mh }, brush);
        }
        if l > 0.0 && b > t {
            d2d.FillRectangle(&D2D_RECT_F { left: 0.0, top: t, right: l, bottom: b }, brush);
        }
        if r < mw && b > t {
            d2d.FillRectangle(&D2D_RECT_F { left: r, top: t, right: mw, bottom: b }, brush);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_single_monitor(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    monitor: &MonitorInfo,
    frozen_bitmap: &ID2D1Bitmap1,
    state: &OverlayState,
    loupe_quadrant: &mut LoupeQuadrant,
    preview_item: Option<&LivePreviewRef<'_>>,
    all_frames: &[(MonitorInfo, BgraFrame)],
    now: Instant,
) -> Result<(), RenderError> {
    let mon_origin = monitor.bounds.origin();
    let mw = monitor.bounds.width as f32;
    let mh = monitor.bounds.height as f32;
    let s = monitor.scale_factor().clamp(1.0, 2.5);
    let sel = state.selection_rect();
    let accent = state
        .config
        .appearance
        .selection_border_color
        .unwrap_or(state.config.appearance.accent_color);
    let dark = !matches!(state.config.appearance.theme_mode, core_types::config::ThemeMode::Light);

    let full_rc = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: mw,
        bottom: mh,
    };

    // Build selection geometry once if non-trivial (rounded/polygon/multi-op)
    let needs_complex_clip = !sel.is_empty()
        && (state.corner_radius > 0
            || state.region.mode != CaptureShapeMode::Rectangle
            || state.region.ops.len() > 1);
    let sel_geo_opt: Option<ID2D1Geometry> = if !sel.is_empty() && sel.intersects(monitor.bounds) {
        build_selection_geometry(factory, &state.region, sel, mon_origin, state.corner_radius as f32)
    } else {
        None
    };

    let inline_edit_info = state.editing_text_id.map(|id| InlineTextEditRenderInfo {
        editing_id: id,
        cursor_utf16: state.text_cursor_utf16,
        anchor_utf16: state.text_anchor_utf16,
        caret_visible: state.text_caret_visible,
        ime_comp_str: &state.ime_comp_str,
        ime_comp_cursor: state.ime_comp_cursor,
    });

    unsafe {
        d2d.BeginDraw();
        d2d.SetTransform(&gpu_annot::to_d2d_mat!(gpu_annot::mat_identity()));

        // 1. Frozen monitor capture 1:1
        d2d.DrawBitmap(
            frozen_bitmap,
            Some(&full_rc),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        );

        // 2. PURE GPU Direct2D 1.1 Annotation Pass (ALL 13 tools in < 0.35 ms, ZERO CPU compositing!)
        if !sel.is_empty() && sel.intersects(monitor.bounds) {
            gpu_annot::render_scene_gpu(
                d2d,
                factory,
                dwrite,
                cache,
                frozen_bitmap,
                monitor,
                sel,
                if needs_complex_clip {
                    sel_geo_opt.as_ref()
                } else {
                    None
                },
                &state.scene,
                preview_item,
                state.tool_style.drop_shadow,
                inline_edit_info.as_ref(),
            );
            d2d.SetTransform(&gpu_annot::to_d2d_mat!(gpu_annot::mat_identity()));
        }

        // 3. Dark dim mask outside active selection (or outside spring-interpolated UIA hover rect!)
        let mask_col = state.config.appearance.capture_mask_color;
        let vis_hover_d2d: Option<D2D_RECT_F> = state
            .visual_hover_rect
            .map(|r| D2D_RECT_F {
                left: r.x - mon_origin.x as f32,
                top: r.y - mon_origin.y as f32,
                right: r.right() - mon_origin.x as f32,
                bottom: r.bottom() - mon_origin.y as f32,
            })
            .or_else(|| {
                state
                    .hover_rect
                    .map(|r| crate::toolbar::to_local_rect(r, mon_origin))
            });

        if sel.is_empty() {
            let hover_intersects = vis_hover_d2d
                .is_some_and(|hr| hr.right > 0.0 && hr.bottom > 0.0 && hr.left < mw && hr.top < mh);
            if hover_intersects {
                let hr = vis_hover_d2d.unwrap();
                // Zero-alloc 4-rect dim mask around rectangular hover cutout (0 COM geometries!)
                fill_dim_mask_around_rect(d2d, cache.brush(mask_col, 1.0), mw, mh, hr);
            } else {
                d2d.FillRectangle(&full_rc, cache.brush(mask_col, 1.0));
            }
        } else if !needs_complex_clip && sel.intersects(monitor.bounds) {
            // Fast path for standard rectangular selection: 4 zero-alloc FillRectangle calls!
            let local_sel = crate::toolbar::to_local_rect(sel, mon_origin);
            fill_dim_mask_around_rect(d2d, cache.brush(mask_col, 1.0), mw, mh, local_sel);
        } else if let Some(ref hole) = sel_geo_opt {
            if let Ok(full_geo) = factory.CreateRectangleGeometry(&full_rc) {
                let geoms = [
                    Some(windows::core::Interface::cast::<ID2D1Geometry>(&full_geo).unwrap()),
                    Some(hole.clone()),
                ];
                if let Ok(group) = factory.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &geoms) {
                    d2d.FillGeometry(&group, cache.brush(mask_col, 1.0), None);
                }
            } else {
                d2d.FillRectangle(&full_rc, cache.brush(mask_col, 1.0));
            }
        } else {
            d2d.FillRectangle(&full_rc, cache.brush(mask_col, 1.0));
        }

        // 3b. 3-Layer Luminous Liquid Glass UIA Hover Highlight & Pill (before drag OR MultiWindow)
        if let Some(hr_d2d) = vis_hover_d2d {
            let hover_visible = hr_d2d.right > 0.0
                && hr_d2d.bottom > 0.0
                && hr_d2d.left < mw
                && hr_d2d.top < mh;
            if (sel.is_empty() || state.region.mode == CaptureShapeMode::MultiWindow)
                && hover_visible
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
                // Outer luminous bloom + dark contrast casing + crisp 2 DIP primary + 1 DIP white inner rim
                d2d.DrawRectangle(&hr_d2d, cache.brush(hcol, 0.24), 6.0 * s, None);
                d2d.DrawRectangle(&hr_d2d, cache.brush(RgbaColor::BLACK, 0.45), 3.0 * s, None);
                d2d.DrawRectangle(&hr_d2d, cache.brush(hcol, 1.0), 2.0 * s, None);
                let inner_hr = D2D_RECT_F {
                    left: hr_d2d.left + 1.0,
                    top: hr_d2d.top + 1.0,
                    right: (hr_d2d.right - 1.0).max(hr_d2d.left + 1.0),
                    bottom: (hr_d2d.bottom - 1.0).max(hr_d2d.top + 1.0),
                };
                d2d.DrawRectangle(&inner_hr, cache.brush(RgbaColor::WHITE, 0.45), 1.0, None);
                if sel.is_empty() {
                    if let Some(hr_phys) = state.hover_rect {
                        render_hover_uia_badge(d2d, dwrite, cache, monitor, hr_phys, state, dark);
                    }
                }
            }
        }

        // 3c. Live Polyline / Freehand / Annotation-Polyline rubber-band preview (zero-alloc cache!)
        if !state.active_polyline_verts.is_empty() {
            render_polyline_rubber_band(
                d2d,
                factory,
                cache,
                &state.active_polyline_verts,
                state.cursor_pos.to_point_f(),
                mon_origin,
                accent,
                true,
            );
        }
        if let DragMode::CreatingFreehand { ref points } = state.drag {
            if points.len() >= 2 {
                render_polyline_rubber_band(
                    d2d,
                    factory,
                    cache,
                    points,
                    state.cursor_pos.to_point_f(),
                    mon_origin,
                    accent,
                    false,
                );
            }
        }
        if !state.active_ann_polyline_verts.is_empty() && !sel.is_empty() {
            let world_pts: Vec<PointF> = state
                .active_ann_polyline_verts
                .iter()
                .map(|p| PointF::new(p.x + sel.x as f32, p.y + sel.y as f32))
                .collect();
            render_polyline_rubber_band(
                d2d,
                factory,
                cache,
                &world_pts,
                state.cursor_pos.to_point_f(),
                mon_origin,
                state.tool_style.current_color(),
                false,
            );
        }

        // 4. Static 3-Layer Luminous Liquid Glass Selection Border (ZERO 33ms marching-ants timer!)
        //    + FrameEffect Preview + Hover-Growing Circular Handles + Auto-Declutter + Guides
        let border_w = (state.config.appearance.selection_border_width.max(1) as f32).min(6.0);

        if !sel.is_empty() && sel.intersects(monitor.bounds) {
            let local_sel = crate::toolbar::to_local_rect(sel, mon_origin);
            let cr = state.corner_radius as f32;

            // Visual preview of FrameEffect (Border or Shadow)
            if let Some(fx) = state.frame_effect {
                match fx {
                    CaptureFrameEffect::Border { width, color } => {
                        let bw = width as f32;
                        let expanded = D2D_RECT_F {
                            left: local_sel.left - bw * 0.5,
                            top: local_sel.top - bw * 0.5,
                            right: local_sel.right + bw * 0.5,
                            bottom: local_sel.bottom + bw * 0.5,
                        };
                        let rr = D2D1_ROUNDED_RECT {
                            rect: expanded,
                            radiusX: cr + bw * 0.5,
                            radiusY: cr + bw * 0.5,
                        };
                        d2d.DrawRoundedRectangle(&rr, cache.brush(color, 1.0), bw, None);
                    }
                    CaptureFrameEffect::Shadow { strength, color } => {
                        let spread = (strength as f32 * 0.25).clamp(4.0, 22.0);
                        let sr = D2D_RECT_F {
                            left: local_sel.left - spread * 0.4,
                            top: local_sel.top + spread * 0.2,
                            right: local_sel.right + spread * 0.4,
                            bottom: local_sel.bottom + spread * 0.8,
                        };
                        let rr = D2D1_ROUNDED_RECT {
                            rect: sr,
                            radiusX: cr + 4.0,
                            radiusY: cr + 4.0,
                        };
                        d2d.DrawRoundedRectangle(&rr, cache.brush(color, 0.32), spread * 0.5, None);
                    }
                }
            }

            // Crisp outer selection border (sits strictly OUTSIDE the captured pixel edges!)
            let half_b = border_w.clamp(1.5, 4.0) * 0.5;
            let outer_sel = D2D_RECT_F {
                left: local_sel.left - half_b,
                top: local_sel.top - half_b,
                right: local_sel.right + half_b,
                bottom: local_sel.bottom + half_b,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect: outer_sel,
                radiusX: cr,
                radiusY: cr,
            };
            // Layer 1: Soft outer luminous glow (20% accent)
            d2d.DrawRoundedRectangle(&rr, cache.brush(accent, 0.20), border_w + 4.0 * s, None);
            // Layer 2: Subtle dark contrast casing so border is razor-sharp on bright white windows
            d2d.DrawRoundedRectangle(
                &rr,
                cache.brush(RgbaColor::BLACK, 0.52),
                border_w + 1.5,
                None,
            );
            // Layer 3: Crisp luminous primary stroke + 1px inner specular highlight
            d2d.DrawRoundedRectangle(&rr, cache.brush(accent, 1.0), border_w.clamp(1.5, 4.0), None);
            let inner_rim = D2D1_ROUNDED_RECT {
                rect: local_sel,
                radiusX: cr,
                radiusY: cr,
            };
            d2d.DrawRoundedRectangle(&inner_rim, cache.brush(RgbaColor::WHITE, 0.36), 1.0, None);

            // 8-way or 4-way hover-growing resize handles with micro-selection auto-declutter!
            if state.config.appearance.anchor_mode != AnchorDisplayMode::Disabled
                && state.region.mode == CaptureShapeMode::Rectangle
            {
                let sw = local_sel.right - local_sel.left;
                let sh = local_sel.bottom - local_sel.top;
                let min_dim = sw.min(sh);
                if min_dim >= 18.0 * s {
                    let mx = (local_sel.left + local_sel.right) * 0.5;
                    let my = (local_sel.top + local_sel.bottom) * 0.5;
                    let show_midpoints = state.config.appearance.anchor_mode
                        == AnchorDisplayMode::EightWay
                        && min_dim >= 44.0 * s;

                    let handles: &[(ResizeHandle, f32, f32)] = if show_midpoints {
                        &[
                            (ResizeHandle::TopLeft, local_sel.left, local_sel.top),
                            (ResizeHandle::TopRight, local_sel.right, local_sel.top),
                            (ResizeHandle::BottomRight, local_sel.right, local_sel.bottom),
                            (ResizeHandle::BottomLeft, local_sel.left, local_sel.bottom),
                            (ResizeHandle::Top, mx, local_sel.top),
                            (ResizeHandle::Right, local_sel.right, my),
                            (ResizeHandle::Bottom, mx, local_sel.bottom),
                            (ResizeHandle::Left, local_sel.left, my),
                        ]
                    } else {
                        &[
                            (ResizeHandle::TopLeft, local_sel.left, local_sel.top),
                            (ResizeHandle::TopRight, local_sel.right, local_sel.top),
                            (ResizeHandle::BottomRight, local_sel.right, local_sel.bottom),
                            (ResizeHandle::BottomLeft, local_sel.left, local_sel.bottom),
                        ]
                    };

                    let base_r = 4.5 * s.min(2.0);
                    let hover_r = 6.0 * s.min(2.0);
                    for &(h_kind, hx, hy) in handles {
                        let is_hovered = state.hovered_resize_handle == Some(h_kind);
                        let r = if is_hovered { hover_r } else { base_r };
                        // Subtle drop shadow under handle dot
                        let sh_ell = D2D1_ELLIPSE {
                            point: d2d_pt!(hx, hy + 1.0),
                            radiusX: r + 0.8,
                            radiusY: r + 0.8,
                        };
                        d2d.FillEllipse(&sh_ell, cache.brush(RgbaColor::BLACK, 0.30));
                        let ell = D2D1_ELLIPSE {
                            point: d2d_pt!(hx, hy),
                            radiusX: r,
                            radiusY: r,
                        };
                        if is_hovered {
                            d2d.FillEllipse(&ell, cache.brush(accent, 1.0));
                            d2d.DrawEllipse(&ell, &cache.white_brush, 1.8, None);
                        } else {
                            d2d.FillEllipse(&ell, &cache.white_brush);
                            d2d.DrawEllipse(&ell, cache.brush(accent, 1.0), 1.8, None);
                        }
                    }
                }
            }

            // Guide lines (rule-of-thirds, selection center lines, border extension lines)
            if state.should_show_guides() {
                let guide_b = cache.brush(RgbaColor::rgba(255, 255, 255, 130), 1.0);
                if state.config.screenshot.guide_center_lines {
                    let mx = (local_sel.left + local_sel.right) * 0.5;
                    let my = (local_sel.top + local_sel.bottom) * 0.5;
                    d2d.DrawLine(d2d_pt!(mx, local_sel.top), d2d_pt!(mx, local_sel.bottom), guide_b, 1.0, None);
                    d2d.DrawLine(d2d_pt!(local_sel.left, my), d2d_pt!(local_sel.right, my), guide_b, 1.0, None);
                }
                if state.config.screenshot.guide_border_lines {
                    for x in [local_sel.left, local_sel.right] {
                        d2d.DrawLine(d2d_pt!(x, 0.0), d2d_pt!(x, mh), guide_b, 0.75, None);
                    }
                    for y in [local_sel.top, local_sel.bottom] {
                        d2d.DrawLine(d2d_pt!(0.0, y), d2d_pt!(mw, y), guide_b, 0.75, None);
                    }
                }
                if state.config.screenshot.guide_rule_of_thirds {
                    let sw = local_sel.right - local_sel.left;
                    let sh = local_sel.bottom - local_sel.top;
                    for f in [1.0 / 3.0, 2.0 / 3.0] {
                        let x = local_sel.left + sw * f;
                        let y = local_sel.top + sh * f;
                        d2d.DrawLine(d2d_pt!(x, local_sel.top), d2d_pt!(x, local_sel.bottom), guide_b, 1.0, None);
                        d2d.DrawLine(d2d_pt!(local_sel.left, y), d2d_pt!(local_sel.right, y), guide_b, 1.0, None);
                    }
                }
            }

            // 4a. Subtle hover ghost outline on hovered editable annotation (when not already selected)
            if let Some(hid) = state.hovered_annotation_id {
                if state.scene.selected_id != Some(hid) {
                    if let Some(item) = state.scene.items.iter().find(|it| it.id == hid && it.visible) {
                        let r = crate::toolbar::selection_local_to_monitor_d2d(
                            item.bounding_box(),
                            sel.origin(),
                            mon_origin,
                        );
                        let dash = cache.get_ui_dash_style(factory, 4.0, 3.0);
                        d2d.DrawRectangle(
                            &r,
                            cache.brush(accent, 0.45),
                            1.25,
                            dash.as_deref(),
                        );
                    }
                }
            }

            // 4b. Auto-Mosaic interactive blue/red/green glass boxes
            if state.tool_style.active_tool == Some(AnnotationToolKind::AutoMosaic) {
                render_auto_mosaic_boxes_d2d(d2d, factory, dwrite, cache, state, sel, mon_origin);
            }

            // 4c. Selected annotation secondary editing handles (zero-alloc cache!)
            render_selected_annotation_chrome_d2d(
                d2d, factory, dwrite, cache, state, sel, mon_origin, accent,
            );
        }

        // Cursor crosshair guide lines when guides active
        if state.should_show_guides()
            && state.config.screenshot.guide_cursor_lines
            && monitor.bounds.contains(state.cursor_pos)
        {
            let cx = (state.cursor_pos.x - mon_origin.x) as f32;
            let cy = (state.cursor_pos.y - mon_origin.y) as f32;
            let gb = cache.brush(accent, 0.55);
            d2d.DrawLine(d2d_pt!(cx, 0.0), d2d_pt!(cx, mh), gb, 1.0, None);
            d2d.DrawLine(d2d_pt!(0.0, cy), d2d_pt!(mw, cy), gb, 1.0, None);
        }

        // 5. WinDeck Liquid Glass Floating Toolbar + Anchored Style Sub-Toolbar + Compact InfoBar
        if !sel.is_empty() {
            render_toolbar_and_infobar_d2d_cached(
                d2d,
                factory,
                dwrite,
                cache,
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
                state.toolbar_dodge_alpha,
            );
        }

        // 5b. Liquid Glass Live QR Result Banner Pill
        if state.qr_banner_visible && state.qr_banner_rect.intersects(monitor.bounds) {
            render_qr_banner_d2d(
                d2d,
                dwrite,
                cache,
                state,
                mon_origin,
                monitor.scale_factor(),
                accent,
                dark,
            );
        }

        // 5c. Non-blocking Esc Close-Confirm Liquid Glass Pill
        if state.pending_close_confirm && monitor.bounds.contains(state.cursor_pos) {
            render_status_pill_d2d(
                d2d,
                dwrite,
                cache,
                monitor,
                "已有标注，再按一次 Esc 确认放弃截图（按 Enter 继续编辑）",
                RgbaColor::rgb(220, 60, 60),
            );
        }

        // 6. Pure GPU Liquid Glass Magnifier Loupe (`rx=12`, `12 DIP` hysteresis, zero-alloc!)
        if state.should_show_magnifier() && monitor.bounds.contains(state.cursor_pos) {
            let center_col = state.sample_pixel(all_frames, state.cursor_pos);
            let fmt_col = state.format_color_at_cursor(center_col);
            let coords = state.format_cursor_coords();
            let layout = &state.toolbar_layout;
            let mut avoid = [D2D_RECT_F::default(); 5];
            let mut count = 0;
            for rect in [
                layout.info_bar_visible.then_some(layout.info_bar),
                layout.visible.then_some(layout.primary_bar),
                layout.style_popover.filter(|_| layout.visible),
                layout.secondary_bar.filter(|_| layout.visible),
                state.qr_banner_visible.then_some(state.qr_banner_rect),
            ].into_iter().flatten().filter(|r| !r.is_empty()) {
                avoid[count] = crate::toolbar::to_local_rect(rect, mon_origin);
                count += 1;
            }
            let anchor_mode = state.config.appearance.anchor_mode;
            let theme = state.config.appearance.theme_mode;
            render_magnifier_loupe_d2d_cached(
                d2d,
                factory,
                dwrite,
                cache,
                mon_origin,
                monitor.bounds,
                state.cursor_pos,
                frozen_bitmap,
                sel,
                anchor_mode,
                accent,
                theme,
                &state.config.screenshot.magnifier,
                &fmt_col,
                center_col,
                &coords,
                monitor.scale_factor(),
                loupe_quadrant,
                &avoid[..count],
            );
        }

        // 7. Live True-Scale Dual-Contrast Cursor Brush Ring / Ghost Serial Badge / `Aa` Preview!
        let cursor_on_mon = monitor.bounds.contains(state.cursor_pos);
        let over_toolbar =
            !state.is_toolbar_dodging() && state.toolbar_layout.contains_point(state.cursor_pos);
        let wheel_hud_active = state
            .wheel_hud
            .as_ref()
            .is_some_and(|h| h.is_active_at(now));
        let cursor_local = PointF::new(
            (state.cursor_pos.x - mon_origin.x) as f32,
            (state.cursor_pos.y - mon_origin.y) as f32,
        );
        let mut ring_radius = 0.0f32;
        if cursor_on_mon && !over_toolbar && !sel.is_empty() && sel.contains(state.cursor_pos) {
            if let Some(active_tool) = state.tool_style.active_tool
                && !(active_tool == AnnotationToolKind::Pencil
                    && state.config.annotation.pencil_cursor == PencilCursorStyle::CrossOnly)
            {
                ring_radius = match active_tool {
                    AnnotationToolKind::Pencil => state.tool_style.stroke_width * 0.5,
                    AnnotationToolKind::Highlighter => state.tool_style.highlighter_width * 0.5,
                    AnnotationToolKind::Eraser => state.tool_style.eraser_width * 0.5,
                    AnnotationToolKind::Mosaic if !state.tool_style.mosaic_is_rect => {
                        state.tool_style.mosaic_brush_width * 0.5
                    }
                    AnnotationToolKind::SerialNumber => state.tool_style.serial_radius,
                    _ => 0.0,
                };
                gpu_annot::render_cursor_tool_preview_d2d(
                    d2d,
                    factory,
                    dwrite,
                    cache,
                    cursor_local,
                    monitor.scale_factor(),
                    active_tool,
                    &state.tool_style,
                    state.scene.next_serial,
                    wheel_hud_active,
                );
            }
        }

        // 8. Transient Liquid Glass Cursor Wheel HUD Pill ("线宽 6 px" / "字号 20 pt" / "透明度 80%")
        if cursor_on_mon {
            if let Some(ref hud) = state.wheel_hud {
                gpu_annot::render_wheel_hud_d2d(
                    d2d,
                    dwrite,
                    cache,
                    hud,
                    cursor_local,
                    mw,
                    mh,
                    monitor.scale_factor(),
                    ring_radius,
                    dark,
                    accent,
                    now,
                );
            }
        }

        // 9. F1 Shortcut Hints Overlay (Liquid Glass panel + cached text format)
        if state.show_shortcut_hints && cursor_on_mon {
            render_shortcut_hints_d2d(d2d, dwrite, cache, monitor, state.cursor_pos, dark);
        }

        d2d.EndDraw(None, None)
            .map_err(|err| RenderError::D2D1(format!("Overlay EndDraw failed: {err}")))
    }
}

#[allow(clippy::too_many_arguments)]
fn render_hover_uia_badge(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    monitor: &MonitorInfo,
    hr: PhysicalRect,
    state: &OverlayState,
    dark: bool,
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
    let text = format!("{}×{}  [{mode_s}{depth_s}]  Tab切换 · 滚轮选层级", hr.width, hr.height);
    let lr = crate::toolbar::to_local_rect(hr, monitor.bounds.origin());
    let bw = 320.0 * s;
    let bh = 25.0 * s;
    let bx = lr
        .left
        .clamp(6.0, (monitor.bounds.width as f32 - bw - 6.0).max(6.0));
    let by = if lr.top >= bh + 8.0 {
        lr.top - bh - 8.0
    } else {
        lr.top + 8.0
    };
    let rect = D2D_RECT_F {
        left: bx,
        top: by,
        right: bx + bw,
        bottom: by + bh,
    };
    draw_liquid_glass_panel(d2d, cache, rect, 8.0 * s, s, dark, 0.96);
    if let Some(fmt) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        (10.5 * s).clamp(9.0, 22.0),
        DWRITE_FONT_WEIGHT_MEDIUM,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) {
        let fg = if dark {
            RgbaColor::rgb(242, 245, 250)
        } else {
            RgbaColor::rgb(22, 26, 36)
        };
        cache.draw_text_cached(d2d, &text, &fmt, &rect, fg, 1.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_polyline_rubber_band(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cache: &mut MonitorRenderCache,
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
    let dash_style = cache.get_ui_dash_style(factory, 5.0, 4.0);
    unsafe {
        let b = cache.brush(color, 1.0);
        for seg in verts.windows(2) {
            d2d.DrawLine(to_loc(seg[0]), to_loc(seg[1]), b, 2.2, None);
        }
        let last = *verts.last().unwrap();
        let style_ref: Option<&ID2D1StrokeStyle> = dash_style.as_deref();
        d2d.DrawLine(to_loc(last), to_loc(cursor), b, 2.0, style_ref);
        if show_close_preview && verts.len() >= 2 {
            d2d.DrawLine(to_loc(cursor), to_loc(verts[0]), &cache.white_brush, 1.2, style_ref);
        }
        for &v in verts {
            let ell = D2D1_ELLIPSE {
                point: to_loc(v),
                radiusX: 4.0,
                radiusY: 4.0,
            };
            d2d.FillEllipse(&ell, &cache.white_brush);
            d2d.DrawEllipse(&ell, cache.brush(color, 1.0), 1.6, None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_auto_mosaic_boxes_d2d(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    state: &OverlayState,
    sel: PhysicalRect,
    mon_origin: PhysicalPoint,
) {
    let local_cursor = PointF::new(
        (state.cursor_pos.x - sel.x) as f32,
        (state.cursor_pos.y - sel.y) as f32,
    );
    let dash_style = cache.get_ui_dash_style(factory, 4.0, 3.0);
    let badge_fmt = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        10.0,
        DWRITE_FONT_WEIGHT_BOLD,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    );

    let blue = RgbaColor::rgb(59, 130, 246);
    let red = RgbaColor::rgb(239, 68, 68);
    let green = RgbaColor::rgb(34, 197, 94);

    for item in &state.scene.items {
        if !item.visible {
            continue;
        }
        if let AnnotationKind::AutoMosaic(ref am) = item.kind {
            for det in &am.detections {
                let hovered = det.bounds.contains(local_cursor);
                let r = crate::toolbar::selection_local_to_monitor_d2d(
                    det.bounds,
                    sel.origin(),
                    mon_origin,
                );
                let (stroke_col, use_dash) = match (det.masked, hovered) {
                    (true, true) => (red, false),
                    (true, false) => (blue, false),
                    (false, _) => (green, true),
                };
                unsafe {
                    if !det.masked && hovered {
                        d2d.FillRectangle(&r, cache.brush(green, 0.20));
                    } else if det.masked && hovered {
                        d2d.FillRectangle(&r, cache.brush(red, 0.14));
                    }
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r,
                        radiusX: 3.0,
                        radiusY: 3.0,
                    };
                    d2d.DrawRoundedRectangle(
                        &rr,
                        cache.brush(stroke_col, 1.0),
                        if hovered { 2.4 } else { 1.6 },
                        if use_dash { dash_style.as_deref() } else { None },
                    );
                    let badge = D2D_RECT_F {
                        left: r.left,
                        top: (r.top - 16.0).max(0.0),
                        right: r.left + 44.0,
                        bottom: r.top.max(16.0),
                    };
                    let brr = D2D1_ROUNDED_RECT {
                        rect: badge,
                        radiusX: 3.0,
                        radiusY: 3.0,
                    };
                    d2d.FillRoundedRectangle(&brr, cache.brush(stroke_col, 0.92));
                    if let Some(ref fmt) = badge_fmt {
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
                        cache.draw_text_cached(d2d, tag, fmt, &badge, RgbaColor::WHITE, 1.0);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_selected_annotation_chrome_d2d(
    d2d: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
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
    let dash_style = cache.get_ui_dash_style(factory, 4.0, 3.0);

    unsafe {
        match &item.kind {
            AnnotationKind::Arrow(a) => {
                for pt in [a.start, a.end] {
                    let ell = D2D1_ELLIPSE {
                        point: to_mon(pt),
                        radiusX: 5.0,
                        radiusY: 5.0,
                    };
                    d2d.FillEllipse(&ell, &cache.white_brush);
                    d2d.DrawEllipse(&ell, cache.brush(accent, 1.0), 1.8, None);
                }
                if !state.config.annotation.arrow_hide_bend_handle {
                    let bend = arrow_bend_handle_pos(a);
                    let ell = D2D1_ELLIPSE {
                        point: to_mon(bend),
                        radiusX: 5.5,
                        radiusY: 5.5,
                    };
                    d2d.FillEllipse(&ell, cache.brush(accent, 1.0));
                    d2d.DrawEllipse(&ell, &cache.white_brush, 1.6, None);
                }
            }
            AnnotationKind::SerialNumber(sn) => {
                let btns = serial_corner_buttons(sn);
                let tf = cache.get_text_format(
                    dwrite,
                    "Microsoft YaHei UI",
                    10.0,
                    DWRITE_FONT_WEIGHT_BOLD,
                    false,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                );
                let red = RgbaColor::rgb(239, 68, 68);
                let dark_bg = RgbaColor::rgba(24, 26, 32, 235);
                for (pt, sym, bg_col) in [
                    (btns.delete, "✕", red),
                    (btns.toggle_arrow, "↗", dark_bg),
                    (btns.edit_note, "A", dark_bg),
                    (btns.cycle_style, "◎", dark_bg),
                ] {
                    let mp = to_mon(pt);
                    let ell = D2D1_ELLIPSE {
                        point: mp,
                        radiusX: 8.5,
                        radiusY: 8.5,
                    };
                    d2d.FillEllipse(&ell, cache.brush(bg_col, 1.0));
                    d2d.DrawEllipse(&ell, &cache.white_brush, 1.2, None);
                    if let Some(ref t) = tf {
                        let br = D2D_RECT_F {
                            left: mp.X - 8.5,
                            top: mp.Y - 8.5,
                            right: mp.X + 8.5,
                            bottom: mp.Y + 8.5,
                        };
                        cache.draw_text_cached(d2d, sym, t, &br, RgbaColor::WHITE, 1.0);
                    }
                }
                if let Some(tip) = sn.arrow_tip {
                    let ell = D2D1_ELLIPSE {
                        point: to_mon(tip),
                        radiusX: 5.0,
                        radiusY: 5.0,
                    };
                    d2d.FillEllipse(&ell, &cache.white_brush);
                    d2d.DrawEllipse(&ell, cache.brush(accent, 1.0), 1.8, None);
                }
            }
            AnnotationKind::MagnifierCallout(mc) => {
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
                d2d.DrawRectangle(&src_r, cache.brush(accent, 1.0), 1.8, dash_style.as_deref());
                draw_rectf_selection_box_and_handles(
                    d2d,
                    cache,
                    mc.display_bounds,
                    None,
                    sel.origin(),
                    mon_origin,
                    accent,
                    dash_style.as_deref(),
                );
            }
            AnnotationKind::Geometry(g) => {
                draw_rectf_selection_box_and_handles(
                    d2d,
                    cache,
                    g.bounds,
                    Some(rotate_handle_pos(g.bounds, g.rotation_deg)),
                    sel.origin(),
                    mon_origin,
                    accent,
                    dash_style.as_deref(),
                );
                if let Some(point) = state.corner_handle(g) {
                    let handle = D2D1_ELLIPSE { point: to_mon(point), radiusX: 5.0, radiusY: 5.0 };
                    d2d.FillEllipse(&handle, cache.brush(accent, 1.0));
                    d2d.DrawEllipse(&handle, &cache.white_brush, 1.5, None);
                }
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
                        cache,
                        bounds,
                        Some(rotate_handle_pos(bounds, rotation_deg)),
                        sel.origin(),
                        mon_origin,
                        accent,
                        dash_style.as_deref(),
                    );
                }
            }
            AnnotationKind::Spotlight(sp) => {
                draw_rectf_selection_box_and_handles(
                    d2d,
                    cache,
                    sp.bounds,
                    None,
                    sel.origin(),
                    mon_origin,
                    accent,
                    dash_style.as_deref(),
                );
            }
            AnnotationKind::Eraser(er) => {
                if let EraserRegion::Rect(r) = er.region {
                    draw_rectf_selection_box_and_handles(
                        d2d,
                        cache,
                        r,
                        None,
                        sel.origin(),
                        mon_origin,
                        accent,
                        dash_style.as_deref(),
                    );
                }
            }
            AnnotationKind::Text(t) => {
                let b = item.bounding_box();
                draw_rectf_selection_box_and_handles(
                    d2d,
                    cache,
                    b,
                    Some(rotate_handle_pos(b, t.rotation_deg)),
                    sel.origin(),
                    mon_origin,
                    accent,
                    dash_style.as_deref(),
                );
                // Note: exact DirectWrite blinking caret, selection highlight & IME underline are
                // rendered natively inside `gpu_annot::render_scene_gpu`!
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rectf_selection_box_and_handles(
    d2d: &ID2D1DeviceContext,
    cache: &MonitorRenderCache,
    rect: RectF,
    rot_handle: Option<PointF>,
    sel_origin: PhysicalPoint,
    mon_origin: PhysicalPoint,
    accent: RgbaColor,
    dash_style: Option<&ID2D1StrokeStyle>,
) {
    let r = crate::toolbar::selection_local_to_monitor_d2d(rect, sel_origin, mon_origin);
    unsafe {
        let acc_b = cache.brush(accent, 1.0);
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
            d2d.FillEllipse(&ell, &cache.white_brush);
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
            d2d.DrawEllipse(&ell, &cache.white_brush, 1.4, None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_qr_banner_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    state: &OverlayState,
    mon_origin: PhysicalPoint,
    dpi_scale: f32,
    accent: RgbaColor,
    dark: bool,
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

    draw_liquid_glass_panel(d2d, cache, r, 10.0 * s, s, dark, 1.0);

    let Some(tf_lead) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        (11.0 * s).clamp(9.5, 24.0),
        DWRITE_FONT_WEIGHT_NORMAL,
        false,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) else {
        return;
    };
    let Some(tf_center) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        (11.0 * s).clamp(9.5, 24.0),
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) else {
        return;
    };

    let fg = if dark {
        RgbaColor::WHITE
    } else {
        RgbaColor::rgb(22, 26, 36)
    };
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
    cache.draw_text_cached(d2d, &label, &tf_lead, &text_r, fg, 1.0);

    unsafe {
        if has_qr {
            let cr = crate::toolbar::to_local_rect(state.qr_copy_btn, mon_origin);
            let crr = D2D1_ROUNDED_RECT {
                rect: cr,
                radiusX: 5.0 * s,
                radiusY: 5.0 * s,
            };
            d2d.FillRoundedRectangle(&crr, cache.brush(accent, 1.0));
            cache.draw_text_cached(d2d, "复制二维码内容", &tf_center, &cr, RgbaColor::WHITE, 1.0);
        }
        if let Some(open_rect) = state.qr_open_btn {
            let or = crate::toolbar::to_local_rect(open_rect, mon_origin);
            let orr = D2D1_ROUNDED_RECT {
                rect: or,
                radiusX: 5.0 * s,
                radiusY: 5.0 * s,
            };
            d2d.FillRoundedRectangle(&orr, cache.brush(RgbaColor::rgb(22, 163, 74), 1.0));
            cache.draw_text_cached(d2d, "打开链接", &tf_center, &or, RgbaColor::WHITE, 1.0);
        }
        let dr = crate::toolbar::to_local_rect(state.qr_dismiss_btn, mon_origin);
        let drr = D2D1_ROUNDED_RECT {
            rect: dr,
            radiusX: 5.0 * s,
            radiusY: 5.0 * s,
        };
        let dim_btn = if dark {
            RgbaColor::rgba(255, 255, 255, 24)
        } else {
            RgbaColor::rgba(15, 23, 42, 18)
        };
        d2d.FillRoundedRectangle(&drr, cache.brush(dim_btn, 1.0));
        cache.draw_text_cached(d2d, "✕", &tf_center, &dr, fg, 1.0);
    }
}

fn render_status_pill_d2d(
    d2d: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    cache: &mut MonitorRenderCache,
    monitor: &MonitorInfo,
    message: &str,
    bg_color: RgbaColor,
) {
    let s = monitor.scale_factor().clamp(1.0, 2.5);
    let w = 430.0 * s;
    let h = 36.0 * s;
    let x = ((monitor.bounds.width as f32 - w) * 0.5).max(8.0);
    let y = 24.0 * s;
    let r = D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let rr = D2D1_ROUNDED_RECT {
        rect: r,
        radiusX: 10.0 * s,
        radiusY: 10.0 * s,
    };
    unsafe {
        d2d.FillRoundedRectangle(&rr, cache.brush(bg_color, 0.94));
        d2d.DrawRoundedRectangle(&rr, cache.brush(RgbaColor::WHITE, 0.35), 1.0, None);
    }
    if let Some(tf) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        (12.0 * s).clamp(10.0, 26.0),
        DWRITE_FONT_WEIGHT_BOLD,
        false,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    ) {
        cache.draw_text_cached(d2d, message, &tf, &r, RgbaColor::WHITE, 1.0);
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
    cache: &mut MonitorRenderCache,
    monitor: &MonitorInfo,
    cursor_pos: PhysicalPoint,
    dark: bool,
) {
    let s = monitor.scale_factor().clamp(1.0, 2.5);
    let w = 400.0 * s;
    let h = 300.0 * s;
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

    let hints = "Pip 点影 快捷键速查（按 F1 隐藏）\n\
                 Tab：切换仅窗口/元素检测  |  滚轮：层级/实时调粗细字号\n\
                 Ctrl+滚轮：调透明度/强度/序号  |  Shift+滚轮：圆角/边框\n\
                 Space+拖拽：实时平移选区  |  Alt+拖拽：中心对称缩放\n\
                 方向键 / Shift / Ctrl：移动 / 收缩 / 扩展 1px\n\
                 WASD：微移光标 1px  |  Ctrl+A 连按：全屏 / 多屏\n\
                 Ctrl+Tab：切换 4 种截图模式  |  [ / ] 或 = / -：调笔刷\n\
                 , / .：历史截图  |  R / Shift+R：历史选区\n\
                 Shift+1..0 / - / = / [：13 种标注工具  |  Ctrl+Z/Y：撤销重做\n\
                 Alt：放大镜与辅助线  |  C：取色  |  单按 Shift：色值格式\n\
                 P：切换坐标  |  F5(点按/长按)：刷新画面  |  `：显隐光标\n\
                 Ctrl+T：贴图  |  Enter：复制  |  Ctrl+S：保存  |  Alt+D：拼图\n\
                 L：长截图  |  G：录屏  |  Q：二维码  |  Shift+C：OCR  |  Ctrl+Q：翻译";

    draw_liquid_glass_panel(d2d, cache, r, 12.0 * s, s, dark, 0.96);
    if let Some(tf) = cache.get_text_format(
        dwrite,
        "Microsoft YaHei UI",
        (11.0 * s).clamp(9.5, 22.0),
        DWRITE_FONT_WEIGHT_NORMAL,
        false,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    ) {
        let inner = D2D_RECT_F {
            left: r.left + 14.0 * s,
            top: r.top + 12.0 * s,
            right: r.right - 14.0 * s,
            bottom: r.bottom - 12.0 * s,
        };
        let fg = if dark {
            RgbaColor::rgb(242, 245, 250)
        } else {
            RgbaColor::rgb(22, 26, 36)
        };
        cache.draw_text_cached(d2d, hints, &tf, &inner, fg, 1.0);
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
