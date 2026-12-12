//! SwiftPin GPU Render Canvas (Direct3D 11 + Direct2D 1.1 + DirectWrite + DirectComposition overlay,
//! 13 annotation tools, `[PRO]` Smart Erase local inpainting, Multi-Image Stitch Canvas,
//! Floating Fluent GPU toolbar, and PNG/JPG/BMP/WebP/AVIF/TIFF/SVG/`[PRO]` PDF exporters).

pub use core_types;

pub mod compositor;
pub mod error;
pub mod export;
pub mod gpu_ctx;
pub mod inpaint;
pub mod overlay;
pub mod stitch_canvas;
pub mod text_raster;
pub mod toolbar;

pub use compositor::composite_annotations;
pub use error::RenderError;
pub use export::{export_image_bytes, export_image_to_file};
pub use gpu_ctx::{GpuContext, MonitorSwapChain};
pub use inpaint::apply_smart_erase_inpaint;
pub use overlay::{
    CaptureOverlay, KeyMods, NoopOverlayHost, OverlayHost, OverlayOutcome, OverlayState,
};
pub use stitch_canvas::{render_stitch_canvas, resize_rgba_frame};
pub use toolbar::{
    compute_magnifier_metrics, ActiveToolStyle, ToolbarButton, ToolbarCommand,
    ToolbarComputeParams, ToolbarLayout,
};
