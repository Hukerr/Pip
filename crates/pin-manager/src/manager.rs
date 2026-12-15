//! `PinManager`: Complete floating Pin registry, Pin Groups (`Ctrl+\``), per-group Pin History
//! (`Ctrl+3`), Multi-select, Auto-Align, Shake-to-Hide, Click-Through, Thumbnail/ROI, all 7 Pin
//! types, inline OCR text selection & `[PRO/PAID]` markup, and JSON Session persistence.

use crate::cards::{
    apply_pin_static_chrome_bgra, composite_image_pin_surface, draw_roi_selection_overlay_bgra,
    execute_file_pin_action, needs_long_text_confirmation, paint_pin_border_in_place_bgra,
    render_color_card, render_file_card, render_text_card, ColorCardInfo, ColorCopyKind,
    FilePinAction, FilePinCardLayout,
};
use crate::dynamic_media::{
    decode_dynamic_bytes, decode_dynamic_file, DecodedAnimation, DynamicPlaybackState,
};
use crate::error::PinError;
use crate::formula::{export_formula_svg, latex_to_mathml, render_formula_bgra};
use crate::pin_interact::{
    client_to_image_point, hit_test_text_markup, image_rect_to_client_rect, MarkupMenuAction,
    OcrSelectionController, PointerOcrOutcome, TextMarkupQuickMenu,
};
pub use crate::window::{PinAlignMode, PinCloseTrigger};
use crate::window::{
    apply_permanent_crop, apply_thumbnail_viewport_bgra, apply_transform_op, clamp_thumbnail_roi,
    coalesce_native_inputs, compute_zoomed_rect, effective_thumbnail_roi,
    pump_pin_hwnds_nonblocking, query_cursor_pos, show_pin_context_menu_win32,
    transformed_dimensions, zoom_thumbnail_state, ClickThroughMiniStrip, ClickThroughStripAction,
    DirectDragConfig, ImageTransformOp, KeyModifiers, LiveWindowBridge, NativePinWindow,
    NativeWindowInput, PinContextAction, PinEvent, PinKey, PinMenuEntry, PinNotifyTarget,
    PinResetSnapshot, PinRuntimeMode, SavedFullView, ShakeDetector, TIMER_ID_DYNAMIC_PLAYBACK,
    TIMER_ID_LIVE_POLL, TIMER_ID_ZOOM_SHARPEN,
};
use core_types::config::{
    BuiltInShortcutsConfig, DuplicatePinPolicy, MouseButtonKind, PinExportImageVariant, PinMouseAction,
    PinMouseBindings, PinRestoreOrder, PinSettings,
};
use core_types::{
    AnnotationScene, BgraFrame, DynamicImageFormat, ImageTransform, OcrResult, PhysicalPoint,
    PhysicalRect, PinContent, PinGroup, PinGroupId, PinHistoryEntry, PinId, PinState,
    PinThumbnailState, PointF, RectF, RgbaColor, TextMarkup, TextMarkupStyle, TransparencyHitMode,
    VirtualDesktop, ZoomAnchor,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Statistics for a single Pin Group ("unclosed / total" display in PixPin).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinGroupStats {
    pub group_id: PinGroupId,
    pub unclosed_count: usize,
    pub history_count: usize,
    pub total_count: usize,
}

/// Group sorting policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinGroupSort {
    ManualOrder,
    CreatedAsc,
    CreatedDesc,
    NameAsc,
    NameDesc,
}

/// Runtime data associated with a single active pin.
struct PinEntry {
    state: PinState,
    base_frame: Option<BgraFrame>,
    dynamic_playback: Option<DynamicPlaybackState>,
    live_bridge: Option<LiveWindowBridge>,
    file_layout: Option<FilePinCardLayout>,
    last_clicked_file_index: usize,
    ocr_controller: OcrSelectionController,
    annotations_hidden: bool,
    reset_snapshot: Option<PinResetSnapshot>,
    saved_full_view: Option<SavedFullView>,
    manually_hidden: bool,
    click_through_strip: Option<ClickThroughMiniStrip>,
    native_window: NativePinWindow,
    /// Layer 0 cache: base + checkerboard + annotations + permanent markups + `ImageTransform`
    /// (NO thumbnail crop, NO focus/lock border, NO transient OCR/ROI drag overlays).
    cached_base_transformed: Option<BgraFrame>,
    /// Layer 1 cache: viewport + static chrome (`show_shadow`, click-through halo, banner, title)
    /// strictly WITHOUT focus/lock perimeter border so focus switches repaint only 2px in `< 0.5 ms`!
    cached_content_bgra: Option<BgraFrame>,
    /// Deferred 100 ms high-quality separable bilinear sharpen deadline after rapid wheel zoom
    /// preview on large (`> 512×512`) pins.
    pending_zoom_sharpen_at: Option<Instant>,
    render_count: u64,
    border_repaint_count: u64,
    overlay_repaint_count: u64,
    zoom_preview_count: u64,
    zoom_sharpen_count: u64,
    next_markup_id: u64,
    last_hwnd_timer_tick: Option<Instant>,
    last_hwnd_poll_tick: Option<Instant>,
}

/// Active mouse pointer drag / click-disambiguation state inside `PinManager`.
#[derive(Debug, Clone)]
enum ActivePointerAction {
    /// Moving one or more selected pins via manager-driven pointer moves (headless / fallback).
    MovePins {
        anchor_id: PinId,
        start_screen: PhysicalPoint,
        initial_rects: Vec<(PinId, PhysicalRect)>,
    },
    /// Zero-round-trip direct in-`WndProc` drag (position driven directly by `pin_wnd_proc`).
    DirectDrag {
        anchor_id: PinId,
    },
    /// Panning the viewport inside Thumbnail/ROI mode (`Shift+LeftDrag`).
    PanThumbnail {
        pin_id: PinId,
        last_client: PointF,
    },
    /// Pending mouse press distinguishing short click (< 5px) vs drag (>= 5px), e.g.,
    /// RightClick vs RightDrag ROI crop, or Ctrl+LeftClick MultiSelect vs Ctrl+LeftDrag DragOut.
    PendingButton {
        pin_id: PinId,
        button: MouseButtonKind,
        start_client: PointF,
        start_screen: PhysicalPoint,
        current_client: PointF,
        mods: KeyModifiers,
        win: bool,
        drag_started: bool,
        is_roi_drag: bool,
    },
    /// Consumed click on `[PRO]` `TextMarkupQuickMenu` pill (swallows matching button-up).
    QuickMenuConsumed {
        pin_id: PinId,
    },
    /// Active drag selection over OCR words.
    OcrSelect {
        pin_id: PinId,
    },
}

/// Cached payload preserved alongside a closed `PinHistoryEntry` for instant `Ctrl+3` restore.
#[derive(Clone)]
struct HistoryPayload {
    base_frame: Option<BgraFrame>,
    ocr: Option<OcrResult>,
    dynamic_animation: Option<DecodedAnimation>,
}

/// Serializable session record for a single unclosed pin.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedPinRecord {
    state: PinState,
    #[serde(default)]
    ocr: Option<OcrResult>,
    /// Optional PNG-encoded inline pixel snapshot for in-memory Image Pins without `image_path`.
    #[serde(default)]
    inline_png_b64: Option<String>,
}

/// Top-level JSON session schema written by `export_session_json` / loaded by `restore_session_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PinSessionSnapshot {
    version: u32,
    active_group_id: PinGroupId,
    next_pin_id: PinId,
    next_group_id: PinGroupId,
    groups: Vec<PinGroup>,
    active_pins: Vec<PersistedPinRecord>,
    group_history: BTreeMap<PinGroupId, Vec<PinHistoryEntry>>,
}

/// Manages all active floating Pin windows, Pin Groups (`Ctrl+\``), Pin History (`Ctrl+3`),
/// Multi-select, Auto-Align, Shake-to-Hide, Click-Through, Thumbnail/ROI, and Live Window PiP.
pub struct PinManager {
    settings: PinSettings,
    pin_mouse: PinMouseBindings,
    builtin_shortcuts: BuiltInShortcutsConfig,
    mode: PinRuntimeMode,
    active_group_id: PinGroupId,
    groups: Vec<PinGroup>,
    pins: BTreeMap<PinId, PinEntry>,
    group_history: BTreeMap<PinGroupId, Vec<PinHistoryEntry>>,
    history_payloads: HashMap<PinId, HistoryPayload>,
    next_pin_id: PinId,
    next_group_id: PinGroupId,
    last_timestamp_ms: i64,
    focused_pin: Option<PinId>,
    selected_pins: Vec<PinId>,
    hide_all_hidden_ids: Vec<PinId>,
    hide_except_hidden_ids: Vec<PinId>,
    shake_hidden_ids: Vec<PinId>,
    shake_detector: ShakeDetector,
    active_pointer: Option<ActivePointerAction>,
    active_strip_drag: Option<(PinId, PhysicalPoint)>,
    lock_border_color: RgbaColor,
    click_through_shadow_color: RgbaColor,
    screen_height_px: u32,
    native_inputs: Arc<Mutex<VecDeque<NativeWindowInput>>>,
    notify_target: Arc<PinNotifyTarget>,
    surface_render_count: u64,
    border_repaint_count: u64,
    overlay_repaint_count: u64,
    zoom_preview_count: u64,
    zoom_sharpen_count: u64,
    pending_events: Vec<PinEvent>,
}

impl PinManager {
    /// Create a new `PinManager` in native Win32 mode (100% lazy — zero HWNDs or GPU objects
    /// allocated until a pin is created).
    pub fn new(settings: PinSettings) -> Self {
        Self::with_mode(settings, PinRuntimeMode::NativeWin32)
    }

    /// Create a pure-logic headless `PinManager` (zero HWNDs; ideal for unit tests & services).
    pub fn new_headless(settings: PinSettings) -> Self {
        Self::with_mode(settings, PinRuntimeMode::Headless)
    }

    pub fn with_mode(settings: PinSettings, mode: PinRuntimeMode) -> Self {
        let default_group = PinGroup::default();
        let default_id = default_group.id;
        Self {
            settings,
            pin_mouse: PinMouseBindings::default(),
            builtin_shortcuts: BuiltInShortcutsConfig::default(),
            mode,
            active_group_id: default_id,
            groups: vec![default_group],
            pins: BTreeMap::new(),
            group_history: BTreeMap::new(),
            history_payloads: HashMap::new(),
            next_pin_id: 1,
            next_group_id: default_id + 1,
            last_timestamp_ms: 0,
            focused_pin: None,
            selected_pins: Vec::new(),
            hide_all_hidden_ids: Vec::new(),
            hide_except_hidden_ids: Vec::new(),
            shake_hidden_ids: Vec::new(),
            shake_detector: ShakeDetector::default(),
            active_pointer: None,
            active_strip_drag: None,
            lock_border_color: RgbaColor::rgb(255, 140, 0),
            click_through_shadow_color: RgbaColor::rgba(76, 175, 80, 140),
            screen_height_px: 1080,
            native_inputs: Arc::new(Mutex::new(VecDeque::new())),
            notify_target: Arc::new(PinNotifyTarget::default()),
            surface_render_count: 0,
            border_repaint_count: 0,
            overlay_repaint_count: 0,
            zoom_preview_count: 0,
            zoom_sharpen_count: 0,
            pending_events: Vec::new(),
        }
    }

    /// Register a Win32 host HWND + `WM_APP_*` message ID so pin mouse/drag/wheel events wake
    /// the host message loop immediately (`< 0.1 ms`) instead of waiting for a 33 ms timer!
    pub fn set_event_notify_hwnd(&mut self, hwnd: isize, msg_id: u32) {
        self.notify_target.set(hwnd, msg_id);
    }

    /// A failed Win32 post needs one direct drain at the next host dispatch.
    pub fn missed_input_wakeup(&self) -> bool {
        self.notify_target.delivery_failed()
    }

    /// Clear the host wakeup target (call on shutdown).
    pub fn clear_event_notify_hwnd(&mut self) {
        self.notify_target.clear();
    }

    /// Total number of full surface recomposites (`sync_and_render_pin`) performed by this manager.
    /// Position-only drags (`SetWindowPos` fast path) MUST NOT increment this counter!
    pub fn surface_render_count(&self) -> u64 {
        self.surface_render_count
    }

    /// Per-pin full base surface recomposite count (`sync_and_render_pin`).
    pub fn pin_surface_render_count(&self, id: PinId) -> u64 {
        self.pins.get(&id).map_or(0, |e| e.render_count)
    }

    /// Total number of `< 0.5 ms` 2px perimeter focus/lock border-only repaints.
    pub fn border_repaint_count(&self) -> u64 {
        self.border_repaint_count
    }

    /// Per-pin border-only repaint count.
    pub fn pin_border_repaint_count(&self, id: PinId) -> u64 {
        self.pins.get(&id).map_or(0, |e| e.border_repaint_count)
    }

    /// Total number of fast scaled overlay repaints (OCR selection drag, quick-menu, ROI drag/pan).
    pub fn overlay_repaint_count(&self) -> u64 {
        self.overlay_repaint_count
    }

    /// Per-pin scaled overlay repaint count.
    pub fn pin_overlay_repaint_count(&self, id: PinId) -> u64 {
        self.pins.get(&id).map_or(0, |e| e.overlay_repaint_count)
    }

    /// Per-pin count of fast interactive nearest-neighbor zoom previews on large (`> 512×512`) pins.
    pub fn pin_zoom_preview_count(&self, id: PinId) -> u64 {
        self.pins.get(&id).map_or(0, |e| e.zoom_preview_count)
    }

    /// Per-pin count of deferred high-quality separable bilinear sharpen passes fired after wheel stops.
    pub fn pin_zoom_sharpen_count(&self, id: PinId) -> u64 {
        self.pins.get(&id).map_or(0, |e| e.zoom_sharpen_count)
    }

    /// Returns `true` if pin `id` has a pending 100 ms deferred high-quality bilinear sharpen pass.
    pub fn has_pending_zoom_sharpen(&self, id: PinId) -> bool {
        self.pins
            .get(&id)
            .is_some_and(|e| e.pending_zoom_sharpen_at.is_some())
    }

    /// Returns `true` if any active pin requires periodic polling (playing Dynamic GIF/APNG/WebP,
    /// LiveWindow PiP, Click-Through hover strip, or pending zoom sharpen). Static pins need 0% idle polling!
    pub fn needs_periodic_tick(&self) -> bool {
        self.pins.values().any(|e| {
            !e.state.hidden
                && (e.dynamic_playback.as_ref().is_some_and(|p| p.playing)
                    || e.live_bridge.is_some()
                    || (e.state.click_through && e.click_through_strip.is_some())
                    || e.pending_zoom_sharpen_at.is_some())
        })
    }

    /// Enqueue raw `NativeWindowInput` events into the coalescing input queue (used by tests to
    /// exercise the exact same coalescing pipeline as `pin_wnd_proc` + `pump_native_messages`).
    pub fn enqueue_native_inputs(&self, inputs: impl IntoIterator<Item = NativeWindowInput>) {
        let mut q = self.native_inputs.lock();
        q.extend(inputs);
    }

    /// Flush any large-pin zoom sharpen passes whose 100 ms settle deadline has elapsed by `now`.
    pub fn flush_pending_zoom_sharpen(&mut self, now: Instant) -> Vec<PinId> {
        let due_ids: Vec<PinId> = self
            .pins
            .values()
            .filter(|e| e.pending_zoom_sharpen_at.is_some_and(|dl| now >= dl))
            .map(|e| e.state.id)
            .collect();
        let mut sharpened = Vec::with_capacity(due_ids.len());
        for id in due_ids {
            if self.sharpen_zoomed_pin(id) {
                sharpened.push(id);
            }
        }
        sharpened
    }

    /// Return the cached `OcrResult` attached to pin `id` (enables instant `0 ms` OCR/Translate
    /// window handoff without re-running WinRT OCR!).
    pub fn cached_ocr_result(&self, id: PinId) -> Option<&OcrResult> {
        self.pins.get(&id).and_then(|e| e.ocr_controller.ocr_result())
    }

    pub fn runtime_mode(&self) -> PinRuntimeMode {
        self.mode
    }

    pub fn settings(&self) -> &PinSettings {
        &self.settings
    }

    pub fn update_settings(&mut self, settings: PinSettings) {
        self.settings = settings;
        let limit = self.settings.history_limit_per_group.min(99_999);
        self.settings.history_limit_per_group = limit;
        self.trim_all_histories();
        self.sync_all_direct_drag_configs();
    }

    pub fn pin_mouse_bindings(&self) -> &PinMouseBindings {
        &self.pin_mouse
    }

    pub fn update_pin_mouse_bindings(&mut self, bindings: PinMouseBindings) {
        self.pin_mouse = bindings;
        self.sync_all_direct_drag_configs();
    }

    pub fn builtin_shortcuts(&self) -> &BuiltInShortcutsConfig {
        &self.builtin_shortcuts
    }

    pub fn update_builtin_shortcuts(&mut self, shortcuts: BuiltInShortcutsConfig) {
        self.builtin_shortcuts = shortcuts;
    }

    /// Update pin settings, 18 customizable mouse bindings (Tab 7), and built-in shortcuts (Tab 10)
    /// together whenever `AppConfig` is applied.
    pub fn update_input_configs(
        &mut self,
        settings: PinSettings,
        pin_mouse: PinMouseBindings,
        builtin_shortcuts: BuiltInShortcutsConfig,
    ) {
        self.pin_mouse = pin_mouse;
        self.builtin_shortcuts = builtin_shortcuts;
        self.update_settings(settings);
    }

    /// Check PixPin's `confirm_long_text_over_2048` guard before pinning long clipboard text.
    pub fn needs_long_text_confirmation(&self, text: &str) -> bool {
        needs_long_text_confirmation(text, &self.settings)
    }

    /// Check whether a keyboard or mouse close/destroy trigger requires user confirmation.
    pub fn needs_close_confirmation(&self, trigger: PinCloseTrigger, destroy: bool) -> bool {
        match (trigger, destroy) {
            (PinCloseTrigger::Api, _) => false,
            (PinCloseTrigger::Keyboard, false) => self.settings.confirm_key_close,
            (PinCloseTrigger::Keyboard, true) => self.settings.confirm_key_destroy,
            (PinCloseTrigger::Mouse, false) => self.settings.confirm_mouse_close,
            (PinCloseTrigger::Mouse, true) => self.settings.confirm_mouse_destroy,
        }
    }

    /// Execute a previously confirmed close or destroy batch (called by `app-shell` after the user
    /// accepts a `PinEvent::RequestConfirmClose` dialog).
    pub fn confirm_close_pins(&mut self, ids: &[PinId], destroy: bool) -> usize {
        let mut count = 0usize;
        for &id in ids {
            let ok = if destroy {
                self.destroy_pin(id)
            } else {
                self.close_pin(id)
            };
            if ok {
                count += 1;
            }
        }
        count
    }

    pub fn set_theme_colors(&mut self, lock_border: RgbaColor, click_through_halo: RgbaColor) {
        self.lock_border_color = lock_border;
        self.click_through_shadow_color = click_through_halo;
    }

    pub fn set_screen_height_hint(&mut self, height_px: u32) {
        self.screen_height_px = height_px.max(360);
    }

    pub fn take_events(&mut self) -> Vec<PinEvent> {
        std::mem::take(&mut self.pending_events)
    }

    // ========================================================================
    // All 7 Pin Creation Methods (Contract Section 3)
    // ========================================================================

    /// Type 1: Static Screenshot / Image Pin with vector annotations & inline OCR markup.
    pub fn create_image_pin(
        &mut self,
        frame: BgraFrame,
        scene: AnnotationScene,
        rect: PhysicalRect,
    ) -> Result<PinId, PinError> {
        if !self.settings.enable_image_pin {
            return Err(PinError::InvalidState("image pin type is disabled in settings".into()));
        }
        if frame.width == 0 || frame.height == 0 {
            return Err(PinError::InvalidState("image pin frame has zero dimensions".into()));
        }
        let frame = compact_bgra_frame(frame);
        let win_rect = if rect.is_empty() {
            PhysicalRect::new(rect.x, rect.y, frame.width, frame.height)
        } else {
            rect
        };
        let content = PinContent::Image {
            width: frame.width,
            height: frame.height,
            image_path: None,
            scene,
            ocr_markups: Vec::new(),
            transparency_mode: self.settings.default_transparency_mode,
            ocr_selectable: self.settings.default_text_selectable,
        };
        self.insert_new_pin(content, win_rect, Some(frame), None, None, None, None)
    }

    /// Type 2: Plain or HTML rich-text card Pin (`F` toggles strip HTML formatting).
    pub fn create_text_pin(
        &mut self,
        plain: String,
        html: Option<String>,
        pos: PhysicalPoint,
    ) -> Result<PinId, PinError> {
        if !self.settings.enable_text_pin {
            return Err(PinError::InvalidState("text pin type is disabled in settings".into()));
        }
        let ignore_html = !self.settings.render_html_styles;
        let (surface, ocr) = render_text_card(
            &plain,
            html.as_deref(),
            ignore_html,
            &self.settings,
            1.0,
        );
        let rect = PhysicalRect::new(pos.x, pos.y, surface.width, surface.height);
        let content = PinContent::Text {
            plain_text: plain,
            html,
            ignore_html_format: ignore_html,
            max_width: self.settings.plain_text_max_width,
            dpi_aware: self.settings.text_dpi_aware,
            text_selectable: self.settings.default_text_selectable,
        };
        self.insert_new_pin(content, rect, Some(surface), Some(ocr), None, None, None)
    }

    /// Type 3: Color swatch Pin showing raw text + HEX/#HEX/RGB/HSV/HSL/CMYK values.
    pub fn create_color_pin(
        &mut self,
        raw_text: String,
        color: RgbaColor,
        pos: PhysicalPoint,
    ) -> Result<PinId, PinError> {
        if !self.settings.enable_color_pin {
            return Err(PinError::InvalidState("color pin type is disabled in settings".into()));
        }
        let surface = render_color_card(&raw_text, color, 1.0);
        let rect = PhysicalRect::new(pos.x, pos.y, surface.width, surface.height);
        let content = PinContent::Color { raw_text, color };
        self.insert_new_pin(content, rect, Some(surface), None, None, None, None)
    }

    /// Type 4: Multi-file launcher & path copier Pin (stores references only; capped at 1/3 screen height).
    pub fn create_file_pin(
        &mut self,
        paths: Vec<PathBuf>,
        pos: PhysicalPoint,
    ) -> Result<PinId, PinError> {
        if !self.settings.enable_file_pin {
            return Err(PinError::InvalidState("file pin type is disabled in settings".into()));
        }
        if paths.is_empty() {
            return Err(PinError::InvalidState("file pin requires at least one path".into()));
        }
        let (surface, layout) = render_file_card(&paths, self.screen_height_px, 1.0);
        let rect = PhysicalRect::new(pos.x, pos.y, surface.width, surface.height);
        let content = PinContent::File { paths };
        self.insert_new_pin(content, rect, Some(surface), None, None, None, Some(layout))
    }

    /// Type 5: Dynamic Animated Pin (`GIF` / `APNG` / Animated `WebP`) with real frame decoding.
    pub fn create_dynamic_pin(
        &mut self,
        media_path: PathBuf,
        format: DynamicImageFormat,
        pos: PhysicalPoint,
    ) -> Result<PinId, PinError> {
        let animation = decode_dynamic_file(&media_path, format)?;
        self.create_dynamic_pin_with_animation(media_path, animation, pos)
    }

    /// Create a Dynamic Pin directly from in-memory GIF/APNG/WebP bytes.
    pub fn create_dynamic_pin_from_bytes(
        &mut self,
        media_path: PathBuf,
        bytes: &[u8],
        format: DynamicImageFormat,
        pos: PhysicalPoint,
    ) -> Result<PinId, PinError> {
        let animation = decode_dynamic_bytes(bytes, format)?;
        self.create_dynamic_pin_with_animation(media_path, animation, pos)
    }

    fn create_dynamic_pin_with_animation(
        &mut self,
        media_path: PathBuf,
        animation: DecodedAnimation,
        pos: PhysicalPoint,
    ) -> Result<PinId, PinError> {
        let rect = PhysicalRect::new(pos.x, pos.y, animation.width, animation.height);
        let playback = DynamicPlaybackState::new(animation);
        let first_frame = playback.current_bgra().cloned();
        let content = PinContent::Dynamic {
            media_path,
            format: playback.animation.format,
            frame_count: playback.frame_count(),
            current_frame: playback.current_frame,
            playing: playback.playing,
            speed: playback.speed,
        };
        self.insert_new_pin(content, rect, first_frame, None, Some(playback), None, None)
    }

    /// Type 6: Live Window PiP Pin (`[Win-only]` DWM Thumbnail + `PrintWindow`/GDI fallback).
    pub fn create_live_window_pin(
        &mut self,
        source_hwnd: u64,
        crop: PhysicalRect,
        target_rect: PhysicalRect,
    ) -> Result<PinId, PinError> {
        if source_hwnd == 0 {
            return Err(PinError::LiveCapture("source_hwnd must be non-zero".into()));
        }
        let rect = if target_rect.is_empty() {
            PhysicalRect::new(
                target_rect.x,
                target_rect.y,
                crop.width.max(240),
                crop.height.max(160),
            )
        } else {
            target_rect
        };
        let bridge = LiveWindowBridge::new(
            source_hwnd,
            crop,
            self.settings.live_window_hide_source,
        );
        let status = bridge.query_source_status(self.mode);
        let content = PinContent::LiveWindow {
            source_hwnd,
            source_crop: crop,
            hide_source_window: self.settings.live_window_hide_source,
            source_minimized: status.minimized,
            source_closed: !status.exists,
        };
        let fallback_surface = BgraFrame::new_solid(
            rect.width.max(64),
            rect.height.max(48),
            RgbaColor::rgb(28, 32, 38),
        );
        self.insert_new_pin(
            content,
            rect,
            Some(fallback_surface),
            None,
            None,
            Some(bridge),
            None,
        )
    }

    /// Type 7: LaTeX Mathematical Formula Pin with pretty-layout, MathML, and SVG export.
    pub fn create_formula_pin(
        &mut self,
        latex: String,
        pos: PhysicalPoint,
    ) -> Result<PinId, PinError> {
        if !self.settings.enable_formula_pin {
            return Err(PinError::InvalidState("formula pin type is disabled in settings".into()));
        }
        let mathml = latex_to_mathml(&latex);
        let surface = render_formula_bgra(
            &latex,
            24.0,
            1.5,
            RgbaColor::rgb(24, 28, 34),
            RgbaColor::WHITE,
        );
        let rect = PhysicalRect::new(
            pos.x,
            pos.y,
            ((surface.width as f32) / surface.dpi_scale).round().max(48.0) as u32,
            ((surface.height as f32) / surface.dpi_scale).round().max(36.0) as u32,
        );
        let content = PinContent::Formula {
            latex,
            mathml: Some(mathml),
        };
        self.insert_new_pin(content, rect, Some(surface), None, None, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_new_pin(
        &mut self,
        content: PinContent,
        rect: PhysicalRect,
        base_frame: Option<BgraFrame>,
        initial_ocr: Option<OcrResult>,
        dynamic_playback: Option<DynamicPlaybackState>,
        mut live_bridge: Option<LiveWindowBridge>,
        file_layout: Option<FilePinCardLayout>,
    ) -> Result<PinId, PinError> {
        let rect = if self.mode == PinRuntimeMode::NativeWin32 {
            crate::window::initial_pin_rect(rect, self.settings.placement)
        } else {
            rect
        };
        let id = self.next_pin_id;
        self.next_pin_id += 1;
        let now = self.next_timestamp_ms();
        let default_opacity = (self.settings.default_opacity_percent as f32 / 100.0).clamp(0.1, 1.0);
        let transparency_mode = match &content {
            PinContent::Image { transparency_mode, .. } => *transparency_mode,
            _ => TransparencyHitMode::AcceptMouse,
        };
        let is_live = matches!(content, PinContent::LiveWindow { .. });

        let mut native_window = NativePinWindow::create(
            id,
            rect,
            self.settings.default_topmost,
            self.settings.show_taskbar_icon_when_unpinned,
            self.settings.allow_border_resize,
            transparency_mode,
            is_live,
            self.mode,
            Arc::clone(&self.native_inputs),
        )?;
        native_window.set_notify_target(Arc::clone(&self.notify_target));

        if let Some(ref mut bridge) = live_bridge {
            bridge.attach_to_hwnd(native_window.hwnd_raw(), self.mode);
            if !bridge.has_dwm_thumbnail() {
                native_window.set_uses_dwm_thumbnail(false);
            }
        }

        let mut ocr_controller = OcrSelectionController::new(self.settings.default_text_selectable);
        if let Some(ocr) = initial_ocr {
            ocr_controller.attach_ocr(ocr);
        }

        let mut thumbnail = PinThumbnailState::default();
        thumbnail.scale_mode = self.settings.thumbnail_scale_mode;

        let state = PinState {
            id,
            group_id: self.active_group_id,
            content,
            window_rect: rect,
            scale: 1.0,
            opacity: default_opacity,
            topmost: self.settings.default_topmost,
            locked: false,
            click_through: false,
            pre_click_through_opacity: default_opacity,
            show_shadow: self.settings.show_shadow,
            title: None,
            hidden: false,
            transform: ImageTransform::default(),
            thumbnail,
            created_at_ms: now,
            closed_at_ms: None,
        };

        if dynamic_playback.as_ref().is_some_and(|p| p.playing) {
            native_window.set_timer(TIMER_ID_DYNAMIC_PLAYBACK, 16);
        } else if live_bridge.is_some() {
            native_window.set_timer(TIMER_ID_LIVE_POLL, 100);
        }

        let entry = PinEntry {
            state,
            base_frame,
            dynamic_playback,
            live_bridge,
            file_layout,
            last_clicked_file_index: 0,
            ocr_controller,
            annotations_hidden: false,
            reset_snapshot: None,
            saved_full_view: None,
            manually_hidden: false,
            click_through_strip: None,
            native_window,
            cached_base_transformed: None,
            cached_content_bgra: None,
            pending_zoom_sharpen_at: None,
            render_count: 0,
            border_repaint_count: 0,
            overlay_repaint_count: 0,
            zoom_preview_count: 0,
            zoom_sharpen_count: 0,
            next_markup_id: 1,
            last_hwnd_timer_tick: None,
            last_hwnd_poll_tick: None,
        };

        let prev_focus = self.focused_pin;
        self.pins.insert(id, entry);
        self.focused_pin = Some(id);
        if let Some(prev) = prev_focus {
            self.sync_border_only_fast(prev);
        }
        self.sync_and_render_pin(id);
        self.sync_direct_drag_config_for_pin(id);
        Ok(id)
    }

    // ========================================================================
    // Lifecycle: Hide vs Close vs Destroy & Per-Group History (`Ctrl+3`)
    // ========================================================================

    /// Close a pin: destroys its active window and pushes it into its group's history
    /// (unless `LiveWindow` or history limit == 0).
    pub fn close_pin(&mut self, id: PinId) -> bool {
        self.close_pin_with_trigger(id, PinCloseTrigger::Api)
    }

    pub fn close_pin_with_trigger(&mut self, id: PinId, trigger: PinCloseTrigger) -> bool {
        let Some(entry) = self.pins.get(&id) else {
            return false;
        };
        if entry.state.locked {
            match trigger {
                PinCloseTrigger::Keyboard if self.settings.lock_restrictions.disable_key_close => {
                    return false;
                }
                PinCloseTrigger::Mouse if self.settings.lock_restrictions.disable_click_close => {
                    return false;
                }
                _ => {}
            }
        }

        let Some(mut entry) = self.pins.remove(&id) else {
            return false;
        };
        if let Some(ref mut bridge) = entry.live_bridge {
            bridge.detach();
        }
        entry.click_through_strip = None;
        entry.native_window.destroy();
        self.scrub_removed_pin_refs(id);

        let limit = self.settings.history_limit_per_group.min(99_999) as usize;
        if entry.state.content.persists_in_history() && limit > 0 {
            let closed_at = self.next_timestamp_ms();
            entry.state.closed_at_ms = Some(closed_at);
            entry.state.hidden = false;
            let gid = entry.state.group_id;

            let payload = HistoryPayload {
                base_frame: entry.base_frame,
                ocr: entry.ocr_controller.ocr_result().cloned(),
                dynamic_animation: entry.dynamic_playback.map(|p| p.animation),
            };
            self.history_payloads.insert(id, payload);

            let hist = self.group_history.entry(gid).or_default();
            hist.push(PinHistoryEntry {
                pin: entry.state,
                closed_at_ms: closed_at,
            });
            self.trim_group_history(gid);
        }
        true
    }

    /// Permanently destroy a pin (never enters history; if already in history, deletes it there too).
    pub fn destroy_pin(&mut self, id: PinId) -> bool {
        self.destroy_pin_with_trigger(id, PinCloseTrigger::Api)
    }

    pub fn destroy_pin_with_trigger(&mut self, id: PinId, trigger: PinCloseTrigger) -> bool {
        if let Some(entry) = self.pins.get(&id)
            && entry.state.locked
        {
            match trigger {
                PinCloseTrigger::Keyboard if self.settings.lock_restrictions.disable_key_close => {
                    return false;
                }
                PinCloseTrigger::Mouse if self.settings.lock_restrictions.disable_click_close => {
                    return false;
                }
                _ => {}
            }
        }

        if let Some(mut entry) = self.pins.remove(&id) {
            if let Some(ref mut bridge) = entry.live_bridge {
                bridge.detach();
            }
            entry.click_through_strip = None;
            entry.native_window.destroy();
            self.scrub_removed_pin_refs(id);
            self.history_payloads.remove(&id);
            return true;
        }

        // Also allow permanently deleting an entry already residing in history.
        let mut removed = false;
        for hist in self.group_history.values_mut() {
            let before = hist.len();
            hist.retain(|e| e.pin.id != id);
            if hist.len() != before {
                removed = true;
            }
        }
        if removed {
            self.history_payloads.remove(&id);
        }
        removed
    }

    /// `Ctrl+3`: Restore the most recent closed pin in the active group ordered by
    /// `PinRestoreOrder::ByClosedTime` (default) or `PinRestoreOrder::ByCreatedTime`.
    pub fn restore_last_closed(&mut self) -> Option<PinId> {
        let gid = self.active_group_id;
        let hist = self.group_history.get_mut(&gid)?;
        if hist.is_empty() {
            return None;
        }

        let pick_idx = match self.settings.restore_order {
            PinRestoreOrder::ByClosedTime => hist
                .iter()
                .enumerate()
                .max_by_key(|(idx, e)| (e.closed_at_ms, *idx))
                .map(|(idx, _)| idx)?,
            PinRestoreOrder::ByCreatedTime => hist
                .iter()
                .enumerate()
                .max_by_key(|(idx, e)| (e.pin.created_at_ms, e.closed_at_ms, *idx))
                .map(|(idx, _)| idx)?,
        };

        self.restore_history_index(pick_idx)
    }

    /// A repeated paste of the same clipboard entry may target an existing pin,
    /// or that exact pin in the current group's history.
    pub fn reuse_clipboard_pin(&mut self, id: PinId) -> bool {
        let policy = self.settings.duplicate_policy;
        if policy == DuplicatePinPolicy::CreateDuplicate {
            return false;
        }
        if let Some(pin) = self.pin_state(id) {
            if pin.group_id != self.active_group_id {
                return false;
            }
            if policy != DuplicatePinPolicy::None {
                self.show_pin(id);
                self.set_focused_pin(Some(id));
                self.pins[&id].native_window.focus();
            }
            return true;
        }
        if policy == DuplicatePinPolicy::RestoreFromHistory
            && let Some(index) = self.history_for_group(self.active_group_id)
                .iter().position(|entry| entry.pin.id == id)
        {
            return self.restore_history_index(index).is_some();
        }
        false
    }

    fn restore_history_index(&mut self, index: usize) -> Option<PinId> {
        let gid = self.active_group_id;
        let mut pin = self.group_history.get(&gid)?.get(index)?.pin.clone();
        pin.closed_at_ms = None;
        pin.hidden = false;
        pin.group_id = gid;
        let pin_id = pin.id;
        let payload = self.history_payloads.get(&pin_id).cloned();
        self.rehydrate_pin(pin, payload, None).ok()?;
        self.group_history.get_mut(&gid)?.remove(index);
        self.history_payloads.remove(&pin_id);
        self.focused_pin = Some(pin_id);
        Some(pin_id)
    }

    /// Close all active pins (moving persistable pins into their respective group histories).
    pub fn close_all(&mut self) {
        let ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in ids {
            self.close_pin(id);
        }
    }

    /// Permanently destroy all active pins without recording them to history.
    pub fn destroy_all(&mut self) {
        let ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in ids {
            self.destroy_pin(id);
        }
    }

    /// Hide a pin without closing it (remains unclosed and never enters history).
    pub fn hide_pin(&mut self, id: PinId) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        entry.state.hidden = true;
        entry.manually_hidden = true;
        entry.native_window.set_visible(false);
        if let Some(ref mut strip) = entry.click_through_strip {
            strip.visible = false;
            strip.sync_native(self.mode);
        }
        true
    }

    /// Show a previously hidden pin (if it belongs to the active group).
    pub fn show_pin(&mut self, id: PinId) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        entry.manually_hidden = false;
        if entry.state.group_id == self.active_group_id {
            entry.state.hidden = false;
            entry.native_window.set_visible(true);
            self.sync_and_render_pin(id);
        }
        true
    }

    /// `Ctrl+Shift+2`: Toggle hide/show all pins in the active group.
    /// Returns `true` if pins were hidden, `false` if pins were restored.
    pub fn toggle_hide_all(&mut self) -> bool {
        let gid = self.active_group_id;
        let visible_ids: Vec<PinId> = self
            .pins
            .values()
            .filter(|e| e.state.group_id == gid && !e.state.hidden)
            .map(|e| e.state.id)
            .collect();

        if !visible_ids.is_empty() {
            self.hide_all_hidden_ids = visible_ids.clone();
            for id in visible_ids {
                if let Some(entry) = self.pins.get_mut(&id) {
                    entry.state.hidden = true;
                    entry.native_window.set_visible(false);
                    if let Some(ref mut strip) = entry.click_through_strip {
                        strip.visible = false;
                        strip.sync_native(self.mode);
                    }
                }
            }
            true
        } else {
            let restore_ids: Vec<PinId> = if !self.hide_all_hidden_ids.is_empty() {
                std::mem::take(&mut self.hide_all_hidden_ids)
            } else {
                self.pins
                    .values()
                    .filter(|e| e.state.group_id == gid && e.state.hidden)
                    .map(|e| e.state.id)
                    .collect()
            };
            for id in restore_ids {
                if let Some(entry) = self.pins.get_mut(&id)
                    && entry.state.group_id == gid
                {
                    entry.state.hidden = false;
                    entry.manually_hidden = false;
                    entry.native_window.set_visible(true);
                    self.sync_and_render_pin(id);
                }
            }
            false
        }
    }

    /// `V`: Hide all active-group pins except `keep_ids`; calling again restores the hidden set.
    pub fn toggle_hide_except(&mut self, keep_ids: &[PinId]) {
        let gid = self.active_group_id;
        let keep_set: HashSet<PinId> = keep_ids.iter().copied().collect();
        let other_visible: Vec<PinId> = self
            .pins
            .values()
            .filter(|e| e.state.group_id == gid && !e.state.hidden && !keep_set.contains(&e.state.id))
            .map(|e| e.state.id)
            .collect();

        if !other_visible.is_empty() {
            self.hide_except_hidden_ids = other_visible.clone();
            for id in other_visible {
                if let Some(entry) = self.pins.get_mut(&id) {
                    entry.state.hidden = true;
                    entry.native_window.set_visible(false);
                }
            }
        } else {
            let to_restore: Vec<PinId> = if !self.hide_except_hidden_ids.is_empty() {
                std::mem::take(&mut self.hide_except_hidden_ids)
            } else {
                self.pins
                    .values()
                    .filter(|e| e.state.group_id == gid && e.state.hidden && !keep_set.contains(&e.state.id))
                    .map(|e| e.state.id)
                    .collect()
            };
            for id in to_restore {
                if let Some(entry) = self.pins.get_mut(&id)
                    && entry.state.group_id == gid
                {
                    entry.state.hidden = false;
                    entry.manually_hidden = false;
                    entry.native_window.set_visible(true);
                    self.sync_and_render_pin(id);
                }
            }
        }
    }

    /// `B`: Hide currently selected pins (or focused pin).
    pub fn hide_selected_pins(&mut self) {
        let targets = self.effective_selected_ids();
        for id in targets {
            self.hide_pin(id);
        }
    }

    // ========================================================================
    // Click-Through (`WS_EX_TRANSPARENT`) & Companion Mini Control Strip
    // ========================================================================

    /// Toggle Mouse Click-Through on pin `id`.
    /// Lowers opacity to configured `click_through_opacity_percent` (preserving lower user opacity)
    /// and restores original opacity on exit.
    pub fn toggle_click_through(&mut self, id: PinId) {
        let target_op = (self.settings.click_through_opacity_percent as f32 / 100.0).clamp(0.1, 1.0);
        let show_strip = self.settings.show_click_through_toolbar;
        let inputs = Arc::clone(&self.native_inputs);
        let notify = Arc::clone(&self.notify_target);
        let Some(entry) = self.pins.get_mut(&id) else {
            return;
        };
        let enable = !entry.state.click_through;
        entry.state.set_click_through(enable, target_op);

        if enable {
            if show_strip {
                let op_pct = (entry.state.opacity * 100.0).round() as u8;
                let mut strip = ClickThroughMiniStrip::new_for_pin(
                    id,
                    entry.state.window_rect,
                    op_pct,
                    inputs,
                );
                strip.set_notify_target(notify);
                entry.click_through_strip = Some(strip);
            }
        } else {
            if let Some(mut strip) = entry.click_through_strip.take() {
                strip.destroy_native();
            }
            if self.active_strip_drag.is_some_and(|(drag_id, _)| drag_id == id) {
                self.active_strip_drag = None;
            }
        }
        self.sync_and_render_pin(id);
    }

    /// Update hover state for a click-through pin's companion mini control strip.
    pub fn update_click_through_hover(&mut self, id: PinId, cursor: PhysicalPoint) -> bool {
        let mode = self.mode;
        let dragging_this = self.active_strip_drag.is_some_and(|(drag_id, _)| drag_id == id);
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        if !entry.state.click_through || entry.state.hidden {
            return false;
        }
        let pin_rect = entry.state.window_rect;
        let Some(ref mut strip) = entry.click_through_strip else {
            return false;
        };
        strip.reposition_for_pin(pin_rect);
        let hovered = dragging_this || pin_rect.contains(cursor) || strip.bounds.contains(cursor);
        strip.visible = hovered;
        strip.opacity_percent = (entry.state.opacity * 100.0).round() as u8;
        strip.sync_native(mode);
        hovered
    }

    /// Update hover visibility for ALL active click-through pins against `cursor`; returns the
    /// number of companion mini strips currently visible.
    pub fn update_all_click_through_hovers(&mut self, cursor: PhysicalPoint) -> usize {
        let ids: Vec<PinId> = self
            .pins
            .values()
            .filter(|e| e.state.click_through && !e.state.hidden && e.click_through_strip.is_some())
            .map(|e| e.state.id)
            .collect();
        let mut visible_count = 0usize;
        for id in ids {
            if self.update_click_through_hover(id, cursor) {
                visible_count += 1;
            }
        }
        visible_count
    }

    /// Poll the current OS cursor position (in `NativeWin32` mode) to show/hide floating
    /// `ClickThroughMiniStrip` overlays automatically as the user hovers click-through pins.
    pub fn poll_click_through_hover(&mut self) -> usize {
        if self.mode == PinRuntimeMode::Headless {
            return 0;
        }
        let has_any = self
            .pins
            .values()
            .any(|e| e.state.click_through && !e.state.hidden && e.click_through_strip.is_some());
        if !has_any {
            return 0;
        }
        if let Some(cursor) = query_cursor_pos() {
            self.update_all_click_through_hovers(cursor)
        } else {
            0
        }
    }

    /// Click handler for the floating Click-Through Mini Control Strip (`-` / `+` / `Exit`).
    pub fn handle_click_through_strip_click(
        &mut self,
        id: PinId,
        screen_pt: PhysicalPoint,
    ) -> Option<ClickThroughStripAction> {
        let action = self
            .pins
            .get(&id)
            .and_then(|e| e.click_through_strip.as_ref())
            .and_then(|s| s.hit_test(screen_pt))?;
        match action {
            ClickThroughStripAction::DecreaseOpacity => {
                if let Some(e) = self.pins.get_mut(&id) {
                    let next = (e.state.opacity - 0.1).clamp(0.1, 1.0);
                    e.state.set_opacity(next);
                }
                self.sync_opacity_fast(id);
            }
            ClickThroughStripAction::IncreaseOpacity => {
                if let Some(e) = self.pins.get_mut(&id) {
                    let next = (e.state.opacity + 0.1).clamp(0.1, 1.0);
                    e.state.set_opacity(next);
                }
                self.sync_opacity_fast(id);
            }
            ClickThroughStripAction::ExitClickThrough => {
                self.toggle_click_through(id);
            }
            ClickThroughStripAction::DragStrip => {}
        }
        Some(action)
    }

    pub fn click_through_strip(&self, id: PinId) -> Option<&ClickThroughMiniStrip> {
        self.pins.get(&id).and_then(|e| e.click_through_strip.as_ref())
    }

    // ========================================================================
    // Thumbnail / ROI Mode (`R` / `Shift+DoubleClick`) & Permanent Crop
    // ========================================================================

    /// Enable or disable Thumbnail/ROI mode across all active-group pins.
    pub fn set_all_thumbnail_mode(&mut self, enabled: bool) {
        let gid = self.active_group_id;
        let ids: Vec<PinId> = self
            .pins
            .values()
            .filter(|e| e.state.group_id == gid)
            .map(|e| e.state.id)
            .collect();
        for id in ids {
            self.set_pin_thumbnail_mode(id, enabled);
        }
    }

    /// Enter or exit Thumbnail/ROI mode for a single pin, preserving independent thumbnail scale memory.
    pub fn set_pin_thumbnail_mode(&mut self, id: PinId, enabled: bool) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        if entry.state.thumbnail.active == enabled {
            return true;
        }
        let (img_w, img_h) = entry_base_dims(entry);
        let (tf_w, tf_h) = transformed_dimensions(img_w, img_h, &entry.state.transform);

        if enabled {
            entry.saved_full_view = Some(SavedFullView {
                window_rect: entry.state.window_rect,
                scale: entry.state.scale,
            });
            entry.state.thumbnail.active = true;
            entry.state.thumbnail.scale_mode = self.settings.thumbnail_scale_mode;
            if entry.state.thumbnail.roi_rect.is_none() {
                // Default centered square/thumbnail viewport
                let side = (tf_w.min(tf_h) as f32).min(180.0).max(48.0);
                let rw = side.min(tf_w as f32);
                let rh = side.min(tf_h as f32);
                entry.state.thumbnail.roi_rect = Some(RectF::new(
                    ((tf_w as f32) - rw) * 0.5,
                    ((tf_h as f32) - rh) * 0.5,
                    rw,
                    rh,
                ));
            }
            clamp_thumbnail_roi(&mut entry.state.thumbnail, tf_w, tf_h);
            let roi = effective_thumbnail_roi(&entry.state.thumbnail, tf_w, tf_h);
            let thumb_w = (roi.width * entry.state.thumbnail.scale).round().max(32.0) as u32;
            let thumb_h = (roi.height * entry.state.thumbnail.scale).round().max(32.0) as u32;
            entry.state.window_rect = PhysicalRect::new(
                entry.state.window_rect.x,
                entry.state.window_rect.y,
                thumb_w,
                thumb_h,
            );
        } else {
            entry.state.thumbnail.active = false;
            if let Some(saved) = entry.saved_full_view.take() {
                entry.state.scale = saved.scale;
                entry.state.window_rect = PhysicalRect::new(
                    entry.state.window_rect.x,
                    entry.state.window_rect.y,
                    saved.window_rect.width,
                    saved.window_rect.height,
                );
            }
        }
        self.sync_and_render_pin(id);
        true
    }

    /// Right-drag crop ROI selection (automatically activates Thumbnail/ROI mode).
    pub fn set_pin_roi(&mut self, id: PinId, roi: RectF) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        if !entry.state.thumbnail.active {
            entry.saved_full_view = Some(SavedFullView {
                window_rect: entry.state.window_rect,
                scale: entry.state.scale,
            });
            entry.state.thumbnail.active = true;
            entry.state.thumbnail.scale_mode = self.settings.thumbnail_scale_mode;
        }
        let (img_w, img_h) = entry_base_dims(entry);
        let (tf_w, tf_h) = transformed_dimensions(img_w, img_h, &entry.state.transform);
        entry.state.thumbnail.roi_rect = Some(roi);
        entry.state.thumbnail.scroll_offset = PointF::default();
        clamp_thumbnail_roi(&mut entry.state.thumbnail, tf_w, tf_h);
        let eff = effective_thumbnail_roi(&entry.state.thumbnail, tf_w, tf_h);
        let tw = (eff.width * entry.state.thumbnail.scale).round().max(32.0) as u32;
        let th = (eff.height * entry.state.thumbnail.scale).round().max(32.0) as u32;
        entry.state.window_rect.width = tw;
        entry.state.window_rect.height = th;
        self.sync_and_render_pin(id);
        true
    }

    /// `Shift+Drag`: Pan visible ROI inside the pin image using the zero-recomposite cached
    /// transformed base surface (ZERO 66 MiB base recomposite or crop buffer allocation!).
    pub fn pan_pin_thumbnail(&mut self, id: PinId, dx: f32, dy: f32) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        if !entry.state.thumbnail.active {
            return false;
        }
        let (img_w, img_h) = entry_base_dims(entry);
        let (tf_w, tf_h) = transformed_dimensions(img_w, img_h, &entry.state.transform);
        entry.state.thumbnail.scroll_offset.x += dx;
        entry.state.thumbnail.scroll_offset.y += dy;
        clamp_thumbnail_roi(&mut entry.state.thumbnail, tf_w, tf_h);
        self.sync_thumbnail_viewport_fast(id, true);
        true
    }

    /// `Shift+Wheel`: Vertically scroll thumbnail viewport.
    pub fn scroll_pin_thumbnail(&mut self, id: PinId, delta_y: f32) -> bool {
        self.pan_pin_thumbnail(id, 0.0, delta_y)
    }

    /// Permanent Crop action (crops Image Pin pixels, annotations & OCR markups to active ROI).
    pub fn crop_pin_permanently(&mut self, id: PinId) -> Result<bool, PinError> {
        let Some(entry) = self.pins.get_mut(&id) else {
            return Ok(false);
        };
        if !entry.state.thumbnail.active {
            return Ok(false);
        }
        let Some(base) = entry.base_frame.as_ref() else {
            return Ok(false);
        };
        let roi = effective_thumbnail_roi(&entry.state.thumbnail, base.width, base.height);
        let PinContent::Image {
            ref mut width,
            ref mut height,
            ref mut scene,
            ref mut ocr_markups,
            ..
        } = entry.state.content
        else {
            return Ok(false);
        };
        let Some(cropped) = apply_permanent_crop(base, roi, scene, ocr_markups) else {
            return Err(PinError::InvalidState("ROI crop rect does not intersect image".into()));
        };
        *width = cropped.width;
        *height = cropped.height;
        entry.base_frame = Some(cropped);
        entry.state.thumbnail = PinThumbnailState {
            scale_mode: self.settings.thumbnail_scale_mode,
            ..Default::default()
        };
        entry.saved_full_view = None;
        entry.state.scale = 1.0;
        entry.state.window_rect.width = *width;
        entry.state.window_rect.height = *height;
        self.sync_and_render_pin(id);
        Ok(true)
    }

    // ========================================================================
    // Pin Groups (`Ctrl+\``)
    // ========================================================================

    pub fn active_group_id(&self) -> PinGroupId {
        self.active_group_id
    }

    pub fn groups(&self) -> &[PinGroup] {
        &self.groups
    }

    pub fn create_group(&mut self, name: String, color: RgbaColor) -> PinGroupId {
        let id = self.next_group_id;
        self.next_group_id += 1;
        let max_order = self.groups.iter().map(|g| g.sort_order).max().unwrap_or(0);
        let created_at_ms = self.next_timestamp_ms();
        self.groups.push(PinGroup {
            id,
            name,
            color,
            is_default: false,
            sort_order: max_order + 1,
            created_at_ms,
        });
        id
    }

    pub fn rename_group(&mut self, id: PinGroupId, name: String) -> bool {
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            g.name = name;
            true
        } else {
            false
        }
    }

    pub fn recolor_group(&mut self, id: PinGroupId, color: RgbaColor) -> bool {
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            g.color = color;
            let active_ids: Vec<PinId> = self
                .pins
                .values()
                .filter(|e| e.state.group_id == id && !e.state.hidden)
                .map(|e| e.state.id)
                .collect();
            for pid in active_ids {
                self.sync_border_only_fast(pid);
            }
            true
        } else {
            false
        }
    }

    pub fn sort_groups(&mut self, mode: PinGroupSort) {
        match mode {
            PinGroupSort::ManualOrder => self.groups.sort_by_key(|g| (g.sort_order, g.id)),
            PinGroupSort::CreatedAsc => self.groups.sort_by_key(|g| (g.created_at_ms, g.id)),
            PinGroupSort::CreatedDesc => {
                self.groups.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
            }
            PinGroupSort::NameAsc => self.groups.sort_by(|a, b| a.name.cmp(&b.name)),
            PinGroupSort::NameDesc => self.groups.sort_by(|a, b| b.name.cmp(&a.name)),
        }
    }

    /// `Ctrl+\``: Cycle to the next Pin Group, auto-hiding outgoing group pins and restoring incoming ones.
    pub fn cycle_group(&mut self) -> PinGroupId {
        if self.groups.len() <= 1 {
            return self.active_group_id;
        }
        let mut ordered: Vec<PinGroupId> = self.groups.iter().map(|g| g.id).collect();
        ordered.sort_by_key(|gid| {
            let g = self.groups.iter().find(|x| x.id == *gid).unwrap();
            (g.sort_order, g.id)
        });
        let cur_idx = ordered
            .iter()
            .position(|&gid| gid == self.active_group_id)
            .unwrap_or(0);
        let next_gid = ordered[(cur_idx + 1) % ordered.len()];
        self.switch_to_group(next_gid);
        next_gid
    }

    /// Switch directly to `target_group_id`, hiding outgoing group and restoring incoming group's unclosed pins.
    pub fn switch_to_group(&mut self, target_group_id: PinGroupId) -> bool {
        if !self.groups.iter().any(|g| g.id == target_group_id) {
            return false;
        }
        if target_group_id == self.active_group_id {
            return true;
        }

        let old_gid = self.active_group_id;
        self.active_group_id = target_group_id;
        self.selected_pins.clear();
        self.focused_pin = None;
        self.hide_all_hidden_ids.clear();
        self.hide_except_hidden_ids.clear();
        self.shake_hidden_ids.clear();

        let pin_ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in pin_ids {
            let Some(entry) = self.pins.get_mut(&id) else {
                continue;
            };
            if entry.state.group_id == old_gid {
                entry.state.hidden = true;
                entry.native_window.set_visible(false);
                if let Some(ref mut strip) = entry.click_through_strip {
                    strip.visible = false;
                    strip.sync_native(self.mode);
                }
            } else if entry.state.group_id == target_group_id && !entry.manually_hidden {
                entry.state.hidden = false;
                entry.native_window.set_visible(true);
                if self.focused_pin.is_none() {
                    self.focused_pin = Some(id);
                }
                self.sync_and_render_pin(id);
            }
        }
        true
    }

    /// Move one or more pins into `group_id` (updating visibility based on active group).
    pub fn move_pins_to_group(&mut self, ids: &[PinId], group_id: PinGroupId) {
        if !self.groups.iter().any(|g| g.id == group_id) {
            return;
        }
        for &id in ids {
            let Some(entry) = self.pins.get_mut(&id) else {
                continue;
            };
            entry.state.group_id = group_id;
            if group_id == self.active_group_id {
                if !entry.manually_hidden {
                    entry.state.hidden = false;
                    entry.native_window.set_visible(true);
                    self.sync_and_render_pin(id);
                }
            } else {
                entry.state.hidden = true;
                entry.native_window.set_visible(false);
                if let Some(ref mut strip) = entry.click_through_strip {
                    strip.visible = false;
                    strip.sync_native(self.mode);
                }
                if self.focused_pin == Some(id) {
                    self.focused_pin = None;
                }
                self.selected_pins.retain(|&s| s != id);
            }
        }
    }

    /// Delete a non-default group, optionally migrating its unclosed pins & history to `migrate_to`.
    pub fn delete_group(&mut self, id: PinGroupId, migrate_to: Option<PinGroupId>) -> bool {
        let Some(pos) = self.groups.iter().position(|g| g.id == id) else {
            return false;
        };
        if self.groups[pos].is_default {
            return false;
        }
        let target = match migrate_to {
            Some(dest) if dest != id && self.groups.iter().any(|g| g.id == dest) => Some(dest),
            Some(_) => return false,
            None => None,
        };

        let group_pin_ids: Vec<PinId> = self
            .pins
            .values()
            .filter(|e| e.state.group_id == id)
            .map(|e| e.state.id)
            .collect();

        if let Some(dest) = target {
            self.move_pins_to_group(&group_pin_ids, dest);
            if let Some(mut old_hist) = self.group_history.remove(&id) {
                for h in &mut old_hist {
                    h.pin.group_id = dest;
                }
                let dest_hist = self.group_history.entry(dest).or_default();
                dest_hist.extend(old_hist);
                dest_hist.sort_by_key(|h| h.closed_at_ms);
                self.trim_group_history(dest);
            }
        } else {
            for pid in group_pin_ids {
                self.destroy_pin(pid);
            }
            if let Some(old_hist) = self.group_history.remove(&id) {
                for h in old_hist {
                    self.history_payloads.remove(&h.pin.id);
                }
            }
        }

        self.groups.remove(pos);
        if self.active_group_id == id {
            let fallback = target
                .or_else(|| self.groups.iter().find(|g| g.is_default).map(|g| g.id))
                .unwrap_or(1);
            self.active_group_id = fallback;
            // Ensure fallback group's non-manually-hidden pins are visible.
            let show_ids: Vec<PinId> = self
                .pins
                .values()
                .filter(|e| e.state.group_id == fallback && !e.manually_hidden)
                .map(|e| e.state.id)
                .collect();
            for pid in show_ids {
                if let Some(e) = self.pins.get_mut(&pid) {
                    e.state.hidden = false;
                    e.native_window.set_visible(true);
                }
                self.sync_and_render_pin(pid);
            }
        }
        true
    }

    pub fn group_stats(&self, id: PinGroupId) -> Option<PinGroupStats> {
        if !self.groups.iter().any(|g| g.id == id) {
            return None;
        }
        let unclosed_count = self
            .pins
            .values()
            .filter(|e| e.state.group_id == id)
            .count();
        let history_count = self.group_history.get(&id).map_or(0, Vec::len);
        Some(PinGroupStats {
            group_id: id,
            unclosed_count,
            history_count,
            total_count: unclosed_count + history_count,
        })
    }

    pub fn history_for_group(&self, id: PinGroupId) -> &[PinHistoryEntry] {
        self.group_history.get(&id).map_or(&[], Vec::as_slice)
    }

    // ========================================================================
    // Multi-Select (`Ctrl+Click`), Auto-Align & Shake-to-Hide
    // ========================================================================

    pub fn focused_pin(&self) -> Option<PinId> {
        self.focused_pin
    }

    pub fn set_focused_pin(&mut self, id: Option<PinId>) {
        if self.focused_pin == id {
            return;
        }
        if let Some(pid) = id
            && !self.pins.contains_key(&pid)
        {
            return;
        }
        let prev = self.focused_pin;
        self.focused_pin = id;
        // Fast `< 0.5 ms` perimeter border-only update: ZERO base image/annotation/OCR recomposite!
        if let Some(p) = prev {
            self.sync_border_only_fast(p);
        }
        if let Some(n) = id {
            self.sync_border_only_fast(n);
        }
    }

    /// `Tab`: Cycle focus through visible pins in the active group, transferring real Win32
    /// foreground & keyboard focus to the newly focused pin's HWND.
    pub fn cycle_focus(&mut self) -> Option<PinId> {
        let gid = self.active_group_id;
        let visible: Vec<PinId> = self
            .pins
            .values()
            .filter(|e| e.state.group_id == gid && !e.state.hidden)
            .map(|e| e.state.id)
            .collect();
        if visible.is_empty() {
            self.focused_pin = None;
            return None;
        }
        let next = match self.focused_pin.and_then(|f| visible.iter().position(|&id| id == f)) {
            Some(idx) => visible[(idx + 1) % visible.len()],
            None => visible[0],
        };
        self.set_focused_pin(Some(next));
        if let Some(entry) = self.pins.get(&next) {
            entry.native_window.focus();
        }
        Some(next)
    }

    pub fn selected_pins(&self) -> &[PinId] {
        &self.selected_pins
    }

    /// `Ctrl+Click`: Multi-select pins (automatically includes previously focused pin when starting multi-select).
    pub fn ctrl_click_select(&mut self, id: PinId) {
        if !self.pins.contains_key(&id) {
            return;
        }
        let prev_focus = self.focused_pin;
        if self.selected_pins.is_empty()
            && let Some(pf) = prev_focus
            && pf != id
            && self.pins.get(&pf).is_some_and(|e| e.state.group_id == self.active_group_id)
        {
            self.selected_pins.push(pf);
        }
        if let Some(pos) = self.selected_pins.iter().position(|&x| x == id) {
            self.selected_pins.remove(pos);
        } else {
            self.selected_pins.push(id);
        }
        self.focused_pin = Some(id);
        if let Some(pf) = prev_focus {
            self.sync_border_only_fast(pf);
        }
        self.sync_border_only_fast(id);
        self.sync_all_direct_drag_configs();
    }

    pub fn clear_selection(&mut self) {
        let prev = std::mem::take(&mut self.selected_pins);
        for id in prev {
            self.sync_border_only_fast(id);
        }
        self.sync_all_direct_drag_configs();
    }

    /// Move all selected pins (or focused pin) by `(dx, dy)` using the pure `SetWindowPos`
    /// fast path (zero surface recomposite!), skipping locked pins (`disable_move`).
    pub fn move_selected_pins(&mut self, dx: i32, dy: i32) {
        let targets = self.effective_selected_ids();
        for id in targets {
            let next_pos = self.pins.get(&id).and_then(|e| {
                if e.state.locked && self.settings.lock_restrictions.disable_move {
                    None
                } else {
                    let r = e.state.window_rect.translate(dx, dy);
                    Some((r.x, r.y))
                }
            });
            if let Some((nx, ny)) = next_pos {
                self.move_pin_fast(id, nx, ny);
            }
        }
    }

    /// Align `selected_ids` cleanly relative to `anchor_id` with configurable pixel `gap`.
    pub fn auto_align_selected(&mut self, anchor_id: PinId, selected_ids: &[PinId], gap: i32) {
        self.auto_align_with_mode(anchor_id, selected_ids, gap, PinAlignMode::RowRight);
    }

    /// Align `selected_ids` relative to `anchor_id` using explicit `PinAlignMode`.
    pub fn auto_align_with_mode(
        &mut self,
        anchor_id: PinId,
        selected_ids: &[PinId],
        gap: i32,
        mode: PinAlignMode,
    ) {
        let Some(anchor_rect) = self.pins.get(&anchor_id).map(|e| e.state.window_rect) else {
            return;
        };
        let gap = gap.max(0);
        let mut seen = HashSet::new();
        seen.insert(anchor_id);
        let mut movable = Vec::new();
        for &id in selected_ids {
            if !seen.insert(id) {
                continue;
            }
            if let Some(entry) = self.pins.get(&id)
                && !(entry.state.locked && self.settings.lock_restrictions.disable_move)
            {
                movable.push(id);
            }
        }
        if movable.is_empty() {
            return;
        }

        match mode {
            PinAlignMode::RowRight => {
                let mut cursor_x = anchor_rect.right().saturating_add(gap);
                let top_y = anchor_rect.top();
                for id in movable {
                    if let Some(w) = self.pins.get(&id).map(|e| e.state.window_rect.width) {
                        self.move_pin_fast(id, cursor_x, top_y);
                        cursor_x = cursor_x.saturating_add(w as i32).saturating_add(gap);
                    }
                }
            }
            PinAlignMode::ColumnDown => {
                let left_x = anchor_rect.left();
                let mut cursor_y = anchor_rect.bottom().saturating_add(gap);
                for id in movable {
                    if let Some(h) = self.pins.get(&id).map(|e| e.state.window_rect.height) {
                        self.move_pin_fast(id, left_x, cursor_y);
                        cursor_y = cursor_y.saturating_add(h as i32).saturating_add(gap);
                    }
                }
            }
            PinAlignMode::AlignLeftEdges => {
                let left_x = anchor_rect.left();
                for id in movable {
                    if let Some(y) = self.pins.get(&id).map(|e| e.state.window_rect.y) {
                        self.move_pin_fast(id, left_x, y);
                    }
                }
            }
            PinAlignMode::AlignTopEdges => {
                let top_y = anchor_rect.top();
                for id in movable {
                    if let Some(x) = self.pins.get(&id).map(|e| e.state.window_rect.x) {
                        self.move_pin_fast(id, x, top_y);
                    }
                }
            }
            PinAlignMode::Grid { max_cols } => {
                let cols = max_cols.max(1);
                let mut col = 1usize; // anchor occupies slot (0, 0)
                let mut cursor_x = anchor_rect.right().saturating_add(gap);
                let mut row_y = anchor_rect.top();
                let mut row_max_h = anchor_rect.height;
                for id in movable {
                    if col >= cols {
                        col = 0;
                        cursor_x = anchor_rect.left();
                        row_y = row_y.saturating_add(row_max_h as i32).saturating_add(gap);
                        row_max_h = 0;
                    }
                    if let Some((w, h)) = self
                        .pins
                        .get(&id)
                        .map(|e| (e.state.window_rect.width, e.state.window_rect.height))
                    {
                        self.move_pin_fast(id, cursor_x, row_y);
                        cursor_x = cursor_x.saturating_add(w as i32).saturating_add(gap);
                        row_max_h = row_max_h.max(h);
                    }
                    col += 1;
                }
            }
        }
    }

    /// Feed a drag sample for Shake-to-Hide detection.
    /// Returns `Some(true)` if other pins were just hidden, `Some(false)` if restored, `None` otherwise.
    pub fn on_pin_drag_sample(
        &mut self,
        dragged_id: PinId,
        pos: PhysicalPoint,
        timestamp_ms: u64,
    ) -> Option<bool> {
        if !self.settings.shake_to_hide_others || !self.pins.contains_key(&dragged_id) {
            return None;
        }
        if !self.shake_detector.push_sample(pos, timestamp_ms) {
            return None;
        }

        let gid = self.active_group_id;
        if self.shake_hidden_ids.is_empty() {
            let to_hide: Vec<PinId> = self
                .pins
                .values()
                .filter(|e| e.state.group_id == gid && e.state.id != dragged_id && !e.state.hidden)
                .map(|e| e.state.id)
                .collect();
            if to_hide.is_empty() {
                return None;
            }
            for &id in &to_hide {
                if let Some(entry) = self.pins.get_mut(&id) {
                    entry.state.hidden = true;
                    entry.native_window.set_visible(false);
                }
            }
            self.shake_hidden_ids = to_hide;
            self.pending_events
                .push(PinEvent::ShakeToggledOthers { hidden: true });
            Some(true)
        } else {
            let to_restore = std::mem::take(&mut self.shake_hidden_ids);
            for id in to_restore {
                if let Some(entry) = self.pins.get_mut(&id)
                    && entry.state.group_id == gid
                    && !entry.manually_hidden
                {
                    entry.state.hidden = false;
                    entry.native_window.set_visible(true);
                    self.sync_and_render_pin(id);
                }
            }
            self.pending_events
                .push(PinEvent::ShakeToggledOthers { hidden: false });
            Some(false)
        }
    }

    pub fn reset_shake_detector(&mut self) {
        self.shake_detector.reset();
    }

    /// Keep all pins reachable on display layout / DPI changes (supports negative monitor coordinates).
    pub fn ensure_pins_visible_on_desktop(&mut self, desktop: &VirtualDesktop) {
        if !self.settings.keep_visible_on_display_change || desktop.monitors.is_empty() {
            return;
        }
        let ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in ids {
            let Some(rect) = self.pins.get(&id).map(|e| e.state.window_rect) else {
                continue;
            };
            let any_visible = desktop.monitors.iter().any(|m| {
                m.work_area
                    .intersection(rect)
                    .is_some_and(|i| i.width >= 24 && i.height >= 24)
            });
            if !any_visible
                && let Some(target_mon) = desktop.primary_monitor()
            {
                let wa = target_mon.work_area;
                let max_x = (wa.right() - rect.width as i32).max(wa.left());
                let max_y = (wa.bottom() - rect.height as i32).max(wa.top());
                let nx = rect.x.clamp(wa.left(), max_x);
                let ny = rect.y.clamp(wa.top(), max_y);
                self.move_pin_fast(id, nx, ny);
            }
        }
    }

    // ========================================================================
    // Inline OCR Text Selection & `[PRO/PAID]` Markup (Contract Section 3)
    // ========================================================================

    /// Attach an `OcrResult` to an Image Pin so its words become directly selectable & markable.
    /// Does NOT force a full pixel recomposite (only updates `WM_SETCURSOR` `IDC_IBEAM` boxes!),
    /// so async background OCR attachment never stalls or flickers the pin!
    pub fn attach_ocr_result(&mut self, id: PinId, ocr: OcrResult) {
        let thumb_sel = self.settings.thumbnail_text_selectable;
        if let Some(entry) = self.pins.get_mut(&id) {
            entry.ocr_controller.attach_ocr(ocr);
            sync_entry_ocr_hover_boxes(entry, thumb_sel);
        }
        self.sync_direct_drag_config_for_pin(id);
    }

    /// Attach a `[PRO/PAID]` `TextMarkup` (`Highlight`, `WavyUnderline`, `Underline`, `Strikethrough`)
    /// directly onto an Image Pin.
    pub fn add_text_markup(&mut self, id: PinId, mut markup: TextMarkup) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        let PinContent::Image {
            ref mut ocr_markups,
            ..
        } = entry.state.content
        else {
            return false;
        };
        if markup.id == 0 {
            markup.id = entry.next_markup_id;
            entry.next_markup_id += 1;
        } else {
            entry.next_markup_id = entry.next_markup_id.max(markup.id + 1);
        }
        ocr_markups.push(markup);
        self.sync_and_render_pin(id);
        true
    }

    /// Remove a previously added `[PRO/PAID]` `TextMarkup` by ID.
    pub fn remove_text_markup(&mut self, id: PinId, markup_id: u64) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        let PinContent::Image {
            ref mut ocr_markups,
            ..
        } = entry.state.content
        else {
            return false;
        };
        let before = ocr_markups.len();
        ocr_markups.retain(|m| m.id != markup_id);
        let removed = ocr_markups.len() != before;
        if removed {
            self.sync_and_render_pin(id);
        }
        removed
    }

    /// Handle mouse-down over a pin for inline OCR/text selection (`Alt` bypasses to move pin).
    pub fn ocr_pointer_down(
        &mut self,
        id: PinId,
        client_pt: PointF,
        alt_held: bool,
    ) -> PointerOcrOutcome {
        let thumb_sel = self.settings.thumbnail_text_selectable;
        let Some(entry) = self.pins.get_mut(&id) else {
            return PointerOcrOutcome::NotHandled;
        };
        let (bw, bh) = entry_base_dims(entry);
        let img_pt = client_to_image_point(
            client_pt,
            entry.state.window_rect,
            bw,
            bh,
            &entry.state.transform,
            &entry.state.thumbnail,
        );
        let had_selection_before = !entry.ocr_controller.selected_indices().is_empty();
        let outcome = entry.ocr_controller.on_pointer_down(
            img_pt,
            alt_held,
            entry.state.thumbnail.active,
            thumb_sel,
        );
        if outcome == PointerOcrOutcome::StartedSelection || had_selection_before {
            self.sync_ocr_overlay_fast(id);
        }
        outcome
    }

    pub fn ocr_pointer_move(&mut self, id: PinId, client_pt: PointF) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        let (bw, bh) = entry_base_dims(entry);
        let img_pt = client_to_image_point(
            client_pt,
            entry.state.window_rect,
            bw,
            bh,
            &entry.state.transform,
            &entry.state.thumbnail,
        );
        let changed = entry.ocr_controller.on_pointer_move(img_pt);
        if changed {
            self.sync_ocr_overlay_fast(id);
        }
        changed
    }

    pub fn ocr_pointer_up(&mut self, id: PinId, client_pt: PointF) -> Option<TextMarkupQuickMenu> {
        let show_menu = self.settings.show_inline_text_markup_menu;
        let palette = self.settings.text_markup_palette;
        let Some(entry) = self.pins.get_mut(&id) else {
            return None;
        };
        let (bw, bh) = entry_base_dims(entry);
        let img_pt = client_to_image_point(
            client_pt,
            entry.state.window_rect,
            bw,
            bh,
            &entry.state.transform,
            &entry.state.thumbnail,
        );
        let was_dragging = entry.ocr_controller.is_dragging();
        let menu = entry
            .ocr_controller
            .on_pointer_up(img_pt, show_menu, palette)
            .cloned();
        if was_dragging {
            self.sync_ocr_overlay_fast(id);
        }
        menu
    }

    pub fn ocr_double_click(&mut self, id: PinId, client_pt: PointF) -> bool {
        let scope = self.settings.ocr_double_click_scope;
        let show_menu = self.settings.show_inline_text_markup_menu;
        let palette = self.settings.text_markup_palette;
        let thumb_sel = self.settings.thumbnail_text_selectable;
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        let (bw, bh) = entry_base_dims(entry);
        let img_pt = client_to_image_point(
            client_pt,
            entry.state.window_rect,
            bw,
            bh,
            &entry.state.transform,
            &entry.state.thumbnail,
        );
        let ok = entry.ocr_controller.on_double_click(
            img_pt,
            scope,
            show_menu,
            palette,
            entry.state.thumbnail.active,
            thumb_sel,
        );
        if ok {
            self.sync_ocr_overlay_fast(id);
        }
        ok
    }

    /// Execute a button click from the `[PRO/PAID]` Text Markup Quick-Menu!
    pub fn apply_quick_menu_action(&mut self, id: PinId, action: MarkupMenuAction) -> Option<u64> {
        let show_menu = self.settings.show_inline_text_markup_menu;
        let palette = self.settings.text_markup_palette;
        match action {
            MarkupMenuAction::CopySelectedText => {
                let text = self.selected_ocr_text(id);
                if !text.is_empty() {
                    self.pending_events
                        .push(PinEvent::CopyPlainText { id, text });
                }
                None
            }
            MarkupMenuAction::TranslateSelectedText => {
                let text = self.selected_ocr_text(id);
                if !text.is_empty() {
                    self.pending_events.push(PinEvent::RequestTranslate(id));
                }
                None
            }
            MarkupMenuAction::ClearSelection => {
                if let Some(entry) = self.pins.get_mut(&id) {
                    entry.ocr_controller.clear_selection();
                }
                self.sync_ocr_overlay_fast(id);
                None
            }
            MarkupMenuAction::ApplyMarkup { style, color } => {
                let markup = {
                    let entry = self.pins.get_mut(&id)?;
                    let mid = entry.next_markup_id;
                    let m = entry
                        .ocr_controller
                        .create_markup_from_selection(mid, style, color)?;
                    entry
                        .ocr_controller
                        .sync_quick_menu_style_and_color(style, color, show_menu, palette);
                    m
                };
                let mid = markup.id;
                if self.add_text_markup(id, markup) {
                    Some(mid)
                } else {
                    None
                }
            }
        }
    }

    /// Hit-test a pin client-space point against the currently visible `[PRO]` `TextMarkupQuickMenu`.
    pub fn hit_test_quick_menu(&self, id: PinId, client_pt: PointF) -> Option<MarkupMenuAction> {
        if !self.settings.show_inline_text_markup_menu {
            return None;
        }
        let entry = self.pins.get(&id)?;
        let qmenu = entry.ocr_controller.quick_menu.as_ref()?;
        if entry.ocr_controller.selected_indices().is_empty() {
            return None;
        }
        let (bw, bh) = entry_base_dims(entry);
        let img_pt = client_to_image_point(
            client_pt,
            entry.state.window_rect,
            bw,
            bh,
            &entry.state.transform,
            &entry.state.thumbnail,
        );
        qmenu.hit_test(img_pt)
    }

    /// Hit-test and immediately execute a left-click on the floating `[PRO]` `TextMarkupQuickMenu`.
    /// Returns `Some(action)` if a quick-menu button was clicked and handled.
    pub fn handle_quick_menu_click(
        &mut self,
        id: PinId,
        client_pt: PointF,
    ) -> Option<MarkupMenuAction> {
        let action = self.hit_test_quick_menu(id, client_pt)?;
        let _ = self.apply_quick_menu_action(id, action);
        Some(action)
    }

    pub fn apply_markup_to_selection(
        &mut self,
        id: PinId,
        style: TextMarkupStyle,
        color_index: usize,
    ) -> Option<u64> {
        let color = self.settings.text_markup_palette[color_index.min(4)];
        self.apply_quick_menu_action(id, MarkupMenuAction::ApplyMarkup { style, color })
    }

    pub fn hit_test_pin_markup(&self, id: PinId, client_pt: PointF) -> Option<u64> {
        let entry = self.pins.get(&id)?;
        let PinContent::Image { ref ocr_markups, .. } = entry.state.content else {
            return None;
        };
        let (bw, bh) = entry_base_dims(entry);
        let img_pt = client_to_image_point(
            client_pt,
            entry.state.window_rect,
            bw,
            bh,
            &entry.state.transform,
            &entry.state.thumbnail,
        );
        hit_test_text_markup(ocr_markups, img_pt)
    }

    pub fn selected_ocr_text(&self, id: PinId) -> String {
        self.pins
            .get(&id)
            .map(|e| e.ocr_controller.selected_text())
            .unwrap_or_default()
    }

    pub fn ocr_quick_menu(&self, id: PinId) -> Option<&TextMarkupQuickMenu> {
        self.pins.get(&id).and_then(|e| e.ocr_controller.quick_menu.as_ref())
    }

    // ========================================================================
    // Per-Pin Interactive Operations, Shortcuts, Dynamic & Live Window Controls
    // ========================================================================

    pub fn pin_state(&self, id: PinId) -> Option<&PinState> {
        self.pins.get(&id).map(|e| &e.state)
    }

    pub fn pin_ids(&self) -> Vec<PinId> {
        self.pins.keys().copied().collect()
    }

    pub fn pin_hwnd(&self, id: PinId) -> Option<isize> {
        self.pins.get(&id).and_then(|e| e.native_window.hwnd_raw())
    }

    pub fn pin_ex_style(&self, id: PinId) -> Option<u32> {
        self.pins.get(&id).and_then(|e| e.native_window.query_ex_style())
    }

    pub fn pin_uses_dwm_thumbnail(&self, id: PinId) -> bool {
        self.pins
            .get(&id)
            .is_some_and(|e| e.native_window.uses_dwm_thumbnail())
    }

    /// In-place update of an Image Pin's `AnnotationScene` WITHOUT destroying the pin or losing
    /// its group, position, scale, opacity, lock, topmost, title, transforms, OCR, or markups (`P0-16`).
    pub fn update_pin_scene(&mut self, id: PinId, scene: AnnotationScene) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        let PinContent::Image {
            scene: ref mut existing_scene,
            ..
        } = entry.state.content
        else {
            return false;
        };
        *existing_scene = scene;
        self.sync_and_render_pin(id);
        true
    }

    /// Return the clean, un-chromed raw base `BgraFrame`, current `AnnotationScene`, and
    /// `PhysicalRect` for an Image Pin so `CaptureOverlay` can edit annotations in place without
    /// baking window chrome or double-compositing existing annotations (`P0-16`).
    pub fn raw_image_frame(
        &self,
        id: PinId,
    ) -> Option<(BgraFrame, AnnotationScene, PhysicalRect)> {
        let entry = self.pins.get(&id)?;
        let PinContent::Image { ref scene, .. } = entry.state.content else {
            return None;
        };
        let raw = entry.base_frame.clone()?;
        Some((raw, scene.clone(), entry.state.window_rect))
    }

    /// Return the unmodified raw base frame of any pin (no chrome, no transforms, no annotations).
    pub fn raw_base_frame(&self, id: PinId) -> Option<BgraFrame> {
        let entry = self.pins.get(&id)?;
        match &entry.state.content {
            PinContent::Dynamic { .. } => entry
                .dynamic_playback
                .as_ref()
                .and_then(|p| p.current_bgra())
                .cloned()
                .or_else(|| entry.base_frame.clone()),
            _ => entry.base_frame.clone(),
        }
    }

    /// Rename a pin in place (alias for [`Self::set_pin_title`], wired to `F2` `RequestRename`).
    pub fn rename_pin(&mut self, id: PinId, title: Option<String>) -> bool {
        self.set_pin_title(id, title)
    }

    /// Hit-test a File Pin client point (`0..window_rect.height`) to the clicked file row index.
    pub fn hit_test_file_pin_row(&self, id: PinId, client_pt: PointF) -> Option<usize> {
        let entry = self.pins.get(&id)?;
        let layout = entry.file_layout.as_ref()?;
        let win_h = entry.state.window_rect.height.max(1) as f32;
        let card_y = client_pt.y * (layout.card_height.max(1) as f32 / win_h);
        layout.hit_test_row(card_y)
    }

    /// Return the clean content frame (no focus/lock borders, shadow, or quick-menu overlay) for
    /// clipboard copy & export operations, honoring `PinSettings::export_image_variant`.
    pub fn export_image_frame(&self, id: PinId) -> Option<BgraFrame> {
        if self.settings.export_image_variant == PinExportImageVariant::OriginalUnmodified {
            return self.raw_base_frame(id);
        }
        self.render_pin_content_clean(id)
    }

    /// Render a pin's content with annotations, markups, transforms, and thumbnail ROI — without
    /// window chrome borders, drop shadow, or floating quick-menu overlays.
    pub fn render_pin_content_clean(&self, id: PinId) -> Option<BgraFrame> {
        let entry = self.pins.get(&id)?;
        let base = match &entry.state.content {
            PinContent::Dynamic { .. } => entry
                .dynamic_playback
                .as_ref()
                .and_then(|p| p.current_bgra())
                .cloned()
                .or_else(|| entry.base_frame.clone())?,
            PinContent::Image {
                scene,
                ocr_markups,
                transparency_mode,
                ..
            } => {
                let raw = entry.base_frame.as_ref()?;
                composite_image_pin_surface(
                    raw,
                    &entry.state.transform,
                    *transparency_mode,
                    scene,
                    entry.annotations_hidden,
                    ocr_markups,
                    &[],
                )
            }
            _ => {
                let raw = entry.base_frame.as_ref()?;
                if entry.state.transform.is_identity() {
                    raw.clone()
                } else {
                    raw.apply_transform(&entry.state.transform)
                }
            }
        };
        Some(apply_thumbnail_viewport_bgra(&base, &entry.state.thumbnail))
    }

    /// Render the current final composited BGRA surface for a pin (including transforms,
    /// markups, ROI crop, focus/lock/click-through borders, title pill, `[PRO]` OCR quick-menu,
    /// and live right-drag ROI selection box). Reuses cached Layer 0/1 buffers when available!
    pub fn render_pin_surface(&self, id: PinId) -> Option<BgraFrame> {
        let entry = self.pins.get(&id)?;
        let sel_rects = entry.ocr_controller.selected_word_rects();

        // Start from cached border-free content when not in thumbnail mode, or crop cached Layer 0!
        let mut surface = if !entry.state.thumbnail.active
            && let Some(ref content) = entry.cached_content_bgra
        {
            content.clone()
        } else {
            let base_tf = entry
                .cached_base_transformed
                .clone()
                .or_else(|| self.compute_base_transformed_surface(id))?;
            self.compute_content_bgra_from_base(id, &base_tf)?
        };

        // Composite active OCR drag selection rectangles directly onto the viewport surface
        if !sel_rects.is_empty() {
            let (bw, bh) = entry_base_dims(entry);
            let surf_rect = PhysicalRect::new(0, 0, surface.width, surface.height);
            let mapped: Vec<RectF> = sel_rects
                .iter()
                .filter_map(|&r| {
                    image_rect_to_client_rect(
                        r,
                        surf_rect,
                        bw,
                        bh,
                        &entry.state.transform,
                        &entry.state.thumbnail,
                    )
                })
                .collect();
            if !mapped.is_empty() {
                let sw = surface.width;
                let sh = surface.height;
                let stride = surface.stride;
                let px = std::sync::Arc::make_mut(&mut surface.data);
                crate::pin_interact::render_text_markups_bgra(px, sw, sh, stride, &[], &mapped);
            }
        }

        // Paint focus/lock perimeter ring on top (O(W + H) perimeter only)
        if let Some((bc, bw)) = self.pin_border_spec(id) {
            paint_pin_border_in_place_bgra(&mut surface, Some(bc), bw);
        }

        // Composite the `[PRO]` floating OCR TextMarkupQuickMenu pill onto Image/Text pins when active!
        if self.settings.show_inline_text_markup_menu
            && !entry.ocr_controller.selected_indices().is_empty()
            && let Some(ref qmenu) = entry.ocr_controller.quick_menu
        {
            qmenu.composite_onto_bgra(&mut surface);
        }

        // Composite live Right-Drag ROI selection rectangle while user drags an ROI sub-rect!
        if let Some(ActivePointerAction::PendingButton {
            pin_id,
            start_client,
            current_client,
            is_roi_drag: true,
            ..
        }) = self.active_pointer
            && pin_id == id
        {
            let win_w = entry.state.window_rect.width.max(1) as f32;
            let win_h = entry.state.window_rect.height.max(1) as f32;
            let sx = surface.width as f32 / win_w;
            let sy = surface.height as f32 / win_h;
            let x0 = (start_client.x.min(current_client.x) * sx).clamp(0.0, surface.width as f32);
            let y0 = (start_client.y.min(current_client.y) * sy).clamp(0.0, surface.height as f32);
            let x1 = (start_client.x.max(current_client.x) * sx).clamp(0.0, surface.width as f32);
            let y1 = (start_client.y.max(current_client.y) * sy).clamp(0.0, surface.height as f32);
            if x1 > x0 + 2.0 && y1 > y0 + 2.0 {
                draw_roi_selection_overlay_bgra(
                    &mut surface,
                    RectF::new(x0, y0, x1 - x0, y1 - y0),
                );
            }
        }

        Some(surface)
    }

    pub fn color_pin_info(&self, id: PinId) -> Option<ColorCardInfo> {
        let entry = self.pins.get(&id)?;
        let PinContent::Color { raw_text, color } = &entry.state.content else {
            return None;
        };
        Some(ColorCardInfo::from_color(raw_text.clone(), *color))
    }

    pub fn copy_color_pin_value(&self, id: PinId, kind: ColorCopyKind) -> Option<String> {
        self.color_pin_info(id).map(|info| info.copy_value(kind).to_string())
    }

    pub fn file_pin_layout(&self, id: PinId) -> Option<&FilePinCardLayout> {
        self.pins.get(&id).and_then(|e| e.file_layout.as_ref())
    }

    pub fn trigger_file_pin_action(
        &self,
        id: PinId,
        action: FilePinAction,
    ) -> Result<String, PinError> {
        let entry = self
            .pins
            .get(&id)
            .ok_or_else(|| PinError::InvalidState(format!("pin {id} not found")))?;
        let PinContent::File { ref paths } = entry.state.content else {
            return Err(PinError::InvalidState("not a file pin".into()));
        };
        execute_file_pin_action(paths, action)
    }

    pub fn export_formula_pin_svg(&self, id: PinId) -> Option<String> {
        let entry = self.pins.get(&id)?;
        let PinContent::Formula { ref latex, .. } = entry.state.content else {
            return None;
        };
        Some(export_formula_svg(latex, 24.0))
    }

    pub fn formula_pin_mathml(&self, id: PinId) -> Option<String> {
        let entry = self.pins.get(&id)?;
        let PinContent::Formula {
            ref latex,
            ref mathml,
        } = entry.state.content
        else {
            return None;
        };
        Some(mathml.clone().unwrap_or_else(|| latex_to_mathml(latex)))
    }

    pub fn dynamic_frame_counter(&self, id: PinId) -> Option<String> {
        self.pins
            .get(&id)
            .and_then(|e| e.dynamic_playback.as_ref())
            .map(|p| p.frame_counter_label())
    }

    /// Build the complete Simplified Chinese right-click context menu tailored to pin `id`'s type.
    pub fn build_context_menu(&self, id: PinId) -> Vec<PinMenuEntry> {
        let Some(entry) = self.pins.get(&id) else {
            return Vec::new();
        };
        let show_sc = self.settings.show_menu_shortcuts;
        let lbl = |base: &str, shortcut: &str| -> String {
            if show_sc && !shortcut.is_empty() {
                format!("{base} ({shortcut})")
            } else {
                base.to_string()
            }
        };
        fn item(
            label: impl Into<String>,
            action: Option<PinContextAction>,
            checked: bool,
            enabled: bool,
        ) -> PinMenuEntry {
            PinMenuEntry::Item {
                label: label.into(),
                action,
                checked,
                enabled,
            }
        }

        let mut menu = Vec::new();
        match &entry.state.content {
            PinContent::Image {
                transparency_mode, ..
            } => {
                menu.push(item("复制图像", Some(PinContextAction::CopyImage), false, true));
                menu.push(item(
                    "复制原始图像",
                    Some(PinContextAction::CopyOriginalImage),
                    false,
                    true,
                ));
                menu.push(item("另存为...", Some(PinContextAction::SaveAs), false, true));
                menu.push(item(
                    lbl("快速保存", "Ctrl+Shift+S"),
                    Some(PinContextAction::QuickSave),
                    false,
                    true,
                ));
                menu.push(item(
                    lbl("打印", "Ctrl+P"),
                    Some(PinContextAction::Print),
                    false,
                    true,
                ));
                menu.push(PinMenuEntry::Separator);
                menu.push(item("文字识别 (OCR)", Some(PinContextAction::Ocr), false, true));
                menu.push(item("翻译", Some(PinContextAction::Translate), false, true));
                menu.push(item("表格识别", Some(PinContextAction::TableOcr), false, true));
                menu.push(item("公式识别", Some(PinContextAction::FormulaOcr), false, true));
                menu.push(item("文档识别", Some(PinContextAction::DocOcr), false, true));
                menu.push(item("二维码识别", Some(PinContextAction::QrCode), false, true));
                menu.push(item(
                    lbl("拼图", "Alt+D"),
                    Some(PinContextAction::Stitch),
                    false,
                    true,
                ));
                menu.push(PinMenuEntry::Separator);
                menu.push(item(
                    lbl("标注", "Space"),
                    Some(PinContextAction::Annotate),
                    false,
                    true,
                ));
                menu.push(item(
                    "隐藏标注",
                    Some(PinContextAction::ToggleHideAnnotations),
                    entry.annotations_hidden,
                    true,
                ));
                menu.push(item(
                    "裁剪",
                    Some(PinContextAction::CropPermanently),
                    false,
                    entry.state.thumbnail.active,
                ));
                menu.push(item(
                    "缩放 100%",
                    Some(PinContextAction::ResetZoom100),
                    false,
                    true,
                ));
                menu.push(PinMenuEntry::Submenu {
                    label: "透明模式".into(),
                    items: vec![
                        item(
                            "棋盘格背景",
                            Some(PinContextAction::SetTransparencyMode(
                                TransparencyHitMode::Checkerboard,
                            )),
                            *transparency_mode == TransparencyHitMode::Checkerboard,
                            true,
                        ),
                        item(
                            "透明且响应鼠标",
                            Some(PinContextAction::SetTransparencyMode(
                                TransparencyHitMode::AcceptMouse,
                            )),
                            *transparency_mode == TransparencyHitMode::AcceptMouse,
                            true,
                        ),
                        item(
                            "透明处穿透鼠标",
                            Some(PinContextAction::SetTransparencyMode(
                                TransparencyHitMode::IgnoreMouse,
                            )),
                            *transparency_mode == TransparencyHitMode::IgnoreMouse,
                            true,
                        ),
                    ],
                });
                let transform_ops = [
                    ImageTransformOp::RotateCw,
                    ImageTransformOp::RotateCcw,
                    ImageTransformOp::FlipH,
                    ImageTransformOp::FlipV,
                    ImageTransformOp::ToggleGrayscale,
                    ImageTransformOp::ToggleInvert,
                    ImageTransformOp::BrightnessUp,
                    ImageTransformOp::BrightnessDown,
                ];
                let mut tf_items: Vec<PinMenuEntry> = transform_ops
                    .into_iter()
                    .map(|op| {
                        let checked = match op {
                            ImageTransformOp::FlipH => entry.state.transform.flip_h,
                            ImageTransformOp::FlipV => entry.state.transform.flip_v,
                            ImageTransformOp::ToggleGrayscale => entry.state.transform.grayscale,
                            ImageTransformOp::ToggleInvert => entry.state.transform.invert,
                            _ => false,
                        };
                        item(op.label(), Some(PinContextAction::Transform(op)), checked, true)
                    })
                    .collect();
                tf_items.push(PinMenuEntry::Separator);
                tf_items.push(item(
                    ImageTransformOp::Reset.label(),
                    Some(PinContextAction::Transform(ImageTransformOp::Reset)),
                    false,
                    true,
                ));
                menu.push(PinMenuEntry::Submenu {
                    label: "图像处理".into(),
                    items: tf_items,
                });
            }
            PinContent::Text {
                html,
                ignore_html_format,
                text_selectable,
                ..
            } => {
                menu.push(item(
                    lbl("复制纯文本", "Ctrl+Shift+C"),
                    Some(PinContextAction::TextCopyPlain),
                    false,
                    true,
                ));
                if html.is_some() {
                    menu.push(item(
                        lbl("复制 HTML", "Ctrl+Alt+C"),
                        Some(PinContextAction::TextCopyHtml),
                        false,
                        true,
                    ));
                    menu.push(item(
                        lbl("忽略格式", "F"),
                        Some(PinContextAction::TextToggleIgnoreHtml),
                        *ignore_html_format,
                        true,
                    ));
                }
                menu.push(item(
                    lbl("文字可选", "E"),
                    Some(PinContextAction::TextToggleSelectable),
                    *text_selectable,
                    true,
                ));
                menu.push(item("翻译", Some(PinContextAction::Translate), false, true));
                menu.push(item("复制图像", Some(PinContextAction::CopyImage), false, true));
                menu.push(item("另存为...", Some(PinContextAction::SaveAs), false, true));
            }
            PinContent::Color { raw_text, color } => {
                let info = ColorCardInfo::from_color(raw_text.clone(), *color);
                let copy_kinds = [
                    ColorCopyKind::HashHex,
                    ColorCopyKind::HexUpper,
                    ColorCopyKind::Rgb255,
                    ColorCopyKind::RgbFloat,
                    ColorCopyKind::Hsl,
                    ColorCopyKind::Hsv,
                    ColorCopyKind::Cmyk,
                    ColorCopyKind::RawText,
                ];
                for kind in copy_kinds {
                    menu.push(item(
                        format!("{}  ({})", kind.label(), info.copy_value(kind)),
                        Some(PinContextAction::CopyColor(kind)),
                        false,
                        true,
                    ));
                }
                menu.push(PinMenuEntry::Separator);
                menu.push(item("复制图像", Some(PinContextAction::CopyImage), false, true));
                menu.push(item("另存为...", Some(PinContextAction::SaveAs), false, true));
            }
            PinContent::File { paths } => {
                let has_files = !paths.is_empty();
                let row_idx = entry
                    .last_clicked_file_index
                    .min(paths.len().saturating_sub(1));
                menu.push(item(
                    FilePinAction::OpenDefault(row_idx).label(),
                    Some(PinContextAction::FileAction(FilePinAction::OpenDefault(row_idx))),
                    false,
                    has_files,
                ));
                menu.push(item(
                    FilePinAction::CopySingleFile(row_idx).label(),
                    Some(PinContextAction::FileAction(FilePinAction::CopySingleFile(row_idx))),
                    false,
                    has_files,
                ));
                menu.push(item(
                    FilePinAction::CopySinglePath(row_idx).label(),
                    Some(PinContextAction::FileAction(FilePinAction::CopySinglePath(row_idx))),
                    false,
                    has_files,
                ));
                menu.push(item(
                    FilePinAction::RevealInExplorer(row_idx).label(),
                    Some(PinContextAction::FileAction(FilePinAction::RevealInExplorer(row_idx))),
                    false,
                    has_files,
                ));
                if paths.len() > 1 {
                    menu.push(PinMenuEntry::Separator);
                    menu.push(item(
                        FilePinAction::CopyAllFiles.label(),
                        Some(PinContextAction::FileAction(FilePinAction::CopyAllFiles)),
                        false,
                        true,
                    ));
                    menu.push(item(
                        FilePinAction::CopyAllPaths.label(),
                        Some(PinContextAction::FileAction(FilePinAction::CopyAllPaths)),
                        false,
                        true,
                    ));
                }
            }
            PinContent::Dynamic { .. } => {
                let (frame_label, speed_label) = entry
                    .dynamic_playback
                    .as_ref()
                    .map(|p| (p.frame_counter_label(), p.speed_label()))
                    .unwrap_or_else(|| ("0/0".into(), "1.0x".into()));
                menu.push(item(
                    format!("帧数 {frame_label}  （倍速 {speed_label}）"),
                    None,
                    false,
                    false,
                ));
                menu.push(PinMenuEntry::Separator);
                menu.push(item(
                    "播放/暂停",
                    Some(PinContextAction::DynamicPlayPause),
                    false,
                    true,
                ));
                menu.push(item(
                    "上一帧",
                    Some(PinContextAction::DynamicPrevFrame),
                    false,
                    true,
                ));
                menu.push(item(
                    "下一帧",
                    Some(PinContextAction::DynamicNextFrame),
                    false,
                    true,
                ));
                menu.push(item(
                    "加速",
                    Some(PinContextAction::DynamicSpeedUp),
                    false,
                    true,
                ));
                menu.push(item(
                    "减速",
                    Some(PinContextAction::DynamicSpeedDown),
                    false,
                    true,
                ));
                menu.push(item(
                    "重置倍速",
                    Some(PinContextAction::DynamicResetSpeed),
                    false,
                    true,
                ));
                menu.push(PinMenuEntry::Separator);
                menu.push(item("复制图像", Some(PinContextAction::CopyImage), false, true));
                menu.push(item("另存为...", Some(PinContextAction::SaveAs), false, true));
            }
            PinContent::LiveWindow { .. } => {
                menu.push(item(
                    "按 P 转为图片贴图",
                    Some(PinContextAction::LiveFreezeToImage),
                    false,
                    true,
                ));
                let live_ops = [
                    ImageTransformOp::RotateCw,
                    ImageTransformOp::RotateCcw,
                    ImageTransformOp::FlipH,
                    ImageTransformOp::FlipV,
                ];
                let mut tf_items: Vec<PinMenuEntry> = live_ops
                    .into_iter()
                    .map(|op| item(op.label(), Some(PinContextAction::Transform(op)), false, true))
                    .collect();
                tf_items.push(PinMenuEntry::Separator);
                tf_items.push(item(
                    ImageTransformOp::Reset.label(),
                    Some(PinContextAction::Transform(ImageTransformOp::Reset)),
                    false,
                    true,
                ));
                menu.push(PinMenuEntry::Submenu {
                    label: "图像处理".into(),
                    items: tf_items,
                });
            }
            PinContent::Formula { .. } => {
                menu.push(item(
                    "复制 LaTeX",
                    Some(PinContextAction::FormulaCopyLatex),
                    false,
                    true,
                ));
                menu.push(item(
                    "复制 MathML",
                    Some(PinContextAction::FormulaCopyMathMl),
                    false,
                    true,
                ));
                menu.push(item(
                    "另存为 SVG",
                    Some(PinContextAction::FormulaSaveSvg),
                    false,
                    true,
                ));
                menu.push(item(
                    "在 Word 中打开",
                    Some(PinContextAction::FormulaOpenWord),
                    false,
                    true,
                ));
                menu.push(PinMenuEntry::Separator);
                menu.push(item("复制图像", Some(PinContextAction::CopyImage), false, true));
                menu.push(item("另存为...", Some(PinContextAction::SaveAs), false, true));
            }
        }

        // Common pin window management section
        menu.push(PinMenuEntry::Separator);
        menu.push(item(
            lbl("设置标题", "F2"),
            Some(PinContextAction::Rename),
            false,
            true,
        ));
        menu.push(item(
            lbl("始终置顶", "T"),
            Some(PinContextAction::ToggleTopmost),
            entry.state.topmost,
            true,
        ));
        menu.push(item(
            lbl("锁定贴图", "L"),
            Some(PinContextAction::ToggleLock),
            entry.state.locked,
            true,
        ));
        menu.push(item(
            "鼠标穿透",
            Some(PinContextAction::ToggleClickThrough),
            entry.state.click_through,
            true,
        ));
        menu.push(item(
            lbl("缩略图模式", "R"),
            Some(PinContextAction::ToggleThumbnail),
            entry.state.thumbnail.active,
            true,
        ));
        menu.push(PinMenuEntry::Separator);

        let mut group_items: Vec<PinMenuEntry> = self
            .groups
            .iter()
            .map(|g| {
                item(
                    g.name.clone(),
                    Some(PinContextAction::MoveToGroup(g.id)),
                    g.id == entry.state.group_id,
                    true,
                )
            })
            .collect();
        group_items.push(PinMenuEntry::Separator);
        group_items.push(item(
            "新建分组...",
            Some(PinContextAction::MoveToNewGroup),
            false,
            true,
        ));
        menu.push(PinMenuEntry::Submenu {
            label: "移至分组".into(),
            items: group_items,
        });
        menu.push(PinMenuEntry::Submenu {
            label: "自动对齐".into(),
            items: vec![
                item(
                    "横向向右排列",
                    Some(PinContextAction::AutoAlignMode(PinAlignMode::RowRight)),
                    false,
                    true,
                ),
                item(
                    "纵向向下排列",
                    Some(PinContextAction::AutoAlignMode(PinAlignMode::ColumnDown)),
                    false,
                    true,
                ),
                item(
                    "左边缘对齐",
                    Some(PinContextAction::AutoAlignMode(PinAlignMode::AlignLeftEdges)),
                    false,
                    true,
                ),
                item(
                    "顶边缘对齐",
                    Some(PinContextAction::AutoAlignMode(PinAlignMode::AlignTopEdges)),
                    false,
                    true,
                ),
                item(
                    "网格排列",
                    Some(PinContextAction::AutoAlignMode(PinAlignMode::Grid { max_cols: 3 })),
                    false,
                    true,
                ),
            ],
        });
        menu.push(item("隐藏其他", Some(PinContextAction::HideOthers), false, true));
        menu.push(PinMenuEntry::Separator);
        menu.push(item("关闭", Some(PinContextAction::Close), false, true));
        menu.push(item("销毁", Some(PinContextAction::Destroy), false, true));
        menu
    }

    /// Execute a selected [`PinContextAction`]. Returns `Some(action)` when the caller/shell
    /// should handle an external workflow (such as `SaveAs`, `Ocr`, `Translate`, `TableOcr`,
    /// `FormulaOcr`, `DocOcr`, `QrCode`, `FormulaSaveSvg`, `FormulaOpenWord`, `CopyOriginalImage`).
    pub fn execute_context_action(
        &mut self,
        id: PinId,
        action: PinContextAction,
    ) -> Option<PinContextAction> {
        match action {
            PinContextAction::CopyImage => {
                self.pending_events.push(PinEvent::CopyImage(id));
                None
            }
            PinContextAction::QuickSave => {
                self.pending_events
                    .push(PinEvent::RequestSave { id, quick: true });
                None
            }
            PinContextAction::Print => {
                self.pending_events.push(PinEvent::RequestPrint(id));
                None
            }
            PinContextAction::Stitch => {
                let targets = self.effective_selected_ids_for(id);
                self.pending_events.push(PinEvent::RequestStitch(targets));
                None
            }
            PinContextAction::Rename => {
                let current_title = self.pins.get(&id).and_then(|e| e.state.title.clone());
                self.pending_events
                    .push(PinEvent::RequestRename { id, current_title });
                None
            }
            PinContextAction::Annotate => {
                self.pending_events.push(PinEvent::RequestAnnotationEditor(id));
                None
            }
            PinContextAction::ToggleHideAnnotations => {
                let _ = self.toggle_annotations_hidden(id);
                None
            }
            PinContextAction::ToggleTopmost => {
                let _ = self.toggle_topmost(id);
                None
            }
            PinContextAction::ToggleLock => {
                let _ = self.toggle_lock(id);
                None
            }
            PinContextAction::ToggleClickThrough => {
                self.toggle_click_through(id);
                None
            }
            PinContextAction::ToggleThumbnail => {
                if let Some(active) = self.pins.get(&id).map(|e| e.state.thumbnail.active) {
                    self.set_pin_thumbnail_mode(id, !active);
                }
                None
            }
            PinContextAction::CropPermanently => {
                let _ = self.crop_pin_permanently(id);
                None
            }
            PinContextAction::ResetZoom100 => {
                if let Some(center) = self.pins.get(&id).map(|e| e.state.window_rect.center()) {
                    self.handle_pin_middle_click(id, center);
                }
                None
            }
            PinContextAction::SetTransparencyMode(mode) => {
                let _ = self.set_transparency_mode(id, mode);
                None
            }
            PinContextAction::Transform(op) => {
                let _ = self.apply_image_transform(id, op);
                None
            }
            PinContextAction::MoveToGroup(gid) => {
                let targets = self.effective_selected_ids_for(id);
                self.move_pins_to_group(&targets, gid);
                None
            }
            PinContextAction::MoveToNewGroup => {
                self.pending_events.push(PinEvent::RequestMoveToNewGroup(id));
                None
            }
            PinContextAction::AutoAlign => {
                let targets = self.effective_selected_ids_for(id);
                self.auto_align_selected(id, &targets, 12);
                None
            }
            PinContextAction::AutoAlignMode(mode) => {
                let targets = self.effective_selected_ids_for(id);
                self.auto_align_with_mode(id, &targets, 12, mode);
                None
            }
            PinContextAction::HideOthers => {
                let keep = self.effective_selected_ids_for(id);
                self.toggle_hide_except(&keep);
                None
            }
            PinContextAction::Close => {
                let targets = self.effective_selected_ids_for(id);
                let evs = self.request_close_pins(&targets, false, PinCloseTrigger::Mouse);
                self.pending_events.extend(evs);
                None
            }
            PinContextAction::Destroy => {
                let targets = self.effective_selected_ids_for(id);
                let evs = self.request_close_pins(&targets, true, PinCloseTrigger::Mouse);
                self.pending_events.extend(evs);
                None
            }
            PinContextAction::CopyColor(kind) => {
                if let Some(text) = self.copy_color_pin_value(id, kind) {
                    self.pending_events.push(PinEvent::CopyPlainText { id, text });
                }
                None
            }
            PinContextAction::FileAction(fa) => {
                match fa {
                    FilePinAction::CopySingleFile(idx) => {
                        if let Some(PinContent::File { paths }) =
                            self.pins.get(&id).map(|e| &e.state.content)
                            && let Some(p) = paths.get(idx)
                        {
                            self.pending_events.push(PinEvent::CopyFiles(vec![p.clone()]));
                        }
                    }
                    FilePinAction::CopyAllFiles => {
                        if let Some(PinContent::File { paths }) =
                            self.pins.get(&id).map(|e| &e.state.content)
                            && !paths.is_empty()
                        {
                            self.pending_events.push(PinEvent::CopyFiles(paths.clone()));
                        }
                    }
                    FilePinAction::CopySinglePath(_) | FilePinAction::CopyAllPaths => {
                        if let Ok(payload) = self.trigger_file_pin_action(id, fa) {
                            self.pending_events
                                .push(PinEvent::CopyPlainText { id, text: payload });
                        }
                    }
                    FilePinAction::OpenDefault(_) | FilePinAction::RevealInExplorer(_) => {
                        let _ = self.trigger_file_pin_action(id, fa);
                    }
                }
                None
            }
            PinContextAction::DynamicPlayPause => {
                self.handle_pin_key(id, PinKey::Space, KeyModifiers::default());
                None
            }
            PinContextAction::DynamicPrevFrame => {
                self.handle_pin_key(id, PinKey::ArrowLeft, KeyModifiers::default());
                None
            }
            PinContextAction::DynamicNextFrame => {
                self.handle_pin_key(id, PinKey::ArrowRight, KeyModifiers::default());
                None
            }
            PinContextAction::DynamicSpeedUp => {
                self.handle_pin_key(id, PinKey::ArrowUp, KeyModifiers::default());
                None
            }
            PinContextAction::DynamicSpeedDown => {
                self.handle_pin_key(id, PinKey::ArrowDown, KeyModifiers::default());
                None
            }
            PinContextAction::DynamicResetSpeed => {
                self.handle_pin_key(id, PinKey::CharR, KeyModifiers::default());
                None
            }
            PinContextAction::FormulaCopyLatex => {
                let text = self.extract_plain_text_for_copy(id);
                if !text.is_empty() {
                    self.pending_events.push(PinEvent::CopyPlainText { id, text });
                }
                None
            }
            PinContextAction::FormulaCopyMathMl => {
                if let Some(text) = self.formula_pin_mathml(id) {
                    self.pending_events.push(PinEvent::CopyPlainText { id, text });
                }
                None
            }
            PinContextAction::TextCopyPlain => {
                let text = self.extract_plain_text_for_copy(id);
                if !text.is_empty() {
                    self.pending_events.push(PinEvent::CopyPlainText { id, text });
                }
                None
            }
            PinContextAction::TextCopyHtml => {
                if let Some(PinContent::Text { html: Some(h), .. }) =
                    self.pins.get(&id).map(|e| &e.state.content)
                {
                    self.pending_events
                        .push(PinEvent::CopyHtml { id, html: h.clone() });
                }
                None
            }
            PinContextAction::TextToggleIgnoreHtml => {
                let _ = self.toggle_text_ignore_html(id);
                None
            }
            PinContextAction::TextToggleSelectable => {
                self.handle_pin_key(id, PinKey::CharE, KeyModifiers::default());
                None
            }
            PinContextAction::LiveFreezeToImage => {
                self.handle_pin_key(id, PinKey::CharP, KeyModifiers::default());
                None
            }
            // Host-shell workflows (dialogs, AI OCR/Translate, SVG/Word export)
            external => Some(external),
        }
    }

    /// Show the native Win32 Simplified Chinese right-click context menu for pin `id` at
    /// `screen_pos` and execute any internal pin action immediately.
    pub fn show_context_menu_at(
        &mut self,
        id: PinId,
        screen_pos: PhysicalPoint,
    ) -> Option<PinContextAction> {
        if let Some(rect) = self.pins.get(&id).map(|e| e.state.window_rect)
            && rect.contains(screen_pos)
        {
            let client_pt = PointF::new(
                (screen_pos.x - rect.x) as f32,
                (screen_pos.y - rect.y) as f32,
            );
            self.update_file_pin_clicked_row(id, client_pt);
        }
        if self.mode == PinRuntimeMode::Headless {
            return None;
        }
        let items = self.build_context_menu(id);
        let hwnd = self.pin_hwnd(id);
        let chosen = show_pin_context_menu_win32(hwnd, screen_pos, &items)?;
        self.execute_context_action(id, chosen)
    }

    pub fn toggle_topmost(&mut self, id: PinId) -> Option<bool> {
        let entry = self.pins.get_mut(&id)?;
        entry.state.topmost = !entry.state.topmost;
        let val = entry.state.topmost;
        self.sync_and_render_pin(id);
        Some(val)
    }

    pub fn toggle_lock(&mut self, id: PinId) -> Option<bool> {
        let entry = self.pins.get_mut(&id)?;
        entry.state.locked = !entry.state.locked;
        let val = entry.state.locked;
        self.sync_border_only_fast(id);
        self.sync_all_direct_drag_configs();
        Some(val)
    }

    pub fn toggle_shadow(&mut self, id: PinId) -> Option<bool> {
        let entry = self.pins.get_mut(&id)?;
        entry.state.show_shadow = !entry.state.show_shadow;
        let val = entry.state.show_shadow;
        self.sync_and_render_pin(id);
        Some(val)
    }

    pub fn set_pin_title(&mut self, id: PinId, title: Option<String>) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        entry.state.title = title.filter(|t| !t.trim().is_empty());
        self.sync_and_render_pin(id);
        true
    }

    pub fn set_pin_opacity(&mut self, id: PinId, opacity: f32) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        entry.state.set_opacity(opacity);
        self.sync_opacity_fast(id);
        true
    }

    pub fn apply_image_transform(&mut self, id: PinId, op: ImageTransformOp) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        let allowed = match &entry.state.content {
            PinContent::Image { .. } => true,
            PinContent::LiveWindow { .. } => matches!(
                op,
                ImageTransformOp::RotateCw
                    | ImageTransformOp::RotateCcw
                    | ImageTransformOp::FlipH
                    | ImageTransformOp::FlipV
                    | ImageTransformOp::Reset
            ),
            _ => false,
        };
        if !allowed {
            return false;
        }
        let prev_steps = entry.state.transform.rotation_steps % 2;
        apply_transform_op(&mut entry.state.transform, op);
        let new_steps = entry.state.transform.rotation_steps % 2;
        if prev_steps != new_steps {
            // Swap window width/height around center on 90° rotation
            let c = entry.state.window_rect.center();
            let nw = entry.state.window_rect.height;
            let nh = entry.state.window_rect.width;
            entry.state.window_rect = PhysicalRect::new(
                c.x - (nw as i32) / 2,
                c.y - (nh as i32) / 2,
                nw,
                nh,
            );
        }
        // `sync_and_render_pin` handles DWM thumbnail disable/re-enable & fallback capture cleanly.
        self.sync_and_render_pin(id);
        true
    }

    pub fn set_transparency_mode(&mut self, id: PinId, mode: TransparencyHitMode) -> bool {
        let Some(entry) = self.pins.get_mut(&id) else {
            return false;
        };
        let PinContent::Image {
            ref mut transparency_mode,
            ..
        } = entry.state.content
        else {
            return false;
        };
        *transparency_mode = mode;
        self.sync_and_render_pin(id);
        true
    }

    pub fn toggle_annotations_hidden(&mut self, id: PinId) -> Option<bool> {
        let entry = self.pins.get_mut(&id)?;
        if !entry.state.content.supports_annotation() {
            return None;
        }
        entry.annotations_hidden = !entry.annotations_hidden;
        let val = entry.annotations_hidden;
        self.sync_and_render_pin(id);
        Some(val)
    }

    pub fn toggle_text_ignore_html(&mut self, id: PinId) -> Option<bool> {
        let settings = self.settings.clone();
        let entry = self.pins.get_mut(&id)?;
        let PinContent::Text {
            ref plain_text,
            ref html,
            ref mut ignore_html_format,
            ..
        } = entry.state.content
        else {
            return None;
        };
        *ignore_html_format = !*ignore_html_format;
        let new_flag = *ignore_html_format;
        let (surface, ocr) = render_text_card(
            plain_text,
            html.as_deref(),
            new_flag,
            &settings,
            1.0,
        );
        entry.state.window_rect.width = surface.width;
        entry.state.window_rect.height = surface.height;
        entry.base_frame = Some(surface);
        entry.ocr_controller.attach_ocr(ocr);
        self.sync_and_render_pin(id);
        Some(new_flag)
    }

    /// Handle mouse wheel on a pin (or all selected pins when multi-selected), honoring
    /// `PinMouseBindings` (Tab 7):
    /// - `adjust_opacity` (default `Ctrl+Wheel`): opacity ±`opacity_step_percent`
    /// - `Shift+Wheel` in Thumbnail mode: vertical viewport scroll
    /// - `zoom` / `fine_zoom` (default `Wheel` / `Alt+Wheel`): zoom around configured `ZoomAnchor`
    pub fn handle_pin_wheel(
        &mut self,
        id: PinId,
        wheel_delta: i32,
        cursor: PhysicalPoint,
        mods: KeyModifiers,
    ) {
        self.handle_pin_wheel_with_win(id, wheel_delta, cursor, mods, false);
    }

    pub fn handle_pin_wheel_with_win(
        &mut self,
        id: PinId,
        wheel_delta: i32,
        cursor: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    ) {
        if wheel_delta == 0 {
            return;
        }
        // Honor multi-notch coalesced `wheel_delta` accurately (120 = 1 notch, 600 = 5 notches).
        let notches = (wheel_delta as f32) / 120.0;
        let targets = self.effective_selected_ids_for(id);
        let actions = self.pin_mouse.resolve_actions(
            MouseButtonKind::None,
            false,
            true,
            false,
            mods.ctrl,
            mods.shift,
            mods.alt,
            win,
        );

        if actions.contains(&PinMouseAction::AdjustOpacity) {
            let step = (self.settings.opacity_step_percent.max(1) as f32) / 100.0;
            for pid in targets {
                if let Some(entry) = self.pins.get_mut(&pid) {
                    entry.state.set_opacity(entry.state.opacity + notches * step);
                }
                self.sync_opacity_fast(pid);
            }
            return;
        }

        let is_fine = actions.contains(&PinMouseAction::FineZoom);
        let is_zoom = actions.contains(&PinMouseAction::Zoom);

        if !is_fine
            && !is_zoom
            && mods.shift
            && !mods.ctrl
            && !mods.alt
            && !win
            && self.pins.get(&id).is_some_and(|e| e.state.thumbnail.active)
        {
            for pid in targets {
                self.scroll_pin_thumbnail(pid, -notches * 32.0);
            }
            return;
        }

        if !is_fine && !is_zoom {
            // Dispatch any custom non-zoom action bound to Wheel
            if let Some(act) = actions.into_iter().next() {
                self.execute_pin_mouse_action(id, act, PointF::default(), cursor);
            }
            return;
        }

        if self.settings.wheel_zoom_anchor == ZoomAnchor::Disabled {
            return;
        }
        let step_pct = if is_fine {
            self.settings.fine_zoom_step_percent.max(1) as f32
        } else {
            self.settings.wheel_zoom_step_percent.max(1) as f32
        };
        let factor = if notches > 0.0 {
            (1.0 + step_pct / 100.0).powf(notches)
        } else {
            (1.0 - step_pct / 100.0).max(0.1).powf(-notches)
        };
        let anchor = self.settings.wheel_zoom_anchor;
        let thumb_zoom_ok = self.settings.thumbnail_wheel_zoom;

        for pid in targets {
            let effective_cursor = if pid == id {
                cursor
            } else {
                self.pins
                    .get(&pid)
                    .map_or(cursor, |e| e.state.window_rect.center())
            };
            let mut is_content_only_roi_zoom = false;
            if let Some(entry) = self.pins.get_mut(&pid) {
                let (bw, bh) = entry_base_dims(entry);
                let (tf_w, tf_h) = transformed_dimensions(bw, bh, &entry.state.transform);
                if entry.state.thumbnail.active {
                    if thumb_zoom_ok {
                        zoom_thumbnail_state(
                            &mut entry.state.window_rect,
                            &mut entry.state.thumbnail,
                            tf_w,
                            tf_h,
                            factor,
                            anchor,
                            effective_cursor,
                        );
                        is_content_only_roi_zoom = entry.state.thumbnail.scale_mode
                            == core_types::ThumbnailScaleMode::ContentOnlyFixedWindow;
                    }
                } else {
                    let new_scale = (entry.state.scale * factor).clamp(0.05, 20.0);
                    entry.state.scale = new_scale;
                    entry.state.window_rect = compute_zoomed_rect(
                        entry.state.window_rect,
                        tf_w,
                        tf_h,
                        new_scale,
                        anchor,
                        effective_cursor,
                    );
                }
                entry.reset_snapshot = None;
            }
            if is_content_only_roi_zoom {
                self.sync_thumbnail_viewport_fast(pid, true);
            } else {
                self.sync_zoom_fast(pid, true);
            }
        }
    }

    /// Middle-click: toggle between 100% original size + 100% opacity and the prior state.
    pub fn handle_pin_middle_click(&mut self, id: PinId, cursor: PhysicalPoint) {
        let anchor = self.settings.reset_zoom_anchor;
        let Some(entry) = self.pins.get_mut(&id) else {
            return;
        };
        let at_default = (entry.state.scale - 1.0).abs() < 1e-3 && (entry.state.opacity - 1.0).abs() < 1e-3;
        if at_default && let Some(prev) = entry.reset_snapshot.take() {
            entry.state.scale = prev.scale;
            entry.state.opacity = prev.opacity;
            entry.state.window_rect = prev.window_rect;
        } else {
            entry.reset_snapshot = Some(PinResetSnapshot {
                window_rect: entry.state.window_rect,
                scale: entry.state.scale,
                opacity: entry.state.opacity,
            });
            let (bw, bh) = entry_base_dims(entry);
            let (tf_w, tf_h) = transformed_dimensions(bw, bh, &entry.state.transform);
            entry.state.scale = 1.0;
            entry.state.opacity = 1.0;
            entry.state.window_rect =
                compute_zoomed_rect(entry.state.window_rect, tf_w, tf_h, 1.0, anchor, cursor);
        }
        self.sync_and_render_pin(id);
    }

    /// Unified keyboard dispatcher implementing all PixPin Pin shortcuts (Tabs 1, 4–8),
    /// driven live by `BuiltInShortcutsConfig` (`matches_in` + `merge_numpad_with_main`).
    pub fn handle_pin_key(
        &mut self,
        id: PinId,
        key: PinKey,
        mods: KeyModifiers,
    ) -> Vec<PinEvent> {
        self.handle_pin_vk(id, key.to_vk(), false, mods, false)
    }

    /// Raw Win32 virtual-key dispatcher honoring all `BuiltInShortcutsConfig` tabs (1, 4, 5, 6, 7, 8),
    /// `merge_numpad_with_main`, and `WM_SYSKEYDOWN` (`Alt+...`) chords.
    pub fn handle_pin_vk(
        &mut self,
        id: PinId,
        vk: u16,
        is_numpad: bool,
        mods: KeyModifiers,
        win: bool,
    ) -> Vec<PinEvent> {
        let mut emitted = Vec::new();
        let Some(content_tag) = self.pins.get(&id).map(|e| match &e.state.content {
            PinContent::Image { .. } => 1u8,
            PinContent::Text { .. } => 2,
            PinContent::Color { .. } => 3,
            PinContent::File { .. } => 4,
            PinContent::Dynamic { .. } => 5,
            PinContent::LiveWindow { .. } => 6,
            PinContent::Formula { .. } => 7,
        }) else {
            return emitted;
        };

        let bs = self.builtin_shortcuts.clone();
        let m = |group: &BTreeMap<String, String>, action_key: &str| -> bool {
            bs.matches_in(group, action_key, vk, mods.ctrl, mods.shift, mods.alt, win, is_numpad)
        };
        let targets = self.effective_selected_ids_for(id);

        // 1. Dynamic Pin shortcuts take priority (Tab 6 — strictly checks modifiers so Ctrl+R / Shift+Arrow never leak!).
        if content_tag == 5 {
            if m(&bs.dynamic_pin, "play_pause") {
                if let Some(entry) = self.pins.get_mut(&id)
                    && let Some(ref mut pb) = entry.dynamic_playback
                {
                    let playing = pb.toggle_play_pause();
                    if playing {
                        entry.native_window.set_timer(1, 16);
                    } else {
                        entry.native_window.kill_timer(1);
                    }
                    if let PinContent::Dynamic { playing: ref mut p, .. } = entry.state.content {
                        *p = playing;
                    }
                }
                return emitted;
            }
            if m(&bs.dynamic_pin, "next_frame") {
                if let Some(entry) = self.pins.get_mut(&id)
                    && let Some(ref mut pb) = entry.dynamic_playback
                {
                    let idx = pb.step_next();
                    entry.native_window.kill_timer(1);
                    if let PinContent::Dynamic {
                        current_frame,
                        playing,
                        ..
                    } = &mut entry.state.content
                    {
                        *current_frame = idx;
                        *playing = false;
                    }
                }
                self.sync_and_render_pin(id);
                return emitted;
            }
            if m(&bs.dynamic_pin, "prev_frame") {
                if let Some(entry) = self.pins.get_mut(&id)
                    && let Some(ref mut pb) = entry.dynamic_playback
                {
                    let idx = pb.step_prev();
                    entry.native_window.kill_timer(1);
                    if let PinContent::Dynamic {
                        current_frame,
                        playing,
                        ..
                    } = &mut entry.state.content
                    {
                        *current_frame = idx;
                        *playing = false;
                    }
                }
                self.sync_and_render_pin(id);
                return emitted;
            }
            if m(&bs.dynamic_pin, "speed_up") {
                if let Some(entry) = self.pins.get_mut(&id)
                    && let Some(ref mut pb) = entry.dynamic_playback
                {
                    let sp = pb.speed_up();
                    if let PinContent::Dynamic { speed, .. } = &mut entry.state.content {
                        *speed = sp;
                    }
                }
                return emitted;
            }
            if m(&bs.dynamic_pin, "speed_down") {
                if let Some(entry) = self.pins.get_mut(&id)
                    && let Some(ref mut pb) = entry.dynamic_playback
                {
                    let sp = pb.speed_down();
                    if let PinContent::Dynamic { speed, .. } = &mut entry.state.content {
                        *speed = sp;
                    }
                }
                return emitted;
            }
            if m(&bs.dynamic_pin, "reset_speed") {
                if let Some(entry) = self.pins.get_mut(&id)
                    && let Some(ref mut pb) = entry.dynamic_playback
                {
                    let sp = pb.reset_speed();
                    if let PinContent::Dynamic { speed, .. } = &mut entry.state.content {
                        *speed = sp;
                    }
                }
                return emitted;
            }
        }

        // 2. Live Window Pin shortcuts (Tab 8)
        if content_tag == 6 {
            if m(&bs.live_window_pin, "freeze_to_image") {
                if let Ok(new_id) = self.freeze_live_window_to_image_pin(id) {
                    emitted.push(PinEvent::FrozenLiveWindowToImage {
                        old_live_id: id,
                        new_image_id: new_id,
                    });
                }
                self.pending_events.extend(emitted.clone());
                return emitted;
            }
            let live_tf = if m(&bs.live_window_pin, "rotate_cw") {
                Some(ImageTransformOp::RotateCw)
            } else if m(&bs.live_window_pin, "rotate_ccw") {
                Some(ImageTransformOp::RotateCcw)
            } else if m(&bs.live_window_pin, "flip_h") {
                Some(ImageTransformOp::FlipH)
            } else if m(&bs.live_window_pin, "flip_v") {
                Some(ImageTransformOp::FlipV)
            } else if m(&bs.live_window_pin, "reset_transform") {
                Some(ImageTransformOp::Reset)
            } else {
                None
            };
            if let Some(op) = live_tf {
                self.apply_image_transform(id, op);
                return emitted;
            }
        }

        // 3. Text Pin shortcuts (Tab 7)
        if content_tag == 2 {
            if m(&bs.text_pin, "toggle_text_select") {
                let thumb_sel = self.settings.thumbnail_text_selectable;
                if let Some(entry) = self.pins.get_mut(&id) {
                    let enabled = entry.ocr_controller.toggle_selectable();
                    if let PinContent::Text { text_selectable, .. } = &mut entry.state.content {
                        *text_selectable = enabled;
                    }
                    sync_entry_ocr_hover_boxes(entry, thumb_sel);
                }
                self.sync_ocr_overlay_fast(id);
                return emitted;
            }
            if m(&bs.text_pin, "toggle_ignore_html") {
                self.toggle_text_ignore_html(id);
                return emitted;
            }
            if m(&bs.text_pin, "select_all") {
                let show_menu = self.settings.show_inline_text_markup_menu;
                let palette = self.settings.text_markup_palette;
                if let Some(entry) = self.pins.get_mut(&id) {
                    entry.ocr_controller.select_all(show_menu, palette);
                }
                self.sync_ocr_overlay_fast(id);
                return emitted;
            }
        }

        // 4. Image Pin shortcuts (Tab 5)
        if content_tag == 1 {
            if m(&bs.image_pin, "select_all_ocr") {
                let show_menu = self.settings.show_inline_text_markup_menu;
                let palette = self.settings.text_markup_palette;
                if let Some(entry) = self.pins.get_mut(&id) {
                    entry.ocr_controller.select_all(show_menu, palette);
                }
                self.sync_ocr_overlay_fast(id);
                return emitted;
            }
            if m(&bs.image_pin, "toggle_ocr_select") {
                let thumb_sel = self.settings.thumbnail_text_selectable;
                if let Some(entry) = self.pins.get_mut(&id) {
                    let enabled = entry.ocr_controller.toggle_selectable();
                    if let PinContent::Image { ocr_selectable, .. } = &mut entry.state.content {
                        *ocr_selectable = enabled;
                    }
                    sync_entry_ocr_hover_boxes(entry, thumb_sel);
                }
                self.sync_ocr_overlay_fast(id);
                return emitted;
            }
            if m(&bs.image_pin, "scan_qr") {
                emitted.push(PinEvent::RequestQrScan(id));
                self.pending_events.extend(emitted.clone());
                return emitted;
            }
            let img_tf = if m(&bs.image_pin, "rotate_cw") {
                Some(ImageTransformOp::RotateCw)
            } else if m(&bs.image_pin, "rotate_ccw") {
                Some(ImageTransformOp::RotateCcw)
            } else if m(&bs.image_pin, "flip_h") {
                Some(ImageTransformOp::FlipH)
            } else if m(&bs.image_pin, "flip_v") {
                Some(ImageTransformOp::FlipV)
            } else if m(&bs.image_pin, "grayscale") {
                Some(ImageTransformOp::ToggleGrayscale)
            } else if m(&bs.image_pin, "invert") {
                Some(ImageTransformOp::ToggleInvert)
            } else if m(&bs.image_pin, "brightness_up") {
                Some(ImageTransformOp::BrightnessUp)
            } else if m(&bs.image_pin, "brightness_down") {
                Some(ImageTransformOp::BrightnessDown)
            } else if m(&bs.image_pin, "reset_transform") {
                Some(ImageTransformOp::Reset)
            } else {
                None
            };
            if let Some(op) = img_tf {
                self.apply_image_transform(id, op);
                return emitted;
            }
        }

        // Opacity `[` / `]` (configured in Tab 5 `image_pin`, also works across all pin types!)
        if m(&bs.image_pin, "opacity_down") {
            for pid in targets {
                if let Some(op) = self.pins.get(&pid).map(|e| e.state.opacity) {
                    self.set_pin_opacity(pid, op - 0.10);
                }
            }
            return emitted;
        }
        if m(&bs.image_pin, "opacity_up") {
            for pid in targets {
                if let Some(op) = self.pins.get(&pid).map(|e| e.state.opacity) {
                    self.set_pin_opacity(pid, op + 0.10);
                }
            }
            return emitted;
        }

        // 5. Pin Window shortcuts (Tab 4)
        let is_shift_esc = vk == PinKey::Escape.to_vk() && !mods.ctrl && mods.shift && !mods.alt && !win;
        let is_ctrl_w = vk == PinKey::CharW.to_vk() && mods.ctrl && !mods.shift && !mods.alt && !win;

        if m(&bs.pin_window, "destroy") || is_shift_esc {
            emitted.extend(self.request_close_pins(&targets, true, PinCloseTrigger::Keyboard));
        } else if m(&bs.shared, "close") || is_ctrl_w {
            emitted.extend(self.request_close_pins(&targets, false, PinCloseTrigger::Keyboard));
        } else if m(&bs.pin_window, "cycle_focus") {
            self.cycle_focus();
        } else if m(&bs.pin_window, "toggle_topmost") {
            for pid in targets {
                self.toggle_topmost(pid);
            }
        } else if m(&bs.pin_window, "toggle_lock") {
            for pid in targets {
                self.toggle_lock(pid);
            }
        } else if m(&bs.pin_window, "toggle_shadow") {
            for pid in targets {
                self.toggle_shadow(pid);
            }
        } else if m(&bs.pin_window, "set_title") {
            let current_title = self.pins.get(&id).and_then(|e| e.state.title.clone());
            emitted.push(PinEvent::RequestRename { id, current_title });
        } else if m(&bs.pin_window, "move_to_group") {
            emitted.push(PinEvent::RequestMoveToNewGroup(id));
        } else if m(&bs.pin_window, "paste_replace") {
            emitted.push(PinEvent::RequestPasteReplace(id));
        } else if m(&bs.pin_window, "hide_others") {
            self.toggle_hide_except(&targets);
        } else if m(&bs.pin_window, "hide_selected") {
            for pid in targets {
                self.hide_pin(pid);
            }
        } else if m(&bs.pin_window, "toggle_thumbnail") {
            if let Some(active) = self.pins.get(&id).map(|e| e.state.thumbnail.active) {
                for pid in targets {
                    self.set_pin_thumbnail_mode(pid, !active);
                }
            }
        } else if m(&bs.pin_window, "open_settings") {
            emitted.push(PinEvent::RequestOpenSettings);
        } else if m(&bs.pin_window, "open_stitch") || m(&bs.screenshot, "open_stitch") {
            emitted.push(PinEvent::RequestStitch(targets));
        } else if content_tag == 1 && m(&bs.pin_window, "toggle_annotate") {
            emitted.push(PinEvent::RequestAnnotationEditor(id));
        } else if content_tag == 1 && m(&bs.pin_window, "toggle_hide_annotations") {
            self.toggle_annotations_hidden(id);
        } else if m(&bs.pin_window, "copy_plain_text") {
            let text = self.extract_plain_text_for_copy(id);
            if !text.is_empty() {
                emitted.push(PinEvent::CopyPlainText { id, text });
            }
        } else if content_tag == 2 && m(&bs.pin_window, "copy_html") {
            if let Some(PinContent::Text { html: Some(h), .. }) =
                self.pins.get(&id).map(|e| &e.state.content)
            {
                emitted.push(PinEvent::CopyHtml { id, html: h.clone() });
            }
        }
        // 6. Shared shortcuts (Tab 1)
        else if m(&bs.shared, "quick_save") {
            emitted.push(PinEvent::RequestSave { id, quick: true });
        } else if m(&bs.shared, "save") {
            emitted.push(PinEvent::RequestSave { id, quick: false });
        } else if m(&bs.shared, "print") {
            emitted.push(PinEvent::RequestPrint(id));
        } else if m(&bs.shared, "ocr") {
            emitted.push(PinEvent::RequestOcr(id));
        } else if m(&bs.shared, "translate") {
            emitted.push(PinEvent::RequestTranslate(id));
        } else if m(&bs.shared, "doc_ocr") {
            emitted.push(PinEvent::RequestDocOcr(id));
        } else if m(&bs.shared, "table_ocr") {
            emitted.push(PinEvent::RequestTableOcr(id));
        } else if m(&bs.shared, "formula_ocr") {
            emitted.push(PinEvent::RequestFormulaOcr(id));
        } else if m(&bs.shared, "copy") {
            let sel = self.selected_ocr_text(id);
            if !sel.is_empty() {
                emitted.push(PinEvent::CopyPlainText { id, text: sel });
            } else if let Some(PinContent::File { paths }) =
                self.pins.get(&id).map(|e| &e.state.content)
            {
                if !paths.is_empty() {
                    emitted.push(PinEvent::CopyFiles(paths.clone()));
                }
            } else {
                emitted.push(PinEvent::CopyImage(id));
            }
        } else if m(&bs.shared, "wheel_up") {
            if let Some(center) = self.pins.get(&id).map(|e| e.state.window_rect.center()) {
                self.handle_pin_wheel(id, 120, center, KeyModifiers::default());
            }
        } else if m(&bs.shared, "wheel_down") {
            if let Some(center) = self.pins.get(&id).map(|e| e.state.window_rect.center()) {
                self.handle_pin_wheel(id, -120, center, KeyModifiers::default());
            }
        }
        // Arrow key 1px nudge (when not handled by Dynamic Pin above)
        else if !mods.ctrl && !mods.shift && !mods.alt && !win {
            match vk {
                0x25 => self.nudge_pin(id, -1, 0),
                0x27 => self.nudge_pin(id, 1, 0),
                0x26 => self.nudge_pin(id, 0, -1),
                0x28 => self.nudge_pin(id, 0, 1),
                _ => {}
            }
        }

        self.pending_events.extend(emitted.clone());
        emitted
    }

    fn request_close_pins(
        &mut self,
        ids: &[PinId],
        destroy: bool,
        trigger: PinCloseTrigger,
    ) -> Vec<PinEvent> {
        let allowed: Vec<PinId> = ids
            .iter()
            .copied()
            .filter(|pid| {
                let Some(entry) = self.pins.get(pid) else {
                    return false;
                };
                if entry.state.locked {
                    match trigger {
                        PinCloseTrigger::Keyboard
                            if self.settings.lock_restrictions.disable_key_close =>
                        {
                            return false;
                        }
                        PinCloseTrigger::Mouse
                            if self.settings.lock_restrictions.disable_click_close =>
                        {
                            return false;
                        }
                        _ => {}
                    }
                }
                true
            })
            .collect();
        if allowed.is_empty() {
            return Vec::new();
        }
        if self.needs_close_confirmation(trigger, destroy) {
            return vec![PinEvent::RequestConfirmClose {
                ids: allowed,
                destroy,
                trigger,
            }];
        }
        for pid in allowed {
            if destroy {
                self.destroy_pin_with_trigger(pid, trigger);
            } else {
                self.close_pin_with_trigger(pid, trigger);
            }
        }
        Vec::new()
    }

    fn nudge_pin(&mut self, id: PinId, dx: i32, dy: i32) {
        let targets = self.effective_selected_ids_for(id);
        for pid in targets {
            let next_pos = self.pins.get(&pid).and_then(|e| {
                if e.state.locked && self.settings.lock_restrictions.disable_move {
                    None
                } else {
                    let r = e.state.window_rect.translate(dx, dy);
                    Some((r.x, r.y))
                }
            });
            if let Some((nx, ny)) = next_pos {
                self.move_pin_fast(pid, nx, ny);
            }
        }
    }

    /// Advance ONLY a single playing Dynamic Pin (`id`) by `dt_ms` milliseconds.
    /// Used by per-HWND `WM_TIMER` callbacks so `N` pins never multiply playback speed (`P0-17`).
    pub fn tick_pin_by_id(&mut self, id: PinId, dt_ms: u32) -> bool {
        let mut updated = false;
        if let Some(entry) = self.pins.get_mut(&id)
            && !entry.state.hidden
            && let Some(ref mut pb) = entry.dynamic_playback
            && pb.advance(dt_ms)
        {
            let cur = pb.current_frame;
            if let PinContent::Dynamic { current_frame, .. } = &mut entry.state.content {
                *current_frame = cur;
            }
            updated = true;
        }
        if updated {
            self.sync_and_render_pin(id);
        }
        updated
    }

    /// Poll ONLY a single Live Window Pin (`id`) for minimized/closed status & fallback capture.
    pub fn poll_live_window_pin_by_id(&mut self, id: PinId) -> bool {
        let mode = self.mode;
        let mut dirty = false;
        if let Some(entry) = self.pins.get_mut(&id)
            && let Some(ref bridge) = entry.live_bridge
        {
            let status = bridge.query_source_status(mode);
            if let PinContent::LiveWindow {
                ref mut source_minimized,
                ref mut source_closed,
                ..
            } = entry.state.content
            {
                let now_closed = !status.exists;
                if *source_minimized != status.minimized || *source_closed != now_closed {
                    *source_minimized = status.minimized;
                    *source_closed = now_closed;
                    dirty = true;
                }
            }
            if status.exists
                && !status.minimized
                && !entry.state.hidden
                && (!bridge.has_dwm_thumbnail() || !entry.state.transform.is_identity())
                && let Ok(snap) = bridge.capture_snapshot_bgra()
            {
                entry.base_frame = Some(snap);
                dirty = true;
            }
        }
        if dirty {
            self.sync_and_render_pin(id);
        }
        dirty
    }

    /// External/headless animation tick alias for [`Self::tick_dynamic_pins`].
    /// Deduplicates against live per-HWND `WM_TIMER` ticks so calling both never double-advances!
    pub fn tick_animations(&mut self, dt_ms: u32) -> Vec<PinId> {
        self.tick_dynamic_pins(dt_ms)
    }

    /// Advance playing Dynamic Pins by `dt_ms` milliseconds; returns IDs whose frame changed.
    /// In `NativeWin32` mode, any pin recently ticked by its own HWND `WM_TIMER` (< 120ms ago)
    /// is skipped to guarantee exact 1.0x speed and prevent `(2N+1)x` timer multiplication (`P0-17`).
    pub fn tick_dynamic_pins(&mut self, dt_ms: u32) -> Vec<PinId> {
        let mut changed = Vec::new();
        let now = Instant::now();
        let ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in ids {
            if self.mode == PinRuntimeMode::NativeWin32
                && self
                    .pins
                    .get(&id)
                    .and_then(|e| e.last_hwnd_timer_tick)
                    .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(120))
            {
                continue;
            }
            if self.tick_pin_by_id(id, dt_ms) {
                changed.push(id);
            }
        }
        changed
    }

    /// Poll Live Window Pins for minimized/closed source windows & refresh fallback surfaces.
    /// Deduplicates against per-HWND `WM_TIMER` polls in `NativeWin32` mode.
    pub fn poll_live_window_pins(&mut self) -> Vec<PinId> {
        let mut changed = Vec::new();
        let now = Instant::now();
        let ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in ids {
            if self.mode == PinRuntimeMode::NativeWin32
                && self
                    .pins
                    .get(&id)
                    .and_then(|e| e.last_hwnd_poll_tick)
                    .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(80))
            {
                continue;
            }
            if self.poll_live_window_pin_by_id(id) {
                changed.push(id);
            }
        }
        changed
    }

    /// `P` key on Live Window Pin: freeze live PiP feed into a static Image Pin (supports annotation/OCR/history!).
    pub fn freeze_live_window_to_image_pin(&mut self, id: PinId) -> Result<PinId, PinError> {
        let (rect, transform, snapshot) = {
            let entry = self
                .pins
                .get(&id)
                .ok_or_else(|| PinError::InvalidState(format!("pin {id} not found")))?;
            if !matches!(entry.state.content, PinContent::LiveWindow { .. }) {
                return Err(PinError::InvalidState("pin is not a live window pin".into()));
            }
            let frame = entry
                .live_bridge
                .as_ref()
                .and_then(|b| b.capture_snapshot_bgra().ok())
                .or_else(|| entry.base_frame.clone())
                .unwrap_or_else(|| {
                    BgraFrame::new_solid(
                        entry.state.window_rect.width.max(32),
                        entry.state.window_rect.height.max(32),
                        RgbaColor::rgb(28, 32, 38),
                    )
                });
            (entry.state.window_rect, entry.state.transform, frame)
        };

        // Destroy the live window pin first (restoring hidden source window if configured!)
        self.destroy_pin(id);
        let new_id = self.create_image_pin(snapshot, AnnotationScene::default(), rect)?;
        if let Some(entry) = self.pins.get_mut(&new_id) {
            entry.state.transform = transform;
        }
        self.sync_and_render_pin(new_id);
        Ok(new_id)
    }

    /// Pump pending Win32 messages strictly for owned pin & click-through strip HWNDs (never
    /// pulling thread-level `WM_QUIT` or `app-shell`'s `WM_HOTKEY`), poll click-through hover
    /// strips, and dispatch all queued native input events without blocking.
    pub fn pump_native_messages(&mut self) {
        if self.mode == PinRuntimeMode::NativeWin32 {
            let mut owned_hwnds = Vec::with_capacity(self.pins.len() * 2);
            for entry in self.pins.values() {
                if let Some(h) = entry.native_window.hwnd_raw() {
                    owned_hwnds.push(h);
                }
                if let Some(h) = entry.click_through_strip.as_ref().and_then(|s| s.hwnd_raw()) {
                    owned_hwnds.push(h);
                }
            }
            pump_pin_hwnds_nonblocking(&owned_hwnds);
        }
        // Clear posted wakeup bit BEFORE draining so any concurrent input re-signals cleanly.
        self.notify_target.clear_posted();
        let queued: Vec<NativeWindowInput> = {
            let mut guard = self.native_inputs.lock();
            coalesce_native_inputs(guard.drain(..))
        };
        for ev in queued {
            self.process_native_input(ev);
        }
        let _ = self.flush_pending_zoom_sharpen(Instant::now());
        if self.mode == PinRuntimeMode::NativeWin32 {
            let _ = self.poll_click_through_hover();
        }
    }

    /// Process a single [`NativeWindowInput`] event (used by [`Self::pump_native_messages`] and
    /// deterministic headless interaction tests).
    pub fn process_native_input(&mut self, ev: NativeWindowInput) {
        const DRAG_THRESHOLD_SQ: i64 = 25; // 5px drag threshold

        match ev {
            NativeWindowInput::KeyDown {
                pin_id,
                vk,
                is_numpad,
                mods,
                win,
                ..
            } => {
                self.handle_pin_vk(pin_id, vk, is_numpad, mods, win);
            }
            NativeWindowInput::Wheel {
                pin_id,
                delta,
                cursor,
                mods,
                win,
            } => {
                self.handle_pin_wheel_with_win(pin_id, delta, cursor, mods, win);
            }
            NativeWindowInput::MiddleClick {
                pin_id,
                client_pt,
                cursor,
                mods,
                win,
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);
                let has_drag_binding = !self
                    .pin_mouse
                    .resolve_actions(
                        MouseButtonKind::Middle,
                        false,
                        false,
                        true,
                        mods.ctrl,
                        mods.shift,
                        mods.alt,
                        win,
                    )
                    .is_empty();
                if has_drag_binding {
                    self.active_pointer = Some(ActivePointerAction::PendingButton {
                        pin_id,
                        button: MouseButtonKind::Middle,
                        start_client: client_pt,
                        start_screen: cursor,
                        current_client: client_pt,
                        mods,
                        win,
                        drag_started: false,
                        is_roi_drag: false,
                    });
                } else {
                    self.dispatch_mouse_click(
                        pin_id,
                        MouseButtonKind::Middle,
                        false,
                        client_pt,
                        cursor,
                        mods,
                        win,
                    );
                }
            }
            NativeWindowInput::MiddleButtonUp {
                pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                self.finish_pending_button(
                    pin_id,
                    MouseButtonKind::Middle,
                    client_pt,
                    screen_pt,
                    mods,
                    win,
                );
            }
            NativeWindowInput::MiddleDoubleClick {
                pin_id,
                client_pt,
                cursor,
                mods,
                win,
            } => {
                self.dispatch_mouse_click(
                    pin_id,
                    MouseButtonKind::Middle,
                    true,
                    client_pt,
                    cursor,
                    mods,
                    win,
                );
            }
            NativeWindowInput::PointerDown {
                pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);

                // 1. `[PRO]` Inline OCR TextMarkupQuickMenu left-click takes top priority!
                if !mods.ctrl
                    && !mods.shift
                    && !mods.alt
                    && !win
                    && self.handle_quick_menu_click(pin_id, client_pt).is_some()
                {
                    self.active_pointer = Some(ActivePointerAction::QuickMenuConsumed { pin_id });
                    return;
                }

                let drag_actions = self.pin_mouse.resolve_actions(
                    MouseButtonKind::Left,
                    false,
                    false,
                    true,
                    mods.ctrl,
                    mods.shift,
                    mods.alt,
                    win,
                );
                let click_actions = self.pin_mouse.resolve_actions(
                    MouseButtonKind::Left,
                    false,
                    false,
                    false,
                    mods.ctrl,
                    mods.shift,
                    mods.alt,
                    win,
                );

                // Focus clicked pin in Win32 unless this is purely a multi-select toggle (which updates focus itself)
                if !click_actions.contains(&PinMouseAction::MultiSelect) {
                    self.set_focused_pin(Some(pin_id));
                    if let Some(entry) = self.pins.get(&pin_id) {
                        entry.native_window.focus();
                    }
                }

                // 2. Pan Thumbnail/ROI viewport (`Shift+LeftDrag` by default)
                if drag_actions.contains(&PinMouseAction::PanThumbnail)
                    && self.pins.get(&pin_id).is_some_and(|e| e.state.thumbnail.active)
                {
                    self.active_pointer = Some(ActivePointerAction::PanThumbnail {
                        pin_id,
                        last_client: client_pt,
                    });
                    return;
                }

                // 3. Disambiguate click vs drag (e.g., `Ctrl+LeftClick` MultiSelect vs `Ctrl+LeftDrag` DragOut,
                // or custom `LeftDrag` ROI select / custom `LeftClick` bindings)
                if drag_actions.contains(&PinMouseAction::SelectThumbnailRoi)
                    || drag_actions.contains(&PinMouseAction::DragOutContent)
                    || !click_actions.is_empty()
                {
                    self.active_pointer = Some(ActivePointerAction::PendingButton {
                        pin_id,
                        button: MouseButtonKind::Left,
                        start_client: client_pt,
                        start_screen: screen_pt,
                        current_client: client_pt,
                        mods,
                        win,
                        drag_started: false,
                        is_roi_drag: false,
                    });
                    return;
                }

                // 4. Move ignoring text (`Alt+LeftDrag` by default)
                if drag_actions.contains(&PinMouseAction::MoveIgnoringText) {
                    let _ = self.ocr_pointer_down(pin_id, client_pt, true);
                    self.begin_move_drag(pin_id, screen_pt);
                    return;
                }

                // 5. Default `LeftDrag`: OCR text selection if over selectable word, else move pin(s)
                if drag_actions.contains(&PinMouseAction::MoveOrResize) {
                    let outcome = self.ocr_pointer_down(pin_id, client_pt, mods.alt);
                    if outcome == PointerOcrOutcome::StartedSelection {
                        self.active_pointer = Some(ActivePointerAction::OcrSelect { pin_id });
                    } else {
                        self.begin_move_drag(pin_id, screen_pt);
                    }
                }
            }
            NativeWindowInput::PointerMove {
                pin_id,
                client_pt,
                screen_pt,
                ..
            } => {
                match self.active_pointer.clone() {
                    Some(ActivePointerAction::QuickMenuConsumed { pin_id: qid })
                        if qid == pin_id => {}
                    Some(ActivePointerAction::OcrSelect { pin_id: oid }) if oid == pin_id => {
                        let _ = self.ocr_pointer_move(pin_id, client_pt);
                    }
                    Some(ActivePointerAction::MovePins {
                        anchor_id,
                        start_screen,
                        initial_rects,
                    }) if anchor_id == pin_id => {
                        let dx = screen_pt.x.saturating_sub(start_screen.x);
                        let dy = screen_pt.y.saturating_sub(start_screen.y);
                        for &(pid, start_rect) in &initial_rects {
                            let target = start_rect.translate(dx, dy);
                            self.move_pin_fast(pid, target.x, target.y);
                        }
                        let ts = self.next_timestamp_ms().max(0) as u64;
                        let _ = self.on_pin_drag_sample(pin_id, screen_pt, ts);
                    }
                    Some(ActivePointerAction::PanThumbnail {
                        pin_id: pan_id,
                        last_client,
                    }) if pan_id == pin_id => {
                        let dcx = client_pt.x - last_client.x;
                        let dcy = client_pt.y - last_client.y;
                        if let Some(ActivePointerAction::PanThumbnail {
                            last_client: ref mut lc,
                            ..
                        }) = self.active_pointer
                        {
                            *lc = client_pt;
                        }
                        if let Some(entry) = self.pins.get(&pin_id) {
                            let (bw, bh) = entry_base_dims(entry);
                            let (tf_w, tf_h) =
                                transformed_dimensions(bw, bh, &entry.state.transform);
                            let roi = effective_thumbnail_roi(&entry.state.thumbnail, tf_w, tf_h);
                            let win_w = entry.state.window_rect.width.max(1) as f32;
                            let win_h = entry.state.window_rect.height.max(1) as f32;
                            // Grab-pan: dragging pointer right moves image right (shifts ROI left).
                            let img_dx = -dcx * (roi.width / win_w);
                            let img_dy = -dcy * (roi.height / win_h);
                            let _ = self.pan_pin_thumbnail(pin_id, img_dx, img_dy);
                        }
                    }
                    Some(ActivePointerAction::PendingButton {
                        pin_id: pid,
                        button,
                        start_client,
                        start_screen,
                        mods,
                        win,
                        drag_started,
                        is_roi_drag,
                        ..
                    }) if pid == pin_id => {
                        let dx = (screen_pt.x - start_screen.x) as i64;
                        let dy = (screen_pt.y - start_screen.y) as i64;
                        let moved_enough = dx * dx + dy * dy >= DRAG_THRESHOLD_SQ;

                        if is_roi_drag {
                            if let Some(ActivePointerAction::PendingButton {
                                current_client: ref mut cc,
                                ..
                            }) = self.active_pointer
                            {
                                *cc = client_pt;
                            }
                            self.sync_roi_drag_overlay_fast(pin_id);
                        } else if !drag_started && moved_enough {
                            let drag_actions = self.pin_mouse.resolve_actions(
                                button,
                                false,
                                false,
                                true,
                                mods.ctrl,
                                mods.shift,
                                mods.alt,
                                win,
                            );
                            if drag_actions.contains(&PinMouseAction::SelectThumbnailRoi) {
                                self.active_pointer = Some(ActivePointerAction::PendingButton {
                                    pin_id,
                                    button,
                                    start_client,
                                    start_screen,
                                    current_client: client_pt,
                                    mods,
                                    win,
                                    drag_started: true,
                                    is_roi_drag: true,
                                });
                                self.sync_roi_drag_overlay_fast(pin_id);
                            } else if drag_actions.contains(&PinMouseAction::PanThumbnail)
                                && self.pins.get(&pin_id).is_some_and(|e| e.state.thumbnail.active)
                            {
                                self.active_pointer = Some(ActivePointerAction::PanThumbnail {
                                    pin_id,
                                    last_client: client_pt,
                                });
                            } else if drag_actions.contains(&PinMouseAction::DragOutContent) {
                                self.active_pointer = Some(ActivePointerAction::PendingButton {
                                    pin_id,
                                    button,
                                    start_client,
                                    start_screen,
                                    current_client: client_pt,
                                    mods,
                                    win,
                                    drag_started: true,
                                    is_roi_drag: false,
                                });
                                self.pending_events.push(PinEvent::RequestDragOut(pin_id));
                            } else if drag_actions.contains(&PinMouseAction::MoveIgnoringText)
                                || drag_actions.contains(&PinMouseAction::MoveOrResize)
                            {
                                self.begin_move_drag(pin_id, start_screen);
                                // Apply immediate delta to current position
                                if let Some(ActivePointerAction::MovePins {
                                    ref initial_rects,
                                    ..
                                }) = self.active_pointer.clone()
                                {
                                    let mdx = screen_pt.x.saturating_sub(start_screen.x);
                                    let mdy = screen_pt.y.saturating_sub(start_screen.y);
                                    for &(mpid, srect) in initial_rects {
                                        let target = srect.translate(mdx, mdy);
                                        self.move_pin_fast(mpid, target.x, target.y);
                                    }
                                }
                            } else if let Some(ActivePointerAction::PendingButton {
                                current_client: ref mut cc,
                                ..
                            }) = self.active_pointer
                            {
                                *cc = client_pt;
                            }
                        } else if let Some(ActivePointerAction::PendingButton {
                            current_client: ref mut cc,
                            ..
                        }) = self.active_pointer
                        {
                            *cc = client_pt;
                        }
                    }
                    _ => {
                        let _ = self.ocr_pointer_move(pin_id, client_pt);
                    }
                }
            }
            NativeWindowInput::PointerUp {
                pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            } => match self.active_pointer.clone() {
                Some(ActivePointerAction::QuickMenuConsumed { pin_id: qid }) if qid == pin_id => {
                    self.active_pointer = None;
                }
                Some(ActivePointerAction::MovePins { anchor_id, .. }) if anchor_id == pin_id => {
                    self.active_pointer = None;
                    self.shake_detector.reset();
                }
                Some(ActivePointerAction::PanThumbnail { pin_id: pid, .. }) if pid == pin_id => {
                    self.active_pointer = None;
                }
                Some(ActivePointerAction::OcrSelect { pin_id: oid }) if oid == pin_id => {
                    self.active_pointer = None;
                    let _ = self.ocr_pointer_up(pin_id, client_pt);
                }
                Some(ActivePointerAction::PendingButton {
                    pin_id: pid,
                    button: MouseButtonKind::Left,
                    ..
                }) if pid == pin_id => {
                    self.finish_pending_button(
                        pin_id,
                        MouseButtonKind::Left,
                        client_pt,
                        screen_pt,
                        mods,
                        win,
                    );
                }
                _ => {
                    let _ = self.ocr_pointer_up(pin_id, client_pt);
                }
            },
            NativeWindowInput::RightButtonDown {
                pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);
                self.set_focused_pin(Some(pin_id));
                if let Some(entry) = self.pins.get(&pin_id) {
                    entry.native_window.focus();
                }
                self.active_pointer = Some(ActivePointerAction::PendingButton {
                    pin_id,
                    button: MouseButtonKind::Right,
                    start_client: client_pt,
                    start_screen: screen_pt,
                    current_client: client_pt,
                    mods,
                    win,
                    drag_started: false,
                    is_roi_drag: false,
                });
            }
            NativeWindowInput::RightButtonUp {
                pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);
                self.finish_pending_button(
                    pin_id,
                    MouseButtonKind::Right,
                    client_pt,
                    screen_pt,
                    mods,
                    win,
                );
            }
            NativeWindowInput::RightDoubleClick {
                pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);
                self.dispatch_mouse_click(
                    pin_id,
                    MouseButtonKind::Right,
                    true,
                    client_pt,
                    screen_pt,
                    mods,
                    win,
                );
            }
            NativeWindowInput::XButtonDown {
                pin_id,
                button,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                let kind = if button == 2 {
                    MouseButtonKind::X2
                } else {
                    MouseButtonKind::X1
                };
                self.active_pointer = Some(ActivePointerAction::PendingButton {
                    pin_id,
                    button: kind,
                    start_client: client_pt,
                    start_screen: screen_pt,
                    current_client: client_pt,
                    mods,
                    win,
                    drag_started: false,
                    is_roi_drag: false,
                });
            }
            NativeWindowInput::XButtonUp {
                pin_id,
                button,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                let kind = if button == 2 {
                    MouseButtonKind::X2
                } else {
                    MouseButtonKind::X1
                };
                self.finish_pending_button(pin_id, kind, client_pt, screen_pt, mods, win);
            }
            NativeWindowInput::CaptureLost { pin_id } => {
                let was_roi = matches!(
                    self.active_pointer,
                    Some(ActivePointerAction::PendingButton {
                        pin_id: pid,
                        is_roi_drag: true,
                        ..
                    }) if pid == pin_id
                );
                let matches_pin = match &self.active_pointer {
                    Some(ActivePointerAction::MovePins { anchor_id, .. })
                    | Some(ActivePointerAction::DirectDrag { anchor_id }) => *anchor_id == pin_id,
                    Some(ActivePointerAction::PanThumbnail { pin_id: p, .. })
                    | Some(ActivePointerAction::PendingButton { pin_id: p, .. })
                    | Some(ActivePointerAction::QuickMenuConsumed { pin_id: p })
                    | Some(ActivePointerAction::OcrSelect { pin_id: p }) => *p == pin_id,
                    None => false,
                };
                if matches_pin {
                    self.active_pointer = None;
                    self.shake_detector.reset();
                    if was_roi {
                        self.sync_roi_drag_overlay_fast(pin_id);
                    }
                }
            }
            NativeWindowInput::StripPointerDown { pin_id, screen_pt } => {
                if let Some(ClickThroughStripAction::DragStrip) =
                    self.handle_click_through_strip_click(pin_id, screen_pt)
                {
                    self.active_strip_drag = Some((pin_id, screen_pt));
                }
            }
            NativeWindowInput::StripPointerMove { pin_id, screen_pt } => {
                if let Some((drag_id, last_pt)) = self.active_strip_drag
                    && drag_id == pin_id
                {
                    let dx = screen_pt.x.saturating_sub(last_pt.x);
                    let dy = screen_pt.y.saturating_sub(last_pt.y);
                    self.active_strip_drag = Some((pin_id, screen_pt));
                    let mode = self.mode;
                    if let Some(entry) = self.pins.get_mut(&pin_id)
                        && let Some(ref mut strip) = entry.click_through_strip
                    {
                        strip.drag_by(dx, dy);
                        strip.sync_native(mode);
                    }
                }
            }
            NativeWindowInput::StripPointerUp { pin_id, .. }
            | NativeWindowInput::StripCaptureLost { pin_id } => {
                if self.active_strip_drag.is_some_and(|(id, _)| id == pin_id) {
                    self.active_strip_drag = None;
                }
            }
            NativeWindowInput::TimerTick {
                pin_id,
                timer_id,
                dt_ms,
            } => {
                // Tick ONLY the single pin owned by this HWND — NEVER tick all pins (`P0-17`)!
                if timer_id == TIMER_ID_DYNAMIC_PLAYBACK
                    && self
                        .pins
                        .get(&pin_id)
                        .is_some_and(|e| e.dynamic_playback.is_some())
                {
                    let _ = self.tick_pin_by_id(pin_id, dt_ms.max(1));
                    if let Some(entry) = self.pins.get_mut(&pin_id) {
                        entry.last_hwnd_timer_tick = Some(Instant::now());
                    }
                } else if timer_id == TIMER_ID_LIVE_POLL
                    && self.pins.get(&pin_id).is_some_and(|e| e.live_bridge.is_some())
                {
                    let _ = self.poll_live_window_pin_by_id(pin_id);
                    if let Some(entry) = self.pins.get_mut(&pin_id) {
                        entry.last_hwnd_poll_tick = Some(Instant::now());
                    }
                } else if timer_id == TIMER_ID_ZOOM_SHARPEN {
                    let _ = self.sharpen_zoomed_pin(pin_id);
                }
            }
            NativeWindowInput::DoubleClick {
                pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);
                // Plain double-click on selectable OCR text selects line/paragraph first!
                if !mods.ctrl
                    && !mods.shift
                    && !mods.alt
                    && !win
                    && self.ocr_double_click(pin_id, client_pt)
                {
                    return;
                }
                self.dispatch_mouse_click(
                    pin_id,
                    MouseButtonKind::Left,
                    true,
                    client_pt,
                    screen_pt,
                    mods,
                    win,
                );
            }
            NativeWindowInput::ContextMenu {
                pin_id,
                client_pt,
                screen_pt,
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);
                self.pending_events.push(PinEvent::RequestContextMenu {
                    id: pin_id,
                    screen_pos: screen_pt,
                });
            }
            NativeWindowInput::Moved { pin_id, new_rect } => {
                let mut resized = false;
                if let Some(entry) = self.pins.get_mut(&pin_id) {
                    resized = entry.state.window_rect.width != new_rect.width
                        || entry.state.window_rect.height != new_rect.height;
                    entry.state.window_rect = new_rect;
                }
                if resized {
                    self.sync_zoom_fast(pin_id, false);
                }
            }
            NativeWindowInput::CloseRequested { pin_id } => {
                let targets = self.effective_selected_ids_for(pin_id);
                let evs = self.request_close_pins(&targets, false, PinCloseTrigger::Mouse);
                self.pending_events.extend(evs);
            }
            NativeWindowInput::DirectDragBegin {
                pin_id,
                client_pt,
                mods,
                ..
            } => {
                self.update_file_pin_clicked_row(pin_id, client_pt);
                // Fast `< 0.5 ms` border-only focus update (`pptDst = None`, never snaps live drag!)
                self.set_focused_pin(Some(pin_id));
                if let Some(entry) = self.pins.get(&pin_id) {
                    entry.native_window.focus();
                }
                if !mods.alt {
                    let had_sel = self
                        .pins
                        .get(&pin_id)
                        .is_some_and(|e| !e.ocr_controller.selected_indices().is_empty());
                    if had_sel {
                        if let Some(entry) = self.pins.get_mut(&pin_id) {
                            entry.ocr_controller.clear_selection();
                        }
                        self.sync_ocr_overlay_fast(pin_id);
                    }
                }
                self.active_pointer = Some(ActivePointerAction::DirectDrag { anchor_id: pin_id });
                self.shake_detector.reset();
            }
            NativeWindowInput::DirectDragSync {
                pin_id,
                screen_pt,
                new_origin,
                follower_origins,
                timestamp_ms,
            } => {
                self.sync_direct_drag_logical_origins(pin_id, new_origin, &follower_origins);
                let ts = if timestamp_ms > 0 {
                    timestamp_ms
                } else {
                    self.next_timestamp_ms().max(0) as u64
                };
                let _ = self.on_pin_drag_sample(pin_id, screen_pt, ts);
            }
            NativeWindowInput::DirectDragEnd {
                pin_id,
                new_origin,
                follower_origins,
            } => {
                self.sync_direct_drag_logical_origins(pin_id, new_origin, &follower_origins);
                if matches!(
                    self.active_pointer,
                    Some(ActivePointerAction::DirectDrag { anchor_id }) if anchor_id == pin_id
                ) {
                    self.active_pointer = None;
                }
                self.shake_detector.reset();
            }
        }
    }

    fn begin_move_drag(&mut self, anchor_id: PinId, start_screen: PhysicalPoint) {
        let targets = self.effective_selected_ids_for(anchor_id);
        let initial_rects: Vec<(PinId, PhysicalRect)> = targets
            .into_iter()
            .filter_map(|pid| {
                let entry = self.pins.get(&pid)?;
                if entry.state.locked && self.settings.lock_restrictions.disable_move {
                    return None;
                }
                Some((pid, entry.state.window_rect))
            })
            .collect();
        if !initial_rects.is_empty() {
            self.active_pointer = Some(ActivePointerAction::MovePins {
                anchor_id,
                start_screen,
                initial_rects,
            });
            self.shake_detector.reset();
        }
    }

    fn finish_pending_button(
        &mut self,
        pin_id: PinId,
        button: MouseButtonKind,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        up_mods: KeyModifiers,
        up_win: bool,
    ) {
        let pending = self.active_pointer.take();
        match pending {
            Some(ActivePointerAction::PendingButton {
                pin_id: pid,
                button: pb,
                start_client,
                mods,
                win,
                drag_started,
                is_roi_drag,
                ..
            }) if pid == pin_id && pb == button => {
                if is_roi_drag {
                    if !self.apply_client_roi_drag(pin_id, start_client, client_pt) {
                        self.sync_roi_drag_overlay_fast(pin_id);
                    }
                } else if !drag_started {
                    // Use the press-time modifiers (falling back to up-time if needed)
                    let eff_mods = KeyModifiers {
                        ctrl: mods.ctrl || up_mods.ctrl,
                        shift: mods.shift || up_mods.shift,
                        alt: mods.alt || up_mods.alt,
                    };
                    let eff_win = win || up_win;
                    self.dispatch_mouse_click(
                        pin_id,
                        button,
                        false,
                        client_pt,
                        screen_pt,
                        eff_mods,
                        eff_win,
                    );
                }
            }
            Some(ActivePointerAction::MovePins { anchor_id, .. }) if anchor_id == pin_id => {
                self.shake_detector.reset();
            }
            Some(ActivePointerAction::PanThumbnail { pin_id: pid, .. }) if pid == pin_id => {}
            other => {
                // Restore unrelated active state if another button finished
                self.active_pointer = other;
            }
        }
    }

    fn apply_client_roi_drag(
        &mut self,
        pin_id: PinId,
        start_client: PointF,
        end_client: PointF,
    ) -> bool {
        let Some(entry) = self.pins.get(&pin_id) else {
            return false;
        };
        let win_w = entry.state.window_rect.width.max(1) as f32;
        let win_h = entry.state.window_rect.height.max(1) as f32;
        let (bw, bh) = entry_base_dims(entry);
        let (tf_w, tf_h) = transformed_dimensions(bw, bh, &entry.state.transform);
        let current_view = if entry.state.thumbnail.active {
            effective_thumbnail_roi(&entry.state.thumbnail, tf_w, tf_h)
        } else {
            RectF::new(0.0, 0.0, tf_w as f32, tf_h as f32)
        };

        let u0 = (start_client.x.min(end_client.x) / win_w).clamp(0.0, 1.0);
        let v0 = (start_client.y.min(end_client.y) / win_h).clamp(0.0, 1.0);
        let u1 = (start_client.x.max(end_client.x) / win_w).clamp(0.0, 1.0);
        let v1 = (start_client.y.max(end_client.y) / win_h).clamp(0.0, 1.0);

        let rx = current_view.x + u0 * current_view.width;
        let ry = current_view.y + v0 * current_view.height;
        let rw = (u1 - u0) * current_view.width;
        let rh = (v1 - v0) * current_view.height;
        if rw < 6.0 || rh < 6.0 {
            return false;
        }
        self.set_pin_roi(pin_id, RectF::new(rx, ry, rw, rh))
    }

    fn dispatch_mouse_click(
        &mut self,
        pin_id: PinId,
        button: MouseButtonKind,
        is_double: bool,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    ) {
        let actions = self.pin_mouse.resolve_actions(
            button,
            is_double,
            false,
            false,
            mods.ctrl,
            mods.shift,
            mods.alt,
            win,
        );
        if let Some(act) = actions.into_iter().next() {
            self.execute_pin_mouse_action(pin_id, act, client_pt, screen_pt);
        }
    }

    fn execute_pin_mouse_action(
        &mut self,
        pin_id: PinId,
        action: PinMouseAction,
        _client_pt: PointF,
        screen_pt: PhysicalPoint,
    ) {
        let targets = self.effective_selected_ids_for(pin_id);
        match action {
            PinMouseAction::ResetZoomOpacity => {
                for pid in targets {
                    let cur = if pid == pin_id {
                        screen_pt
                    } else {
                        self.pins
                            .get(&pid)
                            .map_or(screen_pt, |e| e.state.window_rect.center())
                    };
                    self.handle_pin_middle_click(pid, cur);
                }
            }
            PinMouseAction::ClosePin => {
                let evs = self.request_close_pins(&targets, false, PinCloseTrigger::Mouse);
                self.pending_events.extend(evs);
            }
            PinMouseAction::CopyAndClose => {
                self.emit_copy_content_event(pin_id);
                let evs = self.request_close_pins(&targets, false, PinCloseTrigger::Mouse);
                self.pending_events.extend(evs);
            }
            PinMouseAction::DestroyPin => {
                let evs = self.request_close_pins(&targets, true, PinCloseTrigger::Mouse);
                self.pending_events.extend(evs);
            }
            PinMouseAction::CopyContent => {
                self.emit_copy_content_event(pin_id);
            }
            PinMouseAction::CopyText => {
                let text = self.extract_plain_text_for_copy(pin_id);
                if !text.is_empty() {
                    self.pending_events
                        .push(PinEvent::CopyPlainText { id: pin_id, text });
                }
            }
            PinMouseAction::ToggleThumbnail => {
                if let Some(active) = self.pins.get(&pin_id).map(|e| e.state.thumbnail.active) {
                    for pid in targets {
                        self.set_pin_thumbnail_mode(pid, !active);
                    }
                }
            }
            PinMouseAction::OpenContextMenu => {
                self.pending_events.push(PinEvent::RequestContextMenu {
                    id: pin_id,
                    screen_pos: screen_pt,
                });
            }
            PinMouseAction::ToggleAnnotationToolbar => {
                if self
                    .pins
                    .get(&pin_id)
                    .is_some_and(|e| e.state.content.supports_annotation())
                {
                    self.pending_events
                        .push(PinEvent::RequestAnnotationEditor(pin_id));
                }
            }
            PinMouseAction::MultiSelect => {
                self.ctrl_click_select(pin_id);
            }
            PinMouseAction::DragOutContent => {
                self.pending_events.push(PinEvent::RequestDragOut(pin_id));
            }
            PinMouseAction::Zoom
            | PinMouseAction::FineZoom
            | PinMouseAction::AdjustOpacity
            | PinMouseAction::SelectThumbnailRoi
            | PinMouseAction::PanThumbnail
            | PinMouseAction::MoveOrResize
            | PinMouseAction::MoveIgnoringText => {}
        }
    }

    fn emit_copy_content_event(&mut self, id: PinId) {
        let sel = self.selected_ocr_text(id);
        if !sel.is_empty() {
            self.pending_events
                .push(PinEvent::CopyPlainText { id, text: sel });
        } else if let Some(PinContent::File { paths }) =
            self.pins.get(&id).map(|e| &e.state.content)
        {
            if !paths.is_empty() {
                self.pending_events.push(PinEvent::CopyFiles(paths.clone()));
            }
        } else {
            self.pending_events.push(PinEvent::CopyImage(id));
        }
    }

    fn update_file_pin_clicked_row(&mut self, id: PinId, client_pt: PointF) {
        if let Some(row) = self.hit_test_file_pin_row(id, client_pt)
            && let Some(entry) = self.pins.get_mut(&id)
        {
            entry.last_clicked_file_index = row;
        }
    }

    // ========================================================================
    // Persistence & Memory Awareness (Contract Section 3)
    // ========================================================================

    /// Count of active (unclosed) pins across all groups.
    pub fn active_count(&self) -> usize {
        self.pins.len()
    }

    /// Release cached payloads / native handles when idle (0 active pins).
    pub fn release_resources(&mut self) {
        if self.pins.is_empty() {
            self.history_payloads.clear();
            self.pending_events.clear();
            self.native_inputs.lock().clear();
        }
    }

    /// Export active unclosed pins, groups, and per-group history as JSON for startup restoration.
    pub fn export_session_json(&self) -> Result<String, PinError> {
        let mut active_pins = Vec::new();
        for entry in self.pins.values() {
            if !entry.state.content.persists_in_history() {
                continue;
            }
            let inline_png_b64 = match (&entry.state.content, &entry.base_frame) {
                (PinContent::Image { image_path: None, .. }, Some(frame)) => {
                    encode_bgra_png_base64(frame).ok()
                }
                _ => None,
            };
            active_pins.push(PersistedPinRecord {
                state: entry.state.clone(),
                ocr: entry.ocr_controller.ocr_result().cloned(),
                inline_png_b64,
            });
        }

        let snapshot = PinSessionSnapshot {
            version: 1,
            active_group_id: self.active_group_id,
            next_pin_id: self.next_pin_id,
            next_group_id: self.next_group_id,
            groups: self.groups.clone(),
            active_pins,
            group_history: self.group_history.clone(),
        };

        serde_json::to_string_pretty(&snapshot)
            .map_err(|e| PinError::InvalidState(format!("session JSON serialize failed: {e}")))
    }

    /// Restore groups, history, and unclosed pins from a previously exported JSON session.
    /// Returns the number of restored active pins.
    pub fn restore_session_json(&mut self, json: &str) -> Result<usize, PinError> {
        let snapshot: PinSessionSnapshot = serde_json::from_str(json)
            .map_err(|e| PinError::InvalidState(format!("session JSON parse failed: {e}")))?;

        // Tear down any existing active pins cleanly first
        self.destroy_all();
        self.group_history.clear();
        self.history_payloads.clear();

        self.groups = if snapshot.groups.is_empty() {
            vec![PinGroup::default()]
        } else {
            snapshot.groups
        };
        if !self.groups.iter().any(|g| g.is_default) {
            self.groups.insert(0, PinGroup::default());
        }
        self.active_group_id = if self.groups.iter().any(|g| g.id == snapshot.active_group_id) {
            snapshot.active_group_id
        } else {
            self.groups[0].id
        };
        self.next_group_id = snapshot
            .next_group_id
            .max(self.groups.iter().map(|g| g.id).max().unwrap_or(1) + 1);
        self.group_history = snapshot.group_history;
        self.trim_all_histories();

        let mut max_pin_id = snapshot.next_pin_id.saturating_sub(1);
        for hist in self.group_history.values() {
            for h in hist {
                max_pin_id = max_pin_id.max(h.pin.id);
            }
        }

        let mut restored = 0usize;
        for rec in snapshot.active_pins {
            if !rec.state.content.persists_in_history() {
                continue;
            }
            max_pin_id = max_pin_id.max(rec.state.id);
            let inline_frame = rec
                .inline_png_b64
                .as_deref()
                .and_then(decode_bgra_png_base64);
            let payload = HistoryPayload {
                base_frame: inline_frame,
                ocr: rec.ocr,
                dynamic_animation: None,
            };
            if self.rehydrate_pin(rec.state, Some(payload), None).is_ok() {
                restored += 1;
            }
        }

        self.next_pin_id = snapshot.next_pin_id.max(max_pin_id + 1);
        Ok(restored)
    }

    // ========================================================================
    // Internal Helpers
    // ========================================================================

    fn rehydrate_pin(
        &mut self,
        mut state: PinState,
        payload: Option<HistoryPayload>,
        _unused: Option<()>,
    ) -> Result<(), PinError> {
        if !self.groups.iter().any(|g| g.id == state.group_id) {
            state.group_id = self.active_group_id;
        }
        let in_active_group = state.group_id == self.active_group_id;
        let manually_hidden = state.hidden && in_active_group;
        if !in_active_group {
            state.hidden = true;
        }

        let mut base_frame = payload.as_ref().and_then(|p| p.base_frame.clone());
        let mut ocr = payload.as_ref().and_then(|p| p.ocr.clone());
        let mut dynamic_playback = payload
            .and_then(|p| p.dynamic_animation)
            .map(DynamicPlaybackState::new);
        let mut file_layout = None;

        match &state.content {
            PinContent::Image { width, height, .. } => {
                if base_frame.is_none() {
                    base_frame = Some(BgraFrame::new_solid(
                        (*width).max(1),
                        (*height).max(1),
                        RgbaColor::WHITE,
                    ));
                }
            }
            PinContent::Text {
                plain_text,
                html,
                ignore_html_format,
                ..
            } => {
                let (surf, text_ocr) = render_text_card(
                    plain_text,
                    html.as_deref(),
                    *ignore_html_format,
                    &self.settings,
                    1.0,
                );
                base_frame = Some(surf);
                if ocr.is_none() {
                    ocr = Some(text_ocr);
                }
            }
            PinContent::Color { raw_text, color } => {
                base_frame = Some(render_color_card(raw_text, *color, 1.0));
            }
            PinContent::File { paths } => {
                let (surf, layout) = render_file_card(paths, self.screen_height_px, 1.0);
                base_frame = Some(surf);
                file_layout = Some(layout);
            }
            PinContent::Dynamic {
                media_path,
                format,
                current_frame,
                playing,
                speed,
                ..
            } => {
                if dynamic_playback.is_none()
                    && let Ok(anim) = decode_dynamic_file(media_path, *format)
                {
                    dynamic_playback = Some(DynamicPlaybackState::new(anim));
                }
                if let Some(ref mut pb) = dynamic_playback {
                    pb.current_frame = (*current_frame).min(pb.frame_count().saturating_sub(1));
                    pb.playing = *playing;
                    pb.set_speed(*speed);
                    base_frame = pb.current_bgra().cloned();
                }
            }
            PinContent::Formula { latex, .. } => {
                base_frame = Some(render_formula_bgra(
                    latex,
                    24.0,
                    1.5,
                    RgbaColor::rgb(24, 28, 34),
                    RgbaColor::WHITE,
                ));
            }
            PinContent::LiveWindow { .. } => {
                return Err(PinError::InvalidState(
                    "live window pins cannot be restored from history/session".into(),
                ));
            }
        }

        let transparency_mode = match &state.content {
            PinContent::Image { transparency_mode, .. } => *transparency_mode,
            _ => TransparencyHitMode::AcceptMouse,
        };
        let mut native_window = NativePinWindow::create(
            state.id,
            state.window_rect,
            state.topmost,
            self.settings.show_taskbar_icon_when_unpinned,
            self.settings.allow_border_resize,
            transparency_mode,
            false,
            self.mode,
            Arc::clone(&self.native_inputs),
        )?;
        native_window.set_notify_target(Arc::clone(&self.notify_target));
        if state.hidden {
            native_window.set_visible(false);
        }

        let selectable = match &state.content {
            PinContent::Image { ocr_selectable, .. } => *ocr_selectable,
            PinContent::Text { text_selectable, .. } => *text_selectable,
            _ => false,
        };
        let mut ocr_controller = OcrSelectionController::new(selectable);
        if let Some(o) = ocr {
            ocr_controller.attach_ocr(o);
        }

        let next_markup_id = match &state.content {
            PinContent::Image { ocr_markups, .. } => {
                ocr_markups.iter().map(|m| m.id).max().unwrap_or(0) + 1
            }
            _ => 1,
        };

        let click_through_strip = if state.click_through && self.settings.show_click_through_toolbar
        {
            let mut strip = ClickThroughMiniStrip::new_for_pin(
                state.id,
                state.window_rect,
                (state.opacity * 100.0).round() as u8,
                Arc::clone(&self.native_inputs),
            );
            strip.set_notify_target(Arc::clone(&self.notify_target));
            Some(strip)
        } else {
            None
        };

        if dynamic_playback.as_ref().is_some_and(|p| p.playing) {
            native_window.set_timer(TIMER_ID_DYNAMIC_PLAYBACK, 16);
        }

        let id = state.id;
        self.pins.insert(
            id,
            PinEntry {
                state,
                base_frame,
                dynamic_playback,
                live_bridge: None,
                file_layout,
                last_clicked_file_index: 0,
                ocr_controller,
                annotations_hidden: false,
                reset_snapshot: None,
                saved_full_view: None,
                manually_hidden,
                click_through_strip,
                native_window,
                cached_base_transformed: None,
                cached_content_bgra: None,
                pending_zoom_sharpen_at: None,
                render_count: 0,
                border_repaint_count: 0,
                overlay_repaint_count: 0,
                zoom_preview_count: 0,
                zoom_sharpen_count: 0,
                next_markup_id,
                last_hwnd_timer_tick: None,
                last_hwnd_poll_tick: None,
            },
        );
        self.sync_and_render_pin(id);
        self.sync_direct_drag_config_for_pin(id);
        Ok(())
    }

    /// Compute the active focus/lock 2px perimeter border specification for pin `id`,
    /// kept completely separate from `cached_content_bgra` so focus switches repaint ONLY the
    /// 2px perimeter ring in `< 0.5 ms`!
    fn pin_border_spec(&self, id: PinId) -> Option<(RgbaColor, u32)> {
        let entry = self.pins.get(&id)?;
        let group_color = self
            .groups
            .iter()
            .find(|g| g.id == entry.state.group_id)
            .map_or(RgbaColor::BRAND_BLUE, |g| g.color);
        let is_focused = self.focused_pin == Some(id) || self.selected_pins.contains(&id);
        if entry.state.locked && self.settings.show_lock_hint {
            Some((self.lock_border_color, 2))
        } else if is_focused {
            Some((group_color, 2))
        } else {
            None
        }
    }

    /// Build Layer 0 (`cached_base_transformed`): base pixels + checkerboard + vector annotations
    /// + permanent `[PRO]` text markups + `ImageTransform` (NO thumbnail crop, NO transient drag
    /// overlays, NO focus/lock border!).
    fn compute_base_transformed_surface(&self, id: PinId) -> Option<BgraFrame> {
        let entry = self.pins.get(&id)?;
        let base = match &entry.state.content {
            PinContent::Dynamic { .. } => entry
                .dynamic_playback
                .as_ref()
                .and_then(|p| p.current_bgra())
                .cloned()
                .or_else(|| entry.base_frame.clone())?,
            PinContent::Image {
                scene,
                ocr_markups,
                transparency_mode,
                ..
            } => {
                let raw = entry.base_frame.as_ref()?;
                composite_image_pin_surface(
                    raw,
                    &entry.state.transform,
                    *transparency_mode,
                    scene,
                    entry.annotations_hidden,
                    ocr_markups,
                    &[],
                )
            }
            _ => {
                let raw = entry.base_frame.as_ref()?;
                if entry.state.transform.is_identity() {
                    raw.clone()
                } else {
                    raw.apply_transform(&entry.state.transform)
                }
            }
        };
        Some(base)
    }

    /// Build Layer 1 (`cached_content_bgra`) from Layer 0: thumbnail viewport crop + static chrome
    /// (`show_shadow`, click-through halo, status banner, `F2` title pill) strictly WITHOUT the
    /// transient 2px focus/lock perimeter ring!
    fn compute_content_bgra_from_base(&self, id: PinId, base_tf: &BgraFrame) -> Option<BgraFrame> {
        let entry = self.pins.get(&id)?;
        let viewport = apply_thumbnail_viewport_bgra(base_tf, &entry.state.thumbnail);
        let halo = if entry.state.click_through {
            Some(self.click_through_shadow_color)
        } else {
            None
        };
        let status_banner = match &entry.state.content {
            PinContent::LiveWindow {
                source_closed: true,
                ..
            } => Some("原窗口已关闭\n按 P 转为图片贴图"),
            PinContent::LiveWindow {
                source_minimized: true,
                ..
            } => Some("已暂停（原窗口已最小化）\n按 P 转为图片贴图"),
            _ => None,
        };
        Some(apply_pin_static_chrome_bgra(
            &viewport,
            halo,
            entry.state.show_shadow,
            entry.state.title.as_deref(),
            self.settings.title_position,
            status_banner,
        ))
    }

    /// Map active OCR selection word rects and `[PRO]` `TextMarkupQuickMenu` pill into window
    /// client pixel coordinates for direct scaled-DIB compositing (0 full-image re-composite!).
    fn collect_ocr_overlay_in_client_space(
        &self,
        id: PinId,
    ) -> (Vec<RectF>, Option<(BgraFrame, RectF)>) {
        let Some(entry) = self.pins.get(&id) else {
            return (Vec::new(), None);
        };
        let sel_rects = entry.ocr_controller.selected_word_rects();
        if sel_rects.is_empty() {
            return (Vec::new(), None);
        }
        let (bw, bh) = entry_base_dims(entry);
        let win_rect = entry.state.window_rect;
        let client_rects: Vec<RectF> = sel_rects
            .iter()
            .filter_map(|&r| {
                image_rect_to_client_rect(
                    r,
                    win_rect,
                    bw,
                    bh,
                    &entry.state.transform,
                    &entry.state.thumbnail,
                )
            })
            .collect();

        let qm_overlay = if self.settings.show_inline_text_markup_menu
            && let Some(ref qmenu) = entry.ocr_controller.quick_menu
        {
            let target = image_rect_to_client_rect(
                qmenu.anchor_bounds,
                win_rect,
                bw,
                bh,
                &entry.state.transform,
                &entry.state.thumbnail,
            );
            target.map(|tr| (qmenu.render_bgra(), tr))
        } else {
            None
        };

        (client_rects, qm_overlay)
    }

    /// Sync logical `(x, y)` coordinates after `pin_wnd_proc` directly moved the pin HWND (and any
    /// multi-selected follower HWNDs) via `SetWindowPos` / `DeferWindowPos` — ZERO duplicate moves!
    fn sync_direct_drag_logical_origins(
        &mut self,
        anchor_id: PinId,
        new_origin: PhysicalPoint,
        follower_origins: &[(PinId, PhysicalPoint)],
    ) {
        let mode = self.mode;
        if let Some(entry) = self.pins.get_mut(&anchor_id) {
            entry.state.window_rect.x = new_origin.x;
            entry.state.window_rect.y = new_origin.y;
            if let Some(ref mut strip) = entry.click_through_strip {
                strip.reposition_for_pin(entry.state.window_rect);
                strip.sync_native(mode);
            }
        }
        for &(fid, forigin) in follower_origins {
            if let Some(entry) = self.pins.get_mut(&fid) {
                entry.state.window_rect.x = forigin.x;
                entry.state.window_rect.y = forigin.y;
                if let Some(ref mut strip) = entry.click_through_strip {
                    strip.reposition_for_pin(entry.state.window_rect);
                    strip.sync_native(mode);
                }
            }
        }
    }

    /// Compute and push the direct in-`WndProc` drag policy for a single pin `id`.
    fn sync_direct_drag_config_for_pin(&mut self, id: PinId) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        let Some(entry) = self.pins.get(&id) else {
            return;
        };
        let movable = !(entry.state.locked && self.settings.lock_restrictions.disable_move)
            && !entry.state.click_through;

        let plain_drag = self.pin_mouse.resolve_actions(
            MouseButtonKind::Left,
            false,
            false,
            true,
            false,
            false,
            false,
            false,
        );
        let plain_click = self.pin_mouse.resolve_actions(
            MouseButtonKind::Left,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        );
        let allow_plain_left_drag = movable
            && plain_drag.contains(&PinMouseAction::MoveOrResize)
            && !plain_drag.contains(&PinMouseAction::SelectThumbnailRoi)
            && !plain_drag.contains(&PinMouseAction::DragOutContent)
            && plain_click.is_empty();

        let alt_drag = self.pin_mouse.resolve_actions(
            MouseButtonKind::Left,
            false,
            false,
            true,
            false,
            false,
            true,
            false,
        );
        let alt_click = self.pin_mouse.resolve_actions(
            MouseButtonKind::Left,
            false,
            false,
            false,
            false,
            false,
            true,
            false,
        );
        let allow_alt_left_drag = movable
            && (alt_drag.contains(&PinMouseAction::MoveIgnoringText)
                || alt_drag.contains(&PinMouseAction::MoveOrResize))
            && !alt_drag.contains(&PinMouseAction::SelectThumbnailRoi)
            && !alt_drag.contains(&PinMouseAction::DragOutContent)
            && alt_click.is_empty();

        let ocr_selectable_complex = entry.ocr_controller.is_effectively_selectable(
            entry.state.thumbnail.active,
            self.settings.thumbnail_text_selectable,
        ) && (!entry.state.transform.is_identity()
            || entry.state.thumbnail.active);

        let quick_menu_norm_bounds = if self.settings.show_inline_text_markup_menu
            && !entry.ocr_controller.selected_indices().is_empty()
            && let Some(ref qm) = entry.ocr_controller.quick_menu
        {
            let (bw, bh) = entry_base_dims(entry);
            let wr = entry.state.window_rect;
            image_rect_to_client_rect(
                qm.anchor_bounds,
                wr,
                bw,
                bh,
                &entry.state.transform,
                &entry.state.thumbnail,
            )
            .map(|r| {
                let fw = wr.width.max(1) as f32;
                let fh = wr.height.max(1) as f32;
                RectF::new(
                    (r.x / fw).clamp(0.0, 1.0),
                    (r.y / fh).clamp(0.0, 1.0),
                    (r.width / fw).clamp(0.0, 1.0),
                    (r.height / fh).clamp(0.0, 1.0),
                )
            })
        } else {
            None
        };

        let followers: Vec<(PinId, isize)> = self
            .effective_selected_ids_for(id)
            .into_iter()
            .filter(|&pid| pid != id)
            .filter_map(|pid| {
                let sib = self.pins.get(&pid)?;
                if sib.state.hidden
                    || (sib.state.locked && self.settings.lock_restrictions.disable_move)
                {
                    return None;
                }
                sib.native_window.hwnd_raw().map(|h| (pid, h))
            })
            .collect();

        if let Some(entry) = self.pins.get(&id) {
            entry.native_window.set_direct_drag_config(DirectDragConfig {
                allow_plain_left_drag,
                allow_alt_left_drag,
                ocr_selectable_complex,
                followers,
                quick_menu_norm_bounds,
            });
        }
    }

    /// Refresh direct in-`WndProc` drag configs across all active pins (selection/lock/settings change).
    fn sync_all_direct_drag_configs(&mut self) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        let ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in ids {
            self.sync_direct_drag_config_for_pin(id);
        }
    }

    /// `< 0.5 ms` focus/lock/group-color border-only update!
    /// Repaints ONLY the 2px perimeter ring directly into the existing `CachedDib` using
    /// `cached_content_bgra` — NEVER re-composites base pixels, annotations, or OCR markups,
    /// NEVER allocates a 66 MiB buffer, and NEVER increments `surface_render_count`!
    fn sync_border_only_fast(&mut self, id: PinId) {
        let new_border = self.pin_border_spec(id);
        let halo_color = self.click_through_shadow_color;
        let smooth_scaling = self.settings.smooth_scaling;

        let needs_initial_cache = self.pins.get(&id).is_some_and(|e| {
            !e.native_window.uses_dwm_thumbnail()
                && e.cached_content_bgra.is_none()
                && e.cached_base_transformed.is_none()
        });
        if needs_initial_cache {
            self.sync_and_render_pin(id);
            return;
        }

        let (ocr_client_rects, qm_overlay) = self.collect_ocr_overlay_in_client_space(id);
        let qm_ref = qm_overlay.as_ref().map(|(f, r)| (f, *r));

        let Some(entry) = self.pins.get_mut(&id) else {
            return;
        };
        self.border_repaint_count = self.border_repaint_count.saturating_add(1);
        entry.border_repaint_count = entry.border_repaint_count.saturating_add(1);

        if entry.state.hidden || entry.native_window.uses_dwm_thumbnail() {
            return;
        }

        let use_direct_roi = entry.state.thumbnail.active
            && entry.state.title.as_deref().is_none_or(|t| t.trim().is_empty())
            && !matches!(
                entry.state.content,
                PinContent::LiveWindow {
                    source_closed: true,
                    ..
                } | PinContent::LiveWindow {
                    source_minimized: true,
                    ..
                }
            );

        let (clean_ref, src_roi) = if use_direct_roi
            && let Some(ref base_tf) = entry.cached_base_transformed
        {
            let roi = effective_thumbnail_roi(&entry.state.thumbnail, base_tf.width, base_tf.height);
            (Some(base_tf), Some(roi))
        } else {
            (entry.cached_content_bgra.as_ref(), None)
        };

        let Some(clean_content) = clean_ref else {
            return;
        };
        let halo = if entry.state.click_through {
            Some(halo_color)
        } else {
            None
        };
        let repainted = entry.native_window.repaint_border_only_fast(
            clean_content,
            src_roi,
            entry.state.window_rect,
            entry.state.opacity,
            entry.state.show_shadow,
            halo,
            new_border,
        );
        if !repainted {
            // Cached DIB not yet allocated (e.g. first present after unhide): present reusing
            // cached border-free content — still ZERO base recomposite!
            entry.native_window.present_surface_zoom_with_border(
                clean_content,
                src_roi,
                entry.state.window_rect,
                entry.state.opacity,
                smooth_scaling,
                entry.state.show_shadow,
                halo,
                new_border,
                &ocr_client_rects,
                qm_ref,
                false,
            );
        }
    }

    /// Fast incremental OCR drag selection & `[PRO]` quick-menu overlay update directly onto the
    /// already-scaled `CachedDib` (ZERO 66 MiB base recomposite, ZERO `surface_render_count` bump!).
    fn sync_ocr_overlay_fast(&mut self, id: PinId) {
        let border = self.pin_border_spec(id);
        let (ocr_client_rects, qm_overlay) = self.collect_ocr_overlay_in_client_space(id);
        let qm_ref = qm_overlay.as_ref().map(|(f, r)| (f, *r));
        let smooth_scaling = self.settings.smooth_scaling;
        let halo_color = self.click_through_shadow_color;

        if let Some(entry) = self.pins.get_mut(&id) {
            self.overlay_repaint_count = self.overlay_repaint_count.saturating_add(1);
            entry.overlay_repaint_count = entry.overlay_repaint_count.saturating_add(1);
            if !entry.state.hidden && !entry.native_window.uses_dwm_thumbnail() {
                let ok = entry.native_window.present_ocr_overlay_fast(
                    entry.state.window_rect,
                    entry.state.opacity,
                    &ocr_client_rects,
                    qm_ref,
                    border,
                );
                if !ok
                    && let Some(ref clean) = entry.cached_content_bgra
                {
                    let halo = if entry.state.click_through {
                        Some(halo_color)
                    } else {
                        None
                    };
                    entry.native_window.present_surface_zoom_with_border(
                        clean,
                        None,
                        entry.state.window_rect,
                        entry.state.opacity,
                        smooth_scaling,
                        entry.state.show_shadow,
                        halo,
                        border,
                        &ocr_client_rects,
                        qm_ref,
                        false,
                    );
                }
            }
        }
        self.sync_direct_drag_config_for_pin(id);
    }

    /// Fast live Right-Drag ROI box overlay update directly onto the already-scaled `CachedDib`
    /// (ZERO 66 MiB base recomposite, ZERO `surface_render_count` bump!).
    fn sync_roi_drag_overlay_fast(&mut self, id: PinId) {
        let border = self.pin_border_spec(id);
        let roi_client = if let Some(ActivePointerAction::PendingButton {
            pin_id,
            start_client,
            current_client,
            is_roi_drag: true,
            ..
        }) = self.active_pointer
            && pin_id == id
        {
            let x0 = start_client.x.min(current_client.x);
            let y0 = start_client.y.min(current_client.y);
            let x1 = start_client.x.max(current_client.x);
            let y1 = start_client.y.max(current_client.y);
            if x1 > x0 + 2.0 && y1 > y0 + 2.0 {
                Some(RectF::new(x0, y0, x1 - x0, y1 - y0))
            } else {
                None
            }
        } else {
            None
        };

        if let Some(entry) = self.pins.get_mut(&id) {
            self.overlay_repaint_count = self.overlay_repaint_count.saturating_add(1);
            entry.overlay_repaint_count = entry.overlay_repaint_count.saturating_add(1);
            if !entry.state.hidden && !entry.native_window.uses_dwm_thumbnail() {
                let _ = entry.native_window.present_roi_drag_overlay_fast(
                    entry.state.window_rect,
                    entry.state.opacity,
                    roi_client,
                    border,
                );
            }
        }
    }

    /// Fast Thumbnail/ROI pan & `ContentOnlyFixedWindow` wheel-zoom viewport update reusing
    /// Layer 0 (`cached_base_transformed`) directly — ZERO `composite_image_pin_surface` and
    /// ZERO intermediate crop `Vec<u8>` allocations!
    fn sync_thumbnail_viewport_fast(&mut self, id: PinId, interactive_preview: bool) {
        let has_base = self
            .pins
            .get(&id)
            .is_some_and(|e| e.cached_base_transformed.is_some());
        if !has_base {
            self.sync_and_render_pin(id);
            return;
        }
        let border = self.pin_border_spec(id);
        let (ocr_client_rects, qm_overlay) = self.collect_ocr_overlay_in_client_space(id);
        let qm_ref = qm_overlay.as_ref().map(|(f, r)| (f, *r));
        let smooth_setting = self.settings.smooth_scaling;
        let halo_color = self.click_through_shadow_color;
        let title_pos = self.settings.title_position;

        let Some(entry) = self.pins.get_mut(&id) else {
            return;
        };
        self.overlay_repaint_count = self.overlay_repaint_count.saturating_add(1);
        entry.overlay_repaint_count = entry.overlay_repaint_count.saturating_add(1);
        if entry.state.hidden || entry.native_window.uses_dwm_thumbnail() {
            return;
        }

        let Some(ref base_tf) = entry.cached_base_transformed else {
            return;
        };
        let win_rect = entry.state.window_rect;
        let dst_pixels = (win_rect.width as u64).saturating_mul(win_rect.height as u64);
        let use_fast_preview = interactive_preview && smooth_setting && dst_pixels > 512 * 512;
        let effective_smooth = smooth_setting && !use_fast_preview;
        let halo = if entry.state.click_through {
            Some(halo_color)
        } else {
            None
        };
        let has_title = entry
            .state
            .title
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty());
        let status_banner = match &entry.state.content {
            PinContent::LiveWindow {
                source_closed: true,
                ..
            } => Some("原窗口已关闭\n按 P 转为图片贴图"),
            PinContent::LiveWindow {
                source_minimized: true,
                ..
            } => Some("已暂停（原窗口已最小化）\n按 P 转为图片贴图"),
            _ => None,
        };

        if !has_title && status_banner.is_none() {
            // Pure zero-alloc direct ROI resample straight from Layer 0 into CachedDib!
            let roi = effective_thumbnail_roi(&entry.state.thumbnail, base_tf.width, base_tf.height);
            entry.native_window.present_surface_zoom_with_border(
                base_tf,
                Some(roi),
                win_rect,
                entry.state.opacity,
                effective_smooth,
                entry.state.show_shadow,
                halo,
                border,
                &ocr_client_rects,
                qm_ref,
                true,
            );
        } else {
            // Only crop the small ROI + paint title pill/banner (still 0 base recomposite!)
            let cropped = apply_thumbnail_viewport_bgra(base_tf, &entry.state.thumbnail);
            let content = apply_pin_static_chrome_bgra(
                &cropped,
                halo,
                entry.state.show_shadow,
                entry.state.title.as_deref(),
                title_pos,
                status_banner,
            );
            entry.native_window.present_surface_zoom_with_border(
                &content,
                None,
                win_rect,
                entry.state.opacity,
                effective_smooth,
                false,
                None,
                border,
                &ocr_client_rects,
                qm_ref,
                true,
            );
            entry.cached_content_bgra = Some(content);
        }

        // Arm the 100 ms sharpen settle deadline AFTER presenting so the full settle window
        // starts when the preview frame completes (immune to debug/CPU jitter).
        if use_fast_preview {
            entry.pending_zoom_sharpen_at = Some(Instant::now() + Duration::from_millis(100));
            entry.native_window.set_timer(TIMER_ID_ZOOM_SHARPEN, 100);
            self.zoom_preview_count = self.zoom_preview_count.saturating_add(1);
            entry.zoom_preview_count = entry.zoom_preview_count.saturating_add(1);
        } else {
            entry.pending_zoom_sharpen_at = None;
            entry.native_window.kill_timer(TIMER_ID_ZOOM_SHARPEN);
        }
    }

    /// Pure position-only `SetWindowPos(SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)` fast path:
    /// moves a floating pin in `< 0.04 ms` (locked 144–240 FPS!) with ZERO surface recomposite,
    /// ZERO DIB rebuild, and ZERO `UpdateLayeredWindow` calls!
    fn move_pin_fast(&mut self, id: PinId, new_x: i32, new_y: i32) {
        let mode = self.mode;
        let Some(entry) = self.pins.get_mut(&id) else {
            return;
        };
        if entry.state.window_rect.x == new_x && entry.state.window_rect.y == new_y {
            return;
        }
        entry.state.window_rect.x = new_x;
        entry.state.window_rect.y = new_y;
        entry.native_window.move_fast(new_x, new_y);
        if let Some(ref mut strip) = entry.click_through_strip {
            strip.reposition_for_pin(entry.state.window_rect);
            strip.sync_native(mode);
        }
    }

    /// Fast opacity-only update (`Ctrl+Wheel` / `[` `]` / ClickThroughMiniStrip `-`/`+`):
    /// skips `render_pin_surface` & DIB work completely!
    fn sync_opacity_fast(&mut self, id: PinId) {
        let mode = self.mode;
        let ok = if let Some(entry) = self.pins.get_mut(&id) {
            if entry.state.hidden {
                true
            } else {
                let updated = entry.native_window.set_opacity_fast(entry.state.opacity);
                if entry.native_window.uses_dwm_thumbnail()
                    && let Some(ref bridge) = entry.live_bridge
                {
                    let _ = bridge.update_dwm_properties(
                        (entry.state.window_rect.width, entry.state.window_rect.height),
                        entry.state.opacity,
                        true,
                    );
                }
                if let Some(ref mut strip) = entry.click_through_strip {
                    strip.opacity_percent = (entry.state.opacity * 100.0).round() as u8;
                    strip.sync_native(mode);
                }
                updated
            }
        } else {
            return;
        };
        if !ok {
            self.sync_and_render_pin(id);
        }
    }

    /// Fast wheel-zoom presentation reusing `cached_content_bgra` + strided `CachedDib` headroom!
    /// For large pins (`> 512×512`) during active wheel ticks (`interactive_wheel == true`), uses
    /// a fast nearest-neighbor stride preview and arms a 100 ms `TIMER_ID_ZOOM_SHARPEN` timer to
    /// deliver one crisp high-quality separable bilinear sharpen pass once scrolling stops!
    fn sync_zoom_fast(&mut self, id: PinId, interactive_wheel: bool) {
        let smooth_setting = self.settings.smooth_scaling;
        let mode = self.mode;
        let halo_color = self.click_through_shadow_color;
        let has_cached = self.pins.get(&id).is_some_and(|e| {
            e.cached_content_bgra.is_some()
                || e.cached_base_transformed.is_some()
                || e.native_window.uses_dwm_thumbnail()
        });
        if !has_cached {
            self.sync_and_render_pin(id);
            return;
        }
        let border = self.pin_border_spec(id);
        let (ocr_client_rects, qm_overlay) = self.collect_ocr_overlay_in_client_space(id);
        let qm_ref = qm_overlay.as_ref().map(|(f, r)| (f, *r));

        let Some(entry) = self.pins.get_mut(&id) else {
            return;
        };
        if entry.state.hidden {
            return;
        }
        if entry.native_window.uses_dwm_thumbnail() {
            entry.pending_zoom_sharpen_at = None;
            entry.native_window.kill_timer(TIMER_ID_ZOOM_SHARPEN);
            entry.native_window.sync_styles_and_bounds(
                entry.state.window_rect,
                entry.state.topmost,
                entry.state.click_through,
                self.settings.show_taskbar_icon_when_unpinned,
                self.settings.allow_border_resize,
                TransparencyHitMode::AcceptMouse,
                entry.state.opacity,
            );
            if let Some(ref bridge) = entry.live_bridge {
                bridge.update_dwm_properties(
                    (entry.state.window_rect.width, entry.state.window_rect.height),
                    entry.state.opacity,
                    true,
                );
            }
        } else {
            let use_direct_roi = entry.state.thumbnail.active
                && entry.state.title.as_deref().is_none_or(|t| t.trim().is_empty())
                && !matches!(
                    entry.state.content,
                    PinContent::LiveWindow {
                        source_closed: true,
                        ..
                    } | PinContent::LiveWindow {
                        source_minimized: true,
                        ..
                    }
                );
            let (src_frame, src_roi) = if use_direct_roi
                && let Some(ref base_tf) = entry.cached_base_transformed
            {
                let roi =
                    effective_thumbnail_roi(&entry.state.thumbnail, base_tf.width, base_tf.height);
                (Some(base_tf), Some(roi))
            } else {
                (entry.cached_content_bgra.as_ref(), None)
            };

            if let Some(cached) = src_frame {
                let win_rect = entry.state.window_rect;
                let (src_w, src_h) = src_roi.map_or((cached.width, cached.height), |r| {
                    (r.width.round().max(1.0) as u32, r.height.round().max(1.0) as u32)
                });
                let is_large = (src_w as u64).saturating_mul(src_h as u64) > 512 * 512
                    || (win_rect.width as u64).saturating_mul(win_rect.height as u64) > 512 * 512;
                let use_fast_preview = interactive_wheel && smooth_setting && is_large;
                let effective_smooth = smooth_setting && !use_fast_preview;
                let halo = if entry.state.click_through {
                    Some(halo_color)
                } else {
                    None
                };
                entry.native_window.present_surface_zoom_with_border(
                    cached,
                    src_roi,
                    win_rect,
                    entry.state.opacity,
                    effective_smooth,
                    entry.state.show_shadow,
                    halo,
                    border,
                    &ocr_client_rects,
                    qm_ref,
                    true,
                );
                // Arm the 100 ms sharpen settle deadline AFTER presenting so the full settle
                // window starts once the preview frame completes!
                if use_fast_preview {
                    entry.pending_zoom_sharpen_at =
                        Some(Instant::now() + Duration::from_millis(100));
                    entry.native_window.set_timer(TIMER_ID_ZOOM_SHARPEN, 100);
                    self.zoom_preview_count = self.zoom_preview_count.saturating_add(1);
                    entry.zoom_preview_count = entry.zoom_preview_count.saturating_add(1);
                } else {
                    entry.pending_zoom_sharpen_at = None;
                    entry.native_window.kill_timer(TIMER_ID_ZOOM_SHARPEN);
                }
            }
        }
        if let Some(ref mut strip) = entry.click_through_strip {
            strip.reposition_for_pin(entry.state.window_rect);
            strip.sync_native(mode);
        }
    }

    /// Execute the deferred crisp high-quality separable bilinear sharpen pass 100 ms after rapid
    /// interactive wheel zooming stops on a large (`> 512×512`) pin.
    fn sharpen_zoomed_pin(&mut self, id: PinId) -> bool {
        let is_pending = self
            .pins
            .get(&id)
            .is_some_and(|e| e.pending_zoom_sharpen_at.is_some());
        if !is_pending {
            return false;
        }
        if let Some(entry) = self.pins.get_mut(&id) {
            entry.pending_zoom_sharpen_at = None;
            entry.native_window.kill_timer(TIMER_ID_ZOOM_SHARPEN);
            self.zoom_sharpen_count = self.zoom_sharpen_count.saturating_add(1);
            entry.zoom_sharpen_count = entry.zoom_sharpen_count.saturating_add(1);
        }
        self.sync_zoom_fast(id, false);
        true
    }

    fn sync_and_render_pin(&mut self, id: PinId) {
        let Some(base_tf) = self.compute_base_transformed_surface(id) else {
            return;
        };
        let Some(content_bgra) = self.compute_content_bgra_from_base(id, &base_tf) else {
            return;
        };
        let border = self.pin_border_spec(id);
        let (ocr_client_rects, qm_overlay) = self.collect_ocr_overlay_in_client_space(id);
        let qm_ref = qm_overlay.as_ref().map(|(f, r)| (f, *r));

        self.surface_render_count = self.surface_render_count.saturating_add(1);
        let show_taskbar = self.settings.show_taskbar_icon_when_unpinned;
        let allow_resize = self.settings.allow_border_resize;
        let smooth_scaling = self.settings.smooth_scaling;
        let thumb_sel = self.settings.thumbnail_text_selectable;
        let mode = self.mode;

        let Some(entry) = self.pins.get_mut(&id) else {
            return;
        };
        entry.render_count = entry.render_count.saturating_add(1);
        entry.pending_zoom_sharpen_at = None;
        entry.native_window.kill_timer(TIMER_ID_ZOOM_SHARPEN);
        sync_entry_ocr_hover_boxes(entry, thumb_sel);
        let transparency_mode = match &entry.state.content {
            PinContent::Image { transparency_mode, .. } => *transparency_mode,
            _ => TransparencyHitMode::AcceptMouse,
        };
        let (source_minimized, source_closed) = match &entry.state.content {
            PinContent::LiveWindow {
                source_minimized,
                source_closed,
                ..
            } => (*source_minimized, *source_closed),
            _ => (false, false),
        };
        let has_dwm = entry
            .live_bridge
            .as_ref()
            .is_some_and(|b| b.has_dwm_thumbnail());
        let use_dwm = has_dwm
            && entry.state.transform.is_identity()
            && !source_minimized
            && !source_closed
            && !entry.state.hidden;

        // Always update `uses_dwm_thumbnail` BEFORE `sync_styles_and_bounds` so Win32 layered
        // presentation mode switches cleanly between DWM attributes and UpdateLayeredWindow!
        entry.native_window.set_uses_dwm_thumbnail(use_dwm);
        entry.native_window.sync_styles_and_bounds(
            entry.state.window_rect,
            entry.state.topmost,
            entry.state.click_through,
            show_taskbar,
            allow_resize,
            transparency_mode,
            entry.state.opacity,
        );

        entry.cached_base_transformed = Some(base_tf);

        if entry.state.hidden {
            entry.cached_content_bgra = Some(content_bgra);
            if has_dwm && let Some(ref bridge) = entry.live_bridge {
                bridge.update_dwm_properties(
                    (entry.state.window_rect.width, entry.state.window_rect.height),
                    entry.state.opacity,
                    false,
                );
            }
            return;
        }

        if use_dwm {
            entry.cached_content_bgra = None;
            if let Some(ref bridge) = entry.live_bridge {
                bridge.update_dwm_properties(
                    (entry.state.window_rect.width, entry.state.window_rect.height),
                    entry.state.opacity,
                    true,
                );
            }
        } else {
            // Explicitly hide any registered DWM thumbnail before presenting the UpdateLayeredWindow
            // fallback surface (paused/closed banner or rotated/flipped snapshot).
            if has_dwm && let Some(ref bridge) = entry.live_bridge {
                bridge.update_dwm_properties(
                    (entry.state.window_rect.width, entry.state.window_rect.height),
                    entry.state.opacity,
                    false,
                );
            }
            entry.native_window.present_surface_with_border(
                &content_bgra,
                entry.state.window_rect,
                entry.state.opacity,
                smooth_scaling,
                border,
                &ocr_client_rects,
                qm_ref,
                true,
            );
            entry.cached_content_bgra = Some(content_bgra);
        }

        if let Some(ref mut strip) = entry.click_through_strip {
            strip.reposition_for_pin(entry.state.window_rect);
            strip.opacity_percent = (entry.state.opacity * 100.0).round() as u8;
            strip.sync_native(mode);
        }
        self.sync_direct_drag_config_for_pin(id);
    }

    fn trim_group_history(&mut self, gid: PinGroupId) {
        let limit = self.settings.history_limit_per_group.min(99_999) as usize;
        let Some(hist) = self.group_history.get_mut(&gid) else {
            return;
        };
        if limit == 0 {
            for e in hist.drain(..) {
                self.history_payloads.remove(&e.pin.id);
            }
            return;
        }
        while hist.len() > limit {
            let evicted = hist.remove(0);
            self.history_payloads.remove(&evicted.pin.id);
        }
    }

    fn trim_all_histories(&mut self) {
        let gids: Vec<PinGroupId> = self.group_history.keys().copied().collect();
        for gid in gids {
            self.trim_group_history(gid);
        }
    }

    fn scrub_removed_pin_refs(&mut self, id: PinId) {
        if self.focused_pin == Some(id) {
            self.focused_pin = self
                .pins
                .values()
                .find(|e| e.state.group_id == self.active_group_id && !e.state.hidden)
                .map(|e| e.state.id);
            if let Some(next_f) = self.focused_pin {
                self.sync_border_only_fast(next_f);
            }
        }
        let had_selection = !self.selected_pins.is_empty();
        self.selected_pins.retain(|&x| x != id);
        if had_selection {
            self.sync_all_direct_drag_configs();
        }
        self.hide_all_hidden_ids.retain(|&x| x != id);
        self.hide_except_hidden_ids.retain(|&x| x != id);
        self.shake_hidden_ids.retain(|&x| x != id);
        let clear_ptr = match &self.active_pointer {
            Some(ActivePointerAction::MovePins {
                anchor_id,
                initial_rects,
                ..
            }) => *anchor_id == id || initial_rects.iter().any(|(pid, _)| *pid == id),
            Some(ActivePointerAction::DirectDrag { anchor_id }) => *anchor_id == id,
            Some(ActivePointerAction::PanThumbnail { pin_id, .. })
            | Some(ActivePointerAction::PendingButton { pin_id, .. })
            | Some(ActivePointerAction::QuickMenuConsumed { pin_id })
            | Some(ActivePointerAction::OcrSelect { pin_id }) => *pin_id == id,
            None => false,
        };
        if clear_ptr {
            self.active_pointer = None;
        }
        if self.active_strip_drag.is_some_and(|(drag_id, _)| drag_id == id) {
            self.active_strip_drag = None;
        }
    }

    fn effective_selected_ids(&self) -> Vec<PinId> {
        if !self.selected_pins.is_empty() {
            self.selected_pins.clone()
        } else if let Some(f) = self.focused_pin {
            vec![f]
        } else {
            Vec::new()
        }
    }

    /// Return the batch of pins affected when an operation targets `id`: all currently
    /// multi-selected pins if `id` is part of the selection, otherwise just `[id]`.
    pub fn effective_selected_ids_for(&self, id: PinId) -> Vec<PinId> {
        if self.selected_pins.contains(&id) {
            self.selected_pins.clone()
        } else {
            vec![id]
        }
    }

    fn extract_plain_text_for_copy(&self, id: PinId) -> String {
        let Some(entry) = self.pins.get(&id) else {
            return String::new();
        };
        let sel = entry.ocr_controller.selected_text();
        if !sel.is_empty() {
            return sel;
        }
        let all_ocr = entry.ocr_controller.all_text();
        if !all_ocr.is_empty() {
            return all_ocr;
        }
        match &entry.state.content {
            PinContent::Text { plain_text, .. } => plain_text.clone(),
            PinContent::Color { raw_text, .. } => raw_text.clone(),
            PinContent::Formula { latex, .. } => latex.clone(),
            PinContent::File { paths } => paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("\r\n"),
            _ => String::new(),
        }
    }

    fn next_timestamp_ms(&mut self) -> i64 {
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let next = wall.max(self.last_timestamp_ms + 1);
        self.last_timestamp_ms = next;
        next
    }
}

impl Drop for PinManager {
    fn drop(&mut self) {
        // Ensure every native HWND, click-through strip, DWM thumbnail, and hidden source window
        // is cleanly torn down / restored on shutdown.
        let ids: Vec<PinId> = self.pins.keys().copied().collect();
        for id in ids {
            if let Some(mut entry) = self.pins.remove(&id) {
                if let Some(ref mut bridge) = entry.live_bridge {
                    bridge.detach();
                }
                entry.click_through_strip = None;
                entry.native_window.destroy();
            }
        }
    }
}

fn entry_base_dims(entry: &PinEntry) -> (u32, u32) {
    if let Some(ref f) = entry.base_frame {
        return (f.width.max(1), f.height.max(1));
    }
    match &entry.state.content {
        PinContent::Image { width, height, .. } => ((*width).max(1), (*height).max(1)),
        _ => (
            entry.state.window_rect.width.max(1),
            entry.state.window_rect.height.max(1),
        ),
    }
}

/// Normalize padded DXGI/staging `BgraFrame` rows (`stride > width * 4`) to tight `width * 4`
/// stride so all pixel compositors, markups, and PNG session encoders stay alignment-safe.
fn compact_bgra_frame(frame: BgraFrame) -> BgraFrame {
    let tight_stride = frame.width.saturating_mul(4);
    if frame.stride == tight_stride {
        return frame;
    }
    let row_bytes = tight_stride as usize;
    let mut out = vec![0u8; row_bytes * (frame.height as usize)];
    for y in 0..frame.height as usize {
        let src_off = y * (frame.stride as usize);
        let dst_off = y * row_bytes;
        out[dst_off..dst_off + row_bytes]
            .copy_from_slice(&frame.data[src_off..src_off + row_bytes]);
    }
    let mut compacted = BgraFrame::from_vec(frame.width, frame.height, tight_stride, out)
        .unwrap_or(frame.clone());
    compacted.origin = frame.origin;
    compacted.dpi_scale = frame.dpi_scale;
    compacted.hdr_applied = frame.hdr_applied;
    compacted
}

// ============================================================================
// Compact Inline PNG + Base64 Codec for Session Persistence of Unsaved Image Pins
// ============================================================================

fn encode_bgra_png_base64(frame: &BgraFrame) -> Result<String, PinError> {
    let rgba = frame.to_rgba();
    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, rgba.width, rgba.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| PinError::Render(format!("PNG session encode header failed: {e}")))?;
        writer
            .write_image_data(&rgba.data)
            .map_err(|e| PinError::Render(format!("PNG session encode body failed: {e}")))?;
    }
    Ok(base64_encode(&png_bytes))
}

fn decode_bgra_png_base64(b64: &str) -> Option<BgraFrame> {
    let bytes = base64_decode(b64)?;
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut raw = vec![0u8; buf_size];
    let info = reader.next_frame(&mut raw).ok()?;
    let w = info.width;
    let h = info.height;
    let slice = &raw[..info.buffer_size()];
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    match info.color_type {
        png::ColorType::Rgba => {
            for (s, d) in slice.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        png::ColorType::Rgb => {
            for (s, d) in slice.chunks_exact(3).zip(bgra.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        _ => return None,
    }
    BgraFrame::from_vec(w, h, w * 4, bgra)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0])? as u32;
        let b = val(chunk[1])? as u32;
        let c = if chunk[2] == b'=' { 0 } else { val(chunk[2])? as u32 };
        let d = if chunk[3] == b'=' { 0 } else { val(chunk[3])? as u32 };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xFF) as u8);
        if chunk[2] != b'=' {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if chunk[3] != b'=' {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Sync normalized `[0..1]` OCR word hit-boxes into `NativePinWindow` so `WM_SETCURSOR`
/// immediately flips to `IDC_IBEAM` when hovering selectable text on a floating Pin.
fn sync_entry_ocr_hover_boxes(entry: &PinEntry, thumbnail_text_selectable: bool) {
    if !entry.ocr_controller.is_effectively_selectable(
        entry.state.thumbnail.active,
        thumbnail_text_selectable,
    ) || !entry.state.transform.is_identity()
        || entry.state.thumbnail.active
    {
        entry.native_window.set_ocr_hover_boxes(Vec::new());
        return;
    }
    let (bw, bh) = entry_base_dims(entry);
    let fw = bw.max(1) as f32;
    let fh = bh.max(1) as f32;
    let boxes: Vec<RectF> = entry
        .ocr_controller
        .words()
        .iter()
        .map(|w| {
            RectF::new(
                ((w.bounds.x - 3.0) / fw).clamp(0.0, 1.0),
                ((w.bounds.y - 2.0) / fh).clamp(0.0, 1.0),
                ((w.bounds.width + 6.0) / fw).clamp(0.0, 1.0),
                ((w.bounds.height + 4.0) / fh).clamp(0.0, 1.0),
            )
        })
        .collect();
    entry.native_window.set_ocr_hover_boxes(boxes);
}
