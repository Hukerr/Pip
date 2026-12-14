//! SwiftPin Pin Manager (`crates/pin-manager`) — Complete implementation of all 7 Pin types,
//! Native Win32 Layered/DWM Topmost Floating Windows, Pin Groups (`Ctrl+\``), per-group Pin
//! History (`Ctrl+3`), Multi-select, Auto-Align, Shake-to-Hide, Click-Through + Mini Control Strip,
//! Thumbnail/ROI mode + Permanent Crop, Live Window PiP + Freeze, Dynamic GIF/APNG/WebP playback,
//! LaTeX Formula pretty-rendering + MathML/SVG export, and Inline OCR text selection & `[PRO/PAID]`
//! 5-color Text Markup Quick-Menu.

pub use core_types;

pub mod cards;
pub mod dynamic_media;
pub mod error;
pub mod formula;
pub mod manager;
pub mod pin_interact;
pub mod window;

pub use cards::{
    ColorCardInfo, ColorCopyKind, FilePinAction, FilePinCardLayout, FilePinEntry, StyledTextRun,
    TextRunStyle, execute_file_pin_action, needs_long_text_confirmation, parse_html_to_runs,
    render_color_card, render_file_card, render_text_card, strip_html_to_plain,
};
pub use dynamic_media::{
    AnimationFrame, DecodedAnimation, DynamicPlaybackState, decode_dynamic_bytes,
    decode_dynamic_file, detect_dynamic_format,
};
pub use error::PinError;
pub use formula::{
    FormulaDrawCmd, FormulaLayout, MathNode, export_formula_svg, is_probable_latex,
    latex_to_mathml, layout_formula, parse_latex, render_formula_bgra, strip_latex_delimiters,
};
pub use manager::{PinAlignMode, PinCloseTrigger, PinGroupSort, PinGroupStats, PinManager};
pub use pin_interact::{
    MarkupMenuAction, MarkupMenuButton, OcrSelectionController, OcrWordEntry, PointerOcrOutcome,
    TextMarkupQuickMenu, blend_ocr_selection_rects_premul_bgra,
    blit_straight_bgra_onto_premul_scaled, client_to_image_point, hit_test_text_markup,
    image_rect_to_client_rect, render_text_markups_bgra, text_markup_style_label,
};
pub use window::{
    ClickThroughMiniStrip, ClickThroughStripAction, DirectDragConfig, DirectDragFollower,
    DirectDragState, ImageTransformOp, KeyModifiers, LiveSourceStatus, LiveWindowBridge,
    NativePinWindow, NativeWindowInput, PinContextAction, PinEvent, PinKey, PinMenuEntry,
    PinNotifyTarget, PinResetSnapshot, PinRuntimeMode, ResampleScratch, SavedFullView,
    ShakeDetector, TIMER_ID_DYNAMIC_PLAYBACK, TIMER_ID_LIVE_POLL, TIMER_ID_ZOOM_SHARPEN,
    apply_permanent_crop, apply_thumbnail_viewport_bgra, apply_transform_op, clamp_thumbnail_roi,
    coalesce_native_inputs, compute_direct_drag_origin, compute_zoomed_rect, div255_round,
    effective_thumbnail_roi, pump_pin_hwnds_nonblocking, pump_pin_messages_nonblocking,
    query_cursor_pos, resample_and_premultiply_bgra, resample_and_premultiply_bgra_strided_roi,
    show_pin_context_menu_win32, transformed_dimensions, zoom_thumbnail_state,
};
