//! Native Win32 System Tray Icon (`Shell_NotifyIconW`) & Win11 Dark-Mode Context Menu.

use core_types::config::{ShortcutsAndActionsSettings, TrayClickAction, TrayIconStyle};
use core_types::{AppCommand, PinGroup, PinGroupId, RecordingMode, ShotAction};
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIIF_INFO, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    LoadImageW, PostMessageW, SetForegroundWindow, TrackPopupMenuEx, HICON, ICONINFO, IMAGE_ICON,
    LR_DEFAULTSIZE, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

/// Custom window message delivered by Windows shell for tray icon interactions.
pub const WM_TRAY_CALLBACK: u32 = WM_APP + 10;
/// Win32 shell balloon click notification (`NIN_BALLOONUSERCLICK = WM_USER + 5`).
pub const NIN_BALLOONUSERCLICK: u32 = 0x0405;
/// Default Simplified Chinese tray icon tooltip.
pub const DEFAULT_TRAY_TOOLTIP: &str = "Pip 点影";
/// Default Simplified Chinese notification balloon title.
pub const TOAST_TITLE_DEFAULT: &str = "点影 Pip";
const TRAY_ICON_UID: u32 = 1001;

// Native Win32 context menu command IDs
const CMD_SCREENSHOT: u32 = 2001;
const CMD_CUSTOM_SHOT: u32 = 2002;
const CMD_LONG_SHOT: u32 = 2003;
const CMD_RECORD: u32 = 2004;
const CMD_PIN_CLIPBOARD: u32 = 2005;
const CMD_RESTORE_PIN: u32 = 2006;
const CMD_SWITCH_GROUP_CYCLE: u32 = 2018;
const CMD_HIDE_SHOW_PINS: u32 = 2007;
const CMD_CLOSE_ALL_PINS: u32 = 2008;
const CMD_OPEN_STITCH: u32 = 2009;
const CMD_TOGGLE_FLOATING_BALL: u32 = 2010;
const CMD_TOGGLE_DISABLE_HOTKEYS: u32 = 2011;
const CMD_CLEAR_SHOT_HISTORY: u32 = 2012;
const CMD_CLEAR_REGION_HISTORY: u32 = 2013;
const CMD_CLEAR_PIN_HISTORY: u32 = 2014;
const CMD_SETTINGS: u32 = 2015;
const CMD_TRIM_MEMORY: u32 = 2016;
const CMD_EXIT: u32 = 2017;
const CMD_CHECK_UPDATES: u32 = 2019;
const CMD_SWITCH_GROUP_BASE: u32 = 3000;
const CMD_CUSTOM_ACTION_BASE: u32 = 5000;

// Fixed menu slots retain the native action unless the user has edited its script.
const BUILTIN_SLOTS: &[(u32, &str)] = &[
    (CMD_SCREENSHOT, "screenshot"),
    (CMD_CUSTOM_SHOT, "custom_delay_shot"),
    (CMD_RECORD, "toggle_record"),
    (CMD_PIN_CLIPBOARD, "pin_clipboard"),
    (CMD_RESTORE_PIN, "restore_pin"),
    (CMD_SWITCH_GROUP_CYCLE, "switch_pin_group"),
    (CMD_HIDE_SHOW_PINS, "toggle_hide_all_pins"),
    (CMD_CLOSE_ALL_PINS, "close_all_pins"),
    (CMD_TOGGLE_DISABLE_HOTKEYS, "disable_hotkeys"),
];

fn builtin_slot(
    state: &TrayMenuState,
    defaults: &ShortcutsAndActionsSettings,
    command: u32,
) -> Option<u32> {
    let (_, id) = BUILTIN_SLOTS.iter().find(|(slot, _)| *slot == command)?;
    let Some((idx, entry)) = state.shortcuts.actions.iter().enumerate()
        .find(|(_, action)| action.id == *id) else {
        return Some(command);
    };
    if command == CMD_TOGGLE_DISABLE_HOTKEYS && state.hotkeys_disabled {
        return Some(command);
    }
    if !entry.show_in_tray_menu {
        return None;
    }
    let default = defaults.actions.iter().find(|action| action.id == *id)?;
    if entry.script_code != default.script_code {
        Some(CMD_CUSTOM_ACTION_BASE + idx as u32)
    } else {
        Some(command)
    }
}

/// Context passed when building the dynamic tray popup menu.
#[derive(Debug, Clone)]
pub struct TrayMenuState {
    pub groups: Vec<(PinGroup, usize, usize)>, // (group, active_count, total_history)
    pub active_group_id: PinGroupId,
    pub hotkeys_disabled: bool,
    pub floating_ball_visible: bool,
    pub all_pins_hidden: bool,
    pub memory_ws_mb: f32,
    pub shortcuts: ShortcutsAndActionsSettings,
}

/// High-level result chosen from the tray popup menu.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayMenuAction {
    Command(AppCommand),
    SwitchToGroup(PinGroupId),
    ToggleFloatingBall,
    ClearScreenshotHistory,
    ClearRegionHistory,
    ClearPinHistory,
    RunCustomScript(String),
    CheckForUpdates,
}

/// Enable Windows 10/11 dark-mode system popup menus via `uxtheme.dll` ordinals 135 & 136
/// (standard Win32 native technique; fails silently on older builds).
pub fn enable_win11_dark_menus(allow_dark: bool) {
    unsafe {
        let lib_name: Vec<u16> = "uxtheme.dll\0".encode_utf16().collect();
        let Ok(hmod) = LoadLibraryW(PCWSTR(lib_name.as_ptr())) else {
            return;
        };
        type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
        type FlushMenuThemesFn = unsafe extern "system" fn();

        // Ordinal 135 = SetPreferredAppMode (1 = AllowDark, 0 = Default)
        if let Some(proc) = GetProcAddress(hmod, PCSTR(135usize as *const u8)) {
            let f: SetPreferredAppModeFn = std::mem::transmute(proc);
            let _ = f(if allow_dark { 1 } else { 0 });
        }
        // Ordinal 136 = FlushMenuThemes
        if let Some(proc) = GetProcAddress(hmod, PCSTR(136usize as *const u8)) {
            let f: FlushMenuThemesFn = std::mem::transmute(proc);
            f();
        }
    }
}

/// Map a configured tray mouse click action to an `AppCommand`.
pub fn tray_click_to_command(action: TrayClickAction) -> Option<AppCommand> {
    match action {
        TrayClickAction::Screenshot => Some(AppCommand::StartScreenshot {
            post_action: ShotAction::Edit,
        }),
        TrayClickAction::Pin => Some(AppCommand::PinFromClipboard),
        TrayClickAction::ScreenshotAndPin => Some(AppCommand::StartScreenshot {
            post_action: ShotAction::Pin,
        }),
        TrayClickAction::OpenSettings => Some(AppCommand::OpenSettingsWindow { initial_tab: None }),
        TrayClickAction::ToggleDisableHotkeys => Some(AppCommand::ToggleDisableHotkeys(None)),
        TrayClickAction::ToggleHideAllPins => Some(AppCommand::ToggleHideAllPins),
        TrayClickAction::None => None,
    }
}

/// RAII owner of the Win32 `Shell_NotifyIconW` system tray icon.
pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    owns_hicon: bool,
    visible: bool,
}

impl TrayIcon {
    /// Register the system tray icon attached to the hidden shell message window `hwnd`.
    pub fn create(hwnd: HWND, style: TrayIconStyle, tooltip: &str) -> Result<Self, String> {
        let (hicon, owns_hicon) = load_or_create_tray_icon(style)?;
        let mut tray = Self {
            hwnd,
            hicon,
            owns_hicon,
            visible: false,
        };
        if !matches!(style, TrayIconStyle::Hidden) {
            tray.add_to_shell(tooltip)?;
        }
        Ok(tray)
    }

    fn add_to_shell(&mut self, tooltip: &str) -> Result<(), String> {
        let mut nid = self.base_nid();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        nid.hIcon = self.hicon;
        write_wide_buf(&mut nid.szTip, tooltip);
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
        if !ok {
            return Err("添加系统托盘图标失败（Shell_NotifyIconW）".into());
        }
        self.visible = true;
        Ok(())
    }

    pub fn update_tooltip(&self, tooltip: &str) {
        if !self.visible {
            return;
        }
        let mut nid = self.base_nid();
        nid.uFlags = NIF_TIP;
        write_wide_buf(&mut nid.szTip, tooltip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn set_visible(&mut self, show: bool, tooltip: &str) {
        if show && !self.visible {
            let _ = self.add_to_shell(tooltip);
        } else if !show && self.visible {
            let nid = self.base_nid();
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.visible = false;
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Live-reload tray icon appearance & visibility after Settings Apply/OK.
    pub fn update_style(&mut self, style: TrayIconStyle, tooltip: &str) {
        if matches!(style, TrayIconStyle::Hidden) {
            self.set_visible(false, tooltip);
            return;
        }
        if let Ok((new_icon, new_owns)) = load_or_create_tray_icon(style) {
            let old_icon = self.hicon;
            let old_owns = self.owns_hicon;
            self.hicon = new_icon;
            self.owns_hicon = new_owns;
            if self.visible {
                let mut nid = self.base_nid();
                nid.uFlags = NIF_ICON | NIF_TIP;
                nid.hIcon = self.hicon;
                write_wide_buf(&mut nid.szTip, tooltip);
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
            } else {
                let _ = self.add_to_shell(tooltip);
            }
            if old_owns && !old_icon.is_invalid() {
                unsafe {
                    let _ = DestroyIcon(old_icon);
                }
            }
        }
    }

    /// Show a lightweight native Windows notification toast via the tray icon.
    pub fn show_balloon(&self, title: &str, body: &str) {
        if !self.visible {
            return;
        }
        let effective_title = if title.trim().is_empty() {
            TOAST_TITLE_DEFAULT
        } else {
            title
        };
        let mut nid = self.base_nid();
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        write_wide_buf(&mut nid.szInfoTitle, effective_title);
        write_wide_buf(&mut nid.szInfo, body);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Display the native Win32 context menu at the cursor and return the selected action.
    pub fn show_context_menu(&self, state: &TrayMenuState) -> Option<TrayMenuAction> {
        unsafe {
            let Ok(hmenu) = CreatePopupMenu() else {
                return None;
            };
            let append = |menu, flags, id: usize, label: &str| {
                let w = to_wide(label);
                let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
            };

            let hk = |id: &str| -> Option<String> {
                state
                    .shortcuts
                    .actions
                    .iter()
                    .find(|a| a.id == id)
                    .and_then(|a| a.hotkey.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let with_hk = |label: &str, id: &str| -> String {
                match hk(id) {
                    Some(k) => format!("{label}\t{k}"),
                    None => label.to_string(),
                }
            };
            let defaults = ShortcutsAndActionsSettings::default();
            let append_action = |command, flags, label: &str| {
                if let Some(id) = builtin_slot(state, &defaults, command) {
                    append(hmenu, flags, id as usize, label);
                }
            };

            let quick_key = hk("capture_prtsc").filter(|key| {
                state.shortcuts.intercept_print_screen
                    || !crate::hotkeys::parse_hotkey(key).is_some_and(|key| key.vk == 0x2C)
            });
            let shot_label = match (hk("screenshot"), quick_key) {
                (Some(a), Some(b)) if !a.eq_ignore_ascii_case(&b) => format!("截图\t{a} / {b}"),
                (Some(a), _) | (None, Some(a)) => format!("截图\t{a}"),
                (None, None) => "截图".to_string(),
            };
            append_action(CMD_SCREENSHOT, MF_STRING, &shot_label);
            append_action(
                CMD_CUSTOM_SHOT,
                MF_STRING,
                &with_hk("自定义 / 延时截图", "custom_delay_shot"),
            );
            append(
                hmenu,
                MF_STRING,
                CMD_LONG_SHOT as usize,
                &with_hk("长截图", "long_shot"),
            );
            let rec_hk = hk("toggle_record")
                .or_else(|| hk("record_screen"))
                .or_else(|| hk("start_stop_record"))
                .or_else(|| hk("gif_shot"));
            let rec_label = match rec_hk {
                Some(k) => format!("录屏\t{k}"),
                None => "录屏".to_string(),
            };
            append_action(CMD_RECORD, MF_STRING, &rec_label);
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

            append_action(
                CMD_PIN_CLIPBOARD,
                MF_STRING,
                &with_hk("贴图", "pin_clipboard"),
            );
            append_action(
                CMD_RESTORE_PIN,
                MF_STRING,
                &with_hk("恢复上次关闭的贴图", "restore_pin"),
            );
            append_action(
                CMD_SWITCH_GROUP_CYCLE,
                MF_STRING,
                &with_hk("切换贴图分组", "switch_pin_group"),
            );

            // Pin Groups submenu
            if let Ok(group_menu) = CreatePopupMenu() {
                for (idx, (grp, active_n, total_n)) in state.groups.iter().enumerate() {
                    let flags = MF_STRING
                        | if grp.id == state.active_group_id {
                            MF_CHECKED
                        } else {
                            MF_UNCHECKED
                        };
                    let text = format!("{} ({active_n}/{total_n})", grp.name);
                    append(
                        group_menu,
                        flags,
                        (CMD_SWITCH_GROUP_BASE as usize) + idx,
                        &text,
                    );
                }
                let title = to_wide("贴图分组");
                let _ = AppendMenuW(
                    hmenu,
                    MF_POPUP,
                    group_menu.0 as usize,
                    PCWSTR(title.as_ptr()),
                );
            }

            let hide_base = if state.all_pins_hidden {
                "显示所有贴图"
            } else {
                "隐藏所有贴图"
            };
            append_action(
                CMD_HIDE_SHOW_PINS,
                MF_STRING,
                &with_hk(hide_base, "toggle_hide_all_pins"),
            );
            append_action(
                CMD_CLOSE_ALL_PINS,
                MF_STRING,
                &with_hk("关闭所有贴图", "close_all_pins"),
            );
            append(hmenu, MF_STRING, CMD_OPEN_STITCH as usize, "打开拼图窗口");

            // Include optional built-ins (e.g. screenshot and copy) in the same list.
            let custom_items: Vec<(usize, &core_types::config::ActionShortcutEntry)> = state
                .shortcuts
                .actions
                .iter()
                .enumerate()
                .filter(|(_, a)| a.show_in_tray_menu && !BUILTIN_SLOTS.iter().any(|(_, id)| a.id == *id))
                .collect();
            if !custom_items.is_empty() {
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
                for (idx, act) in custom_items {
                    let label = match act.hotkey.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(k) => format!("{}\t{k}", act.name),
                        None => act.name.clone(),
                    };
                    append(hmenu, MF_STRING, (CMD_CUSTOM_ACTION_BASE as usize) + idx, &label);
                }
            }
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

            append(
                hmenu,
                MF_STRING
                    | if state.floating_ball_visible {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                CMD_TOGGLE_FLOATING_BALL as usize,
                "桌面悬浮球 / 工具栏",
            );
            append_action(
                CMD_TOGGLE_DISABLE_HOTKEYS,
                MF_STRING
                    | if state.hotkeys_disabled {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                &with_hk("暂停全局快捷键和鼠标手势", "disable_hotkeys"),
            );

            // Clear History submenu
            if let Ok(clear_menu) = CreatePopupMenu() {
                append(
                    clear_menu,
                    MF_STRING,
                    CMD_CLEAR_SHOT_HISTORY as usize,
                    "清除截图历史",
                );
                append(
                    clear_menu,
                    MF_STRING,
                    CMD_CLEAR_REGION_HISTORY as usize,
                    "清除选区历史",
                );
                append(
                    clear_menu,
                    MF_STRING,
                    CMD_CLEAR_PIN_HISTORY as usize,
                    "清除贴图历史",
                );
                let title = to_wide("清除记录");
                let _ = AppendMenuW(
                    hmenu,
                    MF_POPUP,
                    clear_menu.0 as usize,
                    PCWSTR(title.as_ptr()),
                );
            }

            append(
                hmenu,
                MF_STRING,
                CMD_TRIM_MEMORY as usize,
                &format!("释放空闲内存 ({:.1} MB)", state.memory_ws_mb),
            );
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            append(hmenu, MF_STRING, CMD_CHECK_UPDATES as usize, "检查更新...");
            append(hmenu, MF_STRING, CMD_SETTINGS as usize, "设置...");
            append(hmenu, MF_STRING, CMD_EXIT as usize, "退出点影");

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN).0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            )
            .0 as u32;
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, Default::default(), Default::default());
            let _ = DestroyMenu(hmenu);

            map_menu_cmd(cmd, state)
        }
    }

    fn base_nid(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ICON_UID;
        nid
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.visible {
            let nid = self.base_nid();
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.visible = false;
        }
        if self.owns_hicon && !self.hicon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

fn map_menu_cmd(cmd: u32, state: &TrayMenuState) -> Option<TrayMenuAction> {
    if cmd == 0 {
        return None;
    }
    if cmd >= CMD_CUSTOM_ACTION_BASE {
        let idx = (cmd - CMD_CUSTOM_ACTION_BASE) as usize;
        return state
            .shortcuts
            .actions
            .get(idx)
            .map(|a| TrayMenuAction::RunCustomScript(a.script_code.clone()));
    }
    if cmd >= CMD_SWITCH_GROUP_BASE {
        let idx = (cmd - CMD_SWITCH_GROUP_BASE) as usize;
        return state
            .groups
            .get(idx)
            .map(|(g, _, _)| TrayMenuAction::SwitchToGroup(g.id));
    }
    match cmd {
        CMD_SCREENSHOT => Some(TrayMenuAction::Command(AppCommand::StartScreenshot {
            post_action: ShotAction::Edit,
        })),
        CMD_CUSTOM_SHOT => Some(TrayMenuAction::Command(
            AppCommand::OpenCustomScreenshotDialog,
        )),
        CMD_LONG_SHOT => Some(TrayMenuAction::Command(AppCommand::StartLongScreenshot {
            rect: None,
        })),
        CMD_RECORD => Some(TrayMenuAction::Command(AppCommand::StartRecording {
            rect: None,
            mode: RecordingMode::Normal,
            preferred_format: None,
        })),
        CMD_PIN_CLIPBOARD => Some(TrayMenuAction::Command(AppCommand::PinFromClipboard)),
        CMD_RESTORE_PIN => Some(TrayMenuAction::Command(AppCommand::RestoreLastClosedPin)),
        CMD_SWITCH_GROUP_CYCLE => Some(TrayMenuAction::Command(AppCommand::SwitchPinGroup)),
        CMD_HIDE_SHOW_PINS => Some(TrayMenuAction::Command(AppCommand::ToggleHideAllPins)),
        CMD_CLOSE_ALL_PINS => Some(TrayMenuAction::Command(AppCommand::CloseAllPins)),
        CMD_OPEN_STITCH => Some(TrayMenuAction::Command(AppCommand::OpenStitchWindow)),
        CMD_TOGGLE_FLOATING_BALL => Some(TrayMenuAction::ToggleFloatingBall),
        CMD_TOGGLE_DISABLE_HOTKEYS => Some(TrayMenuAction::Command(
            AppCommand::ToggleDisableHotkeys(None),
        )),
        CMD_CLEAR_SHOT_HISTORY => Some(TrayMenuAction::ClearScreenshotHistory),
        CMD_CLEAR_REGION_HISTORY => Some(TrayMenuAction::ClearRegionHistory),
        CMD_CLEAR_PIN_HISTORY => Some(TrayMenuAction::ClearPinHistory),
        CMD_CHECK_UPDATES => Some(TrayMenuAction::CheckForUpdates),
        CMD_SETTINGS => Some(TrayMenuAction::Command(AppCommand::OpenSettingsWindow {
            initial_tab: None,
        })),
        CMD_TRIM_MEMORY => Some(TrayMenuAction::Command(AppCommand::TriggerIdleMemoryTrim)),
        CMD_EXIT => Some(TrayMenuAction::Command(AppCommand::Quit)),
        _ => None,
    }
}

fn load_or_create_tray_icon(style: TrayIconStyle) -> Result<(HICON, bool), String> {
    unsafe {
        if !matches!(style, TrayIconStyle::CustomMonochrome(_)) {
            if let Ok(hmod) = GetModuleHandleW(None) {
                if let Ok(handle) = LoadImageW(
                    Some(hmod.into()),
                    PCWSTR(1usize as *const u16),
                    IMAGE_ICON,
                    16,
                    16,
                    LR_DEFAULTSIZE,
                ) {
                    return Ok((HICON(handle.0), true));
                }
            }
        }
        // Synthesize a crisp 16x16 anti-aliased `S06 燕尾一剪` monochrome tray icon via DIB + CreateIconIndirect
        const PIP_S06_MASK_16: [u8; 256] = [
              0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
              0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
              0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
              0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   9,  13,   0,   0,   0,
              0,   0,   0, 122,  56,   0,   0,   0,   0,   0,   5, 120,  15,   0,   0,   0,
              0,   0,   0, 147, 255,  93,   0,   0,   0,   0, 169, 105,   0,   0,   0,   0,
              0,   0,   0,  23, 243, 255, 129,   2,   0, 149, 213,   5,  71,  26,   0,   0,
              0,   0,   0,   0,  72, 255, 255,  69, 120, 255,  29,  82, 255, 242,  29,   0,
              0,   0,   0,   0,   0,  97, 136, 146, 255,  73,   0, 131, 255, 242,  11,   0,
              0,   0,   0,   0,   0,   0, 150, 255, 132,  80,   0,  10,  65,  65,   0,   0,
              0,   0,   0,   0,  22, 200, 255,  80, 127, 255, 121,   0,   0,   0,   0,   0,
              0,   0,   1,  72, 231, 210,  48,   0,  18, 125, 246, 108,   1,   0,   0,   0,
              0,   0,   2,  95,  79,   0,   0,   0,   0,   0,  30, 113,  23,   0,   0,   0,
              0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
              0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
              0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,
        ];
        let (br, bg, bb) = match style {
            TrayIconStyle::CustomMonochrome(c) => (c.r, c.g, c.b),
            _ => (20u8, 21u8, 24u8),
        };
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 16,
            biHeight: -16,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(color_bmp) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return Err("创建托盘图标位图失败（CreateDIBSection）".into());
        };
        if !bits.is_null() {
            let px = std::slice::from_raw_parts_mut(bits as *mut u8, 16 * 16 * 4);
            for idx in 0..256 {
                let a = PIP_S06_MASK_16[idx];
                let i = idx * 4;
                if a == 0 {
                    px[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    px[i..i + 4].copy_from_slice(&[bb, bg, br, a]);
                }
            }
        }
        let mask_bmp = CreateBitmap(16, 16, 1, 1, None);
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let res = CreateIconIndirect(&info);
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        res.map(|h| (h, true))
            .map_err(|e| format!("创建托盘图标失败（CreateIconIndirect）: {e}"))
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn write_wide_buf(dst: &mut [u16], src: &str) {
    dst.fill(0);
    let max_len = dst.len().saturating_sub(1);
    for (slot, unit) in dst.iter_mut().take(max_len).zip(src.encode_utf16()) {
        *slot = unit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_click_mapping_covers_all_actions() {
        assert_eq!(
            tray_click_to_command(TrayClickAction::Screenshot),
            Some(AppCommand::StartScreenshot {
                post_action: ShotAction::Edit
            })
        );
        assert_eq!(
            tray_click_to_command(TrayClickAction::ScreenshotAndPin),
            Some(AppCommand::StartScreenshot {
                post_action: ShotAction::Pin
            })
        );
        assert_eq!(tray_click_to_command(TrayClickAction::None), None);
        assert_eq!(DEFAULT_TRAY_TOOLTIP, "Pip 点影");
        assert_eq!(TOAST_TITLE_DEFAULT, "点影 Pip");

        let mut state = TrayMenuState {
            groups: Vec::new(),
            active_group_id: 1,
            hotkeys_disabled: false,
            floating_ball_visible: true,
            all_pins_hidden: false,
            memory_ws_mb: 2.0,
            shortcuts: ShortcutsAndActionsSettings::default(),
        };
        assert_eq!(
            map_menu_cmd(CMD_SWITCH_GROUP_CYCLE, &state),
            Some(TrayMenuAction::Command(AppCommand::SwitchPinGroup))
        );
        assert_eq!(
            map_menu_cmd(CMD_CHECK_UPDATES, &state),
            Some(TrayMenuAction::CheckForUpdates)
        );
        assert_eq!(
            map_menu_cmd(CMD_EXIT, &state),
            Some(TrayMenuAction::Command(AppCommand::Quit))
        );
        let defaults = ShortcutsAndActionsSettings::default();
        assert_eq!(builtin_slot(&state, &defaults, CMD_SCREENSHOT), Some(CMD_SCREENSHOT));
        let entry = state.shortcuts.actions.iter_mut().find(|action| action.id == "screenshot").unwrap();
        entry.show_in_tray_menu = false;
        assert_eq!(builtin_slot(&state, &defaults, CMD_SCREENSHOT), None);
        let entry = state.shortcuts.actions.iter_mut().find(|action| action.id == "screenshot").unwrap();
        entry.show_in_tray_menu = true;
        entry.script_code = "swiftpin.screenShotAndPin()".into();
        let id = builtin_slot(&state, &defaults, CMD_SCREENSHOT).unwrap();
        assert_eq!(map_menu_cmd(id, &state), Some(TrayMenuAction::RunCustomScript("swiftpin.screenShotAndPin()".into())));
    }
}
