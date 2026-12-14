//! SwiftPin GPU Render Canvas (Direct3D 11 + Direct2D 1.1 + DirectWrite + DirectComposition overlay,
//! pure GPU 13-tool annotation renderer, `[PRO]` Smart Erase local inpainting, Multi-Image Stitch
//! Canvas, WinDeck Liquid Glass GPU toolbar, and PNG/JPG/BMP/WebP/AVIF/TIFF/SVG/`[PRO]` PDF exporters).

pub use core_types;

pub mod compositor;
pub mod error;
pub mod export;
mod frame_pacing;
pub mod gpu_annot;
pub mod gpu_ctx;
pub mod inpaint;
pub mod overlay;
mod overlay_diagnostics;
pub mod stitch_canvas;
pub mod text_raster;
pub mod toolbar;

pub use compositor::{composite_annotations, mosaic_blur_sigma, mosaic_pixel_block_px};
pub use error::RenderError;
pub use export::{export_image_bytes, export_image_to_file};
pub use gpu_annot::{
    arrow_head_metrics, build_tapered_arrow_polygon, build_wavy_points,
    catmull_rom_to_cubic_beziers, compute_smart_erase_roi, rdp_simplify, smooth_ink_ema,
    LivePreviewRef, MonitorRenderCache, WheelHudState,
};
pub use gpu_ctx::{GpuContext, MonitorSwapChain};
pub use inpaint::apply_smart_erase_inpaint;
pub use overlay::{
    CaptureOverlay, DirtyMonitorTracker, KeyMods, NoopOverlayHost, OverlayHost, OverlayOutcome,
    OverlayState, WM_APP_AUTOMOSAIC_READY, WM_APP_INPAINT_READY, WM_APP_QR_READY, WM_APP_UIA_READY,
};
pub use stitch_canvas::{render_stitch_canvas, resize_rgba_frame};
pub use toolbar::{
    compute_loupe_position_hysteresis, compute_magnifier_metrics, render_mosaic_preview_png,
    render_toolbar_preview_png, step_nonlinear_stroke_width, ActiveToolStyle, LoupeQuadrant,
    ToolbarButton, ToolbarCommand, ToolbarComputeParams, ToolbarIconKind, ToolbarLayout,
    WheelHudReading, CURATED_COMMON_PALETTE, CURATED_HIGHLIGHTER_PALETTE, STROKE_WIDTH_STEPS,
};
