//! Native Win32 + Layered/DWM Topmost Floating Pin Windows, Click-Through Companion Mini Strip,
//! Live Window PiP (`DwmRegisterThumbnail` + `PrintWindow`/GDI fallback), and Pure-Logic Physics.
//!
//! Zero-idle-overhead design:
//! - No Win32 window class, HWND, DWM thumbnail, or GDI surface is allocated until a pin is created.
//! - Every native HWND, DWM thumbnail, and companion toolbar is destroyed immediately on close/destroy/`Drop`.
//! - `PinRuntimeMode::Headless` executes 100% of physics, transforms, ROI/thumbnail math, click-through
//!   opacity & mini-strip geometry, and live-window state machine without creating Win32 HWNDs.

use crate::cards::{
    paint_premul_border_bgra, paint_premul_static_edges_bgra, paint_roi_drag_overlay_premul_bgra,
    render_text_lines_onto_bgra, restore_premul_perimeter_from_content,
};
use crate::error::PinError;
use crate::pin_interact::{
    blend_ocr_selection_rects_premul_bgra, blit_straight_bgra_onto_premul_scaled,
    fill_rounded_rect_glass_bgra, stroke_rounded_rect_bgra,
};
use core_types::{
    AnnotationScene, BgraFrame, ImageTransform, PhysicalPoint, PhysicalRect, PinGroupId, PinId,
    PinThumbnailState, PointF, RectF, RgbaColor, TextMarkup, ThumbnailScaleMode,
    TransparencyHitMode, ZoomAnchor,
};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;

/// Win32 HWND timer IDs owned by `NativePinWindow`.
pub const TIMER_ID_DYNAMIC_PLAYBACK: usize = 1;
pub const TIMER_ID_LIVE_POLL: usize = 2;
pub const TIMER_ID_ZOOM_SHARPEN: usize = 3;

/// Compute the drift-free window origin during a direct screen-coordinate drag:
/// `start_origin + (current_cursor - start_cursor)`.
/// Never mixes stale queued client `lparam` coordinates with live `GetWindowRect()`.
#[inline]
pub fn compute_direct_drag_origin(
    start_origin: PhysicalPoint,
    start_cursor: PhysicalPoint,
    current_cursor: PhysicalPoint,
) -> PhysicalPoint {
    let dx = current_cursor.x.saturating_sub(start_cursor.x);
    let dy = current_cursor.y.saturating_sub(start_cursor.y);
    PhysicalPoint::new(
        start_origin.x.saturating_add(dx),
        start_origin.y.saturating_add(dy),
    )
}

/// Snapshot of a multi-selected follower pin moved atomically alongside the dragged anchor pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectDragFollower {
    pub pin_id: PinId,
    pub hwnd_raw: isize,
    pub start_origin: PhysicalPoint,
    pub size: (u32, u32),
}

/// Pure, drift-free screen-delta drag state tracked directly inside `pin_wnd_proc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectDragState {
    pub pin_id: PinId,
    pub start_cursor: PhysicalPoint,
    pub start_origin: PhysicalPoint,
    pub size: (u32, u32),
    pub last_origin: PhysicalPoint,
    pub followers: Vec<DirectDragFollower>,
}

impl DirectDragState {
    pub fn new(
        pin_id: PinId,
        start_cursor: PhysicalPoint,
        start_origin: PhysicalPoint,
        size: (u32, u32),
        followers: Vec<DirectDragFollower>,
    ) -> Self {
        Self {
            pin_id,
            start_cursor,
            start_origin,
            size,
            last_origin: start_origin,
            followers,
        }
    }

    /// Compute the next exact `(anchor_origin, follower_moves)` for `current_cursor`.
    /// Returns `None` if the anchor origin did not change (skipping redundant `SetWindowPos`).
    pub fn step(
        &mut self,
        current_cursor: PhysicalPoint,
    ) -> Option<(PhysicalPoint, Vec<(PinId, isize, PhysicalPoint)>)> {
        let next = compute_direct_drag_origin(self.start_origin, self.start_cursor, current_cursor);
        if next == self.last_origin {
            return None;
        }
        self.last_origin = next;
        let dx = next.x.saturating_sub(self.start_origin.x);
        let dy = next.y.saturating_sub(self.start_origin.y);
        let follower_moves = self
            .followers
            .iter()
            .map(|f| {
                (
                    f.pin_id,
                    f.hwnd_raw,
                    PhysicalPoint::new(
                        f.start_origin.x.saturating_add(dx),
                        f.start_origin.y.saturating_add(dy),
                    ),
                )
            })
            .collect();
        Some((next, follower_moves))
    }

    /// Current logical origins of all follower pins based on `last_origin`.
    pub fn current_follower_origins(&self) -> Vec<(PinId, PhysicalPoint)> {
        let dx = self.last_origin.x.saturating_sub(self.start_origin.x);
        let dy = self.last_origin.y.saturating_sub(self.start_origin.y);
        self.followers
            .iter()
            .map(|f| {
                (
                    f.pin_id,
                    PhysicalPoint::new(
                        f.start_origin.x.saturating_add(dx),
                        f.start_origin.y.saturating_add(dy),
                    ),
                )
            })
            .collect()
    }
}

/// Per-pin direct-drag policy synced from `PinManager` into `NativeWndUserData`.
#[derive(Debug, Clone, Default)]
pub struct DirectDragConfig {
    /// True when unmodified LeftDrag moves this pin (not locked, no click/ROI/DragOut conflict).
    pub allow_plain_left_drag: bool,
    /// True when Alt+LeftDrag moves this pin ignoring OCR text.
    pub allow_alt_left_drag: bool,
    /// True when inline OCR selection is active under a non-identity transform or thumbnail ROI
    /// (so normalized `ocr_hover_boxes` cannot hit-test directly inside `pin_wnd_proc`).
    pub ocr_selectable_complex: bool,
    /// Movable multi-selected sibling `(pin_id, hwnd_raw)` pairs moved atomically with this pin.
    pub followers: Vec<(PinId, isize)>,
    /// Normalized `[0..1]` bounds of the currently visible `[PRO]` `TextMarkupQuickMenu` pill.
    pub quick_menu_norm_bounds: Option<RectF>,
}

/// Coalesced non-blocking Win32 wakeup target so `pin_wnd_proc` wakes the host message loop
/// immediately on mouse drag/wheel/click instead of waiting for a 33 ms polling timer!
#[derive(Debug, Default)]
pub struct PinNotifyTarget {
    hwnd: AtomicIsize,
    msg_id: AtomicU32,
    wake: AtomicU8,
}

impl PinNotifyTarget {
    const IDLE: u8 = 0;
    const POSTED: u8 = 1;
    const FAILED: u8 = 2;

    pub fn set(&self, hwnd: isize, msg_id: u32) {
        self.hwnd.store(hwnd, Ordering::Release);
        self.msg_id.store(msg_id, Ordering::Release);
        self.clear_posted();
    }

    pub fn clear(&self) {
        self.hwnd.store(0, Ordering::Release);
        self.msg_id.store(0, Ordering::Release);
        self.clear_posted();
    }

    pub fn clear_posted(&self) {
        self.wake.store(Self::IDLE, Ordering::Release);
    }

    pub(crate) fn delivery_failed(&self) -> bool {
        self.wake.load(Ordering::Acquire) == Self::FAILED
    }

    fn post_once(&self, post: impl FnOnce() -> bool) {
        if self.wake.compare_exchange(Self::IDLE, Self::POSTED, Ordering::AcqRel, Ordering::Acquire).is_ok()
            && !post()
        {
            // A full queue already wakes the shell. Let the outer message loop
            // drain the last input even if there is no timer or further motion.
            self.wake.store(Self::FAILED, Ordering::Release);
        }
    }

    #[cfg(target_os = "windows")]
    pub fn signal(&self) {
        let nh = self.hwnd.load(Ordering::Acquire);
        let msg = self.msg_id.load(Ordering::Acquire);
        if nh == 0 || msg == 0 {
            return;
        }
        self.post_once(|| {
            use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
            let target = HWND(nh as *mut core::ffi::c_void);
            unsafe { PostMessageW(Some(target), msg, WPARAM(0), LPARAM(0)).is_ok() }
        });
    }
}

#[test]
fn pin_wakeup_survives_failed_post_and_rearms_after_drain() {
    let target = PinNotifyTarget::default();
    target.post_once(|| false);
    assert!(target.delivery_failed());
    target.post_once(|| panic!("reposted before failed input was drained"));
    target.clear_posted();
    assert!(!target.delivery_failed());
    target.post_once(|| true);
    target.post_once(|| panic!("duplicate wakeup"));
    target.clear_posted();
    target.post_once(|| false);
    assert!(target.delivery_failed());
}

use crate::cards::{ColorCopyKind, FilePinAction};

/// Alignment pattern for multi-selected pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinAlignMode {
    RowRight,
    ColumnDown,
    AlignLeftEdges,
    AlignTopEdges,
    Grid { max_cols: usize },
}

/// Trigger source for close/destroy operations so Lock restrictions (`L`) and confirmation
/// policies are enforced accurately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinCloseTrigger {
    Api,
    Keyboard,
    Mouse,
}

/// Controls whether `PinManager` allocates real Win32 HWNDs or runs pure in-memory headless logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PinRuntimeMode {
    /// Real frameless topmost Win32 layered/DWM windows (created lazily when pins exist).
    #[default]
    NativeWin32,
    /// Pure-logic headless mode (zero HWNDs; deterministic for tests & offscreen services).
    Headless,
}

/// Modifier key flags passed to keyboard & mouse handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Logical keyboard shortcuts supported on floating Pin windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinKey {
    Escape,
    Tab,
    Space,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    F2,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    CharA,
    CharB,
    CharC,
    CharD,
    CharE,
    CharF,
    CharG,
    CharH,
    CharL,
    CharP,
    CharQ,
    CharR,
    CharS,
    CharT,
    CharV,
    CharW,
    CharY,
}

impl PinKey {
    /// Map a logical [`PinKey`] to its standard Win32 Virtual-Key code (`VK_*`).
    pub const fn to_vk(self) -> u16 {
        match self {
            Self::Escape => 0x1B,
            Self::Tab => 0x09,
            Self::Space => 0x20,
            Self::ArrowLeft => 0x25,
            Self::ArrowUp => 0x26,
            Self::ArrowRight => 0x27,
            Self::ArrowDown => 0x28,
            Self::F2 => 0x71,
            Self::Digit0 => 0x30,
            Self::Digit1 => 0x31,
            Self::Digit2 => 0x32,
            Self::Digit3 => 0x33,
            Self::Digit4 => 0x34,
            Self::Digit5 => 0x35,
            Self::Digit6 => 0x36,
            Self::Digit7 => 0x37,
            Self::Digit8 => 0x38,
            Self::Digit9 => 0x39,
            Self::Minus => 0xBD,
            Self::Equal => 0xBB,
            Self::BracketLeft => 0xDB,
            Self::BracketRight => 0xDD,
            Self::CharA => 0x41,
            Self::CharB => 0x42,
            Self::CharC => 0x43,
            Self::CharD => 0x44,
            Self::CharE => 0x45,
            Self::CharF => 0x46,
            Self::CharG => 0x47,
            Self::CharH => 0x48,
            Self::CharL => 0x4C,
            Self::CharP => 0x50,
            Self::CharQ => 0x51,
            Self::CharR => 0x52,
            Self::CharS => 0x53,
            Self::CharT => 0x54,
            Self::CharV => 0x56,
            Self::CharW => 0x57,
            Self::CharY => 0x59,
        }
    }
}

/// Image Pin real-time transform operations (`1`..`8`, `0` reset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageTransformOp {
    /// `1`: clockwise 90°
    RotateCw,
    /// `2`: counter-clockwise 90°
    RotateCcw,
    /// `3`: horizontal flip
    FlipH,
    /// `4`: vertical flip
    FlipV,
    /// `5`: grayscale toggle
    ToggleGrayscale,
    /// `6`: invert colors toggle
    ToggleInvert,
    /// `7`: brightness +10%
    BrightnessUp,
    /// `8`: brightness -10%
    BrightnessDown,
    /// `0`: reset all transforms
    Reset,
}

impl ImageTransformOp {
    /// Idiomatic Simplified Chinese label for the Pin `图像处理` context submenu.
    pub fn label(&self) -> &'static str {
        match self {
            Self::RotateCw => "顺时针旋转 90°",
            Self::RotateCcw => "逆时针旋转 90°",
            Self::FlipH => "水平翻转",
            Self::FlipV => "垂直翻转",
            Self::ToggleGrayscale => "灰度",
            Self::ToggleInvert => "反色",
            Self::BrightnessUp => "增加亮度",
            Self::BrightnessDown => "降低亮度",
            Self::Reset => "重置处理",
        }
    }
}

/// Semantic actions exposed by a Pin window's Simplified Chinese right-click context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinContextAction {
    CopyImage,
    CopyOriginalImage,
    SaveAs,
    QuickSave,
    Print,
    Ocr,
    Translate,
    TableOcr,
    FormulaOcr,
    DocOcr,
    QrCode,
    Stitch,
    Annotate,
    ToggleHideAnnotations,
    Rename,
    ToggleTopmost,
    ToggleLock,
    ToggleClickThrough,
    ToggleThumbnail,
    CropPermanently,
    ResetZoom100,
    SetTransparencyMode(TransparencyHitMode),
    Transform(ImageTransformOp),
    MoveToGroup(PinGroupId),
    MoveToNewGroup,
    AutoAlign,
    AutoAlignMode(PinAlignMode),
    HideOthers,
    Close,
    Destroy,
    CopyColor(ColorCopyKind),
    FileAction(FilePinAction),
    DynamicPlayPause,
    DynamicPrevFrame,
    DynamicNextFrame,
    DynamicSpeedUp,
    DynamicSpeedDown,
    DynamicResetSpeed,
    FormulaCopyLatex,
    FormulaCopyMathMl,
    FormulaSaveSvg,
    FormulaOpenWord,
    TextCopyPlain,
    TextCopyHtml,
    TextToggleIgnoreHtml,
    TextToggleSelectable,
    LiveFreezeToImage,
}

/// Structured descriptor for a right-click Pin context menu entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinMenuEntry {
    Separator,
    Item {
        label: String,
        action: Option<PinContextAction>,
        checked: bool,
        enabled: bool,
    },
    Submenu {
        label: String,
        items: Vec<PinMenuEntry>,
    },
}

/// Display a native Win32 popup context menu built from `items` at `screen_pos` and return
/// the selected [`PinContextAction`], if any.
pub fn show_pin_context_menu_win32(
    hwnd_raw: Option<isize>,
    screen_pos: PhysicalPoint,
    items: &[PinMenuEntry],
) -> Option<PinContextAction> {
    if items.is_empty() {
        return None;
    }
    #[cfg(target_os = "windows")]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, SetForegroundWindow, TrackPopupMenuEx,
            HMENU, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, TPM_NONOTIFY,
            TPM_RETURNCMD, TPM_RIGHTBUTTON,
        };

        fn populate_menu(
            hmenu: HMENU,
            entries: &[PinMenuEntry],
            actions: &mut Vec<PinContextAction>,
        ) {
            for entry in entries {
                match entry {
                    PinMenuEntry::Separator => unsafe {
                        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
                    },
                    PinMenuEntry::Item {
                        label,
                        action,
                        checked,
                        enabled,
                    } => {
                        let cmd_id = if let Some(act) = *action {
                            actions.push(act);
                            actions.len()
                        } else {
                            0
                        };
                        let mut flags = MF_STRING;
                        if *checked {
                            flags |= MF_CHECKED;
                        }
                        if !*enabled || action.is_none() {
                            flags |= MF_GRAYED;
                        }
                        let wide: Vec<u16> =
                            label.encode_utf16().chain(std::iter::once(0)).collect();
                        unsafe {
                            let _ = AppendMenuW(hmenu, flags, cmd_id, PCWSTR(wide.as_ptr()));
                        }
                    }
                    PinMenuEntry::Submenu { label, items } => unsafe {
                        if let Ok(sub) = CreatePopupMenu() {
                            populate_menu(sub, items, actions);
                            let wide: Vec<u16> =
                                label.encode_utf16().chain(std::iter::once(0)).collect();
                            let _ = AppendMenuW(
                                hmenu,
                                MF_POPUP,
                                sub.0 as usize,
                                PCWSTR(wide.as_ptr()),
                            );
                        }
                    },
                }
            }
        }

        let hwnd = hwnd_raw
            .map(|r| HWND(r as *mut core::ffi::c_void))
            .unwrap_or_default();
        unsafe {
            let Ok(hmenu) = CreatePopupMenu() else {
                return None;
            };
            let mut actions = Vec::new();
            populate_menu(hmenu, items, &mut actions);
            if !hwnd.0.is_null() {
                let _ = SetForegroundWindow(hwnd);
            }
            let chosen = TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0,
                screen_pos.x,
                screen_pos.y,
                hwnd,
                None,
            );
            let _ = DestroyMenu(hmenu);
            let idx = chosen.0 as usize;
            if idx >= 1 && idx <= actions.len() {
                Some(actions[idx - 1])
            } else {
                None
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd_raw, screen_pos);
        None
    }
}

/// Events emitted by pin interactions for `app-shell` / caller integration.
#[derive(Debug, Clone, PartialEq)]
pub enum PinEvent {
    RequestAnnotationEditor(PinId),
    CopyPlainText { id: PinId, text: String },
    CopyHtml { id: PinId, html: String },
    CopyImage(PinId),
    CopyFiles(Vec<PathBuf>),
    RequestContextMenu { id: PinId, screen_pos: PhysicalPoint },
    RequestTitleEdit(PinId),
    RequestRename { id: PinId, current_title: Option<String> },
    RequestMoveToNewGroup(PinId),
    RequestPasteReplace(PinId),
    RequestSave { id: PinId, quick: bool },
    RequestPrint(PinId),
    RequestOcr(PinId),
    RequestTranslate(PinId),
    RequestDocOcr(PinId),
    RequestTableOcr(PinId),
    RequestFormulaOcr(PinId),
    RequestQrScan(PinId),
    RequestStitch(Vec<PinId>),
    RequestOpenSettings,
    RequestConfirmClose {
        ids: Vec<PinId>,
        destroy: bool,
        trigger: PinCloseTrigger,
    },
    RequestDragOut(PinId),
    FrozenLiveWindowToImage { old_live_id: PinId, new_image_id: PinId },
    ShakeToggledOthers { hidden: bool },
}

/// Saved snapshot allowing middle-click to toggle 100% reset <-> previous state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinResetSnapshot {
    pub window_rect: PhysicalRect,
    pub scale: f32,
    pub opacity: f32,
}

/// Saved full-view geometry before entering Thumbnail / ROI mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SavedFullView {
    pub window_rect: PhysicalRect,
    pub scale: f32,
}

// ============================================================================
// Pure-Logic Zoom, Thumbnail/ROI, Permanent Crop & Shake-to-Hide Physics
// ============================================================================

/// Compute the zoomed `PhysicalRect` preserving `anchor` stationary in signed virtual coordinates.
pub fn compute_zoomed_rect(
    current: PhysicalRect,
    base_width: u32,
    base_height: u32,
    new_scale: f32,
    anchor: ZoomAnchor,
    cursor: PhysicalPoint,
) -> PhysicalRect {
    if anchor == ZoomAnchor::Disabled {
        return current;
    }
    let scale = new_scale.clamp(0.05, 20.0) as f64;
    let new_w = ((base_width.max(1) as f64) * scale).round().max(24.0) as u32;
    let new_h = ((base_height.max(1) as f64) * scale).round().max(24.0) as u32;

    let old_w = current.width.max(1) as f64;
    let old_h = current.height.max(1) as f64;
    let nw = new_w as f64;
    let nh = new_h as f64;

    let (nx, ny) = match anchor {
        ZoomAnchor::TopLeft => (current.x as f64, current.y as f64),
        ZoomAnchor::Center => {
            let cx = current.x as f64 + old_w * 0.5;
            let cy = current.y as f64 + old_h * 0.5;
            (cx - nw * 0.5, cy - nh * 0.5)
        }
        ZoomAnchor::Cursor => {
            let rel_x = ((cursor.x as f64) - (current.x as f64)) / old_w;
            let rel_y = ((cursor.y as f64) - (current.y as f64)) / old_h;
            let rx = rel_x.clamp(0.0, 1.0);
            let ry = rel_y.clamp(0.0, 1.0);
            ((cursor.x as f64) - rx * nw, (cursor.y as f64) - ry * nh)
        }
        ZoomAnchor::NearestCorner => {
            let cx = current.x as f64 + old_w * 0.5;
            let cy = current.y as f64 + old_h * 0.5;
            let nx = if (cursor.x as f64) <= cx {
                current.x as f64
            } else {
                (current.right() as f64) - nw
            };
            let ny = if (cursor.y as f64) <= cy {
                current.y as f64
            } else {
                (current.bottom() as f64) - nh
            };
            (nx, ny)
        }
        ZoomAnchor::Disabled => (current.x as f64, current.y as f64),
    };

    PhysicalRect::new(nx.round() as i32, ny.round() as i32, new_w, new_h)
}

/// Apply `ImageTransformOp` (`1`..`8`, `0`) to an `ImageTransform`.
pub fn apply_transform_op(tf: &mut ImageTransform, op: ImageTransformOp) {
    match op {
        ImageTransformOp::RotateCw => tf.rotate_cw(),
        ImageTransformOp::RotateCcw => tf.rotate_ccw(),
        ImageTransformOp::FlipH => tf.toggle_flip_h(),
        ImageTransformOp::FlipV => tf.toggle_flip_v(),
        ImageTransformOp::ToggleGrayscale => tf.toggle_grayscale(),
        ImageTransformOp::ToggleInvert => tf.toggle_invert(),
        ImageTransformOp::BrightnessUp => tf.adjust_brightness(10),
        ImageTransformOp::BrightnessDown => tf.adjust_brightness(-10),
        ImageTransformOp::Reset => tf.reset(),
    }
}

/// Compute effective displayed image dimensions after clockwise 90° rotation.
pub fn transformed_dimensions(base_w: u32, base_h: u32, tf: &ImageTransform) -> (u32, u32) {
    if tf.rotation_steps % 2 == 1 {
        (base_h.max(1), base_w.max(1))
    } else {
        (base_w.max(1), base_h.max(1))
    }
}

/// Clamp ROI rect & pan scroll offset inside `[0..img_w, 0..img_h]`.
pub fn clamp_thumbnail_roi(thumbnail: &mut PinThumbnailState, img_w: u32, img_h: u32) {
    let fw = img_w.max(1) as f32;
    let fh = img_h.max(1) as f32;
    if let Some(ref mut roi) = thumbnail.roi_rect {
        roi.width = roi.width.clamp(16.0_f32.min(fw), fw);
        roi.height = roi.height.clamp(16.0_f32.min(fh), fh);
        roi.x = roi.x.clamp(0.0, (fw - roi.width).max(0.0));
        roi.y = roi.y.clamp(0.0, (fh - roi.height).max(0.0));
        let max_sx = (fw - roi.right()).max(0.0);
        let min_sx = -roi.x;
        let max_sy = (fh - roi.bottom()).max(0.0);
        let min_sy = -roi.y;
        thumbnail.scroll_offset.x = thumbnail.scroll_offset.x.clamp(min_sx, max_sx);
        thumbnail.scroll_offset.y = thumbnail.scroll_offset.y.clamp(min_sy, max_sy);
    } else {
        thumbnail.scroll_offset.x = thumbnail.scroll_offset.x.clamp(0.0, fw);
        thumbnail.scroll_offset.y = thumbnail.scroll_offset.y.clamp(0.0, fh);
    }
}

/// Compute the effective visible ROI rectangle (combining `roi_rect` + `scroll_offset`) in image coordinates.
pub fn effective_thumbnail_roi(thumbnail: &PinThumbnailState, img_w: u32, img_h: u32) -> RectF {
    let fw = img_w.max(1) as f32;
    let fh = img_h.max(1) as f32;
    if let Some(roi) = thumbnail.roi_rect {
        let x = (roi.x + thumbnail.scroll_offset.x).clamp(0.0, (fw - roi.width).max(0.0));
        let y = (roi.y + thumbnail.scroll_offset.y).clamp(0.0, (fh - roi.height).max(0.0));
        RectF::new(x, y, roi.width.min(fw - x).max(1.0), roi.height.min(fh - y).max(1.0))
    } else {
        RectF::new(0.0, 0.0, fw, fh)
    }
}

/// Slice a surface to the Thumbnail/ROI viewport if thumbnail mode is active.
pub fn apply_thumbnail_viewport_bgra(
    surface: &BgraFrame,
    thumbnail: &PinThumbnailState,
) -> BgraFrame {
    if !thumbnail.active {
        return surface.clone();
    }
    let roi = effective_thumbnail_roi(thumbnail, surface.width, surface.height);
    let crop_rect = roi.to_physical_round();
    surface.crop(crop_rect).unwrap_or_else(|| surface.clone())
}

/// Permanently crop an Image Pin's base pixels, vector annotations, and OCR text markups to `roi`.
pub fn apply_permanent_crop(
    base: &BgraFrame,
    roi: RectF,
    scene: &mut AnnotationScene,
    markups: &mut Vec<TextMarkup>,
) -> Option<BgraFrame> {
    let crop_rect = roi.to_physical_round();
    let cropped = base.crop(crop_rect)?;
    let dx = -(crop_rect.x as f32);
    let dy = -(crop_rect.y as f32);
    let new_bounds = RectF::new(0.0, 0.0, cropped.width as f32, cropped.height as f32);

    // Shift annotations into cropped coordinate space and keep those intersecting the crop.
    for item in &mut scene.items {
        item.translate(dx, dy);
    }
    scene.items.retain(|item| {
        let b = item.bounding_box();
        b.width == 0.0
            || b.height == 0.0
            || (b.right() >= new_bounds.x
                && b.x <= new_bounds.right()
                && b.bottom() >= new_bounds.y
                && b.y <= new_bounds.bottom())
    });

    // Shift and clip OCR markups into cropped coordinate space.
    for markup in markups.iter_mut() {
        markup.word_rects.retain_mut(|r| {
            r.x += dx;
            r.y += dy;
            let x0 = r.x.max(0.0);
            let y0 = r.y.max(0.0);
            let x1 = r.right().min(new_bounds.width);
            let y1 = r.bottom().min(new_bounds.height);
            if x1 > x0 && y1 > y0 {
                *r = RectF::new(x0, y0, x1 - x0, y1 - y0);
                true
            } else {
                false
            }
        });
    }
    markups.retain(|m| !m.word_rects.is_empty());

    Some(cropped)
}

/// Apply wheel zoom in Thumbnail mode respecting `ThumbnailScaleMode`.
pub fn zoom_thumbnail_state(
    window_rect: &mut PhysicalRect,
    thumbnail: &mut PinThumbnailState,
    img_w: u32,
    img_h: u32,
    step_factor: f32,
    anchor: ZoomAnchor,
    cursor: PhysicalPoint,
) {
    let old_scale = thumbnail.scale.max(0.05);
    let new_scale = (old_scale * step_factor).clamp(0.1, 10.0);
    thumbnail.scale = new_scale;

    match thumbnail.scale_mode {
        ThumbnailScaleMode::WholeWindowAndContent => {
            let ratio = new_scale / old_scale;
            let target_w = ((window_rect.width as f32) * ratio).round().max(32.0) as u32;
            let target_h = ((window_rect.height as f32) * ratio).round().max(32.0) as u32;
            *window_rect = compute_zoomed_rect(
                *window_rect,
                target_w,
                target_h,
                1.0,
                anchor,
                cursor,
            );
        }
        ThumbnailScaleMode::ContentOnlyFixedWindow => {
            // Window stays fixed size while ROI shrinks (zoom in) or expands (zoom out) around its center!
            let current_roi = effective_thumbnail_roi(thumbnail, img_w, img_h);
            let ratio = old_scale / new_scale; // zoom in -> smaller source ROI
            let cx = current_roi.center().x;
            let cy = current_roi.center().y;
            let nw = (current_roi.width * ratio).clamp(16.0, img_w.max(1) as f32);
            let nh = (current_roi.height * ratio).clamp(16.0, img_h.max(1) as f32);
            thumbnail.roi_rect = Some(RectF::new(cx - nw * 0.5, cy - nh * 0.5, nw, nh));
            thumbnail.scroll_offset = PointF::default();
            clamp_thumbnail_roi(thumbnail, img_w, img_h);
        }
    }
}

// ============================================================================
// Shake-to-Hide Gesture Detector
// ============================================================================

/// Velocity & direction-reversal detector for PixPin's Shake-to-Hide gesture.
#[derive(Debug, Clone)]
pub struct ShakeDetector {
    samples: VecDeque<(PhysicalPoint, u64)>,
    window_ms: u64,
    min_excursion_px: i32,
    required_reversals: usize,
    min_velocity_px_per_ms: f32,
    cooldown_ms: u64,
    last_trigger_ms: Option<u64>,
}

impl Default for ShakeDetector {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(64),
            window_ms: 650,
            min_excursion_px: 20,
            required_reversals: 3,
            min_velocity_px_per_ms: 0.22,
            cooldown_ms: 450,
            last_trigger_ms: None,
        }
    }
}

impl ShakeDetector {
    pub fn reset(&mut self) {
        self.samples.clear();
    }

    /// Feed a drag position sample `(pos, timestamp_ms)`. Returns `true` when a shake gesture triggers.
    pub fn push_sample(&mut self, pos: PhysicalPoint, timestamp_ms: u64) -> bool {
        if let Some(last) = self.last_trigger_ms
            && timestamp_ms.saturating_sub(last) < self.cooldown_ms
        {
            return false;
        }
        self.samples.push_back((pos, timestamp_ms));
        while let Some(&(_, ts)) = self.samples.front() {
            if timestamp_ms.saturating_sub(ts) > self.window_ms {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        if self.samples.len() < 4 {
            return false;
        }

        // Track reversals along both X and Y axes independently and accept whichever shakes strongly.
        let triggered = self.detect_axis_shake(|p| p.x) || self.detect_axis_shake(|p| p.y);
        if triggered {
            self.last_trigger_ms = Some(timestamp_ms);
            self.samples.clear();
        }
        triggered
    }

    fn detect_axis_shake<F: Fn(PhysicalPoint) -> i32>(&self, coord: F) -> bool {
        let mut reversals = 0usize;
        let mut last_dir: i32 = 0; // -1 or +1
        let mut anchor_val = coord(self.samples[0].0);
        let mut total_travel: f32 = 0.0;
        let first_ts = self.samples.front().map_or(0, |s| s.1);
        let last_ts = self.samples.back().map_or(0, |s| s.1);
        let dt = last_ts.saturating_sub(first_ts).max(1) as f32;

        let mut prev_val = anchor_val;
        for &(pt, _) in self.samples.iter().skip(1) {
            let v = coord(pt);
            total_travel += (v - prev_val).abs() as f32;
            prev_val = v;

            let delta = v - anchor_val;
            if delta.abs() >= self.min_excursion_px {
                let dir = delta.signum();
                if last_dir != 0 && dir != last_dir {
                    reversals += 1;
                }
                last_dir = dir;
                anchor_val = v;
            }
        }

        let avg_velocity = total_travel / dt;
        reversals >= self.required_reversals && avg_velocity >= self.min_velocity_px_per_ms
    }
}

// ============================================================================
// Click-Through Hoverable Mini Control Strip
// ============================================================================

/// Action triggered by clicking the hoverable Click-Through Mini Control Strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClickThroughStripAction {
    DecreaseOpacity,
    IncreaseOpacity,
    ExitClickThrough,
    DragStrip,
}

/// Companion floating control strip shown when hovering a Mouse Click-Through pin.
#[derive(Debug)]
pub struct ClickThroughMiniStrip {
    pub bounds: PhysicalRect,
    pub visible: bool,
    pub user_offset: PhysicalPoint,
    pub opacity_percent: u8,
    pin_id: PinId,
    #[allow(dead_code)]
    events: Option<Arc<Mutex<VecDeque<NativeWindowInput>>>>,
    notify: Arc<PinNotifyTarget>,
    #[cfg(target_os = "windows")]
    native_hwnd: Option<isize>,
    #[cfg(target_os = "windows")]
    user_data_ptr: Option<*mut NativeWndUserData>,
    #[cfg(target_os = "windows")]
    last_presented: Option<(PhysicalRect, u8)>,
}

// SAFETY: `ClickThroughMiniStrip` owns its boxed user data pointer exclusively and only mutates
// its Win32 HWND from `&mut self` methods.
unsafe impl Send for ClickThroughMiniStrip {}

impl Clone for ClickThroughMiniStrip {
    /// Clones a non-owning snapshot of the strip state (`native_hwnd` and `user_data_ptr` are
    /// never duplicated, preventing premature or double `DestroyWindow` / free when dropped).
    fn clone(&self) -> Self {
        Self {
            bounds: self.bounds,
            visible: self.visible,
            user_offset: self.user_offset,
            opacity_percent: self.opacity_percent,
            pin_id: self.pin_id,
            events: None,
            notify: Arc::new(PinNotifyTarget::default()),
            #[cfg(target_os = "windows")]
            native_hwnd: None,
            #[cfg(target_os = "windows")]
            user_data_ptr: None,
            #[cfg(target_os = "windows")]
            last_presented: None,
        }
    }
}

impl ClickThroughMiniStrip {
    pub const STRIP_WIDTH: u32 = 196;
    pub const STRIP_HEIGHT: u32 = 34;

    pub fn new(pin_rect: PhysicalRect, opacity_percent: u8) -> Self {
        let x = pin_rect.x + (pin_rect.width as i32 - Self::STRIP_WIDTH as i32) / 2;
        let y = pin_rect.y.saturating_sub(Self::STRIP_HEIGHT as i32 + 6);
        Self {
            bounds: PhysicalRect::new(x, y, Self::STRIP_WIDTH, Self::STRIP_HEIGHT),
            visible: false,
            user_offset: PhysicalPoint::default(),
            opacity_percent,
            pin_id: 0,
            events: None,
            notify: Arc::new(PinNotifyTarget::default()),
            #[cfg(target_os = "windows")]
            native_hwnd: None,
            #[cfg(target_os = "windows")]
            user_data_ptr: None,
            #[cfg(target_os = "windows")]
            last_presented: None,
        }
    }

    pub fn new_for_pin(
        pin_id: PinId,
        pin_rect: PhysicalRect,
        opacity_percent: u8,
        events: Arc<Mutex<VecDeque<NativeWindowInput>>>,
    ) -> Self {
        let mut s = Self::new(pin_rect, opacity_percent);
        s.pin_id = pin_id;
        s.events = Some(events);
        s
    }

    pub fn set_notify_target(&mut self, notify: Arc<PinNotifyTarget>) {
        self.notify = Arc::clone(&notify);
        #[cfg(target_os = "windows")]
        if let Some(ptr) = self.user_data_ptr {
            unsafe {
                (*ptr).notify = notify;
            }
        }
    }

    pub fn hwnd_raw(&self) -> Option<isize> {
        #[cfg(target_os = "windows")]
        {
            self.native_hwnd
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    pub fn reposition_for_pin(&mut self, pin_rect: PhysicalRect) {
        let base_x = pin_rect.x + (pin_rect.width as i32 - Self::STRIP_WIDTH as i32) / 2;
        let base_y = pin_rect.y.saturating_sub(Self::STRIP_HEIGHT as i32 + 6);
        self.bounds = PhysicalRect::new(
            base_x.saturating_add(self.user_offset.x),
            base_y.saturating_add(self.user_offset.y),
            Self::STRIP_WIDTH,
            Self::STRIP_HEIGHT,
        );
    }

    /// Drag the mini control strip to a custom offset relative to the pin.
    pub fn drag_by(&mut self, dx: i32, dy: i32) {
        self.user_offset = self.user_offset.offset(dx, dy);
        self.bounds = self.bounds.translate(dx, dy);
    }

    /// Hit-test a screen point against the mini strip's `-`, `+`, and `Exit` buttons.
    pub fn hit_test(&self, screen_pt: PhysicalPoint) -> Option<ClickThroughStripAction> {
        if !self.visible || !self.bounds.contains(screen_pt) {
            return None;
        }
        let lx = screen_pt.x - self.bounds.x;
        if lx < 32 {
            Some(ClickThroughStripAction::DecreaseOpacity)
        } else if (32..82).contains(&lx) {
            Some(ClickThroughStripAction::DragStrip)
        } else if (82..114).contains(&lx) {
            Some(ClickThroughStripAction::IncreaseOpacity)
        } else {
            Some(ClickThroughStripAction::ExitClickThrough)
        }
    }

    /// Render the mini strip surface as a crisp WinDeck Liquid Glass emerald-obsidian pill
    /// showing `穿透中`, `透明度`, `-`, `+`, `退出穿透`.
    pub fn render_bgra(&self) -> BgraFrame {
        let w = self.bounds.width;
        let h = self.bounds.height;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        let radius = 10.0f32.min(h as f32 * 0.45);
        fill_rounded_rect_glass_bgra(
            &mut pixels,
            w,
            h,
            0.0,
            0.0,
            w as f32,
            h as f32,
            radius,
            RgbaColor::rgba(28, 42, 36, 240),
            RgbaColor::rgba(18, 26, 22, 244),
        );
        stroke_rounded_rect_bgra(
            &mut pixels,
            w,
            h,
            0.5,
            0.5,
            (w as f32 - 1.0).max(1.0),
            (h as f32 - 1.0).max(1.0),
            radius,
            RgbaColor::rgba(74, 222, 128, 195),
        );
        // Rounded Liquid Glass button pills for `-`, `+`, and `退出穿透`
        fill_rounded_rect_glass_bgra(
            &mut pixels,
            w,
            h,
            4.0,
            5.0,
            24.0,
            24.0,
            6.0,
            RgbaColor::rgba(255, 255, 255, 34),
            RgbaColor::rgba(255, 255, 255, 16),
        );
        fill_rounded_rect_glass_bgra(
            &mut pixels,
            w,
            h,
            84.0,
            5.0,
            24.0,
            24.0,
            6.0,
            RgbaColor::rgba(255, 255, 255, 34),
            RgbaColor::rgba(255, 255, 255, 16),
        );
        fill_rounded_rect_glass_bgra(
            &mut pixels,
            w,
            h,
            114.0,
            5.0,
            78.0,
            24.0,
            6.0,
            RgbaColor::rgba(239, 68, 68, 86),
            RgbaColor::rgba(220, 38, 38, 64),
        );
        stroke_rounded_rect_bgra(
            &mut pixels,
            w,
            h,
            114.5,
            5.5,
            77.0,
            23.0,
            6.0,
            RgbaColor::rgba(252, 165, 165, 145),
        );

        render_text_lines_onto_bgra(
            &mut pixels,
            w,
            h,
            "Microsoft YaHei UI",
            &[
                (12, 8, "-".into(), 14, true, false, RgbaColor::WHITE),
                (
                    38,
                    3,
                    "穿透中".into(),
                    10,
                    true,
                    false,
                    RgbaColor::rgb(134, 239, 172),
                ),
                (
                    38,
                    16,
                    format!("{}%", self.opacity_percent),
                    10,
                    false,
                    false,
                    RgbaColor::rgb(210, 248, 218),
                ),
                (92, 8, "+".into(), 14, true, false, RgbaColor::WHITE),
                (
                    124,
                    9,
                    "退出穿透".into(),
                    12,
                    true,
                    false,
                    RgbaColor::rgb(255, 210, 204),
                ),
            ],
        );
        BgraFrame::from_vec(w, h, w * 4, pixels)
            .unwrap_or_else(|| BgraFrame::new_solid(w, h, RgbaColor::rgb(24, 34, 28)))
    }

    #[cfg(target_os = "windows")]
    pub fn sync_native(&mut self, mode: PinRuntimeMode) {
        if mode == PinRuntimeMode::Headless {
            return;
        }
        if !self.visible {
            self.destroy_native();
            return;
        }
        if self.native_hwnd.is_none()
            && let Ok((hwnd, ud_ptr)) = create_aux_layered_hwnd(
                self.bounds,
                self.pin_id,
                self.events.clone(),
                Arc::clone(&self.notify),
            )
        {
            self.native_hwnd = Some(hwnd);
            self.user_data_ptr = ud_ptr;
            self.last_presented = None;
        }
        if let Some(hwnd) = self.native_hwnd {
            let key = (self.bounds, self.opacity_percent);
            if self.last_presented == Some(key) {
                return;
            }
            // Fast path: position-only drag/reposition uses pure `SetWindowPos(SWP_NOSIZE)`
            // without re-rendering BGRA or allocating a DIB!
            if let Some((prev_bounds, prev_op)) = self.last_presented
                && prev_bounds.width == self.bounds.width
                && prev_bounds.height == self.bounds.height
                && prev_op == self.opacity_percent
            {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::WindowsAndMessaging::{
                    SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
                };
                let target = HWND(hwnd as *mut core::ffi::c_void);
                unsafe {
                    let _ = SetWindowPos(
                        target,
                        None,
                        self.bounds.x,
                        self.bounds.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.last_presented = Some(key);
                return;
            }
            let frame = self.render_bgra();
            if present_layered_bgra(hwnd, None, &frame, self.bounds, 1.0, false).is_ok() {
                self.last_presented = Some(key);
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn sync_native(&mut self, _mode: PinRuntimeMode) {}

    #[cfg(target_os = "windows")]
    pub fn destroy_native(&mut self) {
        if let Some(raw) = self.native_hwnd.take() {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_USERDATA};
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            destroy_hwnd_raw(raw);
        }
        if let Some(ptr) = self.user_data_ptr.take() {
            unsafe {
                drop(Box::from_raw(ptr));
            }
        }
        self.last_presented = None;
    }

    #[cfg(not(target_os = "windows"))]
    pub fn destroy_native(&mut self) {}
}

impl Drop for ClickThroughMiniStrip {
    fn drop(&mut self) {
        self.destroy_native();
    }
}

// ============================================================================
// Live Window PiP Bridge (DWM Thumbnail + PrintWindow/GDI Fallback)
// ============================================================================

/// Liveness snapshot of a Live Window Pin's source HWND.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveSourceStatus {
    pub exists: bool,
    pub minimized: bool,
    pub visible: bool,
}

/// Manages a single Live Window Pin's DWM Thumbnail binding & optional source-window hiding.
#[derive(Debug)]
pub struct LiveWindowBridge {
    pub source_hwnd: u64,
    pub source_crop: PhysicalRect,
    pub hide_source_window: bool,
    did_hide_source: bool,
    dwm_thumbnail: Option<isize>,
}

impl LiveWindowBridge {
    pub fn new(source_hwnd: u64, source_crop: PhysicalRect, hide_source_window: bool) -> Self {
        Self {
            source_hwnd,
            source_crop,
            hide_source_window,
            did_hide_source: false,
            dwm_thumbnail: None,
        }
    }

    /// Bind DWM Thumbnail to `dest_hwnd` and optionally hide the source window (`live_window_hide_source`).
    pub fn attach_to_hwnd(&mut self, dest_hwnd: Option<isize>, mode: PinRuntimeMode) {
        if mode == PinRuntimeMode::Headless {
            return;
        }
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Dwm::DwmRegisterThumbnail;
            use windows::Win32::UI::WindowsAndMessaging::{
                IsWindow, IsWindowVisible, ShowWindow, SW_HIDE,
            };

            let src = HWND(self.source_hwnd as usize as *mut core::ffi::c_void);
            if src.0.is_null() || !unsafe { IsWindow(Some(src)).as_bool() } {
                return;
            }
            if let Some(dest_raw) = dest_hwnd {
                let dst = HWND(dest_raw as *mut core::ffi::c_void);
                if self.dwm_thumbnail.is_none()
                    && let Ok(thumb) = unsafe { DwmRegisterThumbnail(dst, src) }
                {
                    self.dwm_thumbnail = Some(thumb);
                }
            }
            if self.hide_source_window
                && !self.did_hide_source
                && unsafe { IsWindowVisible(src).as_bool() }
            {
                unsafe {
                    let _ = ShowWindow(src, SW_HIDE);
                }
                self.did_hide_source = true;
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = dest_hwnd;
        }
    }

    pub fn has_dwm_thumbnail(&self) -> bool {
        self.dwm_thumbnail.is_some()
    }

    /// Update DWM Thumbnail destination rect, crop rect, opacity, and visibility.
    pub fn update_dwm_properties(&self, dest_size: (u32, u32), opacity: f32, visible: bool) -> bool {
        let Some(thumb) = self.dwm_thumbnail else {
            return false;
        };
        #[cfg(target_os = "windows")]
        {
            use windows::core::BOOL;
            use windows::Win32::Foundation::RECT;
            use windows::Win32::Graphics::Dwm::{
                DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
                DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_VISIBLE,
            };

            let src_rect = RECT {
                left: self.source_crop.left(),
                top: self.source_crop.top(),
                right: self.source_crop.right(),
                bottom: self.source_crop.bottom(),
            };
            let dst_rect = RECT {
                left: 0,
                top: 0,
                right: dest_size.0 as i32,
                bottom: dest_size.1 as i32,
            };
            let mut flags = DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE;
            if !self.source_crop.is_empty() {
                flags |= DWM_TNP_RECTSOURCE;
            }
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: flags,
                rcDestination: dst_rect,
                rcSource: src_rect,
                opacity: (opacity.clamp(0.1, 1.0) * 255.0).round() as u8,
                fVisible: BOOL(i32::from(visible)),
                fSourceClientAreaOnly: BOOL(0),
            };
            unsafe { DwmUpdateThumbnailProperties(thumb, &props).is_ok() }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (thumb, dest_size, opacity, visible);
            false
        }
    }

    /// Query source window status (`exists`, `minimized`, `visible`).
    pub fn query_source_status(&self, mode: PinRuntimeMode) -> LiveSourceStatus {
        if mode == PinRuntimeMode::Headless || self.source_hwnd == 0 {
            return LiveSourceStatus {
                exists: self.source_hwnd != 0,
                minimized: false,
                visible: true,
            };
        }
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible};
            let src = HWND(self.source_hwnd as usize as *mut core::ffi::c_void);
            let exists = unsafe { IsWindow(Some(src)).as_bool() };
            let minimized = exists && unsafe { IsIconic(src).as_bool() };
            let visible = exists && unsafe { IsWindowVisible(src).as_bool() };
            LiveSourceStatus {
                exists,
                minimized,
                visible,
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            LiveSourceStatus {
                exists: true,
                minimized: false,
                visible: true,
            }
        }
    }

    /// Capture a static BGRA snapshot of the source window via `PrintWindow(PW_RENDERFULLCONTENT)`
    /// with `GetWindowDC`/`BitBlt` fallback (used for occluded fallback, rotated live PiP, and `P` freeze!).
    pub fn capture_snapshot_bgra(&self) -> Result<BgraFrame, PinError> {
        #[cfg(target_os = "windows")]
        {
            capture_hwnd_bgra(self.source_hwnd, self.source_crop)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let w = self.source_crop.width.max(64);
            let h = self.source_crop.height.max(64);
            Ok(BgraFrame::new_solid(w, h, RgbaColor::rgb(32, 38, 48)))
        }
    }

    /// Explicitly detach DWM thumbnail and restore source window visibility if we hid it.
    pub fn detach(&mut self) {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Dwm::DwmUnregisterThumbnail;
            use windows::Win32::UI::WindowsAndMessaging::{IsWindow, ShowWindow, SW_SHOW};

            if let Some(thumb) = self.dwm_thumbnail.take() {
                unsafe {
                    let _ = DwmUnregisterThumbnail(thumb);
                }
            }
            if self.did_hide_source {
                let src = HWND(self.source_hwnd as usize as *mut core::ffi::c_void);
                if !src.0.is_null() && unsafe { IsWindow(Some(src)).as_bool() } {
                    unsafe {
                        let _ = ShowWindow(src, SW_SHOW);
                    }
                }
                self.did_hide_source = false;
            }
        }
    }
}

impl Drop for LiveWindowBridge {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(target_os = "windows")]
fn capture_hwnd_bgra(source_hwnd: u64, crop: PhysicalRect) -> Result<BgraFrame, PinError> {
    use windows::core::PCSTR;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetWindowDC,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindow};

    let src = HWND(source_hwnd as usize as *mut core::ffi::c_void);
    if src.0.is_null() || !unsafe { IsWindow(Some(src)).as_bool() } {
        return Err(PinError::LiveCapture(format!(
            "source window 0x{source_hwnd:X} is not valid"
        )));
    }

    let mut wr = RECT::default();
    unsafe { GetWindowRect(src, &mut wr) }
        .map_err(|e| PinError::LiveCapture(format!("GetWindowRect failed: {e}")))?;
    let full_w = (wr.right - wr.left).max(1) as u32;
    let full_h = (wr.bottom - wr.top).max(1) as u32;

    unsafe {
        let hdc_mem = CreateCompatibleDC(None);
        if hdc_mem.is_invalid() {
            return Err(PinError::LiveCapture("CreateCompatibleDC failed".into()));
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: full_w as i32,
                biHeight: -(full_h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm = match CreateDIBSection(Some(hdc_mem), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        {
            Ok(bm) if !bm.is_invalid() && !bits_ptr.is_null() => bm,
            _ => {
                let _ = DeleteDC(hdc_mem);
                return Err(PinError::LiveCapture("CreateDIBSection failed".into()));
            }
        };
        let old_bm = SelectObject(hdc_mem, hbm.into());

        // Prefer PrintWindow(PW_RENDERFULLCONTENT = 2) so occluded/DWM windows render cleanly!
        let mut captured = false;
        if let Ok(user32) = GetModuleHandleA(PCSTR(c"user32.dll".as_ptr() as *const u8))
            && let Some(proc_fn) = GetProcAddress(user32, PCSTR(c"PrintWindow".as_ptr() as *const u8))
        {
            type PrintWindowFn = unsafe extern "system" fn(
                HWND,
                windows::Win32::Graphics::Gdi::HDC,
                u32,
            ) -> i32;
            let print_window: PrintWindowFn = std::mem::transmute(proc_fn);
            const PW_RENDERFULLCONTENT: u32 = 2;
            if print_window(src, hdc_mem, PW_RENDERFULLCONTENT) != 0 || print_window(src, hdc_mem, 0) != 0 {
                captured = true;
            }
        }

        // Fallback to GetWindowDC + BitBlt if PrintWindow returned 0
        if !captured {
            let hdc_src = GetWindowDC(Some(src));
            if !hdc_src.is_invalid() {
                let _ = BitBlt(
                    hdc_mem,
                    0,
                    0,
                    full_w as i32,
                    full_h as i32,
                    Some(hdc_src),
                    0,
                    0,
                    SRCCOPY,
                );
                let _ = ReleaseDC(Some(src), hdc_src);
            }
        }

        let byte_len = (full_w as usize) * (full_h as usize) * 4;
        let mut pixels = std::slice::from_raw_parts(bits_ptr as *const u8, byte_len).to_vec();
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }

        let _ = SelectObject(hdc_mem, old_bm);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);

        let full_frame = BgraFrame::from_vec(full_w, full_h, full_w * 4, pixels)
            .ok_or_else(|| PinError::LiveCapture("invalid captured frame buffer".into()))?;
        if !crop.is_empty() {
            Ok(full_frame.crop(crop).unwrap_or(full_frame))
        } else {
            Ok(full_frame)
        }
    }
}

// ============================================================================
// Native Win32 Frameless Floating Pin HWND Wrapper
// ============================================================================

/// Inbound native Win32 UI event queued by `pin_wnd_proc` for processing in `PinManager`.
#[derive(Debug, Clone)]
pub enum NativeWindowInput {
    KeyDown {
        pin_id: PinId,
        key: Option<PinKey>,
        vk: u16,
        is_numpad: bool,
        mods: KeyModifiers,
        win: bool,
    },
    Wheel {
        pin_id: PinId,
        delta: i32,
        cursor: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    MiddleClick {
        pin_id: PinId,
        client_pt: PointF,
        cursor: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    MiddleButtonUp {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    MiddleDoubleClick {
        pin_id: PinId,
        client_pt: PointF,
        cursor: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    PointerDown {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    PointerMove {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    PointerUp {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    DoubleClick {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    RightButtonDown {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    RightButtonUp {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    RightDoubleClick {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    XButtonDown {
        pin_id: PinId,
        button: u16,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    XButtonUp {
        pin_id: PinId,
        button: u16,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    CaptureLost {
        pin_id: PinId,
    },
    StripPointerDown {
        pin_id: PinId,
        screen_pt: PhysicalPoint,
    },
    StripPointerMove {
        pin_id: PinId,
        screen_pt: PhysicalPoint,
    },
    StripPointerUp {
        pin_id: PinId,
        screen_pt: PhysicalPoint,
    },
    StripCaptureLost {
        pin_id: PinId,
    },
    ContextMenu {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
    },
    Moved {
        pin_id: PinId,
        new_rect: PhysicalRect,
    },
    TimerTick {
        pin_id: PinId,
        timer_id: usize,
        dt_ms: u32,
    },
    CloseRequested {
        pin_id: PinId,
    },
    /// Emitted when `pin_wnd_proc` initiates zero-round-trip direct screen-delta dragging.
    DirectDragBegin {
        pin_id: PinId,
        client_pt: PointF,
        screen_pt: PhysicalPoint,
        mods: KeyModifiers,
        win: bool,
    },
    /// Emitted after `pin_wnd_proc` moves the pin (and multi-selected followers) via `SetWindowPos`.
    DirectDragSync {
        pin_id: PinId,
        screen_pt: PhysicalPoint,
        new_origin: PhysicalPoint,
        follower_origins: Vec<(PinId, PhysicalPoint)>,
        timestamp_ms: u64,
    },
    /// Emitted when direct in-`WndProc` drag finishes (`WM_LBUTTONUP` / `WM_CAPTURECHANGED`).
    DirectDragEnd {
        pin_id: PinId,
        new_origin: PhysicalPoint,
        follower_origins: Vec<(PinId, PhysicalPoint)>,
    },
}

/// Coalesce bursts of queued `NativeWindowInput` events before dispatching:
/// - Consecutive `PointerMove` / `StripPointerMove` / `Moved` for the same pin collapse to latest
/// - Consecutive `Wheel` events for the same `(pin_id, mods, win)` sum their `delta` (and drop if 0!)
/// - Consecutive `DirectDragSync` events within `< 12 ms` collapse to latest while preserving
///   higher-interval samples needed by Shake-to-Hide!
pub fn coalesce_native_inputs(
    inputs: impl IntoIterator<Item = NativeWindowInput>,
) -> Vec<NativeWindowInput> {
    let iter = inputs.into_iter();
    let mut coalesced: Vec<NativeWindowInput> = Vec::with_capacity(iter.size_hint().0);
    for ev in iter {
        match (&ev, coalesced.last_mut()) {
            (
                NativeWindowInput::PointerMove {
                    pin_id,
                    client_pt,
                    screen_pt,
                    mods,
                    win,
                },
                Some(NativeWindowInput::PointerMove {
                    pin_id: prev_id,
                    client_pt: prev_c,
                    screen_pt: prev_s,
                    mods: prev_m,
                    win: prev_w,
                }),
            ) if prev_id == pin_id && prev_m == mods && prev_w == win => {
                *prev_c = *client_pt;
                *prev_s = *screen_pt;
            }
            (
                NativeWindowInput::StripPointerMove { pin_id, screen_pt },
                Some(NativeWindowInput::StripPointerMove {
                    pin_id: prev_id,
                    screen_pt: prev_s,
                }),
            ) if prev_id == pin_id => {
                *prev_s = *screen_pt;
            }
            (
                NativeWindowInput::Wheel {
                    pin_id,
                    delta,
                    cursor,
                    mods,
                    win,
                },
                Some(NativeWindowInput::Wheel {
                    pin_id: prev_id,
                    delta: prev_delta,
                    cursor: prev_cursor,
                    mods: prev_mods,
                    win: prev_win,
                }),
            ) if prev_id == pin_id && prev_mods == mods && prev_win == win => {
                let merged = prev_delta.saturating_add(*delta);
                if merged == 0 {
                    coalesced.pop();
                } else {
                    *prev_delta = merged;
                    *prev_cursor = *cursor;
                }
            }
            (
                NativeWindowInput::Moved { pin_id, new_rect },
                Some(NativeWindowInput::Moved {
                    pin_id: prev_id,
                    new_rect: prev_rect,
                }),
            ) if prev_id == pin_id => {
                *prev_rect = *new_rect;
            }
            (
                NativeWindowInput::DirectDragSync {
                    pin_id,
                    screen_pt,
                    new_origin,
                    follower_origins,
                    timestamp_ms,
                },
                Some(NativeWindowInput::DirectDragSync {
                    pin_id: prev_id,
                    screen_pt: prev_s,
                    new_origin: prev_o,
                    follower_origins: prev_f,
                    timestamp_ms: prev_ts,
                }),
            ) if prev_id == pin_id && timestamp_ms.saturating_sub(*prev_ts) < 12 => {
                *prev_s = *screen_pt;
                *prev_o = *new_origin;
                prev_f.clone_from(follower_origins);
                *prev_ts = *timestamp_ms;
            }
            _ => coalesced.push(ev),
        }
    }
    coalesced
}

/// Per-HWND shared state accessed from `pin_wnd_proc`.
#[cfg(target_os = "windows")]
struct NativeWndUserData {
    pin_id: PinId,
    is_click_through_strip: bool,
    click_through: bool,
    allow_border_resize: bool,
    transparency_mode: TransparencyHitMode,
    /// Alpha mask matching the current presented surface for `IgnoreMouse` transparent hit-testing.
    alpha_mask_dims: (u32, u32),
    alpha_mask: Vec<u8>,
    /// Normalized `[0..1]` client-space OCR word boxes for instant `WM_SETCURSOR` `IDC_IBEAM`.
    ocr_hover_boxes: Vec<RectF>,
    /// Direct in-`WndProc` drag policy synced from `PinManager`.
    direct_drag_cfg: DirectDragConfig,
    /// Live direct drag state while mouse button is held on this pin.
    direct_drag: Mutex<Option<DirectDragState>>,
    /// Guard flag suppressing redundant `WM_WINDOWPOSCHANGED` events emitted by our own direct drag.
    in_direct_set_window_pos: AtomicBool,
    last_timer_ms: std::sync::atomic::AtomicU64,
    events: Arc<Mutex<VecDeque<NativeWindowInput>>>,
    notify: Arc<PinNotifyTarget>,
}

#[cfg(target_os = "windows")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayeredPresentMode {
    None,
    UpdateLayered,
    Attributes,
}

/// Persistent reusable top-down 32bpp DIB section + scratch buffers per `NativePinWindow`.
/// Supports strided capacity reuse (avoiding repeated `CreateDIBSection` during interactive
/// zooming), fast 2px perimeter focus-border updates, and lazy scaled overlay restoration!
#[cfg(target_os = "windows")]
struct CachedDib {
    hdc_mem: windows::Win32::Graphics::Gdi::HDC,
    hbm: windows::Win32::Graphics::Gdi::HBITMAP,
    old_bm: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut u8,
    cap_w: u32,
    cap_h: u32,
    width: u32,
    height: u32,
    scratch: ResampleScratch,
    clean_overlay_base: Vec<u8>,
    overlay_dirty_rects: Vec<PhysicalRect>,
    roi_overlay_active: bool,
    painted_border: Option<(RgbaColor, u32)>,
}

#[cfg(target_os = "windows")]
impl std::fmt::Debug for CachedDib {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedDib")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("cap_w", &self.cap_w)
            .field("cap_h", &self.cap_h)
            .finish()
    }
}

#[cfg(target_os = "windows")]
impl CachedDib {
    unsafe fn create(
        hdc_screen: windows::Win32::Graphics::Gdi::HDC,
        cap_w: u32,
        cap_h: u32,
        width: u32,
        height: u32,
    ) -> Result<Self, PinError> {
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, SelectObject, BITMAPINFO,
            BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };
        let hdc_mem = unsafe { CreateCompatibleDC(Some(hdc_screen)) };
        if hdc_mem.is_invalid() {
            return Err(PinError::Render("CreateCompatibleDC failed".into()));
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cap_w as i32,
                biHeight: -(cap_h as i32), // top-down BGRA DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm = match unsafe {
            CreateDIBSection(Some(hdc_mem), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        } {
            Ok(bm) if !bm.is_invalid() && !bits_ptr.is_null() => bm,
            _ => {
                unsafe {
                    let _ = DeleteDC(hdc_mem);
                }
                return Err(PinError::Render("CreateDIBSection failed".into()));
            }
        };
        let old_bm = unsafe { SelectObject(hdc_mem, hbm.into()) };
        Ok(Self {
            hdc_mem,
            hbm,
            old_bm,
            bits: bits_ptr as *mut u8,
            cap_w,
            cap_h,
            width,
            height,
            scratch: ResampleScratch::default(),
            clean_overlay_base: Vec::new(),
            overlay_dirty_rects: Vec::new(),
            roi_overlay_active: false,
            painted_border: None,
        })
    }

    #[inline]
    fn stride_bytes(&self) -> usize {
        (self.cap_w as usize) * 4
    }

    #[inline]
    unsafe fn bits_slice_mut(&mut self) -> &mut [u8] {
        unsafe {
            std::slice::from_raw_parts_mut(
                self.bits,
                (self.cap_w as usize) * (self.cap_h as usize) * 4,
            )
        }
    }

    fn invalidate_overlay_cache(&mut self) {
        if !self.clean_overlay_base.is_empty() {
            self.clean_overlay_base.clear();
            self.clean_overlay_base.shrink_to_fit();
        }
        self.overlay_dirty_rects.clear();
        self.roi_overlay_active = false;
    }

    /// Snapshot the current clean `width × height` DIB region into `clean_overlay_base` once
    /// before applying transient OCR selection highlights or live right-drag ROI boxes.
    unsafe fn ensure_clean_overlay_base(&mut self) {
        let row_bytes = (self.width as usize) * 4;
        let total = row_bytes * (self.height as usize);
        if self.clean_overlay_base.len() == total {
            return;
        }
        let stride = self.stride_bytes();
        let src = unsafe {
            std::slice::from_raw_parts(self.bits, (self.cap_w as usize) * (self.cap_h as usize) * 4)
        };
        self.clean_overlay_base.resize(total, 0);
        for y in 0..self.height as usize {
            let s0 = y * stride;
            let d0 = y * row_bytes;
            self.clean_overlay_base[d0..d0 + row_bytes]
                .copy_from_slice(&src[s0..s0 + row_bytes]);
        }
    }

    /// Restore a single dirty rect from `clean_overlay_base` back into `bits`.
    unsafe fn restore_rect_from_clean_base(&mut self, rect: PhysicalRect) {
        if self.clean_overlay_base.is_empty() || rect.width == 0 || rect.height == 0 {
            return;
        }
        let x0 = rect.x.max(0).min(self.width as i32) as usize;
        let y0 = rect.y.max(0).min(self.height as i32) as usize;
        let x1 = rect.right().max(0).min(self.width as i32) as usize;
        let y1 = rect.bottom().max(0).min(self.height as i32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let clean_stride = (self.width as usize) * 4;
        let dib_stride = self.stride_bytes();
        let copy_bytes = (x1 - x0) * 4;
        let dst = unsafe {
            std::slice::from_raw_parts_mut(
                self.bits,
                (self.cap_w as usize) * (self.cap_h as usize) * 4,
            )
        };
        for y in y0..y1 {
            let s0 = y * clean_stride + x0 * 4;
            let d0 = y * dib_stride + x0 * 4;
            dst[d0..d0 + copy_bytes]
                .copy_from_slice(&self.clean_overlay_base[s0..s0 + copy_bytes]);
        }
    }

    /// Restore the entire `width × height` surface from `clean_overlay_base` back into `bits`.
    unsafe fn restore_full_from_clean_base(&mut self) {
        if self.clean_overlay_base.is_empty() {
            return;
        }
        let clean_stride = (self.width as usize) * 4;
        let dib_stride = self.stride_bytes();
        let dst = unsafe {
            std::slice::from_raw_parts_mut(
                self.bits,
                (self.cap_w as usize) * (self.cap_h as usize) * 4,
            )
        };
        for y in 0..self.height as usize {
            let s0 = y * clean_stride;
            let d0 = y * dib_stride;
            dst[d0..d0 + clean_stride]
                .copy_from_slice(&self.clean_overlay_base[s0..s0 + clean_stride]);
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for CachedDib {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, SelectObject};
        unsafe {
            if !self.hdc_mem.is_invalid() {
                if !self.old_bm.is_invalid() {
                    let _ = SelectObject(self.hdc_mem, self.old_bm);
                }
                if !self.hbm.is_invalid() {
                    let _ = DeleteObject(self.hbm.into());
                }
                let _ = DeleteDC(self.hdc_mem);
            }
        }
    }
}

/// Reusable scratch buffers for zero-allocation separable fixed-point bilinear resampling.
#[derive(Debug, Default)]
pub struct ResampleScratch {
    row_a: Vec<u8>,
    row_b: Vec<u8>,
    x_lut_bilinear: Vec<(u32, u32, u16, u16)>,
    x_lut_nearest: Vec<usize>,
    last_key: (u32, u32, u32, u32, bool),
}

/// Manages a single floating pin's optional native Win32 HWND.
#[derive(Debug)]
pub struct NativePinWindow {
    pin_id: PinId,
    mode: PinRuntimeMode,
    hwnd: Option<isize>,
    #[cfg(target_os = "windows")]
    user_data_ptr: Option<*mut NativeWndUserData>,
    #[cfg(target_os = "windows")]
    layered_mode: LayeredPresentMode,
    #[cfg(target_os = "windows")]
    cached_dib: Option<CachedDib>,
    #[cfg(target_os = "windows")]
    last_style_sig: Option<(bool, bool, bool, bool, bool, TransparencyHitMode)>,
    dib_alloc_count: u64,
    #[allow(dead_code)]
    events: Arc<Mutex<VecDeque<NativeWindowInput>>>,
    notify: Arc<PinNotifyTarget>,
    uses_dwm_thumbnail: bool,
}

// SAFETY: `NativePinWindow` owns its boxed user data pointer exclusively and only mutates Win32
// HWNDs from `&mut self` methods.
unsafe impl Send for NativePinWindow {}

impl NativePinWindow {
    pub fn create(
        pin_id: PinId,
        rect: PhysicalRect,
        topmost: bool,
        show_taskbar_when_unpinned: bool,
        allow_border_resize: bool,
        transparency_mode: TransparencyHitMode,
        uses_dwm_thumbnail: bool,
        mode: PinRuntimeMode,
        events: Arc<Mutex<VecDeque<NativeWindowInput>>>,
    ) -> Result<Self, PinError> {
        let notify = Arc::new(PinNotifyTarget::default());
        if mode == PinRuntimeMode::Headless {
            return Ok(Self {
                pin_id,
                mode,
                hwnd: None,
                #[cfg(target_os = "windows")]
                user_data_ptr: None,
                #[cfg(target_os = "windows")]
                layered_mode: LayeredPresentMode::None,
                #[cfg(target_os = "windows")]
                cached_dib: None,
                #[cfg(target_os = "windows")]
                last_style_sig: None,
                dib_alloc_count: 0,
                events,
                notify,
                uses_dwm_thumbnail,
            });
        }

        #[cfg(target_os = "windows")]
        {
            ensure_pin_window_class()?;
            use windows::core::PCWSTR;
            use windows::Win32::System::LibraryLoader::GetModuleHandleW;
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, SetWindowLongPtrW, ShowWindow, GWLP_USERDATA, SW_SHOWNOACTIVATE,
                WINDOW_EX_STYLE, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_POPUP,
            };

            let hinst = unsafe { GetModuleHandleW(None) }
                .map_err(|e| PinError::WindowCreate(format!("GetModuleHandleW failed: {e}")))?;

            let mut ex_style = WS_EX_LAYERED;
            if topmost {
                ex_style |= WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
            } else if show_taskbar_when_unpinned {
                ex_style |= WS_EX_APPWINDOW;
            } else {
                ex_style |= WS_EX_TOOLWINDOW;
            }

            let class_name = pin_class_name_wide();
            let title: Vec<u16> = format!("Pip 点影 #{pin_id}\0").encode_utf16().collect();
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(ex_style.0),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_POPUP,
                    rect.x,
                    rect.y,
                    rect.width.max(1) as i32,
                    rect.height.max(1) as i32,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )
            }
            .map_err(|e| PinError::WindowCreate(format!("CreateWindowExW failed: {e}")))?;

            let user_data = Box::new(NativeWndUserData {
                pin_id,
                is_click_through_strip: false,
                click_through: false,
                allow_border_resize,
                transparency_mode,
                alpha_mask_dims: (0, 0),
                alpha_mask: Vec::new(),
                ocr_hover_boxes: Vec::new(),
                direct_drag_cfg: DirectDragConfig::default(),
                direct_drag: Mutex::new(None),
                in_direct_set_window_pos: AtomicBool::new(false),
                last_timer_ms: std::sync::atomic::AtomicU64::new(0),
                events: Arc::clone(&events),
                notify: Arc::clone(&notify),
            });
            let user_data_ptr = Box::into_raw(user_data);
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_data_ptr as isize);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }

            Ok(Self {
                pin_id,
                mode,
                hwnd: Some(hwnd.0 as isize),
                user_data_ptr: Some(user_data_ptr),
                layered_mode: LayeredPresentMode::None,
                cached_dib: None,
                last_style_sig: None,
                dib_alloc_count: 0,
                events,
                notify,
                uses_dwm_thumbnail,
            })
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (
                rect,
                topmost,
                show_taskbar_when_unpinned,
                allow_border_resize,
                transparency_mode,
            );
            Ok(Self {
                pin_id,
                mode,
                hwnd: None,
                dib_alloc_count: 0,
                events,
                notify,
                uses_dwm_thumbnail,
            })
        }
    }

    /// Wire the host's coalesced wakeup notifier so `pin_wnd_proc` wakes the UI loop
    /// immediately on drag/wheel/click instead of waiting for a 33 ms polling timer!
    pub fn set_notify_target(&mut self, notify: Arc<PinNotifyTarget>) {
        self.notify = Arc::clone(&notify);
        #[cfg(target_os = "windows")]
        if let Some(ptr) = self.user_data_ptr {
            unsafe {
                (*ptr).notify = notify;
            }
        }
    }

    /// Update normalized `[0..1]` OCR word hit-boxes so `WM_SETCURSOR` shows `IDC_IBEAM` on hover.
    pub fn set_ocr_hover_boxes(&self, boxes: Vec<RectF>) {
        #[cfg(target_os = "windows")]
        if let Some(ptr) = self.user_data_ptr {
            unsafe {
                (*ptr).ocr_hover_boxes = boxes;
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = boxes;
        }
    }

    /// Update direct in-`WndProc` drag policy (movability, multi-select followers, active quick-menu bounds).
    pub fn set_direct_drag_config(&self, cfg: DirectDragConfig) {
        #[cfg(target_os = "windows")]
        if let Some(ptr) = self.user_data_ptr {
            unsafe {
                (*ptr).direct_drag_cfg = cfg;
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = cfg;
        }
    }

    /// Diagnostic count of how many times this window allocated a `CreateDIBSection`.
    pub fn dib_alloc_count(&self) -> u64 {
        self.dib_alloc_count
    }

    pub fn hwnd_raw(&self) -> Option<isize> {
        self.hwnd
    }

    pub fn pin_id(&self) -> PinId {
        self.pin_id
    }

    pub fn set_uses_dwm_thumbnail(&mut self, uses_dwm: bool) {
        self.uses_dwm_thumbnail = uses_dwm;
    }

    pub fn uses_dwm_thumbnail(&self) -> bool {
        self.uses_dwm_thumbnail
    }

    /// Update Win32 window visibility (`ShowWindow`).
    pub fn set_visible(&self, visible: bool) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{
                ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE,
            };
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    /// Bring this pin window to the foreground and transfer Win32 keyboard focus to it
    /// (used by `Tab` focus cycling and pointer clicks so keyboard shortcuts reach the focused pin).
    pub fn focus(&self) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
            use windows::Win32::UI::WindowsAndMessaging::{
                BringWindowToTop, SetForegroundWindow,
            };
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(Some(hwnd));
            }
        }
    }

    /// Pure position-only Win32 fast move (`< 0.04 ms`, 0 bytes allocated, 144–240 FPS!):
    /// calls ONLY `SetWindowPos(SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)` — NEVER re-composites
    /// the surface, NEVER rebuilds DIB sections, and NEVER calls `UpdateLayeredWindow`!
    pub fn move_fast(&self, x: i32, y: i32) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
            };
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (x, y);
        }
    }

    /// Fast opacity-only layered update (`< 0.03 ms`, 0 pixel touches, 0 DIB writes!):
    /// updates `BLENDFUNCTION.SourceConstantAlpha` directly via `UpdateLayeredWindow` (or
    /// `SetLayeredWindowAttributes` for DWM live pins). Returns `false` if window was not yet
    /// presented in layered mode and requires a full present.
    pub fn set_opacity_fast(&mut self, opacity: f32) -> bool {
        if self.mode == PinRuntimeMode::Headless {
            return true;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            use windows::Win32::Foundation::{COLORREF, HWND};
            use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
            use windows::Win32::UI::WindowsAndMessaging::{
                SetLayeredWindowAttributes, UpdateLayeredWindow, LWA_ALPHA, ULW_ALPHA,
            };
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            let alpha = (opacity.clamp(0.1, 1.0) * 255.0).round() as u8;
            if self.uses_dwm_thumbnail {
                unsafe {
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                }
                self.layered_mode = LayeredPresentMode::Attributes;
                return true;
            }
            if self.layered_mode == LayeredPresentMode::UpdateLayered {
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: alpha,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                return unsafe {
                    UpdateLayeredWindow(
                        hwnd,
                        None,
                        None,
                        None,
                        None,
                        None,
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    )
                    .is_ok()
                };
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = opacity;
            return true;
        }
        false
    }

    /// Synchronize extended window styles (`WS_EX_TOPMOST`, `WS_EX_TRANSPARENT`,
    /// `WS_EX_APPWINDOW` vs `WS_EX_TOOLWINDOW`) and bounds with `PinState`.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_styles_and_bounds(
        &mut self,
        rect: PhysicalRect,
        topmost: bool,
        click_through: bool,
        show_taskbar_when_unpinned: bool,
        allow_border_resize: bool,
        transparency_mode: TransparencyHitMode,
        opacity: f32,
    ) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            use windows::Win32::Foundation::{COLORREF, HWND};
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
                GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, LWA_ALPHA, SWP_FRAMECHANGED,
                SWP_NOACTIVATE, SWP_NOZORDER, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_EX_TRANSPARENT,
            };

            let hwnd = HWND(raw as *mut core::ffi::c_void);
            if let Some(ptr) = self.user_data_ptr {
                unsafe {
                    (*ptr).click_through = click_through;
                    (*ptr).allow_border_resize = allow_border_resize;
                    (*ptr).transparency_mode = transparency_mode;
                }
            }

            let style_sig = (
                topmost,
                click_through,
                show_taskbar_when_unpinned,
                allow_border_resize,
                self.uses_dwm_thumbnail,
                transparency_mode,
            );
            let styles_changed = self.last_style_sig != Some(style_sig);

            unsafe {
                if styles_changed {
                    let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    ex |= WS_EX_LAYERED.0;
                    if click_through {
                        ex |= WS_EX_TRANSPARENT.0;
                    } else {
                        ex &= !WS_EX_TRANSPARENT.0;
                    }
                    if topmost {
                        ex |= WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0;
                        ex &= !WS_EX_APPWINDOW.0;
                    } else {
                        ex &= !WS_EX_TOPMOST.0;
                        if show_taskbar_when_unpinned {
                            ex |= WS_EX_APPWINDOW.0;
                            ex &= !WS_EX_TOOLWINDOW.0;
                        } else {
                            ex |= WS_EX_TOOLWINDOW.0;
                            ex &= !WS_EX_APPWINDOW.0;
                        }
                    }
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);

                    let z_after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
                    let _ = SetWindowPos(
                        hwnd,
                        Some(z_after),
                        rect.x,
                        rect.y,
                        rect.width.max(1) as i32,
                        rect.height.max(1) as i32,
                        SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                    self.last_style_sig = Some(style_sig);
                } else {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.x,
                        rect.y,
                        rect.width.max(1) as i32,
                        rect.height.max(1) as i32,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }

                if self.uses_dwm_thumbnail {
                    if self.layered_mode == LayeredPresentMode::UpdateLayered {
                        // Win32 requires toggling WS_EX_LAYERED off/on when switching between
                        // UpdateLayeredWindow and SetLayeredWindowAttributes on the same HWND.
                        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED.0) as isize);
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as isize);
                    }
                    let alpha = (opacity.clamp(0.1, 1.0) * 255.0).round() as u8;
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                    self.layered_mode = LayeredPresentMode::Attributes;
                }
            }
        }
    }

    /// Present a BGRA surface with per-pixel alpha & global opacity via `UpdateLayeredWindow`.
    pub fn present_surface(&mut self, frame: &BgraFrame, rect: PhysicalRect, opacity: f32) {
        self.present_surface_with_scaling(frame, rect, opacity, true);
    }

    /// Present a BGRA surface honoring `smooth_scaling` (separable SIMD-friendly bilinear vs
    /// nearest-neighbor resampling) using the cached reusable DIB section!
    pub fn present_surface_with_scaling(
        &mut self,
        frame: &BgraFrame,
        rect: PhysicalRect,
        opacity: f32,
        smooth_scaling: bool,
    ) {
        self.present_surface_with_border(frame, rect, opacity, smooth_scaling, None, &[], None, true);
    }

    /// Fast zoom presentation reusing BOTH the cached composited surface's existing `alpha_mask`
    /// AND the cached reusable DIB section (with headroom reuse to minimize `CreateDIBSection` churn).
    pub fn present_surface_zoom_fast(
        &mut self,
        frame: &BgraFrame,
        rect: PhysicalRect,
        opacity: f32,
        smooth_scaling: bool,
    ) {
        self.present_surface_zoom_with_border(
            frame,
            None,
            rect,
            opacity,
            smooth_scaling,
            false,
            None,
            None,
            &[],
            None,
            true,
        );
    }

    /// Present a border-free cached content surface (`cached_content_bgra`) and paint the thin
    /// 2px focus/lock perimeter ring + optional OCR selection/quick-menu overlays directly onto
    /// the cached DIB (0 full-image border clone!).
    #[allow(clippy::too_many_arguments)]
    pub fn present_surface_with_border(
        &mut self,
        frame: &BgraFrame,
        rect: PhysicalRect,
        opacity: f32,
        smooth_scaling: bool,
        border: Option<(RgbaColor, u32)>,
        ocr_client_rects: &[RectF],
        quick_menu_overlay: Option<(&BgraFrame, RectF)>,
        rebuild_alpha_mask: bool,
    ) {
        self.present_surface_internal(
            frame,
            None,
            rect,
            opacity,
            smooth_scaling,
            false,
            None,
            border,
            ocr_client_rects,
            quick_menu_overlay,
            rebuild_alpha_mask,
            false,
        );
    }

    /// Fast wheel-zoom / Thumbnail-ROI viewport presentation reusing the cached content buffer,
    /// strided `CachedDib`, and optional live OCR selection / quick-menu overlays directly onto
    /// the scaled DIB without any 66 MiB full-image re-composite!
    #[allow(clippy::too_many_arguments)]
    pub fn present_surface_zoom_with_border(
        &mut self,
        frame: &BgraFrame,
        src_roi: Option<RectF>,
        rect: PhysicalRect,
        opacity: f32,
        smooth_scaling: bool,
        show_shadow_if_roi: bool,
        click_through_halo_if_roi: Option<RgbaColor>,
        border: Option<(RgbaColor, u32)>,
        ocr_client_rects: &[RectF],
        quick_menu_overlay: Option<(&BgraFrame, RectF)>,
        allow_headroom: bool,
    ) {
        self.present_surface_internal(
            frame,
            src_roi,
            rect,
            opacity,
            smooth_scaling,
            show_shadow_if_roi,
            click_through_halo_if_roi,
            border,
            ocr_client_rects,
            quick_menu_overlay,
            false,
            allow_headroom,
        );
    }

    /// `< 0.5 ms` focus/lock border-only update directly into the existing `CachedDib`:
    /// restores ONLY the 2px perimeter ring from `clean_content` and paints the new border color,
    /// passing `pptDst = None` to `UpdateLayeredWindow` so a simultaneously dragged pin NEVER snaps!
    /// Returns `false` if no compatible cached DIB exists yet (caller should fall back to full present).
    #[allow(clippy::too_many_arguments)]
    pub fn repaint_border_only_fast(
        &mut self,
        clean_content: &BgraFrame,
        src_roi: Option<RectF>,
        rect: PhysicalRect,
        opacity: f32,
        show_shadow_if_roi: bool,
        click_through_halo_if_roi: Option<RgbaColor>,
        new_border: Option<(RgbaColor, u32)>,
    ) -> bool {
        if self.mode == PinRuntimeMode::Headless || self.uses_dwm_thumbnail {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
            use windows::Win32::Graphics::Gdi::{
                GetDC, ReleaseDC, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION,
            };
            use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

            if self.layered_mode != LayeredPresentMode::UpdateLayered {
                return false;
            }
            let Some(raw) = self.hwnd else {
                return false;
            };
            let w = rect.width.max(1);
            let h = rect.height.max(1);
            let Some(ref mut dib) = self.cached_dib else {
                return false;
            };
            if dib.width != w || dib.height != h {
                return false;
            }
            if dib.painted_border == new_border {
                return true;
            }

            let prev_bw = dib.painted_border.map_or(0, |(_, bw)| bw);
            let next_bw = new_border.map_or(0, |(_, bw)| bw);
            let ring = prev_bw.max(next_bw).max(2);
            let stride = dib.stride_bytes();
            let dst = unsafe { dib.bits_slice_mut() };

            // Restore ONLY the thin perimeter ring (`O(W + H)` pixels — 345x faster than 4K copy!).
            restore_premul_perimeter_from_content(
                dst,
                stride,
                w,
                h,
                clean_content,
                src_roi,
                ring,
                show_shadow_if_roi,
                click_through_halo_if_roi,
            );
            if let Some((bc, bw)) = new_border {
                paint_premul_border_bgra(dst, stride, w, h, bc, bw);
            }
            dib.painted_border = new_border;
            // Keep clean_overlay_base perimeter synchronized if an OCR/ROI overlay is active.
            if !dib.clean_overlay_base.is_empty() {
                let clean_stride = (w as usize) * 4;
                restore_premul_perimeter_from_content(
                    &mut dib.clean_overlay_base,
                    clean_stride,
                    w,
                    h,
                    clean_content,
                    src_roi,
                    ring,
                    show_shadow_if_roi,
                    click_through_halo_if_roi,
                );
            }

            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let hdc_screen = GetDC(None);
                if hdc_screen.is_invalid() {
                    return false;
                }
                let size = SIZE { cx: w as i32, cy: h as i32 };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (opacity.clamp(0.1, 1.0) * 255.0).round() as u8,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                // `pptDst = None`: update pixels ONLY — never overwrite live direct-drag position!
                let ok = UpdateLayeredWindow(
                    hwnd,
                    Some(hdc_screen),
                    None,
                    Some(&size),
                    Some(dib.hdc_mem),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok();
                let _ = ReleaseDC(None, hdc_screen);
                ok
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (
                clean_content,
                src_roi,
                rect,
                opacity,
                show_shadow_if_roi,
                click_through_halo_if_roi,
                new_border,
            );
            true
        }
    }

    /// Fast incremental OCR text selection & `[PRO]` quick-menu overlay update directly onto the
    /// already-scaled `CachedDib` (restoring ONLY previous dirty rects from `clean_overlay_base`
    /// and blending new translucent highlight rectangles — ZERO base image re-composite!).
    pub fn present_ocr_overlay_fast(
        &mut self,
        rect: PhysicalRect,
        opacity: f32,
        client_rects: &[RectF],
        quick_menu_overlay: Option<(&BgraFrame, RectF)>,
        border: Option<(RgbaColor, u32)>,
    ) -> bool {
        if self.mode == PinRuntimeMode::Headless || self.uses_dwm_thumbnail {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
            use windows::Win32::Graphics::Gdi::{
                GetDC, ReleaseDC, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION,
            };
            use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

            if self.layered_mode != LayeredPresentMode::UpdateLayered {
                return false;
            }
            let Some(raw) = self.hwnd else {
                return false;
            };
            let w = rect.width.max(1);
            let h = rect.height.max(1);
            let Some(ref mut dib) = self.cached_dib else {
                return false;
            };
            if dib.width != w || dib.height != h {
                return false;
            }

            let has_overlay = !client_rects.is_empty() || quick_menu_overlay.is_some();
            if has_overlay {
                unsafe {
                    dib.ensure_clean_overlay_base();
                }
            }
            // Restore previous dirty rects (or full scaled clean base if ROI dim mask was active).
            if dib.roi_overlay_active {
                unsafe {
                    dib.restore_full_from_clean_base();
                }
                dib.roi_overlay_active = false;
                dib.overlay_dirty_rects.clear();
            } else if !dib.overlay_dirty_rects.is_empty() {
                let prev_rects = std::mem::take(&mut dib.overlay_dirty_rects);
                for r in prev_rects {
                    unsafe {
                        dib.restore_rect_from_clean_base(r);
                    }
                }
            }

            let stride = dib.stride_bytes();
            let mut new_dirty: Vec<PhysicalRect> = Vec::with_capacity(client_rects.len() + 1);
            {
                let dst = unsafe { dib.bits_slice_mut() };
                if !client_rects.is_empty() {
                    blend_ocr_selection_rects_premul_bgra(dst, stride, w, h, client_rects);
                    for &r in client_rects {
                        let x0 = r.x.floor().max(0.0).min(w as f32) as i32;
                        let y0 = r.y.floor().max(0.0).min(h as f32) as i32;
                        let x1 = r.right().ceil().max(0.0).min(w as f32) as i32;
                        let y1 = r.bottom().ceil().max(0.0).min(h as f32) as i32;
                        if x1 > x0 && y1 > y0 {
                            new_dirty.push(PhysicalRect::new(
                                x0,
                                y0,
                                (x1 - x0) as u32,
                                (y1 - y0) as u32,
                            ));
                        }
                    }
                }
                if let Some((qm_frame, qm_rect)) = quick_menu_overlay
                    && let Some(dirty) =
                        blit_straight_bgra_onto_premul_scaled(dst, stride, w, h, qm_frame, qm_rect)
                {
                    new_dirty.push(dirty);
                }
                if let Some((bc, bw)) = border {
                    paint_premul_border_bgra(dst, stride, w, h, bc, bw);
                }
            }
            dib.overlay_dirty_rects = new_dirty;
            dib.painted_border = border;
            if !has_overlay {
                dib.invalidate_overlay_cache();
            }

            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let hdc_screen = GetDC(None);
                if hdc_screen.is_invalid() {
                    return false;
                }
                let size = SIZE { cx: w as i32, cy: h as i32 };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (opacity.clamp(0.1, 1.0) * 255.0).round() as u8,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let ok = UpdateLayeredWindow(
                    hwnd,
                    Some(hdc_screen),
                    None,
                    Some(&size),
                    Some(dib.hdc_mem),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok();
                let _ = ReleaseDC(None, hdc_screen);
                ok
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (rect, opacity, client_rects, quick_menu_overlay, border);
            true
        }
    }

    /// Fast live Right-Drag ROI box overlay update directly onto the already-scaled `CachedDib`
    /// (restores clean scaled surface + paints dim mask & brand-blue outline — ZERO base recomposite!).
    pub fn present_roi_drag_overlay_fast(
        &mut self,
        rect: PhysicalRect,
        opacity: f32,
        roi_client: Option<RectF>,
        border: Option<(RgbaColor, u32)>,
    ) -> bool {
        if self.mode == PinRuntimeMode::Headless || self.uses_dwm_thumbnail {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
            use windows::Win32::Graphics::Gdi::{
                GetDC, ReleaseDC, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION,
            };
            use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

            if self.layered_mode != LayeredPresentMode::UpdateLayered {
                return false;
            }
            let Some(raw) = self.hwnd else {
                return false;
            };
            let w = rect.width.max(1);
            let h = rect.height.max(1);
            let Some(ref mut dib) = self.cached_dib else {
                return false;
            };
            if dib.width != w || dib.height != h {
                return false;
            }

            if roi_client.is_some() {
                unsafe {
                    dib.ensure_clean_overlay_base();
                    dib.restore_full_from_clean_base();
                }
            } else if !dib.clean_overlay_base.is_empty() {
                unsafe {
                    dib.restore_full_from_clean_base();
                }
            }

            let stride = dib.stride_bytes();
            {
                let dst = unsafe { dib.bits_slice_mut() };
                if let Some(roi) = roi_client {
                    paint_roi_drag_overlay_premul_bgra(dst, stride, w, h, roi);
                }
                if let Some((bc, bw)) = border {
                    paint_premul_border_bgra(dst, stride, w, h, bc, bw);
                }
            }
            if roi_client.is_some() {
                dib.roi_overlay_active = true;
            } else {
                dib.invalidate_overlay_cache();
            }
            dib.painted_border = border;

            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let hdc_screen = GetDC(None);
                if hdc_screen.is_invalid() {
                    return false;
                }
                let size = SIZE { cx: w as i32, cy: h as i32 };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (opacity.clamp(0.1, 1.0) * 255.0).round() as u8,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let ok = UpdateLayeredWindow(
                    hwnd,
                    Some(hdc_screen),
                    None,
                    Some(&size),
                    Some(dib.hdc_mem),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok();
                let _ = ReleaseDC(None, hdc_screen);
                ok
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (rect, opacity, roi_client, border);
            true
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn present_surface_internal(
        &mut self,
        frame: &BgraFrame,
        src_roi: Option<RectF>,
        rect: PhysicalRect,
        opacity: f32,
        smooth_scaling: bool,
        show_shadow_if_roi: bool,
        click_through_halo_if_roi: Option<RgbaColor>,
        border: Option<(RgbaColor, u32)>,
        ocr_client_rects: &[RectF],
        quick_menu_overlay: Option<(&BgraFrame, RectF)>,
        rebuild_alpha_mask: bool,
        allow_headroom: bool,
    ) {
        if self.mode == PinRuntimeMode::Headless || self.uses_dwm_thumbnail {
            return;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            if self.layered_mode == LayeredPresentMode::Attributes {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::WindowsAndMessaging::{
                    GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_LAYERED,
                };
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                unsafe {
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED.0) as isize);
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as isize);
                }
            }
            if rebuild_alpha_mask && let Some(ptr) = self.user_data_ptr {
                let needs_mask = unsafe { (*ptr).transparency_mode == TransparencyHitMode::IgnoreMouse };
                if needs_mask {
                    // Build compact alpha mask row-by-row using `frame.stride` ONLY when
                    // `TransparencyHitMode::IgnoreMouse` is enabled (saves 8.3 MiB on 4K pins!).
                    let mut mask = Vec::with_capacity(
                        (frame.width as usize).saturating_mul(frame.height as usize),
                    );
                    let row_bytes = (frame.width as usize).saturating_mul(4);
                    for y in 0..frame.height as usize {
                        let row_start = y.saturating_mul(frame.stride as usize);
                        if let Some(row) = frame.data.get(row_start..row_start + row_bytes) {
                            for px in row.chunks_exact(4) {
                                mask.push(px[3]);
                            }
                        }
                    }
                    unsafe {
                        (*ptr).alpha_mask_dims = (frame.width, frame.height);
                        (*ptr).alpha_mask = mask;
                    }
                } else {
                    unsafe {
                        if !(*ptr).alpha_mask.is_empty() {
                            (*ptr).alpha_mask.clear();
                            (*ptr).alpha_mask.shrink_to_fit();
                            (*ptr).alpha_mask_dims = (0, 0);
                        }
                    }
                }
            }
            let res = present_layered_bgra_ex(
                raw,
                Some(&mut self.cached_dib),
                frame,
                src_roi,
                rect,
                opacity,
                smooth_scaling,
                show_shadow_if_roi,
                click_through_halo_if_roi,
                border,
                ocr_client_rects,
                quick_menu_overlay,
                allow_headroom,
            );
            if let Ok(did_alloc) = res {
                if did_alloc {
                    self.dib_alloc_count = self.dib_alloc_count.saturating_add(1);
                }
                self.layered_mode = LayeredPresentMode::UpdateLayered;
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (
                frame,
                src_roi,
                rect,
                opacity,
                smooth_scaling,
                show_shadow_if_roi,
                click_through_halo_if_roi,
                border,
                ocr_client_rects,
                quick_menu_overlay,
                rebuild_alpha_mask,
                allow_headroom,
            );
        }
    }

    /// Query actual Win32 extended styles (`GWL_EXSTYLE`) for runtime verification & tests.
    pub fn query_ex_style(&self) -> Option<u32> {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, GWL_EXSTYLE};
            let raw = self.hwnd?;
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            Some(unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 })
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    /// Start or update a Win32 timer on this pin's native HWND (e.g. for Dynamic Pin playback).
    pub fn set_timer(&self, timer_id: usize, interval_ms: u32) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::SetTimer;
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = SetTimer(Some(hwnd), timer_id, interval_ms.max(16), None);
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (timer_id, interval_ms);
        }
    }

    /// Stop a Win32 timer on this pin's native HWND.
    pub fn kill_timer(&self, timer_id: usize) {
        if self.mode == PinRuntimeMode::Headless {
            return;
        }
        #[cfg(target_os = "windows")]
        if let Some(raw) = self.hwnd {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::KillTimer;
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = KillTimer(Some(hwnd), timer_id);
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = timer_id;
        }
    }

    /// Destroy the native Win32 HWND and cached DIB section immediately.
    pub fn destroy(&mut self) {
        #[cfg(target_os = "windows")]
        {
            // Release cached GDI DIB/DC strictly BEFORE destroying the HWND.
            self.cached_dib = None;
            self.last_style_sig = None;
            if let Some(raw) = self.hwnd.take() {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_USERDATA};
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                destroy_hwnd_raw(raw);
            }
            if let Some(ptr) = self.user_data_ptr.take() {
                unsafe {
                    drop(Box::from_raw(ptr));
                }
            }
        }
    }
}

impl Drop for NativePinWindow {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Non-blocking Win32 message pump scoped strictly to owned pin / companion strip HWNDs.
///
/// Uses `PeekMessageW(..., Some(hwnd), 0, 0, PM_REMOVE)` per owned HWND so thread-level
/// `WM_QUIT` and `app-shell`'s `WM_HOTKEY` messages are NEVER pulled or swallowed!
pub fn pump_pin_hwnds_nonblocking(hwnds: &[isize]) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, IsWindow, PeekMessageW, PostQuitMessage, TranslateMessage, MSG,
            PM_REMOVE, WM_QUIT,
        };
        for &raw in hwnds {
            if raw == 0 {
                continue;
            }
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
                continue;
            }
            let mut msg = MSG::default();
            let mut budget = 32u32;
            while budget > 0 {
                let has =
                    unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() };
                if !has {
                    break;
                }
                if msg.message == WM_QUIT {
                    // Win32 `PeekMessageW(Some(hwnd), 0, 0, PM_REMOVE)` can still surface the
                    // thread-level `WM_QUIT` flag; immediately restore it for `app-shell`'s main
                    // message loop and stop pumping!
                    unsafe {
                        PostQuitMessage(msg.wParam.0 as i32);
                    }
                    return;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                budget -= 1;
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnds;
    }
}

/// Legacy compatibility stub — intentionally a no-op so `PeekMessageW(None, ...)` can NEVER
/// swallow `WM_QUIT` or `WM_HOTKEY` belonging to `app-shell`. Use [`pump_pin_hwnds_nonblocking`]
/// (called automatically by `PinManager::pump_native_messages`).
pub fn pump_pin_messages_nonblocking() {}

pub(crate) fn initial_pin_rect(
    rect: PhysicalRect,
    placement: core_types::config::PinPlacement,
) -> PhysicalRect {
    use core_types::config::PinPlacement;
    let point = match placement {
        PinPlacement::AtCapturePosition => return rect,
        PinPlacement::PrimaryMonitorCenter => PhysicalPoint::new(0, 0),
        PinPlacement::AtCursor | PinPlacement::CursorMonitorCenter => {
            query_cursor_pos().unwrap_or(rect.origin())
        }
    };
    if placement == PinPlacement::AtCursor {
        return PhysicalRect::new(point.x, point.y, rect.width, rect.height);
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        };
        let monitor = MonitorFromPoint(POINT { x: point.x, y: point.y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let work = info.rcWork;
            let x = work.left + (work.right - work.left - rect.width as i32).max(0) / 2;
            let y = work.top + (work.bottom - work.top - rect.height as i32).max(0) / 2;
            return PhysicalRect::new(x, y, rect.width, rect.height);
        }
    }
    rect
}

/// Query the current desktop cursor position in physical virtual-screen coordinates.
pub fn query_cursor_pos() -> Option<PhysicalPoint> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt).is_ok() } {
            Some(PhysicalPoint::new(pt.x, pt.y))
        } else {
            None
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
fn pin_class_name_wide() -> Vec<u16> {
    "SwiftPinFloatingWindowClass\0".encode_utf16().collect()
}

#[cfg(target_os = "windows")]
static PIN_CLASS_REGISTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "windows")]
fn ensure_pin_window_class() -> Result<(), PinError> {
    use std::sync::atomic::Ordering;
    if PIN_CLASS_REGISTERED.load(Ordering::Acquire) {
        return Ok(());
    }
    use windows::core::PCWSTR;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadCursorW, RegisterClassExW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, WNDCLASSEXW,
    };

    let hinst = unsafe { GetModuleHandleW(None) }
        .map_err(|e| PinError::WindowCreate(format!("GetModuleHandleW failed: {e}")))?;
    let class_name = pin_class_name_wide();
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(pin_wnd_proc),
        hInstance: hinst.into(),
        hCursor: cursor,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        // ERROR_CLASS_ALREADY_EXISTS (1410) is benign across parallel test threads.
        let err = unsafe { windows::Win32::Foundation::GetLastError() };
        if err.0 != 1410 {
            return Err(PinError::WindowCreate(format!(
                "RegisterClassExW failed with Win32 error {}",
                err.0
            )));
        }
    }
    PIN_CLASS_REGISTERED.store(true, Ordering::Release);
    Ok(())
}

#[cfg(target_os = "windows")]
fn create_aux_layered_hwnd(
    rect: PhysicalRect,
    pin_id: PinId,
    events: Option<Arc<Mutex<VecDeque<NativeWindowInput>>>>,
    notify: Arc<PinNotifyTarget>,
) -> Result<(isize, Option<*mut NativeWndUserData>), PinError> {
    ensure_pin_window_class()?;
    use windows::core::PCWSTR;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, SetWindowLongPtrW, ShowWindow, GWLP_USERDATA, SW_SHOWNOACTIVATE,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    let hinst = unsafe { GetModuleHandleW(None) }
        .map_err(|e| PinError::WindowCreate(format!("GetModuleHandleW failed: {e}")))?;
    let class_name = pin_class_name_wide();
    let title: Vec<u16> = "Pip 点影穿透控制条\0".encode_utf16().collect();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            rect.x,
            rect.y,
            rect.width.max(1) as i32,
            rect.height.max(1) as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }
    .map_err(|e| PinError::WindowCreate(format!("CreateWindowExW (strip) failed: {e}")))?;

    let ud_ptr = events.map(|ev_queue| {
        let ud = Box::new(NativeWndUserData {
            pin_id,
            is_click_through_strip: true,
            click_through: false,
            allow_border_resize: false,
            transparency_mode: TransparencyHitMode::AcceptMouse,
            alpha_mask_dims: (0, 0),
            alpha_mask: Vec::new(),
            ocr_hover_boxes: Vec::new(),
            direct_drag_cfg: DirectDragConfig::default(),
            direct_drag: Mutex::new(None),
            in_direct_set_window_pos: AtomicBool::new(false),
            last_timer_ms: std::sync::atomic::AtomicU64::new(0),
            events: ev_queue,
            notify,
        });
        let ptr = Box::into_raw(ud);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }
        ptr
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    Ok((hwnd.0 as isize, ud_ptr))
}

#[cfg(target_os = "windows")]
fn destroy_hwnd_raw(raw: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, IsWindow};
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    if !hwnd.0.is_null() && unsafe { IsWindow(Some(hwnd)).as_bool() } {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Exact branchless `(x + 127) / 255` identity for all `x = c * a` (`c, a in 0..=255`).
/// Compiles without hardware `div`, enabling full LLVM SSE4.1/AVX2 auto-vectorization at `opt-level = 3`.
#[inline(always)]
pub fn div255_round(x: u32) -> u8 {
    let t = x + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// Horizontal Q8 integer bilinear pass from a single source BGRA row into a contiguous `dst_w * 4` row.
#[inline]
fn resample_row_horizontal_q8(
    src_row: &[u8],
    x_lut: &[(u32, u32, u16, u16)],
    out_row: &mut [u8],
) {
    for (&(x0, x1, wx0, wx1), dst_px) in x_lut.iter().zip(out_row.chunks_exact_mut(4)) {
        let i0 = x0 as usize;
        let i1 = x1 as usize;
        let w0 = wx0 as u32;
        let w1 = wx1 as u32;
        dst_px[0] = ((src_row[i0] as u32 * w0 + src_row[i1] as u32 * w1 + 128) >> 8) as u8;
        dst_px[1] = ((src_row[i0 + 1] as u32 * w0 + src_row[i1 + 1] as u32 * w1 + 128) >> 8) as u8;
        dst_px[2] = ((src_row[i0 + 2] as u32 * w0 + src_row[i1 + 2] as u32 * w1 + 128) >> 8) as u8;
        dst_px[3] = ((src_row[i0 + 3] as u32 * w0 + src_row[i1 + 3] as u32 * w1 + 128) >> 8) as u8;
    }
}

/// High-throughput separable Q8 integer bilinear / nearest / 1:1 BGRA resampler + fused alpha
/// premultiply (`AC_SRC_ALPHA`). Under `[profile.release.package.pin-manager] opt-level = 3`,
/// LLVM auto-vectorizes the contiguous vertical blend & premultiply loops to AVX2/SSE4.1 SIMD!
pub fn resample_and_premultiply_bgra(
    frame: &BgraFrame,
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    smooth_scaling: bool,
    scratch: &mut ResampleScratch,
) {
    let w = dst_w.max(1);
    resample_and_premultiply_bgra_strided_roi(
        frame,
        None,
        dst,
        (w as usize) * 4,
        w,
        dst_h.max(1),
        smooth_scaling,
        scratch,
    );
}

/// Strided + optional source-ROI separable Q8 integer bilinear / nearest / 1:1 BGRA resampler +
/// fused alpha premultiply straight into a reusable `CachedDib` (ZERO temporary `Vec<u8>`
/// allocations on wheel zoom, deferred sharpen, or Thumbnail/ROI viewport panning!).
#[allow(clippy::too_many_arguments)]
pub fn resample_and_premultiply_bgra_strided_roi(
    frame: &BgraFrame,
    src_roi: Option<RectF>,
    dst: &mut [u8],
    dst_stride_bytes: usize,
    dst_w: u32,
    dst_h: u32,
    smooth_scaling: bool,
    scratch: &mut ResampleScratch,
) {
    let w = dst_w.max(1);
    let h = dst_h.max(1);
    let sw = frame.width.max(1);
    let sh = frame.height.max(1);
    let src_stride = frame.stride as usize;
    let dst_row_bytes = (w as usize) * 4;

    if src_roi.is_none() && w == sw && h == sh {
        for dy in 0..h as usize {
            let src_row = &frame.data[dy * src_stride..dy * src_stride + dst_row_bytes];
            let dst_off = dy * dst_stride_bytes;
            let dst_row = &mut dst[dst_off..dst_off + dst_row_bytes];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                let a = s[3] as u32;
                d[0] = div255_round(s[0] as u32 * a);
                d[1] = div255_round(s[1] as u32 * a);
                d[2] = div255_round(s[2] as u32 * a);
                d[3] = a as u8;
            }
        }
        return;
    }

    let (roi_x, roi_y, roi_w, roi_h) = if let Some(r) = src_roi {
        let rx = r.x.clamp(0.0, (sw.saturating_sub(1)) as f32) as f64;
        let ry = r.y.clamp(0.0, (sh.saturating_sub(1)) as f32) as f64;
        let rw = r.width.max(1.0).min((sw as f32 - rx as f32).max(1.0)) as f64;
        let rh = r.height.max(1.0).min((sh as f32 - ry as f32).max(1.0)) as f64;
        (rx, ry, rw, rh)
    } else {
        (0.0, 0.0, sw as f64, sh as f64)
    };
    let rx_key = (roi_x as f32).to_bits();
    let rw_key = (roi_w as f32).to_bits();

    if smooth_scaling && sw > 1 && sh > 1 {
        let lut_key = (sw, w, rx_key, rw_key, true);
        // Rebuild X lookup table ONLY when source ROI X / width or destination width changes.
        if scratch.last_key != lut_key || scratch.x_lut_bilinear.len() != w as usize {
            scratch.x_lut_bilinear.clear();
            scratch.x_lut_bilinear.reserve(w as usize);
            let scale_x = roi_w / (w as f64);
            let max_sx = (sw - 1) as f64;
            for dx in 0..w {
                let fx = (roi_x + (dx as f64 + 0.5) * scale_x - 0.5).clamp(0.0, max_sx);
                let x0 = fx.floor() as u32;
                let x1 = (x0 + 1).min(sw - 1);
                let wx1 = ((fx - x0 as f64) * 256.0).round().clamp(0.0, 256.0) as u16;
                let wx0 = 256 - wx1;
                scratch.x_lut_bilinear.push((x0 * 4, x1 * 4, wx0, wx1));
            }
            scratch.last_key = lut_key;
        }

        if scratch.row_a.len() != dst_row_bytes {
            scratch.row_a.resize(dst_row_bytes, 0);
        }
        if scratch.row_b.len() != dst_row_bytes {
            scratch.row_b.resize(dst_row_bytes, 0);
        }

        let scale_y = roi_h / (h as f64);
        let max_sy = (sh - 1) as f64;
        let mut cached_y_a: usize = usize::MAX;
        let mut cached_y_b: usize = usize::MAX;

        for dy in 0..h {
            let fy = (roi_y + (dy as f64 + 0.5) * scale_y - 0.5).clamp(0.0, max_sy);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min((sh - 1) as usize);
            let wy1 = ((fy - y0 as f64) * 256.0).round().clamp(0.0, 256.0) as u32;
            let wy0 = 256 - wy1;

            // Reuse already horizontally-resampled rows across consecutive output lines!
            if cached_y_a != y0 {
                if cached_y_b == y0 {
                    std::mem::swap(&mut scratch.row_a, &mut scratch.row_b);
                    std::mem::swap(&mut cached_y_a, &mut cached_y_b);
                } else {
                    let s0 = &frame.data[y0 * src_stride..y0 * src_stride + (sw as usize) * 4];
                    resample_row_horizontal_q8(s0, &scratch.x_lut_bilinear, &mut scratch.row_a);
                    cached_y_a = y0;
                }
            }
            if y1 != y0 && cached_y_b != y1 {
                let s1 = &frame.data[y1 * src_stride..y1 * src_stride + (sw as usize) * 4];
                resample_row_horizontal_q8(s1, &scratch.x_lut_bilinear, &mut scratch.row_b);
                cached_y_b = y1;
            }

            let dst_off = (dy as usize) * dst_stride_bytes;
            let dst_row = &mut dst[dst_off..dst_off + dst_row_bytes];
            if y0 == y1 || wy1 == 0 {
                for (s, d) in scratch
                    .row_a
                    .chunks_exact(4)
                    .zip(dst_row.chunks_exact_mut(4))
                {
                    let a = s[3] as u32;
                    d[0] = div255_round(s[0] as u32 * a);
                    d[1] = div255_round(s[1] as u32 * a);
                    d[2] = div255_round(s[2] as u32 * a);
                    d[3] = a as u8;
                }
            } else {
                // Contiguous linear vertical blend + fused premultiply (auto-vectorized to AVX2/SSE!)
                for ((a_px, b_px), d) in scratch
                    .row_a
                    .chunks_exact(4)
                    .zip(scratch.row_b.chunks_exact(4))
                    .zip(dst_row.chunks_exact_mut(4))
                {
                    let b = (a_px[0] as u32 * wy0 + b_px[0] as u32 * wy1 + 128) >> 8;
                    let g = (a_px[1] as u32 * wy0 + b_px[1] as u32 * wy1 + 128) >> 8;
                    let r = (a_px[2] as u32 * wy0 + b_px[2] as u32 * wy1 + 128) >> 8;
                    let a = (a_px[3] as u32 * wy0 + b_px[3] as u32 * wy1 + 128) >> 8;
                    d[0] = div255_round(b * a);
                    d[1] = div255_round(g * a);
                    d[2] = div255_round(r * a);
                    d[3] = a as u8;
                }
            }
        }
    } else {
        // Nearest-neighbor stride preview with precomputed X LUT + branchless premultiply
        let lut_key = (sw, w, rx_key, rw_key, false);
        if scratch.last_key != lut_key || scratch.x_lut_nearest.len() != w as usize {
            scratch.x_lut_nearest.clear();
            scratch.x_lut_nearest.reserve(w as usize);
            if src_roi.is_none() {
                for dx in 0..w {
                    let sx = ((dx as u64) * (sw as u64) / (w as u64)).min((sw - 1) as u64) as usize;
                    scratch.x_lut_nearest.push(sx * 4);
                }
            } else {
                let scale_x = roi_w / (w as f64);
                let max_sx = (sw - 1) as isize;
                for dx in 0..w {
                    let sx = ((roi_x + (dx as f64 + 0.5) * scale_x).floor() as isize)
                        .clamp(0, max_sx) as usize;
                    scratch.x_lut_nearest.push(sx * 4);
                }
            }
            scratch.last_key = lut_key;
        }
        let scale_y = roi_h / (h as f64);
        let max_sy = (sh - 1) as isize;
        for dy in 0..h {
            let sy = if src_roi.is_none() {
                ((dy as u64) * (sh as u64) / (h as u64)).min((sh - 1) as u64) as usize
            } else {
                ((roi_y + (dy as f64 + 0.5) * scale_y).floor() as isize).clamp(0, max_sy) as usize
            };
            let src_row = &frame.data[sy * src_stride..];
            let dst_off = (dy as usize) * dst_stride_bytes;
            let dst_row = &mut dst[dst_off..dst_off + dst_row_bytes];
            for (&s_off, d) in scratch
                .x_lut_nearest
                .iter()
                .zip(dst_row.chunks_exact_mut(4))
            {
                let a = src_row[s_off + 3] as u32;
                d[0] = div255_round(src_row[s_off] as u32 * a);
                d[1] = div255_round(src_row[s_off + 1] as u32 * a);
                d[2] = div255_round(src_row[s_off + 2] as u32 * a);
                d[3] = a as u8;
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn present_layered_bgra(
    hwnd_raw: isize,
    cached_dib_slot: Option<&mut Option<CachedDib>>,
    frame: &BgraFrame,
    rect: PhysicalRect,
    opacity: f32,
    smooth_scaling: bool,
) -> Result<(), PinError> {
    present_layered_bgra_ex(
        hwnd_raw,
        cached_dib_slot,
        frame,
        None,
        rect,
        opacity,
        smooth_scaling,
        false,
        None,
        None,
        &[],
        None,
        false,
    )
    .map(|_| ())
}

#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
fn present_layered_bgra_ex(
    hwnd_raw: isize,
    cached_dib_slot: Option<&mut Option<CachedDib>>,
    frame: &BgraFrame,
    src_roi: Option<RectF>,
    rect: PhysicalRect,
    opacity: f32,
    smooth_scaling: bool,
    show_shadow_if_roi: bool,
    click_through_halo_if_roi: Option<RgbaColor>,
    border: Option<(RgbaColor, u32)>,
    ocr_client_rects: &[RectF],
    quick_menu_overlay: Option<(&BgraFrame, RectF)>,
    allow_headroom: bool,
) -> Result<bool, PinError> {
    use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
    use windows::Win32::Graphics::Gdi::{
        GetDC, ReleaseDC, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

    let w = rect.width.max(1);
    let h = rect.height.max(1);
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);

    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err(PinError::Render("GetDC(None) failed".into()));
        }

        let mut transient_dib: Option<CachedDib> = None;
        let dib_slot = cached_dib_slot.unwrap_or(&mut transient_dib);

        let needs_alloc = match dib_slot.as_ref() {
            None => true,
            Some(d) => {
                if w > d.cap_w || h > d.cap_h {
                    true
                } else if allow_headroom {
                    // Reuse existing DIB across zoom ticks unless shrunk below 1/3 capacity area!
                    (w as u64).saturating_mul(h as u64).saturating_mul(3)
                        < (d.cap_w as u64).saturating_mul(d.cap_h as u64)
                } else {
                    // Exact present reuses when fitting within 2x area (avoids realloc after zoom).
                    (w as u64).saturating_mul(h as u64).saturating_mul(2)
                        < (d.cap_w as u64).saturating_mul(d.cap_h as u64)
                }
            }
        };

        let mut did_alloc = false;
        if needs_alloc {
            let (cap_w, cap_h) = if allow_headroom && dib_slot.is_some() {
                (
                    (w.saturating_mul(5) / 4).max(w).min(8192),
                    (h.saturating_mul(5) / 4).max(h).min(8192),
                )
            } else {
                (w, h)
            };
            *dib_slot = None; // Drop old DIB first so peak memory doesn't overlap!
            match CachedDib::create(hdc_screen, cap_w, cap_h, w, h) {
                Ok(new_dib) => {
                    *dib_slot = Some(new_dib);
                    did_alloc = true;
                }
                Err(e) => {
                    let _ = ReleaseDC(None, hdc_screen);
                    return Err(e);
                }
            }
        }

        let dib = dib_slot.as_mut().unwrap();
        dib.width = w;
        dib.height = h;
        dib.invalidate_overlay_cache();

        let stride = dib.stride_bytes();
        let dst_len = (dib.cap_w as usize) * (dib.cap_h as usize) * 4;
        let dst = std::slice::from_raw_parts_mut(dib.bits, dst_len);
        resample_and_premultiply_bgra_strided_roi(
            frame,
            src_roi,
            dst,
            stride,
            w,
            h,
            smooth_scaling,
            &mut dib.scratch,
        );
        if src_roi.is_some() {
            paint_premul_static_edges_bgra(
                dst,
                stride,
                w,
                h,
                show_shadow_if_roi,
                click_through_halo_if_roi,
            );
        }

        let has_overlay = !ocr_client_rects.is_empty() || quick_menu_overlay.is_some();
        if has_overlay {
            dib.ensure_clean_overlay_base();
            let dst = std::slice::from_raw_parts_mut(dib.bits, dst_len);
            if !ocr_client_rects.is_empty() {
                blend_ocr_selection_rects_premul_bgra(dst, stride, w, h, ocr_client_rects);
                for &r in ocr_client_rects {
                    let x0 = r.x.floor().max(0.0).min(w as f32) as i32;
                    let y0 = r.y.floor().max(0.0).min(h as f32) as i32;
                    let x1 = r.right().ceil().max(0.0).min(w as f32) as i32;
                    let y1 = r.bottom().ceil().max(0.0).min(h as f32) as i32;
                    if x1 > x0 && y1 > y0 {
                        dib.overlay_dirty_rects.push(PhysicalRect::new(
                            x0,
                            y0,
                            (x1 - x0) as u32,
                            (y1 - y0) as u32,
                        ));
                    }
                }
            }
            if let Some((qm_frame, qm_rect)) = quick_menu_overlay
                && let Some(dirty) =
                    blit_straight_bgra_onto_premul_scaled(dst, stride, w, h, qm_frame, qm_rect)
            {
                dib.overlay_dirty_rects.push(dirty);
            }
        }

        let dst = std::slice::from_raw_parts_mut(dib.bits, dst_len);
        if let Some((bc, bw)) = border {
            paint_premul_border_bgra(dst, stride, w, h, bc, bw);
        }
        dib.painted_border = border;

        let pt_dst = POINT { x: rect.x, y: rect.y };
        let size = SIZE { cx: w as i32, cy: h as i32 };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (opacity.clamp(0.1, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let res = UpdateLayeredWindow(
            hwnd,
            Some(hdc_screen),
            Some(&pt_dst),
            Some(&size),
            Some(dib.hdc_mem),
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );

        let _ = ReleaseDC(None, hdc_screen);
        res.map(|()| did_alloc)
            .map_err(|e| PinError::Render(format!("UpdateLayeredWindow failed: {e}")))
    }
}

#[cfg(target_os = "windows")]
fn monotonic_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

#[cfg(target_os = "windows")]
fn cached_cursor_arrow() -> Option<windows::Win32::UI::WindowsAndMessaging::HCURSOR> {
    static HANDLE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let raw = *HANDLE.get_or_init(|| unsafe {
        windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
            None,
            windows::Win32::UI::WindowsAndMessaging::IDC_ARROW,
        )
        .map_or(0, |h| h.0 as isize)
    });
    (raw != 0).then_some(windows::Win32::UI::WindowsAndMessaging::HCURSOR(
        raw as *mut core::ffi::c_void,
    ))
}

#[cfg(target_os = "windows")]
fn cached_cursor_ibeam() -> Option<windows::Win32::UI::WindowsAndMessaging::HCURSOR> {
    static HANDLE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let raw = *HANDLE.get_or_init(|| unsafe {
        windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
            None,
            windows::Win32::UI::WindowsAndMessaging::IDC_IBEAM,
        )
        .map_or(0, |h| h.0 as isize)
    });
    (raw != 0).then_some(windows::Win32::UI::WindowsAndMessaging::HCURSOR(
        raw as *mut core::ffi::c_void,
    ))
}

/// Immediately move the dragged pin HWND (and any multi-selected follower HWNDs atomically via
/// `BeginDeferWindowPos`/`DeferWindowPos`/`EndDeferWindowPos`) right inside `pin_wnd_proc(WM_MOUSEMOVE)`!
#[cfg(target_os = "windows")]
unsafe fn apply_direct_drag_move_win32(
    hwnd: windows::Win32::Foundation::HWND,
    new_origin: PhysicalPoint,
    follower_moves: &[(PinId, isize, PhysicalPoint)],
    in_direct_flag: &AtomicBool,
) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, IsWindow, SetWindowPos,
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };

    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
    in_direct_flag.store(true, Ordering::Release);

    if follower_moves.is_empty() {
        let _ = unsafe { SetWindowPos(hwnd, None, new_origin.x, new_origin.y, 0, 0, flags) };
    } else {
        let mut batch_ok = false;
        if let Ok(mut hdwp) = unsafe { BeginDeferWindowPos((1 + follower_moves.len()) as i32) } {
            if let Ok(next) =
                unsafe { DeferWindowPos(hdwp, hwnd, None, new_origin.x, new_origin.y, 0, 0, flags) }
            {
                hdwp = next;
                let mut all_deferred = true;
                for &(_, fhwnd_raw, forigin) in follower_moves {
                    if fhwnd_raw == 0 {
                        continue;
                    }
                    let fhwnd = HWND(fhwnd_raw as *mut core::ffi::c_void);
                    if !unsafe { IsWindow(Some(fhwnd)).as_bool() } {
                        continue;
                    }
                    match unsafe {
                        DeferWindowPos(hdwp, fhwnd, None, forigin.x, forigin.y, 0, 0, flags)
                    } {
                        Ok(nh) => hdwp = nh,
                        Err(_) => {
                            all_deferred = false;
                            break;
                        }
                    }
                }
                if all_deferred {
                    batch_ok = unsafe { EndDeferWindowPos(hdwp).is_ok() };
                }
            }
        }
        if !batch_ok {
            let _ = unsafe { SetWindowPos(hwnd, None, new_origin.x, new_origin.y, 0, 0, flags) };
            for &(_, fhwnd_raw, forigin) in follower_moves {
                if fhwnd_raw == 0 {
                    continue;
                }
                let fhwnd = HWND(fhwnd_raw as *mut core::ffi::c_void);
                if unsafe { IsWindow(Some(fhwnd)).as_bool() } {
                    let _ =
                        unsafe { SetWindowPos(fhwnd, None, forigin.x, forigin.y, 0, 0, flags) };
                }
            }
        }
    }

    in_direct_flag.store(false, Ordering::Release);
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn pin_wnd_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::{HWND, LRESULT, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_F4, VK_LWIN, VK_MENU,
        VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IsWindow, SetCursor,
        GWLP_USERDATA, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
        HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, WM_CAPTURECHANGED, WM_CLOSE, WM_CONTEXTMENU,
        WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK,
        WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONDBLCLK,
        WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSKEYDOWN, WM_TIMER, WM_WINDOWPOSCHANGED,
        WM_XBUTTONDOWN, WM_XBUTTONUP,
    };

    let ud_raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ud_raw == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let ud = unsafe { &*(ud_raw as *const NativeWndUserData) };

    let push_and_notify = |ev: NativeWindowInput| {
        ud.events.lock().push_back(ev);
        ud.notify.signal();
    };

    let read_mods = || -> (KeyModifiers, bool) {
        unsafe {
            let mods = KeyModifiers {
                ctrl: (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0,
                shift: (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0,
                alt: (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0,
            };
            let win = ((GetKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0)
                || ((GetKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0);
            (mods, win)
        }
    };

    let decode_client_and_screen = |lp: isize| -> (PointF, PhysicalPoint) {
        let cx = (lp & 0xFFFF) as i16 as i32;
        let cy = ((lp >> 16) & 0xFFFF) as i16 as i32;
        let mut pt = POINT { x: cx, y: cy };
        let (sx, sy) = if unsafe { ClientToScreen(hwnd, &mut pt).as_bool() } {
            (pt.x, pt.y)
        } else {
            let mut wr = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut wr).is_ok() } {
                (wr.left + cx, wr.top + cy)
            } else {
                (cx, cy)
            }
        };
        (PointF::new(cx as f32, cy as f32), PhysicalPoint::new(sx, sy))
    };

    // Dedicated companion ClickThroughMiniStrip HWND handling
    if ud.is_click_through_strip {
        return match msg {
            WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            WM_LBUTTONDOWN => {
                unsafe {
                    SetCapture(hwnd);
                }
                let (_, screen_pt) = decode_client_and_screen(lparam.0);
                push_and_notify(NativeWindowInput::StripPointerDown {
                    pin_id: ud.pin_id,
                    screen_pt,
                });
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (_, screen_pt) = decode_client_and_screen(lparam.0);
                {
                    let mut q = ud.events.lock();
                    if let Some(NativeWindowInput::StripPointerMove {
                        pin_id,
                        screen_pt: prev_pt,
                    }) = q.back_mut()
                        && *pin_id == ud.pin_id
                    {
                        *prev_pt = screen_pt;
                    } else {
                        q.push_back(NativeWindowInput::StripPointerMove {
                            pin_id: ud.pin_id,
                            screen_pt,
                        });
                    }
                }
                ud.notify.signal();
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                unsafe {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                let (_, screen_pt) = decode_client_and_screen(lparam.0);
                push_and_notify(NativeWindowInput::StripPointerUp {
                    pin_id: ud.pin_id,
                    screen_pt,
                });
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                push_and_notify(NativeWindowInput::StripCaptureLost { pin_id: ud.pin_id });
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        };
    }

    match msg {
        WM_SETCURSOR => {
            let hit = (lparam.0 & 0xFFFF) as u32;
            if hit == HTCLIENT && !ud.ocr_hover_boxes.is_empty() {
                let (mods, _) = read_mods();
                let mut cur = POINT::default();
                let mut wr = RECT::default();
                if !mods.alt
                    && unsafe { GetCursorPos(&mut cur).is_ok() }
                    && unsafe { GetWindowRect(hwnd, &mut wr).is_ok() }
                {
                    let w = (wr.right - wr.left).max(1) as f32;
                    let h = (wr.bottom - wr.top).max(1) as f32;
                    let nx = (cur.x - wr.left) as f32 / w;
                    let ny = (cur.y - wr.top) as f32 / h;
                    let npt = PointF::new(nx, ny);
                    if ud.ocr_hover_boxes.iter().any(|r| r.contains(npt)) {
                        if let Some(ibeam) = cached_cursor_ibeam() {
                            unsafe {
                                let _ = SetCursor(Some(ibeam));
                            }
                            return LRESULT(1);
                        }
                    }
                }
                if let Some(arrow) = cached_cursor_arrow() {
                    unsafe {
                        let _ = SetCursor(Some(arrow));
                    }
                    return LRESULT(1);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCHITTEST => {
            if ud.click_through {
                return LRESULT(HTTRANSPARENT as isize);
            }
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut wr = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut wr).is_ok() } {
                let w = (wr.right - wr.left).max(1);
                let h = (wr.bottom - wr.top).max(1);
                let lx = sx - wr.left;
                let ly = sy - wr.top;

                // Transparent pixel hit-test pass-through for Image Pins with IgnoreMouse
                if ud.transparency_mode == TransparencyHitMode::IgnoreMouse
                    && ud.alpha_mask_dims.0 > 0
                    && ud.alpha_mask_dims.1 > 0
                    && lx >= 0
                    && ly >= 0
                    && lx < w
                    && ly < h
                {
                    let mx = ((lx as u64) * (ud.alpha_mask_dims.0 as u64) / (w as u64))
                        .min((ud.alpha_mask_dims.0 - 1) as u64) as usize;
                    let my = ((ly as u64) * (ud.alpha_mask_dims.1 as u64) / (h as u64))
                        .min((ud.alpha_mask_dims.1 - 1) as u64) as usize;
                    let idx = my * (ud.alpha_mask_dims.0 as usize) + mx;
                    if ud.alpha_mask.get(idx).copied().unwrap_or(255) == 0 {
                        return LRESULT(HTTRANSPARENT as isize);
                    }
                }

                if ud.allow_border_resize {
                    const EDGE: i32 = 6;
                    let left = lx <= EDGE;
                    let right = lx >= w - EDGE;
                    let top = ly <= EDGE;
                    let bottom = ly >= h - EDGE;
                    let ht = match (left, right, top, bottom) {
                        (true, _, true, _) => HTTOPLEFT,
                        (_, true, true, _) => HTTOPRIGHT,
                        (true, _, _, true) => HTBOTTOMLEFT,
                        (_, true, _, true) => HTBOTTOMRIGHT,
                        (true, _, _, _) => HTLEFT,
                        (_, true, _, _) => HTRIGHT,
                        (_, _, true, _) => HTTOP,
                        (_, _, _, true) => HTBOTTOM,
                        _ => HTCLIENT,
                    };
                    return LRESULT(ht as isize);
                }
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let cursor = PhysicalPoint::new(sx, sy);
            let (mods, win) = read_mods();
            // Coalesce rapid wheel ticks for the same pin & modifiers before dispatching!
            {
                let mut q = ud.events.lock();
                if let Some(NativeWindowInput::Wheel {
                    pin_id,
                    delta: prev_delta,
                    cursor: prev_cursor,
                    mods: prev_mods,
                    win: prev_win,
                }) = q.back_mut()
                    && *pin_id == ud.pin_id
                    && *prev_mods == mods
                    && *prev_win == win
                {
                    let merged = prev_delta.saturating_add(delta);
                    if merged == 0 {
                        q.pop_back();
                    } else {
                        *prev_delta = merged;
                        *prev_cursor = cursor;
                    }
                } else if delta != 0 {
                    q.push_back(NativeWindowInput::Wheel {
                        pin_id: ud.pin_id,
                        delta,
                        cursor,
                        mods,
                        win,
                    });
                }
            }
            ud.notify.signal();
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            unsafe {
                SetCapture(hwnd);
            }
            let (client_pt, cursor) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::MiddleClick {
                pin_id: ud.pin_id,
                client_pt,
                cursor,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
            }
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::MiddleButtonUp {
                pin_id: ud.pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_MBUTTONDBLCLK => {
            let (client_pt, cursor) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::MiddleDoubleClick {
                pin_id: ud.pin_id,
                client_pt,
                cursor,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            unsafe {
                SetCapture(hwnd);
            }
            let (client_pt, fallback_screen) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();

            let mut wr = RECT::default();
            let has_wr = unsafe { GetWindowRect(hwnd, &mut wr).is_ok() };
            let win_w = if has_wr { (wr.right - wr.left).max(1) as f32 } else { 1.0 };
            let win_h = if has_wr { (wr.bottom - wr.top).max(1) as f32 } else { 1.0 };
            let norm_pt = PointF::new(client_pt.x / win_w, client_pt.y / win_h);

            let hit_quick_menu = !mods.alt
                && ud
                    .direct_drag_cfg
                    .quick_menu_norm_bounds
                    .is_some_and(|r| r.contains(norm_pt));
            let hit_ocr_word =
                !mods.alt && ud.ocr_hover_boxes.iter().any(|r| r.contains(norm_pt));

            let plain_direct = !mods.ctrl
                && !mods.shift
                && !mods.alt
                && !win
                && ud.direct_drag_cfg.allow_plain_left_drag
                && !ud.direct_drag_cfg.ocr_selectable_complex
                && !hit_quick_menu
                && !hit_ocr_word;
            let alt_direct = !mods.ctrl
                && !mods.shift
                && mods.alt
                && !win
                && ud.direct_drag_cfg.allow_alt_left_drag;

            if has_wr && (plain_direct || alt_direct) {
                let mut cur = POINT::default();
                let start_cursor = if unsafe { GetCursorPos(&mut cur).is_ok() } {
                    PhysicalPoint::new(cur.x, cur.y)
                } else {
                    fallback_screen
                };
                let start_origin = PhysicalPoint::new(wr.left, wr.top);
                let size = ((wr.right - wr.left).max(1) as u32, (wr.bottom - wr.top).max(1) as u32);
                let mut followers = Vec::with_capacity(ud.direct_drag_cfg.followers.len());
                for &(fid, fhwnd_raw) in &ud.direct_drag_cfg.followers {
                    if fhwnd_raw == 0 {
                        continue;
                    }
                    let fhwnd = HWND(fhwnd_raw as *mut core::ffi::c_void);
                    let mut fwr = RECT::default();
                    if unsafe { IsWindow(Some(fhwnd)).as_bool() }
                        && unsafe { GetWindowRect(fhwnd, &mut fwr).is_ok() }
                    {
                        followers.push(DirectDragFollower {
                            pin_id: fid,
                            hwnd_raw: fhwnd_raw,
                            start_origin: PhysicalPoint::new(fwr.left, fwr.top),
                            size: (
                                (fwr.right - fwr.left).max(1) as u32,
                                (fwr.bottom - fwr.top).max(1) as u32,
                            ),
                        });
                    }
                }
                *ud.direct_drag.lock() = Some(DirectDragState::new(
                    ud.pin_id,
                    start_cursor,
                    start_origin,
                    size,
                    followers,
                ));
                push_and_notify(NativeWindowInput::DirectDragBegin {
                    pin_id: ud.pin_id,
                    client_pt,
                    screen_pt: start_cursor,
                    mods,
                    win,
                });
                return LRESULT(0);
            }

            push_and_notify(NativeWindowInput::PointerDown {
                pin_id: ud.pin_id,
                client_pt,
                screen_pt: fallback_screen,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // Zero-round-trip 1:1 hardware-cursor direct drag path: move window IMMEDIATELY
            // using absolute `GetCursorPos()` delta from drag start anchor BEFORE returning!
            let direct_step = {
                let mut guard = ud.direct_drag.lock();
                if let Some(ref mut drag) = *guard {
                    let mut cur = POINT::default();
                    if unsafe { GetCursorPos(&mut cur).is_ok() } {
                        let cursor_pt = PhysicalPoint::new(cur.x, cur.y);
                        Some((cursor_pt, drag.step(cursor_pt)))
                    } else {
                        Some((drag.start_cursor, None))
                    }
                } else {
                    None
                }
            };
            if let Some((cursor_pt, maybe_move)) = direct_step {
                if let Some((new_origin, follower_moves)) = maybe_move {
                    unsafe {
                        apply_direct_drag_move_win32(
                            hwnd,
                            new_origin,
                            &follower_moves,
                            &ud.in_direct_set_window_pos,
                        );
                    }
                    let follower_origins: Vec<(PinId, PhysicalPoint)> = follower_moves
                        .into_iter()
                        .map(|(fid, _, pos)| (fid, pos))
                        .collect();
                    let ts = monotonic_ms();
                    {
                        let mut q = ud.events.lock();
                        if let Some(NativeWindowInput::DirectDragSync {
                            pin_id,
                            screen_pt: prev_s,
                            new_origin: prev_o,
                            follower_origins: prev_f,
                            timestamp_ms: prev_ts,
                        }) = q.back_mut()
                            && *pin_id == ud.pin_id
                            && ts.saturating_sub(*prev_ts) < 12
                        {
                            *prev_s = cursor_pt;
                            *prev_o = new_origin;
                            *prev_f = follower_origins;
                            *prev_ts = ts;
                        } else {
                            q.push_back(NativeWindowInput::DirectDragSync {
                                pin_id: ud.pin_id,
                                screen_pt: cursor_pt,
                                new_origin,
                                follower_origins,
                                timestamp_ms: ts,
                            });
                        }
                    }
                    ud.notify.signal();
                }
                return LRESULT(0);
            }

            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            {
                let mut q = ud.events.lock();
                // Coalesce rapid 1000 Hz mouse packets arriving before the previous move drains!
                if let Some(NativeWindowInput::PointerMove {
                    pin_id,
                    client_pt: prev_c,
                    screen_pt: prev_s,
                    mods: prev_m,
                    win: prev_w,
                }) = q.back_mut()
                    && *pin_id == ud.pin_id
                    && *prev_m == mods
                    && *prev_w == win
                {
                    *prev_c = client_pt;
                    *prev_s = screen_pt;
                } else {
                    q.push_back(NativeWindowInput::PointerMove {
                        pin_id: ud.pin_id,
                        client_pt,
                        screen_pt,
                        mods,
                        win,
                    });
                }
            }
            ud.notify.signal();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
            }
            if let Some(mut drag) = ud.direct_drag.lock().take() {
                let mut cur = POINT::default();
                if unsafe { GetCursorPos(&mut cur).is_ok() }
                    && let Some((new_origin, follower_moves)) =
                        drag.step(PhysicalPoint::new(cur.x, cur.y))
                {
                    unsafe {
                        apply_direct_drag_move_win32(
                            hwnd,
                            new_origin,
                            &follower_moves,
                            &ud.in_direct_set_window_pos,
                        );
                    }
                }
                push_and_notify(NativeWindowInput::DirectDragEnd {
                    pin_id: ud.pin_id,
                    new_origin: drag.last_origin,
                    follower_origins: drag.current_follower_origins(),
                });
                return LRESULT(0);
            }
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::PointerUp {
                pin_id: ud.pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::DoubleClick {
                pin_id: ud.pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            unsafe {
                SetCapture(hwnd);
            }
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::RightButtonDown {
                pin_id: ud.pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
            }
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::RightButtonUp {
                pin_id: ud.pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_RBUTTONDBLCLK => {
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::RightDoubleClick {
                pin_id: ud.pin_id,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_XBUTTONDOWN => {
            unsafe {
                SetCapture(hwnd);
            }
            let button = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::XButtonDown {
                pin_id: ud.pin_id,
                button,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(1)
        }
        WM_XBUTTONUP => {
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
            }
            let button = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let (client_pt, screen_pt) = decode_client_and_screen(lparam.0);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::XButtonUp {
                pin_id: ud.pin_id,
                button,
                client_pt,
                screen_pt,
                mods,
                win,
            });
            LRESULT(1)
        }
        WM_CAPTURECHANGED => {
            if let Some(drag) = ud.direct_drag.lock().take() {
                push_and_notify(NativeWindowInput::DirectDragEnd {
                    pin_id: ud.pin_id,
                    new_origin: drag.last_origin,
                    follower_origins: drag.current_follower_origins(),
                });
            } else {
                push_and_notify(NativeWindowInput::CaptureLost { pin_id: ud.pin_id });
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let now = monotonic_ms();
            let prev = ud.last_timer_ms.swap(now, Ordering::AcqRel);
            let dt_ms = if prev == 0 {
                if wparam.0 == TIMER_ID_DYNAMIC_PLAYBACK { 16 } else { 100 }
            } else {
                now.saturating_sub(prev).clamp(1, 100) as u32
            };
            push_and_notify(NativeWindowInput::TimerTick {
                pin_id: ud.pin_id,
                timer_id: wparam.0,
                dt_ms,
            });
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
            push_and_notify(NativeWindowInput::ContextMenu {
                pin_id: ud.pin_id,
                client_pt: PointF::new(pt.x as f32, pt.y as f32),
                screen_pt: PhysicalPoint::new(sx, sy),
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            if msg == WM_SYSKEYDOWN && vk == VK_F4.0 {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let is_numpad = (0x60..=0x6F).contains(&vk);
            let (mods, win) = read_mods();
            push_and_notify(NativeWindowInput::KeyDown {
                pin_id: ud.pin_id,
                key: vk_to_pin_key(vk),
                vk,
                is_numpad,
                mods,
                win,
            });
            LRESULT(0)
        }
        WM_WINDOWPOSCHANGED => {
            if ud.in_direct_set_window_pos.load(Ordering::Acquire) {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            use windows::Win32::UI::WindowsAndMessaging::{SWP_NOSIZE, WINDOWPOS};
            let mut wr = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut wr).is_ok() } {
                let rect = PhysicalRect::from_ltrb(wr.left, wr.top, wr.right, wr.bottom);
                let size_changed = if lparam.0 != 0 {
                    let wp = unsafe { &*(lparam.0 as *const WINDOWPOS) };
                    (wp.flags.0 & SWP_NOSIZE.0) == 0
                } else {
                    true
                };
                {
                    let mut q = ud.events.lock();
                    if let Some(NativeWindowInput::Moved {
                        pin_id,
                        new_rect: prev_rect,
                    }) = q.back_mut()
                        && *pin_id == ud.pin_id
                    {
                        *prev_rect = rect;
                    } else {
                        q.push_back(NativeWindowInput::Moved {
                            pin_id: ud.pin_id,
                            new_rect: rect,
                        });
                    }
                }
                if size_changed {
                    ud.notify.signal();
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            push_and_notify(NativeWindowInput::CloseRequested {
                pin_id: ud.pin_id,
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(target_os = "windows")]
fn vk_to_pin_key(vk: u16) -> Option<PinKey> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_DOWN, VK_ESCAPE, VK_F2, VK_LEFT, VK_OEM_4, VK_OEM_6, VK_OEM_MINUS, VK_OEM_PLUS,
        VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
    };
    match vk {
        x if x == VK_ESCAPE.0 => Some(PinKey::Escape),
        x if x == VK_TAB.0 => Some(PinKey::Tab),
        x if x == VK_SPACE.0 => Some(PinKey::Space),
        x if x == VK_UP.0 => Some(PinKey::ArrowUp),
        x if x == VK_DOWN.0 => Some(PinKey::ArrowDown),
        x if x == VK_LEFT.0 => Some(PinKey::ArrowLeft),
        x if x == VK_RIGHT.0 => Some(PinKey::ArrowRight),
        x if x == VK_F2.0 => Some(PinKey::F2),
        x if x == VK_OEM_4.0 => Some(PinKey::BracketLeft),
        x if x == VK_OEM_6.0 => Some(PinKey::BracketRight),
        x if x == VK_OEM_MINUS.0 => Some(PinKey::Minus),
        x if x == VK_OEM_PLUS.0 => Some(PinKey::Equal),
        0x30 | 0x60 => Some(PinKey::Digit0),
        0x31 | 0x61 => Some(PinKey::Digit1),
        0x32 | 0x62 => Some(PinKey::Digit2),
        0x33 | 0x63 => Some(PinKey::Digit3),
        0x34 | 0x64 => Some(PinKey::Digit4),
        0x35 | 0x65 => Some(PinKey::Digit5),
        0x36 | 0x66 => Some(PinKey::Digit6),
        0x37 | 0x67 => Some(PinKey::Digit7),
        0x38 | 0x68 => Some(PinKey::Digit8),
        0x39 | 0x69 => Some(PinKey::Digit9),
        0x41 => Some(PinKey::CharA),
        0x42 => Some(PinKey::CharB),
        0x43 => Some(PinKey::CharC),
        0x44 => Some(PinKey::CharD),
        0x45 => Some(PinKey::CharE),
        0x46 => Some(PinKey::CharF),
        0x47 => Some(PinKey::CharG),
        0x48 => Some(PinKey::CharH),
        0x4C => Some(PinKey::CharL),
        0x50 => Some(PinKey::CharP),
        0x51 => Some(PinKey::CharQ),
        0x52 => Some(PinKey::CharR),
        0x53 => Some(PinKey::CharS),
        0x54 => Some(PinKey::CharT),
        0x56 => Some(PinKey::CharV),
        0x57 => Some(PinKey::CharW),
        0x59 => Some(PinKey::CharY),
        _ => None,
    }
}
