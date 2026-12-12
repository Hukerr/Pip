//! `[PRO/PAID]` Screen Recording HUD & Post-Compositing Subsystem:
//! 1. [`InputEventHook`]: transient `WH_KEYBOARD_LL` + `WH_MOUSE_LL` listener installed ONLY while
//!    recording (unhooked immediately on stop / drop -> zero idle footprint).
//! 2. [`WebcamCapture`] & [`enumerate_webcams`]: Media Foundation video capture supporting up to
//!    2 concurrent webcams with zero idle footprint.
//! 3. [`composite_recording_frame`]: non-destructive post-compositor applying Spatial Crop,
//!    Dual Webcam PiP (Rectangle/Circle + pan + rotate + mirror + border), Smooth Mouse Cursor +
//!    Click Ripples + Scroll Arrows, Keystroke Overlay Pill Badges (4 categories, consecutive char
//!    merging, history count, dwell fade), and Progress Bar / Countdown Timer overlay.

use crate::draw::{
    blend_pixel, draw_cursor_arrow, draw_progress_overlay, draw_ring, draw_text, fill_circle,
    fill_rounded_rect, measure_text, sdf_rounded_box,
};
use crate::error::RecorderError;
use crate::gif_enc::extract_tight_rgba;
use crate::mp4_mf::MfSessionGuard;
use core_types::{
    CropRect, ImageTransform, InputEventKind, KeyCategory, KeyOverlayStyle, MouseOverlayStyle,
    PhysicalPoint, ProgressOverlayStyle, RecordedInputEvent, RecordedMouseButton, RgbaColor,
    RgbaFrame, WebcamOverlayConfig, WebcamShape,
};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFSourceReader, MFCreateAttributes,
    MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources,
    MFMediaType_Video, MFVideoFormat_RGB32, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG,
    MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_USER,
};

// ============================================================================
// 1. Transient Low-Level Input Event Hook (WH_KEYBOARD_LL + WH_MOUSE_LL)
// ============================================================================

struct ActiveHookContext {
    record_mouse: bool,
    record_keys: bool,
    started_at: Instant,
    paused_total_ms: u64,
    pause_started: Option<Instant>,
    last_mouse_move_ms: u64,
    events: Vec<RecordedInputEvent>,
}

impl ActiveHookContext {
    fn current_timestamp_ms(&self) -> Option<u64> {
        if self.pause_started.is_some() {
            return None;
        }
        let elapsed = self.started_at.elapsed().as_millis() as u64;
        Some(elapsed.saturating_sub(self.paused_total_ms))
    }
}

static ACTIVE_HOOK_CTX: OnceLock<Mutex<Option<Arc<Mutex<ActiveHookContext>>>>> = OnceLock::new();

fn active_hook_slot() -> &'static Mutex<Option<Arc<Mutex<ActiveHookContext>>>> {
    ACTIVE_HOOK_CTX.get_or_init(|| Mutex::new(None))
}

unsafe extern "system" fn low_level_mouse_proc(
    ncode: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if ncode >= 0 && lparam.0 != 0 {
        if let Some(ctx_arc) = active_hook_slot().lock().clone() {
            let mut ctx = ctx_arc.lock();
            if ctx.record_mouse {
                if let Some(ts_ms) = ctx.current_timestamp_ms() {
                    let info = unsafe { *(lparam.0 as *const MSLLHOOKSTRUCT) };
                    let pos = PhysicalPoint::new(info.pt.x, info.pt.y);
                    let msg = wparam.0 as u32;
                    let kind = match msg {
                        WM_MOUSEMOVE => {
                            // Limit move sampling to ~120 Hz so long recordings remain compact.
                            if ts_ms >= ctx.last_mouse_move_ms + 8 {
                                ctx.last_mouse_move_ms = ts_ms;
                                Some(InputEventKind::MouseMove { pos })
                            } else {
                                None
                            }
                        }
                        WM_LBUTTONDOWN => Some(InputEventKind::MouseButton {
                            pos,
                            button: RecordedMouseButton::Left,
                            pressed: true,
                        }),
                        WM_LBUTTONUP => Some(InputEventKind::MouseButton {
                            pos,
                            button: RecordedMouseButton::Left,
                            pressed: false,
                        }),
                        WM_RBUTTONDOWN => Some(InputEventKind::MouseButton {
                            pos,
                            button: RecordedMouseButton::Right,
                            pressed: true,
                        }),
                        WM_RBUTTONUP => Some(InputEventKind::MouseButton {
                            pos,
                            button: RecordedMouseButton::Right,
                            pressed: false,
                        }),
                        WM_MBUTTONDOWN => Some(InputEventKind::MouseButton {
                            pos,
                            button: RecordedMouseButton::Middle,
                            pressed: true,
                        }),
                        WM_MBUTTONUP => Some(InputEventKind::MouseButton {
                            pos,
                            button: RecordedMouseButton::Middle,
                            pressed: false,
                        }),
                        WM_MOUSEWHEEL => {
                            let delta = ((info.mouseData >> 16) as u16) as i16 as i32;
                            Some(InputEventKind::MouseWheel {
                                pos,
                                delta_x: 0,
                                delta_y: delta,
                            })
                        }
                        WM_MOUSEHWHEEL => {
                            let delta = ((info.mouseData >> 16) as u16) as i16 as i32;
                            Some(InputEventKind::MouseWheel {
                                pos,
                                delta_x: delta,
                                delta_y: 0,
                            })
                        }
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        ctx.events.push(RecordedInputEvent {
                            timestamp_ms: ts_ms,
                            kind,
                        });
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, ncode, wparam, lparam) }
}

unsafe extern "system" fn low_level_keyboard_proc(
    ncode: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if ncode >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            if let Some(ctx_arc) = active_hook_slot().lock().clone() {
                let mut ctx = ctx_arc.lock();
                if ctx.record_keys {
                    if let Some(ts_ms) = ctx.current_timestamp_ms() {
                        let info = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };
                        let vk = info.vkCode;
                        let is_down = |k: i32| unsafe { (GetAsyncKeyState(k) as u16 & 0x8000) != 0 };
                        let ctrl = is_down(0x11) || is_down(0xA2) || is_down(0xA3);
                        let shift = is_down(0x10) || is_down(0xA0) || is_down(0xA1);
                        let alt = is_down(0x12) || is_down(0xA4) || is_down(0xA5);
                        let win = is_down(0x5B) || is_down(0x5C);

                        let (label, category) = classify_key_event(vk, ctrl, shift, alt, win);
                        ctx.events.push(RecordedInputEvent {
                            timestamp_ms: ts_ms,
                            kind: InputEventKind::KeyPress {
                                vk_code: vk,
                                label,
                                category,
                            },
                        });
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, ncode, wparam, lparam) }
}

/// Classify a Windows virtual-key code and active modifier state into a display label and one of
/// PixPin's 4 keystroke categories (`Alphanumeric`, `Modifier`, `ShortcutCombo`, `FunctionOther`).
pub fn classify_key_event(
    vk_code: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
) -> (String, KeyCategory) {
    // 1. Standalone modifier keys.
    if let Some(mod_name) = match vk_code {
        0x10 | 0xA0 | 0xA1 => Some("Shift"),
        0x11 | 0xA2 | 0xA3 => Some("Ctrl"),
        0x12 | 0xA4 | 0xA5 => Some("Alt"),
        0x5B | 0x5C => Some("Win"),
        _ => None,
    } {
        return (mod_name.to_string(), KeyCategory::Modifier);
    }

    // 2. Identify base key name and whether it's alphanumeric/printable vs function/navigation.
    let (base_name, is_alpha): (String, bool) = match vk_code {
        0x30..=0x39 => {
            let d = (vk_code as u8) as char;
            (d.to_string(), true)
        }
        0x41..=0x5A => {
            let ch = (vk_code as u8) as char;
            (ch.to_string(), true)
        }
        0x60..=0x69 => ((vk_code - 0x60).to_string(), true),
        0x20 => ("Space".to_string(), false),
        0x08 => ("Backspace".to_string(), false),
        0x09 => ("Tab".to_string(), false),
        0x0D => ("Enter".to_string(), false),
        0x1B => ("Esc".to_string(), false),
        0x14 => ("CapsLock".to_string(), false),
        0x21 => ("PgUp".to_string(), false),
        0x22 => ("PgDn".to_string(), false),
        0x23 => ("End".to_string(), false),
        0x24 => ("Home".to_string(), false),
        0x25 => ("←".to_string(), false),
        0x26 => ("↑".to_string(), false),
        0x27 => ("→".to_string(), false),
        0x28 => ("↓".to_string(), false),
        0x2C => ("PrtSc".to_string(), false),
        0x2D => ("Insert".to_string(), false),
        0x2E => ("Del".to_string(), false),
        0x70..=0x87 => (format!("F{}", vk_code - 0x6F), false),
        0xBA => (";".to_string(), true),
        0xBB => ("=".to_string(), true),
        0xBC => (",".to_string(), true),
        0xBD => ("-".to_string(), true),
        0xBE => (".".to_string(), true),
        0xBF => ("/".to_string(), true),
        0xC0 => ("`".to_string(), true),
        0xDB => ("[".to_string(), true),
        0xDC => ("\\".to_string(), true),
        0xDD => ("]".to_string(), true),
        0xDE => ("'".to_string(), true),
        other => (format!("VK_{other:02X}"), false),
    };

    // 3. Shortcut combination when Ctrl / Alt / Win is held (or Shift + Function key).
    let has_cmd_mod = ctrl || alt || win;
    if has_cmd_mod || (shift && !is_alpha) {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if ctrl {
            parts.push("Ctrl");
        }
        if alt {
            parts.push("Alt");
        }
        if win {
            parts.push("Win");
        }
        if shift {
            parts.push("Shift");
        }
        let mut combo = parts.join("+");
        if !combo.is_empty() {
            combo.push('+');
        }
        combo.push_str(&base_name);
        return (combo, KeyCategory::ShortcutCombo);
    }

    if is_alpha {
        (base_name, KeyCategory::Alphanumeric)
    } else {
        (base_name, KeyCategory::FunctionOther)
    }
}

/// Transient Win32 low-level keyboard & mouse hook thread (`[PRO/PAID]`).
///
/// Installed strictly on [`Self::start`] and guaranteed to unhook on [`Self::stop`] or [`Drop`].
pub struct InputEventHook {
    ctx: Arc<Mutex<ActiveHookContext>>,
    thread_id: Arc<AtomicU32>,
    stop_requested: Arc<AtomicBool>,
    thread_exited: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl InputEventHook {
    /// Install transient low-level hooks for mouse and/or keyboard input on a dedicated lightweight
    /// message-loop thread.
    pub fn start(record_mouse: bool, record_keys: bool) -> Result<Self, RecorderError> {
        let ctx = Arc::new(Mutex::new(ActiveHookContext {
            record_mouse,
            record_keys,
            started_at: Instant::now(),
            paused_total_ms: 0,
            pause_started: None,
            last_mouse_move_ms: 0,
            events: Vec::with_capacity(256),
        }));

        if !record_mouse && !record_keys {
            return Ok(Self {
                ctx,
                thread_id: Arc::new(AtomicU32::new(0)),
                stop_requested: Arc::new(AtomicBool::new(false)),
                thread_exited: Arc::new(AtomicBool::new(true)),
                thread: None,
            });
        }

        {
            let mut slot = active_hook_slot().lock();
            *slot = Some(Arc::clone(&ctx));
        }

        let thread_id = Arc::new(AtomicU32::new(0));
        let stop_requested = Arc::new(AtomicBool::new(false));
        let thread_exited = Arc::new(AtomicBool::new(false));
        let tid_out = Arc::clone(&thread_id);
        let stop_in = Arc::clone(&stop_requested);
        let exited_out = Arc::clone(&thread_exited);
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);

        let handle = thread::Builder::new()
            .name("swiftpin-input-hook".into())
            .spawn(move || {
                struct ExitMarker(Arc<AtomicBool>);
                impl Drop for ExitMarker {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Release);
                    }
                }
                let _exit_marker = ExitMarker(exited_out);

                let tid = unsafe { GetCurrentThreadId() };
                tid_out.store(tid, Ordering::Release);

                // Force Windows to allocate this thread's Win32 message queue BEFORE signaling
                // readiness so immediate `PostThreadMessageW(tid, WM_QUIT, ...)` cannot race.
                let mut msg = MSG::default();
                let _ = unsafe { PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE) };

                let mouse_hook: Option<HHOOK> = if record_mouse {
                    match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), None, 0) } {
                        Ok(h) => Some(h),
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("SetWindowsHookExW(MOUSE_LL): {e}")));
                            return;
                        }
                    }
                } else {
                    None
                };

                let kb_hook: Option<HHOOK> = if record_keys {
                    match unsafe {
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0)
                    } {
                        Ok(h) => Some(h),
                        Err(e) => {
                            if let Some(mh) = mouse_hook {
                                let _ = unsafe { UnhookWindowsHookEx(mh) };
                            }
                            let _ = ready_tx.send(Err(format!("SetWindowsHookExW(KB_LL): {e}")));
                            return;
                        }
                    }
                } else {
                    None
                };

                let _ = ready_tx.send(Ok(()));

                if !stop_in.load(Ordering::Acquire) {
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        if stop_in.load(Ordering::Acquire) {
                            break;
                        }
                    }
                }

                if let Some(h) = kb_hook {
                    let _ = unsafe { UnhookWindowsHookEx(h) };
                }
                if let Some(h) = mouse_hook {
                    let _ = unsafe { UnhookWindowsHookEx(h) };
                }
            })
            .map_err(|e| RecorderError::InvalidState(format!("spawn input hook thread: {e}")))?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Self {
                ctx,
                thread_id,
                stop_requested,
                thread_exited,
                thread: Some(handle),
            }),
            Ok(Err(err)) => {
                *active_hook_slot().lock() = None;
                let _ = handle.join();
                Err(RecorderError::InvalidState(err))
            }
            Err(_) => {
                *active_hook_slot().lock() = None;
                stop_requested.store(true, Ordering::Release);
                let tid = thread_id.load(Ordering::Acquire);
                if tid != 0 {
                    for _ in 0..20 {
                        if thread_exited.load(Ordering::Acquire) {
                            break;
                        }
                        if unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok()
                        {
                            break;
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                let _ = handle.join();
                Err(RecorderError::InvalidState(
                    "input hook thread timed out on startup".into(),
                ))
            }
        }
    }

    /// Pause event recording (excludes paused wall-clock gap from subsequent event timestamps).
    pub fn pause(&self) {
        let mut ctx = self.ctx.lock();
        if ctx.pause_started.is_none() {
            ctx.pause_started = Some(Instant::now());
        }
    }

    /// Resume event recording.
    pub fn resume(&self) {
        let mut ctx = self.ctx.lock();
        if let Some(ps) = ctx.pause_started.take() {
            ctx.paused_total_ms = ctx.paused_total_ms.saturating_add(ps.elapsed().as_millis() as u64);
        }
    }

    /// Inject a synthetic or external input event (useful for tests & programmatic sources).
    pub fn push_manual_event(&self, ev: RecordedInputEvent) {
        self.ctx.lock().events.push(ev);
    }

    /// Snapshot all events collected so far.
    pub fn snapshot_events(&self) -> Vec<RecordedInputEvent> {
        self.ctx.lock().events.clone()
    }

    /// Immediately unhook `WH_KEYBOARD_LL` / `WH_MOUSE_LL`, join the hook thread, and return all
    /// captured [`RecordedInputEvent`]s.
    pub fn stop(mut self) -> Vec<RecordedInputEvent> {
        self.teardown_hooks();
        let events = std::mem::take(&mut self.ctx.lock().events);
        events
    }

    fn teardown_hooks(&mut self) {
        self.stop_requested.store(true, Ordering::Release);
        {
            let mut slot = active_hook_slot().lock();
            if let Some(current) = slot.as_ref() {
                if Arc::ptr_eq(current, &self.ctx) {
                    *slot = None;
                }
            }
        }
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            for _ in 0..25 {
                if self.thread_exited.load(Ordering::Acquire) {
                    break;
                }
                if unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for InputEventHook {
    fn drop(&mut self) {
        self.teardown_hooks();
    }
}

// ============================================================================
// 2. Dual Webcam Capture via Media Foundation (IMFSourceReader) [PRO/PAID]
// ============================================================================

/// Descriptor of an attached video capture camera discovered via Media Foundation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebcamDeviceInfo {
    pub device_id: String,
    pub friendly_name: String,
}

fn read_attr_string(attrs: &IMFAttributes, key: &windows::core::GUID) -> Option<String> {
    unsafe {
        let len = attrs.GetStringLength(key).ok()?;
        let mut buf = vec![0u16; len as usize + 1];
        attrs.GetString(key, &mut buf, None).ok()?;
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..nul]).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

/// Enumerate all available webcam video capture devices via Media Foundation
/// (`MFEnumDeviceSources(MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)`).
///
/// Zero idle footprint: starts and shuts down Media Foundation strictly within this call.
pub fn enumerate_webcams() -> Vec<WebcamDeviceInfo> {
    let Ok(_mf) = MfSessionGuard::init() else {
        return Vec::new();
    };

    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        if MFCreateAttributes(&mut attrs, 1).is_err() {
            return Vec::new();
        }
        let Some(attrs) = attrs else {
            return Vec::new();
        };
        if attrs
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .is_err()
        {
            return Vec::new();
        }

        let mut raw_activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        if MFEnumDeviceSources(&attrs, &mut raw_activates, &mut count).is_err()
            || raw_activates.is_null()
        {
            return Vec::new();
        }

        let mut devices = Vec::with_capacity(count as usize);
        let slice = std::slice::from_raw_parts_mut(raw_activates, count as usize);
        for slot in slice.iter_mut() {
            if let Some(activate) = slot.take() {
                let base_attrs: IMFAttributes = activate.into();
                let friendly_name = read_attr_string(&base_attrs, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                    .unwrap_or_else(|| "Camera".into());
                let device_id = read_attr_string(
                    &base_attrs,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                )
                .unwrap_or_else(|| friendly_name.clone());
                devices.push(WebcamDeviceInfo {
                    device_id,
                    friendly_name,
                });
            }
        }
        CoTaskMemFree(Some(raw_activates as *const _));
        devices
    }
}

struct ActiveWebcamStream {
    config: WebcamOverlayConfig,
    latest_frame: Arc<Mutex<Option<RgbaFrame>>>,
    thread: Option<JoinHandle<()>>,
}

/// Concurrent Dual-Webcam Capture manager (`[PRO/PAID]`, up to 2 simultaneous cameras).
///
/// Runs lightweight `IMFSourceReader` capture threads only while active; releases all Media
/// Foundation devices cleanly on [`Self::stop`] or [`Drop`].
pub struct WebcamCapture {
    stop_flag: Arc<AtomicBool>,
    streams: Vec<ActiveWebcamStream>,
}

impl WebcamCapture {
    /// Start capturing up to 2 enabled webcam configurations.
    ///
    /// Missing or unavailable cameras are handled gracefully without failing the recording.
    pub fn start(configs: &[WebcamOverlayConfig]) -> Result<Self, RecorderError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let mut streams = Vec::new();

        for (slot_idx, cfg) in configs.iter().filter(|c| c.enabled).take(2).enumerate() {
            let latest_frame = Arc::new(Mutex::new(None));
            let latest_clone = Arc::clone(&latest_frame);
            let stop_clone = Arc::clone(&stop_flag);
            let device_id = cfg.device_id.clone();

            let handle = thread::Builder::new()
                .name(format!("swiftpin-webcam-{slot_idx}"))
                .spawn(move || {
                    run_webcam_capture_thread(slot_idx, &device_id, stop_clone, latest_clone);
                })
                .map_err(|e| {
                    RecorderError::MediaFoundation(format!("spawn webcam thread: {e}"))
                })?;

            streams.push(ActiveWebcamStream {
                config: cfg.clone(),
                latest_frame,
                thread: Some(handle),
            });
        }

        Ok(Self { stop_flag, streams })
    }

    /// Snapshot the latest captured RGBA frames paired with their overlay configurations.
    ///
    /// Lock hold time is a single `Arc` clone (~5 ns) because frame conversion and old-buffer
    /// deallocation happen outside the mutex.
    pub fn latest_frames(&self) -> Vec<(WebcamOverlayConfig, RgbaFrame)> {
        let mut out = Vec::with_capacity(self.streams.len());
        for stream in &self.streams {
            if !stream.config.enabled {
                continue;
            }
            if let Some(frame) = stream.latest_frame.lock().clone() {
                out.push((stream.config.clone(), frame));
            }
        }
        out
    }

    /// Strictly non-blocking snapshot of the latest captured RGBA frames (up to 2 cameras)
    /// for real-time live recording compositing & HUD preview (`P0-10`).
    ///
    /// Uses `try_lock()` so the video capture loop is never stalled by a camera thread.
    pub fn try_latest_frames(&self) -> Vec<(WebcamOverlayConfig, RgbaFrame)> {
        let mut out = Vec::with_capacity(self.streams.len());
        for stream in &self.streams {
            if !stream.config.enabled {
                continue;
            }
            if let Some(guard) = stream.latest_frame.try_lock() {
                if let Some(frame) = guard.clone() {
                    out.push((stream.config.clone(), frame));
                }
            }
        }
        out
    }

    /// Strictly non-blocking latest-frame getter for a single camera slot (`0` or `1`).
    pub fn latest_frame_for_slot(&self, slot: usize) -> Option<(WebcamOverlayConfig, RgbaFrame)> {
        let stream = self.streams.get(slot)?;
        if !stream.config.enabled {
            return None;
        }
        let guard = stream.latest_frame.try_lock()?;
        let frame = guard.clone()?;
        Some((stream.config.clone(), frame))
    }

    /// Update overlay geometry/shape/mirror/rotation/enabled flags for camera slot `0` or `1` live.
    pub fn update_slot_config(&mut self, slot: usize, config: WebcamOverlayConfig) -> bool {
        if let Some(stream) = self.streams.get_mut(slot) {
            stream.config = config;
            true
        } else {
            false
        }
    }

    /// Returns `true` if at least one active camera slot has produced a frame.
    pub fn has_frames(&self) -> bool {
        self.streams.iter().any(|s| {
            s.config.enabled
                && s.latest_frame
                    .try_lock()
                    .is_some_and(|g| g.is_some())
        })
    }

    /// Number of configured active webcam slots (0..=2).
    pub fn active_slots(&self) -> usize {
        self.streams.len()
    }

    /// Stop all webcam capture threads and release camera hardware immediately.
    pub fn stop(mut self) {
        self.teardown();
    }

    fn teardown(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        for stream in &mut self.streams {
            if let Some(h) = stream.thread.take() {
                let _ = h.join();
            }
        }
    }
}

impl Drop for WebcamCapture {
    fn drop(&mut self) {
        self.teardown();
    }
}

fn run_webcam_capture_thread(
    slot_idx: usize,
    requested_device_id: &str,
    stop_flag: Arc<AtomicBool>,
    latest_frame: Arc<Mutex<Option<RgbaFrame>>>,
) {
    let Ok(_mf) = MfSessionGuard::init() else {
        return;
    };

    let reader_setup: Option<(IMFSourceReader, u32, u32)> = (|| -> Option<_> {
        unsafe {
            let mut enum_attrs: Option<IMFAttributes> = None;
            if MFCreateAttributes(&mut enum_attrs, 1).is_err() {
                return None;
            }
            let enum_attrs = enum_attrs?;
            if enum_attrs
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .is_err()
            {
                return None;
            }

            let mut raw_activates: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count: u32 = 0;
            if MFEnumDeviceSources(&enum_attrs, &mut raw_activates, &mut count).is_err()
                || raw_activates.is_null()
                || count == 0
            {
                if !raw_activates.is_null() {
                    CoTaskMemFree(Some(raw_activates as *const _));
                }
                tracing::warn!("Webcam slot {slot_idx}: no camera devices detected");
                return None;
            }

            let mut activates: Vec<IMFActivate> = Vec::with_capacity(count as usize);
            let slice = std::slice::from_raw_parts_mut(raw_activates, count as usize);
            for slot in slice.iter_mut() {
                if let Some(act) = slot.take() {
                    activates.push(act);
                }
            }
            CoTaskMemFree(Some(raw_activates as *const _));

            // Match by exact symbolic link / friendly name, or fall back to `slot_idx`.
            let chosen = if !requested_device_id.is_empty() {
                activates
                    .iter()
                    .position(|act| {
                        let a: IMFAttributes = act.clone().into();
                        let sym = read_attr_string(
                            &a,
                            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                        );
                        let name = read_attr_string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
                        sym.as_deref() == Some(requested_device_id)
                            || name.as_deref() == Some(requested_device_id)
                    })
                    .or_else(|| (slot_idx < activates.len()).then_some(slot_idx))
            } else {
                (slot_idx < activates.len()).then_some(slot_idx)
            };

            let chosen_idx = chosen?;
            let activate = activates.swap_remove(chosen_idx);
            drop(activates);

            let Ok(media_source) = activate.ActivateObject::<IMFMediaSource>() else {
                tracing::warn!("Webcam slot {slot_idx}: ActivateObject(IMFMediaSource) failed");
                return None;
            };

            let mut reader_attrs: Option<IMFAttributes> = None;
            let _ = MFCreateAttributes(&mut reader_attrs, 1);
            if let Some(ref ra) = reader_attrs {
                let _ = ra.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            }

            let Ok(reader) =
                MFCreateSourceReaderFromMediaSource(&media_source, reader_attrs.as_ref())
            else {
                tracing::warn!("Webcam slot {slot_idx}: MFCreateSourceReaderFromMediaSource failed");
                return None;
            };

            // Request RGB32 output so Media Foundation converts YUY2/NV12/MJPG automatically.
            let stream_id = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            if let Ok(rgb_type) = MFCreateMediaType() {
                let _ = rgb_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
                let _ = rgb_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32);
                let _ = reader.SetCurrentMediaType(stream_id, None, &rgb_type);
            }

            let (w, h) = reader
                .GetCurrentMediaType(stream_id)
                .ok()
                .and_then(|mt| mt.GetUINT64(&MF_MT_FRAME_SIZE).ok())
                .map(|packed| ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32))
                .unwrap_or((640, 480));

            if w == 0 || h == 0 {
                return None;
            }
            Some((reader, w, h))
        }
    })();

    let Some((reader, width, height)) = reader_setup else {
        return;
    };

    let stream_id = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let expected_bytes = (width as usize) * (height as usize) * 4;

    while !stop_flag.load(Ordering::Acquire) {
        let mut flags: u32 = 0;
        let mut sample_opt = None;
        let read_res = unsafe {
            reader.ReadSample(stream_id, 0, None, Some(&mut flags), None, Some(&mut sample_opt))
        };

        if read_res.is_err() {
            thread::sleep(Duration::from_millis(15));
            continue;
        }

        if let Some(sample) = sample_opt {
            if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len: u32 = 0;
                if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() {
                    if !ptr.is_null() && (cur_len as usize) >= expected_bytes {
                        let raw = unsafe { std::slice::from_raw_parts(ptr, expected_bytes) };
                        // RGB32 from MF camera is BGRA (alpha may be 0 -> force 255).
                        let mut rgba = vec![0u8; expected_bytes];
                        for (src, dst) in raw.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
                            dst[0] = src[2];
                            dst[1] = src[1];
                            dst[2] = src[0];
                            dst[3] = 255;
                        }
                        if let Some(frame) = RgbaFrame::from_vec(width, height, width * 4, rgba) {
                            let old = {
                                let mut guard = latest_frame.lock();
                                guard.replace(frame)
                            };
                            drop(old);
                        }
                    }
                    let _ = unsafe { buf.Unlock() };
                }
            }
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }

    drop(reader);
}

// ============================================================================
// 3. Non-Destructive Post-Compositor (Crop, Mouse, Keys, Webcam PiP, Progress)
// ============================================================================

/// Parameters driving [`composite_recording_frame`] for non-destructive playback/export rendering.
pub struct FrameCompositeParams<'a> {
    /// Virtual-desktop physical origin of the captured frame (supports negative multi-monitor coords).
    pub capture_origin: PhysicalPoint,
    /// Optional spatial crop inside frame coordinates (`0..width, 0..height`).
    pub crop: Option<CropRect>,
    /// Original recording timestamp of this frame in milliseconds.
    pub timestamp_ms: u64,
    /// Elapsed milliseconds within the exported (trimmed/speed-scaled) timeline.
    pub export_elapsed_ms: u64,
    /// Total milliseconds of the exported (trimmed/speed-scaled) clip.
    pub export_total_ms: u64,
    /// All input events recorded alongside the clip.
    pub events: &'a [RecordedInputEvent],
    /// `[PRO/PAID]` Mouse cursor, trajectory smoothing, click ripple, and scroll styling.
    pub mouse_style: &'a MouseOverlayStyle,
    /// `[PRO/PAID]` Keystroke pill overlay styling (4 categories, merging, history, dwell).
    pub key_style: &'a KeyOverlayStyle,
    /// Optional progress bar or countdown timer overlay.
    pub progress_style: &'a ProgressOverlayStyle,
    /// Up to 2 `[PRO/PAID]` webcam PiP overlays (rect/circle + pan + rotate + mirror + border).
    pub webcams: &'a [(WebcamOverlayConfig, RgbaFrame)],
}

/// Apply non-destructive Spatial Crop, Dual Webcam PiP, Mouse Cursor + Click Ripples + Scroll
/// Indicator, Keystroke Overlay Pill Badges, and Progress Bar / Countdown Timer onto `base`.
pub fn composite_recording_frame(
    base: &RgbaFrame,
    params: &FrameCompositeParams<'_>,
) -> RgbaFrame {
    // 1. Spatial Crop (translating subsequent overlay coordinates by `crop_offset`).
    let (cropped_frame, crop_offset) = if let Some(crop_rect) = params.crop {
        if let Some(cropped) = base.crop(crop_rect) {
            let off = PhysicalPoint::new(
                cropped.origin.x - base.origin.x,
                cropped.origin.y - base.origin.y,
            );
            (cropped, off)
        } else {
            (base.clone(), PhysicalPoint::default())
        }
    } else {
        (base.clone(), PhysicalPoint::default())
    };

    let width = cropped_frame.width;
    let height = cropped_frame.height;
    let mut canvas = extract_tight_rgba(&cropped_frame);

    // 2. Dual Webcam PiP Overlays (up to 2 enabled cameras).
    for (cfg, cam_frame) in params.webcams.iter().filter(|(c, _)| c.enabled).take(2) {
        composite_webcam_pip(&mut canvas, width, height, cfg, cam_frame, crop_offset);
    }

    // 3. Mouse Click Ripples, Scroll Indicators, and Cursor Arrow.
    composite_mouse_overlay(
        &mut canvas,
        width,
        height,
        params.capture_origin,
        crop_offset,
        params.timestamp_ms,
        params.events,
        params.mouse_style,
    );

    // 4. Keystroke Overlay Pill Badges.
    if params.key_style.enabled {
        composite_keystroke_overlay(
            &mut canvas,
            width,
            height,
            params.timestamp_ms,
            params.events,
            params.key_style,
        );
    }

    // 5. Progress Bar or Countdown Timer Overlay.
    draw_progress_overlay(
        &mut canvas,
        width,
        height,
        params.progress_style,
        params.export_elapsed_ms,
        params.export_total_ms,
    );

    let mut out = RgbaFrame::from_vec(width, height, width * 4, canvas)
        .unwrap_or_else(|| cropped_frame.clone());
    out.origin = cropped_frame.origin;
    out.dpi_scale = cropped_frame.dpi_scale;
    out.hdr_applied = cropped_frame.hdr_applied;
    out
}

/// Composite a single `[PRO/PAID]` Webcam PiP frame onto `canvas` with rotation, horizontal
/// mirror, cover-fit bilinear scaling, Rectangle/Circle mask (with circular inner pan), and border.
fn composite_webcam_pip(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    cfg: &WebcamOverlayConfig,
    cam_frame: &RgbaFrame,
    crop_offset: PhysicalPoint,
) {
    if cam_frame.width == 0
        || cam_frame.height == 0
        || cfg.bounds.width == 0
        || cfg.bounds.height == 0
    {
        return;
    }

    let tf = ImageTransform {
        rotation_steps: cfg.rotation_steps % 4,
        flip_h: cfg.mirror_horizontal,
        ..ImageTransform::default()
    };
    let transformed = cam_frame.apply_transform(&tf);
    let src_w = transformed.width as f32;
    let src_h = transformed.height as f32;

    let dst_x = cfg.bounds.x - crop_offset.x;
    let dst_y = cfg.bounds.y - crop_offset.y;
    let dst_w = cfg.bounds.width as f32;
    let dst_h = cfg.bounds.height as f32;

    // Cover-fit scale so the webcam fills the PiP bounds without distortion or letterboxing.
    let scale = (dst_w / src_w).max(dst_h / src_h);
    let scaled_w = src_w * scale;
    let scaled_h = src_h * scale;
    let extra_x = (scaled_w - dst_w).max(0.0);
    let extra_y = (scaled_h - dst_h).max(0.0);

    let (pan_px_x, pan_px_y) = match cfg.shape {
        WebcamShape::Circle { pan_x, pan_y } => {
            // Interpret pan_x/pan_y in [-1.0..=1.0] (or direct pixels if magnitude > 1.0).
            let px = if pan_x.abs() <= 1.0 {
                pan_x * (extra_x * 0.5 + dst_w * 0.25)
            } else {
                pan_x
            };
            let py = if pan_y.abs() <= 1.0 {
                pan_y * (extra_y * 0.5 + dst_h * 0.25)
            } else {
                pan_y
            };
            (px, py)
        }
        WebcamShape::Rectangle { .. } => (0.0, 0.0),
    };

    let cx = dst_x as f32 + dst_w * 0.5;
    let cy = dst_y as f32 + dst_h * 0.5;
    let bw = cfg.border_width.max(0.0);

    let min_x = ((dst_x as f32 - bw - 1.5).floor() as i32).max(0);
    let min_y = ((dst_y as f32 - bw - 1.5).floor() as i32).max(0);
    let max_x = ((dst_x as f32 + dst_w + bw + 1.5).ceil() as i32).min(canvas_w as i32 - 1);
    let max_y = ((dst_y as f32 + dst_h + bw + 1.5).ceil() as i32).min(canvas_h as i32 - 1);

    let circle_radius = dst_w.min(dst_h) * 0.5;

    for py in min_y..=max_y {
        let fy = py as f32 + 0.5;
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let sdf = match cfg.shape {
                WebcamShape::Rectangle { corner_radius } => {
                    let r = corner_radius.clamp(0.0, circle_radius);
                    sdf_rounded_box(fx, fy, cx, cy, dst_w * 0.5, dst_h * 0.5, r)
                }
                WebcamShape::Circle { .. } => {
                    ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - circle_radius
                }
            };

            let fill_cov = (0.5 - sdf).clamp(0.0, 1.0);
            if fill_cov > 0.0 {
                // Map canvas coordinate back to source webcam pixel with bilinear sampling.
                let u_in_scaled = (fx - dst_x as f32) + extra_x * 0.5 + pan_px_x;
                let v_in_scaled = (fy - dst_y as f32) + extra_y * 0.5 + pan_px_y;
                let sx = (u_in_scaled / scale).clamp(0.0, src_w - 1.001);
                let sy = (v_in_scaled / scale).clamp(0.0, src_h - 1.001);
                let sampled = sample_bilinear_rgba(&transformed, sx, sy);
                blend_pixel(canvas, canvas_w, canvas_h, px, py, sampled, fill_cov);
            }

            if bw > 0.0 && cfg.border_color.a > 0 {
                let border_dist = sdf.abs() - bw * 0.5;
                let border_cov = (0.5 - border_dist).clamp(0.0, 1.0);
                if border_cov > 0.0 {
                    blend_pixel(
                        canvas,
                        canvas_w,
                        canvas_h,
                        px,
                        py,
                        cfg.border_color,
                        border_cov,
                    );
                }
            }
        }
    }
}

fn sample_bilinear_rgba(frame: &RgbaFrame, x: f32, y: f32) -> RgbaColor {
    let x0 = (x.floor() as u32).min(frame.width - 1);
    let y0 = (y.floor() as u32).min(frame.height - 1);
    let x1 = (x0 + 1).min(frame.width - 1);
    let y1 = (y0 + 1).min(frame.height - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;

    let p00 = frame.pixel_at(x0, y0).unwrap_or(RgbaColor::BLACK);
    let p10 = frame.pixel_at(x1, y0).unwrap_or(p00);
    let p01 = frame.pixel_at(x0, y1).unwrap_or(p00);
    let p11 = frame.pixel_at(x1, y1).unwrap_or(p00);

    let lerp = |a: u8, b: u8, c: u8, d: u8| -> u8 {
        let top = a as f32 + (b as f32 - a as f32) * fx;
        let bot = c as f32 + (d as f32 - c as f32) * fx;
        (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8
    };

    RgbaColor::rgba(
        lerp(p00.r, p10.r, p01.r, p11.r),
        lerp(p00.g, p10.g, p01.g, p11.g),
        lerp(p00.b, p10.b, p01.b, p11.b),
        lerp(p00.a, p10.a, p01.a, p11.a),
    )
}

#[allow(clippy::too_many_arguments)]
fn composite_mouse_overlay(
    canvas: &mut [u8],
    width: u32,
    height: u32,
    capture_origin: PhysicalPoint,
    crop_offset: PhysicalPoint,
    timestamp_ms: u64,
    events: &[RecordedInputEvent],
    style: &MouseOverlayStyle,
) {
    let to_local = |pt: PhysicalPoint| -> (f32, f32) {
        (
            (pt.x - capture_origin.x - crop_offset.x) as f32,
            (pt.y - capture_origin.y - crop_offset.y) as f32,
        )
    };

    let speed = style.animation_speed.clamp(0.25, 4.0);
    let ripple_dur_ms = (420.0 / speed).round() as u64;
    let wheel_dur_ms = (380.0 / speed).round() as u64;

    // 1. Collect active click press events within `[timestamp_ms - ripple_dur_ms, timestamp_ms]`.
    let mut active_clicks: Vec<(u64, RecordedMouseButton, PhysicalPoint)> = Vec::new();
    for ev in events {
        if ev.timestamp_ms > timestamp_ms {
            continue;
        }
        if timestamp_ms.saturating_sub(ev.timestamp_ms) > ripple_dur_ms {
            continue;
        }
        if let InputEventKind::MouseButton {
            pos,
            button,
            pressed: true,
        } = ev.kind
        {
            let enabled = match button {
                RecordedMouseButton::Left => style.show_left_click,
                RecordedMouseButton::Right => style.show_right_click,
                RecordedMouseButton::Middle => style.show_middle_click,
            };
            if enabled {
                active_clicks.push((ev.timestamp_ms, button, pos));
            }
        }
    }

    // Simplify rapid repeated clicks of the same button within 180 ms when enabled.
    if style.simplify_rapid_clicks && active_clicks.len() > 1 {
        let mut filtered: Vec<(u64, RecordedMouseButton, PhysicalPoint)> = Vec::new();
        for &(ts, btn, pos) in &active_clicks {
            let superseded = active_clicks.iter().any(|&(other_ts, other_btn, _)| {
                other_btn == btn && other_ts > ts && other_ts.saturating_sub(ts) <= 180
            });
            if !superseded {
                filtered.push((ts, btn, pos));
            }
        }
        active_clicks = filtered;
    }

    // Draw click ripple rings (distinct per L/R/M button).
    let scale = style.cursor_scale.clamp(0.4, 4.0);
    for (ts, btn, pos) in active_clicks {
        let age = timestamp_ms.saturating_sub(ts) as f32;
        let t = (age / (ripple_dur_ms.max(1) as f32)).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t) * (1.0 - t);
        let fade = 1.0 - t;
        let (lx, ly) = to_local(pos);

        let base_col = match btn {
            RecordedMouseButton::Left => style.left_click_color,
            RecordedMouseButton::Right => style.right_click_color,
            RecordedMouseButton::Middle => style.middle_click_color,
        };
        let alpha = ((base_col.a as f32) * fade).round().clamp(0.0, 255.0) as u8;
        let ring_col = base_col.with_alpha(alpha);
        let outer_radius = (6.0 + 22.0 * ease) * scale;
        let thickness = (3.2 * (1.0 - 0.45 * t)).max(1.2) * scale;

        draw_ring(canvas, width, height, lx, ly, outer_radius, thickness, ring_col);
        match btn {
            RecordedMouseButton::Left => {
                let flash_a = ((base_col.a as f32) * 0.25 * fade).round() as u8;
                fill_circle(
                    canvas,
                    width,
                    height,
                    lx,
                    ly,
                    outer_radius * 0.55,
                    base_col.with_alpha(flash_a),
                );
            }
            RecordedMouseButton::Right => {
                // Distinct double concentric ring for right-click.
                let inner_r = (3.0 + 13.0 * ease) * scale;
                draw_ring(
                    canvas,
                    width,
                    height,
                    lx,
                    ly,
                    inner_r,
                    (thickness * 0.75).max(1.0),
                    ring_col,
                );
            }
            RecordedMouseButton::Middle => {
                // Distinct center dot + ring for middle-click.
                fill_circle(
                    canvas,
                    width,
                    height,
                    lx,
                    ly,
                    3.5 * scale,
                    base_col.with_alpha(alpha),
                );
            }
        }
    }

    // 2. Scroll Wheel Indicator.
    if style.show_wheel {
        if let Some(ev) = events.iter().rev().find(|e| {
            e.timestamp_ms <= timestamp_ms
                && timestamp_ms.saturating_sub(e.timestamp_ms) <= wheel_dur_ms
                && matches!(e.kind, InputEventKind::MouseWheel { .. })
        }) {
            if let InputEventKind::MouseWheel {
                pos,
                delta_x,
                delta_y,
            } = ev.kind
            {
                let age = timestamp_ms.saturating_sub(ev.timestamp_ms) as f32;
                let fade = (1.0 - age / (wheel_dur_ms.max(1) as f32)).clamp(0.0, 1.0);
                let (lx, ly) = to_local(pos);
                let glyph = if delta_y > 0 {
                    "↑"
                } else if delta_y < 0 {
                    "↓"
                } else if delta_x > 0 {
                    "→"
                } else {
                    "←"
                };
                let font_size = (14.0 * scale).clamp(10.0, 28.0);
                let (tw, th) = measure_text(glyph, font_size);
                let pad = (4.0 * scale).round() as i32;
                let bx = (lx + 16.0 * scale).round() as i32;
                let by = (ly - th as f32 * 0.5).round() as i32;
                let bg_a = (200.0 * fade).round() as u8;
                let fg_a = (255.0 * fade).round() as u8;
                fill_rounded_rect(
                    canvas,
                    width,
                    height,
                    (bx - pad) as f32,
                    (by - pad) as f32,
                    (tw + pad * 2) as f32,
                    (th + pad * 2) as f32,
                    6.0,
                    RgbaColor::rgba(24, 24, 30, bg_a),
                    None,
                );
                draw_text(
                    canvas,
                    width,
                    height,
                    bx,
                    by,
                    glyph,
                    font_size,
                    RgbaColor::rgba(255, 255, 255, fg_a),
                );
            }
        }
    }

    // 3. Smooth Cursor Position & Arrow Rendering.
    if style.show_cursor {
        if let Some((cx, cy)) = resolve_cursor_position(events, timestamp_ms, style.smooth_trajectory)
        {
            let lx = cx - (capture_origin.x + crop_offset.x) as f32;
            let ly = cy - (capture_origin.y + crop_offset.y) as f32;
            draw_cursor_arrow(canvas, width, height, lx, ly, scale);
        }
    }
}

/// Interpolate (and optionally Gaussian-smooth) the recorded pointer trajectory at `timestamp_ms`.
fn resolve_cursor_position(
    events: &[RecordedInputEvent],
    timestamp_ms: u64,
    smooth: bool,
) -> Option<(f32, f32)> {
    let extract_pt = |ev: &RecordedInputEvent| -> Option<(u64, f32, f32)> {
        match ev.kind {
            InputEventKind::MouseMove { pos }
            | InputEventKind::MouseButton { pos, .. }
            | InputEventKind::MouseWheel { pos, .. } => {
                Some((ev.timestamp_ms, pos.x as f32, pos.y as f32))
            }
            InputEventKind::KeyPress { .. } => None,
        }
    };

    if smooth {
        // Weighted Gaussian average across a ±45 ms window around `timestamp_ms`.
        const HALF_WINDOW: i64 = 45;
        let sigma = 22.0f32;
        let mut w_sum = 0.0f32;
        let mut x_sum = 0.0f32;
        let mut y_sum = 0.0f32;
        for ev in events {
            if let Some((ts, x, y)) = extract_pt(ev) {
                let dt = (ts as i64) - (timestamp_ms as i64);
                if dt.abs() <= HALF_WINDOW {
                    let w = (-(dt as f32).powi(2) / (2.0 * sigma * sigma)).exp();
                    w_sum += w;
                    x_sum += x * w;
                    y_sum += y * w;
                }
            }
        }
        if w_sum > 1e-5 {
            return Some((x_sum / w_sum, y_sum / w_sum));
        }
    }

    // Linear interpolation between bracketing pointer samples, or hold latest prior sample.
    let mut prev: Option<(u64, f32, f32)> = None;
    let mut next: Option<(u64, f32, f32)> = None;
    for ev in events {
        if let Some(sample) = extract_pt(ev) {
            if sample.0 <= timestamp_ms {
                prev = Some(sample);
            } else {
                next = Some(sample);
                break;
            }
        }
    }

    match (prev, next) {
        (Some((t0, x0, y0)), Some((t1, x1, y1))) if t1 > t0 => {
            let alpha = (timestamp_ms - t0) as f32 / (t1 - t0) as f32;
            Some((x0 + (x1 - x0) * alpha, y0 + (y1 - y0) * alpha))
        }
        (Some((_, x, y)), _) => Some((x, y)),
        (None, Some((_, x, y))) => Some((x, y)),
        (None, None) => None,
    }
}

/// Active rendered keystroke pill after filtering and consecutive-character merging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveKeyPill {
    pub text: String,
    pub last_ts_ms: u64,
    pub category: KeyCategory,
    pub merged_count: usize,
}

/// Build the visible list of keystroke pills at `timestamp_ms` honoring all 4 PixPin category
/// toggles, consecutive alphanumeric merging (`max_merged_chars`), dwell time, and history limit.
pub(crate) fn build_active_key_pills(
    events: &[RecordedInputEvent],
    timestamp_ms: u64,
    style: &KeyOverlayStyle,
) -> Vec<ActiveKeyPill> {
    if !style.enabled {
        return Vec::new();
    }
    let dwell_ms = u64::from(style.display_duration_secs.clamp(1, 10)) * 1000;
    let max_history = usize::from(style.max_history_items.clamp(1, 10));
    let max_merged = usize::from(style.max_merged_chars.clamp(1, 50));

    let mut pills: Vec<ActiveKeyPill> = Vec::new();

    for ev in events {
        if ev.timestamp_ms > timestamp_ms {
            continue;
        }
        let InputEventKind::KeyPress {
            ref label,
            category,
            ..
        } = ev.kind
        else {
            continue;
        };

        let allowed = match category {
            KeyCategory::Alphanumeric => style.show_alphanumeric,
            KeyCategory::Modifier => style.show_modifiers,
            KeyCategory::ShortcutCombo => style.show_combos,
            KeyCategory::FunctionOther => style.show_function_keys,
        };
        if !allowed {
            continue;
        }

        // Merge consecutive Alphanumeric key presses into one pill up to `max_merged_chars`.
        let merged = if category == KeyCategory::Alphanumeric {
            if let Some(last) = pills.last_mut() {
                if last.category == KeyCategory::Alphanumeric
                    && last.merged_count < max_merged
                    && ev.timestamp_ms.saturating_sub(last.last_ts_ms) <= 900
                {
                    last.text.push_str(label);
                    last.last_ts_ms = ev.timestamp_ms;
                    last.merged_count += 1;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };

        if !merged {
            pills.push(ActiveKeyPill {
                text: label.clone(),
                last_ts_ms: ev.timestamp_ms,
                category,
                merged_count: 1,
            });
        }
    }

    // Keep only pills still within their dwell window, capped to the most recent `max_history`.
    pills.retain(|p| timestamp_ms.saturating_sub(p.last_ts_ms) <= dwell_ms);
    if pills.len() > max_history {
        let drop_count = pills.len() - max_history;
        pills.drain(0..drop_count);
    }
    pills
}

fn composite_keystroke_overlay(
    canvas: &mut [u8],
    width: u32,
    height: u32,
    timestamp_ms: u64,
    events: &[RecordedInputEvent],
    style: &KeyOverlayStyle,
) {
    let pills = build_active_key_pills(events, timestamp_ms, style);
    if pills.is_empty() {
        return;
    }

    let dwell_ms = u64::from(style.display_duration_secs.clamp(1, 10)) * 1000;
    let font_size = style.font_size.clamp(7.0, 48.0);
    let pad_x = (font_size * 0.55).round() as i32;
    let pad_y = (font_size * 0.35).round() as i32;
    let gap_x = (font_size * 0.35).round().max(4.0) as i32;
    let margin = 12i32;

    // Measure pills horizontally along the bottom edge (wrapping left if needed).
    let mut measured: Vec<(&ActiveKeyPill, i32, i32, f32)> = Vec::with_capacity(pills.len());
    let mut total_w = 0i32;
    let mut max_h = 0i32;

    for pill in &pills {
        let (tw, th) = measure_text(&pill.text, font_size);
        let pw = tw + pad_x * 2;
        let ph = th + pad_y * 2;
        let age = timestamp_ms.saturating_sub(pill.last_ts_ms);
        let fade = if dwell_ms > 250 && age > dwell_ms - 250 {
            ((dwell_ms - age) as f32 / 250.0).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if total_w > 0 {
            total_w += gap_x;
        }
        total_w += pw;
        max_h = max_h.max(ph);
        measured.push((pill, pw, ph, fade));
    }

    let mut cur_x = ((width as i32 - total_w) / 2).max(margin);
    let base_y = (height as i32 - max_h - margin - 8).max(4);

    for (pill, pw, ph, fade) in measured {
        if cur_x + pw > width as i32 - 2 && cur_x > margin {
            break;
        }
        let bg = style
            .background_color
            .with_alpha(((style.background_color.a as f32) * fade).round() as u8);
        let fg = style
            .text_color
            .with_alpha(((style.text_color.a as f32) * fade).round() as u8);
        let border = RgbaColor::rgba(255, 255, 255, (50.0 * fade).round() as u8);

        fill_rounded_rect(
            canvas,
            width,
            height,
            cur_x as f32,
            base_y as f32,
            pw as f32,
            ph as f32,
            (ph as f32 * 0.28).min(8.0),
            bg,
            Some((1.0, border)),
        );
        draw_text(
            canvas,
            width,
            height,
            cur_x + pad_x,
            base_y + pad_y,
            &pill.text,
            font_size,
            fg,
        );
        cur_x += pw + gap_x;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystroke_pills_filter_merge_history_and_dwell() {
        let events = vec![
            RecordedInputEvent {
                timestamp_ms: 100,
                kind: InputEventKind::KeyPress {
                    vk_code: 0x41,
                    label: "A".into(),
                    category: KeyCategory::Alphanumeric,
                },
            },
            RecordedInputEvent {
                timestamp_ms: 200,
                kind: InputEventKind::KeyPress {
                    vk_code: 0x42,
                    label: "B".into(),
                    category: KeyCategory::Alphanumeric,
                },
            },
            RecordedInputEvent {
                timestamp_ms: 300,
                kind: InputEventKind::KeyPress {
                    vk_code: 0x43,
                    label: "C".into(),
                    category: KeyCategory::Alphanumeric,
                },
            },
            RecordedInputEvent {
                timestamp_ms: 400,
                kind: InputEventKind::KeyPress {
                    vk_code: 0x44,
                    label: "D".into(),
                    category: KeyCategory::Alphanumeric,
                },
            },
            RecordedInputEvent {
                timestamp_ms: 500,
                kind: InputEventKind::KeyPress {
                    vk_code: 0x11,
                    label: "Ctrl".into(),
                    category: KeyCategory::Modifier,
                },
            },
            RecordedInputEvent {
                timestamp_ms: 600,
                kind: InputEventKind::KeyPress {
                    vk_code: 0x53,
                    label: "Ctrl+S".into(),
                    category: KeyCategory::ShortcutCombo,
                },
            },
            RecordedInputEvent {
                timestamp_ms: 700,
                kind: InputEventKind::KeyPress {
                    vk_code: 0x74,
                    label: "F5".into(),
                    category: KeyCategory::FunctionOther,
                },
            },
        ];

        // 1. Merge up to max_merged_chars = 3 -> "ABC" then "D", plus Modifier/Combo/Function,
        //    capped to max_history_items = 3 -> ["Ctrl", "Ctrl+S", "F5"].
        let style = KeyOverlayStyle {
            max_merged_chars: 3,
            max_history_items: 3,
            display_duration_secs: 2,
            ..KeyOverlayStyle::default()
        };
        let pills = build_active_key_pills(&events, 900, &style);
        let texts: Vec<&str> = pills.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, vec!["Ctrl", "Ctrl+S", "F5"]);

        // 2. With max_history_items = 5, verify merging split at 3 chars ("ABC", "D").
        let style_all = KeyOverlayStyle {
            max_merged_chars: 3,
            max_history_items: 5,
            display_duration_secs: 2,
            ..KeyOverlayStyle::default()
        };
        let pills_all = build_active_key_pills(&events, 900, &style_all);
        let texts_all: Vec<&str> = pills_all.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts_all, vec!["ABC", "D", "Ctrl", "Ctrl+S", "F5"]);

        // 3. Filter out modifiers & function keys.
        let filtered = KeyOverlayStyle {
            show_modifiers: false,
            show_function_keys: false,
            max_merged_chars: 5,
            max_history_items: 5,
            display_duration_secs: 2,
            ..KeyOverlayStyle::default()
        };
        let pills_f = build_active_key_pills(&events, 900, &filtered);
        let texts_f: Vec<&str> = pills_f.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts_f, vec!["ABCD", "Ctrl+S"]);

        // 4. Dwell expiration: after 2s past 700ms (at t = 3000ms), all pills expired.
        let expired = build_active_key_pills(&events, 3000, &style_all);
        assert!(expired.is_empty());
    }
}
