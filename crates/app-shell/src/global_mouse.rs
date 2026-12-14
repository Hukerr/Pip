//! `[PRO/PAID]` Global Mouse Gestures (`settings/global-mouse` — 10 drag-to-capture gestures).
//!
//! Ship-grade zero-lag architecture:
//! - Zero idle overhead: installs `WH_MOUSE_LL` ONLY when at least one valid gesture is enabled
//!   AND global shortcuts are active.
//! - Lock-free `< 0.01 ms` `WH_MOUSE_LL` callback: hot `WM_MOUSEMOVE` events perform ONLY pure
//!   atomic coordinate updates + coalesced `PostMessageW` wakeup — NEVER acquiring a mutex,
//!   NEVER allocating DIBs, and NEVER calling GDI/`UpdateLayeredWindow` on the hook thread!
//! - Dedicated `swiftpin-marquee-ui` worker thread renders the selection preview using:
//!   * 4 tiny 2px solid-color edge windows (`BeginDeferWindowPos` batch, 0 DIBs)
//!   * 4 hardware-composited `LWA_ALPHA` dim-mask strip windows when `show_dim_mask` is enabled (0 DIBs!)
//!   * 1 compact cached layered badge window (`<= 320×24`, ~30 KB, lazily allocated during drag and
//!     released immediately when drag ends — 0 idle RAM, eliminating 138 MiB/move virtual-screen DIBs!)
//! - Race-free startup & teardown via `PeekMessageW(..., PM_NOREMOVE)` + ordered thread joins.

use crate::hotkeys::{is_fullscreen_game_active, is_process_ignored, query_window_process};
use core_types::config::{GlobalMouseSettings, ModifierKeys, MouseChord, MouseTrigger};
use core_types::{PhysicalPoint, PhysicalRect, ShotAction};
use crossbeam_channel::{bounded, Receiver, Sender};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
    ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_SEMIBOLD, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, CallNextHookEx, CreateWindowExW, DefWindowProcW, DeferWindowPos,
    DestroyWindow, DispatchMessageW, EndDeferWindowPos, GetAncestor, GetMessageW, GetSystemMetrics,
    PeekMessageW, PostMessageW, PostThreadMessageW, RegisterClassExW, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage,
    UnhookWindowsHookEx, UpdateLayeredWindow, WindowFromPoint, CS_HREDRAW, CS_VREDRAW, GA_ROOT,
    HHOOK, HTTRANSPARENT, HWND_TOPMOST, LWA_ALPHA, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WH_MOUSE_LL, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_USER,
    WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const WM_GLOBAL_MOUSE_GESTURE: u32 = WM_APP + 21;
const WM_MARQUEE_SYNC: u32 = WM_APP + 29;
const DRAG_THRESHOLD_PX: i32 = 6;
const EDGE_THICKNESS_PX: i32 = 2;
const BADGE_HEIGHT_PX: i32 = 24;
const MAX_BADGE_WIDTH_PX: i32 = 320;
/// Minimum interval between full badge text DIB re-renders during rapid mouse motion (~144 Hz).
const BADGE_MIN_REDRAW_INTERVAL: Duration = Duration::from_millis(6);
/// Harmless reserved virtual key used to suppress Start Menu when `Win+Drag` releases `Win`.
const VK_SUPPRESS_START_MENU: VIRTUAL_KEY = VIRTUAL_KEY(0xFF);

/// Completed global mouse drag gesture emitted to `app-shell`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalGestureEvent {
    pub rect: PhysicalRect,
    pub action: ShotAction,
    pub show_dim_mask: bool,
}

/// Pure, unit-testable mapping from `(GlobalMouseSettings, ModifierKeys, MouseTrigger)` -> `ShotAction`.
pub fn match_global_gesture(
    settings: &GlobalMouseSettings,
    mods: ModifierKeys,
    trigger: MouseTrigger,
) -> Option<ShotAction> {
    if !has_any_modifier(mods) || trigger == MouseTrigger::None {
        return None;
    }
    let chord = MouseChord {
        modifiers: mods,
        trigger,
    };
    let table: [(MouseChord, ShotAction); 10] = [
        (settings.capture_and_pin, ShotAction::Pin),
        (settings.capture_and_copy, ShotAction::Copy),
        (settings.capture_and_copy_text, ShotAction::CopyOcrText),
        (settings.capture_and_quick_save, ShotAction::QuickSave),
        (settings.capture_and_translate, ShotAction::Translate),
        (settings.capture_and_edit, ShotAction::Edit),
        (settings.capture_and_save, ShotAction::Save),
        (settings.capture_long_shot, ShotAction::LongShot),
        (settings.capture_gif, ShotAction::GifShot),
        (settings.capture_formula, ShotAction::LatexRecognition),
    ];
    for (bound, action) in table {
        if bound == chord {
            return Some(action);
        }
    }
    None
}

/// Official Simplified Chinese display name for each global mouse gesture action.
pub fn global_gesture_action_label(action: ShotAction) -> &'static str {
    match action {
        ShotAction::Pin => "截图并贴图",
        ShotAction::Copy => "截图并复制",
        ShotAction::CopyOcrText => "截图并复制文本",
        ShotAction::QuickSave => "截图并快速保存",
        ShotAction::Translate => "截图并翻译",
        ShotAction::Edit | ShotAction::ImageEdit => "截图并编辑",
        ShotAction::Save => "截图并保存",
        ShotAction::LongShot => "长截图",
        ShotAction::GifShot => "GIF 截图",
        ShotAction::LatexRecognition => "公式识别",
        ShotAction::OcrTable => "表格识别",
        ShotAction::OcrDocument => "文档识别",
        ShotAction::CopyQrCodeText => "二维码识别",
        ShotAction::WinRoi => "窗口贴图",
        ShotAction::Stitch => "拼图",
        ShotAction::Print => "打印",
        ShotAction::AirDrop => "共享",
        ShotAction::OpenToolbarSettings => "定制工具栏",
        ShotAction::Close => "关闭",
    }
}

/// Returns `true` if at least one of the 10 gestures has a valid modifier + drag trigger.
pub fn has_any_enabled_gesture(settings: &GlobalMouseSettings) -> bool {
    let chords = [
        settings.capture_and_pin,
        settings.capture_and_copy,
        settings.capture_and_copy_text,
        settings.capture_and_quick_save,
        settings.capture_and_translate,
        settings.capture_and_edit,
        settings.capture_and_save,
        settings.capture_long_shot,
        settings.capture_gif,
        settings.capture_formula,
    ];
    chords
        .iter()
        .any(|c| c.trigger != MouseTrigger::None && has_any_modifier(c.modifiers))
}

fn has_any_modifier(m: ModifierKeys) -> bool {
    m.ctrl || m.shift || m.alt || m.win
}

#[inline]
fn pack_point(pt: PhysicalPoint) -> u64 {
    (((pt.x as u32) as u64) << 32) | ((pt.y as u32) as u64)
}

#[inline]
fn unpack_point(packed: u64) -> PhysicalPoint {
    PhysicalPoint::new((packed >> 32) as u32 as i32, (packed & 0xFFFF_FFFF) as u32 as i32)
}

fn encode_gesture_action(action: ShotAction) -> u8 {
    match action {
        ShotAction::Pin => 0,
        ShotAction::Copy => 1,
        ShotAction::CopyOcrText => 2,
        ShotAction::QuickSave => 3,
        ShotAction::Translate => 4,
        ShotAction::Edit | ShotAction::ImageEdit => 5,
        ShotAction::Save => 6,
        ShotAction::LongShot => 7,
        ShotAction::GifShot => 8,
        ShotAction::LatexRecognition => 9,
        _ => 0,
    }
}

fn decode_gesture_action(code: u8) -> ShotAction {
    match code {
        0 => ShotAction::Pin,
        1 => ShotAction::Copy,
        2 => ShotAction::CopyOcrText,
        3 => ShotAction::QuickSave,
        4 => ShotAction::Translate,
        5 => ShotAction::Edit,
        6 => ShotAction::Save,
        7 => ShotAction::LongShot,
        8 => ShotAction::GifShot,
        9 => ShotAction::LatexRecognition,
        _ => ShotAction::Pin,
    }
}

fn encode_trigger(trigger: MouseTrigger) -> u8 {
    match trigger {
        MouseTrigger::None => 0,
        MouseTrigger::LeftDrag => 1,
        MouseTrigger::RightDrag => 2,
        MouseTrigger::MiddleDrag => 3,
        MouseTrigger::X1Drag => 4,
        MouseTrigger::X2Drag => 5,
        _ => 0,
    }
}

/// Pure geometry helper: compute the 4 non-overlapping edge border rectangles `(top, bottom, left, right)`
/// for a selection rect and border thickness `t`.
pub fn compute_edge_rects(rect: PhysicalRect, thickness: i32) -> [PhysicalRect; 4] {
    if rect.is_empty() || thickness <= 0 {
        return [PhysicalRect::default(); 4];
    }
    let w = rect.width as i32;
    let h = rect.height as i32;
    let t = thickness.min(w).min(h).max(1);
    let top = PhysicalRect::new(rect.x, rect.y, w as u32, t as u32);
    let bottom = if h > t {
        PhysicalRect::new(rect.x, rect.y + h - t, w as u32, t as u32)
    } else {
        PhysicalRect::default()
    };
    let mid_h = (h - t * 2).max(0);
    let left = if mid_h > 0 {
        PhysicalRect::new(rect.x, rect.y + t, t as u32, mid_h as u32)
    } else {
        PhysicalRect::default()
    };
    let right = if mid_h > 0 && w > t {
        PhysicalRect::new(rect.x + w - t, rect.y + t, t as u32, mid_h as u32)
    } else {
        PhysicalRect::default()
    };
    [top, bottom, left, right]
}

/// Pure geometry helper: compute 4 non-overlapping dim-mask strips covering `virtual_screen`
/// outside the `cutout` selection rectangle (0 DIBs — composited by DWM via `LWA_ALPHA`!).
pub fn compute_dim_mask_rects(
    cutout: PhysicalRect,
    virtual_screen: PhysicalRect,
) -> [PhysicalRect; 4] {
    if virtual_screen.is_empty() {
        return [PhysicalRect::default(); 4];
    }
    let vx0 = virtual_screen.left();
    let vy0 = virtual_screen.top();
    let vx1 = virtual_screen.right();
    let vy1 = virtual_screen.bottom();

    let cx0 = cutout.left().clamp(vx0, vx1);
    let cy0 = cutout.top().clamp(vy0, vy1);
    let cx1 = cutout.right().clamp(vx0, vx1);
    let cy1 = cutout.bottom().clamp(vy0, vy1);

    let mk = |l: i32, t: i32, r: i32, b: i32| {
        if r > l && b > t {
            PhysicalRect::new(l, t, (r - l) as u32, (b - t) as u32)
        } else {
            PhysicalRect::default()
        }
    };

    let top = mk(vx0, vy0, vx1, cy0);
    let bottom = mk(vx0, cy1, vx1, vy1);
    let left = mk(vx0, cy0, cx0, cy1);
    let right = mk(cx1, cy0, vx1, cy1);
    [top, bottom, left, right]
}

/// Pure geometry helper: position the compact action+size badge above the selection
/// (falling back inside top edge if near the top of the virtual screen).
pub fn compute_badge_rect(
    sel: PhysicalRect,
    badge_w: i32,
    badge_h: i32,
    virtual_screen: PhysicalRect,
) -> PhysicalRect {
    let bw = badge_w.clamp(1, MAX_BADGE_WIDTH_PX);
    let bh = badge_h.max(1);
    let min_x = virtual_screen.left();
    let max_x = (virtual_screen.right() - bw).max(min_x);
    let bx = sel.left().clamp(min_x, max_x);
    let by = if sel.top() - virtual_screen.top() >= bh + 4 {
        sel.top() - bh - 4
    } else {
        (sel.top() + 4).clamp(
            virtual_screen.top(),
            (virtual_screen.bottom() - bh).max(virtual_screen.top()),
        )
    };
    PhysicalRect::new(bx, by, bw as u32, bh as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MarqueeSnapshot {
    pub visible: bool,
    pub rect: PhysicalRect,
    pub action: ShotAction,
    pub show_dim_mask: bool,
}

impl Default for MarqueeSnapshot {
    fn default() -> Self {
        Self {
            visible: false,
            rect: PhysicalRect::default(),
            action: ShotAction::Pin,
            show_dim_mask: false,
        }
    }
}

/// Lock-free atomic drag & marquee state shared between `WH_MOUSE_LL` (single writer) and
/// the dedicated `swiftpin-marquee-ui` worker thread (reader).
struct AtomicDragMailbox {
    /// Lock-free fast-path flag: `false` when no drag is active so idle 1000-8000 Hz mouse moves
    /// never touch any mutex or extra atomics.
    active: AtomicBool,
    /// Set by `update_settings` / teardown to force-hide the overlay without blocking the hook.
    force_hide: AtomicBool,
    /// Coalescing flag so 1000-8000 Hz `WM_MOUSEMOVE` events post at most ONE pending
    /// `WM_MARQUEE_SYNC` message until the overlay thread drains the latest coordinates.
    sync_pending: AtomicBool,
    /// Monotonic generation bumped on every state change (checked after render to catch races).
    generation: AtomicU32,
    /// Seqlock counter (odd while hook writes multi-field start/meta state, even when consistent).
    seqlock: AtomicU32,
    /// Packed `(start.x, start.y)`.
    start_xy: AtomicU64,
    /// Packed `(current.x, current.y)`.
    cur_xy: AtomicU64,
    /// Active drag trigger encoded via `encode_trigger`.
    trigger: AtomicU8,
    /// Active `ShotAction` encoded via `encode_gesture_action`.
    action: AtomicU8,
    /// Whether the dim mask should be shown.
    show_dim_mask: AtomicBool,
    /// Whether the drag started with `Win` held.
    used_win_key: AtomicBool,
    /// Whether Start Menu suppression has already fired for this drag.
    win_suppressed: AtomicBool,
    /// Whether drag exceeded `DRAG_THRESHOLD_PX`.
    exceeded_threshold: AtomicBool,
    /// Whether drag was cancelled via `Esc`.
    cancelled: AtomicBool,
    /// Whether the marquee overlay should currently be visible.
    marquee_visible: AtomicBool,
    /// Target HWND on the dedicated `swiftpin-marquee-ui` thread for coalesced `WM_MARQUEE_SYNC`.
    marquee_hwnd: AtomicIsize,
}

impl AtomicDragMailbox {
    const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            force_hide: AtomicBool::new(false),
            sync_pending: AtomicBool::new(false),
            generation: AtomicU32::new(0),
            seqlock: AtomicU32::new(0),
            start_xy: AtomicU64::new(0),
            cur_xy: AtomicU64::new(0),
            trigger: AtomicU8::new(0),
            action: AtomicU8::new(0),
            show_dim_mask: AtomicBool::new(false),
            used_win_key: AtomicBool::new(false),
            win_suppressed: AtomicBool::new(false),
            exceeded_threshold: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            marquee_visible: AtomicBool::new(false),
            marquee_hwnd: AtomicIsize::new(0),
        }
    }

    fn reset_all(&self) {
        self.active.store(false, Ordering::Release);
        self.force_hide.store(true, Ordering::Release);
        self.marquee_visible.store(false, Ordering::Release);
        self.exceeded_threshold.store(false, Ordering::Release);
        self.cancelled.store(false, Ordering::Release);
        self.trigger.store(0, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.notify_marquee_coalesced();
    }

    #[inline]
    fn begin_drag(
        &self,
        trigger: MouseTrigger,
        action: ShotAction,
        start: PhysicalPoint,
        used_win_key: bool,
        show_dim_mask: bool,
    ) {
        self.seqlock.fetch_add(1, Ordering::Release);
        let packed = pack_point(start);
        self.start_xy.store(packed, Ordering::Relaxed);
        self.cur_xy.store(packed, Ordering::Relaxed);
        self.trigger.store(encode_trigger(trigger), Ordering::Relaxed);
        self.action.store(encode_gesture_action(action), Ordering::Relaxed);
        self.show_dim_mask.store(show_dim_mask, Ordering::Relaxed);
        self.used_win_key.store(used_win_key, Ordering::Relaxed);
        self.win_suppressed.store(used_win_key, Ordering::Relaxed);
        self.exceeded_threshold.store(false, Ordering::Relaxed);
        self.cancelled.store(false, Ordering::Relaxed);
        self.marquee_visible.store(false, Ordering::Relaxed);
        self.force_hide.store(false, Ordering::Relaxed);
        self.seqlock.fetch_add(1, Ordering::Release);
        self.active.store(true, Ordering::Release);
    }

    /// Hot-path `< 0.01 ms` lock-free update invoked on `WM_MOUSEMOVE` inside `WH_MOUSE_LL`.
    /// Returns `true` if the Win Start Menu should be suppressed (only if not yet suppressed).
    #[inline]
    pub(crate) fn on_mouse_move_lockfree(&self, pt: PhysicalPoint, esc_down: bool) -> bool {
        if esc_down {
            if !self.cancelled.swap(true, Ordering::AcqRel) {
                self.marquee_visible.store(false, Ordering::Release);
                self.generation.fetch_add(1, Ordering::Release);
                self.notify_marquee_coalesced();
            }
            return false;
        }
        if self.cancelled.load(Ordering::Relaxed) {
            return false;
        }

        let start = unpack_point(self.start_xy.load(Ordering::Relaxed));
        self.cur_xy.store(pack_point(pt), Ordering::Release);

        let mut need_suppress_win = false;
        let exceeded = self.exceeded_threshold.load(Ordering::Relaxed)
            || (pt.x - start.x).abs() >= DRAG_THRESHOLD_PX
            || (pt.y - start.y).abs() >= DRAG_THRESHOLD_PX;
        if exceeded {
            if !self.exceeded_threshold.swap(true, Ordering::Relaxed)
                && self.used_win_key.load(Ordering::Relaxed)
                && !self.win_suppressed.swap(true, Ordering::Relaxed)
            {
                need_suppress_win = true;
            }
            let rect = PhysicalRect::from_points(start, pt);
            self.marquee_visible
                .store(!rect.is_empty(), Ordering::Release);
            self.generation.fetch_add(1, Ordering::Release);
            self.notify_marquee_coalesced();
        }
        need_suppress_win
    }

    #[inline]
    fn finish_drag_if_matching(
        &self,
        trigger: MouseTrigger,
        end_pt: PhysicalPoint,
    ) -> Option<(Option<GlobalGestureEvent>, bool)> {
        if self.trigger.load(Ordering::Acquire) != encode_trigger(trigger) {
            return None;
        }
        let cancelled = self.cancelled.load(Ordering::Acquire);
        let exceeded = self.exceeded_threshold.load(Ordering::Acquire);
        let used_win = self.used_win_key.load(Ordering::Acquire);
        let start = unpack_point(self.start_xy.load(Ordering::Acquire));
        let action = decode_gesture_action(self.action.load(Ordering::Acquire));
        let show_dim_mask = self.show_dim_mask.load(Ordering::Acquire);

        self.active.store(false, Ordering::Release);
        self.trigger.store(0, Ordering::Release);
        self.marquee_visible.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::Release);
        self.notify_marquee_coalesced();

        let ev = if !cancelled && exceeded {
            let rect = PhysicalRect::from_points(start, end_pt);
            (!rect.is_empty()).then_some(GlobalGestureEvent {
                rect,
                action,
                show_dim_mask,
            })
        } else {
            None
        };
        Some((ev, used_win && !cancelled && exceeded))
    }

    /// Tear-free snapshot read on the dedicated `swiftpin-marquee-ui` worker thread.
    pub(crate) fn read_snapshot(&self) -> MarqueeSnapshot {
        if self.force_hide.load(Ordering::Acquire) {
            return MarqueeSnapshot::default();
        }
        for _ in 0..8 {
            let seq0 = self.seqlock.load(Ordering::Acquire);
            if (seq0 & 1) != 0 {
                std::hint::spin_loop();
                continue;
            }
            let visible = self.marquee_visible.load(Ordering::Acquire);
            let start = unpack_point(self.start_xy.load(Ordering::Relaxed));
            let cur = unpack_point(self.cur_xy.load(Ordering::Acquire));
            let action = decode_gesture_action(self.action.load(Ordering::Relaxed));
            let show_dim_mask = self.show_dim_mask.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            let seq1 = self.seqlock.load(Ordering::Relaxed);
            if seq0 == seq1 {
                if !visible || self.force_hide.load(Ordering::Acquire) {
                    return MarqueeSnapshot::default();
                }
                let rect = PhysicalRect::from_points(start, cur);
                return MarqueeSnapshot {
                    visible: !rect.is_empty(),
                    rect,
                    action,
                    show_dim_mask,
                };
            }
        }
        MarqueeSnapshot::default()
    }

    #[inline]
    fn notify_marquee_coalesced(&self) {
        if !self.sync_pending.swap(true, Ordering::SeqCst) {
            let hwnd_raw = self.marquee_hwnd.load(Ordering::Acquire);
            if hwnd_raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut _)),
                        WM_MARQUEE_SYNC,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            } else {
                // No overlay window registered yet; clear pending flag so next update retries.
                self.sync_pending.store(false, Ordering::Release);
            }
        }
    }
}

static MAILBOX: AtomicDragMailbox = AtomicDragMailbox::new();

struct HookSharedState {
    settings: GlobalMouseSettings,
    notify_hwnd: isize,
    tx: Sender<GlobalGestureEvent>,
}

static HOOK_STATE: Mutex<Option<Arc<Mutex<HookSharedState>>>> = Mutex::new(None);
static MARQUEE_CLASSES: OnceLock<Result<(), String>> = OnceLock::new();

/// Lifecycle manager for the optional `WH_MOUSE_LL` Global Mouse Gesture hook thread
/// plus its strictly decoupled `swiftpin-marquee-ui` overlay renderer thread.
pub struct GlobalMouseHook {
    hook_thread_id: Arc<AtomicU32>,
    hook_stop_flag: Arc<AtomicBool>,
    hook_exited_flag: Arc<AtomicBool>,
    hook_join: Option<JoinHandle<()>>,
    ui_thread_id: Arc<AtomicU32>,
    ui_stop_flag: Arc<AtomicBool>,
    ui_exited_flag: Arc<AtomicBool>,
    ui_join: Option<JoinHandle<()>>,
    rx: Receiver<GlobalGestureEvent>,
    shared: Arc<Mutex<HookSharedState>>,
}

impl GlobalMouseHook {
    /// Start the low-level mouse hook thread + dedicated marquee UI thread ONLY if at least one
    /// gesture is enabled. Returns `Ok(None)` when no gestures are active (0 idle hook overhead).
    pub fn start_if_needed(
        settings: GlobalMouseSettings,
        notify_hwnd: HWND,
    ) -> Result<Option<Self>, String> {
        if !has_any_enabled_gesture(&settings) {
            return Ok(None);
        }

        let (tx, rx) = bounded::<GlobalGestureEvent>(32);
        let shared = Arc::new(Mutex::new(HookSharedState {
            settings,
            notify_hwnd: notify_hwnd.0 as isize,
            tx,
        }));
        MAILBOX.reset_all();
        MAILBOX.force_hide.store(false, Ordering::Release);
        MAILBOX.marquee_hwnd.store(0, Ordering::Release);
        *HOOK_STATE.lock() = Some(Arc::clone(&shared));

        // 1. Start dedicated UI/overlay worker thread (owns ALL marquee HWNDs & GDI resources).
        let ui_thread_id = Arc::new(AtomicU32::new(0));
        let ui_stop_flag = Arc::new(AtomicBool::new(false));
        let ui_exited_flag = Arc::new(AtomicBool::new(false));
        let (ui_ready_tx, ui_ready_rx) = bounded::<Result<(), String>>(1);

        let ui_tid_c = Arc::clone(&ui_thread_id);
        let ui_stop_c = Arc::clone(&ui_stop_flag);
        let ui_exit_c = Arc::clone(&ui_exited_flag);

        let ui_join = thread::Builder::new()
            .name("swiftpin-marquee-ui".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                run_marquee_ui_thread(ui_tid_c, ui_stop_c, ui_exit_c, ui_ready_tx);
            })
            .map_err(|e| format!("启动全局鼠标选区渲染线程失败: {e}"))?;

        match ui_ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                *HOOK_STATE.lock() = None;
                let _ = ui_join.join();
                return Err(e);
            }
            Err(_) => {
                *HOOK_STATE.lock() = None;
                return Err("全局鼠标选区渲染线程初始化超时".into());
            }
        }

        // 2. Start lean `WH_MOUSE_LL` hook thread (NEVER creates windows, DIBs, or paints!).
        let hook_thread_id = Arc::new(AtomicU32::new(0));
        let hook_stop_flag = Arc::new(AtomicBool::new(false));
        let hook_exited_flag = Arc::new(AtomicBool::new(false));
        let (hook_ready_tx, hook_ready_rx) = bounded::<Result<(), String>>(1);

        let tid_c = Arc::clone(&hook_thread_id);
        let stop_c = Arc::clone(&hook_stop_flag);
        let exit_c = Arc::clone(&hook_exited_flag);

        let hook_join = match thread::Builder::new()
            .name("swiftpin-global-mouse".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                struct ExitGuard(Arc<AtomicBool>);
                impl Drop for ExitGuard {
                    fn drop(&mut self) {
                        MAILBOX.active.store(false, Ordering::Release);
                        self.0.store(true, Ordering::Release);
                    }
                }
                let _exit_guard = ExitGuard(exit_c);

                unsafe {
                    let tid = windows::Win32::System::Threading::GetCurrentThreadId();
                    tid_c.store(tid, Ordering::Release);

                    // Allocate the Win32 thread message queue BEFORE signaling readiness!
                    let mut msg = MSG::default();
                    let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);

                    let hook = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), None, 0) {
                        Ok(h) => h,
                        Err(e) => {
                            let _ = hook_ready_tx.send(Err(format!("安装全局鼠标钩子失败: {e}")));
                            return;
                        }
                    };
                    let _ = hook_ready_tx.send(Ok(()));

                    while !stop_c.load(Ordering::Acquire) {
                        let ret = GetMessageW(&mut msg, None, 0, 0).0;
                        if ret <= 0 {
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWindowsHookEx(hook);
                }
            }) {
            Ok(h) => h,
            Err(e) => {
                stop_win32_thread(&ui_thread_id, &ui_stop_flag, &ui_exited_flag);
                let _ = ui_join.join();
                *HOOK_STATE.lock() = None;
                return Err(format!("启动全局鼠标手势线程失败: {e}"));
            }
        };

        match hook_ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Some(Self {
                hook_thread_id,
                hook_stop_flag,
                hook_exited_flag,
                hook_join: Some(hook_join),
                ui_thread_id,
                ui_stop_flag,
                ui_exited_flag,
                ui_join: Some(ui_join),
                rx,
                shared,
            })),
            Ok(Err(e)) => {
                let _ = hook_join.join();
                stop_win32_thread(&ui_thread_id, &ui_stop_flag, &ui_exited_flag);
                let _ = ui_join.join();
                *HOOK_STATE.lock() = None;
                Err(e)
            }
            Err(_) => {
                stop_win32_thread(&ui_thread_id, &ui_stop_flag, &ui_exited_flag);
                let _ = ui_join.join();
                *HOOK_STATE.lock() = None;
                Err("全局鼠标手势线程初始化超时".into())
            }
        }
    }

    pub fn update_settings(&self, settings: GlobalMouseSettings) {
        self.shared.lock().settings = settings;
        MAILBOX.reset_all();
    }

    pub fn drain_events(&self) -> Vec<GlobalGestureEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        // 1. Tear down the hook thread first so no more callbacks fire.
        stop_win32_thread(
            &self.hook_thread_id,
            &self.hook_stop_flag,
            &self.hook_exited_flag,
        );
        if let Some(handle) = self.hook_join.take() {
            let _ = handle.join();
        }
        MAILBOX.reset_all();

        // 2. Tear down the dedicated marquee UI thread and destroy all overlay HWNDs/GDI objects.
        stop_win32_thread(
            &self.ui_thread_id,
            &self.ui_stop_flag,
            &self.ui_exited_flag,
        );
        if let Some(handle) = self.ui_join.take() {
            let _ = handle.join();
        }
        *HOOK_STATE.lock() = None;
    }
}

impl Drop for GlobalMouseHook {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn stop_win32_thread(
    thread_id: &AtomicU32,
    stop_flag: &AtomicBool,
    exited_flag: &AtomicBool,
) {
    stop_flag.store(true, Ordering::Release);
    let tid = thread_id.load(Ordering::Acquire);
    if tid != 0 {
        for _ in 0..20 {
            if exited_flag.load(Ordering::Acquire) {
                break;
            }
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

// ============================================================================
// Dedicated `swiftpin-marquee-ui` Overlay Thread (0 DIBs for edges/dim, 30 KB badge)
// ============================================================================

struct CachedBadgeDib {
    w: i32,
    h: i32,
    hbmp: HBITMAP,
    bits: *mut u8,
    hdc: HDC,
    old_bmp: HGDIOBJ,
    mask_bmp: HBITMAP,
    mask_bits: *mut u8,
    mask_hdc: HDC,
    mask_old: HGDIOBJ,
}

impl CachedBadgeDib {
    unsafe fn create(w: i32, h: i32) -> Option<Self> {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let hbmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
        if bits.is_null() {
            unsafe {
                let _ = DeleteObject(hbmp.into());
            }
            return None;
        }
        let mut mask_bits = std::ptr::null_mut();
        let Ok(mask_bmp) =
            (unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut mask_bits, None, 0) })
        else {
            unsafe {
                let _ = DeleteObject(hbmp.into());
            }
            return None;
        };
        if mask_bits.is_null() {
            unsafe {
                let _ = DeleteObject(mask_bmp.into());
                let _ = DeleteObject(hbmp.into());
            }
            return None;
        }
        let hdc = unsafe { CreateCompatibleDC(None) };
        let old_bmp = unsafe { SelectObject(hdc, hbmp.into()) };
        let mask_hdc = unsafe { CreateCompatibleDC(None) };
        let mask_old = unsafe { SelectObject(mask_hdc, mask_bmp.into()) };
        Some(Self {
            w,
            h,
            hbmp,
            bits: bits as *mut u8,
            hdc,
            old_bmp,
            mask_bmp,
            mask_bits: mask_bits as *mut u8,
            mask_hdc,
            mask_old,
        })
    }
}

impl Drop for CachedBadgeDib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bmp);
            let _ = DeleteDC(self.hdc);
            let _ = DeleteObject(self.hbmp.into());
            SelectObject(self.mask_hdc, self.mask_old);
            let _ = DeleteDC(self.mask_hdc);
            let _ = DeleteObject(self.mask_bmp.into());
        }
    }
}

struct MarqueeUiRenderer {
    badge_hwnd: HWND,
    edge_hwnds: [HWND; 4],
    dim_hwnds: [HWND; 4],
    badge_font: HFONT,
    badge_dib: Option<CachedBadgeDib>,
    visible: bool,
    dim_visible: bool,
    last_badge_key: Option<(ShotAction, u32, u32)>,
    last_badge_w: i32,
    last_badge_redraw: Instant,
}

impl MarqueeUiRenderer {
    unsafe fn create() -> Result<Self, String> {
        ensure_marquee_classes()?;
        let hinst = unsafe { GetModuleHandleW(None).map_err(|e| e.to_string())? };

        let badge_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                w!("SwiftPinGlobalMouseBadge"),
                w!("SwiftPin 选区标签"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("CreateWindowExW badge failed: {e}"))?
        };
        unsafe {
            let _ = SetWindowDisplayAffinity(badge_hwnd, WDA_EXCLUDEFROMCAPTURE);
        }

        let mut edge_hwnds = [HWND::default(); 4];
        for slot in &mut edge_hwnds {
            let hw = unsafe {
                CreateWindowExW(
                    WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("SwiftPinGlobalMouseEdge"),
                    w!("SwiftPin 选区边"),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )
                .unwrap_or_default()
            };
            if !hw.is_invalid() {
                unsafe {
                    let _ = SetWindowDisplayAffinity(hw, WDA_EXCLUDEFROMCAPTURE);
                }
            }
            *slot = hw;
        }

        let mut dim_hwnds = [HWND::default(); 4];
        for slot in &mut dim_hwnds {
            let hw = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_TOPMOST
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE,
                    w!("SwiftPinGlobalMouseDim"),
                    w!("SwiftPin 选区遮罩"),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )
                .unwrap_or_default()
            };
            if !hw.is_invalid() {
                unsafe {
                    let _ = SetWindowDisplayAffinity(hw, WDA_EXCLUDEFROMCAPTURE);
                    // Hardware DWM alpha composite: 0 bytes of DIB allocation!
                    let _ = SetLayeredWindowAttributes(hw, COLORREF(0), 110, LWA_ALPHA);
                }
            }
            *slot = hw;
        }

        let badge_font = unsafe { create_marquee_font() };

        Ok(Self {
            badge_hwnd,
            edge_hwnds,
            dim_hwnds,
            badge_font,
            badge_dib: None,
            visible: false,
            dim_visible: false,
            last_badge_key: None,
            last_badge_w: 140,
            last_badge_redraw: Instant::now() - Duration::from_secs(1),
        })
    }

    unsafe fn hide_all(&mut self) {
        if self.visible || self.dim_visible {
            unsafe {
                let _ = ShowWindow(self.badge_hwnd, SW_HIDE);
                for hw in self.edge_hwnds {
                    if !hw.is_invalid() {
                        let _ = ShowWindow(hw, SW_HIDE);
                    }
                }
                for hw in self.dim_hwnds {
                    if !hw.is_invalid() {
                        let _ = ShowWindow(hw, SW_HIDE);
                    }
                }
            }
            self.visible = false;
            self.dim_visible = false;
            self.last_badge_key = None;
        }
        // Release the tiny 30 KB cached badge DIB whenever idle so idle RAM stays 0 KB!
        self.badge_dib = None;
    }

    unsafe fn render(&mut self, snap: &MarqueeSnapshot) {
        if !snap.visible || snap.rect.is_empty() {
            unsafe { self.hide_all() };
            return;
        }

        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1) as u32;
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1) as u32;
        let vscreen = PhysicalRect::new(vx, vy, vw, vh);

        // 1. Update badge DIB content only when label text changes (throttled to ~144 Hz max).
        let badge_key = (snap.action, snap.rect.width, snap.rect.height);
        let need_badge_paint = self.badge_dib.is_none()
            || !self.visible
            || (self.last_badge_key != Some(badge_key)
                && self.last_badge_redraw.elapsed() >= BADGE_MIN_REDRAW_INTERVAL);

        if need_badge_paint {
            let label = format!(
                "{}  {}×{}",
                global_gesture_action_label(snap.action),
                snap.rect.width,
                snap.rect.height
            );
            let badge_w = ((label.chars().count() as i32) * 11 + 20)
                .clamp(110, MAX_BADGE_WIDTH_PX);
            self.last_badge_w = badge_w;
            let badge_rc = compute_badge_rect(snap.rect, badge_w, BADGE_HEIGHT_PX, vscreen);

            if self.badge_dib.is_none() {
                self.badge_dib = unsafe { CachedBadgeDib::create(MAX_BADGE_WIDTH_PX, BADGE_HEIGHT_PX) };
            }
            if let Some(ref dib) = self.badge_dib {
                unsafe {
                    paint_badge_into_cached_dib(
                        self.badge_hwnd,
                        dib,
                        self.badge_font,
                        &label,
                        badge_rc,
                    );
                }
            }
            self.last_badge_key = Some(badge_key);
            self.last_badge_redraw = Instant::now();
        } else {
            // Fast path: reposition badge window without repainting pixels!
            let badge_rc = compute_badge_rect(snap.rect, self.last_badge_w, BADGE_HEIGHT_PX, vscreen);
            unsafe {
                let _ = SetWindowPos(
                    self.badge_hwnd,
                    None,
                    badge_rc.x,
                    badge_rc.y,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
                );
            }
        }

        // 2. Batch-update 4 tiny 2px edge windows (+ 4 LWA_ALPHA dim strips when requested) in ONE DWM transaction!
        let edge_rects = compute_edge_rects(snap.rect, EDGE_THICKNESS_PX);
        let dim_rects = if snap.show_dim_mask {
            compute_dim_mask_rects(snap.rect, vscreen)
        } else {
            [PhysicalRect::default(); 4]
        };
        let count = if snap.show_dim_mask || self.dim_visible { 8 } else { 4 };

        unsafe {
            if let Ok(mut hdwp) = BeginDeferWindowPos(count) {
                let z_flags = if !self.visible {
                    SWP_NOACTIVATE
                } else {
                    SWP_NOACTIVATE | SWP_NOZORDER
                };
                let insert_after = if !self.visible {
                    Some(HWND_TOPMOST)
                } else {
                    None
                };

                for (hw, rc) in self.edge_hwnds.iter().copied().zip(edge_rects.iter()) {
                    if hw.is_invalid() {
                        continue;
                    }
                    let flags = if rc.is_empty() {
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_HIDEWINDOW
                    } else {
                        z_flags | SWP_SHOWWINDOW
                    };
                    if let Ok(next) = DeferWindowPos(
                        hdwp,
                        hw,
                        insert_after,
                        rc.x,
                        rc.y,
                        rc.width.max(1) as i32,
                        rc.height.max(1) as i32,
                        flags,
                    ) {
                        hdwp = next;
                    }
                }

                if snap.show_dim_mask || self.dim_visible {
                    let dim_z_flags = if !self.dim_visible {
                        SWP_NOACTIVATE
                    } else {
                        SWP_NOACTIVATE | SWP_NOZORDER
                    };
                    let dim_insert = if !self.dim_visible {
                        Some(HWND_TOPMOST)
                    } else {
                        None
                    };
                    for (hw, rc) in self.dim_hwnds.iter().copied().zip(dim_rects.iter()) {
                        if hw.is_invalid() {
                            continue;
                        }
                        let flags = if !snap.show_dim_mask || rc.is_empty() {
                            SWP_NOACTIVATE | SWP_NOZORDER | SWP_HIDEWINDOW
                        } else {
                            dim_z_flags | SWP_SHOWWINDOW
                        };
                        if let Ok(next) = DeferWindowPos(
                            hdwp,
                            hw,
                            dim_insert,
                            rc.x,
                            rc.y,
                            rc.width.max(1) as i32,
                            rc.height.max(1) as i32,
                            flags,
                        ) {
                            hdwp = next;
                        }
                    }
                }

                let _ = EndDeferWindowPos(hdwp);
            }

            if !self.visible || (snap.show_dim_mask && !self.dim_visible) {
                let _ = SetWindowPos(
                    self.badge_hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | SWP_SHOWWINDOW,
                );
            }
        }

        self.visible = true;
        self.dim_visible = snap.show_dim_mask;
    }
}

impl Drop for MarqueeUiRenderer {
    fn drop(&mut self) {
        self.badge_dib = None;
        unsafe {
            for hw in self.edge_hwnds {
                if !hw.is_invalid() {
                    let _ = DestroyWindow(hw);
                }
            }
            for hw in self.dim_hwnds {
                if !hw.is_invalid() {
                    let _ = DestroyWindow(hw);
                }
            }
            if !self.badge_hwnd.is_invalid() {
                let _ = DestroyWindow(self.badge_hwnd);
            }
            if !self.badge_font.is_invalid() {
                let _ = DeleteObject(self.badge_font.into());
            }
        }
    }
}

fn run_marquee_ui_thread(
    tid_slot: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    exited_flag: Arc<AtomicBool>,
    ready_tx: Sender<Result<(), String>>,
) {
    struct UiExitGuard(Arc<AtomicBool>);
    impl Drop for UiExitGuard {
        fn drop(&mut self) {
            MAILBOX.marquee_hwnd.store(0, Ordering::Release);
            MAILBOX.sync_pending.store(false, Ordering::Release);
            self.0.store(true, Ordering::Release);
        }
    }
    let _exit_guard = UiExitGuard(exited_flag);

    unsafe {
        let tid = windows::Win32::System::Threading::GetCurrentThreadId();
        tid_slot.store(tid, Ordering::Release);

        // Allocate Win32 message queue before signaling readiness.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);

        let mut renderer = match MarqueeUiRenderer::create() {
            Ok(r) => r,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };

        MAILBOX
            .marquee_hwnd
            .store(renderer.badge_hwnd.0 as isize, Ordering::Release);
        let _ = ready_tx.send(Ok(()));

        while !stop_flag.load(Ordering::Acquire) {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret <= 0 {
                break;
            }
            if msg.message == WM_MARQUEE_SYNC {
                // Drain latest coalesced state (at most 2 passes if a new move arrived mid-paint).
                for _ in 0..2 {
                    MAILBOX.sync_pending.store(false, Ordering::SeqCst);
                    let gen_before = MAILBOX.generation.load(Ordering::Acquire);
                    let snap = MAILBOX.read_snapshot();
                    renderer.render(&snap);
                    if MAILBOX.generation.load(Ordering::Acquire) == gen_before {
                        break;
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        renderer.hide_all();
        drop(renderer);
    }
}

unsafe fn paint_badge_into_cached_dib(
    hwnd: HWND,
    dib: &CachedBadgeDib,
    font: HFONT,
    label: &str,
    badge_rc: PhysicalRect,
) {
    let bw = (badge_rc.width as i32).clamp(1, dib.w);
    let bh = (badge_rc.height as i32).clamp(1, dib.h);
    let stride = dib.w as usize;
    let total = (dib.w as usize) * (dib.h as usize) * 4;

    let px = unsafe { std::slice::from_raw_parts_mut(dib.bits, total) };
    let a = 228u16;
    let bg_b = ((42u16 * a) / 255) as u8;
    let bg_g = ((30u16 * a) / 255) as u8;
    let bg_r = ((22u16 * a) / 255) as u8;
    let rim_a = 235u16;
    let rim_b = ((247u16 * rim_a) / 255) as u8;
    let rim_g = ((133u16 * rim_a) / 255) as u8;
    let rim_r = ((4u16 * rim_a) / 255) as u8;

    for y in 0..bh as usize {
        let row = y * stride;
        let is_top_or_bot = y == 0 || y + 1 == bh as usize;
        for x in 0..bw as usize {
            let i = (row + x) * 4;
            let is_border = is_top_or_bot || x == 0 || x + 1 == bw as usize;
            if is_border {
                px[i] = rim_b;
                px[i + 1] = rim_g;
                px[i + 2] = rim_r;
                px[i + 3] = rim_a as u8;
            } else {
                px[i] = bg_b;
                px[i + 1] = bg_g;
                px[i + 2] = bg_r;
                px[i + 3] = a as u8;
            }
        }
    }

    // Clear ONLY the tiny badge region inside the 30 KB reusable mask DIB!
    let mask_px = unsafe { std::slice::from_raw_parts_mut(dib.mask_bits, total) };
    for y in 0..bh as usize {
        let off = y * stride * 4;
        mask_px[off..off + (bw as usize) * 4].fill(0);
    }

    unsafe {
        let old_font = if !font.is_invalid() {
            Some(SelectObject(dib.mask_hdc, font.into()))
        } else {
            None
        };
        let _ = SetBkMode(dib.mask_hdc, TRANSPARENT);
        let _ = SetTextColor(dib.mask_hdc, COLORREF(0x00FF_FFFF));
        let mut wide: Vec<u16> = label.encode_utf16().collect();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: bw,
            bottom: bh,
        };
        let _ = DrawTextW(
            dib.mask_hdc,
            &mut wide,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if let Some(pf) = old_font {
            SelectObject(dib.mask_hdc, pf);
        }
    }

    for y in 0..bh as usize {
        let row = y * stride;
        for x in 0..bw as usize {
            let i = (row + x) * 4;
            let cov = mask_px[i + 1];
            if cov > 0 {
                let c = cov as u16;
                let inv = 255 - c;
                px[i] = (c + (px[i] as u16 * inv) / 255).min(255) as u8;
                px[i + 1] = (c + (px[i + 1] as u16 * inv) / 255).min(255) as u8;
                px[i + 2] = (c + (px[i + 2] as u16 * inv) / 255).min(255) as u8;
                px[i + 3] = (c + (px[i + 3] as u16 * inv) / 255).min(255) as u8;
            }
        }
    }

    let pt_dst = POINT {
        x: badge_rc.x,
        y: badge_rc.y,
    };
    let pt_src = POINT { x: 0, y: 0 };
    let sz = SIZE { cx: bw, cy: bh };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&pt_dst),
            Some(&sz),
            Some(dib.hdc),
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

unsafe extern "system" fn marquee_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn ensure_marquee_classes() -> Result<(), String> {
    MARQUEE_CLASSES
        .get_or_init(|| unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let register = |name, brush: HBRUSH| -> Result<(), String> {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(marquee_wnd_proc),
                    hInstance: hinst.into(),
                    hbrBackground: brush,
                    lpszClassName: name,
                    ..Default::default()
                };
                if RegisterClassExW(&wc) == 0 {
                    return Err("RegisterClassExW failed for global mouse marquee".into());
                }
                Ok(())
            };
            // Brand blue #0485F7 (COLORREF is 0x00BBGGRR) for 2px edge windows
            let edge_brush = CreateSolidBrush(COLORREF(0x00F7_8504));
            // Solid black for DWM LWA_ALPHA dim strips (0 bytes of DIB!)
            let dim_brush = CreateSolidBrush(COLORREF(0x0000_0000));
            register(w!("SwiftPinGlobalMouseBadge"), HBRUSH::default())?;
            register(w!("SwiftPinGlobalMouseEdge"), edge_brush)?;
            register(w!("SwiftPinGlobalMouseDim"), dim_brush)?;
            Ok(())
        })
        .clone()
}

unsafe fn create_marquee_font() -> HFONT {
    unsafe {
        CreateFontW(
            -13,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Microsoft YaHei UI"),
        )
    }
}

// ============================================================================
// `< 0.01 ms` Lock-Free `WH_MOUSE_LL` Hook Callback
// ============================================================================

fn current_modifiers() -> ModifierKeys {
    unsafe {
        let down = |vk: i32| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
        ModifierKeys {
            ctrl: down(VK_CONTROL.0 as i32),
            shift: down(VK_SHIFT.0 as i32),
            alt: down(VK_MENU.0 as i32),
            win: down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32),
        }
    }
}

fn down_trigger_for_msg(msg: u32, mouse_data: u32) -> Option<MouseTrigger> {
    match msg {
        WM_LBUTTONDOWN => Some(MouseTrigger::LeftDrag),
        WM_RBUTTONDOWN => Some(MouseTrigger::RightDrag),
        WM_MBUTTONDOWN => Some(MouseTrigger::MiddleDrag),
        WM_XBUTTONDOWN => match (mouse_data >> 16) & 0xFFFF {
            1 => Some(MouseTrigger::X1Drag),
            2 => Some(MouseTrigger::X2Drag),
            _ => None,
        },
        _ => None,
    }
}

fn up_trigger_for_msg(msg: u32, mouse_data: u32) -> Option<MouseTrigger> {
    match msg {
        WM_LBUTTONUP => Some(MouseTrigger::LeftDrag),
        WM_RBUTTONUP => Some(MouseTrigger::RightDrag),
        WM_MBUTTONUP => Some(MouseTrigger::MiddleDrag),
        WM_XBUTTONUP => match (mouse_data >> 16) & 0xFFFF {
            1 => Some(MouseTrigger::X1Drag),
            2 => Some(MouseTrigger::X2Drag),
            _ => None,
        },
        _ => None,
    }
}

fn suppress_win_start_menu() {
    let make = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_SUPPRESS_START_MENU,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [make(false), make(true)];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn mouse_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;

        // Ultra-fast lock-free hot path for ALL `WM_MOUSEMOVE` events (idle OR active drag!).
        // Zero mutex locks, zero allocations, zero GDI calls — guaranteed `< 0.01 ms`!
        if msg == WM_MOUSEMOVE {
            if MAILBOX.active.load(Ordering::Relaxed) {
                let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                let pt = PhysicalPoint::new(info.pt.x, info.pt.y);
                let esc_down =
                    unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
                if MAILBOX.on_mouse_move_lockfree(pt, esc_down) {
                    suppress_win_start_menu();
                }
            }
            return unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) };
        }

        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let pt = PhysicalPoint::new(info.pt.x, info.pt.y);

        // Lock-free fast path on button up when no drag is active.
        if let Some(trig) = up_trigger_for_msg(msg, info.mouseData) {
            if !MAILBOX.active.load(Ordering::Acquire) {
                return unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) };
            }
            if let Some((ev_opt, suppress_win)) = MAILBOX.finish_drag_if_matching(trig, pt) {
                if suppress_win {
                    suppress_win_start_menu();
                }
                if let Some(ev) = ev_opt {
                    if let Some(shared_arc) = HOOK_STATE.lock().as_ref().cloned() {
                        let state = shared_arc.lock();
                        let _ = state.tx.try_send(ev);
                        if state.notify_hwnd != 0 {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(state.notify_hwnd as *mut _)),
                                    WM_GLOBAL_MOUSE_GESTURE,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
                // Always swallow matching ButtonUp paired with our swallowed ButtonDown!
                return LRESULT(1);
            }
            return unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) };
        }

        // Lock-free fast path on button down if NO modifier key is held.
        if let Some(trig) = down_trigger_for_msg(msg, info.mouseData) {
            let mods = current_modifiers();
            if !has_any_modifier(mods) {
                return unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) };
            }
            if let Some(shared_arc) = HOOK_STATE.lock().as_ref().cloned() {
                let state = shared_arc.lock();
                if let Some(action) = match_global_gesture(&state.settings, mods, trig) {
                    let suppressed_by_game = is_fullscreen_game_active();
                    let ignored = suppressed_by_game
                        || if !state.settings.ignore_apps.is_empty() {
                            let child = unsafe { WindowFromPoint(POINT { x: pt.x, y: pt.y }) };
                            let root = unsafe { GetAncestor(child, GA_ROOT) };
                            let target = if root.is_invalid() { child } else { root };
                            query_window_process(target).is_some_and(|(name, full)| {
                                is_process_ignored(&state.settings.ignore_apps, &name, &full)
                            })
                        } else {
                            false
                        };
                    if !ignored {
                        let show_dim =
                            state.settings.show_dim_mask || action == ShotAction::Edit;
                        drop(state);
                        if mods.win {
                            suppress_win_start_menu();
                        }
                        MAILBOX.begin_drag(trig, action, pt, mods.win, show_dim);
                        // Paired swallow: swallow BOTH ButtonDown and matching ButtonUp
                        // so the underlying app never gets stuck in mouse-capture!
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_mouse_gesture_matching_and_disabled_check() {
        let defaults = GlobalMouseSettings::default();
        assert!(has_any_enabled_gesture(&defaults));
        let win_mod = ModifierKeys {
            win: true,
            ..Default::default()
        };
        assert_eq!(
            match_global_gesture(&defaults, win_mod, MouseTrigger::LeftDrag),
            Some(ShotAction::Pin)
        );
        assert_eq!(
            match_global_gesture(&defaults, win_mod, MouseTrigger::MiddleDrag),
            Some(ShotAction::Copy)
        );
        assert_eq!(
            match_global_gesture(&defaults, win_mod, MouseTrigger::RightDrag),
            Some(ShotAction::CopyOcrText)
        );
        // Unmodified drag MUST never trigger
        assert_eq!(
            match_global_gesture(&defaults, ModifierKeys::default(), MouseTrigger::LeftDrag),
            None
        );

        let cleared = GlobalMouseSettings {
            capture_and_pin: MouseChord::NONE,
            capture_and_copy: MouseChord::NONE,
            capture_and_copy_text: MouseChord::NONE,
            capture_and_quick_save: MouseChord::NONE,
            capture_and_translate: MouseChord::NONE,
            capture_and_edit: MouseChord::NONE,
            capture_and_save: MouseChord::NONE,
            capture_long_shot: MouseChord::NONE,
            capture_gif: MouseChord::NONE,
            capture_formula: MouseChord::NONE,
            show_dim_mask: false,
            ignore_apps: vec![],
        };
        assert!(!has_any_enabled_gesture(&cleared));
        assert!(GlobalMouseHook::start_if_needed(cleared, HWND::default())
            .unwrap()
            .is_none());
    }

    #[test]
    fn marquee_edge_dim_and_badge_geometry_are_non_overlapping() {
        let vscreen = PhysicalRect::new(-1920, 0, 5760, 2160);
        let sel = PhysicalRect::new(100, 120, 400, 300);

        let [top, bottom, left, right] = compute_edge_rects(sel, 2);
        assert_eq!(top, PhysicalRect::new(100, 120, 400, 2));
        assert_eq!(bottom, PhysicalRect::new(100, 418, 400, 2));
        assert_eq!(left, PhysicalRect::new(100, 122, 2, 296));
        assert_eq!(right, PhysicalRect::new(498, 122, 2, 296));

        let [dt, db, dl, dr] = compute_dim_mask_rects(sel, vscreen);
        assert_eq!(dt, PhysicalRect::new(-1920, 0, 5760, 120));
        assert_eq!(db, PhysicalRect::new(-1920, 420, 5760, 1740));
        assert_eq!(dl, PhysicalRect::new(-1920, 120, 2020, 300));
        assert_eq!(dr, PhysicalRect::new(500, 120, 3340, 300));
        // Total area of 4 dim strips + cutout == virtual screen area (zero overlap!)
        let area = |r: PhysicalRect| (r.width as u64) * (r.height as u64);
        assert_eq!(
            area(dt) + area(db) + area(dl) + area(dr) + area(sel),
            area(vscreen)
        );

        let badge = compute_badge_rect(sel, 180, BADGE_HEIGHT_PX, vscreen);
        assert_eq!(badge, PhysicalRect::new(100, 92, 180, 24));
        // Near top edge -> flips inside selection top
        let near_top = PhysicalRect::new(100, 4, 300, 200);
        let badge_top = compute_badge_rect(near_top, 180, BADGE_HEIGHT_PX, vscreen);
        assert_eq!(badge_top.y, 8);
    }

    #[test]
    fn atomic_drag_mailbox_handles_1000hz_moves_lockfree_sub_millisecond() {
        let mb = AtomicDragMailbox::new();
        mb.begin_drag(
            MouseTrigger::LeftDrag,
            ShotAction::Pin,
            PhysicalPoint::new(-500, 200),
            true,
            true,
        );
        // Sub-threshold jitter keeps marquee hidden
        assert!(!mb.on_mouse_move_lockfree(PhysicalPoint::new(-498, 202), false));
        assert!(!mb.read_snapshot().visible);

        // Simulate 1,000 rapid 1000 Hz mouse moves
        let t0 = Instant::now();
        for i in 0..1000 {
            let _ = mb.on_mouse_move_lockfree(PhysicalPoint::new(-500 + i, 200 + i / 2), false);
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(
            elapsed_ms < 25.0,
            "1000 lock-free mouse moves should finish far under 25ms, took {elapsed_ms:.3}ms"
        );

        let snap = mb.read_snapshot();
        assert!(snap.visible);
        assert!(snap.show_dim_mask);
        assert_eq!(snap.action, ShotAction::Pin);
        assert_eq!(snap.rect, PhysicalRect::new(-500, 200, 999, 499));

        let (ev, suppress_win) = mb
            .finish_drag_if_matching(MouseTrigger::LeftDrag, PhysicalPoint::new(100, 600))
            .expect("matching trigger finishes drag");
        assert!(suppress_win);
        let ev = ev.expect("completed event");
        assert_eq!(ev.rect, PhysicalRect::new(-500, 200, 600, 400));
        assert!(!mb.read_snapshot().visible);
    }
}
