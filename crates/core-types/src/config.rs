//! Complete `AppConfig` covering all 13 PixPin configuration pages, Performance/Memory Residency
//! profiles, `.swiftconf`/`.pixconf` incremental diff-only export & merge, and
//! multi-device Cloud Sync configuration (WebDAV / SyncFolder / S3 / Custom HTTP) with per-key timestamps.

use crate::annotation::{
    LineCapStyle, LineJoinStyle, PencilSnapAngle, SizeTier, TextWrapMode,
};
use crate::color::{ColorFormatEntry, RgbaColor};
use crate::command::{ExportFormat, ShotAction};
use crate::frame::HdrFilterMode;
use crate::geometry::{AnchorDisplayMode, ZoomAnchor};
use crate::ocr::{
    OcrLayoutMode, PunctuationMode, TranslationMode, TranslationProviderConfig,
    TranslationProviderKind,
};
use crate::pin::{
    default_text_markup_palette, PinLockRestrictions, ThumbnailScaleMode, TransparencyHitMode,
};
use crate::stitch::LongShotConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;

fn default_true() -> bool {
    true
}

fn default_stop_record_hotkey() -> Option<String> {
    Some("Ctrl+Shift+R".into())
}

/// Keys excluded when exporting portable `.swiftconf`/`.pixconf` bundles or running cloud sync
/// (local machine paths, proxies, auto-start, admin elevation, context menu, API secrets).
pub const NON_PORTABLE_CONFIG_PATHS: &[&str] = &[
    "system.auto_start",
    "system.run_as_admin",
    "system.explorer_context_menu",
    "system.floating_ball_pos",
    "system.proxy",
    "system.translation.provider",
    "screenshot.capture_engine",
    "save.quick_save.path_template",
    "save.quick_record.path_template",
    "save.auto_save.path_template",
    "save.path_bookmarks",
    "sync.backend",
    "sync.last_sync_ms",
];

// ============================================================================
// 1. System Settings (`settings/system`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExplorerContextMenuMode {
    #[default]
    ImagesOnly,
    AllFiles,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FloatingBarMode {
    #[default]
    FloatingBall,
    ExpandedToolbar,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ClipboardImageFileMode {
    #[default]
    Auto,
    Png,
    Jpg,
    Webp,
    Bmp,
    Avif,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TrayClickAction {
    #[default]
    Screenshot,
    Pin,
    ScreenshotAndPin,
    OpenSettings,
    ToggleDisableHotkeys,
    ToggleHideAllPins,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UpdatePolicy {
    AutoUpgrade,
    #[default]
    NotifyDialog,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReleaseChannel {
    #[default]
    Stable,
    Beta,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProxyConfig {
    #[default]
    System,
    None,
    Http { host: String, port: u16 },
    Socks5 { host: String, port: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OcrSystemSettings {
    pub default_layout: OcrLayoutMode,
    pub show_dialog_on_capture: bool,
    pub show_dialog_on_copy_selected: bool,
    pub show_dialog_on_copy_all: bool,
    pub punctuation: PunctuationMode,
    pub default_language: String,
    pub remove_spaces: bool,
}

impl Default for OcrSystemSettings {
    fn default() -> Self {
        Self {
            default_layout: OcrLayoutMode::SmartParagraph,
            show_dialog_on_capture: true,
            show_dialog_on_copy_selected: true,
            show_dialog_on_copy_all: true,
            punctuation: PunctuationMode::KeepOriginal,
            default_language: "auto".into(),
            remove_spaces: false,
        }
    }
}

/// Alias for `TranslationSystemSettings`.
pub type TranslationSettings = TranslationSystemSettings;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationSystemSettings {
    pub target_lang: String,
    pub mode: TranslationMode,
    pub enable_fallback_lang: bool,
    pub fallback_lang: String,
    pub provider: TranslationProviderConfig,
}

impl Default for TranslationSystemSettings {
    fn default() -> Self {
        Self {
            target_lang: "auto".into(),
            mode: TranslationMode::ImageToText,
            enable_fallback_lang: true,
            fallback_lang: "en".into(),
            provider: TranslationProviderConfig::BuiltInDefault,
        }
    }
}

impl TranslationSystemSettings {
    pub const fn provider_kind(&self) -> TranslationProviderKind {
        self.provider.kind()
    }

    pub fn api_endpoint(&self) -> &str {
        self.provider.endpoint()
    }

    pub fn api_key(&self) -> &str {
        self.provider.api_key()
    }

    pub fn app_id(&self) -> &str {
        self.provider.app_id()
    }

    pub fn app_secret(&self) -> &str {
        self.provider.app_secret()
    }

    pub fn model(&self) -> &str {
        self.provider.model()
    }

    pub fn set_provider(
        &mut self,
        kind: TranslationProviderKind,
        endpoint: impl Into<String>,
        api_key: impl Into<String>,
        app_id: impl Into<String>,
        app_secret: impl Into<String>,
        model: impl Into<String>,
    ) {
        self.provider = TranslationProviderConfig::from_parts(
            kind, endpoint, api_key, app_id, app_secret, model,
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemSettings {
    pub ui_language: String,
    pub ignore_copy_macro: bool,
    pub auto_start: bool,
    pub run_as_admin: bool,
    pub explorer_context_menu: ExplorerContextMenuMode,
    pub floating_bar_mode: FloatingBarMode,
    pub floating_bar_idle_opacity_percent: u8,
    pub floating_bar_hide_in_fullscreen: bool,
    pub floating_bar_hide_in_capture: bool,
    pub floating_bar_ignore_apps: Vec<String>,
    /// Persisted desktop `(x, y)` coordinates of the floating ball / toolbar (`P0-25`).
    #[serde(default)]
    pub floating_ball_pos: Option<(i32, i32)>,
    pub clipboard_copy_file_mode: ClipboardImageFileMode,
    pub ocr: OcrSystemSettings,
    pub translation: TranslationSystemSettings,
    pub tray_left_click: TrayClickAction,
    pub tray_double_click: TrayClickAction,
    pub tray_middle_click: TrayClickAction,
    pub update_policy: UpdatePolicy,
    pub release_channel: ReleaseChannel,
    #[serde(default)]
    pub skipped_version: Option<String>,
    pub proxy: ProxyConfig,
    pub share_analytics: bool,
}

impl Default for SystemSettings {
    fn default() -> Self {
        Self {
            ui_language: "zh-CN".into(),
            ignore_copy_macro: true,
            auto_start: false,
            run_as_admin: false,
            explorer_context_menu: ExplorerContextMenuMode::ImagesOnly,
            floating_bar_mode: FloatingBarMode::FloatingBall,
            floating_bar_idle_opacity_percent: 60,
            floating_bar_hide_in_fullscreen: true,
            floating_bar_hide_in_capture: true,
            floating_bar_ignore_apps: Vec::new(),
            floating_ball_pos: None,
            clipboard_copy_file_mode: ClipboardImageFileMode::Auto,
            ocr: OcrSystemSettings::default(),
            translation: TranslationSystemSettings::default(),
            tray_left_click: TrayClickAction::Screenshot,
            tray_double_click: TrayClickAction::None,
            tray_middle_click: TrayClickAction::Pin,
            update_policy: UpdatePolicy::NotifyDialog,
            release_channel: ReleaseChannel::Stable,
            skipped_version: None,
            proxy: ProxyConfig::System,
            share_analytics: false,
        }
    }
}

// ============================================================================
// 2. Appearance Settings (`settings/appearance`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TrayIconStyle {
    #[default]
    Auto,
    OriginalColor,
    CustomMonochrome(RgbaColor),
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DialogStyle {
    #[default]
    Modern,
    Classic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub theme_mode: ThemeMode,
    pub theme_font: String,
    pub accent_color: RgbaColor,
    pub lock_border_color: RgbaColor,
    pub capture_mask_color: RgbaColor,
    pub click_through_shadow_color: RgbaColor,
    pub tray_icon_style: TrayIconStyle,
    pub toolbar_icon_size: SizeTier,
    pub color_picker_style: DialogStyle,
    pub save_dialog_style: DialogStyle,
    /// `0..=20` px (default 4).
    pub selection_border_width: u8,
    /// `None` = follow `accent_color`.
    pub selection_border_color: Option<RgbaColor>,
    pub anchor_mode: AnchorDisplayMode,
    pub selection_switch_animation: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            theme_font: "Microsoft YaHei UI".into(),
            accent_color: RgbaColor::BRAND_BLUE,
            lock_border_color: RgbaColor::rgb(255, 140, 0),
            capture_mask_color: RgbaColor::rgba(0, 0, 0, 120),
            click_through_shadow_color: RgbaColor::rgba(76, 175, 80, 140),
            tray_icon_style: TrayIconStyle::Auto,
            toolbar_icon_size: SizeTier::Medium,
            color_picker_style: DialogStyle::Modern,
            save_dialog_style: DialogStyle::Modern,
            selection_border_width: 4,
            selection_border_color: None,
            anchor_mode: AnchorDisplayMode::EightWay,
            selection_switch_animation: true,
        }
    }
}

// ============================================================================
// 3. Screenshot, Long-Shot & Recorder Settings (`settings/screenshot`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiDetectionMode {
    #[default]
    DetectElements,
    WindowsOnly,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GuideDisplayTrigger {
    Disabled,
    #[default]
    OnAltHold,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum QrDetectMode {
    #[default]
    Auto,
    Manual,
    DirectShowPayload,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CaptureWheelAction {
    #[default]
    SwitchElementHierarchy,
    ResizeSelection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CaptureEngineMode {
    #[default]
    Auto,
    CompatibilityGdi,
    PerformanceDxgiWgc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RecToolbarVisibility {
    #[default]
    AskWhenOverlapping,
    AlwaysShow,
    AlwaysHide,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomCapturePreset {
    pub id: String,
    pub title: String,
    pub description: String,
    pub width: u32,
    pub height: u32,
    pub pos_x: Option<i32>,
    pub pos_y: Option<i32>,
    pub delay_ms: u32,
}

impl CustomCapturePreset {
    pub fn built_in_presets() -> Vec<Self> {
        vec![
            Self {
                id: "xiaohongshu".into(),
                title: "小红书笔记".into(),
                description: "3:4 竖版笔记".into(),
                width: 1080,
                height: 1440,
                pos_x: None,
                pos_y: None,
                delay_ms: 0,
            },
            Self {
                id: "short_video".into(),
                title: "短视频".into(),
                description: "9:16 竖屏".into(),
                width: 1080,
                height: 1920,
                pos_x: None,
                pos_y: None,
                delay_ms: 0,
            },
            Self {
                id: "wechat_cover".into(),
                title: "微信文章封面".into(),
                description: "2.35:1 公众号封面".into(),
                width: 900,
                height: 383,
                pos_x: None,
                pos_y: None,
                delay_ms: 0,
            },
            Self {
                id: "bilibili_cover".into(),
                title: "B站视频封面".into(),
                description: "16:10 视频封面".into(),
                width: 1146,
                height: 717,
                pos_x: None,
                pos_y: None,
                delay_ms: 0,
            },
            Self {
                id: "ecommerce_square".into(),
                title: "电商商品图".into(),
                description: "1:1 方形商品图".into(),
                width: 800,
                height: 800,
                pos_x: None,
                pos_y: None,
                delay_ms: 0,
            },
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MagnifierSettings {
    pub enabled: bool,
    /// `1..=100` (default 11).
    pub zoom_factor: u8,
    pub show_grid: bool,
    pub show_crosshair: bool,
    pub show_center_box: bool,
    pub show_capture_border: bool,
    pub show_capture_handles: bool,
    pub show_annotations: bool,
    pub show_annotation_guides: bool,
    pub show_cursor_coords: bool,
    pub grid_color: RgbaColor,
    pub smooth_scaling: bool,
    pub show_shortcut_hints: bool,
    pub color_formats: Vec<ColorFormatEntry>,
}

impl Default for MagnifierSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            zoom_factor: 11,
            show_grid: true,
            show_crosshair: true,
            show_center_box: true,
            show_capture_border: true,
            show_capture_handles: false,
            show_annotations: true,
            show_annotation_guides: true,
            show_cursor_coords: true,
            grid_color: RgbaColor::rgba(128, 128, 128, 160),
            smooth_scaling: false,
            show_shortcut_hints: true,
            color_formats: ColorFormatEntry::default_list(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecorderPreferences {
    pub exit_after_encode: bool,
    pub suppress_audio_warning: bool,
    pub hardware_accel_encode: bool,
    pub smooth_mouse_trajectory: bool,
    pub toolbar_visibility: RecToolbarVisibility,
    pub key_history_count: u8,
    pub key_display_secs: u8,
    pub key_merge_max_chars: u8,
    pub simplify_mouse_animation: bool,
}

impl Default for RecorderPreferences {
    fn default() -> Self {
        Self {
            exit_after_encode: false,
            suppress_audio_warning: false,
            hardware_accel_encode: true,
            smooth_mouse_trajectory: true,
            toolbar_visibility: RecToolbarVisibility::AskWhenOverlapping,
            key_history_count: 5,
            key_display_secs: 2,
            key_merge_max_chars: 5,
            simplify_mouse_animation: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolbarModuleId {
    // Annotations (13)
    RectEllipse,
    Polyline,
    Arrow,
    SerialNumber,
    Pencil,
    Highlighter,
    Mosaic,
    AutoMosaic,
    Text,
    Eraser,
    Spotlight,
    Magnifier,
    Watermark,
    // History (3)
    Undo,
    Redo,
    ClearAnnotations,
    // AI & Recognition (6)
    Ocr,
    Translate,
    TableOcr,
    FormulaOcr,
    DocumentOcr,
    QrCode,
    // Advanced Tools (5)
    LongShot,
    ScreenRecord,
    Stitch,
    LiveWindowPin,
    Print,
    // Output (4)
    Pin,
    Save,
    Copy,
    Close,
}

impl ToolbarModuleId {
    /// Complete canonical list of all capture toolbar modules in clean natural toolbar order.
    pub const ALL: &'static [ToolbarModuleId] = &[
        // Annotations (frequent first so MinimalDaily/FullPro sit in natural left-to-right order)
        Self::RectEllipse,
        Self::Arrow,
        Self::Pencil,
        Self::Highlighter,
        Self::Text,
        Self::Mosaic,
        Self::SerialNumber,
        Self::Eraser,
        Self::Polyline,
        Self::AutoMosaic,
        Self::Spotlight,
        Self::Magnifier,
        Self::Watermark,
        // History
        Self::Undo,
        Self::Redo,
        Self::ClearAnnotations,
        // AI & Recognition
        Self::Ocr,
        Self::Translate,
        Self::TableOcr,
        Self::FormulaOcr,
        Self::DocumentOcr,
        Self::QrCode,
        // Advanced Tools
        Self::LongShot,
        Self::ScreenRecord,
        Self::Stitch,
        Self::LiveWindowPin,
        Self::Print,
        // Output
        Self::Pin,
        Self::Save,
        Self::Copy,
        Self::Close,
    ];

    pub const fn display_name_zh(&self) -> &'static str {
        match self {
            Self::RectEllipse => "矩形 / 椭圆",
            Self::Polyline => "折线",
            Self::Arrow => "箭头",
            Self::SerialNumber => "序号",
            Self::Pencil => "画笔",
            Self::Highlighter => "荧光笔",
            Self::Mosaic => "马赛克 / 模糊",
            Self::AutoMosaic => "自动隐私打码",
            Self::Text => "文字",
            Self::Eraser => "橡皮擦",
            Self::Spotlight => "聚光灯",
            Self::Magnifier => "放大镜标注",
            Self::Watermark => "水印",
            Self::Undo => "撤销",
            Self::Redo => "重做",
            Self::ClearAnnotations => "清空标注",
            Self::Ocr => "文字识别 (OCR)",
            Self::Translate => "截图翻译",
            Self::TableOcr => "表格识别",
            Self::FormulaOcr => "公式识别",
            Self::DocumentOcr => "文档识别",
            Self::QrCode => "二维码识别",
            Self::LongShot => "滚动长截图",
            Self::ScreenRecord => "录屏 / GIF",
            Self::Stitch => "多图拼图",
            Self::LiveWindowPin => "窗口实时贴图",
            Self::Print => "打印",
            Self::Pin => "贴图到屏幕",
            Self::Save => "保存图片",
            Self::Copy => "复制到剪贴板",
            Self::Close => "取消 / 关闭",
        }
    }

    /// Compact 2–4 character Chinese label suitable for overflow popover tiles and badges.
    pub const fn short_label_zh(&self) -> &'static str {
        match self {
            Self::RectEllipse => "矩形",
            Self::Polyline => "折线",
            Self::Arrow => "箭头",
            Self::SerialNumber => "序号",
            Self::Pencil => "画笔",
            Self::Highlighter => "荧光笔",
            Self::Mosaic => "马赛克",
            Self::AutoMosaic => "隐私码",
            Self::Text => "文字",
            Self::Eraser => "橡皮擦",
            Self::Spotlight => "聚光灯",
            Self::Magnifier => "放大镜",
            Self::Watermark => "水印",
            Self::Undo => "撤销",
            Self::Redo => "重做",
            Self::ClearAnnotations => "清空",
            Self::Ocr => "OCR",
            Self::Translate => "翻译",
            Self::TableOcr => "表格",
            Self::FormulaOcr => "公式",
            Self::DocumentOcr => "文档",
            Self::QrCode => "扫码",
            Self::LongShot => "长截图",
            Self::ScreenRecord => "录屏",
            Self::Stitch => "拼图",
            Self::LiveWindowPin => "窗贴",
            Self::Print => "打印",
            Self::Pin => "贴图",
            Self::Save => "保存",
            Self::Copy => "复制",
            Self::Close => "关闭",
        }
    }

    pub const fn category_zh(&self) -> &'static str {
        match self {
            Self::RectEllipse
            | Self::Polyline
            | Self::Arrow
            | Self::SerialNumber
            | Self::Pencil
            | Self::Highlighter
            | Self::Mosaic
            | Self::AutoMosaic
            | Self::Text
            | Self::Eraser
            | Self::Spotlight
            | Self::Magnifier
            | Self::Watermark => "标注工具",
            Self::Undo | Self::Redo | Self::ClearAnnotations => "历史操作",
            Self::Ocr
            | Self::Translate
            | Self::TableOcr
            | Self::FormulaOcr
            | Self::DocumentOcr
            | Self::QrCode => "识别与 AI",
            Self::LongShot
            | Self::ScreenRecord
            | Self::Stitch
            | Self::LiveWindowPin
            | Self::Print => "进阶工具",
            Self::Pin | Self::Save | Self::Copy | Self::Close => "输出操作",
        }
    }

    /// Logical zone index for visual separator placement:
    /// `0` = Annotations, `1` = History, `2` = AI & Recognition, `3` = Advanced Tools, `4` = Output.
    pub const fn zone_index(&self) -> u8 {
        match self {
            Self::RectEllipse
            | Self::Polyline
            | Self::Arrow
            | Self::SerialNumber
            | Self::Pencil
            | Self::Highlighter
            | Self::Mosaic
            | Self::AutoMosaic
            | Self::Text
            | Self::Eraser
            | Self::Spotlight
            | Self::Magnifier
            | Self::Watermark => 0,
            Self::Undo | Self::Redo | Self::ClearAnnotations => 1,
            Self::Ocr
            | Self::Translate
            | Self::TableOcr
            | Self::FormulaOcr
            | Self::DocumentOcr
            | Self::QrCode => 2,
            Self::LongShot
            | Self::ScreenRecord
            | Self::Stitch
            | Self::LiveWindowPin
            | Self::Print => 3,
            Self::Pin | Self::Save | Self::Copy | Self::Close => 4,
        }
    }

    pub const fn hotkey_hint(&self) -> &'static str {
        match self {
            Self::RectEllipse => "Shift+1",
            Self::Polyline => "Shift+2",
            Self::Arrow => "Shift+3",
            Self::SerialNumber => "Shift+4",
            Self::Pencil => "Shift+5",
            Self::Highlighter => "Shift+6",
            Self::Mosaic => "Shift+7",
            Self::AutoMosaic => "Shift+[",
            Self::Text => "Shift+8",
            Self::Eraser => "Shift+9",
            Self::Spotlight => "Shift+0",
            Self::Magnifier => "Shift+=",
            Self::Watermark => "Shift+-",
            Self::Undo => "Ctrl+Z",
            Self::Redo => "Ctrl+Y",
            Self::ClearAnnotations => "Ctrl+Shift+Z",
            Self::Ocr => "Shift+C",
            Self::Translate => "Ctrl+Q",
            Self::TableOcr => "Shift+Q",
            Self::FormulaOcr => "Shift+F",
            Self::DocumentOcr => "Shift+E",
            Self::QrCode => "Q",
            Self::LongShot => "L",
            Self::ScreenRecord => "G",
            Self::Stitch => "Alt+D",
            Self::LiveWindowPin => "Alt+W",
            Self::Print => "Ctrl+P",
            Self::Pin => "Ctrl+T",
            Self::Save => "Ctrl+S",
            Self::Copy => "Enter",
            Self::Close => "Esc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ToolbarModuleVisibility {
    #[default]
    Visible,
    InMoreMenu,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ToolbarPreset {
    #[default]
    MinimalDaily,
    UltraClean,
    FullPro,
    Custom,
}

impl ToolbarPreset {
    pub const fn display_name_zh(&self) -> &'static str {
        match self {
            Self::MinimalDaily => "极简日常",
            Self::UltraClean => "极客精简",
            Self::FullPro => "全能专业",
            Self::Custom => "自定义",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ToolbarModuleEntry {
    pub id: ToolbarModuleId,
    pub visibility: ToolbarModuleVisibility,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolbarModulesConfig {
    /// Continuous capture toolbar icon size in DIP (`16..=36`, default `22`).
    pub icon_size_px: u8,
    pub preset: ToolbarPreset,
    pub modules: Vec<ToolbarModuleEntry>,
}

impl ToolbarModulesConfig {
    pub const MIN_ICON_SIZE_PX: u8 = 16;
    pub const MAX_ICON_SIZE_PX: u8 = 36;
    pub const DEFAULT_ICON_SIZE_PX: u8 = 22;

    const fn default_visibility_for(
        preset: ToolbarPreset,
        id: ToolbarModuleId,
    ) -> ToolbarModuleVisibility {
        match preset {
            ToolbarPreset::MinimalDaily | ToolbarPreset::Custom => match id {
                ToolbarModuleId::RectEllipse
                | ToolbarModuleId::Arrow
                | ToolbarModuleId::Pencil
                | ToolbarModuleId::Text
                | ToolbarModuleId::Mosaic
                | ToolbarModuleId::SerialNumber
                | ToolbarModuleId::Undo
                | ToolbarModuleId::Redo
                | ToolbarModuleId::Ocr
                | ToolbarModuleId::Translate
                | ToolbarModuleId::Pin
                | ToolbarModuleId::Save
                | ToolbarModuleId::Copy
                | ToolbarModuleId::Close => ToolbarModuleVisibility::Visible,
                _ => ToolbarModuleVisibility::InMoreMenu,
            },
            ToolbarPreset::UltraClean => match id {
                ToolbarModuleId::RectEllipse
                | ToolbarModuleId::Arrow
                | ToolbarModuleId::Text
                | ToolbarModuleId::Mosaic
                | ToolbarModuleId::Undo
                | ToolbarModuleId::Ocr
                | ToolbarModuleId::Translate
                | ToolbarModuleId::Pin
                | ToolbarModuleId::Copy
                | ToolbarModuleId::Close => ToolbarModuleVisibility::Visible,
                _ => ToolbarModuleVisibility::InMoreMenu,
            },
            ToolbarPreset::FullPro => match id {
                ToolbarModuleId::RectEllipse
                | ToolbarModuleId::Arrow
                | ToolbarModuleId::Pencil
                | ToolbarModuleId::Highlighter
                | ToolbarModuleId::Text
                | ToolbarModuleId::Mosaic
                | ToolbarModuleId::SerialNumber
                | ToolbarModuleId::Eraser
                | ToolbarModuleId::Undo
                | ToolbarModuleId::Redo
                | ToolbarModuleId::Ocr
                | ToolbarModuleId::Translate
                | ToolbarModuleId::TableOcr
                | ToolbarModuleId::FormulaOcr
                | ToolbarModuleId::DocumentOcr
                | ToolbarModuleId::LongShot
                | ToolbarModuleId::ScreenRecord
                | ToolbarModuleId::Stitch
                | ToolbarModuleId::Pin
                | ToolbarModuleId::Save
                | ToolbarModuleId::Copy
                | ToolbarModuleId::Close => ToolbarModuleVisibility::Visible,
                _ => ToolbarModuleVisibility::InMoreMenu,
            },
        }
    }

    pub fn for_preset(preset: ToolbarPreset) -> Self {
        let modules = ToolbarModuleId::ALL
            .iter()
            .map(|&id| ToolbarModuleEntry {
                id,
                visibility: Self::default_visibility_for(preset, id),
            })
            .collect();
        Self {
            icon_size_px: Self::DEFAULT_ICON_SIZE_PX,
            preset,
            modules,
        }
    }

    /// Returns a normalized module list guaranteeing every `ToolbarModuleId` appears
    /// exactly once (preserving custom order/visibility and filling missing IDs cleanly).
    pub fn normalized_modules(&self) -> Vec<ToolbarModuleEntry> {
        let mut out = Vec::with_capacity(ToolbarModuleId::ALL.len());
        let mut seen = [false; ToolbarModuleId::ALL.len()];
        for &entry in &self.modules {
            if let Some(pos) = ToolbarModuleId::ALL.iter().position(|&x| x == entry.id) {
                if !seen[pos] {
                    seen[pos] = true;
                    out.push(entry);
                }
            }
        }
        for (idx, &id) in ToolbarModuleId::ALL.iter().enumerate() {
            if !seen[idx] {
                let entry = ToolbarModuleEntry {
                    id,
                    visibility: Self::default_visibility_for(self.preset, id),
                };
                // Place newly introduced `Close` right next to `Copy` on legacy configs so existing
                // users immediately get the red `×` close button without resetting their toolbar.
                if id == ToolbarModuleId::Close {
                    if let Some(copy_pos) =
                        out.iter().position(|e| e.id == ToolbarModuleId::Copy)
                    {
                        out.insert(copy_pos + 1, entry);
                        continue;
                    }
                }
                out.push(entry);
            }
        }
        out
    }

    pub fn visibility_of(&self, id: ToolbarModuleId) -> ToolbarModuleVisibility {
        self.modules
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.visibility)
            .unwrap_or_else(|| Self::default_visibility_for(self.preset, id))
    }

    pub fn visible_modules(&self) -> Vec<ToolbarModuleId> {
        self.normalized_modules()
            .into_iter()
            .filter(|e| e.visibility == ToolbarModuleVisibility::Visible)
            .map(|e| e.id)
            .collect()
    }

    pub fn more_menu_modules(&self) -> Vec<ToolbarModuleId> {
        self.normalized_modules()
            .into_iter()
            .filter(|e| e.visibility == ToolbarModuleVisibility::InMoreMenu)
            .map(|e| e.id)
            .collect()
    }

    pub fn set_visibility(&mut self, id: ToolbarModuleId, vis: ToolbarModuleVisibility) {
        self.modules = self.normalized_modules();
        if let Some(entry) = self.modules.iter_mut().find(|e| e.id == id) {
            entry.visibility = vis;
        }
        self.preset = ToolbarPreset::Custom;
    }

    pub fn move_module(&mut self, id: ToolbarModuleId, delta: isize) -> bool {
        if delta == 0 {
            return false;
        }
        self.modules = self.normalized_modules();
        let Some(idx) = self.modules.iter().position(|e| e.id == id) else {
            return false;
        };
        let max_idx = self.modules.len().saturating_sub(1) as isize;
        let target = (idx as isize + delta).clamp(0, max_idx) as usize;
        if target == idx {
            return false;
        }
        let entry = self.modules.remove(idx);
        self.modules.insert(target, entry);
        self.preset = ToolbarPreset::Custom;
        true
    }

    /// Reorders `id` by `delta` relative to sibling modules sharing the same `zone_index()`.
    pub fn move_module_within_category(&mut self, id: ToolbarModuleId, delta: isize) -> bool {
        if delta == 0 {
            return false;
        }
        self.modules = self.normalized_modules();
        let zone = id.zone_index();
        let group_positions: Vec<usize> = self
            .modules
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.zone_index() == zone)
            .map(|(i, _)| i)
            .collect();
        let Some(pos_in_group) = group_positions
            .iter()
            .position(|&i| self.modules[i].id == id)
        else {
            return false;
        };
        let target_in_group = (pos_in_group as isize + delta)
            .clamp(0, group_positions.len().saturating_sub(1) as isize)
            as usize;
        if target_in_group == pos_in_group {
            return false;
        }
        self.modules
            .swap(group_positions[pos_in_group], group_positions[target_in_group]);
        self.preset = ToolbarPreset::Custom;
        true
    }

    pub fn apply_preset(&mut self, preset: ToolbarPreset) {
        self.preset = preset;
        if preset == ToolbarPreset::Custom {
            self.modules = self.normalized_modules();
        } else {
            self.modules = Self::for_preset(preset).modules;
        }
        self.icon_size_px = self
            .icon_size_px
            .clamp(Self::MIN_ICON_SIZE_PX, Self::MAX_ICON_SIZE_PX);
    }

    pub fn clamped_icon_size(&self) -> f32 {
        self.icon_size_px
            .clamp(Self::MIN_ICON_SIZE_PX, Self::MAX_ICON_SIZE_PX) as f32
    }

    pub fn set_icon_size_px(&mut self, px: u8) {
        self.icon_size_px = px.clamp(Self::MIN_ICON_SIZE_PX, Self::MAX_ICON_SIZE_PX);
    }

    pub const fn icon_size_px_for_tier(tier: SizeTier) -> u8 {
        match tier {
            SizeTier::Small => 18,
            SizeTier::Medium => Self::DEFAULT_ICON_SIZE_PX,
            SizeTier::Large => 26,
        }
    }

    pub const fn nearest_size_tier(&self) -> SizeTier {
        let px = if self.icon_size_px < Self::MIN_ICON_SIZE_PX {
            Self::MIN_ICON_SIZE_PX
        } else if self.icon_size_px > Self::MAX_ICON_SIZE_PX {
            Self::MAX_ICON_SIZE_PX
        } else {
            self.icon_size_px
        };
        if px <= 19 {
            SizeTier::Small
        } else if px <= 24 {
            SizeTier::Medium
        } else {
            SizeTier::Large
        }
    }
}

impl Default for ToolbarModulesConfig {
    fn default() -> Self {
        Self::for_preset(ToolbarPreset::MinimalDaily)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenshotSettings {
    pub ui_detect_mode: UiDetectionMode,
    /// `-50..=999` px (default 0).
    pub element_margin: i16,
    pub click_outside_to_expand: bool,
    pub show_cursor_by_default: bool,
    pub guides_trigger: GuideDisplayTrigger,
    pub guide_cursor_lines: bool,
    pub guide_center_lines: bool,
    pub guide_border_lines: bool,
    pub guide_rule_of_thirds: bool,
    pub show_info_bar: bool,
    pub magnifier: MagnifierSettings,
    pub confirm_key_close: bool,
    pub show_shortcut_hints: bool,
    pub qr_detect_mode: QrDetectMode,
    /// `0..=99999` (default 100).
    pub history_limit: u32,
    pub region_history_limit: u32,
    pub pin_and_copy_to_clipboard: bool,
    pub auto_paste_after_copy: bool,
    pub double_click_action: ShotAction,
    pub middle_click_action: ShotAction,
    pub wheel_action: CaptureWheelAction,
    /// `None` = no downscale; `Some(100)` = downscale HiDPI captures to 100%, etc.
    pub hdpi_copy_downscale_percent: Option<u16>,
    pub show_secondary_toolbar: bool,
    pub capture_engine: CaptureEngineMode,
    pub hdr_filter: HdrFilterMode,
    /// `0..=10` (default 5).
    pub polyline_corner_radius: u8,
    pub long_shot: LongShotConfig,
    pub recorder: RecorderPreferences,
    pub custom_presets: Vec<CustomCapturePreset>,
    #[serde(default)]
    pub toolbar_modules: ToolbarModulesConfig,
}

impl Default for ScreenshotSettings {
    fn default() -> Self {
        Self {
            ui_detect_mode: UiDetectionMode::DetectElements,
            element_margin: 0,
            click_outside_to_expand: true,
            show_cursor_by_default: false,
            guides_trigger: GuideDisplayTrigger::OnAltHold,
            guide_cursor_lines: true,
            guide_center_lines: true,
            guide_border_lines: true,
            guide_rule_of_thirds: false,
            show_info_bar: true,
            magnifier: MagnifierSettings::default(),
            confirm_key_close: true,
            show_shortcut_hints: true,
            qr_detect_mode: QrDetectMode::Auto,
            history_limit: 100,
            region_history_limit: 100,
            pin_and_copy_to_clipboard: false,
            auto_paste_after_copy: false,
            double_click_action: ShotAction::Copy,
            middle_click_action: ShotAction::Pin,
            wheel_action: CaptureWheelAction::SwitchElementHierarchy,
            hdpi_copy_downscale_percent: None,
            show_secondary_toolbar: false,
            capture_engine: CaptureEngineMode::Auto,
            hdr_filter: HdrFilterMode::Standard,
            polyline_corner_radius: 5,
            long_shot: LongShotConfig::default(),
            recorder: RecorderPreferences::default(),
            custom_presets: CustomCapturePreset::built_in_presets(),
            toolbar_modules: ToolbarModulesConfig::default(),
        }
    }
}

// ============================================================================
// 4. Pin Settings (`settings/pin`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PinPlacement {
    #[default]
    AtCapturePosition,
    AtCursor,
    PrimaryMonitorCenter,
    CursorMonitorCenter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PinRestoreOrder {
    #[default]
    ByClosedTime,
    ByCreatedTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DuplicatePinPolicy {
    #[default]
    ShakeExisting,
    None,
    RestoreFromHistory,
    CreateDuplicate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReplacePinPolicy {
    #[default]
    CloseOriginal,
    KeepOriginal,
    DestroyOriginal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PinTitlePosition {
    #[default]
    BottomCenter,
    TopCenter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PinExportImageVariant {
    #[default]
    TransformedCurrent,
    OriginalUnmodified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OcrDoubleClickScope {
    #[default]
    Paragraph,
    SingleLine,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinSettings {
    pub enable_image_pin: bool,
    pub enable_text_pin: bool,
    pub enable_file_pin: bool,
    pub enable_color_pin: bool,
    pub enable_formula_pin: bool,
    pub restore_unclosed_on_start: bool,
    pub placement: PinPlacement,
    pub restore_order: PinRestoreOrder,
    pub history_limit_per_group: u32,
    pub duplicate_policy: DuplicatePinPolicy,
    pub replace_policy: ReplacePinPolicy,
    pub default_text_selectable: bool,
    pub lock_restrictions: PinLockRestrictions,
    pub show_lock_hint: bool,
    pub show_menu_shortcuts: bool,
    pub confirm_key_close: bool,
    pub confirm_key_destroy: bool,
    pub confirm_mouse_close: bool,
    pub confirm_mouse_destroy: bool,
    pub wheel_zoom_step_percent: u8,
    pub fine_zoom_step_percent: u8,
    pub opacity_step_percent: u8,
    pub wheel_zoom_anchor: ZoomAnchor,
    pub reset_zoom_anchor: ZoomAnchor,
    pub allow_border_resize: bool,
    pub thumbnail_wheel_zoom: bool,
    pub thumbnail_text_selectable: bool,
    pub thumbnail_scale_mode: ThumbnailScaleMode,
    pub show_shadow: bool,
    pub default_opacity_percent: u8,
    pub click_through_opacity_percent: u8,
    pub show_click_through_toolbar: bool,
    pub title_position: PinTitlePosition,
    pub export_image_variant: PinExportImageVariant,
    pub default_topmost: bool,
    pub auto_shrink_oversized: bool,
    pub keep_visible_on_display_change: bool,
    pub shake_to_hide_others: bool,
    pub keep_others_hidden_on_new: bool,
    pub show_taskbar_icon_when_unpinned: bool,
    // Image pin subsection
    pub default_transparency_mode: TransparencyHitMode,
    pub smooth_scaling: bool,
    pub show_inline_text_markup_menu: bool,
    pub text_markup_palette: [RgbaColor; 5],
    // Text pin subsection
    pub plain_text_max_width: u32,
    pub text_padding: u16,
    pub ocr_double_click_scope: OcrDoubleClickScope,
    pub render_html_styles: bool,
    pub html_max_width: u32,
    pub text_dpi_aware: bool,
    pub text_font_family: String,
    pub text_font_size: u16,
    pub text_foreground: RgbaColor,
    pub text_background: RgbaColor,
    pub confirm_long_text_over_2048: bool,
    // Live Window pin subsection
    pub live_window_hide_source: bool,
}

impl Default for PinSettings {
    fn default() -> Self {
        Self {
            enable_image_pin: true,
            enable_text_pin: true,
            enable_file_pin: true,
            enable_color_pin: true,
            enable_formula_pin: true,
            restore_unclosed_on_start: true,
            placement: PinPlacement::AtCapturePosition,
            restore_order: PinRestoreOrder::ByClosedTime,
            history_limit_per_group: 100,
            duplicate_policy: DuplicatePinPolicy::ShakeExisting,
            replace_policy: ReplacePinPolicy::CloseOriginal,
            default_text_selectable: true,
            lock_restrictions: PinLockRestrictions::default(),
            show_lock_hint: true,
            show_menu_shortcuts: true,
            confirm_key_close: true,
            confirm_key_destroy: true,
            confirm_mouse_close: true,
            confirm_mouse_destroy: true,
            wheel_zoom_step_percent: 10,
            fine_zoom_step_percent: 1,
            opacity_step_percent: 5,
            wheel_zoom_anchor: ZoomAnchor::Cursor,
            reset_zoom_anchor: ZoomAnchor::Cursor,
            allow_border_resize: true,
            thumbnail_wheel_zoom: true,
            thumbnail_text_selectable: false,
            thumbnail_scale_mode: ThumbnailScaleMode::WholeWindowAndContent,
            show_shadow: true,
            default_opacity_percent: 100,
            click_through_opacity_percent: 50,
            show_click_through_toolbar: true,
            title_position: PinTitlePosition::BottomCenter,
            export_image_variant: PinExportImageVariant::TransformedCurrent,
            default_topmost: true,
            auto_shrink_oversized: true,
            keep_visible_on_display_change: true,
            shake_to_hide_others: true,
            keep_others_hidden_on_new: false,
            show_taskbar_icon_when_unpinned: true,
            default_transparency_mode: TransparencyHitMode::Checkerboard,
            smooth_scaling: true,
            show_inline_text_markup_menu: true,
            text_markup_palette: default_text_markup_palette(),
            plain_text_max_width: 800,
            text_padding: 6,
            ocr_double_click_scope: OcrDoubleClickScope::Paragraph,
            render_html_styles: true,
            html_max_width: 800,
            text_dpi_aware: true,
            text_font_family: "Microsoft YaHei UI".into(),
            text_font_size: 16,
            text_foreground: RgbaColor::rgb(30, 30, 30),
            text_background: RgbaColor::WHITE,
            confirm_long_text_over_2048: true,
            live_window_hide_source: false,
        }
    }
}

// ============================================================================
// 5. Annotation Settings (`settings/annotation` — 11 groups)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SecondaryEditMode {
    #[default]
    Enabled,
    Disabled,
    CompletelyDisabled,
    TextOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PencilCursorStyle {
    #[default]
    CrossAndDot,
    CrossOnly,
    DotOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HandleDisplayPolicy {
    #[default]
    OnHover,
    Always,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HighlighterAngleMode {
    #[default]
    AnyAngle,
    EightWayOctagonal,
}

/// Default mosaic coverage shape (`涂抹画笔` vs `拖动方框`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MosaicShape {
    #[default]
    Brush,
    Rect,
}

/// Default mosaic privacy effect (`马赛克` / `模糊` / `纯色` / `擦除`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MosaicMode {
    #[default]
    Pixelate,
    GaussianBlur,
    SolidFill,
    SmartErase,
}

impl MosaicMode {
    pub const fn to_mosaic_effect(self, solid_color: RgbaColor) -> crate::annotation::MosaicEffect {
        match self {
            Self::Pixelate => crate::annotation::MosaicEffect::Pixelate,
            Self::GaussianBlur => crate::annotation::MosaicEffect::GaussianBlur,
            Self::SolidFill => crate::annotation::MosaicEffect::SolidFill { color: solid_color },
            Self::SmartErase => crate::annotation::MosaicEffect::SmartErase,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnnotationSettings {
    pub shared_color_across_tools: bool,
    pub common_palette: Vec<RgbaColor>,
    pub highlighter_palette: Vec<RgbaColor>,
    pub secondary_edit_mode: SecondaryEditMode,
    pub quick_ui_annotate: bool,
    pub pencil_cursor: PencilCursorStyle,
    pub pencil_max_width: u16,
    pub clip_to_selection: bool,
    pub disable_wheel_param_adjust: bool,
    pub quick_annotate_padding: u16,
    pub remember_last_tool: bool,
    pub remember_toolbar_selection: bool,
    pub geometry_corner_handle: HandleDisplayPolicy,
    pub serial_auto_renumber: bool,
    pub serial_start_from_zero: bool,
    pub serial_global_counter: bool,
    pub serial_foreground_color: Option<RgbaColor>,
    pub serial_text_size: SizeTier,
    pub serial_arrow_size: SizeTier,
    pub pencil_shift_snap: PencilSnapAngle,
    pub pencil_smooth_stroke: bool,
    pub polyline_join: LineJoinStyle,
    pub polyline_cap: LineCapStyle,
    pub arrow_disable_dblclick_comment: bool,
    pub arrow_hide_bend_handle: bool,
    pub highlighter_angle_mode: HighlighterAngleMode,
    pub text_wrap_mode: TextWrapMode,
    pub rect_eraser_secondary_edit: bool,
    #[serde(default)]
    pub default_mosaic_shape: MosaicShape,
    #[serde(default)]
    pub default_mosaic_mode: MosaicMode,
    pub auto_mosaic_privacy_enabled: bool,
    pub auto_add_watermark: bool,
}

impl Default for AnnotationSettings {
    fn default() -> Self {
        Self {
            shared_color_across_tools: true,
            common_palette: vec![
                RgbaColor::rgb(239, 68, 68),
                RgbaColor::rgb(249, 115, 22),
                RgbaColor::rgb(234, 179, 8),
                RgbaColor::rgb(34, 197, 94),
                RgbaColor::BRAND_BLUE,
                RgbaColor::rgb(168, 85, 247),
                RgbaColor::rgb(30, 30, 30),
                RgbaColor::WHITE,
            ],
            highlighter_palette: vec![
                RgbaColor::rgb(255, 235, 59),
                RgbaColor::rgb(129, 212, 250),
                RgbaColor::rgb(165, 214, 167),
                RgbaColor::rgb(255, 171, 145),
                RgbaColor::rgb(244, 143, 177),
            ],
            secondary_edit_mode: SecondaryEditMode::Enabled,
            quick_ui_annotate: true,
            pencil_cursor: PencilCursorStyle::CrossAndDot,
            pencil_max_width: 50,
            clip_to_selection: true,
            disable_wheel_param_adjust: false,
            quick_annotate_padding: 0,
            remember_last_tool: false,
            remember_toolbar_selection: false,
            geometry_corner_handle: HandleDisplayPolicy::OnHover,
            serial_auto_renumber: true,
            serial_start_from_zero: false,
            serial_global_counter: false,
            serial_foreground_color: None,
            serial_text_size: SizeTier::Medium,
            serial_arrow_size: SizeTier::Medium,
            pencil_shift_snap: PencilSnapAngle::Free,
            pencil_smooth_stroke: true,
            polyline_join: LineJoinStyle::Round,
            polyline_cap: LineCapStyle::Round,
            arrow_disable_dblclick_comment: false,
            arrow_hide_bend_handle: false,
            highlighter_angle_mode: HighlighterAngleMode::AnyAngle,
            text_wrap_mode: TextWrapMode::NoWrap,
            rect_eraser_secondary_edit: false,
            default_mosaic_shape: MosaicShape::Brush,
            default_mosaic_mode: MosaicMode::Pixelate,
            auto_mosaic_privacy_enabled: true,
            auto_add_watermark: false,
        }
    }
}

// ============================================================================
// 6. Save Settings (`settings/save`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NameConflictPolicy {
    #[default]
    AppendNumber,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SaveNotifyClickAction {
    #[default]
    RevealInExplorer,
    CopyFile,
    CopyPath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ManualSaveSettings {
    pub filename_template: String,
    pub default_format: ExportFormat,
    pub remember_last_extension: bool,
    pub last_format: Option<ExportFormat>,
}

impl ManualSaveSettings {
    pub fn initial_format(&self) -> ExportFormat {
        self.last_format.filter(|_| self.remember_last_extension).unwrap_or(self.default_format)
    }
}

impl Default for ManualSaveSettings {
    fn default() -> Self {
        Self {
            filename_template: "SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png".into(),
            default_format: ExportFormat::Png,
            remember_last_extension: true,
            last_format: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickSaveSettings {
    pub path_template: String,
    pub conflict_policy: NameConflictPolicy,
    pub show_notification: bool,
    pub notification_click_action: SaveNotifyClickAction,
}

impl Default for QuickSaveSettings {
    fn default() -> Self {
        Self {
            path_template: r"%MYDESKTOP%\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png".into(),
            conflict_policy: NameConflictPolicy::AppendNumber,
            show_notification: true,
            notification_click_action: SaveNotifyClickAction::RevealInExplorer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickRecordSaveSettings {
    pub fixed_path_enabled: bool,
    pub path_template: String,
    pub conflict_policy: NameConflictPolicy,
}

impl Default for QuickRecordSaveSettings {
    fn default() -> Self {
        Self {
            fixed_path_enabled: false,
            path_template: r"%MYDOCUMENTS%\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.mp4".into(),
            conflict_policy: NameConflictPolicy::AppendNumber,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoSaveSettings {
    pub enabled: bool,
    pub path_template: String,
    pub conflict_policy: NameConflictPolicy,
    pub auto_clean_enabled: bool,
    /// `1..=365` days (default 7).
    pub auto_clean_days: u16,
    pub trigger_on_copy: bool,
    pub trigger_on_pin: bool,
    pub trigger_on_ocr: bool,
    pub trigger_on_translate: bool,
    pub trigger_on_save: bool,
    pub trigger_on_long_shot: bool,
    pub trigger_on_image_edit: bool,
}

impl Default for AutoSaveSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            path_template: r"%MYDOCUMENTS%\SwiftPinAutoSave\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png"
                .into(),
            conflict_policy: NameConflictPolicy::AppendNumber,
            auto_clean_enabled: false,
            auto_clean_days: 7,
            trigger_on_copy: true,
            trigger_on_pin: true,
            trigger_on_ocr: true,
            trigger_on_translate: true,
            trigger_on_save: true,
            trigger_on_long_shot: true,
            trigger_on_image_edit: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveSettings {
    /// `0..=100` (default 100).
    pub image_quality: u8,
    pub post_save_copy_file: bool,
    pub post_save_copy_path: bool,
    pub write_exif: bool,
    pub manual_save: ManualSaveSettings,
    pub quick_save: QuickSaveSettings,
    pub quick_record: QuickRecordSaveSettings,
    pub auto_save: AutoSaveSettings,
    pub path_bookmarks: Vec<String>,
}

impl Default for SaveSettings {
    fn default() -> Self {
        Self {
            image_quality: 100,
            post_save_copy_file: false,
            post_save_copy_path: false,
            write_exif: false,
            manual_save: ManualSaveSettings::default(),
            quick_save: QuickSaveSettings {
                path_template: r"%MYDESKTOP%\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png".into(),
                conflict_policy: NameConflictPolicy::AppendNumber,
                show_notification: true,
                notification_click_action: SaveNotifyClickAction::RevealInExplorer,
            },
            quick_record: QuickRecordSaveSettings {
                fixed_path_enabled: false,
                path_template: r"%MYDOCUMENTS%\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.mp4".into(),
                conflict_policy: NameConflictPolicy::AppendNumber,
            },
            auto_save: AutoSaveSettings {
                enabled: false,
                path_template: r"%MYDOCUMENTS%\SwiftPinAutoSave\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png"
                    .into(),
                conflict_policy: NameConflictPolicy::AppendNumber,
                auto_clean_enabled: false,
                auto_clean_days: 7,
                trigger_on_copy: true,
                trigger_on_pin: true,
                trigger_on_ocr: true,
                trigger_on_translate: true,
                trigger_on_save: true,
                trigger_on_long_shot: true,
                trigger_on_image_edit: true,
            },
            path_bookmarks: Vec::new(),
        }
    }
}

// ============================================================================
// 7 & 8. Mouse (18 Pin bindings) & Global Mouse (10 [PRO] Gestures)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ModifierKeys {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

/// Physical mouse button identity for shared Pin & Global mouse binding matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MouseButtonKind {
    #[default]
    None,
    Left,
    Right,
    Middle,
    X1,
    X2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MouseTrigger {
    #[default]
    None,
    Wheel,
    LeftClick,
    LeftDoubleClick,
    LeftDrag,
    RightClick,
    RightDoubleClick,
    RightDrag,
    MiddleClick,
    MiddleDoubleClick,
    MiddleDrag,
    X1Click,
    X1Drag,
    X2Click,
    X2Drag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseChord {
    pub modifiers: ModifierKeys,
    pub trigger: MouseTrigger,
}

impl MouseChord {
    pub const NONE: Self = Self {
        modifiers: ModifierKeys {
            ctrl: false,
            shift: false,
            alt: false,
            win: false,
        },
        trigger: MouseTrigger::None,
    };

    pub const fn new(ctrl: bool, shift: bool, alt: bool, win: bool, trigger: MouseTrigger) -> Self {
        Self {
            modifiers: ModifierKeys {
                ctrl,
                shift,
                alt,
                win,
            },
            trigger,
        }
    }

    /// Map low-level mouse event parts into a canonical `MouseTrigger`.
    pub const fn trigger_from_parts(
        button: MouseButtonKind,
        is_double: bool,
        is_wheel: bool,
        is_drag: bool,
    ) -> MouseTrigger {
        if is_wheel {
            return MouseTrigger::Wheel;
        }
        match (button, is_double, is_drag) {
            (MouseButtonKind::Left, true, _) => MouseTrigger::LeftDoubleClick,
            (MouseButtonKind::Left, false, true) => MouseTrigger::LeftDrag,
            (MouseButtonKind::Left, false, false) => MouseTrigger::LeftClick,
            (MouseButtonKind::Right, true, _) => MouseTrigger::RightDoubleClick,
            (MouseButtonKind::Right, false, true) => MouseTrigger::RightDrag,
            (MouseButtonKind::Right, false, false) => MouseTrigger::RightClick,
            (MouseButtonKind::Middle, true, _) => MouseTrigger::MiddleDoubleClick,
            (MouseButtonKind::Middle, false, true) => MouseTrigger::MiddleDrag,
            (MouseButtonKind::Middle, false, false) => MouseTrigger::MiddleClick,
            (MouseButtonKind::X1, _, true) => MouseTrigger::X1Drag,
            (MouseButtonKind::X1, _, false) => MouseTrigger::X1Click,
            (MouseButtonKind::X2, _, true) => MouseTrigger::X2Drag,
            (MouseButtonKind::X2, _, false) => MouseTrigger::X2Click,
            (MouseButtonKind::None, _, _) => MouseTrigger::None,
        }
    }

    /// Parse an English or Chinese mouse chord spec (e.g., `"Ctrl+Wheel"`, `"Shift+RightClick"`,
    /// `"左键双击"`, `"Win+LeftDrag"`). Returns `None` for empty/disabled/`"None"`/`"无"` or invalid specs.
    pub fn parse(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") || trimmed == "无" {
            return None;
        }
        let mut mods = ModifierKeys::default();
        let mut trigger: Option<MouseTrigger> = None;

        for raw in trimmed.split('+') {
            let tok = raw.trim();
            if tok.is_empty() {
                return None;
            }
            let upper = tok.to_ascii_uppercase().replace([' ', '_', '-'], "");
            match upper.as_str() {
                "CTRL" | "CONTROL" => mods.ctrl = true,
                "SHIFT" => mods.shift = true,
                "ALT" | "OPTION" => mods.alt = true,
                "WIN" | "SUPER" | "META" | "CMD" => mods.win = true,
                _ => {
                    if trigger.is_some() {
                        return None;
                    }
                    let parsed = match upper.as_str() {
                        "WHEEL" | "SCROLL" | "MOUSEWHEEL" => MouseTrigger::Wheel,
                        "LEFTCLICK" | "LCLICK" | "LEFT" => MouseTrigger::LeftClick,
                        "LEFTDOUBLECLICK" | "LEFTDBLCLICK" | "LDBLCLICK" | "DOUBLECLICK"
                        | "DBLCLICK" => MouseTrigger::LeftDoubleClick,
                        "LEFTDRAG" | "LDRAG" => MouseTrigger::LeftDrag,
                        "RIGHTCLICK" | "RCLICK" | "RIGHT" => MouseTrigger::RightClick,
                        "RIGHTDOUBLECLICK" | "RIGHTDBLCLICK" | "RDBLCLICK" => {
                            MouseTrigger::RightDoubleClick
                        }
                        "RIGHTDRAG" | "RDRAG" => MouseTrigger::RightDrag,
                        "MIDDLECLICK" | "MCLICK" | "MIDDLE" => MouseTrigger::MiddleClick,
                        "MIDDLEDOUBLECLICK" | "MIDDLEDBLCLICK" | "MDBLCLICK" => {
                            MouseTrigger::MiddleDoubleClick
                        }
                        "MIDDLEDRAG" | "MDRAG" => MouseTrigger::MiddleDrag,
                        "X1CLICK" | "X1" | "BACKCLICK" => MouseTrigger::X1Click,
                        "X1DRAG" => MouseTrigger::X1Drag,
                        "X2CLICK" | "X2" | "FORWARDCLICK" => MouseTrigger::X2Click,
                        "X2DRAG" => MouseTrigger::X2Drag,
                        _ => match tok {
                            "滚轮" | "鼠标滚轮" => MouseTrigger::Wheel,
                            "左键单击" | "左键" => MouseTrigger::LeftClick,
                            "左键双击" | "双击" => MouseTrigger::LeftDoubleClick,
                            "左键拖动" | "左键拖拽" => MouseTrigger::LeftDrag,
                            "右键单击" | "右键" => MouseTrigger::RightClick,
                            "右键双击" => MouseTrigger::RightDoubleClick,
                            "右键拖动" | "右键拖拽" => MouseTrigger::RightDrag,
                            "中键单击" | "中键" => MouseTrigger::MiddleClick,
                            "中键双击" => MouseTrigger::MiddleDoubleClick,
                            "中键拖动" | "中键拖拽" => MouseTrigger::MiddleDrag,
                            "侧键1单击" | "侧键1" | "X1单击" => MouseTrigger::X1Click,
                            "侧键1拖动" | "X1拖动" => MouseTrigger::X1Drag,
                            "侧键2单击" | "侧键2" | "X2单击" => MouseTrigger::X2Click,
                            "侧键2拖动" | "X2拖动" => MouseTrigger::X2Drag,
                            _ => return None,
                        },
                    };
                    trigger = Some(parsed);
                }
            }
        }

        trigger.map(|t| Self {
            modifiers: mods,
            trigger: t,
        })
    }

    /// Match this configured `MouseChord` against an incoming mouse input event.
    pub const fn matches(
        self,
        button: MouseButtonKind,
        is_double: bool,
        is_wheel: bool,
        is_drag: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
    ) -> bool {
        if matches!(self.trigger, MouseTrigger::None) {
            return false;
        }
        let actual = Self::trigger_from_parts(button, is_double, is_wheel, is_drag);
        if matches!(actual, MouseTrigger::None) {
            return false;
        }
        self.modifiers.ctrl == ctrl
            && self.modifiers.shift == shift
            && self.modifiers.alt == alt
            && self.modifiers.win == win
            && self.trigger as u8 == actual as u8
    }
}

/// All 18 customizable Pin window mouse actions (`settings/mouse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PinMouseAction {
    Zoom,
    FineZoom,
    AdjustOpacity,
    ResetZoomOpacity,
    ClosePin,
    CopyAndClose,
    DestroyPin,
    CopyContent,
    CopyText,
    SelectThumbnailRoi,
    ToggleThumbnail,
    PanThumbnail,
    OpenContextMenu,
    ToggleAnnotationToolbar,
    MoveOrResize,
    MoveIgnoringText,
    DragOutContent,
    MultiSelect,
}

/// Alias for `PinMouseBindings`.
pub type PinMouseConfig = PinMouseBindings;

/// All 18 customizable Pin window mouse bindings (`settings/mouse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinMouseBindings {
    pub zoom: MouseChord,
    pub fine_zoom: MouseChord,
    pub adjust_opacity: MouseChord,
    pub reset_zoom_opacity: MouseChord,
    pub close_pin: MouseChord,
    pub copy_and_close: MouseChord,
    pub destroy_pin: MouseChord,
    pub copy_content: MouseChord,
    pub copy_text: MouseChord,
    pub select_thumbnail_roi: MouseChord,
    pub toggle_thumbnail: MouseChord,
    pub pan_thumbnail: MouseChord,
    pub open_context_menu: MouseChord,
    pub toggle_annotation_toolbar: MouseChord,
    pub move_or_resize: MouseChord,
    pub move_ignoring_text: MouseChord,
    pub drag_out_content: MouseChord,
    pub multi_select: MouseChord,
}

impl PinMouseBindings {
    /// Match a string mouse-binding spec (e.g. `"Ctrl+Wheel"`, `"Shift+LeftDoubleClick"`, `"右键拖动"`)
    /// against a live Win32 mouse event.
    pub fn matches_mouse_binding(
        spec: &str,
        button: MouseButtonKind,
        is_double: bool,
        is_wheel: bool,
        is_drag: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
    ) -> bool {
        MouseChord::parse(spec).is_some_and(|chord| {
            chord.matches(button, is_double, is_wheel, is_drag, ctrl, shift, alt, win)
        })
    }

    /// Match a structured `MouseChord` directly against a live Win32 mouse event.
    pub const fn matches_chord(
        chord: MouseChord,
        button: MouseButtonKind,
        is_double: bool,
        is_wheel: bool,
        is_drag: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
    ) -> bool {
        chord.matches(button, is_double, is_wheel, is_drag, ctrl, shift, alt, win)
    }

    /// Return every configured `PinMouseAction` that matches this mouse event.
    pub fn resolve_actions(
        &self,
        button: MouseButtonKind,
        is_double: bool,
        is_wheel: bool,
        is_drag: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
    ) -> Vec<PinMouseAction> {
        let entries: [(PinMouseAction, MouseChord); 18] = [
            (PinMouseAction::FineZoom, self.fine_zoom),
            (PinMouseAction::AdjustOpacity, self.adjust_opacity),
            (PinMouseAction::Zoom, self.zoom),
            (PinMouseAction::ResetZoomOpacity, self.reset_zoom_opacity),
            (PinMouseAction::CopyAndClose, self.copy_and_close),
            (PinMouseAction::DestroyPin, self.destroy_pin),
            (PinMouseAction::ClosePin, self.close_pin),
            (PinMouseAction::CopyContent, self.copy_content),
            (PinMouseAction::CopyText, self.copy_text),
            (PinMouseAction::SelectThumbnailRoi, self.select_thumbnail_roi),
            (PinMouseAction::ToggleThumbnail, self.toggle_thumbnail),
            (PinMouseAction::PanThumbnail, self.pan_thumbnail),
            (PinMouseAction::OpenContextMenu, self.open_context_menu),
            (
                PinMouseAction::ToggleAnnotationToolbar,
                self.toggle_annotation_toolbar,
            ),
            (PinMouseAction::DragOutContent, self.drag_out_content),
            (PinMouseAction::MoveIgnoringText, self.move_ignoring_text),
            (PinMouseAction::MultiSelect, self.multi_select),
            (PinMouseAction::MoveOrResize, self.move_or_resize),
        ];
        entries
            .into_iter()
            .filter_map(|(act, chord)| {
                chord
                    .matches(button, is_double, is_wheel, is_drag, ctrl, shift, alt, win)
                    .then_some(act)
            })
            .collect()
    }

    /// Return the highest-priority `PinMouseAction` matching this mouse event.
    pub fn resolve_action(
        &self,
        button: MouseButtonKind,
        is_double: bool,
        is_wheel: bool,
        is_drag: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
    ) -> Option<PinMouseAction> {
        self.resolve_actions(button, is_double, is_wheel, is_drag, ctrl, shift, alt, win)
            .into_iter()
            .next()
    }
}

impl Default for PinMouseBindings {
    fn default() -> Self {
        use MouseTrigger as MT;
        Self {
            zoom: MouseChord::new(false, false, false, false, MT::Wheel),
            fine_zoom: MouseChord::new(false, false, true, false, MT::Wheel),
            adjust_opacity: MouseChord::new(true, false, false, false, MT::Wheel),
            reset_zoom_opacity: MouseChord::new(false, false, false, false, MT::MiddleClick),
            close_pin: MouseChord::new(false, false, false, false, MT::LeftDoubleClick),
            copy_and_close: MouseChord::NONE,
            destroy_pin: MouseChord::NONE,
            copy_content: MouseChord::NONE,
            copy_text: MouseChord::new(false, true, false, false, MT::RightClick),
            select_thumbnail_roi: MouseChord::new(false, false, false, false, MT::RightDrag),
            toggle_thumbnail: MouseChord::new(false, true, false, false, MT::LeftDoubleClick),
            pan_thumbnail: MouseChord::new(false, true, false, false, MT::LeftDrag),
            open_context_menu: MouseChord::new(false, false, false, false, MT::RightClick),
            toggle_annotation_toolbar: MouseChord::NONE,
            move_or_resize: MouseChord::new(false, false, false, false, MT::LeftDrag),
            move_ignoring_text: MouseChord::new(false, false, true, false, MT::LeftDrag),
            drag_out_content: MouseChord::new(true, false, false, false, MT::LeftDrag),
            multi_select: MouseChord::new(true, false, false, false, MT::LeftClick),
        }
    }
}

/// All 10 Global Mouse drag-to-capture gestures (`settings/global-mouse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalMouseSettings {
    pub capture_and_pin: MouseChord,
    pub capture_and_copy: MouseChord,
    pub capture_and_copy_text: MouseChord,
    pub capture_and_quick_save: MouseChord,
    pub capture_and_translate: MouseChord,
    pub capture_and_edit: MouseChord,
    pub capture_and_save: MouseChord,
    pub capture_long_shot: MouseChord,
    pub capture_gif: MouseChord,
    pub capture_formula: MouseChord,
    pub show_dim_mask: bool,
    pub ignore_apps: Vec<String>,
}

impl Default for GlobalMouseSettings {
    fn default() -> Self {
        use MouseTrigger as MT;
        Self {
            capture_and_pin: MouseChord::new(false, false, false, true, MT::LeftDrag),
            capture_and_copy: MouseChord::new(false, false, false, true, MT::MiddleDrag),
            capture_and_copy_text: MouseChord::new(false, false, false, true, MT::RightDrag),
            capture_and_quick_save: MouseChord::NONE,
            capture_and_translate: MouseChord::NONE,
            capture_and_edit: MouseChord::NONE,
            capture_and_save: MouseChord::NONE,
            capture_long_shot: MouseChord::NONE,
            capture_gif: MouseChord::NONE,
            capture_formula: MouseChord::NONE,
            show_dim_mask: false,
            ignore_apps: Vec::new(),
        }
    }
}

// ============================================================================
// 9 & 10. Global Shortcuts/Actions (12 built-ins + JS) & Built-in Shortcuts (8 tabs)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionShortcutEntry {
    pub id: String,
    pub name: String,
    pub hotkey: Option<String>,
    pub show_in_tray_menu: bool,
    pub ignore_apps: Vec<String>,
    /// Built-in action tag or custom JS script source.
    pub script_code: String,
    pub builtin: bool,
}

/// Alias for `ShortcutsAndActionsSettings`.
pub type ShortcutsConfig = ShortcutsAndActionsSettings;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutsAndActionsSettings {
    pub actions: Vec<ActionShortcutEntry>,
    pub global_ignore_apps: Vec<String>,
    pub disable_in_fullscreen_games: bool,
    /// Automatically intercept `PrintScreen` (`PrtSc` / `VK_SNAPSHOT`) for quick screenshot,
    /// using a lazy `WH_KEYBOARD_LL` fallback when Windows Snipping Tool owns `VK_SNAPSHOT`.
    #[serde(default = "default_true")]
    pub intercept_print_screen: bool,
    /// Default global hotkey to start/stop an active screen recording (`P0-10`).
    // An absent field in an older config needs the default. TOML omits None,
    // so encode an explicit clear as an empty string to distinguish the two.
    #[serde(
        default = "default_stop_record_hotkey",
        serialize_with = "serialize_stop_key",
        deserialize_with = "deserialize_stop_key"
    )]
    pub stop_record_hotkey: Option<String>,
}

fn serialize_stop_key<S: serde::Serializer>(
    key: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(key.as_deref().unwrap_or_default())
}

fn deserialize_stop_key<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|key| !key.is_empty()))
}

impl Default for ShortcutsAndActionsSettings {
    fn default() -> Self {
        let mk = |id: &str, name: &str, hk: Option<&str>, tray: bool, js: &str| ActionShortcutEntry {
            id: id.into(),
            name: name.into(),
            hotkey: hk.map(str::to_string),
            show_in_tray_menu: tray,
            ignore_apps: Vec::new(),
            script_code: js.into(),
            builtin: true,
        };
        Self {
            actions: vec![
                mk("screenshot", "截图", Some("Ctrl+1"), true, "pixpin.screenShotAndEdit()"),
                mk("capture_prtsc", "快速截图 (PrtSc)", Some("PrtSc"), false, "pixpin.screenShotAndEdit()"),
                mk("custom_delay_shot", "自定义/延时截图", Some("Alt+1"), true, "pixpin.openCustomScreenShot()"),
                mk("shot_and_copy", "截图并复制", Some("Ctrl+Alt+1"), false, "pixpin.screenShotAndCopy()"),
                mk("pin_clipboard", "贴图", Some("Ctrl+2"), true, "pixpin.pinFromClipBoard()"),
                mk("restore_pin", "恢复上次关闭贴图", Some("Ctrl+3"), true, "pixpin.restoreLastClosedPin()"),
                mk("switch_pin_group", "切换贴图组", Some("Ctrl+`"), true, "pixpin.switchPinGroup()"),
                mk("close_all_pins", "关闭所有贴图", Some("Alt+2"), true, "pixpin.closeAllPin()"),
                mk("toggle_hide_all_pins", "隐藏/显示所有贴图", Some("Ctrl+Shift+2"), true, "pixpin.hideOrShowAllPin()"),
                mk("toggle_hide_other_pins", "隐藏/显示选中以外贴图", None, false, "pixpin.hideOrShowPinsExceptSelected()"),
                mk("pin_selected_file", "贴图当前选中文件", None, false, "pixpin.pinSelectedFile()"),
                mk("toggle_click_through", "开启/关闭鼠标穿透", None, false, "pixpin.trigMousePenetration()"),
                mk("disable_hotkeys", "禁用其他快捷键", None, true, "pixpin.disableShortcuts(!pixpin.isDisableShortcuts())"),
                mk("toggle_record", "开始/停止录屏", Some("Ctrl+Shift+R"), true, "pixpin.gifScreenShot()"),
                mk("pause_record", "暂停/继续录屏", None, false, "pixpin.gifShotPause()"),
            ],
            global_ignore_apps: Vec::new(),
            disable_in_fullscreen_games: true,
            intercept_print_screen: true,
            stop_record_hotkey: default_stop_record_hotkey(),
        }
    }
}

impl ShortcutsAndActionsSettings {
    /// Migrate an older loaded `config.toml`: if `intercept_print_screen` is enabled and no
    /// `"capture_prtsc"` action (or any other action bound to `VK_SNAPSHOT`) exists, inject
    /// the default `"capture_prtsc"` (`PrtSc`) action and return `true`.
    pub fn ensure_default_prtsc_action(&mut self) -> bool {
        if !self.intercept_print_screen {
            return false;
        }
        let has_prtsc = self.actions.iter().any(|a| {
            a.id == "capture_prtsc"
                || a.hotkey
                    .as_deref()
                    .and_then(BuiltInShortcutsConfig::parse_chord)
                    .is_some_and(|c| c.vk == 0x2C)
        });
        if has_prtsc {
            return false;
        }
        let insert_idx = self
            .actions
            .iter()
            .position(|a| a.id == "screenshot")
            .map_or(0, |i| i + 1);
        self.actions.insert(
            insert_idx,
            ActionShortcutEntry {
                id: "capture_prtsc".into(),
                name: "快速截图 (PrtSc)".into(),
                hotkey: Some("PrtSc".into()),
                show_in_tray_menu: false,
                ignore_apps: Vec::new(),
                script_code: "pixpin.screenShotAndEdit()".into(),
                builtin: true,
            },
        );
        true
    }

    /// Migrate an older loaded `config.toml`: ensure `"toggle_record"` and `"pause_record"` exist.
    pub fn ensure_default_record_actions(&mut self) -> bool {
        let mut changed = false;
        if !self.actions.iter().any(|a| a.id == "toggle_record") {
            let hk = self.stop_record_hotkey.clone();
            self.actions.push(ActionShortcutEntry {
                id: "toggle_record".into(),
                name: "开始/停止录屏".into(),
                hotkey: hk,
                show_in_tray_menu: true,
                ignore_apps: Vec::new(),
                script_code: "pixpin.gifScreenShot()".into(),
                builtin: true,
            });
            changed = true;
        }
        if !self.actions.iter().any(|a| a.id == "pause_record") {
            self.actions.push(ActionShortcutEntry {
                id: "pause_record".into(),
                name: "暂停/继续录屏".into(),
                hotkey: None,
                show_in_tray_menu: false,
                ignore_apps: Vec::new(),
                script_code: "pixpin.gifShotPause()".into(),
                builtin: true,
            });
            changed = true;
        }
        changed
    }
}

/// Parsed virtual-key + modifier chord shared across `render-canvas`, `pin-manager`, and `app-shell`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct KeyChord {
    /// Win32 Virtual-Key code (`VK_*`).
    pub vk: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    /// True when explicitly bound to a numpad key (`Num0..9`, `Num+`, `Num-`, `Num*`, `Num/`, `Num.`, `NumEnter`).
    pub is_numpad: bool,
}

/// Alias for `BuiltInShortcutsConfig`.
pub type BuiltinShortcutsConfig = BuiltInShortcutsConfig;

/// 8-tab built-in in-app keyboard shortcuts + numpad merge toggle (`settings/built-in-shortcuts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuiltInShortcutsConfig {
    pub merge_numpad_with_main: bool,
    pub shared: BTreeMap<String, String>,
    pub screenshot: BTreeMap<String, String>,
    pub long_shot: BTreeMap<String, String>,
    pub pin_window: BTreeMap<String, String>,
    pub image_pin: BTreeMap<String, String>,
    pub dynamic_pin: BTreeMap<String, String>,
    pub text_pin: BTreeMap<String, String>,
    pub live_window_pin: BTreeMap<String, String>,
}

impl BuiltInShortcutsConfig {
    /// Parse a human-readable key chord (e.g. `"Ctrl+Shift+S"`, `"PrtSc"`, `"Ctrl++"`,
    /// `"Shift+["`, `"Shift"`, `"Num1"`, `"F5"`, `` "`" ``). Rejects unknown tokens and
    /// duplicate main keys so invalid inputs never silently succeed.
    pub fn parse_chord(spec: &str) -> Option<KeyChord> {
        let trimmed = spec.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") || trimmed == "无" {
            return None;
        }
        if trimmed == "+" {
            return Some(KeyChord {
                vk: 0xBB, // VK_OEM_PLUS
                ctrl: false,
                shift: false,
                alt: false,
                win: false,
                is_numpad: false,
            });
        }

        let mut tokens: Vec<&str> = Vec::new();
        let mut rest = trimmed;
        let mut trailing_plus_key: Option<&str> = None;

        // Preserve trailing literal `+` (e.g., `"Ctrl++"`, `"Ctrl+Shift++"`, `"Ctrl+Num+"`, `"Num+"`).
        if let Some(prefix) = rest.strip_suffix("++") {
            rest = prefix;
            trailing_plus_key = Some("+");
        } else {
            let upper_rest = rest.to_ascii_uppercase();
            if upper_rest == "NUM+" || upper_rest == "NUMPAD+" {
                return Some(KeyChord {
                    vk: 0x6B, // VK_ADD
                    ctrl: false,
                    shift: false,
                    alt: false,
                    win: false,
                    is_numpad: true,
                });
            }
            if upper_rest.ends_with("+NUM+") {
                rest = &rest[..rest.len() - 5];
                trailing_plus_key = Some("NUM+");
            } else if upper_rest.ends_with("+NUMPAD+") {
                rest = &rest[..rest.len() - 8];
                trailing_plus_key = Some("NUM+");
            }
        }

        if !rest.is_empty() {
            for raw in rest.split('+') {
                let tok = raw.trim();
                if tok.is_empty() {
                    return None;
                }
                tokens.push(tok);
            }
        }
        if let Some(k) = trailing_plus_key {
            tokens.push(k);
        }
        if tokens.is_empty() {
            return None;
        }

        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut win = false;
        let mut main_key: Option<(u16, bool)> = None;
        let mut last_modifier_vk: Option<u16> = None;

        for tok in &tokens {
            let compact = tok.to_ascii_uppercase().replace(' ', "");
            match compact.as_str() {
                "CTRL" | "CONTROL" => {
                    ctrl = true;
                    last_modifier_vk = Some(0x11);
                }
                "SHIFT" => {
                    shift = true;
                    last_modifier_vk = Some(0x10);
                }
                "ALT" | "OPTION" => {
                    alt = true;
                    last_modifier_vk = Some(0x12);
                }
                "WIN" | "SUPER" | "META" | "CMD" => {
                    win = true;
                    last_modifier_vk = Some(0x5B);
                }
                _ => {
                    if main_key.is_some() {
                        return None;
                    }
                    main_key = Some(parse_vk_token(&compact)?);
                }
            }
        }

        if let Some((vk, is_numpad)) = main_key {
            Some(KeyChord {
                vk,
                ctrl,
                shift,
                alt,
                win,
                is_numpad,
            })
        } else if tokens.len() == 1 {
            // Standalone modifier binding (e.g. `"Shift"` for cycle_color_format or `"Alt"` for guides).
            let mod_vk = last_modifier_vk?;
            Some(KeyChord {
                vk: mod_vk,
                ctrl: false,
                shift: false,
                alt: false,
                win: false,
                is_numpad: false,
            })
        } else {
            None
        }
    }

    /// Format a `KeyChord` into canonical display text (e.g., `"Ctrl+Shift+R"`, `"PrtSc"`).
    pub fn format_chord(chord: KeyChord) -> String {
        let mut parts: Vec<String> = Vec::new();
        if chord.ctrl {
            parts.push("Ctrl".into());
        }
        if chord.shift {
            parts.push("Shift".into());
        }
        if chord.alt {
            parts.push("Alt".into());
        }
        if chord.win {
            parts.push("Win".into());
        }
        let key_name = format_vk_name(chord.vk, chord.is_numpad);
        parts.push(key_name);
        parts.join("+")
    }

    /// Match a configured shortcut string against a live keyboard event, honoring
    /// `self.merge_numpad_with_main`.
    pub fn matches_chord(
        &self,
        configured: &str,
        vk: u16,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
        is_numpad: bool,
    ) -> bool {
        let Some(chord) = Self::parse_chord(configured) else {
            return false;
        };
        let norm_vk = normalize_modifier_vk(vk);
        // Standalone modifier key binding (e.g. "Shift", "Alt", "Ctrl")
        if is_modifier_vk(chord.vk)
            && !chord.ctrl
            && !chord.shift
            && !chord.alt
            && !chord.win
        {
            if norm_vk != chord.vk {
                return false;
            }
            return match chord.vk {
                0x10 => !ctrl && !alt && !win,
                0x11 => !shift && !alt && !win,
                0x12 => !ctrl && !shift && !win,
                0x5B => !ctrl && !shift && !alt,
                _ => false,
            };
        }

        if ctrl != chord.ctrl || shift != chord.shift || alt != chord.alt || win != chord.win {
            return false;
        }

        let ev_numpad = is_numpad || is_inherent_numpad_vk(norm_vk);
        if self.merge_numpad_with_main {
            canonical_main_vk(norm_vk) == canonical_main_vk(chord.vk)
        } else {
            norm_vk == chord.vk && ev_numpad == chord.is_numpad
        }
    }

    /// Convenience lookup: check whether `action_key` in the given shortcut table matches this event.
    pub fn matches_in(
        &self,
        group: &BTreeMap<String, String>,
        action_key: &str,
        vk: u16,
        ctrl: bool,
        shift: bool,
        alt: bool,
        win: bool,
        is_numpad: bool,
    ) -> bool {
        group.get(action_key).is_some_and(|spec| {
            self.matches_chord(spec, vk, ctrl, shift, alt, win, is_numpad)
        })
    }
}

fn normalize_modifier_vk(vk: u16) -> u16 {
    match vk {
        0xA0 | 0xA1 => 0x10, // VK_LSHIFT / VK_RSHIFT -> VK_SHIFT
        0xA2 | 0xA3 => 0x11, // VK_LCONTROL / VK_RCONTROL -> VK_CONTROL
        0xA4 | 0xA5 => 0x12, // VK_LMENU / VK_RMENU -> VK_MENU
        0x5C => 0x5B,        // VK_RWIN -> VK_LWIN
        _ => vk,
    }
}

fn is_modifier_vk(vk: u16) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B)
}

fn is_inherent_numpad_vk(vk: u16) -> bool {
    matches!(vk, 0x60..=0x6F)
}

fn canonical_main_vk(vk: u16) -> u16 {
    match vk {
        0x60..=0x69 => 0x30 + (vk - 0x60), // VK_NUMPAD0..9 -> '0'..='9'
        0x6B => 0xBB,                       // VK_ADD -> VK_OEM_PLUS
        0x6D => 0xBD,                       // VK_SUBTRACT -> VK_OEM_MINUS
        0x6E => 0xBE,                       // VK_DECIMAL -> VK_OEM_PERIOD
        0x6F => 0xBF,                       // VK_DIVIDE -> VK_OEM_2
        _ => vk,
    }
}

fn parse_vk_token(upper: &str) -> Option<(u16, bool)> {
    if upper.len() == 1 {
        let b = upper.as_bytes()[0];
        if b.is_ascii_alphanumeric() {
            return Some((b as u16, false));
        }
        return match b {
            b'`' | b'~' => Some((0xC0, false)),  // VK_OEM_3
            b'-' | b'_' => Some((0xBD, false)),  // VK_OEM_MINUS
            b'=' | b'+' => Some((0xBB, false)),  // VK_OEM_PLUS
            b'[' | b'{' => Some((0xDB, false)),  // VK_OEM_4
            b']' | b'}' => Some((0xDD, false)),  // VK_OEM_6
            b'\\' | b'|' => Some((0xDC, false)), // VK_OEM_5
            b';' | b':' => Some((0xBA, false)),  // VK_OEM_1
            b'\'' | b'"' => Some((0xDE, false)), // VK_OEM_7
            b',' | b'<' => Some((0xBC, false)),  // VK_OEM_COMMA
            b'.' | b'>' => Some((0xBE, false)),  // VK_OEM_PERIOD
            b'/' | b'?' => Some((0xBF, false)),  // VK_OEM_2
            _ => None,
        };
    }

    if let Some(num_str) = upper.strip_prefix('F') {
        if let Ok(n) = num_str.parse::<u16>() {
            if (1..=24).contains(&n) {
                return Some((0x70 + (n - 1), false)); // VK_F1..VK_F24
            }
        }
    }

    if let Some(suffix) = upper
        .strip_prefix("NUMPAD")
        .or_else(|| upper.strip_prefix("NUM"))
    {
        if let Ok(n) = suffix.parse::<u16>() {
            if n <= 9 {
                return Some((0x60 + n, true)); // VK_NUMPAD0..9
            }
        }
        match suffix {
            "+" | "ADD" | "PLUS" => return Some((0x6B, true)),
            "-" | "SUB" | "SUBTRACT" | "MINUS" => return Some((0x6D, true)),
            "*" | "MUL" | "MULTIPLY" => return Some((0x6A, true)),
            "/" | "DIV" | "DIVIDE" => return Some((0x6F, true)),
            "." | "DEC" | "DECIMAL" => return Some((0x6E, true)),
            "ENTER" | "RETURN" => return Some((0x0D, true)),
            "LOCK" => return Some((0x90, false)),
            _ => {}
        }
    }

    match upper {
        "PRTSC" | "PRINTSCREEN" | "PRINT" | "SNAPSHOT" | "SYSRQ" | "PRTSCR" | "PRTSCN"
        | "PRTSCRN" => Some((0x2C, false)),
        "BACKQUOTE" | "GRAVE" | "TILDE" => Some((0xC0, false)),
        "SPACE" => Some((0x20, false)),
        "ENTER" | "RETURN" => Some((0x0D, false)),
        "ESC" | "ESCAPE" => Some((0x1B, false)),
        "TAB" => Some((0x09, false)),
        "BACKSPACE" | "BACK" | "BS" => Some((0x08, false)),
        "DELETE" | "DEL" => Some((0x2E, false)),
        "INSERT" | "INS" => Some((0x2D, false)),
        "HOME" => Some((0x24, false)),
        "END" => Some((0x23, false)),
        "PGUP" | "PAGEUP" | "PRIOR" => Some((0x21, false)),
        "PGDN" | "PAGEDOWN" | "NEXT" => Some((0x22, false)),
        "UP" | "ARROWUP" => Some((0x26, false)),
        "DOWN" | "ARROWDOWN" => Some((0x28, false)),
        "LEFT" | "ARROWLEFT" => Some((0x25, false)),
        "RIGHT" | "ARROWRIGHT" => Some((0x27, false)),
        "PAUSE" | "BREAK" => Some((0x13, false)),
        "CAPSLOCK" | "CAPITAL" => Some((0x14, false)),
        "SCROLLLOCK" | "SCROLL" => Some((0x91, false)),
        "APPS" | "MENU" => Some((0x5D, false)),
        "PLUS" | "EQUALS" | "EQUAL" => Some((0xBB, false)),
        "MINUS" => Some((0xBD, false)),
        "ADD" => Some((0x6B, true)),
        "SUBTRACT" => Some((0x6D, true)),
        "MULTIPLY" => Some((0x6A, true)),
        "DIVIDE" => Some((0x6F, true)),
        "DECIMAL" => Some((0x6E, true)),
        "COMMA" => Some((0xBC, false)),
        "PERIOD" => Some((0xBE, false)),
        "SEMICOLON" => Some((0xBA, false)),
        "SLASH" => Some((0xBF, false)),
        "BACKSLASH" => Some((0xDC, false)),
        "LBRACKET" | "LEFTBRACKET" => Some((0xDB, false)),
        "RBRACKET" | "RIGHTBRACKET" => Some((0xDD, false)),
        "QUOTE" | "APOSTROPHE" => Some((0xDE, false)),
        _ => None,
    }
}

fn format_vk_name(vk: u16, is_numpad: bool) -> String {
    let norm = normalize_modifier_vk(vk);
    if (0x30..=0x39).contains(&norm) || (0x41..=0x5A).contains(&norm) {
        return (norm as u8 as char).to_string();
    }
    if (0x60..=0x69).contains(&norm) {
        return format!("Num{}", norm - 0x60);
    }
    if (0x70..=0x87).contains(&norm) {
        return format!("F{}", norm - 0x70 + 1);
    }
    match norm {
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => if is_numpad { "NumEnter" } else { "Enter" }.into(),
        0x10 => "Shift".into(),
        0x11 => "Ctrl".into(),
        0x12 => "Alt".into(),
        0x13 => "Pause".into(),
        0x14 => "CapsLock".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "PgUp".into(),
        0x22 => "PgDn".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x2C => "PrtSc".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x5B => "Win".into(),
        0x5D => "Apps".into(),
        0x6A => "Num*".into(),
        0x6B => "Num+".into(),
        0x6D => "Num-".into(),
        0x6E => "Num.".into(),
        0x6F => "Num/".into(),
        0x90 => "NumLock".into(),
        0x91 => "ScrollLock".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        other => format!("VK_{other:02X}"),
    }
}

impl Default for BuiltInShortcutsConfig {
    fn default() -> Self {
        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|&(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        Self {
            merge_numpad_with_main: true,
            shared: map(&[
                ("close", "Esc"),
                ("copy", "Ctrl+C"),
                ("save", "Ctrl+S"),
                ("quick_save", "Ctrl+Shift+S"),
                ("print", "Ctrl+P"),
                ("ocr", "Shift+C"),
                ("translate", "Ctrl+Q"),
                ("doc_ocr", "Shift+E"),
                ("table_ocr", "Shift+Q"),
                ("formula_ocr", "Shift+F"),
                ("undo", "Ctrl+Z"),
                ("redo", "Ctrl+Y"),
                ("clear_annotations", "Ctrl+Shift+Z"),
                ("toggle_secondary_edit", "Ctrl+E"),
                ("tool_geometry", "Shift+1"),
                ("tool_polyline", "Shift+2"),
                ("tool_arrow", "Shift+3"),
                ("tool_serial", "Shift+4"),
                ("tool_pencil", "Shift+5"),
                ("tool_highlighter", "Shift+6"),
                ("tool_mosaic", "Shift+7"),
                ("tool_auto_mosaic", "Shift+["),
                ("tool_text", "Shift+8"),
                ("tool_eraser", "Shift+9"),
                ("tool_spotlight", "Shift+0"),
                ("tool_magnifier", "Shift+="),
                ("tool_watermark", "Shift+-"),
                ("pick_color", "C"),
                ("copy_coords", "Alt+C"),
                ("cycle_color_format", "Shift"),
                ("wheel_up", "="),
                ("wheel_down", "-"),
            ]),
            screenshot: map(&[
                ("select_screen_or_all", "Ctrl+A"),
                ("toggle_ui_detect", "Tab"),
                ("cycle_capture_mode", "Ctrl+Tab"),
                ("prev_region", "R"),
                ("next_region", "Shift+R"),
                ("prev_history", ","),
                ("next_history", "."),
                ("pin", "Ctrl+T"),
                ("copy_enter", "Enter"),
                ("toggle_cursor", "`"),
                ("toggle_qr", "Q"),
                ("toggle_toolbar", "Space"),
                ("toggle_hints", "F1"),
                ("toggle_coord_mode", "P"),
                ("refresh_frame", "F5"),
                ("long_shot", "L"),
                ("record", "G"),
                ("pause_record", "Pause"),
                ("live_window_pin", "Alt+W"),
                ("open_stitch", "Alt+D"),
            ]),
            long_shot: map(&[
                ("toggle_auto_scroll", "A"),
                ("trim_before", "J"),
                ("trim_after", "K"),
                ("start_stop", "L"),
                ("edit", "E"),
            ]),
            pin_window: map(&[
                ("destroy", "Ctrl+D"),
                ("toggle_lock", "L"),
                ("paste_replace", "Ctrl+V"),
                ("toggle_topmost", "T"),
                ("toggle_annotate", "Space"),
                ("toggle_shadow", "Y"),
                ("open_settings", "Ctrl+Shift+P"),
                ("copy_plain_text", "Ctrl+Shift+C"),
                ("copy_html", "Ctrl+Alt+C"),
                ("toggle_thumbnail", "R"),
                ("set_title", "F2"),
                ("toggle_hide_annotations", "H"),
                ("move_to_group", "G"),
                ("hide_others", "V"),
                ("hide_selected", "B"),
                ("cycle_focus", "Tab"),
                ("open_stitch", "Alt+D"),
            ]),
            image_pin: map(&[
                ("select_all_ocr", "Ctrl+A"),
                ("rotate_cw", "1"),
                ("rotate_ccw", "2"),
                ("flip_h", "3"),
                ("flip_v", "4"),
                ("grayscale", "5"),
                ("invert", "6"),
                ("brightness_up", "7"),
                ("brightness_down", "8"),
                ("opacity_up", "]"),
                ("opacity_down", "["),
                ("reset_transform", "0"),
                ("toggle_ocr_select", "E"),
                ("scan_qr", "Shift+D"),
            ]),
            dynamic_pin: map(&[
                ("play_pause", "Space"),
                ("next_frame", "Right"),
                ("prev_frame", "Left"),
                ("speed_up", "Up"),
                ("speed_down", "Down"),
                ("reset_speed", "R"),
            ]),
            text_pin: map(&[
                ("toggle_text_select", "E"),
                ("toggle_ignore_html", "F"),
                ("select_all", "Ctrl+A"),
            ]),
            live_window_pin: map(&[
                ("freeze_to_image", "P"),
                ("rotate_cw", "1"),
                ("rotate_ccw", "2"),
                ("flip_h", "3"),
                ("flip_v", "4"),
                ("reset_transform", "0"),
            ]),
        }
    }
}

// ============================================================================
// 11. Performance & Memory Residency Profile (SwiftPin Native Advantage)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResidencyProfile {
    /// Default: Drops D3D11/D2D1/OCR/MF contexts and trims working set to `< 5 MB` after TTL.
    UltraLowMemory { idle_ttl_secs: u32 },
    /// Keeps primary D3D11/D2D1 device warm (~25 MB) for guaranteed `< 8 ms` capture wake.
    HotStandby,
}

impl Default for ResidencyProfile {
    fn default() -> Self {
        Self::UltraLowMemory { idle_ttl_secs: 60 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceSettings {
    pub residency: ResidencyProfile,
    pub disk_backed_history: bool,
    pub trim_working_set_on_idle: bool,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            residency: ResidencyProfile::default(),
            disk_backed_history: true,
            trim_working_set_on_idle: true,
        }
    }
}

// ============================================================================
// 12 & 13. Export/Import (.swiftconf/.pixconf) & Cloud Sync
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CloudSyncBackend {
    #[default]
    Disabled,
    WebDav {
        url: String,
        username: String,
        password: String,
    },
    SyncFolder {
        folder_path: String,
    },
    S3 {
        endpoint: String,
        bucket: String,
        region: String,
        access_key: String,
        secret_key: String,
        object_key: String,
    },
    CustomHttp {
        endpoint: String,
        bearer_token: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSettings {
    pub auto_sync: bool,
    pub sync_interval_mins: u32,
    pub backend: CloudSyncBackend,
    pub last_sync_ms: Option<i64>,
    pub bold_non_default_items: bool,
    /// Per-dot-path modification timestamps (Unix ms) for bidirectional conflict resolution.
    pub key_updated_at_ms: BTreeMap<String, i64>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            auto_sync: false,
            sync_interval_mins: 15,
            backend: CloudSyncBackend::Disabled,
            last_sync_ms: None,
            bold_non_default_items: true,
            key_updated_at_ms: BTreeMap::new(),
        }
    }
}

/// Root persisted application configuration (`%APPDATA%\SwiftPin\config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub system: SystemSettings,
    pub appearance: AppearanceSettings,
    pub screenshot: ScreenshotSettings,
    pub pin: PinSettings,
    pub annotation: AnnotationSettings,
    pub save: SaveSettings,
    pub pin_mouse: PinMouseBindings,
    pub global_mouse: GlobalMouseSettings,
    pub shortcuts: ShortcutsAndActionsSettings,
    pub builtin_shortcuts: BuiltInShortcutsConfig,
    pub performance: PerformanceSettings,
    pub sync: SyncSettings,
}

impl AppConfig {
    pub fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    pub fn from_toml_str(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    /// Keep `appearance.toolbar_icon_size` aligned with `screenshot.toolbar_modules.icon_size_px`.
    pub fn sync_toolbar_icon_size_from_px(&mut self) {
        self.appearance.toolbar_icon_size = self.screenshot.toolbar_modules.nearest_size_tier();
    }

    /// Keep `screenshot.toolbar_modules.icon_size_px` aligned when `appearance.toolbar_icon_size` changes.
    pub fn sync_toolbar_icon_size_from_tier(&mut self) {
        let px = ToolbarModulesConfig::icon_size_px_for_tier(self.appearance.toolbar_icon_size);
        self.screenshot.toolbar_modules.set_icon_size_px(px);
    }

    /// Export ONLY portable keys that differ from `AppConfig::default()` as a JSON patch
    /// (`.swiftconf` / `.pixconf` incremental export semantics).
    pub fn export_portable_diff_json(&self) -> Result<String, serde_json::Error> {
        let current = serde_json::to_value(self)?;
        let defaults = serde_json::to_value(Self::default())?;
        let mut diff = serde_json::Map::new();
        collect_portable_diff("", &current, &defaults, &mut diff);
        serde_json::to_string_pretty(&JsonValue::Object(diff))
    }

    /// Incrementally merge a `.swiftconf` / `.pixconf` JSON diff into `self`,
    /// preserving all unspecified settings and ignoring non-portable local-only keys.
    pub fn import_portable_merge_json(&mut self, patch_json: &str) -> Result<usize, serde_json::Error> {
        let patch: JsonValue = serde_json::from_str(patch_json)?;
        let mut current = serde_json::to_value(&*self)?;
        let merged = merge_portable_patch("", &mut current, &patch);
        *self = serde_json::from_value(current)?;
        Ok(merged)
    }
}

fn is_non_portable(path: &str) -> bool {
    NON_PORTABLE_CONFIG_PATHS
        .iter()
        .any(|&blocked| path == blocked || path.starts_with(&format!("{blocked}.")))
}

fn collect_portable_diff(
    prefix: &str,
    cur: &JsonValue,
    def: &JsonValue,
    out: &mut serde_json::Map<String, JsonValue>,
) {
    if is_non_portable(prefix) || cur == def {
        return;
    }
    if let (JsonValue::Object(cm), JsonValue::Object(dm)) = (cur, def) {
        for (k, cv) in cm {
            let next_path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            if is_non_portable(&next_path) {
                continue;
            }
            if let Some(dv) = dm.get(k) {
                if cv != dv {
                    if cv.is_object() && dv.is_object() {
                        let mut sub = serde_json::Map::new();
                        collect_portable_diff(&next_path, cv, dv, &mut sub);
                        if !sub.is_empty() {
                            out.insert(k.clone(), JsonValue::Object(sub));
                        }
                    } else {
                        out.insert(k.clone(), cv.clone());
                    }
                }
            } else {
                out.insert(k.clone(), cv.clone());
            }
        }
    }
}

fn merge_portable_patch(prefix: &str, target: &mut JsonValue, patch: &JsonValue) -> usize {
    let mut count = 0;
    if let (JsonValue::Object(tm), JsonValue::Object(pm)) = (target, patch) {
        for (k, pv) in pm {
            let next_path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            if is_non_portable(&next_path) {
                continue;
            }
            if let Some(tv) = tm.get_mut(k) {
                if tv.is_object() && pv.is_object() {
                    count += merge_portable_patch(&next_path, tv, pv);
                } else {
                    *tv = pv.clone();
                    count += 1;
                }
            } else {
                tm.insert(k.clone(), pv.clone());
                count += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_toml_roundtrip_and_portable_diff_merge() {
        let mut cfg = AppConfig::default();
        cfg.appearance.selection_border_width = 8;
        cfg.screenshot.history_limit = 250;
        // Local-only setting should NOT be exported into portable diff:
        cfg.system.auto_start = true;
        cfg.save.quick_save.path_template = r"D:\LocalOnly\shot.png".into();

        let toml_text = cfg.to_toml_string().unwrap();
        let parsed = AppConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(parsed.appearance.selection_border_width, 8);
        assert_eq!(parsed.screenshot.history_limit, 250);

        let diff = cfg.export_portable_diff_json().unwrap();
        assert!(diff.contains("selection_border_width"));
        assert!(diff.contains("history_limit"));
        assert!(!diff.contains("auto_start"));
        assert!(!diff.contains("LocalOnly"));

        let mut target = AppConfig::default();
        target.pin.wheel_zoom_step_percent = 15; // untouched by incoming diff
        let applied = target.import_portable_merge_json(&diff).unwrap();
        assert_eq!(applied, 2);
        assert_eq!(target.appearance.selection_border_width, 8);
        assert_eq!(target.screenshot.history_limit, 250);
        assert_eq!(target.pin.wheel_zoom_step_percent, 15);
        assert!(!target.system.auto_start);
    }

    #[test]
    fn legacy_partial_config_toml_deserializes_with_defaults() {
        let legacy_toml = r#"
[system]
ui_language = "en-US"

[shortcuts]
disable_in_fullscreen_games = false
"#;
        let parsed = AppConfig::from_toml_str(legacy_toml).unwrap();
        assert_eq!(parsed.system.ui_language, "en-US");
        assert_eq!(parsed.system.floating_ball_pos, None);
        assert!(!parsed.shortcuts.disable_in_fullscreen_games);
        assert!(parsed.shortcuts.intercept_print_screen);
        assert_eq!(
            parsed.shortcuts.stop_record_hotkey.as_deref(),
            Some("Ctrl+Shift+R")
        );
        assert!(parsed.builtin_shortcuts.merge_numpad_with_main);
    }

    #[test]
    fn shortcuts_default_and_migration_cover_prtsc_and_recording() {
        let defaults = ShortcutsAndActionsSettings::default();
        assert!(defaults.intercept_print_screen);
        assert!(defaults
            .actions
            .iter()
            .any(|a| a.id == "capture_prtsc" && a.hotkey.as_deref() == Some("PrtSc")));
        assert!(defaults
            .actions
            .iter()
            .any(|a| a.id == "toggle_record" && a.hotkey.as_deref() == Some("Ctrl+Shift+R")));
        assert!(defaults.actions.iter().any(|a| a.id == "pause_record"));

        let mut legacy = ShortcutsAndActionsSettings {
            actions: vec![ActionShortcutEntry {
                id: "screenshot".into(),
                name: "截图".into(),
                hotkey: Some("Ctrl+1".into()),
                show_in_tray_menu: true,
                ignore_apps: Vec::new(),
                script_code: "pixpin.screenShotAndEdit()".into(),
                builtin: true,
            }],
            global_ignore_apps: Vec::new(),
            disable_in_fullscreen_games: true,
            intercept_print_screen: true,
            stop_record_hotkey: Some("Ctrl+Shift+R".into()),
        };
        assert!(legacy.ensure_default_prtsc_action());
        assert!(!legacy.ensure_default_prtsc_action());
        assert!(legacy.ensure_default_record_actions());
        assert!(!legacy.ensure_default_record_actions());
        assert_eq!(legacy.actions[1].id, "capture_prtsc");
    }

    #[test]
    fn key_chord_parsing_and_numpad_merge_matching() {
        let mut cfg = BuiltInShortcutsConfig::default();

        // PrintScreen aliases
        for alias in [
            "PrtSc",
            "PrintScreen",
            "Print",
            "SysRq",
            "PrtScr",
            "PrtScn",
            "Print Screen",
            "Snapshot",
        ] {
            let chord = BuiltInShortcutsConfig::parse_chord(alias).expect(alias);
            assert_eq!(chord.vk, 0x2C);
        }

        // Tricky keys & rejection of malformed chords
        assert_eq!(
            BuiltInShortcutsConfig::parse_chord("Ctrl++").unwrap(),
            KeyChord {
                vk: 0xBB,
                ctrl: true,
                shift: false,
                alt: false,
                win: false,
                is_numpad: false
            }
        );
        assert_eq!(
            BuiltInShortcutsConfig::parse_chord("Ctrl+Num+").unwrap(),
            KeyChord {
                vk: 0x6B,
                ctrl: true,
                shift: false,
                alt: false,
                win: false,
                is_numpad: true
            }
        );
        assert!(BuiltInShortcutsConfig::parse_chord("Ctrl+Bogus+A").is_none());
        assert!(BuiltInShortcutsConfig::parse_chord("Ctrl+A+B").is_none());
        assert!(BuiltInShortcutsConfig::parse_chord("").is_none());

        // Standalone Shift matches VK_SHIFT / VK_LSHIFT regardless of shift state, rejects extra mods
        assert!(cfg.matches_chord("Shift", 0xA0, false, true, false, false, false));
        assert!(cfg.matches_chord("Shift", 0x10, false, false, false, false, false));
        assert!(!cfg.matches_chord("Shift", 0x10, true, true, false, false, false));

        // merge_numpad_with_main = true
        cfg.merge_numpad_with_main = true;
        assert!(cfg.matches_chord("Shift+1", 0x61, false, true, false, false, true));
        assert!(cfg.matches_in(&cfg.image_pin, "rotate_cw", 0x61, false, false, false, false, true));
        assert!(cfg.matches_chord("Enter", 0x0D, false, false, false, false, true));

        // merge_numpad_with_main = false
        cfg.merge_numpad_with_main = false;
        assert!(!cfg.matches_chord("Shift+1", 0x61, false, true, false, false, true));
        assert!(cfg.matches_chord("Shift+1", 0x31, false, true, false, false, false));
        assert!(cfg.matches_chord("Num1", 0x61, false, false, false, false, true));
        assert!(!cfg.matches_chord("Enter", 0x0D, false, false, false, false, true));

        assert_eq!(
            BuiltInShortcutsConfig::format_chord(
                BuiltInShortcutsConfig::parse_chord("Ctrl+Shift+R").unwrap()
            ),
            "Ctrl+Shift+R"
        );
    }

    #[test]
    fn pin_mouse_binding_matcher_and_resolver() {
        let bindings = PinMouseBindings::default();
        assert!(PinMouseBindings::matches_mouse_binding(
            "Ctrl+Wheel",
            MouseButtonKind::None,
            false,
            true,
            false,
            true,
            false,
            false,
            false,
        ));
        assert!(PinMouseBindings::matches_mouse_binding(
            "Shift+右键单击",
            MouseButtonKind::Right,
            false,
            false,
            false,
            false,
            true,
            false,
            false,
        ));
        assert_eq!(
            bindings.resolve_action(
                MouseButtonKind::Right,
                false,
                false,
                true,
                false,
                false,
                false,
                false
            ),
            Some(PinMouseAction::SelectThumbnailRoi)
        );
        assert_eq!(
            bindings.resolve_action(
                MouseButtonKind::Left,
                true,
                false,
                false,
                false,
                true,
                false,
                false
            ),
            Some(PinMouseAction::ToggleThumbnail)
        );
        assert_eq!(
            bindings.resolve_action(
                MouseButtonKind::None,
                false,
                true,
                false,
                false,
                false,
                true,
                false
            ),
            Some(PinMouseAction::FineZoom)
        );
    }

    #[test]
    fn translation_provider_parts_roundtrip() {
        let mut t = TranslationSystemSettings::default();
        assert_eq!(t.provider_kind(), TranslationProviderKind::BuiltInDefault);
        t.set_provider(
            TranslationProviderKind::CustomHttp,
            "https://example.com/translate",
            "secret-tok",
            "",
            "",
            "",
        );
        assert_eq!(t.provider_kind(), TranslationProviderKind::CustomHttp);
        assert_eq!(t.api_endpoint(), "https://example.com/translate");
        assert_eq!(t.api_key(), "secret-tok");
    }

    #[test]
    fn toolbar_modules_presets_normalization_reorder_and_size_clamp() {
        // Default = MinimalDaily, 22px, show_secondary_toolbar = false
        let cfg = AppConfig::default();
        assert!(!cfg.screenshot.show_secondary_toolbar);
        let tm = &cfg.screenshot.toolbar_modules;
        assert_eq!(tm.preset, ToolbarPreset::MinimalDaily);
        assert_eq!(tm.icon_size_px, 22);
        assert_eq!(tm.clamped_icon_size(), 22.0);
        assert_eq!(ToolbarModuleId::ALL.len(), 31);

        let minimal_visible = tm.visible_modules();
        assert_eq!(
            minimal_visible,
            vec![
                ToolbarModuleId::RectEllipse,
                ToolbarModuleId::Arrow,
                ToolbarModuleId::Pencil,
                ToolbarModuleId::Text,
                ToolbarModuleId::Mosaic,
                ToolbarModuleId::SerialNumber,
                ToolbarModuleId::Undo,
                ToolbarModuleId::Redo,
                ToolbarModuleId::Ocr,
                ToolbarModuleId::Translate,
                ToolbarModuleId::Pin,
                ToolbarModuleId::Save,
                ToolbarModuleId::Copy,
                ToolbarModuleId::Close,
            ]
        );
        assert_eq!(tm.more_menu_modules().len(), 17);

        // UltraClean preset
        let ultra = ToolbarModulesConfig::for_preset(ToolbarPreset::UltraClean);
        assert_eq!(
            ultra.visible_modules(),
            vec![
                ToolbarModuleId::RectEllipse,
                ToolbarModuleId::Arrow,
                ToolbarModuleId::Text,
                ToolbarModuleId::Mosaic,
                ToolbarModuleId::Undo,
                ToolbarModuleId::Ocr,
                ToolbarModuleId::Translate,
                ToolbarModuleId::Pin,
                ToolbarModuleId::Copy,
                ToolbarModuleId::Close,
            ]
        );
        assert_eq!(ultra.more_menu_modules().len(), 21);

        // FullPro preset
        let pro = ToolbarModulesConfig::for_preset(ToolbarPreset::FullPro);
        assert_eq!(pro.visible_modules().len(), 22);
        assert_eq!(pro.more_menu_modules().len(), 9);
        assert!(pro.visible_modules().contains(&ToolbarModuleId::LongShot));
        assert!(pro.visible_modules().contains(&ToolbarModuleId::ScreenRecord));
        assert!(pro.visible_modules().contains(&ToolbarModuleId::TableOcr));
        assert!(pro.visible_modules().contains(&ToolbarModuleId::Stitch));
        assert!(pro.visible_modules().contains(&ToolbarModuleId::Close));

        // Normalization guarantees every ToolbarModuleId appears exactly once
        let partial = ToolbarModulesConfig {
            icon_size_px: 50,
            preset: ToolbarPreset::MinimalDaily,
            modules: vec![
                ToolbarModuleEntry {
                    id: ToolbarModuleId::Copy,
                    visibility: ToolbarModuleVisibility::Hidden,
                },
                ToolbarModuleEntry {
                    id: ToolbarModuleId::Copy,
                    visibility: ToolbarModuleVisibility::Visible,
                },
            ],
        };
        let norm = partial.normalized_modules();
        assert_eq!(norm.len(), ToolbarModuleId::ALL.len());
        assert_eq!(norm[0].id, ToolbarModuleId::Copy);
        assert_eq!(norm[0].visibility, ToolbarModuleVisibility::Hidden);
        assert_eq!(
            norm.iter().filter(|e| e.id == ToolbarModuleId::Copy).count(),
            1
        );
        for &id in ToolbarModuleId::ALL {
            assert_eq!(norm.iter().filter(|e| e.id == id).count(), 1);
            assert!(!id.display_name_zh().is_empty());
            assert!(!id.short_label_zh().is_empty());
            assert!(!id.category_zh().is_empty());
            assert!(!id.hotkey_hint().is_empty());
        }

        // Clamping icon size to 16..=36
        assert_eq!(partial.clamped_icon_size(), 36.0);
        let mut sized = ToolbarModulesConfig::default();
        sized.icon_size_px = 4;
        assert_eq!(sized.clamped_icon_size(), 16.0);
        sized.set_icon_size_px(99);
        assert_eq!(sized.icon_size_px, 36);
        sized.set_icon_size_px(8);
        assert_eq!(sized.icon_size_px, 16);

        // Visibility edits, reorder, and apply_preset (preserving icon size)
        let mut custom = ToolbarModulesConfig::default();
        custom.set_icon_size_px(28);
        custom.set_visibility(ToolbarModuleId::Watermark, ToolbarModuleVisibility::Visible);
        assert_eq!(custom.preset, ToolbarPreset::Custom);
        assert_eq!(
            custom.visibility_of(ToolbarModuleId::Watermark),
            ToolbarModuleVisibility::Visible
        );
        let old_idx = custom
            .modules
            .iter()
            .position(|e| e.id == ToolbarModuleId::Arrow)
            .unwrap();
        assert!(custom.move_module(ToolbarModuleId::Arrow, -1));
        let new_idx = custom
            .modules
            .iter()
            .position(|e| e.id == ToolbarModuleId::Arrow)
            .unwrap();
        assert_eq!(new_idx, old_idx - 1);

        custom.apply_preset(ToolbarPreset::UltraClean);
        assert_eq!(custom.preset, ToolbarPreset::UltraClean);
        assert_eq!(custom.icon_size_px, 28);
        assert_eq!(
            custom.visibility_of(ToolbarModuleId::Watermark),
            ToolbarModuleVisibility::InMoreMenu
        );

        // Full TOML roundtrip & backward-compat legacy TOML
        let mut full_cfg = AppConfig::default();
        full_cfg.screenshot.toolbar_modules.set_icon_size_px(26);
        full_cfg.sync_toolbar_icon_size_from_px();
        assert_eq!(full_cfg.appearance.toolbar_icon_size, SizeTier::Large);
        let toml_text = full_cfg.to_toml_string().unwrap();
        let reparsed = AppConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            reparsed.screenshot.toolbar_modules,
            full_cfg.screenshot.toolbar_modules
        );

        let legacy_no_toolbar = r#"
[screenshot]
show_info_bar = false
"#;
        let legacy_parsed = AppConfig::from_toml_str(legacy_no_toolbar).unwrap();
        assert!(!legacy_parsed.screenshot.show_info_bar);
        assert!(!legacy_parsed.screenshot.show_secondary_toolbar);
        assert_eq!(legacy_parsed.screenshot.toolbar_modules.icon_size_px, 22);
        assert_eq!(
            legacy_parsed.screenshot.toolbar_modules.preset,
            ToolbarPreset::MinimalDaily
        );
    }

    #[test]
    fn mosaic_default_shape_and_mode_serde_roundtrip_and_compat() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.annotation.default_mosaic_shape, MosaicShape::Brush);
        assert_eq!(cfg.annotation.default_mosaic_mode, MosaicMode::Pixelate);

        cfg.annotation.default_mosaic_shape = MosaicShape::Rect;
        cfg.annotation.default_mosaic_mode = MosaicMode::GaussianBlur;
        let toml_text = cfg.to_toml_string().unwrap();
        let reparsed = AppConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(reparsed.annotation.default_mosaic_shape, MosaicShape::Rect);
        assert_eq!(
            reparsed.annotation.default_mosaic_mode,
            MosaicMode::GaussianBlur
        );

        let legacy_json: AnnotationSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy_json.default_mosaic_shape, MosaicShape::Brush);
        assert_eq!(legacy_json.default_mosaic_mode, MosaicMode::Pixelate);
    }

    #[test]
    fn legacy_toolbar_config_migrates_close_button_visible_next_to_copy_and_skipped_version_roundtrips() {
        // Legacy v0.3.0 config with Custom preset and NO `Close` entry
        let mut legacy_modules: Vec<ToolbarModuleEntry> = ToolbarModuleId::ALL
            .iter()
            .copied()
            .filter(|&id| id != ToolbarModuleId::Close)
            .map(|id| ToolbarModuleEntry {
                id,
                visibility: if matches!(id, ToolbarModuleId::Pin | ToolbarModuleId::Copy | ToolbarModuleId::Arrow) {
                    ToolbarModuleVisibility::Visible
                } else {
                    ToolbarModuleVisibility::InMoreMenu
                },
            })
            .collect();
        // Put `Copy` in the middle to confirm `Close` inserts right beside `Copy`, not just at the tail
        let copy_pos = legacy_modules
            .iter()
            .position(|e| e.id == ToolbarModuleId::Copy)
            .unwrap();
        let copy_entry = legacy_modules.remove(copy_pos);
        legacy_modules.insert(5, copy_entry);

        let legacy_tm = ToolbarModulesConfig {
            icon_size_px: 22,
            preset: ToolbarPreset::Custom,
            modules: legacy_modules,
        };
        assert_eq!(
            legacy_tm.visibility_of(ToolbarModuleId::Close),
            ToolbarModuleVisibility::Visible
        );
        let norm = legacy_tm.normalized_modules();
        let norm_copy = norm.iter().position(|e| e.id == ToolbarModuleId::Copy).unwrap();
        let norm_close = norm.iter().position(|e| e.id == ToolbarModuleId::Close).unwrap();
        assert_eq!(norm_close, norm_copy + 1);
        assert_eq!(norm[norm_close].visibility, ToolbarModuleVisibility::Visible);
        let vis = legacy_tm.visible_modules();
        assert!(vis.contains(&ToolbarModuleId::Close));

        // Explicit user preference hiding Close is respected
        let mut hidden_tm = legacy_tm.clone();
        hidden_tm.set_visibility(ToolbarModuleId::Close, ToolbarModuleVisibility::Hidden);
        assert_eq!(
            hidden_tm.visibility_of(ToolbarModuleId::Close),
            ToolbarModuleVisibility::Hidden
        );
        assert!(!hidden_tm.visible_modules().contains(&ToolbarModuleId::Close));

        // SystemSettings.skipped_version defaults to None and roundtrips cleanly
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.system.skipped_version, None);
        cfg.system.skipped_version = Some("0.3.2".into());
        let toml_text = cfg.to_toml_string().unwrap();
        let reparsed = AppConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(reparsed.system.skipped_version.as_deref(), Some("0.3.2"));

        let legacy_sys = AppConfig::from_toml_str("[system]\nui_language = \"zh-CN\"\n").unwrap();
        assert_eq!(legacy_sys.system.skipped_version, None);
    }
}
