//! Desktop Floating Ball & Always-Expanded Toolbar (`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`).
//!
//! Features:
//! - Dual form factor: Compact Floating Ball (idle-fades after 3s, edge-docks) & Always-Expanded Toolbar
//! - Crisp Simplified Chinese UI rendered with `"Microsoft YaHei UI"`, hover tooltips, and native right-click menu
//! - `WM_DROPFILES` drag-and-drop -> auto-creates matching Pin (Image / Dynamic / File)
//! - Auto-hide in fullscreen apps, during active capture, or when foreground app is in ignore list
//! - Strict RAII `Drop` teardown (0 HWND/GDI leaks)

use crate::hotkeys::is_process_ignored;
use core_types::config::{FloatingBarMode, SystemSettings};
use core_types::{AppCommand, PhysicalPoint, PhysicalRect, RecordingMode, ShotAction};
use std::path::PathBuf;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetMonitorInfoW, MonitorFromPoint, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA,
    AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, FW_NORMAL,
    FW_SEMIBOLD, HBITMAP, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, TOOLTIPS_CLASSW,
    TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW, TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX,
    TTTOOLINFOW, WM_MOUSELEAVE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, GetWindowLongPtrW, KillTimer, PostMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenuEx,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, HWND_TOPMOST,
    MF_SEPARATOR, MF_STRING, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WINDOW_STYLE,
    WM_APP, WM_CAPTURECHANGED, WM_DROPFILES, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_NULL, WM_RBUTTONUP, WM_SETFONT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_FLOATING_BALL_ACTION: u32 = WM_APP + 22;
const IDLE_FADE_TIMER_ID: usize = 701;
const HOVER_EXPAND_TIMER_ID: usize = 702;
const HOVER_COLLAPSE_TIMER_ID: usize = 703;
const EDGE_SNAP_MARGIN_PX: i32 = 28;

const BALL_DIAMETER: i32 = 46;
const TOOLBAR_PAD_X: i32 = 8;
const TOOLBAR_SLOT_WIDTH: i32 = 60;
const TOOLBAR_SLOT_COUNT: usize = 8;
const TOOLBAR_WIDTH: i32 = TOOLBAR_PAD_X * 2 + TOOLBAR_SLOT_WIDTH * (TOOLBAR_SLOT_COUNT as i32);
const TOOLBAR_HEIGHT: i32 = 38;

const BALL_LABEL: &str = "瞬贴";
const BALL_TOOLTIP: &str = "SwiftPin 瞬贴 — 左键截图，右键菜单，拖放文件即可贴图";

// Floating ball right-click context menu command IDs
const CMD_FB_SCREENSHOT: u32 = 4001;
const CMD_FB_DELAY_SHOT: u32 = 4002;
const CMD_FB_PIN: u32 = 4003;
const CMD_FB_LONG_SHOT: u32 = 4004;
const CMD_FB_RECORD: u32 = 4005;
const CMD_FB_OCR: u32 = 4006;
const CMD_FB_STITCH: u32 = 4007;
const CMD_FB_TOGGLE_MODE: u32 = 4008;
const CMD_FB_SETTINGS: u32 = 4009;
const CMD_FB_HIDE_TODAY: u32 = 4010;
const CMD_FB_DISABLE_PERMANENT: u32 = 4011;

/// Metadata for each action button on the expanded desktop toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolbarButtonSpec {
    pub label: &'static str,
    pub tooltip: &'static str,
}

/// All 8 desktop toolbar buttons in official Simplified Chinese terminology.
pub const TOOLBAR_BUTTONS: [ToolbarButtonSpec; TOOLBAR_SLOT_COUNT] = [
    ToolbarButtonSpec {
        label: "截图",
        tooltip: "截图 (Ctrl+1)",
    },
    ToolbarButtonSpec {
        label: "延时截图",
        tooltip: "自定义 / 延时截图 (Alt+1)",
    },
    ToolbarButtonSpec {
        label: "贴图",
        tooltip: "贴图 (Ctrl+2)",
    },
    ToolbarButtonSpec {
        label: "长截图",
        tooltip: "长截图 (L)",
    },
    ToolbarButtonSpec {
        label: "录屏",
        tooltip: "录屏 (G)",
    },
    ToolbarButtonSpec {
        label: "文字识别",
        tooltip: "文字识别 (Shift+C)",
    },
    ToolbarButtonSpec {
        label: "拼图",
        tooltip: "打开拼图窗口 (Alt+D)",
    },
    ToolbarButtonSpec {
        label: "设置",
        tooltip: "设置",
    },
];

/// Actions emitted from the floating ball / desktop toolbar back to `app-shell`.
#[derive(Debug, Clone, PartialEq)]
pub enum FloatingBallEvent {
    Command(AppCommand),
    DroppedFiles(Vec<PathBuf>),
    PositionChanged(PhysicalPoint),
    ToggleMode,
    HideForToday,
    DisablePermanently,
}

/// Evaluate whether the floating ball should be hidden under current system state.
pub fn should_auto_hide_floating_bar(
    settings: &SystemSettings,
    fullscreen_active: bool,
    capture_active: bool,
    foreground_process: Option<(&str, &str)>,
) -> bool {
    if settings.floating_bar_mode == FloatingBarMode::Disabled {
        return true;
    }
    if capture_active && settings.floating_bar_hide_in_capture {
        return true;
    }
    if fullscreen_active && settings.floating_bar_hide_in_fullscreen {
        return true;
    }
    if let Some((name, full)) = foreground_process {
        if is_process_ignored(&settings.floating_bar_ignore_apps, name, full) {
            return true;
        }
    }
    false
}

/// Compute edge-docked position when dragged within `snap_margin` of a monitor work-area edge.
pub fn snap_to_monitor_edge(
    pos: PhysicalPoint,
    width: i32,
    height: i32,
    work_area: PhysicalRect,
    snap_margin: i32,
) -> PhysicalPoint {
    let mut x = pos.x.clamp(work_area.left(), work_area.right() - width);
    let y = pos.y.clamp(work_area.top(), work_area.bottom() - height);
    if (x - work_area.left()).abs() <= snap_margin {
        x = work_area.left() - width / 4; // subtle tuck-in on left edge
    } else if ((work_area.right() - width) - x).abs() <= snap_margin {
        x = work_area.right() - (width * 3) / 4; // subtle tuck-in on right edge
    }
    PhysicalPoint::new(x, y)
}

/// Resolve the toolbar button index at horizontal client coordinate `x`.
pub fn toolbar_slot_at_x(x: i32) -> Option<usize> {
    if x < TOOLBAR_PAD_X || x >= TOOLBAR_WIDTH - TOOLBAR_PAD_X {
        return None;
    }
    let idx = ((x - TOOLBAR_PAD_X) / TOOLBAR_SLOT_WIDTH) as usize;
    (idx < TOOLBAR_SLOT_COUNT).then_some(idx)
}

/// Map an expanded toolbar slot index (`0..8`) to its corresponding `AppCommand`.
pub fn command_for_toolbar_slot(slot: usize) -> AppCommand {
    match slot {
        0 => AppCommand::StartScreenshot {
            post_action: ShotAction::Edit,
        },
        1 => AppCommand::OpenCustomScreenshotDialog,
        2 => AppCommand::PinFromClipboard,
        3 => AppCommand::StartLongScreenshot { rect: None },
        4 => AppCommand::StartRecording {
            rect: None,
            mode: RecordingMode::Normal,
            preferred_format: None,
        },
        5 => AppCommand::StartScreenshot {
            post_action: ShotAction::CopyOcrText,
        },
        6 => AppCommand::OpenStitchWindow,
        _ => AppCommand::OpenSettingsWindow { initial_tab: None },
    }
}

/// Compute the active Simplified Chinese tooltip string for the current mode and hover slot.
pub fn tooltip_for_state(mode: FloatingBarMode, hover_slot: Option<usize>) -> &'static str {
    if mode == FloatingBarMode::ExpandedToolbar {
        if let Some(slot) = hover_slot.filter(|&s| s < TOOLBAR_SLOT_COUNT) {
            return TOOLBAR_BUTTONS[slot].tooltip;
        }
        return "瞬贴桌面工具栏 — 点击工具启动，右键打开菜单，拖放文件即可贴图";
    }
    BALL_TOOLTIP
}

struct CachedBallDib {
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

impl CachedBallDib {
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
        let hbmp =
            unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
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

impl Drop for CachedBallDib {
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

struct BallInner {
    shell_hwnd: HWND,
    tooltip_hwnd: Option<HWND>,
    ball_font: HFONT,
    toolbar_font: HFONT,
    toolbar_bold_font: HFONT,
    tooltip_font: HFONT,
    cached_dib: Option<CachedBallDib>,
    mode: FloatingBarMode,
    hover_expanded: bool,
    idle_opacity: u8,
    pos: PhysicalPoint,
    collapsed_pos: PhysicalPoint,
    is_idle_faded: bool,
    hovered: bool,
    hover_slot: Option<usize>,
    tracking_leave: bool,
    last_tooltip: &'static str,
    dragging: bool,
    drag_moved: bool,
    drag_start_cursor: POINT,
    drag_start_win: PhysicalPoint,
    pending_events: Vec<FloatingBallEvent>,
}

static CLASS_REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
static COMMCTRL_INIT: OnceLock<()> = OnceLock::new();

fn ensure_ball_class() -> Result<(), String> {
    COMMCTRL_INIT.get_or_init(|| unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_WIN95_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
    });

    CLASS_REGISTERED
        .get_or_init(|| unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(floating_ball_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("SwiftPinFloatingBall"),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("注册悬浮球窗口类失败（RegisterClassExW）".into());
            }
            Ok(())
        })
        .clone()
}

unsafe fn create_yahei_font(height: i32, weight: i32, cleartype: bool) -> HFONT {
    let quality = if cleartype {
        CLEARTYPE_QUALITY
    } else {
        ANTIALIASED_QUALITY
    };
    unsafe {
        CreateFontW(
            -height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            quality,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Microsoft YaHei UI"),
        )
    }
}

unsafe fn create_tooltip_window(parent: HWND, font: HFONT, initial_tip: &str) -> Option<HWND> {
    let hinst = unsafe { GetModuleHandleW(None).ok()? };
    let tt = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST,
            TOOLTIPS_CLASSW,
            PCWSTR::null(),
            WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            Some(parent),
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?
    };
    if !font.is_invalid() {
        unsafe {
            let _ = SendMessageW(tt, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(0)));
        }
    }
    let mut wide = to_wide(initial_tip);
    let ti = TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_SUBCLASS | TTF_IDISHWND,
        hwnd: parent,
        uId: parent.0 as usize,
        lpszText: PWSTR(wide.as_mut_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = SendMessageW(
            tt,
            TTM_ADDTOOLW,
            Some(WPARAM(0)),
            Some(LPARAM(&ti as *const TTTOOLINFOW as isize)),
        );
    }
    Some(tt)
}

unsafe fn update_tooltip_text(parent: HWND, inner: &mut BallInner) {
    let eff_mode = if is_effectively_expanded(inner) {
        FloatingBarMode::ExpandedToolbar
    } else {
        inner.mode
    };
    let next_tip = tooltip_for_state(eff_mode, inner.hover_slot);
    if next_tip == inner.last_tooltip {
        return;
    }
    inner.last_tooltip = next_tip;
    let Some(tt) = inner.tooltip_hwnd else {
        return;
    };
    let mut wide = to_wide(next_tip);
    let ti = TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_SUBCLASS | TTF_IDISHWND,
        hwnd: parent,
        uId: parent.0 as usize,
        lpszText: PWSTR(wide.as_mut_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = SendMessageW(
            tt,
            TTM_UPDATETIPTEXTW,
            Some(WPARAM(0)),
            Some(LPARAM(&ti as *const TTTOOLINFOW as isize)),
        );
    }
}

/// Native Win32 Desktop Floating Ball / Expanded Toolbar window.
pub struct FloatingBallWindow {
    hwnd: HWND,
    inner_ptr: *mut BallInner,
    visible: bool,
}

impl FloatingBallWindow {
    pub fn create(
        shell_hwnd: HWND,
        mode: FloatingBarMode,
        idle_opacity_percent: u8,
        initial_pos: PhysicalPoint,
    ) -> Result<Self, String> {
        ensure_ball_class()?;
        let (w, h) = dimensions_for_mode(mode);
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("SwiftPinFloatingBall"),
                w!("SwiftPin 瞬贴 悬浮球"),
                WS_POPUP,
                initial_pos.x,
                initial_pos.y,
                w,
                h,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("创建悬浮球窗口失败（CreateWindowExW）: {e}"))?
        };

        let (ball_font, toolbar_font, toolbar_bold_font, tooltip_font) = unsafe {
            (
                create_yahei_font(14, FW_BOLD.0 as i32, false),
                create_yahei_font(13, FW_NORMAL.0 as i32, false),
                create_yahei_font(13, FW_SEMIBOLD.0 as i32, false),
                create_yahei_font(13, FW_NORMAL.0 as i32, true),
            )
        };
        let initial_tip = tooltip_for_state(mode, None);
        let tooltip_hwnd = unsafe { create_tooltip_window(hwnd, tooltip_font, initial_tip) };

        let boxed = Box::new(BallInner {
            shell_hwnd,
            tooltip_hwnd,
            ball_font,
            toolbar_font,
            toolbar_bold_font,
            tooltip_font,
            cached_dib: None,
            mode,
            hover_expanded: false,
            idle_opacity: ((idle_opacity_percent.clamp(20, 100) as u32 * 255) / 100) as u8,
            pos: initial_pos,
            collapsed_pos: initial_pos,
            is_idle_faded: false,
            hovered: false,
            hover_slot: None,
            tracking_leave: false,
            last_tooltip: initial_tip,
            dragging: false,
            drag_moved: false,
            drag_start_cursor: POINT::default(),
            drag_start_win: initial_pos,
            pending_events: Vec::new(),
        });

        let inner_ptr = Box::into_raw(boxed);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, inner_ptr as isize);
            DragAcceptFiles(hwnd, true);
            let _ = SetTimer(Some(hwnd), IDLE_FADE_TIMER_ID, 3000, None);
        }

        let mut win = Self {
            hwnd,
            inner_ptr,
            visible: false,
        };
        win.redraw();
        if mode != FloatingBarMode::Disabled {
            win.set_visible(true);
        }
        Ok(win)
    }

    pub fn set_visible(&mut self, show: bool) {
        if self.visible == show {
            return;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        self.visible = show;
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn set_mode(&mut self, mode: FloatingBarMode, idle_opacity_percent: u8) {
        unsafe {
            let inner = &mut *self.inner_ptr;
            let _ = KillTimer(Some(self.hwnd), HOVER_EXPAND_TIMER_ID);
            let _ = KillTimer(Some(self.hwnd), HOVER_COLLAPSE_TIMER_ID);
            inner.mode = mode;
            inner.hover_expanded = false;
            inner.pos = inner.collapsed_pos;
            inner.hover_slot = None;
            inner.idle_opacity = ((idle_opacity_percent.clamp(20, 100) as u32 * 255) / 100) as u8;
            let (w, h) = dimensions_for_inner(inner);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                inner.pos.x,
                inner.pos.y,
                w,
                h,
                SWP_NOACTIVATE,
            );
            update_tooltip_text(self.hwnd, inner);
        }
        self.redraw();
        self.set_visible(mode != FloatingBarMode::Disabled);
    }

    pub fn current_pos(&self) -> PhysicalPoint {
        unsafe { (*self.inner_ptr).collapsed_pos }
    }

    pub fn drain_events(&mut self) -> Vec<FloatingBallEvent> {
        unsafe {
            let inner = &mut *self.inner_ptr;
            std::mem::take(&mut inner.pending_events)
        }
    }

    pub fn redraw(&self) {
        unsafe {
            render_floating_ball_surface(self.hwnd, &mut *self.inner_ptr);
        }
    }
}

impl Drop for FloatingBallWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), IDLE_FADE_TIMER_ID);
            let _ = KillTimer(Some(self.hwnd), HOVER_EXPAND_TIMER_ID);
            let _ = KillTimer(Some(self.hwnd), HOVER_COLLAPSE_TIMER_ID);
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if !self.inner_ptr.is_null() {
                let inner = Box::from_raw(self.inner_ptr);
                self.inner_ptr = std::ptr::null_mut();
                if let Some(tt) = inner.tooltip_hwnd {
                    let _ = DestroyWindow(tt);
                }
                if !inner.ball_font.is_invalid() {
                    let _ = DeleteObject(inner.ball_font.into());
                }
                if !inner.toolbar_font.is_invalid() {
                    let _ = DeleteObject(inner.toolbar_font.into());
                }
                if !inner.toolbar_bold_font.is_invalid() {
                    let _ = DeleteObject(inner.toolbar_bold_font.into());
                }
                if !inner.tooltip_font.is_invalid() {
                    let _ = DeleteObject(inner.tooltip_font.into());
                }
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn is_effectively_expanded(inner: &BallInner) -> bool {
    inner.mode == FloatingBarMode::ExpandedToolbar
        || (inner.mode == FloatingBarMode::FloatingBall && inner.hover_expanded)
}

fn dimensions_for_mode(mode: FloatingBarMode) -> (i32, i32) {
    match mode {
        FloatingBarMode::ExpandedToolbar => (TOOLBAR_WIDTH, TOOLBAR_HEIGHT),
        _ => (BALL_DIAMETER, BALL_DIAMETER),
    }
}

fn dimensions_for_inner(inner: &BallInner) -> (i32, i32) {
    if is_effectively_expanded(inner) {
        (TOOLBAR_WIDTH, TOOLBAR_HEIGHT)
    } else {
        (BALL_DIAMETER, BALL_DIAMETER)
    }
}

fn monitor_work_area_for_point(pt: PhysicalPoint) -> PhysicalRect {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: pt.x, y: pt.y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return PhysicalRect::from_ltrb(
                mi.rcWork.left,
                mi.rcWork.top,
                mi.rcWork.right,
                mi.rcWork.bottom,
            );
        }
    }
    PhysicalRect::new(0, 0, 1920, 1040)
}

unsafe fn set_hover_expanded(hwnd: HWND, inner: &mut BallInner, expanded: bool) {
    if inner.mode != FloatingBarMode::FloatingBall || inner.hover_expanded == expanded {
        return;
    }
    inner.hover_expanded = expanded;
    inner.hover_slot = None;
    let work = monitor_work_area_for_point(inner.collapsed_pos);
    let (w, h, target_pos) = if expanded {
        let max_x = (work.right() - TOOLBAR_WIDTH).max(work.left());
        let max_y = (work.bottom() - TOOLBAR_HEIGHT).max(work.top());
        let x = inner.collapsed_pos.x.clamp(work.left(), max_x);
        let y = (inner.collapsed_pos.y + (BALL_DIAMETER - TOOLBAR_HEIGHT) / 2)
            .clamp(work.top(), max_y);
        (TOOLBAR_WIDTH, TOOLBAR_HEIGHT, PhysicalPoint::new(x, y))
    } else {
        (BALL_DIAMETER, BALL_DIAMETER, inner.collapsed_pos)
    };
    inner.pos = target_pos;
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            target_pos.x,
            target_pos.y,
            w,
            h,
            SWP_NOACTIVATE,
        );
        update_tooltip_text(hwnd, inner);
        render_floating_ball_surface(hwnd, inner);
    }
}

/// Composite crisp antialiased `"Microsoft YaHei UI"` labels onto a premultiplied 32-bit BGRA DIB.
/// Uses an offscreen white-on-black GDI mask so `UpdateLayeredWindow` (`AC_SRC_ALPHA`) never gets
/// zero-alpha holes from GDI text rasterization and loads zero heavy D2D/DWrite DLLs at idle.
unsafe fn composite_yahei_labels_cached(
    dib: &CachedBallDib,
    dst_px: &mut [u8],
    items: &[(&str, RECT, HFONT)],
) {
    let total_bytes = (dib.w * dib.h * 4) as usize;
    unsafe {
        std::ptr::write_bytes(dib.mask_bits, 0, total_bytes);
        let _ = SetBkMode(dib.mask_hdc, TRANSPARENT);
        let _ = SetTextColor(dib.mask_hdc, COLORREF(0x00FF_FFFF));

        for &(label, rect, font) in items {
            let old_font = if !font.is_invalid() {
                Some(SelectObject(dib.mask_hdc, font.into()))
            } else {
                None
            };
            let mut wide = to_wide(label);
            let mut rc = rect;
            // Exclude trailing NUL when passing length to DrawTextW
            let char_len = wide.len().saturating_sub(1);
            let _ = DrawTextW(
                dib.mask_hdc,
                &mut wide[..char_len],
                &mut rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            if let Some(prev) = old_font {
                SelectObject(dib.mask_hdc, prev);
            }
        }

        let mask_px = std::slice::from_raw_parts(dib.mask_bits as *const u8, total_bytes);
        for (dst, src) in dst_px.chunks_exact_mut(4).zip(mask_px.chunks_exact(4)) {
            if dst[3] == 0 {
                continue;
            }
            // White-on-black antialiased glyph coverage
            let cov = src[1];
            if cov == 0 {
                continue;
            }
            let inv = 255u16 - cov as u16;
            let c = cov as u16;
            dst[0] = (c + (dst[0] as u16 * inv) / 255).min(255) as u8;
            dst[1] = (c + (dst[1] as u16 * inv) / 255).min(255) as u8;
            dst[2] = (c + (dst[2] as u16 * inv) / 255).min(255) as u8;
            dst[3] = (c + (dst[3] as u16 * inv) / 255).min(255) as u8;
        }
    }
}

unsafe fn render_floating_ball_surface(hwnd: HWND, inner: &mut BallInner) {
    let expanded = is_effectively_expanded(inner);
    let (w, h) = dimensions_for_inner(inner);
    let alpha = if inner.is_idle_faded && !expanded {
        inner.idle_opacity
    } else {
        248
    };

    let needs_alloc = inner
        .cached_dib
        .as_ref()
        .is_none_or(|d| d.w != w || d.h != h);
    if needs_alloc {
        inner.cached_dib = unsafe { CachedBallDib::create(w, h) };
    }
    let Some(ref dib) = inner.cached_dib else {
        return;
    };

    let px = unsafe { std::slice::from_raw_parts_mut(dib.bits, (w * h * 4) as usize) };
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = (h as f32 * 0.46).max(1.0);

    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dist = if expanded {
                let half_w = w as f32 * 0.5 - 1.5;
                let half_h = h as f32 * 0.5 - 1.5;
                let rad = half_h.min(12.0);
                let qx = (fx - cx).abs() - (half_w - rad);
                let qy = (fy - cy).abs() - (half_h - rad);
                (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                    + qx.max(qy).min(0.0)
                    - rad
            } else {
                ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - r
            };

            let cov = (0.5 - dist).clamp(0.0, 1.0);
            let idx = ((y * w + x) * 4) as usize;
            if cov <= 0.01 {
                px[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let is_rim = dist.abs() < 1.2;
            let (cr, cg, cb) = if expanded {
                if is_rim {
                    (76u8, 152u8, 248u8)
                } else {
                    let slot = toolbar_slot_at_x(x);
                    let is_hover = slot.is_some() && slot == inner.hover_slot && y >= 4 && y < h - 4;
                    let is_sep = x > TOOLBAR_PAD_X
                        && x < TOOLBAR_WIDTH - TOOLBAR_PAD_X
                        && ((x - TOOLBAR_PAD_X) % TOOLBAR_SLOT_WIDTH == 0)
                        && y >= 9
                        && y < h - 9;
                    if is_hover {
                        (4u8, 133u8, 247u8)
                    } else if is_sep {
                        (64u8, 76u8, 96u8)
                    } else {
                        (28u8, 34u8, 46u8)
                    }
                }
            } else if is_rim {
                (148u8, 212u8, 255u8)
            } else if inner.hovered {
                (20u8, 146u8, 255u8)
            } else {
                (4u8, 133u8, 247u8)
            };
            let a = (cov * 255.0).round() as u8;
            let pm = |c: u8| ((c as u16 * a as u16) / 255) as u8;
            px[idx] = pm(cb);
            px[idx + 1] = pm(cg);
            px[idx + 2] = pm(cr);
            px[idx + 3] = a;
        }
    }

    if expanded {
        let mut draw_items: Vec<(&str, RECT, HFONT)> = Vec::with_capacity(TOOLBAR_SLOT_COUNT);
        for (idx, item) in TOOLBAR_BUTTONS.iter().enumerate() {
            let left = TOOLBAR_PAD_X + (idx as i32) * TOOLBAR_SLOT_WIDTH;
            let rect = RECT {
                left,
                top: 0,
                right: left + TOOLBAR_SLOT_WIDTH,
                bottom: h,
            };
            let font = if inner.hover_slot == Some(idx) {
                inner.toolbar_bold_font
            } else {
                inner.toolbar_font
            };
            draw_items.push((item.label, rect, font));
        }
        unsafe {
            composite_yahei_labels_cached(dib, px, &draw_items);
        }
    } else {
        let rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        unsafe {
            composite_yahei_labels_cached(dib, px, &[(BALL_LABEL, rect, inner.ball_font)]);
        }
    }

    unsafe {
        let pt_src = POINT { x: 0, y: 0 };
        let sz = SIZE { cx: w, cy: h };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            None,
            Some(&sz),
            Some(dib.hdc),
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

/// Show native Win32 Simplified Chinese context menu on floating ball / toolbar right-click.
unsafe fn show_floating_ball_context_menu(hwnd: HWND) -> Option<FloatingBallEvent> {
    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        return None;
    };
    let append = |flags, id: usize, label: &str| {
        let w = to_wide(label);
        unsafe {
            let _ = AppendMenuW(hmenu, flags, id, PCWSTR(w.as_ptr()));
        }
    };

    append(MF_STRING, CMD_FB_SCREENSHOT as usize, "截图\tCtrl+1");
    append(MF_STRING, CMD_FB_DELAY_SHOT as usize, "延时截图\tAlt+1");
    append(MF_STRING, CMD_FB_PIN as usize, "贴图\tCtrl+2");
    append(MF_STRING, CMD_FB_LONG_SHOT as usize, "长截图\tL");
    append(MF_STRING, CMD_FB_RECORD as usize, "录屏\tG");
    append(MF_STRING, CMD_FB_OCR as usize, "文字识别\tShift+C");
    append(MF_STRING, CMD_FB_STITCH as usize, "拼图\tAlt+D");
    unsafe {
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    }
    append(MF_STRING, CMD_FB_TOGGLE_MODE as usize, "切换悬浮球/工具栏");
    append(MF_STRING, CMD_FB_SETTINGS as usize, "设置");
    unsafe {
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    }
    append(MF_STRING, CMD_FB_HIDE_TODAY as usize, "今日不再显示");
    append(MF_STRING, CMD_FB_DISABLE_PERMANENT as usize, "永久关闭");

    let mut pt = POINT::default();
    let cmd = unsafe {
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let c = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        )
        .0 as u32;
        let _ = PostMessageW(Some(hwnd), WM_NULL, Default::default(), Default::default());
        let _ = DestroyMenu(hmenu);
        c
    };
    map_ball_menu_cmd(cmd)
}

fn map_ball_menu_cmd(cmd: u32) -> Option<FloatingBallEvent> {
    match cmd {
        CMD_FB_SCREENSHOT => Some(FloatingBallEvent::Command(AppCommand::StartScreenshot {
            post_action: ShotAction::Edit,
        })),
        CMD_FB_DELAY_SHOT => Some(FloatingBallEvent::Command(
            AppCommand::OpenCustomScreenshotDialog,
        )),
        CMD_FB_PIN => Some(FloatingBallEvent::Command(AppCommand::PinFromClipboard)),
        CMD_FB_LONG_SHOT => Some(FloatingBallEvent::Command(
            AppCommand::StartLongScreenshot { rect: None },
        )),
        CMD_FB_RECORD => Some(FloatingBallEvent::Command(AppCommand::StartRecording {
            rect: None,
            mode: RecordingMode::Normal,
            preferred_format: None,
        })),
        CMD_FB_OCR => Some(FloatingBallEvent::Command(AppCommand::StartScreenshot {
            post_action: ShotAction::CopyOcrText,
        })),
        CMD_FB_STITCH => Some(FloatingBallEvent::Command(AppCommand::OpenStitchWindow)),
        CMD_FB_TOGGLE_MODE => Some(FloatingBallEvent::ToggleMode),
        CMD_FB_SETTINGS => Some(FloatingBallEvent::Command(AppCommand::OpenSettingsWindow {
            initial_tab: None,
        })),
        CMD_FB_HIDE_TODAY => Some(FloatingBallEvent::HideForToday),
        CMD_FB_DISABLE_PERMANENT => Some(FloatingBallEvent::DisablePermanently),
        _ => None,
    }
}

fn notify_shell(inner: &BallInner) {
    if !inner.shell_hwnd.is_invalid() {
        unsafe {
            let _ = PostMessageW(
                Some(inner.shell_hwnd),
                WM_FLOATING_BALL_ACTION,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn floating_ball_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BallInner };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let inner = unsafe { &mut *ptr };

    match msg {
        WM_TIMER if wparam.0 == IDLE_FADE_TIMER_ID => {
            if !inner.dragging && !inner.hovered {
                unsafe {
                    let _ = KillTimer(Some(hwnd), IDLE_FADE_TIMER_ID);
                }
                if !inner.is_idle_faded {
                    inner.is_idle_faded = true;
                    unsafe { render_floating_ball_surface(hwnd, inner) };
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == HOVER_EXPAND_TIMER_ID => {
            unsafe {
                let _ = KillTimer(Some(hwnd), HOVER_EXPAND_TIMER_ID);
            }
            if inner.hovered && !inner.dragging && inner.mode == FloatingBarMode::FloatingBall {
                unsafe { set_hover_expanded(hwnd, inner, true) };
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == HOVER_COLLAPSE_TIMER_ID => {
            unsafe {
                let _ = KillTimer(Some(hwnd), HOVER_COLLAPSE_TIMER_ID);
            }
            if !inner.hovered && !inner.dragging && inner.hover_expanded {
                unsafe { set_hover_expanded(hwnd, inner, false) };
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            inner.dragging = false;
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut cursor = POINT::default();
            unsafe {
                let _ = KillTimer(Some(hwnd), HOVER_EXPAND_TIMER_ID);
                let _ = KillTimer(Some(hwnd), HOVER_COLLAPSE_TIMER_ID);
                let _ = GetCursorPos(&mut cursor);
                SetCapture(hwnd);
            }
            inner.dragging = true;
            inner.drag_moved = false;
            inner.drag_start_cursor = cursor;
            inner.drag_start_win = inner.pos;
            if inner.is_idle_faded {
                inner.is_idle_faded = false;
                unsafe { render_floating_ball_surface(hwnd, inner) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !inner.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                inner.tracking_leave = true;
            }

            let mut need_redraw = false;
            if !inner.hovered {
                inner.hovered = true;
                need_redraw = true;
                unsafe {
                    let _ = KillTimer(Some(hwnd), IDLE_FADE_TIMER_ID);
                    let _ = KillTimer(Some(hwnd), HOVER_COLLAPSE_TIMER_ID);
                    if inner.mode == FloatingBarMode::FloatingBall
                        && !inner.hover_expanded
                        && !inner.dragging
                    {
                        let _ = SetTimer(Some(hwnd), HOVER_EXPAND_TIMER_ID, 180, None);
                    }
                }
            }
            if inner.is_idle_faded {
                inner.is_idle_faded = false;
                need_redraw = true;
            }
            if !inner.dragging {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let next_slot = if is_effectively_expanded(inner) {
                    toolbar_slot_at_x(x)
                } else {
                    None
                };
                if inner.hover_slot != next_slot {
                    inner.hover_slot = next_slot;
                    need_redraw = true;
                    unsafe { update_tooltip_text(hwnd, inner) };
                }
            }
            if need_redraw {
                unsafe { render_floating_ball_surface(hwnd, inner) };
            }

            if inner.dragging {
                let mut cursor = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut cursor);
                }
                let dx = cursor.x - inner.drag_start_cursor.x;
                let dy = cursor.y - inner.drag_start_cursor.y;
                if dx.abs() > 3 || dy.abs() > 3 {
                    inner.drag_moved = true;
                }
                if inner.drag_moved {
                    inner.pos = inner.drag_start_win.offset(dx, dy);
                    unsafe {
                        // SWP_NOZORDER | SWP_NOACTIVATE eliminates 1000 Hz DWM Z-order churn!
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            inner.pos.x,
                            inner.pos.y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            inner.tracking_leave = false;
            inner.hovered = false;
            if inner.hover_slot.is_some() {
                inner.hover_slot = None;
                unsafe { update_tooltip_text(hwnd, inner) };
            }
            unsafe {
                let _ = KillTimer(Some(hwnd), HOVER_EXPAND_TIMER_ID);
                if inner.hover_expanded {
                    let _ = SetTimer(Some(hwnd), HOVER_COLLAPSE_TIMER_ID, 320, None);
                }
                let _ = SetTimer(Some(hwnd), IDLE_FADE_TIMER_ID, 3000, None);
                render_floating_ball_surface(hwnd, inner);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if inner.dragging {
                inner.dragging = false;
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = SetTimer(Some(hwnd), IDLE_FADE_TIMER_ID, 3000, None);
                }
                if inner.drag_moved {
                    let (w, h) = dimensions_for_inner(inner);
                    let work = monitor_work_area_for_point(PhysicalPoint::new(
                        inner.pos.x + w / 2,
                        inner.pos.y + h / 2,
                    ));
                    let snapped =
                        snap_to_monitor_edge(inner.pos, w, h, work, EDGE_SNAP_MARGIN_PX);
                    inner.pos = snapped;
                    inner.collapsed_pos = snapped;
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            snapped.x,
                            snapped.y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    inner
                        .pending_events
                        .push(FloatingBallEvent::PositionChanged(snapped));
                    notify_shell(inner);
                } else {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let cmd = if is_effectively_expanded(inner) {
                        let slot = toolbar_slot_at_x(x).unwrap_or(0);
                        command_for_toolbar_slot(slot)
                    } else {
                        AppCommand::StartScreenshot {
                            post_action: ShotAction::Edit,
                        }
                    };
                    if inner.hover_expanded {
                        unsafe { set_hover_expanded(hwnd, inner, false) };
                    }
                    inner.pending_events.push(FloatingBallEvent::Command(cmd));
                    notify_shell(inner);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if let Some(ev) = unsafe { show_floating_ball_context_menu(hwnd) } {
                inner.pending_events.push(ev);
                notify_shell(inner);
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
            let mut files = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = unsafe { DragQueryFileW(hdrop, i, None) };
                if len > 0 {
                    let mut buf = vec![0u16; len as usize + 1];
                    unsafe {
                        DragQueryFileW(hdrop, i, Some(&mut buf));
                    }
                    files.push(PathBuf::from(String::from_utf16_lossy(
                        &buf[..len as usize],
                    )));
                }
            }
            unsafe { DragFinish(hdrop) };
            if !files.is_empty() {
                inner
                    .pending_events
                    .push(FloatingBallEvent::DroppedFiles(files));
                notify_shell(inner);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_ball_auto_hide_and_edge_snap() {
        let mut sys = SystemSettings::default();
        assert!(!should_auto_hide_floating_bar(&sys, false, false, None));
        assert!(should_auto_hide_floating_bar(&sys, true, false, None));
        assert!(should_auto_hide_floating_bar(&sys, false, true, None));
        sys.floating_bar_ignore_apps = vec!["valorant.exe".into()];
        assert!(should_auto_hide_floating_bar(
            &sys,
            false,
            false,
            Some(("valorant.exe", r"C:\Riot\valorant.exe"))
        ));

        let work = PhysicalRect::new(0, 0, 1920, 1040);
        let snapped = snap_to_monitor_edge(PhysicalPoint::new(10, 400), 44, 44, work, 24);
        assert_eq!(snapped.x, -11);
        assert_eq!(snapped.y, 400);
    }

    #[test]
    fn toolbar_chinese_labels_slots_and_context_menu() {
        let labels: Vec<&str> = TOOLBAR_BUTTONS.iter().map(|b| b.label).collect();
        assert_eq!(
            labels,
            vec![
                "截图",
                "延时截图",
                "贴图",
                "长截图",
                "录屏",
                "文字识别",
                "拼图",
                "设置"
            ]
        );
        assert_eq!(toolbar_slot_at_x(TOOLBAR_PAD_X + 5), Some(0));
        assert_eq!(
            toolbar_slot_at_x(TOOLBAR_PAD_X + TOOLBAR_SLOT_WIDTH * 5 + 5),
            Some(5)
        );
        assert_eq!(
            command_for_toolbar_slot(5),
            AppCommand::StartScreenshot {
                post_action: ShotAction::CopyOcrText
            }
        );
        assert_eq!(
            tooltip_for_state(FloatingBarMode::ExpandedToolbar, Some(1)),
            "自定义 / 延时截图 (Alt+1)"
        );
        assert_eq!(
            map_ball_menu_cmd(CMD_FB_TOGGLE_MODE),
            Some(FloatingBallEvent::ToggleMode)
        );
        assert_eq!(
            map_ball_menu_cmd(CMD_FB_HIDE_TODAY),
            Some(FloatingBallEvent::HideForToday)
        );
        assert_eq!(
            map_ball_menu_cmd(CMD_FB_DISABLE_PERMANENT),
            Some(FloatingBallEvent::DisablePermanently)
        );
    }
}
