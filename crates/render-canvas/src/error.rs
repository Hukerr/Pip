//! Unified error type for `render-canvas`.

use thiserror::Error;

/// Error returned by GPU context, overlay, compositor, stitcher, and export operations.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("Direct3D 11 error: {0}")]
    D3D11(String),

    #[error("Direct2D 1.1 error: {0}")]
    D2D1(String),

    #[error("DirectWrite error: {0}")]
    DWrite(String),

    #[error("DirectComposition error: {0}")]
    DComp(String),

    #[error("WIC imaging error: {0}")]
    Wic(String),

    #[error("Image export error: {0}")]
    Export(String),

    #[error("Overlay window error: {0}")]
    Window(String),

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
