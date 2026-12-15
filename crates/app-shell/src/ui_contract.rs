//! Shared Phase-2 contract between `app-shell` core (`env-architect`) and the 4 standalone
//! UI / Scripting / Cloud Sync modules (`ui-script-dev`):
//! - `script_engine.rs`
//! - `sync.rs`
//! - `settings_ui.rs`
//! - `feature_windows.rs`

use core_types::config::{CustomCapturePreset, ProxyConfig, TranslationSystemSettings};
use core_types::{
    AnnotationScene, AppConfig, ExportOptions, FormulaItem, OcrResult, PhysicalPoint, PhysicalRect,
    RecordingFormat, RgbaFrame, ShotAction, SpecialRect, StructuredDocument, TableDocument,
    TemplateContext, TranslationMode, TranslationResult,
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
    fn global_mouse_status(&self) -> crate::global_mouse::GlobalMouseStatus;
    fn restart_global_mouse(&mut self);
    fn on_apply_config(&mut self, config: AppConfig) -> Result<(), String>;
    fn on_test_script(&mut self, code: &str) -> Result<String, String>;
    fn on_export_conf(&mut self, path: &Path) -> Result<PortableExportReport, SyncError>;
    fn on_import_conf(&mut self, path: &Path) -> Result<PortableImportReport, SyncError>;
    fn on_sync_now(&mut self) -> Result<SyncReport, SyncError>;
    fn on_probe_hw_encoders(&mut self) -> Vec<String>;
    fn on_query_memory_kb(&mut self) -> (usize, usize);
    fn last_overlay_diagnostics(&self) -> Option<&str> {
        None
    }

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

    fn on_save_shortcut(
        &mut self,
        _change: &crate::settings_ui::ShortcutChange,
    ) -> Result<crate::settings_ui::ShortcutSave, String> {
        Err("当前窗口无法保存快捷键".into())
    }

    /// Synchronously check GitHub Releases for a newer SwiftPin version.
    fn on_check_for_updates(&mut self) -> UpdateCheckOutcome {
        UpdateCheckOutcome::Failed("更新检查回调未实现".into())
    }

    /// Open the Liquid Glass Software Update dialog from the Settings UI ("立即检查更新").
    /// Returns an optional concise Simplified Chinese status toast string (empty when handled by dialog).
    fn on_open_update_check(&mut self) -> String {
        String::new()
    }
}

// ============================================================================
// 4. Lazy Utility Windows Contract (`feature_windows.rs`)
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

// ============================================================================
// 5. Async Liquid Glass OCR / Translation & Preview Contract (`feature_windows.rs`)
// ============================================================================

/// Alias for `core_types::config::ProxyConfig` used by async Translation launch contracts.
pub type ProxySettings = ProxyConfig;

/// Callback invoked when the user clicks "翻译此段" inside the Liquid Glass OCR window.
/// Receives `(selected_or_all_text, latest_ocr_result)`.
pub type OcrTranslateCallback<'a> = Box<dyn FnMut(String, Option<OcrResult>) + 'a>;

/// Callback invoked when the user clicks "贴到桌面" inside the Liquid Glass Translation window.
/// Receives the translated `RgbaFrame` to pin onto the desktop immediately.
pub type PinTranslatedImageCallback<'a> = Box<dyn FnMut(RgbaFrame) + 'a>;

/// Launch contract for the `< 12 ms` Liquid Glass async OCR window (`open_ocr_window_async`).
///
/// Opens immediately showing `frame` + glass shimmer while a background worker runs WinRT OCR
/// and fast QR detection (or reuses `cached_ocr` directly when launched from an Image Pin).
pub struct OcrAsyncSource<'a> {
    pub frame: RgbaFrame,
    pub cached_ocr: Option<OcrResult>,
    pub initial_lang: Option<String>,
    pub on_translate_text: Option<OcrTranslateCallback<'a>>,
}

impl<'a> std::fmt::Debug for OcrAsyncSource<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OcrAsyncSource")
            .field("frame_dims", &(self.frame.width, self.frame.height))
            .field("has_cached_ocr", &self.cached_ocr.is_some())
            .field("initial_lang", &self.initial_lang)
            .field("has_on_translate_text", &self.on_translate_text.is_some())
            .finish()
    }
}

impl<'a> OcrAsyncSource<'a> {
    pub fn new(frame: RgbaFrame) -> Self {
        Self {
            frame,
            cached_ocr: None,
            initial_lang: None,
            on_translate_text: None,
        }
    }

    pub fn with_cached_ocr(mut self, ocr: Option<OcrResult>) -> Self {
        self.cached_ocr = ocr;
        self
    }

    pub fn with_initial_lang(mut self, lang: Option<String>) -> Self {
        self.initial_lang = lang;
        self
    }

    pub fn with_translate_callback<F>(mut self, cb: F) -> Self
    where
        F: FnMut(String, Option<OcrResult>) + 'a,
    {
        self.on_translate_text = Some(Box::new(cb));
        self
    }
}

/// Launch contract for the `< 12 ms` Liquid Glass async AI Translation window
/// (`open_translation_window_async`).
///
/// Opens immediately showing `frame` + glass shimmer while a background worker runs OCR (unless
/// `cached_ocr` / `initial_source_text` / `initial_result` is already provided) and fast batched
/// translation with `proxy`.
pub struct TranslateAsyncSource<'a> {
    pub frame: RgbaFrame,
    pub cached_ocr: Option<OcrResult>,
    pub initial_source_text: Option<String>,
    pub initial_result: Option<TranslationResult>,
    pub initial_mode: Option<TranslationMode>,
    pub proxy: ProxySettings,
    pub on_pin_translated_image: Option<PinTranslatedImageCallback<'a>>,
}

impl<'a> std::fmt::Debug for TranslateAsyncSource<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranslateAsyncSource")
            .field("frame_dims", &(self.frame.width, self.frame.height))
            .field("has_cached_ocr", &self.cached_ocr.is_some())
            .field("has_initial_source_text", &self.initial_source_text.is_some())
            .field("has_initial_result", &self.initial_result.is_some())
            .field("initial_mode", &self.initial_mode)
            .field("proxy", &self.proxy)
            .field(
                "has_on_pin_translated_image",
                &self.on_pin_translated_image.is_some(),
            )
            .finish()
    }
}

impl<'a> TranslateAsyncSource<'a> {
    pub fn new(frame: RgbaFrame, proxy: ProxySettings) -> Self {
        Self {
            frame,
            cached_ocr: None,
            initial_source_text: None,
            initial_result: None,
            initial_mode: None,
            proxy,
            on_pin_translated_image: None,
        }
    }

    pub fn with_cached_ocr(mut self, ocr: Option<OcrResult>) -> Self {
        self.cached_ocr = ocr;
        self
    }

    pub fn with_initial_source_text(mut self, text: Option<String>) -> Self {
        self.initial_source_text = text;
        self
    }

    pub fn with_initial_result(mut self, result: Option<TranslationResult>) -> Self {
        self.initial_result = result;
        self
    }

    pub fn with_initial_mode(mut self, mode: Option<TranslationMode>) -> Self {
        self.initial_mode = mode;
        self
    }

    pub fn with_pin_callback<F>(mut self, cb: F) -> Self
    where
        F: FnMut(RgbaFrame) + 'a,
    {
        self.on_pin_translated_image = Some(Box::new(cb));
        self
    }
}

/// Target Liquid Glass window kind for offline 150% HiDPI PNG preview export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeaturePreviewKind {
    Ocr,
    Translate,
}

/// Offline preview export specification for `--preview-ocr` and `--preview-translate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeaturePreviewSpec {
    pub kind: FeaturePreviewKind,
    pub out_path: PathBuf,
    pub dark_override: Option<bool>,
}

/// Signature implemented by `feature_windows::render_ocr_preview_png` and
/// `feature_windows::render_translate_preview_png`.
pub type FeaturePreviewHook =
    fn(&AppConfig, &Path, Option<bool>) -> Result<(), FeatureWindowError>;

// ============================================================================
// 6. GitHub Releases Auto & Manual Update Contract (`updater.rs` / `feature_windows.rs`)
// ============================================================================

/// Metadata for an available SwiftPin GitHub Release and its Windows x64 `.exe` asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// Normalized SemVer string without leading `'v'` (e.g. `"0.3.2"` or `"0.4.0-beta.1"`).
    pub version: String,
    /// Raw GitHub release tag (e.g. `"v0.3.2"`).
    pub tag_name: String,
    /// Human-readable release title.
    pub title: String,
    /// Markdown changelog / release notes body.
    pub notes: String,
    /// Browser URL to the GitHub Release page.
    pub html_url: String,
    /// Matched Windows x64 executable asset filename (e.g. `"swiftpin-windows-x64.exe"`).
    pub asset_name: String,
    /// Direct download URL (`browser_download_url`) for the `.exe` asset.
    pub download_url: String,
    /// Lowercase 64-char hex SHA-256 digest from GitHub asset `"digest"` or release notes.
    pub expected_sha256: Option<String>,
    /// Asset size in bytes reported by GitHub Releases API (`0` if unknown).
    pub asset_size_bytes: u64,
    /// Whether the release is marked as a GitHub prerelease.
    pub is_prerelease: bool,
}

/// Outcome of querying GitHub Releases for a newer SwiftPin version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateCheckOutcome {
    UpToDate { current_version: String },
    Available(ReleaseInfo),
    Failed(String),
}

/// Live progress and completion events emitted by `updater::download_and_verify_release`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDownloadEvent {
    Progress { downloaded: u64, total: u64 },
    Verifying,
    ReadyToInstall {
        staged_path: PathBuf,
        release: ReleaseInfo,
    },
    Failed(String),
}

/// Modal outcome returned by `feature_windows::open_update_dialog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDialogOutcome {
    Dismissed,
    SkipVersion(String),
    RestartNow {
        staged_path: PathBuf,
        release: ReleaseInfo,
    },
}

/// Launch configuration passed into `feature_windows::open_update_dialog`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateDialogLaunch {
    /// Optional pre-fetched release (when launched from background auto-check).
    /// If `None`, the dialog immediately spawns an async `updater::check_github_release`.
    pub initial_release: Option<ReleaseInfo>,
    /// Optional pre-downloaded and SHA-256-verified `.exe` path (for `UpdatePolicy::AutoUpgrade`).
    pub pre_staged_path: Option<PathBuf>,
    /// Optional explicit staging directory (defaults to `%LOCALAPPDATA%\SwiftPin\updates`).
    pub staging_dir: Option<PathBuf>,
}
