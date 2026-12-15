//! Global Win32 Hotkey Manager (`RegisterHotKey` + lazy `WH_KEYBOARD_LL` fallback for `PrtSc`
//! and conflicted shortcuts like `Win+Shift+S`), Windows 11 `PrintScreenKeyForSnippingEnabled`
//! helpers, Wildcard Process Ignore Filter, Fullscreen D3D Game Detection
//! (`QUNS_RUNNING_D3D_FULL_SCREEN` only), `toggleWindowTopmostUnderMouse`, and Copy-Macro Guard.

use core_types::config::{
    ActionShortcutEntry, BuiltInShortcutsConfig, ShortcutsAndActionsSettings,
};
use crossbeam_channel::{bounded, Sender};
use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, SendInput, UnregisterHotKey, HOT_KEY_MODIFIERS, INPUT,
    INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_SNAPSHOT,
};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetAncestor, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetWindowLongPtrW, GetWindowThreadProcessId, PeekMessageW, PostMessageW, PostThreadMessageW,
    SetWindowPos, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WindowFromPoint,
    GA_ROOT, GWL_EXSTYLE, HHOOK, HWND_NOTOPMOST, HWND_TOPMOST, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    MSG, PM_NOREMOVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN,
    WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER, WS_EX_TOPMOST,
};

/// Custom window message posted by the lazy `WH_KEYBOARD_LL` fallback hook when a conflicted
/// hotkey (such as `PrtSc` owned by Windows 11 Snipping Tool or `Win+Shift+S`) is triggered.
/// `wparam` carries the action ID resolved by the same table as `WM_HOTKEY`.
pub const WM_APP_LL_HOTKEY: u32 = WM_APP + 25;

// Private messages can use IDs above the Win32 RegisterHotKey range. Never reset
// these on unregister: an old WM_APP_LL_HOTKEY may still be queued in the shell.
const FIRST_LL_ID: i32 = 0x1_0000;

const PRTSC_REG_SUBKEY: &str = r"Control Panel\Keyboard";
const PRTSC_REG_VALUE: &str = "PrintScreenKeyForSnippingEnabled";
const VK_SUPPRESS_START_MENU: VIRTUAL_KEY = VIRTUAL_KEY(0xFF);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl ParsedHotkey {
    #[inline]
    pub fn ctrl(&self) -> bool {
        (self.modifiers & MOD_CONTROL.0) != 0
    }
    #[inline]
    pub fn shift(&self) -> bool {
        (self.modifiers & MOD_SHIFT.0) != 0
    }
    #[inline]
    pub fn alt(&self) -> bool {
        (self.modifiers & MOD_ALT.0) != 0
    }
    #[inline]
    pub fn win(&self) -> bool {
        (self.modifiers & MOD_WIN.0) != 0
    }
}

/// Parse global hotkey strings like `"Ctrl+1"`, `"PrtSc"`, `"PrintScreen"`, `"SysRq"`,
/// `"Win+Shift+S"`, `"Ctrl++"`, `"Ctrl+;"`, `"Ctrl+Numpad0"`, `"Pause"`, `"F12"`.
///
/// Rejects invalid tokens (`"Ctrl+Bogus+A"`), duplicate main keys (`"Ctrl+A+B"`), and
/// modifier-only specs (`"Ctrl"`).
pub fn parse_hotkey(spec: &str) -> Option<ParsedHotkey> {
    let chord = BuiltInShortcutsConfig::parse_chord(spec)?;
    // Global hotkeys require a non-modifier primary key.
    if matches!(chord.vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
        return None;
    }
    let mut mods = MOD_NOREPEAT.0;
    if chord.ctrl {
        mods |= MOD_CONTROL.0;
    }
    if chord.shift {
        mods |= MOD_SHIFT.0;
    }
    if chord.alt {
        mods |= MOD_ALT.0;
    }
    if chord.win {
        mods |= MOD_WIN.0;
    }
    Some(ParsedHotkey {
        modifiers: mods,
        vk: chord.vk as u32,
    })
}

/// Query Windows 11 `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled`.
/// Returns `true` when Windows Snipping Tool is configured to intercept the `PrtSc` key.
pub fn query_win11_prtsc_snipping_enabled() -> bool {
    unsafe {
        let sub_w = to_wide(PRTSC_REG_SUBKEY);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let val_w = to_wide(PRTSC_REG_VALUE);
        let mut reg_type = REG_VALUE_TYPE::default();
        let mut data = 0u32;
        let mut data_len = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut reg_type),
            Some((&mut data as *mut u32) as *mut u8),
            Some(&mut data_len),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && reg_type == REG_DWORD && data != 0
    }
}

/// Set Windows 11 `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled` (`0` or `1`).
pub fn set_win11_prtsc_snipping_enabled(enabled: bool) -> Result<(), String> {
    unsafe {
        let sub_w = to_wide(PRTSC_REG_SUBKEY);
        let mut hkey = HKEY::default();
        let st = RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()), &mut hkey);
        if st.is_err() {
            return Err(format!("打开键盘注册表项失败: {st:?}"));
        }
        let val_w = to_wide(PRTSC_REG_VALUE);
        let dword: u32 = if enabled { 1 } else { 0 };
        let bytes = dword.to_le_bytes();
        let res = RegSetValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            Some(0),
            REG_DWORD,
            Some(&bytes),
        );
        let _ = RegCloseKey(hkey);
        if res.is_err() {
            Err(format!("写入 PrintScreen 注册表项失败: {res:?}"))
        } else {
            Ok(())
        }
    }
}

/// Return `(win11_snipping_claims_prtsc, status_zh)` for Settings Tab 9 display.
pub fn describe_prtsc_status(intercept_enabled: bool, ll_fallback_active: bool) -> (bool, String) {
    let win_snipping = query_win11_prtsc_snipping_enabled();
    let msg = if !intercept_enabled {
        if win_snipping {
            "系统截图工具当前接管 PrtSc（点影未接管）".to_string()
        } else {
            "PrtSc 接管已关闭（仅当快捷键绑定 PrtSc 时生效）".to_string()
        }
    } else if win_snipping {
        if ll_fallback_active {
            "Windows 11 截图工具占用 PrtSc — 点影已通过低级钩子自动接管".to_string()
        } else {
            "检测到 Windows 11 截图工具占用 PrtSc，应用后将自动启用低级钩子接管".to_string()
        }
    } else if ll_fallback_active {
        "PrtSc 已由点影通过低级钩子接管（绕过其他程序冲突）".to_string()
    } else {
        "PrtSc 已就绪（点影已原生零开销注册，Windows 截图工具未占用）".to_string()
    };
    (win_snipping, msg)
}

/// Case-insensitive wildcard matcher (`*` and `?`) for process names & full executable paths.
pub fn wildcard_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Check whether a process name or full path matches any entry in an ignore list.
pub fn is_process_ignored(ignore_list: &[String], process_name: &str, full_path: &str) -> bool {
    ignore_list.iter().any(|raw| {
        let pat = raw.trim();
        if pat.is_empty() {
            return false;
        }
        if pat.contains('\\') || pat.contains('/') {
            wildcard_match_ci(pat, full_path)
        } else {
            wildcard_match_ci(pat, process_name)
                || wildcard_match_ci(&format!("{pat}.exe"), process_name)
        }
    })
}

/// Query `(process_name, full_exe_path)` for a given HWND.
pub fn query_window_process(hwnd: HWND) -> Option<(String, String)> {
    if hwnd.is_invalid() {
        return None;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(hproc);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let name = full
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&full)
            .to_string();
        Some((name, full))
    }
}

/// Returns `true` ONLY when Windows reports an exclusive fullscreen Direct3D game
/// (`QUNS_RUNNING_D3D_FULL_SCREEN`). Never treats `QUNS_BUSY` (fullscreen browser/video/IDE)
/// as a game so hotkeys stay responsive everywhere else!
pub fn is_fullscreen_game_active() -> bool {
    unsafe {
        matches!(
            SHQueryUserNotificationState(),
            Ok(QUNS_RUNNING_D3D_FULL_SCREEN)
        )
    }
}

/// Toggle `WS_EX_TOPMOST` on the top-level window currently under the mouse cursor
/// (matching PixPin's `pixpin.toggleWindowTopmostUnderMouse()`).
pub fn toggle_window_topmost_under_mouse() -> bool {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        let child = WindowFromPoint(pt);
        if child.is_invalid() {
            return false;
        }
        let root = GetAncestor(child, GA_ROOT);
        let target = if root.is_invalid() { child } else { root };
        let ex = GetWindowLongPtrW(target, GWL_EXSTYLE) as u32;
        let is_topmost = (ex & WS_EX_TOPMOST.0) != 0;
        let insert_after = if is_topmost {
            HWND_NOTOPMOST
        } else {
            HWND_TOPMOST
        };
        SetWindowPos(
            target,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

// ============================================================================
// Lazy `WH_KEYBOARD_LL` Fallback Hook (0 threads spawned unless actually needed)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LlHotkeyBinding {
    pub id: i32,
    pub parsed: ParsedHotkey,
}

/// Pure unit-testable matcher used by the `WH_KEYBOARD_LL` hook callback.
pub fn match_ll_binding(
    bindings: &[LlHotkeyBinding],
    vk: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
) -> Option<LlHotkeyBinding> {
    bindings.iter().copied().find(|b| {
        b.parsed.vk == vk
            && b.parsed.ctrl() == ctrl
            && b.parsed.shift() == shift
            && b.parsed.alt() == alt
            && b.parsed.win() == win
    })
}

// Windows delivers low-level hooks on the installing thread. Give each worker its
// own queue and lifetime, including when startup fails or times out.
pub(crate) struct MessageThread {
    thread_id: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl MessageThread {
    pub(crate) fn start(
        builder: thread::Builder,
        name: &'static str,
        run: impl FnOnce(&AtomicBool, Sender<Result<(), String>>) + Send + 'static,
    ) -> Result<Self, String> {
        let (ready_tx, ready_rx) = bounded(1);
        let thread_id = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let tid = Arc::clone(&thread_id);
        let stopping = Arc::clone(&stop);
        let join = builder
            .spawn(move || {
                let mut msg = MSG::default();
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
                    tid.store(GetCurrentThreadId(), Ordering::SeqCst);
                }
                // Paired with Drop: either the queue is visible to the caller, or
                // cancellation is visible before the worker can enter GetMessageW.
                if !stopping.load(Ordering::SeqCst) {
                    run(&stopping, ready_tx);
                }
                tid.store(0, Ordering::Release);
            })
            .map_err(|e| format!("启动{name}线程失败: {e}"))?;
        let worker = Self {
            thread_id,
            stop,
            join: Some(join),
        };
        ready_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| format!("{name}线程初始化超时"))??;
        Ok(worker)
    }

    pub(crate) fn post(&self, message: u32) -> bool {
        let tid = self.thread_id.load(Ordering::SeqCst);
        tid != 0 && unsafe { PostThreadMessageW(tid, message, WPARAM(0), LPARAM(0)).is_ok() }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.thread_id.load(Ordering::Acquire) != 0
            && self.join.as_ref().is_some_and(|thread| !thread.is_finished())
    }
}

impl Drop for MessageThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            if !join.is_finished() {
                self.post(WM_QUIT);
            }
            let _ = join.join();
        }
    }
}

struct LlBindings {
    entries: Vec<LlHotkeyBinding>,
    candidates: [bool; 256],
    disabled: AtomicBool,
}

impl LlBindings {
    fn new(entries: Vec<LlHotkeyBinding>, disabled: bool) -> Self {
        let mut candidates = [false; 256];
        for entry in &entries {
            if let Some(candidate) = candidates.get_mut(entry.parsed.vk as usize) {
                *candidate = true;
            }
        }
        Self {
            entries,
            candidates,
            disabled: AtomicBool::new(disabled),
        }
    }
}

struct LlHookState {
    notify_hwnd: isize,
    bindings: Arc<LlBindings>,
    pressed: [Cell<bool>; 256],
}

#[derive(Debug, PartialEq, Eq)]
enum LlDecision {
    Pass,
    Swallow,
    Trigger(LlHotkeyBinding),
}

impl LlHookState {
    fn new(notify_hwnd: isize, bindings: Arc<LlBindings>) -> Self {
        Self {
            notify_hwnd,
            bindings,
            pressed: [const { Cell::new(false) }; 256],
        }
    }

    fn handle_key(
        &self,
        vk: u32,
        is_up: bool,
        modifiers: impl FnOnce() -> (bool, bool, bool, bool),
    ) -> LlDecision {
        if !self.bindings.candidates.get(vk as usize).copied().unwrap_or(false) {
            return LlDecision::Pass;
        }
        let pressed = &self.pressed[vk as usize];
        // Preserve the paired release even if disabled or modifiers changed mid-press.
        if is_up {
            return if pressed.replace(false) {
                LlDecision::Swallow
            } else {
                LlDecision::Pass
            };
        }
        // A swallowed key's auto-repeat must not leak into the foreground app
        // when a modifier is released or the binding is disabled mid-press.
        if pressed.get() {
            return LlDecision::Swallow;
        }
        if self.bindings.disabled.load(Ordering::Acquire) {
            return LlDecision::Pass;
        }
        let (ctrl, shift, alt, win) = modifiers();
        let Some(binding) = match_ll_binding(&self.bindings.entries, vk, ctrl, shift, alt, win) else {
            return LlDecision::Pass;
        };
        pressed.set(true);
        LlDecision::Trigger(binding)
    }
}

thread_local! {
    static LL_HOOK_STATE: OnceCell<LlHookState> = const { OnceCell::new() };
}

struct KeyboardLlFallback {
    worker: MessageThread,
    bindings: Arc<LlBindings>,
}

impl KeyboardLlFallback {
    fn start(
        notify_hwnd: HWND,
        bindings: Vec<LlHotkeyBinding>,
        disabled: bool,
    ) -> Result<Self, String> {
        let bindings = Arc::new(LlBindings::new(bindings, disabled));
        let state = LlHookState::new(notify_hwnd.0 as isize, Arc::clone(&bindings));
        let worker = MessageThread::start(
            thread::Builder::new().name("swiftpin-hotkey-ll".into()),
            "低级键盘钩子",
            move |stop, ready_tx| unsafe {
                LL_HOOK_STATE.with(|slot| {
                    let _ = slot.set(state);
                });
                let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_ll_proc), None, 0) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("安装低级键盘钩子失败: {e}")));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                let mut msg = MSG::default();
                while !stop.load(Ordering::Acquire) && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
            },
        )?;
        Ok(Self { worker, bindings })
    }

    fn set_disabled(&self, disabled: bool) {
        self.bindings.disabled.store(disabled, Ordering::Release);
    }
}

impl Drop for KeyboardLlFallback {
    fn drop(&mut self) {
        self.set_disabled(true);
    }
}

fn suppress_win_start_menu_ll() {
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

fn current_ll_modifiers() -> (bool, bool, bool, bool) {
    let down = |vk: VIRTUAL_KEY| unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 };
    (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU), down(VK_LWIN) || down(VK_RWIN))
}

unsafe extern "system" fn keyboard_ll_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP) {
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if info.flags.0 & LLKHF_INJECTED.0 == 0 {
                let is_up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
                let (decision, hwnd) = LL_HOOK_STATE.with(|slot| {
                    let Some(state) = slot.get() else {
                        return (LlDecision::Pass, 0);
                    };
                    (
                        state.handle_key(info.vkCode, is_up, current_ll_modifiers),
                        state.notify_hwnd,
                    )
                });
                match decision {
                    LlDecision::Pass => {}
                    LlDecision::Swallow => return LRESULT(1),
                    LlDecision::Trigger(binding) => {
                        if binding.parsed.win() {
                            suppress_win_start_menu_ll();
                        }
                        if hwnd != 0 {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(hwnd as *mut _)),
                                    WM_APP_LL_HOTKEY,
                                    WPARAM(binding.id as usize),
                                    LPARAM(0),
                                );
                            }
                        }
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) }
}

// ============================================================================
// HotkeyManager
// ============================================================================

/// Returns `true` when a hotkey that failed `RegisterHotKey` should fall back to the lazy
/// `WH_KEYBOARD_LL` hook (`PrtSc` when takeover is enabled, or `Win+Shift+S`).
/// Regular user shortcuts (e.g. `Ctrl+1`) return `false` so genuine conflicts surface cleanly!
pub fn is_ll_fallback_eligible(parsed: ParsedHotkey, intercept_print_screen: bool) -> bool {
    let is_prtsc = parsed.vk == VK_SNAPSHOT.0 as u32;
    (is_prtsc && intercept_print_screen)
        || (parsed.win() && parsed.shift() && parsed.vk == b'S' as u32)
}

#[derive(Debug, Clone, Default)]
pub struct HotkeyRegistrationReport {
    pub registered: usize,
    pub ll_fallback_count: usize,
    pub conflicts: Vec<(String, String)>, // (action_id, hotkey_spec)
}

/// Manages Win32 `RegisterHotKey` + automatic lazy `WH_KEYBOARD_LL` fallback lifecycle.
pub struct HotkeyManager {
    hwnd: HWND,
    id_to_action: HashMap<i32, ActionShortcutEntry>,
    register_ids: Vec<i32>,
    ll_fallback: Option<KeyboardLlFallback>,
    next_id: i32,
    next_ll_id: i32,
    pub disabled: bool,
}

impl HotkeyManager {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            id_to_action: HashMap::new(),
            register_ids: Vec::new(),
            ll_fallback: None,
            next_id: 100,
            next_ll_id: FIRST_LL_ID,
            disabled: false,
        }
    }

    pub fn is_ll_fallback_active(&self) -> bool {
        self.ll_fallback.as_ref().is_some_and(|ll| ll.worker.is_running())
    }

    pub fn print_screen_status(&self, settings: &ShortcutsAndActionsSettings) -> (bool, String) {
        let prtsc = parse_hotkey("PrtSc");
        let binding = self.id_to_action.iter()
            .find(|(_, action)| action.hotkey.as_deref().and_then(parse_hotkey) == prtsc);
        let windows_enabled = query_win11_prtsc_snipping_enabled();
        let status = if self.disabled {
            "全局快捷键已暂停".into()
        } else if let Some((id, action)) = binding {
            let label = builtin_action_display_name(&action.id).unwrap_or(&action.name);
            if self.register_ids.contains(id) || self.is_ll_fallback_active() {
                format!("已绑定「{label}」")
            } else {
                "监听线程已停止，点击「应用」重新注册".into()
            }
        } else if !settings.intercept_print_screen {
            "接管已关闭".into()
        } else if settings.actions.iter().any(|action| action.hotkey.as_deref().and_then(parse_hotkey) == prtsc) {
            "注册失败，请检查其他应用的按键占用".into()
        } else {
            "当前未绑定，请在上方为截图动作设置 PrtSc".into()
        };
        (windows_enabled, status)
    }

    pub fn hotkey_id_for_action(&self, action_id: &str) -> Option<i32> {
        self.id_to_action
            .iter()
            .find_map(|(&id, entry)| (entry.id == action_id).then_some(id))
    }

    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
        if let Some(ref ll) = self.ll_fallback {
            ll.set_disabled(disabled);
        }
    }

    pub fn unregister_all(&mut self) {
        // The settings recorder needs the hook fully removed, including held-key state.
        self.ll_fallback = None;
        self.clear_registrations();
    }

    fn clear_registrations(&mut self) -> HashMap<i32, ActionShortcutEntry> {
        for id in self.register_ids.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
        }
        // Only the native registrations have Win32's 0xBFFF limit.
        self.next_id = 100;
        std::mem::take(&mut self.id_to_action)
    }

    fn ll_binding_for_reload(
        &mut self,
        index: usize,
        parsed: ParsedHotkey,
        action: &ActionShortcutEntry,
        previous: &HashMap<i32, ActionShortcutEntry>,
    ) -> LlHotkeyBinding {
        if let Some(ll) = &self.ll_fallback {
            if let Some(binding) = ll.bindings.entries.get(index) {
                if binding.parsed == parsed && previous.get(&binding.id) == Some(action) {
                    return *binding;
                }
            }
        }
        let id = self.next_ll_id;
        self.next_ll_id = id.checked_add(1).unwrap_or(FIRST_LL_ID);
        LlHotkeyBinding { id, parsed }
    }

    pub fn reload(&mut self, settings: &ShortcutsAndActionsSettings) -> HotkeyRegistrationReport {
        // Pause dispatch while rebuilding the ID map. Only an unchanged, live
        // fallback may be reused. Explicit unregister_all always joins it.
        if let Some(ll) = &self.ll_fallback {
            ll.set_disabled(true);
        }
        let previous = self.clear_registrations();
        let mut report = HotkeyRegistrationReport::default();
        let mut ll_candidates: Vec<(LlHotkeyBinding, ActionShortcutEntry, String)> = Vec::new();
        let mut win11_claims_prtsc = None;

        for action in &settings.actions {
            // Pausing must release the native registrations to other applications.
            if self.disabled && action.id != "disable_hotkeys" {
                continue;
            }
            let Some(hk_str) = action.hotkey.as_deref().map(str::trim).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(parsed) = parse_hotkey(hk_str) else {
                report
                    .conflicts
                    .push((action.id.clone(), format!("{hk_str} (无效快捷键)")));
                continue;
            };

            let is_prtsc = parsed.vk == VK_SNAPSHOT.0 as u32;
            if is_prtsc && action.id == "capture_prtsc" && !settings.intercept_print_screen {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;

            let force_ll_for_prtsc = is_prtsc
                && settings.intercept_print_screen
                && *win11_claims_prtsc.get_or_insert_with(query_win11_prtsc_snipping_enabled);

            if !force_ll_for_prtsc {
                let ok = unsafe {
                    RegisterHotKey(
                        Some(self.hwnd),
                        id,
                        HOT_KEY_MODIFIERS(parsed.modifiers),
                        parsed.vk,
                    )
                    .is_ok()
                };
                if ok {
                    self.register_ids.push(id);
                    self.id_to_action.insert(id, action.clone());
                    report.registered += 1;
                    continue;
                }
            }

            // `RegisterHotKey` failed (or Windows 11 Snipping Tool claims PrtSc):
            // queue ONLY PrtSc (when takeover enabled) and Win+Shift+S for lazy `WH_KEYBOARD_LL`
            // fallback; all other genuine conflicts (e.g. Ctrl+1) surface in `report.conflicts`!
            let eligible_for_ll = !self.hwnd.is_invalid()
                && is_ll_fallback_eligible(parsed, settings.intercept_print_screen);
            if eligible_for_ll {
                let binding = self.ll_binding_for_reload(
                    ll_candidates.len(),
                    parsed,
                    action,
                    &previous,
                );
                ll_candidates.push((binding, action.clone(), hk_str.to_string()));
            } else {
                report.conflicts.push((action.id.clone(), hk_str.to_string()));
            }
        }

        if ll_candidates.is_empty() {
            self.ll_fallback = None;
        } else {
            let bindings: Vec<_> = ll_candidates.iter().map(|(b, _, _)| *b).collect();
            let reuse = self.ll_fallback.as_ref().is_some_and(|ll| {
                ll.worker.is_running() && ll.bindings.entries == bindings
            });
            if !reuse {
                self.ll_fallback = None;
                self.ll_fallback = KeyboardLlFallback::start(self.hwnd, bindings, true).ok();
            }
            if let Some(ll) = &self.ll_fallback {
                for (binding, action, _) in ll_candidates {
                    self.id_to_action.insert(binding.id, action);
                    report.registered += 1;
                    report.ll_fallback_count += 1;
                }
                // When paused, only the shortcut that resumes input is registered.
                ll.set_disabled(false);
            } else {
                for (_, action, spec) in ll_candidates {
                    report.conflicts.push((action.id, spec));
                }
            }
        }

        report
    }

    /// Resolve a `WM_HOTKEY` or `WM_APP_LL_HOTKEY` id while enforcing disable state,
    /// exclusive fullscreen D3D game suppression, and global/per-action process ignore lists.
    pub fn resolve_triggered(
        &self,
        hotkey_id: i32,
        settings: &ShortcutsAndActionsSettings,
    ) -> Option<&ActionShortcutEntry> {
        let entry = self.id_to_action.get(&hotkey_id)?;
        // Always allow the "disable_hotkeys" toggle itself to re-enable shortcuts!
        if self.disabled && entry.id != "disable_hotkeys" {
            return None;
        }
        if settings.disable_in_fullscreen_games
            && entry.id != "disable_hotkeys"
            && is_fullscreen_game_active()
        {
            return None;
        }
        if !settings.global_ignore_apps.is_empty() || !entry.ignore_apps.is_empty() {
            let fg = unsafe { GetForegroundWindow() };
            if let Some((proc_name, full_path)) = query_window_process(fg) {
                if is_process_ignored(&settings.global_ignore_apps, &proc_name, &full_path)
                    || is_process_ignored(&entry.ignore_apps, &proc_name, &full_path)
                {
                    return None;
                }
            }
        }
        Some(entry)
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

/// Map built-in action IDs to their idiomatic Simplified Chinese display names.
pub fn builtin_action_display_name(action_id: &str) -> Option<&'static str> {
    match action_id {
        "screenshot" => Some("截图"),
        "capture_prtsc" => Some("快速截图 (PrtSc)"),
        "custom_delay_shot" => Some("自定义 / 延时截图"),
        "shot_and_copy" => Some("截图并复制"),
        "toggle_record" => Some("开始/停止录屏"),
        "pause_record" => Some("暂停/继续录屏"),
        "pin_clipboard" => Some("贴图"),
        "restore_pin" => Some("恢复上次关闭的贴图"),
        "switch_pin_group" => Some("切换贴图分组"),
        "close_all_pins" => Some("关闭所有贴图"),
        "toggle_hide_all_pins" => Some("隐藏/显示所有贴图"),
        "toggle_hide_other_pins" => Some("隐藏/显示选中以外的贴图"),
        "pin_selected_file" => Some("贴图当前选中文件"),
        "toggle_click_through" => Some("开启/关闭鼠标穿透"),
        "disable_hotkeys" => Some("禁用全局快捷键"),
        _ => None,
    }
}

/// Format hotkey registration conflicts into a concise Simplified Chinese summary.
pub fn format_hotkey_conflicts(
    report: &HotkeyRegistrationReport,
    settings: &ShortcutsAndActionsSettings,
) -> String {
    report
        .conflicts
        .iter()
        .map(|(id, spec)| {
            let label = settings
                .actions
                .iter()
                .find(|a| a.id == *id)
                .map(|a| a.name.as_str())
                .or_else(|| builtin_action_display_name(id))
                .unwrap_or(id.as_str());
            format!("{label} ({spec})")
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// Filters synthetic `Ctrl+C` macros emitted immediately after mouse-up by selection translators.
#[derive(Debug, Default)]
pub struct CopyMacroGuard {
    last_mouse_up: Option<Instant>,
}

impl CopyMacroGuard {
    pub fn record_mouse_up(&mut self, now: Instant) {
        self.last_mouse_up = Some(now);
    }

    pub fn should_ignore_synthetic_copy(&self, enabled: bool, now: Instant) -> bool {
        if !enabled {
            return false;
        }
        self.last_mouse_up
            .is_some_and(|t| now.saturating_duration_since(t) <= Duration::from_millis(180))
    }

    /// Only the physical Ctrl+C binding is a candidate for a selection macro.
    /// Copying a screenshot is an output action, regardless of its trigger.
    pub fn should_ignore_hotkey(&self, key: Option<&str>, enabled: bool, now: Instant) -> bool {
        self.should_ignore_synthetic_copy(enabled, now)
            && key.and_then(parse_hotkey) == parse_hotkey("Ctrl+C")
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parser_handles_prtsc_oem_numpad_and_rejects_invalid() {
        for spec in ["PrtSc", "PrintScreen", "Print", "SysRq", "PrtScr", "PrtScn"] {
            let h = parse_hotkey(spec).unwrap_or_else(|| panic!("should parse {spec}"));
            assert_eq!(h.vk, VK_SNAPSHOT.0 as u32);
        }

        let plus = parse_hotkey("Ctrl++").unwrap();
        assert_eq!(plus.vk, 0xBB);
        assert!(plus.ctrl());

        let pause = parse_hotkey("Pause").unwrap();
        assert_eq!(pause.vk, 0x13);

        let semi = parse_hotkey("Ctrl+;").unwrap();
        assert_eq!(semi.vk, 0xBA);
        let slash = parse_hotkey("Ctrl+/").unwrap();
        assert_eq!(slash.vk, 0xBF);
        let bslash = parse_hotkey(r"Ctrl+\").unwrap();
        assert_eq!(bslash.vk, 0xDC);
        let quote = parse_hotkey("Ctrl+'").unwrap();
        assert_eq!(quote.vk, 0xDE);

        let num0 = parse_hotkey("Ctrl+Numpad0").unwrap();
        assert_eq!(num0.vk, 0x60);
        let num9 = parse_hotkey("Numpad9").unwrap();
        assert_eq!(num9.vk, 0x69);
        let f24 = parse_hotkey("F24").unwrap();
        assert_eq!(f24.vk, 0x87);

        let wss = parse_hotkey("Win+Shift+S").unwrap();
        assert_eq!(wss.vk, b'S' as u32);
        assert!(wss.win() && wss.shift());

        // Reject invalid / duplicate / modifier-only tokens (no silent overwrite!)
        assert!(parse_hotkey("Ctrl+Bogus+A").is_none());
        assert!(parse_hotkey("Ctrl+A+B").is_none());
        assert!(parse_hotkey("Ctrl").is_none());
        assert!(parse_hotkey("").is_none());
    }

    #[test]
    fn ll_fallback_matcher_and_id_reset() {
        let prtsc = parse_hotkey("PrtSc").unwrap();
        let wss = parse_hotkey("Win+Shift+S").unwrap();
        let bindings = vec![
            LlHotkeyBinding {
                id: 100,
                parsed: prtsc,
            },
            LlHotkeyBinding {
                id: 101,
                parsed: wss,
            },
        ];
        assert_eq!(
            match_ll_binding(&bindings, VK_SNAPSHOT.0 as u32, false, false, false, false)
                .map(|b| b.id),
            Some(100)
        );
        assert_eq!(
            match_ll_binding(&bindings, b'S' as u32, false, true, false, true).map(|b| b.id),
            Some(101)
        );
        assert!(
            match_ll_binding(&bindings, b'S' as u32, true, false, false, false).is_none()
        );

        let mut mgr = HotkeyManager::new(HWND::default());
        mgr.next_id = 40000;
        mgr.unregister_all();
        assert_eq!(mgr.next_id, 100);
        assert!(!mgr.is_ll_fallback_active());

        // Verify LL fallback eligibility: PrtSc (when enabled) & Win+Shift+S only — never Ctrl+1!
        let ctrl1 = parse_hotkey("Ctrl+1").unwrap();
        assert!(is_ll_fallback_eligible(prtsc, true));
        assert!(!is_ll_fallback_eligible(prtsc, false));
        assert!(is_ll_fallback_eligible(wss, true));
        assert!(is_ll_fallback_eligible(wss, false));
        assert!(!is_ll_fallback_eligible(ctrl1, true));
    }

    #[test]
    fn hook_pairs_releases_without_querying_modifiers_on_unrelated_keys() {
        let binding = LlHotkeyBinding { id: 103, parsed: parse_hotkey("Win+Shift+S").unwrap() };
        let state = LlHookState::new(0, Arc::new(LlBindings::new(vec![binding], false)));
        let key = binding.parsed.vk;
        let unused = || panic!("unexpected modifier lookup");
        assert_eq!(state.handle_key(0x41, false, unused), LlDecision::Pass);
        assert_eq!(state.handle_key(key, false, || (false, true, false, true)), LlDecision::Trigger(binding));
        state.bindings.disabled.store(true, Ordering::Release);
        assert_eq!(state.handle_key(key, false, unused), LlDecision::Swallow);
        assert_eq!(state.handle_key(key, true, unused), LlDecision::Swallow);
        assert_eq!(state.handle_key(key, false, unused), LlDecision::Pass);
        assert_eq!(state.handle_key(key, true, unused), LlDecision::Pass);
    }

    #[test]
    fn message_worker_shutdown_wakes_its_own_queue_and_joins() {
        let (done, rx) = bounded(1);
        let worker = MessageThread::start(thread::Builder::new(), "test", move |stop, ready| {
            ready.send(Ok(())).unwrap();
            let mut msg = MSG::default();
            while !stop.load(Ordering::Acquire)
                && unsafe { GetMessageW(&mut msg, None, 0, 0).0 } > 0 {}
            done.send(true).unwrap();
        }).unwrap();
        assert!(worker.is_running());
        drop(worker);
        assert_eq!(rx.try_recv(), Ok(true));
    }

    #[test]
    fn wildcard_process_ignore_list_matching() {
        let list = vec![
            "notepad".into(),
            "*\\Steam\\steamapps\\*".into(),
            "League*.exe".into(),
        ];
        assert!(is_process_ignored(
            &list,
            "notepad.exe",
            r"C:\Windows\notepad.exe"
        ));
        assert!(is_process_ignored(
            &list,
            "game.exe",
            r"D:\Games\Steam\steamapps\common\App\game.exe"
        ));
        assert!(is_process_ignored(
            &list,
            "LeagueClient.exe",
            r"C:\Riot\LeagueClient.exe"
        ));
        assert!(!is_process_ignored(
            &list,
            "code.exe",
            r"C:\VSCode\code.exe"
        ));
    }

    #[test]
    fn copy_macro_guard_window() {
        let mut guard = CopyMacroGuard::default();
        let t0 = Instant::now();
        guard.record_mouse_up(t0);
        assert!(guard.should_ignore_hotkey(Some("Ctrl+C"), true, t0));
        assert!(!guard.should_ignore_hotkey(Some("Ctrl+Alt+1"), true, t0));
        assert!(!guard.should_ignore_hotkey(Some("PrtSc"), true, t0));
        assert!(!guard.should_ignore_hotkey(None, true, t0));
        assert!(guard.should_ignore_synthetic_copy(true, t0 + Duration::from_millis(50)));
        assert!(!guard.should_ignore_synthetic_copy(false, t0 + Duration::from_millis(50)));
        assert!(!guard.should_ignore_synthetic_copy(true, t0 + Duration::from_millis(300)));
    }
}
