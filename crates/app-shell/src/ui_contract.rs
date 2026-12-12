//! Shared Phase-2 contract between `app-shell` core (`env-architect`) and the 4 standalone
//! UI / Scripting / Cloud Sync modules (`ui-script-dev`):
//! - `script_engine.rs`
//! - `sync.rs`
//! - `settings_ui.rs`
//! - `feature_windows.rs`

use core_types::config::{CustomCapturePreset, TranslationSystemSettings};
use core_types::{
    AnnotationScene, AppConfig, ExportOptions, FormulaItem, OcrResult, PhysicalPoint, PhysicalRect,
    RecordingFormat, RgbaFrame, ShotAction, SpecialRect, StructuredDocument, TableDocument,
    TemplateContext, TranslationResult,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

// ============================================================================
// 1. JS Scripting Engine Contract (`script_engine.rs`)
// ============================================================================

#[derive(Debug, Error)]
pub enum ScriptError {
    #[error("JavaScript 语法错误：{0}")]
    Syntax(String),
    #[error("JavaScript 运行时错误：{0}")]
    Runtime(String),
    #[error("JavaScript 类型错误：{0}")]
    TypeError(String),
    #[error("脚本宿主错误：{0}")]
    Host(String),
    #[error("脚本执行超时：{0}")]
    Timeout(String),
    #[error("读写错误：{0}")]
    Io(#[from] std::io::Error),
}

/// Dynamic JavaScript value exchanged with `ScriptEngine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ScriptValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Rect(PhysicalRect),
    Array(Vec<ScriptValue>),
    Object(BTreeMap<String, ScriptValue>),
}

impl ScriptValue {
    pub fn as_bool(&self) -> bool {
        match self {
            ScriptValue::Undefined | ScriptValue::Null => false,
            ScriptValue::Bool(b) => *b,
            ScriptValue::Number(n) => *n != 0.0 && !n.is_nan(),
            ScriptValue::String(s) => !s.is_empty(),
            _ => true,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ScriptValue::Number(n) => Some(*n),
            ScriptValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            ScriptValue::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        self.as_f64().map(|v| v.round() as i32)
    }

    pub fn to_display_string(&self) -> String {
        match self {
            ScriptValue::Undefined => "undefined".into(),
            ScriptValue::Null => "null".into(),
            ScriptValue::Bool(b) => b.to_string(),
            ScriptValue::Number(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            ScriptValue::String(s) => s.clone(),
            ScriptValue::Rect(r) => {
                format!("Rect({}, {}, {}, {})", r.x, r.y, r.width, r.height)
            }
            ScriptValue::Array(items) => {
                let joined: Vec<String> = items.iter().map(Self::to_display_string).collect();
                format!("[{}]", joined.join(", "))
            }
            ScriptValue::Object(map) => {
                serde_json::to_string(map).unwrap_or_else(|_| "[object Object]".into())
            }
        }
    }
}

/// Host bridge invoked by `pixpin.*` and `swiftpin.*` global JS APIs.
pub trait ScriptHost {
    fn get_cursor_pos(&mut self) -> PhysicalPoint;
    fn get_special_rect(&mut self, sp: SpecialRect) -> PhysicalRect;
    fn set_screenshot_rect(&mut self, rect: PhysicalRect);
    fn set_screenshot_aspect_ratio(&mut self, ratio: f64);
    fn switch_screenshot_mode(&mut self);
    fn screen_shot(&mut self, action: ShotAction);
    fn open_custom_screenshot(&mut self);
    fn direct_screenshot(
        &mut self,
        rect: PhysicalRect,
        action: ShotAction,
        save_path: Option<PathBuf>,
    );
    fn direct_screenshot_special(&mut self, sp: SpecialRect, action: ShotAction);
    fn delay_screenshot(
        &mut self,
        secs: f32,
        rect: Option<PhysicalRect>,
        radius: Option<u8>,
        ratio: Option<f64>,
        show_tips: bool,
    );
    fn long_screenshot(&mut self, rect: Option<PhysicalRect>, auto_open_widget: bool);
    fn gif_screenshot(&mut self, rect: Option<PhysicalRect>, auto_open_widget: bool);
    fn gif_shot_pause(&mut self);
    fn has_long_shot_widget(&mut self) -> bool;
    fn pin_from_clipboard(&mut self);
    fn pin_from_files(&mut self, files: Vec<PathBuf>);
    fn pin_selected_file(&mut self);
    fn restore_last_closed_pin(&mut self);
    fn close_all_pins(&mut self);
    fn destroy_all_pins(&mut self);
    fn hide_or_show_all_pins(&mut self);
    fn is_all_pins_hidden(&mut self) -> bool;
    fn hide_or_show_pins_except_selected(&mut self);
    fn switch_pin_group(&mut self);
    fn trigger_mouse_penetration(&mut self);
    fn set_all_pins_roi_mode(&mut self, enabled: bool);
    fn save_all_pin_images(&mut self, folder: Option<PathBuf>);
    fn translate_clipboard(&mut self);
    fn set_disable_shortcuts(&mut self, disabled: bool);
    fn is_disable_shortcuts(&mut self) -> bool;
    fn move_cursor_by(&mut self, dx: i32, dy: i32);
    fn toggle_window_topmost_under_mouse(&mut self);
    fn open_configuration_window(&mut self);
    fn open_documentation(&mut self);
    fn run_system_async(&mut self, cmd: &str) -> Result<(), String>;
    fn run_system_sync(&mut self, cmd: &str, timeout_secs: u64) -> Result<(i32, String, String), String>;
    fn quit(&mut self);
}

// ============================================================================
// 2. Portable Export/Import & Cloud Sync Contract (`sync.rs`)
// ============================================================================

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("云端同步未启用")]
    Disabled,
    #[error("同步配置无效：{0}")]
    InvalidConfig(String),
    #[error("同步读写错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("配置序列化错误：{0}")]
    Serde(String),
    #[error("HTTP/WebDAV 请求错误（状态码 {status}）：{message}")]
    Http { status: u16, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableExportReport {
    pub exported_keys: usize,
    pub skipped_local_keys: usize,
    pub output_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableImportReport {
    pub merged_keys: usize,
    pub skipped_local_keys: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub pushed_keys: usize,
    pub pulled_keys: usize,
    pub unchanged_keys: usize,
    pub conflicts_resolved: usize,
    pub synced_at_ms: i64,
    pub backend_summary: String,
}

// ============================================================================
// 3. 13-Tab Settings UI Contract (`settings_ui.rs`)
// ============================================================================

#[derive(Debug, Error)]
pub enum SettingsUiError {
    #[error("创建设置窗口失败：{0}")]
    Window(String),
    #[error("设置错误：{0}")]
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SettingsTabId {
    System,
    Appearance,
    Screenshot,
    Pin,
    Annotation,
    Save,
    PinMouse,
    GlobalMouse,
    ShortcutsActions,
    BuiltInShortcuts,
    ScriptReference,
    ExportImportSync,
    Performance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsTabInfo {
    pub id: SettingsTabId,
    pub key: &'static str,
    pub title: &'static str,
    pub title_zh: &'static str,
    pub section_count: usize,
}

/// Host callbacks invoked interactively by the lazy Settings window.
pub trait SettingsHost {
    fn on_apply_config(&mut self, config: AppConfig);
    fn on_test_script(&mut self, code: &str) -> Result<String, String>;
    fn on_export_conf(&mut self, path: &Path) -> Result<PortableExportReport, SyncError>;
    fn on_import_conf(&mut self, path: &Path) -> Result<PortableImportReport, SyncError>;
    fn on_sync_now(&mut self) -> Result<SyncReport, SyncError>;
    fn on_probe_hw_encoders(&mut self) -> Vec<String>;
    fn on_query_memory_kb(&mut self) -> (usize, usize);

    /// Query Windows 11 `PrintScreenKeyForSnippingEnabled` state and PrtSc takeover status.
    /// Returns `(windows_snipping_enabled, status_label_zh)`.
    fn on_check_prtsc_status(&mut self) -> (bool, String) {
        (false, "PrtSc 状态未检测".into())
    }

    /// Toggle Windows 11 `PrintScreenKeyForSnippingEnabled` (`false` releases PrtSc for SwiftPin).
    fn on_toggle_prtsc_snipping(&mut self, _enable_windows_snipping: bool) -> Result<String, String> {
        Ok("已更新 PrtSc 系统设置".into())
    }

    /// Test translation configuration using a short sample text.
    fn on_test_translate(&mut self, _settings: &TranslationSystemSettings) -> Result<String, String> {
        Err("翻译测试回调未实现".into())
    }

    /// Temporarily suspend (`true`) or restore (`false`) global hotkeys while the Settings UI
    /// Key Recorder is actively capturing a physical shortcut press.
    fn on_hotkey_recording_changed(&mut self, _recording: bool) {}
}

// ============================================================================
// 4. Lazy Utility / Pro Feature Windows Contract (`feature_windows.rs`)
// ============================================================================

#[derive(Debug, Error)]
pub enum FeatureWindowError {
    #[error("窗口错误：{0}")]
    Window(String),
    #[error("渲染 / 导出错误：{0}")]
    Render(#[from] render_canvas::RenderError),
    #[error("文字识别 / AI 错误：{0}")]
    Ocr(#[from] core_types::OcrError),
    #[error("录屏错误：{0}")]
    Recorder(#[from] screen_recorder::RecorderError),
    #[error("读写错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("错误：{0}")]
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModernSaveChoice {
    pub path: PathBuf,
    pub options: ExportOptions,
    pub copy_file: bool,
    pub copy_path: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomCaptureSpec {
    pub width: u32,
    pub height: u32,
    pub pos: Option<PhysicalPoint>,
    pub reuse_last_region: bool,
    pub delay_secs: f32,
    pub lock_aspect: bool,
}

/// Result returned from `open_custom_capture_dialog`, preserving modified presets even on cancel (`P0-22`).
#[derive(Debug, Clone, PartialEq)]
pub struct CustomCaptureDialogResult {
    pub spec: Option<CustomCaptureSpec>,
    pub updated_presets: Vec<CustomCapturePreset>,
}

/// Callback invoked by Stitch Window's "新建截图" button to capture a real interactive region (`P0-23`).
pub type StitchCaptureCallback<'a> = &'a mut dyn FnMut() -> Option<RgbaFrame>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OcrWindowOutcome {
    pub copied_text: Option<String>,
    pub saved_audio: Option<PathBuf>,
    pub closed_after_copy: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TranslationWindowOutcome {
    pub translated_text: Option<String>,
    pub translated_image: Option<RgbaFrame>,
}

#[derive(Debug, Clone)]
pub struct StitchWindowOutcome {
    pub result_frame: RgbaFrame,
    pub action: ShotAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackExportOutcome {
    pub exported_path: Option<PathBuf>,
    pub format: RecordingFormat,
    pub copy_to_clipboard: bool,
}

/// Optional callbacks used when launching utility windows from `app-shell`.
pub struct FeatureWindowContext<'a> {
    pub config: &'a AppConfig,
    pub template_ctx: &'a TemplateContext,
    pub scene: Option<&'a AnnotationScene>,
    pub initial_ocr: Option<&'a OcrResult>,
    pub initial_translation: Option<&'a TranslationResult>,
    pub initial_table: Option<TableDocument>,
    pub initial_formulas: Vec<FormulaItem>,
    pub initial_document: Option<StructuredDocument>,
}
