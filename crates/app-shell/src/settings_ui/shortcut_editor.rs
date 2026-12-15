//! One row is one binding. Keep the edit separate from other, still uncommitted settings.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutChange {
    Global {
        id: String,
        key: Option<String>,
    },
    BuiltIn {
        group: usize,
        action: String,
        key: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutSave {
    Saved,
    PendingAction,
}

type Row = (ListId, usize);

pub(super) fn row_controls(row: Rect) -> (Rect, Rect) {
    let clear = Rect::new(row.right() - 46.0, row.y, 42.0, row.h);
    (Rect::new(clear.x - 42.0, row.y, 42.0, row.h), clear)
}

fn builtin_conflict(
    cfg: &BuiltInShortcutsConfig,
    group: usize,
    action: &str,
    key: &str,
) -> Option<String> {
    let c = BuiltInShortcutsConfig::parse_chord(key)?;
    let pages = builtin_shortcut_pages(cfg);
    let matches =
        |value: &str| cfg.matches_chord(value, c.vk, c.ctrl, c.shift, c.alt, c.win, c.is_numpad);
    for (other, (_, map)) in pages.iter().enumerate() {
        // A shared command competes with screenshot and pin commands. Mutually
        // exclusive contexts can reuse a key. Dynamic pins intentionally take
        // priority over the generic pin window (Space and R by default).
        let pair = (group.min(other), group.max(other));
        if group != other && !matches!(pair, (0, 1 | 3..=7) | (3, 4 | 6 | 7)) {
            continue;
        }
        for (name, existing) in *map {
            if group == other && name == action {
                continue;
            }
            if matches(existing) {
                return Some(builtin_shortcut_label_zh(name).to_owned());
            }
        }
    }
    None
}

impl ShortcutChange {
    fn from_row(config: &AppConfig, (list, row): Row, key: Option<String>) -> Option<Self> {
        Some(match list {
            ListId::ShortcutActions => Self::Global {
                id: config.shortcuts.actions.get(row)?.id.clone(),
                key,
            },
            ListId::BuiltInShortcuts(group) => Self::BuiltIn {
                group,
                action: builtin_shortcut_pages(&config.builtin_shortcuts)
                    .get(group)?
                    .1
                    .keys()
                    .nth(row)?
                    .clone(),
                key: key.unwrap_or_default(),
            },
        })
    }

    fn default_for_row(config: &AppConfig, row: Row) -> Option<Self> {
        match Self::from_row(config, row, None)? {
            Self::Global { id, .. } => {
                let entry = ShortcutsAndActionsSettings::default()
                    .actions
                    .into_iter()
                    .find(|a| a.id == id)?;
                Some(Self::Global {
                    id,
                    key: entry.hotkey,
                })
            }
            Self::BuiltIn { group, action, .. } => {
                let defaults = BuiltInShortcutsConfig::default();
                let key = builtin_shortcut_pages(&defaults)
                    .get(group)?
                    .1
                    .get(&action)?
                    .clone();
                Some(Self::BuiltIn { group, action, key })
            }
        }
    }

    pub fn validate(&self, config: &AppConfig) -> Result<(), String> {
        let conflict = match self {
            Self::Global { id, key } => {
                let Some(key) = key else { return Ok(()) };
                let sc = &config.shortcuts;
                let Some(index) = sc.actions.iter().position(|a| a.id == *id) else {
                    return Ok(()); // A new script is saved with its definition on Apply.
                };
                let Some(parsed) = crate::hotkeys::parse_hotkey(key) else {
                    return Err("请按有效的组合键".into());
                };
                if id == "capture_prtsc"
                    && parsed.vk == VK_SNAPSHOT.0 as u32
                    && !sc.intercept_print_screen
                {
                    return Err("请先开启 PrtSc 接管并应用".into());
                }
                find_action_hotkey_conflict(&sc.actions, index, key)
            }
            Self::BuiltIn { group, action, key } => {
                let cfg = &config.builtin_shortcuts;
                let pages = builtin_shortcut_pages(cfg);
                if pages
                    .get(*group)
                    .is_none_or(|(_, map)| !map.contains_key(action))
                {
                    return Err("找不到快捷键功能".into());
                }
                if !key.is_empty() && BuiltInShortcutsConfig::parse_chord(key).is_none() {
                    return Err("当前按键不支持，请换一个".into());
                }
                if let Some(name) = config.shortcuts.actions.iter().find_map(|entry| {
                    let global = entry.hotkey.as_deref()?;
                    (crate::hotkeys::parse_hotkey(global).is_some()
                        && crate::hotkeys::parse_hotkey(global)
                            == crate::hotkeys::parse_hotkey(key))
                    .then(|| localize_action_display_name(entry))
                }) {
                    return Err(format!("全局「{name}」已占用，请换键"));
                }
                builtin_conflict(cfg, *group, action, key)
            }
        };
        match conflict {
            Some(name) => Err(format!("「{name}」已占用，请换键")),
            None => Ok(()),
        }
    }

    /// Apply just this key. A new script may exist in the settings draft only.
    pub fn apply_to(&self, config: &mut AppConfig) -> Result<ShortcutSave, String> {
        self.validate(config)?;
        match self {
            Self::Global { id, key } => {
                let sc = &mut config.shortcuts;
                let Some(entry) = sc.actions.iter_mut().find(|a| a.id == *id) else {
                    return Ok(ShortcutSave::PendingAction);
                };
                entry.hotkey.clone_from(key);
                if id == "toggle_record" {
                    sc.stop_record_hotkey.clone_from(key);
                }
            }
            Self::BuiltIn { group, action, key } => {
                let Some(map) = builtin_map_mut(&mut config.builtin_shortcuts, *group) else {
                    return Err("找不到快捷键分组".into());
                };
                map.insert(action.clone(), key.clone());
            }
        }
        Ok(ShortcutSave::Saved)
    }
}

impl SettingsUiState {
    fn submit_key(&mut self, key: Option<String>) -> Option<ShortcutChange> {
        let change = ShortcutChange::from_row(&self.config, self.recording_hotkey?, key)?;
        match change.validate(&self.config) {
            Ok(()) => Some(change),
            Err(reason) => {
                self.shortcut_error = Some(reason);
                None
            }
        }
    }
}

impl LiveSettingsWindow {
    pub(super) fn start_shortcut(&mut self, row: Row) {
        self.state.shortcut_result = None;
        self.state.shortcut_error = None;
        if row.0 == ListId::ShortcutActions {
            self.state.script_status_msg = SCRIPT_HINT.into();
            self.state.script_status_tone = StatusTone::Neutral;
            self.state.selected_action_idx = row.1;
        }
        self.set_recording_hotkey(Some(row));
        self.state.target_scroll_y = self.state.scroll_y;
        self.rebuild_layout();
    }

    pub(super) fn queue_shortcut(&mut self, key: Option<String>) {
        if let Some(change) = self.state.submit_key(key) {
            self.pending_actions
                .push_back(DeferredAction::SaveShortcut(change));
        }
    }

    pub(super) fn reset_shortcut(&mut self, row: Row) {
        if let Some(change) = ShortcutChange::default_for_row(&self.state.config, row) {
            self.start_shortcut(row);
            match change.validate(&self.state.config) {
                Ok(()) => self
                    .pending_actions
                    .push_back(DeferredAction::SaveShortcut(change)),
                Err(reason) => self.state.shortcut_error = Some(reason),
            }
        }
    }

    pub(super) fn finish_shortcut(
        &mut self,
        change: &ShortcutChange,
        result: Result<ShortcutSave, String>,
    ) {
        let Some(row) = self.state.recording_hotkey else {
            return;
        };
        match result.and_then(|status| change.apply_to(&mut self.state.config).map(|_| status)) {
            Ok(status) => {
                self.set_recording_hotkey(None);
                self.state.shortcut_result = Some((row, status));
                self.state.mark_config_dirty();
                self.rebuild_layout();
            }
            Err(reason) => self.state.shortcut_error = Some(reason),
        }
    }

    pub(super) fn record_key(
        &mut self,
        vk: u16,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
        extended: bool,
    ) {
        if self.state.recording_hotkey.is_none() {
            return;
        }
        let bare = !ctrl && !shift && !alt && !win;
        if bare && vk == VK_ESCAPE.0 {
            self.set_recording_hotkey(None);
        } else if bare && vk == VK_BACK.0 {
            self.queue_shortcut(None);
        } else if !matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
            let numpad = matches!(vk, 0x60..=0x6F) || (vk == VK_RETURN.0 && extended);
            if let Some(key) = format_recorded_hotkey(vk, ctrl, shift, alt, win, numpad) {
                self.queue_shortcut(Some(key));
            } else {
                self.state.shortcut_error = Some("不支持该按键，请换键".into());
            }
        }
    }
}

pub(super) fn build_global_list(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let actions = &state.config.shortcuts.actions;
    b.begin_card(
        "全局快捷键",
        "点击功能后直接按新键，自动保存。Esc 取消，退格键清除。",
        None,
    );
    let defaults = ShortcutsAndActionsSettings::default();
    let items: Vec<_> = actions
        .iter()
        .enumerate()
        .filter_map(|(index, a)| {
            let title = localize_action_display_name(a);
            let badge = a.hotkey.as_deref().unwrap_or_default();
            if !b.matches_search(title, badge) {
                return None;
            }
            Some(ListRowItem {
                index,
                title: title.to_owned(),
                badge: badge.to_owned(),
                is_custom: !a.builtin,
                is_conflict: find_action_hotkey_conflict(actions, index, badge).is_some(),
                can_reset: defaults
                    .actions
                    .iter()
                    .any(|d| d.id == a.id && d.hotkey != a.hotkey),
            })
        })
        .collect();
    if !items.is_empty() {
        b.add_selectable_list(ListId::ShortcutActions, items, 41.0);
    }
    if b.search_lower.is_empty() {
        b.add_button_row(vec![
            (
                "新建自定义动作".into(),
                BtnVariant::AccentSoft,
                SpecialAction::AddCustomScript,
                128.0,
            ),
            (
                "删除自定义动作".into(),
                BtnVariant::Secondary,
                SpecialAction::DeleteCustomScript,
                128.0,
            ),
            (
                "清除全部热键".into(),
                BtnVariant::DangerSoft,
                SpecialAction::ClearAllActionHotkeys,
                118.0,
            ),
        ]);
    }
    b.end_card();
}

pub(super) fn build_builtin_list(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let cfg = &state.config.builtin_shortcuts;
    let pages = builtin_shortcut_pages(cfg);
    let defaults = BuiltInShortcutsConfig::default();
    let default_pages = builtin_shortcut_pages(&defaults);
    let labels: Vec<_> = pages.iter().map(|(name, _)| *name).collect();
    let active = state.builtin_subtab_idx.min(pages.len().saturating_sub(1));
    for (group, (name, map)) in pages.iter().enumerate() {
        if b.search_lower.is_empty() && group != active {
            continue;
        }
        b.begin_card(
            *name,
            "点击功能后直接按新键，自动保存。Esc 取消，退格键清除。",
            None,
        );
        if b.search_lower.is_empty() {
            b.add_dropdown(
                "切换场景",
                "",
                "",
                &labels,
                active,
                230.0,
                DropdownSetter::BuiltInGroup,
            );
        }
        let items: Vec<_> = map
            .iter()
            .enumerate()
            .filter_map(|(index, (key, value))| {
                let title = builtin_shortcut_label_zh(key);
                if !b.matches_search(title, value) {
                    return None;
                }
                Some(ListRowItem {
                    index,
                    title: title.to_owned(),
                    badge: value.clone(),
                    is_custom: false,
                    is_conflict: builtin_conflict(cfg, group, key, value).is_some(),
                    can_reset: default_pages[group].1.get(key).is_some_and(|d| d != value),
                })
            })
            .collect();
        if !items.is_empty() {
            b.add_selectable_list(ListId::BuiltInShortcuts(group), items, 41.0);
        }
        b.end_card();
    }
    b.begin_card("键盘选项", "", None);
    b.add_toggle(
        "混用小键盘和主键盘",
        "数字小键盘与主键盘数字和运算键等效触发",
        "builtin_shortcuts.merge_numpad_with_main",
        cfg.merge_numpad_with_main,
        true,
        |c, v| c.builtin_shortcuts.merge_numpad_with_main = v,
    );
    b.end_card();
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the real list and deferred save without registering a system hotkey.
    fn window(tab: SettingsTabId) -> LiveSettingsWindow {
        let state = SettingsUiState::new(
            AppConfig::default(),
            tab,
            Some(true),
            false,
            String::new(),
            0,
            0,
        );
        LiveSettingsWindow {
            layout: build_page_layout(&state, DEFAULT_WIN_W, DEFAULT_WIN_H),
            state,
            dpi: 96.0,
            client_w_dip: DEFAULT_WIN_W,
            client_h_dip: DEFAULT_WIN_H,
            renderer: None,
            pending_actions: VecDeque::new(),
            last_host_recording: false,
            closed: false,
            tracking_mouse: false,
            reduced_motion: true,
            scroll_anim_active: false,
            last_scroll_tick: None,
            cur_arrow: HCURSOR::default(),
            cur_hand: HCURSOR::default(),
            cur_ibeam: HCURSOR::default(),
        }
    }

    fn take_change(win: &mut LiveSettingsWindow) -> ShortcutChange {
        match win.pending_actions.pop_front() {
            Some(DeferredAction::SaveShortcut(change)) => change,
            _ => panic!("expected immediate save"),
        }
    }

    #[test]
    fn script_examples_create_distinct_editable_actions_even_after_deletion() {
        let mut win = window(SettingsTabId::ScriptReference);
        win.add_script_action(Some(1));
        let index = win.state.selected_action_idx;
        assert_eq!(win.state.active_tab, SettingsTabId::ShortcutsActions);
        assert_eq!(win.state.get_input_value(InputId::ActionScriptCode), SCRIPT_EXAMPLES[1].2);
        assert!(win.state.config.shortcuts.actions[index].show_in_tray_menu);
        win.add_script_action(Some(0));
        let id = win.state.config.shortcuts.actions[index + 1].id.clone();
        win.state.config.shortcuts.actions.remove(index);
        win.add_script_action(None);
        assert_ne!(win.state.config.shortcuts.actions[index + 1].id, id);
        assert_eq!(win.state.config.shortcuts.actions[index].id, id);
    }

    #[test]
    fn function_row_records_immediately_and_cancels_without_changing_other_keys() {
        let mut win = window(SettingsTabId::ShortcutsActions);
        let mut saved = win.state.config.clone();
        win.state.config.screenshot.history_limit = 872;
        let row = (ListId::ShortcutActions, 0);
        win.start_shortcut(row);
        assert!(matches!(
            win.pending_actions.pop_front(),
            Some(DeferredAction::SetHotkeyRecordingHost(true))
        ));
        win.record_key(VK_CONTROL.0, true, false, false, false, false);
        win.record_key(b'2' as u16, true, false, false, false, false);
        assert!(win.pending_actions.is_empty());
        assert!(
            win.state
                .shortcut_error
                .as_deref()
                .unwrap()
                .contains("贴图")
        );
        assert_eq!(win.state.config.shortcuts, saved.shortcuts);
        win.record_key(0x78, true, false, true, false, false);
        let change = take_change(&mut win);
        win.finish_shortcut(&change, Err("已占用".into()));
        assert_eq!(win.state.config.shortcuts, saved.shortcuts);
        assert_eq!(win.state.recording_hotkey, Some(row));
        win.record_key(0x79, true, false, true, false, false);
        let change = take_change(&mut win);
        win.finish_shortcut(&change, change.apply_to(&mut saved));
        assert_eq!(win.state.config.shortcuts, saved.shortcuts);
        assert_eq!(
            saved.shortcuts.actions[0].hotkey.as_deref(),
            Some("Ctrl+Alt+F10")
        );
        assert_ne!(saved.screenshot.history_limit, 872);
        assert_eq!(win.state.recording_hotkey, None);
        assert!(matches!(
            win.pending_actions.pop_front(),
            Some(DeferredAction::SetHotkeyRecordingHost(false))
        ));
        win.start_shortcut(row);
        win.record_key(VK_ESCAPE.0, false, false, false, false, false);
        assert_eq!(win.state.config.shortcuts, saved.shortcuts);
        assert_eq!(win.state.recording_hotkey, None);
    }

    #[test]
    fn filtered_click_keeps_scroll_and_persists_only_the_target_after_retry() {
        use windows::Win32::UI::WindowsAndMessaging::HWND_MESSAGE;
        use windows::core::w;

        // Give handle_click a real, non-visible invalidation target. No system hotkeys.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .unwrap()
        };
        let dir = std::env::temp_dir().join(format!("swiftpin_key_{}", uuid::Uuid::new_v4()));
        let paths = crate::history::AppPaths::from_root(dir);
        let mut win = window(SettingsTabId::ShortcutsActions);
        paths.save_config(&win.state.config).unwrap();
        win.state.focus_input(InputId::SearchQuery);
        assert!(win.state.edit_focused_paste("复制"));
        win.rebuild_layout();
        let list = |id| {
            win.layout
                .widgets
                .iter()
                .find_map(|widget| match &widget.kind {
                    WidgetKind::SelectableList { list_id, items, .. } if *list_id == id => {
                        Some((widget.ctrl_rect, items[0].index))
                    }
                    _ => None,
                })
                .unwrap()
        };
        let (_, global) = list(ListId::ShortcutActions);
        assert_eq!(
            win.state.config.shortcuts.actions[global].id,
            "shot_and_copy"
        );
        let (rect, index) = list(ListId::BuiltInShortcuts(0));
        assert_ne!(index, 0);
        win.state.set_scroll_immediate(rect.y - 40.0);
        win.sync_scroll_only();
        let scroll = win.state.scroll_y;
        assert!(scroll > 0.0);
        let y = win.layout.content_viewport.y + rect.y - scroll + 20.0;
        win.handle_click(hwnd, rect.x + 16.0, y);
        assert_eq!(win.state.scroll_y, scroll);
        assert_eq!(
            win.state.recording_hotkey,
            Some((ListId::BuiltInShortcuts(0), index))
        );
        assert!(matches!(
            win.pending_actions.pop_front(),
            Some(DeferredAction::SetHotkeyRecordingHost(true))
        ));
        win.record_key(b'S' as u16, true, false, false, false, false);
        assert!(win.pending_actions.is_empty());
        assert!(
            win.state
                .shortcut_error
                .as_deref()
                .unwrap()
                .contains("保存")
        );
        win.record_key(0x79, true, false, true, false, false);
        let change = take_change(&mut win);
        let mut next = paths.load_config();
        let result = change.apply_to(&mut next);
        paths.save_config(&next).unwrap();
        win.finish_shortcut(&change, result);
        let mut expected = AppConfig::default();
        expected
            .builtin_shortcuts
            .shared
            .insert("copy".into(), "Ctrl+Alt+F10".into());
        assert_eq!(paths.load_config(), expected);
        assert_eq!(win.state.config, expected);
        assert!(win.state.recording_hotkey.is_none());
        unsafe { DestroyWindow(hwnd).unwrap() };
        std::fs::remove_dir_all(&paths.root).unwrap();
    }

    #[test]
    fn quick_capture_can_use_a_different_key_without_print_screen_takeover() {
        let mut config = AppConfig::default();
        config.shortcuts.intercept_print_screen = false;
        let bind = |key: &str| ShortcutChange::Global {
            id: "capture_prtsc".into(),
            key: Some(key.into()),
        };
        assert!(bind("PrtSc").validate(&config).is_err());
        assert_eq!(
            bind("Alt+F10").apply_to(&mut config),
            Ok(ShortcutSave::Saved)
        );
        assert_eq!(
            localize_action_display_name(&config.shortcuts.actions[1]),
            "快速截图"
        );
        assert!(!config.shortcuts.intercept_print_screen);
    }

    #[test]
    fn builtin_bindings_clear_restore_and_respect_overlapping_scopes() {
        let mut win = window(SettingsTabId::BuiltInShortcuts);
        let index = win
            .state
            .config
            .builtin_shortcuts
            .screenshot
            .keys()
            .position(|name| name == "pin")
            .unwrap();
        let row = (ListId::BuiltInShortcuts(1), index);
        win.start_shortcut(row);
        win.pending_actions.clear();
        win.record_key(b'C' as u16, true, false, false, false, false);
        assert!(
            win.state
                .shortcut_error
                .as_deref()
                .unwrap()
                .contains("复制")
        );
        assert!(win.pending_actions.is_empty());
        win.record_key(VK_BACK.0, false, false, false, false, false);
        let change = take_change(&mut win);
        win.finish_shortcut(&change, Ok(ShortcutSave::Saved));
        assert_eq!(win.state.config.builtin_shortcuts.screenshot["pin"], "");
        win.pending_actions.clear();
        win.reset_shortcut(row);
        win.pending_actions.pop_front();
        let reset = take_change(&mut win);
        win.finish_shortcut(&reset, Ok(ShortcutSave::Saved));
        assert_eq!(
            win.state.config.builtin_shortcuts.screenshot["pin"],
            "Ctrl+T"
        );
        let cfg = &win.state.config.builtin_shortcuts;
        assert!(builtin_conflict(cfg, 1, "pin", "Num1").is_none());
        assert!(builtin_conflict(cfg, 1, "pin", "Shift+Num1").is_some());
        assert!(builtin_conflict(cfg, 5, "play_pause", "Space").is_none());
    }

    #[test]
    fn global_save_uses_id_and_handles_a_new_script_or_a_cleared_record_key() {
        let mut config = AppConfig::default();
        let clear = ShortcutChange::Global {
            id: "toggle_record".into(),
            key: None,
        };
        config.shortcuts.actions.reverse();
        assert_eq!(clear.apply_to(&mut config), Ok(ShortcutSave::Saved));
        assert_eq!(config.shortcuts.stop_record_hotkey, None);
        assert!(
            config
                .shortcuts
                .actions
                .iter()
                .find(|a| a.id == "toggle_record")
                .unwrap()
                .hotkey
                .is_none()
        );
        let change = ShortcutChange::Global {
            id: "new_script".into(),
            key: Some("F9".into()),
        };
        assert_eq!(
            change.apply_to(&mut config),
            Ok(ShortcutSave::PendingAction)
        );
        let text = config.to_toml_string().unwrap();
        assert_eq!(
            AppConfig::from_toml_str(&text).unwrap().shortcuts,
            config.shortcuts
        );
    }
}
