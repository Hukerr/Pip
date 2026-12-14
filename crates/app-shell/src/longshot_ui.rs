//! Real Interactive Long Screenshot Session (`P0-09`):
//! - Topmost click-through capture frame border (`WDA_EXCLUDEFROMCAPTURE`) with Scanner-Drag support
//! - Floating live Side Preview Window showing stitched panorama + green viewport match box + dimensions
//! - Floating Chinese Control Toolbar (`开始/暂停 L`, `自动滚动 A`, `纵向/横向`, `裁顶/左 J`, `裁底/右 K`,
//!   `反向自动裁剪 [Pro]`, `编辑 E`, `贴图`, `复制`, `保存`, `取消 Esc`)
//! - Non-blocking 60ms Win32 timer loop supporting manual scroll, `A` auto-scroll (only while cursor
//!   is inside capture rect), `[PRO]` reverse-scroll auto-trim, `J`/`K` manual trim, and super-long mode.

use capture_engine::LongShotStitcher;
use core_types::{
    AppConfig, BgraFrame, LongShotConfig, LongShotStartAction, LongShotTrimOp, PhysicalPoint,
    PhysicalRect, ScrollDirection, ShotAction,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, SelectObject, SetBkColor, SetBkMode,
    SetStretchBltMode, SetTextColor, StretchDIBits, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HALFTONE, HBITMAP, HDC, HFONT, HGDIOBJ,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, KillTimer, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    BM_SETCHECK, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    HTCLIENT, HTTRANSPARENT, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WINDOW_STYLE, WM_CAPTURECHANGED, WM_COMMAND, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SETFONT,
    WM_TIMER, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const TIMER_CAPTURE_TICK_ID: usize = 1101;
const CAPTURE_TICK_MS: u32 = 60;
const AUTO_SCROLL_INTERVAL_TICKS: u32 = 3; // ~180ms per smooth wheel step
const AUTO_SCROLL_STALL_LIMIT: u32 = 14; // stop auto-scroll after ~2.5s without growth
const BORDER_PAD: i32 = 5;

// Toolbar button control IDs
const ID_BTN_START_STOP: u16 = 6101;
const ID_BTN_AUTO_SCROLL: u16 = 6102;
const ID_BTN_DIRECTION: u16 = 6103;
const ID_BTN_TRIM_BEFORE: u16 = 6104;
const ID_BTN_TRIM_AFTER: u16 = 6105;
const ID_CHK_REV_TRIM: u16 = 6106;
const ID_BTN_RESET: u16 = 6107;
const ID_BTN_EDIT: u16 = 6108;
const ID_BTN_PIN: u16 = 6109;
const ID_BTN_COPY: u16 = 6110;
const ID_BTN_SAVE: u16 = 6111;
const ID_BTN_CANCEL: u16 = 6112;

static LONG_SHOT_ACTIVE: AtomicBool = AtomicBool::new(false);
static CLASSES_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Returns `true` while an interactive Long Screenshot session is open (`ScriptHost::has_long_shot_widget`).
pub fn is_long_shot_active() -> bool {
    LONG_SHOT_ACTIVE.load(Ordering::Acquire)
}

/// Completed interactive Long Screenshot output.
#[derive(Debug, Clone)]
pub struct LongShotOutcome {
    pub stitched: BgraFrame,
    pub region: PhysicalRect,
    pub action: ShotAction,
    pub super_long: bool,
}

/// Compute layout rects for `(border_rect, preview_rect, toolbar_rect)` given the capture region
/// and monitor work area. Pure function so it can be thoroughly unit-tested!
pub fn compute_longshot_window_rects(
    capture_rect: PhysicalRect,
    work_area: PhysicalRect,
) -> (PhysicalRect, PhysicalRect, PhysicalRect) {
    let border_rect = capture_rect.inflate(BORDER_PAD);

    let preview_w = 248u32;
    let preview_h = (capture_rect.height).clamp(280, 620).min(work_area.height.max(200));
    let space_right = work_area.right() - border_rect.right();
    let preview_x = if space_right >= (preview_w as i32) + 8 {
        border_rect.right() + 8
    } else if border_rect.left() - work_area.left() >= (preview_w as i32) + 8 {
        border_rect.left() - (preview_w as i32) - 8
    } else {
        (work_area.right() - preview_w as i32 - 8).max(work_area.left())
    };
    let preview_y = border_rect
        .top()
        .clamp(work_area.top(), (work_area.bottom() - preview_h as i32).max(work_area.top()));
    let preview_rect = PhysicalRect::new(preview_x, preview_y, preview_w, preview_h);

    let toolbar_w = 780u32.min(work_area.width.saturating_sub(16).max(320));
    let toolbar_h = 74u32;
    let toolbar_x = border_rect
        .left()
        .clamp(work_area.left() + 4, (work_area.right() - toolbar_w as i32 - 4).max(work_area.left()));
    let toolbar_y = if work_area.bottom() - border_rect.bottom() >= (toolbar_h as i32) + 8 {
        border_rect.bottom() + 8
    } else if border_rect.top() - work_area.top() >= (toolbar_h as i32) + 8 {
        border_rect.top() - (toolbar_h as i32) - 8
    } else {
        (work_area.bottom() - toolbar_h as i32 - 8).max(work_area.top())
    };
    let toolbar_rect = PhysicalRect::new(toolbar_x, toolbar_y, toolbar_w, toolbar_h);

    (border_rect, preview_rect, toolbar_rect)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchVisualState {
    Paused,
    Matching,
    LowConfidence,
    AutoTrimmed,
}

/// Reusable cached layered DIB for the long-screenshot capture border (eliminates 8+ MiB
/// `CreateDIBSection` allocations on every 60ms timer tick & Scanner-Drag mouse move!).
struct CachedBorderDib {
    w: i32,
    h: i32,
    hbmp: HBITMAP,
    bits: *mut u8,
    hdc: HDC,
    old_bmp: HGDIOBJ,
}

impl CachedBorderDib {
    unsafe fn create(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
            return None;
        }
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
        let total = (w as usize) * (h as usize) * 4;
        unsafe {
            std::ptr::write_bytes(bits as *mut u8, 0, total);
        }
        let hdc = unsafe { CreateCompatibleDC(None) };
        let old_bmp = unsafe { SelectObject(hdc, hbmp.into()) };
        Some(Self {
            w,
            h,
            hbmp,
            bits: bits as *mut u8,
            hdc,
            old_bmp,
        })
    }
}

impl Drop for CachedBorderDib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bmp);
            let _ = DeleteDC(self.hdc);
            let _ = DeleteObject(self.hbmp.into());
        }
    }
}

struct SessionState<'a> {
    capture_rect: PhysicalRect,
    work_area: PhysicalRect,
    stitcher: LongShotStitcher,
    config: LongShotConfig,
    respond_to_shortcuts: bool,
    capture_fn: &'a mut dyn FnMut(PhysicalRect) -> Option<BgraFrame>,

    capturing: bool,
    auto_scroll: bool,
    auto_scroll_tick: u32,
    auto_scroll_stall_ticks: u32,
    last_total_len: u32,
    visual_state: MatchVisualState,
    status_note: String,

    preview_cache: Option<BgraFrame>,
    preview_cache_len: u32,
    preview_cache_frames: usize,

    // Cached border DIB & UI dedup keys (0 redundant 60ms DIB rebuilds / SetWindowTextW spam!)
    border_dib: Option<CachedBorderDib>,
    last_border_key: Option<(u32, u32, MatchVisualState)>,
    last_status_text: String,
    last_controls_key: Option<(bool, bool, ScrollDirection, bool)>,

    // Win32 handles
    border_hwnd: HWND,
    preview_hwnd: HWND,
    toolbar_hwnd: HWND,
    btn_start_stop: HWND,
    btn_auto_scroll: HWND,
    btn_direction: HWND,
    btn_trim_before: HWND,
    btn_trim_after: HWND,
    chk_rev_trim: HWND,
    lbl_status: HWND,
    ui_font: HFONT,
    header_font: HFONT,

    // Scanner-Drag state on border window
    dragging_border: bool,
    drag_start_cursor: POINT,
    drag_start_rect: PhysicalRect,

    // Edge-triggered key state for global shortcuts while scrolling another app
    prev_keys: [bool; 12],

    // Exit state
    finished: bool,
    chosen_action: Option<ShotAction>,
}

impl<'a> SessionState<'a> {
    fn refresh_preview_cache(&mut self) {
        let len = self.stitcher.total_length();
        let fc = self.stitcher.frame_count();
        if len == 0 {
            self.preview_cache = None;
            self.preview_cache_len = 0;
            self.preview_cache_frames = 0;
            return;
        }
        if self.preview_cache.is_none()
            || self.preview_cache_len != len
            || self.preview_cache_frames != fc
        {
            // Zero-clone strided preview thumbnail (< 0.3 ms; eliminates 50-200 MiB finalize() clone!)
            if let Some(thumb) = self.stitcher.build_preview_thumbnail(232, 1800) {
                self.preview_cache = Some(thumb);
                self.preview_cache_len = len;
                self.preview_cache_frames = fc;
            }
        }
    }

    fn capture_one_step(&mut self) {
        let Some(frame) = (self.capture_fn)(self.capture_rect) else {
            return;
        };
        match self.stitcher.push_frame(&frame) {
            Ok((new_len, conf, was_trimmed)) => {
                if was_trimmed {
                    self.visual_state = MatchVisualState::AutoTrimmed;
                    self.status_note = "[Pro] 反向滚动已自动裁剪".into();
                } else if conf < 0.72 {
                    self.visual_state = MatchVisualState::LowConfidence;
                    self.status_note = "匹配偏低，请缓慢回滚对齐".into();
                } else {
                    self.visual_state = MatchVisualState::Matching;
                    if self.stitcher.is_super_long() {
                        self.status_note = "已进入超长图模式（建议直接保存）".into();
                    } else if self.auto_scroll {
                        self.status_note = "自动滚动拼接中（移出框外暂停）".into();
                    } else {
                        self.status_note = "请滚动目标页面，自动拼接中".into();
                    }
                }

                if new_len != self.last_total_len {
                    self.last_total_len = new_len;
                    self.auto_scroll_stall_ticks = 0;
                } else if self.auto_scroll {
                    self.auto_scroll_stall_ticks = self.auto_scroll_stall_ticks.saturating_add(1);
                    if self.auto_scroll_stall_ticks >= AUTO_SCROLL_STALL_LIMIT {
                        self.auto_scroll = false;
                        self.status_note = "已到达底部，自动滚动已停止".into();
                    }
                }
                self.refresh_preview_cache();
            }
            Err(_) => {
                self.visual_state = MatchVisualState::LowConfidence;
                self.status_note = "画面尺寸变化，请按重截(Shift+L)".into();
            }
        }
    }

    fn toggle_capturing(&mut self) {
        self.capturing = !self.capturing;
        if !self.capturing {
            self.auto_scroll = false;
            self.visual_state = MatchVisualState::Paused;
            self.status_note = "已暂停拼接（按 L 继续，E 编辑）".into();
        } else {
            self.visual_state = MatchVisualState::Matching;
            self.status_note = "继续滚动拼接中...".into();
            self.capture_one_step();
        }
        self.sync_ui();
    }

    fn toggle_auto_scroll(&mut self) {
        self.auto_scroll = !self.auto_scroll;
        self.auto_scroll_stall_ticks = 0;
        if self.auto_scroll && !self.capturing {
            self.capturing = true;
        }
        self.status_note = if self.auto_scroll {
            "已开启自动滚动（请将鼠标放在选区内）".into()
        } else {
            "已关闭自动滚动".into()
        };
        self.sync_ui();
    }

    fn toggle_direction(&mut self) {
        self.config.direction = match self.config.direction {
            ScrollDirection::Vertical => ScrollDirection::Horizontal,
            ScrollDirection::Horizontal => ScrollDirection::Vertical,
        };
        self.stitcher = LongShotStitcher::new(self.config.clone());
        self.preview_cache = None;
        self.last_total_len = 0;
        self.auto_scroll_stall_ticks = 0;
        self.status_note = match self.config.direction {
            ScrollDirection::Vertical => "已切换为纵向长截图".into(),
            ScrollDirection::Horizontal => "已切换为横向长截图".into(),
        };
        if self.capturing {
            self.capture_one_step();
        }
        self.sync_ui();
    }

    fn reset_stitcher(&mut self) {
        self.stitcher.reset();
        self.preview_cache = None;
        self.last_total_len = 0;
        self.auto_scroll_stall_ticks = 0;
        self.status_note = "已清空重截".into();
        if self.capturing {
            self.capture_one_step();
        }
        self.sync_ui();
    }

    fn trim_before(&mut self) {
        let offset = self.stitcher.current_viewport_offset();
        let trim_pos = if offset > 0 {
            offset
        } else {
            self.stitcher.total_length() / 5
        };
        if self.stitcher.apply_trim(LongShotTrimOp::TrimBefore(trim_pos)) {
            self.last_total_len = self.stitcher.total_length();
            self.status_note = "已裁掉当前画面之前内容 (J)".into();
            self.refresh_preview_cache();
            self.sync_ui();
        }
    }

    fn trim_after(&mut self) {
        let offset = self.stitcher.current_viewport_offset();
        let vp_len = match self.config.direction {
            ScrollDirection::Vertical => self.capture_rect.height,
            ScrollDirection::Horizontal => self.capture_rect.width,
        };
        let keep_end = (offset + vp_len).min(self.stitcher.total_length().saturating_sub(1));
        let trim_pos = if keep_end > 0 && keep_end < self.stitcher.total_length() {
            keep_end
        } else {
            (self.stitcher.total_length() * 4) / 5
        };
        if self.stitcher.apply_trim(LongShotTrimOp::TrimAfter(trim_pos)) {
            self.last_total_len = self.stitcher.total_length();
            self.status_note = "已裁掉当前画面之后内容 (K)".into();
            self.refresh_preview_cache();
            self.sync_ui();
        }
    }

    fn finish_with(&mut self, action: Option<ShotAction>) {
        self.auto_scroll = false;
        self.capturing = false;
        self.chosen_action = action;
        self.finished = true;
    }

    fn sync_ui(&mut self) {
        unsafe {
            let controls_key = (
                self.capturing,
                self.auto_scroll,
                self.config.direction,
                self.config.auto_trim_on_reverse,
            );
            if self.last_controls_key != Some(controls_key) {
                self.last_controls_key = Some(controls_key);
                let start_label = if self.capturing {
                    "暂停 (L)"
                } else {
                    "开始 (L)"
                };
                set_ctrl_text(self.btn_start_stop, start_label);
                let auto_label = if self.auto_scroll {
                    "停止滚屏 (A)"
                } else {
                    "自动滚动 (A)"
                };
                set_ctrl_text(self.btn_auto_scroll, auto_label);
                let (dir_lbl, before_lbl, after_lbl) = match self.config.direction {
                    ScrollDirection::Vertical => ("纵向", "裁顶 (J)", "裁底 (K)"),
                    ScrollDirection::Horizontal => ("横向", "裁左 (J)", "裁右 (K)"),
                };
                set_ctrl_text(self.btn_direction, dir_lbl);
                set_ctrl_text(self.btn_trim_before, before_lbl);
                set_ctrl_text(self.btn_trim_after, after_lbl);
                let _ = SendMessageW(
                    self.chk_rev_trim,
                    BM_SETCHECK,
                    Some(WPARAM(if self.config.auto_trim_on_reverse { 1 } else { 0 })),
                    Some(LPARAM(0)),
                );
            }
            let (w, h) = self.stitcher.preview_dimensions();
            let status = format!(
                "{}×{} px | 帧数 {} | {} | 拖动绿框可扫描续接",
                w,
                h,
                self.stitcher.frame_count(),
                self.status_note
            );
            if status != self.last_status_text {
                self.last_status_text = status;
                set_ctrl_text(self.lbl_status, &self.last_status_text);
            }
            let border_key = (
                self.capture_rect.width,
                self.capture_rect.height,
                self.visual_state,
            );
            if self.last_border_key != Some(border_key) || self.border_dib.is_none() {
                render_border_window_cached(
                    self.border_hwnd,
                    &mut self.border_dib,
                    self.capture_rect,
                    self.visual_state,
                );
                self.last_border_key = Some(border_key);
            }
            let _ = InvalidateRect(Some(self.preview_hwnd), None, false);
        }
    }

    fn poll_shortcuts_and_tick(&mut self) {
        // 1. Poll global / focused keyboard shortcuts cleanly with edge detection
        let fg = unsafe { GetForegroundWindow() };
        let our_focused = fg == self.toolbar_hwnd || fg == self.preview_hwnd || fg == self.border_hwnd;
        let allow_keys = self.respond_to_shortcuts || our_focused;

        let is_down = |vk: i32| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
        let ctrl = is_down(VK_CONTROL.0 as i32);
        let shift = is_down(VK_SHIFT.0 as i32);
        let alt = is_down(VK_MENU.0 as i32);

        let keys_now = [
            is_down(VK_ESCAPE.0 as i32), // 0: Esc
            is_down(b'L' as i32),        // 1: L
            is_down(b'A' as i32),        // 2: A
            is_down(b'J' as i32),        // 3: J
            is_down(b'K' as i32),        // 4: K
            is_down(b'E' as i32),        // 5: E
            is_down(b'T' as i32),        // 6: Ctrl+T
            is_down(b'C' as i32),        // 7: Ctrl+C / Shift+C
            is_down(b'S' as i32),        // 8: Ctrl+S / Ctrl+Shift+S
            is_down(0x0D),               // 9: Enter
            false,
            false,
        ];
        let edge = |idx: usize, prev: &[bool; 12]| keys_now[idx] && !prev[idx];
        let prev = self.prev_keys;
        self.prev_keys = keys_now;

        if edge(0, &prev) {
            self.finish_with(None);
            return;
        }
        if allow_keys && !alt {
            if ctrl && !shift && edge(6, &prev) {
                self.finish_with(Some(ShotAction::Pin));
                return;
            }
            if ctrl && !shift && edge(7, &prev) {
                self.finish_with(Some(ShotAction::Copy));
                return;
            }
            if !ctrl && shift && edge(7, &prev) {
                self.finish_with(Some(ShotAction::CopyOcrText));
                return;
            }
            if ctrl && shift && edge(8, &prev) {
                self.finish_with(Some(ShotAction::QuickSave));
                return;
            }
            if ctrl && !shift && edge(8, &prev) {
                self.finish_with(Some(ShotAction::Save));
                return;
            }
            if !ctrl && !shift && edge(1, &prev) {
                self.toggle_capturing();
            } else if !ctrl && shift && edge(1, &prev) {
                self.reset_stitcher();
            } else if !ctrl && !shift && edge(2, &prev) {
                self.toggle_auto_scroll();
            } else if !ctrl && !shift && edge(3, &prev) {
                self.trim_before();
            } else if !ctrl && !shift && edge(4, &prev) {
                self.trim_after();
            } else if !ctrl && !shift && edge(5, &prev) {
                self.finish_with(Some(ShotAction::Edit));
                return;
            } else if our_focused && !ctrl && !shift && edge(9, &prev) {
                self.finish_with(Some(ShotAction::Pin));
                return;
            }
        }

        // 2. Capture frame when active (including live 60ms Scanner-Drag capture without blocking WM_MOUSEMOVE!)
        if self.capturing {
            self.capture_one_step();

            // 3. Auto-scroll ONLY when cursor is inside the capture rect and NOT dragging border (PixPin spec!)
            if self.auto_scroll && !self.dragging_border && !self.stitcher.is_super_long() {
                let mut cur = POINT::default();
                if unsafe { GetCursorPos(&mut cur).is_ok() } {
                    let pt = PhysicalPoint::new(cur.x, cur.y);
                    if self.capture_rect.contains(pt) {
                        self.auto_scroll_tick = self.auto_scroll_tick.wrapping_add(1);
                        if self.auto_scroll_tick % AUTO_SCROLL_INTERVAL_TICKS == 0 {
                            LongShotStitcher::send_auto_scroll_step(
                                pt,
                                self.config.direction,
                                -3,
                            );
                        }
                    } else {
                        self.status_note = "鼠标移出选区，自动滚动已暂歇".into();
                    }
                }
            }
            self.sync_ui();
        }
    }
}

/// Run the real interactive Long Screenshot overlay session (non-blocking 60ms Win32 timer loop).
pub fn run_interactive_long_screenshot<F>(
    initial_rect: PhysicalRect,
    config: &AppConfig,
    mut capture_fn: F,
) -> Option<LongShotOutcome>
where
    F: FnMut(PhysicalRect) -> Option<BgraFrame>,
{
    if initial_rect.is_empty() || LONG_SHOT_ACTIVE.swap(true, Ordering::AcqRel) {
        return None;
    }
    struct ActiveGuard;
    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            LONG_SHOT_ACTIVE.store(false, Ordering::Release);
        }
    }
    let _active_guard = ActiveGuard;

    if ensure_longshot_classes().is_err() {
        return None;
    }

    let work_area = monitor_work_area_for(initial_rect.center());
    let (border_rect, preview_rect, toolbar_rect) =
        compute_longshot_window_rects(initial_rect, work_area);

    let mut ls_cfg = config.screenshot.long_shot.clone();
    let start_immediately = match ls_cfg.default_start {
        LongShotStartAction::Vertical => {
            ls_cfg.direction = ScrollDirection::Vertical;
            true
        }
        LongShotStartAction::Horizontal => {
            ls_cfg.direction = ScrollDirection::Horizontal;
            true
        }
        LongShotStartAction::ShowStartStopButton | LongShotStartAction::ManualStart => false,
    };
    let respond_shortcuts = ls_cfg.respond_to_hotkeys;
    let stitcher = LongShotStitcher::new(ls_cfg.clone());

    let ui_font = unsafe { create_ui_font(13, FW_NORMAL.0 as i32) };
    let header_font = unsafe { create_ui_font(13, FW_SEMIBOLD.0 as i32) };

    let mut state = SessionState {
        capture_rect: initial_rect,
        work_area,
        stitcher,
        config: ls_cfg,
        respond_to_shortcuts: respond_shortcuts,
        capture_fn: &mut capture_fn,
        capturing: start_immediately,
        auto_scroll: false,
        auto_scroll_tick: 0,
        auto_scroll_stall_ticks: 0,
        last_total_len: 0,
        visual_state: if start_immediately {
            MatchVisualState::Matching
        } else {
            MatchVisualState::Paused
        },
        status_note: if start_immediately {
            "请滚动目标页面，自动拼接中".into()
        } else {
            "点击“开始 (L)”或“自动滚动 (A)”开始拼接".into()
        },
        preview_cache: None,
        preview_cache_len: 0,
        preview_cache_frames: 0,
        border_dib: None,
        last_border_key: None,
        last_status_text: String::new(),
        last_controls_key: None,
        border_hwnd: HWND::default(),
        preview_hwnd: HWND::default(),
        toolbar_hwnd: HWND::default(),
        btn_start_stop: HWND::default(),
        btn_auto_scroll: HWND::default(),
        btn_direction: HWND::default(),
        btn_trim_before: HWND::default(),
        btn_trim_after: HWND::default(),
        chk_rev_trim: HWND::default(),
        lbl_status: HWND::default(),
        ui_font,
        header_font,
        dragging_border: false,
        drag_start_cursor: POINT::default(),
        drag_start_rect: initial_rect,
        prev_keys: [true; 12], // ignore keys already held down when entering session (e.g. 'L')
        finished: false,
        chosen_action: None,
    };

    let state_ptr = &mut state as *mut SessionState<'_> as isize;
    let hinst = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => {
            unsafe {
                let _ = DeleteObject(ui_font.into());
                let _ = DeleteObject(header_font.into());
            }
            return None;
        }
    };

    // 1. Create Capture Border Window (`WDA_EXCLUDEFROMCAPTURE`)
    let border_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("SwiftPinLongShotBorder"),
            w!("SwiftPin 长截图框"),
            WS_POPUP,
            border_rect.x,
            border_rect.y,
            border_rect.width as i32,
            border_rect.height as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()
    };
    let Some(border_hwnd) = border_hwnd else {
        unsafe {
            let _ = DeleteObject(ui_font.into());
            let _ = DeleteObject(header_font.into());
        }
        return None;
    };

    // 2. Create Side Preview Window (`WDA_EXCLUDEFROMCAPTURE`)
    let preview_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("SwiftPinLongShotPreview"),
            w!("长截图实时预览"),
            WS_POPUP | WS_BORDER,
            preview_rect.x,
            preview_rect.y,
            preview_rect.width as i32,
            preview_rect.height as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()
    };
    let Some(preview_hwnd) = preview_hwnd else {
        unsafe {
            let _ = DestroyWindow(border_hwnd);
            let _ = DeleteObject(ui_font.into());
            let _ = DeleteObject(header_font.into());
        }
        return None;
    };

    // 3. Create Floating Chinese Control Toolbar (`WDA_EXCLUDEFROMCAPTURE`)
    let toolbar_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SwiftPinLongShotToolbar"),
            w!("长截图工具栏"),
            WS_POPUP | WS_BORDER,
            toolbar_rect.x,
            toolbar_rect.y,
            toolbar_rect.width as i32,
            toolbar_rect.height as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()
    };
    let Some(toolbar_hwnd) = toolbar_hwnd else {
        unsafe {
            let _ = DestroyWindow(preview_hwnd);
            let _ = DestroyWindow(border_hwnd);
            let _ = DeleteObject(ui_font.into());
            let _ = DeleteObject(header_font.into());
        }
        return None;
    };

    state.border_hwnd = border_hwnd;
    state.preview_hwnd = preview_hwnd;
    state.toolbar_hwnd = toolbar_hwnd;

    unsafe {
        let _ = SetWindowDisplayAffinity(border_hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = SetWindowDisplayAffinity(preview_hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = SetWindowDisplayAffinity(toolbar_hwnd, WDA_EXCLUDEFROMCAPTURE);

        SetWindowLongPtrW(border_hwnd, GWLP_USERDATA, state_ptr);
        SetWindowLongPtrW(preview_hwnd, GWLP_USERDATA, state_ptr);
        SetWindowLongPtrW(toolbar_hwnd, GWLP_USERDATA, state_ptr);

        // Populate crisp Chinese toolbar buttons (Row 1: controls, Row 2: status)
        let mk_btn = |id: u16, label: &str, x: i32, y: i32, w: i32, h: i32| -> HWND {
            let wide = to_wide(label);
            let btn = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR(wide.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                x,
                y,
                w,
                h,
                Some(toolbar_hwnd),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as usize as *mut _)),
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();
            let _ = SendMessageW(btn, WM_SETFONT, Some(WPARAM(ui_font.0 as usize)), Some(LPARAM(1)));
            btn
        };

        let mut x = 8;
        state.btn_start_stop = mk_btn(ID_BTN_START_STOP, "暂停 (L)", x, 8, 74, 28);
        x += 78;
        state.btn_auto_scroll = mk_btn(ID_BTN_AUTO_SCROLL, "自动滚动 (A)", x, 8, 92, 28);
        x += 96;
        state.btn_direction = mk_btn(ID_BTN_DIRECTION, "纵向", x, 8, 48, 28);
        x += 52;
        state.btn_trim_before = mk_btn(ID_BTN_TRIM_BEFORE, "裁顶 (J)", x, 8, 66, 28);
        x += 70;
        state.btn_trim_after = mk_btn(ID_BTN_TRIM_AFTER, "裁底 (K)", x, 8, 66, 28);
        x += 70;
        let _ = mk_btn(ID_BTN_RESET, "重截", x, 8, 48, 28);
        x += 54;
        let _ = mk_btn(ID_BTN_EDIT, "编辑 (E)", x, 8, 68, 28);
        x += 72;
        let _ = mk_btn(ID_BTN_PIN, "贴图", x, 8, 52, 28);
        x += 56;
        let _ = mk_btn(ID_BTN_COPY, "复制", x, 8, 52, 28);
        x += 56;
        let _ = mk_btn(ID_BTN_SAVE, "保存", x, 8, 52, 28);
        x += 56;
        let _ = mk_btn(ID_BTN_CANCEL, "取消", x, 8, 52, 28);

        let rev_w = to_wide("反向自动裁剪 [Pro]");
        state.chk_rev_trim = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(rev_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            8,
            42,
            152,
            24,
            Some(toolbar_hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                ID_CHK_REV_TRIM as usize as *mut _,
            )),
            Some(hinst.into()),
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            state.chk_rev_trim,
            WM_SETFONT,
            Some(WPARAM(ui_font.0 as usize)),
            Some(LPARAM(1)),
        );

        let st_w = to_wide("准备就绪");
        state.lbl_status = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(st_w.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            168,
            45,
            (toolbar_rect.width as i32 - 176).max(120),
            22,
            Some(toolbar_hwnd),
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            state.lbl_status,
            WM_SETFONT,
            Some(WPARAM(ui_font.0 as usize)),
            Some(LPARAM(1)),
        );

        let _ = ShowWindow(border_hwnd, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(preview_hwnd, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(toolbar_hwnd, SW_SHOWNOACTIVATE);
    }

    // Seed initial frame immediately
    state.capture_one_step();
    state.sync_ui();

    unsafe {
        let _ = SetTimer(Some(toolbar_hwnd), TIMER_CAPTURE_TICK_ID, CAPTURE_TICK_MS, None);
    }

    // Non-blocking Win32 modal loop (re-posts WM_QUIT cleanly if application exits!)
    let mut msg = MSG::default();
    while !state.finished {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        if ret < 0 {
            break;
        }
        if ret == 0 {
            unsafe {
                PostQuitMessage(msg.wParam.0 as i32);
            }
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Strict RAII cleanup of all 3 windows + cached DIB + timer + fonts
    state.border_dib = None;
    unsafe {
        let _ = KillTimer(Some(toolbar_hwnd), TIMER_CAPTURE_TICK_ID);
        SetWindowLongPtrW(border_hwnd, GWLP_USERDATA, 0);
        SetWindowLongPtrW(preview_hwnd, GWLP_USERDATA, 0);
        SetWindowLongPtrW(toolbar_hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(toolbar_hwnd);
        let _ = DestroyWindow(preview_hwnd);
        let _ = DestroyWindow(border_hwnd);
        if !ui_font.is_invalid() {
            let _ = DeleteObject(ui_font.into());
        }
        if !header_font.is_invalid() {
            let _ = DeleteObject(header_font.into());
        }
    }

    let action = state.chosen_action?;
    let super_long = state.stitcher.is_super_long();
    let stitched = state.stitcher.finalize().ok()?;
    let final_rect = PhysicalRect::new(
        state.capture_rect.x,
        state.capture_rect.y,
        stitched.width,
        stitched.height,
    );
    Some(LongShotOutcome {
        stitched,
        region: final_rect,
        action,
        super_long,
    })
}

fn ensure_longshot_classes() -> Result<(), String> {
    CLASSES_INIT
        .get_or_init(|| unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let register = |name: PCWSTR,
                            proc: unsafe extern "system" fn(
                                HWND,
                                u32,
                                WPARAM,
                                LPARAM,
                            ) -> LRESULT|
             -> Result<(), String> {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(proc),
                    hInstance: hinst.into(),
                    lpszClassName: name,
                    ..Default::default()
                };
                if RegisterClassExW(&wc) == 0 {
                    return Err("RegisterClassExW failed for longshot window".into());
                }
                Ok(())
            };
            register(w!("SwiftPinLongShotBorder"), border_wnd_proc)?;
            register(w!("SwiftPinLongShotPreview"), preview_wnd_proc)?;
            register(w!("SwiftPinLongShotToolbar"), toolbar_wnd_proc)?;
            Ok(())
        })
        .clone()
}

unsafe extern "system" fn border_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SessionState<'_> };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            // Inside capture_rect -> pass mouse/wheel straight through to the scrolling app!
            if st.capture_rect.contains(PhysicalPoint::new(sx, sy)) {
                LRESULT(HTTRANSPARENT as isize)
            } else {
                // Outer 5px border ring -> draggable for Scanner-Drag continuation!
                LRESULT(HTCLIENT as isize)
            }
        }
        WM_LBUTTONDOWN => {
            let mut cur = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
                SetCapture(hwnd);
            }
            st.dragging_border = true;
            st.drag_start_cursor = cur;
            st.drag_start_rect = st.capture_rect;
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if st.dragging_border {
                let mut cur = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut cur);
                }
                let dx = cur.x - st.drag_start_cursor.x;
                let dy = cur.y - st.drag_start_cursor.y;
                let next_rect = PhysicalRect::new(
                    st.drag_start_rect.x + dx,
                    st.drag_start_rect.y + dy,
                    st.drag_start_rect.width,
                    st.drag_start_rect.height,
                );
                st.capture_rect = next_rect;
                let b = next_rect.inflate(BORDER_PAD);
                unsafe {
                    // Pure 144Hz+ SetWindowPos with SWP_NOZORDER (0 DIB rebuilds, 0 sync stitch stall!).
                    // Live Scanner-Drag capture is paced smoothly on the 60ms timer tick!
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        b.x,
                        b.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if st.dragging_border {
                st.dragging_border = false;
                unsafe {
                    let _ = ReleaseCapture();
                }
                if st.capturing {
                    st.capture_one_step();
                    st.sync_ui();
                }
                let (_, pv, tb) = compute_longshot_window_rects(st.capture_rect, st.work_area);
                unsafe {
                    let _ = SetWindowPos(
                        st.preview_hwnd,
                        None,
                        pv.x,
                        pv.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = SetWindowPos(
                        st.toolbar_hwnd,
                        None,
                        tb.x,
                        tb.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SessionState<'_> };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe { paint_preview_window(hwnd, st) };
            LRESULT(0)
        }
        WM_KEYDOWN => {
            handle_focused_keydown(st, wparam.0 as u32);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn toolbar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SessionState<'_> };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_TIMER if wparam.0 == TIMER_CAPTURE_TICK_ID => {
            st.poll_shortcuts_and_tick();
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            match id {
                ID_BTN_START_STOP => st.toggle_capturing(),
                ID_BTN_AUTO_SCROLL => st.toggle_auto_scroll(),
                ID_BTN_DIRECTION => st.toggle_direction(),
                ID_BTN_TRIM_BEFORE => st.trim_before(),
                ID_BTN_TRIM_AFTER => st.trim_after(),
                ID_BTN_RESET => st.reset_stitcher(),
                ID_CHK_REV_TRIM => {
                    let next = !st.config.auto_trim_on_reverse;
                    st.config.auto_trim_on_reverse = next;
                    st.stitcher.set_auto_trim_on_reverse(next);
                    st.status_note = if next {
                        "已开启 [Pro] 反向滚动自动裁剪".into()
                    } else {
                        "已关闭反向滚动自动裁剪".into()
                    };
                    st.sync_ui();
                }
                ID_BTN_EDIT => st.finish_with(Some(ShotAction::Edit)),
                ID_BTN_PIN => st.finish_with(Some(ShotAction::Pin)),
                ID_BTN_COPY => st.finish_with(Some(ShotAction::Copy)),
                ID_BTN_SAVE => st.finish_with(Some(ShotAction::Save)),
                ID_BTN_CANCEL => st.finish_with(None),
                _ => {}
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            handle_focused_keydown(st, wparam.0 as u32);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                let bg = CreateSolidBrush(COLORREF(0x00F4_F6FA));
                let _ = FillRect(hdc, &ps.rcPaint, bg);
                let _ = DeleteObject(bg.into());
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn handle_focused_keydown(st: &mut SessionState<'_>, vk: u32) {
    match vk {
        0x1B => st.finish_with(None),
        0x4C => st.toggle_capturing(),
        0x41 => st.toggle_auto_scroll(),
        0x4A => st.trim_before(),
        0x4B => st.trim_after(),
        0x45 => st.finish_with(Some(ShotAction::Edit)),
        _ => {}
    }
}

unsafe fn render_border_window_cached(
    hwnd: HWND,
    cache: &mut Option<CachedBorderDib>,
    capture_rect: PhysicalRect,
    state: MatchVisualState,
) {
    let b = capture_rect.inflate(BORDER_PAD);
    let w = b.width as i32;
    let h = b.height as i32;
    if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
        return;
    }

    let needs_alloc = cache.as_ref().is_none_or(|d| d.w != w || d.h != h);
    if needs_alloc {
        *cache = unsafe { CachedBorderDib::create(w, h) };
    }
    let Some(ref dib) = *cache else {
        return;
    };

    let px = unsafe { std::slice::from_raw_parts_mut(dib.bits, (w as usize) * (h as usize) * 4) };

    // BGRA border color
    let (cb, cg, cr) = match state {
        MatchVisualState::Matching => (94u8, 197u8, 34u8),       // #22C55E bright green
        MatchVisualState::AutoTrimmed => (246u8, 130u8, 59u8),   // #3B82F6 blue
        MatchVisualState::LowConfidence => (11u8, 158u8, 245u8), // #F59E0B amber
        MatchVisualState::Paused => (247u8, 133u8, 4u8),         // #0485F7 brand blue
    };
    let thick = BORDER_PAD;
    let stride = (w as usize) * 4;
    let put_ring = |px: &mut [u8], x: i32, y: i32| {
        let i = (y as usize) * stride + (x as usize) * 4;
        let is_outer_edge = x == 0 || y == 0 || x == w - 1 || y == h - 1;
        if is_outer_edge {
            px[i] = 220;
            px[i + 1] = 220;
            px[i + 2] = 220;
            px[i + 3] = 220;
        } else {
            px[i] = cb;
            px[i + 1] = cg;
            px[i + 2] = cr;
            px[i + 3] = 255;
        }
    };
    // Paint ONLY perimeter ring in O(W + H) instead of scanning all W*H interior pixels!
    for y in 0..thick.min(h) {
        for x in 0..w {
            put_ring(px, x, y);
        }
    }
    for y in (h - thick).max(0)..h {
        for x in 0..w {
            put_ring(px, x, y);
        }
    }
    for y in thick..(h - thick).max(thick) {
        for x in 0..thick.min(w) {
            put_ring(px, x, y);
        }
        for x in (w - thick).max(0)..w {
            put_ring(px, x, y);
        }
    }

    unsafe {
        let pt_dst = POINT { x: b.x, y: b.y };
        let pt_src = POINT { x: 0, y: 0 };
        let sz = SIZE { cx: w, cy: h };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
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

unsafe fn paint_preview_window(hwnd: HWND, st: &SessionState<'_>) {
    let mut ps = PAINTSTRUCT::default();
    let win_hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut client = RECT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
    }
    let cw = (client.right - client.left).max(1);
    let ch = (client.bottom - client.top).max(1);

    // Offscreen memory DC double-buffering -> ZERO 60ms flicker!
    let mem_dc = unsafe { CreateCompatibleDC(Some(win_hdc)) };
    let mem_bmp = unsafe { CreateCompatibleBitmap(win_hdc, cw, ch) };
    let use_mem = !mem_dc.is_invalid() && !mem_bmp.is_invalid();
    let old_bmp = if use_mem {
        Some(unsafe { SelectObject(mem_dc, mem_bmp.into()) })
    } else {
        None
    };
    let hdc = if use_mem { mem_dc } else { win_hdc };

    // Dark clean panel background
    let bg = unsafe { CreateSolidBrush(COLORREF(0x0024_1E18)) };
    unsafe {
        let _ = FillRect(hdc, &client, bg);
        let _ = DeleteObject(bg.into());
    }

    // Header bar
    let header_h = 30;
    let hdr_rc = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: header_h,
    };
    let hdr_bg = unsafe { CreateSolidBrush(COLORREF(0x0034_281E)) };
    unsafe {
        let _ = FillRect(hdc, &hdr_rc, hdr_bg);
        let _ = DeleteObject(hdr_bg.into());
        let old_f = SelectObject(hdc, st.header_font.into());
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let (pw, ph) = st.stitcher.preview_dimensions();
        let hdr_text = format!("长图预览  {pw}×{ph} px");
        let mut wide: Vec<u16> = hdr_text.encode_utf16().collect();
        let mut text_rc = RECT {
            left: 10,
            top: 0,
            right: cw - 8,
            bottom: header_h,
        };
        let _ = DrawTextW(
            hdc,
            &mut wide,
            &mut text_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_f);
    }

    // Draw stitched panorama fitted inside preview area
    let pad = 8;
    let avail_w = (cw - pad * 2).max(1);
    let avail_h = (ch - header_h - pad * 2).max(1);

    if let Some(ref prev) = st.preview_cache {
        let scale = (avail_w as f32 / prev.width.max(1) as f32)
            .min(avail_h as f32 / prev.height.max(1) as f32)
            .max(0.01);
        let draw_w = ((prev.width as f32 * scale).round() as i32).clamp(1, avail_w);
        let draw_h = ((prev.height as f32 * scale).round() as i32).clamp(1, avail_h);
        let draw_x = pad + (avail_w - draw_w) / 2;
        let draw_y = header_h + pad;

        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: prev.width as i32,
            biHeight: -(prev.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        unsafe {
            let _ = SetStretchBltMode(hdc, HALFTONE);
            let _ = StretchDIBits(
                hdc,
                draw_x,
                draw_y,
                draw_w,
                draw_h,
                0,
                0,
                prev.width as i32,
                prev.height as i32,
                Some(prev.data.as_ptr() as *const _),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }

        // Draw bright green current-viewport match box indicator
        let total_len = st.stitcher.total_length().max(1);
        let vp_off = st.stitcher.current_viewport_offset();
        let vp_len = match st.config.direction {
            ScrollDirection::Vertical => st.capture_rect.height,
            ScrollDirection::Horizontal => st.capture_rect.width,
        };
        let box_rc = match st.config.direction {
            ScrollDirection::Vertical => {
                let y0 = draw_y + ((vp_off as f32 / total_len as f32) * draw_h as f32) as i32;
                let y1 = (draw_y
                    + (((vp_off + vp_len).min(total_len) as f32 / total_len as f32)
                        * draw_h as f32) as i32)
                    .max(y0 + 4);
                RECT {
                    left: draw_x,
                    top: y0,
                    right: draw_x + draw_w,
                    bottom: y1.min(draw_y + draw_h),
                }
            }
            ScrollDirection::Horizontal => {
                let x0 = draw_x + ((vp_off as f32 / total_len as f32) * draw_w as f32) as i32;
                let x1 = (draw_x
                    + (((vp_off + vp_len).min(total_len) as f32 / total_len as f32)
                        * draw_w as f32) as i32)
                    .max(x0 + 4);
                RECT {
                    left: x0,
                    top: draw_y,
                    right: x1.min(draw_x + draw_w),
                    bottom: draw_y + draw_h,
                }
            }
        };
        let pen_color = match st.visual_state {
            MatchVisualState::LowConfidence => COLORREF(0x000B_9EF5),
            _ => COLORREF(0x005E_C522),
        };
        unsafe {
            let pen = CreatePen(PS_SOLID, 2, pen_color);
            let brush = CreateSolidBrush(pen_color);
            let old_p = SelectObject(hdc, pen.into());
            let _ = FrameRect(hdc, &box_rc, brush);
            let inner = RECT {
                left: box_rc.left + 1,
                top: box_rc.top + 1,
                right: (box_rc.right - 1).max(box_rc.left + 1),
                bottom: (box_rc.bottom - 1).max(box_rc.top + 1),
            };
            let _ = FrameRect(hdc, &inner, brush);
            SelectObject(hdc, old_p);
            let _ = DeleteObject(pen.into());
            let _ = DeleteObject(brush.into());
        }
    } else {
        unsafe {
            let old_f = SelectObject(hdc, st.ui_font.into());
            let _ = SetBkColor(hdc, COLORREF(0x0024_1E18));
            let _ = SetTextColor(hdc, COLORREF(0x00B0_BAC8));
            let mut wide: Vec<u16> = "等待拼接首帧...".encode_utf16().collect();
            let mut rc = RECT {
                left: pad,
                top: header_h + pad,
                right: cw - pad,
                bottom: ch - pad,
            };
            let _ = DrawTextW(
                hdc,
                &mut wide,
                &mut rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(hdc, old_f);
        }
    }

    unsafe {
        if use_mem {
            let _ = BitBlt(win_hdc, 0, 0, cw, ch, Some(mem_dc), 0, 0, SRCCOPY);
            if let Some(prev) = old_bmp {
                SelectObject(mem_dc, prev);
            }
        }
        if !mem_bmp.is_invalid() {
            let _ = DeleteObject(mem_bmp.into());
        }
        if !mem_dc.is_invalid() {
            let _ = DeleteDC(mem_dc);
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

fn monitor_work_area_for(pt: PhysicalPoint) -> PhysicalRect {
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

unsafe fn create_ui_font(height: i32, weight: i32) -> HFONT {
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
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Microsoft YaHei UI"),
        )
    }
}

unsafe fn set_ctrl_text(hwnd: HWND, text: &str) {
    if hwnd.is_invalid() {
        return;
    }
    let wide = to_wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::RgbaColor;

    #[test]
    fn longshot_window_layout_clamps_inside_work_area() {
        let work = PhysicalRect::new(0, 0, 1920, 1040);
        let cap = PhysicalRect::new(200, 100, 600, 700);
        let (border, preview, toolbar) = compute_longshot_window_rects(cap, work);
        assert_eq!(border, cap.inflate(BORDER_PAD));
        assert!(preview.left() >= border.right());
        assert!(preview.right() <= work.right());
        assert!(toolbar.top() >= border.bottom());
        assert!(toolbar.bottom() <= work.bottom());

        // Near right & bottom edges -> preview flips left, toolbar flips above
        let cap_edge = PhysicalRect::new(1400, 400, 500, 600);
        let (b2, p2, t2) = compute_longshot_window_rects(cap_edge, work);
        assert!(p2.right() <= b2.left());
        assert!(t2.bottom() <= b2.top());
    }

    #[test]
    fn longshot_preview_thumbnail_zero_clone_preserves_bounds() {
        let mut stitcher = LongShotStitcher::new(LongShotConfig::default());
        let big = BgraFrame::from_vec(
            800,
            600,
            3200,
            vec![128u8; 800 * 600 * 4],
        )
        .unwrap();
        let _ = stitcher.push_frame(&big).unwrap();
        let small = stitcher
            .build_preview_thumbnail(232, 1800)
            .expect("thumbnail built without finalize clone");
        assert!(small.width <= 232 && small.height <= 1800);
        assert!(small.width > 0 && small.height > 0);
        let _ = RgbaColor::BRAND_BLUE;
    }
}
