//! Real Interactive Screen Recording HUD & Live Capture Controller (`P0-10`, `P0-12`):
//! - Ship-grade zero-stutter recording border (`WDA_EXCLUDEFROMCAPTURE`):
//!   * Crisp static high-contrast border (ZERO 120ms ants-timer DIB rebuilds!)
//!   * Single persistent cached `CreateDIBSection` reused across the entire recording session
//!   * Incremental in-place live annotation (`边录边标注`) painting directly onto the cached DIB
//!     and uploading ONLY the tiny stroke dirty rect via `UpdateLayeredWindowIndirect` (`prcDirty`) —
//!     ZERO 33 MiB `ink_frame` clone or full-frame DIB rebuild per `WM_MOUSEMOVE`!
//!   * Lightweight 28-byte `InkOp` commands synced to the capture worker's in-place canvas
//! - Floating Chinese HUD control bar (`WDA_EXCLUDEFROMCAPTURE`) with FPS (`5/16/24/30/60`),
//!   Delay (`0/1/2/3/5/10s`), Normal vs Quick Direct MP4, System Audio, Microphone, Mouse/Key
//!   HUD animations, Webcam PiP, Live Annotate, Start/Pause/Resume/Stop, Discard, and live timer
//! - RAII `HighResTimerGuard` (`timeBeginPeriod(1)` / `timeEndPeriod(1)` via dynamic `winmm.dll`
//!   so 0 idle DLL overhead!) + high-resolution waitable timer so 60 FPS hits rock-solid **60 FPS**!
//! - External global hotkey hooks (`Ctrl+Shift+R` stop, pause hotkey) via atomic HUD HWND messaging.

use crate::longshot_ui::{
    OverlayMonitor, ToolbarFont, ToolbarLayout, WM_REFLOW_TOOLBAR, place_window,
};
use capture_engine::CaptureSession;
use core_types::config::RecToolbarVisibility;
use core_types::{
    AppConfig, AudioMixConfig, FpsPreset, PhysicalPoint, PhysicalRect, RecordingMode,
    RecordingQuality, RecordingSessionConfig, RgbaColor, RgbaFrame, WebcamOverlayConfig,
    WebcamShape,
};
use parking_lot::Mutex;
use screen_recorder::{enumerate_webcams, RecordedClip, RecordingSession};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{s, w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, FreeLibrary, HANDLE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, InvalidateRect, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CREATE_WAITABLE_TIMER_MANUAL_RESET,
    TIMER_ALL_ACCESS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, ReleaseCapture, SetCapture,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetDlgItem,
    GetMessageW, GetWindowLongPtrW, IsChild, IsWindowVisible, KillTimer, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    UpdateLayeredWindowIndirect, BM_GETCHECK,
    BM_SETCHECK, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL,
    CB_SETCURSEL, CB_SETITEMHEIGHT, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HMENU, HTCLIENT,
    HTTRANSPARENT, IDYES, MB_ICONQUESTION, MB_YESNO, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    UPDATELAYEREDWINDOWINFO, WDA_EXCLUDEFROMCAPTURE, WINDOW_STYLE, WM_APP, WM_CAPTURECHANGED,
    WM_COMMAND, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCHITTEST, WM_SETTINGCHANGE, WM_SYSKEYDOWN, WM_THEMECHANGED, WM_TIMER,
    WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const BORDER_PAD: i32 = 5;
const TIMER_HUD_TICK_ID: usize = 1201;
const WM_REC_EXTERNAL_STOP: u32 = WM_APP + 31;
const WM_REC_EXTERNAL_PAUSE: u32 = WM_APP + 32;
const LIVE_INK_COLOR: RgbaColor = RgbaColor::rgba(239, 68, 68, 235);
const LIVE_INK_RADIUS: i32 = 3;

// HUD control IDs
const ID_CB_FPS: u16 = 6201;
const ID_CB_DELAY: u16 = 6202;
const ID_CB_MODE: u16 = 6203;
const ID_CHK_SYS_AUDIO: u16 = 6204;
const ID_CHK_MIC_AUDIO: u16 = 6205;
const ID_CHK_INPUT_HUD: u16 = 6206;
const ID_CHK_WEBCAM: u16 = 6207;
const ID_CHK_ANNOTATE: u16 = 6208;
const ID_BTN_CLEAR_INK: u16 = 6209;
const ID_BTN_START_PAUSE: u16 = 6210;
const ID_BTN_STOP: u16 = 6211;
const ID_BTN_DISCARD: u16 = 6212;

const FPS_PRESETS: [(FpsPreset, &str); 5] = [
    (FpsPreset::Fps5, "5 FPS"),
    (FpsPreset::Fps16, "16 FPS"),
    (FpsPreset::Fps24, "24 FPS"),
    (FpsPreset::Fps30, "30 FPS"),
    (FpsPreset::Fps60, "60 FPS"),
];

const DELAY_OPTIONS: [(u8, &str); 6] = [
    (0, "无延时"),
    (1, "延时 1 秒"),
    (2, "延时 2 秒"),
    (3, "延时 3 秒"),
    (5, "延时 5 秒"),
    (10, "延时 10 秒"),
];

static ACTIVE_REC_HUD_HWND: AtomicIsize = AtomicIsize::new(0);
static REC_CLASSES_INIT: OnceLock<Result<(), String>> = OnceLock::new();

// ============================================================================
// RAII `timeBeginPeriod(1)` / `timeEndPeriod(1)` Guard (Dynamic `winmm.dll`)
// ============================================================================

type TimePeriodFn = unsafe extern "system" fn(u32) -> u32;

/// RAII Windows 1 ms multimedia timer resolution guard (`timeBeginPeriod` / `timeEndPeriod`).
///
/// Dynamically loads `winmm.dll` ONLY while a recording session is actively running, ensuring
/// zero idle DLL residency while guaranteeing true 60 FPS capture pacing instead of the ~32 FPS
/// cap caused by Windows' default 15.625 ms timer tick!
pub struct HighResTimerGuard {
    module: HMODULE,
    end_fn: Option<TimePeriodFn>,
    period_ms: u32,
    active: bool,
}

impl HighResTimerGuard {
    pub fn acquire(period_ms: u32) -> Self {
        let period_ms = period_ms.max(1);
        unsafe {
            let Ok(module) = LoadLibraryW(w!("winmm.dll")) else {
                return Self {
                    module: HMODULE::default(),
                    end_fn: None,
                    period_ms,
                    active: false,
                };
            };
            let begin_sym = GetProcAddress(module, s!("timeBeginPeriod"));
            let end_sym = GetProcAddress(module, s!("timeEndPeriod"));
            if let (Some(bf), Some(ef)) = (begin_sym, end_sym) {
                let begin_fn: TimePeriodFn = std::mem::transmute(bf);
                let end_fn: TimePeriodFn = std::mem::transmute(ef);
                if begin_fn(period_ms) == 0 {
                    return Self {
                        module,
                        end_fn: Some(end_fn),
                        period_ms,
                        active: true,
                    };
                }
            }
            let _ = FreeLibrary(module);
            Self {
                module: HMODULE::default(),
                end_fn: None,
                period_ms,
                active: false,
            }
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        unsafe {
            if self.active {
                if let Some(end_fn) = self.end_fn {
                    let _ = end_fn(self.period_ms);
                }
                self.active = false;
            }
            if !self.module.is_invalid() && !self.module.0.is_null() {
                let _ = FreeLibrary(self.module);
                self.module = HMODULE::default();
            }
        }
    }
}

/// Optional high-resolution Win32 waitable timer (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) for
/// sub-millisecond drift-free 60 FPS frame pacing.
struct HighResWaitableTimer(HANDLE);

impl HighResWaitableTimer {
    fn create() -> Option<Self> {
        unsafe {
            let h = CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_MANUAL_RESET | CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()?;
            (!h.is_invalid() && !h.0.is_null()).then_some(Self(h))
        }
    }

    fn sleep_duration(&self, dur: Duration) -> bool {
        // Negative relative due time in 100-nanosecond intervals
        let ticks = (dur.as_nanos() / 100).clamp(1, i64::MAX as u128) as i64;
        let due_time = -ticks;
        unsafe {
            if SetWaitableTimer(self.0, &due_time, 0, None, None, false).is_ok() {
                let _ = WaitForSingleObject(self.0, 100);
                return true;
            }
        }
        false
    }
}

impl Drop for HighResWaitableTimer {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_invalid() && !self.0.0.is_null() {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Returns `true` while an interactive recording HUD session is open.
pub fn is_recording_hud_active() -> bool {
    ACTIVE_REC_HUD_HWND.load(Ordering::Acquire) != 0
}

/// Request the active recording HUD to stop cleanly (invoked by global `Ctrl+Shift+R` hotkey).
pub fn request_stop_active_recording() -> bool {
    let raw = ACTIVE_REC_HUD_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return false;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut _)),
            WM_REC_EXTERNAL_STOP,
            WPARAM(0),
            LPARAM(0),
        );
    }
    true
}

/// Request the active recording HUD to pause/resume cleanly (invoked by global pause hotkey).
pub fn request_toggle_pause_active_recording() -> bool {
    let raw = ACTIVE_REC_HUD_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return false;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut _)),
            WM_REC_EXTERNAL_PAUSE,
            WPARAM(0),
            LPARAM(0),
        );
    }
    true
}

/// Result returned when the interactive Recording HUD finishes.
pub enum RecordingHudOutcome {
    Completed {
        clip: RecordedClip,
        mode: RecordingMode,
        quick_mp4_path: Option<PathBuf>,
    },
    Discarded,
    Error(String),
}

/// Each combo box occupies one row in height. Its drop list is sized separately.
fn recording_layout(monitor: OverlayMonitor) -> ToolbarLayout<12> {
    // Keep the longest captions ("取消倒计时" and "停止完成") readable even
    // when three actions must share a row on a short, high-DPI display.
    let short = monitor.work.height < monitor.px(240) as u32;
    monitor.toolbar(
        [
            (ID_CB_FPS, 104),
            (ID_CB_DELAY, 128),
            (ID_CB_MODE, 152),
            (ID_CHK_SYS_AUDIO, 80),
            (ID_CHK_MIC_AUDIO, 80),
            (ID_CHK_INPUT_HUD, 96),
            (ID_CHK_WEBCAM, 130),
            (ID_CHK_ANNOTATE, 114),
            (ID_BTN_START_PAUSE, if short { 92 } else { 100 }),
            (ID_BTN_STOP, if short { 76 } else { 92 }),
            (ID_BTN_CLEAR_INK, if short { 76 } else { 92 }),
            (ID_BTN_DISCARD, if short { 56 } else { 60 }),
        ],
        ID_BTN_START_PAUSE,
        if monitor.work.height < monitor.px(300) as u32 {
            200
        } else {
            440
        },
        0,
    )
}

/// Default 96 DPI layout for callers that supply only physical rectangles.
pub fn compute_recording_hud_rects(
    region: PhysicalRect,
    work_area: PhysicalRect,
) -> (PhysicalRect, PhysicalRect) {
    let monitor = OverlayMonitor {
        work: work_area,
        dpi: 96,
    };
    let border = region.inflate(BORDER_PAD);
    (
        border,
        monitor.position(border, recording_layout(monitor).size),
    )
}

/// Format recording elapsed milliseconds as `MM:SS.d`.
pub fn format_elapsed_ms(ms: u64) -> String {
    let total_tenths = ms / 100;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}.{tenths}")
}

/// Build a bottom-right circular/rounded webcam PiP placement inside `region`.
pub fn build_webcam_config_for_region(device_id: String, region: PhysicalRect) -> WebcamOverlayConfig {
    let size = ((region.width.min(region.height) as f32) * 0.24)
        .round()
        .clamp(96.0, 260.0) as u32;
    let margin = 16i32;
    let x = (region.width as i32 - size as i32 - margin).max(0);
    let y = (region.height as i32 - size as i32 - margin).max(0);
    WebcamOverlayConfig {
        device_id,
        enabled: true,
        bounds: PhysicalRect::new(x, y, size, size),
        shape: WebcamShape::Circle { pan_x: 0.0, pan_y: 0.0 },
        rotation_steps: 0,
        mirror_horizontal: true,
        border_width: 3.0,
        border_color: RgbaColor::WHITE,
    }
}

/// Draw a smooth ink stroke segment directly onto a mutable RGBA pixel slice (`边录边标注`).
pub fn draw_ink_segment_buf(
    data: &mut [u8],
    width: u32,
    height: u32,
    stride: u32,
    p0: (i32, i32),
    p1: (i32, i32),
    radius: i32,
    color: RgbaColor,
) {
    let dx = (p1.0 - p0.0) as f32;
    let dy = (p1.1 - p0.1) as f32;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    let r2 = radius * radius;
    let w = width as i32;
    let h = height as i32;
    let stride_u = stride as usize;

    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let cx = (p0.0 as f32 + dx * t).round() as i32;
        let cy = (p0.1 as f32 + dy * t).round() as i32;
        let y0 = (cy - radius).max(0);
        let y1 = (cy + radius).min(h - 1);
        let x0 = (cx - radius).max(0);
        let x1 = (cx + radius).min(w - 1);
        for y in y0..=y1 {
            let dy2 = (y - cy) * (y - cy);
            let row = (y as usize) * stride_u;
            for x in x0..=x1 {
                let dx2 = (x - cx) * (x - cx);
                if dx2 + dy2 <= r2 {
                    let i = row + (x as usize) * 4;
                    if i + 4 <= data.len() {
                        data[i] = color.r;
                        data[i + 1] = color.g;
                        data[i + 2] = color.b;
                        data[i + 3] = color.a;
                    }
                }
            }
        }
    }
}

/// Draw a smooth red ink stroke segment onto a transparent RGBA overlay (`边录边标注`).
pub fn draw_ink_segment(
    frame: &mut RgbaFrame,
    p0: (i32, i32),
    p1: (i32, i32),
    radius: i32,
    color: RgbaColor,
) {
    let mut buf = frame.data.to_vec();
    draw_ink_segment_buf(&mut buf, frame.width, frame.height, frame.stride, p0, p1, radius, color);
    frame.data = buf.into();
}

/// Incrementally paint an ink stroke segment directly onto a premultiplied BGRA8 layered-window
/// DIB buffer, restricted strictly inside the interior `[BORDER_PAD..w-BORDER_PAD)` and returning
/// the tight dirty `RECT` for `UpdateLayeredWindowIndirect(prcDirty)`!
pub fn paint_ink_segment_premul_bgra(
    dib_bgra: &mut [u8],
    dib_w: i32,
    dib_h: i32,
    pad: i32,
    p0_local: (i32, i32),
    p1_local: (i32, i32),
    radius: i32,
    color: RgbaColor,
) -> Option<RECT> {
    if dib_w <= pad * 2 || dib_h <= pad * 2 {
        return None;
    }
    let min_x = pad;
    let max_x = dib_w - pad - 1;
    let min_y = pad;
    let max_y = dib_h - pad - 1;

    let x0_d = (p0_local.0 + pad).clamp(min_x, max_x);
    let y0_d = (p0_local.1 + pad).clamp(min_y, max_y);
    let x1_d = (p1_local.0 + pad).clamp(min_x, max_x);
    let y1_d = (p1_local.1 + pad).clamp(min_y, max_y);

    let dx = (x1_d - x0_d) as f32;
    let dy = (y1_d - y0_d) as f32;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    let r = radius.max(1);
    let r2 = r * r;

    let a = color.a as u16;
    let pm_b = ((color.b as u16 * a) / 255) as u8;
    let pm_g = ((color.g as u16 * a) / 255) as u8;
    let pm_r = ((color.r as u16 * a) / 255) as u8;
    let pm_a = color.a;

    let dirty_l = (x0_d.min(x1_d) - r).clamp(min_x, max_x);
    let dirty_t = (y0_d.min(y1_d) - r).clamp(min_y, max_y);
    let dirty_r = (x0_d.max(x1_d) + r + 1).clamp(min_x + 1, dib_w - pad);
    let dirty_b = (y0_d.max(y1_d) + r + 1).clamp(min_y + 1, dib_h - pad);

    let stride = (dib_w as usize) * 4;
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let cx = (x0_d as f32 + dx * t).round() as i32;
        let cy = (y0_d as f32 + dy * t).round() as i32;
        let sy0 = (cy - r).max(min_y);
        let sy1 = (cy + r).min(max_y);
        let sx0 = (cx - r).max(min_x);
        let sx1 = (cx + r).min(max_x);
        for y in sy0..=sy1 {
            let dy2 = (y - cy) * (y - cy);
            let row = (y as usize) * stride;
            for x in sx0..=sx1 {
                let dx2 = (x - cx) * (x - cx);
                if dx2 + dy2 <= r2 {
                    let i = row + (x as usize) * 4;
                    if i + 4 <= dib_bgra.len() {
                        dib_bgra[i] = pm_b;
                        dib_bgra[i + 1] = pm_g;
                        dib_bgra[i + 2] = pm_r;
                        dib_bgra[i + 3] = pm_a;
                    }
                }
            }
        }
    }

    Some(RECT {
        left: dirty_l,
        top: dirty_t,
        right: dirty_r,
        bottom: dirty_b,
    })
}

/// Lightweight 28-byte incremental live-annotation command sent from UI thread to capture worker
/// (replaces cloning 8–33 MiB `RgbaFrame` on every `WM_MOUSEMOVE`!).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InkOp {
    Segment {
        p0: (i32, i32),
        p1: (i32, i32),
        radius: i32,
        color: RgbaColor,
    },
    Clear,
}

/// Persistent in-place RGBA ink buffer owned by the capture worker thread (zero per-move clones,
/// tight dirty bounding box so alpha-blitting only scans touched rows!).
struct WorkerInkCanvas {
    width: u32,
    height: u32,
    data: Vec<u8>,
    has_ink: bool,
    /// `(min_x, min_y, max_x_excl, max_y_excl)` bounding box of drawn ink.
    dirty_bbox: Option<(usize, usize, usize, usize)>,
}

impl WorkerInkCanvas {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: Vec::new(),
            has_ink: false,
            dirty_bbox: None,
        }
    }

    fn apply_op(&mut self, op: InkOp) {
        match op {
            InkOp::Clear => {
                if let Some((x0, y0, x1, y1)) = self.dirty_bbox.take() {
                    let stride = (self.width as usize) * 4;
                    for y in y0..y1 {
                        let start = y * stride + x0 * 4;
                        let end = y * stride + x1 * 4;
                        if end <= self.data.len() {
                            self.data[start..end].fill(0);
                        }
                    }
                }
                self.has_ink = false;
            }
            InkOp::Segment {
                p0,
                p1,
                radius,
                color,
            } => {
                if self.width == 0 || self.height == 0 {
                    return;
                }
                let needed = (self.width as usize) * (self.height as usize) * 4;
                if self.data.len() != needed {
                    self.data.resize(needed, 0);
                }
                draw_ink_segment_buf(
                    &mut self.data,
                    self.width,
                    self.height,
                    self.width * 4,
                    p0,
                    p1,
                    radius,
                    color,
                );
                let r = radius.max(1);
                let bx0 = (p0.0.min(p1.0) - r).clamp(0, self.width as i32 - 1) as usize;
                let by0 = (p0.1.min(p1.1) - r).clamp(0, self.height as i32 - 1) as usize;
                let bx1 = (p0.0.max(p1.0) + r + 1).clamp(1, self.width as i32) as usize;
                let by1 = (p0.1.max(p1.1) + r + 1).clamp(1, self.height as i32) as usize;
                self.dirty_bbox = Some(match self.dirty_bbox {
                    Some((x0, y0, x1, y1)) => (x0.min(bx0), y0.min(by0), x1.max(bx1), y1.max(by1)),
                    None => (bx0, by0, bx1, by1),
                });
                self.has_ink = true;
            }
        }
    }

    fn blend_onto_rgba(&self, dst_rgba: &mut [u8], dst_w: u32, dst_h: u32) {
        if !self.has_ink || self.data.is_empty() {
            return;
        }
        let Some((x0, y0, x1, y1)) = self.dirty_bbox else {
            return;
        };
        let max_w = (self.width.min(dst_w) as usize).min(x1);
        let max_h = (self.height.min(dst_h) as usize).min(y1);
        let src_stride = (self.width as usize) * 4;
        let dst_stride = (dst_w as usize) * 4;
        for y in y0..max_h {
            let srow = y * src_stride;
            let drow = y * dst_stride;
            for x in x0..max_w {
                let s = srow + x * 4;
                let sa = self.data[s + 3] as u16;
                if sa == 0 {
                    continue;
                }
                let d = drow + x * 4;
                if d + 4 > dst_rgba.len() {
                    continue;
                }
                if sa == 255 {
                    dst_rgba[d] = self.data[s];
                    dst_rgba[d + 1] = self.data[s + 1];
                    dst_rgba[d + 2] = self.data[s + 2];
                    dst_rgba[d + 3] = 255;
                } else {
                    let inv = 255 - sa;
                    dst_rgba[d] = ((self.data[s] as u16 * sa + dst_rgba[d] as u16 * inv) / 255) as u8;
                    dst_rgba[d + 1] =
                        ((self.data[s + 1] as u16 * sa + dst_rgba[d + 1] as u16 * inv) / 255) as u8;
                    dst_rgba[d + 2] =
                        ((self.data[s + 2] as u16 * sa + dst_rgba[d + 2] as u16 * inv) / 255) as u8;
                    dst_rgba[d + 3] = 255;
                }
            }
        }
    }
}

/// Persistent cached 32-bit premultiplied BGRA DIB for the recording border + live ink window.
/// Allocated ONCE per recording region size and updated incrementally with zero per-move allocations!
struct CachedRecBorderDib {
    w: i32,
    h: i32,
    hbmp: HBITMAP,
    bits: *mut u8,
    hdc: HDC,
    old_bmp: HGDIOBJ,
}

impl CachedRecBorderDib {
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
        let hbmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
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

    #[inline]
    fn pixels_mut(&mut self) -> &mut [u8] {
        let total = (self.w as usize) * (self.h as usize) * 4;
        unsafe { std::slice::from_raw_parts_mut(self.bits, total) }
    }
}

impl Drop for CachedRecBorderDib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bmp);
            let _ = DeleteDC(self.hdc);
            let _ = DeleteObject(self.hbmp.into());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecPhase {
    Ready,
    Countdown,
    Recording,
    Paused,
}

struct CaptureWorkerHandle {
    stop_flag: Arc<AtomicBool>,
    discard_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    elapsed_ms: Arc<AtomicU64>,
    frame_count: Arc<AtomicU64>,
    pending_ink_ops: Arc<Mutex<Vec<InkOp>>>,
    ink_ops_pending: Arc<AtomicBool>,
    join: Option<JoinHandle<Result<Option<RecordedClip>, String>>>,
    quick_mp4_path: Option<PathBuf>,
    mode: RecordingMode,
}

impl CaptureWorkerHandle {
    fn finish(mut self, discard: bool) -> Result<(Option<RecordedClip>, RecordingMode, Option<PathBuf>), String> {
        self.discard_flag.store(discard, Ordering::Release);
        self.stop_flag.store(true, Ordering::Release);
        let clip_res = match self.join.take() {
            Some(h) => h.join().map_err(|_| "录屏采集线程异常退出".to_string())?,
            None => Ok(None),
        };
        clip_res.map(|c| (c, self.mode, self.quick_mp4_path))
    }
}

struct HudState {
    region: PhysicalRect,
    monitor: OverlayMonitor,
    layout: ToolbarLayout<12>,
    ui_font: ToolbarFont,
    config: AppConfig,
    recovery_dir: PathBuf,
    quick_mp4_target: Option<PathBuf>,

    phase: RecPhase,
    start_requested: bool,
    auto_hide: bool,
    selected_fps: FpsPreset,
    selected_delay_secs: u8,
    selected_mode: RecordingMode,
    sys_audio: bool,
    mic_audio: bool,
    input_hud: bool,
    webcam_enabled: bool,
    live_annotate: bool,

    countdown_until: Option<Instant>,
    worker: Option<CaptureWorkerHandle>,
    /// Cached layered border DIB reused across the whole session (ZERO 33 MiB per-move allocs!).
    border_dib: Option<CachedRecBorderDib>,
    last_rendered_border_key: Option<(u32, u32, RecPhase, bool)>,
    last_status_text: String,
    drawing_ink: bool,
    last_ink_pt: Option<(i32, i32)>,

    // Drag-reposition border before recording starts
    dragging_border: bool,
    drag_start_cursor: POINT,
    drag_start_region: PhysicalRect,

    // Win32 handles
    border_hwnd: HWND,
    hud_hwnd: HWND,
    cb_fps: HWND,
    cb_delay: HWND,
    cb_mode: HWND,
    chk_sys: HWND,
    chk_mic: HWND,
    chk_input: HWND,
    chk_cam: HWND,
    chk_annotate: HWND,
    btn_clear_ink: HWND,
    btn_start_pause: HWND,
    btn_stop: HWND,
    lbl_status: HWND,

    finished: bool,
    outcome: Option<RecordingHudOutcome>,
}

impl HudState {
    fn toolbar_rect(&self) -> PhysicalRect {
        self.monitor.position(self.region.inflate(BORDER_PAD), self.layout.size)
    }

    fn update_toolbar_visibility(&self) {
        if !self.auto_hide {
            return;
        }
        let mut cursor = POINT::default();
        unsafe {
            let show = self.phase != RecPhase::Recording
                || GetCursorPos(&mut cursor).is_err()
                || self.toolbar_rect().inflate(6).contains(PhysicalPoint::new(cursor.x, cursor.y));
            if show != IsWindowVisible(self.hud_hwnd).as_bool() {
                let _ = ShowWindow(self.hud_hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    fn apply_layout(&mut self, monitor: OverlayMonitor) {
        let new_font = (self.monitor.dpi != monitor.dpi)
            .then(|| ToolbarFont::new(&self.config.appearance.theme_font, monitor));
        let font = new_font.as_ref().unwrap_or(&self.ui_font);
        for (id, mut rect) in self.layout.controls {
            let Ok(control) = (unsafe { GetDlgItem(Some(self.hud_hwnd), id as i32) }) else {
                continue;
            };
            font.apply(control);
            if matches!(id, ID_CB_FPS | ID_CB_DELAY | ID_CB_MODE) {
                // A DROPDOWNLIST's window height includes its drop list. Only
                // its selection field belongs to the toolbar row.
                let field_h = (rect.height as i32 - monitor.px(6)).max(1);
                unsafe {
                    let _ = SendMessageW(
                        control,
                        CB_SETITEMHEIGHT,
                        Some(WPARAM(usize::MAX)),
                        Some(LPARAM(field_h as isize)),
                    );
                }
                rect.height += (monitor.px(180) as u32).min(monitor.work.height / 2);
            }
            place_window(control, rect);
        }
        font.apply(self.lbl_status);
        place_window(self.lbl_status, self.layout.status);
        if let Some(font) = new_font {
            self.ui_font = font;
        }
        self.monitor = monitor;
        crate::dialog_style::style_toolbar(
            self.hud_hwnd,
            crate::dialog_style::is_dark(self.config.appearance.theme_mode),
            &[ID_BTN_START_PAUSE],
            monitor.dpi,
        );
        unsafe {
            let _ = InvalidateRect(Some(self.hud_hwnd), None, true);
        }
    }

    fn reposition(&mut self, monitor: OverlayMonitor, refresh: bool) {
        let changed = refresh || monitor != self.monitor;
        if changed {
            self.layout = recording_layout(monitor);
        }
        let hud = monitor.position(self.region.inflate(BORDER_PAD), self.layout.size);
        place_window(self.hud_hwnd, hud);
        if changed {
            self.apply_layout(monitor);
            self.update_status_only();
        }
    }

    fn sync_controls_from_ui(&mut self) {
        unsafe {
            let fps_idx = SendMessageW(self.cb_fps, CB_GETCURSEL, None, None).0 as usize;
            if let Some(&(preset, _)) = FPS_PRESETS.get(fps_idx) {
                self.selected_fps = preset;
            }
            let delay_idx = SendMessageW(self.cb_delay, CB_GETCURSEL, None, None).0 as usize;
            if let Some(&(secs, _)) = DELAY_OPTIONS.get(delay_idx) {
                self.selected_delay_secs = secs;
            }
            let mode_idx = SendMessageW(self.cb_mode, CB_GETCURSEL, None, None).0;
            self.selected_mode = if mode_idx == 1 {
                RecordingMode::QuickDirectMp4
            } else {
                RecordingMode::Normal
            };
            self.sys_audio = SendMessageW(self.chk_sys, BM_GETCHECK, None, None).0 != 0;
            self.mic_audio = SendMessageW(self.chk_mic, BM_GETCHECK, None, None).0 != 0;
            self.input_hud = SendMessageW(self.chk_input, BM_GETCHECK, None, None).0 != 0;
            self.webcam_enabled = SendMessageW(self.chk_cam, BM_GETCHECK, None, None).0 != 0;
            self.live_annotate = SendMessageW(self.chk_annotate, BM_GETCHECK, None, None).0 != 0;
        }
    }

    fn set_prestart_controls_enabled(&self, enabled: bool) {
        unsafe {
            for h in [
                self.cb_fps,
                self.cb_delay,
                self.cb_mode,
                self.chk_sys,
                self.chk_mic,
                self.chk_input,
                self.chk_cam,
            ] {
                if !h.is_invalid() {
                    let _ = EnableWindow(h, enabled);
                }
            }
            if !self.btn_stop.is_invalid() {
                let _ = EnableWindow(self.btn_stop, !enabled);
            }
        }
    }

    fn begin_or_toggle_pause(&mut self) {
        match self.phase {
            RecPhase::Ready => {
                self.sync_controls_from_ui();
                if self.selected_delay_secs > 0 {
                    self.phase = RecPhase::Countdown;
                    self.countdown_until =
                        Some(Instant::now() + Duration::from_secs(self.selected_delay_secs as u64));
                    self.set_prestart_controls_enabled(false);
                    unsafe {
                        set_ctrl_text(self.btn_start_pause, "取消倒计时");
                    }
                    self.update_status_and_border();
                } else {
                    self.start_capture_worker();
                }
            }
            RecPhase::Countdown => {
                self.phase = RecPhase::Ready;
                self.countdown_until = None;
                self.set_prestart_controls_enabled(true);
                unsafe {
                    set_ctrl_text(self.btn_start_pause, "开始录制");
                }
                self.update_status_and_border();
            }
            RecPhase::Recording => {
                if let Some(ref w) = self.worker {
                    w.paused_flag.store(true, Ordering::Release);
                }
                self.phase = RecPhase::Paused;
                unsafe {
                    set_ctrl_text(self.btn_start_pause, "继续");
                }
                self.update_status_and_border();
            }
            RecPhase::Paused => {
                if let Some(ref w) = self.worker {
                    w.paused_flag.store(false, Ordering::Release);
                }
                self.phase = RecPhase::Recording;
                unsafe {
                    set_ctrl_text(self.btn_start_pause, "暂停");
                }
                self.update_status_and_border();
            }
        }
    }

    fn start_capture_worker(&mut self) {
        self.sync_controls_from_ui();
        let webcams = if self.webcam_enabled {
            enumerate_webcams()
                .into_iter()
                .take(1)
                .map(|dev| build_webcam_config_for_region(dev.device_id, self.region))
                .collect()
        } else {
            Vec::new()
        };

        let rec_cfg = RecordingSessionConfig {
            mode: self.selected_mode,
            region: self.region,
            fps: self.selected_fps,
            delay_secs: self.selected_delay_secs,
            audio: AudioMixConfig {
                record_system_audio: self.sys_audio,
                record_microphone: self.mic_audio,
                ..AudioMixConfig::default()
            },
            record_mouse_events: self.input_hud,
            record_key_events: self.input_hud,
            webcams,
            use_hardware_encoder: self.config.screenshot.recorder.hardware_accel_encode,
            quick_quality: RecordingQuality::Standard,
        };

        let quick_path = if self.selected_mode == RecordingMode::QuickDirectMp4 {
            self.quick_mp4_target.clone()
        } else {
            None
        };
        let quick_path_for_worker = quick_path.clone();
        let recovery_dir_for_worker = self.recovery_dir.clone();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let discard_flag = Arc::new(AtomicBool::new(false));
        let paused_flag = Arc::new(AtomicBool::new(false));
        let elapsed_ms = Arc::new(AtomicU64::new(0));
        let frame_count = Arc::new(AtomicU64::new(0));
        let pending_ink_ops: Arc<Mutex<Vec<InkOp>>> = Arc::new(Mutex::new(Vec::new()));
        let ink_ops_pending = Arc::new(AtomicBool::new(false));

        let stop_c = Arc::clone(&stop_flag);
        let discard_c = Arc::clone(&discard_flag);
        let paused_c = Arc::clone(&paused_flag);
        let elapsed_c = Arc::clone(&elapsed_ms);
        let frames_c = Arc::clone(&frame_count);
        let ink_ops_c = Arc::clone(&pending_ink_ops);
        let ink_pending_c = Arc::clone(&ink_ops_pending);

        let region = self.region;
        let fps_num = self.selected_fps.as_fps().max(1);
        let cap_mode = self.config.screenshot.capture_engine;
        let hdr = self.config.screenshot.hdr_filter;
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);

        let join = thread::Builder::new()
            .name("swiftpin-rec-capture".into())
            .spawn(move || -> Result<Option<RecordedClip>, String> {
                // RAII 1 ms Windows multimedia timer period (`timeBeginPeriod(1)` / `timeEndPeriod(1)`)
                // so 60 FPS capture pacing hits rock-solid 60 FPS instead of ~32 FPS!
                let _timer_guard = HighResTimerGuard::acquire(1);
                let high_res_waiter = HighResWaitableTimer::create();

                // Start `RecordingSession` strictly on the worker thread (keeps Media Foundation COM affine!)
                let started = if let Some(ref mp4) = quick_path_for_worker {
                    if let Some(p) = mp4.parent() {
                        let _ = std::fs::create_dir_all(p);
                    }
                    RecordingSession::start_quick_mp4(rec_cfg, mp4.clone())
                } else {
                    RecordingSession::start(rec_cfg, recovery_dir_for_worker)
                };
                let mut session = match started {
                    Ok(s) => {
                        let _ = ready_tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let msg = format!("{e}");
                        let _ = ready_tx.send(Err(msg.clone()));
                        return Err(msg);
                    }
                };

                let ink_canvas = Arc::new(Mutex::new(WorkerInkCanvas::new(
                    region.width,
                    region.height,
                )));
                let mut ink_callback_installed = false;

                let mut cap = CaptureSession::new(cap_mode, hdr);
                let period = Duration::from_nanos(1_000_000_000 / fps_num as u64);
                let mut next_deadline = Instant::now();
                let mut was_paused = false;

                while !stop_c.load(Ordering::Acquire) {
                    let want_pause = paused_c.load(Ordering::Acquire);
                    if want_pause && !was_paused {
                        session.pause();
                        was_paused = true;
                    } else if !want_pause && was_paused {
                        session.resume();
                        was_paused = false;
                        next_deadline = Instant::now();
                    }

                    if ink_pending_c.swap(false, Ordering::AcqRel) {
                        let ops: Vec<InkOp> = {
                            let mut q = ink_ops_c.lock();
                            std::mem::take(&mut *q)
                        };
                        let has_ink = {
                            let mut canvas = ink_canvas.lock();
                            for op in ops {
                                canvas.apply_op(op);
                            }
                            canvas.has_ink
                        };
                        if has_ink && !ink_callback_installed {
                            let canvas_ref = Arc::clone(&ink_canvas);
                            session.set_live_annotation_callback(Some(Box::new(
                                move |rgba: &mut [u8], w: u32, h: u32, _ts_ms: u64| {
                                    canvas_ref.lock().blend_onto_rgba(rgba, w, h);
                                },
                            )));
                            ink_callback_installed = true;
                        } else if !has_ink && ink_callback_installed {
                            session.set_live_annotation_callback(None);
                            ink_callback_installed = false;
                        }
                    }

                    if !want_pause {
                        let ts_ms = session.elapsed_ms();
                        if let Ok(frame) = cap.capture_region(region, true) {
                            let _ = session.push_video_frame(frame, ts_ms);
                            elapsed_c.store(session.elapsed_ms(), Ordering::Release);
                            frames_c.store(session.recorded_frame_count(), Ordering::Release);
                        }
                    }

                    next_deadline += period;
                    let now = Instant::now();
                    if next_deadline > now {
                        let sleep_dur = (next_deadline - now).min(Duration::from_millis(50));
                        let used_waitable = high_res_waiter
                            .as_ref()
                            .is_some_and(|t| t.sleep_duration(sleep_dur));
                        if !used_waitable {
                            thread::sleep(sleep_dur);
                        }
                    } else if now.saturating_duration_since(next_deadline) > period * 3 {
                        next_deadline = now;
                    }
                }

                cap.release_resources();
                let clip = session
                    .stop_to_playback()
                    .map_err(|e| format!("结束录屏失败: {e}"))?;
                if discard_c.load(Ordering::Acquire) {
                    let _ = clip.cleanup_spool();
                    Ok(None)
                } else {
                    Ok(Some(clip))
                }
            })
            .ok();

        let Some(join) = join else {
            self.phase = RecPhase::Ready;
            self.set_prestart_controls_enabled(true);
            return;
        };

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = join.join();
                self.phase = RecPhase::Ready;
                self.set_prestart_controls_enabled(true);
                unsafe {
                    set_ctrl_text(self.btn_start_pause, "开始录制");
                    set_ctrl_text(self.lbl_status, &format!("启动录屏失败：{e}"));
                }
                return;
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Release);
                let _ = join.join();
                self.phase = RecPhase::Ready;
                self.set_prestart_controls_enabled(true);
                unsafe {
                    set_ctrl_text(self.btn_start_pause, "开始录制");
                    set_ctrl_text(self.lbl_status, "启动录屏超时");
                }
                return;
            }
        }

        self.worker = Some(CaptureWorkerHandle {
            stop_flag,
            discard_flag,
            paused_flag,
            elapsed_ms,
            frame_count,
            pending_ink_ops,
            ink_ops_pending,
            join: Some(join),
            quick_mp4_path: quick_path,
            mode: self.selected_mode,
        });
        self.phase = RecPhase::Recording;
        self.set_prestart_controls_enabled(false);
        unsafe {
            set_ctrl_text(self.btn_start_pause, "暂停");
        }
        self.update_status_and_border();
    }

    fn stop_and_complete(&mut self) {
        if let Some(worker) = self.worker.take() {
            unsafe {
                set_ctrl_text(self.lbl_status, "正在封装录屏，请稍候...");
            }
            match worker.finish(false) {
                Ok((Some(clip), mode, quick_mp4_path)) => {
                    self.outcome = Some(RecordingHudOutcome::Completed {
                        clip,
                        mode,
                        quick_mp4_path,
                    });
                }
                Ok((None, _, _)) => {
                    self.outcome = Some(RecordingHudOutcome::Discarded);
                }
                Err(e) => {
                    self.outcome = Some(RecordingHudOutcome::Error(e));
                }
            }
        } else {
            self.outcome = Some(RecordingHudOutcome::Discarded);
        }
        self.finished = true;
    }

    fn discard_and_close(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.finish(true);
        }
        self.outcome = Some(RecordingHudOutcome::Discarded);
        self.finished = true;
    }

    fn enqueue_ink_op(&self, op: InkOp) {
        if let Some(ref w) = self.worker {
            w.pending_ink_ops.lock().push(op);
            w.ink_ops_pending.store(true, Ordering::Release);
        }
    }

    fn paint_incremental_ink(&mut self, p0: (i32, i32), p1: (i32, i32)) {
        self.enqueue_ink_op(InkOp::Segment {
            p0,
            p1,
            radius: LIVE_INK_RADIUS,
            color: LIVE_INK_COLOR,
        });
        self.ensure_border_dib();
        let b = self.region.inflate(BORDER_PAD);
        if let Some(ref mut dib) = self.border_dib {
            let w = dib.w;
            let h = dib.h;
            if let Some(dirty_rc) = paint_ink_segment_premul_bgra(
                dib.pixels_mut(),
                w,
                h,
                BORDER_PAD,
                p0,
                p1,
                LIVE_INK_RADIUS,
                LIVE_INK_COLOR,
            ) {
                unsafe {
                    present_cached_border_dib(self.border_hwnd, dib, b.x, b.y, Some(&dirty_rc));
                }
            }
        }
    }

    fn clear_ink(&mut self) {
        self.enqueue_ink_op(InkOp::Clear);
        self.last_rendered_border_key = None;
        self.repaint_border_dib(true);
    }

    fn ensure_border_dib(&mut self) -> bool {
        let b = self.region.inflate(BORDER_PAD);
        let w = b.width as i32;
        let h = b.height as i32;
        let needs_create = self
            .border_dib
            .as_ref()
            .is_none_or(|d| d.w != w || d.h != h);
        if needs_create {
            self.border_dib = unsafe { CachedRecBorderDib::create(w, h) };
            true
        } else {
            false
        }
    }

    fn update_status_only(&mut self) {
        let width = self.layout.status.width;
        let status = match self.phase {
            RecPhase::Ready => {
                let size = format!("{}×{}", self.region.width, self.region.height);
                self.ui_font.best_fit(
                    width,
                    [
                        format!("就绪  {size}  |  点击“开始录制”或拖动边框微调区域"),
                        format!("就绪  {size}  |  拖动边框微调区域"),
                        format!("就绪  {size}"),
                    ],
                )
            }
            RecPhase::Countdown => {
                let rem = self
                    .countdown_until
                    .map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32())
                    .unwrap_or(0.0);
                self.ui_font.best_fit(
                    width,
                    [
                        format!("倒计时 {rem:.1} 秒后开始录制（Esc 取消）..."),
                        format!("倒计时 {rem:.1} 秒 | Esc 取消"),
                        format!("倒计时 {rem:.1} 秒"),
                    ],
                )
            }
            RecPhase::Recording | RecPhase::Paused => {
                let (ms, frames) = self
                    .worker
                    .as_ref()
                    .map(|w| {
                        (
                            w.elapsed_ms.load(Ordering::Acquire),
                            w.frame_count.load(Ordering::Acquire),
                        )
                    })
                    .unwrap_or((0, 0));
                let elapsed = format_elapsed_ms(ms);
                if self.phase == RecPhase::Paused {
                    self.ui_font.best_fit(width, [
                        format!("❚❚ 已暂停  {elapsed}  |  {frames} 帧  |  点击“继续”恢复或“停止完成”"),
                        format!("已暂停  {elapsed}  |  {frames} 帧"),
                        format!("已暂停  {elapsed}"),
                    ])
                } else {
                    let ann_hint = if self.live_annotate {
                        " | 标注画笔开"
                    } else {
                        ""
                    };
                    let fps = self.selected_fps.as_fps();
                    self.ui_font.best_fit(
                        width,
                        [
                            format!("● 录制中  {elapsed}  |  {fps} FPS  |  {frames} 帧{ann_hint}"),
                            format!("录制中  {elapsed}  |  {fps} FPS{ann_hint}"),
                            format!("录制中  {elapsed}"),
                        ],
                    )
                }
            }
        };
        if status != self.last_status_text {
            self.last_status_text = status;
            unsafe {
                set_ctrl_text(self.lbl_status, &self.last_status_text);
            }
        }
    }

    fn repaint_border_dib(&mut self, clear_interior_ink: bool) {
        let live_annotate_active =
            self.live_annotate && matches!(self.phase, RecPhase::Recording | RecPhase::Paused);
        let key = (
            self.region.width,
            self.region.height,
            self.phase,
            live_annotate_active,
        );
        let created = self.ensure_border_dib();
        if !created && !clear_interior_ink && self.last_rendered_border_key == Some(key) {
            return;
        }
        let b = self.region.inflate(BORDER_PAD);
        if let Some(ref mut dib) = self.border_dib {
            let w = dib.w;
            let h = dib.h;
            let px = dib.pixels_mut();
            if created || clear_interior_ink {
                px.fill(0);
            }
            // Update interior hit-test alpha ONLY on untouched background pixels (alpha <= 1),
            // preserving any existing drawn live ink strokes!
            let bg_alpha = u8::from(live_annotate_active);
            for y in BORDER_PAD..(h - BORDER_PAD) {
                let row = (y as usize) * (w as usize) * 4;
                for x in BORDER_PAD..(w - BORDER_PAD) {
                    let i = row + (x as usize) * 4;
                    if px[i + 3] <= 1 {
                        px[i] = 0;
                        px[i + 1] = 0;
                        px[i + 2] = 0;
                        px[i + 3] = bg_alpha;
                    }
                }
            }
            // Paint crisp static high-contrast recording border (ZERO 120ms ants-timer rebuilds!)
            paint_static_border_ring(px, w, h, self.phase);
            unsafe {
                present_cached_border_dib(self.border_hwnd, dib, b.x, b.y, None);
            }
            self.last_rendered_border_key = Some(key);
        }
    }

    fn update_status_and_border(&mut self) {
        self.update_status_only();
        self.repaint_border_dib(false);
    }
}

/// Launch the real interactive Screen Recording Border + Chinese HUD Bar + Paced Capture Thread.
pub fn run_interactive_recording_hud(
    initial_region: PhysicalRect,
    initial_mode: RecordingMode,
    config: &AppConfig,
    recovery_dir: PathBuf,
    quick_mp4_target: Option<PathBuf>,
) -> RecordingHudOutcome {
    if initial_region.is_empty() || is_recording_hud_active() {
        return RecordingHudOutcome::Discarded;
    }
    if let Err(e) = ensure_rec_classes() {
        return RecordingHudOutcome::Error(e);
    }

    let monitor = OverlayMonitor::for_region(initial_region);
    let layout = recording_layout(monitor);
    let border_rect = initial_region.inflate(BORDER_PAD);
    let hud_rect = monitor.position(border_rect, layout.size);

    let mut state = HudState {
        region: initial_region,
        monitor,
        layout,
        ui_font: ToolbarFont::new(&config.appearance.theme_font, monitor),
        config: config.clone(),
        recovery_dir,
        quick_mp4_target,
        phase: RecPhase::Ready,
        start_requested: false,
        auto_hide: false,
        selected_fps: FpsPreset::Fps24,
        selected_delay_secs: 0,
        selected_mode: initial_mode,
        sys_audio: true,
        mic_audio: false,
        input_hud: true,
        webcam_enabled: false,
        live_annotate: false,
        countdown_until: None,
        worker: None,
        border_dib: None,
        last_rendered_border_key: None,
        last_status_text: String::new(),
        drawing_ink: false,
        last_ink_pt: None,
        dragging_border: false,
        drag_start_cursor: POINT::default(),
        drag_start_region: initial_region,
        border_hwnd: HWND::default(),
        hud_hwnd: HWND::default(),
        cb_fps: HWND::default(),
        cb_delay: HWND::default(),
        cb_mode: HWND::default(),
        chk_sys: HWND::default(),
        chk_mic: HWND::default(),
        chk_input: HWND::default(),
        chk_cam: HWND::default(),
        chk_annotate: HWND::default(),
        btn_clear_ink: HWND::default(),
        btn_start_pause: HWND::default(),
        btn_stop: HWND::default(),
        lbl_status: HWND::default(),
        finished: false,
        outcome: None,
    };

    let state_ptr = &mut state as *mut HudState as isize;
    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        return RecordingHudOutcome::Error("GetModuleHandleW failed".into());
    };

    let border_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("SwiftPinRecBorder"),
            w!("Pip 点影 录屏边框"),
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
        return RecordingHudOutcome::Error("创建录屏边框窗口失败".into());
    };

    let hud_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SwiftPinRecHud"),
            w!("点影录屏控制栏"),
            WS_POPUP | WS_BORDER,
            hud_rect.x,
            hud_rect.y,
            hud_rect.width as i32,
            hud_rect.height as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()
    };
    let Some(hud_hwnd) = hud_hwnd else {
        unsafe {
            let _ = DestroyWindow(border_hwnd);
        }
        return RecordingHudOutcome::Error("创建录屏控制栏窗口失败".into());
    };

    state.border_hwnd = border_hwnd;
    state.hud_hwnd = hud_hwnd;
    ACTIVE_REC_HUD_HWND.store(hud_hwnd.0 as isize, Ordering::Release);

    struct ActiveHudGuard;
    impl Drop for ActiveHudGuard {
        fn drop(&mut self) {
            ACTIVE_REC_HUD_HWND.store(0, Ordering::Release);
        }
    }
    let _active_guard = ActiveHudGuard;

    unsafe {
        let _ = SetWindowDisplayAffinity(border_hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = SetWindowDisplayAffinity(hud_hwnd, WDA_EXCLUDEFROMCAPTURE);

        SetWindowLongPtrW(border_hwnd, GWLP_USERDATA, state_ptr);
        SetWindowLongPtrW(hud_hwnd, GWLP_USERDATA, state_ptr);

        // Populate all native controls before sizing and styling them. Reflow
        // changes only their bounds and font, preserving selections and state.
        let child = |id: u16, class: PCWSTR, label: &str, style: WINDOW_STYLE| -> HWND {
            let wide = to_wide(label);
            CreateWindowExW(
                Default::default(),
                class,
                PCWSTR(wide.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                0,
                0,
                Some(hud_hwnd),
                Some(HMENU(id as usize as *mut _)),
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default()
        };
        let mk_combo = |id: u16, items: &[&str], sel: usize| -> HWND {
            let cb = child(
                id,
                w!("COMBOBOX"),
                "",
                WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            );
            for item in items {
                let w = to_wide(item);
                let _ = SendMessageW(cb, CB_ADDSTRING, None, Some(LPARAM(w.as_ptr() as isize)));
            }
            let _ = SendMessageW(cb, CB_SETCURSEL, Some(WPARAM(sel)), None);
            cb
        };
        let mk_chk = |id: u16, label: &str, checked: bool| -> HWND {
            let chk = child(
                id,
                w!("BUTTON"),
                label,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            );
            let _ = SendMessageW(chk, BM_SETCHECK, Some(WPARAM(usize::from(checked))), None);
            chk
        };
        let mk_btn = |id: u16, label: &str| {
            child(id, w!("BUTTON"), label, WINDOW_STYLE(BS_PUSHBUTTON as u32))
        };

        let fps_labels: Vec<&str> = FPS_PRESETS.iter().map(|(_, s)| *s).collect();
        let delay_labels: Vec<&str> = DELAY_OPTIONS.iter().map(|(_, s)| *s).collect();
        let mode_labels = ["普通可剪辑", "快速 MP4 直录"];
        state.cb_fps = mk_combo(ID_CB_FPS, &fps_labels, 2); // 24 FPS default
        state.cb_delay = mk_combo(ID_CB_DELAY, &delay_labels, 0);
        let init_mode_sel = usize::from(initial_mode == RecordingMode::QuickDirectMp4);
        state.cb_mode = mk_combo(ID_CB_MODE, &mode_labels, init_mode_sel);
        state.chk_sys = mk_chk(ID_CHK_SYS_AUDIO, "系统音", true);
        state.chk_mic = mk_chk(ID_CHK_MIC_AUDIO, "麦克风", false);
        state.chk_input = mk_chk(ID_CHK_INPUT_HUD, "键鼠动画", true);
        state.chk_cam = mk_chk(ID_CHK_WEBCAM, "摄像头画中画", false);
        state.chk_annotate = mk_chk(ID_CHK_ANNOTATE, "边录边标注", false);
        state.btn_start_pause = mk_btn(ID_BTN_START_PAUSE, "开始录制");
        state.btn_stop = mk_btn(ID_BTN_STOP, "停止完成");
        state.btn_clear_ink = mk_btn(ID_BTN_CLEAR_INK, "清除标注");
        let _ = mk_btn(ID_BTN_DISCARD, "放弃");
        state.lbl_status = child(0, w!("STATIC"), "就绪", WINDOW_STYLE(0));
        state.apply_layout(monitor);

        let _ = ShowWindow(border_hwnd, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(hud_hwnd, SW_SHOWNOACTIVATE);
    }

    state.set_prestart_controls_enabled(true);
    state.update_status_and_border();

    unsafe {
        let _ = SetTimer(Some(hud_hwnd), TIMER_HUD_TICK_ID, 120, None);
    }

    let mut msg = MSG::default();
    while !state.finished {
        // Ask before starting the worker and outside the window procedure.
        if std::mem::take(&mut state.start_requested) {
            state.auto_hide = match config.screenshot.recorder.toolbar_visibility {
                RecToolbarVisibility::AlwaysShow => false,
                RecToolbarVisibility::AlwaysHide => true,
                RecToolbarVisibility::AskWhenOverlapping => {
                    state.toolbar_rect().intersects(state.region)
                        && unsafe {
                            MessageBoxW(
                                Some(hud_hwnd),
                                w!("工具栏与录制区域重叠。录制时自动隐藏工具栏吗？\n将鼠标移回原位置即可显示。"),
                                w!("录屏工具栏"),
                                MB_YESNO | MB_ICONQUESTION,
                            ) == IDYES
                        }
                }
            };
            if state.finished {
                break;
            }
            state.begin_or_toggle_pause();
            state.update_toolbar_visibility();
        }
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        if ret < 0 {
            break;
        }
        if ret == 0 {
            state.stop_and_complete();
            unsafe {
                PostQuitMessage(msg.wParam.0 as i32);
            }
            break;
        }
        // Only the HUD and its child controls own this local shortcut. Global
        // pause/stop gestures are dispatched separately by the shell.
        if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
            && (msg.hwnd == hud_hwnd || unsafe { IsChild(hud_hwnd, msg.hwnd).as_bool() })
        {
            let vk = msg.wParam.0 as u16;
            let down = |key| unsafe { GetKeyState(key) < 0 };
            let shortcuts = &state.config.builtin_shortcuts;
            if shortcuts.matches_in(
                &shortcuts.screenshot, "pause_record", vk, down(0x11), down(0x10),
                down(0x12), down(0x5B) || down(0x5C),
                matches!(vk, 0x60..=0x6F) || (vk == 0x0D && msg.lParam.0 & (1 << 24) != 0),
            ) {
                if msg.lParam.0 & (1 << 30) == 0 {
                    if state.phase == RecPhase::Ready {
                        state.start_requested = true;
                    } else {
                        state.begin_or_toggle_pause();
                    }
                }
                continue;
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if msg.hwnd == hud_hwnd && msg.message == WM_TIMER {
            state.update_toolbar_visibility();
        }
    }

    // Guarantee worker stopped & cached DIB freed even on unexpected loop exit
    if state.worker.is_some() {
        state.discard_and_close();
    }
    state.border_dib = None;

    unsafe {
        let _ = KillTimer(Some(hud_hwnd), TIMER_HUD_TICK_ID);
        SetWindowLongPtrW(border_hwnd, GWLP_USERDATA, 0);
        SetWindowLongPtrW(hud_hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hud_hwnd);
        let _ = DestroyWindow(border_hwnd);
    }

    state.outcome.unwrap_or(RecordingHudOutcome::Discarded)
}

fn ensure_rec_classes() -> Result<(), String> {
    REC_CLASSES_INIT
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
                    return Err("RegisterClassExW failed for recording HUD".into());
                }
                Ok(())
            };
            register(w!("SwiftPinRecBorder"), rec_border_wnd_proc)?;
            register(w!("SwiftPinRecHud"), rec_hud_wnd_proc)?;
            Ok(())
        })
        .clone()
}

unsafe extern "system" fn rec_border_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HudState };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let inside = st.region.contains(PhysicalPoint::new(sx, sy));
            if inside {
                if st.live_annotate && matches!(st.phase, RecPhase::Recording | RecPhase::Paused) {
                    LRESULT(HTCLIENT as isize)
                } else {
                    LRESULT(HTTRANSPARENT as isize)
                }
            } else if st.phase == RecPhase::Ready {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_LBUTTONDOWN => {
            let mut cur = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
                SetCapture(hwnd);
            }
            if st.live_annotate && matches!(st.phase, RecPhase::Recording | RecPhase::Paused) {
                let lx = (cur.x - st.region.x).clamp(0, st.region.width as i32 - 1);
                let ly = (cur.y - st.region.y).clamp(0, st.region.height as i32 - 1);
                st.drawing_ink = true;
                st.last_ink_pt = Some((lx, ly));
                st.paint_incremental_ink((lx, ly), (lx, ly));
            } else if st.phase == RecPhase::Ready {
                st.dragging_border = true;
                st.drag_start_cursor = cur;
                st.drag_start_region = st.region;
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut cur = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
            }
            if st.drawing_ink {
                let lx = (cur.x - st.region.x).clamp(0, st.region.width as i32 - 1);
                let ly = (cur.y - st.region.y).clamp(0, st.region.height as i32 - 1);
                let prev = st.last_ink_pt.unwrap_or((lx, ly));
                st.last_ink_pt = Some((lx, ly));
                // Zero-clone incremental DIB paint + dirty-rect UpdateLayeredWindowIndirect!
                st.paint_incremental_ink(prev, (lx, ly));
            } else if st.dragging_border && st.phase == RecPhase::Ready {
                let dx = cur.x - st.drag_start_cursor.x;
                let dy = cur.y - st.drag_start_cursor.y;
                st.region = PhysicalRect::new(
                    st.drag_start_region.x + dx,
                    st.drag_start_region.y + dy,
                    st.drag_start_region.width,
                    st.drag_start_region.height,
                );
                let b = st.region.inflate(BORDER_PAD);
                unsafe {
                    // Pure SetWindowPos move with SWP_NOZORDER — ZERO 33 MiB DIB rebuilds!
                    let _ = SetWindowPos(
                        st.border_hwnd,
                        None,
                        b.x,
                        b.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                st.reposition(OverlayMonitor::for_region(st.region), false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if st.drawing_ink || st.dragging_border {
                st.drawing_ink = false;
                st.last_ink_pt = None;
                st.dragging_border = false;
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn rec_hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HudState };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_TIMER if wparam.0 == TIMER_HUD_TICK_ID => {
            if st.phase == RecPhase::Countdown {
                if let Some(deadline) = st.countdown_until {
                    if Instant::now() >= deadline {
                        st.countdown_until = None;
                        st.start_capture_worker();
                        return LRESULT(0);
                    }
                }
            }
            // Status label update ONLY — 0 DIB rebuilds, 0 UpdateLayeredWindow calls!
            st.update_status_only();
            LRESULT(0)
        }
        WM_REC_EXTERNAL_STOP => {
            if matches!(st.phase, RecPhase::Recording | RecPhase::Paused) {
                st.stop_and_complete();
            } else {
                st.discard_and_close();
            }
            LRESULT(0)
        }
        WM_REC_EXTERNAL_PAUSE => {
            if matches!(st.phase, RecPhase::Recording | RecPhase::Paused) {
                st.begin_or_toggle_pause();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            match id {
                ID_BTN_START_PAUSE if st.phase == RecPhase::Ready => st.start_requested = true,
                ID_BTN_START_PAUSE => st.begin_or_toggle_pause(),
                ID_BTN_STOP => st.stop_and_complete(),
                ID_BTN_CLEAR_INK => st.clear_ink(),
                ID_BTN_DISCARD => st.discard_and_close(),
                ID_CHK_ANNOTATE => {
                    st.sync_controls_from_ui();
                    st.update_status_and_border();
                }
                ID_CB_FPS | ID_CB_DELAY | ID_CB_MODE | ID_CHK_SYS_AUDIO | ID_CHK_MIC_AUDIO
                | ID_CHK_INPUT_HUD | ID_CHK_WEBCAM => {
                    st.sync_controls_from_ui();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u32 == 0x1B {
                if st.phase == RecPhase::Countdown {
                    st.begin_or_toggle_pause();
                } else {
                    st.discard_and_close();
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_THEMECHANGED => {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_REFLOW_TOOLBAR, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_REFLOW_TOOLBAR => {
            st.reposition(OverlayMonitor::for_region(st.region), true);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Paint ONLY the thin `BORDER_PAD` perimeter ring in `O(W + H)` with a crisp static high-contrast
/// border (1px bright white outer hairline + 4px vivid phase accent).
fn paint_static_border_ring(px: &mut [u8], w: i32, h: i32, phase: RecPhase) {
    let (cb, cg, cr) = match phase {
        RecPhase::Recording => (68u8, 68u8, 239u8), // crisp recording red #EF4444
        RecPhase::Paused | RecPhase::Countdown => (11u8, 158u8, 245u8), // amber #F59E0B
        RecPhase::Ready => (247u8, 133u8, 4u8),     // brand blue #0485F7
    };
    let stride = (w as usize) * 4;
    let put_px = |px: &mut [u8], x: i32, y: i32| {
        let i = (y as usize) * stride + (x as usize) * 4;
        if i + 4 > px.len() {
            return;
        }
        let is_outer_edge = x == 0 || y == 0 || x == w - 1 || y == h - 1;
        if is_outer_edge {
            px[i] = 235;
            px[i + 1] = 235;
            px[i + 2] = 235;
            px[i + 3] = 235;
        } else {
            px[i] = cb;
            px[i + 1] = cg;
            px[i + 2] = cr;
            px[i + 3] = 255;
        }
    };

    // Top & bottom strips
    for y in 0..BORDER_PAD.min(h) {
        for x in 0..w {
            put_px(px, x, y);
        }
    }
    for y in (h - BORDER_PAD).max(0)..h {
        for x in 0..w {
            put_px(px, x, y);
        }
    }
    // Left & right middle strips
    for y in BORDER_PAD..(h - BORDER_PAD).max(BORDER_PAD) {
        for x in 0..BORDER_PAD.min(w) {
            put_px(px, x, y);
        }
        for x in (w - BORDER_PAD).max(0)..w {
            put_px(px, x, y);
        }
    }
}

unsafe fn present_cached_border_dib(
    hwnd: HWND,
    dib: &CachedRecBorderDib,
    dst_x: i32,
    dst_y: i32,
    dirty_rc: Option<&RECT>,
) {
    let pt_dst = POINT { x: dst_x, y: dst_y };
    let pt_src = POINT { x: 0, y: 0 };
    let sz = SIZE {
        cx: dib.w,
        cy: dib.h,
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    if let Some(rc) = dirty_rc {
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &pt_dst,
            psize: &sz,
            hdcSrc: dib.hdc,
            pptSrc: &pt_src,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: rc,
        };
        if unsafe { UpdateLayeredWindowIndirect(hwnd, &info) }.as_bool() {
            return;
        }
    }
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

    #[test]
    fn recording_hud_reflows_all_controls_and_status_at_monitor_dpi() {
        for (width, height, dpi) in [
            (300, 520, 96),
            (640, 480, 192),
            (800, 600, 144),
            (800, 600, 288),
            (1024, 720, 240),
            (1280, 680, 120),
            (3840, 2080, 192),
        ] {
            let work = PhysicalRect::new(-4100, -1200, width, height);
            let monitor = OverlayMonitor { work, dpi };
            let layout = recording_layout(monitor);
            let region = PhysicalRect::new(work.right() - 101, work.bottom() - 80, 100, 80);
            let border = region.inflate(BORDER_PAD);
            let hud = monitor.position(border, layout.size);
            assert_eq!(hud.intersection(work), Some(hud));
            assert_eq!(hud.size(), layout.size);
            if border.top() - work.top() >= hud.height as i32 + monitor.px(8) {
                assert!(hud.bottom() <= border.top());
            }
            let client = PhysicalRect::new(0, 0, hud.width, hud.height);
            assert_eq!(layout.status.intersection(client), Some(layout.status));
            assert!(layout.status.width >= monitor.px(200) as u32);
            assert!(layout.status.height >= monitor.px(28) as u32);
            for (i, (_, rect)) in layout.controls.iter().enumerate() {
                assert_eq!(rect.intersection(client), Some(*rect));
                assert!(rect.height >= monitor.px(28) as u32);
                assert!(!rect.intersects(layout.status));
                assert!(
                    layout.controls[..i]
                        .iter()
                        .all(|(_, other)| !rect.intersects(*other))
                );
            }
        }
    }

    #[test]
    fn recording_dpi_scales_controls_but_preserves_physical_border() {
        let region = PhysicalRect::new(-1000, -500, 720, 360);
        let work = PhysicalRect::new(-3840, -1080, 3840, 2160);
        let (border, normal) = compute_recording_hud_rects(region, work);
        let monitor = OverlayMonitor { work, dpi: 192 };
        let large = monitor.position(border, recording_layout(monitor).size);
        assert_eq!(border, region.inflate(BORDER_PAD));
        assert_eq!(large.width, 2 * normal.width);
        assert_eq!(large.height, 2 * normal.height);
        assert_eq!(large.top(), border.bottom() + monitor.px(8));
    }

    #[test]
    fn recording_hud_layout_timer_webcam_and_ink() {
        let work = PhysicalRect::new(0, 0, 1920, 1040);
        let reg = PhysicalRect::new(100, 100, 800, 500);
        let (b, h) = compute_recording_hud_rects(reg, work);
        assert_eq!(b, reg.inflate(BORDER_PAD));
        assert!(h.top() >= b.bottom());
        assert!(h.bottom() <= work.bottom());

        assert_eq!(format_elapsed_ms(0), "00:00.0");
        assert_eq!(format_elapsed_ms(65_430), "01:05.4");

        let cam = build_webcam_config_for_region("cam0".into(), reg);
        assert!(cam.enabled);
        assert!(cam.bounds.right() <= reg.width as i32);
        assert!(cam.bounds.bottom() <= reg.height as i32);

        let mut ink = RgbaFrame::new_solid(40, 40, RgbaColor::TRANSPARENT);
        draw_ink_segment(&mut ink, (4, 4), (20, 20), 2, RgbaColor::rgba(255, 0, 0, 255));
        assert_eq!(ink.pixel_at(12, 12), Some(RgbaColor::rgba(255, 0, 0, 255)));
        assert_eq!(ink.pixel_at(38, 2), Some(RgbaColor::TRANSPARENT));
    }

    #[test]
    fn incremental_ink_dib_and_worker_canvas_zero_clone_and_tight_dirty_rect() {
        let dib_w = 100 + BORDER_PAD * 2;
        let dib_h = 80 + BORDER_PAD * 2;
        let mut dib = vec![0u8; (dib_w as usize) * (dib_h as usize) * 4];
        let dirty = paint_ink_segment_premul_bgra(
            &mut dib,
            dib_w,
            dib_h,
            BORDER_PAD,
            (10, 10),
            (30, 20),
            3,
            RgbaColor::rgba(239, 68, 68, 255),
        )
        .expect("dirty rect returned");
        assert_eq!(dirty.left, BORDER_PAD + 7);
        assert_eq!(dirty.top, BORDER_PAD + 7);
        assert_eq!(dirty.right, BORDER_PAD + 34);
        assert_eq!(dirty.bottom, BORDER_PAD + 24);

        // Pixel on stroke is painted (BGRA premul), pixel outside dirty rect untouched
        let mid_idx = (((BORDER_PAD + 15) * dib_w + (BORDER_PAD + 20)) * 4) as usize;
        assert_eq!(dib[mid_idx + 2], 239);
        assert_eq!(dib[mid_idx + 3], 255);
        let far_idx = (((BORDER_PAD + 70) * dib_w + (BORDER_PAD + 85)) * 4) as usize;
        assert_eq!(dib[far_idx + 3], 0);

        // Worker in-place canvas tracks dirty bbox & blends accurately
        let mut canvas = WorkerInkCanvas::new(100, 80);
        assert!(!canvas.has_ink);
        canvas.apply_op(InkOp::Segment {
            p0: (10, 10),
            p1: (30, 20),
            radius: 2,
            color: RgbaColor::rgba(255, 0, 0, 255),
        });
        assert!(canvas.has_ink);
        assert!(canvas.dirty_bbox.is_some());

        let mut frame = vec![20u8; 100 * 80 * 4];
        canvas.blend_onto_rgba(&mut frame, 100, 80);
        let f_mid = (15 * 100 + 20) * 4;
        assert_eq!(&frame[f_mid..f_mid + 4], &[255, 0, 0, 255]);
        assert_eq!(&frame[0..4], &[20, 20, 20, 20]);

        canvas.apply_op(InkOp::Clear);
        assert!(!canvas.has_ink);
        assert!(canvas.dirty_bbox.is_none());
    }

    #[test]
    fn high_res_timer_guard_acquires_and_releases_cleanly() {
        let guard = HighResTimerGuard::acquire(1);
        assert!(guard.is_active());
        drop(guard);
    }
}
