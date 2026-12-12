//! SwiftPin Screen Recorder (`crates/screen-recorder`):
//! - Windows Media Foundation hardware/software H.264 + AAC MP4 encoder (`mp4_mf`)
//! - Dual-track WASAPI System Loopback + Microphone capture & soft-clipping mixer (`audio_wasapi`)
//! - Pure-Rust high-speed dirty-rect Animated GIF encoder (`gif_enc`)
//! - Pure-Rust spec-compliant Animated WebP (VP8X/ANIM/ANMF/VP8L) & APNG encoders (`webp_apng`)
//! - `[PRO/PAID]` Transient Input Hook, Dual Webcam PiP, and Non-destructive Post-Compositor (`rec_hud`)
//! - Full Normal (crash-recoverable) & Quick Direct MP4 `RecordingSession` + `RecordedClip` (`session`)

pub mod audio_wasapi;
mod draw;
pub mod error;
pub mod gif_enc;
mod manifest_io;
pub mod mp4_mf;
pub mod rec_hud;
pub mod session;
pub mod webp_apng;

pub use audio_wasapi::{mix_audio_tracks, WasapiAudioCapture, TARGET_SAMPLE_RATE};
pub use core_types;
pub use error::RecorderError;
pub use gif_enc::encode_gif_frames;
pub use mp4_mf::{probe_hardware_h264_encoders, recommended_mp4_bitrate, Mp4SinkEncoder};
pub use rec_hud::{
    classify_key_event, composite_recording_frame, enumerate_webcams, FrameCompositeParams,
    InputEventHook, WebcamCapture, WebcamDeviceInfo,
};
pub use session::{LiveAnnotationCallback, RecordedClip, RecordingSession};
pub use webp_apng::{encode_animated_webp_frames, encode_apng_frames};
