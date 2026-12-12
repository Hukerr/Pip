//! Error types for `pin-manager`.

use thiserror::Error;

/// Unified error contract for floating Pin windows, rendering, live PiP capture, and session I/O.
#[derive(Debug, Error)]
pub enum PinError {
    #[error("failed to create or update pin window: {0}")]
    WindowCreate(String),
    #[error("pin render or media decode error: {0}")]
    Render(String),
    #[error("live window capture error: {0}")]
    LiveCapture(String),
    #[error("invalid pin manager state: {0}")]
    InvalidState(String),
    #[error("pin I/O error: {0}")]
    Io(#[from] std::io::Error),
}
