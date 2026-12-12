//! Screen Recording domain types: Normal & Quick modes, MP4/GIF/WebP/APNG, FPS presets,
//! WASAPI dual-track Audio Mixing, `[PRO]` Timeline Trim, Crop, Playback Speed (0.2–2.0x),
//! `[PRO]` Mouse/Keystroke event log & overlays, `[PRO]` Dual Webcam PiP, and Crash Recovery.

use crate::color::RgbaColor;
use crate::geometry::{PhysicalPoint, PhysicalRect};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RecordingMode {
    #[default]
    Normal,
    QuickDirectMp4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RecordingFormat {
    #[default]
    Mp4,
    Gif,
    Webp,
    Apng,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RecordingQuality {
    Light,
    #[default]
    Standard,
    Original,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FpsPreset {
    Fps5,
    Fps16,
    #[default]
    Fps24,
    Fps30,
    Fps60,
    Custom(u32),
}

impl FpsPreset {
    pub const fn as_fps(self) -> u32 {
        match self {
            FpsPreset::Fps5 => 5,
            FpsPreset::Fps16 => 16,
            FpsPreset::Fps24 => 24,
            FpsPreset::Fps30 => 30,
            FpsPreset::Fps60 => 60,
            FpsPreset::Custom(v) => {
                if v == 0 {
                    24
                } else if v > 120 {
                    120
                } else {
                    v
                }
            }
        }
    }
}

/// Separate system loopback + microphone capture and playback mixing controls.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AudioMixConfig {
    pub record_system_audio: bool,
    pub record_microphone: bool,
    /// `0.0..=2.0` (1.0 = 100%).
    pub system_volume: f32,
    pub mic_volume: f32,
    pub system_muted: bool,
    pub mic_muted: bool,
}

impl Default for AudioMixConfig {
    fn default() -> Self {
        Self {
            record_system_audio: true,
            record_microphone: true,
            system_volume: 1.0,
            mic_volume: 1.0,
            system_muted: false,
            mic_muted: false,
        }
    }
}

/// `[PRO/PAID]` Non-destructive timeline start/end trim range in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrimRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TrimRange {
    pub fn duration_ms(self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    pub fn is_valid(self) -> bool {
        self.end_ms > self.start_ms
    }
}

/// Spatial crop rectangle inside the recorded frame coordinates.
pub type CropRect = PhysicalRect;

/// Playback/export speed multiplier clamped to PixPin's `0.2x..=2.0x` range.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlaybackSpeed(f32);

impl Default for PlaybackSpeed {
    fn default() -> Self {
        Self(1.0)
    }
}

impl PlaybackSpeed {
    pub fn new(speed: f32) -> Self {
        Self(speed.clamp(0.2, 2.0))
    }

    pub fn factor(self) -> f32 {
        self.0
    }
}

/// Mouse button kind for `[PRO/PAID]` recorded mouse click animation events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordedMouseButton {
    Left,
    Right,
    Middle,
}

/// Keystroke category matching PixPin's 4 independent display filters `[PRO/PAID]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyCategory {
    Alphanumeric,
    Modifier,
    ShortcutCombo,
    FunctionOther,
}

/// Timestamped input event recorded non-destructively alongside video frames `[PRO/PAID]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedInputEvent {
    pub timestamp_ms: u64,
    pub kind: InputEventKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEventKind {
    MouseMove {
        pos: PhysicalPoint,
    },
    MouseButton {
        pos: PhysicalPoint,
        button: RecordedMouseButton,
        pressed: bool,
    },
    MouseWheel {
        pos: PhysicalPoint,
        delta_x: i32,
        delta_y: i32,
    },
    KeyPress {
        vk_code: u32,
        label: String,
        category: KeyCategory,
    },
}

/// `[PRO/PAID]` Playback/export mouse cursor & click animation styling.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MouseOverlayStyle {
    pub show_cursor: bool,
    pub cursor_scale: f32,
    pub animation_speed: f32,
    pub smooth_trajectory: bool,
    pub simplify_rapid_clicks: bool,
    pub show_left_click: bool,
    pub show_right_click: bool,
    pub show_middle_click: bool,
    pub show_wheel: bool,
    pub left_click_color: RgbaColor,
    pub right_click_color: RgbaColor,
    pub middle_click_color: RgbaColor,
}

impl Default for MouseOverlayStyle {
    fn default() -> Self {
        Self {
            show_cursor: true,
            cursor_scale: 1.0,
            animation_speed: 1.0,
            smooth_trajectory: true,
            simplify_rapid_clicks: true,
            show_left_click: true,
            show_right_click: true,
            show_middle_click: true,
            show_wheel: true,
            left_click_color: RgbaColor::rgba(4, 133, 247, 200),
            right_click_color: RgbaColor::rgba(255, 152, 0, 200),
            middle_click_color: RgbaColor::rgba(76, 175, 80, 200),
        }
    }
}

/// `[PRO/PAID]` Playback/export keystroke overlay styling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyOverlayStyle {
    pub enabled: bool,
    pub show_alphanumeric: bool,
    pub show_modifiers: bool,
    pub show_combos: bool,
    pub show_function_keys: bool,
    pub font_size: f32,
    pub text_color: RgbaColor,
    pub background_color: RgbaColor,
    /// `1..=10` (default 5).
    pub max_history_items: u8,
    /// `1..=10` seconds (default 2).
    pub display_duration_secs: u8,
    /// `1..=50` consecutive chars merged into one pill (default 5).
    pub max_merged_chars: u8,
}

impl Default for KeyOverlayStyle {
    fn default() -> Self {
        Self {
            enabled: true,
            show_alphanumeric: true,
            show_modifiers: true,
            show_combos: true,
            show_function_keys: true,
            font_size: 18.0,
            text_color: RgbaColor::WHITE,
            background_color: RgbaColor::rgba(24, 24, 28, 210),
            max_history_items: 5,
            display_duration_secs: 2,
            max_merged_chars: 5,
        }
    }
}

/// Optional burned-in progress bar or countdown timer (ideal for GIF/WebP exports).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProgressOverlayKind {
    #[default]
    Hidden,
    CountdownText,
    ProgressBar,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProgressOverlayStyle {
    pub kind: ProgressOverlayKind,
    pub size: f32,
    pub foreground: RgbaColor,
    pub background: RgbaColor,
}

impl Default for ProgressOverlayStyle {
    fn default() -> Self {
        Self {
            kind: ProgressOverlayKind::Hidden,
            size: 6.0,
            foreground: RgbaColor::BRAND_BLUE,
            background: RgbaColor::rgba(0, 0, 0, 128),
        }
    }
}

/// `[PRO/PAID]` Webcam PiP mask geometry (circle supports `Shift+Drag` inner pan).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum WebcamShape {
    Rectangle { corner_radius: f32 },
    Circle { pan_x: f32, pan_y: f32 },
}

impl Default for WebcamShape {
    fn default() -> Self {
        Self::Circle {
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

/// `[PRO/PAID]` Individual webcam overlay configuration (up to 2 concurrent cameras).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebcamOverlayConfig {
    pub device_id: String,
    pub enabled: bool,
    pub bounds: PhysicalRect,
    pub shape: WebcamShape,
    /// Clockwise 90-degree rotation count (`0..=3`).
    pub rotation_steps: u8,
    pub mirror_horizontal: bool,
    pub border_width: f32,
    pub border_color: RgbaColor,
}

/// Complete session configuration passed to `screen-recorder`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingSessionConfig {
    pub mode: RecordingMode,
    pub region: PhysicalRect,
    pub fps: FpsPreset,
    pub delay_secs: u8,
    pub audio: AudioMixConfig,
    pub record_mouse_events: bool,
    pub record_key_events: bool,
    /// Up to 2 concurrent webcam overlays `[PRO/PAID]`.
    pub webcams: Vec<WebcamOverlayConfig>,
    pub use_hardware_encoder: bool,
    pub quick_quality: RecordingQuality,
}

fn default_true_rec() -> bool {
    true
}

/// Playback export options applied non-destructively when exporting a Normal recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingExportOptions {
    pub format: RecordingFormat,
    pub quality: RecordingQuality,
    pub trim: Option<TrimRange>,
    pub crop: Option<CropRect>,
    pub speed: PlaybackSpeed,
    pub audio: AudioMixConfig,
    pub mouse_overlay: MouseOverlayStyle,
    pub key_overlay: KeyOverlayStyle,
    pub progress_overlay: ProgressOverlayStyle,
    /// Whether recorded webcam PiP overlays are composited in preview & export.
    #[serde(default = "default_true_rec")]
    pub show_webcam_overlay: bool,
}

impl Default for RecordingExportOptions {
    fn default() -> Self {
        Self {
            format: RecordingFormat::default(),
            quality: RecordingQuality::default(),
            trim: None,
            crop: None,
            speed: PlaybackSpeed::default(),
            audio: AudioMixConfig::default(),
            mouse_overlay: MouseOverlayStyle::default(),
            key_overlay: KeyOverlayStyle::default(),
            progress_overlay: ProgressOverlayStyle::default(),
            show_webcam_overlay: true,
        }
    }
}

/// Persisted manifest allowing crash recovery of in-progress or unexported recordings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrashRecoveryManifest {
    pub session_id: String,
    pub created_at_ms: i64,
    pub region: PhysicalRect,
    pub fps: u32,
    pub frame_count: u64,
    pub duration_ms: u64,
    pub temp_dir: PathBuf,
    pub video_chunk_paths: Vec<PathBuf>,
    pub system_audio_path: Option<PathBuf>,
    pub mic_audio_path: Option<PathBuf>,
    pub input_events_path: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_speed_and_trim_validation() {
        assert!((PlaybackSpeed::new(5.0).factor() - 2.0).abs() < 1e-5);
        assert!((PlaybackSpeed::new(0.05).factor() - 0.2).abs() < 1e-5);
        let trim = TrimRange {
            start_ms: 1200,
            end_ms: 4800,
        };
        assert!(trim.is_valid());
        assert_eq!(trim.duration_ms(), 3600);
        assert_eq!(FpsPreset::Fps24.as_fps(), 24);
    }
}
