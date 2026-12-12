//! SwiftPin (`瞬贴`) Capture Engine — Multi-GPU DXGI Desktop Duplication, Windows.Graphics.Capture,
//! GDI `BitBlt` / `PrintWindow` fallback, Per-Monitor DPI v2 multi-GPU monitor enumeration,
//! fast DWM + lazy STA `IUIAutomation` element detector, and vertical/horizontal scrolling
//! long-screenshot stitcher (including `[PRO/PAID]` reverse-scroll auto-trim).

pub use core_types;

pub mod detector;
pub mod dxgi;
pub mod gdi;
pub mod monitor;
pub mod scroll_stitch;
pub mod wgc;

pub use detector::{ElementHit, UiElementDetector};
pub use dxgi::CaptureSession;
pub use monitor::enumerate_virtual_desktop;
pub use scroll_stitch::LongShotStitcher;

/// Error type for all screen capture, window capture, monitor enumeration, and stitching operations.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("DXGI capture error: {0}")]
    Dxgi(String),
    #[error("Windows.Graphics.Capture error: {0}")]
    Wgc(String),
    #[error("GDI capture error: {0}")]
    Gdi(String),
    #[error("Monitor not found: {0}")]
    MonitorNotFound(String),
    #[error("Access denied: {0}")]
    AccessDenied(String),
    #[error("Long-shot stitch failed: {0}")]
    StitchFailed(String),
    #[error("Capture error: {0}")]
    Other(String),
}

/// Captured frame for one monitor plus desktop-space origin & DPI metadata.
#[derive(Debug, Clone)]
pub struct CapturedMonitor {
    pub monitor: core_types::MonitorInfo,
    pub frame: core_types::BgraFrame,
}
