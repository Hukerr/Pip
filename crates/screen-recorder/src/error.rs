//! Error types for the `screen-recorder` crate.

use thiserror::Error;

/// Unified error type for screen recording, audio capture, and media encoding.
#[derive(Debug, Error)]
pub enum RecorderError {
    #[error("Media Foundation error: {0}")]
    MediaFoundation(String),

    #[error("WASAPI audio error: {0}")]
    Wasapi(String),

    #[error("GIF encoding error: {0}")]
    GifEncode(String),

    #[error("WebP encoding error: {0}")]
    WebpEncode(String),

    #[error("APNG encoding error: {0}")]
    ApngEncode(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Invalid recorder state: {0}")]
    InvalidState(String),
}
