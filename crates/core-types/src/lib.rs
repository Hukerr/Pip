//! `core-types` — Zero-overhead foundation contract crate for SwiftPin (`瞬贴`).
//!
//! Shared across all 5 parallel Phase-1 subsystems (`capture-engine`, `render-canvas`,
//! `pin-manager`, `ocr-barcode`, `screen-recorder`) and `app-shell`.

pub mod annotation;
pub mod color;
pub mod command;
pub mod config;
pub mod frame;
pub mod geometry;
pub mod ocr;
pub mod pin;
pub mod recording;
pub mod stitch;
pub mod template;

// Convenient top-level re-exports of core contract types
pub use annotation::{AnnotationId, AnnotationItem, AnnotationKind, AnnotationScene, AnnotationToolKind};
pub use color::{format_color_template, parse_color_text, ColorFormatEntry, RgbaColor};
pub use command::{AppCommand, AppEvent, ExportFormat, ExportOptions, ShotAction, SpecialRect};
pub use config::{
    AppConfig, BuiltInShortcutsConfig, BuiltinShortcutsConfig, KeyChord, MouseButtonKind,
    MouseChord, MouseTrigger, PinMouseAction, PinMouseBindings, PinMouseConfig, ReleaseChannel,
    ResidencyProfile, ShortcutsAndActionsSettings, ShortcutsConfig, ToolbarModuleEntry,
    ToolbarModuleId, ToolbarModuleVisibility, ToolbarModulesConfig, ToolbarPreset,
    TranslationSettings, TranslationSystemSettings, UpdatePolicy,
};
pub use frame::{BgraFrame, HdrFilterMode, ImageTransform, PixelFormat, RgbaFrame};
pub use geometry::{
    AnchorDisplayMode, CaptureRegion, CaptureShapeMode, DisplayUnit, LogicalPoint, LogicalRect,
    LogicalSize, MonitorInfo, PhysicalPoint, PhysicalRect, PhysicalSize, PointF, RectF,
    RegionBoolOp, RegionShape, ResizeHandle, VirtualDesktop, ZoomAnchor,
};
pub use ocr::{
    BarcodeFormat, BarcodeResult, DocumentBlock, FormulaCopyFormat, FormulaItem, LatexDelimiter,
    OcrBackend, OcrBlock, OcrError, OcrLayoutMode, OcrLine, OcrResult, OcrWord, PunctuationMode,
    StructuredDocument, TableCell, TableDocument, TranslateBackend, TranslationMode,
    TranslationProviderConfig, TranslationProviderKind, TranslationRequest, TranslationResult,
    TtsAudioResult, TtsBackend, TtsRequest, VerticalOrder,
};
pub use pin::{
    DynamicImageFormat, PinContent, PinGroup, PinGroupId, PinHistoryEntry, PinId,
    PinLockRestrictions, PinState, PinThumbnailState, TextMarkup, TextMarkupStyle,
    ThumbnailScaleMode, TransparencyHitMode,
};
pub use recording::{
    AudioMixConfig, CrashRecoveryManifest, CropRect, FpsPreset, InputEventKind, KeyCategory,
    KeyOverlayStyle, MouseOverlayStyle, PlaybackSpeed, ProgressOverlayKind, ProgressOverlayStyle,
    RecordedInputEvent, RecordedMouseButton, RecordingExportOptions, RecordingFormat,
    RecordingMode, RecordingQuality, RecordingSessionConfig, TrimRange, WebcamOverlayConfig,
    WebcamShape,
};
pub use stitch::{
    LongShotConfig, LongShotStartAction, LongShotTrimOp, ScrollDirection, StitchAlign,
    StitchBackground, StitchCanvasConfig, StitchItem, StitchLayoutMode, StitchMargins,
    MAX_JPG_LONG_PX, MAX_PNG_LONG_PX, SUPER_LONG_THRESHOLD_PX,
};
pub use template::{
    expand_filename_template, expand_path_template, expand_watermark_tokens,
    sanitize_filename_component, TemplateContext,
};
