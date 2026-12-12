//! SwiftPin (`瞬贴`) — Ultra-Low-Memory Windows Native Shell (`swiftpin.exe`).
//!
//! Architecture:
//! - `#![windows_subsystem = "windows"]` with selective `AttachConsole(ATTACH_PARENT_PROCESS)` for CLI calls
//! - Single-instance mutex (`Local\SwiftPin_SingleInstance_v1`) + Named Pipe IPC (`\\.\pipe\SwiftPin_IPC_v1`)
//! - Delay-loaded heavy DLLs (`d3d11`, `dxgi`, `d2d1`, `dwrite`, `dcomp`, `mfplat`, `UIAutomationCore`, `winhttp`)
//! - Zero-timer State-0 Dormant Tray loop (`< 5 MB` Working Set, `< 20 ms` cold start)
//! - Strictly non-reentrant `ShellWindowBridge` queue: `shell_wnd_proc` NEVER holds `&mut AppController`
//!   across modal loops (`CaptureOverlay`, `Settings`, `TrackPopupMenuEx`, `FeatureWindows`, `LongShot`, `RecordingHUD`)
//! - Full live integration of `OverlayHost`, `LongShot` HUD, `Recording` HUD, `PinManager`, `GlobalMouse`,
//!   `FloatingBall`, `PrtSc` + `WH_KEYBOARD_LL` fallback, `Explorer` file pinning, and `auto_sync`.

#![windows_subsystem = "windows"]

use app_shell::clipboard::{
    read_clipboard_files, read_clipboard_pin_payload, read_clipboard_text, send_ctrl_c_copy,
    send_ctrl_v_paste, write_files_to_clipboard, write_image_to_clipboard,
    write_text_to_clipboard, ClipboardPinPayload, ClipboardSnapshot,
};
use app_shell::floating_ball::{
    should_auto_hide_floating_bar, FloatingBallEvent, FloatingBallWindow, WM_FLOATING_BALL_ACTION,
};
use app_shell::global_mouse::{GlobalMouseHook, WM_GLOBAL_MOUSE_GESTURE};
use app_shell::history::{
    apply_auto_start, apply_explorer_context_menu, format_from_path, maybe_auto_save,
    register_url_scheme, resolve_save_path, AppPaths, RegionHistory, ScreenshotHistory,
};
use app_shell::hotkeys::{
    describe_prtsc_status, format_hotkey_conflicts, is_fullscreen_game_active,
    query_window_process, set_win11_prtsc_snipping_enabled, toggle_window_topmost_under_mouse,
    CopyMacroGuard, HotkeyManager, WM_APP_LL_HOTKEY,
};
use app_shell::longshot_ui::{is_long_shot_active, run_interactive_long_screenshot};
use app_shell::memory_reaper::{
    list_loaded_heavy_dlls, query_process_memory_kb, trim_working_set, MemoryReaper, ReaperAction,
    ResidencyState,
};
use app_shell::recording_ui::{
    is_recording_hud_active, request_stop_active_recording, request_toggle_pause_active_recording,
    run_interactive_recording_hud, RecordingHudOutcome,
};
use app_shell::tray::{
    enable_win11_dark_menus, tray_click_to_command, TrayIcon, TrayMenuAction, TrayMenuState,
    DEFAULT_TRAY_TOOLTIP, NIN_BALLOONUSERCLICK, TOAST_TITLE_DEFAULT, WM_TRAY_CALLBACK,
};
use app_shell::ui_contract::{
    PortableExportReport, PortableImportReport, ScriptHost, SettingsHost, SettingsTabId,
    SyncError, SyncReport,
};
use capture_engine::{enumerate_virtual_desktop, CaptureSession, UiElementDetector};
use core_types::annotation::PrivacyDetection;
use core_types::command::CaptureFrameEffect;
use core_types::config::{
    DialogStyle, FloatingBarMode, SaveNotifyClickAction, ThemeMode, TranslationSystemSettings,
    TrayClickAction, UiDetectionMode,
};
use core_types::{
    AnnotationScene, AppCommand, AppConfig, BarcodeResult, BgraFrame, CaptureRegion,
    CaptureShapeMode, ExportFormat, ExportOptions, FormulaItem, MonitorInfo, OcrBackend,
    PhysicalPoint, PhysicalRect, RecordingFormat, RecordingMode, RectF, RgbaFrame, ShotAction,
    SpecialRect, TemplateContext, TranslateBackend, TranslationRequest,
};
use crossbeam_channel::{unbounded, Receiver, Sender};
use ocr_barcode::{
    detect_formulas_from_ocr, detect_privacy_regions, export_formula_docx_bytes,
    extract_document_from_ocr, extract_table_from_ocr, scan_barcodes, ConfigurableTranslateBackend,
    WinRtOcrEngine,
};
use parking_lot::Mutex;
use pin_manager::{PinContextAction, PinEvent, PinManager, PinRuntimeMode};
use render_canvas::{
    composite_annotations, export_image_to_file, CaptureOverlay, GpuContext, OverlayHost,
};
use screen_recorder::{probe_hardware_h264_encoders, RecordedClip, RecordingSession};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_EXPLORER, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetDoubleClickTime, SetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextW, KillTimer, MessageBoxW, PeekMessageW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetCursorPos, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, WindowFromPoint, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW,
    CS_VREDRAW, ES_AUTOHSCROLL, GA_ROOT, GWLP_USERDATA, HMENU, IDYES, MB_ICONQUESTION, MB_YESNO,
    MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_DISPLAYCHANGE, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_MBUTTONUP, WM_QUIT, WM_RBUTTONUP, WM_SETFONT, WM_TIMER, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const SINGLE_INSTANCE_MUTEX: PCWSTR = w!("Local\\SwiftPin_SingleInstance_v1");
const IPC_PIPE_NAME: &str = r"\\.\pipe\SwiftPin_IPC_v1";

const WM_IPC_COMMAND: u32 = WM_APP + 20;
const WM_DRAIN_SHELL_QUEUE: u32 = WM_APP + 26;

const TIMER_REAPER_ID: usize = 901;
const TIMER_PIN_TICK_ID: usize = 902;
const TIMER_HOUSEKEEPING_ID: usize = 904;
const TIMER_TRAY_CLICK_ID: usize = 905;

// ============================================================================
// Non-Reentrant Shell Event Bridge (Zero `&mut AppController` Aliasing UB!)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellEvent {
    Tray(u32),
    Hotkey(i32),
    IpcReady,
    GlobalMouseReady,
    FloatingBallReady,
    DisplayChange,
    Timer(usize),
}

struct ShellWindowBridge {
    queue: Mutex<VecDeque<ShellEvent>>,
    in_modal: AtomicBool,
    stop_record_hotkey_id: AtomicI32,
    pause_record_hotkey_id: AtomicI32,
}

impl ShellWindowBridge {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::with_capacity(32)),
            in_modal: AtomicBool::new(false),
            stop_record_hotkey_id: AtomicI32::new(-1),
            pause_record_hotkey_id: AtomicI32::new(-1),
        }
    }

    fn push(&self, hwnd: HWND, ev: ShellEvent) {
        let mut q = self.queue.lock();
        // Coalesce repeated timer ticks / ready notifications so modal periods never pile up.
        if matches!(
            ev,
            ShellEvent::Timer(_)
                | ShellEvent::IpcReady
                | ShellEvent::GlobalMouseReady
                | ShellEvent::FloatingBallReady
                | ShellEvent::DisplayChange
        ) && q.back() == Some(&ev)
        {
            return;
        }
        q.push_back(ev);
        drop(q);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_DRAIN_SHELL_QUEUE, WPARAM(0), LPARAM(0));
        }
    }

    fn pop_next(&self) -> Option<ShellEvent> {
        self.queue.lock().pop_front()
    }
}

struct ModalGuard {
    flag: Arc<ShellWindowBridge>,
    was_modal: bool,
}

impl ModalGuard {
    fn enter(bridge: &Arc<ShellWindowBridge>) -> Self {
        let was_modal = bridge.in_modal.swap(true, Ordering::AcqRel);
        Self {
            flag: Arc::clone(bridge),
            was_modal,
        }
    }
}

impl Drop for ModalGuard {
    fn drop(&mut self) {
        if !self.was_modal {
            self.flag.in_modal.store(false, Ordering::Release);
        }
    }
}

// ============================================================================
// CLI & `swiftpin://` URL Parsing
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum CliAction {
    RunNormal,
    PrintHelp,
    PrintVersion,
    BenchIdle,
    PreviewSettings {
        out_path: PathBuf,
        dark_override: Option<bool>,
        tab_index: usize,
    },
    ForwardCommand(AppCommand),
}

fn parse_cli_args(args: &[String]) -> CliAction {
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => return CliAction::PrintHelp,
            "--version" | "-v" => return CliAction::PrintVersion,
            "--bench-idle" => return CliAction::BenchIdle,
            "--preview-settings" => {
                if let Some(out) = args.get(i + 1) {
                    let mut dark_override: Option<bool> = None;
                    let mut tab_index: usize = 0;
                    if let Some(arg2) = args.get(i + 2) {
                        match arg2.to_ascii_lowercase().as_str() {
                            "dark" => {
                                dark_override = Some(true);
                                if let Some(arg3) = args.get(i + 3) {
                                    tab_index = arg3.parse::<usize>().unwrap_or(0);
                                }
                            }
                            "light" => {
                                dark_override = Some(false);
                                if let Some(arg3) = args.get(i + 3) {
                                    tab_index = arg3.parse::<usize>().unwrap_or(0);
                                }
                            }
                            "auto" | "system" => {
                                dark_override = None;
                                if let Some(arg3) = args.get(i + 3) {
                                    tab_index = arg3.parse::<usize>().unwrap_or(0);
                                }
                            }
                            other => {
                                tab_index = other.parse::<usize>().unwrap_or(0);
                            }
                        }
                    }
                    return CliAction::PreviewSettings {
                        out_path: PathBuf::from(out),
                        dark_override,
                        tab_index,
                    };
                }
            }
            "-r" => {
                if let Some(code) = args.get(i + 1) {
                    return CliAction::ForwardCommand(AppCommand::RunInlineScript(code.clone()));
                }
            }
            "-f" => {
                if let Some(path) = args.get(i + 1) {
                    return CliAction::ForwardCommand(AppCommand::RunScriptFile(PathBuf::from(
                        path,
                    )));
                }
            }
            "--pin-file" => {
                if let Some(path) = args.get(i + 1) {
                    return CliAction::ForwardCommand(AppCommand::PinFromFiles(vec![
                        PathBuf::from(path),
                    ]));
                }
            }
            "--record-mp4" => {
                return CliAction::ForwardCommand(AppCommand::StartRecording {
                    rect: None,
                    mode: RecordingMode::QuickDirectMp4,
                    preferred_format: Some(RecordingFormat::Mp4),
                });
            }
            "--url" => {
                if let Some(url) = args.get(i + 1) {
                    if let Some(cmd) = parse_url_scheme(url) {
                        return CliAction::ForwardCommand(cmd);
                    }
                }
            }
            other if other.starts_with("swiftpin://") => {
                if let Some(cmd) = parse_url_scheme(other) {
                    return CliAction::ForwardCommand(cmd);
                }
            }
            _ => {}
        }
        i += 1;
    }
    CliAction::RunNormal
}

fn parse_url_scheme(url: &str) -> Option<AppCommand> {
    let rest = url
        .trim()
        .strip_prefix("swiftpin://")
        .or_else(|| url.trim().strip_prefix("SWIFTPIN://"))?;
    let (route, query) = match rest.split_once('?') {
        Some((r, q)) => (r.trim_matches('/'), Some(q)),
        None => (rest.trim_matches('/'), None),
    };
    match route.to_ascii_lowercase().as_str() {
        "capture" | "screenshot" => Some(AppCommand::StartScreenshot {
            post_action: ShotAction::Edit,
        }),
        "copy" => Some(AppCommand::StartScreenshot {
            post_action: ShotAction::Copy,
        }),
        "pin" => Some(AppCommand::PinFromClipboard),
        "ocr" => Some(AppCommand::StartScreenshot {
            post_action: ShotAction::CopyOcrText,
        }),
        "translate" => Some(AppCommand::StartScreenshot {
            post_action: ShotAction::Translate,
        }),
        "longshot" => Some(AppCommand::StartLongScreenshot { rect: None }),
        "record" => Some(AppCommand::StartRecording {
            rect: None,
            mode: RecordingMode::Normal,
            preferred_format: None,
        }),
        "custom" => Some(AppCommand::OpenCustomScreenshotDialog),
        "stitch" => Some(AppCommand::OpenStitchWindow),
        "settings" => Some(AppCommand::OpenSettingsWindow {
            initial_tab: query.map(str::to_string),
        }),
        "script" => {
            let code = query?.strip_prefix("code=").unwrap_or(query?);
            Some(AppCommand::RunInlineScript(percent_decode(code)))
        }
        "quit" => Some(AppCommand::Quit),
        _ => None,
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ============================================================================
// Single-Instance Mutex & Named Pipe IPC
// ============================================================================

struct SingleInstanceGuard(HANDLE);

impl SingleInstanceGuard {
    fn acquire() -> Result<Option<Self>, String> {
        unsafe {
            let handle = CreateMutexW(None, false, SINGLE_INSTANCE_MUTEX)
                .map_err(|e| format!("创建单实例互斥锁失败: {e}"))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return Ok(None);
            }
            Ok(Some(Self(handle)))
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn send_ipc_command(cmd: &AppCommand) -> Result<(), String> {
    let payload = serde_json::to_vec(cmd).map_err(|e| e.to_string())?;
    let wide: Vec<u16> = IPC_PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
    for _ in 0..5 {
        let handle_res = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        };
        if let Ok(h) = handle_res {
            let mut written = 0u32;
            let res = unsafe { WriteFile(h, Some(&payload), Some(&mut written), None) };
            unsafe {
                let _ = CloseHandle(h);
            }
            return res.map_err(|e| format!("写入瞬贴 IPC 管道失败: {e}"));
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("无法连接到运行中的瞬贴 IPC 管道".into())
}

struct IpcPipeServer {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    rx: Receiver<AppCommand>,
}

impl IpcPipeServer {
    fn start(shell_hwnd: HWND) -> Self {
        let (tx, rx): (Sender<AppCommand>, Receiver<AppCommand>) = unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let hwnd_raw = shell_hwnd.0 as isize;

        let join = thread::Builder::new()
            .name("swiftpin-ipc-pipe".into())
            .spawn(move || {
                let wide: Vec<u16> =
                    IPC_PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
                while !stop_c.load(Ordering::Acquire) {
                    let pipe = unsafe {
                        CreateNamedPipeW(
                            PCWSTR(wide.as_ptr()),
                            PIPE_ACCESS_INBOUND,
                            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                            4,
                            0,
                            16 * 1024,
                            0,
                            None,
                        )
                    };
                    if pipe.is_invalid() {
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    let _ = unsafe { ConnectNamedPipe(pipe, None) };
                    if !stop_c.load(Ordering::Acquire) {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            let mut read = 0u32;
                            let ok = unsafe {
                                ReadFile(pipe, Some(&mut chunk), Some(&mut read), None).is_ok()
                            };
                            if !ok || read == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..read as usize]);
                            if buf.len() > 256 * 1024 {
                                break;
                            }
                        }
                        if let Ok(cmd) = serde_json::from_slice::<AppCommand>(&buf) {
                            let _ = tx.send(cmd);
                            if hwnd_raw != 0 {
                                unsafe {
                                    let _ = PostMessageW(
                                        Some(HWND(hwnd_raw as *mut _)),
                                        WM_IPC_COMMAND,
                                        WPARAM(0),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                    }
                    unsafe {
                        let _ = DisconnectNamedPipe(pipe);
                        let _ = CloseHandle(pipe);
                    }
                }
            })
            .ok();

        Self { stop, join, rx }
    }

    fn drain(&self) -> Vec<AppCommand> {
        let mut cmds = Vec::new();
        while let Ok(c) = self.rx.try_recv() {
            cmds.push(c);
        }
        cmds
    }
}

impl Drop for IpcPipeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let wide: Vec<u16> = IPC_PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        if let Ok(h) = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_WRITE.0 | FILE_GENERIC_READ.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        } {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

// ============================================================================
// Hidden Top-Level Shell Message Window
// ============================================================================

static SHELL_CLASS: OnceLock<Result<(), String>> = OnceLock::new();

fn create_shell_window() -> Result<HWND, String> {
    SHELL_CLASS
        .get_or_init(|| unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(shell_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("SwiftPinShellHost"),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("注册托盘宿主窗口类失败（RegisterClassExW）".into());
            }
            Ok(())
        })
        .clone()?;

    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("SwiftPinShellHost"),
            w!("SwiftPin 瞬贴"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建托盘宿主窗口失败（CreateWindowExW）: {e}"))
    }
}

// ============================================================================
// Live `OverlayHost` Implementation (`P0-01`–`P0-05`, `P1-05`)
// ============================================================================

struct ShellOverlayHost<'a> {
    capture_session: &'a mut CaptureSession,
    ui_detector: &'a mut Option<UiElementDetector>,
    shot_history: &'a ScreenshotHistory,
    region_history: &'a RegionHistory,
    element_padding: i16,
}

impl<'a> OverlayHost for ShellOverlayHost<'a> {
    fn detect_ui_element(
        &mut self,
        pt: PhysicalPoint,
        mode: UiDetectionMode,
    ) -> Option<Vec<PhysicalRect>> {
        if mode == UiDetectionMode::Disabled {
            return None;
        }
        let det = self.ui_detector.get_or_insert_with(|| {
            let mut d = UiElementDetector::new(mode, self.element_padding);
            d.refresh_window_cache();
            d
        });
        if det.mode() != mode {
            det.set_mode(mode);
        }
        det.detect_at(pt).map(|hit| {
            if hit.hierarchy.is_empty() {
                vec![hit.bounds]
            } else {
                hit.hierarchy
            }
        })
    }

    fn refresh_monitors(&mut self, include_cursor: bool) -> Option<Vec<(MonitorInfo, BgraFrame)>> {
        self.capture_session
            .capture_all_monitors(include_cursor)
            .ok()
            .map(|list| list.into_iter().map(|cm| (cm.monitor, cm.frame)).collect())
    }

    fn detect_auto_mosaic(&mut self, crop: &RgbaFrame) -> Vec<PrivacyDetection> {
        let ocr = WinRtOcrEngine::new()
            .recognize(crop, None)
            .unwrap_or_default();
        let barcodes = scan_barcodes(crop, true);
        detect_privacy_regions(crop, &ocr, &barcodes)
    }

    fn detect_barcodes(&mut self, crop: &RgbaFrame) -> Vec<BarcodeResult> {
        scan_barcodes(crop, true)
    }

    fn load_screenshot_history(&mut self, index: usize) -> Option<(RgbaFrame, AnnotationScene)> {
        self.shot_history.load_recent_rgba(index)
    }

    fn load_region_history(&mut self, index: usize) -> Option<PhysicalRect> {
        self.region_history.get_recent(index)
    }
}

// ============================================================================
// AppController — Complete Runtime Coordinator
// ============================================================================

struct AppController {
    hwnd: HWND,
    bridge: Arc<ShellWindowBridge>,
    paths: AppPaths,
    config: AppConfig,
    tray: Option<TrayIcon>,
    hotkeys: HotkeyManager,
    global_mouse: Option<GlobalMouseHook>,
    floating_ball: Option<FloatingBallWindow>,
    ipc: Option<IpcPipeServer>,
    reaper: MemoryReaper,
    copy_macro_guard: CopyMacroGuard,

    // Strictly lazy heavy subsystems (0 bytes / 0 heavy DLLs at idle!)
    capture_session: Option<CaptureSession>,
    ui_detector: Option<UiElementDetector>,
    gpu_ctx: GpuContext,
    pin_manager: PinManager,
    shot_history: ScreenshotHistory,
    region_history: RegionHistory,

    // Script & session state
    last_overlay_rect: Option<PhysicalRect>,
    pending_aspect_ratio: Option<f64>,
    pending_capture_mode: CaptureShapeMode,
    last_quick_saved_path: Option<PathBuf>,
    last_auto_sync_at: Instant,

    reaper_timer_armed: bool,
    pin_timer_armed: bool,
    housekeeping_timer_armed: bool,
    tray_click_timer_armed: bool,
    hotkeys_suspended_for_recorder: bool,
    all_pins_hidden_cache: bool,
    script_engine: Option<app_shell::script_engine::ScriptEngine>,
}

impl AppController {
    fn boot(
        hwnd: HWND,
        bridge: Arc<ShellWindowBridge>,
        paths: AppPaths,
        config: AppConfig,
        start_ipc: bool,
    ) -> Result<Self, String> {
        enable_win11_dark_menus(!matches!(config.appearance.theme_mode, ThemeMode::Light));
        let tray = TrayIcon::create(
            hwnd,
            config.appearance.tray_icon_style,
            DEFAULT_TRAY_TOOLTIP,
        )
        .ok();

        let mut hotkeys = HotkeyManager::new(hwnd);
        let hk_report = hotkeys.reload(&config.shortcuts);
        sync_bridge_record_hotkey_ids(&bridge, &hotkeys);

        let global_mouse = GlobalMouseHook::start_if_needed(config.global_mouse.clone(), hwnd)
            .ok()
            .flatten();

        let ball_pos = config
            .system
            .floating_ball_pos
            .map(|(x, y)| PhysicalPoint::new(x, y))
            .unwrap_or_else(|| PhysicalPoint::new(16, 220));
        let floating_ball = if config.system.floating_bar_mode != FloatingBarMode::Disabled {
            FloatingBallWindow::create(
                hwnd,
                config.system.floating_bar_mode,
                config.system.floating_bar_idle_opacity_percent,
                ball_pos,
            )
            .ok()
        } else {
            None
        };

        let ipc = if start_ipc {
            Some(IpcPipeServer::start(hwnd))
        } else {
            None
        };

        let reaper = MemoryReaper::new(
            config.performance.residency,
            config.performance.trim_working_set_on_idle,
        );
        let mut pin_manager = PinManager::with_mode(config.pin.clone(), PinRuntimeMode::NativeWin32);
        pin_manager.update_input_configs(
            config.pin.clone(),
            config.pin_mouse.clone(),
            config.builtin_shortcuts.clone(),
        );
        pin_manager.set_theme_colors(
            config.appearance.lock_border_color,
            config.appearance.click_through_shadow_color,
        );

        let shot_history = ScreenshotHistory::load(
            paths.history_dir.clone(),
            config.screenshot.history_limit,
        );
        let region_history = RegionHistory::load(
            paths.regions_file.clone(),
            config.screenshot.region_history_limit,
        );

        let mut ctrl = Self {
            hwnd,
            bridge,
            paths,
            config,
            tray,
            hotkeys,
            global_mouse,
            floating_ball,
            ipc,
            reaper,
            copy_macro_guard: CopyMacroGuard::default(),
            capture_session: None,
            ui_detector: None,
            gpu_ctx: GpuContext::new_lazy(),
            pin_manager,
            shot_history,
            region_history,
            last_overlay_rect: None,
            pending_aspect_ratio: None,
            pending_capture_mode: CaptureShapeMode::Rectangle,
            last_quick_saved_path: None,
            last_auto_sync_at: Instant::now(),
            reaper_timer_armed: false,
            pin_timer_armed: false,
            housekeeping_timer_armed: false,
            tray_click_timer_armed: false,
            hotkeys_suspended_for_recorder: false,
            all_pins_hidden_cache: false,
            script_engine: None,
        };

        // Surface any genuine startup hotkey conflict immediately (`P0-2`)!
        if !hk_report.conflicts.is_empty() {
            let summary = format_hotkey_conflicts(&hk_report, &ctrl.config.shortcuts);
            ctrl.notify_toast(
                "快捷键冲突提示",
                &format!("以下快捷键未能注册（可能已被其他程序占用）：{summary}"),
            );
        }

        // Restore unclosed pins from previous session if configured
        if ctrl.config.pin.restore_unclosed_on_start {
            if let Ok(json) = std::fs::read_to_string(&ctrl.paths.pins_session_file) {
                if ctrl.pin_manager.restore_session_json(&json).unwrap_or(0) > 0 {
                    ctrl.sync_pin_residency();
                }
            }
        }

        ctrl.sync_timers();
        Ok(ctrl)
    }

    /// Startup crash recovery prompt (`P0-12`): invokes `RecordedClip::from_recovery_manifest`
    /// and opens the Playback & Export window when the user confirms!
    fn check_startup_crash_recovery(&mut self) {
        if !self.paths.recovery_dir.exists() {
            return;
        }
        let recovered = RecordingSession::recover_crashed_sessions(&self.paths.recovery_dir);
        if recovered.is_empty() {
            return;
        }
        let _modal = ModalGuard::enter(&self.bridge);
        let msg = format!(
            "检测到 {} 个上次未完成的异常退出录屏。\n是否立即恢复最新录屏并打开回放导出窗口？",
            recovered.len()
        );
        let title = "瞬贴 SwiftPin — 录屏崩溃恢复";
        let answer = unsafe {
            MessageBoxW(
                None,
                PCWSTR(to_wide(&msg).as_ptr()),
                PCWSTR(to_wide(title).as_ptr()),
                MB_YESNO | MB_ICONQUESTION,
            )
        };
        if answer == IDYES {
            if let Some(latest) = recovered.into_iter().max_by_key(|m| m.created_at_ms) {
                match RecordedClip::from_recovery_manifest(latest) {
                    Ok(clip) => {
                        if let Ok(Some(out)) =
                            app_shell::feature_windows::open_recording_playback_window(
                                &clip,
                                &self.config,
                            )
                        {
                            if let Some(p) = out.exported_path {
                                self.notify_toast("录屏已恢复并保存", &p.to_string_lossy());
                            }
                        }
                    }
                    Err(e) => {
                        self.notify_toast("录屏恢复失败", &format!("无法加载恢复文件：{e}"));
                    }
                }
            }
        }
    }

    fn drain_shell_events(&mut self) {
        while let Some(ev) = self.bridge.pop_next() {
            self.handle_shell_event(ev);
        }
    }

    fn handle_shell_event(&mut self, ev: ShellEvent) {
        match ev {
            ShellEvent::Tray(mouse_ev) => self.on_tray_message(mouse_ev),
            ShellEvent::Hotkey(id) => {
                if let Some(script) = self
                    .hotkeys
                    .resolve_triggered(id, &self.config.shortcuts)
                    .map(|a| a.script_code.clone())
                {
                    if let Err(err) = self.eval_script_code(&script) {
                        self.notify_toast("快捷键动作执行失败", &err);
                    }
                }
            }
            ShellEvent::IpcReady => {
                let cmds = self.ipc.as_ref().map_or_else(Vec::new, IpcPipeServer::drain);
                for cmd in cmds {
                    self.dispatch(cmd);
                }
            }
            ShellEvent::GlobalMouseReady => {
                let events = self
                    .global_mouse
                    .as_ref()
                    .map_or_else(Vec::new, GlobalMouseHook::drain_events);
                for ev in events {
                    self.copy_macro_guard.record_mouse_up(Instant::now());
                    if ev.action == ShotAction::Edit {
                        // `P0-24`: `capture_and_edit` launches real interactive CaptureOverlay!
                        self.run_interactive_screenshot(
                            ShotAction::Edit,
                            Some(CaptureRegion::from_rect(ev.rect)),
                        );
                    } else {
                        self.dispatch(AppCommand::DirectScreenshotRect {
                            rect: ev.rect,
                            post_action: ev.action,
                            save_path: None,
                        });
                    }
                }
            }
            ShellEvent::FloatingBallReady => {
                let events = self
                    .floating_ball
                    .as_mut()
                    .map_or_else(Vec::new, FloatingBallWindow::drain_events);
                for ev in events {
                    match ev {
                        FloatingBallEvent::Command(c) => self.dispatch(c),
                        FloatingBallEvent::DroppedFiles(files) => {
                            self.dispatch(AppCommand::PinFromFiles(files))
                        }
                        FloatingBallEvent::PositionChanged(pt) => {
                            // `P0-25`: Persist snapped floating ball position into config.toml!
                            self.config.system.floating_ball_pos = Some((pt.x, pt.y));
                            let _ = self.paths.save_config(&self.config);
                        }
                        FloatingBallEvent::ToggleMode => {
                            let next = match self.config.system.floating_bar_mode {
                                FloatingBarMode::ExpandedToolbar => FloatingBarMode::FloatingBall,
                                _ => FloatingBarMode::ExpandedToolbar,
                            };
                            self.config.system.floating_bar_mode = next;
                            if let Some(ref mut fb) = self.floating_ball {
                                fb.set_mode(
                                    next,
                                    self.config.system.floating_bar_idle_opacity_percent,
                                );
                            }
                            let _ = self.paths.save_config(&self.config);
                            self.sync_timers();
                        }
                        FloatingBallEvent::HideForToday => {
                            if let Some(ref mut fb) = self.floating_ball {
                                fb.set_visible(false);
                            }
                        }
                        FloatingBallEvent::DisablePermanently => {
                            self.config.system.floating_bar_mode = FloatingBarMode::Disabled;
                            self.floating_ball = None;
                            let _ = self.paths.save_config(&self.config);
                            self.sync_timers();
                        }
                    }
                }
            }
            ShellEvent::DisplayChange => {
                if self.pin_manager.active_count() > 0
                    && self.config.pin.keep_visible_on_display_change
                {
                    if let Ok(desktop) = enumerate_virtual_desktop() {
                        self.pin_manager.ensure_pins_visible_on_desktop(&desktop);
                    }
                }
            }
            ShellEvent::Timer(timer_id) => self.on_timer(timer_id),
        }
    }

    fn notify_toast(&self, title: &str, body: &str) {
        if let Some(ref tray) = self.tray {
            tray.show_balloon(title, body);
        }
    }

    fn sync_timers(&mut self) {
        let want_reaper = matches!(self.reaper.state(), ResidencyState::WarmGraceTtl { .. });
        if want_reaper && !self.reaper_timer_armed {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_REAPER_ID, 5000, None);
            }
            self.reaper_timer_armed = true;
        } else if !want_reaper && self.reaper_timer_armed {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_REAPER_ID);
            }
            self.reaper_timer_armed = false;
        }

        let want_pins = self.pin_manager.active_count() > 0;
        if want_pins && !self.pin_timer_armed {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_PIN_TICK_ID, 33, None);
            }
            self.pin_timer_armed = true;
        } else if !want_pins && self.pin_timer_armed {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_PIN_TICK_ID);
            }
            self.pin_timer_armed = false;
        }

        let want_housekeeping = self.floating_ball.is_some() || self.config.sync.auto_sync;
        if want_housekeeping && !self.housekeeping_timer_armed {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_HOUSEKEEPING_ID, 1000, None);
            }
            self.housekeeping_timer_armed = true;
        } else if !want_housekeeping && self.housekeeping_timer_armed {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOUSEKEEPING_ID);
            }
            self.housekeeping_timer_armed = false;
        }
    }

    fn execute_reaper_action(&mut self, action: ReaperAction) {
        match action {
            ReaperAction::None => {}
            ReaperAction::ReleaseCaptureOnly => {
                if let Some(mut cap) = self.capture_session.take() {
                    cap.release_resources();
                }
                if let Some(mut det) = self.ui_detector.take() {
                    det.shutdown();
                }
            }
            ReaperAction::ReleaseAllAndTrim => {
                if let Some(mut cap) = self.capture_session.take() {
                    cap.release_resources();
                }
                if let Some(mut det) = self.ui_detector.take() {
                    det.shutdown();
                }
                self.gpu_ctx.release_resources();
                if self.pin_manager.active_count() == 0 {
                    self.pin_manager.release_resources();
                }
                if self.reaper.should_trim_working_set() {
                    let _ = trim_working_set();
                }
            }
        }
        self.sync_timers();
    }

    fn sync_pin_residency(&mut self) {
        let count = self.pin_manager.active_count();
        let act = self.reaper.on_pin_count_changed(count, Instant::now());
        self.execute_reaper_action(act);
    }

    fn persist_pin_session(&self) {
        if let Ok(json) = self.pin_manager.export_session_json() {
            let _ = std::fs::create_dir_all(&self.paths.root);
            let _ = std::fs::write(&self.paths.pins_session_file, json);
        }
    }

    fn ensure_capture_session(&mut self) -> &mut CaptureSession {
        let mode = self.config.screenshot.capture_engine;
        let hdr = self.config.screenshot.hdr_filter;
        self.capture_session
            .get_or_insert_with(|| CaptureSession::new(mode, hdr))
    }

    fn current_template_context(&self, width: u32, height: u32) -> TemplateContext {
        let fg = unsafe { GetForegroundWindow() };
        let proc_name = query_window_process(fg).map(|(n, _)| n).unwrap_or_default();
        TemplateContext::from_env(chrono::Local::now(), "", proc_name, width, height)
    }

    fn ocr_default_lang(&self) -> Option<&str> {
        let l = self.config.system.ocr.default_language.trim();
        (!l.is_empty() && !l.eq_ignore_ascii_case("auto")).then_some(l)
    }

    fn attach_local_ocr_to_pin(&mut self, pin_id: core_types::PinId, rgba: &RgbaFrame) {
        if !self.config.pin.default_text_selectable {
            return;
        }
        let engine = WinRtOcrEngine::new();
        let lang = self.ocr_default_lang().map(str::to_string);
        if let Ok(ocr) = engine.recognize(rgba, lang.as_deref()) {
            self.pin_manager.attach_ocr_result(pin_id, ocr);
        }
    }

    // ------------------------------------------------------------------------
    // Core Command Dispatcher
    // ------------------------------------------------------------------------

    fn dispatch(&mut self, cmd: AppCommand) {
        match cmd {
            AppCommand::StartScreenshot { post_action } => {
                let init = self.take_pending_script_region();
                self.run_interactive_screenshot(post_action, init);
            }
            AppCommand::DirectScreenshotRect {
                rect,
                post_action,
                save_path,
            } => {
                self.run_direct_screenshot(rect, post_action, save_path);
            }
            AppCommand::DirectScreenshotSpecial {
                special,
                post_action,
            } => {
                let rect = self.resolve_special_rect(special);
                if !rect.is_empty() {
                    self.run_direct_screenshot(rect, post_action, None);
                }
            }
            AppCommand::OpenCustomScreenshotDialog => {
                self.run_custom_capture_dialog();
            }
            AppCommand::DelayedScreenshot {
                delay_secs,
                rect,
                show_countdown,
            } => {
                if delay_secs > 0.0 {
                    let _modal = ModalGuard::enter(&self.bridge);
                    if !app_shell::feature_windows::run_delay_countdown_banner(
                        delay_secs.min(60.0),
                        show_countdown,
                    ) {
                        return;
                    }
                }
                if let Some(r) = rect {
                    self.run_direct_screenshot(r, ShotAction::Edit, None);
                } else {
                    let init = self.take_pending_script_region();
                    self.run_interactive_screenshot(ShotAction::Edit, init);
                }
            }
            AppCommand::StartLongScreenshot { rect } => {
                self.run_long_screenshot(rect);
            }
            AppCommand::StartRecording {
                rect,
                mode,
                preferred_format,
            } => {
                self.start_or_stop_recording(rect, mode, preferred_format);
            }
            AppCommand::ToggleRecordingPause => {
                if !request_toggle_pause_active_recording() {
                    self.notify_toast(TOAST_TITLE_DEFAULT, "当前没有正在进行的录屏");
                }
            }
            AppCommand::PinFromClipboard => {
                self.handle_pin_from_clipboard();
            }
            AppCommand::PinFromFiles(files) => {
                self.handle_pin_from_files(files);
            }
            AppCommand::PinSelectedExplorerFiles => {
                self.handle_pin_selected_explorer_files();
            }
            AppCommand::RestoreLastClosedPin => {
                if self.pin_manager.restore_last_closed().is_some() {
                    self.sync_pin_residency();
                } else {
                    self.notify_toast(TOAST_TITLE_DEFAULT, "没有可恢复的已关闭贴图");
                }
            }
            AppCommand::CloseAllPins => {
                self.pin_manager.close_all();
                self.sync_pin_residency();
            }
            AppCommand::DestroyAllPins => {
                self.pin_manager.destroy_all();
                self.sync_pin_residency();
            }
            AppCommand::ToggleHideAllPins => {
                self.all_pins_hidden_cache = self.pin_manager.toggle_hide_all();
            }
            AppCommand::ToggleHidePinsExceptSelected => {
                let keep = self.pin_manager.selected_pins().to_vec();
                self.pin_manager.toggle_hide_except(&keep);
            }
            AppCommand::SwitchPinGroup => {
                let gid = self.pin_manager.cycle_group();
                if let Some(g) = self.pin_manager.groups().iter().find(|g| g.id == gid) {
                    self.notify_toast(TOAST_TITLE_DEFAULT, &format!("已切换至贴图分组：{}", g.name));
                }
            }
            AppCommand::ToggleClickThrough(opt_id) => {
                if let Some(id) = opt_id.or_else(|| self.pin_manager.focused_pin()) {
                    self.pin_manager.toggle_click_through(id);
                }
            }
            AppCommand::SetAllPinsThumbnailMode(enabled) => {
                self.pin_manager.set_all_thumbnail_mode(enabled);
            }
            AppCommand::SaveAllPinImages { target_dir } => {
                let dir = target_dir.unwrap_or_else(|| {
                    PathBuf::from(core_types::expand_path_template(
                        "%MYDESKTOP%",
                        &self.current_template_context(0, 0),
                    ))
                });
                let _ = std::fs::create_dir_all(&dir);
                let mut saved = 0usize;
                for id in self.pin_manager.pin_ids() {
                    if let Some(bgra) = self
                        .pin_manager
                        .export_image_frame(id)
                        .or_else(|| self.pin_manager.render_pin_content_clean(id))
                    {
                        let rgba = bgra.to_rgba();
                        let out = dir.join(format!("SwiftPin_Pin_{id}.png"));
                        if export_image_to_file(&out, &rgba, None, &ExportOptions::default()).is_ok()
                        {
                            saved += 1;
                        }
                    }
                }
                self.notify_toast(TOAST_TITLE_DEFAULT, &format!("已保存 {saved} 张贴图图像"));
            }
            AppCommand::OpenStitchWindow => {
                let mut initial_frames = Vec::new();
                for id in self.pin_manager.selected_pins().to_vec() {
                    if let Some(bgra) = self
                        .pin_manager
                        .render_pin_content_clean(id)
                        .or_else(|| self.pin_manager.render_pin_surface(id))
                    {
                        initial_frames.push((None, bgra.to_rgba()));
                    }
                }
                self.run_stitch_window_with_initial(initial_frames);
            }
            AppCommand::TranslateClipboard => {
                if let Some(text) = read_clipboard_text() {
                    let backend = ConfigurableTranslateBackend::new(
                        self.config.system.translation.provider.clone(),
                    )
                    .with_proxy(self.config.system.proxy.clone());
                    let req = TranslationRequest {
                        source_text: Some(text),
                        source_lang: None,
                        target_lang: self.config.system.translation.target_lang.clone(),
                        fallback_lang: self
                            .config
                            .system
                            .translation
                            .enable_fallback_lang
                            .then(|| self.config.system.translation.fallback_lang.clone()),
                        mode: core_types::TranslationMode::ImageToText,
                    };
                    match backend.translate_text(&req) {
                        Ok(res) => {
                            let _ = write_text_to_clipboard(&res.translated_text, None);
                            self.notify_toast("已复制译文", &res.translated_text);
                        }
                        Err(e) => self.notify_toast("翻译失败", &e.to_string()),
                    }
                } else {
                    self.notify_toast(TOAST_TITLE_DEFAULT, "剪贴板中未检测到可翻译的文本");
                }
            }
            AppCommand::ToggleDisableHotkeys(explicit) => {
                let next = explicit.unwrap_or(!self.hotkeys.disabled);
                self.hotkeys.set_disabled(next);
                if next {
                    self.global_mouse = None;
                    self.notify_toast(TOAST_TITLE_DEFAULT, "已禁用全局快捷键");
                } else {
                    if self.global_mouse.is_none() {
                        self.global_mouse = GlobalMouseHook::start_if_needed(
                            self.config.global_mouse.clone(),
                            self.hwnd,
                        )
                        .ok()
                        .flatten();
                    }
                    self.notify_toast(TOAST_TITLE_DEFAULT, "已恢复全局快捷键");
                }
            }
            AppCommand::ToggleWindowTopmostUnderMouse => {
                let _ = toggle_window_topmost_under_mouse();
            }
            AppCommand::OpenSettingsWindow { initial_tab } => {
                self.run_settings_window(initial_tab.as_deref());
            }
            AppCommand::RunInlineScript(code) => {
                if let Err(err) = self.eval_script_code(&code) {
                    self.notify_toast("脚本执行失败", &err);
                }
            }
            AppCommand::RunScriptFile(path) => {
                if let Err(err) = self.eval_script_file(&path) {
                    self.notify_toast("脚本文件执行失败", &err);
                }
            }
            AppCommand::TriggerIdleMemoryTrim => {
                let act = self.reaper.force_dormant();
                self.execute_reaper_action(act);
            }
            AppCommand::Quit => {
                self.persist_pin_session();
                let _ = self.paths.save_config(&self.config);
                unsafe {
                    PostQuitMessage(0);
                }
            }
        }
    }

    fn take_pending_script_region(&mut self) -> Option<CaptureRegion> {
        let mut rect = self.last_overlay_rect.take()?;
        if let Some(ratio) = self.pending_aspect_ratio.take() {
            if ratio > 0.0 && rect.width > 0 {
                rect.height = ((rect.width as f64) / ratio).round().max(1.0) as u32;
            }
        }
        let mut reg = CaptureRegion::from_rect(rect);
        reg.mode = self.pending_capture_mode;
        Some(reg)
    }

    // ------------------------------------------------------------------------
    // Live Interactive Screenshot (`OverlayHost` + No Double-Compositing!)
    // ------------------------------------------------------------------------

    fn capture_single_interactive_rgba(&mut self) -> Option<RgbaFrame> {
        let _modal = ModalGuard::enter(&self.bridge);
        self.reaper.on_session_start();
        self.update_floating_ball_visibility(true);

        let show_cursor = self.config.screenshot.show_cursor_by_default;
        let desktop = enumerate_virtual_desktop().ok();
        let captured = self.ensure_capture_session().capture_all_monitors(show_cursor).ok();

        let mut out_rgba = None;
        if let (Some(desktop), Some(captured)) = (desktop, captured) {
            let monitor_frames: Vec<_> = captured
                .into_iter()
                .map(|cm| (cm.monitor, cm.frame))
                .collect();
            self.prime_ui_detector();

            let mut overlay = CaptureOverlay::new(&self.config);
            let element_padding = self.config.screenshot.element_margin;
            let cap_mode = self.config.screenshot.capture_engine;
            let hdr = self.config.screenshot.hdr_filter;
            let cap_session = self
                .capture_session
                .get_or_insert_with(|| CaptureSession::new(cap_mode, hdr));
            let mut host = ShellOverlayHost {
                capture_session: cap_session,
                ui_detector: &mut self.ui_detector,
                shot_history: &self.shot_history,
                region_history: &self.region_history,
                element_padding,
            };
            if let Ok(Some(outcome)) = overlay.run_modal_with_host(
                &mut self.gpu_ctx,
                &desktop,
                &monitor_frames,
                None,
                None,
                &mut host,
            ) {
                let bbox = outcome.region.bounding_box();
                let base_rgba = outcome
                    .base_override
                    .or_else(|| crop_from_monitor_frames(&monitor_frames, bbox).map(|b| b.to_rgba()));
                if let Some(base) = base_rgba {
                    let eff_radius = outcome.corner_radius.max(outcome.region.corner_radius);
                    out_rgba = Some(
                        composite_annotations(
                            &base,
                            &outcome.scene,
                            Some(&outcome.region),
                            eff_radius,
                            outcome.frame_effect,
                        )
                        .unwrap_or(base),
                    );
                }
            }
        }

        self.update_floating_ball_visibility(false);
        let act = self
            .reaper
            .on_session_end(self.pin_manager.active_count(), Instant::now());
        self.execute_reaper_action(act);
        out_rgba
    }

    fn prime_ui_detector(&mut self) {
        let mode = self.config.screenshot.ui_detect_mode;
        let padding = self.config.screenshot.element_margin;
        if mode != UiDetectionMode::Disabled {
            let det = self
                .ui_detector
                .get_or_insert_with(|| UiElementDetector::new(mode, padding));
            det.set_padding(padding);
            det.set_mode(mode);
            det.refresh_window_cache();
        }
    }

    fn run_interactive_screenshot(
        &mut self,
        default_action: ShotAction,
        initial_region: Option<CaptureRegion>,
    ) {
        let _modal = ModalGuard::enter(&self.bridge);
        self.reaper.on_session_start();
        self.update_floating_ball_visibility(true);

        // Snapshot window Z-order BEFORE CaptureOverlay creates its fullscreen windows (`P0-01`)!
        self.prime_ui_detector();

        let show_cursor = self.config.screenshot.show_cursor_by_default;
        let desktop_res = enumerate_virtual_desktop();
        let monitors_res = self.ensure_capture_session().capture_all_monitors(show_cursor);

        if let (Ok(desktop), Ok(captured)) = (desktop_res, monitors_res) {
            let monitor_frames: Vec<_> = captured
                .into_iter()
                .map(|cm| (cm.monitor, cm.frame))
                .collect();

            let mut overlay = CaptureOverlay::new(&self.config);
            let element_padding = self.config.screenshot.element_margin;
            let cap_mode = self.config.screenshot.capture_engine;
            let hdr = self.config.screenshot.hdr_filter;
            let cap_session = self
                .capture_session
                .get_or_insert_with(|| CaptureSession::new(cap_mode, hdr));
            let mut host = ShellOverlayHost {
                capture_session: cap_session,
                ui_detector: &mut self.ui_detector,
                shot_history: &self.shot_history,
                region_history: &self.region_history,
                element_padding,
            };

            if let Ok(Some(outcome)) = overlay.run_modal_with_host(
                &mut self.gpu_ctx,
                &desktop,
                &monitor_frames,
                initial_region,
                None,
                &mut host,
            ) {
                let bbox = outcome.region.bounding_box();
                if let Some(picked) = outcome.picked_color {
                    let _ = write_text_to_clipboard(&picked, None);
                    self.notify_toast("已复制颜色值", &picked);
                } else if let Some(qr) = outcome.qr_text {
                    let _ = write_text_to_clipboard(&qr, None);
                    self.notify_toast("已复制二维码内容", &qr);
                } else if !bbox.is_empty() {
                    let cropped_bgra = outcome
                        .base_override
                        .map(|r| r.to_bgra())
                        .or_else(|| crop_from_monitor_frames(&monitor_frames, bbox));
                    if let Some(cropped) = cropped_bgra {
                        let effective_action = if outcome.action == ShotAction::Edit
                            && default_action != ShotAction::Edit
                        {
                            default_action
                        } else {
                            outcome.action
                        };
                        self.handle_captured_result(
                            cropped,
                            outcome.region,
                            outcome.scene,
                            outcome.corner_radius,
                            outcome.frame_effect,
                            effective_action,
                            None,
                        );
                    }
                }
            }
        }

        self.update_floating_ball_visibility(false);
        let act = self
            .reaper
            .on_session_end(self.pin_manager.active_count(), Instant::now());
        self.execute_reaper_action(act);
    }

    fn run_direct_screenshot(
        &mut self,
        rect: PhysicalRect,
        action: ShotAction,
        save_path: Option<PathBuf>,
    ) {
        self.reaper.on_session_start();
        let show_cursor = self.config.screenshot.show_cursor_by_default;
        if let Ok(frame) = self.ensure_capture_session().capture_region(rect, show_cursor) {
            let region = CaptureRegion::from_rect(rect);
            self.handle_captured_result(
                frame,
                region,
                AnnotationScene::default(),
                0,
                None,
                action,
                save_path,
            );
        }
        let act = self
            .reaper
            .on_session_end(self.pin_manager.active_count(), Instant::now());
        self.execute_reaper_action(act);
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_captured_result(
        &mut self,
        bgra: BgraFrame,
        region: CaptureRegion,
        scene: AnnotationScene,
        corner_radius: u8,
        frame_effect: Option<CaptureFrameEffect>,
        action: ShotAction,
        explicit_save_path: Option<PathBuf>,
    ) {
        let bbox = region.bounding_box();
        self.region_history.push(bbox);
        self.last_overlay_rect = Some(bbox);

        let effective_radius = corner_radius.max(region.corner_radius);
        let base_rgba = bgra.to_rgba();
        let composited = composite_annotations(
            &base_rgba,
            &scene,
            Some(&region),
            effective_radius,
            frame_effect,
        )
        .unwrap_or_else(|_| base_rgba.clone());

        if self.config.performance.disk_backed_history {
            let _ = self.shot_history.push(&base_rgba, &region, &scene);
        }

        let ctx = self.current_template_context(composited.width, composited.height);
        // `P0-06`: NEVER pass both `&composited` AND `Some(&scene)`!
        // SVG receives `(&base_rgba, Some(&scene))`; raster/PDF receives `(&composited, None)`!
        let auto_is_svg = self
            .config
            .save
            .auto_save
            .path_template
            .to_ascii_lowercase()
            .ends_with(".svg");
        let _ = if auto_is_svg {
            maybe_auto_save(&base_rgba, Some(&scene), action, &self.config.save, &ctx)
        } else {
            maybe_auto_save(&composited, None, action, &self.config.save, &ctx)
        };

        if let Some(path) = explicit_save_path {
            let fmt = format_from_path(&path).unwrap_or(ExportFormat::Png);
            let opts = ExportOptions {
                format: fmt,
                quality: self.config.save.image_quality,
                write_exif: self.config.save.write_exif,
                corner_radius: if fmt == ExportFormat::Svg {
                    effective_radius
                } else {
                    0
                },
                shadow_or_border: if fmt == ExportFormat::Svg {
                    frame_effect
                } else {
                    None
                },
                ..ExportOptions::default()
            };
            let _ = export_clean_no_double_composite(&path, &base_rgba, &composited, &scene, &opts);
            return;
        }

        match action {
            ShotAction::Copy | ShotAction::Edit => {
                if action == ShotAction::Copy
                    && self
                        .copy_macro_guard
                        .should_ignore_synthetic_copy(self.config.system.ignore_copy_macro, Instant::now())
                {
                    return;
                }
                if write_image_to_clipboard(
                    &composited,
                    self.config.system.clipboard_copy_file_mode,
                    self.config.screenshot.hdpi_copy_downscale_percent,
                    &self.paths.temp_dir,
                )
                .is_ok()
                {
                    if self.config.screenshot.auto_paste_after_copy {
                        send_ctrl_v_paste();
                    } else {
                        self.notify_toast(TOAST_TITLE_DEFAULT, "已复制到剪贴板");
                    }
                }
            }
            ShotAction::ImageEdit => {
                // `P0-07`: Standalone image editor overlay with editable annotations!
                self.run_standalone_image_editor(bgra, region, scene);
            }
            ShotAction::Stitch => {
                // `P0-07`: Toolbar "拼图" / `Alt+D` opens Stitch Window directly!
                self.run_stitch_window_with_initial(vec![(None, composited)]);
            }
            ShotAction::Pin => {
                // `P0-08`: Preserve non-rect Lasso/Polyline/MultiWindow clip mask, rounded corners & shadow/border
                // while keeping `scene` editable separately on the Pin!
                let needs_mask_bake = !matches!(region.mode, CaptureShapeMode::Rectangle)
                    || effective_radius > 0
                    || frame_effect.is_some();
                let pin_base_bgra = if needs_mask_bake {
                    composite_annotations(
                        &base_rgba,
                        &AnnotationScene::default(),
                        Some(&region),
                        effective_radius,
                        frame_effect,
                    )
                    .unwrap_or_else(|_| base_rgba.clone())
                    .to_bgra()
                } else {
                    bgra
                };
                if let Ok(pin_id) = self.pin_manager.create_image_pin(pin_base_bgra, scene, bbox) {
                    self.attach_local_ocr_to_pin(pin_id, &composited);
                    self.sync_pin_residency();
                }
                if self.config.screenshot.pin_and_copy_to_clipboard {
                    let _ = write_image_to_clipboard(
                        &composited,
                        self.config.system.clipboard_copy_file_mode,
                        self.config.screenshot.hdpi_copy_downscale_percent,
                        &self.paths.temp_dir,
                    );
                }
            }
            ShotAction::WinRoi => {
                if let Some(root_hwnd) = resolve_top_level_window_at(bbox.center()) {
                    let source_crop = window_rect_of(root_hwnd)
                        .map(|wr| compute_window_relative_crop(bbox, wr))
                        .unwrap_or_else(|| PhysicalRect::new(0, 0, bbox.width, bbox.height));
                    if self
                        .pin_manager
                        .create_live_window_pin(root_hwnd.0 as u64, source_crop, bbox)
                        .is_ok()
                    {
                        self.sync_pin_residency();
                    }
                }
            }
            ShotAction::QuickSave => {
                let path = resolve_save_path(
                    &self.config.save.quick_save.path_template,
                    &ctx,
                    self.config.save.quick_save.conflict_policy,
                );
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let fmt = format_from_path(&path).unwrap_or(ExportFormat::Png);
                let opts = ExportOptions {
                    format: fmt,
                    quality: self.config.save.image_quality,
                    write_exif: self.config.save.write_exif,
                    corner_radius: if fmt == ExportFormat::Svg {
                        effective_radius
                    } else {
                        0
                    },
                    shadow_or_border: if fmt == ExportFormat::Svg {
                        frame_effect
                    } else {
                        None
                    },
                    ..ExportOptions::default()
                };
                if export_clean_no_double_composite(&path, &base_rgba, &composited, &scene, &opts)
                    .is_ok()
                {
                    self.last_quick_saved_path = Some(path.clone());
                    self.post_save_actions(&path);
                    if self.config.save.quick_save.show_notification {
                        let hint = match self.config.save.quick_save.notification_click_action {
                            SaveNotifyClickAction::RevealInExplorer => {
                                "已快速保存（点击通知打开文件夹）"
                            }
                            SaveNotifyClickAction::CopyFile => "已快速保存（点击通知复制文件）",
                            SaveNotifyClickAction::CopyPath => "已快速保存（点击通知复制路径）",
                        };
                        self.notify_toast(hint, &path.to_string_lossy());
                    }
                }
            }
            ShotAction::Save => {
                self.run_save_flow(
                    &base_rgba,
                    &composited,
                    Some(&scene),
                    effective_radius,
                    frame_effect,
                    &ctx,
                );
            }
            ShotAction::Print => {
                // `P0-07`: Real Windows printing via temp PNG + ShellExecuteW("print")
                self.print_rgba_frame(&composited);
            }
            ShotAction::CopyOcrText => {
                self.run_ocr_flow(&composited);
            }
            ShotAction::CopyQrCodeText => {
                let codes = scan_barcodes(&composited, true);
                if let Some(first) = codes.first() {
                    let _ = write_text_to_clipboard(&first.payload, None);
                    self.notify_toast("二维码 / 条码已复制", &first.payload);
                } else {
                    self.notify_toast(TOAST_TITLE_DEFAULT, "未检测到二维码或条形码");
                }
            }
            ShotAction::Translate => {
                self.run_translate_flow(&composited);
            }
            ShotAction::OcrTable => {
                self.run_table_ocr_flow(&composited);
            }
            ShotAction::LatexRecognition => {
                self.run_formula_ocr_flow(&composited);
            }
            ShotAction::OcrDocument => {
                self.run_document_ocr_flow(&composited);
            }
            ShotAction::LongShot => {
                self.run_long_screenshot(Some(bbox));
            }
            ShotAction::GifShot => {
                self.start_or_stop_recording(
                    Some(bbox),
                    RecordingMode::Normal,
                    Some(RecordingFormat::Gif),
                );
            }
            ShotAction::AirDrop | ShotAction::Close => {}
        }
    }

    fn run_standalone_image_editor(
        &mut self,
        bgra: BgraFrame,
        region: CaptureRegion,
        existing_scene: AnnotationScene,
    ) {
        let _modal = ModalGuard::enter(&self.bridge);
        let bbox = region.bounding_box();
        let edit_bounds = PhysicalRect::new(bbox.x, bbox.y, bgra.width, bgra.height);
        let mon = core_types::MonitorInfo {
            id: 1,
            device_name: "SwiftPinImageEdit".into(),
            adapter_index: 0,
            output_index: 0,
            bounds: edit_bounds,
            work_area: edit_bounds,
            dpi_x: (bgra.dpi_scale.max(1.0) * 96.0).round() as u32,
            dpi_y: (bgra.dpi_scale.max(1.0) * 96.0).round() as u32,
            is_primary: true,
            is_hdr: false,
            refresh_hz: 60,
        };
        let desktop = core_types::VirtualDesktop::from_monitors(vec![mon.clone()]);
        let frames = vec![(mon, bgra.clone())];

        self.reaper.on_session_start();
        let mut overlay = CaptureOverlay::new(&self.config);
        let outcome = overlay
            .run_modal(
                &mut self.gpu_ctx,
                &desktop,
                &frames,
                Some(CaptureRegion::from_rect(edit_bounds)),
                Some(existing_scene),
            )
            .ok()
            .flatten();

        if let Some(out) = outcome {
            if let Some(picked) = out.picked_color {
                let _ = write_text_to_clipboard(&picked, None);
                self.notify_toast("已复制颜色值", &picked);
            } else {
                let next_act = if out.action == ShotAction::ImageEdit {
                    ShotAction::Copy
                } else {
                    out.action
                };
                self.handle_captured_result(
                    bgra,
                    out.region,
                    out.scene,
                    out.corner_radius,
                    out.frame_effect,
                    next_act,
                    None,
                );
            }
        }
        let act = self
            .reaper
            .on_session_end(self.pin_manager.active_count(), Instant::now());
        self.execute_reaper_action(act);
    }

    fn print_rgba_frame(&self, frame: &RgbaFrame) {
        let _ = std::fs::create_dir_all(&self.paths.temp_dir);
        let tmp_png = self
            .paths
            .temp_dir
            .join(format!("SwiftPin_Print_{}.png", uuid::Uuid::now_v7()));
        match export_image_to_file(&tmp_png, frame, None, &ExportOptions::default()) {
            Ok(_) => {
                let verb_w = to_wide("print");
                let file_w = to_wide(&tmp_png.to_string_lossy());
                let res = unsafe {
                    ShellExecuteW(
                        Some(self.hwnd),
                        PCWSTR(verb_w.as_ptr()),
                        PCWSTR(file_w.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    )
                };
                if (res.0 as isize) > 32 {
                    self.notify_toast(TOAST_TITLE_DEFAULT, "已发送图像至系统打印服务");
                } else {
                    self.notify_toast("打印失败", "无法调用系统打印服务，请检查默认图像打印程序");
                }
            }
            Err(e) => self.notify_toast("打印失败", &format!("生成临时打印图片失败：{e}")),
        }
    }

    fn post_save_actions(&self, path: &Path) {
        if self.config.save.post_save_copy_file {
            let _ = write_files_to_clipboard(&[path.to_path_buf()]);
        } else if self.config.save.post_save_copy_path {
            let _ = write_text_to_clipboard(&path.to_string_lossy(), None);
        }
    }

    fn run_save_flow(
        &mut self,
        raw_base: &RgbaFrame,
        composited: &RgbaFrame,
        scene: Option<&AnnotationScene>,
        corner_radius: u8,
        frame_effect: Option<CaptureFrameEffect>,
        ctx: &TemplateContext,
    ) {
        let _modal = ModalGuard::enter(&self.bridge);
        if self.config.appearance.save_dialog_style == DialogStyle::Classic {
            let default_name = format!(
                "SwiftPin_{}.png",
                chrono::Local::now().format("%Y%m%d_%H%M%S")
            );
            if let Some(path) = browse_classic_save_dialog(self.hwnd, &default_name) {
                let fmt = format_from_path(&path).unwrap_or(ExportFormat::Png);
                let opts = ExportOptions {
                    format: fmt,
                    quality: self.config.save.image_quality,
                    write_exif: self.config.save.write_exif,
                    corner_radius: if fmt == ExportFormat::Svg {
                        corner_radius
                    } else {
                        0
                    },
                    shadow_or_border: if fmt == ExportFormat::Svg {
                        frame_effect
                    } else {
                        None
                    },
                    ..ExportOptions::default()
                };
                let empty_scene = AnnotationScene::default();
                let res = export_clean_no_double_composite(
                    &path,
                    raw_base,
                    composited,
                    scene.unwrap_or(&empty_scene),
                    &opts,
                );
                if res.is_ok() {
                    self.post_save_actions(&path);
                    self.notify_toast("已保存图片", &path.to_string_lossy());
                }
            }
            return;
        }

        // Modern Save Dialog: pass `(&composited, None)` so preview & size estimate never double-composite!
        if let Ok(Some(mut choice)) = app_shell::feature_windows::open_modern_save_dialog(
            composited,
            None,
            &self.config,
            ctx,
        ) {
            if let Some(parent) = choice.path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let empty_scene = AnnotationScene::default();
            if choice.options.format == ExportFormat::Svg {
                choice.options.corner_radius = corner_radius;
                choice.options.shadow_or_border = frame_effect;
            }
            let write_res = export_clean_no_double_composite(
                &choice.path,
                raw_base,
                composited,
                scene.unwrap_or(&empty_scene),
                &choice.options,
            );
            if write_res.is_ok() {
                if choice.copy_file {
                    let _ = write_files_to_clipboard(&[choice.path.clone()]);
                } else if choice.copy_path {
                    let _ = write_text_to_clipboard(&choice.path.to_string_lossy(), None);
                }
                self.notify_toast("已保存图片", &choice.path.to_string_lossy());
            }
        }
    }

    fn run_ocr_flow(&mut self, frame: &RgbaFrame) {
        let _modal = ModalGuard::enter(&self.bridge);
        let engine = WinRtOcrEngine::new();
        let lang = self.ocr_default_lang().map(str::to_string);
        match engine.recognize(frame, lang.as_deref()) {
            Ok(res) => {
                if self.config.system.ocr.show_dialog_on_capture {
                    if let Ok(out) =
                        app_shell::feature_windows::open_ocr_window(frame, &res, &self.config)
                    {
                        if let Some(txt) = out.copied_text {
                            let _ = write_text_to_clipboard(&txt, None);
                        }
                        return;
                    }
                }
                let text = res.format_text(
                    self.config.system.ocr.default_layout,
                    self.config.system.ocr.remove_spaces,
                    self.config.system.ocr.punctuation,
                    core_types::VerticalOrder::RightToLeft,
                );
                let _ = write_text_to_clipboard(&text, None);
                self.notify_toast(
                    "文字识别已复制",
                    &text.chars().take(80).collect::<String>(),
                );
            }
            Err(e) => self.notify_toast("文字识别失败", &e.to_string()),
        }
    }

    fn run_translate_flow(&mut self, frame: &RgbaFrame) {
        let _modal = ModalGuard::enter(&self.bridge);
        let backend =
            ConfigurableTranslateBackend::new(self.config.system.translation.provider.clone())
                .with_proxy(self.config.system.proxy.clone());
        let req = TranslationRequest {
            source_text: None,
            source_lang: None,
            target_lang: self.config.system.translation.target_lang.clone(),
            fallback_lang: self
                .config
                .system
                .translation
                .enable_fallback_lang
                .then(|| self.config.system.translation.fallback_lang.clone()),
            mode: self.config.system.translation.mode,
        };
        let initial = backend.translate_image(frame, &req).ok();
        if let Ok(out) = app_shell::feature_windows::open_translation_window(
            frame,
            initial.clone(),
            &self.config,
        ) {
            if let Some(t) = out.translated_text {
                let _ = write_text_to_clipboard(&t, None);
            }
            return;
        }
        if let Some(res) = initial {
            let _ = write_text_to_clipboard(&res.translated_text, None);
            self.notify_toast("已复制译文", &res.translated_text);
        }
    }

    fn run_table_ocr_flow(&mut self, frame: &RgbaFrame) {
        let _modal = ModalGuard::enter(&self.bridge);
        let engine = WinRtOcrEngine::new();
        let lang = self.ocr_default_lang().map(str::to_string);
        match engine.recognize(frame, lang.as_deref()) {
            Ok(ocr) => {
                let table = extract_table_from_ocr(&ocr);
                let _ = app_shell::feature_windows::open_table_window(frame, table);
            }
            Err(e) => self.notify_toast("表格识别失败", &e.to_string()),
        }
    }

    fn run_formula_ocr_flow(&mut self, frame: &RgbaFrame) {
        let _modal = ModalGuard::enter(&self.bridge);
        let engine = WinRtOcrEngine::new();
        let lang = self.ocr_default_lang().map(str::to_string);
        match engine.recognize(frame, lang.as_deref()) {
            Ok(ocr) => {
                let formulas = detect_formulas_from_ocr(&ocr);
                let _ = app_shell::feature_windows::open_formula_window(frame, formulas);
            }
            Err(e) => self.notify_toast("公式识别失败", &e.to_string()),
        }
    }

    fn run_document_ocr_flow(&mut self, frame: &RgbaFrame) {
        let _modal = ModalGuard::enter(&self.bridge);
        let engine = WinRtOcrEngine::new();
        let lang = self.ocr_default_lang().map(str::to_string);
        match engine.recognize(frame, lang.as_deref()) {
            Ok(ocr) => {
                let doc = extract_document_from_ocr(&ocr);
                let _ = app_shell::feature_windows::open_document_window(frame, doc);
            }
            Err(e) => self.notify_toast("文档识别失败", &e.to_string()),
        }
    }

    fn run_custom_capture_dialog(&mut self) {
        let last = self.region_history.last();
        let dialog_res = {
            let _modal = ModalGuard::enter(&self.bridge);
            app_shell::feature_windows::open_custom_capture_dialog(&self.config, last)
        };
        if let Ok(result) = dialog_res {
            // `P0-22`: Persist updated presets back to config.toml even if user only edited presets!
            if self.config.screenshot.custom_presets != result.updated_presets {
                self.config.screenshot.custom_presets = result.updated_presets;
                let _ = self.paths.save_config(&self.config);
            }
            if let Some(spec) = result.spec {
                if spec.delay_secs > 0.0 {
                    let _modal = ModalGuard::enter(&self.bridge);
                    if !app_shell::feature_windows::run_delay_countdown_banner(
                        spec.delay_secs.min(60.0),
                        true,
                    ) {
                        return;
                    }
                }
                let rect = if spec.reuse_last_region {
                    last
                } else {
                    let p = spec.pos.unwrap_or_else(|| self.cursor_pos());
                    Some(PhysicalRect::new(p.x, p.y, spec.width, spec.height))
                };
                self.run_interactive_screenshot(
                    ShotAction::Edit,
                    rect.map(CaptureRegion::from_rect),
                );
            }
        }
    }

    fn run_stitch_window_with_initial(&mut self, initial_frames: Vec<(Option<PathBuf>, RgbaFrame)>) {
        let cfg_clone = self.config.clone();
        let outcome = {
            let _modal = ModalGuard::enter(&self.bridge);
            let mut capture_cb = || self.capture_single_interactive_rgba();
            app_shell::feature_windows::open_stitch_window_with_capture(
                initial_frames,
                &cfg_clone,
                Some(&mut capture_cb),
            )
        };
        if let Ok(Some(out)) = outcome {
            let rect = PhysicalRect::new(0, 0, out.result_frame.width, out.result_frame.height);
            self.handle_captured_result(
                out.result_frame.to_bgra(),
                CaptureRegion::from_rect(rect),
                AnnotationScene::default(),
                0,
                None,
                out.action,
                None,
            );
        }
    }

    fn run_long_screenshot(&mut self, rect_opt: Option<PhysicalRect>) {
        let Some(rect) = rect_opt.or_else(|| self.region_history.last()) else {
            self.run_interactive_screenshot(ShotAction::LongShot, None);
            return;
        };
        let _modal = ModalGuard::enter(&self.bridge);
        self.reaper.on_session_start();
        self.update_floating_ball_visibility(true);

        let cfg_clone = self.config.clone();
        let outcome = {
            let cap = self.ensure_capture_session();
            run_interactive_long_screenshot(rect, &cfg_clone, |r| {
                cap.capture_region(r, false).ok()
            })
        };

        self.update_floating_ball_visibility(false);

        if let Some(out) = outcome {
            let action = if out.super_long && out.action == ShotAction::Pin {
                ShotAction::QuickSave
            } else {
                out.action
            };
            if action == ShotAction::Edit {
                self.run_standalone_image_editor(
                    out.stitched,
                    CaptureRegion::from_rect(out.region),
                    AnnotationScene::default(),
                );
            } else {
                self.handle_captured_result(
                    out.stitched,
                    CaptureRegion::from_rect(out.region),
                    AnnotationScene::default(),
                    0,
                    None,
                    action,
                    None,
                );
            }
        }

        let act = self
            .reaper
            .on_session_end(self.pin_manager.active_count(), Instant::now());
        self.execute_reaper_action(act);
    }

    fn start_or_stop_recording(
        &mut self,
        rect_opt: Option<PhysicalRect>,
        mode: RecordingMode,
        _preferred_format: Option<RecordingFormat>,
    ) {
        if is_recording_hud_active() {
            let _ = request_stop_active_recording();
            return;
        }
        let Some(region) = rect_opt.or_else(|| self.region_history.last()) else {
            self.run_interactive_screenshot(ShotAction::GifShot, None);
            return;
        };

        let _modal = ModalGuard::enter(&self.bridge);
        self.reaper.on_session_start();

        let quick_mp4_target = if self.config.save.quick_record.fixed_path_enabled {
            let ctx = self.current_template_context(region.width, region.height);
            Some(resolve_save_path(
                &self.config.save.quick_record.path_template,
                &ctx,
                self.config.save.quick_record.conflict_policy,
            ))
        } else {
            None
        };

        let hud_out = run_interactive_recording_hud(
            region,
            mode,
            &self.config,
            self.paths.recovery_dir.clone(),
            quick_mp4_target,
        );

        match hud_out {
            RecordingHudOutcome::Completed {
                clip,
                mode: used_mode,
                quick_mp4_path,
            } => {
                let direct_mp4 = (used_mode == RecordingMode::QuickDirectMp4)
                    .then(|| {
                        quick_mp4_path
                            .or_else(|| clip.manifest.video_chunk_paths.first().cloned())
                    })
                    .flatten()
                    .filter(|p| {
                        p.extension()
                            .and_then(|s| s.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
                    });
                if let Some(mp4_path) = direct_mp4 {
                    self.post_save_actions(&mp4_path);
                    self.notify_toast("录屏已保存", &mp4_path.to_string_lossy());
                } else if let Ok(Some(out)) =
                    app_shell::feature_windows::open_recording_playback_window(&clip, &self.config)
                {
                    if let Some(p) = out.exported_path {
                        self.notify_toast("录屏已保存", &p.to_string_lossy());
                    }
                }
            }
            RecordingHudOutcome::Discarded => {}
            RecordingHudOutcome::Error(e) => {
                self.notify_toast("录屏失败", &e);
            }
        }

        let act = self
            .reaper
            .on_session_end(self.pin_manager.active_count(), Instant::now());
        self.execute_reaper_action(act);
    }

    // ------------------------------------------------------------------------
    // Clipboard, Explorer Selection -> Pin & Settings Window
    // ------------------------------------------------------------------------

    fn handle_pin_from_clipboard(&mut self) {
        let pos = self.cursor_pos();
        let Some(payload) = read_clipboard_pin_payload(&self.config.pin) else {
            self.notify_toast(TOAST_TITLE_DEFAULT, "未检测到可贴图内容");
            return;
        };
        let created = match payload {
            ClipboardPinPayload::Image(frame) => {
                let rect = PhysicalRect::new(pos.x, pos.y, frame.width, frame.height);
                let rgba = frame.to_rgba();
                match self
                    .pin_manager
                    .create_image_pin(frame, AnnotationScene::default(), rect)
                {
                    Ok(pin_id) => {
                        // `P0-13`: Run local OCR so inline text markup works on clipboard pins too!
                        self.attach_local_ocr_to_pin(pin_id, &rgba);
                        true
                    }
                    Err(_) => false,
                }
            }
            ClipboardPinPayload::Dynamic { path, format } => self
                .pin_manager
                .create_dynamic_pin(path, format, pos)
                .is_ok(),
            ClipboardPinPayload::Color { raw_text, color } => self
                .pin_manager
                .create_color_pin(raw_text, color, pos)
                .is_ok(),
            ClipboardPinPayload::Formula { latex } => {
                self.pin_manager.create_formula_pin(latex, pos).is_ok()
            }
            ClipboardPinPayload::Files(paths) => {
                self.pin_manager.create_file_pin(paths, pos).is_ok()
            }
            ClipboardPinPayload::Text { plain, html } => {
                if self.pin_manager.needs_long_text_confirmation(&plain) {
                    let _modal = ModalGuard::enter(&self.bridge);
                    let msg = format!(
                        "剪贴板文本长度达到 {} 字符（超过 2048 字符），确认要创建文本贴图吗？",
                        plain.chars().count()
                    );
                    let ans = unsafe {
                        MessageBoxW(
                            None,
                            PCWSTR(to_wide(&msg).as_ptr()),
                            PCWSTR(to_wide(TOAST_TITLE_DEFAULT).as_ptr()),
                            MB_YESNO | MB_ICONQUESTION,
                        )
                    };
                    if ans != IDYES {
                        return;
                    }
                }
                self.pin_manager.create_text_pin(plain, html, pos).is_ok()
            }
        };
        if created {
            self.sync_pin_residency();
        }
    }

    fn handle_pin_from_files(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let pos = self.cursor_pos();
        if let Some(payload) = app_shell::clipboard::classify_file_list(&files, &self.config.pin) {
            match payload {
                ClipboardPinPayload::Image(frame) => {
                    let rect = PhysicalRect::new(pos.x, pos.y, frame.width, frame.height);
                    let rgba = frame.to_rgba();
                    if let Ok(pin_id) =
                        self.pin_manager
                            .create_image_pin(frame, AnnotationScene::default(), rect)
                    {
                        // `P0-13` + `P0-18`: WIC-decoded image files also get inline OCR!
                        self.attach_local_ocr_to_pin(pin_id, &rgba);
                    }
                }
                ClipboardPinPayload::Dynamic { path, format } => {
                    let _ = self.pin_manager.create_dynamic_pin(path, format, pos);
                }
                ClipboardPinPayload::Files(paths) => {
                    let _ = self.pin_manager.create_file_pin(paths, pos);
                }
                _ => {}
            }
            self.sync_pin_residency();
        }
    }

    /// Real `PinSelectedExplorerFiles` (`P0-26`):
    /// Saves clipboard, sends `Ctrl+C` to foreground Explorer, reads `CF_HDROP`, restores clipboard,
    /// and pins the selected files!
    fn handle_pin_selected_explorer_files(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        let is_explorer = query_window_process(fg)
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case("explorer.exe"));
        if !is_explorer {
            self.handle_pin_from_clipboard();
            return;
        }
        let snapshot = ClipboardSnapshot::capture();
        let prev_files = read_clipboard_files();
        send_ctrl_c_copy();
        let mut captured_files: Option<Vec<PathBuf>> = None;
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(20));
            if let Some(files) = read_clipboard_files() {
                if Some(&files) != prev_files.as_ref() || !files.is_empty() {
                    captured_files = Some(files);
                    break;
                }
            }
        }
        snapshot.restore();

        if let Some(files) = captured_files {
            self.handle_pin_from_files(files);
        } else {
            self.handle_pin_from_clipboard();
        }
    }

    fn run_settings_window(&mut self, initial_tab_name: Option<&str>) {
        let _modal = ModalGuard::enter(&self.bridge);
        let tab = initial_tab_name.and_then(|s| match s.to_ascii_lowercase().as_str() {
            "system" => Some(SettingsTabId::System),
            "appearance" => Some(SettingsTabId::Appearance),
            "screenshot" => Some(SettingsTabId::Screenshot),
            "pin" => Some(SettingsTabId::Pin),
            "annotation" => Some(SettingsTabId::Annotation),
            "save" => Some(SettingsTabId::Save),
            "mouse" => Some(SettingsTabId::PinMouse),
            "global-mouse" => Some(SettingsTabId::GlobalMouse),
            "shortcuts" => Some(SettingsTabId::ShortcutsActions),
            "builtin-shortcuts" => Some(SettingsTabId::BuiltInShortcuts),
            "script" => Some(SettingsTabId::ScriptReference),
            "sync" | "export" => Some(SettingsTabId::ExportImportSync),
            "performance" => Some(SettingsTabId::Performance),
            _ => None,
        });
        let cfg_clone = self.config.clone();
        let res = app_shell::settings_ui::open_settings_window_modal(cfg_clone, tab, self);
        let mut applied = false;
        if let Ok(Some(updated)) = res {
            // Avoid double-apply if `on_apply_config` already committed the exact same config!
            if updated != self.config {
                self.apply_updated_config(updated);
                applied = true;
            }
        }
        // Restore global hotkeys if the user closed Settings while Key Recorder had suspended them!
        if self.hotkeys_suspended_for_recorder {
            self.hotkeys_suspended_for_recorder = false;
            if !applied {
                let _ = self.hotkeys.reload(&self.config.shortcuts);
                sync_bridge_record_hotkey_ids(&self.bridge, &self.hotkeys);
            }
        }
    }

    fn apply_updated_config(&mut self, updated: AppConfig) {
        let prev = self.config.clone();
        self.config = updated;
        let _ = self.paths.save_config(&self.config);

        enable_win11_dark_menus(!matches!(
            self.config.appearance.theme_mode,
            ThemeMode::Light
        ));
        if let Some(ref mut tray) = self.tray {
            tray.update_style(self.config.appearance.tray_icon_style, DEFAULT_TRAY_TOOLTIP);
        }

        let hk_report = self.hotkeys.reload(&self.config.shortcuts);
        sync_bridge_record_hotkey_ids(&self.bridge, &self.hotkeys);
        if !hk_report.conflicts.is_empty() {
            let summary = format_hotkey_conflicts(&hk_report, &self.config.shortcuts);
            self.notify_toast("快捷键冲突提示", &format!("以下快捷键未能注册：{summary}"));
        }

        // Update Global Mouse Hook cleanly (0 idle hooks if all disabled)
        if !self.hotkeys.disabled {
            if let Some(ref hook) = self.global_mouse {
                if app_shell::global_mouse::has_any_enabled_gesture(&self.config.global_mouse) {
                    hook.update_settings(self.config.global_mouse.clone());
                } else {
                    self.global_mouse = None;
                }
            } else {
                self.global_mouse = GlobalMouseHook::start_if_needed(
                    self.config.global_mouse.clone(),
                    self.hwnd,
                )
                .ok()
                .flatten();
            }
        }

        // Update Floating Ball mode & saved position
        let ball_pos = self
            .config
            .system
            .floating_ball_pos
            .map(|(x, y)| PhysicalPoint::new(x, y))
            .unwrap_or_else(|| PhysicalPoint::new(16, 220));
        if let Some(ref mut fb) = self.floating_ball {
            if self.config.system.floating_bar_mode == FloatingBarMode::Disabled {
                self.floating_ball = None;
            } else {
                fb.set_mode(
                    self.config.system.floating_bar_mode,
                    self.config.system.floating_bar_idle_opacity_percent,
                );
            }
        } else if self.config.system.floating_bar_mode != FloatingBarMode::Disabled {
            self.floating_ball = FloatingBallWindow::create(
                self.hwnd,
                self.config.system.floating_bar_mode,
                self.config.system.floating_bar_idle_opacity_percent,
                ball_pos,
            )
            .ok();
        }

        // Update PinManager (including all 18 `pin_mouse` bindings + `builtin_shortcuts`!), History & Residency
        self.pin_manager.update_input_configs(
            self.config.pin.clone(),
            self.config.pin_mouse.clone(),
            self.config.builtin_shortcuts.clone(),
        );
        self.pin_manager.set_theme_colors(
            self.config.appearance.lock_border_color,
            self.config.appearance.click_through_shadow_color,
        );
        self.shot_history
            .set_limit(self.config.screenshot.history_limit);
        self.reaper.set_profile(
            self.config.performance.residency,
            self.config.performance.trim_working_set_on_idle,
            Instant::now(),
        );

        // Apply Windows shell registry integrations only when changed
        if let Ok(exe) = std::env::current_exe() {
            if prev.system.explorer_context_menu != self.config.system.explorer_context_menu {
                let _ =
                    apply_explorer_context_menu(self.config.system.explorer_context_menu, &exe);
            }
            if prev.system.auto_start != self.config.system.auto_start
                || prev.system.run_as_admin != self.config.system.run_as_admin
            {
                let _ = apply_auto_start(
                    self.config.system.auto_start,
                    self.config.system.run_as_admin,
                    &exe,
                );
            }
            let _ = register_url_scheme(&exe);
        }
        self.sync_timers();
    }

    fn update_floating_ball_visibility(&mut self, capture_active: bool) {
        if let Some(ref mut fb) = self.floating_ball {
            let fs = is_fullscreen_game_active();
            let fg_proc = query_window_process(unsafe { GetForegroundWindow() });
            let fg_ref = fg_proc.as_ref().map(|(n, f)| (n.as_str(), f.as_str()));
            let hide =
                should_auto_hide_floating_bar(&self.config.system, fs, capture_active, fg_ref);
            fb.set_visible(!hide);
        }
    }

    fn eval_script_code(&mut self, code: &str) -> Result<String, String> {
        let mut engine = self
            .script_engine
            .take()
            .unwrap_or_else(app_shell::script_engine::ScriptEngine::new);
        let res = engine.eval(code, self);
        self.script_engine = Some(engine);
        res.map(|v| v.to_display_string()).map_err(|e| e.to_string())
    }

    fn eval_script_file(&mut self, path: &Path) -> Result<String, String> {
        let mut engine = self
            .script_engine
            .take()
            .unwrap_or_else(app_shell::script_engine::ScriptEngine::new);
        let res = engine.eval_file(path, self);
        self.script_engine = Some(engine);
        res.map(|v| v.to_display_string()).map_err(|e| e.to_string())
    }

    fn cursor_pos(&self) -> PhysicalPoint {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        PhysicalPoint::new(pt.x, pt.y)
    }

    fn resolve_special_rect(&self, sp: SpecialRect) -> PhysicalRect {
        match sp {
            SpecialRect::LastShotRect => self.region_history.last().unwrap_or_default(),
            SpecialRect::AllScreen => enumerate_virtual_desktop()
                .map(|d| d.bounds)
                .unwrap_or_default(),
            SpecialRect::ScreenUnderMouse => {
                let pt = self.cursor_pos();
                enumerate_virtual_desktop()
                    .ok()
                    .and_then(|d| {
                        d.monitor_at_point(pt)
                            .or_else(|| d.primary_monitor())
                            .map(|m| m.bounds)
                    })
                    .unwrap_or_default()
            }
            SpecialRect::ActiveWindow => {
                let fg = unsafe { GetForegroundWindow() };
                window_rect_of(fg).unwrap_or_default()
            }
            SpecialRect::WindowUnderMouse => {
                let pt = self.cursor_pos();
                resolve_top_level_window_at(pt)
                    .and_then(window_rect_of)
                    .unwrap_or_default()
            }
        }
    }

    // ------------------------------------------------------------------------
    // Tray, Pin Events & Timer Handlers
    // ------------------------------------------------------------------------

    fn on_tray_message(&mut self, event: u32) {
        match event {
            NIN_BALLOONUSERCLICK => {
                // `P0-26`: Honor `SaveNotifyClickAction` when clicking a quick-save notification!
                if let Some(path) = self.last_quick_saved_path.clone() {
                    match self.config.save.quick_save.notification_click_action {
                        SaveNotifyClickAction::RevealInExplorer => {
                            let _ = Command::new("explorer.exe")
                                .arg(format!("/select,{}", path.display()))
                                .spawn();
                        }
                        SaveNotifyClickAction::CopyFile => {
                            let _ = write_files_to_clipboard(&[path]);
                        }
                        SaveNotifyClickAction::CopyPath => {
                            let _ = write_text_to_clipboard(&path.to_string_lossy(), None);
                        }
                    }
                }
            }
            WM_LBUTTONUP => {
                if self.config.system.tray_double_click != TrayClickAction::None {
                    // Debounce single-click so double-click isn't hijacked by modal screenshot!
                    let dbl_ms = unsafe { GetDoubleClickTime() }.clamp(180, 600);
                    unsafe {
                        let _ = SetTimer(Some(self.hwnd), TIMER_TRAY_CLICK_ID, dbl_ms, None);
                    }
                    self.tray_click_timer_armed = true;
                } else if let Some(cmd) = tray_click_to_command(self.config.system.tray_left_click)
                {
                    self.dispatch(cmd);
                }
            }
            WM_LBUTTONDBLCLK => {
                if self.tray_click_timer_armed {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_TRAY_CLICK_ID);
                    }
                    self.tray_click_timer_armed = false;
                }
                if let Some(cmd) = tray_click_to_command(self.config.system.tray_double_click) {
                    self.dispatch(cmd);
                }
            }
            WM_MBUTTONUP => {
                if let Some(cmd) = tray_click_to_command(self.config.system.tray_middle_click) {
                    self.dispatch(cmd);
                }
            }
            WM_RBUTTONUP => {
                let (ws_kb, _) = query_process_memory_kb();
                let groups = self
                    .pin_manager
                    .groups()
                    .iter()
                    .map(|g| {
                        let st = self.pin_manager.group_stats(g.id);
                        (
                            g.clone(),
                            st.map_or(0, |s| s.unclosed_count),
                            st.map_or(0, |s| s.total_count),
                        )
                    })
                    .collect();
                let state = TrayMenuState {
                    groups,
                    active_group_id: self.pin_manager.active_group_id(),
                    hotkeys_disabled: self.hotkeys.disabled,
                    floating_ball_visible: self
                        .floating_ball
                        .as_ref()
                        .is_some_and(FloatingBallWindow::is_visible),
                    all_pins_hidden: self.all_pins_hidden_cache,
                    memory_ws_mb: ws_kb as f32 / 1024.0,
                    shortcuts: self.config.shortcuts.clone(),
                };
                let choice = {
                    let _modal = ModalGuard::enter(&self.bridge);
                    self.tray
                        .as_ref()
                        .and_then(|t| t.show_context_menu(&state))
                };
                if let Some(act) = choice {
                    match act {
                        TrayMenuAction::Command(c) => self.dispatch(c),
                        TrayMenuAction::RunCustomScript(code) => {
                            if let Err(err) = self.eval_script_code(&code) {
                                self.notify_toast("自定义动作执行失败", &err);
                            }
                        }
                        TrayMenuAction::SwitchToGroup(gid) => {
                            let _ = self.pin_manager.switch_to_group(gid);
                        }
                        TrayMenuAction::ToggleFloatingBall => {
                            let next =
                                if self.config.system.floating_bar_mode == FloatingBarMode::Disabled
                                {
                                    FloatingBarMode::FloatingBall
                                } else {
                                    FloatingBarMode::Disabled
                                };
                            self.config.system.floating_bar_mode = next;
                            if next == FloatingBarMode::Disabled {
                                self.floating_ball = None;
                            } else if let Some(ref mut fb) = self.floating_ball {
                                fb.set_mode(
                                    next,
                                    self.config.system.floating_bar_idle_opacity_percent,
                                );
                            } else {
                                let pos = self
                                    .config
                                    .system
                                    .floating_ball_pos
                                    .map(|(x, y)| PhysicalPoint::new(x, y))
                                    .unwrap_or_else(|| PhysicalPoint::new(16, 220));
                                self.floating_ball = FloatingBallWindow::create(
                                    self.hwnd,
                                    next,
                                    self.config.system.floating_bar_idle_opacity_percent,
                                    pos,
                                )
                                .ok();
                            }
                            let _ = self.paths.save_config(&self.config);
                            self.sync_timers();
                        }
                        TrayMenuAction::ClearScreenshotHistory => {
                            self.shot_history.clear();
                            self.notify_toast(TOAST_TITLE_DEFAULT, "已清除截图历史");
                        }
                        TrayMenuAction::ClearRegionHistory => {
                            self.region_history.clear();
                            self.notify_toast(TOAST_TITLE_DEFAULT, "已清除选区历史");
                        }
                        TrayMenuAction::ClearPinHistory => {
                            let mut clear_cfg = self.config.pin.clone();
                            clear_cfg.history_limit_per_group = 0;
                            self.pin_manager.update_settings(clear_cfg);
                            self.pin_manager.update_settings(self.config.pin.clone());
                            self.notify_toast(TOAST_TITLE_DEFAULT, "已清除贴图历史");
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn process_pin_events(&mut self) {
        for _ in 0..8 {
            let events = self.pin_manager.take_events();
            if events.is_empty() {
                break;
            }
            for ev in events {
                match ev {
                    PinEvent::CopyPlainText { text, .. } => {
                        if write_text_to_clipboard(&text, None).is_ok() {
                            self.notify_toast(TOAST_TITLE_DEFAULT, "已复制到剪贴板");
                        }
                    }
                    PinEvent::CopyHtml { html, .. } => {
                        let plain = pin_manager::strip_html_to_plain(&html);
                        if write_text_to_clipboard(&plain, Some(&html)).is_ok() {
                            self.notify_toast(TOAST_TITLE_DEFAULT, "已复制 HTML 到剪贴板");
                        }
                    }
                    PinEvent::CopyFiles(paths) => {
                        if write_files_to_clipboard(&paths).is_ok() {
                            self.notify_toast(
                                TOAST_TITLE_DEFAULT,
                                &format!("已复制 {} 个文件到剪贴板", paths.len()),
                            );
                        }
                    }
                    PinEvent::CopyImage(id) => {
                        if let Some(bgra) = self
                            .pin_manager
                            .export_image_frame(id)
                            .or_else(|| self.pin_manager.render_pin_content_clean(id))
                        {
                            let rgba = bgra.to_rgba();
                            if write_image_to_clipboard(
                                &rgba,
                                self.config.system.clipboard_copy_file_mode,
                                self.config.screenshot.hdpi_copy_downscale_percent,
                                &self.paths.temp_dir,
                            )
                            .is_ok()
                            {
                                self.notify_toast(TOAST_TITLE_DEFAULT, "已复制到剪贴板");
                            }
                        }
                    }
                    PinEvent::RequestSave { id, quick } => {
                        self.save_pin_image(id, quick);
                    }
                    PinEvent::RequestPrint(id) => {
                        if let Some(bgra) = self
                            .pin_manager
                            .render_pin_content_clean(id)
                            .or_else(|| self.pin_manager.render_pin_surface(id))
                        {
                            self.print_rgba_frame(&bgra.to_rgba());
                        }
                    }
                    PinEvent::RequestOcr(id) => {
                        if let Some(bgra) = self
                            .pin_manager
                            .render_pin_content_clean(id)
                            .or_else(|| self.pin_manager.render_pin_surface(id))
                        {
                            self.run_ocr_flow(&bgra.to_rgba());
                        }
                    }
                    PinEvent::RequestTranslate(id) => {
                        self.handle_pin_context_action(id, PinContextAction::Translate);
                    }
                    PinEvent::RequestDocOcr(id) => {
                        if let Some(bgra) = self
                            .pin_manager
                            .render_pin_content_clean(id)
                            .or_else(|| self.pin_manager.render_pin_surface(id))
                        {
                            self.run_document_ocr_flow(&bgra.to_rgba());
                        }
                    }
                    PinEvent::RequestTableOcr(id) => {
                        if let Some(bgra) = self
                            .pin_manager
                            .render_pin_content_clean(id)
                            .or_else(|| self.pin_manager.render_pin_surface(id))
                        {
                            self.run_table_ocr_flow(&bgra.to_rgba());
                        }
                    }
                    PinEvent::RequestFormulaOcr(id) => {
                        if let Some(bgra) = self
                            .pin_manager
                            .render_pin_content_clean(id)
                            .or_else(|| self.pin_manager.render_pin_surface(id))
                        {
                            self.run_formula_ocr_flow(&bgra.to_rgba());
                        }
                    }
                    PinEvent::RequestQrScan(id) => {
                        self.handle_pin_context_action(id, PinContextAction::QrCode);
                    }
                    PinEvent::RequestStitch(ids) => {
                        let mut frames = Vec::new();
                        for pid in ids {
                            if let Some(bgra) = self
                                .pin_manager
                                .render_pin_content_clean(pid)
                                .or_else(|| self.pin_manager.render_pin_surface(pid))
                            {
                                frames.push((None, bgra.to_rgba()));
                            }
                        }
                        self.run_stitch_window_with_initial(frames);
                    }
                    PinEvent::RequestOpenSettings => {
                        self.run_settings_window(None);
                    }
                    PinEvent::RequestRename { id, current_title } => {
                        let _modal = ModalGuard::enter(&self.bridge);
                        if let Some(next_title) =
                            prompt_pin_rename_dialog(self.hwnd, current_title.as_deref())
                        {
                            self.pin_manager.rename_pin(id, next_title);
                        }
                    }
                    PinEvent::RequestTitleEdit(id) => {
                        let current = self
                            .pin_manager
                            .pin_state(id)
                            .and_then(|s| s.title.clone());
                        let _modal = ModalGuard::enter(&self.bridge);
                        if let Some(next_title) =
                            prompt_pin_rename_dialog(self.hwnd, current.as_deref())
                        {
                            self.pin_manager.rename_pin(id, next_title);
                        }
                    }
                    PinEvent::RequestConfirmClose {
                        ids,
                        destroy,
                        trigger: _,
                    } => {
                        let _modal = ModalGuard::enter(&self.bridge);
                        let verb = if destroy { "永久销毁" } else { "关闭" };
                        let msg = format!("确认要{verb}选中的 {} 张贴图吗？", ids.len());
                        let ans = unsafe {
                            MessageBoxW(
                                None,
                                PCWSTR(to_wide(&msg).as_ptr()),
                                PCWSTR(to_wide(TOAST_TITLE_DEFAULT).as_ptr()),
                                MB_YESNO | MB_ICONQUESTION,
                            )
                        };
                        if ans == IDYES {
                            self.pin_manager.confirm_close_pins(&ids, destroy);
                            self.sync_pin_residency();
                        }
                    }
                    PinEvent::RequestDragOut(id) => {
                        if let Some(bgra) = self
                            .pin_manager
                            .export_image_frame(id)
                            .or_else(|| self.pin_manager.render_pin_content_clean(id))
                        {
                            let _ = std::fs::create_dir_all(&self.paths.temp_dir);
                            let out = self
                                .paths
                                .temp_dir
                                .join(format!("SwiftPin_Drag_{id}_{}.png", uuid::Uuid::now_v7()));
                            if export_image_to_file(
                                &out,
                                &bgra.to_rgba(),
                                None,
                                &ExportOptions::default(),
                            )
                            .is_ok()
                            {
                                let _ = write_files_to_clipboard(&[out]);
                                self.notify_toast(
                                    TOAST_TITLE_DEFAULT,
                                    "已将贴图文件写入剪贴板（可直接 Ctrl+V 粘贴到外部应用）",
                                );
                            }
                        }
                    }
                    PinEvent::RequestPasteReplace(id) => {
                        match self.config.pin.replace_policy {
                            core_types::config::ReplacePinPolicy::CloseOriginal => {
                                let _ = self.pin_manager.close_pin(id);
                            }
                            core_types::config::ReplacePinPolicy::DestroyOriginal => {
                                let _ = self.pin_manager.destroy_pin(id);
                            }
                            core_types::config::ReplacePinPolicy::KeepOriginal => {}
                        }
                        self.handle_pin_from_clipboard();
                    }
                    PinEvent::RequestMoveToNewGroup(id) => {
                        let n = self.pin_manager.groups().len() + 1;
                        let gid = self
                            .pin_manager
                            .create_group(format!("分组 {n}"), core_types::RgbaColor::BRAND_BLUE);
                        let targets = self.pin_manager.selected_pins().to_vec();
                        if targets.contains(&id) {
                            self.pin_manager.move_pins_to_group(&targets, gid);
                        } else {
                            self.pin_manager.move_pins_to_group(&[id], gid);
                        }
                    }
                    PinEvent::RequestAnnotationEditor(id) => {
                        self.edit_pin_annotations(id);
                    }
                    PinEvent::RequestContextMenu { id, screen_pos } => {
                        let external = {
                            let _modal = ModalGuard::enter(&self.bridge);
                            self.pin_manager.show_context_menu_at(id, screen_pos)
                        };
                        if let Some(ext) = external {
                            self.handle_pin_context_action(id, ext);
                        }
                    }
                    PinEvent::FrozenLiveWindowToImage { .. }
                    | PinEvent::ShakeToggledOthers { .. } => {}
                }
            }
        }
    }

    fn save_pin_image(&mut self, id: core_types::PinId, quick: bool) {
        let raw_opt = self.pin_manager.raw_image_frame(id);
        let clean_opt = self
            .pin_manager
            .export_image_frame(id)
            .or_else(|| self.pin_manager.render_pin_content_clean(id))
            .or_else(|| self.pin_manager.render_pin_surface(id));
        let Some(clean_bgra) = clean_opt else {
            return;
        };
        let composited = clean_bgra.to_rgba();
        let (raw_rgba, scene_opt) = match raw_opt {
            Some((raw_b, sc, _)) => (raw_b.to_rgba(), Some(sc)),
            None => (composited.clone(), None),
        };
        let ctx = self.current_template_context(composited.width, composited.height);
        if quick {
            let path = resolve_save_path(
                &self.config.save.quick_save.path_template,
                &ctx,
                self.config.save.quick_save.conflict_policy,
            );
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let fmt = format_from_path(&path).unwrap_or(ExportFormat::Png);
            let opts = ExportOptions {
                format: fmt,
                quality: self.config.save.image_quality,
                write_exif: self.config.save.write_exif,
                ..ExportOptions::default()
            };
            let empty_scene = AnnotationScene::default();
            if export_clean_no_double_composite(
                &path,
                &raw_rgba,
                &composited,
                scene_opt.as_ref().unwrap_or(&empty_scene),
                &opts,
            )
            .is_ok()
            {
                self.last_quick_saved_path = Some(path.clone());
                self.post_save_actions(&path);
                if self.config.save.quick_save.show_notification {
                    self.notify_toast("已快速保存贴图", &path.to_string_lossy());
                }
            }
        } else {
            self.run_save_flow(&raw_rgba, &composited, scene_opt.as_ref(), 0, None, &ctx);
        }
    }

    fn handle_pin_context_action(&mut self, id: core_types::PinId, action: PinContextAction) {
        match action {
            PinContextAction::SaveAs => self.save_pin_image(id, false),
            PinContextAction::QuickSave => self.save_pin_image(id, true),
            PinContextAction::Print => {
                if let Some(bgra) = self
                    .pin_manager
                    .render_pin_content_clean(id)
                    .or_else(|| self.pin_manager.render_pin_surface(id))
                {
                    self.print_rgba_frame(&bgra.to_rgba());
                }
            }
            PinContextAction::CopyOriginalImage => {
                let original = self
                    .pin_manager
                    .raw_base_frame(id)
                    .map(|b| b.to_rgba())
                    .or_else(|| self.pin_manager.render_pin_content_clean(id).map(|b| b.to_rgba()));
                if let Some(rgba) = original {
                    if write_image_to_clipboard(
                        &rgba,
                        self.config.system.clipboard_copy_file_mode,
                        self.config.screenshot.hdpi_copy_downscale_percent,
                        &self.paths.temp_dir,
                    )
                    .is_ok()
                    {
                        self.notify_toast(TOAST_TITLE_DEFAULT, "已复制原始图像到剪贴板");
                    }
                }
            }
            PinContextAction::Ocr => {
                if let Some(bgra) = self
                    .pin_manager
                    .render_pin_content_clean(id)
                    .or_else(|| self.pin_manager.render_pin_surface(id))
                {
                    self.run_ocr_flow(&bgra.to_rgba());
                }
            }
            PinContextAction::Translate => {
                let text_opt = self.pin_manager.pin_state(id).and_then(|s| match &s.content {
                    core_types::PinContent::Text { plain_text, .. } => Some(plain_text.clone()),
                    _ => None,
                });
                if let Some(plain_text) = text_opt {
                    let _modal = ModalGuard::enter(&self.bridge);
                    let backend = ConfigurableTranslateBackend::new(
                        self.config.system.translation.provider.clone(),
                    )
                    .with_proxy(self.config.system.proxy.clone());
                    let req = TranslationRequest {
                        source_text: Some(plain_text),
                        source_lang: None,
                        target_lang: self.config.system.translation.target_lang.clone(),
                        fallback_lang: self
                            .config
                            .system
                            .translation
                            .enable_fallback_lang
                            .then(|| self.config.system.translation.fallback_lang.clone()),
                        mode: core_types::TranslationMode::ImageToText,
                    };
                    let initial = backend.translate_text(&req).ok();
                    if let Some(bgra) = self.pin_manager.render_pin_content_clean(id) {
                        let rgba = bgra.to_rgba();
                        if let Ok(out) = app_shell::feature_windows::open_translation_window(
                            &rgba,
                            initial.clone(),
                            &self.config,
                        ) {
                            if let Some(t) = out.translated_text {
                                let _ = write_text_to_clipboard(&t, None);
                            }
                            return;
                        }
                    }
                    if let Some(res) = initial {
                        let _ = write_text_to_clipboard(&res.translated_text, None);
                        self.notify_toast("已复制译文", &res.translated_text);
                    }
                } else if let Some(bgra) = self
                    .pin_manager
                    .render_pin_content_clean(id)
                    .or_else(|| self.pin_manager.render_pin_surface(id))
                {
                    self.run_translate_flow(&bgra.to_rgba());
                }
            }
            PinContextAction::TableOcr => {
                if let Some(bgra) = self.pin_manager.render_pin_content_clean(id) {
                    self.run_table_ocr_flow(&bgra.to_rgba());
                }
            }
            PinContextAction::FormulaOcr => {
                if let Some(bgra) = self.pin_manager.render_pin_content_clean(id) {
                    self.run_formula_ocr_flow(&bgra.to_rgba());
                }
            }
            PinContextAction::DocOcr => {
                if let Some(bgra) = self.pin_manager.render_pin_content_clean(id) {
                    self.run_document_ocr_flow(&bgra.to_rgba());
                }
            }
            PinContextAction::QrCode => {
                if let Some(bgra) = self.pin_manager.render_pin_content_clean(id) {
                    let rgba = bgra.to_rgba();
                    let codes = scan_barcodes(&rgba, true);
                    if let Some(first) = codes.first() {
                        let _ = write_text_to_clipboard(&first.payload, None);
                        self.notify_toast("二维码 / 条码已复制", &first.payload);
                    } else {
                        self.notify_toast(TOAST_TITLE_DEFAULT, "未检测到二维码或条形码");
                    }
                }
            }
            PinContextAction::Stitch => {
                let mut frames = Vec::new();
                let mut ids = self.pin_manager.selected_pins().to_vec();
                if !ids.contains(&id) {
                    ids.push(id);
                }
                for pid in ids {
                    if let Some(bgra) = self.pin_manager.render_pin_content_clean(pid) {
                        frames.push((None, bgra.to_rgba()));
                    }
                }
                self.run_stitch_window_with_initial(frames);
            }
            PinContextAction::Rename => {
                let current = self.pin_manager.pin_state(id).and_then(|s| s.title.clone());
                let _modal = ModalGuard::enter(&self.bridge);
                if let Some(next_title) =
                    prompt_pin_rename_dialog(self.hwnd, current.as_deref())
                {
                    self.pin_manager.rename_pin(id, next_title);
                }
            }
            PinContextAction::FormulaSaveSvg => {
                if let Some(svg) = self.pin_manager.export_formula_pin_svg(id) {
                    let _modal = ModalGuard::enter(&self.bridge);
                    let default_name = format!("SwiftPin_Formula_{id}.svg");
                    if let Some(path) = browse_save_svg_dialog(self.hwnd, &default_name) {
                        if let Some(parent) = path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        match std::fs::write(&path, svg.as_bytes()) {
                            Ok(()) => {
                                self.post_save_actions(&path);
                                self.notify_toast("已保存 SVG 公式", &path.to_string_lossy());
                            }
                            Err(e) => {
                                self.notify_toast("保存 SVG 失败", &e.to_string());
                            }
                        }
                    }
                }
            }
            PinContextAction::FormulaOpenWord => {
                let latex = self.pin_manager.pin_state(id).and_then(|s| match &s.content {
                    core_types::PinContent::Formula { latex, .. } => Some(latex.clone()),
                    _ => None,
                });
                if let Some(latex) = latex {
                    let item = FormulaItem {
                        id,
                        latex,
                        bounds: RectF::default(),
                        confidence: 1.0,
                    };
                    match export_formula_docx_bytes(&[item]) {
                        Ok(bytes) => {
                            let _ = std::fs::create_dir_all(&self.paths.temp_dir);
                            let out_path = self
                                .paths
                                .temp_dir
                                .join(format!("SwiftPin_Formula_{}.docx", uuid::Uuid::now_v7()));
                            match std::fs::write(&out_path, bytes) {
                                Ok(()) => {
                                    let _ = Command::new("cmd")
                                        .args(["/C", "start", "", &out_path.to_string_lossy()])
                                        .spawn();
                                    self.notify_toast(
                                        TOAST_TITLE_DEFAULT,
                                        "已在 Word 中打开公式文档",
                                    );
                                }
                                Err(e) => {
                                    self.notify_toast("写入公式文档失败", &e.to_string());
                                }
                            }
                        }
                        Err(e) => {
                            self.notify_toast("导出公式 Word 文档失败", &e.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// `P0-16`: In-place pin annotation editing using clean un-chromed `raw_image_frame` + `update_pin_scene`!
    fn edit_pin_annotations(&mut self, id: core_types::PinId) {
        let Some((raw_bgra, existing_scene, pin_rect)) = self.pin_manager.raw_image_frame(id)
        else {
            return;
        };
        let _modal = ModalGuard::enter(&self.bridge);
        let pin_bounds = PhysicalRect::new(pin_rect.x, pin_rect.y, raw_bgra.width, raw_bgra.height);
        let mon = core_types::MonitorInfo {
            id: 1,
            device_name: "SwiftPinPinEdit".into(),
            adapter_index: 0,
            output_index: 0,
            bounds: pin_bounds,
            work_area: pin_bounds,
            dpi_x: (raw_bgra.dpi_scale.max(1.0) * 96.0).round() as u32,
            dpi_y: (raw_bgra.dpi_scale.max(1.0) * 96.0).round() as u32,
            is_primary: true,
            is_hdr: false,
            refresh_hz: 60,
        };
        let desktop = core_types::VirtualDesktop::from_monitors(vec![mon.clone()]);
        let frames = vec![(mon, raw_bgra)];

        self.reaper.on_session_start();
        let mut overlay = CaptureOverlay::new(&self.config);
        let element_padding = self.config.screenshot.element_margin;
        let cap_mode = self.config.screenshot.capture_engine;
        let hdr = self.config.screenshot.hdr_filter;
        let cap_session = self
            .capture_session
            .get_or_insert_with(|| CaptureSession::new(cap_mode, hdr));
        let mut host = ShellOverlayHost {
            capture_session: cap_session,
            ui_detector: &mut self.ui_detector,
            shot_history: &self.shot_history,
            region_history: &self.region_history,
            element_padding,
        };
        let outcome = overlay
            .run_modal_with_host(
                &mut self.gpu_ctx,
                &desktop,
                &frames,
                Some(CaptureRegion::from_rect(pin_bounds)),
                Some(existing_scene),
                &mut host,
            )
            .ok()
            .flatten();

        if let Some(out) = outcome {
            if let Some(picked) = out.picked_color {
                let _ = write_text_to_clipboard(&picked, None);
                self.notify_toast("已复制颜色值", &picked);
            } else {
                // Updates `PinContent::Image.scene` IN-PLACE preserving opacity, lock, topmost,
                // group, title, transforms, OCR results, and text markups!
                let _ = self.pin_manager.update_pin_scene(id, out.scene);
            }
        }
        let act = self
            .reaper
            .on_session_end(self.pin_manager.active_count(), Instant::now());
        self.execute_reaper_action(act);
    }

    fn on_timer(&mut self, timer_id: usize) {
        match timer_id {
            TIMER_REAPER_ID => {
                let act = self.reaper.tick(Instant::now());
                self.execute_reaper_action(act);
            }
            TIMER_PIN_TICK_ID => {
                // `P0-17`: NEVER double-tick dynamic GIFs/LiveWindows here — each NativePinWindow
                // ticks its own pin cleanly; here we only pump owned pin HWNDs, update click-through
                // mini strip hover, and drain `PinEvent`s!
                self.pin_manager.pump_native_messages();
                self.process_pin_events();
                if self.pin_manager.active_count() == 0 {
                    self.sync_pin_residency();
                }
            }
            TIMER_HOUSEKEEPING_ID => {
                // 1. Dynamic floating ball auto-hide in fullscreen games / ignored apps (`P0-25`)
                if self.floating_ball.is_some() {
                    self.update_floating_ball_visibility(false);
                }
                // 2. Periodic `auto_sync` timer (`P1-25`)
                if self.config.sync.auto_sync {
                    let interval_secs = (self.config.sync.sync_interval_mins.max(1) as u64) * 60;
                    if self.last_auto_sync_at.elapsed() >= Duration::from_secs(interval_secs) {
                        self.last_auto_sync_at = Instant::now();
                        if app_shell::sync::run_cloud_sync(
                            &mut self.config,
                            &self.paths.sync_state_file,
                        )
                        .is_ok()
                        {
                            let _ = self.paths.save_config(&self.config);
                        }
                    }
                }
            }
            TIMER_TRAY_CLICK_ID => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_TRAY_CLICK_ID);
                }
                self.tray_click_timer_armed = false;
                if let Some(cmd) = tray_click_to_command(self.config.system.tray_left_click) {
                    self.dispatch(cmd);
                }
            }
            _ => {}
        }
    }
}

impl SettingsHost for AppController {
    fn on_apply_config(&mut self, config: AppConfig) {
        self.apply_updated_config(config);
    }

    fn on_test_script(&mut self, code: &str) -> Result<String, String> {
        self.eval_script_code(code)
    }

    fn on_export_conf(&mut self, path: &Path) -> Result<PortableExportReport, SyncError> {
        app_shell::sync::export_portable_conf(&self.config, path)
    }

    fn on_import_conf(&mut self, path: &Path) -> Result<PortableImportReport, SyncError> {
        let rep = app_shell::sync::import_portable_conf(&mut self.config, path)?;
        let _ = self.paths.save_config(&self.config);
        Ok(rep)
    }

    fn on_sync_now(&mut self) -> Result<SyncReport, SyncError> {
        let rep = app_shell::sync::run_cloud_sync(&mut self.config, &self.paths.sync_state_file)?;
        let _ = self.paths.save_config(&self.config);
        self.last_auto_sync_at = Instant::now();
        Ok(rep)
    }

    fn on_probe_hw_encoders(&mut self) -> Vec<String> {
        probe_hardware_h264_encoders()
    }

    fn on_query_memory_kb(&mut self) -> (usize, usize) {
        query_process_memory_kb()
    }

    fn on_check_prtsc_status(&mut self) -> (bool, String) {
        describe_prtsc_status(
            self.config.shortcuts.intercept_print_screen,
            self.hotkeys.is_ll_fallback_active(),
        )
    }

    fn on_toggle_prtsc_snipping(
        &mut self,
        enable_windows_snipping: bool,
    ) -> Result<String, String> {
        set_win11_prtsc_snipping_enabled(enable_windows_snipping)?;
        let _ = self.hotkeys.reload(&self.config.shortcuts);
        sync_bridge_record_hotkey_ids(&self.bridge, &self.hotkeys);
        let (_, desc) = describe_prtsc_status(
            self.config.shortcuts.intercept_print_screen,
            self.hotkeys.is_ll_fallback_active(),
        );
        Ok(desc)
    }

    fn on_test_translate(&mut self, settings: &TranslationSystemSettings) -> Result<String, String> {
        let backend = ConfigurableTranslateBackend::new(settings.provider.clone())
            .with_proxy(self.config.system.proxy.clone());
        let req = TranslationRequest {
            source_text: Some("Hello SwiftPin, fast screenshot and pin tool.".into()),
            source_lang: Some("en".into()),
            target_lang: settings.target_lang.clone(),
            fallback_lang: settings
                .enable_fallback_lang
                .then(|| settings.fallback_lang.clone()),
            mode: core_types::TranslationMode::ImageToText,
        };
        backend
            .translate_text(&req)
            .map(|r| format!("连接成功：{}", r.translated_text))
            .map_err(|e| format!("翻译测试失败：{e}"))
    }

    fn on_hotkey_recording_changed(&mut self, recording: bool) {
        if recording {
            self.hotkeys_suspended_for_recorder = true;
            self.hotkeys.unregister_all();
            sync_bridge_record_hotkey_ids(&self.bridge, &self.hotkeys);
        } else {
            self.hotkeys_suspended_for_recorder = false;
            let _ = self.hotkeys.reload(&self.config.shortcuts);
            sync_bridge_record_hotkey_ids(&self.bridge, &self.hotkeys);
        }
    }
}

impl ScriptHost for AppController {
    fn get_cursor_pos(&mut self) -> PhysicalPoint {
        self.cursor_pos()
    }
    fn get_special_rect(&mut self, sp: SpecialRect) -> PhysicalRect {
        self.resolve_special_rect(sp)
    }
    fn set_screenshot_rect(&mut self, rect: PhysicalRect) {
        self.last_overlay_rect = Some(rect);
    }
    fn set_screenshot_aspect_ratio(&mut self, ratio: f64) {
        self.pending_aspect_ratio = (ratio > 0.0 && ratio.is_finite()).then_some(ratio);
    }
    fn switch_screenshot_mode(&mut self) {
        self.pending_capture_mode = match self.pending_capture_mode {
            CaptureShapeMode::Rectangle => CaptureShapeMode::Freehand,
            CaptureShapeMode::Freehand => CaptureShapeMode::Polyline { corner_radius: 5 },
            CaptureShapeMode::Polyline { .. } => CaptureShapeMode::MultiWindow,
            CaptureShapeMode::MultiWindow => CaptureShapeMode::Rectangle,
        };
    }
    fn screen_shot(&mut self, action: ShotAction) {
        self.dispatch(AppCommand::StartScreenshot {
            post_action: action,
        });
    }
    fn open_custom_screenshot(&mut self) {
        self.dispatch(AppCommand::OpenCustomScreenshotDialog);
    }
    fn direct_screenshot(
        &mut self,
        rect: PhysicalRect,
        action: ShotAction,
        save_path: Option<PathBuf>,
    ) {
        self.dispatch(AppCommand::DirectScreenshotRect {
            rect,
            post_action: action,
            save_path,
        });
    }
    fn direct_screenshot_special(&mut self, sp: SpecialRect, action: ShotAction) {
        self.dispatch(AppCommand::DirectScreenshotSpecial {
            special: sp,
            post_action: action,
        });
    }
    fn delay_screenshot(
        &mut self,
        secs: f32,
        rect: Option<PhysicalRect>,
        _radius: Option<u8>,
        ratio: Option<f64>,
        show_tips: bool,
    ) {
        if let Some(r) = ratio {
            self.set_screenshot_aspect_ratio(r);
        }
        self.dispatch(AppCommand::DelayedScreenshot {
            delay_secs: secs,
            rect,
            show_countdown: show_tips,
        });
    }
    fn long_screenshot(&mut self, rect: Option<PhysicalRect>, _auto_open_widget: bool) {
        self.dispatch(AppCommand::StartLongScreenshot { rect });
    }
    fn gif_screenshot(&mut self, rect: Option<PhysicalRect>, _auto_open_widget: bool) {
        self.dispatch(AppCommand::StartRecording {
            rect,
            mode: RecordingMode::Normal,
            preferred_format: Some(RecordingFormat::Gif),
        });
    }
    fn gif_shot_pause(&mut self) {
        self.dispatch(AppCommand::ToggleRecordingPause);
    }
    fn has_long_shot_widget(&mut self) -> bool {
        is_long_shot_active()
    }
    fn pin_from_clipboard(&mut self) {
        self.dispatch(AppCommand::PinFromClipboard);
    }
    fn pin_from_files(&mut self, files: Vec<PathBuf>) {
        self.dispatch(AppCommand::PinFromFiles(files));
    }
    fn pin_selected_file(&mut self) {
        self.dispatch(AppCommand::PinSelectedExplorerFiles);
    }
    fn restore_last_closed_pin(&mut self) {
        self.dispatch(AppCommand::RestoreLastClosedPin);
    }
    fn close_all_pins(&mut self) {
        self.dispatch(AppCommand::CloseAllPins);
    }
    fn destroy_all_pins(&mut self) {
        self.dispatch(AppCommand::DestroyAllPins);
    }
    fn hide_or_show_all_pins(&mut self) {
        self.dispatch(AppCommand::ToggleHideAllPins);
    }
    fn is_all_pins_hidden(&mut self) -> bool {
        self.all_pins_hidden_cache
    }
    fn hide_or_show_pins_except_selected(&mut self) {
        self.dispatch(AppCommand::ToggleHidePinsExceptSelected);
    }
    fn switch_pin_group(&mut self) {
        self.dispatch(AppCommand::SwitchPinGroup);
    }
    fn trigger_mouse_penetration(&mut self) {
        self.dispatch(AppCommand::ToggleClickThrough(None));
    }
    fn set_all_pins_roi_mode(&mut self, enabled: bool) {
        self.dispatch(AppCommand::SetAllPinsThumbnailMode(enabled));
    }
    fn save_all_pin_images(&mut self, folder: Option<PathBuf>) {
        self.dispatch(AppCommand::SaveAllPinImages { target_dir: folder });
    }
    fn translate_clipboard(&mut self) {
        self.dispatch(AppCommand::TranslateClipboard);
    }
    fn set_disable_shortcuts(&mut self, disabled: bool) {
        self.dispatch(AppCommand::ToggleDisableHotkeys(Some(disabled)));
    }
    fn is_disable_shortcuts(&mut self) -> bool {
        self.hotkeys.disabled
    }
    fn move_cursor_by(&mut self, dx: i32, dy: i32) {
        let p = self.cursor_pos();
        unsafe {
            let _ = SetCursorPos(p.x + dx, p.y + dy);
        }
    }
    fn toggle_window_topmost_under_mouse(&mut self) {
        self.dispatch(AppCommand::ToggleWindowTopmostUnderMouse);
    }
    fn open_configuration_window(&mut self) {
        self.dispatch(AppCommand::OpenSettingsWindow { initial_tab: None });
    }
    fn open_documentation(&mut self) {
        let _ = Command::new("cmd")
            .args([
                "/C",
                "start",
                "",
                "https://pixpin.cn/docs/getting-started/about-pixpin",
            ])
            .spawn();
    }
    fn run_system_async(&mut self, cmd: &str) -> Result<(), String> {
        Command::new("cmd")
            .args(["/C", cmd])
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn run_system_sync(
        &mut self,
        cmd: &str,
        timeout_secs: u64,
    ) -> Result<(i32, String, String), String> {
        run_system_sync_with_timeout(cmd, Duration::from_secs(timeout_secs.max(1)))
    }
    fn quit(&mut self) {
        self.dispatch(AppCommand::Quit);
    }
}

/// Strictly non-reentrant `shell_wnd_proc`: borrows ONLY `&ShellWindowBridge` (shared immutable!),
/// NEVER constructs `&mut AppController` across modal loops!
unsafe extern "system" fn shell_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ShellWindowBridge };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let bridge = unsafe { &*ptr };

    match msg {
        WM_DRAIN_SHELL_QUEUE => LRESULT(0),
        WM_TRAY_CALLBACK => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if !bridge.in_modal.load(Ordering::Acquire) || ev == NIN_BALLOONUSERCLICK {
                bridge.push(hwnd, ShellEvent::Tray(ev));
            }
            LRESULT(0)
        }
        WM_HOTKEY | WM_APP_LL_HOTKEY => {
            let id = wparam.0 as i32;
            // Allow global stop/pause recording hotkeys even while inside Recording HUD modal loop!
            if is_recording_hud_active() {
                if id == bridge.stop_record_hotkey_id.load(Ordering::Acquire) {
                    let _ = request_stop_active_recording();
                    return LRESULT(0);
                }
                if id == bridge.pause_record_hotkey_id.load(Ordering::Acquire) {
                    let _ = request_toggle_pause_active_recording();
                    return LRESULT(0);
                }
            }
            if !bridge.in_modal.load(Ordering::Acquire) {
                bridge.push(hwnd, ShellEvent::Hotkey(id));
            }
            LRESULT(0)
        }
        WM_IPC_COMMAND => {
            bridge.push(hwnd, ShellEvent::IpcReady);
            LRESULT(0)
        }
        WM_GLOBAL_MOUSE_GESTURE => {
            if !bridge.in_modal.load(Ordering::Acquire) {
                bridge.push(hwnd, ShellEvent::GlobalMouseReady);
            }
            LRESULT(0)
        }
        WM_FLOATING_BALL_ACTION => {
            if !bridge.in_modal.load(Ordering::Acquire) {
                bridge.push(hwnd, ShellEvent::FloatingBallReady);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            bridge.push(hwnd, ShellEvent::DisplayChange);
            LRESULT(0)
        }
        WM_TIMER => {
            bridge.push(hwnd, ShellEvent::Timer(wparam.0));
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn sync_bridge_record_hotkey_ids(bridge: &ShellWindowBridge, hotkeys: &HotkeyManager) {
    bridge.stop_record_hotkey_id.store(
        hotkeys.hotkey_id_for_action("toggle_record").unwrap_or(-1),
        Ordering::Release,
    );
    bridge.pause_record_hotkey_id.store(
        hotkeys.hotkey_id_for_action("pause_record").unwrap_or(-1),
        Ordering::Release,
    );
}

/// Export helper enforcing `P0-06`: NEVER double-composites annotations!
/// - `ExportFormat::Svg` -> receives `(raw_base, Some(scene))` so vector elements sit over raw image.
/// - All raster & PDF formats -> receive `(composited, None)`.
fn export_clean_no_double_composite(
    path: &Path,
    raw_base: &RgbaFrame,
    composited: &RgbaFrame,
    scene: &AnnotationScene,
    opts: &ExportOptions,
) -> Result<usize, render_canvas::RenderError> {
    if opts.format == ExportFormat::Svg {
        export_image_to_file(path, raw_base, Some(scene), opts)
    } else {
        export_image_to_file(path, composited, None, opts)
    }
}

// ============================================================================
// Native Win32 Pin Rename Input Dialog (`F2`, `P0-16`)
// ============================================================================

static RENAME_DLG_CLASS: OnceLock<Result<(), String>> = OnceLock::new();
const ID_RENAME_EDIT: u16 = 7101;
const ID_RENAME_OK: u16 = 7102;
const ID_RENAME_CANCEL: u16 = 7103;

struct RenameDlgState {
    edit_hwnd: HWND,
    accepted: bool,
    done: bool,
    result_text: String,
}

unsafe extern "system" fn rename_dlg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameDlgState };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            if id == ID_RENAME_OK {
                let mut buf = [0u16; 512];
                let len = unsafe { GetWindowTextW(st.edit_hwnd, &mut buf) as usize };
                st.result_text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
                st.accepted = true;
                st.done = true;
                return LRESULT(0);
            } else if id == ID_RENAME_CANCEL {
                st.accepted = false;
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == 0x1B {
                st.accepted = false;
                st.done = true;
                return LRESULT(0);
            } else if vk == 0x0D {
                let mut buf = [0u16; 512];
                let len = unsafe { GetWindowTextW(st.edit_hwnd, &mut buf) as usize };
                st.result_text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
                st.accepted = true;
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            st.accepted = false;
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Show a lightweight native Win32 modal rename input dialog (`F2`).
/// Returns `None` on cancel, `Some(None)` when cleared to empty, or `Some(Some(title))`.
fn prompt_pin_rename_dialog(owner: HWND, current: Option<&str>) -> Option<Option<String>> {
    let cls_ok = RENAME_DLG_CLASS
        .get_or_init(|| unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(rename_dlg_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("SwiftPinRenameDlg"),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("RegisterClassExW failed".into());
            }
            Ok(())
        })
        .is_ok();
    if !cls_ok {
        return None;
    }

    let hinst = unsafe { GetModuleHandleW(None).ok()? };
    let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800);
    let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600);
    let dw = 360;
    let dh = 140;
    let dx = (sw - dw) / 2;
    let dy = (sh - dh) / 2;

    let dlg = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SwiftPinRenameDlg"),
            w!("设置贴图标题"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            dx,
            dy,
            dw,
            dh,
            Some(owner),
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?
    };

    let font: HFONT = unsafe {
        CreateFontW(
            -14,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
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
    };

    let mut st = RenameDlgState {
        edit_hwnd: HWND::default(),
        accepted: false,
        done: false,
        result_text: String::new(),
    };
    let st_ptr = &mut st as *mut RenameDlgState as isize;

    unsafe {
        let lbl_w = to_wide("请输入贴图标题（留空则隐藏标题栏）：");
        let lbl = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(lbl_w.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            14,
            12,
            320,
            20,
            Some(dlg),
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(lbl, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));

        let init_w = to_wide(current.unwrap_or(""));
        st.edit_hwnd = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(init_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            14,
            38,
            318,
            26,
            Some(dlg),
            Some(HMENU(ID_RENAME_EDIT as usize as *mut _)),
            Some(hinst.into()),
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            st.edit_hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );

        let ok_w = to_wide("确定");
        let ok_btn = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(ok_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            166,
            74,
            78,
            28,
            Some(dlg),
            Some(HMENU(ID_RENAME_OK as usize as *mut _)),
            Some(hinst.into()),
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            ok_btn,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );

        let cancel_w = to_wide("取消");
        let cancel_btn = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(cancel_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            254,
            74,
            78,
            28,
            Some(dlg),
            Some(HMENU(ID_RENAME_CANCEL as usize as *mut _)),
            Some(hinst.into()),
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            cancel_btn,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );

        SetWindowLongPtrW(dlg, GWLP_USERDATA, st_ptr);
        let _ = ShowWindow(dlg, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(Some(st.edit_hwnd));
    }

    let mut msg = MSG::default();
    while !st.done {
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
        if msg.message == WM_KEYDOWN && msg.hwnd == st.edit_hwnd {
            let vk = msg.wParam.0 as u32;
            if vk == 0x0D {
                let mut buf = [0u16; 512];
                let len = unsafe { GetWindowTextW(st.edit_hwnd, &mut buf) as usize };
                st.result_text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
                st.accepted = true;
                st.done = true;
                break;
            } else if vk == 0x1B {
                st.accepted = false;
                st.done = true;
                break;
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        let _ = DestroyWindow(dlg);
        if !font.is_invalid() {
            let _ = DeleteObject(font.into());
        }
    }

    if st.accepted {
        if st.result_text.is_empty() {
            Some(None)
        } else {
            Some(Some(st.result_text))
        }
    } else {
        None
    }
}

// ============================================================================
// System Helpers
// ============================================================================

fn resolve_top_level_window_at(pt: PhysicalPoint) -> Option<HWND> {
    unsafe {
        let child = WindowFromPoint(POINT { x: pt.x, y: pt.y });
        if child.is_invalid() {
            return None;
        }
        let root = GetAncestor(child, GA_ROOT);
        let target = if root.is_invalid() { child } else { root };
        if target.is_invalid() {
            None
        } else {
            Some(target)
        }
    }
}

fn compute_window_relative_crop(bbox: PhysicalRect, win_rect: PhysicalRect) -> PhysicalRect {
    if win_rect.is_empty() {
        return PhysicalRect::new(0, 0, bbox.width, bbox.height);
    }
    match bbox.intersection(win_rect) {
        Some(inter) => PhysicalRect::new(
            (inter.x - win_rect.x).max(0),
            (inter.y - win_rect.y).max(0),
            inter.width.min(win_rect.width),
            inter.height.min(win_rect.height),
        ),
        None => PhysicalRect::new(0, 0, win_rect.width, win_rect.height),
    }
}

fn run_system_sync_with_timeout(
    cmd: &str,
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let mut child = Command::new("cmd")
        .args(["/C", cmd])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动系统命令失败: {e}"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let pid = child.id();
                    let _ = Command::new("taskkill")
                        .args(["/T", "/F", "/PID", &pid.to_string()])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "命令执行超时（已超过 {:.1} 秒）",
                        timeout.as_secs_f64()
                    ));
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待命令结束失败: {e}"));
            }
        }
    };

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();
    Ok((
        status.code().unwrap_or(-1),
        String::from_utf8_lossy(&stdout_bytes).into_owned(),
        String::from_utf8_lossy(&stderr_bytes).into_owned(),
    ))
}

fn browse_classic_save_dialog(owner: HWND, default_name: &str) -> Option<PathBuf> {
    let filter = "PNG 图像 (*.png)\0*.png\0JPEG 图像 (*.jpg)\0*.jpg\0WebP 图像 (*.webp)\0*.webp\0BMP 图像 (*.bmp)\0*.bmp\0SVG 矢量图 (*.svg)\0*.svg\0PDF 文档 (*.pdf)\0*.pdf\0所有文件 (*.*)\0*.*\0\0";
    let filter_w: Vec<u16> = filter.encode_utf16().collect();
    let title_w: Vec<u16> = "另存为\0".encode_utf16().collect();
    let ext_w: Vec<u16> = "png\0".encode_utf16().collect();
    let mut buf = vec![0u16; 1024];
    for (slot, unit) in buf.iter_mut().take(1023).zip(default_name.encode_utf16()) {
        *slot = unit;
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter_w.as_ptr()),
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: PCWSTR(ext_w.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let ok = unsafe { GetSaveFileNameW(&mut ofn).as_bool() };
    if ok {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    } else {
        None
    }
}

fn browse_save_svg_dialog(owner: HWND, default_name: &str) -> Option<PathBuf> {
    let filter = "SVG 矢量图 (*.svg)\0*.svg\0所有文件 (*.*)\0*.*\0\0";
    let filter_w: Vec<u16> = filter.encode_utf16().collect();
    let title_w: Vec<u16> = "另存为 SVG 矢量图\0".encode_utf16().collect();
    let ext_w: Vec<u16> = "svg\0".encode_utf16().collect();
    let mut buf = vec![0u16; 1024];
    for (slot, unit) in buf.iter_mut().take(1023).zip(default_name.encode_utf16()) {
        *slot = unit;
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter_w.as_ptr()),
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: PCWSTR(ext_w.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let ok = unsafe { GetSaveFileNameW(&mut ofn).as_bool() };
    if ok {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    } else {
        None
    }
}

fn window_rect_of(hwnd: HWND) -> Option<PhysicalRect> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut r = windows::Win32::Foundation::RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r).ok()? };
    Some(PhysicalRect::from_ltrb(r.left, r.top, r.right, r.bottom))
}

fn crop_from_monitor_frames(
    monitors: &[(core_types::MonitorInfo, BgraFrame)],
    bbox: PhysicalRect,
) -> Option<BgraFrame> {
    if bbox.is_empty() {
        return None;
    }
    let out_w = bbox.width;
    let out_h = bbox.height;
    let out_stride = out_w * 4;
    let mut out = vec![0u8; (out_stride as usize) * (out_h as usize)];
    let mut dpi = 1.0f32;

    for (info, frame) in monitors {
        if let Some(inter) = info.bounds.intersection(bbox) {
            dpi = info.scale_factor();
            let sx0 = (inter.x - info.bounds.x) as usize;
            let sy0 = (inter.y - info.bounds.y) as usize;
            let dx0 = (inter.x - bbox.x) as usize;
            let dy0 = (inter.y - bbox.y) as usize;
            let copy_bytes = (inter.width as usize) * 4;
            for row in 0..inter.height as usize {
                let s_off = (sy0 + row) * (frame.stride as usize) + sx0 * 4;
                let d_off = (dy0 + row) * (out_stride as usize) + dx0 * 4;
                if s_off + copy_bytes <= frame.data.len() && d_off + copy_bytes <= out.len() {
                    out[d_off..d_off + copy_bytes]
                        .copy_from_slice(&frame.data[s_off..s_off + copy_bytes]);
                }
            }
        }
    }
    let mut result = BgraFrame::from_vec(out_w, out_h, out_stride, out)?;
    result.origin = bbox.origin();
    result.dpi_scale = dpi;
    Some(result)
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ============================================================================
// Built-in `--bench-idle` Empirical Self-Test Mode
// ============================================================================

fn run_bench_idle() {
    let t0 = Instant::now();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let hwnd = create_shell_window().expect("create hidden shell window");
    let paths = AppPaths::discover();
    let cfg = AppConfig::default();
    let tray = TrayIcon::create(hwnd, cfg.appearance.tray_icon_style, DEFAULT_TRAY_TOOLTIP).ok();
    let mut hotkeys = HotkeyManager::new(hwnd);
    let _ = hotkeys.reload(&cfg.shortcuts);
    let mut pin_manager = PinManager::with_mode(cfg.pin.clone(), PinRuntimeMode::NativeWin32);
    let mut gpu_ctx = GpuContext::new_lazy();
    let reaper = MemoryReaper::new(
        cfg.performance.residency,
        cfg.performance.trim_working_set_on_idle,
    );
    let shot_history = ScreenshotHistory::load(
        paths.history_dir.clone(),
        cfg.screenshot.history_limit,
    );
    let region_history = RegionHistory::load(
        paths.regions_file.clone(),
        cfg.screenshot.region_history_limit,
    );
    let cold_init_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let pump_until = Instant::now() + Duration::from_millis(500);
    let mut msg = MSG::default();
    while Instant::now() < pump_until {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(20));
    }

    let (ws_before_kb, priv_before_kb) = query_process_memory_kb();
    let _ = trim_working_set();
    let (ws_after_kb, priv_after_kb) = query_process_memory_kb();
    let loaded_heavy_dlls = list_loaded_heavy_dlls();

    let report = serde_json::json!({
        "cold_init_ms": (cold_init_ms * 100.0).round() / 100.0,
        "working_set_before_trim_kb": ws_before_kb,
        "working_set_kb": ws_after_kb,
        "private_before_trim_kb": priv_before_kb,
        "private_kb": priv_after_kb,
        "gpu_initialized": gpu_ctx.is_initialized(),
        "active_pins": pin_manager.active_count(),
        "history_entries": shot_history.len(),
        "has_last_region": region_history.last().is_some(),
        "reaper_dormant": matches!(reaper.state(), ResidencyState::DormantTray),
        "loaded_heavy_dlls": loaded_heavy_dlls,
    });
    println!("{report}");
    let _ = std::io::stdout().flush();

    gpu_ctx.release_resources();
    pin_manager.release_resources();
    drop(region_history);
    drop(shot_history);
    drop(reaper);
    drop(hotkeys);
    drop(tray);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

fn attach_parent_console_if_cli(action: &CliAction) {
    if !matches!(action, CliAction::RunNormal) {
        unsafe {
            let has_std_out = GetStdHandle(STD_OUTPUT_HANDLE)
                .map(|h| !h.is_invalid() && !h.0.is_null())
                .unwrap_or(false);
            if !has_std_out {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cli = parse_cli_args(&args);
    attach_parent_console_if_cli(&cli);

    match cli {
        CliAction::PrintHelp => {
            println!(
                "SwiftPin (瞬贴) v{} — 超低内存 Windows 原生截图、贴图、文字识别与录屏工具",
                env!("CARGO_PKG_VERSION")
            );
            println!("用法：");
            println!("  swiftpin.exe                     启动托盘常驻服务（若已运行则直接触发截图）");
            println!("  swiftpin.exe -r \"<JS 代码>\"      向运行中的实例发送并执行内联 JS 脚本");
            println!("  swiftpin.exe -f <脚本.js>        向运行中的实例发送并执行 UTF-8 JS 脚本文件");
            println!("  swiftpin.exe --pin-file <路径>   将指定图片或文件直接贴图到桌面");
            println!("  swiftpin.exe --record-mp4        启动快速 MP4 直录模式");
            println!("  swiftpin.exe --url swiftpin://.. 处理 swiftpin:// 自定义协议链接");
            println!("  swiftpin.exe --bench-idle        运行 500ms 空闲托盘内存与延迟加载基准测试");
            println!("  swiftpin.exe --preview-settings <out.png> [dark|light] [tab_index]");
            println!("                                   离线渲染 150% HiDPI 液态玻璃设置界面 PNG 预览图");
            println!("  swiftpin.exe --version           显示版本信息");
            println!("  swiftpin.exe --help              显示此帮助信息");
            return;
        }
        CliAction::PrintVersion => {
            println!("SwiftPin (瞬贴) {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        CliAction::BenchIdle => {
            run_bench_idle();
            return;
        }
        CliAction::PreviewSettings {
            out_path,
            dark_override,
            tab_index,
        } => {
            unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
            let cfg = AppConfig::default();
            match app_shell::settings_ui::render_settings_preview_png(
                &cfg,
                &out_path,
                dark_override,
                tab_index,
            ) {
                Ok(()) => {
                    println!("Rendered settings preview to {}", out_path.display());
                    let _ = std::io::stdout().flush();
                }
                Err(e) => {
                    eprintln!("Failed to render settings preview: {e}");
                    let _ = std::io::stderr().flush();
                    std::process::exit(1);
                }
            }
            return;
        }
        _ => {}
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let initial_cmd = match cli {
        CliAction::ForwardCommand(c) => Some(c),
        _ => None,
    };

    let _mutex_guard = match SingleInstanceGuard::acquire() {
        Ok(Some(g)) => g,
        Ok(None) => {
            let cmd = initial_cmd.unwrap_or(AppCommand::StartScreenshot {
                post_action: ShotAction::Edit,
            });
            let _ = send_ipc_command(&cmd);
            return;
        }
        Err(_) => return,
    };

    let paths = AppPaths::discover();
    let _ = paths.ensure_dirs();
    let config = paths.load_config();
    let Ok(hwnd) = create_shell_window() else {
        return;
    };

    let bridge = Arc::new(ShellWindowBridge::new());
    let Ok(mut ctrl) = AppController::boot(hwnd, Arc::clone(&bridge), paths, config, true) else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };

    let bridge_raw = Arc::as_ptr(&bridge) as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, bridge_raw);
    }

    ctrl.check_startup_crash_recovery();

    if let Some(cmd) = initial_cmd {
        ctrl.dispatch(cmd);
    }

    // Pure blocking 0%-CPU Win32 message loop — drains ShellEvent queue strictly outside WndProc!
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            ctrl.drain_shell_events();
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(ctrl);
        drop(bridge);
        let _ = DestroyWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_roi_crop_is_window_relative_even_on_negative_monitors() {
        let win = PhysicalRect::new(-1600, -900, 1000, 700);
        let bbox = PhysicalRect::new(-1500, -800, 400, 300);
        assert_eq!(
            compute_window_relative_crop(bbox, win),
            PhysicalRect::new(100, 100, 400, 300)
        );
        let overshot = PhysicalRect::new(-1700, -950, 2000, 1500);
        assert_eq!(
            compute_window_relative_crop(overshot, win),
            PhysicalRect::new(0, 0, 1000, 700)
        );
    }

    #[test]
    fn url_scheme_and_system_sync_timeout_enforced() {
        assert_eq!(
            parse_url_scheme("swiftpin://capture"),
            Some(AppCommand::StartScreenshot {
                post_action: ShotAction::Edit
            })
        );
        assert_eq!(
            parse_url_scheme("swiftpin://script?code=1%2B2"),
            Some(AppCommand::RunInlineScript("1+2".into()))
        );

        let (code, out, _err) =
            run_system_sync_with_timeout("echo swiftpin_ok", Duration::from_secs(5)).unwrap();
        assert_eq!(code, 0);
        assert!(out.contains("swiftpin_ok"));

        let timed_out =
            run_system_sync_with_timeout("ping -n 6 127.0.0.1 >nul", Duration::from_millis(250));
        assert!(timed_out.is_err());
    }

    #[test]
    fn no_double_composite_svg_vs_raster_export() {
        use core_types::annotation::{GeometryAnnotation, GeometryShape};
        use core_types::RgbaColor;

        let tmp = std::env::temp_dir().join(format!("swiftpin_ndc_{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&tmp);
        let raw = RgbaFrame::new_solid(32, 32, RgbaColor::WHITE);
        let mut scene = AnnotationScene::default();
        scene.push(core_types::AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(4.0, 4.0, 20.0, 20.0),
            shape: GeometryShape::Rectangle { corner_radius: 0.0 },
            filled: true,
            stroke_width: 1.0,
            dash: Default::default(),
            color: RgbaColor::rgba(255, 0, 0, 128),
            opacity: 0.5,
            rotation_deg: 0.0,
        }));
        let composited = composite_annotations(&raw, &scene, None, 0, None).unwrap();

        let png_path = tmp.join("out.png");
        export_clean_no_double_composite(
            &png_path,
            &raw,
            &composited,
            &scene,
            &ExportOptions {
                format: ExportFormat::Png,
                ..Default::default()
            },
        )
        .unwrap();
        let saved_png = app_shell::clipboard::decode_image_file_to_rgba(&png_path).unwrap();
        // Pixel inside translucent red rect must match single-composite `composited` EXACTLY!
        assert_eq!(saved_png.pixel_at(10, 10), composited.pixel_at(10, 10));

        let svg_path = tmp.join("out.svg");
        export_clean_no_double_composite(
            &svg_path,
            &raw,
            &composited,
            &scene,
            &ExportOptions {
                format: ExportFormat::Svg,
                ..Default::default()
            },
        )
        .unwrap();
        let svg_text = std::fs::read_to_string(&svg_path).unwrap();
        assert!(svg_text.contains("<svg") && svg_text.contains("<rect"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn shell_window_bridge_coalesces_timers_and_preserves_order() {
        let b = ShellWindowBridge::new();
        b.push(HWND::default(), ShellEvent::Hotkey(100));
        b.push(HWND::default(), ShellEvent::Timer(TIMER_PIN_TICK_ID));
        b.push(HWND::default(), ShellEvent::Timer(TIMER_PIN_TICK_ID));
        b.push(HWND::default(), ShellEvent::Tray(WM_RBUTTONUP));

        assert_eq!(b.pop_next(), Some(ShellEvent::Hotkey(100)));
        assert_eq!(b.pop_next(), Some(ShellEvent::Timer(TIMER_PIN_TICK_ID)));
        assert_eq!(b.pop_next(), Some(ShellEvent::Tray(WM_RBUTTONUP)));
        assert_eq!(b.pop_next(), None);
    }
}
