//! Application commands, PixPin `ShotAction` (18 actions), `SpecialRect` (`PixConst` 5 types),
//! Export formats & options (PNG/JPG/BMP/WebP/AVIF/TIFF/SVG/PDF), and decoupled IPC events.

use crate::geometry::PhysicalRect;
use crate::pin::PinId;
use crate::recording::{RecordingFormat, RecordingMode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// All 18 post-capture actions matching PixPin's `ShotAction.*` scripting & workflow constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ShotAction {
    #[default]
    Edit,
    Copy,
    Pin,
    Save,
    QuickSave,
    CopyOcrText,
    Translate,
    OcrTable,
    OcrDocument,
    LatexRecognition,
    LongShot,
    GifShot,
    WinRoi,
    Print,
    CopyQrCodeText,
    AirDrop,
    ImageEdit,
    /// Open interactive Image Stitching window (`Alt+D`).
    Stitch,
    /// Close capture overlay and open Settings directly on the Modular Toolbar Customizer.
    OpenToolbarSettings,
    Close,
}

/// All 5 special capture region constants matching PixPin's `PixConst.SpRect*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpecialRect {
    ScreenUnderMouse,
    AllScreen,
    WindowUnderMouse,
    ActiveWindow,
    LastShotRect,
}

/// All supported static export formats (`Pdf` is `[PRO/PAID]` in PixPin).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ExportFormat {
    #[default]
    Png,
    Jpg,
    Bmp,
    Webp,
    Avif,
    Tiff,
    Svg,
    /// `[PRO/PAID]` Direct PDF export with margins & multi-page pagination for long screenshots.
    Pdf,
}

impl ExportFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            ExportFormat::Png => "png",
            ExportFormat::Jpg => "jpg",
            ExportFormat::Bmp => "bmp",
            ExportFormat::Webp => "webp",
            ExportFormat::Avif => "avif",
            ExportFormat::Tiff => "tiff",
            ExportFormat::Svg => "svg",
            ExportFormat::Pdf => "pdf",
        }
    }

    pub const fn supports_alpha(self) -> bool {
        matches!(
            self,
            ExportFormat::Png | ExportFormat::Webp | ExportFormat::Avif | ExportFormat::Tiff | ExportFormat::Svg
        )
    }

    pub const fn supports_lossy_quality(self) -> bool {
        matches!(
            self,
            ExportFormat::Jpg | ExportFormat::Webp | ExportFormat::Avif
        )
    }
}

/// `[PRO/PAID]` PDF export page layout & pagination settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PdfExportConfig {
    pub margin_mm: f32,
    /// Automatically split tall / long screenshots across multiple pages.
    pub paginate_long_image: bool,
    /// Page width in mm (`210.0` = A4; `0.0` = fit exact image dimensions).
    pub page_width_mm: f32,
    pub page_height_mm: f32,
}

impl Default for PdfExportConfig {
    fn default() -> Self {
        Self {
            margin_mm: 10.0,
            paginate_long_image: true,
            page_width_mm: 210.0,
            page_height_mm: 297.0,
        }
    }
}

/// Optional export-time resizing (Modern Save Dialog).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ExportResize {
    None,
    Pixels { width: u32, height: u32 },
    Percent(f32),
}

impl Default for ExportResize {
    fn default() -> Self {
        Self::None
    }
}

/// Export options passed to `render-canvas` encoders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportOptions {
    pub format: ExportFormat,
    /// Compression quality `0..=100` (default 100).
    pub quality: u8,
    pub write_exif: bool,
    pub resize: ExportResize,
    pub lock_aspect_ratio: bool,
    pub pdf: PdfExportConfig,
    /// Optional corner rounding (0..=100 px) applied to output.
    pub corner_radius: u8,
    /// Optional drop shadow / border effect.
    pub shadow_or_border: Option<CaptureFrameEffect>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Png,
            quality: 100,
            write_exif: false,
            resize: ExportResize::None,
            lock_aspect_ratio: true,
            pdf: PdfExportConfig::default(),
            corner_radius: 0,
            shadow_or_border: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum CaptureFrameEffect {
    Shadow {
        strength: u8,
        color: crate::color::RgbaColor,
    },
    Border {
        width: u8,
        color: crate::color::RgbaColor,
    },
}

/// High-level commands dispatched between `app-shell` (tray, hotkeys, CLI, URL scheme,
/// JS scripting engine, global mouse gestures) and feature crates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AppCommand {
    StartScreenshot {
        post_action: ShotAction,
    },
    DirectScreenshotRect {
        rect: PhysicalRect,
        post_action: ShotAction,
        save_path: Option<PathBuf>,
    },
    DirectScreenshotSpecial {
        special: SpecialRect,
        post_action: ShotAction,
    },
    OpenCustomScreenshotDialog,
    DelayedScreenshot {
        delay_secs: f32,
        rect: Option<PhysicalRect>,
        show_countdown: bool,
    },
    StartLongScreenshot {
        rect: Option<PhysicalRect>,
    },
    StartRecording {
        rect: Option<PhysicalRect>,
        mode: RecordingMode,
        preferred_format: Option<RecordingFormat>,
    },
    ToggleRecordingPause,
    PinFromClipboard,
    PinFromFiles(Vec<PathBuf>),
    PinSelectedExplorerFiles,
    RestoreLastClosedPin,
    CloseAllPins,
    DestroyAllPins,
    ToggleHideAllPins,
    ToggleHidePinsExceptSelected,
    SwitchPinGroup,
    ToggleClickThrough(Option<PinId>),
    SetAllPinsThumbnailMode(bool),
    SaveAllPinImages {
        target_dir: Option<PathBuf>,
    },
    OpenStitchWindow,
    TranslateClipboard,
    ToggleDisableHotkeys(Option<bool>),
    ToggleWindowTopmostUnderMouse,
    OpenSettingsWindow {
        initial_tab: Option<String>,
    },
    RunInlineScript(String),
    RunScriptFile(PathBuf),
    TriggerIdleMemoryTrim,
    Quit,
}

/// Events emitted by subsystems back to `app-shell` for tray notifications, history, or IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AppEvent {
    CaptureCompleted {
        rect: PhysicalRect,
        action: ShotAction,
    },
    FileSaved {
        path: PathBuf,
        quick_save: bool,
    },
    PinCountChanged {
        active_pins: usize,
    },
    RecordingStateChanged {
        recording: bool,
        paused: bool,
    },
    NotifyToast {
        title: String,
        body: String,
    },
    Error {
        context: String,
        message: String,
    },
}
