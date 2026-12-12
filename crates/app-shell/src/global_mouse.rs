//! `[PRO/PAID]` Global Mouse Gestures (`settings/global-mouse` — 10 drag-to-capture gestures).
//!
//! Zero idle overhead: installs `WH_MOUSE_LL` ONLY when at least one valid gesture is enabled
//! AND global shortcuts are active. Uses `PeekMessageW(..., PM_NOREMOVE)` before signaling
//! readiness so teardown via `PostThreadMessageW(WM_QUIT)` is 100% race-free.

use crate::hotkeys::{is_fullscreen_game_active, is_process_ignored, query_window_process};
use core_types::config::{GlobalMouseSettings, ModifierKeys, MouseChord, MouseTrigger};
use core_types::{PhysicalPoint, PhysicalRect, ShotAction};
use crossbeam_channel::{bounded, Receiver, Sender};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE,
    FW_SEMIBOLD, HFONT, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor,
    GetMessageW, GetSystemMetrics, PeekMessageW, PostMessageW, PostThreadMessageW,
    RegisterClassExW, SetWindowDisplayAffinity, SetWindowPos, SetWindowsHookExW, ShowWindow,
    TranslateMessage, UnhookWindowsHookEx, UpdateLayeredWindow, WindowFromPoint, CS_HREDRAW,
    CS_VREDRAW, GA_ROOT, HHOOK, HWND_TOPMOST, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WH_MOUSE_LL, WM_APP, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_USER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const WM_GLOBAL_MOUSE_GESTURE: u32 = WM_APP + 21;
const WM_MARQUEE_SYNC: u32 = WM_APP + 29;
const DRAG_THRESHOLD_PX: i32 = 6;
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

#[derive(Debug, Clone)]
struct ActiveDrag {
    trigger: MouseTrigger,
    action: ShotAction,
    start: PhysicalPoint,
    current: PhysicalPoint,
    exceeded_threshold: bool,
    used_win_key: bool,
    win_suppressed: bool,
    cancelled: bool,
    show_dim_mask: bool,
}

#[derive(Debug, Clone)]
struct MarqueeSnapshot {
    visible: bool,
    rect: PhysicalRect,
    action: ShotAction,
    show_dim_mask: bool,
}

struct HookSharedState {
    settings: GlobalMouseSettings,
    notify_hwnd: isize,
    marquee_hwnd: isize,
    tx: Sender<GlobalGestureEvent>,
    active_drag: Option<ActiveDrag>,
    marquee: MarqueeSnapshot,
}

static HOOK_STATE: Mutex<Option<Arc<Mutex<HookSharedState>>>> = Mutex::new(None);
/// Lock-free fast-path flag so high-frequency `WM_MOUSEMOVE` events (1000-8000 Hz gaming mice)
/// never touch a mutex when no global mouse gesture drag is in progress!
static ACTIVE_DRAG_ATOMIC: AtomicBool = AtomicBool::new(false);
static MARQUEE_CLASS: OnceLock<Result<(), String>> = OnceLock::new();

/// Lifecycle manager for the optional `WH_MOUSE_LL` Global Mouse Gesture hook thread.
pub struct GlobalMouseHook {
    thread_id: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    exited_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    rx: Receiver<GlobalGestureEvent>,
    shared: Arc<Mutex<HookSharedState>>,
}

impl GlobalMouseHook {
    /// Start the low-level mouse hook thread ONLY if at least one gesture is enabled.
    /// Returns `Ok(None)` when no gestures are active (guaranteeing 0 idle hook overhead).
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
            marquee_hwnd: 0,
            tx,
            active_drag: None,
            marquee: MarqueeSnapshot {
                visible: false,
                rect: PhysicalRect::default(),
                action: ShotAction::Pin,
                show_dim_mask: false,
            },
        }));
        ACTIVE_DRAG_ATOMIC.store(false, Ordering::Release);
        *HOOK_STATE.lock() = Some(Arc::clone(&shared));

        let thread_id = Arc::new(AtomicU32::new(0));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let exited_flag = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);

        let tid_c = Arc::clone(&thread_id);
        let stop_c = Arc::clone(&stop_flag);
        let exit_c = Arc::clone(&exited_flag);
        let shared_c = Arc::clone(&shared);

        let join = thread::Builder::new()
            .name("swiftpin-global-mouse".into())
            .spawn(move || {
                struct ExitGuard(Arc<AtomicBool>);
                impl Drop for ExitGuard {
                    fn drop(&mut self) {
                        ACTIVE_DRAG_ATOMIC.store(false, Ordering::Release);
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

                    // Create hidden click-through marquee overlay on this thread (excluded from capture).
                    let marquee_hwnd = create_marquee_window().unwrap_or_default();
                    if !marquee_hwnd.is_invalid() {
                        shared_c.lock().marquee_hwnd = marquee_hwnd.0 as isize;
                    }
                    let badge_font = create_marquee_font();

                    let hook = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), None, 0) {
                        Ok(h) => h,
                        Err(e) => {
                            if !badge_font.is_invalid() {
                                let _ = DeleteObject(badge_font.into());
                            }
                            if !marquee_hwnd.is_invalid() {
                                let _ = DestroyWindow(marquee_hwnd);
                            }
                            let _ = ready_tx.send(Err(format!("安装全局鼠标钩子失败: {e}")));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));

                    while !stop_c.load(Ordering::Acquire) {
                        let ret = GetMessageW(&mut msg, None, 0, 0).0;
                        if ret <= 0 {
                            break;
                        }
                        if msg.message == WM_MARQUEE_SYNC && !marquee_hwnd.is_invalid() {
                            let snap = shared_c.lock().marquee.clone();
                            render_marquee_overlay(marquee_hwnd, badge_font, &snap);
                            continue;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWindowsHookEx(hook);
                    shared_c.lock().marquee_hwnd = 0;
                    if !badge_font.is_invalid() {
                        let _ = DeleteObject(badge_font.into());
                    }
                    if !marquee_hwnd.is_invalid() {
                        let _ = DestroyWindow(marquee_hwnd);
                    }
                }
            })
            .map_err(|e| format!("启动全局鼠标手势线程失败: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Some(Self {
                thread_id,
                stop_flag,
                exited_flag,
                join: Some(join),
                rx,
                shared,
            })),
            Ok(Err(e)) => {
                *HOOK_STATE.lock() = None;
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                *HOOK_STATE.lock() = None;
                Err("全局鼠标手势线程初始化超时".into())
            }
        }
    }

    pub fn update_settings(&self, settings: GlobalMouseSettings) {
        let mut g = self.shared.lock();
        g.settings = settings;
        g.active_drag = None;
        g.marquee.visible = false;
        ACTIVE_DRAG_ATOMIC.store(false, Ordering::Release);
        post_marquee_sync(g.marquee_hwnd);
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
        self.stop_flag.store(true, Ordering::Release);
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            for _ in 0..20 {
                if self.exited_flag.load(Ordering::Acquire) {
                    break;
                }
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        if let Some(handle) = self.join.take() {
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

fn post_marquee_sync(marquee_hwnd: isize) {
    if marquee_hwnd != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(marquee_hwnd as *mut _)),
                WM_MARQUEE_SYNC,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

unsafe extern "system" fn marquee_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_marquee_window() -> Result<HWND, String> {
    MARQUEE_CLASS
        .get_or_init(|| unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(marquee_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("SwiftPinGlobalMouseMarquee"),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("RegisterClassExW failed for marquee".into());
            }
            Ok(())
        })
        .clone()?;

    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            w!("SwiftPinGlobalMouseMarquee"),
            w!("SwiftPin 选区框"),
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
        .map_err(|e| e.to_string())?;
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        Ok(hwnd)
    }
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

unsafe fn render_marquee_overlay(hwnd: HWND, font: HFONT, snap: &MarqueeSnapshot) {
    if !snap.visible || snap.rect.is_empty() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return;
    }

    let badge_h = 24i32;
    let (win_x, win_y, win_w, win_h, sel_x, sel_y, sel_w, sel_h) = if snap.show_dim_mask {
        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
        (
            vx,
            vy,
            vw,
            vh,
            snap.rect.x - vx,
            snap.rect.y - vy,
            snap.rect.width as i32,
            snap.rect.height as i32,
        )
    } else {
        let pad = 4i32;
        let top_pad = badge_h + 6;
        let wx = snap.rect.x - pad;
        let wy = snap.rect.y - top_pad;
        let ww = (snap.rect.width as i32 + pad * 2).max(168);
        let wh = (snap.rect.height as i32 + top_pad + pad).max(40);
        (
            wx,
            wy,
            ww,
            wh,
            pad,
            top_pad,
            snap.rect.width as i32,
            snap.rect.height as i32,
        )
    };

    if win_w <= 0 || win_h <= 0 || win_w > 16384 || win_h > 16384 {
        return;
    }

    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: win_w,
        biHeight: -win_h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let Ok(hbmp) = (unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) })
    else {
        return;
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(hbmp.into());
        }
        return;
    }

    let total = (win_w as usize) * (win_h as usize) * 4;
    let px = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, total) };
    if snap.show_dim_mask {
        // Fill dim backdrop premultiplied rgba(0, 0, 0, 110)
        for c in px.chunks_exact_mut(4) {
            c[0] = 0;
            c[1] = 0;
            c[2] = 0;
            c[3] = 110;
        }
    } else {
        px.fill(0);
    }

    let x0 = sel_x.clamp(0, win_w);
    let y0 = sel_y.clamp(0, win_h);
    let x1 = (sel_x + sel_w).clamp(0, win_w);
    let y1 = (sel_y + sel_h).clamp(0, win_h);

    // Clear cutout or subtle blue tint inside selection
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * win_w + x) * 4) as usize;
            let border = (x - x0) < 2 || (x1 - 1 - x) < 2 || (y - y0) < 2 || (y1 - 1 - y) < 2;
            if border {
                // Crisp brand blue #0485F7 (BGRA premultiplied)
                px[i] = 247;
                px[i + 1] = 133;
                px[i + 2] = 4;
                px[i + 3] = 255;
            } else if snap.show_dim_mask {
                px[i] = 0;
                px[i + 1] = 0;
                px[i + 2] = 0;
                px[i + 3] = 0;
            } else {
                // Light translucent brand tint rgba(4, 133, 247, 28)
                px[i] = 27;
                px[i + 1] = 15;
                px[i + 2] = 0;
                px[i + 3] = 28;
            }
        }
    }

    // Draw Chinese action + size badge above selection
    let label = format!(
        "{}  {}×{}",
        global_gesture_action_label(snap.action),
        snap.rect.width,
        snap.rect.height
    );
    let badge_w = ((label.chars().count() as i32) * 11 + 20).clamp(110, win_w.max(110));
    let bx0 = x0.clamp(0, (win_w - badge_w).max(0));
    let by0 = if y0 >= badge_h + 4 {
        y0 - badge_h - 4
    } else {
        (y0 + 4).min((win_h - badge_h).max(0))
    };
    let bx1 = (bx0 + badge_w).min(win_w);
    let by1 = (by0 + badge_h).min(win_h);
    for y in by0..by1 {
        for x in bx0..bx1 {
            let i = ((y * win_w + x) * 4) as usize;
            let a = 225u16;
            px[i] = ((42u16 * a) / 255) as u8;
            px[i + 1] = ((30u16 * a) / 255) as u8;
            px[i + 2] = ((22u16 * a) / 255) as u8;
            px[i + 3] = a as u8;
        }
    }

    // Composite white antialiased text onto badge via offscreen mask
    unsafe {
        let mut mask_bits = std::ptr::null_mut();
        if let Ok(mask_bmp) =
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut mask_bits, None, 0)
        {
            if !mask_bits.is_null() {
                std::ptr::write_bytes(mask_bits as *mut u8, 0, total);
                let hdc = CreateCompatibleDC(None);
                let old_bmp = SelectObject(hdc, mask_bmp.into());
                let old_font = if !font.is_invalid() {
                    Some(SelectObject(hdc, font.into()))
                } else {
                    None
                };
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));
                let mut wide: Vec<u16> = label.encode_utf16().collect();
                let mut rc = RECT {
                    left: bx0,
                    top: by0,
                    right: bx1,
                    bottom: by1,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                if let Some(pf) = old_font {
                    SelectObject(hdc, pf);
                }
                SelectObject(hdc, old_bmp);
                let _ = DeleteDC(hdc);

                let mask_px = std::slice::from_raw_parts(mask_bits as *const u8, total);
                for y in by0..by1 {
                    for x in bx0..bx1 {
                        let i = ((y * win_w + x) * 4) as usize;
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
            }
            let _ = DeleteObject(mask_bmp.into());
        }

        let hdc_mem = CreateCompatibleDC(None);
        let old = SelectObject(hdc_mem, hbmp.into());
        let pt_dst = POINT { x: win_x, y: win_y };
        let pt_src = POINT { x: 0, y: 0 };
        let sz = SIZE {
            cx: win_w,
            cy: win_h,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            win_x,
            win_y,
            win_w,
            win_h,
            SWP_NOACTIVATE,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&pt_dst),
            Some(&sz),
            Some(hdc_mem),
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(hdc_mem, old);
        let _ = DeleteDC(hdc_mem);
        let _ = DeleteObject(hbmp.into());
    }
}

unsafe extern "system" fn mouse_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;

        // Lock-free zero-overhead fast path for high-rate WM_MOUSEMOVE when idle!
        if msg == WM_MOUSEMOVE && !ACTIVE_DRAG_ATOMIC.load(Ordering::Relaxed) {
            return unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) };
        }

        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let pt = PhysicalPoint::new(info.pt.x, info.pt.y);

        // Lock-free fast path on button down if NO modifier key is held
        if down_trigger_for_msg(msg, info.mouseData).is_some()
            && !ACTIVE_DRAG_ATOMIC.load(Ordering::Relaxed)
            && !has_any_modifier(current_modifiers())
        {
            return unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) };
        }
        if up_trigger_for_msg(msg, info.mouseData).is_some()
            && !ACTIVE_DRAG_ATOMIC.load(Ordering::Relaxed)
        {
            return unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) };
        }

        if let Some(shared_arc) = HOOK_STATE.lock().as_ref().cloned() {
            let mut state = shared_arc.lock();
            if let Some(trig) = down_trigger_for_msg(msg, info.mouseData) {
                let mods = current_modifiers();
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
                        if mods.win {
                            suppress_win_start_menu();
                        }
                        state.active_drag = Some(ActiveDrag {
                            trigger: trig,
                            action,
                            start: pt,
                            current: pt,
                            exceeded_threshold: false,
                            used_win_key: mods.win,
                            win_suppressed: mods.win,
                            cancelled: false,
                            show_dim_mask: show_dim,
                        });
                        ACTIVE_DRAG_ATOMIC.store(true, Ordering::Release);
                        // Paired swallow: swallow BOTH ButtonDown and matching ButtonUp
                        // so the underlying app never gets stuck in mouse-capture!
                        return LRESULT(1);
                    }
                }
            } else if msg == WM_MOUSEMOVE {
                let esc_down =
                    unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
                let marquee_hwnd = state.marquee_hwnd;
                if let Some(drag) = state.active_drag.as_mut() {
                    if esc_down && !drag.cancelled {
                        drag.cancelled = true;
                        state.marquee.visible = false;
                        post_marquee_sync(marquee_hwnd);
                    } else if !drag.cancelled {
                        drag.current = pt;
                        if (pt.x - drag.start.x).abs() >= DRAG_THRESHOLD_PX
                            || (pt.y - drag.start.y).abs() >= DRAG_THRESHOLD_PX
                        {
                            drag.exceeded_threshold = true;
                            if drag.used_win_key && !drag.win_suppressed {
                                suppress_win_start_menu();
                                drag.win_suppressed = true;
                            }
                            let rect = PhysicalRect::from_points(drag.start, drag.current);
                            state.marquee = MarqueeSnapshot {
                                visible: !rect.is_empty(),
                                rect,
                                action: drag.action,
                                show_dim_mask: drag.show_dim_mask,
                            };
                            post_marquee_sync(marquee_hwnd);
                        }
                    }
                }
            } else if let Some(trig) = up_trigger_for_msg(msg, info.mouseData) {
                if state
                    .active_drag
                    .as_ref()
                    .is_some_and(|d| d.trigger == trig)
                {
                    let drag = state.active_drag.take().unwrap();
                    ACTIVE_DRAG_ATOMIC.store(false, Ordering::Release);
                    let marquee_hwnd = state.marquee_hwnd;
                    state.marquee.visible = false;
                    post_marquee_sync(marquee_hwnd);

                    if !drag.cancelled && drag.exceeded_threshold {
                        if drag.used_win_key {
                            suppress_win_start_menu();
                        }
                        let rect = PhysicalRect::from_points(drag.start, pt);
                        if !rect.is_empty() {
                            let ev = GlobalGestureEvent {
                                rect,
                                action: drag.action,
                                show_dim_mask: drag.show_dim_mask,
                            };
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
}
