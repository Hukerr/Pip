//! 懒加载原生 Direct2D 1.1 + DirectWrite + Windows 11 DWM「液态玻璃 (Liquid Glass)」13 标签页设置窗口（`SwiftPin 瞬贴`）。
//!
//! 视觉与架构完全对标 WinDeck (`docs/WINDECK_UI_STYLE_GUIDE.md`)：
//! - 无边框 Win11 原生圆角 (`DWMWCP_ROUND`) + 亚克力系统背景 (`DWMSBT_TRANSIENTWINDOW`)，
//!   在 Win10 / 离线预览模式优雅降级为四象限径向环境光网格 (`--shell-bg-opaque`)。
//! - 双面板悬浮玻璃布局：`10 DIP` 外壳环境光晕 + `224 DIP` 左侧高透侧边栏 (`rx = 15`) + 右侧主内容玻璃面板 (`rx = 15`)。
//! - 100% Direct2D 1.1 + DirectWrite (`Segoe UI Variable Text` / `Microsoft YaHei UI` + `Cascadia Mono`, 灰度抗锯齿, 等宽数字) 自绘控件：
//!   macOS 渐变图标圆角块、悬浮毛玻璃导航胶囊、分组液态玻璃卡片 (顶部高光棱 + 垂直光泽 + 1px 发丝线)、
//!   Apple 药丸开关、分段胶囊、可选视觉卡片、触感滑块、悬浮玻璃下拉菜单、内联文本/路径输入框、
//!   色块取色器、`<kbd>` 键帽快捷键录制器、KPI 遥测卡片与原生 Toast 提示。
//! - 完整覆盖全部 13 个 PixPin / SwiftPin 设置页，零传统 Win32 灰色经典控件。
//! - 严格零空闲内存占用原则：所有 Direct3D11 / DXGI / Direct2D / DirectWrite / DComp / WIC COM 对象
//!   仅在 `SettingsWindow` 或 `render_settings_preview_png` 期间按需创建，并在退出前彻底释放。

mod shortcut_editor;
pub use shortcut_editor::{ShortcutChange, ShortcutSave};

use crate::global_mouse::{GlobalMouseStatus, is_drag_trigger};
use crate::ui_contract::{SettingsHost, SettingsTabId, SettingsTabInfo, SettingsUiError};
use core_types::annotation::{LineCapStyle, LineJoinStyle, PencilSnapAngle, SizeTier, TextWrapMode};
use core_types::command::{ExportFormat, ShotAction};
use core_types::config::{
    ActionShortcutEntry, AnnotationSettings, AppearanceSettings, BuiltInShortcutsConfig,
    CaptureEngineMode, CaptureWheelAction, ClipboardImageFileMode, CloudSyncBackend, DialogStyle,
    DuplicatePinPolicy, ExplorerContextMenuMode, FloatingBarMode, GlobalMouseSettings,
    GuideDisplayTrigger, HandleDisplayPolicy, HighlighterAngleMode, KeyChord, ModifierKeys,
    MosaicMode, MosaicShape, MouseChord, MouseTrigger, NameConflictPolicy, OcrDoubleClickScope,
    PencilCursorStyle,
    PerformanceSettings, PinMouseBindings, PinPlacement, PinRestoreOrder, PinSettings,
    PinTitlePosition, ProxyConfig, QrDetectMode, RecToolbarVisibility, ReleaseChannel,
    ReplacePinPolicy, ResidencyProfile, SaveNotifyClickAction, SaveSettings, ScreenshotSettings,
    SecondaryEditMode, ShortcutsAndActionsSettings, SyncSettings, SystemSettings, ThemeMode,
    ToolbarModuleId, ToolbarModuleVisibility, ToolbarModulesConfig, ToolbarPreset, TrayClickAction,
    TrayIconStyle, UiDetectionMode, UpdatePolicy,
};
use core_types::frame::HdrFilterMode;
use core_types::geometry::{AnchorDisplayMode, ZoomAnchor};
use core_types::ocr::{
    OcrLayoutMode, PunctuationMode, SUPPORTED_TRANSLATION_LANGUAGES, TranslateBackend,
    TranslationMode, TranslationProviderKind, TranslationRequest,
};
use core_types::pin::{ThumbnailScaleMode, TransparencyHitMode};
use core_types::stitch::LongShotStartAction;
use core_types::template::{TemplateContext, expand_filename_template};
use core_types::{AppConfig, RgbaColor};
use ocr_barcode::ConfigurableTranslateBackend;
use serde_json::Value as JsonValue;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1HwndRenderTarget, ID2D1LinearGradientBrush, ID2D1PathGeometry, ID2D1RadialGradientBrush,
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_BRUSH_PROPERTIES,
    D2D1_CAP_STYLE_ROUND,
    D2D1_DEBUG_LEVEL_NONE, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_OPTIONS,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
    D2D1_STROKE_TRANSFORM_TYPE_NORMAL, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTypography,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
    DWMWCP_ROUND, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, IDXGISwapChain2, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromRect,
    MonitorFromWindow, ScreenToClient, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapCacheOnLoad, WICBitmapLockRead, WICRect,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Controls::Dialogs::{
    ChooseColorW, GetOpenFileNameW, GetSaveFileNameW, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW,
    OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME,
    VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SNAPSHOT,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW,
    BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow,
    IsZoomed, KillTimer, LoadCursorW,
    PeekMessageW, RegisterClassExW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, SystemParametersInfoW, CS_DBLCLKS, GWLP_USERDATA,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, IDC_ARROW, IDC_HAND, IDC_IBEAM, MINMAXINFO, MSG, NCCALCSIZE_PARAMS, PM_REMOVE,
    SPI_GETCLIENTAREAANIMATION, SPI_SETWORKAREA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOW_EX_STYLE, WM_ACTIVATE, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND, WM_EXITSIZEMOVE,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_SETTINGCHANGE,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_NOREDIRECTIONBITMAP,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_THICKFRAME, HCURSOR,
};

macro_rules! d2d_pt {
    ($x:expr, $y:expr) => {{
        let mut _p = D2D1_ELLIPSE::default().point;
        _p.X = $x;
        _p.Y = $y;
        _p
    }};
}

// ============================================================================
// 1. Metadata, Dirty-Field Detection & Pure Helpers (100% Backward Compatible)
// ============================================================================

/// Compile-time application version badge (e.g. `"v0.3.1"`), synced directly from `Cargo.toml`.
const APP_VERSION_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// Complete descriptor list for all 13 SwiftPin / PixPin Settings tabs (Simplified Chinese).
pub const SETTINGS_TABS: [SettingsTabInfo; 13] = [
    SettingsTabInfo {
        id: SettingsTabId::System,
        key: "system",
        title: "系统",
        title_zh: "系统",
        section_count: 8,
    },
    SettingsTabInfo {
        id: SettingsTabId::Appearance,
        key: "appearance",
        title: "外观",
        title_zh: "外观",
        section_count: 2,
    },
    SettingsTabInfo {
        id: SettingsTabId::Screenshot,
        key: "screenshot",
        title: "截图",
        title_zh: "截图",
        section_count: 5,
    },
    SettingsTabInfo {
        id: SettingsTabId::Pin,
        key: "pin",
        title: "贴图",
        title_zh: "贴图",
        section_count: 4,
    },
    SettingsTabInfo {
        id: SettingsTabId::Annotation,
        key: "annotation",
        title: "标注",
        title_zh: "标注",
        section_count: 11,
    },
    SettingsTabInfo {
        id: SettingsTabId::Save,
        key: "save",
        title: "保存",
        title_zh: "保存",
        section_count: 5,
    },
    SettingsTabInfo {
        id: SettingsTabId::PinMouse,
        key: "pin_mouse",
        title: "鼠标",
        title_zh: "鼠标",
        section_count: 4,
    },
    SettingsTabInfo {
        id: SettingsTabId::GlobalMouse,
        key: "global_mouse",
        title: "全局鼠标",
        title_zh: "全局鼠标",
        section_count: 3,
    },
    SettingsTabInfo {
        id: SettingsTabId::ShortcutsActions,
        key: "shortcuts_actions",
        title: "快捷键 / 动作",
        title_zh: "快捷键 / 动作",
        section_count: 3,
    },
    SettingsTabInfo {
        id: SettingsTabId::BuiltInShortcuts,
        key: "builtin_shortcuts",
        title: "内置快捷键",
        title_zh: "内置快捷键",
        section_count: 8,
    },
    SettingsTabInfo {
        id: SettingsTabId::ScriptReference,
        key: "script_reference",
        title: "脚本",
        title_zh: "脚本",
        section_count: 6,
    },
    SettingsTabInfo {
        id: SettingsTabId::ExportImportSync,
        key: "export_import_sync",
        title: "导出 / 导入与同步",
        title_zh: "导出 / 导入与同步",
        section_count: 3,
    },
    SettingsTabInfo {
        id: SettingsTabId::Performance,
        key: "performance",
        title: "性能与关于",
        title_zh: "性能与关于",
        section_count: 4,
    },
];

/// Returns metadata for all 13 Settings pages.
pub fn settings_tabs() -> &'static [SettingsTabInfo] {
    &SETTINGS_TABS
}

/// Returns a sorted list of dot-path keys in `config` whose values differ from `AppConfig::default()`.
/// Volatile sync timestamps (`sync.last_sync_ms`, `sync.key_updated_at_ms`) are excluded.
pub fn modified_config_keys(config: &AppConfig) -> Vec<String> {
    let Ok(cur) = serde_json::to_value(config) else {
        return Vec::new();
    };
    let Ok(def) = serde_json::to_value(AppConfig::default()) else {
        return Vec::new();
    };
    let mut dirty = BTreeSet::new();
    collect_dirty_paths("", &cur, &def, &mut dirty);
    dirty.into_iter().collect()
}

fn collect_dirty_paths(
    prefix: &str,
    cur: &JsonValue,
    def: &JsonValue,
    out: &mut BTreeSet<String>,
) {
    if prefix == "sync.last_sync_ms" || prefix == "sync.key_updated_at_ms" {
        return;
    }
    if cur == def {
        return;
    }
    match (cur, def) {
        (JsonValue::Object(cm), JsonValue::Object(dm)) => {
            for (k, cv) in cm {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                if let Some(dv) = dm.get(k) {
                    collect_dirty_paths(&next, cv, dv, out);
                } else {
                    out.insert(next);
                }
            }
            for k in dm.keys() {
                if !cm.contains_key(k) {
                    let next = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    out.insert(next);
                }
            }
        }
        _ => {
            if !prefix.is_empty() {
                out.insert(prefix.to_string());
            }
        }
    }
}

/// Returns `true` when `key_path` (or any child setting under it) differs from `AppConfig::default()`
/// AND the user has NOT disabled bolding modified settings (`config.sync.bold_non_default_items`).
pub fn should_bold_setting_key(config: &AppConfig, key_path: &str) -> bool {
    if !config.sync.bold_non_default_items {
        return false;
    }
    let dirty = modified_config_keys(config);
    let prefix_dot = format!("{key_path}.");
    dirty
        .iter()
        .any(|k| k == key_path || k.starts_with(&prefix_dot))
}

fn collect_dirty_paths_into(
    prefix: &str,
    cur: &JsonValue,
    def: &JsonValue,
    out: &mut HashSet<String>,
) {
    if prefix == "sync.last_sync_ms" || prefix == "sync.key_updated_at_ms" {
        return;
    }
    if cur == def {
        return;
    }
    match (cur, def) {
        (JsonValue::Object(cm), JsonValue::Object(dm)) => {
            for (k, cv) in cm {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                if let Some(dv) = dm.get(k) {
                    collect_dirty_paths_into(&next, cv, dv, out);
                } else {
                    out.insert(next);
                }
            }
            for k in dm.keys() {
                if !cm.contains_key(k) {
                    let next = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    out.insert(next);
                }
            }
        }
        _ => {
            if !prefix.is_empty() {
                out.insert(prefix.to_string());
            }
        }
    }
}

fn is_dirty_key_in_set(dirty: &HashSet<String>, bold_enabled: bool, key_path: &str) -> bool {
    if !bold_enabled || key_path.is_empty() || dirty.is_empty() {
        return false;
    }
    if dirty.contains(key_path) {
        return true;
    }
    dirty.iter().any(|k| {
        k.len() > key_path.len()
            && k.starts_with(key_path)
            && k.as_bytes()[key_path.len()] == b'.'
    })
}

fn tab_has_dirty_keys(dirty: &HashSet<String>, tab: SettingsTabId) -> bool {
    if dirty.is_empty() {
        return false;
    }
    let prefix = match tab {
        SettingsTabId::System => "system.",
        SettingsTabId::Appearance => "appearance.",
        SettingsTabId::Screenshot => "screenshot.",
        SettingsTabId::Pin => "pin.",
        SettingsTabId::Annotation => "annotation.",
        SettingsTabId::Save => "save.",
        SettingsTabId::PinMouse => "pin_mouse.",
        SettingsTabId::GlobalMouse => "global_mouse.",
        SettingsTabId::ShortcutsActions => "shortcuts.",
        SettingsTabId::BuiltInShortcuts => "builtin_shortcuts.",
        SettingsTabId::ScriptReference => return false,
        SettingsTabId::ExportImportSync => "sync.",
        SettingsTabId::Performance => "performance.",
    };
    dirty.iter().any(|k| k.starts_with(prefix))
}

/// Restore only the specified Settings tab to factory defaults.
pub fn restore_page_defaults(config: &mut AppConfig, tab: SettingsTabId) {
    match tab {
        SettingsTabId::System => config.system = SystemSettings::default(),
        SettingsTabId::Appearance => config.appearance = AppearanceSettings::default(),
        SettingsTabId::Screenshot => config.screenshot = ScreenshotSettings::default(),
        SettingsTabId::Pin => config.pin = PinSettings::default(),
        SettingsTabId::Annotation => config.annotation = AnnotationSettings::default(),
        SettingsTabId::Save => config.save = SaveSettings::default(),
        SettingsTabId::PinMouse => config.pin_mouse = PinMouseBindings::default(),
        SettingsTabId::GlobalMouse => config.global_mouse = GlobalMouseSettings::default(),
        SettingsTabId::ShortcutsActions => config.shortcuts = ShortcutsAndActionsSettings::default(),
        SettingsTabId::BuiltInShortcuts => {
            config.builtin_shortcuts = BuiltInShortcutsConfig::default()
        }
        SettingsTabId::ScriptReference => {}
        SettingsTabId::ExportImportSync => config.sync = SyncSettings::default(),
        SettingsTabId::Performance => config.performance = PerformanceSettings::default(),
    }
}

/// Restore ALL 13 Settings pages to factory defaults.
pub fn restore_all_defaults(config: &mut AppConfig) {
    *config = AppConfig::default();
}

/// Format a [`MouseChord`] into canonical ASCII text (e.g. `"Ctrl+Wheel"`, `"Win+LeftDrag"`, `"None"`).
pub fn format_mouse_chord(chord: MouseChord) -> String {
    if chord.trigger == MouseTrigger::None {
        return "None".into();
    }
    let mut parts = Vec::new();
    if chord.modifiers.ctrl {
        parts.push("Ctrl");
    }
    if chord.modifiers.shift {
        parts.push("Shift");
    }
    if chord.modifiers.alt {
        parts.push("Alt");
    }
    if chord.modifiers.win {
        parts.push("Win");
    }
    let trig = match chord.trigger {
        MouseTrigger::None => "None",
        MouseTrigger::Wheel => "Wheel",
        MouseTrigger::LeftClick => "LeftClick",
        MouseTrigger::LeftDoubleClick => "LeftDoubleClick",
        MouseTrigger::LeftDrag => "LeftDrag",
        MouseTrigger::RightClick => "RightClick",
        MouseTrigger::RightDoubleClick => "RightDoubleClick",
        MouseTrigger::RightDrag => "RightDrag",
        MouseTrigger::MiddleClick => "MiddleClick",
        MouseTrigger::MiddleDoubleClick => "MiddleDoubleClick",
        MouseTrigger::MiddleDrag => "MiddleDrag",
        MouseTrigger::X1Click => "X1Click",
        MouseTrigger::X1Drag => "X1Drag",
        MouseTrigger::X2Click => "X2Click",
        MouseTrigger::X2Drag => "X2Drag",
    };
    parts.push(trig);
    parts.join("+")
}

/// Format a [`MouseChord`] into idiomatic Simplified Chinese UI text (e.g. `"Win+左键拖动"`, `"无"`).
pub fn format_mouse_chord_zh(chord: MouseChord) -> String {
    if chord.trigger == MouseTrigger::None {
        return "无".into();
    }
    let mut parts = Vec::new();
    if chord.modifiers.ctrl {
        parts.push("Ctrl");
    }
    if chord.modifiers.shift {
        parts.push("Shift");
    }
    if chord.modifiers.alt {
        parts.push("Alt");
    }
    if chord.modifiers.win {
        parts.push("Win");
    }
    let trig = match chord.trigger {
        MouseTrigger::None => "无",
        MouseTrigger::Wheel => "滚轮",
        MouseTrigger::LeftClick => "左键单击",
        MouseTrigger::LeftDoubleClick => "左键双击",
        MouseTrigger::LeftDrag => "左键拖动",
        MouseTrigger::RightClick => "右键单击",
        MouseTrigger::RightDoubleClick => "右键双击",
        MouseTrigger::RightDrag => "右键拖动",
        MouseTrigger::MiddleClick => "中键单击",
        MouseTrigger::MiddleDoubleClick => "中键双击",
        MouseTrigger::MiddleDrag => "中键拖动",
        MouseTrigger::X1Click => "侧键1单击",
        MouseTrigger::X1Drag => "侧键1拖动",
        MouseTrigger::X2Click => "侧键2单击",
        MouseTrigger::X2Drag => "侧键2拖动",
    };
    parts.push(trig);
    parts.join("+")
}

/// Parse a mouse chord string (supports both Chinese e.g. `"Win+左键拖动"`, `"无"` and English `"Win+LeftDrag"`, `"None"`).
pub fn parse_mouse_chord(text: &str) -> MouseChord {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") || trimmed == "无" {
        return MouseChord::NONE;
    }
    let mut mods = ModifierKeys::default();
    let mut trigger = MouseTrigger::None;
    for part in trimmed.split('+').map(str::trim) {
        if part.eq_ignore_ascii_case("ctrl") {
            mods.ctrl = true;
        } else if part.eq_ignore_ascii_case("shift") {
            mods.shift = true;
        } else if part.eq_ignore_ascii_case("alt") {
            mods.alt = true;
        } else if part.eq_ignore_ascii_case("win") {
            mods.win = true;
        } else {
            if trigger != MouseTrigger::None {
                return MouseChord::NONE;
            }
            trigger = match part.to_ascii_lowercase().as_str() {
                "wheel" | "滚轮" => MouseTrigger::Wheel,
                "leftclick" | "左键单击" => MouseTrigger::LeftClick,
                "leftdoubleclick" | "leftdblclick" | "左键双击" => MouseTrigger::LeftDoubleClick,
                "leftdrag" | "左键拖动" => MouseTrigger::LeftDrag,
                "rightclick" | "右键单击" => MouseTrigger::RightClick,
                "rightdoubleclick" | "rightdblclick" | "右键双击" => {
                    MouseTrigger::RightDoubleClick
                }
                "rightdrag" | "右键拖动" => MouseTrigger::RightDrag,
                "middleclick" | "中键单击" => MouseTrigger::MiddleClick,
                "middledoubleclick" | "中键双击" => MouseTrigger::MiddleDoubleClick,
                "middledrag" | "中键拖动" => MouseTrigger::MiddleDrag,
                "x1click" | "侧键1单击" => MouseTrigger::X1Click,
                "x1drag" | "侧键1拖动" => MouseTrigger::X1Drag,
                "x2click" | "侧键2单击" => MouseTrigger::X2Click,
                "x2drag" | "侧键2拖动" => MouseTrigger::X2Drag,
                _ => return MouseChord::NONE,
            };
        }
    }
    MouseChord {
        modifiers: mods,
        trigger,
    }
}

/// All 18 Pin Mouse bindings for Settings Tab 7 (`settings/mouse`).
pub fn pin_mouse_binding_rows(b: &PinMouseBindings) -> Vec<(&'static str, &'static str, MouseChord)> {
    vec![
        ("pin_mouse.zoom", "缩放", b.zoom),
        ("pin_mouse.fine_zoom", "精细缩放", b.fine_zoom),
        ("pin_mouse.adjust_opacity", "调整透明度", b.adjust_opacity),
        ("pin_mouse.reset_zoom_opacity", "重置缩放与透明度", b.reset_zoom_opacity),
        ("pin_mouse.close_pin", "关闭贴图", b.close_pin),
        ("pin_mouse.copy_and_close", "复制内容并关闭", b.copy_and_close),
        ("pin_mouse.destroy_pin", "销毁贴图", b.destroy_pin),
        ("pin_mouse.copy_content", "复制内容", b.copy_content),
        ("pin_mouse.copy_text", "复制识别文本", b.copy_text),
        ("pin_mouse.select_thumbnail_roi", "选择缩略图区域", b.select_thumbnail_roi),
        ("pin_mouse.toggle_thumbnail", "切换缩略图模式", b.toggle_thumbnail),
        ("pin_mouse.pan_thumbnail", "移动缩略图内容", b.pan_thumbnail),
        ("pin_mouse.open_context_menu", "打开右键菜单", b.open_context_menu),
        ("pin_mouse.toggle_annotation_toolbar", "切换标注工具栏", b.toggle_annotation_toolbar),
        ("pin_mouse.move_or_resize", "移动 / 调整贴图大小", b.move_or_resize),
        ("pin_mouse.move_ignoring_text", "忽略文本移动贴图", b.move_ignoring_text),
        ("pin_mouse.drag_out_content", "拖出贴图内容", b.drag_out_content),
        ("pin_mouse.multi_select", "多选贴图", b.multi_select),
    ]
}

/// Detects duplicate non-`None` chords across the 18 Pin Mouse bindings.
pub fn detect_pin_mouse_conflicts(b: &PinMouseBindings) -> Vec<(String, String)> {
    let rows = pin_mouse_binding_rows(b);
    let mut conflicts = Vec::new();
    for i in 0..rows.len() {
        if rows[i].2.trigger == MouseTrigger::None {
            continue;
        }
        for j in (i + 1)..rows.len() {
            if rows[i].2 == rows[j].2 {
                conflicts.push((rows[i].1.to_string(), rows[j].1.to_string()));
            }
        }
    }
    conflicts
}

/// All 10 global mouse drag gestures for Settings Tab 8.
pub fn global_mouse_gesture_rows(
    g: &GlobalMouseSettings,
) -> Vec<(&'static str, &'static str, MouseChord)> {
    vec![
        ("global_mouse.capture_and_pin", "截图并贴图", g.capture_and_pin),
        ("global_mouse.capture_and_copy", "截图并复制", g.capture_and_copy),
        ("global_mouse.capture_and_copy_text", "截图并复制文本", g.capture_and_copy_text),
        ("global_mouse.capture_and_quick_save", "截图并快速保存", g.capture_and_quick_save),
        ("global_mouse.capture_and_translate", "截图并翻译", g.capture_and_translate),
        ("global_mouse.capture_and_edit", "截图并编辑", g.capture_and_edit),
        ("global_mouse.capture_and_save", "截图并保存", g.capture_and_save),
        ("global_mouse.capture_long_shot", "长截图", g.capture_long_shot),
        ("global_mouse.capture_gif", "录屏 / GIF 截图", g.capture_gif),
        ("global_mouse.capture_formula", "公式识别", g.capture_formula),
    ]
}

/// All 8 Built-in Shortcut groups for Settings Tab 10 (`settings/built-in-shortcuts`).
pub fn builtin_shortcut_pages(
    cfg: &BuiltInShortcutsConfig,
) -> Vec<(&'static str, &BTreeMap<String, String>)> {
    vec![
        ("1. 截图与贴图共用", &cfg.shared),
        ("2. 截图", &cfg.screenshot),
        ("3. 长截图", &cfg.long_shot),
        ("4. 贴图窗口", &cfg.pin_window),
        ("5. 图像贴图", &cfg.image_pin),
        ("6. 动态贴图 (GIF/WebP)", &cfg.dynamic_pin),
        ("7. 文本贴图", &cfg.text_pin),
        ("8. 窗口贴图", &cfg.live_window_pin),
    ]
}

pub(crate) const SCRIPT_EXAMPLES: [(&str, &str, &str); 3] = [
    (
        "复制当前窗口",
        "截取当前前台窗口的画面并复制，适合直接粘贴到聊天或文档。",
        "swiftpin.directScreenShotSpRect(PixConst.SpRectActiveWindow, ShotAction.Copy);",
    ),
    (
        "延时 3 秒截图",
        "先打开菜单或移到想截的位置。倒计时结束后，拖动鼠标框选。",
        "swiftpin.delayScreenShotWithTips(3);",
    ),
    (
        "框选并贴图",
        "框选后按 Enter 或双击选区，截图就会悬浮在桌面上。",
        "swiftpin.screenShotAndPin();",
    ),
];

const SCRIPT_HINT: &str = "「运行一次」会立即执行当前代码。点击「应用」保存更改。";

/// Reference for the built-in scripting engine.
pub fn script_api_reference_text() -> &'static str {
    concat!(
        "Pip 点影 · JavaScript 脚本速查\n",
        "命令行入口：swiftpin.exe -r \"<JS 代码>\"  或  swiftpin.exe -f \"<脚本路径.js>\"\n",
        "========================================================================\n",
        "全局对象：`pixpin.*` 与 `swiftpin.*`（接口完全一致）、`PixConst.*`、`ShotAction.*`\n",
        "语法支持：var/let/const、闭包、箭头函数、模板字符串、try/catch、??、?:、\n",
        "          for..of、for..in、Math、Date、JSON.parse/stringify、数组与字符串常用方法。\n",
        "建议用立即执行函数 (() => { ... })(); 隔离变量作用域，避免跨调用污染。\n\n",
        "【特殊区域常量 PixConst（共 5 项）】\n",
        "  PixConst.SpRectScreenUnderMouse  鼠标所在显示器区域\n",
        "  PixConst.SpRectAllScreen         全部显示器联合桌面区域\n",
        "  PixConst.SpRectWindowUnderMouse  鼠标指针下方窗口区域\n",
        "  PixConst.SpRectActiveWindow      当前前台活动窗口区域\n",
        "  PixConst.SpRectLastShotRect      上次截图选区\n\n",
        "【截图后动作常量 ShotAction】\n",
        "  Edit（编辑）, Copy（复制）, Pin（贴图）, Save（保存）, QuickSave（快速保存）,\n",
        "  CopyOcrText（复制识别文字）, Translate（翻译）, OcrTable（表格识别）,\n",
        "  OcrDocument（文档识别）, LatexRecognition（公式识别）, LongShot（长截图）,\n",
        "  GifShot（录屏）, WinRoi（窗口贴图）, Print（打印）, CopyQRCodeText（二维码）,\n",
        "  ImageEdit（图像编辑）, Close（关闭）\n\n",
        "【区域构造与截图接口】\n",
        "  pixpin.genRect(x, y, w, h)              构造物理像素矩形\n",
        "  pixpin.genRectUnderCursor(w, h)         以鼠标为中心构造矩形\n",
        "  pixpin.getSpRect(PixConst.*)            获取特殊区域矩形\n",
        "  pixpin.screenShot(action)               启动交互截图并执行后续动作\n",
        "  pixpin.screenShotAndEdit() / screenShotAndCopy() / screenShotAndPin()\n",
        "  pixpin.screenShotAndCopyOcr() / openCustomScreenShot()\n",
        "  pixpin.setScreenShotRect(x,y,w,h)       预设截图选区\n",
        "  pixpin.setScreenShotRectRadius(ratio)   设置选区宽高比\n",
        "  pixpin.switchScreenshotMode()           切换截图模式\n",
        "  pixpin.directScreenShot(rect, action)   免交互直接截取指定矩形\n",
        "  pixpin.directScreenShotSpRect(sp, act)  免交互直接截取特殊区域\n",
        "  pixpin.directScreenShotAndSaveTo(rect, filePath) 直接截图保存至路径\n\n",
        "【延时截图 / 长截图 / 录屏】\n",
        "  pixpin.delayScreenShot(sec, hasPos, x, y, hasSize, w, h, radius, ratio)\n",
        "  pixpin.delayScreenShotWithTips(sec[, rect])\n",
        "  pixpin.longScreenShot(rect) | openLongScreenShot(x,y,w,h) | hasLongShotWidget()\n",
        "  pixpin.gifScreenShot(rect)  | openGifScreenShot(x,y,w,h)  | gifShotPause()\n\n",
        "【贴图管理】\n",
        "  pixpin.pinFromClipBoard() | pinFromFiles(files) | pinSelectedFile()\n",
        "  pixpin.restoreLastClosedPin() | closeAllPin() | destoryAllPin() | destroyAllPin()\n",
        "  pixpin.hideOrShowAllPin() | isAllPinHide() | hideOrShowPinsExceptSelected()\n",
        "  pixpin.switchPinGroup() | trigMousePenetration()\n",
        "  pixpin.setAllPinToRoiMode() | unsetAllPinToRoiMode()\n",
        "  pixpin.saveAllPinImageTo(folder) | saveAllPinImageWithDialog()\n\n",
        "【系统与窗口控制】\n",
        "  pixpin.translateClipboard() | disableShortcuts(bool) | isDisableShortcuts()\n",
        "  pixpin.moveCursorBy(dx, dy) | toggleWindowTopmostUnderMouse()\n",
        "  pixpin.openConfigurationWindow() | openDoc()\n",
        "  pixpin.runSystem(cmd) | runSystemSync(cmd) -> { code, output, error } | quit()\n\n",
        "【常用示例】\n",
        "  // 示例 1：一键截取当前活动窗口并自动快速保存\n",
        "  pixpin.directScreenShotSpRect(PixConst.SpRectActiveWindow, ShotAction.QuickSave);\n\n",
        "  // 示例 2：倒计时 3 秒后框选截图\n",
        "  swiftpin.delayScreenShotWithTips(3);\n\n",
        "  // 示例 3：将鼠标下方任意第三方窗口切换置顶\n",
        "  pixpin.toggleWindowTopmostUnderMouse();\n"
    )
}

/// Maps translation language codes from `SUPPORTED_TRANSLATION_LANGUAGES` to official PixPin Chinese names.
pub fn translation_lang_label_zh(code: &str) -> &'static str {
    match code {
        "auto" => "跟随软件语言",
        "zh-Hans" => "简体中文",
        "zh-Hant" => "繁体中文",
        "en" => "英语",
        "ja" => "日语",
        "ko" => "韩语",
        "fr" => "法语",
        "de" => "德语",
        "es" => "西班牙语",
        "pt" => "葡萄牙语",
        "id" => "印度尼西亚语",
        "ms" => "马来语",
        "it" => "意大利语",
        "ru" => "俄语",
        "th" => "泰语",
        "vi" => "越南语",
        "ar" => "阿拉伯语",
        "tr" => "土耳其语",
        _ => "跟随软件语言",
    }
}

fn localize_action_display_name<'a>(action: &'a ActionShortcutEntry) -> &'a str {
    if action.builtin && action.id == "capture_prtsc" && action.name == "快速截图 (PrtSc)"
        && action.hotkey.as_deref() != Some("PrtSc")
    {
        return "快速截图";
    }
    if !action.builtin || (!action.name.is_empty() && !action.name.is_ascii()) {
        return &action.name;
    }
    match action.id.as_str() {
        "screenshot" => "截图",
        "capture_prtsc" => "快速截图 (PrtSc)",
        "custom_delay_shot" => "自定义 / 延时截图",
        "shot_and_copy" => "截图并复制",
        "toggle_record" => "开始 / 停止录屏",
        "pause_record" => "暂停 / 继续录屏",
        "pin_clipboard" => "贴图",
        "restore_pin" => "恢复上次关闭的贴图",
        "switch_pin_group" => "切换贴图分组",
        "close_all_pins" => "关闭所有贴图",
        "toggle_hide_all_pins" => "隐藏 / 显示所有贴图",
        "toggle_hide_other_pins" => "隐藏 / 显示选中以外贴图",
        "pin_selected_file" => "贴图当前选中文件",
        "toggle_click_through" => "开启 / 关闭鼠标穿透",
        "disable_hotkeys" => "禁用其他快捷键",
        _ => &action.name,
    }
}

/// Formats a captured physical key press (including `VK_SNAPSHOT` / `PrtSc` and `Win+Shift+S`)
/// into SwiftPin's canonical shortcut string. Returns `None` for pure modifier presses.
pub fn format_recorded_hotkey(
    vk: u16,
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
    is_numpad: bool,
) -> Option<String> {
    if matches!(
        vk,
        0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5
    ) {
        return None;
    }
    let formatted = BuiltInShortcutsConfig::format_chord(KeyChord {
        vk,
        ctrl,
        shift,
        alt,
        win,
        is_numpad,
    });
    if BuiltInShortcutsConfig::parse_chord(&formatted).is_some() {
        Some(formatted)
    } else {
        None
    }
}

/// Checks whether `candidate` conflicts with any OTHER global action in `actions`.
pub fn find_action_hotkey_conflict(
    actions: &[ActionShortcutEntry],
    active_idx: usize,
    candidate: &str,
) -> Option<String> {
    let target = crate::hotkeys::parse_hotkey(candidate)?;
    for (idx, action) in actions.iter().enumerate() {
        if idx == active_idx {
            continue;
        }
        if let Some(ref existing) = action.hotkey
            && crate::hotkeys::parse_hotkey(existing) == Some(target)
        {
            return Some(localize_action_display_name(action).to_string());
        }
    }
    None
}

/// Checks whether `candidate` conflicts with any OTHER entry in a built-in shortcut group map.
pub fn find_builtin_shortcut_conflict(
    map: &BTreeMap<String, String>,
    active_key: &str,
    candidate: &str,
) -> Option<String> {
    let target = BuiltInShortcutsConfig::parse_chord(candidate)?;
    for (k, v) in map {
        if k == active_key {
            continue;
        }
        if BuiltInShortcutsConfig::parse_chord(v) == Some(target) {
            return Some(builtin_shortcut_label_zh(k).to_string());
        }
    }
    None
}

/// Replaces the directory prefix of a save path template while keeping its filename pattern intact.
pub fn replace_template_directory(template: &str, new_dir: &Path) -> String {
    let trimmed = template.trim();
    let filename = trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty() && (s.contains('.') || s.contains('$')))
        .unwrap_or("SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png");
    new_dir.join(filename).to_string_lossy().into_owned()
}

/// Resolves a template or directory path into a concrete folder path suitable for opening in Explorer.
pub fn resolve_template_folder_for_open(template: &str) -> PathBuf {
    let ctx = TemplateContext::default();
    let expanded = expand_filename_template(template.trim(), &ctx);
    let path = PathBuf::from(expanded.trim());
    if path.is_dir() {
        return path;
    }
    if let Some(ext) = path.extension()
        && !ext.is_empty()
        && let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        return parent.to_path_buf();
    }
    if path.as_os_str().is_empty() {
        if !ctx.my_documents.is_empty() {
            PathBuf::from(ctx.my_documents)
        } else {
            PathBuf::from(".")
        }
    } else {
        path
    }
}

/// Builds live status text for Tab 7 (18 Pin Mouse bindings), checking duplicates & bare LeftClick.
pub fn validate_pin_mouse_status(b: &PinMouseBindings) -> String {
    let conflicts = detect_pin_mouse_conflicts(b);
    let bare_left_click: Vec<&str> = pin_mouse_binding_rows(b)
        .into_iter()
        .filter(|(_, _, ch)| {
            ch.trigger == MouseTrigger::LeftClick
                && !ch.modifiers.ctrl
                && !ch.modifiers.shift
                && !ch.modifiers.alt
                && !ch.modifiers.win
        })
        .map(|(_, title, _)| title)
        .collect();

    let mut msgs = Vec::new();
    if !conflicts.is_empty() {
        msgs.push(format!(
            "检测到冲突：{}",
            conflicts
                .iter()
                .map(|(a, b)| format!("{a} 与 {b}"))
                .collect::<Vec<_>>()
                .join("，")
        ));
    }
    if !bare_left_click.is_empty() {
        msgs.push(format!(
            "不支持无修饰左键单击（请加修饰键或更换触发方式）：{}",
            bare_left_click.join("、")
        ));
    }
    if msgs.is_empty() {
        "无鼠标绑定冲突 ✓  格式示例：滚轮 / Alt+滚轮 / Ctrl+左键拖动 / Shift+右键单击 / 无".into()
    } else {
        msgs.join("  |  ")
    }
}

fn validate_global_gestures(g: &GlobalMouseSettings) -> Result<usize, String> {
    let rows = global_mouse_gesture_rows(g);
    let mut count = 0;
    for (i, &(_, label, ch)) in rows.iter().enumerate() {
        if ch.trigger == MouseTrigger::None {
            continue;
        }
        if !is_drag_trigger(ch.trigger) {
            return Err(format!("「{label}」请选择鼠标拖动，支持左键、中键、右键或侧键。"));
        }
        if ch.modifiers == ModifierKeys::default() {
            return Err(format!("全局手势必须包含修饰键，请为「{label}」选择 Win、Ctrl、Alt 或 Shift。"));
        }
        if let Some((_, other, _)) = rows[..i].iter().find(|row| row.2 == ch) {
            return Err(format!("「{label}」与「{other}」的手势重复，请更换其中一个。"));
        }
        count += 1;
    }
    Ok(count)
}

pub fn validate_global_mouse_status(g: &GlobalMouseSettings) -> String {
    match validate_global_gestures(g) {
        Err(problem) => problem,
        Ok(0) => "尚未绑定手势。".into(),
        Ok(count) => format!("已配置 {count} 项手势。"),
    }
}

fn builtin_shortcut_label_zh(key: &str) -> &str {
    match key {
        "close" => "关闭",
        "copy" => "复制",
        "save" => "保存",
        "quick_save" => "快速保存",
        "print" => "打印",
        "ocr" => "文字识别 (OCR)",
        "translate" => "AI 翻译",
        "doc_ocr" => "文档识别",
        "table_ocr" => "表格识别",
        "formula_ocr" => "公式识别",
        "undo" => "撤销",
        "redo" => "重做",
        "clear_annotations" => "清空全部标注",
        "toggle_secondary_edit" => "开关二次编辑",
        "tool_geometry" => "标注：几何图形",
        "tool_polyline" => "标注：折线",
        "tool_arrow" => "标注：箭头",
        "tool_serial" => "标注：序号",
        "tool_pencil" => "标注：铅笔",
        "tool_highlighter" => "标注：荧光笔",
        "tool_mosaic" => "标注：马赛克",
        "tool_auto_mosaic" => "标注：自动马赛克",
        "tool_text" => "标注：文本",
        "tool_eraser" => "标注：橡皮擦",
        "tool_spotlight" => "标注：聚光灯",
        "tool_magnifier" => "标注：放大镜",
        "tool_watermark" => "标注：水印",
        "pick_color" => "取色",
        "copy_coords" => "复制坐标",
        "cycle_color_format" => "切换取色格式",
        "wheel_up" => "模拟鼠标滚轮向上",
        "wheel_down" => "模拟鼠标滚轮向下",
        "select_screen_or_all" => "选中当前屏 / 全部屏幕",
        "toggle_ui_detect" => "切换仅窗口 / 检测元素",
        "cycle_capture_mode" => "切换截图模式",
        "prev_region" => "上一个历史选区",
        "next_region" => "下一个历史选区",
        "prev_history" => "上一条历史截图",
        "next_history" => "下一条历史截图",
        "pin" => "贴图",
        "copy_enter" => "确认并复制",
        "toggle_cursor" => "显示 / 隐藏鼠标光标",
        "toggle_qr" => "开关二维码识别",
        "toggle_toolbar" => "临时隐藏 / 显示工具栏",
        "toggle_hints" => "显示 / 隐藏快捷键提示",
        "toggle_coord_mode" => "切换绝对 / 相对坐标",
        "refresh_frame" => "刷新截图画面",
        "long_shot" => "长截图",
        "record" => "录屏 / GIF",
        "pause_record" => "暂停 / 继续录屏",
        "live_window_pin" => "窗口实时贴图",
        "open_stitch" => "打开拼图窗口",
        "toggle_auto_scroll" => "开启 / 关闭自动滚动",
        "trim_before" => "裁剪当前画面之前内容",
        "trim_after" => "裁剪当前画面之后内容",
        "start_stop" => "开始 / 停止拼接",
        "edit" => "进入编辑界面",
        "destroy" => "销毁贴图",
        "toggle_lock" => "锁定 / 解锁贴图",
        "paste_replace" => "粘贴替换贴图内容",
        "toggle_topmost" => "始终置顶开关",
        "toggle_annotate" => "打开 / 关闭标注工具栏",
        "toggle_shadow" => "切换窗口阴影",
        "open_settings" => "打开设置窗口",
        "copy_plain_text" => "复制纯文本",
        "copy_html" => "复制 HTML 富文本",
        "toggle_thumbnail" => "切换缩略图模式",
        "set_title" => "设置贴图标题",
        "toggle_hide_annotations" => "临时隐藏标注",
        "move_to_group" => "移至贴图分组",
        "hide_others" => "隐藏 / 显示其他贴图",
        "hide_selected" => "隐藏选中贴图",
        "cycle_focus" => "循环切换焦点贴图",
        "select_all_ocr" => "全选识别文本",
        "rotate_cw" => "顺时针旋转 90°",
        "rotate_ccw" => "逆时针旋转 90°",
        "flip_h" => "水平翻转",
        "flip_v" => "垂直翻转",
        "grayscale" => "灰度化",
        "invert" => "反色",
        "brightness_up" => "增加亮度 (+10%)",
        "brightness_down" => "降低亮度 (-10%)",
        "opacity_up" => "提高不透明度 (+10%)",
        "opacity_down" => "降低不透明度 (-10%)",
        "reset_transform" => "重置图像处理",
        "toggle_ocr_select" => "开关图片选字模式",
        "scan_qr" => "识别图片二维码",
        "play_pause" => "播放 / 暂停",
        "next_frame" => "下一帧",
        "prev_frame" => "上一帧",
        "speed_up" => "加快播放倍速",
        "speed_down" => "减慢播放倍速",
        "reset_speed" => "重置 1.0x 倍速",
        "toggle_text_select" => "开关文本选择模式",
        "toggle_ignore_html" => "忽略格式切换纯文本",
        "select_all" => "全选文本",
        "freeze_to_image" => "转换为静态图片贴图",
        other => other,
    }
}

fn resolve_ui_font_family(font_family: &str) -> &str {
    let trimmed = font_family.trim();
    if trimmed.is_empty() {
        "Microsoft YaHei UI"
    } else {
        trimmed
    }
}

fn builtin_map_mut(
    cfg: &mut BuiltInShortcutsConfig,
    tab_idx: usize,
) -> Option<&mut BTreeMap<String, String>> {
    match tab_idx {
        0 => Some(&mut cfg.shared),
        1 => Some(&mut cfg.screenshot),
        2 => Some(&mut cfg.long_shot),
        3 => Some(&mut cfg.pin_window),
        4 => Some(&mut cfg.image_pin),
        5 => Some(&mut cfg.dynamic_pin),
        6 => Some(&mut cfg.text_pin),
        7 => Some(&mut cfg.live_window_pin),
        _ => None,
    }
}

fn format_rgba_hex(c: RgbaColor, include_alpha: bool) -> String {
    if include_alpha {
        format!("#{:02X}{:02X}{:02X}{:02X}", c.r, c.g, c.b, c.a)
    } else {
        format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
    }
}

#[cfg(test)]
fn parse_rgba_hex(s: &str, default_alpha: u8) -> Option<RgbaColor> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(RgbaColor::rgba(r, g, b, default_alpha))
    } else if hex.len() == 8 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
        Some(RgbaColor::rgba(r, g, b, a))
    } else {
        None
    }
}

fn tray_action_to_idx(a: TrayClickAction) -> usize {
    match a {
        TrayClickAction::Screenshot => 0,
        TrayClickAction::Pin => 1,
        TrayClickAction::ScreenshotAndPin => 2,
        TrayClickAction::OpenSettings => 3,
        TrayClickAction::ToggleDisableHotkeys => 4,
        TrayClickAction::ToggleHideAllPins => 5,
        TrayClickAction::None => 6,
    }
}

fn idx_to_tray_action(i: usize) -> TrayClickAction {
    match i {
        0 => TrayClickAction::Screenshot,
        1 => TrayClickAction::Pin,
        2 => TrayClickAction::ScreenshotAndPin,
        3 => TrayClickAction::OpenSettings,
        4 => TrayClickAction::ToggleDisableHotkeys,
        5 => TrayClickAction::ToggleHideAllPins,
        _ => TrayClickAction::None,
    }
}

fn shot_action_to_idx(a: ShotAction) -> usize {
    match a {
        ShotAction::Copy => 0,
        ShotAction::Pin => 1,
        ShotAction::Save => 2,
        ShotAction::QuickSave => 3,
        ShotAction::CopyOcrText => 4,
        ShotAction::Translate => 5,
        _ => 6,
    }
}

fn idx_to_shot_action(i: usize) -> ShotAction {
    match i {
        0 => ShotAction::Copy,
        1 => ShotAction::Pin,
        2 => ShotAction::Save,
        3 => ShotAction::QuickSave,
        4 => ShotAction::CopyOcrText,
        5 => ShotAction::Translate,
        _ => ShotAction::Close,
    }
}

fn size_tier_to_idx(s: SizeTier) -> usize {
    match s {
        SizeTier::Small => 0,
        SizeTier::Medium => 1,
        SizeTier::Large => 2,
    }
}

fn idx_to_size_tier(i: usize) -> SizeTier {
    match i {
        0 => SizeTier::Small,
        2 => SizeTier::Large,
        _ => SizeTier::Medium,
    }
}

fn export_fmt_to_idx(f: ExportFormat) -> usize {
    match f {
        ExportFormat::Png => 0,
        ExportFormat::Jpg => 1,
        ExportFormat::Bmp => 2,
        ExportFormat::Webp => 3,
        ExportFormat::Avif => 4,
        ExportFormat::Tiff => 5,
        ExportFormat::Svg => 6,
        ExportFormat::Pdf => 7,
    }
}

fn idx_to_export_fmt(i: usize) -> ExportFormat {
    match i {
        1 => ExportFormat::Jpg,
        2 => ExportFormat::Bmp,
        3 => ExportFormat::Webp,
        4 => ExportFormat::Avif,
        5 => ExportFormat::Tiff,
        6 => ExportFormat::Svg,
        7 => ExportFormat::Pdf,
        _ => ExportFormat::Png,
    }
}

fn apply_sync_backend_fields(
    backend: &mut CloudSyncBackend,
    endpoint: &str,
    user: &str,
    pass: &str,
    bucket: &str,
    region: &str,
) {
    match backend {
        CloudSyncBackend::SyncFolder { folder_path } => {
            *folder_path = endpoint.trim().to_string();
        }
        CloudSyncBackend::WebDav {
            url,
            username,
            password,
        } => {
            *url = endpoint.trim().to_string();
            *username = user.trim().to_string();
            *password = pass.to_string();
        }
        CloudSyncBackend::CustomHttp {
            endpoint: ep,
            bearer_token,
        } => {
            *ep = endpoint.trim().to_string();
            *bearer_token = pass.trim().to_string();
        }
        CloudSyncBackend::S3 {
            endpoint: ep,
            bucket: bk,
            region: rg,
            access_key,
            secret_key,
            ..
        } => {
            *ep = endpoint.trim().to_string();
            *bk = bucket.trim().to_string();
            let r = region.trim();
            if !r.is_empty() {
                *rg = r.to_string();
            }
            *access_key = user.trim().to_string();
            *secret_key = pass.trim().to_string();
        }
        CloudSyncBackend::Disabled => {}
    }
}

// ============================================================================
// 2. WinDeck "Liquid Glass" Color Token System & Category Badges
// ============================================================================

const DEFAULT_WIN_W: f32 = 1020.0;
const DEFAULT_WIN_H: f32 = 700.0;
const MIN_WIN_W: f32 = 820.0;
const MIN_WIN_H: f32 = 560.0;

const SHELL_PAD: f32 = 10.0;
const PANE_GAP: f32 = 10.0;
const PANE_RX: f32 = 15.0;
const SIDEBAR_W: f32 = 224.0;
const TOPBAR_H: f32 = 48.0;
const FOOTER_H: f32 = 40.0;
const BOTTOM_BAR_H: f32 = 56.0;
const CARD_RX: f32 = 16.0;
const CARD_PAD_X: f32 = 20.0;
const CANVAS_PAD_X: f32 = 24.0;
const CANVAS_PAD_Y: f32 = 20.0;
const CONTENT_MAX_W: f32 = 896.0;

static SESSION_DARK_TINT: AtomicU8 = AtomicU8::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DarkGlassTint {
    Dusk = 0,
    Titanium = 1,
    Warm = 2,
}

impl DarkGlassTint {
    fn load_session() -> Self {
        match SESSION_DARK_TINT.load(Ordering::Relaxed) {
            1 => Self::Titanium,
            2 => Self::Warm,
            _ => Self::Dusk,
        }
    }

    fn save_session(self) {
        SESSION_DARK_TINT.store(self as u8, Ordering::Relaxed);
    }

    fn from_idx(i: usize) -> Self {
        match i {
            1 => Self::Titanium,
            2 => Self::Warm,
            _ => Self::Dusk,
        }
    }

    fn to_idx(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy)]
struct GlassColor {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

impl GlassColor {
    const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 1.0)
    }

    fn from_rgba(c: RgbaColor) -> Self {
        Self {
            r: c.r as f32 / 255.0,
            g: c.g as f32 / 255.0,
            b: c.b as f32 / 255.0,
            a: c.a as f32 / 255.0,
        }
    }

    const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    const fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RadialGlowSpec {
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    color: GlassColor,
}

#[derive(Debug, Clone, Copy)]
struct GlassTheme {
    is_dark: bool,
    shell_base: [GlassColor; 3],
    shell_angle_155: bool,
    shell_glows: [RadialGlowSpec; 4],
    shell_acrylic_base: GlassColor,
    shell_acrylic_glow1: RadialGlowSpec,
    shell_acrylic_glow2: RadialGlowSpec,
    shell_rim_border: GlassColor,
    shell_rim_top: GlassColor,
    shell_rim_left: GlassColor,

    bg_solid: GlassColor,
    bg_surface: GlassColor,
    main_glass_bg: GlassColor,
    main_glass_border: GlassColor,
    main_glass_top_hl: GlassColor,

    sidebar_glass_top: GlassColor,
    sidebar_glass_bot: GlassColor,
    sidebar_glass_border: GlassColor,
    sidebar_top_hl: GlassColor,
    sidebar_left_hl: GlassColor,
    sidebar_hover_bg: GlassColor,
    sidebar_active_top: GlassColor,
    sidebar_active_bot: GlassColor,
    sidebar_active_border: GlassColor,
    sidebar_active_top_hl: GlassColor,
    sidebar_active_shadow: GlassColor,

    card_bg: GlassColor,
    card_sheen_top: GlassColor,
    card_border: GlassColor,
    card_section_border: GlassColor,
    card_border_strong: GlassColor,
    card_top_hl: GlassColor,
    card_shadow: GlassColor,
    panel_alt: GlassColor,
    row_hover: GlassColor,
    sub_tile: GlassColor,
    track: GlassColor,

    text_ink: GlassColor,
    text_muted: GlassColor,
    text_subtle: GlassColor,

    accent: GlassColor,
    accent_soft: GlassColor,
    accent_glow: GlassColor,
    btn_pri_top: GlassColor,
    btn_pri_bot: GlassColor,

    status_ok: GlassColor,
    status_warn: GlassColor,
    status_danger: GlassColor,

    toggle_off: GlassColor,
    toggle_on_green: GlassColor,
    toggle_on_blue: GlassColor,

    seg_bg: GlassColor,
    seg_active_bg: GlassColor,
    seg_active_top_hl: GlassColor,
    seg_active_shadow: GlassColor,

    logo_top: GlassColor,
    logo_bot: GlassColor,
    logo_ink: GlassColor,
    logo_ring: GlassColor,

    scroll_thumb: GlassColor,
    scroll_thumb_hover: GlassColor,

    kbd_bg: GlassColor,
    kbd_border: GlassColor,
    kbd_shadow: GlassColor,
    popover_bg: GlassColor,
}

impl GlassTheme {
    fn resolve(is_dark: bool, tint: DarkGlassTint) -> Self {
        if !is_dark {
            return Self {
                is_dark: false,
                shell_base: [
                    GlassColor::rgb(0xDC, 0xE6, 0xF2),
                    GlassColor::rgb(0xE8, 0xEC, 0xF3),
                    GlassColor::rgb(0xEF, 0xEA, 0xE6),
                ],
                shell_angle_155: false,
                shell_glows: [
                    RadialGlowSpec { cx: 0.12, cy: 0.14, rx: 0.68, ry: 0.58, color: GlassColor::rgba(168, 206, 245, 0.72) },
                    RadialGlowSpec { cx: 0.88, cy: 0.18, rx: 0.56, ry: 0.52, color: GlassColor::rgba(212, 224, 248, 0.68) },
                    RadialGlowSpec { cx: 0.80, cy: 0.88, rx: 0.62, ry: 0.54, color: GlassColor::rgba(246, 214, 198, 0.58) },
                    RadialGlowSpec { cx: 0.16, cy: 0.86, rx: 0.58, ry: 0.58, color: GlassColor::rgba(188, 228, 222, 0.56) },
                ],
                shell_acrylic_base: GlassColor::rgba(236, 241, 248, 0.60),
                shell_acrylic_glow1: RadialGlowSpec { cx: 0.12, cy: 0.14, rx: 0.65, ry: 0.55, color: GlassColor::rgba(176, 210, 248, 0.28) },
                shell_acrylic_glow2: RadialGlowSpec { cx: 0.82, cy: 0.88, rx: 0.60, ry: 0.52, color: GlassColor::rgba(244, 216, 200, 0.22) },
                shell_rim_border: GlassColor::rgba(15, 23, 42, 0.08),
                shell_rim_top: GlassColor::rgba(255, 255, 255, 0.90),
                shell_rim_left: GlassColor::rgba(255, 255, 255, 0.55),

                bg_solid: GlassColor::rgb(0xF4, 0xF6, 0xFA),
                bg_surface: GlassColor::rgb(0xEF, 0xF2, 0xF7),
                main_glass_bg: GlassColor::rgba(247, 248, 251, 0.88),
                main_glass_border: GlassColor::rgba(255, 255, 255, 0.86),
                main_glass_top_hl: GlassColor::rgba(255, 255, 255, 0.94),

                sidebar_glass_top: GlassColor::rgba(255, 255, 255, 0.68),
                sidebar_glass_bot: GlassColor::rgba(255, 255, 255, 0.50),
                sidebar_glass_border: GlassColor::rgba(255, 255, 255, 0.86),
                sidebar_top_hl: GlassColor::rgba(255, 255, 255, 0.96),
                sidebar_left_hl: GlassColor::rgba(255, 255, 255, 0.60),
                sidebar_hover_bg: GlassColor::rgba(15, 23, 42, 0.052),
                sidebar_active_top: GlassColor::rgba(255, 255, 255, 0.96),
                sidebar_active_bot: GlassColor::rgba(255, 255, 255, 0.94),
                sidebar_active_border: GlassColor::rgba(15, 23, 42, 0.055),
                sidebar_active_top_hl: GlassColor::rgba(255, 255, 255, 1.0),
                sidebar_active_shadow: GlassColor::rgba(15, 23, 42, 0.08),

                card_bg: GlassColor::rgba(255, 255, 255, 0.90),
                card_sheen_top: GlassColor::rgba(255, 255, 255, 0.55),
                card_border: GlassColor::rgba(15, 23, 42, 0.075),
                card_section_border: GlassColor::rgba(255, 255, 255, 0.85),
                card_border_strong: GlassColor::rgba(15, 23, 42, 0.15),
                card_top_hl: GlassColor::rgba(255, 255, 255, 0.96),
                card_shadow: GlassColor::rgba(15, 23, 42, 0.065),
                panel_alt: GlassColor::rgb(0xF3, 0xF5, 0xF9),
                row_hover: GlassColor::rgba(243, 245, 249, 0.65),
                sub_tile: GlassColor::rgb(0xF4, 0xF6, 0xFA),
                track: GlassColor::rgb(0xE4, 0xE7, 0xEE),

                text_ink: GlassColor::rgb(0x1D, 0x1D, 0x1F),
                text_muted: GlassColor::rgb(0x55, 0x58, 0x61),
                text_subtle: GlassColor::rgb(0x7F, 0x83, 0x8E),

                accent: GlassColor::rgb(0x00, 0x71, 0xE3),
                accent_soft: GlassColor::rgba(0, 113, 227, 0.10),
                accent_glow: GlassColor::rgba(0, 113, 227, 0.28),
                btn_pri_top: GlassColor::rgb(0x1B, 0x88, 0xFF),
                btn_pri_bot: GlassColor::rgb(0x00, 0x71, 0xE3),

                status_ok: GlassColor::rgb(0x24, 0x8A, 0x3D),
                status_warn: GlassColor::rgb(0xC4, 0x6A, 0x06),
                status_danger: GlassColor::rgb(0xD1, 0x24, 0x2F),

                toggle_off: GlassColor::rgba(15, 23, 42, 0.16),
                toggle_on_green: GlassColor::rgb(0x34, 0xC7, 0x59),
                toggle_on_blue: GlassColor::rgb(0x00, 0x71, 0xE3),

                seg_bg: GlassColor::rgba(118, 118, 128, 0.11),
                seg_active_bg: GlassColor::rgb(0xFF, 0xFF, 0xFF),
                seg_active_top_hl: GlassColor::rgba(255, 255, 255, 1.0),
                seg_active_shadow: GlassColor::rgba(15, 23, 42, 0.10),

                logo_top: GlassColor::rgb(0xFF, 0xFF, 0xFF),
                logo_bot: GlassColor::rgb(0xEA, 0xEB, 0xE7),
                logo_ink: GlassColor::rgb(0x15, 0x16, 0x19),
                logo_ring: GlassColor::rgba(15, 23, 42, 0.10),

                scroll_thumb: GlassColor::rgba(100, 110, 130, 0.25),
                scroll_thumb_hover: GlassColor::rgba(100, 110, 130, 0.45),

                kbd_bg: GlassColor::rgba(255, 255, 255, 0.85),
                kbd_border: GlassColor::rgba(15, 23, 42, 0.14),
                kbd_shadow: GlassColor::rgba(15, 23, 42, 0.08),
                popover_bg: GlassColor::rgba(248, 250, 253, 0.96),
            };
        }

        // Dark — Dusk default base
        let mut t = Self {
            is_dark: true,
            shell_base: [
                GlassColor::rgb(0x0D, 0x12, 0x1D),
                GlassColor::rgb(0x0A, 0x0D, 0x15),
                GlassColor::rgb(0x08, 0x0A, 0x10),
            ],
            shell_angle_155: true,
            shell_glows: [
                RadialGlowSpec { cx: 0.12, cy: 0.16, rx: 0.62, ry: 0.54, color: GlassColor::rgba(72, 128, 206, 0.36) },
                RadialGlowSpec { cx: 0.86, cy: 0.18, rx: 0.52, ry: 0.48, color: GlassColor::rgba(108, 118, 192, 0.25) },
                RadialGlowSpec { cx: 0.16, cy: 0.88, rx: 0.58, ry: 0.52, color: GlassColor::rgba(56, 138, 148, 0.24) },
                RadialGlowSpec { cx: 0.84, cy: 0.84, rx: 0.52, ry: 0.48, color: GlassColor::rgba(138, 102, 134, 0.16) },
            ],
            shell_acrylic_base: GlassColor::rgba(13, 16, 24, 0.60),
            shell_acrylic_glow1: RadialGlowSpec { cx: 0.12, cy: 0.16, rx: 0.62, ry: 0.54, color: GlassColor::rgba(72, 128, 206, 0.26) },
            shell_acrylic_glow2: RadialGlowSpec { cx: 0.16, cy: 0.88, rx: 0.58, ry: 0.52, color: GlassColor::rgba(56, 138, 148, 0.18) },
            shell_rim_border: GlassColor::rgba(255, 255, 255, 0.12),
            shell_rim_top: GlassColor::rgba(255, 255, 255, 0.22),
            shell_rim_left: GlassColor::rgba(255, 255, 255, 0.07),

            bg_solid: GlassColor::rgb(0x16, 0x18, 0x1F),
            bg_surface: GlassColor::rgb(0x12, 0x14, 0x1A),
            main_glass_bg: GlassColor::rgba(18, 20, 26, 0.78),
            main_glass_border: GlassColor::rgba(255, 255, 255, 0.11),
            main_glass_top_hl: GlassColor::rgba(255, 255, 255, 0.13),

            sidebar_glass_top: GlassColor::rgba(255, 255, 255, 0.095),
            sidebar_glass_bot: GlassColor::rgba(255, 255, 255, 0.042),
            sidebar_glass_border: GlassColor::rgba(255, 255, 255, 0.15),
            sidebar_top_hl: GlassColor::rgba(255, 255, 255, 0.24),
            sidebar_left_hl: GlassColor::rgba(255, 255, 255, 0.08),
            sidebar_hover_bg: GlassColor::rgba(255, 255, 255, 0.078),
            sidebar_active_top: GlassColor::rgba(255, 255, 255, 0.17),
            sidebar_active_bot: GlassColor::rgba(255, 255, 255, 0.11),
            sidebar_active_border: GlassColor::rgba(255, 255, 255, 0.13),
            sidebar_active_top_hl: GlassColor::rgba(255, 255, 255, 0.28),
            sidebar_active_shadow: GlassColor::rgba(0, 0, 0, 0.36),

            card_bg: GlassColor::rgba(30, 33, 42, 0.72),
            card_sheen_top: GlassColor::rgba(255, 255, 255, 0.055),
            card_border: GlassColor::rgba(255, 255, 255, 0.09),
            card_section_border: GlassColor::rgba(255, 255, 255, 0.105),
            card_border_strong: GlassColor::rgba(255, 255, 255, 0.18),
            card_top_hl: GlassColor::rgba(255, 255, 255, 0.14),
            card_shadow: GlassColor::rgba(0, 0, 0, 0.38),
            panel_alt: GlassColor::rgba(255, 255, 255, 0.048),
            row_hover: GlassColor::rgba(255, 255, 255, 0.031),
            sub_tile: GlassColor::rgba(0, 0, 0, 0.28),
            track: GlassColor::rgba(255, 255, 255, 0.11),

            text_ink: GlassColor::rgb(0xF5, 0xF5, 0xF7),
            text_muted: GlassColor::rgb(0xB0, 0xB3, 0xBE),
            text_subtle: GlassColor::rgb(0x78, 0x7C, 0x89),

            accent: GlassColor::rgb(0x38, 0x98, 0xFF),
            accent_soft: GlassColor::rgba(10, 132, 255, 0.18),
            accent_glow: GlassColor::rgba(10, 132, 255, 0.40),
            btn_pri_top: GlassColor::rgb(0x2E, 0x9B, 0xFF),
            btn_pri_bot: GlassColor::rgb(0x0A, 0x7A, 0xFF),

            status_ok: GlassColor::rgb(0x30, 0xD1, 0x58),
            status_warn: GlassColor::rgb(0xF5, 0xB9, 0x38),
            status_danger: GlassColor::rgb(0xFF, 0x56, 0x4E),

            toggle_off: GlassColor::rgba(255, 255, 255, 0.17),
            toggle_on_green: GlassColor::rgb(0x30, 0xD1, 0x58),
            toggle_on_blue: GlassColor::rgb(0x38, 0x98, 0xFF),

            seg_bg: GlassColor::rgba(255, 255, 255, 0.075),
            seg_active_bg: GlassColor::rgba(255, 255, 255, 0.18),
            seg_active_top_hl: GlassColor::rgba(255, 255, 255, 0.22),
            seg_active_shadow: GlassColor::rgba(0, 0, 0, 0.30),

            logo_top: GlassColor::rgb(0xFA, 0xFA, 0xF7),
            logo_bot: GlassColor::rgb(0xE4, 0xE5, 0xE0),
            logo_ink: GlassColor::rgb(0x14, 0x15, 0x18),
            logo_ring: GlassColor::rgba(255, 255, 255, 0.22),

            scroll_thumb: GlassColor::rgba(200, 206, 220, 0.20),
            scroll_thumb_hover: GlassColor::rgba(200, 206, 220, 0.36),

            kbd_bg: GlassColor::rgba(255, 255, 255, 0.068),
            kbd_border: GlassColor::rgba(255, 255, 255, 0.14),
            kbd_shadow: GlassColor::rgba(0, 0, 0, 0.32),
            popover_bg: GlassColor::rgba(22, 24, 31, 0.95),
        };

        match tint {
            DarkGlassTint::Dusk => t,
            DarkGlassTint::Titanium => {
                t.bg_solid = GlassColor::rgb(0x17, 0x18, 0x1B);
                t.bg_surface = GlassColor::rgb(0x13, 0x14, 0x17);
                t.card_bg = GlassColor::rgba(34, 35, 39, 0.74);
                t.main_glass_bg = GlassColor::rgba(20, 21, 24, 0.80);
                t.shell_base = [
                    GlassColor::rgb(0x11, 0x12, 0x15),
                    GlassColor::rgb(0x0B, 0x0C, 0x0E),
                    GlassColor::rgb(0x08, 0x08, 0x0A),
                ];
                t.shell_glows = [
                    RadialGlowSpec { cx: 0.12, cy: 0.16, rx: 0.62, ry: 0.54, color: GlassColor::rgba(168, 176, 192, 0.24) },
                    RadialGlowSpec { cx: 0.86, cy: 0.18, rx: 0.52, ry: 0.48, color: GlassColor::rgba(130, 136, 152, 0.16) },
                    RadialGlowSpec { cx: 0.16, cy: 0.88, rx: 0.58, ry: 0.52, color: GlassColor::rgba(110, 118, 134, 0.16) },
                    RadialGlowSpec { cx: 0.84, cy: 0.84, rx: 0.52, ry: 0.48, color: GlassColor::rgba(148, 152, 164, 0.12) },
                ];
                t.shell_acrylic_glow1.color = GlassColor::rgba(168, 176, 192, 0.22);
                t.shell_acrylic_glow2.color = GlassColor::rgba(110, 118, 134, 0.15);
                t.popover_bg = GlassColor::rgba(23, 24, 27, 0.96);
                t
            }
            DarkGlassTint::Warm => {
                t.bg_solid = GlassColor::rgb(0x1B, 0x18, 0x17);
                t.bg_surface = GlassColor::rgb(0x16, 0x14, 0x13);
                t.card_bg = GlassColor::rgba(41, 36, 34, 0.74);
                t.main_glass_bg = GlassColor::rgba(23, 20, 19, 0.80);
                t.sidebar_glass_top = GlassColor::rgba(255, 244, 236, 0.095);
                t.sidebar_glass_bot = GlassColor::rgba(255, 244, 236, 0.04);
                t.text_muted = GlassColor::rgb(0xB8, 0xAE, 0xA7);
                t.text_subtle = GlassColor::rgb(0x82, 0x78, 0x71);
                t.accent = GlassColor::rgb(0xE8, 0x92, 0x6A);
                t.accent_soft = GlassColor::rgba(232, 146, 106, 0.20);
                t.accent_glow = GlassColor::rgba(218, 124, 82, 0.42);
                t.btn_pri_top = GlassColor::rgb(0xEF, 0x9F, 0x79);
                t.btn_pri_bot = GlassColor::rgb(0xD4, 0x76, 0x4C);
                t.toggle_on_blue = GlassColor::rgb(0xE8, 0x92, 0x6A);
                t.shell_base = [
                    GlassColor::rgb(0x15, 0x11, 0x10),
                    GlassColor::rgb(0x0E, 0x0C, 0x0C),
                    GlassColor::rgb(0x0A, 0x09, 0x09),
                ];
                t.shell_glows = [
                    RadialGlowSpec { cx: 0.12, cy: 0.16, rx: 0.62, ry: 0.54, color: GlassColor::rgba(196, 134, 96, 0.28) },
                    RadialGlowSpec { cx: 0.86, cy: 0.18, rx: 0.52, ry: 0.48, color: GlassColor::rgba(168, 112, 86, 0.18) },
                    RadialGlowSpec { cx: 0.16, cy: 0.88, rx: 0.58, ry: 0.52, color: GlassColor::rgba(148, 102, 88, 0.18) },
                    RadialGlowSpec { cx: 0.84, cy: 0.84, rx: 0.52, ry: 0.48, color: GlassColor::rgba(176, 120, 92, 0.14) },
                ];
                t.shell_acrylic_base = GlassColor::rgba(20, 16, 15, 0.60);
                t.shell_acrylic_glow1.color = GlassColor::rgba(196, 134, 96, 0.24);
                t.shell_acrylic_glow2.color = GlassColor::rgba(148, 102, 88, 0.16);
                t.popover_bg = GlassColor::rgba(27, 24, 23, 0.96);
                t
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabIconKind {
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

#[derive(Debug, Clone, Copy)]
struct TabVisualMeta {
    icon: TabIconKind,
    grad_top: GlassColor,
    grad_bot: GlassColor,
    subtitle: &'static str,
}

fn tab_visual_meta(id: SettingsTabId) -> TabVisualMeta {
    match id {
        SettingsTabId::System => TabVisualMeta {
            icon: TabIconKind::System,
            grad_top: GlassColor::rgb(0x3B, 0x9E, 0xFF),
            grad_bot: GlassColor::rgb(0x00, 0x71, 0xE3),
            subtitle: "语言与集成、桌面悬浮球、OCR 引擎、AI 翻译服务与网络代理",
        },
        SettingsTabId::Appearance => TabVisualMeta {
            icon: TabIconKind::Appearance,
            grad_top: GlassColor::rgb(0xA7, 0x8B, 0xFA),
            grad_bot: GlassColor::rgb(0x6D, 0x5D, 0xFC),
            subtitle: "液态玻璃主题、深空环境光色调、主题配色、托盘图标与选区边框样式",
        },
        SettingsTabId::Screenshot => TabVisualMeta {
            icon: TabIconKind::Screenshot,
            grad_top: GlassColor::rgb(0x64, 0xD2, 0xFF),
            grad_bot: GlassColor::rgb(0x25, 0x63, 0xEB),
            subtitle: "UI 智能检测、像素放大镜、采集引擎与 HDR 滤镜、长截图及录屏参数",
        },
        SettingsTabId::Pin => TabVisualMeta {
            icon: TabIconKind::Pin,
            grad_top: GlassColor::rgb(0x4C, 0xD9, 0x64),
            grad_bot: GlassColor::rgb(0x24, 0x9B, 0x41),
            subtitle: "贴图类型、缩放与透明度步长、锁定限制、图像透明层与文本贴图样式",
        },
        SettingsTabId::Annotation => TabVisualMeta {
            icon: TabIconKind::Annotation,
            grad_top: GlassColor::rgb(0xFF, 0x9F, 0x40),
            grad_bot: GlassColor::rgb(0xF5, 0x9E, 0x0B),
            subtitle: "二次编辑、共用色板以及几何、序号、铅笔、箭头、荧光笔与自动马赛克",
        },
        SettingsTabId::Save => TabVisualMeta {
            icon: TabIconKind::Save,
            grad_top: GlassColor::rgb(0x2D, 0xD4, 0xBF),
            grad_bot: GlassColor::rgb(0x02, 0x84, 0xC7),
            subtitle: "压缩质量、文件名模板实时预览、快速保存、快速录制与自动保存清理",
        },
        SettingsTabId::PinMouse => TabVisualMeta {
            icon: TabIconKind::PinMouse,
            grad_top: GlassColor::rgb(0x7C, 0x8C, 0xF8),
            grad_bot: GlassColor::rgb(0x4F, 0x46, 0xE5),
            subtitle: "自定义贴图窗口全部 18 项鼠标快捷键绑定，支持实时冲突与合法性检测",
        },
        SettingsTabId::GlobalMouse => TabVisualMeta {
            icon: TabIconKind::GlobalMouse,
            grad_top: GlassColor::rgb(0xFF, 0x6B, 0x8A),
            grad_bot: GlassColor::rgb(0xE1, 0x1D, 0x48),
            subtitle: "先按住修饰键，再按住鼠标键拖出选区。松开鼠标执行动作，拖动时按 Esc 可取消。",
        },
        SettingsTabId::ShortcutsActions => TabVisualMeta {
            icon: TabIconKind::ShortcutsActions,
            grad_top: GlassColor::rgb(0x81, 0x8C, 0xF8),
            grad_bot: GlassColor::rgb(0x43, 0x38, 0xCA),
            subtitle: "点击功能名称或右侧按键即可修改，支持搜索功能",
        },
        SettingsTabId::BuiltInShortcuts => TabVisualMeta {
            icon: TabIconKind::BuiltInShortcuts,
            grad_top: GlassColor::rgb(0x38, 0xBD, 0xF8),
            grad_bot: GlassColor::rgb(0x02, 0x84, 0xC7),
            subtitle: "8 个内置操作场景快捷键自定义，支持主键盘与数字小键盘互通",
        },
        SettingsTabId::ScriptReference => TabVisualMeta {
            icon: TabIconKind::ScriptReference,
            grad_top: GlassColor::rgb(0xFB, 0x92, 0x3C),
            grad_bot: GlassColor::rgb(0xEA, 0x58, 0x0C),
            subtitle: "脚本可以把常用操作做成快捷键或托盘菜单。日常截图、贴图和文字识别直接用内置功能即可。",
        },
        SettingsTabId::ExportImportSync => TabVisualMeta {
            icon: TabIconKind::ExportImportSync,
            grad_top: GlassColor::rgb(0x34, 0xD3, 0x99),
            grad_bot: GlassColor::rgb(0x05, 0x96, 0x69),
            subtitle: ".swiftconf 便携增量导入导出，以及同步目录 / WebDAV / HTTP / S3 双向云同步",
        },
        SettingsTabId::Performance => TabVisualMeta {
            icon: TabIconKind::Performance,
            grad_top: GlassColor::rgb(0x9C, 0xA3, 0xAF),
            grad_bot: GlassColor::rgb(0x4B, 0x55, 0x63),
            subtitle: "实时内存遥测、超低内存 (< 5 MB) / 极速热待命策略、硬件 H.264 编码器检测与关于",
        },
    }
}

fn detect_system_dark_mode() -> bool {
    let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value_name = to_wide("AppsUseLightTheme");
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: Reading standard HKCU personalization registry value into aligned stack u32.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        data == 0
    } else {
        true
    }
}

fn resolve_is_dark(mode: ThemeMode, override_dark: Option<bool>) -> bool {
    if let Some(d) = override_dark {
        return d;
    }
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => detect_system_dark_mode(),
    }
}

fn prefers_reduced_motion() -> bool {
    let mut animations_enabled = BOOL(1);
    // SAFETY: Querying standard Windows SPI_GETCLIENTAREAANIMATION flag.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut animations_enabled as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    ok && !animations_enabled.as_bool()
}

// ============================================================================
// 3. Declarative Geometry, UI State & 13-Tab Liquid Glass Layout Engine
// ============================================================================

#[derive(Debug, Clone, Copy, Default)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    fn right(&self) -> f32 {
        self.x + self.w
    }

    #[inline]
    fn bottom(&self) -> f32 {
        self.y + self.h
    }

    #[inline]
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    #[inline]
    fn inset(&self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }

    #[inline]
    fn offset_y(&self, dy: f32) -> Self {
        Self {
            y: self.y + dy,
            ..*self
        }
    }

    #[inline]
    fn to_d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }

    #[inline]
    fn to_rounded(&self, r: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: self.to_d2d(),
            radiusX: r,
            radiusY: r,
        }
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorPickerTarget {
    Accent,
    LockBorder,
    CaptureMask,
    ClickThroughShadow,
    SelectionBorder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderTarget {
    QuickSave,
    QuickRecord,
    AutoSave,
    SyncFolder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpecialAction {
    ClearAllGlobalMouse,
    RestartGlobalMouse,
    SetGesture(usize, MouseChord),
    TestSelectedScript,
    AddCustomScript,
    AddScriptExample(usize),
    DeleteCustomScript,
    ClearAllActionHotkeys,
    ToggleWinPrtScSnipping,
    OpenWinKeyboardSettings,
    CopyScriptReference,
    TestTranslation,
    ExportConf,
    ImportConf,
    SyncNow,
    ProbeHwEncoders,
    RefreshMemoryTelemetry,
    CopyOverlayDiagnostics,
    CheckForUpdates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum InputId {
    SearchQuery,
    // Tab 1
    FloatingIgnoreApps,
    TrEndpoint,
    TrModel,
    TrApiKey,
    TrAppId,
    TrAppSecret,
    ProxyHost,
    ProxyPort,
    // Tab 2
    ThemeFont,
    // Tab 3
    HistoryLimit,
    RegionHistoryLimit,
    // Tab 4
    PinHistoryLimit,
    PinPlainTextMaxWidth,
    PinTextFontFamily,
    // Tab 6
    SaveManualTemplate,
    SaveQuickPath,
    SaveQuickRecordPath,
    SaveAutoPath,
    // Tab 7 (18 pin mouse)
    PinMouse(usize),
    // Tab 8 (10 global mouse + ignore apps)
    GlobalMouse(usize),
    GlobalMouseIgnoreApps,
    // Tab 9 (Shortcuts & JS)
    ActionName,
    ActionIgnoreApps,
    ActionScriptCode,
    GlobalShortcutIgnoreApps,
    // Tab 12 (Sync)
    SyncIntervalMins,
    SyncEndpoint,
    SyncUser,
    SyncPass,
    SyncBucket,
    SyncRegion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListId {
    ShortcutActions,
    BuiltInShortcuts(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BtnVariant {
    PrimaryGlass,
    PrimarySolid,
    Secondary,
    AccentSoft,
    DangerSoft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Neutral,
    Accent,
    Ok,
    Warn,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    CaptionMinimize,
    CaptionMaximize,
    CaptionClose,
    TopbarThemeSeg(usize),
    TopbarSearch,
    TopbarSearchClear,
    SidebarNav(usize),
    SidebarFooterThemeToggle,
    BottomRestorePage,
    BottomRestoreAll,
    BottomCancel,
    BottomApply,
    BottomOk,
    ContentScrollThumb,
    ContentScrollTrack,
    Toggle(usize),
    Segment(usize, usize),
    ChoiceCard(usize, usize),
    Slider(usize),
    Dropdown(usize),
    DropdownMenuItem(usize),
    TextInput(InputId),
    PathBrowse(FolderTarget),
    PathOpen(FolderTarget),
    ColorSwatch(ColorPickerTarget),
    ColorResetFollowAccent,
    ClearShortcut(ListId, usize),
    ResetShortcut(ListId, usize),
    ActionBtn(SpecialAction),
    ListRow(ListId, usize),
    ToggleChip(usize, usize),
    ToolbarSizeChip(usize, u8),
    ToolbarModuleVis(ToolbarModuleId, u8),
    ToolbarModuleMove(ToolbarModuleId, i8),
}

#[derive(Clone)]
struct ToastNotice {
    message: String,
    tone: StatusTone,
    expires_at: Instant,
}

struct OpenDropdown {
    widget_idx: usize,
    menu_rect: Rect,
    visible_rows: usize,
    options: Vec<String>,
    selected: usize,
    scroll_idx: usize,
    setter: DropdownSetter,
}

#[derive(Clone, Copy)]
enum DropdownSetter {
    Config(fn(&mut AppConfig, usize), bool),
    BuiltInGroup,
}

#[derive(Clone, Copy)]
enum ChoiceAction {
    ThemeMode,
    DarkTint,
    ResidencyProfile,
}

#[derive(Clone)]
struct ChoiceCardSpec {
    title: &'static str,
    subtitle: &'static str,
    badge: Option<&'static str>,
    swatch: Option<(GlassColor, GlassColor)>,
}

#[derive(Clone)]
struct ToggleChipSpec {
    label: &'static str,
    checked: bool,
    config_key: &'static str,
    setter: fn(&mut AppConfig, bool),
}

#[derive(Clone)]
struct ListRowItem {
    index: usize,
    can_reset: bool,
    title: String,
    badge: String,
    is_custom: bool,
    is_conflict: bool,
}

#[derive(Clone)]
struct KpiTileSpec {
    label: &'static str,
    value: String,
    unit: &'static str,
    accent_tone: StatusTone,
}

enum WidgetKind {
    Toggle {
        checked: bool,
        green_style: bool,
        setter: fn(&mut AppConfig, bool),
    },
    Segmented {
        options: Vec<&'static str>,
        selected: usize,
        setter: fn(&mut AppConfig, usize),
    },
    ChoiceCards {
        cards: Vec<(ChoiceCardSpec, Rect)>,
        selected: usize,
        action: ChoiceAction,
    },
    Slider {
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        unit: &'static str,
        setter: fn(&mut AppConfig, f32),
    },
    Dropdown {
        options: Vec<String>,
        menu_width: f32,
        selected: usize,
        setter: DropdownSetter,
    },
    TextInput {
        id: InputId,
        value: String,
        placeholder: &'static str,
        mono: bool,
        masked: bool,
    },
    PathInput {
        id: InputId,
        value: String,
        placeholder: &'static str,
        target: FolderTarget,
    },
    ColorSwatch {
        target: ColorPickerTarget,
        color: RgbaColor,
        include_alpha: bool,
        allow_reset_accent: bool,
        is_following_accent: bool,
    },

    ButtonRow {
        buttons: Vec<(String, BtnVariant, SpecialAction, Rect)>,
    },
    StatusBanner {
        text: String,
        text_rect: Rect,
        tone: StatusTone,
        action_btn: Option<(String, BtnVariant, SpecialAction, Rect)>,
    },
    SelectableList {
        list_id: ListId,
        items: Vec<ListRowItem>,
        row_h: f32,
    },
    CodeBox {
        id: Option<InputId>,
        text: String,
        read_only: bool,
    },
    ToggleChips {
        chips: Vec<ToggleChipSpec>,
    },
    KpiGrid {
        tiles: Vec<(KpiTileSpec, Rect)>,
    },
    InfoText {
        text: String,
        mono: bool,
    },
    ToolbarPreviewStrip,
    ToolbarIconSizeSlider {
        value: f32,
    },
    ModuleGroupHeader {
        title: &'static str,
        visible_count: usize,
        total_count: usize,
    },
    ToolbarModuleRow {
        id: ToolbarModuleId,
        visibility: ToolbarModuleVisibility,
        can_move_up: bool,
        can_move_down: bool,
    },
}

struct LayoutWidget {
    row_rect: Rect,
    ctrl_rect: Rect,
    title_h: f32,
    label: String,
    desc: String,
    config_key: &'static str,
    is_dirty: bool,
    pill_tag: Option<&'static str>,
    kind: WidgetKind,
}

impl LayoutWidget {
    fn label_rects(&self) -> (Rect, Rect) {
        let row = self.row_rect;
        let x = row.x + CARD_PAD_X;
        let stacked = self.ctrl_rect.x <= x;
        let width = if stacked { row.w - 2.0 * CARD_PAD_X } else { self.ctrl_rect.x - x - 16.0 };
        let toolbar = matches!(self.kind, WidgetKind::ToolbarIconSizeSlider { .. });
        let reserve = if toolbar { 162.0 } else if self.pill_tag.is_some() { 66.0 } else { 0.0 };
        let dot = if self.is_dirty { 11.0 } else { 0.0 };
        let y = if !stacked && self.desc.is_empty() { (row.h - self.title_h) * 0.5 } else { 8.0 };
        let title = Rect::new(x + dot, row.y + y, width - reserve - dot, self.title_h);
        let desc_y = title.bottom() + if toolbar { 8.0 } else { 1.0 };
        let bottom = if stacked { self.ctrl_rect.y - 5.0 } else { row.bottom() - 9.0 };
        (title, Rect::new(x, desc_y, width, (bottom - desc_y).max(0.0)))
    }
}

struct CardBox {
    rect: Rect,
    title: String,
    subtitle: String,
    header_h: f32,
    dividers_y: Vec<f32>,
    badge: Option<&'static str>,
}

struct HeroHeader {
    rect: Rect,
    icon: TabIconKind,
    title: String,
    subtitle: String,
    badge: Option<&'static str>,
}

struct PageLayout {
    win_w: f32,
    win_h: f32,
    sidebar_pane: Rect,
    main_pane: Rect,
    brand_rect: Rect,
    sidebar_nav_viewport: Rect,
    sidebar_footer: Rect,
    topbar_rect: Rect,
    content_viewport: Rect,
    bottom_bar: Rect,

    // Chrome hit rects
    nav_rects: Vec<Rect>,
    nav_content_h: f32,
    footer_theme_btn: Rect,
    search_rect: Rect,
    search_clear_rect: Option<Rect>,
    topbar_theme_track: Rect,
    topbar_theme_segs: [Rect; 3],
    caption_min: Rect,
    caption_max: Rect,
    caption_close: Rect,
    btn_restore_page: Rect,
    btn_restore_all: Rect,
    btn_cancel: Rect,
    btn_apply: Rect,
    btn_ok: Rect,

    // Content (scroll-space coordinates, where 0 is top of canvas)
    hero: HeroHeader,
    cards: Vec<CardBox>,
    widgets: Vec<LayoutWidget>,
    content_h: f32,
    scrollbar_track: Option<Rect>,
    scrollbar_thumb: Option<Rect>,
}

/// Complete UI interaction & session state (pure data, shared by live modal & offline PNG preview).
struct SettingsUiState {
    config: AppConfig,
    applied_config: AppConfig,
    mouse_status: Option<GlobalMouseStatus>,
    selected_gesture: Option<usize>,
    /// Cached JSON tree of `AppConfig::default()` computed ONCE on window open (dropped on close).
    default_config_json: Option<JsonValue>,
    /// Cached set of non-default config keys (recomputed ONLY when `mark_config_dirty()` is triggered!).
    modified_keys: HashSet<String>,
    modified_keys_dirty: bool,
    active_tab: SettingsTabId,
    dark_tint: DarkGlassTint,
    dark_override: Option<bool>,
    backdrop_active: bool,
    is_maximized: bool,

    // Scroll & interaction
    scroll_y: f32,
    target_scroll_y: f32,
    nav_scroll_y: f32,
    target_nav_scroll_y: f32,
    hover: Option<HitTarget>,
    pressed: Option<HitTarget>,
    focused_input: Option<InputId>,
    active_input_draft: Option<(InputId, String)>,
    input_select_all: bool,
    caret_pos: usize,
    caret_visible: bool,
    dragging_slider: Option<usize>,
    dragging_scrollbar: Option<(f32, f32)>, // (start_mouse_y, start_scroll_y)
    open_dropdown: Option<OpenDropdown>,
    pending_high_surrogate: Option<u16>,

    // Search & live tab-specific view state
    search_query: String,
    recording_hotkey: Option<(ListId, usize)>,
    shortcut_error: Option<String>,
    shortcut_result: Option<((ListId, usize), ShortcutSave)>,
    selected_action_idx: usize,
    builtin_subtab_idx: usize,
    prtsc_win_enabled: bool,
    prtsc_status_msg: String,
    translation_status_msg: String,
    translation_status_tone: StatusTone,
    script_status_msg: String,
    script_status_tone: StatusTone,

    sync_status_msg: String,
    sync_status_tone: StatusTone,
    update_status_msg: Option<String>,
    update_status_tone: StatusTone,
    mem_ws_kb: usize,
    mem_priv_kb: usize,
    hw_encoders: Option<Vec<String>>,
    toast: Option<ToastNotice>,
    #[cfg(test)]
    modified_key_recomputes: usize,
}

impl SettingsUiState {
    fn new(
        config: AppConfig,
        active_tab: SettingsTabId,
        dark_override: Option<bool>,
        prtsc_win_enabled: bool,
        prtsc_status_msg: String,
        mem_ws_kb: usize,
        mem_priv_kb: usize,
    ) -> Self {
        let sync_status_msg = match config.sync.last_sync_ms {
            Some(ms) => format!("上次云端同步时间戳：{ms} ms"),
            None => "尚未执行云同步。便携导出仅包含非默认可迁移项，自动跳过本机路径、代理与 API 密钥。".into(),
        };

        let default_config_json = serde_json::to_value(AppConfig::default()).ok();
        let mut modified_keys = HashSet::new();
        if let (Some(def), Ok(cur)) = (&default_config_json, serde_json::to_value(&config)) {
            collect_dirty_paths_into("", &cur, def, &mut modified_keys);
        }
        Self {
            applied_config: config.clone(),
            mouse_status: None,
            selected_gesture: None,
            config,
            default_config_json,
            modified_keys,
            modified_keys_dirty: false,
            active_tab,
            dark_tint: DarkGlassTint::load_session(),
            dark_override,
            backdrop_active: false,
            is_maximized: false,
            scroll_y: 0.0,
            target_scroll_y: 0.0,
            nav_scroll_y: 0.0,
            target_nav_scroll_y: 0.0,
            hover: None,
            pressed: None,
            focused_input: None,
            active_input_draft: None,
            input_select_all: false,
            caret_pos: 0,
            caret_visible: true,
            dragging_slider: None,
            dragging_scrollbar: None,
            open_dropdown: None,
            pending_high_surrogate: None,
            search_query: String::new(),
            recording_hotkey: None,
            selected_action_idx: 0,
            builtin_subtab_idx: 0,
            shortcut_error: None,
            shortcut_result: None,
            prtsc_win_enabled,
            prtsc_status_msg,
            translation_status_msg: "支持内置免费翻译、OpenAI / DeepSeek / 本地 Ollama、有道智云及百度翻译。".into(),
            translation_status_tone: StatusTone::Neutral,
            script_status_msg: SCRIPT_HINT.into(),
            script_status_tone: StatusTone::Neutral,
            sync_status_msg,
            sync_status_tone: StatusTone::Neutral,
            update_status_msg: None,
            update_status_tone: StatusTone::Accent,
            mem_ws_kb,
            mem_priv_kb,
            hw_encoders: None,
            toast: None,
            #[cfg(test)]
            modified_key_recomputes: 0,
        }
    }

    fn mark_config_dirty(&mut self) {
        self.modified_keys_dirty = true;
    }

    fn refresh_modified_keys_if_dirty(&mut self) {
        if !self.modified_keys_dirty {
            return;
        }
        self.modified_keys.clear();
        if let (Some(def), Ok(cur)) = (&self.default_config_json, serde_json::to_value(&self.config))
        {
            collect_dirty_paths_into("", &cur, def, &mut self.modified_keys);
        }
        self.modified_keys_dirty = false;
        #[cfg(test)]
        {
            self.modified_key_recomputes += 1;
        }
    }

    fn set_scroll_immediate(&mut self, y: f32) {
        self.scroll_y = y;
        self.target_scroll_y = y;
    }

    fn is_scroll_animating(&self) -> bool {
        (self.target_scroll_y - self.scroll_y).abs() > 0.35
            || (self.target_nav_scroll_y - self.nav_scroll_y).abs() > 0.35
    }

    /// Advances macOS/WinDeck smooth wheel inertia scrolling by `dt_secs`. Returns `true` while animating.
    fn step_smooth_scroll(&mut self, dt_secs: f32, max_y: f32, max_nav: f32) -> bool {
        self.target_scroll_y = self.target_scroll_y.clamp(0.0, max_y);
        self.target_nav_scroll_y = self.target_nav_scroll_y.clamp(0.0, max_nav);
        let alpha = 1.0 - (-20.0 * dt_secs.clamp(0.001, 0.05)).exp();
        if (self.target_scroll_y - self.scroll_y).abs() <= 0.35 {
            self.scroll_y = self.target_scroll_y;
        } else {
            self.scroll_y += (self.target_scroll_y - self.scroll_y) * alpha;
        }
        if (self.target_nav_scroll_y - self.nav_scroll_y).abs() <= 0.35 {
            self.nav_scroll_y = self.target_nav_scroll_y;
        } else {
            self.nav_scroll_y += (self.target_nav_scroll_y - self.nav_scroll_y) * alpha;
        }
        self.scroll_y = self.scroll_y.clamp(0.0, max_y);
        self.nav_scroll_y = self.nav_scroll_y.clamp(0.0, max_nav);
        self.is_scroll_animating()
    }

    fn is_dark(&self) -> bool {
        resolve_is_dark(self.config.appearance.theme_mode, self.dark_override)
    }

    fn theme(&self) -> GlassTheme {
        GlassTheme::resolve(self.is_dark(), self.dark_tint)
    }

    fn show_toast(&mut self, msg: impl Into<String>, tone: StatusTone) {
        self.toast = Some(ToastNotice {
            message: msg.into(),
            tone,
            expires_at: Instant::now() + Duration::from_millis(3400),
        });
    }

    fn draft_override(&self, id: InputId) -> Option<&str> {
        self.active_input_draft
            .as_ref()
            .filter(|(did, _)| *did == id)
            .map(|(_, s)| s.as_str())
    }

    fn focus_input(&mut self, id: InputId) {
        if let InputId::GlobalMouse(index) = id {
            self.selected_gesture = Some(index);
        }
        if self.focused_input == Some(id) && self.draft_override(id).is_some() {
            self.caret_visible = true;
            return;
        }
        self.commit_active_input_draft();
        let initial = self.get_config_input_value(id);
        self.caret_pos = initial.chars().count();
        self.focused_input = Some(id);
        self.active_input_draft = Some((id, initial));
        self.input_select_all = false;
        self.caret_visible = true;
    }

    fn blur_input(&mut self) {
        self.commit_active_input_draft();
        self.focused_input = None;
        self.input_select_all = false;
    }

    fn commit_active_input_draft(&mut self) {
        if let Some((id, draft)) = self.active_input_draft.take() {
            self.apply_input_value(id, &draft, true);
        }
        self.input_select_all = false;
    }

    fn edit_focused_insert_char(&mut self, c: char) -> bool {
        let Some(input_id) = self.focused_input else {
            return false;
        };
        let cur = self.get_input_value(input_id);
        let updated = if self.input_select_all {
            self.input_select_all = false;
            self.caret_pos = 1;
            c.to_string()
        } else {
            let mut chars: Vec<char> = cur.chars().collect();
            let pos = self.caret_pos.min(chars.len());
            chars.insert(pos, c);
            self.caret_pos = pos + 1;
            chars.into_iter().collect()
        };
        self.caret_visible = true;
        self.update_active_draft(input_id, updated);
        true
    }

    fn edit_focused_paste(&mut self, text: &str) -> bool {
        let Some(input_id) = self.focused_input else {
            return false;
        };
        let clean = if input_id == InputId::ActionScriptCode {
            text.replace("\r\n", "\n")
        } else {
            text.replace(['\r', '\n'], "")
        };
        let mut chars: Vec<char> = if self.input_select_all {
            self.input_select_all = false;
            self.caret_pos = 0;
            Vec::new()
        } else {
            self.get_input_value(input_id).chars().collect()
        };
        let mut pos = self.caret_pos.min(chars.len());
        for c in clean.chars() {
            chars.insert(pos, c);
            pos += 1;
        }
        self.caret_pos = pos;
        self.caret_visible = true;
        let updated: String = chars.into_iter().collect();
        self.update_active_draft(input_id, updated);
        true
    }

    fn edit_focused_backspace(&mut self) -> bool {
        let Some(input_id) = self.focused_input else {
            return false;
        };
        if self.input_select_all {
            self.input_select_all = false;
            self.caret_pos = 0;
            self.caret_visible = true;
            self.update_active_draft(input_id, String::new());
            return true;
        }
        let mut chars: Vec<char> = self.get_input_value(input_id).chars().collect();
        let pos = self.caret_pos.min(chars.len());
        if pos > 0 {
            chars.remove(pos - 1);
            self.caret_pos = pos - 1;
            self.caret_visible = true;
            let updated: String = chars.into_iter().collect();
            self.update_active_draft(input_id, updated);
            return true;
        }
        false
    }

    fn edit_focused_delete(&mut self) -> bool {
        let Some(input_id) = self.focused_input else {
            return false;
        };
        if self.input_select_all {
            self.input_select_all = false;
            self.caret_pos = 0;
            self.caret_visible = true;
            self.update_active_draft(input_id, String::new());
            return true;
        }
        let mut chars: Vec<char> = self.get_input_value(input_id).chars().collect();
        let pos = self.caret_pos.min(chars.len());
        if pos < chars.len() {
            chars.remove(pos);
            self.caret_visible = true;
            let updated: String = chars.into_iter().collect();
            self.update_active_draft(input_id, updated);
            return true;
        }
        false
    }

    fn edit_focused_select_all(&mut self) -> bool {
        let Some(input_id) = self.focused_input else {
            return false;
        };
        let len = self.get_input_value(input_id).chars().count();
        self.caret_pos = len;
        self.input_select_all = len > 0;
        self.caret_visible = true;
        true
    }

    fn update_active_draft(&mut self, id: InputId, draft: String) {
        // An intermediate key name (e.g. "Win+左") must not clear a working binding.
        if !matches!(id, InputId::GlobalMouse(_) | InputId::PinMouse(_)) {
            self.apply_input_value(id, &draft, false);
        }
        self.active_input_draft = Some((id, draft));
    }

    fn invalid_mouse_input(&self) -> bool {
        let Some((InputId::GlobalMouse(_) | InputId::PinMouse(_), text)) = &self.active_input_draft else {
            return false;
        };
        let text = text.trim();
        !text.is_empty() && text != "无" && !text.eq_ignore_ascii_case("none")
            && parse_mouse_chord(text).trigger == MouseTrigger::None
    }

    fn get_input_value(&self, id: InputId) -> String {
        if let Some(d) = self.draft_override(id) {
            return d.to_string();
        }
        self.get_config_input_value(id)
    }

    fn get_config_input_value(&self, id: InputId) -> String {
        match id {
            InputId::SearchQuery => self.search_query.clone(),
            InputId::FloatingIgnoreApps => self.config.system.floating_bar_ignore_apps.join(", "),
            InputId::TrEndpoint => self.config.system.translation.api_endpoint().to_string(),
            InputId::TrModel => self.config.system.translation.model().to_string(),
            InputId::TrApiKey => self.config.system.translation.api_key().to_string(),
            InputId::TrAppId => self.config.system.translation.app_id().to_string(),
            InputId::TrAppSecret => self.config.system.translation.app_secret().to_string(),
            InputId::ProxyHost => match &self.config.system.proxy {
                ProxyConfig::Http { host, .. } | ProxyConfig::Socks5 { host, .. } => host.clone(),
                _ => "127.0.0.1".into(),
            },
            InputId::ProxyPort => match &self.config.system.proxy {
                ProxyConfig::Http { port, .. } | ProxyConfig::Socks5 { port, .. } => {
                    port.to_string()
                }
                _ => "7890".into(),
            },
            InputId::ThemeFont => self.config.appearance.theme_font.clone(),
            InputId::HistoryLimit => self.config.screenshot.history_limit.to_string(),
            InputId::RegionHistoryLimit => self.config.screenshot.region_history_limit.to_string(),
            InputId::PinHistoryLimit => self.config.pin.history_limit_per_group.to_string(),
            InputId::PinPlainTextMaxWidth => self.config.pin.plain_text_max_width.to_string(),
            InputId::PinTextFontFamily => self.config.pin.text_font_family.clone(),
            InputId::SaveManualTemplate => {
                self.config.save.manual_save.filename_template.clone()
            }
            InputId::SaveQuickPath => self.config.save.quick_save.path_template.clone(),
            InputId::SaveQuickRecordPath => self.config.save.quick_record.path_template.clone(),
            InputId::SaveAutoPath => self.config.save.auto_save.path_template.clone(),
            InputId::PinMouse(idx) => pin_mouse_binding_rows(&self.config.pin_mouse)
                .get(idx)
                .map(|r| format_mouse_chord_zh(r.2))
                .unwrap_or_default(),
            InputId::GlobalMouse(idx) => global_mouse_gesture_rows(&self.config.global_mouse)
                .get(idx)
                .map(|r| format_mouse_chord_zh(r.2))
                .unwrap_or_default(),
            InputId::GlobalMouseIgnoreApps => self.config.global_mouse.ignore_apps.join(", "),
            InputId::ActionName => self
                .config
                .shortcuts
                .actions
                .get(self.selected_action_idx)
                .map(|a| localize_action_display_name(a).to_string())
                .unwrap_or_default(),
            InputId::ActionIgnoreApps => self
                .config
                .shortcuts
                .actions
                .get(self.selected_action_idx)
                .map(|a| a.ignore_apps.join(", "))
                .unwrap_or_default(),
            InputId::ActionScriptCode => self
                .config
                .shortcuts
                .actions
                .get(self.selected_action_idx)
                .map(|a| a.script_code.clone())
                .unwrap_or_default(),
            InputId::GlobalShortcutIgnoreApps => {
                self.config.shortcuts.global_ignore_apps.join(", ")
            }
            InputId::SyncIntervalMins => self.config.sync.sync_interval_mins.to_string(),
            InputId::SyncEndpoint => match &self.config.sync.backend {
                CloudSyncBackend::SyncFolder { folder_path } => folder_path.clone(),
                CloudSyncBackend::WebDav { url, .. } => url.clone(),
                CloudSyncBackend::CustomHttp { endpoint, .. } => endpoint.clone(),
                CloudSyncBackend::S3 { endpoint, .. } => endpoint.clone(),
                CloudSyncBackend::Disabled => String::new(),
            },
            InputId::SyncUser => match &self.config.sync.backend {
                CloudSyncBackend::WebDav { username, .. } => username.clone(),
                CloudSyncBackend::S3 { access_key, .. } => access_key.clone(),
                _ => String::new(),
            },
            InputId::SyncPass => match &self.config.sync.backend {
                CloudSyncBackend::WebDav { password, .. } => password.clone(),
                CloudSyncBackend::CustomHttp { bearer_token, .. } => bearer_token.clone(),
                CloudSyncBackend::S3 { secret_key, .. } => secret_key.clone(),
                _ => String::new(),
            },
            InputId::SyncBucket => match &self.config.sync.backend {
                CloudSyncBackend::S3 { bucket, .. } => bucket.clone(),
                _ => String::new(),
            },
            InputId::SyncRegion => match &self.config.sync.backend {
                CloudSyncBackend::S3 { region, .. } => region.clone(),
                _ => String::new(),
            },
        }
    }

    fn apply_input_value(&mut self, id: InputId, val: &str, committing: bool) {
        let parse_csv = |s: &str| -> Vec<String> {
            s.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect()
        };
        match id {
            InputId::SearchQuery => {
                // Blurring the search box when clicking a result must not scroll it out of view.
                if self.search_query != val {
                    self.search_query = val.to_string();
                    self.set_scroll_immediate(0.0);
                }
            }
            InputId::FloatingIgnoreApps => {
                self.config.system.floating_bar_ignore_apps = parse_csv(val);
            }
            InputId::TrEndpoint
            | InputId::TrModel
            | InputId::TrApiKey
            | InputId::TrAppId
            | InputId::TrAppSecret => {
                let kind = self.config.system.translation.provider_kind();
                let mut ep = self.config.system.translation.api_endpoint().to_string();
                let mut key = self.config.system.translation.api_key().to_string();
                let mut app_id = self.config.system.translation.app_id().to_string();
                let mut app_sec = self.config.system.translation.app_secret().to_string();
                let mut model = self.config.system.translation.model().to_string();
                let v = val.to_string();
                match id {
                    InputId::TrEndpoint => ep = v,
                    InputId::TrModel => model = v,
                    InputId::TrApiKey => key = v,
                    InputId::TrAppId => app_id = v,
                    InputId::TrAppSecret => app_sec = v,
                    _ => {}
                }
                self.config
                    .system
                    .translation
                    .set_provider(kind, ep, key, app_id, app_sec, model);
            }
            InputId::ProxyHost => match &mut self.config.system.proxy {
                ProxyConfig::Http { host, .. } | ProxyConfig::Socks5 { host, .. } => {
                    *host = val.to_string();
                }
                _ => {}
            },
            InputId::ProxyPort => {
                if let Ok(p) = val.trim().parse::<u16>()
                    && p > 0
                {
                    match &mut self.config.system.proxy {
                        ProxyConfig::Http { port, .. } | ProxyConfig::Socks5 { port, .. } => {
                            *port = p;
                        }
                        _ => {}
                    }
                }
            }
            InputId::ThemeFont => self.config.appearance.theme_font = val.to_string(),
            InputId::HistoryLimit => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    self.config.screenshot.history_limit = v.min(99_999);
                }
            }
            InputId::RegionHistoryLimit => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    self.config.screenshot.region_history_limit = v.min(99_999);
                }
            }
            InputId::PinHistoryLimit => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    self.config.pin.history_limit_per_group = v.min(99_999);
                }
            }
            InputId::PinPlainTextMaxWidth => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    if committing || (120..=9999).contains(&v) {
                        self.config.pin.plain_text_max_width = v.clamp(120, 9999);
                    }
                }
            }
            InputId::PinTextFontFamily => self.config.pin.text_font_family = val.to_string(),
            InputId::SaveManualTemplate => {
                self.config.save.manual_save.filename_template = val.to_string();
            }
            InputId::SaveQuickPath => {
                self.config.save.quick_save.path_template = val.to_string();
            }
            InputId::SaveQuickRecordPath => {
                self.config.save.quick_record.path_template = val.to_string();
            }
            InputId::SaveAutoPath => {
                self.config.save.auto_save.path_template = val.to_string();
            }
            InputId::PinMouse(idx) => {
                let t = val.trim();
                let ch = parse_mouse_chord(t);
                let explicit_none = t.is_empty() || t.eq_ignore_ascii_case("none") || t == "无";
                if explicit_none || ch.trigger != MouseTrigger::None {
                    let pm = &mut self.config.pin_mouse;
                    match idx {
                        0 => pm.zoom = ch,
                        1 => pm.fine_zoom = ch,
                        2 => pm.adjust_opacity = ch,
                        3 => pm.reset_zoom_opacity = ch,
                        4 => pm.close_pin = ch,
                        5 => pm.copy_and_close = ch,
                        6 => pm.destroy_pin = ch,
                        7 => pm.copy_content = ch,
                        8 => pm.copy_text = ch,
                        9 => pm.select_thumbnail_roi = ch,
                        10 => pm.toggle_thumbnail = ch,
                        11 => pm.pan_thumbnail = ch,
                        12 => pm.open_context_menu = ch,
                        13 => pm.toggle_annotation_toolbar = ch,
                        14 => pm.move_or_resize = ch,
                        15 => pm.move_ignoring_text = ch,
                        16 => pm.drag_out_content = ch,
                        17 => pm.multi_select = ch,
                        _ => {}
                    }
                }
            }
            InputId::GlobalMouse(idx) => {
                let t = val.trim();
                let ch = parse_mouse_chord(t);
                let explicit_none = t.is_empty() || t.eq_ignore_ascii_case("none") || t == "无";
                if explicit_none || ch.trigger != MouseTrigger::None {
                    let gm = &mut self.config.global_mouse;
                    match idx {
                        0 => gm.capture_and_pin = ch,
                        1 => gm.capture_and_copy = ch,
                        2 => gm.capture_and_copy_text = ch,
                        3 => gm.capture_and_quick_save = ch,
                        4 => gm.capture_and_translate = ch,
                        5 => gm.capture_and_edit = ch,
                        6 => gm.capture_and_save = ch,
                        7 => gm.capture_long_shot = ch,
                        8 => gm.capture_gif = ch,
                        9 => gm.capture_formula = ch,
                        _ => {}
                    }
                }
            }
            InputId::GlobalMouseIgnoreApps => {
                self.config.global_mouse.ignore_apps = parse_csv(val);
            }
            InputId::ActionName => {
                if let Some(entry) = self
                    .config
                    .shortcuts
                    .actions
                    .get_mut(self.selected_action_idx)
                {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        entry.name = trimmed.to_string();
                    }
                }
            }
            InputId::ActionIgnoreApps => {
                if let Some(entry) = self
                    .config
                    .shortcuts
                    .actions
                    .get_mut(self.selected_action_idx)
                {
                    entry.ignore_apps = parse_csv(val);
                }
            }
            InputId::ActionScriptCode => {
                if let Some(entry) = self
                    .config
                    .shortcuts
                    .actions
                    .get_mut(self.selected_action_idx)
                {
                    entry.script_code = val.to_string();
                }
            }
            InputId::GlobalShortcutIgnoreApps => {
                self.config.shortcuts.global_ignore_apps = parse_csv(val);
            }
            InputId::SyncIntervalMins => {
                if let Ok(v) = val.trim().parse::<u32>() {
                    if committing || v >= 1 {
                        self.config.sync.sync_interval_mins = v.max(1);
                    }
                }
            }
            InputId::SyncEndpoint
            | InputId::SyncUser
            | InputId::SyncPass
            | InputId::SyncBucket
            | InputId::SyncRegion => {
                let mut ep = self.get_config_input_value(InputId::SyncEndpoint);
                let mut user = self.get_config_input_value(InputId::SyncUser);
                let mut pass = self.get_config_input_value(InputId::SyncPass);
                let mut bucket = self.get_config_input_value(InputId::SyncBucket);
                let mut region = self.get_config_input_value(InputId::SyncRegion);
                let v = val.to_string();
                match id {
                    InputId::SyncEndpoint => ep = v,
                    InputId::SyncUser => user = v,
                    InputId::SyncPass => pass = v,
                    InputId::SyncBucket => bucket = v,
                    InputId::SyncRegion => region = v,
                    _ => {}
                }
                apply_sync_backend_fields(
                    &mut self.config.sync.backend,
                    &ep,
                    &user,
                    &pass,
                    &bucket,
                    &region,
                );
            }
        }
        if id != InputId::SearchQuery {
            self.mark_config_dirty();
        }
    }
}

/// Fluent declarative card & row layout builder for the right main canvas.
struct CanvasBuilder<'a> {
    fonts: &'a FontSet,
    x: f32,
    w: f32,
    y: f32,
    dirty_keys: &'a HashSet<String>,
    bold_dirty: bool,
    search_lower: String,
    cards: Vec<CardBox>,
    widgets: Vec<LayoutWidget>,
    // Active card accumulator
    card_open: bool,
    card_top: f32,
    card_title: String,
    card_subtitle: String,
    card_badge: Option<&'static str>,
    card_header_h: f32,
    card_dividers: Vec<f32>,
    card_row_count: usize,
}

impl<'a> CanvasBuilder<'a> {
    fn new(
        fonts: &'a FontSet,
        x: f32,
        w: f32,
        start_y: f32,
        dirty_keys: &'a HashSet<String>,
        bold_dirty: bool,
        search_query: &str,
    ) -> Self {
        Self {
            fonts,
            x,
            w,
            y: start_y,
            dirty_keys,
            bold_dirty,
            search_lower: search_query.trim().to_lowercase(),
            cards: Vec::new(),
            widgets: Vec::new(),
            card_open: false,
            card_top: 0.0,
            card_title: String::new(),
            card_subtitle: String::new(),
            card_badge: None,
            card_header_h: 0.0,
            card_dividers: Vec::new(),
            card_row_count: 0,
        }
    }

    fn matches_search(&self, label: &str, desc: &str) -> bool {
        if self.search_lower.is_empty() {
            return true;
        }
        label.to_lowercase().contains(&self.search_lower)
            || desc.to_lowercase().contains(&self.search_lower)
            || self.card_title.to_lowercase().contains(&self.search_lower)
    }

    fn begin_card(&mut self, title: impl Into<String>, subtitle: impl Into<String>, badge: Option<&'static str>) {
        if self.card_open {
            self.end_card();
        }
        self.card_open = true;
        self.card_top = self.y;
        self.card_title = title.into();
        self.card_subtitle = subtitle.into();
        self.card_badge = badge;
        self.card_header_h = if self.card_title.is_empty() {
            0.0
        } else if self.card_subtitle.is_empty() {
            42.0
        } else {
            36.0 + self.fonts.desc_height(&self.card_subtitle, self.w - CARD_PAD_X * 2.0)
        };
        self.card_dividers.clear();
        self.card_row_count = 0;
        self.y += self.card_header_h;
    }

    fn end_card(&mut self) {
        if !self.card_open {
            return;
        }
        self.card_open = false;
        if self.card_row_count == 0 {
            // Rewind completely when search filtered out all rows inside this card
            self.y = self.card_top;
            return;
        }
        let rect = Rect::new(self.x, self.card_top, self.w, self.y - self.card_top);
        self.cards.push(CardBox {
            rect,
            title: std::mem::take(&mut self.card_title),
            subtitle: std::mem::take(&mut self.card_subtitle),
            header_h: self.card_header_h,
            dividers_y: std::mem::take(&mut self.card_dividers),
            badge: self.card_badge.take(),
        });
        self.y += 16.0;
    }

    fn push_row_divider_if_needed(&mut self) {
        if self.card_open && (self.card_row_count > 0 || self.card_header_h > 0.0) {
            self.card_dividers.push(self.y);
        }
        self.card_row_count += 1;
    }

    fn stacked_header(&self, label: &str, desc: &str, reserve: f32) -> (f32, f32) {
        if label.is_empty() {
            return (12.0, 0.0);
        }
        let width = self.w - 2.0 * CARD_PAD_X;
        // Leave room for the dirty dot even when a live edit changes the label weight.
        let title = self.fonts.measure(label, &self.fonts.row_title_bold, width - reserve - 11.0);
        let title_h = title.height.ceil().max(20.0);
        let rest = if desc.is_empty() { 16.0 } else { 14.0 + self.fonts.desc_height(desc, width) };
        (title_h + rest, title_h)
    }

    // Keep the normal right-aligned row unless the label or description needs the full width.
    fn control_row(&self, label: &str, desc: &str, width: f32, height: f32, tag: bool) -> (Rect, Rect, f32) {
        let inner = self.w - 2.0 * CARD_PAD_X;
        let text_w = inner - width - 16.0;
        let reserve = if tag { 66.0 } else { 0.0 };
        let title_w = self.fonts.width(label, &self.fonts.row_title_bold) + 11.0 + reserve;
        let (h, control, title_h) = if text_w < title_w || (!desc.is_empty() && text_w < 144.0) {
            let (header, title_h) = self.stacked_header(label, desc, reserve);
            let ctrl = Rect::new(self.x + CARD_PAD_X, self.y + header, width.min(inner), height);
            (header + height + 10.0, ctrl, title_h)
        } else {
            let h = if desc.is_empty() { 50.0 } else { 40.0 + self.fonts.desc_height(desc, text_w) };
            let ctrl = Rect::new(self.x + self.w - CARD_PAD_X - width, self.y + (h - height) * 0.5, width, height);
            (h, ctrl, 20.0)
        };
        (Rect::new(self.x, self.y, self.w, h), control, title_h)
    }

    fn add_toggle(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        checked: bool,
        green_style: bool,
        setter: fn(&mut AppConfig, bool),
    ) {
        self.add_toggle_ex(label, desc, key, checked, green_style, None, false, setter);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_toggle_ex(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        checked: bool,
        green_style: bool,
        pill_tag: Option<&'static str>,
        _rebuild: bool,
        setter: fn(&mut AppConfig, bool),
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let (sw_w, sw_h) = if green_style { (40.0, 22.0) } else { (44.0, 24.0) };
        let (row_rect, ctrl_rect, title_h) = self.control_row(label, desc, sw_w, sw_h, pill_tag.is_some());
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag,
            kind: WidgetKind::Toggle {
                checked,
                green_style,
                setter,
            },
        });
        self.y += row_rect.h;
    }

    #[allow(clippy::too_many_arguments)]
    fn add_segmented(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        options: &[&'static str],
        selected: usize,
        _rebuild: bool,
        setter: fn(&mut AppConfig, usize),
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let n = options.len().max(1) as f32;
        let widest = options.iter().map(|s| self.fonts.width(s, &self.fonts.segment)).fold(0.0, f32::max);
        let seg_w = ((widest + 16.0).max(60.0) * n + 4.0).min(self.w - 2.0 * CARD_PAD_X);
        let cell_w = (seg_w - 4.0) / n;
        let seg_h = if widest > cell_w {
            options.iter().map(|s| self.fonts.measure(s, &self.fonts.segment, cell_w).height.ceil() + 12.0)
                .fold(30.0, f32::max)
        } else {
            30.0
        };
        let (row_rect, ctrl_rect, title_h) = self.control_row(label, desc, seg_w, seg_h, false);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::Segmented {
                options: options.to_vec(),
                selected,
                setter,
            },
        });
        self.y += row_rect.h;
    }

    #[allow(clippy::too_many_arguments)]
    fn add_slider(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        unit: &'static str,
        setter: fn(&mut AppConfig, f32),
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let (row_rect, ctrl_rect, title_h) = self.control_row(label, desc, 224.0, 28.0, false);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::Slider {
                value,
                min,
                max,
                step,
                unit,
                setter,
            },
        });
        self.y += row_rect.h;
    }

    fn add_toolbar_preview_strip(&mut self) {
        if !self.matches_search("工具栏实时预览", "模块化 图标大小 主栏 更多 胶囊") {
            return;
        }
        self.push_row_divider_if_needed();
        let row_h = 118.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(self.x + CARD_PAD_X, self.y + 10.0, self.w - CARD_PAD_X * 2.0, row_h - 20.0);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h: 0.0,
            label: String::new(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::ToolbarPreviewStrip,
        });
        self.y += row_h;
    }

    fn add_toolbar_icon_size_slider(&mut self, px: u8) {
        let label = "工具栏图标大小";
        let desc = "无级调节 16–36 px 矢量图标与按钮热区，上方预览实时缩放";
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let (header, title_h) = self.stacked_header(label, desc, 162.0);
        let header = header + 7.0; // clear the 24 DIP readout pill
        let width = self.w - 2.0 * CARD_PAD_X;
        let height = if width < 354.0 { 68.0 } else { 34.0 };
        let row_h = header + height + 10.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(self.x + CARD_PAD_X, self.y + header, width, height);
        let key = "screenshot.toolbar_modules.icon_size_px";
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::ToolbarIconSizeSlider {
                value: px.clamp(
                    ToolbarModulesConfig::MIN_ICON_SIZE_PX,
                    ToolbarModulesConfig::MAX_ICON_SIZE_PX,
                ) as f32,
            },
        });
        self.y += row_h;
    }

    fn add_module_group_header(&mut self, title: &'static str, visible_count: usize, total_count: usize) {
        self.push_row_divider_if_needed();
        let row_h = 30.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(self.x + CARD_PAD_X, self.y, self.w - CARD_PAD_X * 2.0, row_h);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h: 0.0,
            label: String::new(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::ModuleGroupHeader {
                title,
                visible_count,
                total_count,
            },
        });
        self.y += row_h;
    }

    fn add_toolbar_module_row(
        &mut self,
        id: ToolbarModuleId,
        visibility: ToolbarModuleVisibility,
        can_move_up: bool,
        can_move_down: bool,
    ) {
        self.push_row_divider_if_needed();
        let row_h = if self.w - 2.0 * CARD_PAD_X < 390.0 { 78.0 } else { 42.0 };
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(self.x + CARD_PAD_X, self.y, self.w - CARD_PAD_X * 2.0, row_h);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h: 0.0,
            label: String::new(),
            desc: String::new(),
            config_key: "screenshot.toolbar_modules.modules",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::ToolbarModuleRow {
                id,
                visibility,
                can_move_up,
                can_move_down,
            },
        });
        self.y += row_h;
    }

    #[allow(clippy::too_many_arguments)]
    fn add_dropdown(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        options: &[&str],
        selected: usize,
        width: f32,
        setter: DropdownSetter,
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let width = options.iter().map(|s| self.fonts.width(s, &self.fonts.row_title_bold) + 46.0)
            .fold(width, f32::max);
        let (row_rect, ctrl_rect, title_h) = self.control_row(label, desc, width, 32.0, false);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::Dropdown {
                menu_width: width,
                options: options.iter().map(|s| (*s).to_string()).collect(),
                selected,
                setter,
            },
        });
        self.y += row_rect.h;
    }

    #[allow(clippy::too_many_arguments)]
    fn add_text_input(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        id: InputId,
        value: String,
        placeholder: &'static str,
        mono: bool,
        masked: bool,
        width: f32,
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let (row_rect, ctrl_rect, title_h) = self.control_row(label, desc, width, 32.0, false);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::TextInput {
                id,
                value,
                placeholder,
                mono,
                masked,
            },
        });
        self.y += row_rect.h;
    }

    fn add_path_input(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        id: InputId,
        value: String,
        placeholder: &'static str,
        target: FolderTarget,
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let (header, title_h) = self.stacked_header(label, desc, 0.0);
        let row_h = header + 44.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(self.x + CARD_PAD_X, self.y + header, self.w - 2.0 * CARD_PAD_X, 32.0);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::PathInput {
                id,
                value,
                placeholder,
                target,
            },
        });
        self.y += row_h;
    }

    #[allow(clippy::too_many_arguments)]
    fn add_color_swatch(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        target: ColorPickerTarget,
        color: RgbaColor,
        include_alpha: bool,
        allow_reset_accent: bool,
        is_following_accent: bool,
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let ctrl_w = if allow_reset_accent && !is_following_accent { 218.0 } else { 138.0 };
        let (row_rect, ctrl_rect, title_h) = self.control_row(label, desc, ctrl_w, 32.0, false);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::ColorSwatch {
                target,
                color,
                include_alpha,
                allow_reset_accent,
                is_following_accent,
            },
        });
        self.y += row_rect.h;
    }

    // Store wrapped positions once so painting and hit testing always use the same cells.
    fn flow_row(&self, header: f32, height: f32, widths: impl Iterator<Item = f32>) -> (Rect, Vec<Rect>) {
        let mut area = Rect::new(self.x + CARD_PAD_X, self.y + header, self.w - 2.0 * CARD_PAD_X, height);
        let mut x = area.x;
        let cells = widths.map(|w| {
            let w = w.min(area.w);
            if x > area.x && x + w > area.right() + 0.01 {
                x = area.x;
                area.h += height + 10.0;
            }
            let rect = Rect::new(x, area.bottom() - height, w, height);
            x += w + 10.0;
            rect
        }).collect();
        (area, cells)
    }

    fn tile_width(&self, count: usize, min_w: f32) -> f32 {
        let width = self.w - 2.0 * CARD_PAD_X;
        let cell = (width + 10.0) / count.max(1) as f32 - 10.0;
        if cell < min_w { width } else { cell }
    }

    fn add_choice_cards(
        &mut self,
        label: &str,
        desc: &str,
        key: &'static str,
        cards: Vec<ChoiceCardSpec>,
        selected: usize,
        action: ChoiceAction,
    ) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let (header, title_h) = self.stacked_header(label, desc, 0.0);
        let min_w = cards.iter().map(|c| self.fonts.width(c.title, &self.fonts.row_title_bold) + 76.0)
            .fold(0.0, f32::max);
        let width = self.tile_width(cards.len(), min_w);
        let height = cards.iter().map(|c| self.fonts.desc_height(c.subtitle, width - 24.0) + 52.0)
            .fold(74.0, f32::max);
        let (ctrl_rect, cells) = self.flow_row(header, height, cards.iter().map(|_| width));
        let row_h = header + ctrl_rect.h + 16.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: key,
            is_dirty: is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, key),
            pill_tag: None,
            kind: WidgetKind::ChoiceCards {
                cards: cards.into_iter().zip(cells).collect(),
                selected,
                action,
            },
        });
        self.y += row_h;
    }

    fn add_toggle_chips(&mut self, label: &str, desc: &str, chips: Vec<ToggleChipSpec>) {
        if !self.matches_search(label, desc) {
            return;
        }
        self.push_row_divider_if_needed();
        let (header_h, title_h) = self.stacked_header(label, desc, 0.0);
        let inner_w = self.w - CARD_PAD_X * 2.0;
        // Compute wrapping rows for chip heights
        let mut cx = 0.0f32;
        let mut lines = 1usize;
        for ch in &chips {
            let cw = chip_width(ch.label);
            if cx > 0.0 && cx + cw > inner_w {
                lines += 1;
                cx = 0.0;
            }
            cx += cw + 8.0;
        }
        let chips_h = lines as f32 * 30.0 + (lines.saturating_sub(1)) as f32 * 8.0;
        let row_h = header_h + chips_h + 14.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(self.x + CARD_PAD_X, self.y + header_h, inner_w, chips_h);
        let any_chip_dirty = chips
            .iter()
            .any(|ch| is_dirty_key_in_set(self.dirty_keys, self.bold_dirty, ch.config_key));
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: desc.to_string(),
            config_key: "",
            is_dirty: any_chip_dirty,
            pill_tag: None,
            kind: WidgetKind::ToggleChips { chips },
        });
        self.y += row_h;
    }



    fn add_button_row(&mut self, buttons: Vec<(String, BtnVariant, SpecialAction, f32)>) {
        if !self.search_lower.is_empty() && self.card_row_count == 0 {
            let any_match = buttons
                .iter()
                .any(|(l, _, _, _)| l.to_lowercase().contains(&self.search_lower));
            if !any_match && !self.card_title.to_lowercase().contains(&self.search_lower) {
                return;
            }
        }
        self.push_row_divider_if_needed();
        let (ctrl_rect, cells) = self.flow_row(11.0, 32.0, buttons.iter().map(|b| b.3));
        let buttons = buttons.into_iter().zip(cells)
            .map(|((label, variant, action, _), rect)| (label, variant, action, rect)).collect();
        let row_h = ctrl_rect.h + 22.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h: 0.0,
            label: String::new(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::ButtonRow { buttons },
        });
        self.y += row_h;
    }

    fn add_status_banner(
        &mut self,
        text: impl Into<String>,
        tone: StatusTone,
        action_btn: Option<(String, BtnVariant, SpecialAction)>,
    ) {
        let text = text.into();
        if !self.search_lower.is_empty()
            && self.card_row_count == 0
            && !text.to_lowercase().contains(&self.search_lower)
            && !self.card_title.to_lowercase().contains(&self.search_lower)
        {
            return;
        }
        self.push_row_divider_if_needed();
        let width = self.w - 2.0 * CARD_PAD_X;
        let button_w = action_btn.as_ref().map_or(0.0, |(label, _, _)| {
            (self.fonts.width(label, &self.fonts.body_center) + 24.0).max(94.0).min(width - 12.0)
        });
        let stacked = button_w > 0.0 && width - button_w < 160.0;
        let text_w = width - if stacked || action_btn.is_none() { 37.0 } else { 41.0 + button_w };
        let text_h = (self.fonts.desc_height(&text, text_w) + 12.0).max(36.0);
        let height = text_h + if stacked { 32.0 } else { 0.0 };
        let row_h = height + 18.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(self.x + CARD_PAD_X, self.y + 9.0, width, height);
        let text_rect = Rect::new(ctrl_rect.x + 25.0, ctrl_rect.y, text_w, text_h);
        let action_btn = action_btn.map(|(label, variant, action)| {
            let y = if stacked { text_rect.bottom() } else { ctrl_rect.y + (height - 28.0) * 0.5 };
            let rect = Rect::new(ctrl_rect.right() - 6.0 - button_w, y, button_w, 28.0);
            (label, variant, action, rect)
        });
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h: 0.0,
            label: String::new(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::StatusBanner {
                text,
                text_rect,
                tone,
                action_btn,
            },
        });
        self.y += row_h;
    }

    fn add_selectable_list(
        &mut self,
        list_id: ListId,
        items: Vec<ListRowItem>,
        row_h: f32,
    ) {
        self.push_row_divider_if_needed();
        let row_h = if self.w - 2.0 * CARD_PAD_X < 470.0 { 62.0 } else { row_h };
        let list_h = (items.len().max(1) as f32 * row_h) + 8.0;
        let row_h_total = list_h + 20.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h_total);
        let ctrl_rect = Rect::new(
            self.x + CARD_PAD_X,
            self.y + 10.0,
            self.w - CARD_PAD_X * 2.0,
            list_h,
        );
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h: 0.0,
            label: String::new(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::SelectableList { list_id, items, row_h },
        });
        self.y += row_h_total;
    }

    fn add_code_box(&mut self, label: &str, id: Option<InputId>, text: String, height: f32, read_only: bool) {
        if !self.matches_search(label, "") && !self.search_lower.is_empty() && !text.to_lowercase().contains(&self.search_lower) {
            return;
        }
        self.push_row_divider_if_needed();
        let (header_h, title_h) = self.stacked_header(label, "", 0.0);
        let width = self.w - 2.0 * CARD_PAD_X - 24.0;
        let height = height.max(self.fonts.measure(&text, &self.fonts.mono, width).height.ceil() + 20.0);
        let row_h = header_h + height + 14.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(
            self.x + CARD_PAD_X,
            self.y + header_h,
            self.w - CARD_PAD_X * 2.0,
            height,
        );
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::CodeBox {
                id,
                text,
                read_only,
            },
        });
        self.y += row_h;
    }

    fn add_kpi_grid(&mut self, tiles: Vec<KpiTileSpec>) {
        self.push_row_divider_if_needed();
        let min_w = tiles.iter().map(|t| {
            let value = format!("{} {}", t.value, t.unit);
            self.fonts.width(t.label, &self.fonts.desc).max(self.fonts.width(&value, &self.fonts.kpi_num)) + 30.0
        }).fold(0.0, f32::max);
        let width = self.tile_width(tiles.len(), min_w);
        let (ctrl_rect, cells) = self.flow_row(14.0, 76.0, tiles.iter().map(|_| width));
        let row_h = ctrl_rect.h + 28.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h: 0.0,
            label: String::new(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::KpiGrid { tiles: tiles.into_iter().zip(cells).collect() },
        });
        self.y += row_h;
    }

    fn add_info_text(&mut self, label: &str, text: impl Into<String>, mono: bool, lines: usize) {
        let text = text.into();
        if !self.matches_search(label, &text) {
            return;
        }
        self.push_row_divider_if_needed();
        let fmt = if mono { &self.fonts.mono } else { &self.fonts.body };
        let measured = self.fonts.measure(&text, fmt, self.w - 2.0 * CARD_PAD_X);
        let text_h = ((lines.max(1) as f32) * 19.0).max(measured.height.ceil()) + 4.0;
        let (header_h, title_h) = self.stacked_header(label, "", 0.0);
        let row_h = header_h + text_h + 12.0;
        let row_rect = Rect::new(self.x, self.y, self.w, row_h);
        let ctrl_rect = Rect::new(
            self.x + CARD_PAD_X,
            self.y + header_h,
            self.w - CARD_PAD_X * 2.0,
            text_h,
        );
        self.widgets.push(LayoutWidget {
            row_rect,
            ctrl_rect,
            title_h,
            label: label.to_string(),
            desc: String::new(),
            config_key: "",
            is_dirty: false,
            pill_tag: None,
            kind: WidgetKind::InfoText { text, mono },
        });
        self.y += row_h;
    }
}

fn path_input_rects(cr: Rect) -> (Rect, Rect, Rect) {
    let open = Rect::new(cr.right() - 66.0, cr.y, 66.0, cr.h);
    let browse = Rect::new(open.x - 78.0, cr.y, 70.0, cr.h);
    (Rect::new(cr.x, cr.y, browse.x - cr.x - 8.0, cr.h), browse, open)
}


fn chip_width(label: &str) -> f32 {
    let units: f32 = label
        .chars()
        .map(|c| if c.is_ascii() { 6.8 } else { 11.8 })
        .sum();
    (units + 34.0).max(68.0)
}

#[cfg(test)]
fn build_page_layout(state: &SettingsUiState, win_w: f32, win_h: f32) -> PageLayout {
    let factory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.unwrap();
    let fonts = FontSet::create(&factory, &state.config.appearance.theme_font).unwrap();
    layout_with_fonts(state, win_w, win_h, &fonts)
}

/// Builds the complete chrome + active tab (or search results) layout for `(win_w, win_h)` in DIPs.
fn layout_with_fonts(state: &SettingsUiState, win_w: f32, win_h: f32, fonts: &FontSet) -> PageLayout {
    // Preserve the full navigation labels until only the tab icons fit alongside the controls.
    let sidebar_w = if win_w < 600.0 { 56.0 } else { (win_w - 566.0).clamp(176.0, SIDEBAR_W) };
    let sidebar_pane = Rect::new(SHELL_PAD, SHELL_PAD, sidebar_w, win_h - SHELL_PAD * 2.0);
    let main_x = sidebar_pane.right() + PANE_GAP;
    let main_pane = Rect::new(
        main_x,
        SHELL_PAD,
        win_w - main_x - SHELL_PAD,
        sidebar_pane.h,
    );

    let brand_rect = Rect::new(sidebar_pane.x, sidebar_pane.y, sidebar_pane.w, TOPBAR_H);
    let sidebar_footer = Rect::new(
        sidebar_pane.x,
        sidebar_pane.bottom() - FOOTER_H,
        sidebar_pane.w,
        FOOTER_H,
    );
    let sidebar_nav_viewport = Rect::new(
        sidebar_pane.x,
        brand_rect.bottom(),
        sidebar_pane.w,
        sidebar_footer.y - brand_rect.bottom(),
    );

    // 13 Sidebar Nav Item rects (in sidebar scroll coordinates)
    let nav_item_h = 34.0;
    let nav_gap = 3.0;
    let mut nav_rects = Vec::with_capacity(SETTINGS_TABS.len());
    let mut ny = 8.0;
    for _ in 0..SETTINGS_TABS.len() {
        nav_rects.push(Rect::new(
            sidebar_pane.x + 8.0,
            sidebar_nav_viewport.y + ny - state.nav_scroll_y,
            sidebar_pane.w - 16.0,
            nav_item_h,
        ));
        ny += nav_item_h + nav_gap;
    }
    let nav_content_h = ny + 6.0;

    let footer_w = if sidebar_w < SIDEBAR_W { 40.0 } else { 62.0 };
    let footer_theme_btn = Rect::new(
        sidebar_footer.right() - footer_w - if sidebar_w < SIDEBAR_W { 8.0 } else { 12.0 },
        sidebar_footer.y + 8.0,
        footer_w,
        24.0,
    );

    // Right Main Pane: Topbar + Scrollable Canvas + Sticky Bottom Action Bar
    let topbar_rect = Rect::new(main_pane.x, main_pane.y, main_pane.w, TOPBAR_H);
    let bottom_bar = Rect::new(
        main_pane.x,
        main_pane.bottom() - BOTTOM_BAR_H,
        main_pane.w,
        BOTTOM_BAR_H,
    );
    let content_viewport = Rect::new(
        main_pane.x,
        topbar_rect.bottom(),
        main_pane.w,
        bottom_bar.y - topbar_rect.bottom(),
    );

    // Topbar right cluster: [Search] [Theme Seg: 跟随|浅色|深色] | [─] [▢] [×]
    let cap_sz = if main_pane.w < 390.0 { 26.0 } else { 32.0 };
    let cap_gap = 2.0;
    let cap_y = topbar_rect.y + (TOPBAR_H - cap_sz) * 0.5;
    let caption_close = Rect::new(topbar_rect.right() - 8.0 - cap_sz, cap_y, cap_sz, cap_sz);
    let caption_max = Rect::new(caption_close.x - cap_gap - cap_sz, cap_y, cap_sz, cap_sz);
    let caption_min = Rect::new(caption_max.x - cap_gap - cap_sz, cap_y, cap_sz, cap_sz);

    let seg_w = (main_pane.w - 280.0).clamp(96.0, 132.0);
    let seg_h = 28.0;
    let topbar_theme_track = Rect::new(
        caption_min.x - 16.0 - seg_w,
        topbar_rect.y + (TOPBAR_H - seg_h) * 0.5,
        seg_w,
        seg_h,
    );
    let one_seg_w = (seg_w - 4.0) / 3.0;
    let topbar_theme_segs = [
        Rect::new(topbar_theme_track.x + 2.0, topbar_theme_track.y + 2.0, one_seg_w, seg_h - 4.0),
        Rect::new(topbar_theme_track.x + 2.0 + one_seg_w, topbar_theme_track.y + 2.0, one_seg_w, seg_h - 4.0),
        Rect::new(topbar_theme_track.x + 2.0 + one_seg_w * 2.0, topbar_theme_track.y + 2.0, one_seg_w, seg_h - 4.0),
    ];

    let search_w = (main_pane.w - 460.0).clamp(136.0, 212.0)
        .min(topbar_theme_track.x - main_pane.x - 22.0);
    let search_h = 28.0;
    let search_rect = Rect::new(
        topbar_theme_track.x - 10.0 - search_w,
        topbar_rect.y + (TOPBAR_H - search_h) * 0.5,
        search_w,
        search_h,
    );
    let search_clear_rect = if !state.search_query.is_empty() {
        Some(Rect::new(
            search_rect.right() - 24.0,
            search_rect.y + 4.0,
            20.0,
            20.0,
        ))
    } else {
        None
    };

    // Bottom Sticky Bar Buttons
    let b_y = bottom_bar.y + (BOTTOM_BAR_H - 32.0) * 0.5;
    let (pad, gap, restore_w, action_w, ok_w) = if bottom_bar.w >= 536.0 {
        (20.0, 8.0, 108.0, 78.0, 88.0)
    } else {
        let restore = (bottom_bar.w * 0.23).clamp(82.0, 104.0);
        let action = ((bottom_bar.w - restore * 2.0 - 40.0) / 3.0).min(76.0);
        (8.0, 6.0, restore, action, action)
    };
    let btn_restore_page = Rect::new(bottom_bar.x + pad, b_y, restore_w, 32.0);
    let btn_restore_all = Rect::new(btn_restore_page.right() + gap, b_y, restore_w, 32.0);
    let btn_ok = Rect::new(bottom_bar.right() - pad - ok_w, b_y, ok_w, 32.0);
    let btn_apply = Rect::new(btn_ok.x - gap - action_w, b_y, action_w, 32.0);
    let btn_cancel = Rect::new(btn_apply.x - gap - action_w, b_y, action_w, 32.0);

    // Content column centered inside viewport (max-w 896 DIP)
    let pad_x = if main_pane.w < 536.0 { 12.0 } else { CANVAS_PAD_X };
    let avail_w = content_viewport.w - pad_x * 2.0;
    let col_w = avail_w.min(CONTENT_MAX_W);
    let col_x = content_viewport.x + (content_viewport.w - col_w) * 0.5;

    let dirty_keys = &state.modified_keys;
    let bold_dirty = state.config.sync.bold_non_default_items;
    let active_info = SETTINGS_TABS
        .iter()
        .find(|t| t.id == state.active_tab)
        .unwrap_or(&SETTINGS_TABS[0]);
    let visual = tab_visual_meta(state.active_tab);

    let mut hero = HeroHeader {
        rect: Rect::new(col_x, CANVAS_PAD_Y, col_w, 50.0),
        icon: visual.icon,
        title: if state.search_query.trim().is_empty() {
            active_info.title_zh.to_string()
        } else {
            format!("搜索「{}」", state.search_query.trim())
        },
        subtitle: if state.search_query.trim().is_empty() {
            visual.subtitle.to_string()
        } else {
            "匹配结果（支持跨全部 13 个分组即时定位）".to_string()
        },
        badge: match state.active_tab {
            SettingsTabId::Performance => Some(APP_VERSION_TAG),
            _ => None,
        },
    };

    hero.rect.h = 30.0 + fonts.desc_height(&hero.subtitle, col_w - 60.0).max(20.0);
    let start_y = hero.rect.bottom() + 18.0;
    let mut b = CanvasBuilder::new(fonts, col_x, col_w, start_y, dirty_keys, bold_dirty, &state.search_query);

    populate_tab_cards(state, state.active_tab, &mut b);
    if !state.search_query.trim().is_empty() {
        // A function may have both a global binding and a shortcut inside a tool.
        let related = match state.active_tab {
            SettingsTabId::ShortcutsActions => Some(SettingsTabId::BuiltInShortcuts),
            SettingsTabId::BuiltInShortcuts => Some(SettingsTabId::ShortcutsActions),
            _ => None,
        };
        if let Some(tab) = related {
            populate_tab_cards(state, tab, &mut b);
        }
        if b.cards.is_empty() {
            for tab in &SETTINGS_TABS {
                if tab.id != state.active_tab && Some(tab.id) != related {
                    populate_tab_cards(state, tab.id, &mut b);
                }
            }
        }
        if b.cards.is_empty() {
            b.begin_card("未找到匹配的设置项", "", None);
            b.add_status_banner(
                format!("没有找到包含「{}」的配置项，可尝试搜索：翻译、代理、主题、PrtSc、水印、云同步、HDR。", state.search_query.trim()),
                StatusTone::Neutral,
                None,
            );
            b.end_card();
        }
    }

    let content_h = (b.y + 14.0).max(content_viewport.h);

    // Custom 6 DIP overlay scrollbar metrics
    let (scrollbar_track, scrollbar_thumb) = if content_h > content_viewport.h + 1.0 {
        let track = Rect::new(
            content_viewport.right() - 9.0,
            content_viewport.y + 8.0,
            6.0,
            (content_viewport.h - 16.0).max(24.0),
        );
        let ratio = (content_viewport.h / content_h).clamp(0.08, 1.0);
        let thumb_h = (track.h * ratio).max(28.0);
        let max_scroll = (content_h - content_viewport.h).max(1.0);
        let frac = (state.scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = track.y + (track.h - thumb_h) * frac;
        (Some(track), Some(Rect::new(track.x, thumb_y, track.w, thumb_h)))
    } else {
        (None, None)
    };

    let mut layout = PageLayout {
        win_w,
        win_h,
        sidebar_pane,
        main_pane,
        brand_rect,
        sidebar_nav_viewport,
        sidebar_footer,
        topbar_rect,
        content_viewport,
        bottom_bar,
        nav_rects,
        nav_content_h,
        footer_theme_btn,
        search_rect,
        search_clear_rect,
        topbar_theme_track,
        topbar_theme_segs,
        caption_min,
        caption_max,
        caption_close,
        btn_restore_page,
        btn_restore_all,
        btn_cancel,
        btn_apply,
        btn_ok,
        hero,
        cards: b.cards,
        widgets: b.widgets,
        content_h,
        scrollbar_track,
        scrollbar_thumb,
    };
    layout.update_scroll_metrics(state.scroll_y, state.nav_scroll_y);
    layout
}

impl PageLayout {
    /// Updates scroll-dependent geometry (`nav_rects`, `scrollbar_track`, `scrollbar_thumb`) in O(1)
    /// WITHOUT rebuilding cards, widgets, or strings!
    fn update_scroll_metrics(&mut self, scroll_y: f32, nav_scroll_y: f32) {
        let nav_item_h = 34.0;
        let nav_gap = 3.0;
        let mut ny = 8.0;
        for rect in &mut self.nav_rects {
            rect.y = self.sidebar_nav_viewport.y + ny - nav_scroll_y;
            ny += nav_item_h + nav_gap;
        }
        if self.content_h > self.content_viewport.h + 1.0 {
            let track = Rect::new(
                self.content_viewport.right() - 9.0,
                self.content_viewport.y + 8.0,
                6.0,
                (self.content_viewport.h - 16.0).max(24.0),
            );
            let ratio = (self.content_viewport.h / self.content_h).clamp(0.08, 1.0);
            let thumb_h = (track.h * ratio).max(28.0);
            let max_scroll = (self.content_h - self.content_viewport.h).max(1.0);
            let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
            let thumb_y = track.y + (track.h - thumb_h) * frac;
            self.scrollbar_track = Some(track);
            self.scrollbar_thumb = Some(Rect::new(track.x, thumb_y, track.w, thumb_h));
        } else {
            self.scrollbar_track = None;
            self.scrollbar_thumb = None;
        }
    }
}

fn populate_tab_cards(state: &SettingsUiState, tab: SettingsTabId, b: &mut CanvasBuilder<'_>) {
    match tab {
        SettingsTabId::System => build_tab_system(state, b),
        SettingsTabId::Appearance => build_tab_appearance(state, b),
        SettingsTabId::Screenshot => build_tab_screenshot(state, b),
        SettingsTabId::Pin => build_tab_pin(state, b),
        SettingsTabId::Annotation => build_tab_annotation(state, b),
        SettingsTabId::Save => build_tab_save(state, b),
        SettingsTabId::PinMouse => build_tab_pin_mouse(state, b),
        SettingsTabId::GlobalMouse => build_tab_global_mouse(state, b),
        SettingsTabId::ShortcutsActions => build_tab_shortcuts_actions(state, b),
        SettingsTabId::BuiltInShortcuts => build_tab_builtin_shortcuts(state, b),
        SettingsTabId::ScriptReference => build_tab_script_reference(state, b),
        SettingsTabId::ExportImportSync => build_tab_export_import_sync(state, b),
        SettingsTabId::Performance => build_tab_performance(state, b),
    }
}

fn add_software_update_card(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let c = &state.config.system;
    b.begin_card(
        "软件更新",
        "GitHub Releases 自动与手动在线更新，内置 SHA-256 完整性校验与无黑窗原子热替换",
        Some(APP_VERSION_TAG),
    );
    b.add_segmented(
        "更新方式",
        "自动更新将在后台静默下载校验后提示重启；弹窗提示在发现新版时提醒",
        "system.update_policy",
        &["自动更新", "弹窗提示", "不检查"],
        match c.update_policy {
            UpdatePolicy::AutoUpgrade => 0,
            UpdatePolicy::NotifyDialog => 1,
            UpdatePolicy::Disabled => 2,
        },
        false,
        |cfg, i| {
            cfg.system.update_policy = match i {
                0 => UpdatePolicy::AutoUpgrade,
                2 => UpdatePolicy::Disabled,
                _ => UpdatePolicy::NotifyDialog,
            };
        },
    );
    b.add_segmented(
        "更新通道",
        "正式版追踪稳定 GitHub Release；测试版可抢先体验预发布版本",
        "system.release_channel",
        &["正式版", "测试版"],
        usize::from(c.release_channel == ReleaseChannel::Beta),
        false,
        |cfg, i| {
            cfg.system.release_channel = if i == 1 {
                ReleaseChannel::Beta
            } else {
                ReleaseChannel::Stable
            };
        },
    );
    let status_text = state.update_status_msg.clone().unwrap_or_else(|| {
        if let Some(ref skipped) = c.skipped_version
            && !skipped.trim().is_empty()
        {
            format!("当前版本 {APP_VERSION_TAG} · 已跳过版本 v{skipped} · 更新源 GitHub Releases")
        } else {
            format!("当前版本 {APP_VERSION_TAG} · 更新源 GitHub Releases (Hukerr/SwiftPin)")
        }
    });
    let status_tone = if state.update_status_msg.is_some() {
        state.update_status_tone
    } else {
        StatusTone::Accent
    };
    b.add_status_banner(
        status_text,
        status_tone,
        Some((
            "立即检查更新".into(),
            BtnVariant::PrimaryGlass,
            SpecialAction::CheckForUpdates,
        )),
    );
    b.end_card();
}

// ---------- Tab 1: 系统 ----------
fn build_tab_system(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let c = &state.config.system;

    add_software_update_card(state, b);

    b.begin_card("常规与系统集成", "开机启动与资源管理器右键快捷入口", None);
    b.add_segmented(
        "资源管理器右键菜单",
        "在 Windows 右键菜单中直接将文件贴图到桌面",
        "system.explorer_context_menu",
        &["仅图像", "所有文件", "已禁用"],
        match c.explorer_context_menu {
            ExplorerContextMenuMode::ImagesOnly => 0,
            ExplorerContextMenuMode::AllFiles => 1,
            ExplorerContextMenuMode::Disabled => 2,
        },
        false,
        |cfg, i| {
            cfg.system.explorer_context_menu = match i {
                1 => ExplorerContextMenuMode::AllFiles,
                2 => ExplorerContextMenuMode::Disabled,
                _ => ExplorerContextMenuMode::ImagesOnly,
            };
        },
    );
    b.add_toggle(
        "开机自动启动",
        "登录 Windows 时以零负担托盘模式静默驻留 (< 5 MB)",
        "system.auto_start",
        c.auto_start,
        true,
        |cfg, v| cfg.system.auto_start = v,
    );
    b.add_toggle(
        "以管理员身份运行",
        "允许在高权限窗口（如任务管理器、UAC 界面）上方正常截图与贴图",
        "system.run_as_admin",
        c.run_as_admin,
        false,
        |cfg, v| cfg.system.run_as_admin = v,
    );
    b.add_toggle(
        "忽略复制宏 (防划词软件冲突)",
        "自动过滤划词翻译等软件模拟的极速 Ctrl+C，避免误污染剪贴板",
        "system.ignore_copy_macro",
        c.ignore_copy_macro,
        false,
        |cfg, v| cfg.system.ignore_copy_macro = v,
    );
    b.end_card();

    b.begin_card("桌面悬浮球与剪贴板", "轻量级桌面快捷入口与复制图片文件格式", None);
    b.add_segmented(
        "桌面悬浮工具栏",
        "选择常驻悬浮球、展开快捷栏或完全隐藏",
        "system.floating_bar_mode",
        &["悬浮球", "展开工具栏", "已禁用"],
        match c.floating_bar_mode {
            FloatingBarMode::FloatingBall => 0,
            FloatingBarMode::ExpandedToolbar => 1,
            FloatingBarMode::Disabled => 2,
        },
        false,
        |cfg, i| {
            cfg.system.floating_bar_mode = match i {
                1 => FloatingBarMode::ExpandedToolbar,
                2 => FloatingBarMode::Disabled,
                _ => FloatingBarMode::FloatingBall,
            };
        },
    );
    b.add_slider(
        "悬浮球闲置不透明度",
        "鼠标移出后自动淡出至柔和透明，减少桌面视觉干扰",
        "system.floating_bar_idle_opacity_percent",
        c.floating_bar_idle_opacity_percent as f32,
        10.0,
        100.0,
        5.0,
        "%",
        |cfg, v| cfg.system.floating_bar_idle_opacity_percent = v.round().clamp(10.0, 100.0) as u8,
    );
    b.add_toggle(
        "全屏应用时自动隐藏悬浮球",
        "运行全屏游戏或演示文稿时自动隐藏",
        "system.floating_bar_hide_in_fullscreen",
        c.floating_bar_hide_in_fullscreen,
        false,
        |cfg, v| cfg.system.floating_bar_hide_in_fullscreen = v,
    );
    b.add_toggle(
        "截图过程中自动隐藏悬浮球",
        "避免悬浮球被意外录入截图画面",
        "system.floating_bar_hide_in_capture",
        c.floating_bar_hide_in_capture,
        false,
        |cfg, v| cfg.system.floating_bar_hide_in_capture = v,
    );
    b.add_text_input(
        "悬浮球忽略程序列表",
        "多个进程名以英文逗号分隔（如 game.exe, obs64.exe）",
        "system.floating_bar_ignore_apps",
        InputId::FloatingIgnoreApps,
        c.floating_bar_ignore_apps.join(", "),
        "例如：obs64.exe, LeagueClient.exe",
        true,
        false,
        248.0,
    );
    b.add_dropdown(
        "复制图片同时写入文件格式",
        "兼容微信/钉钉/浏览器等同时读取 CF_HDROP 文件的应用",
        "system.clipboard_copy_file_mode",
        &["自动", "PNG", "JPG", "WebP", "BMP", "AVIF", "禁用"],
        match c.clipboard_copy_file_mode {
            ClipboardImageFileMode::Auto => 0,
            ClipboardImageFileMode::Png => 1,
            ClipboardImageFileMode::Jpg => 2,
            ClipboardImageFileMode::Webp => 3,
            ClipboardImageFileMode::Bmp => 4,
            ClipboardImageFileMode::Avif => 5,
            ClipboardImageFileMode::Disabled => 6,
        },
        164.0,
        DropdownSetter::Config(
            |cfg, i| {
                cfg.system.clipboard_copy_file_mode = match i {
                    1 => ClipboardImageFileMode::Png,
                    2 => ClipboardImageFileMode::Jpg,
                    3 => ClipboardImageFileMode::Webp,
                    4 => ClipboardImageFileMode::Bmp,
                    5 => ClipboardImageFileMode::Avif,
                    6 => ClipboardImageFileMode::Disabled,
                    _ => ClipboardImageFileMode::Auto,
                };
            },
            false,
        ),
    );
    b.end_card();

    b.begin_card("文字识别 (OCR)", "Windows 原生离线文字识别排版、语言与弹窗行为", None);
    b.add_segmented(
        "OCR 默认排版",
        "控制识别结果段落换行与拼接策略",
        "system.ocr.default_layout",
        &["智能分段", "合并换行", "保留换行"],
        match c.ocr.default_layout {
            OcrLayoutMode::SmartParagraph => 0,
            OcrLayoutMode::MergeLines => 1,
            OcrLayoutMode::PreserveLines => 2,
        },
        false,
        |cfg, i| {
            cfg.system.ocr.default_layout = match i {
                1 => OcrLayoutMode::MergeLines,
                2 => OcrLayoutMode::PreserveLines,
                _ => OcrLayoutMode::SmartParagraph,
            };
        },
    );
    b.add_segmented(
        "标点符号规范",
        "自动统一半角或中日文全角标点",
        "system.ocr.punctuation",
        &["保持原样", "英文半角", "中日全角"],
        match c.ocr.punctuation {
            PunctuationMode::KeepOriginal => 0,
            PunctuationMode::HalfWidthAscii => 1,
            PunctuationMode::FullWidthCjk => 2,
        },
        false,
        |cfg, i| {
            cfg.system.ocr.punctuation = match i {
                1 => PunctuationMode::HalfWidthAscii,
                2 => PunctuationMode::FullWidthCjk,
                _ => PunctuationMode::KeepOriginal,
            };
        },
    );
    let ocr_langs = ["auto", "zh-Hans-CN", "zh-Hant-TW", "en-US", "ja", "ko"];
    let ocr_lang_idx = ocr_langs
        .iter()
        .position(|l| l.eq_ignore_ascii_case(&c.ocr.default_language))
        .unwrap_or(0);
    b.add_dropdown(
        "OCR 默认语言",
        "使用 Windows 内置 WinRT OCR 离线语言包",
        "system.ocr.default_language",
        &["自动识别", "简体中文", "繁体中文", "英语", "日语", "韩语"],
        ocr_lang_idx,
        168.0,
        DropdownSetter::Config(
            |cfg, i| {
                let codes = ["auto", "zh-Hans-CN", "zh-Hant-TW", "en-US", "ja", "ko"];
                cfg.system.ocr.default_language = codes.get(i).copied().unwrap_or("auto").into();
            },
            false,
        ),
    );
    b.add_toggle(
        "默认移除中文字符间多余空格",
        "清除中英混排识别时产生的多余间距",
        "system.ocr.remove_spaces",
        c.ocr.remove_spaces,
        false,
        |cfg, v| cfg.system.ocr.remove_spaces = v,
    );
    b.add_toggle(
        "截图文字识别后弹出 OCR 编辑窗口",
        "允许校对、分段编辑或朗读识别结果",
        "system.ocr.show_dialog_on_capture",
        c.ocr.show_dialog_on_capture,
        false,
        |cfg, v| cfg.system.ocr.show_dialog_on_capture = v,
    );
    b.add_toggle(
        "复制选中 / 全部识别文本时显示 OCR 窗口",
        "同时同步控制选中复制与全部复制弹窗",
        "system.ocr.show_dialog_on_copy_selected",
        c.ocr.show_dialog_on_copy_selected && c.ocr.show_dialog_on_copy_all,
        false,
        |cfg, v| {
            cfg.system.ocr.show_dialog_on_copy_selected = v;
            cfg.system.ocr.show_dialog_on_copy_all = v;
        },
    );
    b.end_card();

    b.begin_card("AI 翻译服务", "使用内置翻译，或接入 OpenAI / DeepSeek / Ollama / 有道 / 百度", None);
    let prov_kind = c.translation.provider_kind();
    let prov_idx = match prov_kind {
        TranslationProviderKind::BuiltInDefault => 0,
        TranslationProviderKind::OpenAiCompatible => 1,
        TranslationProviderKind::Youdao => 2,
        TranslationProviderKind::Baidu => 3,
        TranslationProviderKind::CustomHttp => 4,
    };
    b.add_dropdown(
        "翻译服务商",
        "内置线路开箱即用，也可无缝切换自有大模型与专业翻译 API",
        "system.translation.provider",
        &[
            "内置免费翻译 (免密开箱即用)",
            "OpenAI 兼容 / DeepSeek / Ollama",
            "有道智云翻译 API",
            "百度翻译开放平台 API",
            "自定义 HTTP 接口",
        ],
        prov_idx,
        248.0,
        DropdownSetter::Config(
            |cfg, i| {
                let new_kind = match i {
                    1 => TranslationProviderKind::OpenAiCompatible,
                    2 => TranslationProviderKind::Youdao,
                    3 => TranslationProviderKind::Baidu,
                    4 => TranslationProviderKind::CustomHttp,
                    _ => TranslationProviderKind::BuiltInDefault,
                };
                if cfg.system.translation.provider_kind() != new_kind {
                    let ep = match new_kind {
                        TranslationProviderKind::OpenAiCompatible => {
                            let cur = cfg.system.translation.api_endpoint();
                            if cur.is_empty() { "https://api.openai.com" } else { cur }.to_string()
                        }
                        TranslationProviderKind::CustomHttp => {
                            cfg.system.translation.api_endpoint().to_string()
                        }
                        _ => String::new(),
                    };
                    let mdl = match new_kind {
                        TranslationProviderKind::OpenAiCompatible => {
                            let cur = cfg.system.translation.model();
                            if cur.is_empty() { "gpt-4o-mini" } else { cur }.to_string()
                        }
                        _ => String::new(),
                    };
                    let key = cfg.system.translation.api_key().to_string();
                    let app_id = cfg.system.translation.app_id().to_string();
                    let app_sec = cfg.system.translation.app_secret().to_string();
                    cfg.system
                        .translation
                        .set_provider(new_kind, ep, key, app_id, app_sec, mdl);
                }
            },
            true,
        ),
    );
    b.add_segmented(
        "默认翻译模式",
        "纯文本对照或直接在原图位置智能重绘译文",
        "system.translation.mode",
        &["图片到文本", "图片原位替换"],
        match c.translation.mode {
            TranslationMode::ImageToText => 0,
            TranslationMode::ImageToImage => 1,
        },
        false,
        |cfg, i| {
            cfg.system.translation.mode = if i == 1 {
                TranslationMode::ImageToImage
            } else {
                TranslationMode::ImageToText
            };
        },
    );
    let lang_labels: Vec<&str> = SUPPORTED_TRANSLATION_LANGUAGES
        .iter()
        .map(|(code, _)| translation_lang_label_zh(code))
        .collect();
    let cur_lang_idx = SUPPORTED_TRANSLATION_LANGUAGES
        .iter()
        .position(|(code, _)| *code == c.translation.target_lang)
        .unwrap_or(0);
    let cur_fb_idx = SUPPORTED_TRANSLATION_LANGUAGES
        .iter()
        .position(|(code, _)| *code == c.translation.fallback_lang)
        .unwrap_or(3);
    b.add_dropdown(
        "翻译目标语言",
        "优先将识别文本翻译为此语言",
        "system.translation.target_lang",
        &lang_labels,
        cur_lang_idx,
        180.0,
        DropdownSetter::Config(
            |cfg, i| {
                if let Some((code, _)) = SUPPORTED_TRANSLATION_LANGUAGES.get(i) {
                    cfg.system.translation.target_lang = (*code).to_string();
                }
            },
            false,
        ),
    );
    b.add_dropdown(
        "备用目标语言",
        "当原文与目标语言相同时自动切换至备用语言",
        "system.translation.fallback_lang",
        &lang_labels,
        cur_fb_idx,
        180.0,
        DropdownSetter::Config(
            |cfg, i| {
                if let Some((code, _)) = SUPPORTED_TRANSLATION_LANGUAGES.get(i) {
                    cfg.system.translation.fallback_lang = (*code).to_string();
                }
            },
            false,
        ),
    );
    b.add_toggle(
        "源语言与目标语言相同时自动切备用语言",
        "例如中英互译自动切换，无需手动更改语种",
        "system.translation.enable_fallback_lang",
        c.translation.enable_fallback_lang,
        false,
        |cfg, v| cfg.system.translation.enable_fallback_lang = v,
    );
    match prov_kind {
        TranslationProviderKind::BuiltInDefault => {}
        TranslationProviderKind::OpenAiCompatible => {
            b.add_text_input(
                "API 接口地址",
                "如 https://api.openai.com 或本地 Ollama http://127.0.0.1:11434",
                "system.translation.provider",
                InputId::TrEndpoint,
                c.translation.api_endpoint().to_string(),
                "https://api.openai.com",
                true,
                false,
                276.0,
            );
            b.add_text_input(
                "模型名称 (Model)",
                "例如 gpt-4o-mini、deepseek-chat、qwen2.5:7b",
                "system.translation.provider",
                InputId::TrModel,
                c.translation.model().to_string(),
                "gpt-4o-mini",
                true,
                false,
                220.0,
            );
            b.add_text_input(
                "API Key (Ollama 可留空)",
                "仅保存在本机，便携导出与云同步会自动跳过",
                "system.translation.provider",
                InputId::TrApiKey,
                c.translation.api_key().to_string(),
                "sk-...",
                true,
                true,
                276.0,
            );
        }
        TranslationProviderKind::Youdao | TranslationProviderKind::Baidu => {
            b.add_text_input(
                "应用 ID (App ID)",
                "填写平台控制台申请的应用 ID",
                "system.translation.provider",
                InputId::TrAppId,
                c.translation.app_id().to_string(),
                "输入 App ID",
                true,
                false,
                248.0,
            );
            b.add_text_input(
                "应用密钥 (Secret)",
                "仅本地存储，不会随配置包泄露",
                "system.translation.provider",
                InputId::TrAppSecret,
                c.translation.app_secret().to_string(),
                "输入应用密钥",
                true,
                true,
                248.0,
            );
        }
        TranslationProviderKind::CustomHttp => {
            b.add_text_input(
                "自定义 HTTP 端点",
                "接收 POST JSON {text, target_lang} 并返回译文",
                "system.translation.provider",
                InputId::TrEndpoint,
                c.translation.api_endpoint().to_string(),
                "https://your-api.example.com/translate",
                true,
                false,
                276.0,
            );
            b.add_text_input(
                "Bearer Token (可选)",
                "若接口需要认证，填入授权令牌",
                "system.translation.provider",
                InputId::TrApiKey,
                c.translation.api_key().to_string(),
                "可选 Token",
                true,
                true,
                248.0,
            );
        }
    }
    b.add_status_banner(
        state.translation_status_msg.clone(),
        state.translation_status_tone,
        Some(("测试翻译连通性".into(), BtnVariant::AccentSoft, SpecialAction::TestTranslation)),
    );
    b.end_card();

    b.begin_card("任务栏托盘与网络代理", "托盘点击手势与 HTTP / SOCKS5 网络代理", None);
    let tray_opts = [
        "截图",
        "贴图",
        "截图并贴图",
        "打开设置",
        "禁用 / 启用快捷键",
        "隐藏 / 显示所有贴图",
        "无动作",
    ];
    b.add_dropdown(
        "托盘左键单击",
        "",
        "system.tray_left_click",
        &tray_opts,
        tray_action_to_idx(c.tray_left_click),
        196.0,
        DropdownSetter::Config(|cfg, i| cfg.system.tray_left_click = idx_to_tray_action(i), false),
    );
    b.add_dropdown(
        "托盘左键双击",
        "",
        "system.tray_double_click",
        &tray_opts,
        tray_action_to_idx(c.tray_double_click),
        196.0,
        DropdownSetter::Config(|cfg, i| cfg.system.tray_double_click = idx_to_tray_action(i), false),
    );
    b.add_dropdown(
        "托盘中键单击",
        "",
        "system.tray_middle_click",
        &tray_opts,
        tray_action_to_idx(c.tray_middle_click),
        196.0,
        DropdownSetter::Config(|cfg, i| cfg.system.tray_middle_click = idx_to_tray_action(i), false),
    );
    let (proxy_idx, proxy_host, proxy_port) = match &c.proxy {
        ProxyConfig::System => (0, String::new(), String::new()),
        ProxyConfig::None => (1, String::new(), String::new()),
        ProxyConfig::Http { host, port } => (2, host.clone(), port.to_string()),
        ProxyConfig::Socks5 { host, port } => (3, host.clone(), port.to_string()),
    };
    b.add_segmented(
        "网络代理模式",
        "用于 AI 翻译请求与双向云同步流量",
        "system.proxy",
        &["跟随系统", "直连", "HTTP", "SOCKS5"],
        proxy_idx,
        true,
        |cfg, i| {
            let (old_h, old_p) = match &cfg.system.proxy {
                ProxyConfig::Http { host, port } | ProxyConfig::Socks5 { host, port } => {
                    (host.clone(), *port)
                }
                _ => ("127.0.0.1".into(), 7890),
            };
            cfg.system.proxy = match i {
                1 => ProxyConfig::None,
                2 => ProxyConfig::Http { host: old_h, port: old_p },
                3 => ProxyConfig::Socks5 { host: old_h, port: old_p },
                _ => ProxyConfig::System,
            };
        },
    );
    if proxy_idx >= 2 {
        b.add_text_input(
            "代理主机地址",
            "",
            "system.proxy",
            InputId::ProxyHost,
            proxy_host,
            "127.0.0.1",
            true,
            false,
            190.0,
        );
        b.add_text_input(
            "代理端口",
            "",
            "system.proxy",
            InputId::ProxyPort,
            proxy_port,
            "7890",
            true,
            false,
            120.0,
        );
    }
    b.end_card();
}

// ---------- Tab 2: 外观 ----------
fn build_tab_appearance(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let a = &state.config.appearance;

    b.begin_card("主题模式与液态玻璃色调", "实时切换 Win11 DWM 玻璃明暗极性与深空环境光基底", None);
    b.add_choice_cards(
        "主题明暗极性",
        "跟随 Windows 系统深浅色，或锁定浅色 / 深空液态玻璃",
        "appearance.theme_mode",
        vec![
            ChoiceCardSpec {
                title: "跟随系统",
                subtitle: "自动同步 Win11 明暗模式",
                badge: Some("默认"),
                swatch: Some((GlassColor::rgb(0xDC, 0xE6, 0xF2), GlassColor::rgb(0x0D, 0x12, 0x1D))),
            },
            ChoiceCardSpec {
                title: "浅色玻璃",
                subtitle: "通透晴空 · 高对比明亮表面",
                badge: None,
                swatch: Some((GlassColor::rgb(0xA8, 0xCE, 0xF5), GlassColor::rgb(0xF6, 0xD6, 0xC6))),
            },
            ChoiceCardSpec {
                title: "深空玻璃",
                subtitle: "沉静暮蓝 · 极光玻璃质感",
                badge: Some("推荐"),
                swatch: Some((GlassColor::rgb(0x3E, 0x78, 0xC8), GlassColor::rgb(0x0A, 0x0D, 0x15))),
            },
        ],
        match a.theme_mode {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        },
        ChoiceAction::ThemeMode,
    );
    b.add_choice_cards(
        "深色液态玻璃色调",
        "精选 3 套深色环境光与毛玻璃折射氛围（深色模式下实时生效）",
        "",
        vec![
            ChoiceCardSpec {
                title: "深空暮蓝",
                subtitle: "Dusk · 蓝靛青紫四象限极光",
                badge: Some("默认"),
                swatch: Some((GlassColor::rgb(0x3E, 0x78, 0xC8), GlassColor::rgb(0x1B, 0x2C, 0x48))),
            },
            ChoiceCardSpec {
                title: "烟熏钛金",
                subtitle: "Titanium · 纯净中性金属灰",
                badge: None,
                swatch: Some((GlassColor::rgb(0x8D, 0x94, 0xA3), GlassColor::rgb(0x2D, 0x30, 0x38))),
            },
            ChoiceCardSpec {
                title: "暖夜曜石",
                subtitle: "Warm · 温暖琥珀焦糖光泽",
                badge: None,
                swatch: Some((GlassColor::rgb(0xE0, 0x8B, 0x63), GlassColor::rgb(0x42, 0x2B, 0x22))),
            },
        ],
        state.dark_tint.to_idx(),
        ChoiceAction::DarkTint,
    );
    b.end_card();

    b.begin_card("主题配色与字体", "点击任意色块胶囊可调起原生取色器即时预览", None);
    b.add_text_input(
        "主题界面字体",
        "默认使用 Microsoft YaHei UI，重新打开设置后生效",
        "appearance.theme_font",
        InputId::ThemeFont,
        a.theme_font.clone(),
        "Microsoft YaHei UI",
        false,
        false,
        220.0,
    );
    b.add_color_swatch(
        "品牌主题强调色",
        "用于截图工具栏高亮、默认选区与焦点边框",
        "appearance.accent_color",
        ColorPickerTarget::Accent,
        a.accent_color,
        false,
        false,
        false,
    );
    b.add_color_swatch(
        "锁定贴图边框色",
        "贴图处于锁定保护状态时的边框提示颜色",
        "appearance.lock_border_color",
        ColorPickerTarget::LockBorder,
        a.lock_border_color,
        false,
        false,
        false,
    );
    b.add_color_swatch(
        "未选区遮罩颜色",
        "截图时覆盖在非选区屏幕上的半透明暗色遮罩 (含透明度)",
        "appearance.capture_mask_color",
        ColorPickerTarget::CaptureMask,
        a.capture_mask_color,
        true,
        false,
        false,
    );
    b.add_color_swatch(
        "鼠标穿透阴影色",
        "贴图开启鼠标穿透时的边缘光晕提示色",
        "appearance.click_through_shadow_color",
        ColorPickerTarget::ClickThroughShadow,
        a.click_through_shadow_color,
        true,
        false,
        false,
    );
    b.end_card();

    b.begin_card("界面组件与托盘样式", "工具栏尺寸、现代对话框与托盘图标外观", None);
    b.add_dropdown(
        "任务栏托盘图标",
        "控制右下角托盘图标配色与可见性",
        "appearance.tray_icon_style",
        &["自动适配主题", "彩色原图标", "自定义单色", "隐藏托盘图标"],
        match a.tray_icon_style {
            TrayIconStyle::Auto => 0,
            TrayIconStyle::OriginalColor => 1,
            TrayIconStyle::CustomMonochrome(_) => 2,
            TrayIconStyle::Hidden => 3,
        },
        180.0,
        DropdownSetter::Config(
            |cfg, i| {
                cfg.appearance.tray_icon_style = match i {
                    1 => TrayIconStyle::OriginalColor,
                    2 => TrayIconStyle::CustomMonochrome(cfg.appearance.accent_color),
                    3 => TrayIconStyle::Hidden,
                    _ => TrayIconStyle::Auto,
                };
            },
            false,
        ),
    );
    b.add_segmented(
        "标注工具栏图标大小",
        "与「截图 → 工具栏模块化与图标大小」滑块实时联动",
        "appearance.toolbar_icon_size",
        &["小", "中", "大"],
        size_tier_to_idx(a.toolbar_icon_size),
        false,
        |cfg, i| {
            cfg.appearance.toolbar_icon_size = idx_to_size_tier(i);
            cfg.sync_toolbar_icon_size_from_tier();
        },
    );
    b.add_segmented(
        "颜色选择框",
        "打开系统取色器时显示的内容",
        "appearance.color_picker_style",
        &["展开自定义颜色", "基础色板"],
        usize::from(a.color_picker_style == DialogStyle::Classic),
        false,
        |cfg, i| {
            cfg.appearance.color_picker_style = if i == 1 {
                DialogStyle::Classic
            } else {
                DialogStyle::Modern
            };
        },
    );
    b.add_segmented(
        "保存对话框样式",
        "现代模式支持格式切换与实时压缩体积预估",
        "appearance.save_dialog_style",
        &["现代预览", "系统经典"],
        usize::from(a.save_dialog_style == DialogStyle::Classic),
        false,
        |cfg, i| {
            cfg.appearance.save_dialog_style = if i == 1 {
                DialogStyle::Classic
            } else {
                DialogStyle::Modern
            };
        },
    );
    b.end_card();

    b.begin_card("截图选区边框与锚点", "定制截图时的边框粗细、控制点与过渡动效", None);
    b.add_slider(
        "选区边框宽度",
        "支持 0–20 px 精细调节",
        "appearance.selection_border_width",
        a.selection_border_width as f32,
        0.0,
        20.0,
        1.0,
        " px",
        |cfg, v| cfg.appearance.selection_border_width = v.round().clamp(0.0, 20.0) as u8,
    );
    b.add_color_swatch(
        "选区边框颜色",
        "默认自动跟随主题强调色，也可单独指定高对比色",
        "appearance.selection_border_color",
        ColorPickerTarget::SelectionBorder,
        a.selection_border_color.unwrap_or(a.accent_color),
        false,
        true,
        a.selection_border_color.is_none(),
    );
    b.add_segmented(
        "选区缩放锚点",
        "",
        "appearance.anchor_mode",
        &["8 方向", "4 角点", "不显示"],
        match a.anchor_mode {
            AnchorDisplayMode::EightWay => 0,
            AnchorDisplayMode::FourWay => 1,
            AnchorDisplayMode::Disabled => 2,
        },
        false,
        |cfg, i| {
            cfg.appearance.anchor_mode = match i {
                1 => AnchorDisplayMode::FourWay,
                2 => AnchorDisplayMode::Disabled,
                _ => AnchorDisplayMode::EightWay,
            };
        },
    );
    b.add_toggle(
        "显示选框切换过渡动画",
        "在智能 UI 元素间移动鼠标时启用丝滑弹簧补间动画",
        "appearance.selection_switch_animation",
        a.selection_switch_animation,
        true,
        |cfg, v| cfg.appearance.selection_switch_animation = v,
    );
    b.end_card();
}

// ---------- Tab 3: 截图 ----------
const TOOLBAR_UI_GROUPS: [(usize, &str); 4] = [
    (0, "标注工具"),
    (1, "识别与 AI"),
    (2, "进阶工具"),
    (3, "输出与历史"),
];

const TOOLBAR_ICON_QUICK_CHIPS: [(u8, &str); 4] = [
    (18, "小 18"),
    (22, "中 22"),
    (26, "大 26"),
    (32, "特大 32"),
];

fn toolbar_ui_group_index(id: ToolbarModuleId) -> usize {
    match id.zone_index() {
        0 => 0,     // 标注工具
        2 => 1,     // 识别与 AI
        3 => 2,     // 进阶工具
        _ => 3,     // 输出与历史 (History=1 + Output=4)
    }
}

/// Reorders `id` by `delta` (`-1` up / `+1` down) within its Settings UI category group,
/// switching `preset` to `ToolbarPreset::Custom` on change.
fn move_toolbar_module_in_ui_group(
    cfg: &mut ToolbarModulesConfig,
    id: ToolbarModuleId,
    delta: isize,
) -> bool {
    if delta == 0 {
        return false;
    }
    cfg.modules = cfg.normalized_modules();
    let group = toolbar_ui_group_index(id);
    let positions: Vec<usize> = cfg
        .modules
        .iter()
        .enumerate()
        .filter(|(_, e)| toolbar_ui_group_index(e.id) == group)
        .map(|(i, _)| i)
        .collect();
    let Some(pos) = positions.iter().position(|&i| cfg.modules[i].id == id) else {
        return false;
    };
    let target = (pos as isize + delta).clamp(0, positions.len().saturating_sub(1) as isize) as usize;
    if target == pos {
        return false;
    }
    cfg.modules.swap(positions[pos], positions[target]);
    cfg.preset = ToolbarPreset::Custom;
    true
}

/// Applies an icon-size preset chip (`18` / `22` / `26` / `32` px) and keeps
/// `appearance.toolbar_icon_size` synchronized.
fn apply_toolbar_icon_size_px(cfg: &mut AppConfig, px: u8) {
    cfg.screenshot.toolbar_modules.set_icon_size_px(px);
    cfg.sync_toolbar_icon_size_from_px();
}

/// Shared geometry for `WidgetKind::ToolbarIconSizeSlider` (used by both Direct2D paint & hit-testing).
fn toolbar_icon_slider_geometry(ctrl_rect: Rect) -> (Rect, [(u8, &'static str, Rect); 4]) {
    let chip_w = 54.0;
    let chip_h = 26.0;
    let chip_gap = 6.0;
    let chips_total = chip_w * 4.0 + chip_gap * 3.0;
    let cy = ctrl_rect.bottom() - 17.0 - chip_h * 0.5;
    let chips_x = ctrl_rect.right() - chips_total;
    let track_w = if ctrl_rect.h > 34.0 { ctrl_rect.w } else { chips_x - ctrl_rect.x - 18.0 };
    let track_rect = Rect::new(ctrl_rect.x, ctrl_rect.y, track_w, 34.0);
    let chips = [
        (
            TOOLBAR_ICON_QUICK_CHIPS[0].0,
            TOOLBAR_ICON_QUICK_CHIPS[0].1,
            Rect::new(chips_x, cy, chip_w, chip_h),
        ),
        (
            TOOLBAR_ICON_QUICK_CHIPS[1].0,
            TOOLBAR_ICON_QUICK_CHIPS[1].1,
            Rect::new(chips_x + (chip_w + chip_gap), cy, chip_w, chip_h),
        ),
        (
            TOOLBAR_ICON_QUICK_CHIPS[2].0,
            TOOLBAR_ICON_QUICK_CHIPS[2].1,
            Rect::new(chips_x + (chip_w + chip_gap) * 2.0, cy, chip_w, chip_h),
        ),
        (
            TOOLBAR_ICON_QUICK_CHIPS[3].0,
            TOOLBAR_ICON_QUICK_CHIPS[3].1,
            Rect::new(chips_x + (chip_w + chip_gap) * 3.0, cy, chip_w, chip_h),
        ),
    ];
    (track_rect, chips)
}

/// Shared geometry for `WidgetKind::ToolbarModuleRow` (used by both Direct2D paint & hit-testing).
/// Returns `(badge_rect, name_rect, kbd_rect, seg_track_rect, [seg0, seg1, seg2], up_btn, down_btn)`.
fn toolbar_module_row_geometry(row_rect: Rect) -> (Rect, Rect, Rect, Rect, [Rect; 3], Rect, Rect) {
    let x0 = row_rect.x + CARD_PAD_X;
    let x1 = row_rect.right() - CARD_PAD_X;
    let cy = row_rect.bottom() - 21.0;

    let btn_sz = 26.0;
    let down_btn = Rect::new(x1 - btn_sz, cy - btn_sz * 0.5, btn_sz, btn_sz);
    let up_btn = Rect::new(down_btn.x - 4.0 - btn_sz, cy - btn_sz * 0.5, btn_sz, btn_sz);

    let seg_w = 156.0;
    let seg_h = 26.0;
    let seg_track = Rect::new(up_btn.x - 10.0 - seg_w, cy - seg_h * 0.5, seg_w, seg_h);
    let sw = (seg_w - 4.0) / 3.0;
    let segs = [
        Rect::new(seg_track.x + 2.0, seg_track.y + 2.0, sw, seg_h - 4.0),
        Rect::new(seg_track.x + 2.0 + sw, seg_track.y + 2.0, sw, seg_h - 4.0),
        Rect::new(seg_track.x + 2.0 + sw * 2.0, seg_track.y + 2.0, sw, seg_h - 4.0),
    ];

    let badge = Rect::new(x0, row_rect.y + 8.0, 26.0, 26.0);
    let name_x = badge.right() + 10.0;
    let end = if row_rect.h > 42.0 { x1 } else { seg_track.x };
    let name_rect = Rect::new(name_x, row_rect.y, 122.0, 42.0);
    let kbd_x = name_rect.right() + 6.0;
    let kbd_rect = Rect::new(kbd_x, row_rect.y, (end - kbd_x - 10.0).max(0.0), 42.0);

    (badge, name_rect, kbd_rect, seg_track, segs, up_btn, down_btn)
}

fn build_tab_screenshot(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let s = &state.config.screenshot;

    b.begin_card(
        "工具栏模块化与图标大小",
        "自定义截图悬浮工具栏模块显隐、排序与矢量图标尺寸，实时预览所见即所得",
        Some("模块化"),
    );
    b.add_toolbar_preview_strip();
    b.add_segmented(
        "工具栏预设方案",
        "一键切换推荐预设，微调任意模块自动切为自定义",
        "screenshot.toolbar_modules.preset",
        &["极简日常 (默认)", "极客精简", "全能专业", "自定义"],
        match s.toolbar_modules.preset {
            ToolbarPreset::MinimalDaily => 0,
            ToolbarPreset::UltraClean => 1,
            ToolbarPreset::FullPro => 2,
            ToolbarPreset::Custom => 3,
        },
        false,
        |cfg, i| {
            let preset = match i {
                1 => ToolbarPreset::UltraClean,
                2 => ToolbarPreset::FullPro,
                3 => ToolbarPreset::Custom,
                _ => ToolbarPreset::MinimalDaily,
            };
            cfg.screenshot.toolbar_modules.apply_preset(preset);
        },
    );
    b.add_toolbar_icon_size_slider(s.toolbar_modules.icon_size_px);

    let normalized = s.toolbar_modules.normalized_modules();
    for &(group_idx, group_title) in &TOOLBAR_UI_GROUPS {
        let group_items: Vec<_> = normalized
            .iter()
            .copied()
            .filter(|e| toolbar_ui_group_index(e.id) == group_idx)
            .collect();
        let matching: Vec<(usize, _)> = group_items
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                b.matches_search(
                    e.id.display_name_zh(),
                    &format!("{} {} {} 工具栏 模块", group_title, e.id.short_label_zh(), e.id.hotkey_hint()),
                )
            })
            .map(|(i, e)| (i, *e))
            .collect();
        if matching.is_empty() {
            continue;
        }
        let vis_count = group_items
            .iter()
            .filter(|e| e.visibility == ToolbarModuleVisibility::Visible)
            .count();
        b.add_module_group_header(group_title, vis_count, group_items.len());
        let g_len = group_items.len();
        for (pos_in_group, entry) in matching {
            b.add_toolbar_module_row(
                entry.id,
                entry.visibility,
                pos_in_group > 0,
                pos_in_group + 1 < g_len,
            );
        }
    }
    b.end_card();

    b.begin_card("UI 自动检测与辅助线", "智能吸附窗口与界面子控件，精准对齐选区", None);
    b.add_segmented(
        "UI 自动检测模式",
        "悬停自动识别按钮、面板或顶级窗口边界",
        "screenshot.ui_detect_mode",
        &["检测元素", "仅窗口", "关闭"],
        match s.ui_detect_mode {
            UiDetectionMode::DetectElements => 0,
            UiDetectionMode::WindowsOnly => 1,
            UiDetectionMode::Disabled => 2,
        },
        false,
        |cfg, i| {
            cfg.screenshot.ui_detect_mode = match i {
                1 => UiDetectionMode::WindowsOnly,
                2 => UiDetectionMode::Disabled,
                _ => UiDetectionMode::DetectElements,
            };
        },
    );
    b.add_slider(
        "元素检测扩展边距",
        "为自动识别的控件矩形自动增减外边距 (-50 ~ 100 px)",
        "screenshot.element_margin",
        s.element_margin as f32,
        -50.0,
        100.0,
        1.0,
        " px",
        |cfg, v| cfg.screenshot.element_margin = v.round().clamp(-50.0, 999.0) as i16,
    );
    b.add_segmented(
        "辅助对齐线显示时机",
        "显示屏幕十字参考线与选区中心线",
        "screenshot.guides_trigger",
        &["不显示", "按住 Alt", "始终显示"],
        match s.guides_trigger {
            GuideDisplayTrigger::Disabled => 0,
            GuideDisplayTrigger::OnAltHold => 1,
            GuideDisplayTrigger::Always => 2,
        },
        false,
        |cfg, i| {
            cfg.screenshot.guides_trigger = match i {
                0 => GuideDisplayTrigger::Disabled,
                2 => GuideDisplayTrigger::Always,
                _ => GuideDisplayTrigger::OnAltHold,
            };
        },
    );
    b.add_toggle(
        "辅助线显示三分法构图网格",
        "在选区内叠加九宫格黄金构图线",
        "screenshot.guide_rule_of_thirds",
        s.guide_rule_of_thirds,
        false,
        |cfg, v| cfg.screenshot.guide_rule_of_thirds = v,
    );
    b.add_toggle(
        "默认捕获鼠标光标",
        "截图启动时默认包含当前鼠标指针 (也可按 ` 键临时切换)",
        "screenshot.show_cursor_by_default",
        s.show_cursor_by_default,
        false,
        |cfg, v| cfg.screenshot.show_cursor_by_default = v,
    );
    b.add_toggle(
        "点击选区外部快速扩展选区",
        "在选区外单击可直接拉伸边界至点击位置",
        "screenshot.click_outside_to_expand",
        s.click_outside_to_expand,
        false,
        |cfg, v| cfg.screenshot.click_outside_to_expand = v,
    );
    b.end_card();

    b.begin_card("像素放大镜与二维码", "实时像素级取色镜、倍率调节与二维码自动识别", None);
    b.add_toggle(
        "启用实时像素放大镜",
        "截图时跟随光标展示放大网格、坐标与色值",
        "screenshot.magnifier.enabled",
        s.magnifier.enabled,
        true,
        |cfg, v| cfg.screenshot.magnifier.enabled = v,
    );
    b.add_slider(
        "放大镜缩放倍率",
        "支持 1x–100x GPU 无损像素放大",
        "screenshot.magnifier.zoom_factor",
        s.magnifier.zoom_factor as f32,
        1.0,
        100.0,
        1.0,
        "x",
        |cfg, v| cfg.screenshot.magnifier.zoom_factor = v.round().clamp(1.0, 100.0) as u8,
    );
    b.add_toggle(
        "放大镜平滑插值缩放",
        "关闭以保留清晰像素边界，开启以平滑抗锯齿显示",
        "screenshot.magnifier.smooth_scaling",
        s.magnifier.smooth_scaling,
        false,
        |cfg, v| cfg.screenshot.magnifier.smooth_scaling = v,
    );
    b.add_dropdown(
        "二维码 / 条形码检测模式",
        "选区内包含二维码时自动高亮并支持一键复制内容",
        "screenshot.qr_detect_mode",
        &["自动启用", "手动启用 (Q)", "直接显示内容", "完全禁用"],
        match s.qr_detect_mode {
            QrDetectMode::Auto => 0,
            QrDetectMode::Manual => 1,
            QrDetectMode::DirectShowPayload => 2,
            QrDetectMode::Disabled => 3,
        },
        184.0,
        DropdownSetter::Config(
            |cfg, i| {
                cfg.screenshot.qr_detect_mode = match i {
                    1 => QrDetectMode::Manual,
                    2 => QrDetectMode::DirectShowPayload,
                    3 => QrDetectMode::Disabled,
                    _ => QrDetectMode::Auto,
                };
            },
            false,
        ),
    );
    let enabled_fmts: String = s
        .magnifier
        .color_formats
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.name.as_str())
        .collect::<Vec<_>>()
        .join("  ·  ");
    b.add_status_banner(
        format!(
            "当前启用取色格式（按 Shift 切换，按 C 复制）：{}",
            if enabled_fmts.is_empty() { "RGB  ·  #HEX" } else { &enabled_fmts }
        ),
        StatusTone::Neutral,
        None,
    );
    b.end_card();

    b.begin_card("交互动作、历史与采集引擎", "双击/中键快捷行为、高分屏缩放与 DXGI/HDR 管线", None);
    let shot_acts = ["复制", "贴图", "保存", "快速保存", "文字识别", "AI 翻译", "关闭"];
    b.add_dropdown(
        "选区双击动作",
        "",
        "screenshot.double_click_action",
        &shot_acts,
        shot_action_to_idx(s.double_click_action),
        164.0,
        DropdownSetter::Config(|cfg, i| cfg.screenshot.double_click_action = idx_to_shot_action(i), false),
    );
    b.add_dropdown(
        "选区中键动作",
        "",
        "screenshot.middle_click_action",
        &shot_acts,
        shot_action_to_idx(s.middle_click_action),
        164.0,
        DropdownSetter::Config(|cfg, i| cfg.screenshot.middle_click_action = idx_to_shot_action(i), false),
    );
    b.add_segmented(
        "截图滚轮功能",
        "",
        "screenshot.wheel_action",
        &["切换 UI 层级", "调整选区大小"],
        usize::from(s.wheel_action == CaptureWheelAction::ResizeSelection),
        false,
        |cfg, i| {
            cfg.screenshot.wheel_action = if i == 1 {
                CaptureWheelAction::ResizeSelection
            } else {
                CaptureWheelAction::SwitchElementHierarchy
            };
        },
    );
    b.add_text_input(
        "历史截图保存数量",
        "按 , / . 键随时回溯历史截图与未扁平化标注 (0–99999)",
        "screenshot.history_limit",
        InputId::HistoryLimit,
        s.history_limit.to_string(),
        "100",
        true,
        false,
        120.0,
    );
    b.add_text_input(
        "历史选区记忆数量",
        "按 R / Shift+R 键快速复用最近选区坐标",
        "screenshot.region_history_limit",
        InputId::RegionHistoryLimit,
        s.region_history_limit.to_string(),
        "100",
        true,
        false,
        120.0,
    );
    b.add_dropdown(
        "高分屏 (HiDPI) 复制缩小到",
        "防止 4K 200% 缩放截图粘贴到聊天窗口显得过大",
        "screenshot.hdpi_copy_downscale_percent",
        &["不缩小 (原生分辨率)", "100%", "150%", "200%", "250%", "300%"],
        match s.hdpi_copy_downscale_percent {
            None => 0,
            Some(100) => 1,
            Some(150) => 2,
            Some(200) => 3,
            Some(250) => 4,
            Some(_) => 5,
        },
        190.0,
        DropdownSetter::Config(
            |cfg, i| {
                cfg.screenshot.hdpi_copy_downscale_percent = match i {
                    1 => Some(100),
                    2 => Some(150),
                    3 => Some(200),
                    4 => Some(250),
                    5 => Some(300),
                    _ => None,
                };
            },
            false,
        ),
    );
    b.add_segmented(
        "屏幕采集引擎",
        "DXGI + WGC 毫秒级低延迟，GDI 适用于远程桌面等兼容环境",
        "screenshot.capture_engine",
        &["自动", "兼容 GDI", "性能 DXGI"],
        match s.capture_engine {
            CaptureEngineMode::Auto => 0,
            CaptureEngineMode::CompatibilityGdi => 1,
            CaptureEngineMode::PerformanceDxgiWgc => 2,
        },
        false,
        |cfg, i| {
            cfg.screenshot.capture_engine = match i {
                1 => CaptureEngineMode::CompatibilityGdi,
                2 => CaptureEngineMode::PerformanceDxgiWgc,
                _ => CaptureEngineMode::Auto,
            };
        },
    );
    b.add_segmented(
        "HDR 屏幕色调映射滤镜",
        "修正 Windows 开启 HDR 后截图过曝泛白问题",
        "screenshot.hdr_filter",
        &["标准", "视频"],
        usize::from(s.hdr_filter == HdrFilterMode::Video),
        false,
        |cfg, i| {
            cfg.screenshot.hdr_filter = if i == 1 {
                HdrFilterMode::Video
            } else {
                HdrFilterMode::Standard
            };
        },
    );
    b.add_slider(
        "多边形折线选区圆角",
        "折线自由截图模式拐角圆润度 (0–10)",
        "screenshot.polyline_corner_radius",
        s.polyline_corner_radius as f32,
        0.0,
        10.0,
        1.0,
        "",
        |cfg, v| cfg.screenshot.polyline_corner_radius = v.round().clamp(0.0, 10.0) as u8,
    );
    b.add_toggle(
        "贴图时同时复制到剪贴板",
        "一键贴图后顺带保留一份图像在剪贴板中",
        "screenshot.pin_and_copy_to_clipboard",
        s.pin_and_copy_to_clipboard,
        false,
        |cfg, v| cfg.screenshot.pin_and_copy_to_clipboard = v,
    );
    b.add_toggle(
        "复制截图后自动粘贴到焦点窗口",
        "确认复制后自动模拟 Ctrl+V 粘贴至原光标位置",
        "screenshot.auto_paste_after_copy",
        s.auto_paste_after_copy,
        false,
        |cfg, v| cfg.screenshot.auto_paste_after_copy = v,
    );
    b.end_card();

    b.begin_card("长截图与录屏参数", "智能滚动拼接、硬件 H.264 加速与键鼠演示动效", None);
    b.add_dropdown(
        "长截图默认启动动作",
        "",
        "screenshot.long_shot.default_start",
        &["垂直拼接", "水平拼接", "显示开始/停止按钮", "不自动开始"],
        match s.long_shot.default_start {
            LongShotStartAction::Vertical => 0,
            LongShotStartAction::Horizontal => 1,
            LongShotStartAction::ShowStartStopButton => 2,
            LongShotStartAction::ManualStart => 3,
        },
        190.0,
        DropdownSetter::Config(
            |cfg, i| {
                cfg.screenshot.long_shot.default_start = match i {
                    1 => LongShotStartAction::Horizontal,
                    2 => LongShotStartAction::ShowStartStopButton,
                    3 => LongShotStartAction::ManualStart,
                    _ => LongShotStartAction::Vertical,
                };
            },
            false,
        ),
    );
    b.add_toggle(
        "长截图反向滚动自动回退裁剪",
        "回滚页面时自动撤销尾部多余画面，防止拼接重影",
        "screenshot.long_shot.auto_trim_on_reverse",
        s.long_shot.auto_trim_on_reverse,
        true,
        |cfg, v| cfg.screenshot.long_shot.auto_trim_on_reverse = v,
    );
    b.add_segmented(
        "录屏时的工具栏",
        "隐藏后，将鼠标移回工具栏原位置即可临时显示",
        "screenshot.recorder.toolbar_visibility",
        &["重叠时询问", "始终显示", "自动隐藏"],
        match s.recorder.toolbar_visibility {
            RecToolbarVisibility::AskWhenOverlapping => 0,
            RecToolbarVisibility::AlwaysShow => 1,
            RecToolbarVisibility::AlwaysHide => 2,
        },
        false,
        |cfg, i| {
            cfg.screenshot.recorder.toolbar_visibility = match i {
                1 => RecToolbarVisibility::AlwaysShow,
                2 => RecToolbarVisibility::AlwaysHide,
                _ => RecToolbarVisibility::AskWhenOverlapping,
            };
        },
    );
    b.add_toggle(
        "启用硬件 H.264 GPU 加速编码",
        "自动调度 NVENC / QuickSync / AMF 编码器降低 CPU 占用",
        "screenshot.recorder.hardware_accel_encode",
        s.recorder.hardware_accel_encode,
        true,
        |cfg, v| cfg.screenshot.recorder.hardware_accel_encode = v,
    );
    b.add_toggle(
        "录屏平滑鼠标运动轨迹",
        "对录制光标路径施加低通平滑滤波，演示更柔和",
        "screenshot.recorder.smooth_mouse_trajectory",
        s.recorder.smooth_mouse_trajectory,
        false,
        |cfg, v| cfg.screenshot.recorder.smooth_mouse_trajectory = v,
    );
    b.add_toggle(
        "简化连续鼠标点击涟漪动画",
        "",
        "screenshot.recorder.simplify_mouse_animation",
        s.recorder.simplify_mouse_animation,
        false,
        |cfg, v| cfg.screenshot.recorder.simplify_mouse_animation = v,
    );
    b.add_slider(
        "按键演示历史条数",
        "录屏叠层最多同时保留的按键胶囊数量 (1–10)",
        "screenshot.recorder.key_history_count",
        s.recorder.key_history_count as f32,
        1.0,
        10.0,
        1.0,
        " 条",
        |cfg, v| cfg.screenshot.recorder.key_history_count = v.round().clamp(1.0, 10.0) as u8,
    );
    b.add_slider(
        "按键提示驻留时长",
        "按键胶囊在画面中停留的秒数 (1–10 秒)",
        "screenshot.recorder.key_display_secs",
        s.recorder.key_display_secs as f32,
        1.0,
        10.0,
        1.0,
        " 秒",
        |cfg, v| cfg.screenshot.recorder.key_display_secs = v.round().clamp(1.0, 10.0) as u8,
    );
    b.add_slider(
        "连续输入合并字符上限",
        "打字输入自动合并在同一行提示框中的最大字数 (1–50)",
        "screenshot.recorder.key_merge_max_chars",
        s.recorder.key_merge_max_chars as f32,
        1.0,
        50.0,
        1.0,
        " 字",
        |cfg, v| cfg.screenshot.recorder.key_merge_max_chars = v.round().clamp(1.0, 50.0) as u8,
    );
    b.end_card();
}

// ---------- Tab 4: 贴图 ----------
fn build_tab_pin(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let p = &state.config.pin;

    b.begin_card("支持类型与贴图基本行为", "剪贴板贴图支持的数据类型、放置位置与窗口策略", None);
    b.add_toggle_chips(
        "启用的贴图类型",
        "按 Ctrl+2 时自动识别剪贴板内容并创建对应悬浮贴图",
        vec![
            ToggleChipSpec { label: "图像", checked: p.enable_image_pin, config_key: "pin.enable_image_pin", setter: |c, v| c.pin.enable_image_pin = v },
            ToggleChipSpec { label: "文本 / HTML", checked: p.enable_text_pin, config_key: "pin.enable_text_pin", setter: |c, v| c.pin.enable_text_pin = v },
            ToggleChipSpec { label: "文件 / 文件夹", checked: p.enable_file_pin, config_key: "pin.enable_file_pin", setter: |c, v| c.pin.enable_file_pin = v },
            ToggleChipSpec { label: "颜色色卡", checked: p.enable_color_pin, config_key: "pin.enable_color_pin", setter: |c, v| c.pin.enable_color_pin = v },
            ToggleChipSpec { label: "LaTeX 公式", checked: p.enable_formula_pin, config_key: "pin.enable_formula_pin", setter: |c, v| c.pin.enable_formula_pin = v },
        ],
    );
    b.add_toggle("启动时恢复上次未关闭的贴图", "重启软件后自动还原桌面贴图布局", "pin.restore_unclosed_on_start", p.restore_unclosed_on_start, true, |c, v| c.pin.restore_unclosed_on_start = v);
    b.add_toggle("新建贴图默认窗口置顶", "始终悬浮在普通应用程序上方", "pin.default_topmost", p.default_topmost, false, |c, v| c.pin.default_topmost = v);
    b.add_toggle("显示贴图柔和阴影", "增强悬浮贴图与下方界面的层次分离", "pin.show_shadow", p.show_shadow, false, |c, v| c.pin.show_shadow = v);
    b.add_toggle("摇晃贴图隐藏其他贴图", "快速左右晃动当前贴图即可一键清屏专注", "pin.shake_to_hide_others", p.shake_to_hide_others, false, |c, v| c.pin.shake_to_hide_others = v);
    b.add_dropdown(
        "新建贴图显示位置",
        "",
        "pin.placement",
        &["截图原位置", "鼠标当前位置", "主屏中心", "鼠标所在屏中心"],
        match p.placement {
            PinPlacement::AtCapturePosition => 0,
            PinPlacement::AtCursor => 1,
            PinPlacement::PrimaryMonitorCenter => 2,
            PinPlacement::CursorMonitorCenter => 3,
        },
        180.0,
        DropdownSetter::Config(
            |c, i| {
                c.pin.placement = match i {
                    1 => PinPlacement::AtCursor,
                    2 => PinPlacement::PrimaryMonitorCenter,
                    3 => PinPlacement::CursorMonitorCenter,
                    _ => PinPlacement::AtCapturePosition,
                };
            },
            false,
        ),
    );
    b.add_segmented(
        "贴图历史恢复顺序",
        "",
        "pin.restore_order",
        &["按关闭时间", "按创建时间"],
        usize::from(p.restore_order == PinRestoreOrder::ByCreatedTime),
        false,
        |c, i| {
            c.pin.restore_order = if i == 1 {
                PinRestoreOrder::ByCreatedTime
            } else {
                PinRestoreOrder::ByClosedTime
            };
        },
    );
    b.add_text_input(
        "每组贴图历史保留数",
        "支持按 Ctrl+3 逐条找回已关闭贴图 (0–99999)",
        "pin.history_limit_per_group",
        InputId::PinHistoryLimit,
        p.history_limit_per_group.to_string(),
        "100",
        true,
        false,
        120.0,
    );
    b.add_dropdown(
        "重复粘贴时",
        "连续贴出同一份剪贴板内容时执行的操作",
        "pin.duplicate_policy",
        &["定位已有贴图", "无动作", "从历史恢复", "重复新建贴图"],
        match p.duplicate_policy {
            DuplicatePinPolicy::ShakeExisting => 0,
            DuplicatePinPolicy::None => 1,
            DuplicatePinPolicy::RestoreFromHistory => 2,
            DuplicatePinPolicy::CreateDuplicate => 3,
        },
        180.0,
        DropdownSetter::Config(
            |c, i| {
                c.pin.duplicate_policy = match i {
                    1 => DuplicatePinPolicy::None,
                    2 => DuplicatePinPolicy::RestoreFromHistory,
                    3 => DuplicatePinPolicy::CreateDuplicate,
                    _ => DuplicatePinPolicy::ShakeExisting,
                };
            },
            false,
        ),
    );
    b.add_segmented(
        "粘贴替换原贴图",
        "",
        "pin.replace_policy",
        &["关闭原图", "保留原图", "销毁原图"],
        match p.replace_policy {
            ReplacePinPolicy::CloseOriginal => 0,
            ReplacePinPolicy::KeepOriginal => 1,
            ReplacePinPolicy::DestroyOriginal => 2,
        },
        false,
        |c, i| {
            c.pin.replace_policy = match i {
                1 => ReplacePinPolicy::KeepOriginal,
                2 => ReplacePinPolicy::DestroyOriginal,
                _ => ReplacePinPolicy::CloseOriginal,
            };
        },
    );
    b.end_card();

    b.begin_card("缩放、透明度与锁定限制", "滚轮缩放锚点、步长精度、鼠标穿透与锁定防误触", None);
    b.add_dropdown(
        "滚轮缩放基准锚点",
        "",
        "pin.wheel_zoom_anchor",
        &["基于左上角", "基于鼠标位置", "基于窗口中心", "基于最近角点", "禁用"],
        match p.wheel_zoom_anchor {
            ZoomAnchor::TopLeft => 0,
            ZoomAnchor::Cursor => 1,
            ZoomAnchor::Center => 2,
            ZoomAnchor::NearestCorner => 3,
            ZoomAnchor::Disabled => 4,
        },
        180.0,
        DropdownSetter::Config(
            |c, i| {
                c.pin.wheel_zoom_anchor = match i {
                    0 => ZoomAnchor::TopLeft,
                    2 => ZoomAnchor::Center,
                    3 => ZoomAnchor::NearestCorner,
                    4 => ZoomAnchor::Disabled,
                    _ => ZoomAnchor::Cursor,
                };
            },
            false,
        ),
    );
    b.add_slider("滚轮缩放步长", "", "pin.wheel_zoom_step_percent", p.wheel_zoom_step_percent as f32, 1.0, 50.0, 1.0, "%", |c, v| c.pin.wheel_zoom_step_percent = v.round().clamp(1.0, 100.0) as u8);
    b.add_slider("精细缩放步长 (Alt+滚轮)", "", "pin.fine_zoom_step_percent", p.fine_zoom_step_percent as f32, 1.0, 20.0, 1.0, "%", |c, v| c.pin.fine_zoom_step_percent = v.round().clamp(1.0, 50.0) as u8);
    b.add_slider("不透明度调节步长", "", "pin.opacity_step_percent", p.opacity_step_percent as f32, 1.0, 25.0, 1.0, "%", |c, v| c.pin.opacity_step_percent = v.round().clamp(1.0, 50.0) as u8);
    b.add_slider("鼠标穿透默认不透明度", "", "pin.click_through_opacity_percent", p.click_through_opacity_percent as f32, 10.0, 100.0, 5.0, "%", |c, v| c.pin.click_through_opacity_percent = v.round().clamp(10.0, 100.0) as u8);
    b.add_toggle("鼠标穿透时显示迷你还原工具栏", "方便随时解除穿透或调整透明度", "pin.show_click_through_toolbar", p.show_click_through_toolbar, false, |c, v| c.pin.show_click_through_toolbar = v);
    b.add_toggle_chips(
        "贴图锁定时禁止的操作",
        "按下 L 键锁定贴图后生效的防误触保护规则",
        vec![
            ToggleChipSpec { label: "禁止移动", checked: p.lock_restrictions.disable_move, config_key: "pin.lock_restrictions.disable_move", setter: |c, v| c.pin.lock_restrictions.disable_move = v },
            ToggleChipSpec { label: "禁止点击关闭", checked: p.lock_restrictions.disable_click_close, config_key: "pin.lock_restrictions.disable_click_close", setter: |c, v| c.pin.lock_restrictions.disable_click_close = v },
            ToggleChipSpec { label: "禁止按键关闭", checked: p.lock_restrictions.disable_key_close, config_key: "pin.lock_restrictions.disable_key_close", setter: |c, v| c.pin.lock_restrictions.disable_key_close = v },
            ToggleChipSpec { label: "禁止拖出内容", checked: p.lock_restrictions.disable_drag_drop, config_key: "pin.lock_restrictions.disable_drag_drop", setter: |c, v| c.pin.lock_restrictions.disable_drag_drop = v },
        ],
    );
    b.end_card();

    b.begin_card("图像透明层、文本与窗口贴图", "PNG 透明像素命中规则、图片划词选字与文本渲染排版", None);
    b.add_segmented(
        "图像透明像素处理",
        "",
        "pin.default_transparency_mode",
        &["棋盘格", "透明穿透", "接受鼠标"],
        match p.default_transparency_mode {
            TransparencyHitMode::Checkerboard => 0,
            TransparencyHitMode::IgnoreMouse => 1,
            TransparencyHitMode::AcceptMouse => 2,
        },
        false,
        |c, i| {
            c.pin.default_transparency_mode = match i {
                1 => TransparencyHitMode::IgnoreMouse,
                2 => TransparencyHitMode::AcceptMouse,
                _ => TransparencyHitMode::Checkerboard,
            };
        },
    );
    b.add_segmented(
        "缩略图缩放模式",
        "",
        "pin.thumbnail_scale_mode",
        &["整体缩放", "仅缩放内容"],
        usize::from(p.thumbnail_scale_mode == ThumbnailScaleMode::ContentOnlyFixedWindow),
        false,
        |c, i| {
            c.pin.thumbnail_scale_mode = if i == 1 {
                ThumbnailScaleMode::ContentOnlyFixedWindow
            } else {
                ThumbnailScaleMode::WholeWindowAndContent
            };
        },
    );
    b.add_segmented(
        "贴图标题位置",
        "",
        "pin.title_position",
        &["底部居中", "顶部居中"],
        usize::from(p.title_position == PinTitlePosition::TopCenter),
        false,
        |c, i| {
            c.pin.title_position = if i == 1 {
                PinTitlePosition::TopCenter
            } else {
                PinTitlePosition::BottomCenter
            };
        },
    );
    b.add_toggle("图片贴图默认允许划选识别文字", "无需手动开启 OCR，直接在图片上拖拽选中并复制文字", "pin.default_text_selectable", p.default_text_selectable, true, |c, v| c.pin.default_text_selectable = v);
    b.add_toggle("划选文字弹出荧光高亮标记菜单", "快速为图片中的关键文本添加彩色荧光批注", "pin.show_inline_text_markup_menu", p.show_inline_text_markup_menu, false, |c, v| c.pin.show_inline_text_markup_menu = v);
    b.add_segmented(
        "双击识别文字选中范围",
        "",
        "pin.ocr_double_click_scope",
        &["选中整段", "选中单行"],
        usize::from(p.ocr_double_click_scope == OcrDoubleClickScope::SingleLine),
        false,
        |c, i| {
            c.pin.ocr_double_click_scope = if i == 1 {
                OcrDoubleClickScope::SingleLine
            } else {
                OcrDoubleClickScope::Paragraph
            };
        },
    );
    b.add_text_input("纯文本贴图最大宽度 (px)", "", "pin.plain_text_max_width", InputId::PinPlainTextMaxWidth, p.plain_text_max_width.to_string(), "800", true, false, 120.0);
    b.add_slider("文本贴图内边距", "", "pin.text_padding", p.text_padding as f32, 0.0, 48.0, 2.0, " px", |c, v| c.pin.text_padding = v.round().clamp(0.0, 100.0) as u16);
    b.add_text_input("文本贴图默认字体", "", "pin.text_font_family", InputId::PinTextFontFamily, p.text_font_family.clone(), "Microsoft YaHei UI", false, false, 200.0);
    b.add_slider("文本贴图默认字号", "", "pin.text_font_size", p.text_font_size as f32, 10.0, 48.0, 1.0, " px", |c, v| c.pin.text_font_size = v.round().clamp(8.0, 96.0) as u16);
    b.add_toggle("实时窗口贴图时隐藏原窗口", "创建实时动态窗口贴图时自动最小化源窗口", "pin.live_window_hide_source", p.live_window_hide_source, false, |c, v| c.pin.live_window_hide_source = v);
    b.end_card();
}

// ---------- Tab 5: 标注 ----------
fn build_tab_annotation(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let an = &state.config.annotation;

    b.begin_card("标注通用行为", "二次编辑、色板共享、边界裁剪与工具记忆", None);
    b.add_dropdown(
        "标注二次编辑模式",
        "允许选中已绘制的图形、箭头或文本再次拖拽修改",
        "annotation.secondary_edit_mode",
        &["启用 (全部可编辑)", "禁用", "完全禁用", "仅文本标注可用"],
        match an.secondary_edit_mode {
            SecondaryEditMode::Enabled => 0,
            SecondaryEditMode::Disabled => 1,
            SecondaryEditMode::CompletelyDisabled => 2,
            SecondaryEditMode::TextOnly => 3,
        },
        190.0,
        DropdownSetter::Config(
            |c, i| {
                c.annotation.secondary_edit_mode = match i {
                    1 => SecondaryEditMode::Disabled,
                    2 => SecondaryEditMode::CompletelyDisabled,
                    3 => SecondaryEditMode::TextOnly,
                    _ => SecondaryEditMode::Enabled,
                };
            },
            false,
        ),
    );
    b.add_toggle("所有标注工具共用颜色 (荧光笔独立)", "切换箭头/矩形/文字时保持当前选定颜色", "annotation.shared_color_across_tools", an.shared_color_across_tools, true, |c, v| c.annotation.shared_color_across_tools = v);
    b.add_toggle("将标注内容裁剪限制在截图选区内", "自动裁除超出选框边界的笔触", "annotation.clip_to_selection", an.clip_to_selection, false, |c, v| c.annotation.clip_to_selection = v);
    b.add_toggle("右键快速标注悬停的 UI 界面元素", "自动为鼠标下方控件套上矩形框或序号", "annotation.quick_ui_annotate", an.quick_ui_annotate, false, |c, v| c.annotation.quick_ui_annotate = v);
    b.add_slider("快速标注元素内边距", "", "annotation.quick_annotate_padding", an.quick_annotate_padding as f32, 0.0, 40.0, 1.0, " px", |c, v| c.annotation.quick_annotate_padding = v.round().clamp(0.0, 999.0) as u16);
    b.add_toggle("禁用鼠标滚轮调整线宽与字号", "", "annotation.disable_wheel_param_adjust", an.disable_wheel_param_adjust, false, |c, v| c.annotation.disable_wheel_param_adjust = v);
    b.add_toggle("记住上次使用的标注工具", "下次截图时自动激活上次选中的工具", "annotation.remember_last_tool", an.remember_last_tool, false, |c, v| c.annotation.remember_last_tool = v);
    b.end_card();

    b.begin_card("几何、序号、铅笔与折线", "专项绘图工具的对齐角度、端点风格与编号计数", None);
    b.add_segmented(
        "几何图形圆角控制点",
        "",
        "annotation.geometry_corner_handle",
        &["悬停显示", "保持显示", "隐藏"],
        match an.geometry_corner_handle {
            HandleDisplayPolicy::OnHover => 0,
            HandleDisplayPolicy::Always => 1,
            HandleDisplayPolicy::Hidden => 2,
        },
        false,
        |c, i| {
            c.annotation.geometry_corner_handle = match i {
                1 => HandleDisplayPolicy::Always,
                2 => HandleDisplayPolicy::Hidden,
                _ => HandleDisplayPolicy::OnHover,
            };
        },
    );
    b.add_segmented("序号编号字号", "", "annotation.serial_text_size", &["小", "中", "大"], size_tier_to_idx(an.serial_text_size), false, |c, i| c.annotation.serial_text_size = idx_to_size_tier(i));
    b.add_segmented("序号附带箭头大小", "", "annotation.serial_arrow_size", &["小", "中", "大"], size_tier_to_idx(an.serial_arrow_size), false, |c, i| c.annotation.serial_arrow_size = idx_to_size_tier(i));
    b.add_toggle("删除序号后自动顺延补号", "", "annotation.serial_auto_renumber", an.serial_auto_renumber, false, |c, v| c.annotation.serial_auto_renumber = v);
    b.add_toggle("序号默认从 0 开始计数", "", "annotation.serial_start_from_zero", an.serial_start_from_zero, false, |c, v| c.annotation.serial_start_from_zero = v);
    b.add_toggle("序号跨截图保持全局递增计数", "", "annotation.serial_global_counter", an.serial_global_counter, false, |c, v| c.annotation.serial_global_counter = v);
    b.add_segmented(
        "铅笔光标样式",
        "",
        "annotation.pencil_cursor",
        &["十字+圆点", "仅十字", "仅圆点"],
        match an.pencil_cursor {
            PencilCursorStyle::CrossAndDot => 0,
            PencilCursorStyle::CrossOnly => 1,
            PencilCursorStyle::DotOnly => 2,
        },
        false,
        |c, i| {
            c.annotation.pencil_cursor = match i {
                1 => PencilCursorStyle::CrossOnly,
                2 => PencilCursorStyle::DotOnly,
                _ => PencilCursorStyle::CrossAndDot,
            };
        },
    );
    b.add_dropdown(
        "铅笔按住 Shift 直线吸附角",
        "",
        "annotation.pencil_shift_snap",
        &["自由角度", "45°", "30°", "15°", "10°", "5°"],
        match an.pencil_shift_snap {
            PencilSnapAngle::Free => 0,
            PencilSnapAngle::Deg45 => 1,
            PencilSnapAngle::Deg30 => 2,
            PencilSnapAngle::Deg15 => 3,
            PencilSnapAngle::Deg10 => 4,
            PencilSnapAngle::Deg5 => 5,
        },
        150.0,
        DropdownSetter::Config(
            |c, i| {
                c.annotation.pencil_shift_snap = match i {
                    1 => PencilSnapAngle::Deg45,
                    2 => PencilSnapAngle::Deg30,
                    3 => PencilSnapAngle::Deg15,
                    4 => PencilSnapAngle::Deg10,
                    5 => PencilSnapAngle::Deg5,
                    _ => PencilSnapAngle::Free,
                };
            },
            false,
        ),
    );
    b.add_slider("铅笔最大线宽", "", "annotation.pencil_max_width", an.pencil_max_width as f32, 10.0, 200.0, 5.0, " px", |c, v| c.annotation.pencil_max_width = v.round().clamp(1.0, 999.0) as u16);
    b.add_toggle("铅笔开启贝塞尔平滑笔迹", "", "annotation.pencil_smooth_stroke", an.pencil_smooth_stroke, false, |c, v| c.annotation.pencil_smooth_stroke = v);
    b.add_segmented(
        "折线拐角与端点样式",
        "",
        "annotation.polyline_join",
        &["圆角 / 圆形", "尖角 / 方形"],
        usize::from(an.polyline_join == LineJoinStyle::Miter),
        false,
        |c, i| {
            if i == 1 {
                c.annotation.polyline_join = LineJoinStyle::Miter;
                c.annotation.polyline_cap = LineCapStyle::Square;
            } else {
                c.annotation.polyline_join = LineJoinStyle::Round;
                c.annotation.polyline_cap = LineCapStyle::Round;
            }
        },
    );
    b.end_card();

    b.begin_card("箭头、荧光笔、文本、马赛克与水印", "细节交互、智能隐私打码与自动水印", None);
    b.add_toggle("箭头双击不弹出说明文字输入框", "", "annotation.arrow_disable_dblclick_comment", an.arrow_disable_dblclick_comment, false, |c, v| c.annotation.arrow_disable_dblclick_comment = v);
    b.add_toggle("箭头隐藏中间弯曲控制手柄", "", "annotation.arrow_hide_bend_handle", an.arrow_hide_bend_handle, false, |c, v| c.annotation.arrow_hide_bend_handle = v);
    b.add_segmented(
        "荧光笔默认绘制方向",
        "",
        "annotation.highlighter_angle_mode",
        &["任意角度", "米字 8 向"],
        usize::from(an.highlighter_angle_mode == HighlighterAngleMode::EightWayOctagonal),
        false,
        |c, i| {
            c.annotation.highlighter_angle_mode = if i == 1 {
                HighlighterAngleMode::EightWayOctagonal
            } else {
                HighlighterAngleMode::AnyAngle
            };
        },
    );
    b.add_segmented(
        "文本框自动换行模式",
        "",
        "annotation.text_wrap_mode",
        &["不换行", "任意位置", "按词换行"],
        match an.text_wrap_mode {
            TextWrapMode::NoWrap => 0,
            TextWrapMode::Anywhere => 1,
            TextWrapMode::WordOrAnywhere => 2,
        },
        false,
        |c, i| {
            c.annotation.text_wrap_mode = match i {
                1 => TextWrapMode::Anywhere,
                2 => TextWrapMode::WordOrAnywhere,
                _ => TextWrapMode::NoWrap,
            };
        },
    );
    b.add_toggle("矩形橡皮擦启用二次编辑", "", "annotation.rect_eraser_secondary_edit", an.rect_eraser_secondary_edit, false, |c, v| c.annotation.rect_eraser_secondary_edit = v);
    b.add_segmented(
        "马赛克默认覆盖方式",
        "截图标注时按 Tab 可在涂抹画笔与拖动方框之间一键切换",
        "annotation.default_mosaic_shape",
        &["涂抹画笔", "拖动方框"],
        usize::from(an.default_mosaic_shape == MosaicShape::Rect),
        false,
        |c, i| {
            c.annotation.default_mosaic_shape = if i == 1 {
                MosaicShape::Rect
            } else {
                MosaicShape::Brush
            };
        },
    );
    b.add_segmented(
        "马赛克默认效果",
        "控制 Shift+7 激活马赛克工具时的默认打码类型",
        "annotation.default_mosaic_mode",
        &["马赛克", "模糊", "纯色", "擦除"],
        match an.default_mosaic_mode {
            MosaicMode::Pixelate => 0,
            MosaicMode::GaussianBlur => 1,
            MosaicMode::SolidFill => 2,
            MosaicMode::SmartErase => 3,
        },
        false,
        |c, i| {
            c.annotation.default_mosaic_mode = match i {
                1 => MosaicMode::GaussianBlur,
                2 => MosaicMode::SolidFill,
                3 => MosaicMode::SmartErase,
                _ => MosaicMode::Pixelate,
            };
        },
    );
    b.add_toggle("自动马赛克智能识别手机号 / 邮箱 / 二维码", "本地离线隐私检测，一键自动打码", "annotation.auto_mosaic_privacy_enabled", an.auto_mosaic_privacy_enabled, true, |c, v| c.annotation.auto_mosaic_privacy_enabled = v);
    b.add_toggle("每次截图自动附加默认水印", "", "annotation.auto_add_watermark", an.auto_add_watermark, false, |c, v| c.annotation.auto_add_watermark = v);
    b.end_card();
}

// ---------- Tab 6: 保存 ----------
fn build_tab_save(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let sv = &state.config.save;

    b.begin_card("图像质量与手动保存", "压缩质量、默认格式与动态变量文件名模板", None);
    b.add_slider("图像压缩质量", "适用于 JPEG / WebP / AVIF 等有损格式 (0–100%)", "save.image_quality", sv.image_quality as f32, 10.0, 100.0, 1.0, "%", |c, v| c.save.image_quality = v.round().clamp(0.0, 100.0) as u8);
    b.add_dropdown(
        "手动保存默认格式",
        "",
        "save.manual_save.default_format",
        &["PNG", "JPEG", "BMP", "WebP", "AVIF", "TIFF", "SVG", "PDF"],
        export_fmt_to_idx(sv.manual_save.default_format),
        164.0,
        DropdownSetter::Config(|c, i| {
            c.save.manual_save.default_format = idx_to_export_fmt(i);
            c.save.manual_save.last_format = None;
        }, false),
    );
    b.add_toggle("写入 EXIF 元数据信息", "", "save.write_exif", sv.write_exif, false, |c, v| c.save.write_exif = v);
    b.add_toggle("保存完成后自动复制文件到剪贴板", "", "save.post_save_copy_file", sv.post_save_copy_file, false, |c, v| c.save.post_save_copy_file = v);
    b.add_toggle("保存完成后自动复制文件路径", "", "save.post_save_copy_path", sv.post_save_copy_path, false, |c, v| c.save.post_save_copy_path = v);
    b.add_toggle(
        "记住上次手动保存的文件扩展名",
        "下次保存时优先选用上次成功保存的格式",
        "save.manual_save.remember_last_extension",
        sv.manual_save.remember_last_extension,
        false,
        |c, v| {
            c.save.manual_save.remember_last_extension = v;
            c.save.manual_save.last_format = None;
        },
    );
    b.add_text_input(
        "手动保存文件名模板",
        "支持 $yyyy-MM-dd_HH-mm-ss$、$title$、$exe$ 等占位符",
        "save.manual_save.filename_template",
        InputId::SaveManualTemplate,
        sv.manual_save.filename_template.clone(),
        "SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png",
        true,
        false,
        296.0,
    );
    let preview = expand_filename_template(&sv.manual_save.filename_template, &TemplateContext::default());
    b.add_status_banner(format!("文件名实时预览：{preview}"), StatusTone::Accent, None);
    b.end_card();

    b.begin_card("快速保存与快速录制", "免弹窗一键落盘路径模板与通知行为", None);
    b.add_path_input(
        "快速保存路径模板",
        "支持 %MYDESKTOP%、%MYPICTURES%、%MYDOCUMENTS% 环境变量",
        "save.quick_save.path_template",
        InputId::SaveQuickPath,
        sv.quick_save.path_template.clone(),
        r"%MYDESKTOP%\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png",
        FolderTarget::QuickSave,
    );
    b.add_segmented(
        "快速保存重名处理",
        "",
        "save.quick_save.conflict_policy",
        &["数字后缀", "覆盖原文件"],
        usize::from(sv.quick_save.conflict_policy == NameConflictPolicy::Overwrite),
        false,
        |c, i| {
            c.save.quick_save.conflict_policy = if i == 1 {
                NameConflictPolicy::Overwrite
            } else {
                NameConflictPolicy::AppendNumber
            };
        },
    );
    b.add_toggle("快速保存成功后弹出系统通知", "", "save.quick_save.show_notification", sv.quick_save.show_notification, false, |c, v| c.save.quick_save.show_notification = v);
    b.add_segmented(
        "点击保存通知动作",
        "",
        "save.quick_save.notification_click_action",
        &["定位文件", "复制文件", "复制路径"],
        match sv.quick_save.notification_click_action {
            SaveNotifyClickAction::RevealInExplorer => 0,
            SaveNotifyClickAction::CopyFile => 1,
            SaveNotifyClickAction::CopyPath => 2,
        },
        false,
        |c, i| {
            c.save.quick_save.notification_click_action = match i {
                1 => SaveNotifyClickAction::CopyFile,
                2 => SaveNotifyClickAction::CopyPath,
                _ => SaveNotifyClickAction::RevealInExplorer,
            };
        },
    );
    b.add_toggle("快速录制启用固定自动保存路径", "停止录屏后免弹窗直接保存 MP4 文件", "save.quick_record.fixed_path_enabled", sv.quick_record.fixed_path_enabled, false, |c, v| c.save.quick_record.fixed_path_enabled = v);
    b.add_path_input(
        "快速录制 MP4 路径模板",
        "",
        "save.quick_record.path_template",
        InputId::SaveQuickRecordPath,
        sv.quick_record.path_template.clone(),
        r"%MYDOCUMENTS%\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.mp4",
        FolderTarget::QuickRecord,
    );
    b.add_segmented(
        "快速录制重名处理",
        "",
        "save.quick_record.conflict_policy",
        &["数字后缀", "覆盖原文件"],
        usize::from(sv.quick_record.conflict_policy == NameConflictPolicy::Overwrite),
        false,
        |c, i| {
            c.save.quick_record.conflict_policy = if i == 1 {
                NameConflictPolicy::Overwrite
            } else {
                NameConflictPolicy::AppendNumber
            };
        },
    );
    b.end_card();

    b.begin_card("自动归档保存与过期清理", "按触发场景后台静默备份截图并定期清理旧文件", None);
    b.add_toggle("启用自动保存归档", "执行指定截图动作时自动备份一份原图至目录", "save.auto_save.enabled", sv.auto_save.enabled, true, |c, v| c.save.auto_save.enabled = v);
    b.add_path_input(
        "自动保存路径模板",
        "",
        "save.auto_save.path_template",
        InputId::SaveAutoPath,
        sv.auto_save.path_template.clone(),
        r"%MYDOCUMENTS%\SwiftPinAutoSave\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png",
        FolderTarget::AutoSave,
    );
    b.add_segmented(
        "自动保存重名处理",
        "",
        "save.auto_save.conflict_policy",
        &["数字后缀", "覆盖原文件"],
        usize::from(sv.auto_save.conflict_policy == NameConflictPolicy::Overwrite),
        false,
        |c, i| {
            c.save.auto_save.conflict_policy = if i == 1 {
                NameConflictPolicy::Overwrite
            } else {
                NameConflictPolicy::AppendNumber
            };
        },
    );
    b.add_toggle("自动清理超期历史文件", "启动时清理早于保留天数的自动保存文件", "save.auto_save.auto_clean_enabled", sv.auto_save.auto_clean_enabled, false, |c, v| c.save.auto_save.auto_clean_enabled = v);
    b.add_slider("自动清理保留天数", "", "save.auto_save.auto_clean_days", sv.auto_save.auto_clean_days as f32, 1.0, 365.0, 1.0, " 天", |c, v| c.save.auto_save.auto_clean_days = v.round().clamp(1.0, 365.0) as u16);
    b.add_toggle_chips(
        "自动保存触发动作 (7 项)",
        "勾选需要触发静默备份的截图完成事件",
        vec![
            ToggleChipSpec { label: "复制", checked: sv.auto_save.trigger_on_copy, config_key: "save.auto_save.trigger_on_copy", setter: |c, v| c.save.auto_save.trigger_on_copy = v },
            ToggleChipSpec { label: "贴图", checked: sv.auto_save.trigger_on_pin, config_key: "save.auto_save.trigger_on_pin", setter: |c, v| c.save.auto_save.trigger_on_pin = v },
            ToggleChipSpec { label: "文字识别", checked: sv.auto_save.trigger_on_ocr, config_key: "save.auto_save.trigger_on_ocr", setter: |c, v| c.save.auto_save.trigger_on_ocr = v },
            ToggleChipSpec { label: "AI 翻译", checked: sv.auto_save.trigger_on_translate, config_key: "save.auto_save.trigger_on_translate", setter: |c, v| c.save.auto_save.trigger_on_translate = v },
            ToggleChipSpec { label: "保存", checked: sv.auto_save.trigger_on_save, config_key: "save.auto_save.trigger_on_save", setter: |c, v| c.save.auto_save.trigger_on_save = v },
            ToggleChipSpec { label: "长截图", checked: sv.auto_save.trigger_on_long_shot, config_key: "save.auto_save.trigger_on_long_shot", setter: |c, v| c.save.auto_save.trigger_on_long_shot = v },
            ToggleChipSpec { label: "图像编辑", checked: sv.auto_save.trigger_on_image_edit, config_key: "save.auto_save.trigger_on_image_edit", setter: |c, v| c.save.auto_save.trigger_on_image_edit = v },
        ],
    );
    b.end_card();
}

// ---------- Tab 7: 鼠标 ----------
fn build_tab_pin_mouse(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let status = validate_pin_mouse_status(&state.config.pin_mouse);
    let tone = if status.contains("检测到冲突") || status.contains("不支持") {
        StatusTone::Warn
    } else {
        StatusTone::Ok
    };

    b.begin_card("冲突检测与格式说明", "支持中英文格式实时解析（如 滚轮、Alt+滚轮、Ctrl+左键拖动、无）", None);
    b.add_status_banner(status, tone, None);
    b.end_card();

    let rows = pin_mouse_binding_rows(&state.config.pin_mouse);
    let groups: [(&str, std::ops::Range<usize>); 3] = [
        ("视图缩放与透明度 (4 项)", 0..4),
        ("关闭、复制与缩略图 (8 项)", 4..12),
        ("菜单、标注与拖拽交互 (6 项)", 12..18),
    ];
    for (title, range) in groups {
        b.begin_card(title, "", None);
        for idx in range {
            if let Some(&(key, label, chord)) = rows.get(idx) {
                b.add_text_input(
                    label,
                    "",
                    key,
                    InputId::PinMouse(idx),
                    format_mouse_chord_zh(chord),
                    "无",
                    true,
                    false,
                    210.0,
                );
            }
        }
        b.end_card();
    }
}

// ---------- Tab 8: 全局鼠标 ----------
fn build_tab_global_mouse(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let gm = &state.config.global_mouse;
    let (status, tone) = match validate_global_gestures(gm) {
        Err(problem) => (problem, StatusTone::Warn),
        Ok(_) if gm != &state.applied_config.global_mouse => (
            "手势已修改，点击「应用」后即可在此窗口试用。".into(),
            StatusTone::Accent,
        ),
        Ok(count) => match &state.mouse_status {
            Some(GlobalMouseStatus::Paused) => (
                "全局快捷键和鼠标手势已暂停。请在托盘菜单中恢复。".into(),
                StatusTone::Warn,
            ),
            Some(GlobalMouseStatus::Failed(err)) => (format!("监听失败，{err}"), StatusTone::Danger),
            Some(GlobalMouseStatus::Unbound) | None => (validate_global_mouse_status(gm), StatusTone::Neutral),
            Some(GlobalMouseStatus::Listening) => (
                format!("正在监听 {count} 项手势，可直接在设置窗口上拖动试用。"),
                StatusTone::Ok,
            ),
        },
    };

    b.begin_card("监听状态", "", None);
    let retry = matches!(state.mouse_status, Some(GlobalMouseStatus::Listening | GlobalMouseStatus::Failed(_)))
        .then(|| ("重新监听".into(), BtnVariant::Secondary, SpecialAction::RestartGlobalMouse));
    b.add_status_banner(status, tone, retry);
    b.end_card();

    b.begin_card("拖动手势", "点击输入框选择修饰键和鼠标键，也可以输入组合。中键指按住滚轮拖动。", None);
    let rows = global_mouse_gesture_rows(gm);
    for (idx, (key, label, chord)) in rows.into_iter().enumerate() {
        b.add_text_input(
            label,
            "",
            key,
            InputId::GlobalMouse(idx),
            format_mouse_chord_zh(chord),
            "无",
            true,
            false,
            210.0,
        );
        if state.selected_gesture == Some(idx) && b.matches_search(label, "") {
            add_gesture_buttons(b, idx, chord);
        }
    }
    b.add_button_row(vec![
        ("清除全部手势".into(), BtnVariant::DangerSoft, SpecialAction::ClearAllGlobalMouse, 124.0),
    ]);
    b.end_card();

    b.begin_card("遮罩视觉与程序排除", "", None);
    b.add_toggle("全局手势拖动框选时显示暗色遮罩", "增强框选边界对比度", "global_mouse.show_dim_mask", gm.show_dim_mask, false, |c, v| c.global_mouse.show_dim_mask = v);
    b.add_text_input(
        "忽略程序列表",
        "支持进程名与 * 通配符，英文逗号分隔",
        "global_mouse.ignore_apps",
        InputId::GlobalMouseIgnoreApps,
        gm.ignore_apps.join(", "),
        "例如：photoshop.exe, blender.exe",
        true,
        false,
        280.0,
    );
    b.end_card();
}

fn add_gesture_buttons(b: &mut CanvasBuilder<'_>, index: usize, chord: MouseChord) {
    let variant = |active| if active { BtnVariant::PrimarySolid } else { BtnVariant::Secondary };
    let mods = chord.modifiers;
    let mut keys = Vec::new();
    for (label, selected, modifiers) in [
        ("Win", mods.win, ModifierKeys { win: !mods.win, ..mods }),
        ("Ctrl", mods.ctrl, ModifierKeys { ctrl: !mods.ctrl, ..mods }),
        ("Alt", mods.alt, ModifierKeys { alt: !mods.alt, ..mods }),
        ("Shift", mods.shift, ModifierKeys { shift: !mods.shift, ..mods }),
    ] {
        let trigger = if is_drag_trigger(chord.trigger) { chord.trigger } else { MouseTrigger::LeftDrag };
        let action = SpecialAction::SetGesture(index, MouseChord { modifiers, trigger });
        keys.push((label.into(), variant(selected), action, 68.0));
    }
    b.add_button_row(keys);
    let mut buttons = Vec::new();
    for (label, trigger) in [
        ("左键", MouseTrigger::LeftDrag),
        ("中键", MouseTrigger::MiddleDrag),
        ("右键", MouseTrigger::RightDrag),
        ("侧键 1", MouseTrigger::X1Drag),
        ("侧键 2", MouseTrigger::X2Drag),
    ] {
        let mut next = MouseChord { trigger, ..chord };
        if next.modifiers == ModifierKeys::default() {
            next.modifiers.win = true;
        }
        buttons.push((label.into(), variant(chord.trigger == trigger), SpecialAction::SetGesture(index, next), 74.0));
    }
    buttons.push(("清除".into(), BtnVariant::DangerSoft, SpecialAction::SetGesture(index, MouseChord::NONE), 64.0));
    b.add_button_row(buttons);
}

// ---------- Tab 9: 快捷键 / 动作 ----------
fn build_tab_shortcuts_actions(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    shortcut_editor::build_global_list(state, b);
    let sc = &state.config.shortcuts;

    b.begin_card("PrintScreen (PrtSc)", "系统截图工具占用 PrtSc 时，可在这里切换 Windows 的按键设置。", None);
    b.add_toggle_ex(
        "接管键盘 PrintScreen (PrtSc) 键快速截图",
        "使用上方绑定的按键触发快速截图，系统占用 PrtSc 时会尝试备用监听方式",
        "shortcuts.intercept_print_screen",
        sc.intercept_print_screen,
        true,
        None,
        true,
        |cfg, v| {
            cfg.shortcuts.intercept_print_screen = v;
            if v {
                cfg.shortcuts.ensure_default_prtsc_action();
                let prtsc = crate::hotkeys::parse_hotkey("PrtSc");
                let bound = cfg.shortcuts.actions.iter().any(|entry| {
                    entry.hotkey.as_deref().and_then(crate::hotkeys::parse_hotkey) == prtsc
                });
                if !bound && let Some(entry) = cfg.shortcuts.actions.iter_mut()
                    .find(|a| a.id == "capture_prtsc" && a.hotkey.is_none())
                {
                    entry.hotkey = Some("PrtSc".into());
                }
            }
        },
    );
    let prtsc_btn_label = if state.prtsc_win_enabled {
        "关闭 Win11 截图占用 PrtSc"
    } else {
        "恢复 Win11 截图占用"
    };
    b.add_status_banner(
        format!("PrtSc 状态：{}", state.prtsc_status_msg),
        if state.prtsc_win_enabled { StatusTone::Warn } else { StatusTone::Ok },
        Some((prtsc_btn_label.into(), BtnVariant::AccentSoft, SpecialAction::ToggleWinPrtScSnipping)),
    );
    b.add_button_row(vec![
        ("打开 Windows 键盘设置".into(), BtnVariant::Secondary, SpecialAction::OpenWinKeyboardSettings, 174.0),
    ]);
    b.end_card();

    let sel_idx = state
        .selected_action_idx
        .min(sc.actions.len().saturating_sub(1));
    if let Some(cur) = sc.actions.get(sel_idx) {
        let title_str = format!("动作编辑器 — {}", localize_action_display_name(cur));
        b.begin_card(title_str, "触发快捷键或点击对应托盘菜单时，点影会执行下面的代码。", None);
        b.add_text_input(
            "动作显示名称",
            "",
            "shortcuts.actions",
            InputId::ActionName,
            localize_action_display_name(cur).to_string(),
            "输入动作名称",
            false,
            false,
            240.0,
        );

        b.add_toggle(
            "显示在右键托盘菜单中",
            "",
            "shortcuts.actions",
            cur.show_in_tray_menu,
            false,
            |_, _| {}, // Handled via custom toggle intercept in dispatch
        );
        b.add_text_input(
            "此动作单独忽略程序",
            "英文逗号分隔，在这些程序前台时不响应此快捷键",
            "shortcuts.actions",
            InputId::ActionIgnoreApps,
            cur.ignore_apps.join(", "),
            "例如：mstsc.exe",
            true,
            false,
            240.0,
        );
        b.add_code_box(
            "要执行的操作（JavaScript）",
            Some(InputId::ActionScriptCode),
            cur.script_code.clone(),
            106.0,
            false,
        );
        b.add_status_banner(
            state.script_status_msg.clone(),
            state.script_status_tone,
            Some(("运行一次".into(), BtnVariant::PrimarySolid, SpecialAction::TestSelectedScript)),
        );
        b.end_card();
    }

    b.begin_card("全局快捷键防冲突规则", "", None);
    b.add_toggle(
        "独占全屏游戏时暂停全局快捷键和鼠标手势",
        "退出全屏后自动恢复",
        "shortcuts.disable_in_fullscreen_games",
        sc.disable_in_fullscreen_games,
        true,
        |c, v| c.shortcuts.disable_in_fullscreen_games = v,
    );
    b.add_text_input(
        "全局忽略程序列表",
        "英文逗号分隔，在这些程序激活时暂停全部全局热键",
        "shortcuts.global_ignore_apps",
        InputId::GlobalShortcutIgnoreApps,
        sc.global_ignore_apps.join(", "),
        "例如：vmware.exe, mstsc.exe",
        true,
        false,
        280.0,
    );
    b.end_card();
}

// ---------- Tab 10: 内置快捷键 ----------
fn build_tab_builtin_shortcuts(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    shortcut_editor::build_builtin_list(state, b);
}

// ---------- Tab 11: 脚本 ----------
fn build_tab_script_reference(_state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    b.begin_card("从常用动作开始", "选一个示例添加到「快捷键 / 动作」，点击新动作设置按键，再点「应用」。也可以从托盘右键菜单运行。", None);
    for (index, (name, description, _)) in SCRIPT_EXAMPLES.iter().enumerate() {
        b.add_status_banner(
            format!("{name}\n{description}"),
            StatusTone::Neutral,
            Some(("添加为动作".into(), BtnVariant::AccentSoft, SpecialAction::AddScriptExample(index))),
        );
    }
    b.end_card();

    b.begin_card("自己编写脚本", "在「快捷键 / 动作」中点击「新建自定义动作」，编辑名称和代码，点击「运行一次」查看效果。", None);
    b.add_code_box("复制当前窗口的示例代码", None, SCRIPT_EXAMPLES[0].2.into(), 46.0, true);
    b.add_info_text(
        "从命令行执行代码或脚本文件",
        "swiftpin.exe -r \"swiftpin.screenShotAndPin()\"\nswiftpin.exe -f \"C:\\Scripts\\workflow.js\"",
        true,
        2,
    );
    b.add_button_row(vec![
        ("复制完整 JS API 速查文档".into(), BtnVariant::AccentSoft, SpecialAction::CopyScriptReference, 198.0),
    ]);
    b.end_card();

    b.begin_card("JavaScript 接口速查", "swiftpin 和 pixpin 两种写法都可以调用内置操作。", None);
    b.add_code_box("", None, script_api_reference_text().to_string(), 620.0, true);
    b.end_card();
}

// ---------- Tab 12: 导出 / 导入与同步 ----------
fn build_tab_export_import_sync(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let sy = &state.config.sync;

    b.begin_card("便携配置迁移 (.swiftconf / .pixconf)", "仅导出非默认的可迁移项，自动剔除本机路径、代理与密钥", None);
    b.add_toggle(
        "高亮加粗显示已修改的非默认配置项",
        "在设置面板中用蓝点与半粗体标记偏离出厂默认值的项目",
        "sync.bold_non_default_items",
        sy.bold_non_default_items,
        false,
        |c, v| c.sync.bold_non_default_items = v,
    );
    b.add_button_row(vec![
        ("导出配置 (.swiftconf)".into(), BtnVariant::PrimarySolid, SpecialAction::ExportConf, 168.0),
        ("导入配置 (.swiftconf)".into(), BtnVariant::Secondary, SpecialAction::ImportConf, 168.0),
    ]);
    b.end_card();

    b.begin_card("多设备双向云端同步", "支持本地/网盘目录、WebDAV、自定义 HTTP 及 S3 兼容对象存储", None);
    b.add_toggle(
        "启用后台定时自动云同步",
        "基于每项配置的时间戳自动合并多端更改",
        "sync.auto_sync",
        sy.auto_sync,
        true,
        |c, v| c.sync.auto_sync = v,
    );
    b.add_text_input(
        "自动同步间隔 (分钟)",
        "",
        "sync.sync_interval_mins",
        InputId::SyncIntervalMins,
        sy.sync_interval_mins.to_string(),
        "15",
        true,
        false,
        120.0,
    );
    let backend_idx = match sy.backend {
        CloudSyncBackend::Disabled => 0,
        CloudSyncBackend::SyncFolder { .. } => 1,
        CloudSyncBackend::WebDav { .. } => 2,
        CloudSyncBackend::CustomHttp { .. } => 3,
        CloudSyncBackend::S3 { .. } => 4,
    };
    b.add_dropdown(
        "云同步存储后端",
        "",
        "sync.backend",
        &["已禁用", "本地 / 网盘同步目录", "WebDAV", "自定义 HTTP", "S3 兼容对象存储"],
        backend_idx,
        216.0,
        DropdownSetter::Config(
            |cfg, i| {
                cfg.sync.backend = match i {
                    1 => CloudSyncBackend::SyncFolder { folder_path: String::new() },
                    2 => CloudSyncBackend::WebDav {
                        url: String::new(),
                        username: String::new(),
                        password: String::new(),
                    },
                    3 => CloudSyncBackend::CustomHttp {
                        endpoint: String::new(),
                        bearer_token: String::new(),
                    },
                    4 => CloudSyncBackend::S3 {
                        endpoint: String::new(),
                        bucket: String::new(),
                        region: "us-east-1".into(),
                        access_key: String::new(),
                        secret_key: String::new(),
                        object_key: "swiftpin_cloud_sync.json".into(),
                    },
                    _ => CloudSyncBackend::Disabled,
                };
            },
            true,
        ),
    );
    match &sy.backend {
        CloudSyncBackend::Disabled => {}
        CloudSyncBackend::SyncFolder { folder_path } => {
            b.add_path_input(
                "本地 / 网盘同步目录",
                "可指向 OneDrive / iCloud / Dropbox / 坚果云同步文件夹",
                "sync.backend",
                InputId::SyncEndpoint,
                folder_path.clone(),
                r"例如：C:\Users\You\OneDrive\SwiftPinSync",
                FolderTarget::SyncFolder,
            );
        }
        CloudSyncBackend::WebDav { url, username, password } => {
            b.add_text_input("WebDAV 服务端 URL", "", "sync.backend", InputId::SyncEndpoint, url.clone(), "https://dav.example.com/swiftpin/", true, false, 290.0);
            b.add_text_input("WebDAV 用户名", "", "sync.backend", InputId::SyncUser, username.clone(), "username", true, false, 220.0);
            b.add_text_input("WebDAV 密码 / 应用密码", "", "sync.backend", InputId::SyncPass, password.clone(), "••••••••", true, true, 220.0);
        }
        CloudSyncBackend::CustomHttp { endpoint, bearer_token } => {
            b.add_text_input("自定义 HTTP 同步地址", "", "sync.backend", InputId::SyncEndpoint, endpoint.clone(), "https://sync.example.com/api/config", true, false, 290.0);
            b.add_text_input("Bearer Token", "", "sync.backend", InputId::SyncPass, bearer_token.clone(), "Bearer Token", true, true, 240.0);
        }
        CloudSyncBackend::S3 { endpoint, bucket, region, access_key, secret_key, .. } => {
            b.add_text_input("S3 Endpoint 地址", "", "sync.backend", InputId::SyncEndpoint, endpoint.clone(), "https://s3.amazonaws.com", true, false, 290.0);
            b.add_text_input("存储桶名称 (Bucket)", "", "sync.backend", InputId::SyncBucket, bucket.clone(), "swiftpin-sync", true, false, 220.0);
            b.add_text_input("区域 (Region)", "", "sync.backend", InputId::SyncRegion, region.clone(), "us-east-1", true, false, 180.0);
            b.add_text_input("Access Key", "", "sync.backend", InputId::SyncUser, access_key.clone(), "AKIA...", true, false, 240.0);
            b.add_text_input("Secret Key", "", "sync.backend", InputId::SyncPass, secret_key.clone(), "••••••••", true, true, 240.0);
        }
    }
    b.add_status_banner(
        state.sync_status_msg.clone(),
        state.sync_status_tone,
        Some(("立即同步".into(), BtnVariant::PrimarySolid, SpecialAction::SyncNow)),
    );
    b.end_card();
}

// ---------- Tab 13: 性能与关于 ----------
fn build_tab_performance(state: &SettingsUiState, b: &mut CanvasBuilder<'_>) {
    let pf = &state.config.performance;
    let mod_count = state.modified_keys.len();

    b.begin_card("实时进程资源遥测", "关闭本设置窗口后，全部 Direct2D / GPU 资源自动清零释放", None);
    b.add_kpi_grid(vec![
        KpiTileSpec {
            label: "工作集内存 (Working Set)",
            value: format!("{:.2}", state.mem_ws_kb as f64 / 1024.0),
            unit: "MB",
            accent_tone: StatusTone::Ok,
        },
        KpiTileSpec {
            label: "私有提交内存 (Private)",
            value: format!("{:.2}", state.mem_priv_kb as f64 / 1024.0),
            unit: "MB",
            accent_tone: StatusTone::Accent,
        },
        KpiTileSpec {
            label: "已自定义非默认项",
            value: format!("{mod_count}"),
            unit: "项",
            accent_tone: StatusTone::Neutral,
        },
    ]);
    b.add_button_row(vec![
        ("检测本机硬件 H.264 编码器".into(), BtnVariant::AccentSoft, SpecialAction::ProbeHwEncoders, 204.0),
        ("刷新实时内存占用".into(), BtnVariant::Secondary, SpecialAction::RefreshMemoryTelemetry, 148.0),
    ]);
    if let Some(ref encs) = state.hw_encoders {
        let msg = if encs.is_empty() {
            "未检测到专用硬件编码器，录屏将自动采用 Windows Media Foundation 高效软编。".into()
        } else {
            format!("已检测到硬件 H.264 编码器：{}", encs.join("  ·  "))
        };
        b.add_status_banner(msg, if encs.is_empty() { StatusTone::Neutral } else { StatusTone::Ok }, None);
    }
    b.end_card();

    b.begin_card("截图性能诊断", "先截图并拖动选区，按 Esc 退出也可记录。仅保留本次运行中最近一次的数据。", None);
    b.add_button_row(vec![
        ("复制性能诊断".into(), BtnVariant::AccentSoft, SpecialAction::CopyOverlayDiagnostics, 144.0),
    ]);
    b.end_card();

    b.begin_card("内存驻留策略", "在极致省内存 (< 5 MB) 与毫秒级热唤醒之间自由平衡", None);
    let (prof_idx, ttl_val) = match pf.residency {
        ResidencyProfile::UltraLowMemory { idle_ttl_secs } => (0, idle_ttl_secs),
        ResidencyProfile::HotStandby => (1, 60),
    };
    b.add_choice_cards(
        "运行驻留档位",
        "",
        "performance.residency",
        vec![
            ChoiceCardSpec {
                title: "超低内存模式",
                subtitle: "空闲自动释放 GPU 上下文，托盘常驻 < 5 MB",
                badge: Some("推荐"),
                swatch: Some((GlassColor::rgb(0x30, 0xD1, 0x58), GlassColor::rgb(0x16, 0x65, 0x34))),
            },
            ChoiceCardSpec {
                title: "极速热待命模式",
                subtitle: "常驻 ~25 MB GPU 管线，保证 < 8 ms 瞬时唤起",
                badge: None,
                swatch: Some((GlassColor::rgb(0x38, 0x98, 0xFF), GlassColor::rgb(0x1D, 0x4E, 0xD8))),
            },
        ],
        prof_idx,
        ChoiceAction::ResidencyProfile,
    );
    if matches!(pf.residency, ResidencyProfile::UltraLowMemory { .. }) {
        b.add_slider(
            "空闲自动回收延迟",
            "结束截图且无贴图后等待多久释放 GPU 资源 (5–300 秒)",
            "performance.residency",
            ttl_val.min(300) as f32,
            5.0,
            300.0,
            5.0,
            " 秒",
            |cfg, v| {
                cfg.performance.residency = ResidencyProfile::UltraLowMemory {
                    idle_ttl_secs: v.round().clamp(5.0, 3600.0) as u32,
                };
            },
        );
    }
    b.add_toggle(
        "截图历史磁盘按需缓存",
        "将历史截图持久化至磁盘而非驻留内存，显著压低内存峰值",
        "performance.disk_backed_history",
        pf.disk_backed_history,
        true,
        |c, v| c.performance.disk_backed_history = v,
    );
    b.add_toggle(
        "空闲时自动整理工作集 (EmptyWorkingSet)",
        "在进入休眠托盘时主动归还闲置物理内存页给系统",
        "performance.trim_working_set_on_idle",
        pf.trim_working_set_on_idle,
        false,
        |c, v| c.performance.trim_working_set_on_idle = v,
    );
    b.end_card();

    add_software_update_card(state, b);

    b.begin_card(
        "关于 Pip 点影",
        "原生 Rust + Win32 / Direct2D 1.1 / DirectWrite / DXGI",
        Some(APP_VERSION_TAG),
    );
    b.add_info_text(
        "关于 Pip 点影",
        "Pip 点影是一款免费开源的 Windows 截图工具，支持贴图、标注、长截图、文字识别、翻译和录屏。",
        false,
        3,
    );
    b.end_card();
}

// ============================================================================
// 4. Direct2D 1.1 + DirectWrite Liquid Glass Renderer & Vector Icon Artist
// ============================================================================

struct FontSet {
    factory: IDWriteFactory,
    hero_title: IDWriteTextFormat,
    card_title: IDWriteTextFormat,
    row_title: IDWriteTextFormat,
    row_title_bold: IDWriteTextFormat,
    brand_title: IDWriteTextFormat,
    nav_regular: IDWriteTextFormat,
    nav_active: IDWriteTextFormat,
    body: IDWriteTextFormat,
    body_med: IDWriteTextFormat,
    body_center: IDWriteTextFormat,
    desc: IDWriteTextFormat,
    small_med: IDWriteTextFormat,
    small_center: IDWriteTextFormat,
    segment: IDWriteTextFormat,
    pill: IDWriteTextFormat,
    mono: IDWriteTextFormat,
    mono_med: IDWriteTextFormat,
    mono_center: IDWriteTextFormat,
    kpi_num: IDWriteTextFormat,
    tabular_typo: Option<IDWriteTypography>,
}

impl FontSet {
    // Measure at the same DIP width and with the same font fallback as DrawText.
    fn measure(&self, text: &str, fmt: &IDWriteTextFormat, width: f32) -> DWRITE_TEXT_METRICS {
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if !text.is_empty() {
            let utf16: Vec<_> = text.encode_utf16().collect();
            unsafe {
                if let Ok(layout) = self.factory.CreateTextLayout(&utf16, fmt, width.max(1.0), 65536.0) {
                    let _ = layout.GetMetrics(&mut metrics);
                }
            }
        }
        metrics
    }

    fn width(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        self.measure(text, fmt, 65536.0).width.ceil()
    }

    fn desc_height(&self, text: &str, width: f32) -> f32 {
        self.measure(text, &self.desc, width).height.ceil().max(18.0)
    }

    fn create(dwrite: &IDWriteFactory, ui_font_pref: &str) -> Result<Self, SettingsUiError> {
        let ui_fam = resolve_ui_font_family(ui_font_pref);
        let mono_fam = "Cascadia Mono";
        let mk = |fam: &str,
                  size: f32,
                  weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
                  align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
                  para: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
                  wrap: bool|
         -> Result<IDWriteTextFormat, SettingsUiError> {
            let fam_w = to_wide(fam);
            let loc_w = to_wide("zh-CN");
            // SAFETY: Valid DirectWrite factory & null-terminated UTF-16 font/locale names.
            unsafe {
                let fmt = dwrite
                    .CreateTextFormat(
                        PCWSTR(fam_w.as_ptr()),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        PCWSTR(loc_w.as_ptr()),
                    )
                    .map_err(|e| SettingsUiError::Window(format!("CreateTextFormat 失败: {e}")))?;
                let _ = fmt.SetTextAlignment(align);
                let _ = fmt.SetParagraphAlignment(para);
                if wrap {
                    let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                } else {
                    let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    if let Ok(ellipsis) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
                        let trim = DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        };
                        let _ = fmt.SetTrimming(&trim, Some(&ellipsis));
                    }
                }
                Ok(fmt)
            }
        };

        let tabular_typo = unsafe {
            dwrite.CreateTypography().ok().inspect(|t| {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            })
        };

        Ok(Self {
            factory: dwrite.clone(),
            hero_title: mk(ui_fam, 20.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, false)?,
            card_title: mk(ui_fam, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            row_title: mk(ui_fam, 13.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            row_title_bold: mk(ui_fam, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            brand_title: mk(ui_fam, 13.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            nav_regular: mk(ui_fam, 13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            nav_active: mk(ui_fam, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            body: mk(ui_fam, 12.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, true)?,
            body_med: mk(ui_fam, 12.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            body_center: mk(ui_fam, 12.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            desc: mk(ui_fam, 12.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            small_med: mk(ui_fam, 11.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            segment: mk(ui_fam, 11.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, true)?,
            small_center: mk(ui_fam, 11.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            pill: mk(ui_fam, 10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            mono: mk(mono_fam, 11.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, true)?,
            mono_med: mk(mono_fam, 11.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            mono_center: mk(mono_fam, 11.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            kpi_num: mk(ui_fam, 24.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
            tabular_typo,
        })
    }
}

fn tab_icon_index(icon: TabIconKind) -> usize {
    match icon {
        TabIconKind::System => 0,
        TabIconKind::Appearance => 1,
        TabIconKind::Screenshot => 2,
        TabIconKind::Pin => 3,
        TabIconKind::Annotation => 4,
        TabIconKind::Save => 5,
        TabIconKind::PinMouse => 6,
        TabIconKind::GlobalMouse => 7,
        TabIconKind::ShortcutsActions => 8,
        TabIconKind::BuiltInShortcuts => 9,
        TabIconKind::ScriptReference => 10,
        TabIconKind::ExportImportSync => 11,
        TabIconKind::Performance => 12,
    }
}

/// Reusable Direct2D 1.1 brush / stroke / UTF-16 scratch cache for `< 0.5 ms` 240 FPS Settings repaints!
/// All COM fields are dropped strictly BEFORE `ID2D1DeviceContext::SetTarget(None)` and `DestroyWindow`.
struct D2dSettingsCache {
    scratch: ID2D1SolidColorBrush,
    scratch_alt: ID2D1SolidColorBrush,
    round_stroke: Option<ID2D1StrokeStyle>,
    /// Key `(is_dark, dark_tint, use_acrylic, win_w_px, win_h_px)` for cached background & theme gradients.
    bg_key: Option<(bool, DarkGlassTint, bool, u32, u32)>,
    shell_base_grad: Option<ID2D1LinearGradientBrush>,
    shell_glows: Vec<ID2D1RadialGradientBrush>,
    sidebar_grad: Option<ID2D1LinearGradientBrush>,
    sidebar_active_grad: Option<ID2D1LinearGradientBrush>,
    card_sheen_grad: Option<ID2D1LinearGradientBrush>,
    btn_pri_grad: Option<ID2D1LinearGradientBrush>,
    btn_pri_hover_grad: Option<ID2D1LinearGradientBrush>,
    logo_grad: Option<ID2D1LinearGradientBrush>,
    brand_emblem_geos: Vec<ID2D1PathGeometry>,
    bottom_fade_grad: Option<ID2D1LinearGradientBrush>,
    tab_badge_grads: Vec<Option<ID2D1LinearGradientBrush>>,
    utf16_buf: Vec<u16>,
}

impl D2dSettingsCache {
    unsafe fn create(rt: &ID2D1RenderTarget, factory: &ID2D1Factory1) -> Option<Self> {
        let white = GlassColor::rgb(255, 255, 255).to_d2d();
        let scratch = unsafe { rt.CreateSolidColorBrush(&white, None).ok()? };
        let scratch_alt = unsafe { rt.CreateSolidColorBrush(&white, None).ok()? };
        let round_stroke = unsafe { create_round_stroke(factory) };
        let mut tab_badge_grads = Vec::with_capacity(SETTINGS_TABS.len());
        for tab in &SETTINGS_TABS {
            let meta = tab_visual_meta(tab.id);
            tab_badge_grads.push(unsafe {
                linear_brush(
                    rt,
                    0.0,
                    0.0,
                    0.0,
                    32.0,
                    &[(0.0, meta.grad_top), (1.0, meta.grad_bot)],
                )
            });
        }
        let brand_emblem_geos = unsafe { build_pip_s06_emblem_geos(factory) };
        Some(Self {
            scratch,
            scratch_alt,
            round_stroke,
            bg_key: None,
            shell_base_grad: None,
            shell_glows: Vec::new(),
            sidebar_grad: None,
            sidebar_active_grad: None,
            card_sheen_grad: None,
            btn_pri_grad: None,
            btn_pri_hover_grad: None,
            logo_grad: None,
            brand_emblem_geos,
            bottom_fade_grad: None,
            tab_badge_grads,
            utf16_buf: Vec::with_capacity(256),
        })
    }

    fn invalidate_bg(&mut self) {
        self.bg_key = None;
    }

    #[inline]
    unsafe fn brush(&self, c: GlassColor) -> &ID2D1SolidColorBrush {
        unsafe {
            self.scratch.SetColor(&c.to_d2d());
        }
        &self.scratch
    }

    #[inline]
    unsafe fn brush_alt(&self, c: GlassColor) -> &ID2D1SolidColorBrush {
        unsafe {
            self.scratch_alt.SetColor(&c.to_d2d());
        }
        &self.scratch_alt
    }

    unsafe fn ensure_theme_brushes(
        &mut self,
        rt: &ID2D1RenderTarget,
        theme: &GlassTheme,
        tint: DarkGlassTint,
        layout: &PageLayout,
        use_acrylic: bool,
    ) {
        let key = (
            theme.is_dark,
            tint,
            use_acrylic,
            layout.win_w.round().max(1.0) as u32,
            layout.win_h.round().max(1.0) as u32,
        );
        if self.bg_key == Some(key) {
            return;
        }
        self.bg_key = Some(key);
        self.shell_glows.clear();
        unsafe {
            if use_acrylic {
                self.shell_base_grad = None;
                for glow in [&theme.shell_acrylic_glow1, &theme.shell_acrylic_glow2] {
                    if let Some(rb) = radial_glow_brush(
                        rt,
                        layout.win_w * glow.cx,
                        layout.win_h * glow.cy,
                        layout.win_w * glow.rx,
                        layout.win_h * glow.ry,
                        glow.color,
                    ) {
                        self.shell_glows.push(rb);
                    }
                }
            } else {
                let (sx, sy, ex, ey) = if theme.shell_angle_155 {
                    (layout.win_w * 0.25, 0.0, layout.win_w * 0.78, layout.win_h)
                } else {
                    (layout.win_w * 0.18, 0.0, layout.win_w * 0.85, layout.win_h)
                };
                self.shell_base_grad = linear_brush(
                    rt,
                    sx,
                    sy,
                    ex,
                    ey,
                    &[
                        (0.0, theme.shell_base[0]),
                        (0.54, theme.shell_base[1]),
                        (1.0, theme.shell_base[2]),
                    ],
                );
                for glow in &theme.shell_glows {
                    if let Some(rb) = radial_glow_brush(
                        rt,
                        layout.win_w * glow.cx,
                        layout.win_h * glow.cy,
                        layout.win_w * glow.rx,
                        layout.win_h * glow.ry,
                        glow.color,
                    ) {
                        self.shell_glows.push(rb);
                    }
                }
            }

            let sb = layout.sidebar_pane;
            self.sidebar_grad = linear_brush(
                rt,
                sb.x,
                sb.y,
                sb.x,
                sb.bottom(),
                &[(0.0, theme.sidebar_glass_top), (1.0, theme.sidebar_glass_bot)],
            );
            self.sidebar_active_grad = linear_brush(
                rt,
                0.0,
                0.0,
                0.0,
                34.0,
                &[(0.0, theme.sidebar_active_top), (1.0, theme.sidebar_active_bot)],
            );
            self.card_sheen_grad = linear_brush(
                rt,
                0.0,
                0.0,
                0.0,
                140.0,
                &[
                    (0.0, theme.card_sheen_top),
                    (1.0, theme.card_sheen_top.with_alpha(0.0)),
                ],
            );
            self.btn_pri_grad = linear_brush(
                rt,
                0.0,
                0.0,
                0.0,
                32.0,
                &[(0.0, theme.btn_pri_top), (1.0, theme.btn_pri_bot)],
            );
            let htop = theme.btn_pri_top.lerp(GlassColor::rgb(255, 255, 255), 0.10);
            let hbot = theme.btn_pri_bot.lerp(GlassColor::rgb(255, 255, 255), 0.08);
            self.btn_pri_hover_grad = linear_brush(
                rt,
                0.0,
                0.0,
                0.0,
                32.0,
                &[(0.0, htop), (1.0, hbot)],
            );
            self.logo_grad = linear_brush(
                rt,
                0.0,
                0.0,
                0.0,
                26.0,
                &[(0.0, theme.logo_top), (1.0, theme.logo_bot)],
            );
            let base_col = theme.main_glass_bg;
            let fade_h = 28.0;
            let vp = layout.content_viewport;
            self.bottom_fade_grad = linear_brush(
                rt,
                vp.x + 1.0,
                vp.bottom() - fade_h,
                vp.x + 1.0,
                vp.bottom(),
                &[
                    (0.0, base_col.with_alpha(0.0)),
                    (0.55, base_col.with_alpha(0.58)),
                    (1.0, base_col.with_alpha(0.98)),
                ],
            );
        }
    }

    unsafe fn draw_text(
        &mut self,
        rt: &ID2D1RenderTarget,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: Rect,
        color: GlassColor,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }
        self.utf16_buf.clear();
        self.utf16_buf.extend(text.encode_utf16());
        let d2d_r = rect.to_d2d();
        unsafe {
            self.scratch.SetColor(&color.to_d2d());
            rt.DrawText(
                &self.utf16_buf,
                fmt,
                &d2d_r,
                &self.scratch,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_tabular_text(
        &mut self,
        rt: &ID2D1RenderTarget,
        dwrite: &IDWriteFactory,
        fonts: &FontSet,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: Rect,
        color: GlassColor,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }
        self.utf16_buf.clear();
        self.utf16_buf.extend(text.encode_utf16());
        unsafe {
            self.scratch.SetColor(&color.to_d2d());
            if let Ok(layout) = dwrite.CreateTextLayout(&self.utf16_buf, fmt, rect.w, rect.h) {
                if let Some(ref typo) = fonts.tabular_typo {
                    let _ = layout.SetTypography(
                        typo,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: self.utf16_buf.len() as u32,
                        },
                    );
                }
                rt.DrawTextLayout(
                    d2d_pt!(rect.x, rect.y),
                    &layout,
                    &self.scratch,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            } else {
                let d2d_r = rect.to_d2d();
                rt.DrawText(
                    &self.utf16_buf,
                    fmt,
                    &d2d_r,
                    &self.scratch,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }
}

#[inline]
fn snap(coord: f32, scale: f32) -> f32 {
    ((coord * scale).floor() + 0.5) / scale
}

unsafe fn linear_brush(
    rt: &ID2D1RenderTarget,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stops: &[(f32, GlassColor)],
) -> Option<ID2D1LinearGradientBrush> {
    let mut d2d_stops = [D2D1_GRADIENT_STOP::default(); 4];
    let n = stops.len().min(4);
    for (i, &(pos, col)) in stops.iter().take(n).enumerate() {
        d2d_stops[i] = D2D1_GRADIENT_STOP {
            position: pos,
            color: col.to_d2d(),
        };
    }
    unsafe {
        let coll = rt
            .CreateGradientStopCollection(&d2d_stops[..n], D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .ok()?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: d2d_pt!(x0, y0),
            endPoint: d2d_pt!(x1, y1),
        };
        rt.CreateLinearGradientBrush(&props, None, &coll).ok()
    }
}

unsafe fn radial_glow_brush(
    rt: &ID2D1RenderTarget,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    color: GlassColor,
) -> Option<ID2D1RadialGradientBrush> {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: color.to_d2d(),
        },
        D2D1_GRADIENT_STOP {
            position: 0.52,
            color: color.with_alpha(color.a * 0.36).to_d2d(),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: color.with_alpha(0.0).to_d2d(),
        },
    ];
    unsafe {
        let coll = rt
            .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .ok()?;
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: d2d_pt!(cx, cy),
            gradientOriginOffset: d2d_pt!(0.0, 0.0),
            radiusX: rx.max(1.0),
            radiusY: ry.max(1.0),
        };
        rt.CreateRadialGradientBrush(&props, None, &coll).ok()
    }
}

/// Draw crisp 1px top inner specular highlight rim (WinDeck's signature Liquid Glass detail).
unsafe fn draw_glass_specular_top(
    rt: &ID2D1RenderTarget,
    cache: &D2dSettingsCache,
    rect: Rect,
    rx: f32,
    color: GlassColor,
    scale: f32,
) {
    if rect.w <= rx * 2.0 + 2.0 {
        return;
    }
    unsafe {
        let b = cache.brush(color);
        let y = snap(rect.y + 0.75, scale);
        rt.DrawLine(
            d2d_pt!(rect.x + rx.min(rect.w * 0.4), y),
            d2d_pt!(rect.right() - rx.min(rect.w * 0.4), y),
            b,
            1.0 / scale.max(1.0) * scale.min(1.2),
            None,
        );
    }
}

/// Soft 2-layer downward glass shadow beneath elevated cards, active pills, and popovers.
unsafe fn draw_soft_shadow(
    rt: &ID2D1RenderTarget,
    cache: &D2dSettingsCache,
    rect: Rect,
    rx: f32,
    dy: f32,
    spread: f32,
    color: GlassColor,
) {
    unsafe {
        let outer = Rect::new(
            rect.x - spread,
            rect.y + dy - spread * 0.3,
            rect.w + spread * 2.0,
            rect.h + spread * 1.4,
        );
        let b1 = cache.brush(color.with_alpha(color.a * 0.36));
        rt.FillRoundedRectangle(&outer.to_rounded(rx + spread), b1);
        let inner = Rect::new(
            rect.x - spread * 0.35,
            rect.y + dy * 0.65,
            rect.w + spread * 0.7,
            rect.h + spread * 0.5,
        );
        let b2 = cache.brush(color.with_alpha(color.a * 0.55));
        rt.FillRoundedRectangle(&inner.to_rounded(rx + spread * 0.35), b2);
    }
}

/// Create a round-cap / round-join stroke style for crisp hand-drawn Direct2D vector icons.
unsafe fn create_round_stroke(factory: &ID2D1Factory1) -> Option<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES1 {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 2.0,
        transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
        ..Default::default()
    };
    unsafe {
        factory
            .CreateStrokeStyle(&props, None)
            .ok()
            .and_then(|s| s.cast::<ID2D1StrokeStyle>().ok())
    }
}

/// Paint macOS System Settings vertical-gradient squircle (`wd-mac-badge`) + white vector icon!
/// Uses cached per-tab linear gradients (`SetStartPoint`/`SetEndPoint`) and zero-alloc `DrawLine` strokes!
#[allow(clippy::too_many_arguments)]
unsafe fn draw_mac_icon_badge(
    rt: &ID2D1RenderTarget,
    cache: &D2dSettingsCache,
    rect: Rect,
    rx: f32,
    icon: TabIconKind,
    scale: f32,
) {
    let st = cache.round_stroke.as_ref();
    unsafe {
        draw_soft_shadow(rt, cache, rect, rx, 1.5, 1.5, GlassColor::rgba(0, 0, 0, 0.24));
        if let Some(Some(gb)) = cache.tab_badge_grads.get(tab_icon_index(icon)) {
            gb.SetStartPoint(d2d_pt!(rect.x, rect.y));
            gb.SetEndPoint(d2d_pt!(rect.x, rect.bottom()));
            rt.FillRoundedRectangle(&rect.to_rounded(rx), gb);
        }
        let rim = cache.brush(GlassColor::rgba(255, 255, 255, 0.20));
        rt.DrawRoundedRectangle(&rect.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), rim, 0.85, None);
        draw_glass_specular_top(rt, cache, rect, rx * 0.7, GlassColor::rgba(255, 255, 255, 0.42), scale);
        let pad = rect.w * 0.22;
        let glyph_rect = rect.inset(pad, pad);
        let white = cache.brush(GlassColor::rgba(255, 255, 255, 0.96));
        let sw = (rect.w * 0.068).clamp(1.3, 2.2);
        draw_tab_vector_icon(rt, st, glyph_rect, icon, white, sw);
    }
}

/// Hand-drawn monochrome vector icons for all 13 Settings tabs (zero-COM-alloc `DrawLine`/`DrawEllipse`!).
unsafe fn draw_tab_vector_icon(
    rt: &ID2D1RenderTarget,
    st: Option<&ID2D1StrokeStyle>,
    r: Rect,
    icon: TabIconKind,
    brush: &ID2D1SolidColorBrush,
    sw: f32,
) {
    let p = |ux: f32, uy: f32| d2d_pt!(r.x + r.w * ux, r.y + r.h * uy);
    let draw_path = |pts: &[(f32, f32)], closed: bool| unsafe {
        if pts.len() < 2 {
            return;
        }
        for pair in pts.windows(2) {
            rt.DrawLine(p(pair[0].0, pair[0].1), p(pair[1].0, pair[1].1), brush, sw, st);
        }
        if closed && pts.len() >= 3 {
            let last = pts[pts.len() - 1];
            rt.DrawLine(p(last.0, last.1), p(pts[0].0, pts[0].1), brush, sw, st);
        }
    };

    unsafe {
        match icon {
            TabIconKind::System => {
                // Crisp 3-row precision slider bars icon
                rt.DrawLine(p(0.08, 0.24), p(0.92, 0.24), brush, sw, st);
                rt.DrawLine(p(0.08, 0.50), p(0.92, 0.50), brush, sw, st);
                rt.DrawLine(p(0.08, 0.76), p(0.92, 0.76), brush, sw, st);
                let kr = r.w * 0.115;
                for (cx, cy) in [(0.34, 0.24), (0.68, 0.50), (0.42, 0.76)] {
                    rt.FillEllipse(&D2D1_ELLIPSE { point: p(cx, cy), radiusX: kr, radiusY: kr }, brush);
                }
            }
            TabIconKind::Appearance => {
                // Layered glass sparkle / palette icon
                let c = D2D1_ELLIPSE { point: p(0.50, 0.50), radiusX: r.w * 0.42, radiusY: r.h * 0.42 };
                rt.DrawEllipse(&c, brush, sw, st);
                let dr = r.w * 0.085;
                for (cx, cy) in [(0.36, 0.36), (0.64, 0.36), (0.34, 0.62), (0.62, 0.64)] {
                    rt.FillEllipse(&D2D1_ELLIPSE { point: p(cx, cy), radiusX: dr, radiusY: dr }, brush);
                }
            }
            TabIconKind::Screenshot => {
                // Viewfinder corners + center focus dot
                draw_path(&[(0.08, 0.34), (0.08, 0.10), (0.34, 0.10)], false);
                draw_path(&[(0.66, 0.10), (0.92, 0.10), (0.92, 0.34)], false);
                draw_path(&[(0.92, 0.66), (0.92, 0.90), (0.66, 0.90)], false);
                draw_path(&[(0.34, 0.90), (0.08, 0.90), (0.08, 0.66)], false);
                let cr = r.w * 0.14;
                rt.DrawEllipse(&D2D1_ELLIPSE { point: p(0.50, 0.50), radiusX: cr, radiusY: cr }, brush, sw, st);
            }
            TabIconKind::Pin => {
                // Sleek diagonal pushpin
                draw_path(&[(0.48, 0.12), (0.88, 0.52), (0.68, 0.62), (0.38, 0.32)], true);
                rt.DrawLine(p(0.46, 0.54), p(0.14, 0.86), brush, sw * 1.1, st);
                rt.DrawLine(p(0.28, 0.46), p(0.54, 0.72), brush, sw, st);
            }
            TabIconKind::Annotation => {
                // Diagonal pen nib + stroke line
                draw_path(&[(0.16, 0.84), (0.24, 0.58), (0.70, 0.12), (0.88, 0.30), (0.42, 0.76)], true);
                rt.DrawLine(p(0.58, 0.24), p(0.76, 0.42), brush, sw, st);
            }
            TabIconKind::Save => {
                // Minimalist download/save tray
                rt.DrawLine(p(0.50, 0.12), p(0.50, 0.64), brush, sw, st);
                draw_path(&[(0.30, 0.46), (0.50, 0.66), (0.70, 0.46)], false);
                draw_path(&[(0.12, 0.64), (0.12, 0.86), (0.88, 0.86), (0.88, 0.64)], false);
            }
            TabIconKind::PinMouse => {
                // Rounded mouse silhouette + wheel line
                let m = Rect::new(r.x + r.w * 0.22, r.y + r.h * 0.08, r.w * 0.56, r.h * 0.84);
                rt.DrawRoundedRectangle(&m.to_rounded(m.w * 0.5), brush, sw, st);
                rt.DrawLine(p(0.50, 0.24), p(0.50, 0.42), brush, sw * 1.1, st);
            }
            TabIconKind::GlobalMouse => {
                // Pointer arrow + gesture arc
                draw_path(&[(0.18, 0.14), (0.18, 0.76), (0.36, 0.58), (0.52, 0.84), (0.64, 0.76), (0.48, 0.52), (0.72, 0.52)], true);
                draw_path(&[(0.64, 0.16), (0.86, 0.22), (0.86, 0.40)], false);
            }
            TabIconKind::ShortcutsActions => {
                // Lightning bolt / command shortcut
                draw_path(&[(0.58, 0.08), (0.20, 0.54), (0.48, 0.54), (0.40, 0.92), (0.80, 0.44), (0.52, 0.44)], true);
            }
            TabIconKind::BuiltInShortcuts => {
                // Keyboard capsule + keys
                let kb = Rect::new(r.x + r.w * 0.06, r.y + r.h * 0.20, r.w * 0.88, r.h * 0.60);
                rt.DrawRoundedRectangle(&kb.to_rounded(r.w * 0.14), brush, sw, st);
                for kx in [0.24, 0.42, 0.60, 0.76] {
                    rt.FillEllipse(&D2D1_ELLIPSE { point: p(kx, 0.42), radiusX: r.w * 0.045, radiusY: r.w * 0.045 }, brush);
                }
                rt.DrawLine(p(0.28, 0.64), p(0.72, 0.64), brush, sw, st);
            }
            TabIconKind::ScriptReference => {
                // Code chevrons < / >
                draw_path(&[(0.34, 0.26), (0.10, 0.50), (0.34, 0.74)], false);
                draw_path(&[(0.66, 0.26), (0.90, 0.50), (0.66, 0.74)], false);
                rt.DrawLine(p(0.56, 0.20), p(0.44, 0.80), brush, sw, st);
            }
            TabIconKind::ExportImportSync => {
                // Bidirectional sync arrows
                draw_path(&[(0.16, 0.38), (0.84, 0.38)], false);
                draw_path(&[(0.66, 0.20), (0.84, 0.38), (0.66, 0.56)], false);
                draw_path(&[(0.84, 0.66), (0.16, 0.66)], false);
                draw_path(&[(0.34, 0.48), (0.16, 0.66), (0.34, 0.84)], false);
            }
            TabIconKind::Performance => {
                // Speedometer / gauge
                let c = D2D1_ELLIPSE { point: p(0.50, 0.56), radiusX: r.w * 0.40, radiusY: r.h * 0.40 };
                rt.DrawEllipse(&c, brush, sw, st);
                rt.DrawLine(p(0.50, 0.56), p(0.72, 0.34), brush, sw * 1.1, st);
                rt.FillEllipse(&D2D1_ELLIPSE { point: p(0.50, 0.56), radiusX: r.w * 0.08, radiusY: r.w * 0.08 }, brush);
            }
        }
    }
}

/// Pre-build the 3 canonical `64×64` cubic-Bezier geometries of the Pip (点影) `S06 燕尾一剪`
/// swallowtail-snip emblem (upper sweeping blade + split lower blade around crossing gap).
unsafe fn build_pip_s06_emblem_geos(factory: &ID2D1Factory1) -> Vec<ID2D1PathGeometry> {
    let mut out = Vec::with_capacity(3);
    unsafe {
        // 1. Upper sweeping aerodynamic blade (continuous foreground curve)
        if let Ok(geo) = factory.CreatePathGeometry() {
            if let Ok(sink) = geo.Open() {
                sink.BeginFigure(d2d_pt!(11.8, 49.2), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(21.8, 41.2),
                    point2: d2d_pt!(33.8, 31.8),
                    point3: d2d_pt!(48.8, 13.8),
                });
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(44.2, 27.2),
                    point2: d2d_pt!(35.8, 37.6),
                    point3: d2d_pt!(24.5, 45.6),
                });
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(19.2, 49.4),
                    point2: d2d_pt!(14.5, 50.4),
                    point3: d2d_pt!(11.8, 49.2),
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                if sink.Close().is_ok() {
                    out.push(geo.into());
                }
            }
        }
        // 2. Lower sweeping blade — upper-left wing trimmed cleanly before the crossing gap
        if let Ok(geo) = factory.CreatePathGeometry() {
            if let Ok(sink) = geo.Open() {
                sink.BeginFigure(d2d_pt!(13.5, 16.5), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(18.6, 19.8),
                    point2: d2d_pt!(23.4, 23.2),
                    point3: d2d_pt!(28.6, 27.6),
                });
                sink.AddLine(d2d_pt!(23.2, 33.2));
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(21.0, 31.4),
                    point2: d2d_pt!(19.6, 30.2),
                    point3: d2d_pt!(18.5, 29.5),
                });
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(14.5, 24.8),
                    point2: d2d_pt!(12.6, 20.0),
                    point3: d2d_pt!(13.5, 16.5),
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                if sink.Close().is_ok() {
                    out.push(geo.into());
                }
            }
        }
        // 3. Lower sweeping blade — lower-right tail resuming cleanly after the crossing gap
        if let Ok(geo) = factory.CreatePathGeometry() {
            if let Ok(sink) = geo.Open() {
                sink.BeginFigure(d2d_pt!(35.4, 34.8), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(40.2, 39.8),
                    point2: d2d_pt!(44.8, 45.4),
                    point3: d2d_pt!(49.5, 51.0),
                });
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: d2d_pt!(41.6, 48.5),
                    point2: d2d_pt!(34.8, 44.2),
                    point3: d2d_pt!(29.4, 39.8),
                });
                sink.AddLine(d2d_pt!(35.4, 34.8));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                if sink.Close().is_ok() {
                    out.push(geo.into());
                }
            }
        }
    }
    out
}

/// Draw crisp geometric Pip (点影) `S06 燕尾一剪` brand emblem inside the 26×26 light-gradient logo badge.
unsafe fn draw_brand_badge(
    rt: &ID2D1RenderTarget,
    cache: &D2dSettingsCache,
    rect: Rect,
    theme: &GlassTheme,
    scale: f32,
) {
    let st = cache.round_stroke.as_ref();
    unsafe {
        draw_soft_shadow(
            rt,
            cache,
            rect,
            8.0,
            2.0,
            2.0,
            GlassColor::rgba(0, 0, 0, if theme.is_dark { 0.32 } else { 0.10 }),
        );
        if let Some(ref gb) = cache.logo_grad {
            gb.SetStartPoint(d2d_pt!(rect.x, rect.y));
            gb.SetEndPoint(d2d_pt!(rect.x, rect.bottom()));
            rt.FillRoundedRectangle(&rect.to_rounded(8.0), gb);
        }
        let ring = cache.brush(theme.logo_ring);
        rt.DrawRoundedRectangle(&rect.inset(0.5, 0.5).to_rounded(7.5), ring, 1.0, None);
        draw_glass_specular_top(rt, cache, rect, 6.0, GlassColor::rgba(255, 255, 255, 0.85), scale);

        let ink = cache.brush(theme.logo_ink);
        if !cache.brand_emblem_geos.is_empty() {
            let mut prev = D2D1_BRUSH_PROPERTIES::default().transform;
            rt.GetTransform(&mut prev);

            // Map canonical 64×64 SVG coordinates cleanly into the badge inner box with crisp breathing room.
            let pad = 2.2;
            let s = ((rect.w - pad * 2.0) / 64.0).max(0.1);
            let tx = rect.x + pad;
            let ty = rect.y + pad;

            // Compose prev * scale_translate in Direct2D row-vector order (local -> badge -> prev)
            let mut m_blades = D2D1_BRUSH_PROPERTIES::default().transform;
            m_blades.M11 = s * prev.M11;
            m_blades.M12 = s * prev.M12;
            m_blades.M21 = s * prev.M21;
            m_blades.M22 = s * prev.M22;
            m_blades.M31 = tx * prev.M11 + ty * prev.M21 + prev.M31;
            m_blades.M32 = tx * prev.M12 + ty * prev.M22 + prev.M32;
            rt.SetTransform(&m_blades);
            for geo in &cache.brand_emblem_geos {
                rt.FillGeometry(geo, ink, None);
            }

            // Floating tilted pixel (`46.2..56.0, 27.2..37.0, rx=2.2`, rotated +14° around `(51.1, 32.1)`)
            let rad = 14.0_f32.to_radians();
            let (sin_a, cos_a) = (rad.sin(), rad.cos());
            let (pcx, pcy) = (51.1_f32, 32.1_f32);
            // Local rotate around (pcx, pcy), then scale by s and translate by (tx, ty)
            let r_tx = pcx - pcx * cos_a + pcy * sin_a;
            let r_ty = pcy - pcx * sin_a - pcy * cos_a;
            let b11 = cos_a * s;
            let b12 = sin_a * s;
            let b21 = -sin_a * s;
            let b22 = cos_a * s;
            let b31 = r_tx * s + tx;
            let b32 = r_ty * s + ty;
            let mut m_pix = D2D1_BRUSH_PROPERTIES::default().transform;
            m_pix.M11 = b11 * prev.M11 + b12 * prev.M21;
            m_pix.M12 = b11 * prev.M12 + b12 * prev.M22;
            m_pix.M21 = b21 * prev.M11 + b22 * prev.M21;
            m_pix.M22 = b21 * prev.M12 + b22 * prev.M22;
            m_pix.M31 = b31 * prev.M11 + b32 * prev.M21 + prev.M31;
            m_pix.M32 = b31 * prev.M12 + b32 * prev.M22 + prev.M32;
            rt.SetTransform(&m_pix);
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 46.2,
                        top: 27.2,
                        right: 56.0,
                        bottom: 37.0,
                    },
                    radiusX: 2.2,
                    radiusY: 2.2,
                },
                ink,
            );

            rt.SetTransform(&prev);
        } else {
            let inner = rect.inset(5.0, 5.0);
            draw_tab_vector_icon(rt, st, inner, TabIconKind::Pin, ink, 1.8);
        }
    }
}

/// Draw a small checkmark vector inside choice cards, dropdown menus, or toggle chips.
unsafe fn draw_checkmark(
    rt: &ID2D1RenderTarget,
    st: Option<&ID2D1StrokeStyle>,
    r: Rect,
    brush: &ID2D1SolidColorBrush,
    sw: f32,
) {
    unsafe {
        let p0 = d2d_pt!(r.x + r.w * 0.18, r.y + r.h * 0.52);
        let p1 = d2d_pt!(r.x + r.w * 0.42, r.y + r.h * 0.76);
        let p2 = d2d_pt!(r.x + r.w * 0.84, r.y + r.h * 0.26);
        rt.DrawLine(p0, p1, brush, sw, st);
        rt.DrawLine(p1, p2, brush, sw, st);
    }
}

/// Draw a small downward chevron inside dropdown selector pills.
unsafe fn draw_chevron_down(
    rt: &ID2D1RenderTarget,
    st: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    size: f32,
    brush: &ID2D1SolidColorBrush,
) {
    let half = size * 0.44;
    let dy = size * 0.24;
    unsafe {
        rt.DrawLine(d2d_pt!(cx - half, cy - dy), d2d_pt!(cx, cy + dy), brush, 1.45, st);
        rt.DrawLine(d2d_pt!(cx, cy + dy), d2d_pt!(cx + half, cy - dy), brush, 1.45, st);
    }
}

/// Draw a small search magnifying glass icon.
unsafe fn draw_search_icon(
    rt: &ID2D1RenderTarget,
    st: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    brush: &ID2D1SolidColorBrush,
) {
    unsafe {
        rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: d2d_pt!(cx - 1.2, cy - 1.2),
                radiusX: 4.3,
                radiusY: 4.3,
            },
            brush,
            1.35,
            st,
        );
        rt.DrawLine(d2d_pt!(cx + 2.0, cy + 2.0), d2d_pt!(cx + 5.2, cy + 5.2), brush, 1.45, st);
    }
}

/// Hand-drawn zero-COM-alloc Direct2D vector icons for ALL 30 capture toolbar modules.
/// Scales razor-sharply across `16..=36 px` in both the Live Toolbar Preview Strip and Switchboard.
unsafe fn draw_toolbar_module_vector_icon(
    rt: &ID2D1RenderTarget,
    st: Option<&ID2D1StrokeStyle>,
    r: Rect,
    id: ToolbarModuleId,
    brush: &ID2D1SolidColorBrush,
    sw: f32,
) {
    let p = |ux: f32, uy: f32| d2d_pt!(r.x + r.w * ux, r.y + r.h * uy);
    let draw_path = |pts: &[(f32, f32)], closed: bool| unsafe {
        if pts.len() < 2 {
            return;
        }
        for pair in pts.windows(2) {
            rt.DrawLine(p(pair[0].0, pair[0].1), p(pair[1].0, pair[1].1), brush, sw, st);
        }
        if closed && pts.len() >= 3 {
            let last = pts[pts.len() - 1];
            rt.DrawLine(p(last.0, last.1), p(pts[0].0, pts[0].1), brush, sw, st);
        }
    };

    unsafe {
        match id {
            ToolbarModuleId::RectEllipse => {
                let b = Rect::new(r.x + r.w * 0.10, r.y + r.h * 0.14, r.w * 0.80, r.h * 0.72);
                rt.DrawRoundedRectangle(&b.to_rounded((r.w * 0.12).max(1.5)), brush, sw, st);
            }
            ToolbarModuleId::Polyline => {
                draw_path(&[(0.12, 0.76), (0.36, 0.24), (0.64, 0.68), (0.88, 0.22)], false);
                let dr = (r.w * 0.065).max(1.2);
                for (ux, uy) in [(0.12, 0.76), (0.36, 0.24), (0.64, 0.68), (0.88, 0.22)] {
                    rt.FillEllipse(&D2D1_ELLIPSE { point: p(ux, uy), radiusX: dr, radiusY: dr }, brush);
                }
            }
            ToolbarModuleId::Arrow => {
                rt.DrawLine(p(0.16, 0.84), p(0.84, 0.16), brush, sw, st);
                draw_path(&[(0.44, 0.16), (0.84, 0.16), (0.84, 0.56)], false);
            }
            ToolbarModuleId::SerialNumber => {
                rt.DrawEllipse(
                    &D2D1_ELLIPSE { point: p(0.50, 0.50), radiusX: r.w * 0.42, radiusY: r.h * 0.42 },
                    brush,
                    sw,
                    st,
                );
                rt.DrawLine(p(0.42, 0.36), p(0.51, 0.28), brush, sw, st);
                rt.DrawLine(p(0.51, 0.28), p(0.51, 0.72), brush, sw, st);
                rt.DrawLine(p(0.39, 0.72), p(0.63, 0.72), brush, sw, st);
            }
            ToolbarModuleId::Pencil => {
                draw_path(&[(0.14, 0.86), (0.22, 0.60), (0.70, 0.12), (0.88, 0.30), (0.40, 0.78)], true);
                rt.DrawLine(p(0.58, 0.24), p(0.76, 0.42), brush, sw, st);
            }
            ToolbarModuleId::Highlighter => {
                draw_path(&[(0.22, 0.70), (0.66, 0.16), (0.84, 0.32), (0.40, 0.84)], true);
                rt.DrawLine(p(0.12, 0.88), p(0.68, 0.88), brush, sw * 1.15, st);
            }
            ToolbarModuleId::Mosaic => {
                let cell = r.w * 0.26;
                let off = r.w * 0.11;
                for gy in 0..3 {
                    for gx in 0..3 {
                        if (gx + gy) % 2 == 0 {
                            let sq = Rect::new(
                                r.x + off + gx as f32 * cell,
                                r.y + off + gy as f32 * cell,
                                cell - 0.6,
                                cell - 0.6,
                            );
                            rt.FillRectangle(&sq.to_d2d(), brush);
                        }
                    }
                }
            }
            ToolbarModuleId::AutoMosaic => {
                draw_path(&[(0.50, 0.10), (0.86, 0.24), (0.82, 0.62), (0.50, 0.90), (0.18, 0.62), (0.14, 0.24)], true);
                rt.FillRectangle(&Rect::new(r.x + r.w * 0.34, r.y + r.h * 0.36, r.w * 0.15, r.h * 0.15).to_d2d(), brush);
                rt.FillRectangle(&Rect::new(r.x + r.w * 0.51, r.y + r.h * 0.51, r.w * 0.15, r.h * 0.15).to_d2d(), brush);
            }
            ToolbarModuleId::Text => {
                rt.DrawLine(p(0.16, 0.18), p(0.84, 0.18), brush, sw * 1.1, st);
                rt.DrawLine(p(0.50, 0.18), p(0.50, 0.84), brush, sw * 1.1, st);
                rt.DrawLine(p(0.34, 0.84), p(0.66, 0.84), brush, sw, st);
            }
            ToolbarModuleId::Eraser => {
                draw_path(&[(0.16, 0.64), (0.54, 0.20), (0.86, 0.48), (0.52, 0.84), (0.28, 0.84)], true);
                rt.DrawLine(p(0.42, 0.36), p(0.70, 0.62), brush, sw, st);
                rt.DrawLine(p(0.28, 0.84), p(0.86, 0.84), brush, sw, st);
            }
            ToolbarModuleId::Spotlight => {
                let outer = Rect::new(r.x + r.w * 0.10, r.y + r.h * 0.14, r.w * 0.80, r.h * 0.72);
                rt.DrawRoundedRectangle(&outer.to_rounded(r.w * 0.12), brush, sw, st);
                rt.DrawEllipse(
                    &D2D1_ELLIPSE { point: p(0.50, 0.50), radiusX: r.w * 0.20, radiusY: r.h * 0.20 },
                    brush,
                    sw,
                    st,
                );
            }
            ToolbarModuleId::Magnifier => {
                rt.DrawEllipse(
                    &D2D1_ELLIPSE { point: p(0.44, 0.44), radiusX: r.w * 0.30, radiusY: r.h * 0.30 },
                    brush,
                    sw,
                    st,
                );
                rt.DrawLine(p(0.66, 0.66), p(0.88, 0.88), brush, sw * 1.15, st);
                rt.DrawLine(p(0.32, 0.44), p(0.56, 0.44), brush, sw * 0.9, st);
                rt.DrawLine(p(0.44, 0.32), p(0.44, 0.56), brush, sw * 0.9, st);
            }
            ToolbarModuleId::Watermark => {
                let outer = Rect::new(r.x + r.w * 0.12, r.y + r.h * 0.18, r.w * 0.76, r.h * 0.64);
                rt.DrawRoundedRectangle(&outer.to_rounded(r.w * 0.10), brush, sw, st);
                rt.DrawLine(p(0.24, 0.66), p(0.54, 0.34), brush, sw, st);
                rt.DrawLine(p(0.48, 0.66), p(0.76, 0.34), brush, sw, st);
            }
            ToolbarModuleId::Undo => {
                draw_path(&[(0.38, 0.22), (0.16, 0.44), (0.38, 0.66)], false);
                draw_path(&[(0.18, 0.44), (0.68, 0.44), (0.84, 0.58), (0.84, 0.76), (0.62, 0.82)], false);
            }
            ToolbarModuleId::Redo => {
                draw_path(&[(0.62, 0.22), (0.84, 0.44), (0.62, 0.66)], false);
                draw_path(&[(0.82, 0.44), (0.32, 0.44), (0.16, 0.58), (0.16, 0.76), (0.38, 0.82)], false);
            }
            ToolbarModuleId::ClearAnnotations => {
                rt.DrawLine(p(0.18, 0.26), p(0.82, 0.26), brush, sw, st);
                draw_path(&[(0.26, 0.26), (0.32, 0.86), (0.68, 0.86), (0.74, 0.26)], false);
                rt.DrawLine(p(0.38, 0.16), p(0.62, 0.16), brush, sw, st);
                rt.DrawLine(p(0.44, 0.42), p(0.44, 0.72), brush, sw * 0.9, st);
                rt.DrawLine(p(0.56, 0.42), p(0.56, 0.72), brush, sw * 0.9, st);
            }
            ToolbarModuleId::Ocr => {
                draw_path(&[(0.10, 0.32), (0.10, 0.12), (0.32, 0.12)], false);
                draw_path(&[(0.68, 0.12), (0.90, 0.12), (0.90, 0.32)], false);
                draw_path(&[(0.90, 0.68), (0.90, 0.88), (0.68, 0.88)], false);
                draw_path(&[(0.32, 0.88), (0.10, 0.88), (0.10, 0.68)], false);
                rt.DrawLine(p(0.28, 0.40), p(0.72, 0.40), brush, sw, st);
                rt.DrawLine(p(0.28, 0.60), p(0.60, 0.60), brush, sw, st);
            }
            ToolbarModuleId::Translate => {
                rt.DrawLine(p(0.12, 0.22), p(0.50, 0.22), brush, sw, st);
                rt.DrawLine(p(0.31, 0.12), p(0.31, 0.22), brush, sw, st);
                rt.DrawLine(p(0.18, 0.56), p(0.44, 0.24), brush, sw * 0.95, st);
                rt.DrawLine(p(0.22, 0.30), p(0.48, 0.56), brush, sw * 0.95, st);
                draw_path(&[(0.52, 0.86), (0.70, 0.40), (0.88, 0.86)], false);
                rt.DrawLine(p(0.58, 0.72), p(0.82, 0.72), brush, sw * 0.95, st);
            }
            ToolbarModuleId::TableOcr => {
                let outer = Rect::new(r.x + r.w * 0.12, r.y + r.h * 0.14, r.w * 0.76, r.h * 0.72);
                rt.DrawRoundedRectangle(&outer.to_rounded(r.w * 0.08), brush, sw, st);
                rt.DrawLine(p(0.12, 0.38), p(0.88, 0.38), brush, sw * 0.9, st);
                rt.DrawLine(p(0.12, 0.62), p(0.88, 0.62), brush, sw * 0.9, st);
                rt.DrawLine(p(0.44, 0.14), p(0.44, 0.86), brush, sw * 0.9, st);
            }
            ToolbarModuleId::FormulaOcr => {
                draw_path(&[(0.80, 0.18), (0.20, 0.18), (0.56, 0.50), (0.20, 0.82), (0.80, 0.82)], false);
            }
            ToolbarModuleId::DocumentOcr => {
                draw_path(&[(0.20, 0.10), (0.62, 0.10), (0.82, 0.30), (0.82, 0.90), (0.20, 0.90)], true);
                draw_path(&[(0.62, 0.10), (0.62, 0.30), (0.82, 0.30)], false);
                rt.DrawLine(p(0.32, 0.48), p(0.68, 0.48), brush, sw * 0.9, st);
                rt.DrawLine(p(0.32, 0.68), p(0.62, 0.68), brush, sw * 0.9, st);
            }
            ToolbarModuleId::QrCode => {
                let s = r.w * 0.30;
                rt.DrawRectangle(&Rect::new(r.x + r.w * 0.12, r.y + r.h * 0.12, s, s).to_d2d(), brush, sw * 0.9, None);
                rt.DrawRectangle(&Rect::new(r.x + r.w * 0.58, r.y + r.h * 0.12, s, s).to_d2d(), brush, sw * 0.9, None);
                rt.DrawRectangle(&Rect::new(r.x + r.w * 0.12, r.y + r.h * 0.58, s, s).to_d2d(), brush, sw * 0.9, None);
                rt.FillRectangle(&Rect::new(r.x + r.w * 0.58, r.y + r.h * 0.58, r.w * 0.14, r.h * 0.14).to_d2d(), brush);
                rt.FillRectangle(&Rect::new(r.x + r.w * 0.74, r.y + r.h * 0.74, r.w * 0.14, r.h * 0.14).to_d2d(), brush);
            }
            ToolbarModuleId::LongShot => {
                let outer = Rect::new(r.x + r.w * 0.22, r.y + r.h * 0.08, r.w * 0.56, r.h * 0.84);
                rt.DrawRoundedRectangle(&outer.to_rounded(r.w * 0.10), brush, sw, st);
                draw_path(&[(0.36, 0.36), (0.50, 0.50), (0.64, 0.36)], false);
                draw_path(&[(0.36, 0.58), (0.50, 0.72), (0.64, 0.58)], false);
            }
            ToolbarModuleId::ScreenRecord => {
                rt.DrawEllipse(
                    &D2D1_ELLIPSE { point: p(0.50, 0.50), radiusX: r.w * 0.42, radiusY: r.h * 0.42 },
                    brush,
                    sw,
                    st,
                );
                rt.FillEllipse(
                    &D2D1_ELLIPSE { point: p(0.50, 0.50), radiusX: r.w * 0.20, radiusY: r.h * 0.20 },
                    brush,
                );
            }
            ToolbarModuleId::Stitch => {
                let top = Rect::new(r.x + r.w * 0.14, r.y + r.h * 0.10, r.w * 0.72, r.h * 0.34);
                let bot = Rect::new(r.x + r.w * 0.14, r.y + r.h * 0.56, r.w * 0.72, r.h * 0.34);
                rt.DrawRoundedRectangle(&top.to_rounded(r.w * 0.08), brush, sw, st);
                rt.DrawRoundedRectangle(&bot.to_rounded(r.w * 0.08), brush, sw, st);
            }
            ToolbarModuleId::LiveWindowPin => {
                let outer = Rect::new(r.x + r.w * 0.10, r.y + r.h * 0.16, r.w * 0.80, r.h * 0.68);
                rt.DrawRoundedRectangle(&outer.to_rounded(r.w * 0.10), brush, sw, st);
                rt.DrawLine(p(0.10, 0.38), p(0.90, 0.38), brush, sw * 0.9, st);
                rt.FillEllipse(&D2D1_ELLIPSE { point: p(0.50, 0.61), radiusX: r.w * 0.11, radiusY: r.h * 0.11 }, brush);
            }
            ToolbarModuleId::Print => {
                draw_path(&[(0.28, 0.34), (0.28, 0.14), (0.72, 0.14), (0.72, 0.34)], false);
                let body = Rect::new(r.x + r.w * 0.12, r.y + r.h * 0.34, r.w * 0.76, r.h * 0.36);
                rt.DrawRoundedRectangle(&body.to_rounded(r.w * 0.08), brush, sw, st);
                draw_path(&[(0.28, 0.60), (0.28, 0.86), (0.72, 0.86), (0.72, 0.60)], false);
            }
            ToolbarModuleId::Pin => {
                draw_path(&[(0.48, 0.12), (0.88, 0.52), (0.68, 0.62), (0.38, 0.32)], true);
                rt.DrawLine(p(0.46, 0.54), p(0.14, 0.86), brush, sw * 1.1, st);
                rt.DrawLine(p(0.28, 0.46), p(0.54, 0.72), brush, sw, st);
            }
            ToolbarModuleId::Save => {
                rt.DrawLine(p(0.50, 0.14), p(0.50, 0.64), brush, sw, st);
                draw_path(&[(0.30, 0.46), (0.50, 0.66), (0.70, 0.46)], false);
                draw_path(&[(0.14, 0.64), (0.14, 0.86), (0.86, 0.86), (0.86, 0.64)], false);
            }
            ToolbarModuleId::Copy => {
                draw_path(&[(0.18, 0.54), (0.42, 0.78), (0.84, 0.26)], false);
            }
            ToolbarModuleId::Close => {
                rt.DrawLine(p(0.22, 0.22), p(0.78, 0.78), brush, sw * 1.15, st);
                rt.DrawLine(p(0.78, 0.22), p(0.22, 0.78), brush, sw * 1.15, st);
            }
        }
    }
}

/// Paints the Live Direct2D Capture Toolbar Preview Strip directly from `cfg`, updating in real time
/// at 144 Hz as the user drags the icon-size slider, switches presets, toggles modules, or reorders!
#[allow(clippy::too_many_arguments)]
unsafe fn draw_toolbar_live_preview_strip(
    rt: &ID2D1RenderTarget,
    cache: &mut D2dSettingsCache,
    dwrite: &IDWriteFactory,
    fonts: &FontSet,
    theme: &GlassTheme,
    stage: Rect,
    cfg: &ToolbarModulesConfig,
    scale: f32,
) {
    let icon_px = cfg.clamped_icon_size();
    let icon_u8 = icon_px.round() as u8;
    let cell_px = (icon_px + 16.0).round();
    let cell_u8 = cell_px as u8;
    let bar_h_nat = cell_px + 10.0;
    let visible = cfg.visible_modules();
    let more_count = cfg.more_menu_modules().len();

    let stage_bg = if theme.is_dark {
        GlassColor::rgba(9, 13, 22, 0.62)
    } else {
        GlassColor::rgba(218, 228, 244, 0.56)
    };
    let capsule_bg = if theme.is_dark {
        GlassColor::rgba(28, 34, 48, 0.92)
    } else {
        GlassColor::rgba(255, 255, 255, 0.94)
    };
    let dot_col = if theme.is_dark {
        GlassColor::rgba(255, 255, 255, 0.055)
    } else {
        GlassColor::rgba(15, 23, 42, 0.065)
    };

    unsafe {
        // Recessed desktop showcase stage
        rt.FillRoundedRectangle(&stage.to_rounded(12.0), cache.brush(stage_bg));
        rt.DrawRoundedRectangle(&stage.inset(0.5, 0.5).to_rounded(11.5), cache.brush(theme.card_border_strong), 0.95, None);

        // Subtle wallpaper grid dots inside the showcase stage
        let dot_b = cache.brush(dot_col);
        let mut gy = stage.y + 28.0;
        while gy < stage.bottom() - 8.0 {
            let mut gx = stage.x + 16.0;
            while gx < stage.right() - 12.0 {
                rt.FillEllipse(
                    &D2D1_ELLIPSE { point: d2d_pt!(gx, gy), radiusX: 1.0, radiusY: 1.0 },
                    dot_b,
                );
                gx += 22.0;
            }
            gy += 18.0;
        }

        // Top metadata bar: live visible/more counts (left) + live icon/button dimensions (right)
        rt.FillEllipse(
            &D2D1_ELLIPSE { point: d2d_pt!(stage.x + 14.0, stage.y + 13.0), radiusX: 3.0, radiusY: 3.0 },
            cache.brush(theme.accent),
        );
        let pill_w = if stage.w < 296.0 { 104.0 } else { 152.0 };
        let meta_left = if stage.w < 378.0 {
            format!("主栏 {} · 更多 {}", visible.len(), more_count)
        } else {
            format!("实时预览 · 主栏 {} 项 · 更多 {} 项", visible.len(), more_count)
        };
        cache.draw_text(
            rt,
            &meta_left,
            &fonts.small_med,
            Rect::new(stage.x + 24.0, stage.y + 4.0, stage.w - pill_w - 36.0, 18.0),
            theme.text_muted,
        );
        let meta_right = if stage.w < 296.0 {
            format!("{icon_u8} px · {cell_u8}×{cell_u8}")
        } else {
            format!("图标 {icon_u8} px · 按钮 {cell_u8}×{cell_u8}")
        };
        let pill_r = Rect::new(stage.right() - pill_w - 8.0, stage.y + 4.0, pill_w, 18.0);
        rt.FillRoundedRectangle(&pill_r.to_rounded(9.0), cache.brush(theme.accent_soft));
        cache.draw_tabular_text(rt, dwrite, fonts, &meta_right, &fonts.pill, pill_r, theme.accent);

        // Compute natural floating capture toolbar dimensions & auto-fit scale
        let pad_x = 6.0f32;
        let btn_gap = 2.0f32;
        let div_w = 9.0f32;
        let mut div_count = 0usize;
        for pair in visible.windows(2) {
            if pair[0].zone_index() != pair[1].zone_index() {
                div_count += 1;
            }
        }
        let show_more_pill = true; // Always show `···` overflow pill at the end
        let btn_count = visible.len() + usize::from(show_more_pill);
        let gap_count = btn_count.saturating_sub(1);
        let nat_w = pad_x * 2.0
            + (btn_count as f32) * cell_px
            + (gap_count as f32) * btn_gap
            + (div_count as f32) * div_w
            + if visible.is_empty() { 0.0 } else { div_w * 0.5 };
        let avail_w = (stage.w - 20.0).max(80.0);
        let avail_h = (stage.h - 30.0).max(36.0);
        let fit = (avail_w / nat_w.max(1.0)).min(avail_h / bar_h_nat.max(1.0)).min(1.0);

        let bar_w = nat_w * fit;
        let bar_h = bar_h_nat * fit;
        let bar_x = stage.x + (stage.w - bar_w) * 0.5;
        let bar_y = stage.y + 24.0 + (avail_h - bar_h) * 0.5;
        let bar_r = Rect::new(bar_x, bar_y, bar_w, bar_h);
        let bar_rx = (13.0 * fit).clamp(7.0, 14.0);

        draw_soft_shadow(
            rt,
            cache,
            bar_r,
            bar_rx,
            4.0 * fit,
            3.0 * fit,
            GlassColor::rgba(0, 0, 0, if theme.is_dark { 0.45 } else { 0.16 }),
        );
        rt.FillRoundedRectangle(&bar_r.to_rounded(bar_rx), cache.brush(capsule_bg));
        rt.DrawRoundedRectangle(
            &bar_r.inset(0.5, 0.5).to_rounded((bar_rx - 0.5).max(1.0)),
            cache.brush(theme.card_border_strong),
            1.0,
            None,
        );
        draw_glass_specular_top(rt, cache, bar_r, bar_rx * 0.85, theme.card_top_hl, scale);

        let cell_s = cell_px * fit;
        let icon_s = icon_px * fit;
        let gap_s = btn_gap * fit;
        let div_s = div_w * fit;
        let sw = ((icon_px / 13.0).clamp(1.3, 2.35) * fit).max(1.05);
        let st = cache.round_stroke.as_ref();
        let btn_rx = (8.0 * fit).clamp(4.0, 9.0);
        let mut cx = bar_r.x + pad_x * fit;
        let btn_y = bar_r.y + (bar_r.h - cell_s) * 0.5;

        for (idx, &id) in visible.iter().enumerate() {
            if idx > 0 && visible[idx - 1].zone_index() != id.zone_index() {
                let dx = snap(cx + div_s * 0.5, scale);
                rt.DrawLine(
                    d2d_pt!(dx, bar_r.y + 8.0 * fit),
                    d2d_pt!(dx, bar_r.bottom() - 8.0 * fit),
                    cache.brush(theme.card_border_strong),
                    1.0,
                    None,
                );
                cx += div_s;
            }
            let br = Rect::new(cx, btn_y, cell_s, cell_s);
            let is_copy = id == ToolbarModuleId::Copy;
            let is_close = id == ToolbarModuleId::Close;
            let icon_col = if is_copy {
                rt.FillRoundedRectangle(&br.to_rounded(btn_rx), cache.brush(theme.accent));
                draw_glass_specular_top(rt, cache, br, btn_rx * 0.7, GlassColor::rgba(255, 255, 255, 0.35), scale);
                GlassColor::rgb(255, 255, 255)
            } else if is_close {
                let rose_fill = GlassColor::rgba(0xFF, 0x56, 0x4E, if theme.is_dark { 0.16 } else { 0.12 });
                let rose_border = GlassColor::rgba(0xFF, 0x56, 0x4E, if theme.is_dark { 0.38 } else { 0.34 });
                rt.FillRoundedRectangle(&br.to_rounded(btn_rx), cache.brush(rose_fill));
                rt.DrawRoundedRectangle(
                    &br.inset(0.5, 0.5).to_rounded((btn_rx - 0.5).max(1.0)),
                    cache.brush(rose_border),
                    1.0,
                    None,
                );
                if theme.is_dark {
                    GlassColor::rgb(0xFF, 0x56, 0x4E)
                } else {
                    GlassColor::rgb(0xD1, 0x24, 0x2F)
                }
            } else if matches!(id, ToolbarModuleId::Ocr | ToolbarModuleId::Translate) {
                rt.FillRoundedRectangle(&br.to_rounded(btn_rx), cache.brush(theme.accent_soft));
                theme.accent
            } else {
                theme.text_ink
            };
            let ir = Rect::new(
                br.x + (br.w - icon_s) * 0.5,
                br.y + (br.h - icon_s) * 0.5,
                icon_s,
                icon_s,
            );
            draw_toolbar_module_vector_icon(rt, st, ir, id, cache.brush(icon_col), sw);
            cx += cell_s + gap_s;
        }

        // Subtle separator & `···` overflow pill
        if !visible.is_empty() {
            cx += div_s * 0.35;
        }
        let more_r = Rect::new(cx, btn_y, cell_s, cell_s);
        rt.FillRoundedRectangle(&more_r.to_rounded(btn_rx), cache.brush(theme.panel_alt));
        rt.DrawRoundedRectangle(
            &more_r.inset(0.5, 0.5).to_rounded((btn_rx - 0.5).max(1.0)),
            cache.brush(theme.card_border),
            0.85,
            None,
        );
        let dot_r = (icon_s * 0.085).clamp(1.3, 2.6);
        let mcy = more_r.y + more_r.h * 0.5;
        let mcx = more_r.x + more_r.w * 0.5;
        let dstep = (icon_s * 0.26).clamp(3.6, 8.0);
        let mb = cache.brush(theme.text_ink);
        for off in [-dstep, 0.0, dstep] {
            rt.FillEllipse(
                &D2D1_ELLIPSE { point: d2d_pt!(mcx + off, mcy), radiusX: dot_r, radiusY: dot_r },
                mb,
            );
        }
        if more_count > 0 {
            let bdot_r = (3.0 * fit).clamp(2.0, 3.2);
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: d2d_pt!(more_r.right() - 5.0 * fit, more_r.y + 5.0 * fit),
                    radiusX: bdot_r,
                    radiusY: bdot_r,
                },
                cache.brush(theme.accent),
            );
        }
    }
}

/// Paint one of the 5 canonical WinDeck button styles using zero-alloc cached brushes.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_button(
    rt: &ID2D1RenderTarget,
    cache: &mut D2dSettingsCache,
    fonts: &FontSet,
    theme: &GlassTheme,
    rect: Rect,
    label: &str,
    variant: BtnVariant,
    hovered: bool,
    pressed: bool,
    pill: bool,
    scale: f32,
) {
    let r = if pressed { rect.inset(0.6, 0.5) } else { rect };
    let rx = if pill { r.h * 0.5 } else { 8.0 };
    unsafe {
        match variant {
            BtnVariant::PrimaryGlass => {
                draw_soft_shadow(rt, cache, r, rx, 3.0, 2.5, theme.accent_glow);
                let grad_opt = if hovered {
                    cache.btn_pri_hover_grad.as_ref()
                } else {
                    cache.btn_pri_grad.as_ref()
                };
                if let Some(gb) = grad_opt {
                    gb.SetStartPoint(d2d_pt!(r.x, r.y));
                    gb.SetEndPoint(d2d_pt!(r.x, r.bottom()));
                    rt.FillRoundedRectangle(&r.to_rounded(rx), gb);
                }
                draw_glass_specular_top(rt, cache, r, rx.min(10.0), GlassColor::rgba(255, 255, 255, 0.36), scale);
                cache.draw_text(rt, label, &fonts.body_center, r, GlassColor::rgb(255, 255, 255));
            }
            BtnVariant::PrimarySolid => {
                let col = if hovered { theme.accent.with_alpha(0.88) } else { theme.accent };
                rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(col));
                draw_glass_specular_top(rt, cache, r, rx.min(8.0), GlassColor::rgba(255, 255, 255, 0.28), scale);
                cache.draw_text(rt, label, &fonts.small_center, r, GlassColor::rgb(255, 255, 255));
            }
            BtnVariant::Secondary => {
                let bg_col = if hovered { theme.card_bg } else { theme.panel_alt };
                let bd_col = if hovered { theme.card_border_strong } else { theme.card_border };
                rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(bg_col));
                rt.DrawRoundedRectangle(&r.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), cache.brush(bd_col), 1.0, None);
                let fg_col = if hovered { theme.text_ink } else { theme.text_muted };
                cache.draw_text(rt, label, &fonts.small_center, r, fg_col);
            }
            BtnVariant::AccentSoft => {
                let bg_col = if hovered { theme.accent_soft.with_alpha((theme.accent_soft.a * 1.45).min(0.42)) } else { theme.accent_soft };
                rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(bg_col));
                rt.DrawRoundedRectangle(&r.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), cache.brush(theme.accent.with_alpha(0.40)), 1.0, None);
                cache.draw_text(rt, label, &fonts.small_center, r, theme.accent);
            }
            BtnVariant::DangerSoft => {
                let bg_col = theme.status_danger.with_alpha(if hovered { 0.22 } else { 0.13 });
                rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(bg_col));
                rt.DrawRoundedRectangle(&r.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), cache.brush(theme.status_danger.with_alpha(0.38)), 1.0, None);
                cache.draw_text(rt, label, &fonts.small_center, r, theme.status_danger);
            }
        }
    }
}

/// Paint an Apple/macOS `<kbd>` keycap chip or split hotkey chord (e.g. `[Ctrl] + [Shift] + [R]`).
#[allow(clippy::too_many_arguments)]
unsafe fn draw_kbd_chord(
    rt: &ID2D1RenderTarget,
    cache: &mut D2dSettingsCache,
    fonts: &FontSet,
    theme: &GlassTheme,
    area: Rect,
    chord_text: &str,
    right_align: bool,
    highlight_conflict: bool,
    scale: f32,
) {
    let trimmed = chord_text.trim();
    let is_empty = trimmed.is_empty() || trimmed == "未绑定" || trimmed == "未设置";
    let tokens: Vec<&str> = if is_empty {
        vec!["未设置"]
    } else if trimmed == "+" {
        vec!["+"]
    } else {
        trimmed.split('+').filter(|s| !s.is_empty()).collect()
    };

    let cap_h = 22.0f32.min(area.h);
    let cap_y = area.y + (area.h - cap_h) * 0.5;
    let widths: Vec<f32> = tokens
        .iter()
        .map(|t| {
            let u: f32 = t.chars().map(|c| if c.is_ascii() { 6.8 } else { 11.2 }).sum();
            (u + 14.0).max(24.0)
        })
        .collect();
    let total_w: f32 = widths.iter().sum::<f32>() + (tokens.len().saturating_sub(1) as f32) * 11.0;

    let mut cx = if right_align {
        (area.right() - total_w).max(area.x)
    } else {
        area.x
    };

    let bg_col = if highlight_conflict {
        theme.status_danger.with_alpha(0.16)
    } else if is_empty {
        theme.panel_alt
    } else {
        theme.kbd_bg
    };
    let bd_col = if highlight_conflict {
        theme.status_danger.with_alpha(0.65)
    } else {
        theme.kbd_border
    };
    let fg_col = if highlight_conflict {
        theme.status_danger
    } else if is_empty {
        theme.text_subtle
    } else {
        theme.text_ink
    };

    unsafe {
        if total_w > area.w {
            cache.draw_text(rt, trimmed, &fonts.mono_center, area, fg_col);
            return;
        }
        for (i, (tok, w)) in tokens.iter().zip(widths.iter()).enumerate() {
            let cap = Rect::new(cx, cap_y, *w, cap_h);
            if !is_empty {
                let shadow_r = Rect::new(cap.x, cap.y + 1.2, cap.w, cap.h);
                rt.FillRoundedRectangle(&shadow_r.to_rounded(5.5), cache.brush(theme.kbd_shadow));
            }
            rt.FillRoundedRectangle(&cap.to_rounded(5.5), cache.brush(bg_col));
            rt.DrawRoundedRectangle(&cap.inset(0.5, 0.5).to_rounded(5.0), cache.brush(bd_col), 0.9, None);
            if !is_empty {
                draw_glass_specular_top(rt, cache, cap, 4.0, GlassColor::rgba(255, 255, 255, if theme.is_dark { 0.16 } else { 0.80 }), scale);
            }
            cache.draw_text(rt, tok, &fonts.mono_center, cap, fg_col);
            cx += *w;
            if i + 1 < tokens.len() {
                let plus_r = Rect::new(cx, cap_y, 11.0, cap_h);
                cache.draw_text(rt, "+", &fonts.mono_center, plus_r, theme.text_subtle);
                cx += 11.0;
            }
        }
    }
}

/// Master Direct2D 1.1 + DirectWrite paint function — shared 1:1 between live Win32 window & PNG preview!
/// Uses cached `D2dSettingsCache` brushes + `state.modified_keys` -> `< 0.5 ms/frame` (0 JSON, 0 COM allocs/hover!).
#[allow(clippy::too_many_arguments)]
fn paint_settings_frame(
    rt: &ID2D1RenderTarget,
    cache: &mut D2dSettingsCache,
    dwrite: &IDWriteFactory,
    fonts: &FontSet,
    state: &SettingsUiState,
    layout: &PageLayout,
    scale: f32,
    use_acrylic_transparent: bool,
) -> Result<(), SettingsUiError> {
    let theme = state.theme();
    let dirty_keys = &state.modified_keys;
    let white_c = GlassColor::rgb(255, 255, 255);

    // SAFETY: Standard Direct2D 1.1 render pass within valid BeginDraw / EndDraw pair.
    unsafe {
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        cache.ensure_theme_brushes(rt, &theme, state.dark_tint, layout, use_acrylic_transparent);

        rt.BeginDraw();

        // ------------------------------------------------------------------
        // Layer 1: Outer `wd-shell` Ambient Mesh Gradient (or Acrylic Wash)
        // ------------------------------------------------------------------
        let win_rect = Rect::new(0.0, 0.0, layout.win_w, layout.win_h);
        if use_acrylic_transparent {
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            rt.FillRectangle(&win_rect.to_d2d(), cache.brush(theme.shell_acrylic_base));
            for rb in &cache.shell_glows {
                rt.FillRectangle(&win_rect.to_d2d(), rb);
            }
        } else {
            if let Some(ref base_grad) = cache.shell_base_grad {
                rt.FillRectangle(&win_rect.to_d2d(), base_grad);
            }
            for rb in &cache.shell_glows {
                rt.FillRectangle(&win_rect.to_d2d(), rb);
            }
        }

        // Outer shell subtle specular rim (top + left light catch)
        rt.DrawRectangle(&win_rect.inset(0.5, 0.5).to_d2d(), cache.brush(theme.shell_rim_border), 1.0, None);
        draw_glass_specular_top(rt, cache, win_rect, 2.0, theme.shell_rim_top, scale);
        let lx = snap(win_rect.x + 1.0, scale);
        rt.DrawLine(d2d_pt!(lx, win_rect.y + 4.0), d2d_pt!(lx, win_rect.bottom() - 4.0), cache.brush(theme.shell_rim_left), 1.0, None);

        // ------------------------------------------------------------------
        // Layer 2: Left Floating Translucent Glass Sidebar (`224 DIP, rx=15`)
        // ------------------------------------------------------------------
        let sb = layout.sidebar_pane;
        draw_soft_shadow(rt, cache, sb, PANE_RX, 4.0, 3.0, theme.card_shadow.with_alpha(theme.card_shadow.a * 0.7));
        if let Some(ref sb_grad) = cache.sidebar_grad {
            rt.FillRoundedRectangle(&sb.to_rounded(PANE_RX), sb_grad);
        }
        rt.DrawRoundedRectangle(&sb.inset(0.5, 0.5).to_rounded(PANE_RX - 0.5), cache.brush(theme.sidebar_glass_border), 1.0, None);
        draw_glass_specular_top(rt, cache, sb, PANE_RX, theme.sidebar_top_hl, scale);
        let slx = snap(sb.x + 1.0, scale);
        rt.DrawLine(d2d_pt!(slx, sb.y + PANE_RX), d2d_pt!(slx, sb.bottom() - PANE_RX), cache.brush(theme.sidebar_left_hl), 1.0, None);

        // Brand Header (`224 × 48 DIP`)
        let logo_r = Rect::new(layout.brand_rect.x + 14.0, layout.brand_rect.y + 11.0, 26.0, 26.0);
        draw_brand_badge(rt, cache, logo_r, &theme, scale);
        // Leave room for the prerelease suffix in local test builds.
        let (version_w, version_font) = if APP_VERSION_TAG.len() > 7 {
            (76.0, &fonts.pill)
        } else {
            (48.0, &fonts.mono_center)
        };
        let ver_r = Rect::new(layout.brand_rect.right() - 10.0 - version_w, layout.brand_rect.y + 14.0, version_w, 20.0);
        let title_x = logo_r.right() + 9.0;
        let brand_right = if sb.w >= SIDEBAR_W {
            rt.FillRoundedRectangle(&ver_r.to_rounded(6.0), cache.brush(theme.panel_alt));
            rt.DrawRoundedRectangle(&ver_r.inset(0.5, 0.5).to_rounded(5.5), cache.brush(theme.card_border), 0.85, None);
            cache.draw_text(rt, APP_VERSION_TAG, version_font, ver_r, theme.text_subtle);
            ver_r.x - 4.0
        } else {
            sb.right() - 8.0
        };
        let brand_txt_r = Rect::new(title_x, layout.brand_rect.y, brand_right - title_x, TOPBAR_H);
        cache.draw_text(rt, "点影 Pip", &fonts.brand_title, brand_txt_r, theme.text_ink);

        // Brand bottom hairline
        let brand_div_y = snap(layout.brand_rect.bottom(), scale);
        rt.DrawLine(
            d2d_pt!(sb.x + 10.0, brand_div_y),
            d2d_pt!(sb.right() - 10.0, brand_div_y),
            cache.brush(theme.card_border),
            1.0,
            None,
        );

        // Scrollable 13-Tab Nav List
        rt.PushAxisAlignedClip(&layout.sidebar_nav_viewport.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
        for (idx, (tab, nav_r)) in SETTINGS_TABS.iter().zip(layout.nav_rects.iter()).enumerate() {
            if nav_r.bottom() < layout.sidebar_nav_viewport.y - 2.0
                || nav_r.y > layout.sidebar_nav_viewport.bottom() + 2.0
            {
                continue;
            }
            let is_active = tab.id == state.active_tab;
            let is_hover = state.hover == Some(HitTarget::SidebarNav(idx));

            if is_active {
                draw_soft_shadow(rt, cache, *nav_r, 10.0, 2.0, 2.0, theme.sidebar_active_shadow);
                if let Some(ref act_grad) = cache.sidebar_active_grad {
                    act_grad.SetStartPoint(d2d_pt!(nav_r.x, nav_r.y));
                    act_grad.SetEndPoint(d2d_pt!(nav_r.x, nav_r.bottom()));
                    rt.FillRoundedRectangle(&nav_r.to_rounded(10.0), act_grad);
                }
                rt.DrawRoundedRectangle(&nav_r.inset(0.5, 0.5).to_rounded(9.5), cache.brush(theme.sidebar_active_border), 0.85, None);
                draw_glass_specular_top(rt, cache, *nav_r, 9.0, theme.sidebar_active_top_hl, scale);
            } else if is_hover {
                rt.FillRoundedRectangle(&nav_r.to_rounded(10.0), cache.brush(theme.sidebar_hover_bg));
            }

            let meta = tab_visual_meta(tab.id);
            let badge_r = Rect::new(nav_r.x + 8.0, nav_r.y + (nav_r.h - 22.0) * 0.5, 22.0, 22.0);
            draw_mac_icon_badge(rt, cache, badge_r, 6.0, meta.icon, scale);

            if sb.w < 100.0 {
                continue;
            }
            let label_r = Rect::new(badge_r.right() + 8.0, nav_r.y, nav_r.right() - badge_r.right() - 24.0, nav_r.h);
            let (fmt, col) = if is_active {
                (&fonts.nav_active, theme.text_ink)
            } else if is_hover {
                (&fonts.nav_regular, theme.text_ink)
            } else {
                (&fonts.nav_regular, theme.text_muted)
            };
            cache.draw_text(rt, tab.title_zh, fmt, label_r, col);

            if state.config.sync.bold_non_default_items && tab_has_dirty_keys(dirty_keys, tab.id) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: d2d_pt!(nav_r.right() - 10.0, nav_r.y + nav_r.h * 0.5),
                        radiusX: 3.0,
                        radiusY: 3.0,
                    },
                    cache.brush(theme.accent),
                );
            }
        }
        rt.PopAxisAlignedClip();

        // Sidebar Footer (`40 DIP`, 1px top divider)
        let foot_y = snap(layout.sidebar_footer.y, scale);
        rt.DrawLine(
            d2d_pt!(sb.x + 10.0, foot_y),
            d2d_pt!(sb.right() - 10.0, foot_y),
            cache.brush(theme.card_border),
            1.0,
            None,
        );
        let mod_count = dirty_keys.len();
        let status_w = (layout.footer_theme_btn.x - sb.x - 18.0).min(118.0);
        let status_pill = Rect::new(sb.x + 12.0, layout.sidebar_footer.y + 8.0, status_w, 24.0);
        if status_w >= 88.0 && mod_count > 0 {
            rt.FillRoundedRectangle(&status_pill.to_rounded(12.0), cache.brush(theme.accent_soft));
            rt.DrawRoundedRectangle(&status_pill.inset(0.5, 0.5).to_rounded(11.5), cache.brush(theme.accent.with_alpha(0.32)), 0.85, None);
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: d2d_pt!(status_pill.x + 11.0, status_pill.y + 12.0),
                    radiusX: 3.0,
                    radiusY: 3.0,
                },
                cache.brush(theme.accent),
            );
            let txt_r = Rect::new(status_pill.x + 18.0, status_pill.y, status_pill.w - 22.0, status_pill.h);
            cache.draw_text(rt, &format!("已修改 {mod_count} 项"), &fonts.small_med, txt_r, theme.accent);
        } else if status_w >= 88.0 {
            rt.FillRoundedRectangle(&status_pill.to_rounded(12.0), cache.brush(theme.panel_alt));
            rt.DrawRoundedRectangle(&status_pill.inset(0.5, 0.5).to_rounded(11.5), cache.brush(theme.card_border), 0.85, None);
            cache.draw_text(rt, "默认配置", &fonts.small_center, status_pill, theme.text_subtle);
        }

        // Compact footer theme toggle pill
        let ft_btn = layout.footer_theme_btn;
        let ft_hover = state.hover == Some(HitTarget::SidebarFooterThemeToggle);
        let ft_label = match state.config.appearance.theme_mode {
            ThemeMode::System => "自动",
            ThemeMode::Light => "浅色",
            ThemeMode::Dark => "深色",
        };
        draw_button(
            rt,
            cache,
            fonts,
            &theme,
            ft_btn,
            ft_label,
            BtnVariant::Secondary,
            ft_hover,
            state.pressed == Some(HitTarget::SidebarFooterThemeToggle),
            true,
            scale,
        );

        // ------------------------------------------------------------------
        // Layer 3: Right Floating Main Glass Pane (`flex-1, rx=15`)
        // ------------------------------------------------------------------
        let mp = layout.main_pane;
        draw_soft_shadow(rt, cache, mp, PANE_RX, 5.0, 4.0, theme.card_shadow.with_alpha(theme.card_shadow.a * 0.8));
        rt.FillRoundedRectangle(&mp.to_rounded(PANE_RX), cache.brush(theme.main_glass_bg));
        rt.DrawRoundedRectangle(&mp.inset(0.5, 0.5).to_rounded(PANE_RX - 0.5), cache.brush(theme.main_glass_border), 1.0, None);
        draw_glass_specular_top(rt, cache, mp, PANE_RX, theme.main_glass_top_hl, scale);

        // Topbar (`48 DIP`)
        let tb = layout.topbar_rect;
        let tb_div_y = snap(tb.bottom(), scale);
        rt.DrawLine(d2d_pt!(mp.x + 1.0, tb_div_y), d2d_pt!(mp.right() - 1.0, tb_div_y), cache.brush(theme.card_border), 1.0, None);

        // Topbar Left: Mini Category Badge + Breadcrumb (`设置 / <当前页>`)
        let active_info = SETTINGS_TABS
            .iter()
            .find(|t| t.id == state.active_tab)
            .unwrap_or(&SETTINGS_TABS[0]);
        let active_meta = tab_visual_meta(state.active_tab);
        let mini_badge = Rect::new(tb.x + 18.0, tb.y + 12.0, 24.0, 24.0);
        let crumb_w = layout.search_rect.x - tb.x - 10.0;
        if crumb_w >= 42.0 {
            draw_mac_icon_badge(rt, cache, mini_badge, 7.0, active_meta.icon, scale);
        }
        if crumb_w >= 208.0 {
            cache.draw_text(rt, "设置", &fonts.body_med, Rect::new(mini_badge.right() + 10.0, tb.y, 32.0, TOPBAR_H), theme.text_subtle);
            cache.draw_text(rt, "/", &fonts.body_med, Rect::new(mini_badge.right() + 40.0, tb.y, 14.0, TOPBAR_H), theme.text_subtle);
        }
        let title_offset = if crumb_w >= 208.0 { 96.0 } else { 52.0 };
        if crumb_w >= title_offset + 112.0 {
            cache.draw_text(rt, active_info.title_zh, &fonts.brand_title,
                Rect::new(tb.x + title_offset, tb.y, crumb_w - title_offset, TOPBAR_H), theme.text_ink);
        }

        // Topbar Search Input Pill
        let sr = layout.search_rect;
        let search_focused = state.focused_input == Some(InputId::SearchQuery);
        let search_hover = state.hover == Some(HitTarget::TopbarSearch);
        if search_focused {
            rt.FillRoundedRectangle(&sr.inset(-3.0, -3.0).to_rounded(11.0), cache.brush(theme.accent_soft));
        }
        rt.FillRoundedRectangle(&sr.to_rounded(8.0), cache.brush(theme.bg_surface));
        let sbd_col = if search_focused {
            theme.accent
        } else if search_hover {
            theme.card_border_strong
        } else {
            theme.card_border
        };
        rt.DrawRoundedRectangle(&sr.inset(0.5, 0.5).to_rounded(7.5), cache.brush(sbd_col), 1.0, None);
        draw_search_icon(rt, cache.round_stroke.as_ref(), sr.x + 14.0, sr.y + sr.h * 0.5, cache.brush(theme.text_subtle));
        let stxt_r = Rect::new(sr.x + 26.0, sr.y, sr.w - if layout.search_clear_rect.is_some() { 50.0 } else { 34.0 }, sr.h);
        let search_val = state.draft_override(InputId::SearchQuery).unwrap_or(&state.search_query);
        if search_val.is_empty() && !search_focused {
            let placeholder = if stxt_r.w < 80.0 { "搜索" } else { "搜索设置项..." };
            cache.draw_text(rt, placeholder, &fonts.small_med, stxt_r, theme.text_subtle);
        } else {
            if search_focused && state.input_select_all && !search_val.is_empty() {
                rt.FillRoundedRectangle(&stxt_r.inset(0.0, 4.0).to_rounded(4.0), cache.brush(theme.accent_soft));
            }
            if search_focused && !state.input_select_all && state.caret_visible {
                let display = insert_caret_marker(search_val, state.caret_pos);
                cache.draw_text(rt, &display, &fonts.small_med, stxt_r, theme.text_ink);
            } else {
                cache.draw_text(rt, search_val, &fonts.small_med, stxt_r, theme.text_ink);
            }
        }
        if let Some(clr) = layout.search_clear_rect {
            let clr_h = state.hover == Some(HitTarget::TopbarSearchClear);
            if clr_h {
                rt.FillRoundedRectangle(&clr.to_rounded(5.0), cache.brush(theme.sidebar_hover_bg));
            }
            let cx = clr.x + clr.w * 0.5;
            let cy = clr.y + clr.h * 0.5;
            let st_ref = cache.round_stroke.as_ref();
            let sb = cache.brush(theme.text_subtle);
            rt.DrawLine(d2d_pt!(cx - 3.2, cy - 3.2), d2d_pt!(cx + 3.2, cy + 3.2), sb, 1.3, st_ref);
            rt.DrawLine(d2d_pt!(cx + 3.2, cy - 3.2), d2d_pt!(cx - 3.2, cy + 3.2), sb, 1.3, st_ref);
        }

        // Topbar Theme Segmented Pill (`跟随 | 浅色 | 深色`)
        rt.FillRoundedRectangle(&layout.topbar_theme_track.to_rounded(8.0), cache.brush(theme.seg_bg));
        let active_t_idx = match state.config.appearance.theme_mode {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        };
        let t_labels = ["跟随", "浅色", "深色"];
        for (i, seg_r) in layout.topbar_theme_segs.iter().enumerate() {
            let is_sel = i == active_t_idx;
            let is_hov = state.hover == Some(HitTarget::TopbarThemeSeg(i));
            if is_sel {
                draw_soft_shadow(rt, cache, *seg_r, 6.0, 1.5, 1.0, theme.seg_active_shadow);
                rt.FillRoundedRectangle(&seg_r.to_rounded(6.0), cache.brush(theme.seg_active_bg));
                draw_glass_specular_top(rt, cache, *seg_r, 5.0, theme.seg_active_top_hl, scale);
            } else if is_hov {
                rt.FillRoundedRectangle(&seg_r.to_rounded(6.0), cache.brush(theme.sidebar_hover_bg));
            }
            cache.draw_text(rt, t_labels[i], &fonts.small_center, *seg_r, if is_sel || is_hov { theme.text_ink } else { theme.text_subtle });
        }

        // 1px vertical separator before native caption buttons
        let vdiv_x = snap(layout.caption_min.x - 8.0, scale);
        rt.DrawLine(d2d_pt!(vdiv_x, tb.y + 15.0), d2d_pt!(vdiv_x, tb.bottom() - 15.0), cache.brush(theme.card_border), 1.0, None);

        // Native Caption Buttons (`─`, `▢`, `×` with `#E81123` hover fill)
        for (rect, target, kind) in [
            (layout.caption_min, HitTarget::CaptionMinimize, 0u8),
            (layout.caption_max, HitTarget::CaptionMaximize, 1u8),
            (layout.caption_close, HitTarget::CaptionClose, 2u8),
        ] {
            let hovered = state.hover == Some(target);
            if hovered {
                let bg = if kind == 2 {
                    GlassColor::rgb(0xE8, 0x11, 0x23)
                } else {
                    theme.sidebar_hover_bg
                };
                rt.FillRoundedRectangle(&rect.to_rounded(7.0), cache.brush(bg));
            }
            let glyph_col = if hovered && kind == 2 {
                white_c
            } else if hovered {
                theme.text_ink
            } else {
                theme.text_muted
            };
            let glyph_b = cache.brush(glyph_col);
            let st_ref = cache.round_stroke.as_ref();
            let cx = rect.x + rect.w * 0.5;
            let cy = rect.y + rect.h * 0.5;
            match kind {
                0 => {
                    let y = snap(cy, scale);
                    rt.DrawLine(d2d_pt!(cx - 5.0, y), d2d_pt!(cx + 5.0, y), glyph_b, 1.25, st_ref);
                }
                1 => {
                    if state.is_maximized {
                        let r1 = Rect::new(cx - 4.5, cy - 3.0, 7.5, 7.5);
                        rt.DrawRoundedRectangle(&r1.to_rounded(1.5), glyph_b, 1.2, None);
                        rt.DrawLine(d2d_pt!(cx - 2.0, cy - 5.0), d2d_pt!(cx + 5.0, cy - 5.0), glyph_b, 1.2, st_ref);
                        rt.DrawLine(d2d_pt!(cx + 5.0, cy - 5.0), d2d_pt!(cx + 5.0, cy + 2.0), glyph_b, 1.2, st_ref);
                    } else {
                        let r1 = Rect::new(cx - 4.5, cy - 4.5, 9.0, 9.0);
                        rt.DrawRoundedRectangle(&r1.to_rounded(1.5), glyph_b, 1.25, None);
                    }
                }
                _ => {
                    rt.DrawLine(d2d_pt!(cx - 4.5, cy - 4.5), d2d_pt!(cx + 4.5, cy + 4.5), glyph_b, 1.35, st_ref);
                    rt.DrawLine(d2d_pt!(cx + 4.5, cy - 4.5), d2d_pt!(cx - 4.5, cy + 4.5), glyph_b, 1.35, st_ref);
                }
            }
        }

        // ------------------------------------------------------------------
        // Layer 4: Scrollable Content Canvas (Hero + Liquid Glass Cards + Controls)
        // ------------------------------------------------------------------
        let vp = layout.content_viewport;
        let scroll_off = vp.y - state.scroll_y;
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);

        // 4.1 Hero Page Header (`44×44 rx=13` squircle + 20 DIP title + subtitle)
        let hero_r = layout.hero.rect.offset_y(scroll_off);
        if hero_r.bottom() >= vp.y - 10.0 && hero_r.y <= vp.bottom() + 10.0 {
            let badge_r = Rect::new(hero_r.x, hero_r.y + 3.0, 44.0, 44.0);
            draw_mac_icon_badge(rt, cache, badge_r, 13.0, layout.hero.icon, scale);
            let title_r = Rect::new(badge_r.right() + 14.0, hero_r.y + 2.0, hero_r.w - 60.0 - layout.hero.badge.map_or(0.0, chip_width), 27.0);
            cache.draw_text(rt, &layout.hero.title, &fonts.hero_title, title_r, theme.text_ink);
            if let Some(badge) = layout.hero.badge {
                let bw = chip_width(badge) - 10.0;
                let bp = Rect::new(hero_r.right() - bw, hero_r.y + 6.0, bw, 22.0);
                rt.FillRoundedRectangle(&bp.to_rounded(11.0), cache.brush(theme.accent_soft));
                rt.DrawRoundedRectangle(&bp.inset(0.5, 0.5).to_rounded(10.5), cache.brush(theme.accent.with_alpha(0.35)), 0.85, None);
                cache.draw_text(rt, badge, &fonts.pill, bp, theme.accent);
            }
            let sub_r = Rect::new(badge_r.right() + 14.0, hero_r.y + 29.0, hero_r.w - 60.0, hero_r.h - 30.0);
            cache.draw_text(rt, &layout.hero.subtitle, &fonts.desc, sub_r, theme.text_muted);
        }

        // 4.2 Liquid Glass Cards (`wd-glass-card`, `rx = 16`)
        for card in &layout.cards {
            let cr = card.rect.offset_y(scroll_off);
            if cr.bottom() < vp.y - 20.0 || cr.y > vp.bottom() + 20.0 {
                continue;
            }
            draw_soft_shadow(rt, cache, cr, CARD_RX, 5.0, 3.0, theme.card_shadow);
            rt.FillRoundedRectangle(&cr.to_rounded(CARD_RX), cache.brush(theme.card_bg));
            let sheen_h = cr.h.min(140.0);
            if let Some(ref sheen) = cache.card_sheen_grad {
                sheen.SetStartPoint(d2d_pt!(cr.x, cr.y));
                sheen.SetEndPoint(d2d_pt!(cr.x, cr.y + sheen_h));
                rt.FillRoundedRectangle(&cr.to_rounded(CARD_RX), sheen);
            }
            rt.DrawRoundedRectangle(&cr.inset(0.5, 0.5).to_rounded(CARD_RX - 0.5), cache.brush(theme.card_section_border), 1.0, None);
            draw_glass_specular_top(rt, cache, cr, CARD_RX, theme.card_top_hl, scale);

            if card.header_h > 0.0 {
                let title_w = cr.w - CARD_PAD_X * 2.0 - card.badge.map_or(0.0, chip_width);
                if card.subtitle.is_empty() {
                    let tr = Rect::new(cr.x + CARD_PAD_X, cr.y, title_w, card.header_h);
                    cache.draw_text(rt, &card.title, &fonts.card_title, tr, theme.text_ink);
                } else {
                    let tr = Rect::new(cr.x + CARD_PAD_X, cr.y + 9.0, title_w, 20.0);
                    let sr = Rect::new(cr.x + CARD_PAD_X, cr.y + 29.0, cr.w - CARD_PAD_X * 2.0, card.header_h - 36.0);
                    cache.draw_text(rt, &card.title, &fonts.card_title, tr, theme.text_ink);
                    cache.draw_text(rt, &card.subtitle, &fonts.desc, sr, theme.text_subtle);
                }
                if let Some(badge) = card.badge {
                    let bw = chip_width(badge) - 12.0;
                    let bp = Rect::new(cr.right() - CARD_PAD_X - bw, cr.y + 10.0, bw, 20.0);
                    rt.FillRoundedRectangle(&bp.to_rounded(10.0), cache.brush(theme.accent_soft));
                    cache.draw_text(rt, badge, &fonts.pill, bp, theme.accent);
                }
            }

            let line_b = cache.brush(theme.card_border);
            for &dy in &card.dividers_y {
                let y = snap(dy + scroll_off, scale);
                rt.DrawLine(d2d_pt!(cr.x + 1.0, y), d2d_pt!(cr.right() - 1.0, y), line_b, 1.0, None);
            }
        }

        // 4.3 Interactive Direct2D Controls inside each Card Row
        for (widx, w) in layout.widgets.iter().enumerate() {
            let rr = w.row_rect.offset_y(scroll_off);
            if rr.bottom() < vp.y - 12.0 || rr.y > vp.bottom() + 12.0 {
                continue;
            }
            let cr = w.ctrl_rect.offset_y(scroll_off);

            let row_hovered = match state.hover {
                Some(HitTarget::Toggle(i))
                | Some(HitTarget::Segment(i, _))
                | Some(HitTarget::Slider(i))
                | Some(HitTarget::Dropdown(i)) if i == widx => true,
                _ => false,
            };
            if row_hovered {
                rt.FillRectangle(&rr.inset(1.0, 0.5).to_d2d(), cache.brush(theme.row_hover));
            }

            if !w.label.is_empty() {
                let (title, desc) = w.label_rects();
                let tr = title.offset_y(scroll_off);
                if w.is_dirty {
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: d2d_pt!(tr.x - 8.0, tr.y + tr.h * 0.5),
                            radiusX: 3.0,
                            radiusY: 3.0,
                        },
                        cache.brush(theme.accent),
                    );
                }
                let fmt = if w.is_dirty { &fonts.row_title_bold } else { &fonts.row_title };
                cache.draw_text(rt, &w.label, fmt, tr, theme.text_ink);
                cache.draw_text(rt, &w.desc, &fonts.desc, desc.offset_y(scroll_off), theme.text_subtle);
                if let Some(tag) = w.pill_tag {
                    let tp = Rect::new(tr.right() + 10.0, tr.y + 1.0, 56.0, 18.0);
                    rt.FillRoundedRectangle(&tp.to_rounded(9.0), cache.brush(theme.accent_soft));
                    cache.draw_text(rt, tag, &fonts.pill, tp, theme.accent);
                }
            }

            // Paint the Widget Control itself
            match &w.kind {
                WidgetKind::Toggle { checked, green_style, .. } => {
                    let on_col = if *green_style { theme.toggle_on_green } else { theme.toggle_on_blue };
                    let track_col = if *checked { on_col } else { theme.toggle_off };
                    rt.FillRoundedRectangle(&cr.to_rounded(cr.h * 0.5), cache.brush(track_col));
                    if !*checked {
                        rt.DrawRoundedRectangle(&cr.inset(0.5, 0.5).to_rounded(cr.h * 0.5 - 0.5), cache.brush(theme.card_border), 0.85, None);
                    }
                    let inset = if *green_style { 2.0 } else { 3.0 };
                    let knob_d = cr.h - inset * 2.0;
                    let knob_x = if *checked { cr.right() - inset - knob_d } else { cr.x + inset };
                    let knob_y = cr.y + inset;
                    let k_cx = knob_x + knob_d * 0.5;
                    let k_cy = knob_y + knob_d * 0.5;
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: d2d_pt!(k_cx, k_cy + 1.0),
                            radiusX: knob_d * 0.5,
                            radiusY: knob_d * 0.5,
                        },
                        cache.brush(GlassColor::rgba(0, 0, 0, 0.24)),
                    );
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: d2d_pt!(k_cx, k_cy),
                            radiusX: knob_d * 0.5,
                            radiusY: knob_d * 0.5,
                        },
                        cache.brush(white_c),
                    );
                }
                WidgetKind::Segmented { options, selected, .. } => {
                    rt.FillRoundedRectangle(&cr.to_rounded(8.0), cache.brush(theme.seg_bg));
                    let n = options.len().max(1);
                    let seg_w = (cr.w - 4.0) / n as f32;
                    for (si, opt) in options.iter().enumerate() {
                        let sr = Rect::new(cr.x + 2.0 + si as f32 * seg_w, cr.y + 2.0, seg_w, cr.h - 4.0);
                        let is_sel = si == *selected;
                        let is_hov = state.hover == Some(HitTarget::Segment(widx, si));
                        if is_sel {
                            draw_soft_shadow(rt, cache, sr, 6.0, 1.5, 1.0, theme.seg_active_shadow);
                            rt.FillRoundedRectangle(&sr.to_rounded(6.0), cache.brush(theme.seg_active_bg));
                            draw_glass_specular_top(rt, cache, sr, 5.0, theme.seg_active_top_hl, scale);
                        } else if is_hov {
                            rt.FillRoundedRectangle(&sr.to_rounded(6.0), cache.brush(theme.sidebar_hover_bg));
                        }
                        cache.draw_text(rt, opt, &fonts.segment, sr, if is_sel || is_hov { theme.text_ink } else { theme.text_subtle });
                    }
                }
                WidgetKind::ChoiceCards { cards, selected, .. } => {
                    for (ci, (spec, cell)) in cards.iter().enumerate() {
                        let c_rect = cell.offset_y(scroll_off);
                        let is_sel = ci == *selected;
                        let is_hov = state.hover == Some(HitTarget::ChoiceCard(widx, ci));
                        let bg_col = if is_sel {
                            theme.accent_soft
                        } else if is_hov {
                            theme.card_bg
                        } else {
                            theme.panel_alt
                        };
                        let bd_col = if is_sel {
                            theme.accent
                        } else if is_hov {
                            theme.card_border_strong
                        } else {
                            theme.card_border
                        };
                        rt.FillRoundedRectangle(&c_rect.to_rounded(12.0), cache.brush(bg_col));
                        if is_sel {
                            rt.DrawRoundedRectangle(&c_rect.inset(-1.0, -1.0).to_rounded(13.0), cache.brush(theme.accent.with_alpha(0.28)), 1.5, None);
                        }
                        rt.DrawRoundedRectangle(&c_rect.inset(0.5, 0.5).to_rounded(11.5), cache.brush(bd_col), if is_sel { 1.3 } else { 1.0 }, None);
                        draw_glass_specular_top(rt, cache, c_rect, 10.0, GlassColor::rgba(255, 255, 255, if theme.is_dark { 0.14 } else { 0.85 }), scale);

                        let mut tx = c_rect.x + 12.0;
                        if let Some((sw_top, sw_bot)) = spec.swatch {
                            let sw_r = Rect::new(c_rect.x + 12.0, c_rect.y + 13.0, 22.0, 22.0);
                            if let Some(sg) = linear_brush(rt, sw_r.x, sw_r.y, sw_r.right(), sw_r.bottom(), &[(0.0, sw_top), (1.0, sw_bot)]) {
                                rt.FillRoundedRectangle(&sw_r.to_rounded(11.0), &sg);
                            }
                            rt.DrawRoundedRectangle(&sw_r.inset(0.5, 0.5).to_rounded(10.5), cache.brush(GlassColor::rgba(255, 255, 255, 0.28)), 0.9, None);
                            tx = sw_r.right() + 9.0;
                        }
                        let title_r = Rect::new(tx, c_rect.y + 13.0, c_rect.right() - tx - 30.0, 20.0);
                        cache.draw_text(rt, spec.title, &fonts.row_title_bold, title_r, theme.text_ink);
                        let sub_r = Rect::new(c_rect.x + 12.0, c_rect.y + 42.0, c_rect.w - 24.0, c_rect.h - 52.0);
                        cache.draw_text(rt, spec.subtitle, &fonts.desc, sub_r, theme.text_muted);

                        if is_sel {
                            let chk_r = Rect::new(c_rect.right() - 28.0, c_rect.y + 11.0, 18.0, 18.0);
                            rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: d2d_pt!(chk_r.x + 9.0, chk_r.y + 9.0),
                                    radiusX: 9.0,
                                    radiusY: 9.0,
                                },
                                cache.brush(theme.accent),
                            );
                            draw_checkmark(rt, cache.round_stroke.as_ref(), chk_r.inset(3.5, 3.5), cache.brush(white_c), 1.6);
                        } else if let Some(btxt) = spec.badge {
                            let bp = Rect::new(c_rect.right() - 44.0, c_rect.y + 12.0, 34.0, 17.0);
                            rt.FillRoundedRectangle(&bp.to_rounded(8.5), cache.brush(theme.bg_surface));
                            cache.draw_text(rt, btxt, &fonts.pill, bp, theme.text_subtle);
                        }
                    }
                }
                WidgetKind::Slider { value, min, max, unit, .. } => {
                    let val_w = 56.0;
                    let track_w = (cr.w - val_w - 10.0).max(60.0);
                    let track_y = cr.y + cr.h * 0.5 - 2.0;
                    let track_r = Rect::new(cr.x, track_y, track_w, 4.0);
                    let frac = ((*value - *min) / (*max - *min).max(0.001)).clamp(0.0, 1.0);
                    rt.FillRoundedRectangle(&track_r.to_rounded(2.0), cache.brush(theme.track));
                    let fill_r = Rect::new(track_r.x, track_r.y, (track_w * frac).max(4.0), 4.0);
                    rt.FillRoundedRectangle(&fill_r.to_rounded(2.0), cache.brush(theme.accent));

                    let active = state.hover == Some(HitTarget::Slider(widx))
                        || state.dragging_slider == Some(widx);
                    let thumb_r = if active { 8.0 } else { 7.0 };
                    let thumb_x = track_r.x + track_w * frac;
                    let thumb_y = cr.y + cr.h * 0.5;
                    rt.FillEllipse(&D2D1_ELLIPSE { point: d2d_pt!(thumb_x, thumb_y + 1.2), radiusX: thumb_r, radiusY: thumb_r }, cache.brush(GlassColor::rgba(0, 0, 0, 0.28)));
                    rt.FillEllipse(&D2D1_ELLIPSE { point: d2d_pt!(thumb_x, thumb_y), radiusX: thumb_r, radiusY: thumb_r }, cache.brush(white_c));
                    rt.DrawEllipse(&D2D1_ELLIPSE { point: d2d_pt!(thumb_x, thumb_y), radiusX: thumb_r - 0.8, radiusY: thumb_r - 0.8 }, cache.brush(theme.accent), 1.6, None);

                    let val_r = Rect::new(cr.right() - val_w, cr.y + 2.0, val_w, cr.h - 4.0);
                    rt.FillRoundedRectangle(&val_r.to_rounded(6.0), cache.brush(theme.bg_surface));
                    rt.DrawRoundedRectangle(&val_r.inset(0.5, 0.5).to_rounded(5.5), cache.brush(theme.card_border), 0.85, None);
                    let vtxt = format!("{}{}", value.round() as i32, unit);
                    cache.draw_tabular_text(rt, dwrite, fonts, &vtxt, &fonts.mono_center, val_r, theme.text_ink);
                }
                WidgetKind::Dropdown { options, selected, .. } => {
                    let is_open = state.open_dropdown.as_ref().is_some_and(|d| d.widget_idx == widx);
                    let is_hov = state.hover == Some(HitTarget::Dropdown(widx));
                    if is_open {
                        rt.FillRoundedRectangle(&cr.inset(-3.0, -3.0).to_rounded(11.0), cache.brush(theme.accent_soft));
                    }
                    rt.FillRoundedRectangle(&cr.to_rounded(8.0), cache.brush(theme.bg_surface));
                    let bd_col = if is_open {
                        theme.accent
                    } else if is_hov {
                        theme.card_border_strong
                    } else {
                        theme.card_border
                    };
                    rt.DrawRoundedRectangle(&cr.inset(0.5, 0.5).to_rounded(7.5), cache.brush(bd_col), 1.0, None);
                    let sel_txt = options.get(*selected).map(String::as_str).unwrap_or("");
                    let txt_r = Rect::new(cr.x + 11.0, cr.y, cr.w - 30.0, cr.h);
                    cache.draw_text(rt, sel_txt, &fonts.body_med, txt_r, theme.text_ink);
                    draw_chevron_down(rt, cache.round_stroke.as_ref(), cr.right() - 13.0, cr.y + cr.h * 0.5, 9.0, cache.brush(theme.text_subtle));
                }
                WidgetKind::TextInput { id, value, placeholder, mono, masked, .. } => {
                    let live_val = state.draft_override(*id).unwrap_or(value.as_str());
                    let is_focused = state.focused_input == Some(*id);
                    draw_text_input_box(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        cr,
                        live_val,
                        placeholder,
                        *mono,
                        *masked,
                        is_focused,
                        is_focused && state.input_select_all,
                        state.hover == Some(HitTarget::TextInput(*id)),
                        state.caret_pos,
                        state.caret_visible,
                    );
                }
                WidgetKind::PathInput { id, value, placeholder, target } => {
                    let (input_r, browse_r, open_r) = path_input_rects(cr);
                    let live_val = state.draft_override(*id).unwrap_or(value.as_str());
                    let is_focused = state.focused_input == Some(*id);
                    draw_text_input_box(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        input_r,
                        live_val,
                        placeholder,
                        true,
                        false,
                        is_focused,
                        is_focused && state.input_select_all,
                        state.hover == Some(HitTarget::TextInput(*id)),
                        state.caret_pos,
                        state.caret_visible,
                    );
                    draw_button(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        browse_r,
                        "浏览...",
                        BtnVariant::Secondary,
                        state.hover == Some(HitTarget::PathBrowse(*target)),
                        state.pressed == Some(HitTarget::PathBrowse(*target)),
                        false,
                        scale,
                    );
                    draw_button(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        open_r,
                        "打开",
                        BtnVariant::Secondary,
                        state.hover == Some(HitTarget::PathOpen(*target)),
                        state.pressed == Some(HitTarget::PathOpen(*target)),
                        false,
                        scale,
                    );
                }
                WidgetKind::ColorSwatch { target, color, include_alpha, allow_reset_accent, is_following_accent } => {
                    let pill_w = 138.0;
                    let pill_r = Rect::new(cr.right() - pill_w, cr.y, pill_w, cr.h);
                    let hov = state.hover == Some(HitTarget::ColorSwatch(*target));
                    if *allow_reset_accent && !*is_following_accent {
                        let rst_r = Rect::new(cr.x, cr.y, 72.0, cr.h);
                        draw_button(
                            rt,
                            cache,
                            fonts,
                            &theme,
                            rst_r,
                            "跟随主题",
                            BtnVariant::Secondary,
                            state.hover == Some(HitTarget::ColorResetFollowAccent),
                            state.pressed == Some(HitTarget::ColorResetFollowAccent),
                            false,
                            scale,
                        );
                    }
                    rt.FillRoundedRectangle(&pill_r.to_rounded(8.0), cache.brush(theme.bg_surface));
                    rt.DrawRoundedRectangle(&pill_r.inset(0.5, 0.5).to_rounded(7.5), cache.brush(if hov { theme.accent } else { theme.card_border }), 1.0, None);
                    let chip = Rect::new(pill_r.x + 5.0, pill_r.y + 4.0, 24.0, 24.0);
                    if *include_alpha {
                        rt.FillRoundedRectangle(&chip.to_rounded(6.0), cache.brush(GlassColor::rgb(200, 204, 212)));
                        let c2 = cache.brush(GlassColor::rgb(130, 136, 146));
                        rt.FillRectangle(&Rect::new(chip.x + 12.0, chip.y, 12.0, 12.0).to_d2d(), c2);
                        rt.FillRectangle(&Rect::new(chip.x, chip.y + 12.0, 12.0, 12.0).to_d2d(), c2);
                    }
                    rt.FillRoundedRectangle(&chip.to_rounded(6.0), cache.brush(GlassColor::from_rgba(*color)));
                    rt.DrawRoundedRectangle(&chip.inset(0.5, 0.5).to_rounded(5.5), cache.brush(GlassColor::rgba(255, 255, 255, 0.28)), 0.9, None);
                    let hex_lbl = if *is_following_accent {
                        "跟随主题".to_string()
                    } else {
                        format_rgba_hex(*color, *include_alpha)
                    };
                    cache.draw_text(rt, &hex_lbl, &fonts.mono_med, Rect::new(chip.right() + 9.0, pill_r.y, pill_r.w - 38.0, pill_r.h), theme.text_ink);
                }

                WidgetKind::ButtonRow { buttons } => {
                    for (lbl, var, act, rect) in buttons {
                        let br = rect.offset_y(scroll_off);
                        draw_button(
                            rt,
                            cache,
                            fonts,
                            &theme,
                            br,
                            lbl,
                            *var,
                            state.hover == Some(HitTarget::ActionBtn(*act)),
                            state.pressed == Some(HitTarget::ActionBtn(*act)),
                            false,
                            scale,
                        );
                    }
                }
                WidgetKind::StatusBanner { text, text_rect, tone, action_btn } => {
                    let (sem_col, bg_alpha) = match tone {
                        StatusTone::Neutral => (theme.text_muted, 0.06),
                        StatusTone::Accent => (theme.accent, 0.12),
                        StatusTone::Ok => (theme.status_ok, 0.13),
                        StatusTone::Warn => (theme.status_warn, 0.14),
                        StatusTone::Danger => (theme.status_danger, 0.14),
                    };
                    rt.FillRoundedRectangle(&cr.to_rounded(10.0), cache.brush(sem_col.with_alpha(bg_alpha)));
                    rt.DrawRoundedRectangle(&cr.inset(0.5, 0.5).to_rounded(9.5), cache.brush(sem_col.with_alpha(0.28)), 0.9, None);
                    let txt_r = text_rect.offset_y(scroll_off);
                    rt.FillEllipse(&D2D1_ELLIPSE { point: d2d_pt!(cr.x + 14.0, txt_r.y + txt_r.h * 0.5), radiusX: 3.5, radiusY: 3.5 }, cache.brush(sem_col));
                    if let Some((blbl, bvar, bact, rect)) = action_btn {
                        let br = rect.offset_y(scroll_off);
                        draw_button(
                            rt,
                            cache,
                            fonts,
                            &theme,
                            br,
                            blbl,
                            *bvar,
                            state.hover == Some(HitTarget::ActionBtn(*bact)),
                            state.pressed == Some(HitTarget::ActionBtn(*bact)),
                            matches!(*bvar, BtnVariant::PrimaryGlass | BtnVariant::PrimarySolid),
                            scale,
                        );
                    }
                    let fg_col = if *tone == StatusTone::Neutral { theme.text_muted } else { theme.text_ink };
                    cache.draw_text(rt, text, &fonts.desc, txt_r, fg_col);
                }
                WidgetKind::SelectableList { list_id, items, row_h } => {
                    rt.FillRoundedRectangle(&cr.to_rounded(10.0), cache.brush(theme.sub_tile));
                    rt.DrawRoundedRectangle(&cr.inset(0.5, 0.5).to_rounded(9.5), cache.brush(theme.card_border), 0.9, None);
                    for (ri, item) in items.iter().enumerate() {
                        let ir = Rect::new(cr.x + 4.0, cr.y + 4.0 + ri as f32 * *row_h, cr.w - 8.0, *row_h - 2.0);
                        if ir.bottom() < vp.y - 4.0 || ir.y > vp.bottom() + 4.0 {
                            continue;
                        }
                        let row = (*list_id, item.index);
                        let recording = state.recording_hotkey == Some(row);
                        let hovered = state.hover == Some(HitTarget::ListRow(row.0, row.1));
                        let error = state.shortcut_error.as_deref().filter(|_| recording);
                        let accent = if error.is_some() { theme.status_danger } else { theme.accent };
                        if recording {
                            rt.FillRoundedRectangle(&ir.to_rounded(7.0), cache.brush(accent.with_alpha(0.10)));
                            rt.DrawRoundedRectangle(&ir.inset(0.7, 0.7).to_rounded(6.3), cache.brush(accent), 1.3, None);
                        } else if hovered {
                            rt.FillRoundedRectangle(&ir.to_rounded(7.0), cache.brush(theme.sidebar_hover_bg));
                        }
                        let (reset, clear) = shortcut_editor::row_controls(ir);
                        let stacked = ir.h >= 60.0;
                        let end = if recording { ir.right() - 12.0 } else { reset.x - 6.0 };
                        let title_w = if stacked { end - ir.x } else { (ir.w * 0.42).min(240.0) };
                        let title_r = Rect::new(ir.x + 12.0, ir.y, title_w - 12.0, if stacked { 30.0 } else { ir.h });
                        cache.draw_text(rt, &item.title, if recording { &fonts.row_title_bold } else { &fonts.body_med },
                            title_r, if recording || hovered { accent } else { theme.text_ink });
                        let key_r = if stacked {
                            Rect::new(title_r.x, title_r.bottom(), title_r.w, 28.0)
                        } else {
                            Rect::new(title_r.right() + 4.0, ir.y, end - title_r.right() - 4.0, ir.h)
                        };
                        if recording {
                            cache.draw_text(rt, error.unwrap_or("请按下新快捷键    ·    Esc 取消"), &fonts.small_center, key_r, accent);
                            continue;
                        }
                        draw_kbd_chord(rt, cache, fonts, &theme, key_r, &item.badge, !stacked, item.is_conflict, scale);
                        let result = state.shortcut_result.filter(|(target, _)| *target == row);
                        let indicator = match result {
                            Some((_, ShortcutSave::Saved)) => Some(("已保存", theme.status_ok)),
                            Some((_, ShortcutSave::PendingAction)) => Some(("待应用", theme.accent)),
                            None if item.is_custom => Some(("JS", theme.text_subtle)),
                            _ => None,
                        };
                        if let Some((text, color)) = indicator {
                            let badge = Rect::new(title_r.right() - 46.0, title_r.y, 46.0, title_r.h);
                            if (item.title.chars().count() as f32 * 14.0) < title_r.w - 42.0 {
                                cache.draw_text(rt, text, &fonts.small_center, badge, color);
                            }
                        }
                        if item.can_reset {
                            let active = state.hover == Some(HitTarget::ResetShortcut(row.0, row.1));
                            cache.draw_text(rt, "恢复", &fonts.small_center, reset, if active { theme.accent } else { theme.text_muted });
                        }
                        if !item.badge.is_empty() {
                            let active = state.hover == Some(HitTarget::ClearShortcut(row.0, row.1));
                            cache.draw_text(rt, "清除", &fonts.small_center, clear, if active { theme.status_danger } else { theme.text_subtle });
                        }
                    }
                }
                WidgetKind::CodeBox { id, text, read_only } => {
                    let focused = id.is_some() && state.focused_input == *id;
                    let live_text = id
                        .and_then(|iid| state.draft_override(iid))
                        .unwrap_or(text.as_str());
                    if focused {
                        rt.FillRoundedRectangle(&cr.inset(-3.0, -3.0).to_rounded(12.0), cache.brush(theme.accent_soft));
                    }
                    rt.FillRoundedRectangle(&cr.to_rounded(10.0), cache.brush(theme.bg_surface));
                    let bd_col = if focused { theme.accent } else { theme.card_border };
                    rt.DrawRoundedRectangle(&cr.inset(0.5, 0.5).to_rounded(9.5), cache.brush(bd_col), 1.0, None);
                    let inner = cr.inset(12.0, 10.0);
                    if focused && state.input_select_all && !live_text.is_empty() {
                        rt.FillRoundedRectangle(&inner.to_rounded(5.0), cache.brush(theme.accent_soft));
                    }
                    if focused && !*read_only && !state.input_select_all && state.caret_visible {
                        let display = insert_caret_marker(live_text, state.caret_pos);
                        cache.draw_text(rt, &display, &fonts.mono, inner, theme.text_ink);
                    } else {
                        cache.draw_text(rt, live_text, &fonts.mono, inner, theme.text_ink);
                    }
                }
                WidgetKind::ToggleChips { chips } => {
                    let mut cx = cr.x;
                    let mut cy = cr.y;
                    for (ci, chip) in chips.iter().enumerate() {
                        let cw = chip_width(chip.label);
                        if cx > cr.x && cx + cw > cr.right() + 1.0 {
                            cx = cr.x;
                            cy += 38.0;
                        }
                        let ch_r = Rect::new(cx, cy, cw, 30.0);
                        let is_hov = state.hover == Some(HitTarget::ToggleChip(widx, ci));
                        let bg = if chip.checked {
                            theme.accent_soft
                        } else if is_hov {
                            theme.card_bg
                        } else {
                            theme.panel_alt
                        };
                        let bd = if chip.checked {
                            theme.accent.with_alpha(0.55)
                        } else if is_hov {
                            theme.card_border_strong
                        } else {
                            theme.card_border
                        };
                        rt.FillRoundedRectangle(&ch_r.to_rounded(15.0), cache.brush(bg));
                        rt.DrawRoundedRectangle(&ch_r.inset(0.5, 0.5).to_rounded(14.5), cache.brush(bd), 1.0, None);
                        let dot_r = Rect::new(ch_r.x + 8.0, ch_r.y + 8.0, 14.0, 14.0);
                        if chip.checked {
                            rt.FillEllipse(&D2D1_ELLIPSE { point: d2d_pt!(dot_r.x + 7.0, dot_r.y + 7.0), radiusX: 7.0, radiusY: 7.0 }, cache.brush(theme.accent));
                            draw_checkmark(rt, cache.round_stroke.as_ref(), dot_r.inset(2.5, 2.5), cache.brush_alt(white_c), 1.4);
                        } else {
                            rt.DrawEllipse(&D2D1_ELLIPSE { point: d2d_pt!(dot_r.x + 7.0, dot_r.y + 7.0), radiusX: 6.5, radiusY: 6.5 }, cache.brush(theme.text_subtle), 1.1, None);
                        }
                        let txt_r = Rect::new(dot_r.right() + 6.0, ch_r.y, ch_r.w - 30.0, ch_r.h);
                        cache.draw_text(rt, chip.label, &fonts.small_med, txt_r, if chip.checked { theme.text_ink } else { theme.text_muted });
                        cx += cw + 8.0;
                    }
                }
                WidgetKind::KpiGrid { tiles } => {
                    for (tile, cell) in tiles {
                        let tr = cell.offset_y(scroll_off);
                        rt.FillRoundedRectangle(&tr.to_rounded(12.0), cache.brush(theme.sub_tile));
                        rt.DrawRoundedRectangle(&tr.inset(0.5, 0.5).to_rounded(11.5), cache.brush(theme.card_border), 0.9, None);
                        draw_glass_specular_top(rt, cache, tr, 10.0, GlassColor::rgba(255, 255, 255, if theme.is_dark { 0.10 } else { 0.80 }), scale);
                        let tone_col = match tile.accent_tone {
                            StatusTone::Ok => theme.status_ok,
                            StatusTone::Accent => theme.accent,
                            StatusTone::Warn => theme.status_warn,
                            StatusTone::Danger => theme.status_danger,
                            StatusTone::Neutral => theme.text_ink,
                        };
                        cache.draw_text(rt, tile.label, &fonts.desc, Rect::new(tr.x + 14.0, tr.y + 10.0, tr.w - 28.0, 18.0), theme.text_subtle);
                        let full_val = format!("{} {}", tile.value, tile.unit);
                        cache.draw_tabular_text(rt, dwrite, fonts, &full_val, &fonts.kpi_num, Rect::new(tr.x + 14.0, tr.y + 32.0, tr.w - 28.0, 34.0), tone_col);
                    }
                }
                WidgetKind::InfoText { text, mono } => {
                    let fmt = if *mono { &fonts.mono } else { &fonts.body };
                    cache.draw_text(rt, text, fmt, cr, theme.text_muted);
                }
                WidgetKind::ToolbarPreviewStrip => {
                    draw_toolbar_live_preview_strip(
                        rt,
                        cache,
                        dwrite,
                        fonts,
                        &theme,
                        cr,
                        &state.config.screenshot.toolbar_modules,
                        scale,
                    );
                }
                WidgetKind::ToolbarIconSizeSlider { value } => {
                    let min = ToolbarModulesConfig::MIN_ICON_SIZE_PX as f32;
                    let max = ToolbarModulesConfig::MAX_ICON_SIZE_PX as f32;
                    let cur_px = value.round().clamp(min, max) as u8;
                    let cell_px = cur_px + 16;

                    // Top-right tabular readout pill (`22 px · 按钮 38×38`)
                    let pill_w = 150.0;
                    let pill_r = Rect::new(rr.right() - CARD_PAD_X - pill_w, rr.y + 10.0, pill_w, 24.0);
                    rt.FillRoundedRectangle(&pill_r.to_rounded(7.0), cache.brush(theme.bg_surface));
                    rt.DrawRoundedRectangle(&pill_r.inset(0.5, 0.5).to_rounded(6.5), cache.brush(theme.card_border_strong), 0.9, None);
                    let readout = format!("{cur_px} px · 按钮 {cell_px}×{cell_px}");
                    cache.draw_tabular_text(rt, dwrite, fonts, &readout, &fonts.mono_center, pill_r, theme.accent);

                    // Bottom-left tactile slider track + quick preset ticks + bottom-right chips
                    let (track_area, chips) = toolbar_icon_slider_geometry(cr);
                    let track_y = track_area.y + track_area.h * 0.5 - 2.5;
                    let track_r = Rect::new(track_area.x, track_y, track_area.w, 5.0);
                    let frac = ((*value - min) / (max - min).max(1.0)).clamp(0.0, 1.0);
                    rt.FillRoundedRectangle(&track_r.to_rounded(2.5), cache.brush(theme.track));
                    let fill_r = Rect::new(track_r.x, track_r.y, (track_r.w * frac).max(5.0), 5.0);
                    rt.FillRoundedRectangle(&fill_r.to_rounded(2.5), cache.brush(theme.accent));

                    // Subtle tick marks for quick presets (18 / 22 / 26 / 32)
                    for &(tpx, _) in &TOOLBAR_ICON_QUICK_CHIPS {
                        let tf = ((tpx as f32 - min) / (max - min)).clamp(0.0, 1.0);
                        let tx = track_r.x + track_r.w * tf;
                        rt.FillEllipse(
                            &D2D1_ELLIPSE { point: d2d_pt!(tx, track_r.bottom() + 6.0), radiusX: 1.3, radiusY: 1.3 },
                            cache.brush(if cur_px == tpx { theme.accent } else { theme.text_subtle.with_alpha(0.45) }),
                        );
                    }

                    let active = state.hover == Some(HitTarget::Slider(widx))
                        || state.dragging_slider == Some(widx);
                    let thumb_r = if active { 8.5 } else { 7.5 };
                    let thumb_x = track_r.x + track_r.w * frac;
                    let thumb_y = track_area.y + track_area.h * 0.5;
                    rt.FillEllipse(&D2D1_ELLIPSE { point: d2d_pt!(thumb_x, thumb_y + 1.3), radiusX: thumb_r, radiusY: thumb_r }, cache.brush(GlassColor::rgba(0, 0, 0, 0.30)));
                    rt.FillEllipse(&D2D1_ELLIPSE { point: d2d_pt!(thumb_x, thumb_y), radiusX: thumb_r, radiusY: thumb_r }, cache.brush(white_c));
                    rt.DrawEllipse(&D2D1_ELLIPSE { point: d2d_pt!(thumb_x, thumb_y), radiusX: thumb_r - 0.8, radiusY: thumb_r - 0.8 }, cache.brush(theme.accent), 1.8, None);

                    // Quick preset chips (`小 18` / `中 22` / `大 26` / `特大 32`)
                    for (chip_px, chip_lbl, chip_r) in chips {
                        let is_sel = cur_px == chip_px;
                        let is_hov = state.hover == Some(HitTarget::ToolbarSizeChip(widx, chip_px));
                        let bg = if is_sel {
                            theme.accent_soft
                        } else if is_hov {
                            theme.card_bg
                        } else {
                            theme.panel_alt
                        };
                        let bd = if is_sel {
                            theme.accent.with_alpha(0.65)
                        } else if is_hov {
                            theme.card_border_strong
                        } else {
                            theme.card_border
                        };
                        rt.FillRoundedRectangle(&chip_r.to_rounded(13.0), cache.brush(bg));
                        rt.DrawRoundedRectangle(&chip_r.inset(0.5, 0.5).to_rounded(12.5), cache.brush(bd), 0.95, None);
                        let fg = if is_sel {
                            theme.accent
                        } else if is_hov {
                            theme.text_ink
                        } else {
                            theme.text_muted
                        };
                        cache.draw_text(rt, chip_lbl, &fonts.small_center, chip_r, fg);
                    }
                }
                WidgetKind::ModuleGroupHeader { title, visible_count, total_count } => {
                    let band = rr.inset(1.0, 0.5);
                    let band_bg = if theme.is_dark {
                        GlassColor::rgba(255, 255, 255, 0.036)
                    } else {
                        theme.panel_alt.with_alpha(0.72)
                    };
                    rt.FillRectangle(&band.to_d2d(), cache.brush(band_bg));
                    let bar = Rect::new(rr.x + CARD_PAD_X, rr.y + (rr.h - 12.0) * 0.5, 3.0, 12.0);
                    rt.FillRoundedRectangle(&bar.to_rounded(1.5), cache.brush(theme.accent));
                    cache.draw_text(
                        rt,
                        title,
                        &fonts.small_med,
                        Rect::new(bar.right() + 8.0, rr.y, 180.0, rr.h),
                        theme.text_ink,
                    );
                    let cnt_txt = format!("主栏 {visible_count} / {total_count}");
                    let cnt_r = Rect::new(rr.right() - CARD_PAD_X - 88.0, rr.y + 5.0, 88.0, rr.h - 10.0);
                    rt.FillRoundedRectangle(&cnt_r.to_rounded(10.0), cache.brush(theme.panel_alt));
                    rt.DrawRoundedRectangle(&cnt_r.inset(0.5, 0.5).to_rounded(9.5), cache.brush(theme.card_border), 0.8, None);
                    cache.draw_text(rt, &cnt_txt, &fonts.pill, cnt_r, theme.text_subtle);
                }
                WidgetKind::ToolbarModuleRow { id, visibility, can_move_up, can_move_down } => {
                    let (badge, name_r, kbd_r, seg_track, segs, up_btn, down_btn) =
                        toolbar_module_row_geometry(rr);
                    let row_hov = matches!(
                        state.hover,
                        Some(HitTarget::ToolbarModuleVis(mid, _)) | Some(HitTarget::ToolbarModuleMove(mid, _))
                            if mid == *id
                    );
                    if row_hov {
                        rt.FillRectangle(&rr.inset(1.0, 0.5).to_d2d(), cache.brush(theme.row_hover));
                    }

                    // Crisp vector icon badge
                    let (badge_bg, badge_bd, glyph_col, name_col) = match visibility {
                        ToolbarModuleVisibility::Visible if *id == ToolbarModuleId::Close => (
                            GlassColor::rgba(0xFF, 0x56, 0x4E, if theme.is_dark { 0.16 } else { 0.12 }),
                            GlassColor::rgba(0xFF, 0x56, 0x4E, 0.42),
                            if theme.is_dark {
                                GlassColor::rgb(0xFF, 0x56, 0x4E)
                            } else {
                                GlassColor::rgb(0xD1, 0x24, 0x2F)
                            },
                            theme.text_ink,
                        ),
                        ToolbarModuleVisibility::Visible => (
                            theme.accent_soft,
                            theme.accent.with_alpha(0.38),
                            theme.accent,
                            theme.text_ink,
                        ),
                        ToolbarModuleVisibility::InMoreMenu => (
                            theme.panel_alt,
                            theme.card_border,
                            theme.text_muted,
                            theme.text_muted,
                        ),
                        ToolbarModuleVisibility::Hidden => (
                            theme.panel_alt.with_alpha(theme.panel_alt.a * 0.55),
                            theme.card_border.with_alpha(theme.card_border.a * 0.65),
                            theme.text_subtle,
                            theme.text_subtle,
                        ),
                    };
                    rt.FillRoundedRectangle(&badge.to_rounded(7.0), cache.brush(badge_bg));
                    rt.DrawRoundedRectangle(&badge.inset(0.5, 0.5).to_rounded(6.5), cache.brush(badge_bd), 0.9, None);
                    draw_toolbar_module_vector_icon(
                        rt,
                        cache.round_stroke.as_ref(),
                        badge.inset(5.0, 5.0),
                        *id,
                        cache.brush(glyph_col),
                        1.45,
                    );

                    // Chinese module name
                    let name_fmt = if *visibility == ToolbarModuleVisibility::Visible {
                        &fonts.row_title_bold
                    } else {
                        &fonts.body_med
                    };
                    cache.draw_text(rt, id.display_name_zh(), name_fmt, name_r, name_col);

                    // Aligned `<kbd>` hotkey badge
                    let hk = id.hotkey_hint();
                    if !hk.is_empty() && kbd_r.w >= 44.0 {
                        draw_kbd_chord(rt, cache, fonts, &theme, kbd_r, hk, false, false, scale);
                    }

                    // 3-state Segmented Pill (`主栏` | `更多` | `隐藏`)
                    rt.FillRoundedRectangle(&seg_track.to_rounded(8.0), cache.brush(theme.seg_bg));
                    let sel_i = match visibility {
                        ToolbarModuleVisibility::Visible => 0usize,
                        ToolbarModuleVisibility::InMoreMenu => 1usize,
                        ToolbarModuleVisibility::Hidden => 2usize,
                    };
                    let seg_labels = ["主栏", "更多", "隐藏"];
                    for (si, sr) in segs.iter().enumerate() {
                        let is_sel = si == sel_i;
                        let is_hov = state.hover == Some(HitTarget::ToolbarModuleVis(*id, si as u8));
                        if is_sel {
                            draw_soft_shadow(rt, cache, *sr, 6.0, 1.2, 0.9, theme.seg_active_shadow);
                            if si == 0 {
                                // Opaque glass base prevents shadow bleed-through, then crisp accent tint.
                                let base_bg = if theme.is_dark { theme.card_bg } else { theme.seg_active_bg };
                                rt.FillRoundedRectangle(&sr.to_rounded(6.0), cache.brush(base_bg));
                                rt.FillRoundedRectangle(
                                    &sr.to_rounded(6.0),
                                    cache.brush(theme.accent.with_alpha(if theme.is_dark { 0.22 } else { 0.12 })),
                                );
                                rt.DrawRoundedRectangle(&sr.inset(0.5, 0.5).to_rounded(5.5), cache.brush(theme.accent.with_alpha(0.55)), 0.9, None);
                            } else {
                                rt.FillRoundedRectangle(&sr.to_rounded(6.0), cache.brush(theme.seg_active_bg));
                                draw_glass_specular_top(rt, cache, *sr, 5.0, theme.seg_active_top_hl, scale);
                            }
                        } else if is_hov {
                            rt.FillRoundedRectangle(&sr.to_rounded(6.0), cache.brush(theme.sidebar_hover_bg));
                        }
                        let fg = if is_sel && si == 0 {
                            theme.accent
                        } else if is_sel || is_hov {
                            theme.text_ink
                        } else {
                            theme.text_subtle
                        };
                        cache.draw_text(rt, seg_labels[si], &fonts.small_center, *sr, fg);
                    }

                    // Compact `↑` / `↓` reorder buttons
                    let st_ref = cache.round_stroke.as_ref();
                    for (btn_r, delta, enabled) in [(up_btn, -1i8, *can_move_up), (down_btn, 1i8, *can_move_down)] {
                        let is_hov = enabled && state.hover == Some(HitTarget::ToolbarModuleMove(*id, delta));
                        let bg = if !enabled {
                            theme.panel_alt.with_alpha(theme.panel_alt.a * 0.45)
                        } else if is_hov {
                            theme.card_bg
                        } else {
                            theme.panel_alt
                        };
                        let bd = if !enabled {
                            theme.card_border.with_alpha(theme.card_border.a * 0.55)
                        } else if is_hov {
                            theme.card_border_strong
                        } else {
                            theme.card_border
                        };
                        rt.FillRoundedRectangle(&btn_r.to_rounded(6.0), cache.brush(bg));
                        rt.DrawRoundedRectangle(&btn_r.inset(0.5, 0.5).to_rounded(5.5), cache.brush(bd), 0.85, None);
                        let fg = if !enabled {
                            theme.text_subtle.with_alpha(theme.text_subtle.a * 0.38)
                        } else if is_hov {
                            theme.text_ink
                        } else {
                            theme.text_muted
                        };
                        let cx = btn_r.x + btn_r.w * 0.5;
                        let cy = btn_r.y + btn_r.h * 0.5;
                        let b = cache.brush(fg);
                        if delta < 0 {
                            rt.DrawLine(d2d_pt!(cx, cy - 4.2), d2d_pt!(cx, cy + 4.2), b, 1.35, st_ref);
                            rt.DrawLine(d2d_pt!(cx - 3.3, cy - 0.8), d2d_pt!(cx, cy - 4.2), b, 1.35, st_ref);
                            rt.DrawLine(d2d_pt!(cx + 3.3, cy - 0.8), d2d_pt!(cx, cy - 4.2), b, 1.35, st_ref);
                        } else {
                            rt.DrawLine(d2d_pt!(cx, cy - 4.2), d2d_pt!(cx, cy + 4.2), b, 1.35, st_ref);
                            rt.DrawLine(d2d_pt!(cx - 3.3, cy + 0.8), d2d_pt!(cx, cy + 4.2), b, 1.35, st_ref);
                            rt.DrawLine(d2d_pt!(cx + 3.3, cy + 0.8), d2d_pt!(cx, cy + 4.2), b, 1.35, st_ref);
                        }
                    }
                }
            }
        }

        // Smooth 28 DIP 3-stop bottom scroll-fade scrim when more content continues below
        if state.scroll_y + vp.h < layout.content_h - 4.0 {
            let fade_h = 28.0;
            let fade_r = Rect::new(vp.x + 1.0, vp.bottom() - fade_h, vp.w - 2.0, fade_h);
            if let Some(ref fg) = cache.bottom_fade_grad {
                rt.FillRectangle(&fade_r.to_d2d(), fg);
            }
        }

        // Custom 6 DIP Overlay Pill Scrollbar
        if let Some(thumb) = layout.scrollbar_thumb {
            let active = state.hover == Some(HitTarget::ContentScrollThumb)
                || state.dragging_scrollbar.is_some();
            let col = if active { theme.scroll_thumb_hover } else { theme.scroll_thumb };
            rt.FillRoundedRectangle(&thumb.to_rounded(3.0), cache.brush(col));
        }

        rt.PopAxisAlignedClip();

        // ------------------------------------------------------------------
        // Layer 5: Sticky Frosted Bottom Action Bar (`56 DIP`)
        // ------------------------------------------------------------------
        let bb = layout.bottom_bar;
        let bb_y = snap(bb.y, scale);
        rt.DrawLine(d2d_pt!(mp.x + 1.0, bb_y), d2d_pt!(mp.right() - 1.0, bb_y), cache.brush(theme.card_border), 1.0, None);

        draw_button(
            rt,
            cache,
            fonts,
            &theme,
            layout.btn_restore_page,
            "恢复本页默认",
            BtnVariant::Secondary,
            state.hover == Some(HitTarget::BottomRestorePage),
            state.pressed == Some(HitTarget::BottomRestorePage),
            false,
            scale,
        );
        draw_button(
            rt,
            cache,
            fonts,
            &theme,
            layout.btn_restore_all,
            "恢复所有默认",
            BtnVariant::DangerSoft,
            state.hover == Some(HitTarget::BottomRestoreAll),
            state.pressed == Some(HitTarget::BottomRestoreAll),
            false,
            scale,
        );
        draw_button(
            rt,
            cache,
            fonts,
            &theme,
            layout.btn_cancel,
            "取消",
            BtnVariant::Secondary,
            state.hover == Some(HitTarget::BottomCancel),
            state.pressed == Some(HitTarget::BottomCancel),
            false,
            scale,
        );
        draw_button(
            rt,
            cache,
            fonts,
            &theme,
            layout.btn_apply,
            "应用",
            BtnVariant::AccentSoft,
            state.hover == Some(HitTarget::BottomApply),
            state.pressed == Some(HitTarget::BottomApply),
            false,
            scale,
        );
        draw_button(
            rt,
            cache,
            fonts,
            &theme,
            layout.btn_ok,
            "确定",
            BtnVariant::PrimaryGlass,
            state.hover == Some(HitTarget::BottomOk),
            state.pressed == Some(HitTarget::BottomOk),
            true,
            scale,
        );

        // ------------------------------------------------------------------
        // Layer 6: Floating Glass Dropdown Popover Menu (if open)
        // ------------------------------------------------------------------
        if let Some(ref dd) = state.open_dropdown {
            let menu_r = dd.menu_rect;
            draw_soft_shadow(rt, cache, menu_r, 10.0, 6.0, 5.0, GlassColor::rgba(0, 0, 0, if theme.is_dark { 0.50 } else { 0.16 }));
            rt.FillRoundedRectangle(&menu_r.to_rounded(10.0), cache.brush(theme.popover_bg));
            rt.DrawRoundedRectangle(&menu_r.inset(0.5, 0.5).to_rounded(9.5), cache.brush(theme.card_border_strong), 1.0, None);
            draw_glass_specular_top(rt, cache, menu_r, 9.0, theme.card_top_hl, scale);

            for vis_i in 0..dd.visible_rows {
                let opt_idx = dd.scroll_idx + vis_i;
                let Some(opt) = dd.options.get(opt_idx) else { break };
                let item_r = Rect::new(menu_r.x + 5.0, menu_r.y + 5.0 + vis_i as f32 * 30.0, menu_r.w - 10.0, 28.0);
                let is_sel = opt_idx == dd.selected;
                let is_hov = state.hover == Some(HitTarget::DropdownMenuItem(opt_idx));
                if is_sel {
                    rt.FillRoundedRectangle(&item_r.to_rounded(6.0), cache.brush(theme.accent_soft));
                } else if is_hov {
                    rt.FillRoundedRectangle(&item_r.to_rounded(6.0), cache.brush(theme.sidebar_hover_bg));
                }
                let tr = Rect::new(item_r.x + 10.0, item_r.y, item_r.w - 30.0, item_r.h);
                cache.draw_text(rt, opt, if is_sel { &fonts.row_title_bold } else { &fonts.body_med }, tr, if is_sel { theme.accent } else { theme.text_ink });
                if is_sel {
                    draw_checkmark(rt, cache.round_stroke.as_ref(), Rect::new(item_r.right() - 22.0, item_r.y + 7.0, 14.0, 14.0), cache.brush(theme.accent), 1.6);
                }
            }
        }

        // ------------------------------------------------------------------
        // Layer 7: Floating WinDeck Toast Notification (bottom-right)
        // ------------------------------------------------------------------
        if let Some(ref toast) = state.toast {
            if Instant::now() < toast.expires_at {
                let tw = 340.0f32.min(mp.w - 40.0);
                let th = 42.0;
                let tr = Rect::new(mp.right() - 20.0 - tw, bb.y - th - 12.0, tw, th);
                let sem = match toast.tone {
                    StatusTone::Ok => theme.status_ok,
                    StatusTone::Warn => theme.status_warn,
                    StatusTone::Danger => theme.status_danger,
                    StatusTone::Accent | StatusTone::Neutral => theme.accent,
                };
                draw_soft_shadow(rt, cache, tr, 12.0, 5.0, 4.0, GlassColor::rgba(0, 0, 0, if theme.is_dark { 0.48 } else { 0.15 }));
                rt.FillRoundedRectangle(&tr.to_rounded(12.0), cache.brush(theme.popover_bg));
                rt.DrawRoundedRectangle(&tr.inset(0.5, 0.5).to_rounded(11.5), cache.brush(sem.with_alpha(0.45)), 1.0, None);
                let stripe = Rect::new(tr.x + 1.0, tr.y + 6.0, 4.0, tr.h - 12.0);
                rt.FillRoundedRectangle(&stripe.to_rounded(2.0), cache.brush(sem));
                let msg_r = Rect::new(tr.x + 16.0, tr.y, tr.w - 28.0, tr.h);
                cache.draw_text(rt, &toast.message, &fonts.body_med, msg_r, theme.text_ink);
            }
        }

        rt.EndDraw(None, None)
            .map_err(|e| SettingsUiError::Window(format!("Direct2D EndDraw 失败: {e}")))?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text_input_box(
    rt: &ID2D1RenderTarget,
    cache: &mut D2dSettingsCache,
    fonts: &FontSet,
    theme: &GlassTheme,
    rect: Rect,
    value: &str,
    placeholder: &str,
    mono: bool,
    masked: bool,
    focused: bool,
    selected_all: bool,
    hovered: bool,
    caret_pos: usize,
    caret_visible: bool,
) {
    unsafe {
        if focused {
            rt.FillRoundedRectangle(&rect.inset(-3.0, -3.0).to_rounded(11.0), cache.brush(theme.accent_soft));
        }
        rt.FillRoundedRectangle(&rect.to_rounded(8.0), cache.brush(theme.bg_surface));
        let bd_col = if focused {
            theme.accent
        } else if hovered {
            theme.card_border_strong
        } else {
            theme.card_border
        };
        rt.DrawRoundedRectangle(&rect.inset(0.5, 0.5).to_rounded(7.5), cache.brush(bd_col), 1.0, None);
        let inner = Rect::new(rect.x + 10.0, rect.y, (rect.w - 20.0).max(12.0), rect.h);
        let fmt = if mono { &fonts.mono_med } else { &fonts.body_med };
        if value.is_empty() && !focused {
            cache.draw_text(rt, placeholder, fmt, inner, theme.text_subtle);
        } else {
            if focused && selected_all && !value.is_empty() {
                rt.FillRoundedRectangle(&inner.inset(0.0, 5.0).to_rounded(4.0), cache.brush(theme.accent_soft));
            }
            if masked && !focused && !value.is_empty() {
                let shown = "•".repeat(value.chars().count().min(20));
                cache.draw_text(rt, &shown, fmt, inner, theme.text_ink);
            } else if focused && !selected_all && caret_visible {
                let shown = insert_caret_marker(value, caret_pos);
                cache.draw_text(rt, &shown, fmt, inner, theme.text_ink);
            } else {
                cache.draw_text(rt, value, fmt, inner, theme.text_ink);
            }
        }
    }
}

fn insert_caret_marker(s: &str, char_idx: usize) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    let total = s.chars().count();
    let clamped = char_idx.min(total);
    for (i, ch) in s.chars().enumerate() {
        if i == clamped {
            out.push('|');
        }
        out.push(ch);
    }
    if clamped == total {
        out.push('|');
    }
    out
}

// Keep whole options on the side of the anchor with room, clear of the caption and footer.
fn dropdown_menu(anchor: Rect, viewport: Rect, count: usize, width: f32) -> (Rect, usize) {
    let above = anchor.y - viewport.y - 4.0;
    let below = viewport.bottom() - anchor.bottom() - 4.0;
    let capacity = ((above.max(below) - 10.0) / 30.0) as usize;
    let rows = count.clamp(1, 8).min(capacity.max(1));
    let height = rows as f32 * 30.0 + 10.0;
    let y = if height <= below { anchor.bottom() + 4.0 } else { anchor.y - height - 4.0 };
    let width = width.min(viewport.w);
    let x = anchor.x.min(viewport.right() - width);
    (Rect::new(x, y, width, height), rows)
}

// ============================================================================
// 5. Hit Testing, Interactive Event Dispatch & Frameless Win11 DComp Window
// ============================================================================

const TIMER_CARET_ID: usize = 701;
const TIMER_TOAST_ID: usize = 702;
const TIMER_SCROLL_ANIM_ID: usize = 703;
const CF_UNICODETEXT_ID: u32 = 13;

/// O(1) topbar interactive hit check for `WM_NCHITTEST` — avoids scanning all scrollable widgets
/// twice per mouse move across the caption bar.
fn is_caption_bar_interactive_hit(layout: &PageLayout, px: f32, py: f32) -> bool {
    layout.caption_close.contains(px, py)
        || layout.caption_max.contains(px, py)
        || layout.caption_min.contains(px, py)
        || layout.topbar_theme_segs.iter().any(|r| r.contains(px, py))
        || layout.search_clear_rect.is_some_and(|r| r.contains(px, py))
        || layout.search_rect.contains(px, py)
}

fn hit_test_layout(state: &SettingsUiState, layout: &PageLayout, px: f32, py: f32) -> Option<HitTarget> {
    // 1. Open dropdown popover captures hits first
    if let Some(ref dd) = state.open_dropdown {
        let menu_r = dd.menu_rect;
        if menu_r.contains(px, py) {
            for vis_i in 0..dd.visible_rows {
                let opt_idx = dd.scroll_idx + vis_i;
                if opt_idx >= dd.options.len() {
                    break;
                }
                let item_r = Rect::new(menu_r.x + 5.0, menu_r.y + 5.0 + vis_i as f32 * 30.0, menu_r.w - 10.0, 28.0);
                if item_r.contains(px, py) {
                    return Some(HitTarget::DropdownMenuItem(opt_idx));
                }
            }
            return None;
        }
    }

    // 2. Topbar interactive controls
    if layout.caption_close.contains(px, py) {
        return Some(HitTarget::CaptionClose);
    }
    if layout.caption_max.contains(px, py) {
        return Some(HitTarget::CaptionMaximize);
    }
    if layout.caption_min.contains(px, py) {
        return Some(HitTarget::CaptionMinimize);
    }
    for (i, r) in layout.topbar_theme_segs.iter().enumerate() {
        if r.contains(px, py) {
            return Some(HitTarget::TopbarThemeSeg(i));
        }
    }
    if let Some(clr) = layout.search_clear_rect
        && clr.contains(px, py)
    {
        return Some(HitTarget::TopbarSearchClear);
    }
    if layout.search_rect.contains(px, py) {
        return Some(HitTarget::TopbarSearch);
    }

    // 3. Sidebar nav items & footer toggle
    if layout.sidebar_nav_viewport.contains(px, py) {
        for (i, r) in layout.nav_rects.iter().enumerate() {
            if r.contains(px, py) {
                return Some(HitTarget::SidebarNav(i));
            }
        }
    }
    if layout.footer_theme_btn.contains(px, py) {
        return Some(HitTarget::SidebarFooterThemeToggle);
    }

    // 4. Bottom persistent action bar
    if layout.btn_restore_page.contains(px, py) {
        return Some(HitTarget::BottomRestorePage);
    }
    if layout.btn_restore_all.contains(px, py) {
        return Some(HitTarget::BottomRestoreAll);
    }
    if layout.btn_cancel.contains(px, py) {
        return Some(HitTarget::BottomCancel);
    }
    if layout.btn_apply.contains(px, py) {
        return Some(HitTarget::BottomApply);
    }
    if layout.btn_ok.contains(px, py) {
        return Some(HitTarget::BottomOk);
    }

    // 5. Scrollable content canvas & scrollbar
    if !layout.content_viewport.contains(px, py) {
        return None;
    }
    if let Some(thumb) = layout.scrollbar_thumb
        && thumb.inset(-4.0, -2.0).contains(px, py)
    {
        return Some(HitTarget::ContentScrollThumb);
    }
    if let Some(track) = layout.scrollbar_track
        && track.inset(-4.0, 0.0).contains(px, py)
    {
        return Some(HitTarget::ContentScrollTrack);
    }

    let scroll_off = layout.content_viewport.y - state.scroll_y;
    for (widx, w) in layout.widgets.iter().enumerate() {
        let rr = w.row_rect.offset_y(scroll_off);
        if !rr.contains(px, py) {
            continue;
        }
        let cr = w.ctrl_rect.offset_y(scroll_off);
        match &w.kind {
            WidgetKind::Toggle { .. } => {
                // Allow clicking either the toggle pill or the whole row cleanly!
                return Some(HitTarget::Toggle(widx));
            }
            WidgetKind::Segmented { options, .. } => {
                if cr.contains(px, py) && !options.is_empty() {
                    let seg_w = (cr.w - 4.0) / options.len() as f32;
                    let si = (((px - (cr.x + 2.0)) / seg_w).floor() as isize)
                        .clamp(0, options.len() as isize - 1) as usize;
                    return Some(HitTarget::Segment(widx, si));
                }
            }
            WidgetKind::ChoiceCards { cards, .. } => {
                for (ci, (_, cell)) in cards.iter().enumerate() {
                    if cell.offset_y(scroll_off).contains(px, py) {
                        return Some(HitTarget::ChoiceCard(widx, ci));
                    }
                }
            }
            WidgetKind::Slider { .. } => {
                if cr.inset(-6.0, -4.0).contains(px, py) {
                    return Some(HitTarget::Slider(widx));
                }
            }
            WidgetKind::Dropdown { .. } => {
                if cr.contains(px, py) {
                    return Some(HitTarget::Dropdown(widx));
                }
            }
            WidgetKind::TextInput { id, .. } => {
                if cr.contains(px, py) {
                    return Some(HitTarget::TextInput(*id));
                }
            }
            WidgetKind::PathInput { id, target, .. } => {
                let (input_r, browse_r, open_r) = path_input_rects(cr);
                if browse_r.contains(px, py) {
                    return Some(HitTarget::PathBrowse(*target));
                }
                if open_r.contains(px, py) {
                    return Some(HitTarget::PathOpen(*target));
                }
                if input_r.contains(px, py) {
                    return Some(HitTarget::TextInput(*id));
                }
            }
            WidgetKind::ColorSwatch { target, allow_reset_accent, is_following_accent, .. } => {
                let pill_w = 138.0;
                let pill_r = Rect::new(cr.right() - pill_w, cr.y, pill_w, cr.h);
                if *allow_reset_accent && !*is_following_accent {
                    let rst_r = Rect::new(cr.x, cr.y, 72.0, cr.h);
                    if rst_r.contains(px, py) {
                        return Some(HitTarget::ColorResetFollowAccent);
                    }
                }
                if pill_r.contains(px, py) {
                    return Some(HitTarget::ColorSwatch(*target));
                }
            }

            WidgetKind::ButtonRow { buttons } => {
                for (_, _, act, rect) in buttons {
                    if rect.offset_y(scroll_off).contains(px, py) {
                        return Some(HitTarget::ActionBtn(*act));
                    }
                }
            }
            WidgetKind::StatusBanner { action_btn, .. } => {
                if let Some((_, _, action, rect)) = action_btn
                    && rect.offset_y(scroll_off).contains(px, py)
                {
                    return Some(HitTarget::ActionBtn(*action));
                }
            }
            WidgetKind::SelectableList { list_id, items, row_h, .. } => {
                if cr.contains(px, py) {
                    let rel_y = py - (cr.y + 4.0);
                    if rel_y >= 0.0 {
                        let ri = (rel_y / *row_h) as usize;
                        if let Some(item) = items.get(ri) {
                            let row = (*list_id, item.index);
                            if state.recording_hotkey != Some(row) {
                                let ir = Rect::new(cr.x + 4.0, cr.y + 4.0 + ri as f32 * *row_h, cr.w - 8.0, *row_h - 2.0);
                                let (reset, clear) = shortcut_editor::row_controls(ir);
                                if item.can_reset && reset.contains(px, py) {
                                    return Some(HitTarget::ResetShortcut(row.0, row.1));
                                }
                                if !item.badge.is_empty() && clear.contains(px, py) {
                                    return Some(HitTarget::ClearShortcut(row.0, row.1));
                                }
                            }
                            return Some(HitTarget::ListRow(row.0, row.1));
                        }
                    }
                }
            }
            WidgetKind::CodeBox { id, read_only, .. } => {
                if !*read_only
                    && let Some(iid) = id
                    && cr.contains(px, py)
                {
                    return Some(HitTarget::TextInput(*iid));
                }
            }
            WidgetKind::ToggleChips { chips } => {
                let mut cx = cr.x;
                let mut cy = cr.y;
                for (ci, chip) in chips.iter().enumerate() {
                    let cw = chip_width(chip.label);
                    if cx > cr.x && cx + cw > cr.right() + 1.0 {
                        cx = cr.x;
                        cy += 38.0;
                    }
                    let ch_r = Rect::new(cx, cy, cw, 30.0);
                    if ch_r.contains(px, py) {
                        return Some(HitTarget::ToggleChip(widx, ci));
                    }
                    cx += cw + 8.0;
                }
            }
            WidgetKind::KpiGrid { .. }
            | WidgetKind::InfoText { .. }
            | WidgetKind::ToolbarPreviewStrip
            | WidgetKind::ModuleGroupHeader { .. } => {}
            WidgetKind::ToolbarIconSizeSlider { .. } => {
                let (track_area, chips) = toolbar_icon_slider_geometry(cr);
                for (chip_px, _, chip_r) in chips {
                    if chip_r.contains(px, py) {
                        return Some(HitTarget::ToolbarSizeChip(widx, chip_px));
                    }
                }
                if track_area.inset(-6.0, -4.0).contains(px, py) {
                    return Some(HitTarget::Slider(widx));
                }
            }
            WidgetKind::ToolbarModuleRow { id, can_move_up, can_move_down, .. } => {
                let (_, _, _, _, segs, up_btn, down_btn) = toolbar_module_row_geometry(rr);
                for (si, sr) in segs.iter().enumerate() {
                    if sr.contains(px, py) {
                        return Some(HitTarget::ToolbarModuleVis(*id, si as u8));
                    }
                }
                if *can_move_up && up_btn.contains(px, py) {
                    return Some(HitTarget::ToolbarModuleMove(*id, -1));
                }
                if *can_move_down && down_btn.contains(px, py) {
                    return Some(HitTarget::ToolbarModuleMove(*id, 1));
                }
            }
        }
    }
    None
}

// ============================================================================
// Direct3D 11 + Direct2D 1.1 + DirectComposition Live Window Renderer
// ============================================================================

/// Child-before-parent field declaration order guarantees clean COM release BEFORE DestroyWindow/CoUninitialize!
enum LiveRenderBackend {
    DComp {
        target_bitmap: Option<ID2D1Bitmap1>,
        d2d_context: ID2D1DeviceContext,
        _visual: IDCompositionVisual,
        _target: IDCompositionTarget,
        swapchain: IDXGISwapChain1,
        swapchain_flags: DXGI_SWAP_CHAIN_FLAG,
        dcomp_device: IDCompositionDevice,
        _d2d_device: ID2D1Device,
        _dxgi_device: IDXGIDevice,
        _d3d11_context: ID3D11DeviceContext,
        _d3d11_device: ID3D11Device,
    },
    HwndFallback {
        rt: ID2D1HwndRenderTarget,
    },
}

struct LiveRenderer {
    /// Cached brushes/strokes MUST drop FIRST before `backend` & factories!
    cache: Option<D2dSettingsCache>,
    fonts: FontSet,
    backend: LiveRenderBackend,
    dwrite_factory: IDWriteFactory,
    d2d1_factory: ID2D1Factory1,
    dpi: f32,
}

impl Drop for LiveRenderer {
    fn drop(&mut self) {
        self.cache = None;
        if let LiveRenderBackend::DComp { d2d_context, .. } = &self.backend {
            unsafe {
                d2d_context.SetTarget(None);
            }
        }
    }
}

impl LiveRenderer {
    fn create_factories(
        font_pref: &str,
    ) -> Result<(ID2D1Factory1, IDWriteFactory, FontSet), SettingsUiError> {
        let opts = D2D1_FACTORY_OPTIONS {
            debugLevel: D2D1_DEBUG_LEVEL_NONE,
        };
        let d2d1_factory: ID2D1Factory1 = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&opts))
        }
        .map_err(|e| SettingsUiError::Window(format!("D2D1CreateFactory 失败: {e}")))?;

        let dwrite_factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|e| SettingsUiError::Window(format!("DWriteCreateFactory 失败: {e}")))?;

        let fonts = FontSet::create(&dwrite_factory, font_pref)?;
        Ok((d2d1_factory, dwrite_factory, fonts))
    }

    fn create_dcomp(
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
        dpi: f32,
        font_pref: &str,
    ) -> Result<Self, SettingsUiError> {
        let (d2d1_factory, dwrite_factory, fonts) = Self::create_factories(font_pref)?;
        let dcomp = Self::create_dcomp_backend(&d2d1_factory, hwnd, width_px, height_px, dpi)
            .map_err(|e| SettingsUiError::Window(format!("DirectComposition 初始化失败: {e}")))?;
        let cache = match &dcomp {
            LiveRenderBackend::DComp { d2d_context, .. } => d2d_context
                .cast::<ID2D1RenderTarget>()
                .ok()
                .and_then(|rt| unsafe { D2dSettingsCache::create(&rt, &d2d1_factory) }),
            _ => None,
        };
        Ok(Self {
            cache,
            fonts,
            backend: dcomp,
            dwrite_factory,
            d2d1_factory,
            dpi,
        })
    }

    fn create_hwnd_fallback(
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
        dpi: f32,
        font_pref: &str,
    ) -> Result<Self, SettingsUiError> {
        let (d2d1_factory, dwrite_factory, fonts) = Self::create_factories(font_pref)?;
        // Graceful fallback to ID2D1HwndRenderTarget on a standard redirected HWND (opaque Liquid Glass ambient mesh)
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: width_px.max(1),
                height: height_px.max(1),
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = unsafe { d2d1_factory.CreateHwndRenderTarget(&rt_props, &hwnd_props) }
            .map_err(|e| SettingsUiError::Window(format!("CreateHwndRenderTarget 失败: {e}")))?;
        let cache = rt
            .cast::<ID2D1RenderTarget>()
            .ok()
            .and_then(|base_rt| unsafe { D2dSettingsCache::create(&base_rt, &d2d1_factory) });
        Ok(Self {
            cache,
            fonts,
            backend: LiveRenderBackend::HwndFallback { rt },
            dwrite_factory,
            d2d1_factory,
            dpi,
        })
    }

    fn create_dcomp_backend(
        d2d1_factory: &ID2D1Factory1,
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
        dpi: f32,
    ) -> Result<LiveRenderBackend, String> {
        let levels: [D3D_FEATURE_LEVEL; 4] = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut dev: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        let mut hr = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        };
        if hr.is_err() {
            hr = unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
            };
        }
        hr.map_err(|e| e.to_string())?;
        let d3d11_device = dev.ok_or_else(|| "null d3d11".to_string())?;
        let d3d11_context = ctx.ok_or_else(|| "null d3d11 ctx".to_string())?;
        let dxgi_device: IDXGIDevice = d3d11_device.cast().map_err(|e| e.to_string())?;

        let d2d_device = unsafe { d2d1_factory.CreateDevice(&dxgi_device) }.map_err(|e| e.to_string())?;
        let d2d_context = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
            .map_err(|e| e.to_string())?;
        let dcomp_device: IDCompositionDevice =
            unsafe { DCompositionCreateDevice(&dxgi_device) }.map_err(|e| e.to_string())?;

        let adapter = unsafe { dxgi_device.GetAdapter() }.map_err(|e| e.to_string())?;
        let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent() }.map_err(|e| e.to_string())?;

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width_px.max(1),
            Height: height_px.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        };
        let (swapchain, swapchain_flags) = match unsafe {
            dxgi_factory.CreateSwapChainForComposition(&d3d11_device, &desc, None)
        } {
            Ok(sc) => {
                if let Ok(sc2) = sc.cast::<IDXGISwapChain2>() {
                    unsafe {
                        let _ = sc2.SetMaximumFrameLatency(1);
                    }
                }
                (sc, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT)
            }
            Err(_) => {
                let fallback = DXGI_SWAP_CHAIN_DESC1 {
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    Flags: 0,
                    ..desc
                };
                let sc = unsafe {
                    dxgi_factory.CreateSwapChainForComposition(&d3d11_device, &fallback, None)
                }
                .map_err(|e| e.to_string())?;
                (sc, DXGI_SWAP_CHAIN_FLAG(0))
            }
        };

        let back: IDXGISurface = unsafe { swapchain.GetBuffer(0) }.map_err(|e| e.to_string())?;
        let bmp_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let target_bitmap = unsafe {
            d2d_context.CreateBitmapFromDxgiSurface(&back, Some(&bmp_props))
        }
        .map_err(|e| e.to_string())?;
        unsafe {
            d2d_context.SetTarget(&target_bitmap);
            d2d_context.SetDpi(dpi, dpi);
        }

        let target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true) }.map_err(|e| e.to_string())?;
        let visual = unsafe { dcomp_device.CreateVisual() }.map_err(|e| e.to_string())?;
        unsafe {
            visual.SetContent(&swapchain).map_err(|e| e.to_string())?;
            target.SetRoot(&visual).map_err(|e| e.to_string())?;
            dcomp_device.Commit().map_err(|e| e.to_string())?;
        }

        Ok(LiveRenderBackend::DComp {
            target_bitmap: Some(target_bitmap),
            d2d_context,
            _visual: visual,
            _target: target,
            swapchain,
            swapchain_flags,
            dcomp_device,
            _d2d_device: d2d_device,
            _dxgi_device: dxgi_device,
            _d3d11_context: d3d11_context,
            _d3d11_device: d3d11_device,
        })
    }

    fn resize(&mut self, width_px: u32, height_px: u32, dpi: f32) {
        self.dpi = dpi.max(96.0);
        if let Some(ref mut c) = self.cache {
            c.invalidate_bg();
        }
        let w = width_px.max(1);
        let h = height_px.max(1);
        match &mut self.backend {
            LiveRenderBackend::DComp {
                target_bitmap,
                d2d_context,
                swapchain,
                swapchain_flags,
                dcomp_device,
                ..
            } => unsafe {
                d2d_context.SetTarget(None);
                *target_bitmap = None;
                let _ = swapchain.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, *swapchain_flags);
                if let Ok(back) = swapchain.GetBuffer::<IDXGISurface>(0) {
                    let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: self.dpi,
                        dpiY: self.dpi,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    if let Ok(new_bmp) = d2d_context.CreateBitmapFromDxgiSurface(&back, Some(&bmp_props)) {
                        d2d_context.SetTarget(&new_bmp);
                        d2d_context.SetDpi(self.dpi, self.dpi);
                        *target_bitmap = Some(new_bmp);
                        let _ = dcomp_device.Commit();
                    }
                }
            },
            LiveRenderBackend::HwndFallback { rt } => unsafe {
                let sz = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                    width: w,
                    height: h,
                };
                let _ = rt.Resize(&sz);
                rt.SetDpi(self.dpi, self.dpi);
            },
        }
    }

    fn render(&mut self, state: &SettingsUiState, layout: &PageLayout) {
        let scale = (self.dpi / 96.0).max(1.0);
        match &self.backend {
            LiveRenderBackend::DComp {
                d2d_context,
                swapchain,
                ..
            } => {
                if let Ok(rt) = d2d_context.cast::<ID2D1RenderTarget>() {
                    if self.cache.is_none() {
                        self.cache = unsafe { D2dSettingsCache::create(&rt, &self.d2d1_factory) };
                    }
                    if let Some(ref mut cache) = self.cache {
                        let _ = paint_settings_frame(
                            &rt,
                            cache,
                            &self.dwrite_factory,
                            &self.fonts,
                            state,
                            layout,
                            scale,
                            state.backdrop_active,
                        );
                        unsafe {
                            // Non-blocking flip-model Present(0) — DWM paces tear-free, no redundant dcomp_device.Commit()!
                            let _ = swapchain.Present(0, DXGI_PRESENT(0));
                        }
                    }
                }
            }
            LiveRenderBackend::HwndFallback { rt } => {
                if let Ok(base_rt) = rt.cast::<ID2D1RenderTarget>() {
                    if self.cache.is_none() {
                        self.cache = unsafe { D2dSettingsCache::create(&base_rt, &self.d2d1_factory) };
                    }
                    if let Some(ref mut cache) = self.cache {
                        let _ = paint_settings_frame(
                            &base_rt,
                            cache,
                            &self.dwrite_factory,
                            &self.fonts,
                            state,
                            layout,
                            scale,
                            false,
                        );
                    }
                }
            }
        }
    }
}

/// Pure O(1) in-place slider drag updater (handles BOTH standard `Slider` and `ToolbarIconSizeSlider`).
/// Mutates ONLY the config value & the widget's cached `value` in place — NEVER calls
/// `serde_json::to_value` (`refresh_modified_keys_if_dirty`) or `build_page_layout` during drag!
fn update_slider_in_place(
    state: &mut SettingsUiState,
    layout: &mut PageLayout,
    widx: usize,
    px: f32,
) -> bool {
    let Some(w) = layout.widgets.get_mut(widx) else {
        return false;
    };
    let cr = w.ctrl_rect;
    match &mut w.kind {
        WidgetKind::Slider {
            value,
            min,
            max,
            step,
            setter,
            ..
        } => {
            let track_w = (cr.w - 66.0).max(60.0);
            let frac = ((px - cr.x) / track_w).clamp(0.0, 1.0);
            let raw = *min + (*max - *min) * frac;
            let snapped = if *step > 0.0 {
                (raw / *step).round() * *step
            } else {
                raw
            }
            .clamp(*min, *max);
            if (snapped - *value).abs() < 1e-4 {
                return false;
            }
            *value = snapped;
            setter(&mut state.config, snapped);
            state.mark_config_dirty();
            true
        }
        WidgetKind::ToolbarIconSizeSlider { value } => {
            let min = ToolbarModulesConfig::MIN_ICON_SIZE_PX as f32;
            let max = ToolbarModulesConfig::MAX_ICON_SIZE_PX as f32;
            let (track_area, _) = toolbar_icon_slider_geometry(cr);
            let frac = ((px - track_area.x) / track_area.w.max(1.0)).clamp(0.0, 1.0);
            let snapped = (min + (max - min) * frac).round().clamp(min, max);
            if (snapped - *value).abs() < 1e-4 {
                return false;
            }
            *value = snapped;
            apply_toolbar_icon_size_px(&mut state.config, snapped as u8);
            state.mark_config_dirty();
            true
        }
        _ => false,
    }
}

enum DeferredAction {
    MinimizeWindow,
    ToggleMaximizeWindow,
    SyncDwmPolarity,
    SetHotkeyRecordingHost(bool),
    SaveShortcut(ShortcutChange),
    RefreshTabHostData(SettingsTabId),
    ApplyConfig { close: bool },
    PickColor(ColorPickerTarget),
    BrowseFolder(FolderTarget),
    OpenFolder(FolderTarget),
    CheckForUpdates,
    Special(SpecialAction),
}

struct LiveSettingsWindow {
    state: SettingsUiState,
    dpi: f32,
    client_w_dip: f32,
    client_h_dip: f32,
    layout: PageLayout,
    renderer: Option<LiveRenderer>,
    pending_actions: VecDeque<DeferredAction>,
    last_host_recording: bool,
    closed: bool,
    tracking_mouse: bool,
    reduced_motion: bool,
    scroll_anim_active: bool,
    last_scroll_tick: Option<Instant>,
    cur_arrow: HCURSOR,
    cur_hand: HCURSOR,
    cur_ibeam: HCURSOR,
}

impl LiveSettingsWindow {
    fn add_script_action(&mut self, example: Option<usize>) {
        let actions = &mut self.state.config.shortcuts.actions;
        let index = actions.len();
        let (name, code) = match example {
            Some(i) => (SCRIPT_EXAMPLES[i].0.to_owned(), SCRIPT_EXAMPLES[i].2),
            None => (format!("自定义动作 {}", index + 1), SCRIPT_EXAMPLES[2].2),
        };
        actions.push(ActionShortcutEntry {
            id: format!("custom_{}", uuid::Uuid::new_v4().simple()),
            name,
            script_code: code.into(),
            show_in_tray_menu: true,
            ..Default::default()
        });
        self.state.selected_action_idx = index;
        self.state.script_status_msg = SCRIPT_HINT.into();
        self.state.script_status_tone = StatusTone::Neutral;
        self.state.search_query.clear();
        self.state.mark_config_dirty();
        self.select_tab(SettingsTabId::ShortcutsActions);
        if let Some(y) = self.layout.widgets.iter().find_map(|widget| match widget.kind {
            WidgetKind::SelectableList { list_id: ListId::ShortcutActions, row_h, .. } => {
                Some(widget.ctrl_rect.y + index as f32 * row_h)
            }
            _ => None,
        }) {
            self.state.set_scroll_immediate(y);
            self.sync_scroll_only();
        }
    }

    /// Single-pass layout rebuild (recomputes `modified_keys` ONLY when dirty, builds page ONCE!).
    fn rebuild_layout(&mut self) {
        self.state.refresh_modified_keys_if_dirty();
        self.rebuild_layout_skip_dirty_diff();
    }

    /// Rebuilds the page layout WITHOUT running `serde_json::to_value` (used during live search
    /// filtering so typing in the search bar never stalls on JSON config diffing).
    fn rebuild_layout_skip_dirty_diff(&mut self) {
        if let Some(renderer) = &self.renderer {
            self.layout = layout_with_fonts(&self.state, self.client_w_dip, self.client_h_dip, &renderer.fonts);
        }
        #[cfg(test)]
        if self.renderer.is_none() {
            self.layout = build_page_layout(&self.state, self.client_w_dip, self.client_h_dip);
        }
        self.sync_scroll_only();
    }

    /// O(1) scroll update — ZERO card/widget rebuilds or JSON diffs during mouse wheel / scrollbar drag!
    fn sync_scroll_only(&mut self) {
        self.clamp_scrolls();
        self.layout
            .update_scroll_metrics(self.state.scroll_y, self.state.nav_scroll_y);
    }

    fn clamp_scrolls(&mut self) {
        let max_y = (self.layout.content_h - self.layout.content_viewport.h).max(0.0);
        self.state.scroll_y = self.state.scroll_y.clamp(0.0, max_y);
        self.state.target_scroll_y = self.state.target_scroll_y.clamp(0.0, max_y);
        let max_nav = (self.layout.nav_content_h - self.layout.sidebar_nav_viewport.h).max(0.0);
        self.state.nav_scroll_y = self.state.nav_scroll_y.clamp(0.0, max_nav);
        self.state.target_nav_scroll_y = self.state.target_nav_scroll_y.clamp(0.0, max_nav);
    }

    fn ensure_scroll_anim_timer(&mut self, hwnd: HWND) {
        let need = self.state.is_scroll_animating();
        if need && !self.scroll_anim_active {
            self.scroll_anim_active = true;
            self.last_scroll_tick = Some(Instant::now());
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_SCROLL_ANIM_ID, 8, None);
            }
        } else if !need && self.scroll_anim_active {
            self.scroll_anim_active = false;
            self.last_scroll_tick = None;
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_SCROLL_ANIM_ID);
            }
        }
    }

    fn set_recording_hotkey(&mut self, next: Option<(ListId, usize)>) {
        self.state.shortcut_error = None;
        let was = self.state.recording_hotkey.is_some();
        let now = next.is_some();
        self.state.recording_hotkey = next;
        if was != now {
            self.pending_actions
                .push_back(DeferredAction::SetHotkeyRecordingHost(now));
        }
    }

    fn queue_dwm_sync(&mut self) {
        self.pending_actions.push_back(DeferredAction::SyncDwmPolarity);
    }

    fn select_tab(&mut self, tab: SettingsTabId) {
        self.set_recording_hotkey(None);
        self.state.selected_gesture = None;
        self.state.open_dropdown = None;
        self.state.active_tab = tab;
        self.state.set_scroll_immediate(0.0);
        if matches!(tab, SettingsTabId::Performance | SettingsTabId::ShortcutsActions) {
            self.pending_actions.push_back(DeferredAction::RefreshTabHostData(tab));
        }
        self.rebuild_layout();
    }

    fn sync_caret_timer(&self, hwnd: HWND) {
        unsafe {
            if self.state.focused_input.is_some() {
                let _ = SetTimer(Some(hwnd), TIMER_CARET_ID, 530, None);
            } else {
                let _ = KillTimer(Some(hwnd), TIMER_CARET_ID);
            }
        }
    }

    fn trigger_toast(&mut self, hwnd: HWND, msg: impl Into<String>, tone: StatusTone) {
        self.state.show_toast(msg, tone);
        unsafe {
            let _ = SetTimer(Some(hwnd), TIMER_TOAST_ID, 3500, None);
        }
    }

    fn invalidate(&self, hwnd: HWND) {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }

    fn paint_now(&mut self) {
        if let Some(ref mut r) = self.renderer {
            r.render(&self.state, &self.layout);
        }
    }

    /// O(1) active slider drag update: mutates ONLY the slider value and config field in place
    /// (< 0.3 ms) WITHOUT running `serde_json::to_value` (`refresh_modified_keys_if_dirty`) or
    /// `build_page_layout`! Full dirty-key recompute runs ONCE on `WM_LBUTTONUP`.
    fn update_slider_from_x(&mut self, widx: usize, px: f32) -> bool {
        update_slider_in_place(&mut self.state, &mut self.layout, widx, px)
    }

    /// Handles a mouse click in DIP coordinates. Returns `true` if the caller should call
    /// `SetCapture(hwnd)` AFTER releasing the `RefCell` borrow.
    fn handle_click(&mut self, hwnd: HWND, px: f32, py: f32) -> bool {
        let hit = hit_test_layout(&self.state, &self.layout, px, py);
        let mut needs_capture = false;
        if matches!(hit, Some(HitTarget::BottomApply | HitTarget::BottomOk))
            && self.state.invalid_mouse_input()
        {
            self.trigger_toast(hwnd, "鼠标组合格式有误，请重新选择或输入「无」清除", StatusTone::Warn);
            self.invalidate(hwnd);
            return false;
        }
        if !matches!(hit, Some(HitTarget::ListRow(..) | HitTarget::ClearShortcut(..) | HitTarget::ResetShortcut(..))) {
            self.set_recording_hotkey(None);
            self.state.shortcut_result = None;
        }

        // Clicking outside open dropdown dismisses it cleanly
        if self.state.open_dropdown.is_some()
            && !matches!(hit, Some(HitTarget::DropdownMenuItem(_)) | Some(HitTarget::Dropdown(_)))
        {
            self.state.open_dropdown = None;
            self.invalidate(hwnd);
        }

        // Clicking outside a text input commits any draft and blurs focus cleanly
        if !matches!(hit, Some(HitTarget::TextInput(_)) | Some(HitTarget::TopbarSearch))
            && self.state.focused_input.is_some()
        {
            self.state.blur_input();
            self.sync_caret_timer(hwnd);
            self.rebuild_layout();
        }

        let Some(target) = hit else {
            self.invalidate(hwnd);
            return false;
        };

        match target {
            HitTarget::CaptionMinimize => {
                self.pending_actions.push_back(DeferredAction::MinimizeWindow);
            }
            HitTarget::CaptionMaximize => {
                self.pending_actions
                    .push_back(DeferredAction::ToggleMaximizeWindow);
            }
            HitTarget::CaptionClose | HitTarget::BottomCancel => {
                self.set_recording_hotkey(None);
                self.closed = true;
            }
            HitTarget::TopbarThemeSeg(i) => {
                self.state.config.appearance.theme_mode = match i {
                    1 => ThemeMode::Light,
                    2 => ThemeMode::Dark,
                    _ => ThemeMode::System,
                };
                self.state.dark_override = None;
                self.state.mark_config_dirty();
                self.queue_dwm_sync();
                self.rebuild_layout();
            }
            HitTarget::SidebarFooterThemeToggle => {
                self.state.config.appearance.theme_mode = match self.state.config.appearance.theme_mode {
                    ThemeMode::System => ThemeMode::Dark,
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::System,
                };
                self.state.dark_override = None;
                self.state.mark_config_dirty();
                self.queue_dwm_sync();
                self.rebuild_layout();
            }
            HitTarget::TopbarSearch => {
                self.state.focus_input(InputId::SearchQuery);
                self.sync_caret_timer(hwnd);
                self.rebuild_layout();
            }
            HitTarget::TopbarSearchClear => {
                self.state.blur_input();
                self.state.search_query.clear();
                self.state.set_scroll_immediate(0.0);
                self.sync_caret_timer(hwnd);
                self.rebuild_layout();
            }
            HitTarget::SidebarNav(idx) => {
                if let Some(tab) = SETTINGS_TABS.get(idx) {
                    self.select_tab(tab.id);
                }
            }
            HitTarget::BottomRestorePage => {
                self.set_recording_hotkey(None);
                restore_page_defaults(&mut self.state.config, self.state.active_tab);
                self.state.mark_config_dirty();
                self.queue_dwm_sync();
                self.rebuild_layout();
                self.trigger_toast(hwnd, "已恢复当前页面出厂默认配置", StatusTone::Accent);
            }
            HitTarget::BottomRestoreAll => {
                self.set_recording_hotkey(None);
                restore_all_defaults(&mut self.state.config);
                self.state.mark_config_dirty();
                self.queue_dwm_sync();
                self.rebuild_layout();
                self.trigger_toast(hwnd, "已恢复全部 13 页默认配置", StatusTone::Warn);
            }
            HitTarget::BottomApply | HitTarget::BottomOk => {
                self.pending_actions.push_back(DeferredAction::ApplyConfig {
                    close: target == HitTarget::BottomOk,
                });
            }
            HitTarget::ContentScrollThumb => {
                self.state.dragging_scrollbar = Some((py, self.state.scroll_y));
                needs_capture = true;
            }
            HitTarget::ContentScrollTrack => {
                if let Some(track) = self.layout.scrollbar_track {
                    let frac = ((py - track.y) / track.h.max(1.0)).clamp(0.0, 1.0);
                    let max_y = (self.layout.content_h - self.layout.content_viewport.h).max(0.0);
                    self.state.set_scroll_immediate(max_y * frac);
                    self.ensure_scroll_anim_timer(hwnd);
                    self.sync_scroll_only();
                }
            }
            HitTarget::Toggle(widx) => {
                if let Some(w) = self.layout.widgets.get(widx)
                    && let WidgetKind::Toggle { checked, setter, .. } = w.kind
                {
                    let next = !checked;
                    if w.config_key == "shortcuts.actions" {
                        if let Some(act) = self
                            .state
                            .config
                            .shortcuts
                            .actions
                            .get_mut(self.state.selected_action_idx)
                        {
                            act.show_in_tray_menu = next;
                        }
                    } else {
                        setter(&mut self.state.config, next);
                    }
                    self.state.mark_config_dirty();
                    self.rebuild_layout();
                }
            }
            HitTarget::Segment(widx, si) => {
                if let Some(w) = self.layout.widgets.get(widx)
                    && let WidgetKind::Segmented { setter, .. } = w.kind
                {
                    setter(&mut self.state.config, si);
                    self.state.mark_config_dirty();
                    self.rebuild_layout();
                }
            }
            HitTarget::ChoiceCard(widx, ci) => {
                if let Some(w) = self.layout.widgets.get(widx)
                    && let WidgetKind::ChoiceCards { action, .. } = w.kind
                {
                    match action {
                        ChoiceAction::ThemeMode => {
                            self.state.config.appearance.theme_mode = match ci {
                                1 => ThemeMode::Light,
                                2 => ThemeMode::Dark,
                                _ => ThemeMode::System,
                            };
                            self.state.dark_override = None;
                            self.state.mark_config_dirty();
                            self.queue_dwm_sync();
                        }
                        ChoiceAction::DarkTint => {
                            let tint = DarkGlassTint::from_idx(ci);
                            self.state.dark_tint = tint;
                            tint.save_session();
                            if !self.state.is_dark() {
                                self.state.config.appearance.theme_mode = ThemeMode::Dark;
                                self.state.dark_override = None;
                                self.state.mark_config_dirty();
                                self.queue_dwm_sync();
                            }
                        }
                        ChoiceAction::ResidencyProfile => {
                            self.state.config.performance.residency = if ci == 1 {
                                ResidencyProfile::HotStandby
                            } else {
                                ResidencyProfile::UltraLowMemory { idle_ttl_secs: 60 }
                            };
                            self.state.mark_config_dirty();
                        }
                    }
                    self.rebuild_layout();
                }
            }
            HitTarget::Slider(widx) => {
                self.state.dragging_slider = Some(widx);
                let _ = self.update_slider_from_x(widx, px);
                needs_capture = true;
            }
            HitTarget::Dropdown(widx) => {
                if self.state.open_dropdown.as_ref().is_some_and(|d| d.widget_idx == widx) {
                    self.state.open_dropdown = None;
                } else if let Some(w) = self.layout.widgets.get(widx)
                    && let WidgetKind::Dropdown { options, selected, setter, menu_width } = &w.kind
                {
                    let scroll_off = self.layout.content_viewport.y - self.state.scroll_y;
                    let anchor = w.ctrl_rect.offset_y(scroll_off);
                    let (menu_rect, visible_rows) = dropdown_menu(anchor, self.layout.content_viewport, options.len(), *menu_width);
                    let scroll_idx = selected.saturating_sub(visible_rows - 1);
                    self.state.open_dropdown = Some(OpenDropdown {
                        widget_idx: widx,
                        menu_rect,
                        visible_rows,
                        options: options.clone(),
                        selected: *selected,
                        scroll_idx,
                        setter: *setter,
                    });
                }
            }
            HitTarget::DropdownMenuItem(opt_idx) => {
                if let Some(dd) = self.state.open_dropdown.take() {
                    match dd.setter {
                        DropdownSetter::Config(setter, _rebuild) => {
                            setter(&mut self.state.config, opt_idx);
                            self.state.mark_config_dirty();
                        }
                        DropdownSetter::BuiltInGroup => {
                            self.state.builtin_subtab_idx = opt_idx.min(7);
                            self.state.shortcut_result = None;
                        }
                    }
                    self.rebuild_layout();
                }
            }
            HitTarget::TextInput(id) => {
                self.state.focus_input(id);
                if matches!(id, InputId::GlobalMouse(_) | InputId::PinMouse(_)) {
                    self.state.edit_focused_select_all();
                }
                self.sync_caret_timer(hwnd);
                self.rebuild_layout();
            }
            HitTarget::PathBrowse(folder_target) => {
                self.pending_actions
                    .push_back(DeferredAction::BrowseFolder(folder_target));
            }
            HitTarget::PathOpen(folder_target) => {
                self.pending_actions
                    .push_back(DeferredAction::OpenFolder(folder_target));
            }
            HitTarget::ColorSwatch(ct) => {
                self.pending_actions
                    .push_back(DeferredAction::PickColor(ct));
            }
            HitTarget::ColorResetFollowAccent => {
                self.state.config.appearance.selection_border_color = None;
                self.state.mark_config_dirty();
                self.rebuild_layout();
            }
            HitTarget::ClearShortcut(list, index) => {
                self.start_shortcut((list, index));
                self.queue_shortcut(None);
            }
            HitTarget::ResetShortcut(list, index) => self.reset_shortcut((list, index)),
            HitTarget::ActionBtn(act) => {
                if act == SpecialAction::CheckForUpdates {
                    self.pending_actions.push_back(DeferredAction::CheckForUpdates);
                } else {
                    self.pending_actions.push_back(DeferredAction::Special(act));
                }
            }
            HitTarget::ListRow(list, index) => self.start_shortcut((list, index)),
            HitTarget::ToggleChip(widx, ci) => {
                if let Some(w) = self.layout.widgets.get(widx)
                    && let WidgetKind::ToggleChips { chips } = &w.kind
                    && let Some(chip) = chips.get(ci)
                {
                    let next = !chip.checked;
                    (chip.setter)(&mut self.state.config, next);
                    self.state.mark_config_dirty();
                    self.rebuild_layout();
                }
            }
            HitTarget::ToolbarSizeChip(_widx, px) => {
                apply_toolbar_icon_size_px(&mut self.state.config, px);
                self.state.mark_config_dirty();
                self.rebuild_layout();
            }
            HitTarget::ToolbarModuleVis(id, vis_idx) => {
                let vis = match vis_idx {
                    0 => ToolbarModuleVisibility::Visible,
                    1 => ToolbarModuleVisibility::InMoreMenu,
                    _ => ToolbarModuleVisibility::Hidden,
                };
                self.state.config.screenshot.toolbar_modules.set_visibility(id, vis);
                self.state.mark_config_dirty();
                self.rebuild_layout();
            }
            HitTarget::ToolbarModuleMove(id, delta) => {
                if move_toolbar_module_in_ui_group(
                    &mut self.state.config.screenshot.toolbar_modules,
                    id,
                    delta as isize,
                ) {
                    self.state.mark_config_dirty();
                    self.rebuild_layout();
                }
            }
        }
        self.invalidate(hwnd);
        needs_capture
    }

    fn handle_recorded_key(&mut self, hwnd: HWND, vk: u16, is_ext: bool) {
        // Read modifiers at the time of this message, even if the key has since been released.
        let down = |k: u16| unsafe { GetKeyState(k as i32) < 0 };
        self.record_key(vk, down(VK_CONTROL.0), down(VK_SHIFT.0), down(VK_MENU.0),
            down(VK_LWIN.0) || down(VK_RWIN.0), is_ext);
        self.invalidate(hwnd);
    }

    fn handle_char(&mut self, hwnd: HWND, code_unit: u16) {
        if self.state.focused_input.is_none() {
            return;
        }
        if (0xD800..=0xDBFF).contains(&code_unit) {
            self.state.pending_high_surrogate = Some(code_unit);
            return;
        }
        let ch = if let Some(hi) = self.state.pending_high_surrogate.take() {
            if (0xDC00..=0xDFFF).contains(&code_unit) {
                std::char::decode_utf16([hi, code_unit])
                    .next()
                    .and_then(Result::ok)
            } else {
                char::from_u32(code_unit as u32)
            }
        } else {
            char::from_u32(code_unit as u32)
        };
        let Some(c) = ch else { return };
        if c.is_control() {
            return;
        }
        if self.state.edit_focused_insert_char(c) {
            if self.state.focused_input == Some(InputId::SearchQuery) {
                self.rebuild_layout_skip_dirty_diff();
            }
            self.invalidate(hwnd);
        }
    }

    fn handle_keydown(&mut self, hwnd: HWND, vk: u16) {
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };

        if vk == VK_ESCAPE.0 {
            if self.state.open_dropdown.is_some() {
                self.state.open_dropdown = None;
                self.invalidate(hwnd);
                return;
            }
            if self.state.focused_input.is_some() {
                self.state.blur_input();
                self.sync_caret_timer(hwnd);
                self.rebuild_layout();
                self.invalidate(hwnd);
                return;
            }
            self.set_recording_hotkey(None);
            self.closed = true;
            return;
        }

        let Some(input_id) = self.state.focused_input else {
            return;
        };
        let len = self.state.get_input_value(input_id).chars().count();
        let mut mutated = false;

        if ctrl && (vk == b'V' as u16) {
            if let Some(pasted) = read_win32_clipboard_text(hwnd) {
                mutated = self.state.edit_focused_paste(&pasted);
            }
        } else if ctrl && (vk == b'C' as u16) {
            let full = self.state.get_input_value(input_id);
            write_win32_clipboard_text(hwnd, &full);
        } else if ctrl && (vk == b'A' as u16) {
            let _ = self.state.edit_focused_select_all();
        } else if vk == VK_BACK.0 {
            mutated = self.state.edit_focused_backspace();
        } else if vk == VK_DELETE.0 {
            mutated = self.state.edit_focused_delete();
        } else if vk == VK_LEFT.0 {
            self.state.input_select_all = false;
            self.state.caret_pos = self.state.caret_pos.saturating_sub(1);
            self.state.caret_visible = true;
        } else if vk == VK_RIGHT.0 {
            self.state.input_select_all = false;
            self.state.caret_pos = (self.state.caret_pos + 1).min(len);
            self.state.caret_visible = true;
        } else if vk == VK_HOME.0 {
            self.state.input_select_all = false;
            self.state.caret_pos = 0;
            self.state.caret_visible = true;
        } else if vk == VK_END.0 {
            self.state.input_select_all = false;
            self.state.caret_pos = len;
            self.state.caret_visible = true;
        } else if vk == VK_RETURN.0 {
            if input_id == InputId::ActionScriptCode {
                mutated = self.state.edit_focused_insert_char('\n');
            } else if self.state.invalid_mouse_input() {
                self.trigger_toast(hwnd, "鼠标组合格式有误，请重新选择或输入「无」清除", StatusTone::Warn);
            } else {
                self.state.blur_input();
                self.sync_caret_timer(hwnd);
                self.rebuild_layout();
                self.invalidate(hwnd);
                return;
            }
        }

        if mutated && input_id == InputId::SearchQuery {
            self.rebuild_layout_skip_dirty_diff();
        }
        self.invalidate(hwnd);
    }
}

fn apply_settings_draft(
    hwnd: HWND,
    cell: &RefCell<LiveSettingsWindow>,
    host: &mut dyn SettingsHost,
) -> bool {
    let config = {
        let mut win = cell.borrow_mut();
        win.state.commit_active_input_draft();
        if win.state.config.global_mouse != win.state.applied_config.global_mouse
            && let Err(problem) = validate_global_gestures(&win.state.config.global_mouse)
        {
            win.state.search_query.clear();
            win.select_tab(SettingsTabId::GlobalMouse);
            win.trigger_toast(hwnd, problem, StatusTone::Warn);
            win.invalidate(hwnd);
            return false;
        }
        win.state.config.clone()
    };
    if let Err(err) = host.on_apply_config(config) {
        let mut win = cell.borrow_mut();
        win.trigger_toast(hwnd, err, StatusTone::Danger);
        win.invalidate(hwnd);
        return false;
    }
    let mut win = cell.borrow_mut();
    win.state.applied_config = win.state.config.clone();
    true
}

/// Drains deferred modal dialogs, window-state transitions, and `SettingsHost` callbacks OUTSIDE
/// `settings_wnd_proc` so no `RefCell` borrow is ever held across re-entrant Win32 calls or modal loops.
fn drain_deferred_actions(
    hwnd: HWND,
    cell: &RefCell<LiveSettingsWindow>,
    host: &mut dyn SettingsHost,
) {
    while let Some(action) = {
        let mut win = cell.borrow_mut();
        win.pending_actions.pop_front()
    } {
        match action {
            DeferredAction::MinimizeWindow => unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            },
            DeferredAction::ToggleMaximizeWindow => unsafe {
                if IsZoomed(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            },
            DeferredAction::SyncDwmPolarity => {
                let (is_dark, backdrop_active) = {
                    let win = cell.borrow();
                    (win.state.is_dark(), win.state.backdrop_active)
                };
                apply_win11_dwm_chrome(hwnd, is_dark, backdrop_active);
            }
            DeferredAction::SaveShortcut(change) => {
                let result = host.on_save_shortcut(&change);
                let mut win = cell.borrow_mut();
                win.finish_shortcut(&change, result);
                if matches!(change, ShortcutChange::Global { .. }) && win.state.recording_hotkey.is_none() {
                    win.pending_actions.push_back(DeferredAction::RefreshTabHostData(SettingsTabId::ShortcutsActions));
                }
                win.invalidate(hwnd);
            }
            DeferredAction::SetHotkeyRecordingHost(now) => {
                let should_notify = {
                    let mut win = cell.borrow_mut();
                    if win.last_host_recording != now {
                        win.last_host_recording = now;
                        true
                    } else {
                        false
                    }
                };
                if should_notify {
                    host.on_hotkey_recording_changed(now);
                }
            }
            DeferredAction::RefreshTabHostData(tab_id) => match tab_id {
                SettingsTabId::Performance => {
                    let (ws, pv) = host.on_query_memory_kb();
                    let mut win = cell.borrow_mut();
                    win.state.mem_ws_kb = ws;
                    win.state.mem_priv_kb = pv;
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SettingsTabId::ShortcutsActions => {
                    let (win_snip, msg) = host.on_check_prtsc_status();
                    let mut win = cell.borrow_mut();
                    win.state.prtsc_win_enabled = win_snip;
                    win.state.prtsc_status_msg = msg;
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                _ => {}
            },
            DeferredAction::ApplyConfig { close } => {
                if !apply_settings_draft(hwnd, cell, host) {
                    continue;
                }
                let mut win = cell.borrow_mut();
                if close {
                    win.closed = true;
                } else {
                    if win.state.active_tab == SettingsTabId::ShortcutsActions {
                        win.pending_actions.push_back(DeferredAction::RefreshTabHostData(SettingsTabId::ShortcutsActions));
                    }
                    win.rebuild_layout();
                    win.trigger_toast(hwnd, "设置已保存", StatusTone::Ok);
                    win.invalidate(hwnd);
                }
            }
            DeferredAction::PickColor(target) => {
                let (cur, include_alpha) = {
                    let win = cell.borrow();
                    match target {
                        ColorPickerTarget::Accent => (win.state.config.appearance.accent_color, false),
                        ColorPickerTarget::LockBorder => {
                            (win.state.config.appearance.lock_border_color, false)
                        }
                        ColorPickerTarget::CaptureMask => {
                            (win.state.config.appearance.capture_mask_color, true)
                        }
                        ColorPickerTarget::ClickThroughShadow => {
                            (win.state.config.appearance.click_through_shadow_color, true)
                        }
                        ColorPickerTarget::SelectionBorder => (
                            win.state
                                .config
                                .appearance
                                .selection_border_color
                                .unwrap_or(win.state.config.appearance.accent_color),
                            false,
                        ),
                    }
                };
                let style = cell.borrow().state.config.appearance.color_picker_style;
                if let Some(picked) = choose_color_win32(hwnd, cur, style) {
                    let final_c = RgbaColor::rgba(
                        picked.r,
                        picked.g,
                        picked.b,
                        if include_alpha { cur.a } else { 255 },
                    );
                    let mut win = cell.borrow_mut();
                    match target {
                        ColorPickerTarget::Accent => win.state.config.appearance.accent_color = final_c,
                        ColorPickerTarget::LockBorder => {
                            win.state.config.appearance.lock_border_color = final_c
                        }
                        ColorPickerTarget::CaptureMask => {
                            win.state.config.appearance.capture_mask_color = final_c
                        }
                        ColorPickerTarget::ClickThroughShadow => {
                            win.state.config.appearance.click_through_shadow_color = final_c
                        }
                        ColorPickerTarget::SelectionBorder => {
                            win.state.config.appearance.selection_border_color = Some(final_c)
                        }
                    }
                    win.state.mark_config_dirty();
                    win.rebuild_layout();
                    win.trigger_toast(
                        hwnd,
                        format!("已更新配色为 {}", format_rgba_hex(final_c, include_alpha)),
                        StatusTone::Ok,
                    );
                    win.invalidate(hwnd);
                }
            }
            DeferredAction::BrowseFolder(target) => {
                let title = match target {
                    FolderTarget::QuickSave => "选择快速保存目标目录",
                    FolderTarget::QuickRecord => "选择快速录制保存目录",
                    FolderTarget::AutoSave => "选择自动保存目标目录",
                    FolderTarget::SyncFolder => "选择本地 / 网盘同步目录",
                };
                if let Some(dir) = browse_folder_win32(hwnd, title) {
                    let mut win = cell.borrow_mut();
                    match target {
                        FolderTarget::QuickSave => {
                            win.state.config.save.quick_save.path_template = replace_template_directory(
                                &win.state.config.save.quick_save.path_template,
                                &dir,
                            );
                        }
                        FolderTarget::QuickRecord => {
                            win.state.config.save.quick_record.path_template = replace_template_directory(
                                &win.state.config.save.quick_record.path_template,
                                &dir,
                            );
                        }
                        FolderTarget::AutoSave => {
                            win.state.config.save.auto_save.path_template = replace_template_directory(
                                &win.state.config.save.auto_save.path_template,
                                &dir,
                            );
                        }
                        FolderTarget::SyncFolder => {
                            if let CloudSyncBackend::SyncFolder { folder_path } =
                                &mut win.state.config.sync.backend
                            {
                                *folder_path = dir.to_string_lossy().into_owned();
                            }
                        }
                    }
                    win.state.mark_config_dirty();
                    win.rebuild_layout();
                    win.trigger_toast(hwnd, "已更新目标路径模板", StatusTone::Ok);
                    win.invalidate(hwnd);
                }
            }
            DeferredAction::OpenFolder(target) => {
                let raw = {
                    let win = cell.borrow();
                    match target {
                        FolderTarget::QuickSave => win.state.config.save.quick_save.path_template.clone(),
                        FolderTarget::QuickRecord => {
                            win.state.config.save.quick_record.path_template.clone()
                        }
                        FolderTarget::AutoSave => win.state.config.save.auto_save.path_template.clone(),
                        FolderTarget::SyncFolder => win.state.get_input_value(InputId::SyncEndpoint),
                    }
                };
                let folder = resolve_template_folder_for_open(&raw);
                let _ = std::fs::create_dir_all(&folder);
                open_uri_or_folder_win32(hwnd, &folder.to_string_lossy());
            }
            DeferredAction::CheckForUpdates => {
                if !apply_settings_draft(hwnd, cell, host) {
                    continue;
                }
                let toast_msg = host.on_open_update_check();
                let mut win = cell.borrow_mut();
                if !toast_msg.trim().is_empty() {
                    let tone = if toast_msg.contains("失败") || toast_msg.contains("错误") {
                        StatusTone::Danger
                    } else if toast_msg.contains("最新")
                        || toast_msg.contains("成功")
                        || toast_msg.contains("✓")
                    {
                        StatusTone::Ok
                    } else {
                        StatusTone::Accent
                    };
                    win.state.update_status_msg = Some(toast_msg.clone());
                    win.state.update_status_tone = tone;
                    win.trigger_toast(hwnd, toast_msg, tone);
                }
                win.rebuild_layout();
                win.invalidate(hwnd);
            }
            DeferredAction::Special(special) => match special {
                SpecialAction::SetGesture(index, chord) => {
                    let mut win = cell.borrow_mut();
                    win.state.apply_input_value(InputId::GlobalMouse(index), &format_mouse_chord_zh(chord), true);
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SpecialAction::RestartGlobalMouse => {
                    host.restart_global_mouse();
                    let mut win = cell.borrow_mut();
                    win.state.mouse_status = Some(host.global_mouse_status());
                    if win.state.mouse_status == Some(GlobalMouseStatus::Listening) {
                        win.trigger_toast(hwnd, "已重新启动全局鼠标监听", StatusTone::Ok);
                    }
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SpecialAction::ClearAllGlobalMouse => {
                    let mut win = cell.borrow_mut();
                    win.state.selected_gesture = None;
                    let g = &mut win.state.config.global_mouse;
                    g.capture_and_pin = MouseChord::NONE;
                    g.capture_and_copy = MouseChord::NONE;
                    g.capture_and_copy_text = MouseChord::NONE;
                    g.capture_and_quick_save = MouseChord::NONE;
                    g.capture_and_translate = MouseChord::NONE;
                    g.capture_and_edit = MouseChord::NONE;
                    g.capture_and_save = MouseChord::NONE;
                    g.capture_long_shot = MouseChord::NONE;
                    g.capture_gif = MouseChord::NONE;
                    g.capture_formula = MouseChord::NONE;
                    win.state.mark_config_dirty();
                    win.rebuild_layout();
                    win.trigger_toast(hwnd, "点击「应用」后清除全部手势", StatusTone::Neutral);
                    win.invalidate(hwnd);
                }
                SpecialAction::TestSelectedScript => {
                    let code = {
                        let mut win = cell.borrow_mut();
                        win.state.commit_active_input_draft();
                        win.state.get_input_value(InputId::ActionScriptCode)
                    };
                    let res = host.on_test_script(&code);
                    let mut win = cell.borrow_mut();
                    match res {
                        Ok(out) => {
                            win.state.script_status_msg = if out.is_empty() || out == "undefined" {
                                "脚本已执行。".into()
                            } else {
                                format!("返回值为 {out}")
                            };
                            win.state.script_status_tone = StatusTone::Ok;
                            win.trigger_toast(hwnd, "脚本已执行", StatusTone::Ok);
                        }
                        Err(err) => {
                            win.state.script_status_msg = format!("脚本运行出错：{err}");
                            win.state.script_status_tone = StatusTone::Danger;
                        }
                    }
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SpecialAction::AddCustomScript | SpecialAction::AddScriptExample(_) => {
                    let example = match special {
                        SpecialAction::AddScriptExample(i) => Some(i),
                        _ => None,
                    };
                    let mut win = cell.borrow_mut();
                    win.add_script_action(example);
                    win.trigger_toast(hwnd, "点击新动作设置快捷键，再点「应用」保存", StatusTone::Accent);
                    win.invalidate(hwnd);
                }
                SpecialAction::DeleteCustomScript => {
                    let mut win = cell.borrow_mut();
                    if win
                        .state
                        .config
                        .shortcuts
                        .actions
                        .get(win.state.selected_action_idx)
                        .is_some_and(|a| !a.builtin)
                    {
                        let idx = win.state.selected_action_idx;
                        win.state.config.shortcuts.actions.remove(idx);
                        if win.state.selected_action_idx > 0 {
                            win.state.selected_action_idx -= 1;
                        }
                        win.state.mark_config_dirty();
                        win.rebuild_layout();
                        win.trigger_toast(hwnd, "已删除所选自定义动作", StatusTone::Neutral);
                    } else {
                        win.trigger_toast(
                            hwnd,
                            "内置系统动作不可删除，可清除其快捷键",
                            StatusTone::Warn,
                        );
                    }
                    win.invalidate(hwnd);
                }
                SpecialAction::ClearAllActionHotkeys => {
                    let mut win = cell.borrow_mut();
                    win.set_recording_hotkey(None);
                    for entry in &mut win.state.config.shortcuts.actions {
                        entry.hotkey = None;
                    }
                    win.state.config.shortcuts.stop_record_hotkey = None;
                    win.state.script_status_msg = "已清除全部动作的全局快捷键绑定。".into();
                    win.state.script_status_tone = StatusTone::Neutral;
                    win.state.mark_config_dirty();
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SpecialAction::ToggleWinPrtScSnipping => {
                    let target_enable = !cell.borrow().state.prtsc_win_enabled;
                    let toggle_res = host.on_toggle_prtsc_snipping(target_enable);
                    let status_after = if toggle_res.is_ok() {
                        Some(host.on_check_prtsc_status())
                    } else {
                        None
                    };
                    let mut win = cell.borrow_mut();
                    match (toggle_res, status_after) {
                        (Ok(msg), Some((win_snip, status_zh))) => {
                            win.state.prtsc_win_enabled = win_snip;
                            win.state.prtsc_status_msg = format!("{status_zh}（{msg}）");
                            win.trigger_toast(hwnd, msg, StatusTone::Ok);
                        }
                        (Err(err), _) => {
                            win.state.prtsc_status_msg = format!("切换失败：{err}");
                            win.trigger_toast(
                                hwnd,
                                format!("切换 PrtSc 失败：{err}"),
                                StatusTone::Danger,
                            );
                        }
                        _ => {}
                    }
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SpecialAction::OpenWinKeyboardSettings => {
                    open_uri_or_folder_win32(hwnd, "ms-settings:easeofaccess-keyboard");
                }
                SpecialAction::CopyScriptReference => {
                    let copied = write_win32_clipboard_text(hwnd, script_api_reference_text());
                    let mut win = cell.borrow_mut();
                    if copied {
                        win.trigger_toast(hwnd, "已复制完整 JS API 速查文档到剪贴板 ✓", StatusTone::Ok);
                    } else {
                        win.trigger_toast(hwnd, "无法写入剪贴板，请重试", StatusTone::Warn);
                    }
                    win.invalidate(hwnd);
                }
                SpecialAction::TestTranslation => {
                    let (tr_cfg, proxy_cfg) = {
                        let mut win = cell.borrow_mut();
                        win.state.commit_active_input_draft();
                        (
                            win.state.config.system.translation.clone(),
                            win.state.config.system.proxy.clone(),
                        )
                    };
                    let res = match host.on_test_translate(&tr_cfg) {
                        Ok(ok) => Ok(ok),
                        Err(e) if e.contains("未实现") => {
                            let backend =
                                ConfigurableTranslateBackend::new(tr_cfg.provider.clone())
                                    .with_proxy(proxy_cfg);
                            backend
                                .translate_text(&TranslationRequest {
                                    source_text: Some("Hello SwiftPin".into()),
                                    source_lang: None,
                                    target_lang: "zh-Hans".into(),
                                    fallback_lang: Some("en".into()),
                                    mode: TranslationMode::ImageToText,
                                })
                                .map(|r| {
                                    format!(
                                        "连接成功 ✓（{} → {}）：{}",
                                        r.detected_source_lang,
                                        translation_lang_label_zh(&r.effective_target_lang),
                                        r.translated_text
                                    )
                                })
                                .map_err(|err| err.to_string())
                        }
                        Err(e) => Err(e),
                    };
                    let mut win = cell.borrow_mut();
                    match res {
                        Ok(msg) => {
                            win.state.translation_status_msg = msg;
                            win.state.translation_status_tone = StatusTone::Ok;
                            win.trigger_toast(hwnd, "翻译连通性测试成功 ✓", StatusTone::Ok);
                        }
                        Err(err) => {
                            win.state.translation_status_msg = format!("翻译测试失败：{err}");
                            win.state.translation_status_tone = StatusTone::Danger;
                        }
                    }
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SpecialAction::ExportConf => {
                    if let Some(path) = browse_save_conf(hwnd) {
                        if !apply_settings_draft(hwnd, cell, host) {
                            continue;
                        }
                        let res = host.on_export_conf(&path);
                        let mut win = cell.borrow_mut();
                        match res {
                            Ok(r) => {
                                win.state.sync_status_msg = format!(
                                    "已导出 {} 项可迁移配置（跳过 {} 项本机项）至 {}",
                                    r.exported_keys,
                                    r.skipped_local_keys,
                                    r.output_path.display()
                                );
                                win.state.sync_status_tone = StatusTone::Ok;
                                win.trigger_toast(
                                    hwnd,
                                    "便携配置 .swiftconf 导出成功 ✓",
                                    StatusTone::Ok,
                                );
                            }
                            Err(e) => {
                                win.state.sync_status_msg = format!("导出配置失败：{e}");
                                win.state.sync_status_tone = StatusTone::Danger;
                            }
                        }
                        win.rebuild_layout();
                        win.invalidate(hwnd);
                    }
                }
                SpecialAction::ImportConf => {
                    if let Some(path) = browse_open_conf(hwnd) {
                        let res = host.on_import_conf(&path);
                        let mut win = cell.borrow_mut();
                        match res {
                            Ok(r) => {
                                win.state.mark_config_dirty();
                                win.state.sync_status_msg = format!(
                                    "已增量合并导入 {} 项可迁移配置（跳过 {} 项本机专属配置）。",
                                    r.merged_keys, r.skipped_local_keys
                                );
                                win.state.sync_status_tone = StatusTone::Ok;
                                win.trigger_toast(hwnd, "配置导入并合并完成 ✓", StatusTone::Ok);
                            }
                            Err(e) => {
                                win.state.sync_status_msg = format!("导入配置失败：{e}");
                                win.state.sync_status_tone = StatusTone::Danger;
                            }
                        }
                        win.rebuild_layout();
                        win.invalidate(hwnd);
                    }
                }
                SpecialAction::SyncNow => {
                    if !apply_settings_draft(hwnd, cell, host) {
                        continue;
                    }
                    let res = host.on_sync_now();
                    let mut win = cell.borrow_mut();
                    match res {
                        Ok(r) => {
                            win.state.mark_config_dirty();
                            win.state.sync_status_msg = format!(
                                "同步完成（{}）— 上传 {} 项，拉取 {} 项，冲突 {} 项",
                                r.backend_summary,
                                r.pushed_keys,
                                r.pulled_keys,
                                r.conflicts_resolved
                            );
                            win.state.sync_status_tone = StatusTone::Ok;
                            win.trigger_toast(hwnd, "云端配置同步成功 ✓", StatusTone::Ok);
                        }
                        Err(e) => {
                            win.state.sync_status_msg = format!("云同步失败：{e}");
                            win.state.sync_status_tone = StatusTone::Danger;
                        }
                    }
                    win.rebuild_layout();
                    win.invalidate(hwnd);
                }
                SpecialAction::ProbeHwEncoders => {
                    let encs = host.on_probe_hw_encoders();
                    let (ws, pv) = host.on_query_memory_kb();
                    let mut win = cell.borrow_mut();
                    win.state.mem_ws_kb = ws;
                    win.state.mem_priv_kb = pv;
                    win.state.hw_encoders = Some(encs);
                    win.rebuild_layout();
                    win.trigger_toast(hwnd, "已完成本机硬件 H.264 编码器检测", StatusTone::Ok);
                    win.invalidate(hwnd);
                }
                SpecialAction::CopyOverlayDiagnostics => {
                    let (message, tone) = match host.last_overlay_diagnostics() {
                        None => ("请先截图并拖动选区，按 Esc 退出后再复制", StatusTone::Warn),
                        Some(report) if write_win32_clipboard_text(hwnd, &report.replace('\n', "\r\n")) =>
                            ("已复制最近一次截图的性能诊断，不含截图内容", StatusTone::Ok),
                        Some(_) => ("无法写入剪贴板，请重试", StatusTone::Warn),
                    };
                    let mut win = cell.borrow_mut();
                    win.trigger_toast(hwnd, message, tone);
                    win.invalidate(hwnd);
                }
                SpecialAction::RefreshMemoryTelemetry => {
                    let (ws, pv) = host.on_query_memory_kb();
                    let mut win = cell.borrow_mut();
                    win.state.mem_ws_kb = ws;
                    win.state.mem_priv_kb = pv;
                    win.rebuild_layout();
                    win.trigger_toast(hwnd, "已刷新实时内存遥测数据", StatusTone::Accent);
                    win.invalidate(hwnd);
                }
                SpecialAction::CheckForUpdates => {
                    // Routed directly through DeferredAction::CheckForUpdates; re-queue if ever triggered directly.
                    cell.borrow_mut()
                        .pending_actions
                        .push_back(DeferredAction::CheckForUpdates);
                }
            },
        }
    }
}

fn apply_win11_dwm_chrome(hwnd: HWND, is_dark: bool, enable_acrylic: bool) -> bool {
    unsafe {
        // 1. Native Win11 rounded corners + drop shadow
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            std::mem::size_of_val(&corner) as u32,
        );
        // 2. Dark / Light DWM border & backdrop polarity
        let dark_val = BOOL::from(is_dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const c_void,
            std::mem::size_of_val(&dark_val) as u32,
        );
        // 3. Extend glass sheet into entire client area
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        // 4. Win11 System Backdrop: Acrylic (`DWMSBT_TRANSIENTWINDOW`), fallback gracefully on Win10!
        let backdrop = if enable_acrylic {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_NONE
        };
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const c_void,
            std::mem::size_of_val(&backdrop) as u32,
        )
        .is_ok()
    }
}

/// Owned by the shell's normal message loop. The boxed state has a stable address
/// for GWLP_USERDATA, even while the shell moves this handle to run callbacks.
pub struct SettingsWindow {
    hwnd: HWND,
    live: Box<RefCell<LiveSettingsWindow>>,
    com_owned: bool,
    revision: u64,
}

impl SettingsWindow {
    pub fn create(
        config: &AppConfig,
        revision: u64,
        tab: Option<SettingsTabId>,
        host: &mut dyn SettingsHost,
    ) -> Result<Self, SettingsUiError> {
        let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let com_owned = com_hr.is_ok();
        if !com_owned && com_hr != RPC_E_CHANGED_MODE {
            return Err(SettingsUiError::Window(format!("CoInitializeEx 失败: {com_hr:?}")));
        }
        let result = unsafe {
            create_settings_window(
                &to_wide("SwiftPin_LiquidGlassSettings_v2"),
                &to_wide("Pip 点影 — 设置"),
                config.clone(),
                tab,
                host,
            )
        };
        if result.is_err() && com_owned {
            unsafe { CoUninitialize() };
        }
        result.map(|(hwnd, live)| Self {
            hwnd,
            live,
            com_owned,
            revision,
        })
    }

    pub fn activate(&self, tab: Option<SettingsTabId>) {
        if let Some(tab) = tab {
            let mut win = self.live.borrow_mut();
            win.state.blur_input();
            win.state.search_query.clear();
            win.sync_caret_timer(self.hwnd);
            win.select_tab(tab);
            win.invalidate(self.hwnd);
        }
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// Only intercept keys for the focused shortcut recorder. All other windows,
    /// including the shell's hidden hotkey target, use the normal dispatch path.
    pub fn pre_translate(&self, msg: &mut MSG) -> bool {
        if msg.hwnd != self.hwnd {
            return false;
        }
        if msg.message == WM_MOUSEMOVE {
            let mut next = MSG::default();
            while unsafe { PeekMessageW(&mut next, Some(self.hwnd), WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE) }.as_bool() {
                *msg = next;
            }
        }
        if !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP)
            || self.live.borrow().state.recording_hotkey.is_none()
        {
            return false;
        }
        let vk = (msg.wParam.0 & 0xFFFF) as u16;
        let is_up = matches!(msg.message, WM_KEYUP | WM_SYSKEYUP);
        if (!is_up && msg.lParam.0 & (1 << 30) == 0) || (is_up && vk == VK_SNAPSHOT.0) {
            let is_ext = ((msg.lParam.0 as usize) & (1 << 24)) != 0;
            self.live.borrow_mut().handle_recorded_key(self.hwnd, vk, is_ext);
        }
        true
    }

    pub fn process_actions(&self, host: &mut dyn SettingsHost) {
        if self.live.borrow().closed {
            self.live.borrow_mut().set_recording_hotkey(None);
        }
        drain_deferred_actions(self.hwnd, &self.live, host);
        let mut win = self.live.borrow_mut();
        if win.state.active_tab == SettingsTabId::GlobalMouse {
            let status = host.global_mouse_status();
            if win.state.mouse_status.as_ref() != Some(&status) {
                win.state.mouse_status = Some(status);
                win.rebuild_layout();
                win.invalidate(self.hwnd);
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.live.borrow().closed
    }

    pub fn sync_config(&mut self, current: &AppConfig, revision: u64) {
        if self.revision == revision {
            return;
        }
        self.revision = revision;
        let mut win = self.live.borrow_mut();
        if &win.state.config != current {
            let state = &mut win.state;
            merge_runtime_changes(&mut state.config, &state.applied_config, current);
            win.state.mark_config_dirty();
        }
        win.state.applied_config = current.clone();
        win.rebuild_layout();
        win.invalidate(self.hwnd);
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CARET_ID);
            let _ = KillTimer(Some(self.hwnd), TIMER_TOAST_ID);
            let _ = KillTimer(Some(self.hwnd), TIMER_SCROLL_ANIM_ID);
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            self.live.borrow_mut().renderer = None;
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
            if self.com_owned {
                CoUninitialize();
            }
        }
    }
}

// A capture, a tray action or a sync can edit the live config while Settings is
// open. Refresh untouched fields without overwriting the user's in-progress edits.
fn merge_runtime_changes(draft: &mut AppConfig, previous: &AppConfig, current: &AppConfig) {
    fn merge(draft: &mut JsonValue, previous: &JsonValue, current: &JsonValue) {
        if previous == current {
            return;
        }
        if draft == previous {
            *draft = current.clone();
        } else if let (Some(local), Some(old), Some(new)) =
            (draft.as_object_mut(), previous.as_object(), current.as_object())
        {
            for (key, value) in local {
                if let (Some(before), Some(after)) = (old.get(key), new.get(key)) {
                    merge(value, before, after);
                }
            }
        }
    }

    if draft == previous {
        *draft = current.clone();
    } else if let (Ok(mut local), Ok(old), Ok(new)) = (
        serde_json::to_value(&*draft),
        serde_json::to_value(previous),
        serde_json::to_value(current),
    ) {
        merge(&mut local, &old, &new);
        if let Ok(merged) = serde_json::from_value(local) {
            *draft = merged;
        }
    }
}

fn monitor_work_area(monitor: HMONITOR) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool();
    let work = info.rcWork;
    (ok && work.right > work.left && work.bottom > work.top).then_some(work)
}

fn settings_min_size(work: RECT, dpi: u32) -> POINT {
    let scale = dpi.max(96) as f32 / 96.0;
    POINT {
        x: ((MIN_WIN_W * scale).round() as i32).min(work.right - work.left),
        y: ((MIN_WIN_H * scale).round() as i32).min(work.bottom - work.top),
    }
}

// All coordinates here are signed desktop pixels. Only the preferred sizes are in DIPs.
fn fit_settings_rect(work: RECT, dpi: u32, suggested: Option<RECT>) -> RECT {
    let min = settings_min_size(work, dpi);
    let scale = dpi.max(96) as f32 / 96.0;
    let fit = |start: i32, end: i32, minimum, preferred: f32, pos: Option<(i32, i32)>| {
        let size = pos.map_or_else(|| (preferred * scale).round() as i32, |(a, b)| b - a)
            .clamp(minimum, end - start);
        let origin = pos.map_or(start + (end - start - size) / 2, |(a, _)| a.clamp(start, end - size));
        (origin, origin + size)
    };
    let (left, right) = fit(work.left, work.right, min.x, DEFAULT_WIN_W, suggested.map(|r| (r.left, r.right)));
    let (top, bottom) = fit(work.top, work.bottom, min.y, DEFAULT_WIN_H, suggested.map(|r| (r.top, r.bottom)));
    RECT { left, top, right, bottom }
}

unsafe fn create_settings_hwnd(
    class_name: &[u16],
    title: &[u16],
    hinst: HINSTANCE,
    ex_style: WINDOW_EX_STYLE,
    pos_x: i32,
    pos_y: i32,
    win_w: i32,
    win_h: i32,
) -> Result<HWND, SettingsUiError> {
    unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN,
            pos_x,
            pos_y,
            win_w,
            win_h,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| SettingsUiError::Window(format!("CreateWindowExW 失败: {e}")))
    }
}

unsafe fn query_hwnd_metrics(hwnd: HWND) -> (f32, u32, u32, f32, f32) {
    unsafe {
        let win_dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let mut cr = RECT::default();
        let _ = GetClientRect(hwnd, &mut cr);
        let cw_px = (cr.right - cr.left).max(1) as u32;
        let ch_px = (cr.bottom - cr.top).max(1) as u32;
        let cw_dip = cw_px as f32 * 96.0 / win_dpi;
        let ch_dip = ch_px as f32 * 96.0 / win_dpi;
        (win_dpi, cw_px, ch_px, cw_dip, ch_dip)
    }
}

unsafe fn create_settings_window(
    class_name: &[u16],
    title: &[u16],
    initial_config: AppConfig,
    initial_tab: Option<SettingsTabId>,
    host: &mut dyn SettingsHost,
) -> Result<(HWND, Box<RefCell<LiveSettingsWindow>>), SettingsUiError> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(PCWSTR::null())
            .map_err(|e| SettingsUiError::Window(format!("GetModuleHandleW 失败: {e}")))?
            .into();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let mut cursor = POINT::default();
        let monitor = if GetCursorPos(&mut cursor).is_ok() {
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST)
        };
        let work = monitor_work_area(monitor)
            .ok_or_else(|| SettingsUiError::Window("无法获取显示器工作区".into()))?;
        let (mut dpi, mut dpi_y) = (0, 0);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_err() {
            dpi = GetDpiForSystem();
        }
        let bounds = fit_settings_rect(work, dpi, None);
        let (pos_x, pos_y) = (bounds.left, bounds.top);
        let (win_w, win_h) = (bounds.right - pos_x, bounds.bottom - pos_y);

        let active_tab = initial_tab.unwrap_or(SettingsTabId::System);
        let (prtsc_win, prtsc_msg) = host.on_check_prtsc_status();
        let (mem_ws, mem_priv) = host.on_query_memory_kb();
        let font_pref = initial_config.appearance.theme_font.clone();

        // Try WS_EX_NOREDIRECTIONBITMAP + DirectComposition first (required for Win11 DWM Acrylic).
        // If DirectComposition fails, destroy that HWND and recreate a standard redirected HWND
        // WITHOUT WS_EX_NOREDIRECTIONBITMAP so ID2D1HwndRenderTarget always renders visibly!
        let (hwnd, renderer, supports_alpha, win_dpi, cw_dip, ch_dip) = {
            let dcomp_attempt = create_settings_hwnd(
                class_name,
                title,
                hinst,
                WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                pos_x,
                pos_y,
                win_w,
                win_h,
            )
            .and_then(|dcomp_hwnd| {
                let (dpi, cw_px, ch_px, cw_dip, ch_dip) = query_hwnd_metrics(dcomp_hwnd);
                match LiveRenderer::create_dcomp(dcomp_hwnd, cw_px, ch_px, dpi, &font_pref) {
                    Ok(r) => Ok((dcomp_hwnd, r, true, dpi, cw_dip, ch_dip)),
                    Err(err) => {
                        let _ = DestroyWindow(dcomp_hwnd);
                        Err(err)
                    }
                }
            });

            match dcomp_attempt {
                Ok(ready) => ready,
                Err(_) => {
                    let fb_hwnd = create_settings_hwnd(
                        class_name,
                        title,
                        hinst,
                        WS_EX_APPWINDOW,
                        pos_x,
                        pos_y,
                        win_w,
                        win_h,
                    )?;
                    let (dpi, cw_px, ch_px, cw_dip, ch_dip) = query_hwnd_metrics(fb_hwnd);
                    match LiveRenderer::create_hwnd_fallback(fb_hwnd, cw_px, ch_px, dpi, &font_pref) {
                        Ok(r) => (fb_hwnd, r, false, dpi, cw_dip, ch_dip),
                        Err(err) => {
                            let _ = DestroyWindow(fb_hwnd);
                            return Err(err);
                        }
                    }
                }
            }
        };

        let mut ui_state = SettingsUiState::new(
            initial_config,
            active_tab,
            None,
            prtsc_win,
            prtsc_msg,
            mem_ws,
            mem_priv,
        );
        ui_state.mouse_status = Some(host.global_mouse_status());
        let acrylic_ok = supports_alpha && apply_win11_dwm_chrome(hwnd, ui_state.is_dark(), true);
        ui_state.backdrop_active = acrylic_ok;
        if !acrylic_ok {
            let _ = apply_win11_dwm_chrome(hwnd, ui_state.is_dark(), false);
        }

        let initial_layout = layout_with_fonts(&ui_state, cw_dip, ch_dip, &renderer.fonts);
        let cur_arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let cur_hand = LoadCursorW(None, IDC_HAND).unwrap_or_default();
        let cur_ibeam = LoadCursorW(None, IDC_IBEAM).unwrap_or_default();
        let live = Box::new(RefCell::new(LiveSettingsWindow {
            state: ui_state,
            dpi: win_dpi,
            client_w_dip: cw_dip,
            client_h_dip: ch_dip,
            layout: initial_layout,
            renderer: Some(renderer),
            pending_actions: VecDeque::new(),
            last_host_recording: false,
            closed: false,
            tracking_mouse: false,
            reduced_motion: prefers_reduced_motion(),
            scroll_anim_active: false,
            last_scroll_tick: None,
            cur_arrow,
            cur_hand,
            cur_ibeam,
        }));

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, std::ptr::from_ref(&*live) as isize);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        live.borrow_mut().paint_now();
        Ok((hwnd, live))
    }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_NCCALCSIZE && wparam.0 != 0 {
            if IsZoomed(hwnd).as_bool() {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let mon = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONEAREST);
                if let Some(work) = monitor_work_area(mon) {
                    params.rgrc[0] = work;
                }
            }
            return LRESULT(0);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<LiveSettingsWindow>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let cell = &*ptr;

        match msg {
            WM_PAINT => {
                // BeginPaint may synchronously dispatch WM_ERASEBKGND/WM_NCPAINT: keep it outside RefCell borrow!
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                if let Ok(mut win) = cell.try_borrow_mut() {
                    win.paint_now();
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_DPICHANGED | WM_SIZE => {
                if IsIconic(hwnd).as_bool() {
                    return LRESULT(0);
                }
                if msg == WM_DPICHANGED {
                    // SetWindowPos may synchronously dispatch WM_SIZE. Don't hold a borrow across it.
                    let suggested = *(lparam.0 as *const RECT);
                    let mon = MonitorFromRect(&suggested, MONITOR_DEFAULTTONEAREST);
                    let dpi = (wparam.0 & 0xffff) as u32;
                    let r = monitor_work_area(mon).map_or(suggested, |work| {
                        fit_settings_rect(work, dpi, Some(suggested))
                    });
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE);
                }
                // A DPI change can leave the pixel dimensions unchanged and never send WM_SIZE.
                let (dpi, width, height, w, h) = query_hwnd_metrics(hwnd);
                let maximized = IsZoomed(hwnd).as_bool();
                if let Ok(mut win) = cell.try_borrow_mut()
                    && (win.dpi, win.client_w_dip, win.client_h_dip, win.state.is_maximized)
                        != (dpi, w, h, maximized)
                {
                    win.dpi = dpi;
                    win.client_w_dip = w;
                    win.client_h_dip = h;
                    win.state.is_maximized = maximized;
                    win.state.open_dropdown = None;
                    if let Some(r) = &mut win.renderer {
                        r.resize(width, height, dpi);
                    }
                    win.rebuild_layout();
                    win.paint_now();
                }
                LRESULT(0)
            }
            WM_EXITSIZEMOVE | WM_DISPLAYCHANGE | WM_SETTINGCHANGE
                if msg != WM_SETTINGCHANGE || wparam.0 == SPI_SETWORKAREA.0 as usize =>
            {
                // Moving to a smaller monitor at the same DPI doesn't send WM_DPICHANGED.
                let mut old = RECT::default();
                if !IsIconic(hwnd).as_bool() && !IsZoomed(hwnd).as_bool()
                    && GetWindowRect(hwnd, &mut old).is_ok()
                    && let Some(work) = monitor_work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))
                {
                    let r = fit_settings_rect(work, GetDpiForWindow(hwnd), Some(old));
                    if r != old {
                        let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDOWN => {
                let needs_capture = if let Ok(mut win) = cell.try_borrow_mut() {
                    let scale = win.dpi / 96.0;
                    let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                    let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                    win.state.pressed = hit_test_layout(&win.state, &win.layout, px, py);
                    win.handle_click(hwnd, px, py)
                } else {
                    false
                };
                if needs_capture {
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let release_capture = if let Ok(mut win) = cell.try_borrow_mut() {
                    let was_slider = win.state.dragging_slider.take().is_some();
                    let was_scrollbar = win.state.dragging_scrollbar.take().is_some();
                    let had_pressed = win.state.pressed.take().is_some();
                    if was_slider {
                        // Commit dirty-key JSON diff & indicator dots ONCE on slider release!
                        win.rebuild_layout();
                        win.invalidate(hwnd);
                    } else if had_pressed {
                        win.invalidate(hwnd);
                    }
                    was_slider || was_scrollbar
                } else {
                    false
                };
                if release_capture {
                    let _ = ReleaseCapture();
                }
                LRESULT(0)
            }
            _ => {
                let Ok(mut win) = cell.try_borrow_mut() else {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                };
                match msg {
                    WM_GETMINMAXINFO => {
                        if let Some(work) = monitor_work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) {
                            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                            mmi.ptMinTrackSize = settings_min_size(work, GetDpiForWindow(hwnd));
                        }
                        LRESULT(0)
                    }
                    WM_NCHITTEST => {
                        let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                        let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                        let mut pt = POINT { x: sx, y: sy };
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let scale = win.dpi / 96.0;
                        let dx = pt.x as f32 / scale;
                        let dy = pt.y as f32 / scale;

                        // 6 DIP outer resize edges when not maximized
                        if !IsZoomed(hwnd).as_bool() {
                            let b = 6.0;
                            let left = dx < b;
                            let right = dx >= win.client_w_dip - b;
                            let top = dy < b;
                            let bottom = dy >= win.client_h_dip - b;
                            if top && left { return LRESULT(HTTOPLEFT as isize); }
                            if top && right { return LRESULT(HTTOPRIGHT as isize); }
                            if bottom && left { return LRESULT(HTBOTTOMLEFT as isize); }
                            if bottom && right { return LRESULT(HTBOTTOMRIGHT as isize); }
                            if left { return LRESULT(HTLEFT as isize); }
                            if right { return LRESULT(HTRIGHT as isize); }
                            if top { return LRESULT(HTTOP as isize); }
                            if bottom { return LRESULT(HTBOTTOM as isize); }
                        }

                        // Draggable caption across Brand Header & empty Topbar areas (O(1) hit test!)
                        let in_caption_bar =
                            win.layout.brand_rect.contains(dx, dy)
                                || win.layout.topbar_rect.contains(dx, dy);
                        if in_caption_bar && !is_caption_bar_interactive_hit(&win.layout, dx, dy) {
                            return LRESULT(HTCAPTION as isize);
                        }
                        LRESULT(HTCLIENT as isize)
                    }

                    WM_MOUSEMOVE => {
                        if !win.tracking_mouse {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&mut tme);
                            win.tracking_mouse = true;
                        }
                        let scale = win.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;

                        if let Some(widx) = win.state.dragging_slider {
                            if win.update_slider_from_x(widx, px) {
                                win.invalidate(hwnd);
                            }
                            return LRESULT(0);
                        }
                        if let Some((start_my, start_sy)) = win.state.dragging_scrollbar {
                            if let (Some(track), Some(thumb)) =
                                (win.layout.scrollbar_track, win.layout.scrollbar_thumb)
                            {
                                let avail = (track.h - thumb.h).max(1.0);
                                let max_y =
                                    (win.layout.content_h - win.layout.content_viewport.h).max(0.0);
                                win.state.set_scroll_immediate(
                                    (start_sy + (py - start_my) * (max_y / avail)).clamp(0.0, max_y),
                                );
                                win.ensure_scroll_anim_timer(hwnd);
                                win.sync_scroll_only();
                                win.invalidate(hwnd);
                            }
                            return LRESULT(0);
                        }

                        let next_hover = hit_test_layout(&win.state, &win.layout, px, py);
                        if next_hover != win.state.hover {
                            win.state.hover = next_hover;
                            win.invalidate(hwnd);
                        }
                        LRESULT(0)
                    }
                    WM_MOUSELEAVE => {
                        win.tracking_mouse = false;
                        if win.state.hover.is_some() {
                            win.state.hover = None;
                            win.invalidate(hwnd);
                        }
                        LRESULT(0)
                    }
                    WM_SETCURSOR => {
                        if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                            let hc = match win.state.hover {
                                Some(HitTarget::TextInput(_)) | Some(HitTarget::TopbarSearch) => {
                                    win.cur_ibeam
                                }
                                Some(_) => win.cur_hand,
                                None => win.cur_arrow,
                            };
                            if !hc.is_invalid() {
                                SetCursor(Some(hc));
                                return LRESULT(1);
                            }
                        }
                        DefWindowProcW(hwnd, msg, wparam, lparam)
                    }
                    WM_LBUTTONDBLCLK => {
                        let scale = win.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                        let in_cap = win.layout.brand_rect.contains(px, py)
                            || win.layout.topbar_rect.contains(px, py);
                        if in_cap && hit_test_layout(&win.state, &win.layout, px, py).is_none() {
                            win.pending_actions
                                .push_back(DeferredAction::ToggleMaximizeWindow);
                        }
                        LRESULT(0)
                    }
                    WM_MOUSEWHEEL => {
                        let mut total_delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut extra = MSG::default();
                        while PeekMessageW(&mut extra, Some(hwnd), WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE).as_bool() {
                            total_delta += ((extra.wParam.0 >> 16) & 0xFFFF) as i16 as f32;
                        }
                        let steps = total_delta / 120.0;
                        if let Some(ref mut dd) = win.state.open_dropdown {
                            let max_off = dd.options.len().saturating_sub(dd.visible_rows);
                            let step_rows = steps.abs().round().max(1.0) as usize;
                            if steps < 0.0 {
                                dd.scroll_idx = (dd.scroll_idx + step_rows).min(max_off);
                            } else if steps > 0.0 {
                                dd.scroll_idx = dd.scroll_idx.saturating_sub(step_rows);
                            }
                            win.invalidate(hwnd);
                            return LRESULT(0);
                        }
                        let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                        let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                        let mut pt = POINT { x: sx, y: sy };
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let scale = win.dpi / 96.0;
                        let dx = pt.x as f32 / scale;
                        let dy = pt.y as f32 / scale;
                        if win.reduced_motion {
                            if win.layout.sidebar_nav_viewport.contains(dx, dy) {
                                win.state.nav_scroll_y -= steps * 36.0;
                                win.state.target_nav_scroll_y = win.state.nav_scroll_y;
                            } else {
                                win.state.scroll_y -= steps * 54.0;
                                win.state.target_scroll_y = win.state.scroll_y;
                            }
                            win.sync_scroll_only();
                        } else {
                            let max_y = (win.layout.content_h - win.layout.content_viewport.h).max(0.0);
                            let max_nav = (win.layout.nav_content_h - win.layout.sidebar_nav_viewport.h).max(0.0);
                            if win.layout.sidebar_nav_viewport.contains(dx, dy) {
                                win.state.target_nav_scroll_y =
                                    (win.state.target_nav_scroll_y - steps * 42.0).clamp(0.0, max_nav);
                            } else {
                                win.state.target_scroll_y =
                                    (win.state.target_scroll_y - steps * 64.0).clamp(0.0, max_y);
                            }
                            // Take an immediate micro-step so the very first frame moves with 0 ms delay!
                            let _ = win.state.step_smooth_scroll(1.0 / 90.0, max_y, max_nav);
                            win.sync_scroll_only();
                            win.ensure_scroll_anim_timer(hwnd);
                        }
                        win.invalidate(hwnd);
                        LRESULT(0)
                    }
                    WM_CHAR => {
                        win.handle_char(hwnd, (wparam.0 & 0xFFFF) as u16);
                        LRESULT(0)
                    }
                    WM_KEYDOWN => {
                        win.handle_keydown(hwnd, (wparam.0 & 0xFFFF) as u16);
                        LRESULT(0)
                    }
                    WM_TIMER => {
                        if wparam.0 == TIMER_SCROLL_ANIM_ID {
                            let now = Instant::now();
                            let dt = win
                                .last_scroll_tick
                                .map(|t| now.saturating_duration_since(t).as_secs_f32())
                                .unwrap_or(1.0 / 120.0);
                            win.last_scroll_tick = Some(now);
                            let max_y = (win.layout.content_h - win.layout.content_viewport.h).max(0.0);
                            let max_nav = (win.layout.nav_content_h - win.layout.sidebar_nav_viewport.h).max(0.0);
                            let more = win.state.step_smooth_scroll(dt, max_y, max_nav);
                            win.sync_scroll_only();
                            if !more {
                                win.ensure_scroll_anim_timer(hwnd);
                            }
                            win.invalidate(hwnd);
                        } else if wparam.0 == TIMER_CARET_ID {
                            win.state.caret_visible = !win.state.caret_visible;
                            win.invalidate(hwnd);
                        } else if wparam.0 == TIMER_TOAST_ID {
                            let _ = KillTimer(Some(hwnd), TIMER_TOAST_ID);
                            win.state.toast = None;
                            win.invalidate(hwnd);
                        }
                        LRESULT(0)
                    }
                    WM_ACTIVATE => {
                        if wparam.0 & 0xffff == 0 {
                            win.set_recording_hotkey(None);
                        }
                        win.invalidate(hwnd);
                        LRESULT(0)
                    }
                    WM_CLOSE => {
                        win.set_recording_hotkey(None);
                        win.closed = true;
                        LRESULT(0)
                    }
                    WM_DESTROY => {
                        win.closed = true;
                        LRESULT(0)
                    }
                    _ => {
                        // DefWindowProcW dispatches WM_SIZE from WM_WINDOWPOSCHANGED, and runs
                        // the modal move/resize loop for caption drags.
                        drop(win);
                        DefWindowProcW(hwnd, msg, wparam, lparam)
                    }
                }
            }
        }
    }
}

// ============================================================================
// 6. Offline HiDPI WIC Direct2D 1.1 Screenshot Preview Renderer (`--preview-settings`)
// ============================================================================

/// Renders the exact Direct2D 1.1 + DirectWrite Liquid Glass Settings UI offscreen at
/// `1020 × 700 DIP @ 150% DPI` (`1530 × 1050` px) onto an `IWICBitmap` render target and
/// writes a crisp PNG to `out_path`. Releases every COM interface cleanly before returning!
pub fn render_settings_preview_png(
    config: &AppConfig,
    out_path: &Path,
    dark_override: Option<bool>,
    tab_index: usize,
) -> Result<(), SettingsUiError> {
    let tab = SETTINGS_TABS
        .get(tab_index.min(SETTINGS_TABS.len() - 1))
        .map(|t| t.id)
        .unwrap_or(SettingsTabId::System);

    let dpi = 144.0f32; // 150% crisp HiDPI
    let scale = dpi / 96.0;
    let px_w = (DEFAULT_WIN_W * scale).round() as u32; // 1530
    let px_h = (DEFAULT_WIN_H * scale).round() as u32; // 1050

    let mut state = SettingsUiState::new(
        config.clone(),
        tab,
        dark_override,
        false,
        "已接管 PrintScreen (Win11 截图工具占用已关闭)".into(),
        4_380,
        3_120,
    );
    state.hw_encoders = Some(vec![
        "NVIDIA NVENC H.264 (Hardware)".into(),
        "Intel QuickSync H.264 (Hardware)".into(),
    ]);
    // SAFETY: Creates isolated WIC + D2D1.1 + DirectWrite COM objects, renders, extracts RGBA, and drops all COM objects strictly BEFORE CoUninitialize!
    let rgba = unsafe {
        let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let com_owned = com_hr.is_ok();
        if !com_owned && com_hr != RPC_E_CHANGED_MODE {
            return Err(SettingsUiError::Window(format!(
                "CoInitializeEx 失败: {com_hr:?}"
            )));
        }

        let render_res = (|| -> Result<Vec<u8>, SettingsUiError> {
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(
                    |e| SettingsUiError::Window(format!("创建 WIC 工厂失败: {e}")),
                )?;
            let bmp = wic
                .CreateBitmap(px_w, px_h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
                .map_err(|e| SettingsUiError::Window(format!("创建 WIC 位图失败: {e}")))?;

            let opts = D2D1_FACTORY_OPTIONS {
                debugLevel: D2D1_DEBUG_LEVEL_NONE,
            };
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&opts))
                    .map_err(|e| SettingsUiError::Window(format!("D2D1CreateFactory 失败: {e}")))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| SettingsUiError::Window(format!("DWriteCreateFactory 失败: {e}")))?;
            let fonts = FontSet::create(&dwrite, &config.appearance.theme_font)?;
            let layout = layout_with_fonts(&state, DEFAULT_WIN_W, DEFAULT_WIN_H, &fonts);

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt: ID2D1RenderTarget = d2d_factory
                .CreateWicBitmapRenderTarget(&bmp, &rt_props)
                .map_err(|e| {
                    SettingsUiError::Window(format!("CreateWicBitmapRenderTarget 失败: {e}"))
                })?;

            let mut cache = D2dSettingsCache::create(&rt, &d2d_factory)
                .ok_or_else(|| SettingsUiError::Window("初始化 D2dSettingsCache 失败".into()))?;
            paint_settings_frame(&rt, &mut cache, &dwrite, &fonts, &state, &layout, scale, false)?;

            // Drop cache, render target & fonts strictly BEFORE locking WIC bitmap for readback!
            drop(cache);
            drop(rt);
            drop(fonts);

            let rc = WICRect {
                X: 0,
                Y: 0,
                Width: px_w as i32,
                Height: px_h as i32,
            };
            let lock = bmp
                .Lock(&rc, WICBitmapLockRead.0 as u32)
                .map_err(|e| SettingsUiError::Window(format!("锁定 WIC 位图失败: {e}")))?;
            let stride = lock
                .GetStride()
                .map_err(|e| SettingsUiError::Window(format!("GetStride 失败: {e}")))?
                as usize;
            let mut buf_size = 0u32;
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            lock.GetDataPointer(&mut buf_size, &mut data_ptr)
                .map_err(|e| SettingsUiError::Window(format!("GetDataPointer 失败: {e}")))?;

            let src = std::slice::from_raw_parts(data_ptr, buf_size as usize);
            let mut out = vec![0u8; (px_w as usize) * (px_h as usize) * 4];
            for y in 0..px_h as usize {
                let row_src = &src[y * stride..y * stride + (px_w as usize) * 4];
                let row_dst = &mut out[y * (px_w as usize) * 4..(y + 1) * (px_w as usize) * 4];
                for x in 0..px_w as usize {
                    let b = row_src[x * 4];
                    let g = row_src[x * 4 + 1];
                    let r = row_src[x * 4 + 2];
                    let a = row_src[x * 4 + 3];
                    if a == 255 {
                        row_dst[x * 4] = r;
                        row_dst[x * 4 + 1] = g;
                        row_dst[x * 4 + 2] = b;
                        row_dst[x * 4 + 3] = 255;
                    } else if a == 0 {
                        row_dst[x * 4..x * 4 + 4].fill(0);
                    } else {
                        let af = a as f32 / 255.0;
                        row_dst[x * 4] = ((r as f32 / af).round()).clamp(0.0, 255.0) as u8;
                        row_dst[x * 4 + 1] = ((g as f32 / af).round()).clamp(0.0, 255.0) as u8;
                        row_dst[x * 4 + 2] = ((b as f32 / af).round()).clamp(0.0, 255.0) as u8;
                        row_dst[x * 4 + 3] = a;
                    }
                }
            }
            drop(lock);
            drop(bmp);
            drop(dwrite);
            drop(d2d_factory);
            drop(wic);
            Ok(out)
        })();

        if com_owned {
            CoUninitialize();
        }
        render_res?
    };

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::File::create(out_path)
        .map_err(|e| SettingsUiError::Other(format!("创建 PNG 预览文件失败: {e}")))?;
    let writer = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, px_w, px_h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| SettingsUiError::Other(format!("写入 PNG 文件头失败: {e}")))?;
    png_writer
        .write_image_data(&rgba)
        .map_err(|e| SettingsUiError::Other(format!("写入 PNG 像素数据失败: {e}")))?;
    Ok(())
}

// ============================================================================
// Win32 Native Helpers (Clipboard, Color Picker, Folder Browser, Conf Dialogs)
// ============================================================================

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_win32_clipboard_text(owner: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return None;
        }
        let result = (|| -> Option<String> {
            let h = GetClipboardData(CF_UNICODETEXT_ID).ok()?;
            let ptr = GlobalLock(windows::Win32::Foundation::HGLOBAL(h.0)) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 65_536 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(h.0));
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn write_win32_clipboard_text(owner: HWND, text: &str) -> bool {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else {
            return false;
        };
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);
        let copied = if OpenClipboard(Some(owner)).is_ok() {
            let ok = EmptyClipboard().is_ok()
                && SetClipboardData(CF_UNICODETEXT_ID, Some(HANDLE(hmem.0))).is_ok();
            let _ = CloseClipboard();
            ok
        } else {
            false
        };
        // Ownership transfers to the system only when SetClipboardData succeeds.
        if !copied {
            let _ = GlobalFree(Some(hmem));
        }
        copied
    }
}

fn choose_color_win32(owner: HWND, initial: RgbaColor, style: DialogStyle) -> Option<RgbaColor> {
    let mut custom_colors = [COLORREF(0x00FFFFFF); 16];
    let init_ref = COLORREF(
        (initial.r as u32) | ((initial.g as u32) << 8) | ((initial.b as u32) << 16),
    );
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: init_ref,
        lpCustColors: custom_colors.as_mut_ptr(),
        Flags: if style == DialogStyle::Classic { CC_RGBINIT } else { CC_RGBINIT | CC_FULLOPEN },
        ..Default::default()
    };
    let ok = unsafe { ChooseColorW(&mut cc).as_bool() };
    if ok {
        let v = cc.rgbResult.0;
        Some(RgbaColor::rgb(
            (v & 0xFF) as u8,
            ((v >> 8) & 0xFF) as u8,
            ((v >> 16) & 0xFF) as u8,
        ))
    } else {
        None
    }
}

fn browse_folder_win32(owner: HWND, title: &str) -> Option<PathBuf> {
    unsafe {
        let modern = (|| -> Option<PathBuf> {
            let dlg: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let opts = dlg.GetOptions().ok()?;
            dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
            let title_w = to_wide(title);
            let _ = dlg.SetTitle(PCWSTR(title_w.as_ptr()));
            dlg.Show(Some(owner)).ok()?;
            let item = dlg.GetResult().ok()?;
            let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = pwstr.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(pwstr.0 as *const c_void));
            path
        })();
        if modern.is_some() {
            return modern;
        }
        let title_w = to_wide(title);
        let bi = BROWSEINFOW {
            hwndOwner: owner,
            lpszTitle: PCWSTR(title_w.as_ptr()),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            ..Default::default()
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
        CoTaskMemFree(Some(pidl as *const c_void));
        if ok {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
        } else {
            None
        }
    }
}

fn open_uri_or_folder_win32(owner: HWND, target: &str) {
    let verb = to_wide("open");
    let target_w = to_wide(target);
    unsafe {
        let _ = ShellExecuteW(
            Some(owner),
            PCWSTR(verb.as_ptr()),
            PCWSTR(target_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn browse_save_conf(owner: HWND) -> Option<PathBuf> {
    let filter: Vec<u16> = "Pip 点影 配置文件 (*.swiftconf)\0*.swiftconf\0PixPin 配置文件 (*.pixconf)\0*.pixconf\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext = to_wide("swiftconf");
    let mut buf = vec![0u16; 1024];
    for (dst, src) in buf.iter_mut().zip("swiftpin.swiftconf".encode_utf16()) {
        *dst = src;
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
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

fn browse_open_conf(owner: HWND) -> Option<PathBuf> {
    let filter: Vec<u16> = "Pip 点影 / PixPin 配置文件 (*.swiftconf;*.pixconf)\0*.swiftconf;*.pixconf\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut buf = vec![0u16; 1024];
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let ok = unsafe { GetOpenFileNameW(&mut ofn).as_bool() };
    if ok {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    } else {
        None
    }
}

// ============================================================================
// 7. Unit Tests (All Legacy Tests Preserved + Liquid Glass & Preview Tests)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s3_sync_backend_fields_flush_bucket_and_region() {
        let mut backend = CloudSyncBackend::S3 {
            endpoint: String::new(),
            bucket: String::new(),
            region: "us-east-1".into(),
            access_key: String::new(),
            secret_key: String::new(),
            object_key: "swiftpin_cloud_sync.json".into(),
        };
        apply_sync_backend_fields(
            &mut backend,
            "https://s3.example.com",
            "AKIA123",
            "SECRET456",
            "swiftpin-bucket",
            "ap-northeast-1",
        );
        assert_eq!(
            backend,
            CloudSyncBackend::S3 {
                endpoint: "https://s3.example.com".into(),
                bucket: "swiftpin-bucket".into(),
                region: "ap-northeast-1".into(),
                access_key: "AKIA123".into(),
                secret_key: "SECRET456".into(),
                object_key: "swiftpin_cloud_sync.json".into(),
            }
        );
    }

    #[test]
    fn all_13_settings_tabs_and_chinese_metadata_complete() {
        let tabs = settings_tabs();
        assert_eq!(tabs.len(), 13);
        let unique_ids: BTreeSet<&str> = tabs.iter().map(|t| t.key).collect();
        assert_eq!(unique_ids.len(), 13);
        assert_eq!(tabs[0].id, SettingsTabId::System);
        assert_eq!(tabs[0].title_zh, "系统");
        assert_eq!(tabs[1].title_zh, "外观");
        assert_eq!(tabs[2].title_zh, "截图");
        assert_eq!(tabs[3].title_zh, "贴图");
        assert_eq!(tabs[4].title_zh, "标注");
        assert_eq!(tabs[5].title_zh, "保存");
        assert_eq!(tabs[6].id, SettingsTabId::PinMouse);
        assert_eq!(tabs[6].title_zh, "鼠标");
        assert_eq!(tabs[7].id, SettingsTabId::GlobalMouse);
        assert_eq!(tabs[7].title_zh, "全局鼠标");
        assert_eq!(tabs[8].title_zh, "快捷键 / 动作");
        assert_eq!(tabs[9].title_zh, "内置快捷键");
        assert_eq!(tabs[10].title_zh, "脚本");
        assert_eq!(tabs[11].title_zh, "导出 / 导入与同步");
        assert_eq!(tabs[12].id, SettingsTabId::Performance);
        assert_eq!(tabs[12].title_zh, "性能与关于");

        let cfg = AppConfig::default();
        let pin_rows = pin_mouse_binding_rows(&cfg.pin_mouse);
        assert_eq!(pin_rows.len(), 18);
        assert_eq!(pin_rows[0].1, "缩放");
        assert!(detect_pin_mouse_conflicts(&cfg.pin_mouse).is_empty());

        let gm_rows = global_mouse_gesture_rows(&cfg.global_mouse);
        assert_eq!(gm_rows.len(), 10);
        assert_eq!(gm_rows[0].1, "截图并贴图");

        let pages = builtin_shortcut_pages(&cfg.builtin_shortcuts);
        assert_eq!(pages.len(), 8);
        assert!(pages[0].0.contains("截图与贴图共用"));

        assert!(script_api_reference_text().contains("destoryAllPin"));
        assert!(script_api_reference_text().contains("toggleWindowTopmostUnderMouse"));
        assert!(script_api_reference_text().contains("常用示例"));
        assert_eq!(translation_lang_label_zh("zh-Hans"), "简体中文");
        assert_eq!(translation_lang_label_zh("en"), "英语");
        assert_eq!(resolve_ui_font_family(""), "Microsoft YaHei UI");
    }

    #[test]
    fn dirty_field_detection_bold_toggle_and_restore_page_defaults() {
        let mut cfg = AppConfig::default();
        assert!(modified_config_keys(&cfg).is_empty());

        cfg.appearance.selection_border_width = 10;
        cfg.screenshot.history_limit = 500;
        cfg.performance.residency = ResidencyProfile::HotStandby;

        let dirty = modified_config_keys(&cfg);
        assert!(dirty.contains(&"appearance.selection_border_width".to_string()));
        assert!(dirty.contains(&"screenshot.history_limit".to_string()));
        assert!(dirty.contains(&"performance.residency".to_string()));

        assert!(should_bold_setting_key(&cfg, "appearance.selection_border_width"));
        assert!(!should_bold_setting_key(&cfg, "pin.wheel_zoom_step_percent"));

        cfg.sync.bold_non_default_items = false;
        assert!(!should_bold_setting_key(&cfg, "appearance.selection_border_width"));

        restore_page_defaults(&mut cfg, SettingsTabId::Appearance);
        assert_eq!(
            cfg.appearance.selection_border_width,
            AppearanceSettings::default().selection_border_width
        );
        assert_eq!(cfg.screenshot.history_limit, 500);
        assert_eq!(cfg.performance.residency, ResidencyProfile::HotStandby);

        restore_all_defaults(&mut cfg);
        assert!(modified_config_keys(&cfg).is_empty());
    }

    #[test]
    fn running_capture_changes_merge_without_discarding_unsaved_settings() {
        let previous = AppConfig::default();
        let mut draft = previous.clone();
        draft.screenshot.history_limit = 377;
        draft.global_mouse.capture_and_pin = MouseChord::NONE;
        let mut current = previous.clone();
        current.system.floating_ball_pos = Some((-456, 78));
        apply_toolbar_icon_size_px(&mut current, 31);
        merge_runtime_changes(&mut draft, &previous, &current);
        assert_eq!(draft.system.floating_ball_pos, Some((-456, 78)));
        assert_eq!(draft.screenshot.toolbar_modules.icon_size_px, 31);
        assert_eq!(draft.screenshot.history_limit, 377);
        assert_eq!(draft.global_mouse.capture_and_pin, MouseChord::NONE);
    }

    #[test]
    fn global_mouse_editor_rejects_clicks_and_duplicate_bindings_and_reports_no_bindings() {
        let mut gm = GlobalMouseSettings::default();
        assert_eq!(validate_global_gestures(&gm), Ok(3));
        gm.capture_and_copy = parse_mouse_chord("Alt+滚轮");
        assert!(validate_global_gestures(&gm).unwrap_err().contains("拖动"));
        gm.capture_and_copy = gm.capture_and_pin;
        assert!(validate_global_gestures(&gm).unwrap_err().contains("重复"));
        gm.capture_and_copy = MouseChord::NONE;
        gm.capture_and_pin = MouseChord::NONE;
        gm.capture_and_copy_text = MouseChord::NONE;
        assert_eq!(validate_global_gestures(&gm), Ok(0));
        assert!(!crate::global_mouse::has_any_enabled_gesture(&gm));
        gm.capture_formula = parse_mouse_chord("Win+左键单击");
        assert!(!crate::global_mouse::has_any_enabled_gesture(&gm));
    }

    #[test]
    fn mouse_chord_format_parse_bilingual_and_conflict_detection() {
        let chord = parse_mouse_chord("Ctrl+Shift+RightDrag");
        assert_eq!(format_mouse_chord(chord), "Ctrl+Shift+RightDrag");
        assert_eq!(format_mouse_chord_zh(chord), "Ctrl+Shift+右键拖动");
        assert_eq!(parse_mouse_chord("Ctrl+Shift+右键拖动"), chord);
        assert_eq!(parse_mouse_chord("None"), MouseChord::NONE);
        assert_eq!(parse_mouse_chord("无"), MouseChord::NONE);
        assert_eq!(format_mouse_chord_zh(MouseChord::NONE), "无");

        let mut bindings = PinMouseBindings::default();
        bindings.destroy_pin = bindings.close_pin;
        let conflicts = detect_pin_mouse_conflicts(&bindings);
        assert_eq!(conflicts.len(), 1);

        let parsed_color = parse_rgba_hex("#0485F7", 255).unwrap();
        assert_eq!(format_rgba_hex(parsed_color, false), "#0485F7");
        let parsed_alpha = parse_rgba_hex("#00000078", 255).unwrap();
        assert_eq!(format_rgba_hex(parsed_alpha, true), "#00000078");
    }

    #[test]
    fn hotkey_recorder_prtsc_conflict_detection_and_folder_template_helpers() {
        assert_eq!(
            format_recorded_hotkey(VK_SNAPSHOT.0, false, false, false, false, false),
            Some("PrtSc".into())
        );
        assert_eq!(
            format_recorded_hotkey(b'S' as u16, false, true, false, true, false),
            Some("Shift+Win+S".into())
        );
        assert_eq!(
            format_recorded_hotkey(0x74, false, false, false, false, false),
            Some("F5".into())
        );
        assert_eq!(
            format_recorded_hotkey(VK_SHIFT.0, false, true, false, false, false),
            None
        );

        let cfg = AppConfig::default();
        assert!(find_action_hotkey_conflict(&cfg.shortcuts.actions, 0, "PrtSc").is_some());
        assert!(find_action_hotkey_conflict(&cfg.shortcuts.actions, 0, "Ctrl+Alt+F9").is_none());
        assert!(find_builtin_shortcut_conflict(&cfg.builtin_shortcuts.shared, "save", "Ctrl+C").is_some());

        let replaced = replace_template_directory(
            r"$MyPictures$\SwiftPin\$yyyy-MM-dd$.png",
            Path::new(r"D:\Captures"),
        );
        assert_eq!(replaced, r"D:\Captures\$yyyy-MM-dd$.png");

        let mut pm = PinMouseBindings::default();
        pm.close_pin = MouseChord {
            modifiers: ModifierKeys::default(),
            trigger: MouseTrigger::LeftClick,
        };
        let pm_msg = validate_pin_mouse_status(&pm);
        assert!(pm_msg.contains("不支持无修饰左键单击"), "Unexpected msg: {pm_msg}");

        let mut gm = GlobalMouseSettings::default();
        gm.capture_and_save = MouseChord {
            modifiers: ModifierKeys::default(),
            trigger: MouseTrigger::LeftDrag,
        };
        let gm_msg = validate_global_mouse_status(&gm);
        assert!(gm_msg.contains("全局手势必须包含修饰键"), "Unexpected msg: {gm_msg}");
    }

    #[test]
    fn settings_bounds_follow_signed_work_areas_and_target_dpi() {
        let left = RECT { left: -2520, top: -160, right: -40, bottom: 1120 };
        for dpi in [96, 120, 144, 192] {
            let r = fit_settings_rect(left, dpi, None);
            assert_eq!(r.right - r.left, 1020 * dpi as i32 / 96);
            assert_eq!(r.bottom - r.top, (700 * dpi as i32 / 96).min(1280));
            assert!(((r.left - left.left) - (left.right - r.right)).abs() <= 1);
            assert!(((r.top - left.top) - (left.bottom - r.bottom)).abs() <= 1);
        }
        let small = RECT { left: 60, top: -730, right: 1084, bottom: -40 };
        let suggested = fit_settings_rect(left, 96, None);
        assert_eq!(settings_min_size(small, 192), POINT { x: 1024, y: 690 });
        assert_eq!(fit_settings_rect(small, 192, Some(suggested)), small);
        let back = fit_settings_rect(left, 120, Some(small));
        assert_eq!((back.right, back.top), (left.right, left.top));
        assert_eq!((back.right - back.left, back.bottom - back.top), (1025, 700));
    }

    #[test]
    fn small_work_areas_fit_all_tabs_and_font_metrics() {
        let factory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.unwrap();
        let fonts = FontSet::create(&factory, "Microsoft YaHei UI").unwrap();
        let mut name = [0; 64];
        unsafe { fonts.desc.GetFontFamilyName(&mut name) }.unwrap();
        assert_eq!(String::from_utf16_lossy(&name).trim_end_matches('\0'), "Microsoft YaHei UI");
        let mut failures = BTreeSet::new();
        for (width, height, dpi) in [(1024, 704, 96), (1024, 704, 120), (1024, 704, 144),
                                     (1200, 680, 192), (1024, 704, 192), (800, 550, 192)] {
            let work = RECT { left: -width, top: 0, right: 0, bottom: height };
            let r = fit_settings_rect(work, dpi, None);
            let dip = |px| px as f32 * 96.0 / dpi as f32;
            for tab in settings_tabs() {
                let mut state = SettingsUiState::new(AppConfig::default(), tab.id, Some(true), false, "已就绪".into(), 4096, 2048);
                let p = layout_with_fonts(&state, dip(r.right - r.left), dip(r.bottom - r.top), &fonts);
                let vp = p.content_viewport;
                let mut end = p.bottom_bar.x;
                for (btn, label, hit) in [
                    (p.btn_restore_page, "恢复本页默认", HitTarget::BottomRestorePage),
                    (p.btn_restore_all, "恢复所有默认", HitTarget::BottomRestoreAll),
                    (p.btn_cancel, "取消", HitTarget::BottomCancel),
                    (p.btn_apply, "应用", HitTarget::BottomApply),
                    (p.btn_ok, "确定", HitTarget::BottomOk),
                ] {
                    assert!(btn.x >= end && btn.right() <= p.bottom_bar.right() && btn.bottom() <= p.win_h);
                    assert!(btn.w >= fonts.width(label, &fonts.body_center), "{label} {btn:?}");
                    assert_eq!(hit_test_layout(&state, &p, btn.x + btn.w / 2.0, btn.y + 16.0), Some(hit));
                    end = btn.right();
                }
                assert!(p.search_rect.x >= vp.x && p.search_rect.right() <= p.topbar_theme_track.x);
                assert!(p.topbar_theme_track.right() <= p.caption_min.x && p.caption_close.right() <= vp.right());
                assert!(p.nav_rects.last().unwrap().bottom() <= p.sidebar_nav_viewport.y + p.nav_content_h);
                for card in &p.cards {
                    let w = card.rect.w - 2.0 * CARD_PAD_X - card.badge.map_or(0.0, chip_width);
                    if fonts.width(&card.title, &fonts.card_title) > w {
                        failures.insert(format!("card {} at {width}/{dpi}: {w}", card.title));
                    }
                }
                let mut bottom = 0.0;
                for (idx, w) in p.widgets.iter().enumerate() {
                    let (row, cr) = (w.row_rect, w.ctrl_rect);
                    assert!(row.y >= bottom && row.bottom() <= p.content_h && row.x >= vp.x && row.right() <= vp.right());
                    assert!(cr.x >= row.x && cr.right() <= row.right() && cr.y >= row.y && cr.bottom() <= row.bottom());
                    bottom = row.bottom();
                    let (title, desc) = w.label_rects();
                    if !w.label.is_empty() {
                        assert!(title.right() <= cr.x || title.bottom() <= cr.y);
                        for fmt in [&fonts.row_title, &fonts.row_title_bold] {
                            let size = fonts.measure(&w.label, fmt, title.w);
                            assert!(size.width <= title.w && size.height <= title.h, "{}", w.label);
                        }
                    }
                    if !w.desc.is_empty() {
                        assert!(desc.right() <= cr.x || desc.bottom() <= cr.y);
                        assert!(fonts.measure(&w.desc, &fonts.desc, desc.w).height <= desc.h, "{}", w.label);
                    }
                    let mut check_hit = |rect: Rect, hit| {
                        assert!(rect.right() <= cr.right() + 0.01 && rect.bottom() <= cr.bottom());
                        let y = rect.y + rect.h / 2.0;
                        state.scroll_y = (y - vp.h / 2.0).clamp(0.0, (p.content_h - vp.h).max(0.0));
                        assert_eq!(hit_test_layout(&state, &p, rect.x + rect.w / 2.0, y + vp.y - state.scroll_y), Some(hit));
                    };
                    match &w.kind {
                        WidgetKind::ButtonRow { buttons } => {
                            for (label, _, action, rect) in buttons {
                                assert!(fonts.width(label, &fonts.small_center) <= rect.w, "{label}");
                                check_hit(*rect, HitTarget::ActionBtn(*action));
                            }
                        }
                        WidgetKind::StatusBanner { text, text_rect, action_btn, .. } => {
                            assert!(fonts.desc_height(text, text_rect.w) <= text_rect.h);
                            if let Some((label, _, action, rect)) = action_btn {
                                assert!(text_rect.right() <= rect.x || text_rect.bottom() <= rect.y);
                                assert!(fonts.width(label, &fonts.body_center) <= rect.w, "{label}");
                                check_hit(*rect, HitTarget::ActionBtn(*action));
                            }
                        }
                        WidgetKind::ChoiceCards { cards, .. } => {
                            for (i, (card, cell)) in cards.iter().enumerate() {
                                assert!(fonts.desc_height(card.subtitle, cell.w - 24.0) <= cell.h - 52.0);
                                check_hit(*cell, HitTarget::ChoiceCard(idx, i));
                            }
                        }
                        WidgetKind::ToolbarIconSizeSlider { .. } => {
                            for (size, _, rect) in toolbar_icon_slider_geometry(cr).1 {
                                check_hit(rect, HitTarget::ToolbarSizeChip(idx, size));
                            }
                        }
                        WidgetKind::Dropdown { options, menu_width, .. } => {
                            let anchor = cr.offset_y(vp.y + vp.h / 2.0 - cr.y);
                            let (menu, _) = dropdown_menu(anchor, vp, options.len(), *menu_width);
                            assert!(menu.x >= vp.x && menu.right() <= vp.right());
                            assert!(menu.y >= vp.y && menu.bottom() <= vp.bottom());
                            for opt in options {
                                assert!(fonts.width(opt, &fonts.body_med) <= cr.w - 30.0, "{opt}");
                                assert!(fonts.width(opt, &fonts.row_title_bold) <= menu.w - 40.0, "{opt}");
                            }
                        }
                        WidgetKind::CodeBox { text, .. } => {
                            assert!(fonts.measure(text, &fonts.mono, cr.w - 24.0).height <= cr.h - 20.0);
                        }
                        _ => {}
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn liquid_glass_layout_covers_all_13_tabs_and_cross_tab_search() {
        let cfg = AppConfig::default();
        for tab in settings_tabs() {
            let state = SettingsUiState::new(
                cfg.clone(),
                tab.id,
                Some(true),
                false,
                "已就绪".into(),
                4096,
                2048,
            );
            let layout = build_page_layout(&state, DEFAULT_WIN_W, DEFAULT_WIN_H);
            assert_eq!(layout.nav_rects.len(), 13);
            assert!(!layout.cards.is_empty(), "Tab {:?} must emit glass cards", tab.id);
            assert!(!layout.widgets.is_empty(), "Tab {:?} must emit widgets", tab.id);
            assert_eq!(
                hit_test_layout(&state, &layout, layout.btn_ok.x + 10.0, layout.btn_ok.y + 10.0),
                Some(HitTarget::BottomOk)
            );
        }

        // Cross-tab search from Tab 1 finds Tab 9's PrtSc setting
        let mut search_state = SettingsUiState::new(
            cfg,
            SettingsTabId::System,
            Some(true),
            false,
            "已就绪".into(),
            4096,
            2048,
        );
        search_state.search_query = "PrintScreen".into();
        let search_layout = build_page_layout(&search_state, DEFAULT_WIN_W, DEFAULT_WIN_H);
        assert!(search_layout.widgets.iter().any(|w| w.label.contains("PrintScreen")));

        // Verify all 3 dark ambient glass tints + light theme tokens resolve distinctly
        let dusk = GlassTheme::resolve(true, DarkGlassTint::Dusk);
        let titanium = GlassTheme::resolve(true, DarkGlassTint::Titanium);
        let warm = GlassTheme::resolve(true, DarkGlassTint::Warm);
        let light = GlassTheme::resolve(false, DarkGlassTint::Dusk);
        assert!(dusk.is_dark && titanium.is_dark && warm.is_dark && !light.is_dark);
        assert_ne!(dusk.accent.r, warm.accent.r);
        assert_ne!(dusk.shell_base[0].b, titanium.shell_base[0].b);
    }

    #[test]
    fn offline_preview_png_renders_150pct_hidpi_cleanly() {
        let tmp = std::env::temp_dir().join(format!("swiftpin_glass_preview_{}.png", uuid::Uuid::new_v4()));
        let cfg = AppConfig::default();
        for index in [1, 7, 10] {
            render_settings_preview_png(&cfg, &tmp, Some(index != 7), index).expect("render settings preview PNG");
            let bytes = std::fs::read(&tmp).expect("read rendered PNG");
            assert!(bytes.len() > 20_000, "PNG should contain rich rendered pixels");
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        }
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn draft_input_editing_preserves_partial_chords_numbers_csv_select_all_and_hotkey_kbd_click() {
        let mut state = SettingsUiState::new(
            AppConfig::default(),
            SettingsTabId::GlobalMouse,
            Some(true),
            false,
            "已就绪".into(),
            4096,
            2048,
        );

        // 1. Mouse chord partial typing does NOT collapse to "无" mid-edit, and commits cleanly
        state.focus_input(InputId::GlobalMouse(3));
        assert!(state.edit_focused_select_all());
        for c in "Win+左键".chars() {
            assert!(state.edit_focused_insert_char(c));
        }
        assert_eq!(state.get_input_value(InputId::GlobalMouse(3)), "Win+左键");
        for c in "拖动".chars() {
            assert!(state.edit_focused_insert_char(c));
        }
        assert_eq!(state.get_input_value(InputId::GlobalMouse(3)), "Win+左键拖动");
        state.blur_input();
        assert_eq!(
            format_mouse_chord_zh(state.config.global_mouse.capture_and_quick_save),
            "Win+左键拖动"
        );

        // 2. Numeric input backspace & typing (e.g. "800" -> "80" -> "600") does NOT get stuck at 120
        state.focus_input(InputId::PinPlainTextMaxWidth);
        assert_eq!(state.get_input_value(InputId::PinPlainTextMaxWidth), "800");
        assert!(state.edit_focused_backspace());
        assert_eq!(state.get_input_value(InputId::PinPlainTextMaxWidth), "80");
        assert!(state.edit_focused_select_all());
        assert!(state.edit_focused_paste("600"));
        state.blur_input();
        assert_eq!(state.config.pin.plain_text_max_width, 600);

        // 3. CSV ignore apps preserves trailing comma and spaces while typing
        state.focus_input(InputId::GlobalMouseIgnoreApps);
        assert!(state.edit_focused_paste("code.exe, "));
        assert_eq!(state.get_input_value(InputId::GlobalMouseIgnoreApps), "code.exe, ");
        assert!(state.edit_focused_paste("notepad.exe"));
        state.blur_input();
        assert_eq!(
            state.config.global_mouse.ignore_apps,
            vec!["code.exe".to_string(), "notepad.exe".to_string()]
        );

        // 4. Built-in action display name respects custom rename
        state.active_tab = SettingsTabId::ShortcutsActions;
        state.selected_action_idx = 0;
        state.focus_input(InputId::ActionName);
        assert!(state.edit_focused_select_all());
        assert!(state.edit_focused_paste("极速截屏"));
        state.blur_input();
        assert_eq!(state.get_input_value(InputId::ActionName), "极速截屏");
        assert_eq!(state.config.shortcuts.actions[0].name, "极速截屏");

        // The action name and chord are both direct entry points without scrolling.
        state.set_scroll_immediate(0.0);
        let layout = build_page_layout(&state, DEFAULT_WIN_W, DEFAULT_WIN_H);
        let list = layout.widgets.iter().find(|w| matches!(w.kind, WidgetKind::SelectableList {
            list_id: ListId::ShortcutActions, ..
        })).expect("global shortcut list").ctrl_rect;
        let y = list.y + layout.content_viewport.y + 20.0;
        for x in [list.x + 16.0, list.right() - 120.0] {
            assert_eq!(hit_test_layout(&state, &layout, x, y), Some(HitTarget::ListRow(ListId::ShortcutActions, 0)));
        }
        assert_eq!(hit_test_layout(&state, &layout, list.right() - 20.0, y),
            Some(HitTarget::ClearShortcut(ListId::ShortcutActions, 0)));
    }

    #[test]
    fn killer10_cached_modified_keys_and_scroll_metrics_update_without_rebuild() {
        let mut cfg = AppConfig::default();
        cfg.appearance.selection_border_width = 7;
        let mut state = SettingsUiState::new(
            cfg,
            SettingsTabId::Appearance,
            Some(true),
            false,
            "已就绪".into(),
            4096,
            2048,
        );
        assert!(state.modified_keys.contains("appearance.selection_border_width"));
        assert!(!state.modified_keys_dirty);

        // Mutating config + mark_config_dirty + refresh updates cached HashSet cleanly
        state.config.screenshot.history_limit = 321;
        state.mark_config_dirty();
        assert!(state.modified_keys_dirty);
        state.refresh_modified_keys_if_dirty();
        assert!(!state.modified_keys_dirty);
        assert!(state.modified_keys.contains("screenshot.history_limit"));
        assert!(tab_has_dirty_keys(&state.modified_keys, SettingsTabId::Screenshot));
        assert!(!tab_has_dirty_keys(&state.modified_keys, SettingsTabId::Pin));

        // O(1) scroll update shifts nav_rects & scrollbar thumb without rebuilding cards
        let mut layout = build_page_layout(&state, DEFAULT_WIN_W, DEFAULT_WIN_H);
        let nav0_y_before = layout.nav_rects[0].y;
        layout.update_scroll_metrics(120.0, 24.0);
        assert!((layout.nav_rects[0].y - (nav0_y_before - 24.0)).abs() < 0.01);
        if let Some(thumb) = layout.scrollbar_thumb {
            assert!(thumb.y > layout.content_viewport.y);
        }
    }

    #[test]
    fn modular_toolbar_customizer_presets_slider_zero_mid_drag_diff_visibility_reorder_and_restore() {
        let mut state = SettingsUiState::new(
            AppConfig::default(),
            SettingsTabId::Screenshot,
            Some(true),
            false,
            "已就绪".into(),
            4096,
            2048,
        );
        let mut layout = build_page_layout(&state, DEFAULT_WIN_W, DEFAULT_WIN_H);

        // 1. Tab 2 (`截图`) prominently contains Preview Strip, Preset Segmented, Icon-Size Slider,
        //    all 4 category headers, and all 30 module rows!
        assert!(layout.widgets.iter().any(|w| matches!(w.kind, WidgetKind::ToolbarPreviewStrip)));
        let slider_idx = layout
            .widgets
            .iter()
            .position(|w| matches!(w.kind, WidgetKind::ToolbarIconSizeSlider { .. }))
            .expect("ToolbarIconSizeSlider widget exists on Tab 2 Screenshot");
        let group_headers: Vec<&str> = layout
            .widgets
            .iter()
            .filter_map(|w| match w.kind {
                WidgetKind::ModuleGroupHeader { title, .. } => Some(title),
                _ => None,
            })
            .collect();
        assert_eq!(group_headers, vec!["标注工具", "识别与 AI", "进阶工具", "输出与历史"]);
        let module_row_count = layout
            .widgets
            .iter()
            .filter(|w| matches!(w.kind, WidgetKind::ToolbarModuleRow { .. }))
            .count();
        assert_eq!(module_row_count, ToolbarModuleId::ALL.len());

        // 2. Active slider drag across 20 positions MUST update config & widget value in place
        //    with ZERO `serde_json::to_value` (`modified_key_recomputes == 0`), committing ONCE on release!
        state.modified_key_recomputes = 0;
        let (track_area, chips) = toolbar_icon_slider_geometry(layout.widgets[slider_idx].ctrl_rect);
        for step in 0..=20 {
            let x = track_area.x + track_area.w * (step as f32 / 20.0);
            let _ = update_slider_in_place(&mut state, &mut layout, slider_idx, x);
        }
        assert_eq!(
            state.modified_key_recomputes, 0,
            "Slider drag MUST NOT run serde_json::to_value mid-drag!"
        );
        assert_eq!(state.config.screenshot.toolbar_modules.icon_size_px, 36);
        assert!(state.modified_keys_dirty);
        if let WidgetKind::ToolbarIconSizeSlider { value } = layout.widgets[slider_idx].kind {
            assert!((value - 36.0).abs() < 1e-3);
        } else {
            panic!("expected ToolbarIconSizeSlider");
        }
        // Single commit on WM_LBUTTONUP:
        state.refresh_modified_keys_if_dirty();
        assert_eq!(state.modified_key_recomputes, 1);
        assert!(state.modified_keys.contains("screenshot.toolbar_modules.icon_size_px"));

        // 3. Quick preset chips (`小 18` / `中 22` / `大 26` / `特大 32`) hit-test accurately & sync tier
        let scroll_off = layout.content_viewport.y - state.scroll_y;
        for (chip_px, _, chip_r) in chips {
            let sr = chip_r.offset_y(scroll_off);
            assert_eq!(
                hit_test_layout(&state, &layout, sr.x + sr.w * 0.5, sr.y + sr.h * 0.5),
                Some(HitTarget::ToolbarSizeChip(slider_idx, chip_px))
            );
        }
        apply_toolbar_icon_size_px(&mut state.config, 32);
        assert_eq!(state.config.screenshot.toolbar_modules.icon_size_px, 32);
        assert_eq!(state.config.appearance.toolbar_icon_size, SizeTier::Large);

        // 4. Preset switching (`MinimalDaily` -> `UltraClean` -> `FullPro`)
        state.config.screenshot.toolbar_modules.apply_preset(ToolbarPreset::UltraClean);
        assert_eq!(state.config.screenshot.toolbar_modules.visible_modules().len(), 10);
        assert!(state.config.screenshot.toolbar_modules.visible_modules().contains(&ToolbarModuleId::Close));
        assert_eq!(state.config.screenshot.toolbar_modules.icon_size_px, 32);
        state.config.screenshot.toolbar_modules.apply_preset(ToolbarPreset::FullPro);
        assert!(state.config.screenshot.toolbar_modules.visible_modules().len() >= 21);
        assert!(state.config.screenshot.toolbar_modules.visible_modules().contains(&ToolbarModuleId::Close));
        state.config.screenshot.toolbar_modules.apply_preset(ToolbarPreset::MinimalDaily);
        assert_eq!(state.config.screenshot.toolbar_modules.visible_modules().len(), 14);
        assert!(state.config.screenshot.toolbar_modules.visible_modules().contains(&ToolbarModuleId::Close));

        // 5. 3-state visibility toggle (`主栏` | `更多` | `隐藏`) & UI-group reorder (`↑` / `↓`)
        state
            .config
            .screenshot
            .toolbar_modules
            .set_visibility(ToolbarModuleId::LongShot, ToolbarModuleVisibility::Visible);
        assert_eq!(state.config.screenshot.toolbar_modules.preset, ToolbarPreset::Custom);
        assert_eq!(
            state.config.screenshot.toolbar_modules.visibility_of(ToolbarModuleId::LongShot),
            ToolbarModuleVisibility::Visible
        );
        state
            .config
            .screenshot
            .toolbar_modules
            .set_visibility(ToolbarModuleId::LongShot, ToolbarModuleVisibility::Hidden);
        assert_eq!(
            state.config.screenshot.toolbar_modules.visibility_of(ToolbarModuleId::LongShot),
            ToolbarModuleVisibility::Hidden
        );

        assert!(move_toolbar_module_in_ui_group(
            &mut state.config.screenshot.toolbar_modules,
            ToolbarModuleId::Arrow,
            -1
        ));
        let vis_after_move = state.config.screenshot.toolbar_modules.visible_modules();
        let pos_arrow = vis_after_move.iter().position(|&id| id == ToolbarModuleId::Arrow).unwrap();
        let pos_rect = vis_after_move.iter().position(|&id| id == ToolbarModuleId::RectEllipse).unwrap();
        assert!(pos_arrow < pos_rect, "Arrow should move ahead of RectEllipse");

        // Verify hit-testing of a ToolbarModuleRow's 3-state pill & reorder arrows
        let arrow_row = layout
            .widgets
            .iter()
            .find(|w| matches!(w.kind, WidgetKind::ToolbarModuleRow { id: ToolbarModuleId::Arrow, .. }))
            .expect("Arrow module row exists");
        state.set_scroll_immediate((arrow_row.row_rect.y - 120.0).max(0.0));
        let layout_scrolled = build_page_layout(&state, DEFAULT_WIN_W, DEFAULT_WIN_H);
        let arrow_row2 = layout_scrolled
            .widgets
            .iter()
            .find(|w| matches!(w.kind, WidgetKind::ToolbarModuleRow { id: ToolbarModuleId::Arrow, .. }))
            .expect("Arrow row exists after scroll");
        let rr_scr = arrow_row2.row_rect.offset_y(layout_scrolled.content_viewport.y - state.scroll_y);
        let (_, _, _, _, segs, _up_btn, down_btn) = toolbar_module_row_geometry(rr_scr);
        assert_eq!(
            hit_test_layout(&state, &layout_scrolled, segs[1].x + 8.0, segs[1].y + 8.0),
            Some(HitTarget::ToolbarModuleVis(ToolbarModuleId::Arrow, 1))
        );
        assert_eq!(
            hit_test_layout(&state, &layout_scrolled, down_btn.x + 8.0, down_btn.y + 8.0),
            Some(HitTarget::ToolbarModuleMove(ToolbarModuleId::Arrow, 1))
        );

        // 6. Smooth wheel scroll inertia converges cleanly & stops animating
        state.set_scroll_immediate(0.0);
        state.target_scroll_y = 260.0;
        assert!(state.is_scroll_animating());
        for _ in 0..80 {
            let _ = state.step_smooth_scroll(1.0 / 120.0, 1200.0, 200.0);
        }
        assert!(!state.is_scroll_animating());
        assert!((state.scroll_y - 260.0).abs() < 0.5);

        // 7. Restore Screenshot page defaults resets `toolbar_modules` cleanly
        let dirty_before = modified_config_keys(&state.config);
        assert!(dirty_before.iter().any(|k| k.starts_with("screenshot.toolbar_modules")));
        restore_page_defaults(&mut state.config, SettingsTabId::Screenshot);
        assert_eq!(state.config.screenshot.toolbar_modules, ToolbarModulesConfig::default());
        assert_eq!(state.config.screenshot.toolbar_modules.icon_size_px, 22);
        assert_eq!(state.config.screenshot.toolbar_modules.preset, ToolbarPreset::MinimalDaily);

        // 8. Offline 150% HiDPI PNG preview of Tab 2 (`截图`) renders cleanly in dark & light themes
        let tmp_dark = std::env::temp_dir().join(format!("swiftpin_tab2_dark_{}.png", uuid::Uuid::new_v4()));
        render_settings_preview_png(&state.config, &tmp_dark, Some(true), 2).expect("Tab 2 dark preview");
        let bytes = std::fs::read(&tmp_dark).expect("read Tab 2 preview PNG");
        assert!(bytes.len() > 25_000 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let _ = std::fs::remove_file(&tmp_dark);
    }

    #[test]
    fn software_update_card_and_dynamic_version_work_on_tab0_and_tab12() {
        assert_eq!(APP_VERSION_TAG, concat!("v", env!("CARGO_PKG_VERSION")));
        assert!(APP_VERSION_TAG.starts_with("v0.3."));

        for tab in [SettingsTabId::System, SettingsTabId::Performance] {
            let cfg = AppConfig::default();
            let state = SettingsUiState::new(cfg, tab, Some(true), false, String::new(), 240, 1900);
            let layout = build_page_layout(&state, DEFAULT_WIN_W, DEFAULT_WIN_H);

            let upd_card = layout
                .cards
                .iter()
                .find(|c| c.title == "软件更新")
                .unwrap_or_else(|| panic!("软件更新 card missing on {tab:?}"));
            assert_eq!(upd_card.badge, Some(APP_VERSION_TAG));

            let has_mode = layout
                .widgets
                .iter()
                .any(|w| w.config_key == "system.update_policy" && w.label == "更新方式");
            let has_channel = layout
                .widgets
                .iter()
                .any(|w| w.config_key == "system.release_channel" && w.label == "更新通道");
            let has_check_btn = layout.widgets.iter().any(|w| {
                matches!(
                    &w.kind,
                    WidgetKind::StatusBanner {
                        action_btn: Some((lbl, _, SpecialAction::CheckForUpdates, _)),
                        ..
                    } if lbl == "立即检查更新"
                )
            });
            assert!(has_mode, "更新方式 missing on {tab:?}");
            assert!(has_channel, "更新通道 missing on {tab:?}");
            assert!(has_check_btn, "立即检查更新 CTA missing on {tab:?}");

            if tab == SettingsTabId::Performance {
                assert_eq!(layout.hero.badge, Some(APP_VERSION_TAG));
                let about_card = layout
                    .cards
                    .iter()
                    .find(|c| c.title == "关于 Pip 点影")
                    .expect("About card exists");
                assert_eq!(about_card.badge, Some(APP_VERSION_TAG));
            }
        }
    }
}
