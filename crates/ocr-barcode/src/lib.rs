//! SwiftPin (`瞬贴`) Offline OCR, Privacy Auto-Mosaic Detector, QR & Industrial Barcode Scanner,
//! Editable Table / Structured Document / Formula Converters & OOXML Exporters,
//! Native WinHTTP AI Translation, Image-to-Image Overlay, and Offline WinRT TTS.
//!
//! Zero idle RAM: every Windows COM / WinRT / WinHTTP / GDI handle is created lazily on demand
//! and torn down cleanly before returning.

pub use core_types;

pub mod barcode;
pub mod formula;
pub mod privacy;
pub mod table_doc;
pub mod translate_tts;
pub mod winrt_ocr;

pub use barcode::{scan_barcodes, scan_qr_fast};
pub use formula::{
    FormulaEndpointConfig, convert_latex_formula, convert_latex_formula_with_options,
    detect_formulas_from_ocr, export_formula_docx_bytes, format_latex_with_delimiter,
    recognize_formulas_via_endpoint,
};
pub use privacy::detect_privacy_regions;
pub use table_doc::{
    export_document_docx_bytes, export_table_xlsx_bytes, extract_document_from_ocr,
    extract_table_from_ocr,
};
pub use translate_tts::{
    ConfigurableTranslateBackend, WinRtTtsBackend, detect_language,
    merge_ocr_blocks_for_translation, release_http_pool, render_translated_image_overlay,
    resolve_effective_target_lang, select_wcag_ink_color, wcag_contrast_ratio,
    wcag_relative_luminance,
};
pub use winrt_ocr::{
    OcrTextSpan, WinRtOcrEngine, find_spans_in_utf16_range, format_ocr_with_spans,
    group_lines_into_blocks, post_process_ocr_text,
};
