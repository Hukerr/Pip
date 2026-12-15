//! Pip 点影按需加载的原生 Win32 工具窗口。
//!
//! 全部 9 个工具窗口均按需懒创建，并在返回前彻底释放所有 Win32 HWND 与 GDI 资源（严格零空闲内存占用）：
//! 1. **文字识别 (OCR)**（`open_ocr_window`）：原图预览 + 可编辑文本 + `Ctrl+L` 智能分段/合并换行/保留换行 +
//!    移除空格/标点转换/竖排顺序 + 朗读 (TTS) 与导出语音 (WAV) + 复制全文/复制后关闭。
//! 2. **AI 翻译**（`open_translation_window`）：图片到文本 / 图片到图片原位替换 + 原图译图对照同步缩放 +
//!    17+ 目标语言中文名与备用语言 + 修改原文重新翻译 + 朗读 + 复制译文。
//! 3. **表格识别**（`open_table_window`）：可编辑电子表格网格（合并/拆分单元格、插入/删除行列、
//!    升序/降序排序、含标题行、边框、对齐、撤销/重做）+ 复制表格 + 导出 XLSX / CSV。
//! 4. **公式识别**（`open_formula_window`）：公式列表 + LaTeX 源码编辑 + 实时渲染转换预览 +
//!    7 种中文定界符 + 7 种复制格式（LaTeX/纯文本/公式图像/MathML/AsciiMath/Typst/Word 可编辑公式）+ 导出 DOCX/SVG/PNG。
//! 5. **文档识别**（`open_document_window`）：原图预览 + 预览 / Markdown 源码切换 + 复制 Markdown +
//!    导出 Word (.docx) / PDF / LaTeX / Markdown。
//! 6. **保存图片（现代保存对话框）**（`open_modern_save_dialog` & `estimate_encoded_size`）：
//!    8 种格式（PNG/JPEG/BMP/WebP/AVIF/TIFF/SVG/PDF）+ 质量滑块与实时体积预览 + 像素/百分比/锁定纵横比/还原/预设 + 路径书签 + 写入 EXIF。
//! 7. **自定义与延时截图**（`open_custom_capture_dialog`, `Alt+1`）：宽高/锁定纵横比/交换宽高 + 位置 X/Y +
//!    复用上次区域 + 8 档延时（无延迟/0.5秒..60秒）+ 预设管理。
//! 8. **拼图**（`open_stitch_window`, `Alt+D`）：添加图片 / 粘贴 / 新建截图 + 纵向/横向/自由 + 对齐方式 +
//!    间距/外边距 + 背景（透明/自动/白色/黑色/自定义）+ 自动排列 + 复制/保存/贴图。
//! 9. **录屏回放与导出**（`open_recording_playback_window`）：播放/暂停、上一帧/下一帧、倍速 (0.2x–2.0x)、
//!    时间轴剪辑 (起/止)、空间裁剪、系统/麦克风音量与静音、鼠标点击动画/按键显示/摄像头画中画/进度条、导出 MP4/GIF/WebP/APNG 及复制到剪贴板。

mod dialog;
mod layout;

use dialog::run_modal_window;
use layout::Kind;
use crate::dialog_style::{self, Skin};
use crate::clipboard::{
    decode_image_bytes_to_rgba, decode_image_file_to_rgba, write_image_to_clipboard,
};
use crate::ui_contract::{
    CustomCaptureDialogResult, CustomCaptureSpec, FeatureWindowError, ModernSaveChoice,
    OcrAsyncSource, OcrWindowOutcome, PlaybackExportOutcome, StitchCaptureCallback,
    StitchWindowOutcome, TranslateAsyncSource, TranslationWindowOutcome, UpdateDialogLaunch,
    UpdateDialogOutcome,
};
use core_types::command::{ExportFormat, ExportOptions, ExportResize, ShotAction};
use core_types::config::{ClipboardImageFileMode, CustomCapturePreset, DialogStyle};
use core_types::ocr::{
    DocumentBlock, FormulaCopyFormat, FormulaItem, LatexDelimiter, OcrLayoutMode, OcrResult,
    PunctuationMode, StructuredDocument, TableAlign, TableBorderMode, TableCell, TableDocument,
    TranslateBackend, TranslationMode, TranslationRegion, TranslationRequest, TranslationResult,
    VerticalOrder,
};
use core_types::recording::{
    AudioMixConfig, KeyOverlayStyle, MouseOverlayStyle, PlaybackSpeed, ProgressOverlayKind,
    ProgressOverlayStyle, RecordingExportOptions, RecordingFormat, RecordingQuality, TrimRange,
};
use core_types::stitch::{
    StitchAlign, StitchBackground, StitchCanvasConfig, StitchItem, StitchLayoutMode, StitchMargins,
};
use core_types::template::{TemplateContext, expand_filename_template};
use core_types::{
    AnnotationScene, AppConfig, BgraFrame, PhysicalPoint, PhysicalRect, PointF, RectF, RgbaColor,
    RgbaFrame,
};
use ocr_barcode::{
    WinRtTtsBackend, convert_latex_formula_with_options, detect_language,
    export_document_docx_bytes, export_formula_docx_bytes, export_table_xlsx_bytes,
    render_translated_image_overlay, resolve_effective_target_lang,
};
use pin_manager::render_formula_bgra;
use render_canvas::{export_image_bytes, render_stitch_canvas};
use screen_recorder::RecordedClip;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use uuid::Uuid;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    COLORREF, GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CALCRECT, DT_LEFT, DT_TOP, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FF_DONTCARE, FW_BOLD, FW_NORMAL, FillRect, GetDC, GetDIBits, GetStockObject,
    HALFTONE, HBITMAP, HDC, HFONT, HGDIOBJ, HOLLOW_BRUSH, InvalidateRect, LineTo, MoveToEx,
    OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, PS_SOLID, Rectangle, ReleaseDC, SRCCOPY, SelectObject, SetBkMode,
    SetStretchBltMode, SetTextColor, StretchDIBits, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, LVCF_FMT,
    LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCOLUMNW, LVHITTESTINFO, LVIF_TEXT, LVIR_BOUNDS, LVITEMW,
    LVM_DELETEALLITEMS, LVM_DELETECOLUMN, LVM_GETSUBITEMRECT, LVM_INSERTCOLUMNW, LVM_INSERTITEMW,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMTEXTW, LVM_SUBITEMHITTEST, LVS_EX_DOUBLEBUFFER,
    LVS_EX_FULLROWSELECT, LVS_EX_GRIDLINES, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, NM_CLICK,
    NM_DBLCLK, NMHDR, NMITEMACTIVATE, TBM_SETPOS, TBS_HORZ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, SetFocus, VK_END,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CB_ADDSTRING,
    CB_DELETESTRING, CB_GETCURSEL, CB_SETCURSEL, CBN_SELCHANGE, CBS_DROPDOWNLIST, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW,
    EN_CHANGE, EN_KILLFOCUS, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW,
    GWLP_USERDATA, HMENU, IDC_ARROW, IsWindow, KillTimer, LB_ADDSTRING, LB_GETCURSEL,
    LB_RESETCONTENT, LB_SETCURSEL, LBN_SELCHANGE, LBS_NOTIFY, LoadCursorW, MSG, PM_REMOVE,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE,
    SW_SHOW, SW_SHOWNOACTIVATE, SendMessageW, SetTimer,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_DROPFILES, WM_ERASEBKGND, WM_HSCROLL, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NOTIFY,
    WM_PAINT, WM_SETFONT, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CHILD,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_HSCROLL, WS_POPUP,
    WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const WM_APP_TTS_DONE: u32 = WM_APP + 21;

const EM_SETSEL: u32 = 0x00B1;
const TBM_GETPOS: u32 = 0x0400; // WM_USER

/// Official PixPin delay presets in seconds (`0 / 0.5 / 1 / 3 / 5 / 10 / 30 / 60`).
pub const CUSTOM_CAPTURE_DELAY_PRESETS: [f32; 8] = [0.0, 0.5, 1.0, 3.0, 5.0, 10.0, 30.0, 60.0];

/// Official PixPin 7 LaTeX delimiter modes.
pub const LATEX_DELIMITERS: [LatexDelimiter; 7] = [
    LatexDelimiter::None,
    LatexDelimiter::SingleDollar,
    LatexDelimiter::Paren,
    LatexDelimiter::DoubleDollar,
    LatexDelimiter::Bracket,
    LatexDelimiter::Equation,
    LatexDelimiter::EquationStar,
];

/// Official PixPin 7 Formula copy formats.
pub const FORMULA_COPY_FORMATS: [FormulaCopyFormat; 7] = [
    FormulaCopyFormat::LaTeX,
    FormulaCopyFormat::PlainText,
    FormulaCopyFormat::FormulaImage,
    FormulaCopyFormat::MathMl,
    FormulaCopyFormat::AsciiMath,
    FormulaCopyFormat::Typst,
    FormulaCopyFormat::WordEditableEquation,
];

/// Official PixPin 8 static export formats (`Pdf` unlocked free).
pub const EXPORT_FORMATS: [ExportFormat; 8] = [
    ExportFormat::Png,
    ExportFormat::Jpg,
    ExportFormat::Bmp,
    ExportFormat::Webp,
    ExportFormat::Avif,
    ExportFormat::Tiff,
    ExportFormat::Svg,
    ExportFormat::Pdf,
];

/// Localizes built-in capture/save preset titles into official PixPin Simplified Chinese.
fn localize_preset_title(p: &CustomCapturePreset) -> &str {
    match p.id.as_str() {
        "xiaohongshu" => "小红书笔记",
        "short_video" => "短视频",
        "wechat_cover" => "微信文章封面",
        "bilibili_cover" => "B站视频封面",
        "ecommerce_square" => "电商商品图",
        _ => &p.title,
    }
}

fn export_format_display_name(fmt: ExportFormat) -> &'static str {
    match fmt {
        ExportFormat::Png => "PNG",
        ExportFormat::Jpg => "JPEG",
        ExportFormat::Bmp => "BMP",
        ExportFormat::Webp => "WebP",
        ExportFormat::Avif => "AVIF",
        ExportFormat::Tiff => "TIFF",
        ExportFormat::Svg => "SVG",
        ExportFormat::Pdf => "PDF",
    }
}

// ============================================================================
// 1. 文字识别 (OCR) 窗口 (`open_ocr_window`)
// ============================================================================

/// OCR language selector presets (`P1-13`).
const OCR_WINDOW_LANGUAGES: [(&str, &str); 9] = [
    ("auto", "自动识别语言"),
    ("zh-Hans-CN", "简体中文"),
    ("zh-Hant-TW", "繁体中文"),
    ("en-US", "英语 (English)"),
    ("ja", "日语 (日本語)"),
    ("ko", "韩语 (한국어)"),
    ("fr", "法语 (Français)"),
    ("de", "德语 (Deutsch)"),
    ("es", "西班牙语 (Español)"),
];

/// Flattened clickable OCR word/line entry for left-image <-> right-text highlight linking.
#[derive(Debug, Clone)]
pub struct OcrHighlightBox {
    pub text: String,
    pub bounds: RectF,
}

/// Pure-Rust controller state for the OCR Result Window.
#[derive(Debug, Clone)]
pub struct OcrWindowState {
    pub ocr: OcrResult,
    pub layout: OcrLayoutMode,
    pub remove_spaces: bool,
    pub punctuation: PunctuationMode,
    pub vertical_order: VerticalOrder,
    pub show_original_image: bool,
    pub copy_all_closes: bool,
    pub copy_selected_closes: bool,
    pub copy_on_close: bool,
    pub language_tag: String,
    pub highlight_boxes: Vec<OcrHighlightBox>,
    pub selected_box_idx: Option<usize>,
    pub text: String,
    pub outcome: OcrWindowOutcome,
}

fn collect_ocr_highlight_boxes(ocr: &OcrResult) -> Vec<OcrHighlightBox> {
    let mut out = Vec::new();
    for block in &ocr.blocks {
        for line in &block.lines {
            if !line.words.is_empty() {
                for w in &line.words {
                    if !w.text.trim().is_empty() {
                        out.push(OcrHighlightBox {
                            text: w.text.clone(),
                            bounds: w.bounds,
                        });
                    }
                }
            } else if !line.text.trim().is_empty() {
                out.push(OcrHighlightBox {
                    text: line.text.clone(),
                    bounds: line.bounds,
                });
            }
        }
    }
    out
}

impl OcrWindowState {
    pub fn new(ocr: OcrResult, config: &AppConfig) -> Self {
        let layout = config.system.ocr.default_layout;
        let remove_spaces = config.system.ocr.remove_spaces;
        let punctuation = config.system.ocr.punctuation;
        let vertical_order = VerticalOrder::RightToLeft;
        let text = ocr.format_text(layout, remove_spaces, punctuation, vertical_order);
        let highlight_boxes = collect_ocr_highlight_boxes(&ocr);
        Self {
            ocr,
            layout,
            remove_spaces,
            punctuation,
            vertical_order,
            show_original_image: true,
            copy_all_closes: !config.system.ocr.show_dialog_on_copy_all,
            copy_selected_closes: !config.system.ocr.show_dialog_on_copy_selected,
            copy_on_close: false,
            language_tag: config.system.ocr.default_language.clone(),
            highlight_boxes,
            selected_box_idx: None,
            text,
            outcome: OcrWindowOutcome::default(),
        }
    }

    /// Updates OCR result after switching recognition language.
    pub fn set_ocr_result(&mut self, ocr: OcrResult) {
        self.highlight_boxes = collect_ocr_highlight_boxes(&ocr);
        self.selected_box_idx = None;
        self.ocr = ocr;
        self.reformat();
    }

    /// Hit-test an image-space coordinate against detected OCR word/line boxes.
    pub fn hit_test_image_point(&mut self, img_x: f32, img_y: f32) -> Option<(usize, String)> {
        for (idx, b) in self.highlight_boxes.iter().enumerate() {
            if img_x >= b.bounds.x - 3.0
                && img_x <= b.bounds.right() + 3.0
                && img_y >= b.bounds.y - 3.0
                && img_y <= b.bounds.bottom() + 3.0
            {
                self.selected_box_idx = Some(idx);
                return Some((idx, b.text.clone()));
            }
        }
        None
    }

    /// Finds UTF-16 character range `(start, end)` of `needle` inside `haystack` for `EM_SETSEL`.
    pub fn find_utf16_span(haystack: &str, needle: &str) -> Option<(usize, usize)> {
        let trimmed = needle.trim();
        if trimmed.is_empty() {
            return None;
        }
        let byte_idx = haystack.find(trimmed)?;
        let start_u16 = haystack[..byte_idx].encode_utf16().count();
        let len_u16 = trimmed.encode_utf16().count();
        Some((start_u16, start_u16 + len_u16))
    }

    /// Cycles layout mode (`Ctrl+L`): `SmartParagraph -> MergeLines -> PreserveLines -> SmartParagraph`.
    pub fn cycle_layout(&mut self) {
        self.layout = match self.layout {
            OcrLayoutMode::SmartParagraph => OcrLayoutMode::MergeLines,
            OcrLayoutMode::MergeLines => OcrLayoutMode::PreserveLines,
            OcrLayoutMode::PreserveLines => OcrLayoutMode::SmartParagraph,
        };
        self.reformat();
    }

    /// Re-runs PixPin's OCR layout reconstruction over the raw OCR blocks.
    pub fn reformat(&mut self) {
        self.text = self.ocr.format_text(
            self.layout,
            self.remove_spaces,
            self.punctuation,
            self.vertical_order,
        );
    }

    /// Synthesize current OCR text to WAV bytes using offline WinRT TTS.
    pub fn synthesize_tts_wav(&self, language_tag: &str) -> Result<Vec<u8>, FeatureWindowError> {
        let tts = WinRtTtsBackend::new();
        Ok(tts.synthesize_wav(&self.text, language_tag, 1.0)?)
    }

    /// Save synthesized TTS audio directly to `path`.
    pub fn save_tts_wav(
        &mut self,
        path: &Path,
        language_tag: &str,
    ) -> Result<usize, FeatureWindowError> {
        let wav = self.synthesize_tts_wav(language_tag)?;
        write_file_checked(path, &wav)?;
        self.outcome.saved_audio = Some(path.to_path_buf());
        Ok(wav.len())
    }
}

/// Runs WinRT TTS playback on a background thread so Win32 UI windows NEVER freeze (`P1-13`).
fn spawn_background_tts(
    hwnd: HWND,
    busy: Arc<AtomicBool>,
    text: String,
    lang_tag: String,
) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if busy.swap(true, Ordering::AcqRel) {
        return false;
    }
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let ok = WinRtTtsBackend::new().speak_now(&text, &lang_tag, 1.0).is_ok();
        busy.store(false, Ordering::Release);
        let h = HWND(hwnd_raw as *mut c_void);
        unsafe {
            if IsWindow(Some(h)).as_bool() {
                let _ = PostMessageW(Some(h), WM_APP_TTS_DONE, WPARAM(usize::from(ok)), LPARAM(0));
            }
        }
    });
    true
}

/// Opens the `< 12 ms` WinDeck Liquid Glass Direct2D 1.1 Async OCR Window immediately with
/// the GPU-uploaded screenshot and animated shimmer skeleton while WinRT OCR + fast QR scan run
/// off the UI thread.
pub fn open_ocr_window_async(
    source: OcrAsyncSource<'_>,
    config: &AppConfig,
) -> Result<OcrWindowOutcome, FeatureWindowError> {
    glass_windows::open_ocr_window_async_impl(source, config)
}

/// Backward-compatible OCR window entry point delegating cleanly to [`open_ocr_window_async`]
/// using the already-computed `ocr` result (zero redundant OCR work!).
pub fn open_ocr_window(
    frame: &RgbaFrame,
    ocr: &OcrResult,
    config: &AppConfig,
) -> Result<OcrWindowOutcome, FeatureWindowError> {
    let source = OcrAsyncSource::new(frame.clone()).with_cached_ocr(Some(ocr.clone()));
    open_ocr_window_async(source, config)
}

/// Renders a realistic 150% HiDPI (`1590 × 1020 px`) offline PNG preview of the WinDeck Liquid
/// Glass OCR Window (`--preview-ocr`). Drops every COM/WIC/D2D handle strictly before returning.
pub fn render_ocr_preview_png(
    config: &AppConfig,
    out_path: &Path,
    dark_override: Option<bool>,
) -> Result<(), FeatureWindowError> {
    glass_windows::render_ocr_preview_png_impl(config, out_path, dark_override)
}

// ============================================================================
// 2. AI 翻译窗口 (`open_translation_window`)
// ============================================================================

/// Pure-Rust controller state for AI Translation Window (图片到文本 / 图片到图片).
#[derive(Debug, Clone)]
pub struct TranslationWindowState {
    pub mode: TranslationMode,
    pub target_lang: String,
    pub fallback_lang: String,
    pub enable_fallback: bool,
    pub side_by_side_sync_zoom: bool,
    pub zoom: f32,
    pub result: TranslationResult,
    pub rendered_overlay: Option<RgbaFrame>,
}

impl TranslationWindowState {
    pub fn new(frame: &RgbaFrame, initial: Option<&TranslationResult>, config: &AppConfig) -> Self {
        let result = initial.cloned().unwrap_or_default();
        let rendered_overlay = if !result.regions.is_empty() {
            Some(render_translated_image_overlay(frame, &result))
        } else {
            None
        };
        Self {
            mode: config.system.translation.mode,
            target_lang: config.system.translation.target_lang.clone(),
            fallback_lang: config.system.translation.fallback_lang.clone(),
            enable_fallback: config.system.translation.enable_fallback_lang,
            side_by_side_sync_zoom: true,
            zoom: 1.0,
            result,
            rendered_overlay,
        }
    }

    pub fn effective_target_for_source(&self, source_text: &str) -> String {
        let detected = detect_language(source_text);
        let fb = if self.enable_fallback {
            Some(self.fallback_lang.as_str())
        } else {
            None
        };
        resolve_effective_target_lang(&detected, &self.target_lang, fb)
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(0.25, 4.0);
    }

    /// Re-render the Image-to-Image in-place overlay via `ocr_barcode::render_translated_image_overlay`.
    pub fn render_overlay(&mut self, frame: &RgbaFrame) -> RgbaFrame {
        let img = render_translated_image_overlay(frame, &self.result);
        self.rendered_overlay = Some(img.clone());
        img
    }

    /// Re-translate edited source text via configured translation backend.
    /// In `ImageToImage` mode, preserves existing OCR region boxes so `render_overlay` updates
    /// the translated bitmap in place!
    pub fn retranslate_with_backend(
        &mut self,
        edited_source: &str,
        backend: &dyn TranslateBackend,
    ) -> Result<&TranslationResult, FeatureWindowError> {
        let prev_regions = self.result.regions.clone();
        let req = TranslationRequest {
            source_text: Some(edited_source.to_string()),
            source_lang: None,
            target_lang: self.target_lang.clone(),
            fallback_lang: if self.enable_fallback {
                Some(self.fallback_lang.clone())
            } else {
                None
            },
            mode: self.mode,
        };
        let mut new_res = backend.translate_text(&req)?;
        if !prev_regions.is_empty() {
            let src_lines: Vec<&str> = edited_source.lines().collect();
            let dst_lines: Vec<&str> = new_res.translated_text.lines().collect();
            if dst_lines.len() == prev_regions.len() {
                new_res.regions = prev_regions
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut reg)| {
                        if let Some(s) = src_lines.get(i) {
                            reg.source_text = (*s).to_string();
                        }
                        reg.translated_text = dst_lines[i].trim().to_string();
                        reg
                    })
                    .collect();
            } else {
                // Re-translate per region so every bounding box receives accurate translated text.
                let mut rebuilt = Vec::with_capacity(prev_regions.len());
                for (i, mut reg) in prev_regions.into_iter().enumerate() {
                    let src_piece = src_lines
                        .get(i)
                        .copied()
                        .unwrap_or(reg.source_text.as_str())
                        .trim();
                    if !src_piece.is_empty() {
                        let sub_req = TranslationRequest {
                            source_text: Some(src_piece.to_string()),
                            source_lang: None,
                            target_lang: self.target_lang.clone(),
                            fallback_lang: if self.enable_fallback {
                                Some(self.fallback_lang.clone())
                            } else {
                                None
                            },
                            mode: self.mode,
                        };
                        if let Ok(sub) = backend.translate_text(&sub_req) {
                            reg.source_text = src_piece.to_string();
                            reg.translated_text = sub.translated_text;
                        }
                    }
                    rebuilt.push(reg);
                }
                new_res.regions = rebuilt;
            }
        }
        self.result = new_res;
        Ok(&self.result)
    }

    /// Full mode-aware re-translation (`P0-19`):
    /// - In `ImageToText`: translates `edited_source` cleanly.
    /// - In `ImageToImage`: re-translates regions (or runs full `translate_image` if no regions yet),
    ///   then immediately re-runs `render_translated_image_overlay(frame, &self.result)`!
    pub fn retranslate_for_mode(
        &mut self,
        frame: &RgbaFrame,
        edited_source: &str,
        backend: &dyn TranslateBackend,
    ) -> Result<&TranslationResult, FeatureWindowError> {
        if self.mode == TranslationMode::ImageToImage {
            if self.result.regions.is_empty() {
                let req = TranslationRequest {
                    source_text: None,
                    source_lang: None,
                    target_lang: self.target_lang.clone(),
                    fallback_lang: if self.enable_fallback {
                        Some(self.fallback_lang.clone())
                    } else {
                        None
                    },
                    mode: TranslationMode::ImageToImage,
                };
                match backend.translate_image(frame, &req) {
                    Ok(res) if !res.regions.is_empty() => {
                        self.result = res;
                    }
                    Ok(mut res) => {
                        if !edited_source.trim().is_empty() {
                            let _ = self.retranslate_with_backend(edited_source, backend)?;
                        } else {
                            if res.regions.is_empty() && !res.translated_text.is_empty() {
                                res.regions.push(TranslationRegion {
                                    bounds: RectF::new(
                                        8.0,
                                        8.0,
                                        (frame.width as f32 - 16.0).max(16.0),
                                        (frame.height as f32 - 16.0).max(16.0),
                                    ),
                                    source_text: res.source_text.clone(),
                                    translated_text: res.translated_text.clone(),
                                });
                            }
                            self.result = res;
                        }
                    }
                    Err(e) => {
                        if !edited_source.trim().is_empty() {
                            let _ = self.retranslate_with_backend(edited_source, backend)?;
                        } else {
                            return Err(e.into());
                        }
                    }
                }
            } else {
                let _ = self.retranslate_with_backend(edited_source, backend)?;
            }
            if self.result.regions.is_empty() && !self.result.translated_text.trim().is_empty() {
                self.result.regions.push(TranslationRegion {
                    bounds: RectF::new(
                        8.0,
                        8.0,
                        (frame.width as f32 - 16.0).max(16.0),
                        (frame.height as f32 - 16.0).max(16.0),
                    ),
                    source_text: self.result.source_text.clone(),
                    translated_text: self.result.translated_text.clone(),
                });
            }
            let _ = self.render_overlay(frame);
            Ok(&self.result)
        } else {
            self.retranslate_with_backend(edited_source, backend)
        }
    }
}

/// Opens the `< 12 ms` WinDeck Liquid Glass Direct2D 1.1 Async AI Translation Window
/// (`图译图 (原位覆盖)` | `图译文 (对照)` | `原图译图 (双屏)` + `Space` hold-to-peek original).
pub fn open_translation_window_async(
    source: TranslateAsyncSource<'_>,
    config: &AppConfig,
) -> Result<TranslationWindowOutcome, FeatureWindowError> {
    glass_windows::open_translation_window_async_impl(source, config)
}

/// Backward-compatible AI Translation window entry point delegating cleanly to
/// [`open_translation_window_async`].
pub fn open_translation_window(
    frame: &RgbaFrame,
    initial: Option<TranslationResult>,
    config: &AppConfig,
) -> Result<TranslationWindowOutcome, FeatureWindowError> {
    let source = TranslateAsyncSource::new(frame.clone(), config.system.proxy.clone())
        .with_initial_result(initial);
    open_translation_window_async(source, config)
}

/// Renders a realistic 150% HiDPI (`1620 × 1050 px`) offline PNG preview of the WinDeck Liquid
/// Glass AI Translation Window (`--preview-translate`). Drops every COM/WIC/D2D handle strictly
/// before returning.
pub fn render_translate_preview_png(
    config: &AppConfig,
    out_path: &Path,
    dark_override: Option<bool>,
) -> Result<(), FeatureWindowError> {
    glass_windows::render_translate_preview_png_impl(config, out_path, dark_override)
}

/// Opens the `< 12 ms` WinDeck Liquid Glass Direct2D 1.1 Software Update modal dialog
/// (`520 × 440 DIP`, dark/light adaptive matching `config`).
///
/// Accepts optional pre-fetched `ReleaseInfo` / pre-staged `.exe` path (for `AutoUpgrade`
/// ready-to-restart flow) or immediately kicks off an async background GitHub Releases check.
/// Strictly releases all Direct2D / DirectWrite / DXGI / DComp COM objects before returning.
pub fn open_update_dialog(
    config: &AppConfig,
    launch: UpdateDialogLaunch,
) -> Result<UpdateDialogOutcome, FeatureWindowError> {
    glass_windows::open_update_dialog_impl(config, launch)
}

/// Renders a 150% HiDPI (`780 × 660 px`) offline PNG preview of the WinDeck Liquid Glass
/// Software Update Dialog. Drops all COM/WIC/D2D handles strictly before returning.
pub fn render_update_preview_png(
    config: &AppConfig,
    out_path: &Path,
    dark_override: Option<bool>,
) -> Result<(), FeatureWindowError> {
    glass_windows::render_update_preview_png_impl(config, out_path, dark_override)
}

// ============================================================================
// 3. 表格识别窗口 (`open_table_window`)
// ============================================================================

/// Pure-Rust editable spreadsheet controller for Table Recognition (`Shift+Q`).
#[derive(Debug, Clone)]
pub struct TableWindowState {
    pub table: TableDocument,
    pub selected_row: usize,
    pub selected_col: usize,
    pub fill_merged_in_csv: bool,
}

impl TableWindowState {
    pub fn new(table: TableDocument) -> Self {
        let table = if table.row_count() == 0 {
            TableDocument::new(2, 2)
        } else {
            table
        };
        Self {
            table,
            selected_row: 0,
            selected_col: 0,
            fill_merged_in_csv: false,
        }
    }

    pub fn insert_col(&mut self, index: usize) {
        let cols = self.table.col_count();
        let pos = index.min(cols);
        for row in &mut self.table.rows {
            row.insert(pos, TableCell::default());
        }
    }

    pub fn delete_col(&mut self, index: usize) -> bool {
        if index >= self.table.col_count() || self.table.col_count() <= 1 {
            return false;
        }
        for row in &mut self.table.rows {
            row.remove(index);
        }
        if self.selected_col >= self.table.col_count() {
            self.selected_col = self.table.col_count().saturating_sub(1);
        }
        true
    }

    pub fn set_selected_align(&mut self, align: TableAlign) {
        if let Some(cell) = self
            .table
            .rows
            .get_mut(self.selected_row)
            .and_then(|r| r.get_mut(self.selected_col))
        {
            cell.align = align;
        }
    }

    pub fn to_tsv(&self) -> String {
        self.table
            .rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|c| if c.covered { "" } else { c.text.as_str() })
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn export_xlsx(&self) -> Result<Vec<u8>, FeatureWindowError> {
        Ok(export_table_xlsx_bytes(&self.table)?)
    }

    pub fn export_csv(&self) -> String {
        self.table.to_csv(self.fill_merged_in_csv)
    }
}

/// Lazily opens the Table Recognition Window with an interactive Win32 ListView grid
/// (`LVS_REPORT` + double-click inline cell editor) and XLSX / CSV export (`P1-14`).
pub fn open_table_window(
    frame: &RgbaFrame,
    initial_table: TableDocument,
) -> Result<Option<TableDocument>, FeatureWindowError> {
    open_table_window_with_config(frame, initial_table, &AppConfig::default())
}

pub fn open_table_window_with_config(
    frame: &RgbaFrame,
    initial_table: TableDocument,
    config: &AppConfig,
) -> Result<Option<TableDocument>, FeatureWindowError> {
    let mut state = TableWindowState::new(initial_table);
    let dark = dialog_style::is_dark(config.appearance.theme_mode);
    let mut accepted = false;

    struct TblHost<'a> {
        frame: &'a RgbaFrame,
        state: &'a mut TableWindowState,
        accepted: &'a mut bool,
        grid_lv: HWND,
        inline_edit: HWND,
        inline_editing: Option<(usize, usize)>,
        cell_edit: HWND,
        border_cb: HWND,
        align_cb: HWND,
        header_chk: HWND,
        status_lbl: HWND,
        lv_col_count: usize,
    }

    fn refresh_table_listview(lv: HWND, table: &TableDocument, prev_cols: &mut usize, dpi: i32) {
        unsafe {
            SendMessageW(lv, LVM_DELETEALLITEMS, None, None);
            // Rebuild columns whenever column count changes.
            let target_cols = table.col_count().max(1);
            let total_lv_cols = target_cols + 1; // col 0 = row index
            let rebuilt = *prev_cols != total_lv_cols;
            if rebuilt {
                for _ in 0..*prev_cols {
                    SendMessageW(lv, LVM_DELETECOLUMN, Some(WPARAM(0)), Some(LPARAM(0)));
                }
                let mut row_hdr = to_wide("行");
                let mut col0 = LVCOLUMNW {
                    mask: LVCF_FMT | LVCF_WIDTH | LVCF_TEXT,
                    fmt: LVCFMT_LEFT,
                    cx: dip(46, dpi),
                    pszText: PWSTR(row_hdr.as_mut_ptr()),
                    ..Default::default()
                };
                SendMessageW(
                    lv,
                    LVM_INSERTCOLUMNW,
                    Some(WPARAM(0)),
                    Some(LPARAM(&mut col0 as *mut LVCOLUMNW as isize)),
                );
                let col_w = dip(86, dpi);
                for c in 0..target_cols {
                    let mut title = to_wide(&format!("列 {}", c + 1));
                    let mut col = LVCOLUMNW {
                        mask: LVCF_FMT | LVCF_WIDTH | LVCF_TEXT,
                        fmt: LVCFMT_LEFT,
                        cx: col_w,
                        pszText: PWSTR(title.as_mut_ptr()),
                        ..Default::default()
                    };
                    SendMessageW(
                        lv,
                        LVM_INSERTCOLUMNW,
                        Some(WPARAM(c + 1)),
                        Some(LPARAM(&mut col as *mut LVCOLUMNW as isize)),
                    );
                }
                *prev_cols = total_lv_cols;
            }

            for (r, row) in table.rows.iter().enumerate() {
                let mut row_num = to_wide(&format!("{}", r + 1));
                let mut item = LVITEMW {
                    mask: LVIF_TEXT,
                    iItem: r as i32,
                    iSubItem: 0,
                    pszText: PWSTR(row_num.as_mut_ptr()),
                    ..Default::default()
                };
                SendMessageW(
                    lv,
                    LVM_INSERTITEMW,
                    Some(WPARAM(0)),
                    Some(LPARAM(&mut item as *mut LVITEMW as isize)),
                );
                for (c, cell) in row.iter().enumerate() {
                    let disp = if cell.covered {
                        "[已合并]".to_string()
                    } else if cell.row_span > 1 || cell.col_span > 1 {
                        format!("{} ({}×{})", cell.text, cell.row_span, cell.col_span)
                    } else {
                        cell.text.clone()
                    };
                    let mut cell_w = to_wide(&disp);
                    let mut sub = LVITEMW {
                        mask: LVIF_TEXT,
                        iItem: r as i32,
                        iSubItem: (c + 1) as i32,
                        pszText: PWSTR(cell_w.as_mut_ptr()),
                        ..Default::default()
                    };
                    SendMessageW(
                        lv,
                        LVM_SETITEMTEXTW,
                        Some(WPARAM(r)),
                        Some(LPARAM(&mut sub as *mut LVITEMW as isize)),
                    );
                }
            }
            if rebuilt { dialog::fit_table_columns(lv, dpi); }
        }
    }

    fn commit_inline_edit(h: &mut TblHost<'_>, dpi: i32) {
        if let Some((r, c)) = h.inline_editing.take() {
            let txt = get_text(h.inline_edit);
            unsafe {
                let _ = ShowWindow(h.inline_edit, SW_HIDE);
            }
            let _ = h.state.table.set_cell_text(r, c, txt.clone());
            set_text(h.cell_edit, &txt);
            refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
            set_text(
                h.status_lbl,
                &format!("已更新单元格（第 {} 行，第 {} 列）。", r + 1, c + 1),
            );
        }
    }

    let mut host = TblHost {
        frame,
        state: &mut state,
        accepted: &mut accepted,
        grid_lv: HWND::default(),
        inline_edit: HWND::default(),
        inline_editing: None,
        cell_edit: HWND::default(),
        border_cb: HWND::default(),
        align_cb: HWND::default(),
        header_chk: HWND::default(),
        status_lbl: HWND::default(),
        lv_col_count: 0,
    };

    run_modal_window(
        "SwiftPin_TableWindow_v1",
        "Pip 点影 — 表格识别",
        Kind::Table,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            let _ = ui.button(hwnd, 301, "插入行");
            let _ = ui.button(hwnd, 302, "删除行");
            let _ = ui.button(hwnd, 303, "插入列");
            let _ = ui.button(hwnd, 304, "删除列");
            let _ = ui.button(hwnd, 305, "合并单元格");
            let _ = ui.button(hwnd, 306, "拆分单元格");
            let _ = ui.button(hwnd, 307, "升序排序");
            let _ = ui.button(hwnd, 308, "降序排序");
            let _ = ui.button(hwnd, 309, "撤销");
            let _ = ui.button(hwnd, 310, "重做");
            h.header_chk = ui.checkbox(hwnd, 311, "含标题行", h.state.table.first_row_is_header);

            h.border_cb = ui.combo(hwnd, 312, &["边框：无边框", "边框：外边框", "边框：所有单元格"],
                match h.state.table.border_mode {
                    TableBorderMode::None => 0,
                    TableBorderMode::OuterOnly => 1,
                    TableBorderMode::AllCells => 2,
                },
            );
            h.align_cb = ui.combo(hwnd, 313, &["对齐：自动", "对齐：左对齐", "对齐：居中", "对齐：右对齐"], 0);
            let init_txt = h
                .state
                .table
                .rows
                .first()
                .and_then(|r| r.first())
                .map(|c| c.text.as_str())
                .unwrap_or("");
            h.cell_edit = ui.edit(hwnd, 315, init_txt);
            let _ = ui.button(hwnd, 316, "更新单元格");

            unsafe {
                let icc = INITCOMMONCONTROLSEX {
                    dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                    dwICC: ICC_LISTVIEW_CLASSES,
                };
                let _ = InitCommonControlsEx(&icc);
            }
            h.grid_lv = make_ctrl(
                hwnd,
                "SysListView32",
                "",
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | WS_VSCROLL
                    | WS_HSCROLL
                    | WINDOW_STYLE(LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS),
                WINDOW_EX_STYLE(0),
                0, 0, 1, 1,
                317,
                ui.fonts.regular,
            );
            unsafe {
                let ex_style = (LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES | LVS_EX_DOUBLEBUFFER) as isize;
                SendMessageW(
                    h.grid_lv,
                    LVM_SETEXTENDEDLISTVIEWSTYLE,
                    Some(WPARAM(0)),
                    Some(LPARAM(ex_style)),
                );
            }
            refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, ui.dpi);

            // Hidden inline EDIT box positioned dynamically over any double-clicked ListView cell!
            h.inline_edit = make_ctrl(
                hwnd,
                "EDIT",
                "",
                WS_CHILD | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                WINDOW_EX_STYLE(0),
                0,
                0,
                100,
                22,
                322,
                ui.fonts.regular,
            );

            h.status_lbl = ui.status(hwnd, "双击单元格即可编辑");
            let _ = ui.button(hwnd, 318, "复制表格");
            let _ = ui.button(hwnd, 319, "导出 XLSX");
            let _ = ui.button(hwnd, 320, "导出 CSV");
            let _ = ui.button(hwnd, 321, "完成");
        },
        |hwnd, dpi, msg, wparam, lparam, h| match msg {
            WM_PAINT => {
                unsafe {
                    let hdc = HDC(wparam.0 as *mut _);
                    paint_rgba_preview_on_bg(hdc, h.frame, dialog::area(hwnd, 0), 1.0, Skin::new(dark).canvas);
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                if h.inline_editing.is_some() {
                    if wparam.0 == VK_RETURN.0 as usize {
                        commit_inline_edit(h, dpi);
                        return Some(LRESULT(0));
                    }
                    if wparam.0 == VK_ESCAPE.0 as usize {
                        h.inline_editing = None;
                        unsafe {
                            let _ = ShowWindow(h.inline_edit, SW_HIDE);
                        }
                        return Some(LRESULT(0));
                    }
                }
                None
            }
            WM_NOTIFY => {
                let hdr = unsafe { &*(lparam.0 as *const NMHDR) };
                if hdr.idFrom == 317 && (hdr.code == NM_CLICK || hdr.code == NM_DBLCLK) {
                    let act = unsafe { &*(lparam.0 as *const NMITEMACTIVATE) };
                    let mut hti = LVHITTESTINFO {
                        pt: act.ptAction,
                        ..Default::default()
                    };
                    unsafe {
                        SendMessageW(
                            h.grid_lv,
                            LVM_SUBITEMHITTEST,
                            Some(WPARAM(0)),
                            Some(LPARAM(&mut hti as *mut LVHITTESTINFO as isize)),
                        );
                    }
                    if hti.iItem >= 0 && hti.iSubItem >= 1 {
                        let r = hti.iItem as usize;
                        let c = (hti.iSubItem - 1) as usize;
                        if r < h.state.table.row_count() && c < h.state.table.col_count() {
                            commit_inline_edit(h, dpi);
                            h.state.selected_row = r;
                            h.state.selected_col = c;
                            let cell_txt = h.state.table.rows[r][c].text.clone();
                            set_text(h.cell_edit, &cell_txt);
                            set_text(
                                h.status_lbl,
                                &format!("当前选中：第 {} 行，第 {} 列（双击可直接编辑）", r + 1, c + 1),
                            );

                            if hdr.code == NM_DBLCLK {
                                let mut sub_rc = RECT {
                                    left: LVIR_BOUNDS as i32,
                                    top: hti.iSubItem,
                                    right: 0,
                                    bottom: 0,
                                };
                                unsafe {
                                    let ok = SendMessageW(
                                        h.grid_lv,
                                        LVM_GETSUBITEMRECT,
                                        Some(WPARAM(r)),
                                        Some(LPARAM(&mut sub_rc as *mut RECT as isize)),
                                    )
                                    .0 != 0;
                                    if ok {
                                        let mut origin = [windows::Win32::Foundation::POINT::default()];
                                        windows::Win32::Graphics::Gdi::MapWindowPoints(
                                            Some(h.grid_lv), Some(hwnd), &mut origin,
                                        );
                                        let ex = origin[0].x + sub_rc.left + 2;
                                        let ey = origin[0].y + sub_rc.top + 2;
                                        let ew = (sub_rc.right - sub_rc.left).max(dip(60, dpi));
                                        let eh = (sub_rc.bottom - sub_rc.top).max(dip(22, dpi));
                                        set_text(h.inline_edit, &cell_txt);
                                        h.inline_editing = Some((r, c));
                                        let _ = SetWindowPos(
                                            h.inline_edit,
                                            None,
                                            ex,
                                            ey,
                                            ew,
                                            eh,
                                            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0),
                                        );
                                        let _ = ShowWindow(h.inline_edit, SW_SHOW);
                                        let _ = SetFocus(Some(h.inline_edit));
                                        SendMessageW(
                                            h.inline_edit,
                                            EM_SETSEL,
                                            Some(WPARAM(0)),
                                            Some(LPARAM(-1)),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    return Some(LRESULT(0));
                }
                None
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match (id, notify) {
                    (322, EN_KILLFOCUS) => {
                        commit_inline_edit(h, dpi);
                    }
                    (301, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        h.state.table.insert_row(h.state.selected_row + 1);
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (302, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let _ = h.state.table.delete_row(h.state.selected_row);
                        h.state.selected_row = h.state.selected_row.min(h.state.table.row_count().saturating_sub(1));
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (303, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        h.state.insert_col(h.state.selected_col + 1);
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (304, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let _ = h.state.delete_col(h.state.selected_col);
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (305, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let r = h.state.selected_row;
                        let c = h.state.selected_col;
                        if c + 1 < h.state.table.col_count() {
                            let _ = h.state.table.merge_cells(r, c, r, c + 1);
                            refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                        } else if r + 1 < h.state.table.row_count() {
                            let _ = h.state.table.merge_cells(r, c, r + 1, c);
                            refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                        }
                    }
                    (306, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let _ = h.state.table.split_cell(h.state.selected_row, h.state.selected_col);
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (307, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let ok = h.state.table.sort_by_column(h.state.selected_col, true);
                        set_text(
                            h.status_lbl,
                            if ok {
                                "已按当前列升序排序。"
                            } else {
                                "存在跨行合并单元格，请先拆分后再排序。"
                            },
                        );
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (308, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let ok = h.state.table.sort_by_column(h.state.selected_col, false);
                        set_text(
                            h.status_lbl,
                            if ok {
                                "已按当前列降序排序。"
                            } else {
                                "存在跨行合并单元格，请先拆分后再排序。"
                            },
                        );
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (309, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let _ = h.state.table.undo();
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (310, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let _ = h.state.table.redo();
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (311, BN_CLICKED) => {
                        h.state.table.first_row_is_header = get_checked(h.header_chk);
                    }
                    (312, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.border_cb, CB_GETCURSEL, None, None).0 };
                        h.state.table.border_mode = match sel {
                            0 => TableBorderMode::None,
                            1 => TableBorderMode::OuterOnly,
                            _ => TableBorderMode::AllCells,
                        };
                    }
                    (313, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.align_cb, CB_GETCURSEL, None, None).0 };
                        h.state.set_selected_align(match sel {
                            1 => TableAlign::Left,
                            2 => TableAlign::Center,
                            3 => TableAlign::Right,
                            _ => TableAlign::Auto,
                        });
                    }
                    (316, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        let txt = get_text(h.cell_edit);
                        let _ = h.state.table.set_cell_text(h.state.selected_row, h.state.selected_col, txt);
                        refresh_table_listview(h.grid_lv, &h.state.table, &mut h.lv_col_count, dpi);
                    }
                    (318, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        copy_text_to_clipboard(hwnd, &h.state.to_tsv());
                        set_text(h.status_lbl, "已复制表格内容 (TSV) 到剪贴板。");
                    }
                    (319, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        if let Some(path) =
                            browse_save_file(hwnd, "Excel 工作簿 (*.xlsx)\0*.xlsx\0\0", "xlsx", "table.xlsx")
                        {
                            match h.state.export_xlsx().and_then(|b| write_file_checked(&path, &b)) {
                                Ok(()) => set_text(h.status_lbl, &format!("已导出 XLSX 至 {}", path.display())),
                                Err(e) => set_text(h.status_lbl, &format!("导出 XLSX 失败：{e}")),
                            }
                        }
                    }
                    (320, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        if let Some(path) =
                            browse_save_file(hwnd, "CSV 表格 (*.csv)\0*.csv\0\0", "csv", "table.csv")
                        {
                            let csv = h.state.export_csv();
                            match write_file_checked(&path, csv.as_bytes()) {
                                Ok(()) => set_text(h.status_lbl, &format!("已导出 CSV 至 {}", path.display())),
                                Err(e) => set_text(h.status_lbl, &format!("导出 CSV 失败：{e}")),
                            }
                        }
                    }
                    (321, BN_CLICKED) => {
                        commit_inline_edit(h, dpi);
                        *h.accepted = true;
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        },
    )?;

    Ok(if accepted { Some(state.table) } else { None })
}

// ============================================================================
// 4. 公式识别窗口 (`open_formula_window`)
// ============================================================================

/// Pure-Rust state for Formula Recognition (`Shift+F`, 7 delimiters + 7 copy formats + graphical render).
#[derive(Debug, Clone)]
pub struct FormulaWindowState {
    pub formulas: Vec<FormulaItem>,
    pub selected_idx: usize,
    pub delimiter: LatexDelimiter,
    pub copy_format: FormulaCopyFormat,
    pub strip_extra_spaces: bool,
    pub rendered_bitmap: RgbaFrame,
}

impl FormulaWindowState {
    pub fn new(formulas: Vec<FormulaItem>) -> Self {
        let formulas = if formulas.is_empty() {
            vec![FormulaItem {
                id: 1,
                latex: String::new(),
                bounds: RectF::default(),
                confidence: 1.0,
            }]
        } else {
            formulas
        };
        let mut s = Self {
            formulas,
            selected_idx: 0,
            delimiter: LatexDelimiter::DoubleDollar,
            copy_format: FormulaCopyFormat::LaTeX,
            strip_extra_spaces: true,
            rendered_bitmap: RgbaFrame::new_solid(64, 48, RgbaColor::WHITE),
        };
        s.refresh_rendered_formula(2.0);
        s
    }

    pub fn current_latex(&self) -> &str {
        self.formulas
            .get(self.selected_idx)
            .map(|f| f.latex.as_str())
            .unwrap_or("")
    }

    pub fn set_current_latex(&mut self, latex: String) {
        if let Some(item) = self.formulas.get_mut(self.selected_idx) {
            item.latex = latex;
        }
        self.refresh_rendered_formula(2.0);
    }

    /// Re-renders the current LaTeX formula into a crisp HiDPI graphical bitmap using
    /// `pin_manager::render_formula_bgra` (`P0-20`).
    pub fn refresh_rendered_formula(&mut self, dpi_scale: f32) -> &RgbaFrame {
        let raw = self.current_latex().trim();
        let src = if raw.is_empty() { "y = f(x)" } else { raw };
        self.rendered_bitmap = render_formula_bgra(
            src,
            32.0,
            dpi_scale.clamp(1.0, 3.0),
            RgbaColor::rgb(24, 24, 28),
            RgbaColor::WHITE,
        )
        .to_rgba();
        &self.rendered_bitmap
    }

    /// Renders a high-resolution formula bitmap suitable for clipboard image copy & PNG export.
    pub fn render_export_bitmap(&self) -> RgbaFrame {
        let raw = self.current_latex().trim();
        let src = if raw.is_empty() { " " } else { raw };
        render_formula_bgra(
            src,
            40.0,
            2.0,
            RgbaColor::rgb(20, 20, 24),
            RgbaColor::WHITE,
        )
        .to_rgba()
    }

    /// Convert current formula using `ocr_barcode::convert_latex_formula_with_options`.
    pub fn convert_current(&self, format: FormulaCopyFormat) -> String {
        convert_latex_formula_with_options(
            self.current_latex(),
            format,
            self.delimiter,
            self.strip_extra_spaces,
        )
    }

    pub fn export_docx_bytes(&self) -> Result<Vec<u8>, FeatureWindowError> {
        Ok(export_formula_docx_bytes(&self.formulas)?)
    }

    pub fn export_svg_string(&self) -> String {
        self.convert_current(FormulaCopyFormat::FormulaImage)
    }

    /// Exports the **rendered graphical LaTeX formula** as PNG (`P0-20`, NOT the source screenshot!).
    pub fn export_png_bytes(&self, _source_frame: &RgbaFrame) -> Result<Vec<u8>, FeatureWindowError> {
        let rendered = self.render_export_bitmap();
        let opts = ExportOptions {
            format: ExportFormat::Png,
            ..Default::default()
        };
        Ok(export_image_bytes(&rendered, None, &opts)?)
    }
}

/// Lazily opens the Formula Recognition Window with real graphical LaTeX preview,
/// bitmap clipboard copy (`FormulaImage`), 7 delimiters, 7 copy formats, and DOCX/SVG/PNG export (`P0-20`).
pub fn open_formula_window(
    frame: &RgbaFrame,
    initial_formulas: Vec<FormulaItem>,
) -> Result<Vec<FormulaItem>, FeatureWindowError> {
    open_formula_window_with_config(frame, initial_formulas, &AppConfig::default())
}

pub fn open_formula_window_with_config(
    frame: &RgbaFrame,
    initial_formulas: Vec<FormulaItem>,
    config: &AppConfig,
) -> Result<Vec<FormulaItem>, FeatureWindowError> {
    let mut state = FormulaWindowState::new(initial_formulas);
    let dark = dialog_style::is_dark(config.appearance.theme_mode);

    struct FrmHost<'a> {
        frame: &'a RgbaFrame,
        state: &'a mut FormulaWindowState,
        list_lb: HWND,
        latex_edit: HWND,
        preview_edit: HWND,
        delim_cb: HWND,
        fmt_cb: HWND,
        strip_chk: HWND,
        status_lbl: HWND,
    }

    let mut host = FrmHost {
        frame,
        state: &mut state,
        list_lb: HWND::default(),
        latex_edit: HWND::default(),
        preview_edit: HWND::default(),
        delim_cb: HWND::default(),
        fmt_cb: HWND::default(),
        strip_chk: HWND::default(),
        status_lbl: HWND::default(),
    };

    run_modal_window(
        "SwiftPin_FormulaWindow_v1",
        "Pip 点影 — 公式识别",
        Kind::Formula,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            h.delim_cb = ui.combo(hwnd, 401, &[
                    "无定界符",
                    "行内 $...$",
                    "行内 \\(...\\)",
                    "行间 $$...$$",
                    "行间 \\[...\\]",
                    "equation 环境",
                    "equation* 环境",
                ],
                3,
            );
            h.fmt_cb = ui.combo(hwnd, 402, &[
                    "LaTeX",
                    "纯文本",
                    "公式图像 (位图)",
                    "MathML",
                    "AsciiMath",
                    "Typst",
                    "Word 可编辑公式",
                ],
                0,
            );
            h.strip_chk = ui.checkbox(hwnd, 403, "去除多余空格", h.state.strip_extra_spaces);
            let _ = ui.button(hwnd, 404, "复制公式");
            let _ = ui.button(hwnd, 405, "导出 DOCX");
            let _ = ui.button(hwnd, 406, "导出 SVG");
            let _ = ui.button(hwnd, 407, "导出 PNG");

            h.latex_edit = ui.multiline_edit(hwnd, 408, h.state.current_latex(), false);
            let preview = h.state.convert_current(h.state.copy_format);
            h.preview_edit = ui.multiline_edit(hwnd, 409, &preview, true);

            h.list_lb = ui.listbox(hwnd, 410);
            unsafe {
                for (i, item) in h.state.formulas.iter().enumerate() {
                    let row = to_wide(&format!("{}.  {}", i + 1, item.latex));
                    SendMessageW(h.list_lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(row.as_ptr() as isize)));
                }
                SendMessageW(h.list_lb, LB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));
            }

            h.status_lbl = ui.status(hwnd, "编辑 LaTeX 源码即可刷新公式预览");
            let _ = ui.button(hwnd, 411, "关闭");
        },
        |hwnd, _dpi, msg, wparam, _lparam, h| match msg {
            WM_PAINT => {
                unsafe {
                    let hdc = HDC(wparam.0 as *mut _);
                    // Left pane: source capture image
                    paint_rgba_preview_on_bg(hdc, h.frame, dialog::area(hwnd, 0), 1.0, Skin::new(dark).canvas);
                    // Top-center pane: REAL graphical rendered LaTeX formula bitmap!
                    let f_rect = dialog::area(hwnd, 1);
                    paint_rgba_preview_on_bg(
                        hdc,
                        &h.state.rendered_bitmap,
                        f_rect,
                        1.0,
                        COLORREF(0x00FFFFFF),
                    );
                    let border_pen = CreatePen(PS_SOLID, 1, Skin::new(dark).line);
                    let old_p = SelectObject(hdc, HGDIOBJ(border_pen.0));
                    let old_b = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
                    let _ = Rectangle(hdc, f_rect.left, f_rect.top, f_rect.right, f_rect.bottom);
                    let _ = SelectObject(hdc, old_b);
                    let _ = SelectObject(hdc, old_p);
                    let _ = DeleteObject(HGDIOBJ(border_pen.0));
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match (id, notify) {
                    (401, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.delim_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.state.delimiter = LATEX_DELIMITERS.get(sel).copied().unwrap_or(LatexDelimiter::DoubleDollar);
                        set_text(h.preview_edit, &h.state.convert_current(h.state.copy_format));
                    }
                    (402, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.fmt_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.state.copy_format = FORMULA_COPY_FORMATS.get(sel).copied().unwrap_or(FormulaCopyFormat::LaTeX);
                        set_text(h.preview_edit, &h.state.convert_current(h.state.copy_format));
                    }
                    (403, BN_CLICKED) => {
                        h.state.strip_extra_spaces = get_checked(h.strip_chk);
                        set_text(h.preview_edit, &h.state.convert_current(h.state.copy_format));
                    }
                    (408, EN_CHANGE) => {
                        h.state.set_current_latex(get_text(h.latex_edit));
                        set_text(h.preview_edit, &h.state.convert_current(h.state.copy_format));
                        let f_rect = dialog::area(hwnd, 1);
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), Some(&f_rect), false);
                        }
                    }
                    (410, LBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.list_lb, LB_GETCURSEL, None, None).0 };
                        if sel >= 0 {
                            h.state.selected_idx = sel as usize;
                            h.state.refresh_rendered_formula(2.0);
                            set_text(h.latex_edit, h.state.current_latex());
                            set_text(h.preview_edit, &h.state.convert_current(h.state.copy_format));
                            let f_rect = dialog::area(hwnd, 1);
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), Some(&f_rect), false);
                            }
                        }
                    }
                    (404, BN_CLICKED) => {
                        if h.state.copy_format == FormulaCopyFormat::FormulaImage {
                            let bmp = h.state.render_export_bitmap();
                            match write_image_to_clipboard(
                                &bmp,
                                ClipboardImageFileMode::Disabled,
                                None,
                                &std::env::temp_dir(),
                            ) {
                                Ok(()) => set_text(
                                    h.status_lbl,
                                    "已复制高清渲染公式位图 (PNG + CF_DIBV5) 到剪贴板。",
                                ),
                                Err(e) => set_text(h.status_lbl, &format!("复制公式位图失败：{e}")),
                            }
                        } else {
                            let formatted = h.state.convert_current(h.state.copy_format);
                            copy_text_to_clipboard(hwnd, &formatted);
                            set_text(h.status_lbl, "已按所选格式复制公式到剪贴板。");
                        }
                    }
                    (405, BN_CLICKED) => {
                        if let Some(p) =
                            browse_save_file(hwnd, "Word 文档 (*.docx)\0*.docx\0\0", "docx", "formulas.docx")
                        {
                            match h.state.export_docx_bytes().and_then(|b| write_file_checked(&p, &b)) {
                                Ok(()) => set_text(h.status_lbl, "已导出 Word 可编辑公式文档 (.docx)。"),
                                Err(e) => set_text(h.status_lbl, &format!("导出 DOCX 失败：{e}")),
                            }
                        }
                    }
                    (406, BN_CLICKED) => {
                        if let Some(p) =
                            browse_save_file(hwnd, "SVG 矢量图 (*.svg)\0*.svg\0\0", "svg", "formula.svg")
                        {
                            let svg = h.state.export_svg_string();
                            let _ = write_file_checked(&p, svg.as_bytes());
                            set_text(h.status_lbl, "已导出 SVG 矢量公式。");
                        }
                    }
                    (407, BN_CLICKED) => {
                        if let Some(p) =
                            browse_save_file(hwnd, "PNG 图片 (*.png)\0*.png\0\0", "png", "formula.png")
                        {
                            match h.state.export_png_bytes(h.frame).and_then(|png| write_file_checked(&p, &png)) {
                                Ok(()) => set_text(h.status_lbl, "已导出高清渲染公式 PNG 图片。"),
                                Err(e) => set_text(h.status_lbl, &format!("导出公式 PNG 失败：{e}")),
                            }
                        }
                    }
                    (411, BN_CLICKED) => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        },
    )?;

    Ok(state.formulas)
}

// ============================================================================
// 5. 文档识别窗口 (`open_document_window`)
// ============================================================================

/// Pure-Rust controller for Document Recognition (`Shift+E`) with real styled preview & multi-page PDF.
#[derive(Debug, Clone)]
pub struct DocumentWindowState {
    pub doc: StructuredDocument,
    pub markdown: String,
    pub preview_mode: bool,
    pub preview_page_idx: usize,
    pub preview_pages: Vec<RgbaFrame>,
}

impl DocumentWindowState {
    pub fn new(doc: StructuredDocument) -> Self {
        let markdown = doc.to_markdown();
        Self {
            doc,
            markdown,
            preview_mode: false,
            preview_page_idx: 0,
            preview_pages: Vec::new(),
        }
    }

    /// Synchronize edited Markdown back into structured `DocumentBlock`s (headings, lists, tables, formulas, paragraphs).
    pub fn apply_markdown_edit(&mut self, md: &str) {
        self.markdown = md.replace("\r\n", "\n");
        let mut blocks = Vec::new();
        for chunk in self.markdown.split("\n\n") {
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("### ") {
                blocks.push(DocumentBlock::Heading {
                    level: 3,
                    text: rest.trim().to_string(),
                });
            } else if let Some(rest) = trimmed.strip_prefix("## ") {
                blocks.push(DocumentBlock::Heading {
                    level: 2,
                    text: rest.trim().to_string(),
                });
            } else if let Some(rest) = trimmed.strip_prefix("# ") {
                blocks.push(DocumentBlock::Heading {
                    level: 1,
                    text: rest.trim().to_string(),
                });
            } else if trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() > 4 {
                blocks.push(DocumentBlock::Formula(FormulaItem {
                    id: blocks.len() as u64 + 1,
                    latex: trimmed[2..trimmed.len() - 2].trim().to_string(),
                    bounds: RectF::default(),
                    confidence: 1.0,
                }));
            } else if trimmed.starts_with('|') && trimmed.contains('\n') {
                let mut rows: Vec<Vec<TableCell>> = Vec::new();
                for line in trimmed.lines() {
                    let l = line.trim();
                    if !l.starts_with('|') {
                        continue;
                    }
                    let cols: Vec<&str> = l
                        .trim_matches('|')
                        .split('|')
                        .map(str::trim)
                        .collect();
                    // Skip Markdown separator row `| --- | --- |`
                    if cols.iter().all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')) {
                        continue;
                    }
                    rows.push(
                        cols.into_iter()
                            .map(|t| TableCell {
                                text: t.replace("\\|", "|"),
                                ..TableCell::default()
                            })
                            .collect(),
                    );
                }
                if !rows.is_empty() {
                    let max_c = rows.iter().map(Vec::len).max().unwrap_or(1);
                    for row in &mut rows {
                        row.resize_with(max_c, TableCell::default);
                    }
                    let mut tbl = TableDocument::default();
                    tbl.rows = rows;
                    tbl.border_mode = TableBorderMode::AllCells;
                    tbl.first_row_is_header = true;
                    blocks.push(DocumentBlock::Table(tbl));
                }
            } else if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
                let items = trimmed
                    .lines()
                    .map(|l| l.trim_start_matches(['-', '*', ' ']).trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                blocks.push(DocumentBlock::List {
                    ordered: false,
                    items,
                });
            } else if trimmed
                .lines()
                .next()
                .is_some_and(|l| l.trim_start().chars().next().is_some_and(|c| c.is_ascii_digit()) && l.contains(". "))
            {
                let items = trimmed
                    .lines()
                    .map(|l| {
                        l.split_once(". ")
                            .map(|(_, rest)| rest.trim().to_string())
                            .unwrap_or_else(|| l.trim().to_string())
                    })
                    .filter(|s| !s.is_empty())
                    .collect();
                blocks.push(DocumentBlock::List {
                    ordered: true,
                    items,
                });
            } else {
                blocks.push(DocumentBlock::Paragraph(trimmed.to_string()));
            }
        }
        self.doc.blocks = blocks;
    }

    /// Re-renders styled preview pages of the edited `StructuredDocument` (`P0-21`).
    pub fn rebuild_preview_pages(&mut self) {
        self.preview_pages = render_structured_document_pages(&self.doc, 620, 820, 32, 1.0);
        if self.preview_page_idx >= self.preview_pages.len() {
            self.preview_page_idx = self.preview_pages.len().saturating_sub(1);
        }
    }

    pub fn export_docx_bytes(&self) -> Result<Vec<u8>, FeatureWindowError> {
        Ok(export_document_docx_bytes(&self.doc)?)
    }

    /// Renders the edited Markdown / `StructuredDocument` into a clean multi-page A4 PDF
    /// (`P0-21` — NEVER dumps the raw input screenshot!).
    pub fn export_pdf_bytes(&self, _frame: &RgbaFrame) -> Result<Vec<u8>, FeatureWindowError> {
        let pages = render_structured_document_pages(&self.doc, 1240, 1754, 72, 1.85);
        encode_multipage_frames_to_pdf(&pages)
    }

    pub fn export_latex(&self) -> String {
        self.doc.to_latex()
    }
}

/// Renders a `StructuredDocument` into clean paginated white pages using native GDI ClearType text
/// + `pin_manager::render_formula_bgra` for math blocks (`P0-21`).
fn render_structured_document_pages(
    doc: &StructuredDocument,
    page_w: u32,
    page_h: u32,
    margin: u32,
    scale: f32,
) -> Vec<RgbaFrame> {
    let inner_w = page_w.saturating_sub(margin * 2).max(120);
    let footer_h = (36.0 * scale).round() as u32;
    let max_y = page_h.saturating_sub(margin + footer_h);

    let mut pages: Vec<Vec<u8>> = Vec::new();
    let new_page = || -> Vec<u8> { vec![255u8; (page_w * page_h * 4) as usize] };
    let mut cur_buf = new_page();
    let mut cur_y = margin;

    let blocks: Vec<DocumentBlock> = if doc.blocks.is_empty() {
        vec![DocumentBlock::Paragraph("（空文档）".into())]
    } else {
        doc.blocks.clone()
    };

    for block in &blocks {
        match block {
            DocumentBlock::Heading { level, text } => {
                let font_px = match level {
                    1 => (26.0 * scale).round() as i32,
                    2 => (21.0 * scale).round() as i32,
                    _ => (17.0 * scale).round() as i32,
                };
                let needed = measure_gdi_text_height(text, inner_w as i32, font_px, true) as u32
                    + (14.0 * scale).round() as u32;
                if cur_y + needed > max_y && cur_y > margin {
                    pages.push(std::mem::replace(&mut cur_buf, new_page()));
                    cur_y = margin;
                }
                let drawn = draw_gdi_text_into_rgba(
                    &mut cur_buf,
                    page_w,
                    page_h,
                    margin,
                    cur_y,
                    inner_w,
                    max_y.saturating_sub(cur_y),
                    text,
                    font_px,
                    true,
                    [22, 34, 56],
                );
                cur_y += drawn + (4.0 * scale).round() as u32;
                if *level <= 2 && cur_y + 2 < max_y {
                    draw_rgba_hline(&mut cur_buf, page_w, page_h, margin, cur_y, inner_w, [215, 222, 232]);
                    cur_y += (10.0 * scale).round() as u32;
                } else {
                    cur_y += (6.0 * scale).round() as u32;
                }
            }
            DocumentBlock::Paragraph(p) => {
                let font_px = (14.0 * scale).round() as i32;
                let needed = measure_gdi_text_height(p, inner_w as i32, font_px, false) as u32
                    + (10.0 * scale).round() as u32;
                if cur_y + needed > max_y && cur_y > margin {
                    pages.push(std::mem::replace(&mut cur_buf, new_page()));
                    cur_y = margin;
                }
                let drawn = draw_gdi_text_into_rgba(
                    &mut cur_buf,
                    page_w,
                    page_h,
                    margin,
                    cur_y,
                    inner_w,
                    max_y.saturating_sub(cur_y),
                    p,
                    font_px,
                    false,
                    [34, 38, 44],
                );
                cur_y += drawn + (10.0 * scale).round() as u32;
            }
            DocumentBlock::List { ordered, items } => {
                let font_px = (14.0 * scale).round() as i32;
                let indent = (18.0 * scale).round() as u32;
                for (idx, it) in items.iter().enumerate() {
                    let line = if *ordered {
                        format!("{}. {it}", idx + 1)
                    } else {
                        format!("• {it}")
                    };
                    let needed = measure_gdi_text_height(
                        &line,
                        inner_w.saturating_sub(indent) as i32,
                        font_px,
                        false,
                    ) as u32
                        + (6.0 * scale).round() as u32;
                    if cur_y + needed > max_y && cur_y > margin {
                        pages.push(std::mem::replace(&mut cur_buf, new_page()));
                        cur_y = margin;
                    }
                    let drawn = draw_gdi_text_into_rgba(
                        &mut cur_buf,
                        page_w,
                        page_h,
                        margin + indent,
                        cur_y,
                        inner_w.saturating_sub(indent),
                        max_y.saturating_sub(cur_y),
                        &line,
                        font_px,
                        false,
                        [38, 42, 48],
                    );
                    cur_y += drawn + (5.0 * scale).round() as u32;
                }
                cur_y += (6.0 * scale).round() as u32;
            }
            DocumentBlock::Table(tbl) => {
                let cols = tbl.col_count().max(1);
                let col_w = (inner_w / cols as u32).max(40);
                let font_px = (13.0 * scale).round() as i32;
                let row_h = (28.0 * scale).round() as u32;
                for (r_idx, row) in tbl.rows.iter().enumerate() {
                    if cur_y + row_h > max_y && cur_y > margin {
                        pages.push(std::mem::replace(&mut cur_buf, new_page()));
                        cur_y = margin;
                    }
                    let is_hdr = r_idx == 0 && tbl.first_row_is_header;
                    if is_hdr {
                        fill_rgba_rect(&mut cur_buf, page_w, page_h, margin, cur_y, col_w * cols as u32, row_h, [240, 244, 250]);
                    }
                    for (c_idx, cell) in row.iter().enumerate() {
                        let cx = margin + (c_idx as u32) * col_w;
                        draw_rgba_rect_outline(&mut cur_buf, page_w, page_h, cx, cur_y, col_w, row_h, [190, 198, 210]);
                        let _ = draw_gdi_text_into_rgba(
                            &mut cur_buf,
                            page_w,
                            page_h,
                            cx + 6,
                            cur_y + 4,
                            col_w.saturating_sub(12),
                            row_h.saturating_sub(6),
                            &cell.text,
                            font_px,
                            is_hdr,
                            [28, 32, 38],
                        );
                    }
                    cur_y += row_h;
                }
                cur_y += (12.0 * scale).round() as u32;
            }
            DocumentBlock::Formula(f) => {
                let rendered = render_formula_bgra(
                    &f.latex,
                    22.0,
                    scale.clamp(1.0, 2.5),
                    RgbaColor::rgb(24, 24, 30),
                    RgbaColor::WHITE,
                )
                .to_rgba();
                let fh = rendered.height.min(max_y.saturating_sub(margin));
                if cur_y + fh + 10 > max_y && cur_y > margin {
                    pages.push(std::mem::replace(&mut cur_buf, new_page()));
                    cur_y = margin;
                }
                let blit_x = margin + inner_w.saturating_sub(rendered.width) / 2;
                blit_rgba_into(&mut cur_buf, page_w, page_h, &rendered, blit_x, cur_y);
                cur_y += fh + (12.0 * scale).round() as u32;
            }
            DocumentBlock::Image { caption, asset_name, .. } => {
                let label = if caption.is_empty() {
                    format!("[图片：{asset_name}]")
                } else {
                    format!("[图片：{caption} ({asset_name})]")
                };
                let font_px = (13.0 * scale).round() as i32;
                let box_h = (36.0 * scale).round() as u32;
                if cur_y + box_h > max_y && cur_y > margin {
                    pages.push(std::mem::replace(&mut cur_buf, new_page()));
                    cur_y = margin;
                }
                fill_rgba_rect(&mut cur_buf, page_w, page_h, margin, cur_y, inner_w, box_h, [246, 248, 252]);
                draw_rgba_rect_outline(&mut cur_buf, page_w, page_h, margin, cur_y, inner_w, box_h, [200, 208, 220]);
                let _ = draw_gdi_text_into_rgba(
                    &mut cur_buf,
                    page_w,
                    page_h,
                    margin + 10,
                    cur_y + 8,
                    inner_w.saturating_sub(20),
                    box_h.saturating_sub(10),
                    &label,
                    font_px,
                    false,
                    [80, 90, 105],
                );
                cur_y += box_h + (10.0 * scale).round() as u32;
            }
        }
    }
    pages.push(cur_buf);

    // Draw clean page footer ("第 X / N 页") on every page.
    let total = pages.len();
    let footer_font = (11.0 * scale).round() as i32;
    let footer_y = page_h.saturating_sub(margin + (18.0 * scale).round() as u32);
    pages
        .into_iter()
        .enumerate()
        .map(|(i, mut buf)| {
            let footer_txt = format!("第 {} / {} 页", i + 1, total);
            let _ = draw_gdi_text_into_rgba(
                &mut buf,
                page_w,
                page_h,
                margin,
                footer_y,
                inner_w,
                (24.0 * scale).round() as u32,
                &footer_txt,
                footer_font,
                false,
                [128, 134, 144],
            );
            RgbaFrame::from_vec(page_w, page_h, page_w * 4, buf)
                .unwrap_or_else(|| RgbaFrame::new_solid(page_w, page_h, RgbaColor::WHITE))
        })
        .collect()
}

/// Encodes one or more rendered A4 page bitmaps into a valid multi-page PDF 1.4 document (`P0-21`).
fn encode_multipage_frames_to_pdf(pages: &[RgbaFrame]) -> Result<Vec<u8>, FeatureWindowError> {
    if pages.is_empty() {
        return Err(FeatureWindowError::Other("文档页面为空，无法导出 PDF".into()));
    }
    const A4_W_PT: f32 = 595.28;
    const A4_H_PT: f32 = 841.89;

    let mut page_jpegs: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(pages.len());
    let jpg_opts = ExportOptions {
        format: ExportFormat::Jpg,
        quality: 92,
        ..Default::default()
    };
    for page in pages {
        let jpg = export_image_bytes(page, None, &jpg_opts)?;
        page_jpegs.push((page.width, page.height, jpg));
    }

    let count = page_jpegs.len();
    let total_objects = 2 + count * 3;
    let mut offsets = vec![0usize; total_objects + 1];
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    offsets[1] = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets[2] = pdf.len();
    let kids: String = (0..count)
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    pdf.extend_from_slice(
        format!("2 0 obj\n<< /Type /Pages /Kids [ {kids} ] /Count {count} >>\nendobj\n").as_bytes(),
    );

    for (i, (w, h, jpg)) in page_jpegs.iter().enumerate() {
        let page_id = 3 + i * 3;
        let img_id = 4 + i * 3;
        let content_id = 5 + i * 3;

        offsets[page_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {A4_W_PT:.2} {A4_H_PT:.2}] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n"
            )
            .as_bytes(),
        );

        offsets[img_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpg.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(jpg);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        let content = format!("q\n{A4_W_PT:.2} 0 0 {A4_H_PT:.2} 0 0 cm\n/Im0 Do\nQ\n");
        offsets[content_id] = pdf.len();
        pdf.extend_from_slice(
            format!(
                "{content_id} 0 obj\n<< /Length {} >>\nstream\n{content}endstream\nendobj\n",
                content.len()
            )
            .as_bytes(),
        );
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", total_objects + 1).as_bytes());
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            total_objects + 1
        )
        .as_bytes(),
    );
    Ok(pdf)
}

/// Lazily opens the Document Recognition Window (原图预览 + 真排版预览 / Markdown 源码切换 + Word/PDF/LaTeX/Markdown 导出).
pub fn open_document_window(
    frame: &RgbaFrame,
    initial_document: StructuredDocument,
) -> Result<Option<StructuredDocument>, FeatureWindowError> {
    open_document_window_with_config(frame, initial_document, &AppConfig::default())
}

pub fn open_document_window_with_config(
    frame: &RgbaFrame,
    initial_document: StructuredDocument,
    config: &AppConfig,
) -> Result<Option<StructuredDocument>, FeatureWindowError> {
    let mut state = DocumentWindowState::new(initial_document);
    let dark = dialog_style::is_dark(config.appearance.theme_mode);
    let mut saved = false;

    struct DocHost<'a> {
        frame: &'a RgbaFrame,
        state: &'a mut DocumentWindowState,
        saved: &'a mut bool,
        toggle_btn: HWND,
        prev_page_btn: HWND,
        next_page_btn: HWND,
        md_edit: HWND,
        status_lbl: HWND,
    }

    let mut host = DocHost {
        frame,
        state: &mut state,
        saved: &mut saved,
        toggle_btn: HWND::default(),
        prev_page_btn: HWND::default(),
        next_page_btn: HWND::default(),
        md_edit: HWND::default(),
        status_lbl: HWND::default(),
    };

    run_modal_window(
        "SwiftPin_DocumentWindow_v1",
        "Pip 点影 — 文档识别",
        Kind::Document,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            h.toggle_btn = ui.button(hwnd, 501, "切换到排版预览");
            let _ = ui.button(hwnd, 502, "复制 Markdown");
            let _ = ui.button(hwnd, 503, "导出 Word");
            let _ = ui.button(hwnd, 504, "导出 PDF");
            let _ = ui.button(hwnd, 505, "导出 LaTeX");
            let _ = ui.button(hwnd, 506, "导出 Markdown");
            h.prev_page_btn = ui.button(hwnd, 509, "上一页");
            h.next_page_btn = ui.button(hwnd, 510, "下一页");
            unsafe {
                let _ = ShowWindow(h.prev_page_btn, SW_HIDE);
                let _ = ShowWindow(h.next_page_btn, SW_HIDE);
            }

            h.md_edit = ui.multiline_edit(hwnd, 507, &h.state.markdown, false);
            h.status_lbl = ui.status(hwnd, "正在编辑 Markdown 源码");
            let _ = ui.button(hwnd, 508, "完成");
        },
        |hwnd, _dpi, msg, wparam, _lparam, h| match msg {
            WM_PAINT => {
                unsafe {
                    let hdc = HDC(wparam.0 as *mut _);
                    paint_rgba_preview_on_bg(hdc, h.frame, dialog::area(hwnd, 0), 1.0, Skin::new(dark).canvas);
                    if h.state.preview_mode {
                        let pv_rect = dialog::area(hwnd, 1);
                        if let Some(page) = h.state.preview_pages.get(h.state.preview_page_idx) {
                            paint_rgba_preview_on_bg(
                                hdc,
                                page,
                                pv_rect,
                                1.0,
                                Skin::new(dark).canvas,
                            );
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match (id, notify) {
                    (501, BN_CLICKED) => {
                        if !h.state.preview_mode {
                            h.state.apply_markdown_edit(&get_text(h.md_edit));
                            h.state.rebuild_preview_pages();
                            h.state.preview_mode = true;
                            set_text(h.toggle_btn, "编辑 Markdown");
                            unsafe {
                                let _ = ShowWindow(h.md_edit, SW_HIDE);
                                let _ = ShowWindow(h.prev_page_btn, SW_SHOW);
                                let _ = ShowWindow(h.next_page_btn, SW_SHOW);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            set_text(
                                h.status_lbl,
                                &format!(
                                    "当前视图：结构化文档排版预览（第 {} / {} 页）",
                                    h.state.preview_page_idx + 1,
                                    h.state.preview_pages.len().max(1)
                                ),
                            );
                        } else {
                            h.state.preview_mode = false;
                            set_text(h.toggle_btn, "切换到排版预览");
                            unsafe {
                                let _ = ShowWindow(h.md_edit, SW_SHOW);
                                let _ = ShowWindow(h.prev_page_btn, SW_HIDE);
                                let _ = ShowWindow(h.next_page_btn, SW_HIDE);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            set_text(h.status_lbl, "当前视图：Markdown 源码编辑");
                        }
                    }
                    (509, BN_CLICKED) => {
                        if h.state.preview_mode && h.state.preview_page_idx > 0 {
                            h.state.preview_page_idx -= 1;
                            set_text(
                                h.status_lbl,
                                &format!(
                                    "当前视图：结构化文档排版预览（第 {} / {} 页）",
                                    h.state.preview_page_idx + 1,
                                    h.state.preview_pages.len().max(1)
                                ),
                            );
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        }
                    }
                    (510, BN_CLICKED) => {
                        if h.state.preview_mode
                            && h.state.preview_page_idx + 1 < h.state.preview_pages.len()
                        {
                            h.state.preview_page_idx += 1;
                            set_text(
                                h.status_lbl,
                                &format!(
                                    "当前视图：结构化文档排版预览（第 {} / {} 页）",
                                    h.state.preview_page_idx + 1,
                                    h.state.preview_pages.len().max(1)
                                ),
                            );
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        }
                    }
                    (502, BN_CLICKED) => {
                        if !h.state.preview_mode {
                            let md = get_text(h.md_edit);
                            h.state.apply_markdown_edit(&md);
                        }
                        copy_text_to_clipboard(hwnd, &h.state.markdown);
                        set_text(h.status_lbl, "已复制 Markdown 到剪贴板。");
                    }
                    (503, BN_CLICKED) => {
                        if !h.state.preview_mode {
                            h.state.apply_markdown_edit(&get_text(h.md_edit));
                        }
                        if let Some(p) =
                            browse_save_file(hwnd, "Word 文档 (*.docx)\0*.docx\0\0", "docx", "document.docx")
                        {
                            match h.state.export_docx_bytes().and_then(|b| write_file_checked(&p, &b)) {
                                Ok(()) => set_text(h.status_lbl, "已导出 Word (.docx) 文档。"),
                                Err(e) => set_text(h.status_lbl, &format!("导出 Word 失败：{e}")),
                            }
                        }
                    }
                    (504, BN_CLICKED) => {
                        if !h.state.preview_mode {
                            h.state.apply_markdown_edit(&get_text(h.md_edit));
                        }
                        if let Some(p) =
                            browse_save_file(hwnd, "PDF 文档 (*.pdf)\0*.pdf\0\0", "pdf", "document.pdf")
                        {
                            match h.state.export_pdf_bytes(h.frame).and_then(|b| write_file_checked(&p, &b)) {
                                Ok(()) => set_text(h.status_lbl, "已将当前文档排版导出为多页 PDF。"),
                                Err(e) => set_text(h.status_lbl, &format!("导出 PDF 失败：{e}")),
                            }
                        }
                    }
                    (505, BN_CLICKED) => {
                        if !h.state.preview_mode {
                            h.state.apply_markdown_edit(&get_text(h.md_edit));
                        }
                        if let Some(p) =
                            browse_save_file(hwnd, "LaTeX 源码 (*.tex)\0*.tex\0\0", "tex", "document.tex")
                        {
                            let _ = write_file_checked(&p, h.state.export_latex().as_bytes());
                            set_text(h.status_lbl, "已导出 LaTeX (.tex) 文档。");
                        }
                    }
                    (506, BN_CLICKED) => {
                        if !h.state.preview_mode {
                            h.state.apply_markdown_edit(&get_text(h.md_edit));
                        }
                        if let Some(p) =
                            browse_save_file(hwnd, "Markdown 文档 (*.md)\0*.md\0\0", "md", "document.md")
                        {
                            let _ = write_file_checked(&p, h.state.markdown.as_bytes());
                            set_text(h.status_lbl, "已导出 Markdown (.md) 文档。");
                        }
                    }
                    (508, BN_CLICKED) => {
                        if !h.state.preview_mode {
                            h.state.apply_markdown_edit(&get_text(h.md_edit));
                        }
                        *h.saved = true;
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        },
    )?;

    Ok(if saved { Some(state.doc) } else { None })
}

// ============================================================================
// 6. 保存图片（现代保存对话框）(`open_modern_save_dialog` & `estimate_encoded_size`)
// ============================================================================

/// Real-time encoded byte-size estimator calling `render_canvas::export_image_bytes`.
pub fn estimate_encoded_size(
    frame: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    options: &ExportOptions,
) -> Result<usize, FeatureWindowError> {
    let bytes = export_image_bytes(frame, scene, options)?;
    Ok(bytes.len())
}

/// Formats the live compression preview label in Chinese (`预估大小: ... KB`).
pub fn format_modern_save_size_label(
    bytes: Option<usize>,
    raw_bytes: usize,
    quality: u8,
    fmt: ExportFormat,
) -> String {
    match bytes {
        Some(b) => {
            let ratio = if raw_bytes > 0 {
                (b as f64 / raw_bytes as f64) * 100.0
            } else {
                100.0
            };
            format!(
                "预估大小: {:.1} KB    ·    {}    ·    画质 {}    ·    原始大小的 {:.1}%",
                b as f64 / 1024.0,
                export_format_display_name(fmt),
                quality,
                ratio
            )
        }
        None => "当前格式暂不支持大小估算".into(),
    }
}

/// Pure-Rust controller state for the Modern Save Dialog (shared presets + live visual & size compression preview).
#[derive(Debug, Clone)]
pub struct ModernSaveState {
    pub orig_width: u32,
    pub orig_height: u32,
    pub lock_aspect: bool,
    pub target_dir: PathBuf,
    pub filename: String,
    pub options: ExportOptions,
    pub copy_file: bool,
    pub copy_path: bool,
    pub presets: Vec<CustomCapturePreset>,
    pub bookmarks: Vec<String>,
    pub last_estimated_bytes: Option<usize>,
    /// Live compressed preview bitmap decoded back from the actual encoded JPEG/WebP/PNG/BMP/TIFF bytes (`P1-15`).
    pub compressed_preview: Option<RgbaFrame>,
}

impl ModernSaveState {
    pub fn new(frame: &RgbaFrame, config: &AppConfig, template_ctx: &TemplateContext) -> Self {
        let mut filename = expand_filename_template(
            &config.save.manual_save.filename_template,
            template_ctx,
        );
        if filename.is_empty() {
            filename = "SwiftPin_Capture.png".into();
        }
        let target_dir = if !template_ctx.my_desktop.is_empty() {
            PathBuf::from(&template_ctx.my_desktop)
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };
        let presets = if config.screenshot.custom_presets.is_empty() {
            CustomCapturePreset::built_in_presets()
        } else {
            config.screenshot.custom_presets.clone()
        };
        let options = ExportOptions {
            format: config.save.manual_save.initial_format(),
            quality: config.save.image_quality,
            write_exif: config.save.write_exif,
            ..Default::default()
        };
        let mut s = Self {
            orig_width: frame.width,
            orig_height: frame.height,
            lock_aspect: true,
            target_dir,
            filename,
            options,
            copy_file: config.save.post_save_copy_file,
            copy_path: config.save.post_save_copy_path,
            presets,
            bookmarks: config.save.path_bookmarks.clone(),
            last_estimated_bytes: None,
            compressed_preview: None,
        };
        s.sync_filename_extension();
        s
    }

    pub fn set_format(&mut self, fmt: ExportFormat) {
        self.options.format = fmt;
        self.sync_filename_extension();
    }

    pub fn set_quality(&mut self, quality: u8) {
        self.options.quality = quality.clamp(1, 100);
    }

    pub fn set_resize_pixels(&mut self, width: u32, height: u32) {
        self.options.resize = ExportResize::Pixels {
            width: width.max(1),
            height: height.max(1),
        };
    }

    pub fn set_resize_percent(&mut self, pct: f32) {
        self.options.resize = ExportResize::Percent(pct.clamp(1.0, 400.0));
    }

    /// Computes locked height from width using original aspect ratio.
    pub fn locked_height_for_width(&self, w: u32) -> u32 {
        let ratio = (self.orig_width.max(1) as f64) / (self.orig_height.max(1) as f64);
        ((w.max(1) as f64) / ratio).round().max(1.0) as u32
    }

    /// Computes locked width from height using original aspect ratio.
    pub fn locked_width_for_height(&self, h: u32) -> u32 {
        let ratio = (self.orig_width.max(1) as f64) / (self.orig_height.max(1) as f64);
        ((h.max(1) as f64) * ratio).round().max(1.0) as u32
    }

    /// Synchronize quality, percentage resize (`pct != 100`), or pixel resize (`w x h`) inputs
    /// from Modern Save Dialog UI controls before preview calculation or final Save.
    pub fn apply_ui_inputs(&mut self, quality_str: &str, w_str: &str, h_str: &str, pct_str: &str) {
        if let Ok(q) = quality_str.trim().parse::<u8>() {
            self.set_quality(q);
        }
        if let Ok(pct) = pct_str.trim().parse::<f32>() {
            if pct.is_finite() && (pct - 100.0).abs() > 0.01 {
                self.set_resize_percent(pct);
                return;
            }
        }
        if let (Ok(w), Ok(ht)) = (w_str.trim().parse::<u32>(), h_str.trim().parse::<u32>()) {
            if w != self.orig_width || ht != self.orig_height {
                self.set_resize_pixels(w, ht);
                return;
            }
        }
        self.options.resize = ExportResize::None;
    }

    pub fn apply_preset(&mut self, preset_idx: usize) {
        if let Some(p) = self.presets.get(preset_idx) {
            self.options.resize = ExportResize::Pixels {
                width: p.width.max(1),
                height: p.height.max(1),
            };
        }
    }

    pub fn apply_bookmark(&mut self, bookmark_idx: usize) {
        if let Some(path) = self.bookmarks.get(bookmark_idx) {
            let clean = path.strip_prefix("file:///").unwrap_or(path);
            self.target_dir = PathBuf::from(clean);
        }
    }

    pub fn sync_filename_extension(&mut self) {
        let ext = self.options.format.extension();
        let stem = Path::new(&self.filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("SwiftPin");
        self.filename = format!("{stem}.{ext}");
    }

    pub fn full_output_path(&self) -> PathBuf {
        self.target_dir.join(&self.filename)
    }

    /// Recomputes BOTH live encoded byte size AND real visual compressed preview bitmap
    /// by decoding the freshly encoded JPEG/WebP/PNG/BMP/TIFF bytes back into `compressed_preview` (`P1-15`).
    pub fn refresh_size_preview(
        &mut self,
        frame: &RgbaFrame,
        scene: Option<&AnnotationScene>,
    ) -> Result<usize, FeatureWindowError> {
        let encoded = export_image_bytes(frame, scene, &self.options)?;
        let sz = encoded.len();
        self.last_estimated_bytes = Some(sz);
        self.compressed_preview = match self.options.format {
            ExportFormat::Png
            | ExportFormat::Jpg
            | ExportFormat::Bmp
            | ExportFormat::Webp
            | ExportFormat::Tiff
            | ExportFormat::Avif => decode_image_bytes_to_rgba(&encoded),
            ExportFormat::Svg | ExportFormat::Pdf => None,
        };
        Ok(sz)
    }

    pub fn into_choice(self) -> ModernSaveChoice {
        let path = self.full_output_path();
        ModernSaveChoice {
            path,
            options: self.options,
            copy_file: self.copy_file,
            copy_path: self.copy_path,
        }
    }
}

/// Detects an [`ExportFormat`] from a chosen file path's extension (used by Classic Save Dialog).
fn export_format_from_extension(path: &Path, fallback: ExportFormat) -> ExportFormat {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => ExportFormat::Png,
        Some("jpg") | Some("jpeg") => ExportFormat::Jpg,
        Some("bmp") => ExportFormat::Bmp,
        Some("webp") => ExportFormat::Webp,
        Some("avif") => ExportFormat::Avif,
        Some("tif") | Some("tiff") => ExportFormat::Tiff,
        Some("svg") => ExportFormat::Svg,
        Some("pdf") => ExportFormat::Pdf,
        _ => fallback,
    }
}

/// Lazily opens the Save Dialog (`保存图片`).
/// Honors `config.appearance.save_dialog_style == DialogStyle::Classic` (`GetSaveFileNameW`)
/// or opens the Modern Save Dialog with real visual compressed bitmap preview + live byte size (`P1-15`).
pub fn open_modern_save_dialog(
    frame: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    config: &AppConfig,
    template_ctx: &TemplateContext,
) -> Result<Option<ModernSaveChoice>, FeatureWindowError> {
    let mut state = ModernSaveState::new(frame, config, template_ctx);

    // Honor Classic Windows Save Dialog when configured in Settings Tab 2 (`P1-15`)!
    if config.appearance.save_dialog_style == DialogStyle::Classic {
        let filter = "PNG 图片 (*.png)\0*.png\0JPEG 图片 (*.jpg;*.jpeg)\0*.jpg;*.jpeg\0WebP 图片 (*.webp)\0*.webp\0BMP 位图 (*.bmp)\0*.bmp\0TIFF 图片 (*.tiff)\0*.tiff\0AVIF 图片 (*.avif)\0*.avif\0SVG 矢量图 (*.svg)\0*.svg\0PDF 文档 (*.pdf)\0*.pdf\0所有文件 (*.*)\0*.*\0\0";
        let ext = state.options.format.extension();
        let def_path = state.full_output_path();
        let def_str = def_path.to_string_lossy();
        if let Some(chosen_path) = browse_save_file(HWND::default(), filter, ext, &def_str) {
            state.options.format = export_format_from_extension(&chosen_path, state.options.format);
            return Ok(Some(ModernSaveChoice {
                path: chosen_path,
                options: state.options,
                copy_file: state.copy_file,
                copy_path: state.copy_path,
            }));
        }
        return Ok(None);
    }

    let _ = state.refresh_size_preview(frame, scene);
    let dark = dialog_style::is_dark(config.appearance.theme_mode);
    let mut accepted = false;

    struct SaveHost<'a> {
        frame: &'a RgbaFrame,
        scene: Option<&'a AnnotationScene>,
        state: &'a mut ModernSaveState,
        accepted: &'a mut bool,
        updating_fields: bool,
        fmt_cb: HWND,
        qual_slider: HWND,
        tracking_quality: bool,
        qual_edit: HWND,
        preset_cb: HWND,
        bm_cb: HWND,
        dir_edit: HWND,
        file_edit: HWND,
        w_edit: HWND,
        h_edit: HWND,
        pct_edit: HWND,
        lock_aspect_chk: HWND,
        exif_chk: HWND,
        copy_file_chk: HWND,
        copy_path_chk: HWND,
        size_lbl: HWND,
    }

    impl SaveHost<'_> {
        fn refresh_preview(&mut self, hwnd: HWND) {
            self.state.apply_ui_inputs(
                &get_text(self.qual_edit),
                &get_text(self.w_edit),
                &get_text(self.h_edit),
                &get_text(self.pct_edit),
            );
            let estimated = self.state.refresh_size_preview(self.frame, self.scene).ok();
            if estimated.is_none() {
                self.state.compressed_preview = None;
            }
            set_text(
                self.size_lbl,
                &format_modern_save_size_label(
                    estimated,
                    self.frame.width as usize * self.frame.height as usize * 4,
                    self.state.options.quality,
                    self.state.options.format,
                ),
            );
            let preview = dialog::area(hwnd, 0);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), Some(&preview), false);
            }
        }
    }

    let mut host = SaveHost {
        frame,
        scene,
        state: &mut state,
        accepted: &mut accepted,
        updating_fields: false,
        fmt_cb: HWND::default(),
        qual_slider: HWND::default(),
        tracking_quality: false,
        qual_edit: HWND::default(),
        preset_cb: HWND::default(),
        bm_cb: HWND::default(),
        dir_edit: HWND::default(),
        file_edit: HWND::default(),
        w_edit: HWND::default(),
        h_edit: HWND::default(),
        pct_edit: HWND::default(),
        lock_aspect_chk: HWND::default(),
        exif_chk: HWND::default(),
        copy_file_chk: HWND::default(),
        copy_path_chk: HWND::default(),
        size_lbl: HWND::default(),
    };

    run_modal_window(
        "SwiftPin_ModernSaveDialog_v1",
        "Pip 点影 — 保存图片",
        Kind::Save,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            let fmt_idx = EXPORT_FORMATS
                .iter()
                .position(|&f| f == h.state.options.format)
                .unwrap_or(0);
            h.fmt_cb = ui.combo(
                hwnd,
                601,
                &["PNG", "JPEG", "BMP", "WebP", "AVIF", "TIFF", "SVG", "PDF"],
                fmt_idx,
            );

            h.qual_slider = ui.trackbar(hwnd, 620, 1, 100, h.state.options.quality as i32);
            h.qual_edit = ui.edit(hwnd, 602, &h.state.options.quality.to_string());
            let _ = ui.button(hwnd, 605, "更新预览");

            h.w_edit = ui.edit(hwnd, 606, &h.state.orig_width.to_string());
            h.h_edit = ui.edit(hwnd, 607, &h.state.orig_height.to_string());
            h.pct_edit = ui.edit(hwnd, 608, "100");
            let _ = ui.button(hwnd, 609, "还原尺寸");

            h.lock_aspect_chk = ui.checkbox(hwnd, 621, "锁定纵横比", h.state.lock_aspect);
            let _ = ui.button(hwnd, 603, "−10");
            let _ = ui.button(hwnd, 604, "+10");

            let preset_labels: Vec<String> = std::iter::once("原始尺寸".to_string())
                .chain(
                    h.state
                        .presets
                        .iter()
                        .map(|p| format!("{} ({}×{})", localize_preset_title(p), p.width, p.height)),
                )
                .chain(std::iter::once("自定义尺寸".to_owned()))
                .collect();
            let preset_refs: Vec<&str> = preset_labels.iter().map(String::as_str).collect();
            h.preset_cb = ui.combo(hwnd, 610, &preset_refs, 0);

            let bm_labels: Vec<&str> = if h.state.bookmarks.is_empty() {
                vec!["暂无书签"]
            } else {
                std::iter::once("选择书签")
                    .chain(h.state.bookmarks.iter().map(String::as_str))
                    .collect()
            };
            h.bm_cb = ui.combo(hwnd, 611, &bm_labels, 0);

            h.dir_edit = ui.edit(hwnd, 612, &h.state.target_dir.to_string_lossy());
            let _ = ui.button(hwnd, 613, "浏览…");

            h.file_edit = ui.edit(hwnd, 614, &h.state.filename);

            h.exif_chk = ui.checkbox(hwnd, 615, "写入 EXIF", h.state.options.write_exif);
            h.copy_file_chk = ui.checkbox(hwnd, 616, "保存后复制文件", h.state.copy_file);
            h.copy_path_chk = ui.checkbox(hwnd, 617, "保存后复制路径", h.state.copy_path);

            let raw_bytes = (h.frame.width as usize) * (h.frame.height as usize) * 4;
            h.size_lbl = ui.status(
                hwnd,
                &format_modern_save_size_label(
                    h.state.last_estimated_bytes,
                    raw_bytes,
                    h.state.options.quality,
                    h.state.options.format,
                ),
            );

            let _ = ui.button(hwnd, 618, "保存");
            let _ = ui.button(hwnd, 619, "取消");
        },
        |hwnd, _dpi, msg, wparam, lparam, h| match msg {
            WM_PAINT => {
                unsafe {
                    let hdc = HDC(wparam.0 as *mut _);
                    // Render the LIVE compressed & decoded preview bitmap so quality/resize effects are truly visible!
                    let preview_src = h.state.compressed_preview.as_ref().unwrap_or(h.frame);
                    paint_rgba_preview_on_bg(hdc, preview_src, dialog::area(hwnd, 0), 1.0, Skin::new(dark).canvas);
                }
                Some(LRESULT(0))
            }
            WM_HSCROLL if lparam.0 == h.qual_slider.0 as isize => {
                use windows::Win32::UI::Controls::{TB_ENDTRACK, TB_THUMBTRACK};
                let event = wparam.0 as u32 & 0xffff;
                if event == TB_ENDTRACK && !h.tracking_quality {
                    return Some(LRESULT(0));
                }
                let pos = unsafe { SendMessageW(h.qual_slider, TBM_GETPOS, None, None).0 }.clamp(1, 100) as u8;
                set_text(h.qual_edit, &pos.to_string());
                // Encoding a full-resolution image for every pointer position stalls the UI.
                // TB_THUMBPOSITION (or TB_ENDTRACK on cancel) flushes the final value once.
                h.tracking_quality = event == TB_THUMBTRACK;
                if h.tracking_quality {
                    set_text(h.size_lbl, "松开滑块后更新预览");
                } else {
                    h.refresh_preview(hwnd);
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                if h.updating_fields {
                    return Some(LRESULT(0));
                }
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if matches!((id, notify), (606..=608, EN_CHANGE)) {
                    set_text(h.size_lbl, "尺寸已修改，点击“更新预览”查看大小");
                }
                let mut recalc = false;
                match (id, notify) {
                    (601, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.fmt_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.state.filename = get_text(h.file_edit);
                        h.state
                            .set_format(EXPORT_FORMATS.get(sel).copied().unwrap_or(ExportFormat::Png));
                        set_text(h.file_edit, &h.state.filename);
                        recalc = true;
                    }
                    (602, EN_CHANGE) => {
                        if let Ok(q) = get_text(h.qual_edit).trim().parse::<u8>() {
                            h.state.set_quality(q);
                            unsafe {
                                SendMessageW(
                                    h.qual_slider,
                                    TBM_SETPOS,
                                    Some(WPARAM(1)),
                                    Some(LPARAM(h.state.options.quality as isize)),
                                );
                            }
                            recalc = true;
                        }
                    }
                    (603, BN_CLICKED) => {
                        let q = h.state.options.quality.saturating_sub(10).max(1);
                        h.state.set_quality(q);
                        h.updating_fields = true;
                        set_text(h.qual_edit, &q.to_string());
                        h.updating_fields = false;
                        unsafe {
                            SendMessageW(h.qual_slider, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(q as isize)));
                        }
                        recalc = true;
                    }
                    (604, BN_CLICKED) => {
                        let q = (h.state.options.quality + 10).min(100);
                        h.state.set_quality(q);
                        h.updating_fields = true;
                        set_text(h.qual_edit, &q.to_string());
                        h.updating_fields = false;
                        unsafe {
                            SendMessageW(h.qual_slider, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(q as isize)));
                        }
                        recalc = true;
                    }
                    (605, BN_CLICKED) => recalc = true,
                    (606 | 607, EN_CHANGE) => {
                        let (src, dst) = if id == 606 {
                            (h.w_edit, h.h_edit)
                        } else {
                            (h.h_edit, h.w_edit)
                        };
                        h.updating_fields = true;
                        if h.state.lock_aspect {
                            if let Ok(n) = get_text(src).trim().parse::<u32>() {
                                let linked = if id == 606 {
                                    h.state.locked_height_for_width(n)
                                } else {
                                    h.state.locked_width_for_height(n)
                                };
                                set_text(dst, &linked.to_string());
                            }
                        }
                        // An explicit pixel edit supersedes an earlier percentage.
                        set_text(h.pct_edit, "");
                        select_combo(h.preset_cb, h.state.presets.len() + 1);
                        h.updating_fields = false;
                    }
                    (608, EN_CHANGE) => {
                        if let Ok(pct) = get_text(h.pct_edit).trim().parse::<f32>() {
                            if pct.is_finite() {
                                h.updating_fields = true;
                                let scale = f64::from(pct.clamp(1.0, 400.0)) / 100.0;
                                let resized = |n| (f64::from(n) * scale).round().max(1.0) as u32;
                                set_text(h.w_edit, &resized(h.state.orig_width).to_string());
                                set_text(h.h_edit, &resized(h.state.orig_height).to_string());
                                select_combo(
                                    h.preset_cb,
                                    if scale == 1.0 { 0 } else { h.state.presets.len() + 1 },
                                );
                                h.updating_fields = false;
                            }
                        }
                    }
                    (609, BN_CLICKED) => {
                        select_combo(h.preset_cb, 0);
                        h.state.options.resize = ExportResize::None;
                        h.updating_fields = true;
                        set_text(h.w_edit, &h.state.orig_width.to_string());
                        set_text(h.h_edit, &h.state.orig_height.to_string());
                        set_text(h.pct_edit, "100");
                        h.updating_fields = false;
                        recalc = true;
                    }
                    (610, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.preset_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.updating_fields = true;
                        if sel == 0 {
                            h.state.options.resize = ExportResize::None;
                            set_text(h.w_edit, &h.state.orig_width.to_string());
                            set_text(h.h_edit, &h.state.orig_height.to_string());
                        } else if let Some(p) = h.state.presets.get(sel - 1).cloned() {
                            h.state.set_resize_pixels(p.width, p.height);
                            set_text(h.w_edit, &p.width.to_string());
                            set_text(h.h_edit, &p.height.to_string());
                        }
                        set_text(h.pct_edit, if sel == 0 { "100" } else { "" });
                        h.updating_fields = false;
                        recalc = true;
                    }
                    (611, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.bm_cb, CB_GETCURSEL, None, None).0 } as usize;
                        if let Some(index) = sel.checked_sub(1) {
                            h.state.apply_bookmark(index);
                            set_text(h.dir_edit, &h.state.target_dir.to_string_lossy());
                        }
                    }
                    (612, EN_CHANGE) => select_combo(h.bm_cb, 0),
                    (613, BN_CLICKED) => {
                        let ext = h.state.options.format.extension();
                        if let Some(p) = browse_save_file(hwnd, "所有文件 (*.*)\0*.*\0\0", ext, &h.state.filename)
                        {
                            if let Some(dir) = p.parent() {
                                select_combo(h.bm_cb, 0);
                                h.state.target_dir = dir.to_path_buf();
                                set_text(h.dir_edit, &dir.to_string_lossy());
                            }
                            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                                h.state.filename = name.to_string();
                                set_text(h.file_edit, name);
                            }
                        }
                    }
                    (615, BN_CLICKED) => {
                        h.state.options.write_exif = get_checked(h.exif_chk);
                        recalc = true;
                    }
                    (616, BN_CLICKED) => h.state.copy_file = get_checked(h.copy_file_chk),
                    (617, BN_CLICKED) => h.state.copy_path = get_checked(h.copy_path_chk),
                    (621, BN_CLICKED) => h.state.lock_aspect = get_checked(h.lock_aspect_chk),
                    (618, BN_CLICKED) => {
                        let raw_dir = get_text(h.dir_edit);
                        let clean_dir = raw_dir.trim().strip_prefix("file:///").unwrap_or(raw_dir.trim());
                        h.state.target_dir = PathBuf::from(clean_dir);
                        h.state.filename = get_text(h.file_edit);
                        h.state.apply_ui_inputs(
                            &get_text(h.qual_edit),
                            &get_text(h.w_edit),
                            &get_text(h.h_edit),
                            &get_text(h.pct_edit),
                        );
                        *h.accepted = true;
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    (619, BN_CLICKED) => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    _ => {}
                }
                if recalc {
                    h.refresh_preview(hwnd);
                }
                Some(LRESULT(0))
            }
            _ => None,
        },
    )?;

    Ok(if accepted { Some(state.into_choice()) } else { None })
}

// ============================================================================
// 7. 自定义与延时截图对话框 (`open_custom_capture_dialog`, `Alt+1`)
// ============================================================================

/// Pure-Rust controller state for Custom / Delayed Capture Dialog (`Alt+1`).
#[derive(Debug, Clone)]
pub struct CustomCaptureState {
    pub width: u32,
    pub height: u32,
    pub aspect_ratio: f64,
    pub lock_aspect: bool,
    pub pos_x: Option<i32>,
    pub pos_y: Option<i32>,
    pub reuse_last_region: bool,
    pub delay_secs: f32,
    pub presets: Vec<CustomCapturePreset>,
    pub last_rect: Option<PhysicalRect>,
}

impl CustomCaptureState {
    pub fn new(config: &AppConfig, last_rect: Option<PhysicalRect>) -> Self {
        let presets = if config.screenshot.custom_presets.is_empty() {
            CustomCapturePreset::built_in_presets()
        } else {
            config.screenshot.custom_presets.clone()
        };
        let (w, h) = last_rect
            .filter(|r| !r.is_empty())
            .map(|r| (r.width, r.height))
            .unwrap_or((1280, 720));
        Self {
            width: w,
            height: h,
            aspect_ratio: (w as f64) / (h.max(1) as f64),
            lock_aspect: true,
            pos_x: None,
            pos_y: None,
            reuse_last_region: false,
            delay_secs: 0.0,
            presets,
            last_rect,
        }
    }

    pub fn set_width(&mut self, w: u32) {
        self.width = w.max(1);
        if self.lock_aspect && self.aspect_ratio > 0.0 {
            self.height = ((self.width as f64) / self.aspect_ratio).round().max(1.0) as u32;
        } else {
            self.aspect_ratio = (self.width as f64) / (self.height.max(1) as f64);
        }
    }

    pub fn set_height(&mut self, h: u32) {
        self.height = h.max(1);
        if self.lock_aspect && self.aspect_ratio > 0.0 {
            self.width = ((self.height as f64) * self.aspect_ratio).round().max(1.0) as u32;
        } else {
            self.aspect_ratio = (self.width as f64) / (self.height.max(1) as f64);
        }
    }

    pub fn swap_dimensions(&mut self) {
        std::mem::swap(&mut self.width, &mut self.height);
        self.aspect_ratio = (self.width as f64) / (self.height.max(1) as f64);
    }

    pub fn apply_preset(&mut self, index: usize) -> bool {
        let Some(p) = self.presets.get(index) else {
            return false;
        };
        self.width = p.width.max(1);
        self.height = p.height.max(1);
        self.aspect_ratio = (self.width as f64) / (self.height as f64);
        self.pos_x = p.pos_x;
        self.pos_y = p.pos_y;
        self.delay_secs = (p.delay_ms as f32) / 1000.0;
        self.reuse_last_region = false;
        true
    }

    pub fn add_current_as_preset(&mut self) -> CustomCapturePreset {
        let idx = self.presets.len() + 1;
        let preset = CustomCapturePreset {
            id: format!("custom_{idx}"),
            title: format!("自定义预设 {idx}"),
            description: format!("{}×{}", self.width, self.height),
            width: self.width.max(1),
            height: self.height.max(1),
            pos_x: self.pos_x,
            pos_y: self.pos_y,
            delay_ms: (self.delay_secs * 1000.0).round().max(0.0) as u32,
        };
        self.presets.push(preset.clone());
        preset
    }

    pub fn to_spec(&self) -> CustomCaptureSpec {
        if self.reuse_last_region {
            if let Some(r) = self.last_rect {
                return CustomCaptureSpec {
                    width: r.width.max(1),
                    height: r.height.max(1),
                    pos: Some(r.origin()),
                    reuse_last_region: true,
                    delay_secs: self.delay_secs,
                    lock_aspect: self.lock_aspect,
                };
            }
        }
        let pos = match (self.pos_x, self.pos_y) {
            (Some(x), Some(y)) => Some(PhysicalPoint::new(x, y)),
            _ => None,
        };
        CustomCaptureSpec {
            width: self.width.max(1),
            height: self.height.max(1),
            pos,
            reuse_last_region: self.reuse_last_region,
            delay_secs: self.delay_secs,
            lock_aspect: self.lock_aspect,
        }
    }
}

/// Lazily opens the Custom / Delayed Capture Dialog (`自定义与延时截图`, `Alt+1`).
/// Always returns updated presets (`CustomCaptureDialogResult.updated_presets`) so saved/deleted
/// presets persist cleanly back to `config.toml` (`P0-22`)!
pub fn open_custom_capture_dialog(
    config: &AppConfig,
    last_rect: Option<PhysicalRect>,
) -> Result<CustomCaptureDialogResult, FeatureWindowError> {
    let mut state = CustomCaptureState::new(config, last_rect);
    let dark = dialog_style::is_dark(config.appearance.theme_mode);
    let mut accepted = false;

    struct CustomHost<'a> {
        state: &'a mut CustomCaptureState,
        accepted: &'a mut bool,
        updating: bool,
        preset_cb: HWND,
        w_edit: HWND,
        h_edit: HWND,
        x_edit: HWND,
        y_edit: HWND,
        delay_cb: HWND,
        lock_chk: HWND,
        reuse_chk: HWND,
    }

    let mut host = CustomHost {
        state: &mut state,
        accepted: &mut accepted,
        updating: false,
        preset_cb: HWND::default(),
        w_edit: HWND::default(),
        h_edit: HWND::default(),
        x_edit: HWND::default(),
        y_edit: HWND::default(),
        delay_cb: HWND::default(),
        lock_chk: HWND::default(),
        reuse_chk: HWND::default(),
    };

    run_modal_window(
        "SwiftPin_CustomCaptureDialog_v1",
        "Pip 点影 — 自定义与延时截图",
        Kind::Capture,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            let labels: Vec<String> = h
                .state
                .presets
                .iter()
                .map(|p| format!("{} ({}×{})", localize_preset_title(p), p.width, p.height))
                .collect();
            let refs: Vec<_> = std::iter::once("自定义尺寸")
                .chain(labels.iter().map(String::as_str))
                .collect();
            h.preset_cb = ui.combo(hwnd, 701, &refs, 0);
            let _ = ui.button(hwnd, 712, "存为预设");
            let _ = ui.button(hwnd, 713, "删除预设");

            h.w_edit = ui.edit(hwnd, 702, &h.state.width.to_string());
            h.h_edit = ui.edit(hwnd, 703, &h.state.height.to_string());
            let _ = ui.button(hwnd, 704, "交换宽高");

            h.lock_chk = ui.checkbox(hwnd, 705, "锁定纵横比", h.state.lock_aspect);
            h.reuse_chk = ui.checkbox(hwnd, 706, "复用上次区域", h.state.reuse_last_region);

            h.x_edit = ui.edit(hwnd, 707, "");
            h.y_edit = ui.edit(hwnd, 708, "");

            h.delay_cb = ui.combo(
                hwnd,
                709,
                &["无延迟", "0.5秒", "1秒", "3秒", "5秒", "10秒", "30秒", "60秒"],
                0,
            );

            let _ = ui.button(hwnd, 710, "开始截图");
            let _ = ui.button(hwnd, 711, "取消");
        },
        |hwnd, _dpi, msg, wparam, _lparam, h| match msg {
            WM_COMMAND => {
                if h.updating {
                    return Some(LRESULT(0));
                }
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if matches!(
                    (id, notify),
                    (702 | 703 | 707 | 708, EN_CHANGE) | (704 | 706, BN_CLICKED) | (709, CBN_SELCHANGE)
                ) {
                    select_combo(h.preset_cb, 0);
                }
                match (id, notify) {
                    (701, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.preset_cb, CB_GETCURSEL, None, None).0 } as usize;
                        if sel > 0 && h.state.apply_preset(sel - 1) {
                            h.updating = true;
                            set_text(h.w_edit, &h.state.width.to_string());
                            set_text(h.h_edit, &h.state.height.to_string());
                            set_text(h.x_edit, &h.state.pos_x.map(|v| v.to_string()).unwrap_or_default());
                            set_text(h.y_edit, &h.state.pos_y.map(|v| v.to_string()).unwrap_or_default());
                            let delay_idx = CUSTOM_CAPTURE_DELAY_PRESETS
                                .iter()
                                .enumerate()
                                .min_by(|(_, a), (_, b)| {
                                    (*a - h.state.delay_secs)
                                        .abs()
                                        .total_cmp(&(*b - h.state.delay_secs).abs())
                                })
                                .map(|(i, _)| i)
                                .unwrap_or(0);
                            unsafe {
                                SendMessageW(h.delay_cb, CB_SETCURSEL, Some(WPARAM(delay_idx)), Some(LPARAM(0)));
                                SendMessageW(h.reuse_chk, BM_SETCHECK, Some(WPARAM(0)), Some(LPARAM(0)));
                            }
                            h.updating = false;
                        }
                    }
                    (702, EN_CHANGE) => {
                        if let Ok(w) = get_text(h.w_edit).trim().parse::<u32>() {
                            h.state.set_width(w);
                            if h.state.lock_aspect {
                                h.updating = true;
                                set_text(h.h_edit, &h.state.height.to_string());
                                h.updating = false;
                            }
                        }
                    }
                    (703, EN_CHANGE) => {
                        if let Ok(ht) = get_text(h.h_edit).trim().parse::<u32>() {
                            h.state.set_height(ht);
                            if h.state.lock_aspect {
                                h.updating = true;
                                set_text(h.w_edit, &h.state.width.to_string());
                                h.updating = false;
                            }
                        }
                    }
                    (704, BN_CLICKED) => {
                        if let Ok(w) = get_text(h.w_edit).trim().parse::<u32>() {
                            h.state.width = w.max(1);
                        }
                        if let Ok(ht) = get_text(h.h_edit).trim().parse::<u32>() {
                            h.state.height = ht.max(1);
                        }
                        h.state.swap_dimensions();
                        h.updating = true;
                        set_text(h.w_edit, &h.state.width.to_string());
                        set_text(h.h_edit, &h.state.height.to_string());
                        h.updating = false;
                    }
                    (705, BN_CLICKED) => h.state.lock_aspect = get_checked(h.lock_chk),
                    (706, BN_CLICKED) => h.state.reuse_last_region = get_checked(h.reuse_chk),
                    (709, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.delay_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.state.delay_secs = CUSTOM_CAPTURE_DELAY_PRESETS.get(sel).copied().unwrap_or(0.0);
                    }
                    (712, BN_CLICKED) => {
                        if let Ok(w) = get_text(h.w_edit).trim().parse::<u32>() {
                            h.state.width = w.max(1);
                        }
                        if let Ok(ht) = get_text(h.h_edit).trim().parse::<u32>() {
                            h.state.height = ht.max(1);
                        }
                        h.state.pos_x = get_text(h.x_edit).trim().parse::<i32>().ok();
                        h.state.pos_y = get_text(h.y_edit).trim().parse::<i32>().ok();
                        let added = h.state.add_current_as_preset();
                        let label = to_wide(&format!("{} ({}×{})", added.title, added.width, added.height));
                        unsafe {
                            let idx = SendMessageW(
                                h.preset_cb,
                                CB_ADDSTRING,
                                Some(WPARAM(0)),
                                Some(LPARAM(label.as_ptr() as isize)),
                            )
                            .0;
                            if idx >= 0 {
                                SendMessageW(
                                    h.preset_cb,
                                    CB_SETCURSEL,
                                    Some(WPARAM(idx as usize)),
                                    Some(LPARAM(0)),
                                );
                            }
                        }
                    }
                    (713, BN_CLICKED) => {
                        let sel = unsafe { SendMessageW(h.preset_cb, CB_GETCURSEL, None, None).0 };
                        if sel > 0 && h.state.presets.len() > 1 && (sel as usize) <= h.state.presets.len() {
                            h.state.presets.remove(sel as usize - 1);
                            unsafe {
                                SendMessageW(
                                    h.preset_cb,
                                    CB_DELETESTRING,
                                    Some(WPARAM(sel as usize)),
                                    Some(LPARAM(0)),
                                );
                                SendMessageW(h.preset_cb, CB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));
                            }
                        }
                    }
                    (710, BN_CLICKED) => {
                        if let Ok(w) = get_text(h.w_edit).trim().parse::<u32>() {
                            h.state.width = w.max(1);
                        }
                        if let Ok(ht) = get_text(h.h_edit).trim().parse::<u32>() {
                            h.state.height = ht.max(1);
                        }
                        h.state.pos_x = get_text(h.x_edit).trim().parse::<i32>().ok();
                        h.state.pos_y = get_text(h.y_edit).trim().parse::<i32>().ok();
                        *h.accepted = true;
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    (711, BN_CLICKED) => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        },
    )?;

    Ok(CustomCaptureDialogResult {
        spec: if accepted { Some(state.to_spec()) } else { None },
        updated_presets: state.presets,
    })
}

/// Non-blocking floating Win32 Countdown Overlay (`3... 2... 1...（按 Esc 取消）`) for Delayed Capture (`P0-22`).
/// Pumps Win32 messages via a 50ms timer (NEVER blocks the UI thread with `std::thread::sleep`!),
/// excludes itself from capture (`WDA_EXCLUDEFROMCAPTURE`), and returns `true` when completed
/// or `false` if cancelled via `Esc` or `WM_QUIT`.
pub fn run_delay_countdown_banner(delay_secs: f32, show_banner: bool) -> bool {
    run_delay_countdown_banner_with_config(delay_secs, show_banner, &AppConfig::default())
}

pub fn run_delay_countdown_banner_with_config(delay_secs: f32, show_banner: bool, config: &AppConfig) -> bool {
    if !delay_secs.is_finite() || delay_secs <= 0.0 {
        return true;
    }
    let total_secs = delay_secs.clamp(0.05, 60.0);

    struct CountdownState {
        started: Instant,
        total_secs: f32,
        completed: bool,
        cancelled: bool,
        show_banner: bool,
        dpi: i32,
        skin: Skin,
        font_bold: HFONT,
        font_small: HFONT,
    }

    unsafe extern "system" fn countdown_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CountdownState;
            if ptr.is_null() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let st = &mut *ptr;
            match msg {
                WM_TIMER if wparam.0 == 9801 => {
                    let esc_down = (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0;
                    if esc_down {
                        st.cancelled = true;
                        let _ = KillTimer(Some(hwnd), 9801);
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                    let elapsed = st.started.elapsed().as_secs_f32();
                    if elapsed >= st.total_secs {
                        st.completed = true;
                        let _ = KillTimer(Some(hwnd), 9801);
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                    if st.show_banner {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    LRESULT(0)
                }
                WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                    st.cancelled = true;
                    let _ = KillTimer(Some(hwnd), 9801);
                    let _ = DestroyWindow(hwnd);
                    LRESULT(0)
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if st.show_banner {
                        let skin = st.skin;
                        let d = |n| dip(n, st.dpi);
                        let mut rc = RECT::default();
                        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
                        let x = d(16);
                        let width = (rc.right - 2 * x).max(1);
                        dialog_style::round(hdc, rc, 0, skin.card, skin.line);
                        let elapsed = st.started.elapsed().as_secs_f32().clamp(0.0, st.total_secs);
                        let left = st.total_secs - elapsed;
                        let title = format!("{left:.1} 秒后截图");
                        let line = |y, h| layout::rect(x, d(y), width, d(h));
                        dialog_style::label(hdc, line(6, 26), st.font_bold, skin.text, &title, DT_LEFT);
                        dialog_style::label(hdc, line(32, 22), st.font_small, skin.muted, "按 Esc 取消", DT_LEFT);
                        let bar = line(60, 4);
                        dialog_style::round(hdc, bar, d(2), skin.line, skin.line);
                        let amount = (width as f32 * left / st.total_secs).round() as i32;
                        if amount > 0 {
                            dialog_style::round(
                                hdc,
                                RECT {
                                    right: x + amount,
                                    ..bar
                                },
                                d(2),
                                skin.accent,
                                skin.accent,
                            );
                        }
                    }
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_CLOSE => {
                    st.cancelled = true;
                    let _ = KillTimer(Some(hwnd), 9801);
                    let _ = DestroyWindow(hwnd);
                    LRESULT(0)
                }
                WM_DESTROY => {
                    let _ = KillTimer(Some(hwnd), 9801);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    let class_w = to_wide("SwiftPin_DelayCountdown_v1");
    let title_w = to_wide("延时截图倒计时");
    unsafe {
        let Ok(hinst_mod) = GetModuleHandleW(PCWSTR::null()) else {
            return true;
        };
        let hinst: HINSTANCE = hinst_mod.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(countdown_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (work, dpi) = dialog::active_display();
        let w = dip(340, dpi).min(work.right - work.left);
        let h = dip(76, dpi).min(work.bottom - work.top);
        let x = work.left + (work.right - work.left - w) / 2;
        let y = (work.top + dip(28, dpi)).min(work.bottom - h);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return true;
        };

        // Exclude countdown HUD from capture so it never bleeds into the delayed screenshot!
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

        let fonts = FontBundle::new(&config.appearance.theme_font, dpi);
        let mut st = CountdownState {
            started: Instant::now(),
            total_secs,
            completed: false,
            cancelled: false,
            show_banner,
            dpi,
            skin: Skin::new(dialog_style::is_dark(config.appearance.theme_mode)),
            font_bold: fonts.heading,
            font_small: fonts.small,
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut st as *mut CountdownState) as isize);
        if show_banner {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        let _ = SetTimer(Some(hwnd), 9801, 45, None);

        let mut msg = MSG::default();
        while !st.completed && !st.cancelled {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret == 0 {
                PostQuitMessage(msg.wParam.0 as i32);
                st.cancelled = true;
                break;
            }
            if ret < 0 {
                st.cancelled = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = KillTimer(Some(hwnd), 9801);
            let _ = DestroyWindow(hwnd);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.completed && !st.cancelled
    }
}

// ============================================================================
// 8. 拼图窗口 (`open_stitch_window`, `Alt+D`)
// ============================================================================

/// Pure-Rust controller for Image Stitching (`Alt+D`) backed by `render_canvas::render_stitch_canvas`,
/// with interactive Free-mode hit-testing, edge snap guides, and scale controls (`P0-23`).
#[derive(Debug, Clone)]
pub struct StitchWindowState {
    pub items: Vec<(StitchItem, RgbaFrame)>,
    pub config: StitchCanvasConfig,
    pub preview: Option<RgbaFrame>,
    pub selected_idx: Option<usize>,
    /// Active snap guide lines in canvas coordinates: `(is_vertical, coord_px)`.
    pub snap_guides: Vec<(bool, f32)>,
    /// Monotonically incremented each time `preview` is rebuilt by `render_stitch_canvas`.
    pub preview_rev: u64,
    next_id: u64,
}

impl StitchWindowState {
    pub fn new(items: Vec<(StitchItem, RgbaFrame)>) -> Self {
        let next_id = items.iter().map(|(m, _)| m.id).max().unwrap_or(0) + 1;
        let selected_idx = (!items.is_empty()).then_some(0);
        let mut s = Self {
            items,
            config: StitchCanvasConfig::default(),
            preview: None,
            selected_idx,
            snap_guides: Vec::new(),
            preview_rev: 0,
            next_id,
        };
        let _ = s.rebuild_preview();
        s
    }

    pub fn add_frame(&mut self, frame: RgbaFrame, source_path: Option<PathBuf>) {
        let item = StitchItem {
            id: self.next_id,
            source_path,
            width: frame.width,
            height: frame.height,
            position: PointF::new(
                (self.items.len() as f32) * 28.0 + self.config.margins.left as f32,
                (self.items.len() as f32) * 28.0 + self.config.margins.top as f32,
            ),
            scale: 1.0,
            z_order: self.items.len() as i32,
        };
        self.next_id += 1;
        self.items.push((item, frame));
        self.selected_idx = Some(self.items.len() - 1);
        let _ = self.rebuild_preview();
    }

    pub fn remove_item(&mut self, idx: usize) {
        if idx < self.items.len() {
            self.items.remove(idx);
            self.selected_idx = if self.items.is_empty() {
                None
            } else {
                Some(idx.min(self.items.len() - 1))
            };
            let _ = self.rebuild_preview();
        }
    }

    pub fn move_item(&mut self, idx: usize, delta: isize) {
        let new_idx = idx as isize + delta;
        if new_idx >= 0 && (new_idx as usize) < self.items.len() {
            self.items.swap(idx, new_idx as usize);
            self.selected_idx = Some(new_idx as usize);
            let _ = self.rebuild_preview();
        }
    }

    pub fn set_uniform_margin(&mut self, margin: u32) {
        self.config.margins = StitchMargins {
            top: margin,
            right: margin,
            bottom: margin,
            left: margin,
        };
    }

    /// Computes Free-mode canvas origin offset matching `render_canvas::render_stitch_canvas`.
    pub fn free_canvas_origin(&self) -> (f32, f32) {
        let min_x = self
            .items
            .iter()
            .map(|(m, _)| m.position.x)
            .fold(f32::INFINITY, f32::min);
        let min_y = self
            .items
            .iter()
            .map(|(m, _)| m.position.y)
            .fold(f32::INFINITY, f32::min);
        if min_x.is_finite() && min_y.is_finite() {
            (
                min_x - self.config.margins.left as f32,
                min_y - self.config.margins.top as f32,
            )
        } else {
            (0.0, 0.0)
        }
    }

    /// Returns item `idx`'s bounding rectangle inside the rendered Free-mode preview canvas.
    pub fn item_canvas_rect(&self, idx: usize) -> Option<RectF> {
        let (meta, _) = self.items.get(idx)?;
        let (ox, oy) = self.free_canvas_origin();
        Some(RectF::new(
            meta.position.x - ox,
            meta.position.y - oy,
            (meta.width as f32 * meta.scale).max(1.0),
            (meta.height as f32 * meta.scale).max(1.0),
        ))
    }

    /// Hit-tests a canvas-space point `(cx, cy)` against items in Free mode (highest `z_order` first).
    pub fn hit_test_free_item(&self, cx: f32, cy: f32) -> Option<usize> {
        if self.config.layout != StitchLayoutMode::Free {
            return None;
        }
        let mut order: Vec<usize> = (0..self.items.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.items[i].0.z_order));
        for idx in order {
            if let Some(r) = self.item_canvas_rect(idx)
                && cx >= r.x
                && cx <= r.right()
                && cy >= r.y
                && cy <= r.bottom()
            {
                return Some(idx);
            }
        }
        None
    }

    /// Brings item `idx` to front (`z_order = max + 1`) and marks it selected.
    pub fn select_and_raise(&mut self, idx: usize) {
        if idx < self.items.len() {
            let max_z = self.items.iter().map(|(m, _)| m.z_order).max().unwrap_or(0);
            self.items[idx].0.z_order = max_z + 1;
            self.selected_idx = Some(idx);
        }
    }

    /// Moves item `idx` in Free mode with automatic edge/center snapping against other items (`P0-23`).
    pub fn move_free_item_with_snap(&mut self, idx: usize, raw_pos: PointF, snap_px: f32) {
        self.move_free_item_with_snap_core(idx, raw_pos, snap_px, None, true);
    }

    /// 144 Hz fast-path Free-mode drag: updates `items[idx].position` and `snap_guides` relative to
    /// `fixed_origin` WITHOUT running a full CPU `render_stitch_canvas` re-stitch on every mouse move!
    /// Call `rebuild_preview()` once on `WM_LBUTTONUP` to commit the final stitched canvas.
    pub fn move_free_item_with_snap_fast(
        &mut self,
        idx: usize,
        raw_pos: PointF,
        snap_px: f32,
        fixed_origin: (f32, f32),
    ) {
        self.move_free_item_with_snap_core(idx, raw_pos, snap_px, Some(fixed_origin), false);
    }

    fn move_free_item_with_snap_core(
        &mut self,
        idx: usize,
        raw_pos: PointF,
        snap_px: f32,
        fixed_origin: Option<(f32, f32)>,
        rebuild: bool,
    ) {
        if idx >= self.items.len() || self.config.layout != StitchLayoutMode::Free {
            return;
        }
        let w = (self.items[idx].0.width as f32 * self.items[idx].0.scale).max(1.0);
        let h = (self.items[idx].0.height as f32 * self.items[idx].0.scale).max(1.0);
        let mut nx = raw_pos.x.max(0.0);
        let mut ny = raw_pos.y.max(0.0);
        let mut guides = Vec::new();

        let mut best_dx = snap_px + 1.0;
        let mut snap_x = None;
        let mut guide_x = None;
        let mut best_dy = snap_px + 1.0;
        let mut snap_y = None;
        let mut guide_y = None;

        for (j, (other, _)) in self.items.iter().enumerate() {
            if j == idx {
                continue;
            }
            let ow = (other.width as f32 * other.scale).max(1.0);
            let oh = (other.height as f32 * other.scale).max(1.0);
            let ox_edges = [other.position.x, other.position.x + ow * 0.5, other.position.x + ow];
            let oy_edges = [other.position.y, other.position.y + oh * 0.5, other.position.y + oh];
            let my_x_offsets = [0.0, w * 0.5, w];
            let my_y_offsets = [0.0, h * 0.5, h];

            for &ox in &ox_edges {
                for &off in &my_x_offsets {
                    let cand = nx + off;
                    let dist = (cand - ox).abs();
                    if dist <= snap_px && dist < best_dx {
                        best_dx = dist;
                        snap_x = Some((ox - off).max(0.0));
                        guide_x = Some(ox);
                    }
                }
            }
            for &oy in &oy_edges {
                for &off in &my_y_offsets {
                    let cand = ny + off;
                    let dist = (cand - oy).abs();
                    if dist <= snap_px && dist < best_dy {
                        best_dy = dist;
                        snap_y = Some((oy - off).max(0.0));
                        guide_y = Some(oy);
                    }
                }
            }
        }
        if let (Some(sx), Some(gx)) = (snap_x, guide_x) {
            nx = sx;
            guides.push((true, gx));
        }
        if let (Some(sy), Some(gy)) = (snap_y, guide_y) {
            ny = sy;
            guides.push((false, gy));
        }
        self.items[idx].0.position = PointF::new(nx, ny);
        let (ox, oy) = fixed_origin.unwrap_or_else(|| self.free_canvas_origin());
        self.snap_guides = guides
            .into_iter()
            .map(|(is_v, coord)| (is_v, if is_v { coord - ox } else { coord - oy }))
            .collect();
        if rebuild {
            let _ = self.rebuild_preview();
        }
    }

    /// Builds a single cached BGRA backdrop containing the stitch canvas background and all items
    /// EXCEPT `excluded_idx`, aligned to `(canvas_w, canvas_h, origin)`. Called ONCE on `WM_LBUTTONDOWN`
    /// so active Free-mode dragging translates the dragged item at 144 Hz without CPU re-stitching!
    fn render_free_backdrop_without(
        &self,
        excluded_idx: usize,
        canvas_w: u32,
        canvas_h: u32,
        origin: (f32, f32),
    ) -> BgraFrame {
        let cw = canvas_w.max(1);
        let ch = canvas_h.max(1);
        let mut data = vec![0u8; (cw as usize) * (ch as usize) * 4];
        let solid_bg = match self.config.background {
            StitchBackground::White => Some([255u8, 255, 255, 255]),
            StitchBackground::Black => Some([0u8, 0, 0, 255]),
            StitchBackground::Custom(c) => Some([c.b, c.g, c.r, 255]),
            StitchBackground::AutoEdgeSample => Some([245u8, 245, 245, 255]),
            StitchBackground::Transparent => None,
        };
        if let Some(bgra) = solid_bg {
            for px in data.chunks_exact_mut(4) {
                px.copy_from_slice(&bgra);
            }
        } else {
            for y in 0..ch {
                for x in 0..cw {
                    let light = ((x / 10) + (y / 10)) % 2 == 0;
                    let v = if light { 232u8 } else { 204u8 };
                    let off = ((y * cw + x) * 4) as usize;
                    data[off] = v;
                    data[off + 1] = v;
                    data[off + 2] = v;
                    data[off + 3] = 255;
                }
            }
        }

        let mut order: Vec<usize> = (0..self.items.len())
            .filter(|&i| i != excluded_idx)
            .collect();
        order.sort_by_key(|&i| self.items[i].0.z_order);

        let (ox, oy) = origin;
        for idx in order {
            let (meta, fr) = &self.items[idx];
            if fr.width == 0 || fr.height == 0 {
                continue;
            }
            let dst_x = (meta.position.x - ox).round() as i32;
            let dst_y = (meta.position.y - oy).round() as i32;
            let dst_w = (meta.width as f32 * meta.scale).round().max(1.0) as i32;
            let dst_h = (meta.height as f32 * meta.scale).round().max(1.0) as i32;
            let x0 = dst_x.max(0);
            let y0 = dst_y.max(0);
            let x1 = (dst_x + dst_w).min(cw as i32);
            let y1 = (dst_y + dst_h).min(ch as i32);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let inv_sx = fr.width as f32 / dst_w as f32;
            let inv_sy = fr.height as f32 / dst_h as f32;
            for py in y0..y1 {
                let sy = (((py - dst_y) as f32 + 0.5) * inv_sy) as u32;
                let sy = sy.min(fr.height - 1);
                let src_row = (sy * fr.stride) as usize;
                let dst_row = (py as u32 * cw * 4) as usize;
                for px in x0..x1 {
                    let sx = (((px - dst_x) as f32 + 0.5) * inv_sx) as u32;
                    let sx = sx.min(fr.width - 1);
                    let soff = src_row + (sx * 4) as usize;
                    let doff = dst_row + (px as u32 * 4) as usize;
                    if soff + 3 < fr.data.len() && doff + 3 < data.len() {
                        let a = fr.data[soff + 3] as u32;
                        if a == 255 {
                            data[doff] = fr.data[soff + 2];
                            data[doff + 1] = fr.data[soff + 1];
                            data[doff + 2] = fr.data[soff];
                            data[doff + 3] = 255;
                        } else if a > 0 {
                            let inv = 255 - a;
                            data[doff] = ((fr.data[soff + 2] as u32 * a + data[doff] as u32 * inv) / 255) as u8;
                            data[doff + 1] = ((fr.data[soff + 1] as u32 * a + data[doff + 1] as u32 * inv) / 255) as u8;
                            data[doff + 2] = ((fr.data[soff] as u32 * a + data[doff + 2] as u32 * inv) / 255) as u8;
                            data[doff + 3] = 255;
                        }
                    }
                }
            }
        }
        BgraFrame {
            width: cw,
            height: ch,
            stride: cw * 4,
            data: std::sync::Arc::from(data),
            origin: PhysicalPoint::default(),
            dpi_scale: 1.0,
            hdr_applied: false,
        }
    }

    /// Scales item `idx` by `factor` (e.g. mouse wheel in Free mode) clamped to `0.15..=4.0`.
    pub fn scale_free_item(&mut self, idx: usize, factor: f32) {
        if let Some((meta, _)) = self.items.get_mut(idx) {
            meta.scale = (meta.scale * factor).clamp(0.15, 4.0);
            let _ = self.rebuild_preview();
        }
    }

    /// Auto-arranges all items into a clean grid in `StitchLayoutMode::Free`.
    pub fn auto_arrange_grid(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.config.layout = StitchLayoutMode::Free;
        let cols = (self.items.len() as f32).sqrt().ceil().max(1.0) as usize;
        let gap = self.config.uniform_gap as f32;
        let margin_l = self.config.margins.left as f32;
        let margin_t = self.config.margins.top as f32;

        let mut col_widths = vec![0.0f32; cols];
        let rows = self.items.len().div_ceil(cols);
        let mut row_heights = vec![0.0f32; rows];
        for (i, (meta, _)) in self.items.iter().enumerate() {
            let r = i / cols;
            let c = i % cols;
            col_widths[c] = col_widths[c].max(meta.width as f32 * meta.scale);
            row_heights[r] = row_heights[r].max(meta.height as f32 * meta.scale);
        }

        for (i, (meta, _)) in self.items.iter_mut().enumerate() {
            let r = i / cols;
            let c = i % cols;
            let x = margin_l + col_widths[..c].iter().sum::<f32>() + (c as f32) * gap;
            let y = margin_t + row_heights[..r].iter().sum::<f32>() + (r as f32) * gap;
            meta.position = PointF::new(x, y);
        }
        self.snap_guides.clear();
        let _ = self.rebuild_preview();
    }

    pub fn rebuild_preview(&mut self) -> Result<&RgbaFrame, FeatureWindowError> {
        if self.items.is_empty() {
            self.preview = None;
            return Err(FeatureWindowError::Other("拼图列表为空".into()));
        }
        let rendered = render_stitch_canvas(&self.items, &self.config)?;
        self.preview = Some(rendered);
        self.preview_rev = self.preview_rev.wrapping_add(1);
        Ok(self.preview.as_ref().expect("preview just rendered"))
    }
}

/// Lazily opens the Image Stitching Window (`拼图`, `Alt+D`) with interactive Free-mode drag/snap/wheel-scale,
/// multi-format WIC image loader (`PNG/JPG/BMP/WebP/TIFF/GIF`), drag-and-drop, and live `capture_new_frame` callback (`P0-23`).
pub fn open_stitch_window(
    initial_frames: Vec<(Option<PathBuf>, RgbaFrame)>,
    config: &AppConfig,
) -> Result<Option<StitchWindowOutcome>, FeatureWindowError> {
    open_stitch_window_with_capture(initial_frames, config, None)
}

/// Opens the Stitch Window with an optional interactive region-capture callback for "新建截图" (`P0-23`).
pub fn open_stitch_window_with_capture(
    initial_frames: Vec<(Option<PathBuf>, RgbaFrame)>,
    config: &AppConfig,
    mut capture_new_frame: Option<StitchCaptureCallback<'_>>,
) -> Result<Option<StitchWindowOutcome>, FeatureWindowError> {
    let mut state = StitchWindowState::new(Vec::new());
    for (path, frame) in initial_frames {
        state.add_frame(frame, path);
    }
    let dark = dialog_style::is_dark(config.appearance.theme_mode);
    let mut chosen_action: Option<ShotAction> = None;

    struct StitchFreeDrag {
        idx: usize,
        grab_off: PointF,
        origin: (f32, f32),
        canvas_w: u32,
        canvas_h: u32,
        backdrop_bgra: BgraFrame,
        item_bgra: BgraFrame,
    }

    struct StitchHost<'a, 'cb> {
        state: &'a mut StitchWindowState,
        chosen_action: &'a mut Option<ShotAction>,
        capture_cb: &'a mut Option<StitchCaptureCallback<'cb>>,
        dragging: Option<StitchFreeDrag>,
        offscreen: OffscreenGdiBuffer,
        cached_preview_bgra: Option<(u64, BgraFrame)>,
        list_lb: HWND,
        mode_cb: HWND,
        align_cb: HWND,
        bg_cb: HWND,
        custom_bg_edit: HWND,
        gap_edit: HWND,
        margin_edit: HWND,
        status_lbl: HWND,
    }

    fn refresh_stitch_list(lb: HWND, items: &[(StitchItem, RgbaFrame)], sel: Option<usize>) {
        unsafe {
            SendMessageW(lb, LB_RESETCONTENT, None, None);
            for (i, (meta, fr)) in items.iter().enumerate() {
                let name = meta
                    .source_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("截图画面");
                let row = to_wide(&format!(
                    "{}. {} ({}×{}, {:.0}%)",
                    i + 1,
                    name,
                    fr.width,
                    fr.height,
                    meta.scale * 100.0
                ));
                SendMessageW(lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(row.as_ptr() as isize)));
            }
            if let Some(s) = sel
                && s < items.len()
            {
                SendMessageW(lb, LB_SETCURSEL, Some(WPARAM(s)), Some(LPARAM(0)));
            }
        }
    }

    fn sync_layout_mode(h: &mut StitchHost<'_, '_>) {
        let mode_sel = unsafe { SendMessageW(h.mode_cb, CB_GETCURSEL, None, None).0 };
        let align_sel = unsafe { SendMessageW(h.align_cb, CB_GETCURSEL, None, None).0 };
        let align = match align_sel {
            1 => StitchAlign::Start,
            2 => StitchAlign::End,
            _ => StitchAlign::Center,
        };
        h.state.config.layout = match mode_sel {
            1 => StitchLayoutMode::Horizontal(align),
            2 => StitchLayoutMode::Free,
            _ => StitchLayoutMode::Vertical(align),
        };
        h.state.snap_guides.clear();
    }

    let mut host = StitchHost {
        state: &mut state,
        chosen_action: &mut chosen_action,
        capture_cb: &mut capture_new_frame,
        dragging: None,
        offscreen: OffscreenGdiBuffer::default(),
        cached_preview_bgra: None,
        list_lb: HWND::default(),
        mode_cb: HWND::default(),
        align_cb: HWND::default(),
        bg_cb: HWND::default(),
        custom_bg_edit: HWND::default(),
        gap_edit: HWND::default(),
        margin_edit: HWND::default(),
        status_lbl: HWND::default(),
    };

    run_modal_window(
        "SwiftPin_StitchWindow_v1",
        "Pip 点影 — 拼图",
        Kind::Stitch,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            unsafe {
                DragAcceptFiles(hwnd, true);
            }
            // Row 1: Sources + reorder + layout + auto-arrange
            let _ = ui.button(hwnd, 806, "添加图片");
            let _ = ui.button(hwnd, 813, "粘贴");
            let _ = ui.button(hwnd, 814, "新建截图");
            let _ = ui.button(hwnd, 818, "上移");
            let _ = ui.button(hwnd, 819, "下移");
            let _ = ui.button(hwnd, 807, "移除");

            h.mode_cb = ui.combo(hwnd, 801, &["纵向", "横向", "自由"], 0);
            h.align_cb = ui.combo(hwnd, 815, &["居中对齐", "左 / 顶对齐", "右 / 底对齐"], 0);
            let _ = ui.button(hwnd, 816, "自由网格排列");
            let _ = ui.button(hwnd, 805, "应用设置");

            // Row 2: Gap, Margin, Background
            h.gap_edit = ui.edit(hwnd, 803, "0");
            h.margin_edit = ui.edit(hwnd, 804, "0");
            h.bg_cb = ui.combo(hwnd, 802, &["透明", "自动", "白色", "黑色", "自定义"], 0);
            h.custom_bg_edit = ui.edit(hwnd, 817, "#F5F5F5");

            h.list_lb = ui.listbox(hwnd, 808);
            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);

            h.status_lbl = ui.status(hwnd, "拖入图片或从剪贴板粘贴");
            let _ = ui.button(hwnd, 809, "复制拼图");
            let _ = ui.button(hwnd, 810, "保存拼图");
            let _ = ui.button(hwnd, 811, "贴图");
            let _ = ui.button(hwnd, 812, "取消");
        },
        |hwnd, _dpi, msg, wparam, lparam, h| match msg {
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_PAINT => {
                unsafe {
                    let hdc = HDC(wparam.0 as *mut _);
                    let canvas_rc = dialog::area(hwnd, 0);
                    let cw = (canvas_rc.right - canvas_rc.left).max(1);
                    let ch = (canvas_rc.bottom - canvas_rc.top).max(1);
                    let local_rc = RECT {
                        left: 0,
                        top: 0,
                        right: cw,
                        bottom: ch,
                    };
                    let dark_bg = Skin::new(dark).canvas;

                    if let Some(mem_dc) = h.offscreen.ensure(hdc, cw, ch) {
                        let bg = CreateSolidBrush(dark_bg);
                        let _ = FillRect(mem_dc, &local_rc, bg);
                        let _ = DeleteObject(HGDIOBJ(bg.0));

                        if let Some(ref drag) = h.dragging {
                            // 144 Hz zero-re-stitch live translation inside offscreen memory DC!
                            let (_, _, src_w, src_h, dx_rel, dy_rel, dst_w, dst_h) =
                                compute_preview_src_dst_rects(drag.canvas_w, drag.canvas_h, cw, ch, 1.0);
                            blit_bgra_rect(
                                mem_dc,
                                &drag.backdrop_bgra,
                                dx_rel,
                                dy_rel,
                                dst_w,
                                dst_h,
                                0,
                                0,
                                src_w,
                                src_h,
                            );
                            let sx = dst_w as f32 / (src_w.max(1) as f32);
                            let sy = dst_h as f32 / (src_h.max(1) as f32);
                            if let Some((meta, _)) = h.state.items.get(drag.idx) {
                                let ix = meta.position.x - drag.origin.0;
                                let iy = meta.position.y - drag.origin.1;
                                let iw = (meta.width as f32 * meta.scale).max(1.0);
                                let ih = (meta.height as f32 * meta.scale).max(1.0);
                                let x1 = dx_rel + (ix * sx).round() as i32;
                                let y1 = dy_rel + (iy * sy).round() as i32;
                                let rw = (iw * sx).round().max(1.0) as i32;
                                let rh = (ih * sy).round().max(1.0) as i32;
                                blit_bgra_rect(
                                    mem_dc,
                                    &drag.item_bgra,
                                    x1,
                                    y1,
                                    rw,
                                    rh,
                                    0,
                                    0,
                                    drag.item_bgra.width as i32,
                                    drag.item_bgra.height as i32,
                                );
                                let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00F78504));
                                let old_p = SelectObject(mem_dc, HGDIOBJ(pen.0));
                                let old_b = SelectObject(mem_dc, GetStockObject(HOLLOW_BRUSH));
                                let _ = Rectangle(mem_dc, x1, y1, x1 + rw, y1 + rh);
                                let _ = SelectObject(mem_dc, old_b);
                                let _ = SelectObject(mem_dc, old_p);
                                let _ = DeleteObject(HGDIOBJ(pen.0));
                            }
                            if !h.state.snap_guides.is_empty() {
                                let gpen = CreatePen(PS_SOLID, 1, COLORREF(0x00FFFF00));
                                let old_p = SelectObject(mem_dc, HGDIOBJ(gpen.0));
                                for &(is_v, coord) in &h.state.snap_guides {
                                    if is_v {
                                        let gx = dx_rel + (coord * sx).round() as i32;
                                        let _ = MoveToEx(mem_dc, gx, dy_rel, None);
                                        let _ = LineTo(mem_dc, gx, dy_rel + dst_h);
                                    } else {
                                        let gy = dy_rel + (coord * sy).round() as i32;
                                        let _ = MoveToEx(mem_dc, dx_rel, gy, None);
                                        let _ = LineTo(mem_dc, dx_rel + dst_w, gy);
                                    }
                                }
                                let _ = SelectObject(mem_dc, old_p);
                                let _ = DeleteObject(HGDIOBJ(gpen.0));
                            }
                        } else if let Some(ref preview) = h.state.preview {
                            let rev = h.state.preview_rev;
                            if h.cached_preview_bgra.as_ref().is_none_or(|(r, _)| *r != rev) {
                                h.cached_preview_bgra = Some((rev, preview.to_bgra()));
                            }
                            if let Some((_, ref bgra)) = h.cached_preview_bgra {
                                let (src_x, src_y, src_w, src_h, dx_rel, dy_rel, dst_w, dst_h) =
                                    compute_preview_src_dst_rects(bgra.width, bgra.height, cw, ch, 1.0);
                                blit_bgra_rect(
                                    mem_dc, bgra, dx_rel, dy_rel, dst_w, dst_h, src_x, src_y, src_w,
                                    src_h,
                                );
                                if h.state.config.layout == StitchLayoutMode::Free {
                                    let sx = dst_w as f32 / (src_w.max(1) as f32);
                                    let sy = dst_h as f32 / (src_h.max(1) as f32);
                                    if let Some(sel) = h.state.selected_idx
                                        && let Some(ir) = h.state.item_canvas_rect(sel)
                                    {
                                        let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00F78504));
                                        let old_p = SelectObject(mem_dc, HGDIOBJ(pen.0));
                                        let old_b = SelectObject(mem_dc, GetStockObject(HOLLOW_BRUSH));
                                        let x1 = dx_rel + (ir.x * sx).round() as i32;
                                        let y1 = dy_rel + (ir.y * sy).round() as i32;
                                        let x2 = dx_rel + (ir.right() * sx).round() as i32;
                                        let y2 = dy_rel + (ir.bottom() * sy).round() as i32;
                                        let _ = Rectangle(mem_dc, x1, y1, x2, y2);
                                        let _ = SelectObject(mem_dc, old_b);
                                        let _ = SelectObject(mem_dc, old_p);
                                        let _ = DeleteObject(HGDIOBJ(pen.0));
                                    }
                                    if !h.state.snap_guides.is_empty() {
                                        let gpen = CreatePen(PS_SOLID, 1, COLORREF(0x00FFFF00));
                                        let old_p = SelectObject(mem_dc, HGDIOBJ(gpen.0));
                                        for &(is_v, coord) in &h.state.snap_guides {
                                            if is_v {
                                                let gx = dx_rel + (coord * sx).round() as i32;
                                                let _ = MoveToEx(mem_dc, gx, dy_rel, None);
                                                let _ = LineTo(mem_dc, gx, dy_rel + dst_h);
                                            } else {
                                                let gy = dy_rel + (coord * sy).round() as i32;
                                                let _ = MoveToEx(mem_dc, dx_rel, gy, None);
                                                let _ = LineTo(mem_dc, dx_rel + dst_w, gy);
                                            }
                                        }
                                        let _ = SelectObject(mem_dc, old_p);
                                        let _ = DeleteObject(HGDIOBJ(gpen.0));
                                    }
                                }
                            }
                        }

                        // Single atomic offscreen -> screen BitBlt = ZERO flicker!
                        let _ = BitBlt(hdc, canvas_rc.left, canvas_rc.top, cw, ch, Some(mem_dc), 0, 0, SRCCOPY);
                    }

                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                if h.state.config.layout == StitchLayoutMode::Free
                    && let Some(ref preview) = h.state.preview
                {
                    let cx = (lparam.0 & 0xFFFF) as i16 as i32;
                    let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let canvas_rc = dialog::area(hwnd, 0);
                    let (pw, ph) = (preview.width, preview.height);
                    if let Some((px, py)) =
                        client_to_preview_image_pt(cx, cy, canvas_rc, pw, ph, 1.0)
                    {
                        if let Some(hit_idx) = h.state.hit_test_free_item(px, py) {
                            let origin = h.state.free_canvas_origin();
                            let world_x = px + origin.0;
                            let world_y = py + origin.1;
                            let item_pos = h.state.items[hit_idx].0.position;
                            h.state.select_and_raise(hit_idx);
                            let backdrop_bgra =
                                h.state.render_free_backdrop_without(hit_idx, pw, ph, origin);
                            let item_bgra = h.state.items[hit_idx].1.to_bgra();
                            h.dragging = Some(StitchFreeDrag {
                                idx: hit_idx,
                                grab_off: PointF::new(world_x - item_pos.x, world_y - item_pos.y),
                                origin,
                                canvas_w: pw,
                                canvas_h: ph,
                                backdrop_bgra,
                                item_bgra,
                            });
                            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                            set_text(
                                h.status_lbl,
                                &format!(
                                    "已选中第 {} 项（自由模式：144 Hz 零卡顿拖动含对齐吸附，滚轮缩放）",
                                    hit_idx + 1
                                ),
                            );
                            unsafe {
                                SetCapture(hwnd);
                                let _ = InvalidateRect(Some(hwnd), Some(&canvas_rc), false);
                            }
                            return Some(LRESULT(0));
                        }
                    }
                }
                None
            }
            WM_MOUSEMOVE => {
                if let Some(ref drag) = h.dragging {
                    // Coalesce burst WM_MOUSEMOVE messages for smooth 144 Hz tracking!
                    let mut latest_lp = lparam;
                    let mut extra = MSG::default();
                    while unsafe {
                        PeekMessageW(&mut extra, Some(hwnd), WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE).as_bool()
                    } {
                        latest_lp = extra.lParam;
                    }
                    let cx = (latest_lp.0 & 0xFFFF) as i16 as i32;
                    let cy = ((latest_lp.0 >> 16) & 0xFFFF) as i16 as i32;
                    let canvas_rc = dialog::area(hwnd, 0);
                    let (drag_idx, grab_off, origin, pw, ph) =
                        (drag.idx, drag.grab_off, drag.origin, drag.canvas_w, drag.canvas_h);
                    if let Some((px, py)) =
                        client_to_preview_image_pt_unclamped(cx, cy, canvas_rc, pw, ph, 1.0)
                    {
                        let target_pos = PointF::new(
                            (px + origin.0 - grab_off.x).max(0.0),
                            (py + origin.1 - grab_off.y).max(0.0),
                        );
                        h.state
                            .move_free_item_with_snap_fast(drag_idx, target_pos, 10.0, origin);
                        let p = h.state.items[drag_idx].0.position;
                        set_text(
                            h.status_lbl,
                            &format!(
                                "自由拖动第 {} 项：位置 ({:.0}, {:.0}) | 吸附参考线：{}",
                                drag_idx + 1,
                                p.x,
                                p.y,
                                h.state.snap_guides.len()
                            ),
                        );
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), Some(&canvas_rc), false);
                        }
                        return Some(LRESULT(0));
                    }
                }
                None
            }
            WM_LBUTTONUP => {
                if h.dragging.take().is_some() {
                    h.state.snap_guides.clear();
                    let _ = h.state.rebuild_preview();
                    let canvas_rc = dialog::area(hwnd, 0);
                    unsafe {
                        let _ = ReleaseCapture();
                        let _ = InvalidateRect(Some(hwnd), Some(&canvas_rc), false);
                    }
                    return Some(LRESULT(0));
                }
                None
            }
            WM_MOUSEWHEEL => {
                if h.state.config.layout == StitchLayoutMode::Free
                    && let Some(sel) = h.state.selected_idx
                {
                    let mut total_delta = (((wparam.0 >> 16) as u16) as i16) as f32;
                    let mut extra = MSG::default();
                    while unsafe {
                        PeekMessageW(&mut extra, Some(hwnd), WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE)
                            .as_bool()
                    } {
                        total_delta += (((extra.wParam.0 >> 16) as u16) as i16) as f32;
                    }
                    let steps = total_delta / 120.0;
                    let factor = 1.1f32.powf(steps);
                    h.state.scale_free_item(sel, factor);
                    refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                    let sc = h.state.items[sel].0.scale * 100.0;
                    set_text(h.status_lbl, &format!("已缩放第 {} 项至 {:.0}%", sel + 1, sc));
                    let canvas_rc = dialog::area(hwnd, 0);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), Some(&canvas_rc), false);
                    }
                    return Some(LRESULT(0));
                }
                None
            }
            WM_DROPFILES => {
                let hdrop = HDROP(wparam.0 as *mut c_void);
                let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
                let mut added = 0usize;
                for i in 0..count {
                    let len = unsafe { DragQueryFileW(hdrop, i, None) } as usize;
                    if len == 0 {
                        continue;
                    }
                    let mut buf = vec![0u16; len + 1];
                    unsafe {
                        let _ = DragQueryFileW(hdrop, i, Some(&mut buf));
                    }
                    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
                    if let Some(fr) = decode_image_file_to_rgba(&path) {
                        h.state.add_frame(fr, Some(path));
                        added += 1;
                    }
                }
                unsafe {
                    DragFinish(hdrop);
                }
                if added > 0 {
                    refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                    set_text(h.status_lbl, &format!("已拖入并添加 {added} 张图片到拼图画布。"));
                    let canvas_rc = dialog::area(hwnd, 0);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), Some(&canvas_rc), false);
                    }
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                let mut rerender = false;
                match (id, notify) {
                    (808, LBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.list_lb, LB_GETCURSEL, None, None).0 };
                        if sel >= 0 {
                            h.state.selected_idx = Some(sel as usize);
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        }
                    }
                    (801, CBN_SELCHANGE) | (815, CBN_SELCHANGE) => {
                        sync_layout_mode(h);
                        rerender = true;
                    }
                    (802, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.bg_cb, CB_GETCURSEL, None, None).0 };
                        h.state.config.background = match sel {
                            1 => StitchBackground::AutoEdgeSample,
                            2 => StitchBackground::White,
                            3 => StitchBackground::Black,
                            4 => StitchBackground::Custom(
                                parse_hex_color(&get_text(h.custom_bg_edit))
                                    .unwrap_or(RgbaColor::rgb(245, 245, 245)),
                            ),
                            _ => StitchBackground::Transparent,
                        };
                        rerender = true;
                    }
                    (805, BN_CLICKED) => {
                        h.state.config.uniform_gap = get_text(h.gap_edit).trim().parse().unwrap_or(0);
                        h.state.set_uniform_margin(get_text(h.margin_edit).trim().parse().unwrap_or(0));
                        if matches!(h.state.config.background, StitchBackground::Custom(_)) {
                            if let Some(c) = parse_hex_color(&get_text(h.custom_bg_edit)) {
                                h.state.config.background = StitchBackground::Custom(c);
                            }
                        }
                        rerender = true;
                    }
                    (806, BN_CLICKED) => {
                        let filter = "图片文件 (*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.tif;*.tiff;*.gif)\0*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.tif;*.tiff;*.gif\0所有文件 (*.*)\0*.*\0\0";
                        if let Some(p) = browse_open_file(hwnd, filter) {
                            let decoded = decode_image_file_to_rgba(&p)
                                .ok_or_else(|| FeatureWindowError::Other("WIC 解码失败".into()))
                                .or_else(|_| load_png_to_rgba_frame(&p));
                            match decoded {
                                Ok(fr) => {
                                    h.state.add_frame(fr, Some(p));
                                    refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                                    rerender = true;
                                }
                                Err(e) => set_text(h.status_lbl, &format!("加载图片失败：{e}")),
                            }
                        }
                    }
                    (813, BN_CLICKED) => {
                        if let Some(fr) = read_clipboard_dib_to_rgba(hwnd) {
                            h.state.add_frame(fr, None);
                            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                            set_text(h.status_lbl, "已粘贴剪贴板图片到拼图列表。");
                            rerender = true;
                        } else {
                            set_text(h.status_lbl, "剪贴板中未检测到可用图片。");
                        }
                    }
                    (814, BN_CLICKED) => {
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                        let captured = if let Some(cb) = h.capture_cb.as_deref_mut() {
                            cb()
                        } else {
                            capture_primary_screen_gdi(hwnd)
                        };
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_SHOW);
                        }
                        if let Some(fr) = captured {
                            h.state.add_frame(fr, None);
                            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                            set_text(h.status_lbl, "已将新截取的画面添加到拼图列表。");
                            rerender = true;
                        } else {
                            set_text(h.status_lbl, "已取消新建截图。");
                        }
                    }
                    (818, BN_CLICKED) => {
                        let sel = unsafe { SendMessageW(h.list_lb, LB_GETCURSEL, None, None).0 };
                        if sel > 0 {
                            h.state.move_item(sel as usize, -1);
                            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                            rerender = true;
                        }
                    }
                    (819, BN_CLICKED) => {
                        let sel = unsafe { SendMessageW(h.list_lb, LB_GETCURSEL, None, None).0 };
                        if sel >= 0 && (sel as usize) + 1 < h.state.items.len() {
                            h.state.move_item(sel as usize, 1);
                            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                            rerender = true;
                        }
                    }
                    (816, BN_CLICKED) => {
                        h.state.config.uniform_gap = get_text(h.gap_edit).trim().parse().unwrap_or(0);
                        h.state.set_uniform_margin(get_text(h.margin_edit).trim().parse().unwrap_or(0));
                        h.state.auto_arrange_grid();
                        unsafe {
                            SendMessageW(h.mode_cb, CB_SETCURSEL, Some(WPARAM(2)), Some(LPARAM(0)));
                        }
                        rerender = true;
                    }
                    (807, BN_CLICKED) => {
                        let sel = unsafe { SendMessageW(h.list_lb, LB_GETCURSEL, None, None).0 };
                        if sel >= 0 {
                            h.state.remove_item(sel as usize);
                            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                            rerender = true;
                        }
                    }
                    (809, BN_CLICKED) => {
                        *h.chosen_action = Some(ShotAction::Copy);
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    (810, BN_CLICKED) => {
                        *h.chosen_action = Some(ShotAction::Save);
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    (811, BN_CLICKED) => {
                        *h.chosen_action = Some(ShotAction::Pin);
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    (812, BN_CLICKED) => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    _ => {}
                }
                if rerender {
                    if let Ok(fr) = h.state.rebuild_preview() {
                        set_text(h.status_lbl, &format!("拼图画布尺寸：{} × {} 像素", fr.width, fr.height));
                    }
                    let canvas_rc = dialog::area(hwnd, 0);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), Some(&canvas_rc), false);
                    }
                }
                Some(LRESULT(0))
            }
            _ => None,
        },
    )?;

    if let (Some(action), Some(result_frame)) = (chosen_action, state.preview) {
        Ok(Some(StitchWindowOutcome {
            result_frame,
            action,
        }))
    } else {
        Ok(None)
    }
}

// ============================================================================
// 9. 录屏回放与导出窗口 (`open_recording_playback_window`)
// ============================================================================

/// Pure-Rust playback & non-destructive export controller for [`RecordedClip`].
#[derive(Debug, Clone)]
pub struct PlaybackWindowState {
    pub playing: bool,
    pub current_frame: usize,
    pub total_frames: usize,
    pub duration_ms: u64,
    pub fps: u32,
    pub format: RecordingFormat,
    pub quality: RecordingQuality,
    pub speed: PlaybackSpeed,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub crop: Option<PhysicalRect>,
    pub audio: AudioMixConfig,
    pub mouse_overlay: MouseOverlayStyle,
    pub key_overlay: KeyOverlayStyle,
    pub show_webcam_overlay: bool,
    pub progress_overlay: ProgressOverlayStyle,
}

impl PlaybackWindowState {
    pub fn from_clip(clip: &RecordedClip) -> Self {
        Self {
            playing: false,
            current_frame: 0,
            total_frames: clip.frame_count(),
            duration_ms: clip.manifest.duration_ms,
            fps: clip.manifest.fps.max(1),
            format: RecordingFormat::Mp4,
            quality: RecordingQuality::Standard,
            speed: PlaybackSpeed::default(),
            trim_start_ms: 0,
            trim_end_ms: clip.manifest.duration_ms,
            crop: None,
            audio: AudioMixConfig::default(),
            mouse_overlay: MouseOverlayStyle::default(),
            key_overlay: KeyOverlayStyle::default(),
            show_webcam_overlay: true,
            progress_overlay: ProgressOverlayStyle::default(),
        }
    }

    fn apply_preferences(&mut self, config: &AppConfig, preferred_format: Option<RecordingFormat>) {
        let recorder = &config.screenshot.recorder;
        self.mouse_overlay.smooth_trajectory = recorder.smooth_mouse_trajectory;
        self.mouse_overlay.simplify_rapid_clicks = recorder.simplify_mouse_animation;
        self.key_overlay.max_history_items = recorder.key_history_count.clamp(1, 10);
        self.key_overlay.display_duration_secs = recorder.key_display_secs.clamp(1, 10);
        self.key_overlay.max_merged_chars = recorder.key_merge_max_chars.clamp(1, 50);
        if let Some(format) = preferred_format {
            self.format = format;
        }
    }

    pub fn step_frame(&mut self, delta: isize) {
        if self.total_frames == 0 {
            return;
        }
        let next = (self.current_frame as isize + delta)
            .clamp(0, (self.total_frames - 1) as isize) as usize;
        self.current_frame = next;
    }

    pub fn set_trim(&mut self, start_ms: u64, end_ms: u64) {
        let clamped_end = end_ms.min(self.duration_ms);
        let clamped_start = start_ms.min(clamped_end);
        self.trim_start_ms = clamped_start;
        self.trim_end_ms = clamped_end;
    }

    /// Parses optional spatial crop inputs (`x, y, w, h`); clears crop if empty or invalid.
    pub fn apply_crop_inputs(&mut self, x_s: &str, y_s: &str, w_s: &str, h_s: &str) {
        if let (Ok(x), Ok(y), Ok(w), Ok(ht)) = (
            x_s.trim().parse::<i32>(),
            y_s.trim().parse::<i32>(),
            w_s.trim().parse::<u32>(),
            h_s.trim().parse::<u32>(),
        ) {
            if w > 0 && ht > 0 {
                self.crop = Some(PhysicalRect::new(x.max(0), y.max(0), w, ht));
                return;
            }
        }
        self.crop = None;
    }

    pub fn build_export_options(&self) -> RecordingExportOptions {
        let trim = if self.trim_start_ms > 0 || self.trim_end_ms < self.duration_ms {
            let range = TrimRange {
                start_ms: self.trim_start_ms,
                end_ms: self.trim_end_ms,
            };
            range.is_valid().then_some(range)
        } else {
            None
        };
        RecordingExportOptions {
            format: self.format,
            quality: self.quality,
            trim,
            crop: self.crop,
            speed: self.speed,
            audio: self.audio,
            mouse_overlay: self.mouse_overlay,
            key_overlay: self.key_overlay.clone(),
            show_webcam_overlay: self.show_webcam_overlay,
            progress_overlay: self.progress_overlay,
        }
    }

    /// Reads the current playback frame via O(1) `RecordedClip::read_frame_composited`,
    /// rendering spatial crop, mouse/key/progress HUD overlays, and webcam PiP live (`P1-07`).
    pub fn read_current_composited(&self, clip: &RecordedClip) -> Option<RgbaFrame> {
        let opts = self.build_export_options();
        clip.read_frame_composited(self.current_frame, &opts)
            .ok()
            .or_else(|| clip.read_frame(self.current_frame).ok().flatten().map(|(_, f)| f))
    }

    pub fn export_clip(
        &self,
        clip: &RecordedClip,
        out_path: &Path,
    ) -> Result<(), FeatureWindowError> {
        let opts = self.build_export_options();
        clip.export(out_path, &opts)?;
        Ok(())
    }
}

const TIMER_PLAYBACK_ID: usize = 9001;

/// Lazily opens the Recording Playback & Non-Destructive Export Window (`录屏回放与导出`, `P1-07`)
/// with interactive Win32 Trackbar Timeline Scrubber, Start/End Trim sliders,
/// O(1) live composited frame rendering (`read_frame_composited`), and real Webcam overlay toggle.
pub fn open_recording_playback_window(
    clip: &RecordedClip,
    config: &AppConfig,
) -> Result<Option<PlaybackExportOutcome>, FeatureWindowError> {
    open_recording_playback_with_format(clip, config, None)
}

pub fn open_recording_playback_with_format(
    clip: &RecordedClip,
    config: &AppConfig,
    preferred_format: Option<RecordingFormat>,
) -> Result<Option<PlaybackExportOutcome>, FeatureWindowError> {
    let mut state = PlaybackWindowState::from_clip(clip);
    state.apply_preferences(config, preferred_format);
    let dark = dialog_style::is_dark(config.appearance.theme_mode);
    let mut outcome: Option<PlaybackExportOutcome> = None;

    struct PbHost<'a> {
        clip: &'a RecordedClip,
        state: &'a mut PlaybackWindowState,
        outcome: &'a mut Option<PlaybackExportOutcome>,
        cur_frame_bgra: Option<BgraFrame>,
        offscreen: OffscreenGdiBuffer,
        updating_sliders: bool,
        scrubber_tb: HWND,
        trim_s_tb: HWND,
        trim_e_tb: HWND,
        fmt_cb: HWND,
        spd_cb: HWND,
        prog_cb: HWND,
        trim_s_edit: HWND,
        trim_e_edit: HWND,
        crop_x_edit: HWND,
        crop_y_edit: HWND,
        crop_w_edit: HWND,
        crop_h_edit: HWND,
        sys_vol_edit: HWND,
        mic_vol_edit: HWND,
        sys_mute_chk: HWND,
        mic_mute_chk: HWND,
        mouse_chk: HWND,
        key_chk: HWND,
        cam_chk: HWND,
        status_lbl: HWND,
    }

    let first_frame = state.read_current_composited(clip).map(|f| f.to_bgra());
    let mut host = PbHost {
        clip,
        state: &mut state,
        outcome: &mut outcome,
        cur_frame_bgra: first_frame,
        offscreen: OffscreenGdiBuffer::default(),
        updating_sliders: false,
        scrubber_tb: HWND::default(),
        trim_s_tb: HWND::default(),
        trim_e_tb: HWND::default(),
        fmt_cb: HWND::default(),
        spd_cb: HWND::default(),
        prog_cb: HWND::default(),
        trim_s_edit: HWND::default(),
        trim_e_edit: HWND::default(),
        crop_x_edit: HWND::default(),
        crop_y_edit: HWND::default(),
        crop_w_edit: HWND::default(),
        crop_h_edit: HWND::default(),
        sys_vol_edit: HWND::default(),
        mic_vol_edit: HWND::default(),
        sys_mute_chk: HWND::default(),
        mic_mute_chk: HWND::default(),
        mouse_chk: HWND::default(),
        key_chk: HWND::default(),
        cam_chk: HWND::default(),
        status_lbl: HWND::default(),
    };

    fn sync_pb_inputs(h: &mut PbHost<'_>) {
        let s_ms = get_text(h.trim_s_edit).trim().parse().unwrap_or(0);
        let e_ms = get_text(h.trim_e_edit).trim().parse().unwrap_or(h.state.duration_ms);
        h.state.set_trim(s_ms, e_ms);
        h.state.apply_crop_inputs(
            &get_text(h.crop_x_edit),
            &get_text(h.crop_y_edit),
            &get_text(h.crop_w_edit),
            &get_text(h.crop_h_edit),
        );
        h.state.audio.system_volume =
            (get_text(h.sys_vol_edit).trim().parse::<f32>().unwrap_or(100.0) / 100.0).clamp(0.0, 2.0);
        h.state.audio.mic_volume =
            (get_text(h.mic_vol_edit).trim().parse::<f32>().unwrap_or(100.0) / 100.0).clamp(0.0, 2.0);
    }

    fn refresh_pb_frame(hwnd: HWND, _dpi: i32, h: &mut PbHost<'_>) {
        h.cur_frame_bgra = h.state.read_current_composited(h.clip).map(|f| f.to_bgra());
        let first_ts = h.clip.frame_timestamp_ms(0).unwrap_or(0);
        let cur_ts = h
            .clip
            .frame_timestamp_ms(h.state.current_frame)
            .unwrap_or(first_ts)
            .saturating_sub(first_ts);
        h.updating_sliders = true;
        unsafe {
            SendMessageW(
                h.scrubber_tb,
                TBM_SETPOS,
                Some(WPARAM(1)),
                Some(LPARAM(h.state.current_frame as isize)),
            );
        }
        h.updating_sliders = false;
        set_text(
            h.status_lbl,
            &format!(
                "第 {} / {} 帧  |  当前：{} ms  |  剪辑区间：{}–{} ms  |  {} FPS  |  空格播放/方向键步进",
                h.state.current_frame + 1,
                h.state.total_frames.max(1),
                cur_ts,
                h.state.trim_start_ms,
                h.state.trim_end_ms,
                h.state.fps
            ),
        );
        let pv = dialog::area(hwnd, 0);
        unsafe {
            let _ = InvalidateRect(Some(hwnd), Some(&pv), false);
        }
    }

    run_modal_window(
        "SwiftPin_RecordingPlayback_v1",
        "Pip 点影 — 录屏回放与导出",
        Kind::Playback,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            // Timeline and trim range
            let max_frame_idx = h.state.total_frames.saturating_sub(1).max(1) as i32;
            h.scrubber_tb = ui.trackbar(hwnd, 930, 0, max_frame_idx, 0);

            // Trim range in milliseconds
            h.trim_s_tb = ui.trackbar(hwnd, 931, 0, 1000, 0);
            h.trim_s_edit = ui.edit(hwnd, 905, "0");

            h.trim_e_tb = ui.trackbar(hwnd, 932, 0, 1000, 1000);
            h.trim_e_edit = ui.edit(hwnd, 906, &h.state.trim_end_ms.to_string());

            // Row 1: Playback, Speed, Format
            let _ = ui.button(hwnd, 901, "播放 / 暂停");
            let _ = ui.button(hwnd, 902, "上一帧");
            let _ = ui.button(hwnd, 903, "下一帧");

            h.spd_cb = ui.combo(hwnd, 904, &["0.2x", "0.5x", "0.75x", "1.0x", "1.25x", "1.5x", "2.0x"], 3);

            let format_index = match h.state.format {
                RecordingFormat::Mp4 => 0,
                RecordingFormat::Gif => 1,
                RecordingFormat::Webp => 2,
                RecordingFormat::Apng => 3,
            };
            h.fmt_cb = ui.combo(hwnd, 907, &["MP4", "GIF", "WebP", "APNG"], format_index);

            h.prog_cb = ui.combo(hwnd, 915, &["隐藏", "文字倒计时", "底部进度条"], 0);

            // Row 2: Spatial Crop + Dual-Track Audio Volume / Mute
            h.crop_x_edit = ui.edit(hwnd, 920, "");
            h.crop_y_edit = ui.edit(hwnd, 921, "");
            h.crop_w_edit = ui.edit(hwnd, 922, "");
            h.crop_h_edit = ui.edit(hwnd, 923, "");
            let _ = ui.button(hwnd, 925, "应用");
            let _ = ui.button(hwnd, 924, "清除");

            h.sys_vol_edit = ui.edit(hwnd, 908, "100");
            h.sys_mute_chk = ui.checkbox(hwnd, 909, "静音", false);

            h.mic_vol_edit = ui.edit(hwnd, 910, "100");
            h.mic_mute_chk = ui.checkbox(hwnd, 911, "静音", false);

            // Row 3: Live Composited Overlays (Mouse, Keys, Webcam)
            h.mouse_chk = ui.checkbox(hwnd, 912, "鼠标点击动画", h.state.mouse_overlay.show_cursor);
            h.key_chk = ui.checkbox(hwnd, 913, "按键显示", h.state.key_overlay.enabled);
            let cam_label = if h.clip.has_webcam_overlays() {
                "摄像头画中画 (已录制)"
            } else {
                "摄像头画中画"
            };
            h.cam_chk = ui.checkbox(hwnd, 914, cam_label, h.state.show_webcam_overlay);

            h.status_lbl = ui.status(hwnd, &format!(
                    "第 1 / {} 帧  |  总时长：{} ms @ {} FPS  |  拖动时间轴或起止滑块实时预览",
                    h.state.total_frames.max(1),
                    h.state.duration_ms,
                    h.state.fps
                ));
            let _ = ui.button(hwnd, 916, "导出保存");
            let _ = ui.button(hwnd, 918, "复制到剪贴板");
            let _ = ui.button(hwnd, 917, "关闭");
        },
        |hwnd, dpi, msg, wparam, lparam, h| match msg {
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_PAINT => {
                unsafe {
                    let hdc = HDC(wparam.0 as *mut _);
                    let pv_rc = dialog::area(hwnd, 0);
                    let pw = (pv_rc.right - pv_rc.left).max(1);
                    let ph = (pv_rc.bottom - pv_rc.top).max(1);
                    let local_rc = RECT {
                        left: 0,
                        top: 0,
                        right: pw,
                        bottom: ph,
                    };
                    if let Some(mem_dc) = h.offscreen.ensure(hdc, pw, ph) {
                        let bg = CreateSolidBrush(Skin::new(dark).canvas);
                        let _ = FillRect(mem_dc, &local_rc, bg);
                        let _ = DeleteObject(HGDIOBJ(bg.0));
                        if let Some(ref bgra) = h.cur_frame_bgra {
                            let (src_x, src_y, src_w, src_h, dx_rel, dy_rel, dst_w, dst_h) =
                                compute_preview_src_dst_rects(bgra.width, bgra.height, pw, ph, 1.0);
                            blit_bgra_rect(
                                mem_dc, bgra, dx_rel, dy_rel, dst_w, dst_h, src_x, src_y, src_w,
                                src_h,
                            );
                        }
                        let _ = BitBlt(hdc, pv_rc.left, pv_rc.top, pw, ph, Some(mem_dc), 0, 0, SRCCOPY);
                    }

                }
                Some(LRESULT(0))
            }
            WM_HSCROLL => {
                if h.updating_sliders {
                    return Some(LRESULT(0));
                }
                let src = HWND(lparam.0 as *mut c_void);
                if src == h.scrubber_tb {
                    let pos = unsafe { SendMessageW(h.scrubber_tb, TBM_GETPOS, None, None).0 }
                        .max(0) as usize;
                    h.state.current_frame = pos.min(h.state.total_frames.saturating_sub(1));
                    refresh_pb_frame(hwnd, dpi, h);
                    return Some(LRESULT(0));
                }
                if src == h.trim_s_tb {
                    let permille = unsafe { SendMessageW(h.trim_s_tb, TBM_GETPOS, None, None).0 }
                        .clamp(0, 1000) as u64;
                    let ms = (h.state.duration_ms * permille) / 1000;
                    let clamped_s = ms.min(h.state.trim_end_ms);
                    h.state.set_trim(clamped_s, h.state.trim_end_ms);
                    set_text(h.trim_s_edit, &h.state.trim_start_ms.to_string());
                    if let Some(idx) = h.clip.index_for_timestamp_ms(h.state.trim_start_ms) {
                        h.state.current_frame = idx;
                    }
                    refresh_pb_frame(hwnd, dpi, h);
                    return Some(LRESULT(0));
                }
                if src == h.trim_e_tb {
                    let permille = unsafe { SendMessageW(h.trim_e_tb, TBM_GETPOS, None, None).0 }
                        .clamp(0, 1000) as u64;
                    let ms = (h.state.duration_ms * permille) / 1000;
                    let clamped_e = ms.max(h.state.trim_start_ms);
                    h.state.set_trim(h.state.trim_start_ms, clamped_e);
                    set_text(h.trim_e_edit, &h.state.trim_end_ms.to_string());
                    if let Some(idx) = h.clip.index_for_timestamp_ms(h.state.trim_end_ms) {
                        h.state.current_frame = idx;
                    }
                    refresh_pb_frame(hwnd, dpi, h);
                    return Some(LRESULT(0));
                }
                None
            }
            WM_KEYDOWN => {
                let vk = (wparam.0 & 0xFFFF) as u16;
                if vk == VK_SPACE.0 {
                    h.state.playing = !h.state.playing;
                    unsafe {
                        if h.state.playing {
                            let interval =
                                (1000.0 / (h.state.fps as f32 * h.state.speed.factor())).max(16.0) as u32;
                            let _ = SetTimer(Some(hwnd), TIMER_PLAYBACK_ID, interval, None);
                        } else {
                            let _ = KillTimer(Some(hwnd), TIMER_PLAYBACK_ID);
                        }
                    }
                    return Some(LRESULT(0));
                }
                if vk == VK_LEFT.0 {
                    h.state.playing = false;
                    h.state.step_frame(-1);
                    refresh_pb_frame(hwnd, dpi, h);
                    return Some(LRESULT(0));
                }
                if vk == VK_RIGHT.0 {
                    h.state.playing = false;
                    h.state.step_frame(1);
                    refresh_pb_frame(hwnd, dpi, h);
                    return Some(LRESULT(0));
                }
                if vk == VK_HOME.0 {
                    h.state.playing = false;
                    h.state.current_frame = 0;
                    refresh_pb_frame(hwnd, dpi, h);
                    return Some(LRESULT(0));
                }
                if vk == VK_END.0 {
                    h.state.playing = false;
                    h.state.current_frame = h.state.total_frames.saturating_sub(1);
                    refresh_pb_frame(hwnd, dpi, h);
                    return Some(LRESULT(0));
                }
                None
            }
            WM_TIMER => {
                if wparam.0 == TIMER_PLAYBACK_ID && h.state.playing && h.state.total_frames > 0 {
                    let start_idx = h
                        .clip
                        .index_for_timestamp_ms(h.state.trim_start_ms)
                        .unwrap_or(0);
                    let end_idx = h
                        .clip
                        .index_for_timestamp_ms(h.state.trim_end_ms)
                        .unwrap_or_else(|| h.state.total_frames.saturating_sub(1))
                        .max(start_idx);
                    h.state.current_frame = if h.state.current_frame >= end_idx {
                        start_idx
                    } else {
                        (h.state.current_frame + 1).min(h.state.total_frames - 1)
                    };
                    refresh_pb_frame(hwnd, dpi, h);
                }
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_PLAYBACK_ID);
                }
                None
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match (id, notify) {
                    (901, BN_CLICKED) => {
                        h.state.playing = !h.state.playing;
                        unsafe {
                            if h.state.playing {
                                let interval =
                                    (1000.0 / (h.state.fps as f32 * h.state.speed.factor())).max(16.0) as u32;
                                let _ = SetTimer(Some(hwnd), TIMER_PLAYBACK_ID, interval, None);
                            } else {
                                let _ = KillTimer(Some(hwnd), TIMER_PLAYBACK_ID);
                            }
                        }
                    }
                    (902, BN_CLICKED) => {
                        h.state.playing = false;
                        h.state.step_frame(-1);
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (903, BN_CLICKED) => {
                        h.state.playing = false;
                        h.state.step_frame(1);
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (904, CBN_SELCHANGE) => {
                        let speeds = [0.2f32, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
                        let sel = unsafe { SendMessageW(h.spd_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.state.speed = PlaybackSpeed::new(speeds.get(sel).copied().unwrap_or(1.0));
                        if h.state.playing {
                            let interval =
                                (1000.0 / (h.state.fps as f32 * h.state.speed.factor())).max(16.0) as u32;
                            unsafe {
                                let _ = SetTimer(Some(hwnd), TIMER_PLAYBACK_ID, interval, None);
                            }
                        }
                    }
                    (907, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.fmt_cb, CB_GETCURSEL, None, None).0 };
                        h.state.format = match sel {
                            1 => RecordingFormat::Gif,
                            2 => RecordingFormat::Webp,
                            3 => RecordingFormat::Apng,
                            _ => RecordingFormat::Mp4,
                        };
                    }
                    (909, BN_CLICKED) => h.state.audio.system_muted = get_checked(h.sys_mute_chk),
                    (911, BN_CLICKED) => h.state.audio.mic_muted = get_checked(h.mic_mute_chk),
                    (912, BN_CLICKED) => {
                        let v = get_checked(h.mouse_chk);
                        h.state.mouse_overlay.show_cursor = v;
                        h.state.mouse_overlay.show_left_click = v;
                        h.state.mouse_overlay.show_right_click = v;
                        h.state.mouse_overlay.show_middle_click = v;
                        h.state.mouse_overlay.show_wheel = v;
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (913, BN_CLICKED) => {
                        h.state.key_overlay.enabled = get_checked(h.key_chk);
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (914, BN_CLICKED) => {
                        h.state.show_webcam_overlay = get_checked(h.cam_chk);
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (915, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.prog_cb, CB_GETCURSEL, None, None).0 };
                        h.state.progress_overlay.kind = match sel {
                            1 => ProgressOverlayKind::CountdownText,
                            2 => ProgressOverlayKind::ProgressBar,
                            _ => ProgressOverlayKind::Hidden,
                        };
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (925, BN_CLICKED) => {
                        sync_pb_inputs(h);
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (924, BN_CLICKED) => {
                        h.state.crop = None;
                        set_text(h.crop_x_edit, "");
                        set_text(h.crop_y_edit, "");
                        set_text(h.crop_w_edit, "");
                        set_text(h.crop_h_edit, "");
                        refresh_pb_frame(hwnd, dpi, h);
                    }
                    (916, BN_CLICKED) => {
                        sync_pb_inputs(h);
                        let (filter, ext, def_name) = match h.state.format {
                            RecordingFormat::Mp4 => ("MP4 视频 (*.mp4)\0*.mp4\0\0", "mp4", "recording.mp4"),
                            RecordingFormat::Gif => ("GIF 动图 (*.gif)\0*.gif\0\0", "gif", "recording.gif"),
                            RecordingFormat::Webp => ("WebP 动图 (*.webp)\0*.webp\0\0", "webp", "recording.webp"),
                            RecordingFormat::Apng => ("APNG 动图 (*.apng)\0*.apng\0\0", "apng", "recording.apng"),
                        };
                        if let Some(out_path) = browse_save_file(hwnd, filter, ext, def_name) {
                            match h.state.export_clip(h.clip, &out_path) {
                                Ok(()) => {
                                    *h.outcome = Some(PlaybackExportOutcome {
                                        exported_path: Some(out_path),
                                        format: h.state.format,
                                        copy_to_clipboard: false,
                                    });
                                    unsafe {
                                        let _ = DestroyWindow(hwnd);
                                    }
                                }
                                Err(e) => set_text(h.status_lbl, &format!("导出失败：{e}")),
                            }
                        }
                    }
                    (918, BN_CLICKED) => {
                        sync_pb_inputs(h);
                        let ext = match h.state.format {
                            RecordingFormat::Mp4 => "mp4",
                            RecordingFormat::Gif => "gif",
                            RecordingFormat::Webp => "webp",
                            RecordingFormat::Apng => "apng",
                        };
                        let tmp_path = std::env::temp_dir()
                            .join(format!("swiftpin_rec_{}.{ext}", Uuid::new_v4().simple()));
                        match h.state.export_clip(h.clip, &tmp_path) {
                            Ok(()) => {
                                copy_file_to_clipboard(hwnd, &tmp_path);
                                *h.outcome = Some(PlaybackExportOutcome {
                                    exported_path: Some(tmp_path.clone()),
                                    format: h.state.format,
                                    copy_to_clipboard: true,
                                });
                                set_text(
                                    h.status_lbl,
                                    &format!("已导出并复制到剪贴板：{}", tmp_path.display()),
                                );
                            }
                            Err(e) => set_text(h.status_lbl, &format!("复制到剪贴板失败：{e}")),
                        }
                    }
                    (917, BN_CLICKED) => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        },
    )?;

    Ok(outcome)
}

// ============================================================================
// Shared Lazy Win32 Modal Framework (HiDPI + Microsoft YaHei UI + GDI DIB Preview)
// ============================================================================

#[inline]
fn dip(px: i32, dpi: i32) -> i32 {
    (px * dpi + 48) / 96
}

fn resolve_ui_font_family(family: &str) -> &str {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        "Microsoft YaHei UI"
    } else {
        trimmed
    }
}

struct FontBundle {
    regular: HFONT,
    bold: HFONT,
    mono: HFONT,
    heading: HFONT,
    small: HFONT,
    line_height: i32,
}

impl FontBundle {
    fn new(family: &str, dpi: i32) -> Self {
        let fam = resolve_ui_font_family(family);
        let fam_w = to_wide(fam);
        let h_ui = -dip(14, dpi);
        let h_code = -dip(14, dpi);
        // SAFETY: Creating ClearType Microsoft YaHei UI fonts; freed deterministically in Drop.
        unsafe {
            let mk = |w: PCWSTR, weight: i32, size: i32| {
                CreateFontW(
                    size,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                    w,
                )
            };
            let regular = mk(PCWSTR(fam_w.as_ptr()), FW_NORMAL.0 as i32, h_ui);
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, HGDIOBJ(regular.0));
            let mut metrics = windows::Win32::Graphics::Gdi::TEXTMETRICW::default();
            let _ = windows::Win32::Graphics::Gdi::GetTextMetricsW(dc, &mut metrics);
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            Self {
                regular,
                line_height: metrics.tmHeight.max(-h_ui),
                heading: mk(PCWSTR(fam_w.as_ptr()), 600, -dip(16, dpi)),
                small: mk(PCWSTR(fam_w.as_ptr()), FW_NORMAL.0 as i32, -dip(13, dpi)),
                bold: mk(PCWSTR(fam_w.as_ptr()), FW_BOLD.0 as i32, h_ui),
                mono: mk(PCWSTR(fam_w.as_ptr()), FW_NORMAL.0 as i32, h_code),
            }
        }
    }
}

impl Drop for FontBundle {
    fn drop(&mut self) {
        unsafe {
            for f in [self.regular, self.bold, self.mono, self.heading, self.small] {
                if !f.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(f.0));
                }
            }
        }
    }
}

struct UiKit<'a> {
    fonts: &'a FontBundle,
    dpi: i32,
}

impl UiKit<'_> {
    fn control(&self, parent: HWND, class: &str, id: usize, text: &str, flags: WINDOW_STYLE) -> HWND {
        // The parent remains hidden until the first layout pass positions all children.
        make_ctrl(
            parent,
            class,
            text,
            WS_CHILD | WS_VISIBLE | flags,
            WINDOW_EX_STYLE(0),
            0,
            0,
            dip(240, self.dpi),
            dip(34, self.dpi),
            id,
            self.fonts.regular,
        )
    }

    fn status(&self, parent: HWND, text: &str) -> HWND {
        self.control(parent, "STATIC", layout::STATUS as usize, text, WINDOW_STYLE(0))
    }

    fn button(&self, parent: HWND, id: usize, text: &str) -> HWND {
        self.control(
            parent,
            "BUTTON",
            id,
            text,
            WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
        )
    }

    fn checkbox(&self, parent: HWND, id: usize, text: &str, checked: bool) -> HWND {
        let h = self.control(
            parent,
            "BUTTON",
            id,
            text,
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        );
        unsafe {
            SendMessageW(h, BM_SETCHECK, Some(WPARAM(usize::from(checked))), None);
        }
        h
    }

    fn edit(&self, parent: HWND, id: usize, text: &str) -> HWND {
        self.control(
            parent,
            "EDIT",
            id,
            text,
            WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        )
    }

    fn multiline_edit(&self, parent: HWND, id: usize, text: &str, readonly: bool) -> HWND {
        let mut flags = ES_MULTILINE | ES_AUTOVSCROLL;
        if readonly {
            flags |= ES_READONLY;
        }
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        self.control(
            parent,
            "EDIT",
            id,
            &text,
            WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(flags as u32),
        )
    }

    fn listbox(&self, parent: HWND, id: usize) -> HWND {
        let flags = LBS_NOTIFY | windows::Win32::UI::WindowsAndMessaging::LBS_NOINTEGRALHEIGHT;
        self.control(
            parent,
            "LISTBOX",
            id,
            "",
            WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(flags as u32),
        )
    }

    fn combo(&self, parent: HWND, id: usize, items: &[&str], sel: usize) -> HWND {
        let cb = self.control(
            parent,
            "COMBOBOX",
            id,
            "",
            WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        );
        unsafe {
            for item in items {
                let w_item = to_wide(item);
                SendMessageW(cb, CB_ADDSTRING, None, Some(LPARAM(w_item.as_ptr() as isize)));
            }
            if !items.is_empty() {
                SendMessageW(cb, CB_SETCURSEL, Some(WPARAM(sel.min(items.len() - 1))), None);
            }
        }
        cb
    }

    fn trackbar(&self, parent: HWND, id: usize, min_val: i32, max_val: i32, pos: i32) -> HWND {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            let _ = InitCommonControlsEx(&icc);
        }
        let tb = self.control(
            parent,
            "msctls_trackbar32",
            id,
            "",
            WS_TABSTOP | WINDOW_STYLE(TBS_HORZ | windows::Win32::UI::Controls::TBS_NOTICKS),
        );
        unsafe {
            use windows::Win32::UI::Controls::{TBM_SETRANGEMAX, TBM_SETRANGEMIN};
            SendMessageW(tb, TBM_SETRANGEMIN, None, Some(LPARAM(min_val as isize)));
            SendMessageW(tb, TBM_SETRANGEMAX, None, Some(LPARAM(max_val as isize)));
            SendMessageW(
                tb,
                TBM_SETPOS,
                Some(WPARAM(1)),
                Some(LPARAM(pos.clamp(min_val, max_val) as isize)),
            );
        }
        tb
    }
}

/// Computes `(src_x, src_y, src_w, src_h, dst_x_rel, dst_y_rel, dst_w, dst_h)` for zoomed preview
/// blitting. For `zoom > 1.0` on images larger than the box, crops a centered source sub-rect so
/// zooming actually magnifies pixels instead of clamping back to fit!
fn compute_preview_src_dst_rects(
    frame_w: u32,
    frame_h: u32,
    avail_w: i32,
    avail_h: i32,
    zoom: f32,
) -> (i32, i32, i32, i32, i32, i32, i32, i32) {
    let fw = frame_w.max(1) as f32;
    let fh = frame_h.max(1) as f32;
    let aw = avail_w.max(1) as f32;
    let ah = avail_h.max(1) as f32;
    let z = zoom.clamp(0.25, 4.0);
    let base_scale = (aw / fw).min(ah / fh).min(1.0);
    let eff_scale = base_scale * z;

    if z <= 1.0 {
        let dst_w = (fw * eff_scale).round().clamp(1.0, aw) as i32;
        let dst_h = (fh * eff_scale).round().clamp(1.0, ah) as i32;
        let dst_x = ((avail_w - dst_w) / 2).max(0);
        let dst_y = ((avail_h - dst_h) / 2).max(0);
        (0, 0, frame_w as i32, frame_h as i32, dst_x, dst_y, dst_w, dst_h)
    } else {
        let dst_w = (fw * eff_scale).round().clamp(1.0, aw) as i32;
        let dst_h = (fh * eff_scale).round().clamp(1.0, ah) as i32;
        let dst_x = ((avail_w - dst_w) / 2).max(0);
        let dst_y = ((avail_h - dst_h) / 2).max(0);
        let src_w = ((dst_w as f32) / eff_scale).round().clamp(1.0, fw) as i32;
        let src_h = ((dst_h as f32) / eff_scale).round().clamp(1.0, fh) as i32;
        let src_x = ((frame_w as i32 - src_w) / 2).max(0);
        let src_y = ((frame_h as i32 - src_h) / 2).max(0);
        (src_x, src_y, src_w, src_h, dst_x, dst_y, dst_w, dst_h)
    }
}

/// Reusable offscreen GDI memory DC + compatible bitmap for zero-flicker double-buffered blits.
/// Automatically releases every GDI handle on resize or `Drop`.
#[derive(Default)]
struct OffscreenGdiBuffer {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bmp: HGDIOBJ,
    width: i32,
    height: i32,
}

impl OffscreenGdiBuffer {
    fn release(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_bmp.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.old_bmp);
                    self.old_bmp = HGDIOBJ::default();
                }
                if !self.bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                    self.bitmap = HBITMAP::default();
                }
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
        }
        self.width = 0;
        self.height = 0;
    }

    unsafe fn ensure(&mut self, screen_dc: HDC, w: i32, h: i32) -> Option<HDC> {
        let w = w.max(1);
        let h = h.max(1);
        if !self.mem_dc.is_invalid() && self.width == w && self.height == h {
            return Some(self.mem_dc);
        }
        self.release();
        unsafe {
            let dc = CreateCompatibleDC(Some(screen_dc));
            if dc.is_invalid() {
                return None;
            }
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            if bmp.is_invalid() {
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            self.mem_dc = dc;
            self.bitmap = bmp;
            self.old_bmp = old;
            self.width = w;
            self.height = h;
            Some(dc)
        }
    }
}

impl Drop for OffscreenGdiBuffer {
    fn drop(&mut self) {
        self.release();
    }
}

/// Blits a sub-rectangle of a top-down [`BgraFrame`] into `hdc` using `HALFTONE` bilinear scaling.
#[allow(clippy::too_many_arguments)]
unsafe fn blit_bgra_rect(
    hdc: HDC,
    bgra: &BgraFrame,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
    src_x: i32,
    src_y: i32,
    src_w: i32,
    src_h: i32,
) {
    if bgra.width == 0 || bgra.height == 0 || dst_w <= 0 || dst_h <= 0 || src_w <= 0 || src_h <= 0 {
        return;
    }
    // StretchDIBits ySrc is bottom-up in DIB space even for top-down (negative biHeight) DIBs.
    let dib_y_src = (bgra.height as i32 - src_y - src_h).max(0);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bgra.width as i32,
            biHeight: -(bgra.height as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let _ = SetStretchBltMode(hdc, HALFTONE);
        let _ = StretchDIBits(
            hdc,
            dst_x,
            dst_y,
            dst_w,
            dst_h,
            src_x,
            dib_y_src,
            src_w,
            src_h,
            Some(bgra.data.as_ptr() as *const c_void),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}



/// Blit an [`RgbaFrame`] into a GDI preview rectangle with a custom letterbox background color and
/// offscreen memory-DC double buffering + `HALFTONE` bilinear smoothing (zero flicker!).
unsafe fn paint_rgba_preview_on_bg(
    hdc: HDC,
    frame: &RgbaFrame,
    rect: RECT,
    zoom: f32,
    bg_color: COLORREF,
) {
    // A scrolled-out preview or a field-only repaint needs no full-frame conversion.
    if !unsafe { windows::Win32::Graphics::Gdi::RectVisible(hdc, &rect) }.as_bool() {
        return;
    }
    let cw = (rect.right - rect.left).max(1);
    let ch = (rect.bottom - rect.top).max(1);
    let local_rc = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    unsafe {
        let mut buf = OffscreenGdiBuffer::default();
        if let Some(mem_dc) = buf.ensure(hdc, cw, ch) {
            let bg = CreateSolidBrush(bg_color);
            let _ = FillRect(mem_dc, &local_rc, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));
            if frame.width > 0 && frame.height > 0 {
                let bgra = frame.to_bgra();
                let (src_x, src_y, src_w, src_h, dst_x_rel, dst_y_rel, dst_w, dst_h) =
                    compute_preview_src_dst_rects(bgra.width, bgra.height, cw, ch, zoom);
                blit_bgra_rect(
                    mem_dc, &bgra, dst_x_rel, dst_y_rel, dst_w, dst_h, src_x, src_y, src_w, src_h,
                );
            }
            let _ = BitBlt(hdc, rect.left, rect.top, cw, ch, Some(mem_dc), 0, 0, SRCCOPY);
            return;
        }
        let bg = CreateSolidBrush(bg_color);
        let _ = FillRect(hdc, &rect, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        if frame.width == 0 || frame.height == 0 {
            return;
        }
        let bgra = frame.to_bgra();
        let (src_x, src_y, src_w, src_h, dst_x_rel, dst_y_rel, dst_w, dst_h) =
            compute_preview_src_dst_rects(bgra.width, bgra.height, cw, ch, zoom);
        blit_bgra_rect(
            hdc,
            &bgra,
            rect.left + dst_x_rel,
            rect.top + dst_y_rel,
            dst_w,
            dst_h,
            src_x,
            src_y,
            src_w,
            src_h,
        );
    }
}

/// Maps a client-area pixel `(cx, cy)` inside a letterboxed preview `rect` back to image coordinates
/// `(img_x, img_y)`, returning `None` if `(cx, cy)` falls outside the painted image area.
fn client_to_preview_image_pt(
    cx: i32,
    cy: i32,
    rect: RECT,
    frame_w: u32,
    frame_h: u32,
    zoom: f32,
) -> Option<(f32, f32)> {
    if frame_w == 0 || frame_h == 0 {
        return None;
    }
    let avail_w = (rect.right - rect.left).max(1);
    let avail_h = (rect.bottom - rect.top).max(1);
    let (src_x, src_y, src_w, src_h, dst_x_rel, dst_y_rel, dst_w, dst_h) =
        compute_preview_src_dst_rects(frame_w, frame_h, avail_w, avail_h, zoom);
    let dst_x = rect.left + dst_x_rel;
    let dst_y = rect.top + dst_y_rel;
    if dst_w <= 0 || dst_h <= 0 {
        return None;
    }
    if cx < dst_x || cx >= dst_x + dst_w || cy < dst_y || cy >= dst_y + dst_h {
        return None;
    }
    let img_x = src_x as f32 + ((cx - dst_x) as f32 / dst_w as f32) * src_w as f32;
    let img_y = src_y as f32 + ((cy - dst_y) as f32 / dst_h as f32) * src_h as f32;
    Some((img_x, img_y))
}

/// Like [`client_to_preview_image_pt`], without bounds clamping so free-canvas drags remain smooth
/// even when the cursor temporarily crosses the preview frame edge.
fn client_to_preview_image_pt_unclamped(
    cx: i32,
    cy: i32,
    rect: RECT,
    frame_w: u32,
    frame_h: u32,
    zoom: f32,
) -> Option<(f32, f32)> {
    if frame_w == 0 || frame_h == 0 {
        return None;
    }
    let avail_w = (rect.right - rect.left).max(1);
    let avail_h = (rect.bottom - rect.top).max(1);
    let (src_x, src_y, src_w, src_h, dst_x_rel, dst_y_rel, dst_w, dst_h) =
        compute_preview_src_dst_rects(frame_w, frame_h, avail_w, avail_h, zoom);
    let dst_x = rect.left + dst_x_rel;
    let dst_y = rect.top + dst_y_rel;
    if dst_w <= 0 || dst_h <= 0 {
        return None;
    }
    let img_x = src_x as f32 + ((cx - dst_x) as f32 / dst_w as f32) * src_w as f32;
    let img_y = src_y as f32 + ((cy - dst_y) as f32 / dst_h as f32) * src_h as f32;
    Some((img_x, img_y))
}

/// Measures wrapped text height in pixels using ClearType `"Microsoft YaHei UI"` via GDI `DrawTextW`.
fn measure_gdi_text_height(text: &str, max_w: i32, font_px: i32, bold: bool) -> i32 {
    if text.is_empty() || max_w <= 4 {
        return font_px.max(10) + 4;
    }
    let fam_w = to_wide("Microsoft YaHei UI");
    let mut text_w: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: max_w.max(16),
        bottom: 0,
    };
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(if screen_dc.is_invalid() { None } else { Some(screen_dc) });
        let font = CreateFontW(
            -font_px.max(8),
            0,
            0,
            0,
            if bold { FW_BOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(fam_w.as_ptr()),
        );
        let old_f = SelectObject(mem_dc, HGDIOBJ(font.0));
        let h = DrawTextW(mem_dc, &mut text_w, &mut rc, DT_LEFT | DT_TOP | DT_WORDBREAK | DT_CALCRECT);
        let _ = SelectObject(mem_dc, old_f);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteDC(mem_dc);
        if !screen_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
        }
        h.max(rc.bottom).max(font_px.max(8) + 4)
    }
}

/// Renders wrapped ClearType text directly onto an RGBA canvas slice (`dst`, `dst_w × dst_h`),
/// blending smoothly against the existing background pixels inside `(ox, oy, rw, rh)`.
#[allow(clippy::too_many_arguments)]
fn draw_gdi_text_into_rgba(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    ox: u32,
    oy: u32,
    rw: u32,
    rh: u32,
    text: &str,
    font_px: i32,
    bold: bool,
    fg: [u8; 3],
) -> u32 {
    if text.is_empty() || rw == 0 || rh == 0 || ox >= dst_w || oy >= dst_h {
        return 0;
    }
    let cw = rw.min(dst_w - ox);
    let ch = rh.min(dst_h - oy);
    if cw == 0 || ch == 0 {
        return 0;
    }
    let fam_w = to_wide("Microsoft YaHei UI");
    let mut text_w: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(if screen_dc.is_invalid() { None } else { Some(screen_dc) });
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cw as i32,
                biHeight: -(ch as i32), // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            if !screen_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
            }
            return font_px.max(8) as u32;
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(mem_dc);
            if !screen_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
            }
            return font_px.max(8) as u32;
        }

        let dib_slice = std::slice::from_raw_parts_mut(bits as *mut u8, (cw as usize) * (ch as usize) * 4);
        // Copy background from `dst` (RGBA -> BGRA) so ClearType blends cleanly on any surface!
        for y in 0..ch as usize {
            let src_row = ((oy as usize + y) * (dst_w as usize) + ox as usize) * 4;
            let dst_row = y * (cw as usize) * 4;
            for x in 0..cw as usize {
                let s = src_row + x * 4;
                let d = dst_row + x * 4;
                dib_slice[d] = dst[s + 2];
                dib_slice[d + 1] = dst[s + 1];
                dib_slice[d + 2] = dst[s];
                dib_slice[d + 3] = 255;
            }
        }

        let old_bmp = SelectObject(mem_dc, HGDIOBJ(dib.0));
        let font = CreateFontW(
            -font_px.max(8),
            0,
            0,
            0,
            if bold { FW_BOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(fam_w.as_ptr()),
        );
        let old_f = SelectObject(mem_dc, HGDIOBJ(font.0));
        let _ = SetBkMode(mem_dc, TRANSPARENT);
        let _ = SetTextColor(
            mem_dc,
            COLORREF(fg[0] as u32 | ((fg[1] as u32) << 8) | ((fg[2] as u32) << 16)),
        );
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: cw as i32,
            bottom: ch as i32,
        };
        let drawn_h = DrawTextW(mem_dc, &mut text_w, &mut rc, DT_LEFT | DT_TOP | DT_WORDBREAK);

        // Copy rendered DIB pixels back to `dst` (BGRA -> RGBA, opaque).
        for y in 0..ch as usize {
            let src_row = y * (cw as usize) * 4;
            let dst_row = ((oy as usize + y) * (dst_w as usize) + ox as usize) * 4;
            for x in 0..cw as usize {
                let s = src_row + x * 4;
                let d = dst_row + x * 4;
                dst[d] = dib_slice[s + 2];
                dst[d + 1] = dib_slice[s + 1];
                dst[d + 2] = dib_slice[s];
                dst[d + 3] = 255;
            }
        }

        let _ = SelectObject(mem_dc, old_f);
        let _ = SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem_dc);
        if !screen_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
        }
        (drawn_h.max(font_px.max(8)) as u32).min(ch)
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rgba_rect(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgb: [u8; 3],
) {
    let x1 = x.min(dst_w);
    let y1 = y.min(dst_h);
    let x2 = x.saturating_add(w).min(dst_w);
    let y2 = y.saturating_add(h).min(dst_h);
    for py in y1..y2 {
        let row = (py as usize) * (dst_w as usize) * 4;
        for px in x1..x2 {
            let idx = row + (px as usize) * 4;
            dst[idx] = rgb[0];
            dst[idx + 1] = rgb[1];
            dst[idx + 2] = rgb[2];
            dst[idx + 3] = 255;
        }
    }
}

fn draw_rgba_hline(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    x: u32,
    y: u32,
    w: u32,
    rgb: [u8; 3],
) {
    fill_rgba_rect(dst, dst_w, dst_h, x, y, w, 2, rgb);
}

#[allow(clippy::too_many_arguments)]
fn draw_rgba_rect_outline(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgb: [u8; 3],
) {
    if w == 0 || h == 0 {
        return;
    }
    fill_rgba_rect(dst, dst_w, dst_h, x, y, w, 1, rgb);
    fill_rgba_rect(dst, dst_w, dst_h, x, y.saturating_add(h.saturating_sub(1)), w, 1, rgb);
    fill_rgba_rect(dst, dst_w, dst_h, x, y, 1, h, rgb);
    fill_rgba_rect(dst, dst_w, dst_h, x.saturating_add(w.saturating_sub(1)), y, 1, h, rgb);
}

fn blit_rgba_into(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &RgbaFrame,
    ox: u32,
    oy: u32,
) {
    let max_w = src.width.min(dst_w.saturating_sub(ox));
    let max_h = src.height.min(dst_h.saturating_sub(oy));
    for sy in 0..max_h {
        let dst_row = ((oy + sy) as usize) * (dst_w as usize) * 4;
        let src_row = (sy as usize) * (src.stride as usize);
        for sx in 0..max_w {
            let s = src_row + (sx as usize) * 4;
            let d = dst_row + ((ox + sx) as usize) * 4;
            let a = src.data[s + 3] as u32;
            if a == 255 {
                dst[d] = src.data[s];
                dst[d + 1] = src.data[s + 1];
                dst[d + 2] = src.data[s + 2];
                dst[d + 3] = 255;
            } else if a > 0 {
                let inv = 255 - a;
                dst[d] = ((src.data[s] as u32 * a + dst[d] as u32 * inv) / 255) as u8;
                dst[d + 1] = ((src.data[s + 1] as u32 * a + dst[d + 1] as u32 * inv) / 255) as u8;
                dst[d + 2] = ((src.data[s + 2] as u32 * a + dst[d + 2] as u32 * inv) / 255) as u8;
                dst[d + 3] = 255;
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_font(hwnd: HWND, font: HFONT) {
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
    }
}

#[allow(clippy::too_many_arguments)]
fn make_ctrl(
    parent: HWND,
    class: &str,
    text: &str,
    style: WINDOW_STYLE,
    ex: WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    font: HFONT,
) -> HWND {
    let cw = to_wide(class);
    let tw = to_wide(text);
    unsafe {
        let hwnd = CreateWindowExW(
            ex,
            PCWSTR(cw.as_ptr()),
            PCWSTR(tw.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            Some(parent),
            if id != 0 {
                Some(HMENU(id as *mut c_void))
            } else {
                None
            },
            None,
            None,
        )
        .unwrap_or_default();
        if !hwnd.0.is_null() {
            set_font(hwnd, font);
        }
        hwnd
    }
}

/// F2 opens a focused title field. Cancel keeps the old title, clearing hides it.
pub fn prompt_pin_rename_dialog(owner: HWND, current: Option<&str>, config: &AppConfig) -> Option<Option<String>> {
    let mut result = None;
    run_modal_window(
        "SwiftPinRenameDlg",
        "设置贴图标题",
        Kind::Rename(owner),
        dialog_style::is_dark(config.appearance.theme_mode),
        &config.appearance.theme_font,
        &mut result,
        |hwnd, ui, _| {
            let edit = ui.edit(hwnd, 7101, current.unwrap_or_default());
            unsafe {
                SendMessageW(edit, EM_SETSEL, None, Some(LPARAM(-1)));
            }
            ui.button(hwnd, 7102, "确定");
            ui.button(hwnd, 7103, "取消");
        },
        |hwnd, _, msg, w, _, result| {
            let id = match msg {
                WM_COMMAND if (w.0 >> 16) as u32 == BN_CLICKED => w.0 & 0xffff,
                WM_KEYDOWN if w.0 == VK_RETURN.0 as usize => 7102,
                _ => return None,
            };
            match id {
                7102 => {
                    let edit =
                        unsafe { windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), 7101).ok()? };
                    let title = get_text(edit).trim().to_owned();
                    *result = Some((!title.is_empty()).then_some(title));
                }
                7103 => (),
                _ => return None,
            }
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            Some(LRESULT(0))
        },
    )
    .ok()?;
    result
}

fn select_combo(hwnd: HWND, index: usize) {
    unsafe {
        SendMessageW(hwnd, CB_SETCURSEL, Some(WPARAM(index)), None);
    }
}

fn get_checked(hwnd: HWND) -> bool {
    unsafe { SendMessageW(hwnd, BM_GETCHECK, None, None).0 != 0 }
}

fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn set_text(hwnd: HWND, text: &str) {
    let w = to_wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

fn parse_hex_color(s: &str) -> Option<RgbaColor> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(RgbaColor::rgb(r, g, b))
    } else {
        None
    }
}

fn copy_text_to_clipboard(owner: HWND, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
            } else {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                // CF_UNICODETEXT = 13; on failure we still own `hmem` and must free it.
                if SetClipboardData(13, Some(HANDLE(hmem.0))).is_err() {
                    let _ = GlobalFree(Some(hmem));
                }
            }
        }
        let _ = CloseClipboard();
    }
}

/// Copies a single file path as `CF_HDROP` (15) to the Win32 clipboard so it can be pasted as a file.
fn copy_file_to_clipboard(owner: HWND, path: &Path) {
    #[repr(C)]
    struct DropFilesHeader {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }
    let path_str = path.to_string_lossy();
    let wide: Vec<u16> = path_str
        .encode_utf16()
        .chain([0u16, 0u16])
        .collect();
    let hdr_size = std::mem::size_of::<DropFilesHeader>();
    let total_bytes = hdr_size + wide.len() * 2;
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total_bytes) {
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
            } else {
                let hdr = DropFilesHeader {
                    p_files: hdr_size as u32,
                    pt_x: 0,
                    pt_y: 0,
                    f_nc: 0,
                    f_wide: 1,
                };
                std::ptr::copy_nonoverlapping(&hdr as *const DropFilesHeader as *const u8, ptr, hdr_size);
                std::ptr::copy_nonoverlapping(
                    wide.as_ptr() as *const u8,
                    ptr.add(hdr_size),
                    wide.len() * 2,
                );
                let _ = GlobalUnlock(hmem);
                // CF_HDROP = 15
                if SetClipboardData(15, Some(HANDLE(hmem.0))).is_err() {
                    let _ = GlobalFree(Some(hmem));
                }
            }
        }
        let _ = CloseClipboard();
    }
}

/// Reads an uncompressed 24/32-bit `CF_DIB` (8) image from the Win32 clipboard into an `RgbaFrame`.
fn read_clipboard_dib_to_rgba(owner: HWND) -> Option<RgbaFrame> {
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return None;
        }
        let result = (|| -> Option<RgbaFrame> {
            let handle = GetClipboardData(8).ok()?; // CF_DIB = 8
            let hglobal = HGLOBAL(handle.0);
            let total = GlobalSize(hglobal);
            if total < std::mem::size_of::<BITMAPINFOHEADER>() {
                return None;
            }
            let ptr = GlobalLock(hglobal) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let frame = (|| -> Option<RgbaFrame> {
                let hdr = std::ptr::read_unaligned(ptr as *const BITMAPINFOHEADER);
                let w = hdr.biWidth.unsigned_abs();
                let h = hdr.biHeight.unsigned_abs();
                let top_down = hdr.biHeight < 0;
                let bpp = hdr.biBitCount;
                if w == 0 || h == 0 || (bpp != 24 && bpp != 32) {
                    return None;
                }
                let offset = hdr.biSize as usize
                    + if hdr.biCompression == 3 { 12 } else { 0 }; // BI_BITFIELDS masks
                let row_stride = ((w as usize * bpp as usize).div_ceil(32)) * 4;
                let needed = offset.checked_add(row_stride.checked_mul(h as usize)?)?;
                if total < needed {
                    return None;
                }
                let pixels = std::slice::from_raw_parts(ptr.add(offset), row_stride * h as usize);
                let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
                let bytes_px = (bpp / 8) as usize;
                for y in 0..h as usize {
                    let src_y = if top_down { y } else { (h as usize - 1) - y };
                    let src_row = &pixels[src_y * row_stride..];
                    let dst_row = &mut rgba[y * (w as usize) * 4..];
                    for x in 0..w as usize {
                        let s = x * bytes_px;
                        let d = x * 4;
                        dst_row[d] = src_row[s + 2];
                        dst_row[d + 1] = src_row[s + 1];
                        dst_row[d + 2] = src_row[s];
                        dst_row[d + 3] = if bytes_px == 4 && src_row[s + 3] != 0 {
                            src_row[s + 3]
                        } else {
                            255
                        };
                    }
                }
                RgbaFrame::from_vec(w, h, w * 4, rgba)
            })();
            let _ = GlobalUnlock(hglobal);
            frame
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Captures the primary screen via pure GDI while briefly hiding `owner` so it is excluded from capture.
fn capture_primary_screen_gdi(owner: HWND) -> Option<RgbaFrame> {
    unsafe {
        let _ = ShowWindow(owner, SW_HIDE);
        std::thread::sleep(std::time::Duration::from_millis(80));
        let frame = (|| -> Option<RgbaFrame> {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w <= 0 || h <= 0 {
                return None;
            }
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return None;
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
            let ok = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), 0, 0, SRCCOPY).is_ok();
            let mut res = None;
            if ok {
                let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h, // top-down
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let rows = GetDIBits(
                    mem_dc,
                    bmp,
                    0,
                    h as u32,
                    Some(bgra.as_mut_ptr() as *mut c_void),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                if rows > 0 {
                    for px in bgra.chunks_exact_mut(4) {
                        px.swap(0, 2);
                        px[3] = 255;
                    }
                    res = RgbaFrame::from_vec(w as u32, h as u32, (w as u32) * 4, bgra);
                }
            }
            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            res
        })();
        let _ = ShowWindow(owner, SW_SHOW);
        frame
    }
}

fn browse_save_file(owner: HWND, filter: &str, def_ext: &str, default_name: &str) -> Option<PathBuf> {
    let filter_w: Vec<u16> = filter.encode_utf16().collect();
    let ext_w = to_wide(def_ext);
    let mut buf = vec![0u16; 1024];
    for (d, s) in buf.iter_mut().zip(default_name.encode_utf16()) {
        *d = s;
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter_w.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: PCWSTR(ext_w.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let ok = unsafe { GetSaveFileNameW(&mut ofn).as_bool() };
    if ok {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    } else {
        None
    }
}

fn browse_open_file(owner: HWND, filter: &str) -> Option<PathBuf> {
    let filter_w: Vec<u16> = filter.encode_utf16().collect();
    let mut buf = vec![0u16; 1024];
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter_w.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let ok = unsafe { GetOpenFileNameW(&mut ofn).as_bool() };
    if ok {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    } else {
        None
    }
}

fn write_file_checked(path: &Path, bytes: &[u8]) -> Result<(), FeatureWindowError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Pure-Rust PNG loader using workspace `png` crate for adding local images into Stitch Window.
pub fn load_png_to_rgba_frame(path: &Path) -> Result<RgbaFrame, FeatureWindowError> {
    let file = std::fs::File::open(path)?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| FeatureWindowError::Other(format!("PNG 解析信息失败: {e}")))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| FeatureWindowError::Other("PNG 缓冲区大小溢出".into()))?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| FeatureWindowError::Other(format!("PNG 解码帧失败: {e}")))?;
    let raw = &buf[..info.buffer_size()];
    let w = info.width;
    let h = info.height;
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for px in raw.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for px in raw.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        other => {
            return Err(FeatureWindowError::Other(format!(
                "不支持的 PNG 色彩格式 {other:?}"
            )));
        }
    };
    RgbaFrame::from_vec(w, h, w * 4, rgba)
        .ok_or_else(|| FeatureWindowError::Other("无效的 RGBA 图像尺寸".into()))
}

// ============================================================================
// 10. WinDeck Liquid Glass Direct2D 1.1 Async OCR & AI Translation Windows
// ============================================================================

mod glass_windows {
    use super::{
        OCR_WINDOW_LANGUAGES, OcrWindowState, TranslationWindowState, WM_APP_TTS_DONE,
        browse_save_file, copy_text_to_clipboard, spawn_background_tts, to_wide,
        write_file_checked,
    };
    use crate::clipboard::write_image_to_clipboard;
    use crate::settings_ui::translation_lang_label_zh;
    use crate::ui_contract::{
        FeatureWindowError, OcrAsyncSource, OcrWindowOutcome, ReleaseInfo, TranslateAsyncSource,
        TranslationWindowOutcome, UpdateCheckOutcome, UpdateDialogLaunch, UpdateDialogOutcome,
        UpdateDownloadEvent,
    };
    use core_types::command::{ExportFormat, ExportOptions};
    use core_types::config::{ClipboardImageFileMode, ProxyConfig, ReleaseChannel, ThemeMode};
    use core_types::ocr::{
        BarcodeFormat, BarcodeResult, OcrBackend, OcrBlock, OcrLayoutMode, OcrLine, OcrResult,
        OcrWord, PunctuationMode, SUPPORTED_TRANSLATION_LANGUAGES, TranslateBackend,
        TranslationMode, TranslationProviderConfig, TranslationRegion, TranslationRequest,
        TranslationResult, VerticalOrder,
    };
    use core_types::{AppConfig, RectF, RgbaFrame};
    use ocr_barcode::{
        ConfigurableTranslateBackend, OcrTextSpan, WinRtOcrEngine, detect_language,
        find_spans_in_utf16_range, format_ocr_with_spans, render_translated_image_overlay,
        scan_qr_fast,
    };
    use render_canvas::export_image_bytes;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{
        HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, WPARAM,
    };
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
        D2D_RECT_F, D2D_SIZE_U,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
        D2D1_BITMAP_PROPERTIES, D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND,
        D2D1_DEBUG_LEVEL_NONE, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
        D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_OPTIONS,
        D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
        D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINE_JOIN_ROUND,
        D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
        D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
        D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
        D2D1_STROKE_STYLE_PROPERTIES1, D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
        D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Bitmap, ID2D1Bitmap1,
        ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1HwndRenderTarget,
        ID2D1LinearGradientBrush, ID2D1RadialGradientBrush, ID2D1RenderTarget,
        ID2D1SolidColorBrush, ID2D1StrokeStyle,
    };
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
        D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
        ID3D11DeviceContext,
    };
    use windows::Win32::Graphics::DirectComposition::{
        DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_HIT_TEST_METRICS, DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_MEASURING_MODE_NATURAL,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
        DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
        DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
        DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
        IDWriteTextLayout,
    };
    use windows::Win32::Graphics::Dwm::{
        DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWCP_ROUND, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
        DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
        DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
        DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice,
        IDXGIFactory2, IDXGISurface, IDXGISwapChain1, IDXGISwapChain2,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, GetMonitorInfoW, HMONITOR, InvalidateRect, MONITOR_DEFAULTTONEAREST,
        MONITORINFO, MonitorFromPoint, MonitorFromRect, MonitorFromWindow, PAINTSTRUCT, ScreenToClient,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
        WICBitmapCacheOnLoad, WICBitmapLockRead, WICRect,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
        VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN,
        VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HCURSOR,
        HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
        HTTOPLEFT, HTTOPRIGHT, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_IBEAM,
        IDC_SIZEALL, IDC_SIZEWE, IsWindow, IsZoomed, KillTimer, LoadCursorW, MINMAXINFO, MSG,
        NCCALCSIZE_PARAMS, PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW,
        SM_CXSCREEN, SM_CYSCREEN, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursor,
        SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE,
        WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND,
        WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
        WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN,
        WS_EX_APPWINDOW, WS_EX_NOREDIRECTIONBITMAP, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
        WS_THICKFRAME,
    };
    use windows::core::{BOOL, Interface, PCWSTR};

    // Async worker -> UI window Win32 messages (matches UX_BENCHMARK_OCR_TRANSLATE.md contract)
    const WM_APP_OCR_READY: u32 = WM_APP + 40;
    const WM_APP_OCR_QR_READY: u32 = WM_APP + 41;
    const WM_APP_TR_OCR_READY: u32 = WM_APP + 42;
    const WM_APP_TR_CHUNK: u32 = WM_APP + 43;
    const WM_APP_TR_READY: u32 = WM_APP + 44;
    const WM_APP_UPD_CHECK_DONE: u32 = WM_APP + 50;
    const WM_APP_UPD_DL_EVENT: u32 = WM_APP + 51;

    const TIMER_SHIMMER_ID: usize = 811;
    const TIMER_CARET_ID: usize = 812;
    const TIMER_TOAST_ID: usize = 813;
    const TIMER_ANIM_ID: usize = 814;

    const SHELL_PAD: f32 = 10.0;
    const PANE_GAP: f32 = 10.0;
    const PANE_RX: f32 = 15.0;
    const TOPBAR_H: f32 = 46.0;
    const FOOTER_H: f32 = 52.0;

    macro_rules! g_pt {
        ($x:expr, $y:expr) => {{
            let mut _p = D2D1_ELLIPSE::default().point;
            _p.X = $x;
            _p.Y = $y;
            _p
        }};
    }

    // ------------------------------------------------------------------------
    // Shared WinDeck Geometry, Color & Theme Tokens
    // ------------------------------------------------------------------------

    #[derive(Debug, Clone, Copy, Default)]
    struct GRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    }

    impl GRect {
        const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
            Self { x, y, w, h }
        }
        #[inline]
        fn right(&self) -> f32 {
            self.x + self.w
        }
        #[inline]
        fn bottom(&self) -> f32 {
            self.y + self.h
        }
        #[inline]
        fn contains(&self, px: f32, py: f32) -> bool {
            px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
        }
        #[inline]
        fn inset(&self, dx: f32, dy: f32) -> Self {
            Self {
                x: self.x + dx,
                y: self.y + dy,
                w: (self.w - dx * 2.0).max(0.0),
                h: (self.h - dy * 2.0).max(0.0),
            }
        }
        #[inline]
        fn to_d2d(&self) -> D2D_RECT_F {
            D2D_RECT_F {
                left: self.x,
                top: self.y,
                right: self.right(),
                bottom: self.bottom(),
            }
        }
        #[inline]
        fn to_rounded(&self, r: f32) -> D2D1_ROUNDED_RECT {
            D2D1_ROUNDED_RECT {
                rect: self.to_d2d(),
                radiusX: r,
                radiusY: r,
            }
        }
    }

    // Keep preferred widths when possible. Share a narrow row between all its
    // actions, leaving text size and the hit targets' height unchanged.
    fn glass_row<const N: usize>(row: GRect, widths: [f32; N], gap: f32, align_right: bool) -> [GRect; N] {
        let gaps = gap * N.saturating_sub(1) as f32;
        let preferred = widths.iter().sum::<f32>();
        let scale = ((row.w - gaps) / preferred).clamp(0.0, 1.0);
        let mut x = if align_right { row.right() - preferred * scale - gaps } else { row.x };
        widths.map(|w| {
            let button = GRect::new(x, row.y, w * scale, row.h);
            x = button.right() + gap;
            button
        })
    }

    #[derive(Debug, Clone, Copy)]
    struct GColor {
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    }

    impl GColor {
        const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
            Self {
                r: r as f32 / 255.0,
                g: g as f32 / 255.0,
                b: b as f32 / 255.0,
                a,
            }
        }
        const fn rgb(r: u8, g: u8, b: u8) -> Self {
            Self::rgba(r, g, b, 1.0)
        }
        const fn with_alpha(self, a: f32) -> Self {
            Self { a, ..self }
        }
        fn lerp(self, o: Self, t: f32) -> Self {
            let t = t.clamp(0.0, 1.0);
            Self {
                r: self.r + (o.r - self.r) * t,
                g: self.g + (o.g - self.g) * t,
                b: self.b + (o.b - self.b) * t,
                a: self.a + (o.a - self.a) * t,
            }
        }
        const fn to_d2d(self) -> D2D1_COLOR_F {
            D2D1_COLOR_F {
                r: self.r,
                g: self.g,
                b: self.b,
                a: self.a,
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct GlowSpec {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        color: GColor,
    }

    #[derive(Debug, Clone, Copy)]
    struct GTheme {
        is_dark: bool,
        shell_base: [GColor; 3],
        shell_glows: [GlowSpec; 4],
        acrylic_base: GColor,
        acrylic_glows: [GlowSpec; 2],
        shell_rim: GColor,
        shell_top_hl: GColor,
        pane_left_top: GColor,
        pane_left_bot: GColor,
        pane_left_border: GColor,
        pane_main_bg: GColor,
        pane_main_border: GColor,
        pane_top_hl: GColor,
        card_bg: GColor,
        card_border: GColor,
        card_border_strong: GColor,
        surface_bg: GColor,
        panel_alt: GColor,
        hover_bg: GColor,
        shadow: GColor,
        text_ink: GColor,
        text_muted: GColor,
        text_subtle: GColor,
        accent: GColor,
        accent_soft: GColor,
        accent_glow: GColor,
        btn_pri_top: GColor,
        btn_pri_bot: GColor,
        status_ok: GColor,
        status_warn: GColor,
        status_danger: GColor,
        seg_bg: GColor,
        seg_active_bg: GColor,
        seg_active_hl: GColor,
        scroll_thumb: GColor,
        popover_bg: GColor,
        shimmer_base: GColor,
        shimmer_hi: GColor,
    }

    impl GTheme {
        fn resolve(is_dark: bool) -> Self {
            if !is_dark {
                return Self {
                    is_dark: false,
                    shell_base: [
                        GColor::rgb(0xDC, 0xE6, 0xF2),
                        GColor::rgb(0xE8, 0xEC, 0xF3),
                        GColor::rgb(0xEF, 0xEA, 0xE6),
                    ],
                    shell_glows: [
                        GlowSpec { cx: 0.12, cy: 0.14, rx: 0.68, ry: 0.58, color: GColor::rgba(168, 206, 245, 0.72) },
                        GlowSpec { cx: 0.88, cy: 0.18, rx: 0.56, ry: 0.52, color: GColor::rgba(212, 224, 248, 0.68) },
                        GlowSpec { cx: 0.80, cy: 0.88, rx: 0.62, ry: 0.54, color: GColor::rgba(246, 214, 198, 0.58) },
                        GlowSpec { cx: 0.16, cy: 0.86, rx: 0.58, ry: 0.58, color: GColor::rgba(188, 228, 222, 0.56) },
                    ],
                    acrylic_base: GColor::rgba(236, 241, 248, 0.62),
                    acrylic_glows: [
                        GlowSpec { cx: 0.12, cy: 0.14, rx: 0.65, ry: 0.55, color: GColor::rgba(176, 210, 248, 0.28) },
                        GlowSpec { cx: 0.82, cy: 0.88, rx: 0.60, ry: 0.52, color: GColor::rgba(244, 216, 200, 0.22) },
                    ],
                    shell_rim: GColor::rgba(15, 23, 42, 0.09),
                    shell_top_hl: GColor::rgba(255, 255, 255, 0.90),
                    pane_left_top: GColor::rgba(255, 255, 255, 0.72),
                    pane_left_bot: GColor::rgba(255, 255, 255, 0.56),
                    pane_left_border: GColor::rgba(255, 255, 255, 0.88),
                    pane_main_bg: GColor::rgba(247, 248, 251, 0.90),
                    pane_main_border: GColor::rgba(255, 255, 255, 0.88),
                    pane_top_hl: GColor::rgba(255, 255, 255, 0.96),
                    card_bg: GColor::rgba(255, 255, 255, 0.92),
                    card_border: GColor::rgba(15, 23, 42, 0.085),
                    card_border_strong: GColor::rgba(15, 23, 42, 0.16),
                    surface_bg: GColor::rgb(0xEF, 0xF2, 0xF7),
                    panel_alt: GColor::rgb(0xF3, 0xF5, 0xF9),
                    hover_bg: GColor::rgba(15, 23, 42, 0.055),
                    shadow: GColor::rgba(15, 23, 42, 0.08),
                    text_ink: GColor::rgb(0x1D, 0x1D, 0x1F),
                    text_muted: GColor::rgb(0x55, 0x58, 0x61),
                    text_subtle: GColor::rgb(0x7F, 0x83, 0x8E),
                    accent: GColor::rgb(0x00, 0x71, 0xE3),
                    accent_soft: GColor::rgba(0, 113, 227, 0.11),
                    accent_glow: GColor::rgba(0, 113, 227, 0.28),
                    btn_pri_top: GColor::rgb(0x1B, 0x88, 0xFF),
                    btn_pri_bot: GColor::rgb(0x00, 0x71, 0xE3),
                    status_ok: GColor::rgb(0x24, 0x8A, 0x3D),
                    status_warn: GColor::rgb(0xC4, 0x6A, 0x06),
                    status_danger: GColor::rgb(0xD1, 0x24, 0x2F),
                    seg_bg: GColor::rgba(118, 118, 128, 0.12),
                    seg_active_bg: GColor::rgb(0xFF, 0xFF, 0xFF),
                    seg_active_hl: GColor::rgba(255, 255, 255, 1.0),
                    scroll_thumb: GColor::rgba(100, 110, 130, 0.28),
                    popover_bg: GColor::rgba(248, 250, 253, 0.97),
                    shimmer_base: GColor::rgba(15, 23, 42, 0.06),
                    shimmer_hi: GColor::rgba(0, 113, 227, 0.14),
                };
            }
            Self {
                is_dark: true,
                shell_base: [
                    GColor::rgb(0x0D, 0x12, 0x1D),
                    GColor::rgb(0x0A, 0x0D, 0x15),
                    GColor::rgb(0x08, 0x0A, 0x10),
                ],
                shell_glows: [
                    GlowSpec { cx: 0.12, cy: 0.16, rx: 0.62, ry: 0.54, color: GColor::rgba(72, 128, 206, 0.36) },
                    GlowSpec { cx: 0.86, cy: 0.18, rx: 0.52, ry: 0.48, color: GColor::rgba(108, 118, 192, 0.25) },
                    GlowSpec { cx: 0.16, cy: 0.88, rx: 0.58, ry: 0.52, color: GColor::rgba(56, 138, 148, 0.24) },
                    GlowSpec { cx: 0.84, cy: 0.84, rx: 0.52, ry: 0.48, color: GColor::rgba(138, 102, 134, 0.16) },
                ],
                acrylic_base: GColor::rgba(13, 16, 24, 0.62),
                acrylic_glows: [
                    GlowSpec { cx: 0.12, cy: 0.16, rx: 0.62, ry: 0.54, color: GColor::rgba(72, 128, 206, 0.26) },
                    GlowSpec { cx: 0.16, cy: 0.88, rx: 0.58, ry: 0.52, color: GColor::rgba(56, 138, 148, 0.18) },
                ],
                shell_rim: GColor::rgba(255, 255, 255, 0.12),
                shell_top_hl: GColor::rgba(255, 255, 255, 0.22),
                pane_left_top: GColor::rgba(255, 255, 255, 0.088),
                pane_left_bot: GColor::rgba(255, 255, 255, 0.038),
                pane_left_border: GColor::rgba(255, 255, 255, 0.14),
                pane_main_bg: GColor::rgba(18, 20, 26, 0.82),
                pane_main_border: GColor::rgba(255, 255, 255, 0.12),
                pane_top_hl: GColor::rgba(255, 255, 255, 0.18),
                card_bg: GColor::rgba(28, 32, 42, 0.78),
                card_border: GColor::rgba(255, 255, 255, 0.095),
                card_border_strong: GColor::rgba(255, 255, 255, 0.19),
                surface_bg: GColor::rgb(0x12, 0x14, 0x1A),
                panel_alt: GColor::rgba(255, 255, 255, 0.055),
                hover_bg: GColor::rgba(255, 255, 255, 0.085),
                shadow: GColor::rgba(0, 0, 0, 0.40),
                text_ink: GColor::rgb(0xF5, 0xF5, 0xF7),
                text_muted: GColor::rgb(0xB0, 0xB3, 0xBE),
                text_subtle: GColor::rgb(0x78, 0x7C, 0x89),
                accent: GColor::rgb(0x38, 0x98, 0xFF),
                accent_soft: GColor::rgba(10, 132, 255, 0.19),
                accent_glow: GColor::rgba(10, 132, 255, 0.42),
                btn_pri_top: GColor::rgb(0x2E, 0x9B, 0xFF),
                btn_pri_bot: GColor::rgb(0x0A, 0x7A, 0xFF),
                status_ok: GColor::rgb(0x30, 0xD1, 0x58),
                status_warn: GColor::rgb(0xF5, 0xB9, 0x38),
                status_danger: GColor::rgb(0xFF, 0x56, 0x4E),
                seg_bg: GColor::rgba(255, 255, 255, 0.075),
                seg_active_bg: GColor::rgba(255, 255, 255, 0.18),
                seg_active_hl: GColor::rgba(255, 255, 255, 0.24),
                scroll_thumb: GColor::rgba(200, 206, 220, 0.22),
                popover_bg: GColor::rgba(22, 24, 31, 0.96),
                shimmer_base: GColor::rgba(255, 255, 255, 0.07),
                shimmer_hi: GColor::rgba(56, 152, 255, 0.22),
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum GPillVariant {
        PrimaryGlass,
        EmeraldGlass,
        Secondary,
        AccentSoft,
        OkSoft,
        ActiveChip,
        Ghost,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum GTone {
        Accent,
        Ok,
        Warn,
        Danger,
    }

    struct GlassToast {
        message: String,
        tone: GTone,
        expires_at: Instant,
    }

    fn detect_system_dark() -> bool {
        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let value = to_wide("AppsUseLightTheme");
        let mut data: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut data as *mut u32 as *mut c_void),
                Some(&mut size),
            )
            .is_ok()
        };
        if ok { data == 0 } else { true }
    }

    fn resolve_dark(mode: ThemeMode, override_dark: Option<bool>) -> bool {
        if let Some(d) = override_dark {
            return d;
        }
        match mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => detect_system_dark(),
        }
    }

    fn resolve_glass_ui_font(pref: &str) -> &str {
        let trimmed = pref.trim();
        if trimmed.is_empty() {
            "Segoe UI Variable Text"
        } else {
            trimmed
        }
    }

    #[inline]
    fn g_snap(v: f32, scale: f32) -> f32 {
        ((v * scale).floor() + 0.5) / scale
    }

    fn estimate_label_w(label: &str) -> f32 {
        let units: f32 = label
            .chars()
            .map(|c| if c.is_ascii() { 7.0 } else { 12.5 })
            .sum();
        (units + 22.0).max(46.0)
    }

    // ------------------------------------------------------------------------
    // DirectWrite Font Set & Reusable Brush Cache (Zero Per-Frame COM Churn)
    // ------------------------------------------------------------------------

    struct GlassFonts {
        ui_family: String,
        title: IDWriteTextFormat,
        subtitle: IDWriteTextFormat,
        body_med: IDWriteTextFormat,
        body_center: IDWriteTextFormat,
        small_med: IDWriteTextFormat,
        small_center: IDWriteTextFormat,
        pill_bold: IDWriteTextFormat,
        badge_center: IDWriteTextFormat,
    }

    impl GlassFonts {
        fn create(dwrite: &IDWriteFactory, font_pref: &str) -> Result<Self, FeatureWindowError> {
            let ui_fam = resolve_glass_ui_font(font_pref).to_string();
            let mk = |fam: &str,
                      size: f32,
                      weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
                      align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
                      para: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
                      wrap: bool|
             -> Result<IDWriteTextFormat, FeatureWindowError> {
                let fw = to_wide(fam);
                let lw = to_wide("zh-CN");
                unsafe {
                    let fmt = dwrite
                        .CreateTextFormat(
                            PCWSTR(fw.as_ptr()),
                            None,
                            weight,
                            DWRITE_FONT_STYLE_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            PCWSTR(lw.as_ptr()),
                        )
                        .map_err(|e| FeatureWindowError::Window(format!("CreateTextFormat: {e}")))?;
                    let _ = fmt.SetTextAlignment(align);
                    let _ = fmt.SetParagraphAlignment(para);
                    if wrap {
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                    } else {
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                        if let Ok(el) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
                            let trim = DWRITE_TRIMMING {
                                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                                delimiter: 0,
                                delimiterCount: 0,
                            };
                            let _ = fmt.SetTrimming(&trim, Some(&el));
                        }
                    }
                    Ok(fmt)
                }
            };
            Ok(Self {
                title: mk(&ui_fam, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                subtitle: mk(&ui_fam, 12.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                body_med: mk(&ui_fam, 12.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                body_center: mk(&ui_fam, 12.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                small_med: mk(&ui_fam, 12.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                small_center: mk(&ui_fam, 12.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                pill_bold: mk(&ui_fam, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                badge_center: mk(&ui_fam, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, false)?,
                ui_family: ui_fam,
            })
        }
    }

    unsafe fn make_lin_grad(
        rt: &ID2D1RenderTarget,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stops: &[(f32, GColor)],
    ) -> Option<ID2D1LinearGradientBrush> {
        let mut s = [D2D1_GRADIENT_STOP::default(); 4];
        let n = stops.len().min(4);
        for (i, &(pos, col)) in stops.iter().take(n).enumerate() {
            s[i] = D2D1_GRADIENT_STOP {
                position: pos,
                color: col.to_d2d(),
            };
        }
        unsafe {
            let coll = rt
                .CreateGradientStopCollection(&s[..n], D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: g_pt!(x0, y0),
                endPoint: g_pt!(x1, y1),
            };
            rt.CreateLinearGradientBrush(&props, None, &coll).ok()
        }
    }

    unsafe fn make_rad_glow(
        rt: &ID2D1RenderTarget,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        col: GColor,
    ) -> Option<ID2D1RadialGradientBrush> {
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: col.to_d2d() },
            D2D1_GRADIENT_STOP { position: 0.52, color: col.with_alpha(col.a * 0.35).to_d2d() },
            D2D1_GRADIENT_STOP { position: 1.0, color: col.with_alpha(0.0).to_d2d() },
        ];
        unsafe {
            let coll = rt
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: g_pt!(cx, cy),
                gradientOriginOffset: g_pt!(0.0, 0.0),
                radiusX: rx.max(1.0),
                radiusY: ry.max(1.0),
            };
            rt.CreateRadialGradientBrush(&props, None, &coll).ok()
        }
    }

    struct GlassBrushCache {
        scratch: ID2D1SolidColorBrush,
        round_stroke: Option<ID2D1StrokeStyle>,
        bg_key: Option<(bool, bool, u32, u32)>,
        shell_base_grad: Option<ID2D1LinearGradientBrush>,
        shell_glows: Vec<ID2D1RadialGradientBrush>,
        left_pane_grad: Option<ID2D1LinearGradientBrush>,
        btn_pri_grad: Option<ID2D1LinearGradientBrush>,
        btn_pri_hover_grad: Option<ID2D1LinearGradientBrush>,
        btn_emerald_grad: Option<ID2D1LinearGradientBrush>,
        btn_emerald_hover_grad: Option<ID2D1LinearGradientBrush>,
        badge_purple_grad: Option<ID2D1LinearGradientBrush>,
        badge_cyan_grad: Option<ID2D1LinearGradientBrush>,
        utf16_buf: Vec<u16>,
    }

    impl GlassBrushCache {
        unsafe fn create(rt: &ID2D1RenderTarget, factory: &ID2D1Factory1) -> Option<Self> {
            let white = GColor::rgb(255, 255, 255).to_d2d();
            let scratch = unsafe { rt.CreateSolidColorBrush(&white, None).ok()? };
            let sprops = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 2.0,
                transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
                ..Default::default()
            };
            let round_stroke = unsafe {
                factory
                    .CreateStrokeStyle(&sprops, None)
                    .ok()
                    .and_then(|s| s.cast::<ID2D1StrokeStyle>().ok())
            };
            let badge_purple_grad = unsafe {
                make_lin_grad(
                    rt,
                    0.0,
                    0.0,
                    0.0,
                    28.0,
                    &[(0.0, GColor::rgb(0xA7, 0x8B, 0xFA)), (1.0, GColor::rgb(0x6D, 0x5D, 0xFC))],
                )
            };
            let badge_cyan_grad = unsafe {
                make_lin_grad(
                    rt,
                    0.0,
                    0.0,
                    0.0,
                    28.0,
                    &[(0.0, GColor::rgb(0x38, 0xBD, 0xF8)), (1.0, GColor::rgb(0x00, 0x71, 0xE3))],
                )
            };
            Some(Self {
                scratch,
                round_stroke,
                bg_key: None,
                shell_base_grad: None,
                shell_glows: Vec::new(),
                left_pane_grad: None,
                btn_pri_grad: None,
                btn_pri_hover_grad: None,
                btn_emerald_grad: None,
                btn_emerald_hover_grad: None,
                badge_purple_grad,
                badge_cyan_grad,
                utf16_buf: Vec::with_capacity(256),
            })
        }

        fn invalidate(&mut self) {
            self.bg_key = None;
        }

        #[inline]
        unsafe fn brush(&self, c: GColor) -> &ID2D1SolidColorBrush {
            unsafe {
                self.scratch.SetColor(&c.to_d2d());
            }
            &self.scratch
        }

        unsafe fn ensure_bg(
            &mut self,
            rt: &ID2D1RenderTarget,
            theme: &GTheme,
            win_w: f32,
            win_h: f32,
            use_acrylic: bool,
        ) {
            let key = (theme.is_dark, use_acrylic, win_w.round().max(1.0) as u32, win_h.round().max(1.0) as u32);
            if self.bg_key == Some(key) {
                return;
            }
            self.bg_key = Some(key);
            self.shell_glows.clear();
            unsafe {
                if use_acrylic {
                    self.shell_base_grad = None;
                    for g in &theme.acrylic_glows {
                        if let Some(rb) = make_rad_glow(rt, win_w * g.cx, win_h * g.cy, win_w * g.rx, win_h * g.ry, g.color) {
                            self.shell_glows.push(rb);
                        }
                    }
                } else {
                    self.shell_base_grad = make_lin_grad(
                        rt,
                        win_w * 0.22,
                        0.0,
                        win_w * 0.80,
                        win_h,
                        &[
                            (0.0, theme.shell_base[0]),
                            (0.54, theme.shell_base[1]),
                            (1.0, theme.shell_base[2]),
                        ],
                    );
                    for g in &theme.shell_glows {
                        if let Some(rb) = make_rad_glow(rt, win_w * g.cx, win_h * g.cy, win_w * g.rx, win_h * g.ry, g.color) {
                            self.shell_glows.push(rb);
                        }
                    }
                }
                self.left_pane_grad = make_lin_grad(
                    rt,
                    0.0,
                    0.0,
                    0.0,
                    win_h.max(100.0),
                    &[(0.0, theme.pane_left_top), (1.0, theme.pane_left_bot)],
                );
                self.btn_pri_grad = make_lin_grad(
                    rt,
                    0.0,
                    0.0,
                    0.0,
                    32.0,
                    &[(0.0, theme.btn_pri_top), (1.0, theme.btn_pri_bot)],
                );
                self.btn_pri_hover_grad = make_lin_grad(
                    rt,
                    0.0,
                    0.0,
                    0.0,
                    32.0,
                    &[
                        (0.0, theme.btn_pri_top.lerp(GColor::rgb(255, 255, 255), 0.12)),
                        (1.0, theme.btn_pri_bot.lerp(GColor::rgb(255, 255, 255), 0.08)),
                    ],
                );
                self.btn_emerald_grad = make_lin_grad(
                    rt,
                    0.0,
                    0.0,
                    140.0,
                    32.0,
                    &[
                        (0.0, GColor::rgb(0x22, 0xC5, 0x5E)),
                        (1.0, GColor::rgb(0x0E, 0xA5, 0xE9)),
                    ],
                );
                self.btn_emerald_hover_grad = make_lin_grad(
                    rt,
                    0.0,
                    0.0,
                    140.0,
                    32.0,
                    &[
                        (0.0, GColor::rgb(0x34, 0xD3, 0x99)),
                        (1.0, GColor::rgb(0x38, 0xBD, 0xF8)),
                    ],
                );
            }
        }

        unsafe fn draw_text(
            &mut self,
            rt: &ID2D1RenderTarget,
            text: &str,
            fmt: &IDWriteTextFormat,
            rect: GRect,
            color: GColor,
        ) {
            if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
                return;
            }
            self.utf16_buf.clear();
            self.utf16_buf.extend(text.encode_utf16());
            let dr = rect.to_d2d();
            unsafe {
                self.scratch.SetColor(&color.to_d2d());
                rt.DrawText(
                    &self.utf16_buf,
                    fmt,
                    &dr,
                    &self.scratch,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // GPU Direct2D Bitmap Upload (Uploaded ONCE, ZERO StretchDIBits / to_bgra per paint!)
    // ------------------------------------------------------------------------

    fn rgba_to_premul_bgra(frame: &RgbaFrame) -> Vec<u8> {
        let w = frame.width as usize;
        let h = frame.height as usize;
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let srow = y * frame.stride as usize;
            let drow = y * w * 4;
            for x in 0..w {
                let s = srow + x * 4;
                let d = drow + x * 4;
                let r = frame.data[s];
                let g = frame.data[s + 1];
                let b = frame.data[s + 2];
                let a = frame.data[s + 3];
                if a == 255 {
                    out[d] = b;
                    out[d + 1] = g;
                    out[d + 2] = r;
                    out[d + 3] = 255;
                } else if a > 0 {
                    let af = a as u16;
                    out[d] = ((b as u16 * af + 127) / 255) as u8;
                    out[d + 1] = ((g as u16 * af + 127) / 255) as u8;
                    out[d + 2] = ((r as u16 * af + 127) / 255) as u8;
                    out[d + 3] = a;
                }
            }
        }
        out
    }

    unsafe fn upload_rgba_bitmap(rt: &ID2D1RenderTarget, frame: &RgbaFrame) -> Option<ID2D1Bitmap> {
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        let premul = rgba_to_premul_bgra(frame);
        let size = D2D_SIZE_U {
            width: frame.width,
            height: frame.height,
        };
        if let Ok(d2d_ctx) = rt.cast::<ID2D1DeviceContext>() {
            let props1 = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            if let Ok(bmp1) = unsafe {
                d2d_ctx.CreateBitmap(size, Some(premul.as_ptr().cast()), frame.width * 4, &props1)
            } && let Ok(bmp) = bmp1.cast::<ID2D1Bitmap>()
            {
                return Some(bmp);
            }
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            rt.CreateBitmap(size, Some(premul.as_ptr().cast()), frame.width * 4, &props)
                .ok()
        }
    }

    // ------------------------------------------------------------------------
    // Direct3D 11 + Direct2D 1.1 + DirectComposition Renderer (Strict COM Drop Order!)
    // ------------------------------------------------------------------------

    enum GlassBackend {
        DComp {
            target_bitmap: Option<ID2D1Bitmap1>,
            d2d_context: ID2D1DeviceContext,
            _visual: IDCompositionVisual,
            _target: IDCompositionTarget,
            swapchain: IDXGISwapChain1,
            swapchain_flags: DXGI_SWAP_CHAIN_FLAG,
            dcomp_device: IDCompositionDevice,
            _d2d_device: ID2D1Device,
            _dxgi_device: IDXGIDevice,
            _d3d11_context: ID3D11DeviceContext,
            _d3d11_device: ID3D11Device,
        },
        HwndFallback {
            rt: ID2D1HwndRenderTarget,
        },
    }

    /// Child-before-parent field ordering guarantees EVERY bitmap/brush/layout drops BEFORE
    /// `ID2D1DeviceContext::SetTarget(None)` and BEFORE `DestroyWindow`/`CoUninitialize`!
    struct GlassRenderer {
        bitmaps: Vec<Option<ID2D1Bitmap>>,
        cache: Option<GlassBrushCache>,
        fonts: GlassFonts,
        backend: GlassBackend,
        dwrite_factory: IDWriteFactory,
        d2d1_factory: ID2D1Factory1,
        dpi: f32,
    }

    impl Drop for GlassRenderer {
        fn drop(&mut self) {
            self.bitmaps.clear();
            self.cache = None;
            if let GlassBackend::DComp { d2d_context, .. } = &self.backend {
                unsafe {
                    d2d_context.SetTarget(None);
                }
            }
        }
    }

    impl GlassRenderer {
        fn create_factories(
            font_pref: &str,
        ) -> Result<(ID2D1Factory1, IDWriteFactory, GlassFonts), FeatureWindowError> {
            let opts = D2D1_FACTORY_OPTIONS {
                debugLevel: D2D1_DEBUG_LEVEL_NONE,
            };
            let d2d1_factory: ID2D1Factory1 = unsafe {
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&opts))
            }
            .map_err(|e| FeatureWindowError::Window(format!("D2D1CreateFactory: {e}")))?;
            let dwrite_factory: IDWriteFactory =
                unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                    .map_err(|e| FeatureWindowError::Window(format!("DWriteCreateFactory: {e}")))?;
            let fonts = GlassFonts::create(&dwrite_factory, font_pref)?;
            Ok((d2d1_factory, dwrite_factory, fonts))
        }

        fn create_dcomp(
            hwnd: HWND,
            w: u32,
            h: u32,
            dpi: f32,
            font_pref: &str,
            bitmap_slots: usize,
        ) -> Result<Self, FeatureWindowError> {
            let (d2d1_factory, dwrite_factory, fonts) = Self::create_factories(font_pref)?;
            let levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut dev: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            let mut hr = unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
            };
            if hr.is_err() {
                hr = unsafe {
                    D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_WARP,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut dev),
                        None,
                        Some(&mut ctx),
                    )
                };
            }
            hr.map_err(|e| FeatureWindowError::Window(format!("D3D11CreateDevice: {e}")))?;
            let d3d11_device = dev.ok_or_else(|| FeatureWindowError::Window("null d3d11".into()))?;
            let d3d11_context = ctx.ok_or_else(|| FeatureWindowError::Window("null d3d11 ctx".into()))?;
            let dxgi_device: IDXGIDevice = d3d11_device
                .cast()
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let d2d_device = unsafe { d2d1_factory.CreateDevice(&dxgi_device) }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let d2d_context = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device) }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let adapter = unsafe { dxgi_device.GetAdapter() }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent() }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.max(1),
                Height: h.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };
            let (swapchain, swapchain_flags) = match unsafe {
                dxgi_factory.CreateSwapChainForComposition(&d3d11_device, &desc, None)
            } {
                Ok(sc) => {
                    if let Ok(sc2) = sc.cast::<IDXGISwapChain2>() {
                        unsafe {
                            let _ = sc2.SetMaximumFrameLatency(1);
                        }
                    }
                    (sc, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT)
                }
                Err(_) => {
                    let fallback = DXGI_SWAP_CHAIN_DESC1 {
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                        Flags: 0,
                        ..desc
                    };
                    let sc = unsafe {
                        dxgi_factory.CreateSwapChainForComposition(&d3d11_device, &fallback, None)
                    }
                    .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
                    (sc, DXGI_SWAP_CHAIN_FLAG(0))
                }
            };
            let back: IDXGISurface = unsafe { swapchain.GetBuffer(0) }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let target_bitmap = unsafe {
                d2d_context.CreateBitmapFromDxgiSurface(&back, Some(&bmp_props))
            }
            .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            unsafe {
                d2d_context.SetTarget(&target_bitmap);
                d2d_context.SetDpi(dpi, dpi);
            }
            let target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true) }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            let visual = unsafe { dcomp_device.CreateVisual() }
                .map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            unsafe {
                visual.SetContent(&swapchain).map_err(|e| FeatureWindowError::Window(e.to_string()))?;
                target.SetRoot(&visual).map_err(|e| FeatureWindowError::Window(e.to_string()))?;
                dcomp_device.Commit().map_err(|e| FeatureWindowError::Window(e.to_string()))?;
            }
            let cache = d2d_context
                .cast::<ID2D1RenderTarget>()
                .ok()
                .and_then(|rt| unsafe { GlassBrushCache::create(&rt, &d2d1_factory) });
            Ok(Self {
                bitmaps: vec![None; bitmap_slots],
                cache,
                fonts,
                backend: GlassBackend::DComp {
                    target_bitmap: Some(target_bitmap),
                    d2d_context,
                    _visual: visual,
                    _target: target,
                    swapchain,
                    swapchain_flags,
                    dcomp_device,
                    _d2d_device: d2d_device,
                    _dxgi_device: dxgi_device,
                    _d3d11_context: d3d11_context,
                    _d3d11_device: d3d11_device,
                },
                dwrite_factory,
                d2d1_factory,
                dpi,
            })
        }

        fn create_hwnd_fallback(
            hwnd: HWND,
            w: u32,
            h: u32,
            dpi: f32,
            font_pref: &str,
            bitmap_slots: usize,
        ) -> Result<Self, FeatureWindowError> {
            let (d2d1_factory, dwrite_factory, fonts) = Self::create_factories(font_pref)?;
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: w.max(1),
                    height: h.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = unsafe { d2d1_factory.CreateHwndRenderTarget(&rt_props, &hwnd_props) }
                .map_err(|e| FeatureWindowError::Window(format!("CreateHwndRenderTarget: {e}")))?;
            let cache = rt
                .cast::<ID2D1RenderTarget>()
                .ok()
                .and_then(|b| unsafe { GlassBrushCache::create(&b, &d2d1_factory) });
            Ok(Self {
                bitmaps: vec![None; bitmap_slots],
                cache,
                fonts,
                backend: GlassBackend::HwndFallback { rt },
                dwrite_factory,
                d2d1_factory,
                dpi,
            })
        }

        fn render_target(&self) -> Option<ID2D1RenderTarget> {
            match &self.backend {
                GlassBackend::DComp { d2d_context, .. } => d2d_context.cast().ok(),
                GlassBackend::HwndFallback { rt } => rt.cast().ok(),
            }
        }

        fn upload_slot(&mut self, slot: usize, frame: &RgbaFrame) {
            if slot >= self.bitmaps.len() {
                self.bitmaps.resize(slot + 1, None);
            }
            self.bitmaps[slot] = self
                .render_target()
                .and_then(|rt| unsafe { upload_rgba_bitmap(&rt, frame) });
        }

        fn resize(&mut self, w_px: u32, h_px: u32, dpi: f32) {
            self.dpi = dpi.max(96.0);
            if let Some(ref mut c) = self.cache {
                c.invalidate();
            }
            let w = w_px.max(1);
            let h = h_px.max(1);
            match &mut self.backend {
                GlassBackend::DComp {
                    target_bitmap,
                    d2d_context,
                    swapchain,
                    swapchain_flags,
                    dcomp_device,
                    ..
                } => unsafe {
                    d2d_context.SetTarget(None);
                    *target_bitmap = None;
                    let _ = swapchain.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, *swapchain_flags);
                    if let Ok(back) = swapchain.GetBuffer::<IDXGISurface>(0) {
                        let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            dpiX: self.dpi,
                            dpiY: self.dpi,
                            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                            colorContext: std::mem::ManuallyDrop::new(None),
                        };
                        if let Ok(nb) = d2d_context.CreateBitmapFromDxgiSurface(&back, Some(&bmp_props)) {
                            d2d_context.SetTarget(&nb);
                            d2d_context.SetDpi(self.dpi, self.dpi);
                            *target_bitmap = Some(nb);
                            let _ = dcomp_device.Commit();
                        }
                    }
                },
                GlassBackend::HwndFallback { rt } => unsafe {
                    let _ = rt.Resize(&D2D_SIZE_U { width: w, height: h });
                    rt.SetDpi(self.dpi, self.dpi);
                },
            }
        }

        fn present(&self) {
            if let GlassBackend::DComp { swapchain, .. } = &self.backend {
                unsafe {
                    let _ = swapchain.Present(0, DXGI_PRESENT(0));
                }
            }
        }
    }

    fn apply_glass_dwm_chrome(hwnd: HWND, is_dark: bool, enable_acrylic: bool) -> bool {
        unsafe {
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const c_void,
                std::mem::size_of_val(&corner) as u32,
            );
            let dark_val = BOOL::from(is_dark);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const _ as *const c_void,
                std::mem::size_of_val(&dark_val) as u32,
            );
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            let backdrop = if enable_acrylic {
                DWMSBT_TRANSIENTWINDOW
            } else {
                DWMSBT_NONE
            };
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const _ as *const c_void,
                std::mem::size_of_val(&backdrop) as u32,
            )
            .is_ok()
        }
    }

    unsafe fn glass_work_area(monitor: HMONITOR) -> RECT {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                info.rcWork
            } else {
                RECT {
                    right: GetSystemMetrics(SM_CXSCREEN).max(1),
                    bottom: GetSystemMetrics(SM_CYSCREEN).max(1),
                    ..Default::default()
                }
            }
        }
    }

    // All positions here are signed virtual-desktop pixels. Only client layout uses DIPs.
    fn fit_glass_rect(work: RECT, width: i32, height: i32, origin: Option<POINT>) -> RECT {
        let w = width.clamp(1, (work.right - work.left).max(1));
        let h = height.clamp(1, (work.bottom - work.top).max(1));
        let dx = (work.right - work.left - w).max(0);
        let dy = (work.bottom - work.top - h).max(0);
        let left = origin.map_or(work.left + dx / 2, |p| p.x.clamp(work.left, work.left + dx));
        let top = origin.map_or(work.top + dy / 2, |p| p.y.clamp(work.top, work.top + dy));
        RECT { left, top, right: left + w, bottom: top + h }
    }

    unsafe fn glass_min_track(hwnd: HWND, min_w: f32, min_h: f32) -> POINT {
        unsafe {
            let work = glass_work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            POINT {
                x: ((min_w * scale).round() as i32).min(work.right - work.left),
                y: ((min_h * scale).round() as i32).min(work.bottom - work.top),
            }
        }
    }

    // SetWindowPos can dispatch WM_SIZE synchronously. Never hold a live state borrow here.
    unsafe fn apply_glass_dpi_rect(hwnd: HWND, suggested: &RECT) {
        unsafe {
            let work = glass_work_area(MonitorFromRect(suggested, MONITOR_DEFAULTTONEAREST));
            let rect = if IsZoomed(hwnd).as_bool() {
                work
            } else {
                fit_glass_rect(
                    work,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    Some(POINT { x: suggested.left, y: suggested.top }),
                )
            };
            let _ = SetWindowPos(
                hwnd, None, rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    unsafe fn query_hwnd_metrics(hwnd: HWND) -> (f32, u32, u32, f32, f32) {
        unsafe {
            let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let cw_px = (cr.right - cr.left).max(1) as u32;
            let ch_px = (cr.bottom - cr.top).max(1) as u32;
            (dpi, cw_px, ch_px, cw_px as f32 * 96.0 / dpi, ch_px as f32 * 96.0 / dpi)
        }
    }

    unsafe fn create_frameless_glass_window(
        class_name: &str,
        title: &str,
        wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        default_w_dip: f32,
        default_h_dip: f32,
        font_pref: &str,
        bitmap_slots: usize,
    ) -> Result<(HWND, GlassRenderer, bool, f32, f32, f32), FeatureWindowError> {
        let cls_w = to_wide(class_name);
        let title_w = to_wide(title);
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(PCWSTR::null())
                .map_err(|e| FeatureWindowError::Window(format!("GetModuleHandleW: {e}")))?
                .into();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(cls_w.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let work = glass_work_area(MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST));
            let placement = |scale: f32| {
                fit_glass_rect(
                    work,
                    (default_w_dip * scale).round() as i32,
                    (default_h_dip * scale).round() as i32,
                    None,
                )
            };
            // Create hidden on the destination monitor, then use its actual per-window DPI
            // before allocating either render target or showing the window.
            let initial = placement(1.0);
            let mk_hwnd = |ex: WINDOW_EX_STYLE| {
                let hwnd = CreateWindowExW(
                    ex,
                    PCWSTR(cls_w.as_ptr()),
                    PCWSTR(title_w.as_ptr()),
                    WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN,
                    initial.left,
                    initial.top,
                    initial.right - initial.left,
                    initial.bottom - initial.top,
                    None,
                    None,
                    Some(hinst),
                    None,
                )
                .map_err(|e| FeatureWindowError::Window(format!("CreateWindowExW: {e}")))?;
                let rect = placement(GetDpiForWindow(hwnd).max(96) as f32 / 96.0);
                if rect != initial {
                    let _ = SetWindowPos(
                        hwnd, None, rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                Ok(hwnd)
            };

            let dcomp = mk_hwnd(WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP).and_then(|hwnd| {
                let (dpi, cw_px, ch_px, cw_dip, ch_dip) = query_hwnd_metrics(hwnd);
                match GlassRenderer::create_dcomp(hwnd, cw_px, ch_px, dpi, font_pref, bitmap_slots) {
                    Ok(r) => Ok((hwnd, r, true, dpi, cw_dip, ch_dip)),
                    Err(e) => {
                        let _ = DestroyWindow(hwnd);
                        Err(e)
                    }
                }
            });
            match dcomp {
                Ok(ok) => Ok(ok),
                Err(_) => {
                    let fb_hwnd = mk_hwnd(WS_EX_APPWINDOW)?;
                    let (dpi, cw_px, ch_px, cw_dip, ch_dip) = query_hwnd_metrics(fb_hwnd);
                    match GlassRenderer::create_hwnd_fallback(
                        fb_hwnd,
                        cw_px,
                        ch_px,
                        dpi,
                        font_pref,
                        bitmap_slots,
                    ) {
                        Ok(r) => Ok((fb_hwnd, r, false, dpi, cw_dip, ch_dip)),
                        Err(e) => {
                            let _ = DestroyWindow(fb_hwnd);
                            Err(e)
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Shared WinDeck Glass Drawing Primitives
    // ------------------------------------------------------------------------

    unsafe fn draw_g_specular_top(
        rt: &ID2D1RenderTarget,
        cache: &GlassBrushCache,
        rect: GRect,
        rx: f32,
        color: GColor,
        scale: f32,
    ) {
        if rect.w <= rx * 2.0 + 2.0 {
            return;
        }
        unsafe {
            let y = g_snap(rect.y + 0.75, scale);
            rt.DrawLine(
                g_pt!(rect.x + rx.min(rect.w * 0.4), y),
                g_pt!(rect.right() - rx.min(rect.w * 0.4), y),
                cache.brush(color),
                1.0,
                None,
            );
        }
    }

    unsafe fn draw_g_shadow(
        rt: &ID2D1RenderTarget,
        cache: &GlassBrushCache,
        rect: GRect,
        rx: f32,
        dy: f32,
        spread: f32,
        color: GColor,
    ) {
        unsafe {
            let outer = GRect::new(
                rect.x - spread,
                rect.y + dy - spread * 0.25,
                rect.w + spread * 2.0,
                rect.h + spread * 1.3,
            );
            rt.FillRoundedRectangle(
                &outer.to_rounded(rx + spread),
                cache.brush(color.with_alpha(color.a * 0.35)),
            );
            let inner = GRect::new(
                rect.x - spread * 0.3,
                rect.y + dy * 0.6,
                rect.w + spread * 0.6,
                rect.h + spread * 0.45,
            );
            rt.FillRoundedRectangle(
                &inner.to_rounded(rx + spread * 0.3),
                cache.brush(color.with_alpha(color.a * 0.55)),
            );
        }
    }

    unsafe fn draw_glass_shell_bg(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        theme: &GTheme,
        win_w: f32,
        win_h: f32,
        scale: f32,
        use_acrylic: bool,
    ) {
        unsafe {
            cache.ensure_bg(rt, theme, win_w, win_h, use_acrylic);
            let full = GRect::new(0.0, 0.0, win_w, win_h);
            if use_acrylic {
                rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
                rt.FillRectangle(&full.to_d2d(), cache.brush(theme.acrylic_base));
            } else if let Some(ref bg) = cache.shell_base_grad {
                rt.FillRectangle(&full.to_d2d(), bg);
            }
            for rb in &cache.shell_glows {
                rt.FillRectangle(&full.to_d2d(), rb);
            }
            rt.DrawRectangle(&full.inset(0.5, 0.5).to_d2d(), cache.brush(theme.shell_rim), 1.0, None);
            draw_g_specular_top(rt, cache, full, 2.0, theme.shell_top_hl, scale);
        }
    }

    unsafe fn draw_glass_pane(
        rt: &ID2D1RenderTarget,
        cache: &GlassBrushCache,
        theme: &GTheme,
        rect: GRect,
        translucent_left: bool,
        scale: f32,
    ) {
        unsafe {
            draw_g_shadow(rt, cache, rect, PANE_RX, 4.0, 3.0, theme.shadow.with_alpha(theme.shadow.a * 0.72));
            if translucent_left {
                if let Some(ref lg) = cache.left_pane_grad {
                    lg.SetStartPoint(g_pt!(rect.x, rect.y));
                    lg.SetEndPoint(g_pt!(rect.x, rect.bottom()));
                    rt.FillRoundedRectangle(&rect.to_rounded(PANE_RX), lg);
                } else {
                    rt.FillRoundedRectangle(&rect.to_rounded(PANE_RX), cache.brush(theme.pane_main_bg));
                }
                rt.DrawRoundedRectangle(
                    &rect.inset(0.5, 0.5).to_rounded(PANE_RX - 0.5),
                    cache.brush(theme.pane_left_border),
                    1.0,
                    None,
                );
            } else {
                rt.FillRoundedRectangle(&rect.to_rounded(PANE_RX), cache.brush(theme.pane_main_bg));
                rt.DrawRoundedRectangle(
                    &rect.inset(0.5, 0.5).to_rounded(PANE_RX - 0.5),
                    cache.brush(theme.pane_main_border),
                    1.0,
                    None,
                );
            }
            draw_g_specular_top(rt, cache, rect, PANE_RX, theme.pane_top_hl, scale);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_g_pill_btn(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        fonts: &GlassFonts,
        theme: &GTheme,
        rect: GRect,
        label: &str,
        variant: GPillVariant,
        hovered: bool,
        pressed: bool,
        pill: bool,
        scale: f32,
    ) {
        let r = if pressed { rect.inset(0.5, 0.5) } else { rect };
        let rx = if pill { r.h * 0.5 } else { 8.0 };
        unsafe {
            match variant {
                GPillVariant::PrimaryGlass => {
                    draw_g_shadow(rt, cache, r, rx, 2.5, 2.0, theme.accent_glow);
                    let grad = if hovered {
                        cache.btn_pri_hover_grad.as_ref()
                    } else {
                        cache.btn_pri_grad.as_ref()
                    };
                    if let Some(gb) = grad {
                        gb.SetStartPoint(g_pt!(r.x, r.y));
                        gb.SetEndPoint(g_pt!(r.x, r.bottom()));
                        rt.FillRoundedRectangle(&r.to_rounded(rx), gb);
                    }
                    draw_g_specular_top(rt, cache, r, rx.min(10.0), GColor::rgba(255, 255, 255, 0.36), scale);
                    cache.draw_text(rt, label, &fonts.body_center, r, GColor::rgb(255, 255, 255));
                }
                GPillVariant::EmeraldGlass => {
                    draw_g_shadow(
                        rt,
                        cache,
                        r,
                        rx,
                        2.5,
                        2.2,
                        GColor::rgba(0x22, 0xC5, 0x5E, if theme.is_dark { 0.42 } else { 0.28 }),
                    );
                    let grad = if hovered {
                        cache.btn_emerald_hover_grad.as_ref()
                    } else {
                        cache.btn_emerald_grad.as_ref()
                    };
                    if let Some(gb) = grad {
                        gb.SetStartPoint(g_pt!(r.x, r.y));
                        gb.SetEndPoint(g_pt!(r.right(), r.bottom()));
                        rt.FillRoundedRectangle(&r.to_rounded(rx), gb);
                    }
                    draw_g_specular_top(rt, cache, r, rx.min(10.0), GColor::rgba(255, 255, 255, 0.40), scale);
                    cache.draw_text(rt, label, &fonts.body_center, r, GColor::rgb(255, 255, 255));
                }
                GPillVariant::Secondary => {
                    let bg = if hovered { theme.card_bg } else { theme.panel_alt };
                    let bd = if hovered { theme.card_border_strong } else { theme.card_border };
                    rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(bg));
                    rt.DrawRoundedRectangle(&r.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), cache.brush(bd), 1.0, None);
                    cache.draw_text(rt, label, &fonts.small_center, r, if hovered { theme.text_ink } else { theme.text_muted });
                }
                GPillVariant::AccentSoft => {
                    let bg = if hovered {
                        theme.accent_soft.with_alpha((theme.accent_soft.a * 1.45).min(0.42))
                    } else {
                        theme.accent_soft
                    };
                    rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(bg));
                    rt.DrawRoundedRectangle(&r.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), cache.brush(theme.accent.with_alpha(0.45)), 1.0, None);
                    cache.draw_text(rt, label, &fonts.small_center, r, theme.accent);
                }
                GPillVariant::OkSoft => {
                    let bg = theme.status_ok.with_alpha(if hovered { 0.24 } else { 0.15 });
                    rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(bg));
                    rt.DrawRoundedRectangle(&r.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), cache.brush(theme.status_ok.with_alpha(0.48)), 1.0, None);
                    cache.draw_text(rt, label, &fonts.small_center, r, theme.status_ok);
                }
                GPillVariant::ActiveChip => {
                    rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(theme.accent_soft));
                    rt.DrawRoundedRectangle(&r.inset(0.5, 0.5).to_rounded((rx - 0.5).max(1.0)), cache.brush(theme.accent.with_alpha(0.65)), 1.0, None);
                    cache.draw_text(rt, label, &fonts.small_center, r, theme.accent);
                }
                GPillVariant::Ghost => {
                    if hovered {
                        rt.FillRoundedRectangle(&r.to_rounded(rx), cache.brush(theme.hover_bg));
                    }
                    cache.draw_text(rt, label, &fonts.small_center, r, if hovered { theme.text_ink } else { theme.text_muted });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_g_segmented(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        fonts: &GlassFonts,
        theme: &GTheme,
        track: GRect,
        labels: &[&str],
        selected: usize,
        hovered_idx: Option<usize>,
        scale: f32,
    ) {
        if labels.is_empty() {
            return;
        }
        unsafe {
            rt.FillRoundedRectangle(&track.to_rounded(9.0), cache.brush(theme.seg_bg));
            rt.DrawRoundedRectangle(&track.inset(0.5, 0.5).to_rounded(8.5), cache.brush(theme.card_border), 0.85, None);
            let seg_w = (track.w - 4.0) / labels.len() as f32;
            for (i, lbl) in labels.iter().enumerate() {
                let sr = GRect::new(track.x + 2.0 + i as f32 * seg_w, track.y + 2.0, seg_w, track.h - 4.0);
                let is_sel = i == selected;
                let is_hov = hovered_idx == Some(i);
                if is_sel {
                    draw_g_shadow(rt, cache, sr, 7.0, 1.5, 1.0, theme.shadow.with_alpha(theme.shadow.a * 0.65));
                    rt.FillRoundedRectangle(&sr.to_rounded(7.0), cache.brush(theme.seg_active_bg));
                    draw_g_specular_top(rt, cache, sr, 6.0, theme.seg_active_hl, scale);
                } else if is_hov {
                    rt.FillRoundedRectangle(&sr.to_rounded(7.0), cache.brush(theme.hover_bg));
                }
                cache.draw_text(
                    rt,
                    lbl,
                    &fonts.small_center,
                    sr,
                    if is_sel || is_hov { theme.text_ink } else { theme.text_subtle },
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_g_caption_buttons(
        rt: &ID2D1RenderTarget,
        cache: &GlassBrushCache,
        theme: &GTheme,
        r_min: GRect,
        r_max: GRect,
        r_close: GRect,
        hovered_kind: Option<u8>,
        is_maximized: bool,
        scale: f32,
    ) {
        let white = GColor::rgb(255, 255, 255);
        let st = cache.round_stroke.as_ref();
        unsafe {
            let vdiv_x = g_snap(r_min.x - 8.0, scale);
            rt.DrawLine(
                g_pt!(vdiv_x, r_min.y + 6.0),
                g_pt!(vdiv_x, r_min.bottom() - 6.0),
                cache.brush(theme.card_border),
                1.0,
                None,
            );
            for (rect, kind) in [(r_min, 0u8), (r_max, 1u8), (r_close, 2u8)] {
                let hov = hovered_kind == Some(kind);
                if hov {
                    let bg = if kind == 2 {
                        GColor::rgb(0xE8, 0x11, 0x23)
                    } else {
                        theme.hover_bg
                    };
                    rt.FillRoundedRectangle(&rect.to_rounded(7.0), cache.brush(bg));
                }
                let gcol = if hov && kind == 2 {
                    white
                } else if hov {
                    theme.text_ink
                } else {
                    theme.text_muted
                };
                let b = cache.brush(gcol);
                let cx = rect.x + rect.w * 0.5;
                let cy = rect.y + rect.h * 0.5;
                match kind {
                    0 => {
                        let y = g_snap(cy, scale);
                        rt.DrawLine(g_pt!(cx - 5.0, y), g_pt!(cx + 5.0, y), b, 1.25, st);
                    }
                    1 => {
                        if is_maximized {
                            let r1 = GRect::new(cx - 4.5, cy - 3.0, 7.5, 7.5);
                            rt.DrawRoundedRectangle(&r1.to_rounded(1.5), b, 1.2, None);
                            rt.DrawLine(g_pt!(cx - 2.0, cy - 5.0), g_pt!(cx + 5.0, cy - 5.0), b, 1.2, st);
                            rt.DrawLine(g_pt!(cx + 5.0, cy - 5.0), g_pt!(cx + 5.0, cy + 2.0), b, 1.2, st);
                        } else {
                            let r1 = GRect::new(cx - 4.5, cy - 4.5, 9.0, 9.0);
                            rt.DrawRoundedRectangle(&r1.to_rounded(1.5), b, 1.25, None);
                        }
                    }
                    _ => {
                        rt.DrawLine(g_pt!(cx - 4.5, cy - 4.5), g_pt!(cx + 4.5, cy + 4.5), b, 1.35, st);
                        rt.DrawLine(g_pt!(cx + 4.5, cy - 4.5), g_pt!(cx - 4.5, cy + 4.5), b, 1.35, st);
                    }
                }
            }
        }
    }

    unsafe fn draw_g_shimmer_skeleton(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        fonts: &GlassFonts,
        theme: &GTheme,
        area: GRect,
        phase: f32,
        caption: &str,
    ) {
        let widths = [0.92f32, 0.84, 0.72, 0.90, 0.66, 0.78, 0.52];
        let pad_x = 18.0;
        let mut y = area.y + ((area.h - 26.0) * 0.5).clamp(0.0, 18.0);
        unsafe {
            // Pill status caption at top
            let cap_r = GRect::new(area.x + pad_x, y, (area.w - pad_x * 2.0).min(280.0), 26.0);
            rt.FillRoundedRectangle(&cap_r.to_rounded(13.0), cache.brush(theme.accent_soft));
            rt.DrawRoundedRectangle(&cap_r.inset(0.5, 0.5).to_rounded(12.5), cache.brush(theme.accent.with_alpha(0.35)), 0.9, None);
            cache.draw_text(rt, caption, &fonts.small_center, cap_r, theme.accent);
            y += 42.0;

            let avail_w = (area.w - pad_x * 2.0).max(40.0);
            for (i, &frac) in widths.iter().enumerate() {
                if y + 16.0 > area.bottom() - 14.0 {
                    break;
                }
                let bar = GRect::new(area.x + pad_x, y, avail_w * frac, 13.0);
                let wave = (((phase + i as f32 * 0.14) % 1.0) * std::f32::consts::PI).sin().clamp(0.0, 1.0);
                let col = theme.shimmer_base.lerp(theme.shimmer_hi, wave * 0.85);
                rt.FillRoundedRectangle(&bar.to_rounded(6.5), cache.brush(col));
                y += if i == 2 { 30.0 } else { 23.0 };
            }
        }
    }

    unsafe fn draw_g_image_scan_shimmer(
        rt: &ID2D1RenderTarget,
        cache: &GlassBrushCache,
        theme: &GTheme,
        area: GRect,
        phase: f32,
    ) {
        let sweep_y = area.y + (area.h + 44.0) * (phase % 1.0) - 22.0;
        let band = GRect::new(area.x + 8.0, sweep_y, (area.w - 16.0).max(10.0), 24.0);
        unsafe {
            rt.PushAxisAlignedClip(&area.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
            rt.FillRoundedRectangle(&band.to_rounded(12.0), cache.brush(theme.accent.with_alpha(0.14)));
            rt.DrawLine(
                g_pt!(band.x, sweep_y + 12.0),
                g_pt!(band.right(), sweep_y + 12.0),
                cache.brush(theme.accent.with_alpha(0.55)),
                1.5,
                None,
            );
            rt.PopAxisAlignedClip();
        }
    }

    unsafe fn draw_g_toast(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        fonts: &GlassFonts,
        theme: &GTheme,
        win_w: f32,
        anchor_bottom: f32,
        toast: &GlassToast,
    ) {
        if Instant::now() >= toast.expires_at {
            return;
        }
        let tw = (estimate_label_w(&toast.message) + 34.0).clamp(180.0, 380.0).min((win_w - 24.0).max(1.0));
        let th = 38.0;
        let tr = GRect::new(win_w - 22.0 - tw, anchor_bottom - th - 12.0, tw, th);
        let sem = match toast.tone {
            GTone::Ok => theme.status_ok,
            GTone::Warn => theme.status_warn,
            GTone::Danger => theme.status_danger,
            GTone::Accent => theme.accent,
        };
        unsafe {
            draw_g_shadow(rt, cache, tr, 11.0, 4.0, 3.0, GColor::rgba(0, 0, 0, if theme.is_dark { 0.45 } else { 0.14 }));
            rt.FillRoundedRectangle(&tr.to_rounded(11.0), cache.brush(theme.popover_bg));
            rt.DrawRoundedRectangle(&tr.inset(0.5, 0.5).to_rounded(10.5), cache.brush(sem.with_alpha(0.48)), 1.0, None);
            let stripe = GRect::new(tr.x + 1.5, tr.y + 6.0, 4.0, tr.h - 12.0);
            rt.FillRoundedRectangle(&stripe.to_rounded(2.0), cache.brush(sem));
            let mr = GRect::new(tr.x + 15.0, tr.y, tr.w - 24.0, tr.h);
            cache.draw_text(rt, &toast.message, &fonts.small_med, mr, theme.text_ink);
        }
    }

    // ------------------------------------------------------------------------
    // Floating Glass Dropdown Menu
    // ------------------------------------------------------------------------

    struct GlassDropdown {
        tag: u8,
        anchor: GRect,
        options: Vec<(String, String)>, // (code, zh_label)
        selected: usize,
        scroll_idx: usize,
    }

    impl GlassDropdown {
        fn max_vis(&self, win_h: f32) -> usize {
            let rows = ((win_h - 34.0) / 30.0).floor() as usize;
            self.options.len().clamp(1, rows.clamp(1, 9))
        }
        fn menu_rect(&self, win_w: f32, win_h: f32) -> GRect {
            let h = self.max_vis(win_h) as f32 * 30.0 + 10.0;
            let w = self.anchor.w.max(162.0).min((win_w - 24.0).max(1.0));
            let x = self.anchor.x.min((win_w - w - 12.0).max(12.0));
            let below = self.anchor.bottom() + 4.0;
            let above = self.anchor.y - h - 4.0;
            let limit = (win_h - h - 12.0).max(12.0);
            let y = if below > limit && above >= 12.0 { above } else { below.min(limit) };
            GRect::new(x, y, w, h)
        }
        fn hit_item(&self, win_w: f32, win_h: f32, px: f32, py: f32) -> Option<usize> {
            let mr = self.menu_rect(win_w, win_h);
            if !mr.contains(px, py) {
                return None;
            }
            for vi in 0..self.max_vis(win_h) {
                let idx = self.scroll_idx + vi;
                if idx >= self.options.len() {
                    break;
                }
                let ir = GRect::new(mr.x + 5.0, mr.y + 5.0 + vi as f32 * 30.0, mr.w - 10.0, 28.0);
                if ir.contains(px, py) {
                    return Some(idx);
                }
            }
            None
        }
        #[allow(clippy::too_many_arguments)]
        unsafe fn paint(
            &self,
            rt: &ID2D1RenderTarget,
            cache: &mut GlassBrushCache,
            fonts: &GlassFonts,
            theme: &GTheme,
            win_w: f32,
            win_h: f32,
            hovered_opt: Option<usize>,
            scale: f32,
        ) {
            let mr = self.menu_rect(win_w, win_h);
            unsafe {
                draw_g_shadow(rt, cache, mr, 10.0, 6.0, 5.0, GColor::rgba(0, 0, 0, if theme.is_dark { 0.52 } else { 0.16 }));
                rt.FillRoundedRectangle(&mr.to_rounded(10.0), cache.brush(theme.popover_bg));
                rt.DrawRoundedRectangle(&mr.inset(0.5, 0.5).to_rounded(9.5), cache.brush(theme.card_border_strong), 1.0, None);
                draw_g_specular_top(rt, cache, mr, 9.0, theme.pane_top_hl, scale);
                for vi in 0..self.max_vis(win_h) {
                    let idx = self.scroll_idx + vi;
                    let Some((_, lbl)) = self.options.get(idx) else { break };
                    let ir = GRect::new(mr.x + 5.0, mr.y + 5.0 + vi as f32 * 30.0, mr.w - 10.0, 28.0);
                    let is_sel = idx == self.selected;
                    let is_hov = hovered_opt == Some(idx);
                    if is_sel {
                        rt.FillRoundedRectangle(&ir.to_rounded(6.0), cache.brush(theme.accent_soft));
                    } else if is_hov {
                        rt.FillRoundedRectangle(&ir.to_rounded(6.0), cache.brush(theme.hover_bg));
                    }
                    let tr = GRect::new(ir.x + 10.0, ir.y, ir.w - 24.0, ir.h);
                    cache.draw_text(rt, lbl, &fonts.small_med, tr, if is_sel { theme.accent } else { theme.text_ink });
                    if is_sel {
                        let st = cache.round_stroke.as_ref();
                        let b = cache.brush(theme.accent);
                        let cx = ir.right() - 14.0;
                        let cy = ir.y + ir.h * 0.5;
                        rt.DrawLine(g_pt!(cx - 4.0, cy), g_pt!(cx - 1.0, cy + 3.2), b, 1.5, st);
                        rt.DrawLine(g_pt!(cx - 1.0, cy + 3.2), g_pt!(cx + 4.5, cy - 3.5), b, 1.5, st);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // GPU Image Viewport (Zoom, Pan, Coordinate Mapping, Nearest/Linear Switch)
    // ------------------------------------------------------------------------

    #[derive(Debug, Clone, Copy)]
    struct GlassImageViewport {
        zoom: f32,
        pan_x: f32,
        pan_y: f32,
        target_zoom: f32,
        target_pan_x: f32,
        target_pan_y: f32,
    }

    impl Default for GlassImageViewport {
        fn default() -> Self {
            Self {
                zoom: 1.0,
                pan_x: 0.0,
                pan_y: 0.0,
                target_zoom: 1.0,
                target_pan_x: 0.0,
                target_pan_y: 0.0,
            }
        }
    }

    impl GlassImageViewport {
        fn reset_smooth(&mut self) {
            self.target_zoom = 1.0;
            self.target_pan_x = 0.0;
            self.target_pan_y = 0.0;
        }

        #[inline]
        fn pan_immediate(&mut self, pan_x: f32, pan_y: f32) {
            self.pan_x = pan_x;
            self.pan_y = pan_y;
            self.target_pan_x = pan_x;
            self.target_pan_y = pan_y;
            self.target_zoom = self.zoom;
        }

        fn fit_scale(pane: GRect, img_w: u32, img_h: u32) -> f32 {
            let pad = 16.0;
            let aw = (pane.w - pad * 2.0).max(16.0);
            let ah = (pane.h - pad * 2.0).max(16.0);
            let fw = img_w.max(1) as f32;
            let fh = img_h.max(1) as f32;
            (aw / fw).min(ah / fh).min(2.0)
        }

        fn image_dest_rect_for(pane: GRect, img_w: u32, img_h: u32, zoom: f32, pan_x: f32, pan_y: f32) -> GRect {
            let base = Self::fit_scale(pane, img_w, img_h);
            let s = base * zoom.clamp(0.25, 8.0);
            let dw = img_w.max(1) as f32 * s;
            let dh = img_h.max(1) as f32 * s;
            let cx = pane.x + pane.w * 0.5 + pan_x;
            let cy = pane.y + pane.h * 0.5 + pan_y;
            GRect::new(cx - dw * 0.5, cy - dh * 0.5, dw, dh)
        }

        fn image_dest_rect(&self, pane: GRect, img_w: u32, img_h: u32) -> GRect {
            Self::image_dest_rect_for(pane, img_w, img_h, self.zoom, self.pan_x, self.pan_y)
        }

        fn screen_to_image(&self, pane: GRect, img_w: u32, img_h: u32, sx: f32, sy: f32) -> Option<(f32, f32)> {
            let dr = self.image_dest_rect(pane, img_w, img_h);
            if dr.w <= 1.0 || dr.h <= 1.0 || !pane.contains(sx, sy) {
                return None;
            }
            let ix = ((sx - dr.x) / dr.w) * img_w as f32;
            let iy = ((sy - dr.y) / dr.h) * img_h as f32;
            if ix >= -6.0 && ix <= img_w as f32 + 6.0 && iy >= -6.0 && iy <= img_h as f32 + 6.0 {
                Some((ix.clamp(0.0, img_w as f32), iy.clamp(0.0, img_h as f32)))
            } else {
                None
            }
        }

        fn image_rect_to_screen(&self, pane: GRect, img_w: u32, img_h: u32, r: RectF) -> GRect {
            let dr = self.image_dest_rect(pane, img_w, img_h);
            let sx = dr.w / img_w.max(1) as f32;
            let sy = dr.h / img_h.max(1) as f32;
            GRect::new(dr.x + r.x * sx, dr.y + r.y * sy, r.width * sx, r.height * sy)
        }

        /// Accumulates cursor-anchored zoom onto smooth target coordinates so rapid wheel ticks
        /// glide fluidly at display refresh rate instead of snapping in choppy discrete jumps.
        fn zoom_at_smooth(&mut self, pane: GRect, img_w: u32, img_h: u32, cursor_x: f32, cursor_y: f32, factor: f32) {
            let old_z = self.target_zoom;
            let new_z = (old_z * factor).clamp(0.25, 8.0);
            if (new_z - old_z).abs() < 1e-4 {
                return;
            }
            let old_r = Self::image_dest_rect_for(pane, img_w, img_h, old_z, self.target_pan_x, self.target_pan_y);
            let rel_x = (cursor_x - (old_r.x + old_r.w * 0.5)) / old_z;
            let rel_y = (cursor_y - (old_r.y + old_r.h * 0.5)) / old_z;
            self.target_zoom = new_z;
            self.target_pan_x -= rel_x * (new_z - old_z);
            self.target_pan_y -= rel_y * (new_z - old_z);
            if (self.target_zoom - 1.0).abs() < 0.03 {
                self.target_zoom = 1.0;
                self.target_pan_x = 0.0;
                self.target_pan_y = 0.0;
            }
        }

        fn is_animating(&self) -> bool {
            (self.target_zoom - self.zoom).abs() > 0.0015
                || (self.target_pan_x - self.pan_x).abs() > 0.25
                || (self.target_pan_y - self.pan_y).abs() > 0.25
        }

        /// Advances damped zoom/pan animation by `dt_secs`. Returns `true` if more frames are needed.
        fn step_smooth(&mut self, dt_secs: f32) -> bool {
            if !self.is_animating() {
                self.zoom = self.target_zoom;
                self.pan_x = self.target_pan_x;
                self.pan_y = self.target_pan_y;
                return false;
            }
            let alpha = 1.0 - (-24.0 * dt_secs.clamp(0.001, 0.05)).exp();
            self.zoom += (self.target_zoom - self.zoom) * alpha;
            self.pan_x += (self.target_pan_x - self.pan_x) * alpha;
            self.pan_y += (self.target_pan_y - self.pan_y) * alpha;
            if !self.is_animating() {
                self.zoom = self.target_zoom;
                self.pan_x = self.target_pan_x;
                self.pan_y = self.target_pan_y;
                false
            } else {
                true
            }
        }

        unsafe fn paint_bitmap(
            &self,
            rt: &ID2D1RenderTarget,
            cache: &GlassBrushCache,
            theme: &GTheme,
            pane: GRect,
            bmp: &ID2D1Bitmap,
            img_w: u32,
            img_h: u32,
        ) {
            let dr = self.image_dest_rect(pane, img_w, img_h);
            let src = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: img_w as f32,
                bottom: img_h as f32,
            };
            let dst = dr.to_d2d();
            let interp = if self.zoom >= 3.0 {
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
            } else {
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR
            };
            unsafe {
                draw_g_shadow(rt, cache, dr, 6.0, 4.0, 4.0, GColor::rgba(0, 0, 0, if theme.is_dark { 0.42 } else { 0.14 }));
                rt.DrawBitmap(bmp, Some(&dst), 1.0, interp, Some(&src));
                rt.DrawRoundedRectangle(&dr.inset(-0.5, -0.5).to_rounded(4.0), cache.brush(theme.card_border_strong), 1.0, None);
            }
        }
    }

    // ------------------------------------------------------------------------
    // Native DirectWrite Multiline Editable Text Surface (`GlassTextEditor`)
    // ------------------------------------------------------------------------

    fn utf16_to_byte(s: &str, u16_idx: usize) -> usize {
        let mut units = 0usize;
        for (bi, ch) in s.char_indices() {
            if units >= u16_idx {
                return bi;
            }
            units += ch.len_utf16();
        }
        s.len()
    }

    fn utf16_len(s: &str) -> usize {
        s.encode_utf16().count()
    }

    struct GlassTextEditor {
        text: String,
        undo_stack: Vec<String>,
        caret_u16: usize,
        anchor_u16: usize,
        scroll_y: f32,
        target_scroll_y: f32,
        content_h: f32,
        focused: bool,
        dragging_sel: bool,
        read_only: bool,
        pending_hi_surrogate: Option<u16>,
        rev: u64,
        /// Cached `IDWriteTextFormat` keyed by `(cached_fmt_family, cached_fmt_sz)` —
        /// avoids recreating DirectWrite text formats on every edit, resize, or selection drag!
        cached_format: Option<IDWriteTextFormat>,
        cached_fmt_family: String,
        cached_fmt_sz: f32,
        cached_layout: Option<IDWriteTextLayout>,
        cached_rev: u64,
        cached_w: f32,
        cached_font_sz: f32,
        #[cfg(test)]
        format_builds: usize,
        #[cfg(test)]
        layout_builds: usize,
    }

    impl GlassTextEditor {
        // Leave room for a full line at the largest OCR size (22 DIP × 1.56).
        // Use this same viewport for painting, hit testing and scrolling.
        fn viewport(rect: GRect) -> GRect {
            rect.inset(14.0, ((rect.h - 36.0) * 0.5).clamp(2.0, 12.0))
        }

        fn new(initial: String, read_only: bool) -> Self {
            let len = utf16_len(&initial);
            Self {
                text: initial,
                undo_stack: Vec::new(),
                caret_u16: len,
                anchor_u16: len,
                scroll_y: 0.0,
                target_scroll_y: 0.0,
                content_h: 24.0,
                focused: false,
                dragging_sel: false,
                read_only,
                pending_hi_surrogate: None,
                rev: 1,
                cached_format: None,
                cached_fmt_family: String::new(),
                cached_fmt_sz: 0.0,
                cached_layout: None,
                cached_rev: 0,
                cached_w: 0.0,
                cached_font_sz: 0.0,
                #[cfg(test)]
                format_builds: 0,
                #[cfg(test)]
                layout_builds: 0,
            }
        }

        fn clear_com(&mut self) {
            self.cached_layout = None;
            self.cached_format = None;
            self.cached_fmt_family.clear();
            self.cached_fmt_sz = 0.0;
            self.cached_rev = 0;
        }

        fn push_undo(&mut self) {
            if self.undo_stack.last().map(String::as_str) != Some(self.text.as_str()) {
                if self.undo_stack.len() >= 40 {
                    self.undo_stack.remove(0);
                }
                self.undo_stack.push(self.text.clone());
            }
        }

        fn set_text_preserve_undo(&mut self, next: String) {
            if next == self.text {
                return;
            }
            self.push_undo();
            self.text = next;
            let len = utf16_len(&self.text);
            self.caret_u16 = self.caret_u16.min(len);
            self.anchor_u16 = self.caret_u16;
            self.rev = self.rev.wrapping_add(1);
        }

        fn set_text_reset(&mut self, next: String) {
            self.text = next;
            self.undo_stack.clear();
            self.caret_u16 = 0;
            self.anchor_u16 = 0;
            self.scroll_y = 0.0;
            self.target_scroll_y = 0.0;
            self.rev = self.rev.wrapping_add(1);
        }

        fn sel_u16(&self) -> (usize, usize) {
            (self.anchor_u16.min(self.caret_u16), self.anchor_u16.max(self.caret_u16))
        }

        fn has_selection(&self) -> bool {
            self.anchor_u16 != self.caret_u16
        }

        fn selected_text(&self) -> String {
            let (lo, hi) = self.sel_u16();
            if lo >= hi {
                return String::new();
            }
            let b0 = utf16_to_byte(&self.text, lo);
            let b1 = utf16_to_byte(&self.text, hi);
            self.text[b0..b1].to_string()
        }

        fn set_selection_u16(&mut self, start: usize, end: usize) {
            let max = utf16_len(&self.text);
            self.anchor_u16 = start.min(max);
            self.caret_u16 = end.min(max);
        }

        fn select_all(&mut self) {
            self.anchor_u16 = 0;
            self.caret_u16 = utf16_len(&self.text);
        }

        fn replace_selection(&mut self, insert: &str) -> bool {
            if self.read_only {
                return false;
            }
            self.push_undo();
            let (lo, hi) = self.sel_u16();
            let b0 = utf16_to_byte(&self.text, lo);
            let b1 = utf16_to_byte(&self.text, hi);
            self.text.replace_range(b0..b1, insert);
            let next_pos = lo + utf16_len(insert);
            self.caret_u16 = next_pos;
            self.anchor_u16 = next_pos;
            self.rev = self.rev.wrapping_add(1);
            true
        }

        fn backspace(&mut self) -> bool {
            if self.read_only {
                return false;
            }
            if self.has_selection() {
                return self.replace_selection("");
            }
            if self.caret_u16 == 0 {
                return false;
            }
            self.push_undo();
            let cur_b = utf16_to_byte(&self.text, self.caret_u16);
            if let Some((prev_b, ch)) = self.text[..cur_b].char_indices().next_back() {
                self.text.replace_range(prev_b..cur_b, "");
                self.caret_u16 = self.caret_u16.saturating_sub(ch.len_utf16());
                self.anchor_u16 = self.caret_u16;
                self.rev = self.rev.wrapping_add(1);
                return true;
            }
            false
        }

        fn delete_forward(&mut self) -> bool {
            if self.read_only {
                return false;
            }
            if self.has_selection() {
                return self.replace_selection("");
            }
            let cur_b = utf16_to_byte(&self.text, self.caret_u16);
            if cur_b >= self.text.len() {
                return false;
            }
            self.push_undo();
            if let Some(ch) = self.text[cur_b..].chars().next() {
                self.text.replace_range(cur_b..cur_b + ch.len_utf8(), "");
                self.rev = self.rev.wrapping_add(1);
                return true;
            }
            false
        }

        fn undo(&mut self) -> bool {
            if self.read_only {
                return false;
            }
            if let Some(prev) = self.undo_stack.pop() {
                self.text = prev;
                let len = utf16_len(&self.text);
                self.caret_u16 = self.caret_u16.min(len);
                self.anchor_u16 = self.caret_u16;
                self.rev = self.rev.wrapping_add(1);
                true
            } else {
                false
            }
        }

        fn move_left(&mut self, shift: bool) {
            if !shift && self.has_selection() {
                let (lo, _) = self.sel_u16();
                self.caret_u16 = lo;
                self.anchor_u16 = lo;
                return;
            }
            let cur_b = utf16_to_byte(&self.text, self.caret_u16);
            if let Some((_, ch)) = self.text[..cur_b].char_indices().next_back() {
                self.caret_u16 = self.caret_u16.saturating_sub(ch.len_utf16());
            }
            if !shift {
                self.anchor_u16 = self.caret_u16;
            }
        }

        fn move_right(&mut self, shift: bool) {
            if !shift && self.has_selection() {
                let (_, hi) = self.sel_u16();
                self.caret_u16 = hi;
                self.anchor_u16 = hi;
                return;
            }
            let cur_b = utf16_to_byte(&self.text, self.caret_u16);
            if let Some(ch) = self.text[cur_b..].chars().next() {
                self.caret_u16 += ch.len_utf16();
            }
            if !shift {
                self.anchor_u16 = self.caret_u16;
            }
        }

        fn handle_char_unit(&mut self, unit: u16) -> bool {
            if self.read_only {
                return false;
            }
            if (0xD800..=0xDBFF).contains(&unit) {
                self.pending_hi_surrogate = Some(unit);
                return false;
            }
            let ch = if let Some(hi) = self.pending_hi_surrogate.take() {
                if (0xDC00..=0xDFFF).contains(&unit) {
                    std::char::decode_utf16([hi, unit]).next().and_then(Result::ok)
                } else {
                    char::from_u32(unit as u32)
                }
            } else {
                char::from_u32(unit as u32)
            };
            let Some(c) = ch else { return false };
            if c.is_control() {
                return false;
            }
            let mut buf = [0u8; 4];
            let s = c.encode_utf8(&mut buf);
            self.replace_selection(s)
        }

        fn ensure_format(
            &mut self,
            dwrite: &IDWriteFactory,
            font_family: &str,
            font_size: f32,
        ) -> Option<&IDWriteTextFormat> {
            let needs_fmt = self.cached_format.is_none()
                || self.cached_fmt_family != font_family
                || (self.cached_fmt_sz - font_size).abs() > 0.05;
            if needs_fmt {
                let fw = to_wide(font_family);
                let lw = to_wide("zh-CN");
                let fmt = unsafe {
                    let f = dwrite
                        .CreateTextFormat(
                            PCWSTR(fw.as_ptr()),
                            None,
                            DWRITE_FONT_WEIGHT_NORMAL,
                            DWRITE_FONT_STYLE_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            font_size,
                            PCWSTR(lw.as_ptr()),
                        )
                        .ok()?;
                    let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                    let _ = f.SetLineSpacing(
                        DWRITE_LINE_SPACING_METHOD_UNIFORM,
                        font_size * 1.56,
                        font_size * 1.18,
                    );
                    f
                };
                self.cached_format = Some(fmt);
                self.cached_fmt_family.clear();
                self.cached_fmt_family.push_str(font_family);
                self.cached_fmt_sz = font_size;
                #[cfg(test)]
                {
                    self.format_builds += 1;
                }
            }
            self.cached_format.as_ref()
        }

        fn ensure_layout(
            &mut self,
            dwrite: &IDWriteFactory,
            font_family: &str,
            font_size: f32,
            inner_w: f32,
        ) -> Option<&IDWriteTextLayout> {
            let w = inner_w.max(40.0);
            let fmt_stale = self.cached_format.is_none()
                || self.cached_fmt_family != font_family
                || (self.cached_fmt_sz - font_size).abs() > 0.05;
            let needs = self.cached_layout.is_none()
                || fmt_stale
                || self.cached_rev != self.rev
                || (self.cached_w - w).abs() > 0.75
                || (self.cached_font_sz - font_size).abs() > 0.1;
            if needs {
                let fmt = self.ensure_format(dwrite, font_family, font_size)?.clone();
                let wide: Vec<u16> = self.text.encode_utf16().collect();
                let built = unsafe {
                    let layout = dwrite.CreateTextLayout(&wide, &fmt, w, 100_000.0).ok()?;
                    let mut m = DWRITE_TEXT_METRICS::default();
                    if layout.GetMetrics(&mut m).is_ok() {
                        self.content_h = m.height.max(font_size * 1.6);
                    }
                    layout
                };
                self.cached_layout = Some(built);
                self.cached_rev = self.rev;
                self.cached_w = w;
                self.cached_font_sz = font_size;
                #[cfg(test)]
                {
                    self.layout_builds += 1;
                }
            }
            self.cached_layout.as_ref()
        }

        fn clamp_scroll(&mut self, viewport_h: f32) {
            let max_s = (self.content_h - viewport_h + 16.0).max(0.0);
            self.scroll_y = self.scroll_y.clamp(0.0, max_s);
            self.target_scroll_y = self.target_scroll_y.clamp(0.0, max_s);
        }

        fn scroll_by_smooth(&mut self, dy: f32, viewport_h: f32) {
            let max_s = (self.content_h - viewport_h + 16.0).max(0.0);
            self.target_scroll_y = (self.target_scroll_y + dy).clamp(0.0, max_s);
        }

        fn is_scroll_animating(&self) -> bool {
            (self.target_scroll_y - self.scroll_y).abs() > 0.35
        }

        fn step_smooth_scroll(&mut self, dt_secs: f32, viewport_h: f32) -> bool {
            let max_s = (self.content_h - viewport_h + 16.0).max(0.0);
            self.target_scroll_y = self.target_scroll_y.clamp(0.0, max_s);
            if !self.is_scroll_animating() {
                self.scroll_y = self.target_scroll_y;
                return false;
            }
            let alpha = 1.0 - (-20.0 * dt_secs.clamp(0.001, 0.05)).exp();
            self.scroll_y += (self.target_scroll_y - self.scroll_y) * alpha;
            if !self.is_scroll_animating() {
                self.scroll_y = self.target_scroll_y;
                false
            } else {
                true
            }
        }

        fn hit_test_pos(
            &mut self,
            dwrite: &IDWriteFactory,
            font_family: &str,
            font_size: f32,
            box_rect: GRect,
            px: f32,
            py: f32,
        ) -> usize {
            let inner = Self::viewport(box_rect);
            let scroll = self.scroll_y;
            let Some(layout) = self.ensure_layout(dwrite, font_family, font_size, inner.w) else {
                return utf16_len(&self.text);
            };
            let mut trailing = BOOL(0);
            let mut inside = BOOL(0);
            let mut hm = DWRITE_HIT_TEST_METRICS::default();
            unsafe {
                if layout
                    .HitTestPoint(px - inner.x, py - inner.y + scroll, &mut trailing, &mut inside, &mut hm)
                    .is_ok()
                {
                    let pos = hm.textPosition as usize + usize::from(trailing.as_bool());
                    return pos.min(utf16_len(&self.text));
                }
            }
            utf16_len(&self.text)
        }

        fn move_vertical(
            &mut self,
            dwrite: &IDWriteFactory,
            font_family: &str,
            font_size: f32,
            box_rect: GRect,
            up: bool,
            shift: bool,
        ) {
            let inner = Self::viewport(box_rect);
            let caret = self.caret_u16 as u32;
            let next_pos = {
                let Some(layout) = self.ensure_layout(dwrite, font_family, font_size, inner.w) else {
                    return;
                };
                let mut cx = 0.0f32;
                let mut cy = 0.0f32;
                let mut hm = DWRITE_HIT_TEST_METRICS::default();
                unsafe {
                    if layout.HitTestTextPosition(caret, false, &mut cx, &mut cy, &mut hm).is_err() {
                        return;
                    }
                    let target_y = if up {
                        (cy - hm.height * 0.7).max(0.0)
                    } else {
                        cy + hm.height * 1.4
                    };
                    let mut trailing = BOOL(0);
                    let mut inside = BOOL(0);
                    let mut hm2 = DWRITE_HIT_TEST_METRICS::default();
                    if layout.HitTestPoint(cx, target_y, &mut trailing, &mut inside, &mut hm2).is_ok() {
                        (hm2.textPosition as usize + usize::from(trailing.as_bool())).min(utf16_len(&self.text))
                    } else {
                        return;
                    }
                }
            };
            self.caret_u16 = next_pos;
            if !shift {
                self.anchor_u16 = next_pos;
            }
        }

        fn ensure_caret_visible(
            &mut self,
            dwrite: &IDWriteFactory,
            font_family: &str,
            font_size: f32,
            box_rect: GRect,
        ) {
            let inner = Self::viewport(box_rect);
            let caret = self.caret_u16 as u32;
            let caret_span = {
                let Some(layout) = self.ensure_layout(dwrite, font_family, font_size, inner.w) else {
                    return;
                };
                let mut cx = 0.0f32;
                let mut cy = 0.0f32;
                let mut hm = DWRITE_HIT_TEST_METRICS::default();
                unsafe {
                    layout
                        .HitTestTextPosition(caret, false, &mut cx, &mut cy, &mut hm)
                        .ok()
                        .map(|()| (cy, hm.height))
                }
            };
            if let Some((cy, h)) = caret_span {
                if cy < self.scroll_y {
                    self.scroll_y = cy;
                    self.target_scroll_y = cy;
                } else if cy + h > self.scroll_y + inner.h {
                    let next = (cy + h - inner.h + 8.0).max(0.0);
                    self.scroll_y = next;
                    self.target_scroll_y = next;
                }
            }
            self.clamp_scroll(inner.h);
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn paint(
            &mut self,
            rt: &ID2D1RenderTarget,
            cache: &mut GlassBrushCache,
            dwrite: &IDWriteFactory,
            fonts: &GlassFonts,
            theme: &GTheme,
            rect: GRect,
            font_size: f32,
            caret_visible: bool,
            placeholder: &str,
        ) {
            let inner = Self::viewport(rect);
            let layout = self.ensure_layout(dwrite, &fonts.ui_family, font_size, inner.w).cloned();
            self.clamp_scroll(inner.h);
            let scroll = self.scroll_y;
            let (sel_lo, sel_hi) = self.sel_u16();
            let caret = self.caret_u16;
            let focused = self.focused;
            let read_only = self.read_only;
            let is_empty = self.text.is_empty();

            unsafe {
                // Recessed Liquid Glass surface
                rt.FillRoundedRectangle(&rect.to_rounded(12.0), cache.brush(theme.surface_bg.with_alpha(if theme.is_dark { 0.88 } else { 0.94 })));
                let bd = if focused { theme.accent.with_alpha(0.75) } else { theme.card_border };
                rt.DrawRoundedRectangle(&rect.inset(0.5, 0.5).to_rounded(11.5), cache.brush(bd), 1.0, None);

                rt.PushAxisAlignedClip(&rect.inset(2.0, 2.0).to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);

                if is_empty {
                    let pr = GRect::new(inner.x, inner.y, inner.w, 24.0);
                    cache.draw_text(rt, placeholder, &fonts.body_med, pr, theme.text_subtle);
                }

                if let Some(layout) = layout {
                    // Selection highlight capsules
                    if sel_hi > sel_lo {
                        let mut actual = 0u32;
                        let mut buf = vec![DWRITE_HIT_TEST_METRICS::default(); 32];
                        let _ = layout.HitTestTextRange(
                            sel_lo as u32,
                            (sel_hi - sel_lo) as u32,
                            inner.x,
                            inner.y - scroll,
                            Some(&mut buf),
                            &mut actual,
                        );
                        if actual as usize > buf.len() {
                            buf.resize(actual as usize, DWRITE_HIT_TEST_METRICS::default());
                            let _ = layout.HitTestTextRange(
                                sel_lo as u32,
                                (sel_hi - sel_lo) as u32,
                                inner.x,
                                inner.y - scroll,
                                Some(&mut buf),
                                &mut actual,
                            );
                        }
                        let sel_col = if theme.is_dark {
                            GColor::rgba(56, 152, 255, 0.34)
                        } else {
                            GColor::rgba(0, 113, 227, 0.22)
                        };
                        let sb = cache.brush(sel_col);
                        for m in buf.iter().take(actual as usize) {
                            let sr = GRect::new(m.left - 1.0, m.top, (m.width + 2.0).max(4.0), m.height);
                            if sr.bottom() >= rect.y && sr.y <= rect.bottom() {
                                rt.FillRoundedRectangle(&sr.to_rounded(3.5), sb);
                            }
                        }
                    }

                    // Crisp DirectWrite text layout
                    if !is_empty {
                        rt.DrawTextLayout(
                            g_pt!(inner.x, inner.y - scroll),
                            &layout,
                            cache.brush(theme.text_ink),
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                    }

                    // Blinking accent caret
                    if focused && caret_visible && !read_only {
                        let mut cx = 0.0f32;
                        let mut cy = 0.0f32;
                        let mut hm = DWRITE_HIT_TEST_METRICS::default();
                        if layout.HitTestTextPosition(caret as u32, false, &mut cx, &mut cy, &mut hm).is_ok() {
                            let x = inner.x + cx;
                            let y = inner.y - scroll + cy + 1.0;
                            let h = hm.height.max(font_size * 1.15) - 2.0;
                            rt.FillRoundedRectangle(
                                &GRect::new(x - 0.8, y, 1.8, h).to_rounded(0.9),
                                cache.brush(theme.accent),
                            );
                        }
                    }
                }

                // Thin 6 DIP overlay pill scrollbar
                if self.content_h > inner.h + 4.0 {
                    let track_h = (rect.h - 14.0).max(1.0);
                    let ratio = (inner.h / self.content_h).clamp(0.10, 1.0);
                    let th = (track_h * ratio).max(24.0).min(track_h);
                    let max_s = (self.content_h - inner.h + 16.0).max(1.0);
                    let ty = rect.y + 7.0 + (track_h - th) * (scroll / max_s).clamp(0.0, 1.0);
                    let thumb = GRect::new(rect.right() - 8.5, ty, 5.0, th);
                    rt.FillRoundedRectangle(&thumb.to_rounded(2.5), cache.brush(theme.scroll_thumb));
                }

                rt.PopAxisAlignedClip();
            }
        }
    }

    // ------------------------------------------------------------------------
    // Win32 Clipboard Read, Shell URL Open & Developer Text Cleanup Utilities
    // ------------------------------------------------------------------------

    fn read_clipboard_text_win32(owner: HWND) -> Option<String> {
        unsafe {
            if OpenClipboard(Some(owner)).is_err() {
                return None;
            }
            let res = (|| -> Option<String> {
                let h = GetClipboardData(13).ok()?;
                let ptr = GlobalLock(windows::Win32::Foundation::HGLOBAL(h.0)) as *const u16;
                if ptr.is_null() {
                    return None;
                }
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 262_144 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(h.0));
                Some(s)
            })();
            let _ = CloseClipboard();
            res
        }
    }

    fn open_url_win32(owner: HWND, url: &str) {
        let verb = to_wide("open");
        let target = to_wide(url);
        unsafe {
            let _ = ShellExecuteW(
                Some(owner),
                PCWSTR(verb.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }

    /// Bob-style identifier splitter: `renderTranslatedImage` / `win_http_pool` -> space-separated words.
    fn split_code_identifiers(input: &str) -> String {
        let mut out = String::with_capacity(input.len() + 16);
        let chars: Vec<char> = input.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            if c == '_' || c == '-' {
                out.push(' ');
                continue;
            }
            if i > 0 {
                let prev = chars[i - 1];
                let next_lower = chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase());
                if (prev.is_ascii_lowercase() && c.is_ascii_uppercase())
                    || (prev.is_ascii_uppercase() && c.is_ascii_uppercase() && next_lower)
                {
                    out.push(' ');
                }
            }
            out.push(c);
        }
        out
    }

    fn merge_hard_line_breaks(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        for (i, raw_line) in input.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                if !out.ends_with("\n\n") && !out.is_empty() {
                    out.push_str("\n\n");
                }
                continue;
            }
            if i > 0 && !out.is_empty() && !out.ends_with('\n') {
                let last_c = out.chars().last().unwrap_or(' ');
                let first_c = line.chars().next().unwrap_or(' ');
                if last_c == '-' && first_c.is_ascii_lowercase() {
                    out.pop();
                } else if last_c.is_ascii_alphanumeric() && first_c.is_ascii_alphanumeric() {
                    out.push(' ');
                }
            }
            out.push_str(line);
        }
        out
    }

    #[inline]
    fn span_bounds_f(s: &OcrTextSpan) -> RectF {
        RectF::new(
            s.bounds.x as f32,
            s.bounds.y as f32,
            s.bounds.width.max(1) as f32,
            s.bounds.height.max(1) as f32,
        )
    }

    // ------------------------------------------------------------------------
    // Offscreen WIC 150% HiDPI PNG Exporter (Shared by OCR & Translate Previews)
    // ------------------------------------------------------------------------

    fn render_wic_to_rgba<F>(
        w_dip: f32,
        h_dip: f32,
        dpi: f32,
        font_pref: &str,
        paint_fn: F,
    ) -> Result<(u32, u32, Vec<u8>), FeatureWindowError>
    where
        F: FnOnce(&ID2D1RenderTarget, &mut GlassBrushCache, &IDWriteFactory, &GlassFonts, f32) -> Result<(), FeatureWindowError>,
    {
        let scale = dpi / 96.0;
        let px_w = (w_dip * scale).round().max(1.0) as u32;
        let px_h = (h_dip * scale).round().max(1.0) as u32;

        // SAFETY: Strictly scoped COM lifecycle; every D2D/DWrite/WIC interface drops BEFORE CoUninitialize!
        let rgba = unsafe {
            let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let com_owned = com_hr.is_ok();
            if !com_owned && com_hr != RPC_E_CHANGED_MODE {
                return Err(FeatureWindowError::Window(format!("CoInitializeEx: {com_hr:?}")));
            }
            let res = (|| -> Result<Vec<u8>, FeatureWindowError> {
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| FeatureWindowError::Window(format!("WIC: {e}")))?;
                let bmp = wic
                    .CreateBitmap(px_w, px_h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
                    .map_err(|e| FeatureWindowError::Window(format!("CreateBitmap: {e}")))?;
                let opts = D2D1_FACTORY_OPTIONS { debugLevel: D2D1_DEBUG_LEVEL_NONE };
                let d2d_factory: ID2D1Factory1 =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&opts))
                        .map_err(|e| FeatureWindowError::Window(format!("D2D1: {e}")))?;
                let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .map_err(|e| FeatureWindowError::Window(format!("DWrite: {e}")))?;
                let fonts = GlassFonts::create(&dwrite, font_pref)?;
                let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                let rt: ID2D1RenderTarget = d2d_factory
                    .CreateWicBitmapRenderTarget(&bmp, &rt_props)
                    .map_err(|e| FeatureWindowError::Window(format!("CreateWicBitmapRenderTarget: {e}")))?;
                let mut cache = GlassBrushCache::create(&rt, &d2d_factory)
                    .ok_or_else(|| FeatureWindowError::Window("GlassBrushCache init".into()))?;

                paint_fn(&rt, &mut cache, &dwrite, &fonts, scale)?;

                drop(cache);
                drop(rt);
                drop(fonts);

                let rc = WICRect { X: 0, Y: 0, Width: px_w as i32, Height: px_h as i32 };
                let lock = bmp
                    .Lock(&rc, WICBitmapLockRead.0 as u32)
                    .map_err(|e| FeatureWindowError::Window(format!("WIC Lock: {e}")))?;
                let stride = lock
                    .GetStride()
                    .map_err(|e| FeatureWindowError::Window(format!("GetStride: {e}")))?
                    as usize;
                let mut buf_size = 0u32;
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                lock.GetDataPointer(&mut buf_size, &mut data_ptr)
                    .map_err(|e| FeatureWindowError::Window(format!("GetDataPointer: {e}")))?;
                let src = std::slice::from_raw_parts(data_ptr, buf_size as usize);
                let mut out = vec![0u8; (px_w as usize) * (px_h as usize) * 4];
                for y in 0..px_h as usize {
                    let srow = &src[y * stride..y * stride + (px_w as usize) * 4];
                    let drow = &mut out[y * (px_w as usize) * 4..(y + 1) * (px_w as usize) * 4];
                    for x in 0..px_w as usize {
                        let b = srow[x * 4];
                        let g = srow[x * 4 + 1];
                        let r = srow[x * 4 + 2];
                        let a = srow[x * 4 + 3];
                        if a == 255 {
                            drow[x * 4] = r;
                            drow[x * 4 + 1] = g;
                            drow[x * 4 + 2] = b;
                            drow[x * 4 + 3] = 255;
                        } else if a > 0 {
                            let af = a as f32 / 255.0;
                            drow[x * 4] = (r as f32 / af).round().clamp(0.0, 255.0) as u8;
                            drow[x * 4 + 1] = (g as f32 / af).round().clamp(0.0, 255.0) as u8;
                            drow[x * 4 + 2] = (b as f32 / af).round().clamp(0.0, 255.0) as u8;
                            drow[x * 4 + 3] = a;
                        }
                    }
                }
                drop(lock);
                drop(bmp);
                drop(dwrite);
                drop(d2d_factory);
                drop(wic);
                Ok(out)
            })();
            if com_owned {
                CoUninitialize();
            }
            res?
        };
        Ok((px_w, px_h, rgba))
    }

    fn write_rgba_png(out_path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), FeatureWindowError> {
        if let Some(p) = out_path.parent()
            && !p.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(p);
        }
        let file = std::fs::File::create(out_path)?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| FeatureWindowError::Other(format!("PNG header: {e}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| FeatureWindowError::Other(format!("PNG data: {e}")))?;
        Ok(())
    }

    // ========================================================================
    // A. Liquid Glass Async OCR Window (`open_ocr_window_async_impl`)
    // ========================================================================

    const OCR_DEFAULT_W: f32 = 1060.0;
    const OCR_DEFAULT_H: f32 = 680.0;
    const OCR_MIN_W: f32 = 480.0;
    const OCR_MIN_H: f32 = 320.0;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum OcrHit {
        CapMin,
        CapMax,
        CapClose,
        LangPicker,
        ToggleImage,
        FontDec,
        FontInc,
        Topmost,
        QrOpen,
        QrCopy,
        QrDismiss,
        Splitter,
        ImageCanvas,
        ZoomOut,
        ZoomReset,
        ZoomIn,
        CopyImage,
        LayoutSeg(usize),
        ToggleSpaces,
        CyclePunct,
        ToggleVertical,
        TranslateBtn,
        TtsBtn,
        ExportWavBtn,
        Editor,
        ToggleCopyCloses,
        CopySelBtn,
        CopyAllBtn,
        CopyAndCloseBtn,
        DropdownItem(usize),
    }

    enum DeferredOcrAction {
        Minimize,
        ToggleMaximize,
        ToggleTopmost,
        OpenQrUrl(String),
        TranslateText(String, Option<OcrResult>),
        ExportWav,
        CopyImageToClipboard,
    }

    struct OcrGlassLayout {
        win_w: f32,
        win_h: f32,
        topbar: GRect,
        badge: GRect,
        lang_btn: GRect,
        status_pill: GRect,
        toggle_img_btn: GRect,
        font_dec_btn: GRect,
        font_inc_btn: GRect,
        topmost_btn: GRect,
        cap_min: GRect,
        cap_max: GRect,
        cap_close: GRect,
        qr_banner: Option<GRect>,
        qr_open_btn: Option<GRect>,
        qr_copy_btn: Option<GRect>,
        qr_dismiss_btn: Option<GRect>,
        left_pane: Option<GRect>,
        image_canvas: Option<GRect>,
        splitter: Option<GRect>,
        zoom_hud: Option<GRect>,
        zoom_out_btn: Option<GRect>,
        zoom_reset_btn: Option<GRect>,
        zoom_in_btn: Option<GRect>,
        copy_img_btn: Option<GRect>,
        right_pane: GRect,
        layout_seg: GRect,
        spaces_chip: GRect,
        punct_chip: GRect,
        vert_chip: GRect,
        translate_btn: GRect,
        tts_btn: GRect,
        wav_btn: GRect,
        editor_rect: GRect,
        footer_rect: GRect,
        copy_closes_chip: GRect,
        copy_sel_btn: Option<GRect>,
        copy_all_btn: GRect,
        copy_close_btn: GRect,
    }

    fn ocr_copy_buttons(footer: GRect) -> [GRect; 4] {
        let pad = if footer.w < 420.0 { 8.0 } else { 12.0 };
        let row = GRect::new(footer.x + pad, footer.y + (footer.h - 32.0) * 0.5, footer.w - pad * 2.0, 32.0);
        let [mut toggle, selection, all, close] = glass_row(row, [104.0, 78.0, 82.0, 102.0], 5.0, true);
        toggle.x = row.x;
        [toggle.inset(0.0, 2.0), selection, all, close]
    }

    struct OcrGlassState {
        frame: RgbaFrame,
        ctrl: OcrWindowState,
        spans: Vec<OcrTextSpan>,
        qr_results: Vec<BarcodeResult>,
        qr_dismissed: bool,
        editor: GlassTextEditor,
        viewport: GlassImageViewport,
        is_dark: bool,
        backdrop_active: bool,
        is_maximized: bool,
        topmost: bool,
        splitter_ratio: f32,
        font_size: f32,
        loading_ocr: bool,
        ocr_elapsed_ms: Option<u64>,
        ocr_error: Option<String>,
        shimmer_phase: f32,
        caret_visible: bool,
        hovered_span: Option<usize>,
        sel_anchor_span: Option<usize>,
        sel_focus_span: Option<usize>,
        dragging_text_on_image: bool,
        dragging_pan: Option<(f32, f32, f32, f32)>,
        dragging_splitter: bool,
        hover: Option<OcrHit>,
        pressed: Option<OcrHit>,
        dropdown: Option<GlassDropdown>,
        toast: Option<GlassToast>,
        tts_busy: Arc<AtomicBool>,
        active_gen: Arc<AtomicU64>,
    }

    impl OcrGlassState {
        fn new(
            frame: RgbaFrame,
            cached_ocr: Option<OcrResult>,
            initial_lang: Option<String>,
            config: &AppConfig,
            dark_override: Option<bool>,
        ) -> Self {
            let has_cached = cached_ocr.is_some();
            let initial_ocr = cached_ocr.unwrap_or_else(|| OcrResult {
                language_tag: initial_lang
                    .clone()
                    .unwrap_or_else(|| config.system.ocr.default_language.clone()),
                image_width: frame.width,
                image_height: frame.height,
                blocks: Vec::new(),
            });
            let mut ctrl = OcrWindowState::new(initial_ocr, config);
            if let Some(l) = initial_lang {
                ctrl.language_tag = l;
            }
            let (formatted, spans) = if has_cached {
                format_ocr_with_spans(
                    &ctrl.ocr,
                    ctrl.layout,
                    ctrl.remove_spaces,
                    ctrl.punctuation,
                    ctrl.vertical_order,
                )
            } else {
                (String::new(), Vec::new())
            };
            ctrl.text = formatted.clone();
            Self {
                frame,
                ctrl,
                spans,
                qr_results: Vec::new(),
                qr_dismissed: false,
                editor: GlassTextEditor::new(formatted, false),
                viewport: GlassImageViewport::default(),
                is_dark: resolve_dark(config.appearance.theme_mode, dark_override),
                backdrop_active: false,
                is_maximized: false,
                topmost: false,
                splitter_ratio: 0.46,
                font_size: 13.5,
                loading_ocr: !has_cached,
                ocr_elapsed_ms: if has_cached { Some(0) } else { None },
                ocr_error: None,
                shimmer_phase: 0.0,
                caret_visible: true,
                hovered_span: None,
                sel_anchor_span: None,
                sel_focus_span: None,
                dragging_text_on_image: false,
                dragging_pan: None,
                dragging_splitter: false,
                hover: None,
                pressed: None,
                dropdown: None,
                toast: None,
                tts_busy: Arc::new(AtomicBool::new(false)),
                active_gen: Arc::new(AtomicU64::new(1)),
            }
        }

        fn apply_ocr_result(&mut self, ocr: OcrResult, elapsed_ms: u64) {
            self.loading_ocr = false;
            self.ocr_error = None;
            self.ocr_elapsed_ms = Some(elapsed_ms);
            self.ctrl.set_ocr_result(ocr);
            self.rebuild_formatted_spans(true);
        }

        fn rebuild_formatted_spans(&mut self, reset_undo: bool) {
            let (formatted, spans) = format_ocr_with_spans(
                &self.ctrl.ocr,
                self.ctrl.layout,
                self.ctrl.remove_spaces,
                self.ctrl.punctuation,
                self.ctrl.vertical_order,
            );
            self.ctrl.text = formatted.clone();
            self.spans = spans;
            if reset_undo {
                self.editor.set_text_reset(formatted);
            } else {
                self.editor.set_text_preserve_undo(formatted);
            }
            self.sel_anchor_span = None;
            self.sel_focus_span = None;
        }

        fn hit_test_span(&self, ix: f32, iy: f32) -> Option<usize> {
            let mut best: Option<(usize, f32)> = None;
            for (i, sp) in self.spans.iter().enumerate() {
                let b = span_bounds_f(sp);
                let px = 4.0;
                let py = 2.5;
                if ix >= b.x - px && ix <= b.right() + px && iy >= b.y - py && iy <= b.bottom() + py {
                    let cx = b.x + b.width * 0.5;
                    let cy = b.y + b.height * 0.5;
                    let d2 = (ix - cx).powi(2) + (iy - cy).powi(2);
                    if best.is_none_or(|(_, bd)| d2 < bd) {
                        best = Some((i, d2));
                    }
                }
            }
            best.map(|(i, _)| i)
        }

        fn nearest_span_for_drag(&self, ix: f32, iy: f32) -> Option<usize> {
            if let Some(exact) = self.hit_test_span(ix, iy) {
                return Some(exact);
            }
            let mut best: Option<(usize, f32)> = None;
            for (i, sp) in self.spans.iter().enumerate() {
                let b = span_bounds_f(sp);
                let cx = ix.clamp(b.x, b.right());
                let cy = iy.clamp(b.y, b.bottom());
                let d2 = (ix - cx).powi(2) + ((iy - cy) * 2.2).powi(2);
                if best.is_none_or(|(_, bd)| d2 < bd) {
                    best = Some((i, d2));
                }
            }
            best.map(|(i, _)| i)
        }

        fn sync_image_selection_to_editor(&mut self) {
            let (Some(a), Some(b)) = (self.sel_anchor_span, self.sel_focus_span) else {
                return;
            };
            if self.spans.is_empty() {
                return;
            }
            let lo = a.min(b).min(self.spans.len() - 1);
            let hi = a.max(b).min(self.spans.len() - 1);
            let u16_s = self.spans[lo].utf16_start;
            let u16_e = self.spans[hi].utf16_end;
            self.editor.set_selection_u16(u16_s, u16_e);
        }

        fn active_selected_spans(&self) -> Vec<OcrTextSpan> {
            let (lo, hi) = self.editor.sel_u16();
            if hi > lo && !self.spans.is_empty() {
                return find_spans_in_utf16_range(&self.spans, lo, hi);
            }
            if let (Some(a), Some(b)) = (self.sel_anchor_span, self.sel_focus_span)
                && !self.spans.is_empty()
            {
                let s0 = a.min(b).min(self.spans.len() - 1);
                let s1 = a.max(b).min(self.spans.len() - 1);
                return self.spans[s0..=s1].to_vec();
            }
            Vec::new()
        }

        fn lang_display_label(&self) -> &'static str {
            OCR_WINDOW_LANGUAGES
                .iter()
                .find(|(c, _)| c.eq_ignore_ascii_case(&self.ctrl.language_tag))
                .map(|(_, l)| *l)
                .unwrap_or("自动识别")
        }

        fn active_qr(&self) -> Option<&BarcodeResult> {
            if self.qr_dismissed {
                None
            } else {
                self.qr_results.first()
            }
        }

        fn compute_layout(&self, win_w: f32, win_h: f32) -> OcrGlassLayout {
            let total_w = (win_w - SHELL_PAD * 2.0).max(1.0);
            let wrap = total_w < 400.0 && (win_h >= 320.0 || total_w < 376.0);
            let topbar = GRect::new(SHELL_PAD, SHELL_PAD, total_w, if wrap { 78.0 } else { TOPBAR_H });
            let badge = GRect::new(topbar.x + 12.0, topbar.y + 10.0, 26.0, 26.0);

            let cap_sz = if total_w < 400.0 { 26.0 } else { 32.0 };
            let cap_y = topbar.y + (TOPBAR_H - cap_sz) * 0.5;
            let cap_close = GRect::new(topbar.right() - 8.0 - cap_sz, cap_y, cap_sz, cap_sz);
            let cap_max = GRect::new(cap_close.x - 2.0 - cap_sz, cap_y, cap_sz, cap_sz);
            let cap_min = GRect::new(cap_max.x - 2.0 - cap_sz, cap_y, cap_sz, cap_sz);

            let topmost_btn = GRect::new(cap_min.x - 60.0, topbar.y + 9.0, 50.0, 28.0);
            let controls_x = if wrap { topbar.x + 10.0 } else { badge.right() + 10.0 };
            let end = if wrap { topbar.right() - 10.0 } else { topmost_btn.x - 6.0 };
            let row = GRect::new(controls_x, topbar.bottom() - 37.0, end - controls_x, 28.0);
            let [toggle_img_btn, font_dec_btn, font_inc_btn] = glass_row(
                GRect { x: row.x + 76.0, w: row.w - 76.0, ..row }, [76.0, 34.0, 34.0], 5.0, true,
            );
            let lang_x = if wrap || row.w < 390.0 { row.x } else { row.x + 118.0 };
            let lang_btn = GRect::new(lang_x, row.y, (toggle_img_btn.x - lang_x - 6.0).min(126.0), 28.0);
            let status_w = (toggle_img_btn.x - lang_btn.right() - 16.0).clamp(0.0, 146.0);
            let status_pill = GRect::new(lang_btn.right() + 8.0, row.y + 2.0, status_w, 24.0);

            let gap = if win_h < 320.0 { 4.0 } else { 8.0 };
            let mut body_top = topbar.bottom() + gap;
            let (qr_banner, qr_open_btn, qr_copy_btn, qr_dismiss_btn) = if let Some(qr) = self.active_qr() {
                let br = GRect::new(SHELL_PAD, body_top, total_w, 36.0);
                body_top = br.bottom() + gap;
                let dis = GRect::new(br.right() - 32.0, br.y + 6.0, 24.0, 24.0);
                let copy = GRect::new(dis.x - 6.0 - 76.0, br.y + 5.0, 76.0, 26.0);
                let open = if qr.is_url {
                    Some(GRect::new(copy.x - 6.0 - 76.0, br.y + 5.0, 76.0, 26.0))
                } else {
                    None
                };
                (Some(br), open, Some(copy), Some(dis))
            } else {
                (None, None, None, None)
            };

            let body_h = (win_h - SHELL_PAD - body_top).max(1.0);

            let (left_pane, image_canvas, splitter, zoom_hud, zoom_out_btn, zoom_reset_btn, zoom_in_btn, copy_img_btn, right_pane) =
                if self.ctrl.show_original_image {
                    let (lp, sp, rp) = if total_w < 440.0 && body_h >= 320.0 {
                        let h = (body_h * 0.38).round();
                        let lp = GRect::new(SHELL_PAD, body_top, total_w, h);
                        let rp = GRect::new(lp.x, lp.bottom() + PANE_GAP, total_w, body_h - h - PANE_GAP);
                        (lp, None, rp)
                    } else {
                        let available = total_w - PANE_GAP;
                        let min_left = 144.0_f32.min(available * 0.33);
                        let max_left = (available - 286.0).max(min_left);
                        let lw = (total_w * self.splitter_ratio.clamp(0.28, 0.65)).round().clamp(min_left, max_left);
                        let lp = GRect::new(SHELL_PAD, body_top, lw, body_h);
                        let sp = GRect::new(lp.right(), body_top, PANE_GAP, body_h);
                        let rp = GRect::new(sp.right(), body_top, available - lw, body_h);
                        (lp, Some(sp), rp)
                    };
                    let stacked = lp.w < 230.0;
                    let hud_h = if stacked { 62.0 } else { 32.0 };
                    let hud = GRect::new(lp.x + 8.0, lp.bottom() - hud_h - 8.0, (lp.w - 16.0).min(276.0), hud_h);
                    let canvas = GRect::new(lp.x + 8.0, lp.y + 8.0, lp.w - 16.0, (hud.y - lp.y - 14.0).max(1.0));
                    let zoom = GRect::new(hud.x + 4.0, hud.y + 3.0, hud.w - 8.0, 26.0);
                    let [zo, zr, zi] = glass_row(zoom, [28.0, 56.0, 28.0], 4.0, false);
                    let ci = if stacked {
                        GRect { y: zoom.bottom() + 4.0, ..zoom }
                    } else {
                        GRect::new(zi.right() + 8.0, zoom.y, zoom.right() - zi.right() - 8.0, 26.0)
                    };
                    (Some(lp), Some(canvas), sp, Some(hud), Some(zo), Some(zr), Some(zi), Some(ci), rp)
                } else {
                    let rp = GRect::new(SHELL_PAD, body_top, total_w, body_h);
                    (None, None, None, None, None, None, None, None, rp)
                };

            // Right Pane Top Pill Strip (2 tidy rows: formatting + action utilities)
            let pad = if right_pane.w < 420.0 { 8.0 } else { 12.0 };
            let (top, gap, height) = if right_pane.h < 180.0 {
                (4.0, 4.0, 24.0)
            } else {
                (8.0, 6.0, 28.0)
            };
            let strip = GRect::new(right_pane.x + pad, right_pane.y + top, right_pane.w - pad * 2.0, height);
            let widths = if strip.w < 400.0 { [126.0, 48.0, 50.0, 58.0] } else { [212.0, 62.0, 92.0, 94.0] };
            let [layout_seg, spaces_chip, punct_chip, vert_chip] = glass_row(strip, widths, 4.0, false);
            let actions = GRect { y: strip.bottom() + gap, ..strip };
            let [translate_btn, tts_btn, wav_btn] = glass_row(actions, [92.0, 88.0, 84.0], 6.0, false);

            let footer_h = if right_pane.h < 220.0 { 42.0 } else { FOOTER_H };
            let footer_rect = GRect::new(right_pane.x, right_pane.bottom() - footer_h, right_pane.w, footer_h);
            let editor_top = actions.bottom() + gap;
            let editor_rect = GRect::new(strip.x, editor_top, strip.w, (footer_rect.y - editor_top - gap).max(1.0));

            // Reserve selection space so toggling a selection never moves the other buttons.
            let [copy_closes_chip, selection, copy_all_btn, copy_close_btn] = ocr_copy_buttons(footer_rect);
            let copy_sel_btn = self.editor.has_selection().then_some(selection);

            OcrGlassLayout {
                win_w,
                win_h,
                topbar,
                badge,
                lang_btn,
                status_pill,
                toggle_img_btn,
                font_dec_btn,
                font_inc_btn,
                topmost_btn,
                cap_min,
                cap_max,
                cap_close,
                qr_banner,
                qr_open_btn,
                qr_copy_btn,
                qr_dismiss_btn,
                left_pane,
                image_canvas,
                splitter,
                zoom_hud,
                zoom_out_btn,
                zoom_reset_btn,
                zoom_in_btn,
                copy_img_btn,
                right_pane,
                layout_seg,
                spaces_chip,
                punct_chip,
                vert_chip,
                translate_btn,
                tts_btn,
                wav_btn,
                editor_rect,
                footer_rect,
                copy_closes_chip,
                copy_sel_btn,
                copy_all_btn,
                copy_close_btn,
            }
        }

        fn hit_test(&self, l: &OcrGlassLayout, px: f32, py: f32) -> Option<OcrHit> {
            if let Some(ref dd) = self.dropdown {
                if let Some(idx) = dd.hit_item(l.win_w, l.win_h, px, py) {
                    return Some(OcrHit::DropdownItem(idx));
                }
            }
            if l.cap_close.contains(px, py) { return Some(OcrHit::CapClose); }
            if l.cap_max.contains(px, py) { return Some(OcrHit::CapMax); }
            if l.cap_min.contains(px, py) { return Some(OcrHit::CapMin); }
            if l.lang_btn.contains(px, py) { return Some(OcrHit::LangPicker); }
            if l.toggle_img_btn.contains(px, py) { return Some(OcrHit::ToggleImage); }
            if l.font_dec_btn.contains(px, py) { return Some(OcrHit::FontDec); }
            if l.font_inc_btn.contains(px, py) { return Some(OcrHit::FontInc); }
            if l.topmost_btn.contains(px, py) { return Some(OcrHit::Topmost); }

            if l.qr_dismiss_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::QrDismiss); }
            if l.qr_copy_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::QrCopy); }
            if l.qr_open_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::QrOpen); }

            if l.splitter.is_some_and(|r| r.inset(-2.0, 0.0).contains(px, py)) { return Some(OcrHit::Splitter); }
            if l.zoom_out_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::ZoomOut); }
            if l.zoom_reset_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::ZoomReset); }
            if l.zoom_in_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::ZoomIn); }
            if l.copy_img_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::CopyImage); }
            if l.image_canvas.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::ImageCanvas); }

            if l.layout_seg.contains(px, py) {
                let sw = (l.layout_seg.w - 4.0) / 3.0;
                let idx = (((px - (l.layout_seg.x + 2.0)) / sw).floor() as isize).clamp(0, 2) as usize;
                return Some(OcrHit::LayoutSeg(idx));
            }
            if l.spaces_chip.contains(px, py) { return Some(OcrHit::ToggleSpaces); }
            if l.punct_chip.contains(px, py) { return Some(OcrHit::CyclePunct); }
            if l.vert_chip.contains(px, py) { return Some(OcrHit::ToggleVertical); }
            if l.translate_btn.contains(px, py) { return Some(OcrHit::TranslateBtn); }
            if l.tts_btn.contains(px, py) { return Some(OcrHit::TtsBtn); }
            if l.wav_btn.contains(px, py) { return Some(OcrHit::ExportWavBtn); }
            if l.editor_rect.contains(px, py) { return Some(OcrHit::Editor); }
            if l.copy_closes_chip.contains(px, py) { return Some(OcrHit::ToggleCopyCloses); }
            if l.copy_sel_btn.is_some_and(|r| r.contains(px, py)) { return Some(OcrHit::CopySelBtn); }
            if l.copy_all_btn.contains(px, py) { return Some(OcrHit::CopyAllBtn); }
            if l.copy_close_btn.contains(px, py) { return Some(OcrHit::CopyAndCloseBtn); }
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_ocr_glass_frame(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        dwrite: &IDWriteFactory,
        fonts: &GlassFonts,
        state: &mut OcrGlassState,
        layout: &OcrGlassLayout,
        img_bmp: Option<&ID2D1Bitmap>,
        scale: f32,
        use_acrylic: bool,
    ) -> Result<(), FeatureWindowError> {
        let theme = GTheme::resolve(state.is_dark);
        let white = GColor::rgb(255, 255, 255);
        unsafe {
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();

            // 1. Ambient Liquid Glass Shell
            draw_glass_shell_bg(rt, cache, &theme, layout.win_w, layout.win_h, scale, use_acrylic);

            // 2. Topbar Glass Pill Header
            draw_glass_pane(rt, cache, &theme, layout.topbar, false, scale);
            // Purple OCR macOS squircle icon
            let br = layout.badge;
            draw_g_shadow(rt, cache, br, 7.0, 1.5, 1.5, GColor::rgba(0, 0, 0, 0.25));
            if let Some(ref bg) = cache.badge_purple_grad {
                bg.SetStartPoint(g_pt!(br.x, br.y));
                bg.SetEndPoint(g_pt!(br.x, br.bottom()));
                rt.FillRoundedRectangle(&br.to_rounded(7.0), bg);
            }
            draw_g_specular_top(rt, cache, br, 5.0, GColor::rgba(255, 255, 255, 0.42), scale);
            cache.draw_text(rt, "文", &fonts.badge_center, br, white);

            if layout.lang_btn.y > br.bottom() || layout.lang_btn.x > br.right() + 112.0 {
                cache.draw_text(
                    rt,
                    "文字识别 (OCR)",
                    &fonts.title,
                    GRect::new(br.right() + 10.0, layout.topbar.y, (layout.topmost_btn.x - br.right() - 16.0).min(108.0), TOPBAR_H),
                    theme.text_ink,
                );
            }

            // Language picker pill
            let lang_lbl = format!("{} ▾", state.lang_display_label());
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.lang_btn,
                &lang_lbl,
                if state.dropdown.is_some() { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(OcrHit::LangPicker),
                state.pressed == Some(OcrHit::LangPicker),
                true,
                scale,
            );

            // Live status metric pill
            let status_txt = if state.loading_ocr {
                "离线 OCR 识别中…".to_string()
            } else if state.ocr_error.is_some() {
                "识别遇到问题".to_string()
            } else {
                let chars = state.editor.text.chars().filter(|c| !c.is_whitespace()).count();
                match state.ocr_elapsed_ms {
                    Some(ms) if ms > 0 => format!("{chars} 字 · {ms} ms"),
                    _ => format!("{chars} 字 · 缓存瞬开"),
                }
            };
            let st_bg = if state.loading_ocr {
                theme.accent_soft
            } else if state.ocr_error.is_some() {
                theme.status_danger.with_alpha(0.15)
            } else {
                theme.panel_alt
            };
            let st_fg = if state.loading_ocr {
                theme.accent
            } else if state.ocr_error.is_some() {
                theme.status_danger
            } else {
                theme.text_muted
            };
            if layout.status_pill.w >= 48.0 {
                rt.FillRoundedRectangle(&layout.status_pill.to_rounded(12.0), cache.brush(st_bg));
                cache.draw_text(rt, &status_txt, &fonts.pill_bold, layout.status_pill, st_fg);
            }

            // Topbar right utilities
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.toggle_img_btn,
                if layout.toggle_img_btn.w < 60.0 {
                    if state.ctrl.show_original_image { "隐藏" } else { "原图" }
                } else if state.ctrl.show_original_image { "隐藏原图" } else { "显示原图" },
                GPillVariant::Secondary,
                state.hover == Some(OcrHit::ToggleImage),
                state.pressed == Some(OcrHit::ToggleImage),
                true,
                scale,
            );
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.font_dec_btn,
                "A-",
                GPillVariant::Secondary,
                state.hover == Some(OcrHit::FontDec),
                state.pressed == Some(OcrHit::FontDec),
                true,
                scale,
            );
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.font_inc_btn,
                "A+",
                GPillVariant::Secondary,
                state.hover == Some(OcrHit::FontInc),
                state.pressed == Some(OcrHit::FontInc),
                true,
                scale,
            );
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.topmost_btn,
                "置顶",
                if state.topmost { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(OcrHit::Topmost),
                state.pressed == Some(OcrHit::Topmost),
                true,
                scale,
            );
            let cap_hov = match state.hover {
                Some(OcrHit::CapMin) => Some(0),
                Some(OcrHit::CapMax) => Some(1),
                Some(OcrHit::CapClose) => Some(2),
                _ => None,
            };
            draw_g_caption_buttons(
                rt,
                cache,
                &theme,
                layout.cap_min,
                layout.cap_max,
                layout.cap_close,
                cap_hov,
                state.is_maximized,
                scale,
            );

            // 3. Optional Clickable QR Banner
            if let (Some(br), Some(qr)) = (layout.qr_banner, state.active_qr()) {
                rt.FillRoundedRectangle(&br.to_rounded(11.0), cache.brush(theme.status_ok.with_alpha(if theme.is_dark { 0.14 } else { 0.11 })));
                rt.DrawRoundedRectangle(&br.inset(0.5, 0.5).to_rounded(10.5), cache.brush(theme.status_ok.with_alpha(0.42)), 1.0, None);
                draw_g_specular_top(rt, cache, br, 9.0, GColor::rgba(255, 255, 255, 0.25), scale);
                let qr_tag = GRect::new(br.x + 10.0, br.y + 7.0, 56.0, 22.0);
                rt.FillRoundedRectangle(&qr_tag.to_rounded(11.0), cache.brush(theme.status_ok.with_alpha(0.24)));
                cache.draw_text(rt, "二维码", &fonts.pill_bold, qr_tag, theme.status_ok);
                let text_right = layout
                    .qr_open_btn
                    .or(layout.qr_copy_btn)
                    .map(|r| r.x - 10.0)
                    .unwrap_or(br.right() - 12.0);
                let payload_r = GRect::new(qr_tag.right() + 10.0, br.y, (text_right - qr_tag.right() - 10.0).max(0.0), br.h);
                cache.draw_text(rt, &qr.payload, &fonts.small_med, payload_r, theme.text_ink);

                if let Some(or) = layout.qr_open_btn {
                    draw_g_pill_btn(rt, cache, fonts, &theme, or, "打开链接", GPillVariant::OkSoft, state.hover == Some(OcrHit::QrOpen), state.pressed == Some(OcrHit::QrOpen), true, scale);
                }
                if let Some(cr) = layout.qr_copy_btn {
                    draw_g_pill_btn(rt, cache, fonts, &theme, cr, "复制内容", GPillVariant::Secondary, state.hover == Some(OcrHit::QrCopy), state.pressed == Some(OcrHit::QrCopy), true, scale);
                }
                if let Some(dr) = layout.qr_dismiss_btn {
                    draw_g_pill_btn(rt, cache, fonts, &theme, dr, "×", GPillVariant::Ghost, state.hover == Some(OcrHit::QrDismiss), state.pressed == Some(OcrHit::QrDismiss), true, scale);
                }
            }

            // 4. Left GPU Direct2D Interactive Image Canvas (WeChat / macOS Live Text)
            if let (Some(lp), Some(canvas)) = (layout.left_pane, layout.image_canvas) {
                draw_glass_pane(rt, cache, &theme, lp, true, scale);
                rt.PushAxisAlignedClip(&canvas.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);

                if let Some(bmp) = img_bmp {
                    state.viewport.paint_bitmap(rt, cache, &theme, canvas, bmp, state.frame.width, state.frame.height);
                }

                if state.loading_ocr {
                    draw_g_image_scan_shimmer(rt, cache, &theme, canvas, state.shimmer_phase);
                } else {
                    let selected_spans = state.active_selected_spans();
                    // Subtle whisper underlines on recognized text boxes (never visually noisy!)
                    let whisper_col = theme.accent.with_alpha(if theme.is_dark { 0.24 } else { 0.20 });
                    let hover_fill = theme.accent.with_alpha(if theme.is_dark { 0.19 } else { 0.13 });
                    let sel_fill = theme.accent.with_alpha(if theme.is_dark { 0.36 } else { 0.26 });
                    let sel_bd = theme.accent.with_alpha(0.82);

                    for (i, sp) in state.spans.iter().enumerate() {
                        let sr = state.viewport.image_rect_to_screen(
                            canvas,
                            state.frame.width,
                            state.frame.height,
                            span_bounds_f(sp),
                        );
                        if sr.right() < canvas.x || sr.x > canvas.right() || sr.bottom() < canvas.y || sr.y > canvas.bottom() {
                            continue;
                        }
                        if state.hovered_span == Some(i) {
                            let pad_r = sr.inset(-2.0, -1.5);
                            rt.FillRoundedRectangle(&pad_r.to_rounded(3.5), cache.brush(hover_fill));
                            rt.DrawRoundedRectangle(&pad_r.to_rounded(3.5), cache.brush(theme.accent.with_alpha(0.55)), 1.0, None);
                        } else {
                            let uy = g_snap(sr.bottom() + 0.5, scale);
                            rt.DrawLine(g_pt!(sr.x, uy), g_pt!(sr.right(), uy), cache.brush(whisper_col), 1.0, None);
                        }
                    }

                    // Active bidirectional selection highlight capsules
                    for sp in &selected_spans {
                        let sr = state.viewport.image_rect_to_screen(
                            canvas,
                            state.frame.width,
                            state.frame.height,
                            span_bounds_f(sp),
                        );
                        let pad_r = sr.inset(-2.0, -1.5);
                        rt.FillRoundedRectangle(&pad_r.to_rounded(3.5), cache.brush(sel_fill));
                        rt.DrawRoundedRectangle(&pad_r.to_rounded(3.5), cache.brush(sel_bd), 1.2, None);
                    }
                }

                // Green corner brackets on any detected QR code on the image
                if let Some(qr) = state.active_qr()
                    && qr.bounds.width > 4.0
                    && qr.bounds.height > 4.0
                {
                    let qr_r = state.viewport.image_rect_to_screen(canvas, state.frame.width, state.frame.height, qr.bounds);
                    let arm = (qr_r.w.min(qr_r.h) * 0.24).clamp(6.0, 18.0);
                    let gb = cache.brush(theme.status_ok);
                    let st = cache.round_stroke.as_ref();
                    // TL
                    rt.DrawLine(g_pt!(qr_r.x, qr_r.y + arm), g_pt!(qr_r.x, qr_r.y), gb, 2.2, st);
                    rt.DrawLine(g_pt!(qr_r.x, qr_r.y), g_pt!(qr_r.x + arm, qr_r.y), gb, 2.2, st);
                    // TR
                    rt.DrawLine(g_pt!(qr_r.right() - arm, qr_r.y), g_pt!(qr_r.right(), qr_r.y), gb, 2.2, st);
                    rt.DrawLine(g_pt!(qr_r.right(), qr_r.y), g_pt!(qr_r.right(), qr_r.y + arm), gb, 2.2, st);
                    // BL
                    rt.DrawLine(g_pt!(qr_r.x, qr_r.bottom() - arm), g_pt!(qr_r.x, qr_r.bottom()), gb, 2.2, st);
                    rt.DrawLine(g_pt!(qr_r.x, qr_r.bottom()), g_pt!(qr_r.x + arm, qr_r.bottom()), gb, 2.2, st);
                    // BR
                    rt.DrawLine(g_pt!(qr_r.right() - arm, qr_r.bottom()), g_pt!(qr_r.right(), qr_r.bottom()), gb, 2.2, st);
                    rt.DrawLine(g_pt!(qr_r.right(), qr_r.bottom() - arm), g_pt!(qr_r.right(), qr_r.bottom()), gb, 2.2, st);
                }

                rt.PopAxisAlignedClip();

                // Bottom-Left Floating Zoom HUD Pill
                if let Some(hud) = layout.zoom_hud {
                    rt.FillRoundedRectangle(&hud.to_rounded(16.0), cache.brush(theme.popover_bg.with_alpha(0.86)));
                    rt.DrawRoundedRectangle(&hud.inset(0.5, 0.5).to_rounded(15.5), cache.brush(theme.card_border_strong), 0.9, None);
                    if let Some(r) = layout.zoom_out_btn {
                        draw_g_pill_btn(rt, cache, fonts, &theme, r, "−", GPillVariant::Ghost, state.hover == Some(OcrHit::ZoomOut), state.pressed == Some(OcrHit::ZoomOut), true, scale);
                    }
                    if let Some(r) = layout.zoom_reset_btn {
                        let ztxt = format!("{:.0}%", state.viewport.zoom * 100.0);
                        draw_g_pill_btn(rt, cache, fonts, &theme, r, &ztxt, GPillVariant::Ghost, state.hover == Some(OcrHit::ZoomReset), state.pressed == Some(OcrHit::ZoomReset), true, scale);
                    }
                    if let Some(r) = layout.zoom_in_btn {
                        draw_g_pill_btn(rt, cache, fonts, &theme, r, "+", GPillVariant::Ghost, state.hover == Some(OcrHit::ZoomIn), state.pressed == Some(OcrHit::ZoomIn), true, scale);
                    }
                    if let Some(r) = layout.copy_img_btn {
                        draw_g_pill_btn(rt, cache, fonts, &theme, r, "复制原图", GPillVariant::Secondary, state.hover == Some(OcrHit::CopyImage), state.pressed == Some(OcrHit::CopyImage), true, scale);
                    }
                }
            }

            // Draggable splitter subtle grip pill
            if let Some(sp) = layout.splitter {
                let active = state.hover == Some(OcrHit::Splitter) || state.dragging_splitter;
                let grip = GRect::new(sp.x + 3.5, sp.y + sp.h * 0.5 - 22.0, 3.0, 44.0);
                rt.FillRoundedRectangle(
                    &grip.to_rounded(1.5),
                    cache.brush(if active { theme.accent } else { theme.card_border_strong }),
                );
            }

            // 5. Right Liquid Glass Control & Editable Text Pane
            draw_glass_pane(rt, cache, &theme, layout.right_pane, false, scale);

            // Formatting segmented pill (`智能分段 | 合并换行 | 保留换行`)
            let seg_idx = match state.ctrl.layout {
                OcrLayoutMode::SmartParagraph => 0,
                OcrLayoutMode::MergeLines => 1,
                OcrLayoutMode::PreserveLines => 2,
            };
            let seg_hov = match state.hover {
                Some(OcrHit::LayoutSeg(i)) => Some(i),
                _ => None,
            };
            draw_g_segmented(
                rt,
                cache,
                fonts,
                &theme,
                layout.layout_seg,
                if layout.layout_seg.w < 180.0 { &["智能", "合并", "保留"] } else { &["智能分段", "合并换行", "保留换行"] },
                seg_idx,
                seg_hov,
                scale,
            );
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.spaces_chip,
                if layout.spaces_chip.w < 42.0 { "去空" } else { "去空格" },
                if state.ctrl.remove_spaces { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(OcrHit::ToggleSpaces),
                state.pressed == Some(OcrHit::ToggleSpaces),
                true,
                scale,
            );
            let punct_lbl = match state.ctrl.punctuation {
                PunctuationMode::KeepOriginal => if layout.punct_chip.w < 72.0 { "原样" } else { "标点: 原样" },
                PunctuationMode::HalfWidthAscii => if layout.punct_chip.w < 72.0 { "半角" } else { "标点: 半角" },
                PunctuationMode::FullWidthCjk => if layout.punct_chip.w < 72.0 { "全角" } else { "标点: 全角" },
            };
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.punct_chip,
                punct_lbl,
                if state.ctrl.punctuation != PunctuationMode::KeepOriginal { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(OcrHit::CyclePunct),
                state.pressed == Some(OcrHit::CyclePunct),
                true,
                scale,
            );
            let vert_lbl = if state.ctrl.vertical_order == VerticalOrder::RightToLeft {
                if layout.vert_chip.w < 78.0 { "右→左" } else { "竖排: 右→左" }
            } else {
                if layout.vert_chip.w < 78.0 { "左→右" } else { "竖排: 左→右" }
            };
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.vert_chip,
                vert_lbl,
                GPillVariant::Secondary,
                state.hover == Some(OcrHit::ToggleVertical),
                state.pressed == Some(OcrHit::ToggleVertical),
                true,
                scale,
            );

            // Row 2 action utility pills (`翻译此段`, `朗读 TTS`, `导出 WAV`)
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.translate_btn,
                "翻译此段",
                GPillVariant::AccentSoft,
                state.hover == Some(OcrHit::TranslateBtn),
                state.pressed == Some(OcrHit::TranslateBtn),
                true,
                scale,
            );
            let tts_lbl = if state.tts_busy.load(Ordering::Relaxed) { "朗读中…" } else { "朗读 TTS" };
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.tts_btn,
                tts_lbl,
                GPillVariant::Secondary,
                state.hover == Some(OcrHit::TtsBtn),
                state.pressed == Some(OcrHit::TtsBtn),
                true,
                scale,
            );
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.wav_btn,
                "导出 WAV",
                GPillVariant::Secondary,
                state.hover == Some(OcrHit::ExportWavBtn),
                state.pressed == Some(OcrHit::ExportWavBtn),
                true,
                scale,
            );

            // Right Editor OR Animated Liquid Glass Shimmer Skeleton
            if state.loading_ocr {
                rt.FillRoundedRectangle(
                    &layout.editor_rect.to_rounded(12.0),
                    cache.brush(theme.surface_bg.with_alpha(if theme.is_dark { 0.85 } else { 0.94 })),
                );
                rt.DrawRoundedRectangle(
                    &layout.editor_rect.inset(0.5, 0.5).to_rounded(11.5),
                    cache.brush(theme.card_border),
                    1.0,
                    None,
                );
                draw_g_shimmer_skeleton(
                    rt,
                    cache,
                    fonts,
                    &theme,
                    layout.editor_rect,
                    state.shimmer_phase,
                    "正在调用 Windows 离线文字识别引擎…",
                );
            } else {
                let ph = state
                    .ocr_error
                    .as_deref()
                    .unwrap_or("未检测到可识别文本，可尝试切换左上角识别语言。");
                state.editor.paint(
                    rt,
                    cache,
                    dwrite,
                    fonts,
                    &theme,
                    layout.editor_rect,
                    state.font_size,
                    state.caret_visible,
                    ph,
                );
            }

            // Right Pane Sticky Bottom Footer
            let fy = g_snap(layout.footer_rect.y, scale);
            rt.DrawLine(
                g_pt!(layout.right_pane.x + 1.0, fy),
                g_pt!(layout.right_pane.right() - 1.0, fy),
                cache.brush(theme.card_border),
                1.0,
                None,
            );
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.copy_closes_chip,
                if layout.copy_closes_chip.w < 88.0 {
                    if state.ctrl.copy_all_closes { "✓ 即关" } else { "复制即关" }
                } else if state.ctrl.copy_all_closes { "✓ 复制后关闭" } else { "复制后关闭" },
                if state.ctrl.copy_all_closes { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(OcrHit::ToggleCopyCloses),
                state.pressed == Some(OcrHit::ToggleCopyCloses),
                true,
                scale,
            );

            // Selection counter hint in footer middle
            let sel_txt = state.editor.selected_text();
            let count_hint = if !sel_txt.is_empty() {
                format!("已选 {} 字 · Ctrl+L 布局", sel_txt.chars().count())
            } else {
                "拖选左侧原图或右侧文本 · Ctrl+L".to_string()
            };
            let hint_right = layout
                .copy_sel_btn
                .map(|r| r.x - 8.0)
                .unwrap_or(layout.copy_all_btn.x - 8.0);
            let hint_r = GRect::new(
                layout.copy_closes_chip.right() + 10.0,
                layout.footer_rect.y,
                (hint_right - (layout.copy_closes_chip.right() + 10.0)).max(20.0),
                layout.footer_rect.h,
            );
            if hint_r.w > 60.0 {
                cache.draw_text(rt, &count_hint, &fonts.subtitle, hint_r, theme.text_subtle);
            }

            if let Some(sr) = layout.copy_sel_btn {
                draw_g_pill_btn(rt, cache, fonts, &theme, sr, if sr.w < 56.0 { "选中" } else { "复制选中" }, GPillVariant::AccentSoft, state.hover == Some(OcrHit::CopySelBtn), state.pressed == Some(OcrHit::CopySelBtn), true, scale);
            }
            draw_g_pill_btn(rt, cache, fonts, &theme, layout.copy_all_btn, if layout.copy_all_btn.w < 56.0 { "全文" } else { "复制全文" }, GPillVariant::Secondary, state.hover == Some(OcrHit::CopyAllBtn), state.pressed == Some(OcrHit::CopyAllBtn), true, scale);
            draw_g_pill_btn(rt, cache, fonts, &theme, layout.copy_close_btn, if layout.copy_close_btn.w < 68.0 { "复制关闭" } else { "复制并关闭" }, GPillVariant::PrimaryGlass, state.hover == Some(OcrHit::CopyAndCloseBtn), state.pressed == Some(OcrHit::CopyAndCloseBtn), true, scale);

            // 6. Floating Language Dropdown (if open)
            if let Some(ref dd) = state.dropdown {
                let hov_opt = match state.hover {
                    Some(OcrHit::DropdownItem(i)) => Some(i),
                    _ => None,
                };
                dd.paint(rt, cache, fonts, &theme, layout.win_w, layout.win_h, hov_opt, scale);
            }

            // 7. Floating Toast
            if let Some(ref toast) = state.toast {
                draw_g_toast(rt, cache, fonts, &theme, layout.win_w, layout.footer_rect.y, toast);
            }

            rt.EndDraw(None, None)
                .map_err(|e| FeatureWindowError::Window(format!("OCR EndDraw: {e}")))?;
        }
        Ok(())
    }

    struct OcrReadyPayload {
        result: Result<OcrResult, String>,
        elapsed_ms: u64,
    }

    fn spawn_ocr_bg_worker(
        hwnd: HWND,
        frame: RgbaFrame,
        lang_tag: String,
        gen_id: u64,
        active_gen: Arc<AtomicU64>,
        run_ocr: bool,
        run_qr: bool,
    ) {
        let hwnd_raw = hwnd.0 as usize;
        if run_qr {
            let qr_frame = frame.clone();
            let qr_gen = Arc::clone(&active_gen);
            std::thread::spawn(move || {
                let found = scan_qr_fast(&qr_frame);
                if qr_gen.load(Ordering::Acquire) != gen_id {
                    return;
                }
                let h = HWND(hwnd_raw as *mut c_void);
                let boxed = Box::into_raw(Box::new(found));
                let ok = unsafe {
                    IsWindow(Some(h)).as_bool()
                        && PostMessageW(
                            Some(h),
                            WM_APP_OCR_QR_READY,
                            WPARAM(gen_id as usize),
                            LPARAM(boxed as isize),
                        )
                        .is_ok()
                };
                if !ok {
                    unsafe { drop(Box::from_raw(boxed)); }
                }
            });
        }
        if run_ocr {
            std::thread::spawn(move || {
                let t0 = Instant::now();
                let lang_opt = (lang_tag != "auto" && !lang_tag.is_empty()).then_some(lang_tag.as_str());
                let res = WinRtOcrEngine::new()
                    .recognize(&frame, lang_opt)
                    .map_err(|e| e.to_string());
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                if active_gen.load(Ordering::Acquire) != gen_id {
                    return;
                }
                let h = HWND(hwnd_raw as *mut c_void);
                let boxed = Box::into_raw(Box::new(OcrReadyPayload { result: res, elapsed_ms }));
                let ok = unsafe {
                    IsWindow(Some(h)).as_bool()
                        && PostMessageW(
                            Some(h),
                            WM_APP_OCR_READY,
                            WPARAM(gen_id as usize),
                            LPARAM(boxed as isize),
                        )
                        .is_ok()
                };
                if !ok {
                    unsafe { drop(Box::from_raw(boxed)); }
                }
            });
        }
    }

    /// Drains any back-to-back queued `WM_MOUSEWHEEL` messages for `hwnd` and returns the combined
    /// notch count (`total_delta / 120.0`), eliminating queued multi-tick wheel choppiness.
    unsafe fn coalesce_wheel_steps(hwnd: HWND, initial_delta: f32) -> f32 {
        let mut total = initial_delta;
        let mut extra = MSG::default();
        while unsafe {
            PeekMessageW(&mut extra, Some(hwnd), WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE).as_bool()
        } {
            let d = ((extra.wParam.0 >> 16) & 0xFFFF) as i16 as f32;
            total += d;
        }
        total / 120.0
    }

    /// Coalesces burst `WM_MOUSEMOVE` messages for `hwnd` inside a modal message loop, keeping the
    /// most recent cursor position so 1000 Hz+ mice never backlog behind older moves.
    unsafe fn coalesce_mousemove_msg(hwnd: HWND, msg: &mut MSG) {
        if msg.message == WM_MOUSEMOVE && msg.hwnd == hwnd {
            let mut next = MSG::default();
            while unsafe {
                PeekMessageW(&mut next, Some(hwnd), WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE).as_bool()
            } {
                *msg = next;
            }
        }
    }

    struct LiveOcrWindow {
        state: OcrGlassState,
        layout: OcrGlassLayout,
        dpi: f32,
        w_dip: f32,
        h_dip: f32,
        renderer: Option<GlassRenderer>,
        pending: VecDeque<DeferredOcrAction>,
        closed: bool,
        tracking_mouse: bool,
        anim_active: bool,
        last_anim_tick: Option<Instant>,
        cur_arrow: HCURSOR,
        cur_hand: HCURSOR,
        cur_ibeam: HCURSOR,
        cur_sizewe: HCURSOR,
        cur_sizeall: HCURSOR,
    }

    impl LiveOcrWindow {
        fn rebuild_layout(&mut self) {
            self.layout = self.state.compute_layout(self.w_dip, self.h_dip);
        }

        /// O(1) footer update when editor selection toggles between empty/non-empty —
        /// avoids rebuilding the full window layout on every OCR drag move or keystroke!
        fn sync_copy_sel_btn(&mut self) {
            let want = self.state.editor.has_selection();
            if want == self.layout.copy_sel_btn.is_some() {
                return;
            }
            self.layout.copy_sel_btn = want.then(|| ocr_copy_buttons(self.layout.footer_rect)[1]);
        }

        fn ensure_anim_timer(&mut self, hwnd: HWND) {
            let need = self.state.viewport.is_animating() || self.state.editor.is_scroll_animating();
            if need && !self.anim_active {
                self.anim_active = true;
                self.last_anim_tick = Some(Instant::now());
                unsafe {
                    let _ = SetTimer(Some(hwnd), TIMER_ANIM_ID, 8, None);
                }
            } else if !need && self.anim_active {
                self.anim_active = false;
                self.last_anim_tick = None;
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_ANIM_ID);
                }
            }
        }

        fn invalidate(&self, hwnd: HWND) {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }

        fn show_toast(&mut self, hwnd: HWND, msg: impl Into<String>, tone: GTone) {
            self.state.toast = Some(GlassToast {
                message: msg.into(),
                tone,
                expires_at: Instant::now() + Duration::from_millis(2100),
            });
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_TOAST_ID, 2200, None);
            }
        }

        fn sync_timers(&self, hwnd: HWND) {
            unsafe {
                if self.state.loading_ocr {
                    let _ = SetTimer(Some(hwnd), TIMER_SHIMMER_ID, 33, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
                }
                if self.state.editor.focused {
                    let _ = SetTimer(Some(hwnd), TIMER_CARET_ID, 530, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_CARET_ID);
                }
            }
        }

        fn paint_now(&mut self) {
            let Some(ref mut r) = self.renderer else { return };
            let Some(rt) = r.render_target() else { return };
            if r.cache.is_none() {
                r.cache = unsafe { GlassBrushCache::create(&rt, &r.d2d1_factory) };
            }
            let Some(ref mut cache) = r.cache else { return };
            let bmp = r.bitmaps.first().and_then(|b| b.as_ref());
            let scale = (self.dpi / 96.0).max(1.0);
            let use_acrylic = self.state.backdrop_active;
            let _ = paint_ocr_glass_frame(
                &rt,
                cache,
                &r.dwrite_factory,
                &r.fonts,
                &mut self.state,
                &self.layout,
                bmp,
                scale,
                use_acrylic,
            );
            r.present();
        }

        fn trigger_language_reocr(&mut self, hwnd: HWND, code: &str, label: &str) {
            self.state.ctrl.language_tag = code.to_string();
            self.state.loading_ocr = true;
            self.state.ocr_error = None;
            self.state.shimmer_phase = 0.0;
            let gen_id = self.state.active_gen.fetch_add(1, Ordering::AcqRel) + 1;
            self.sync_timers(hwnd);
            self.show_toast(hwnd, format!("正在使用「{label}」后台重新识别…"), GTone::Accent);
            spawn_ocr_bg_worker(
                hwnd,
                self.state.frame.clone(),
                code.to_string(),
                gen_id,
                Arc::clone(&self.state.active_gen),
                true,
                false,
            );
        }
    }

    pub(super) fn open_ocr_window_async_impl(
        mut source: OcrAsyncSource<'_>,
        config: &AppConfig,
    ) -> Result<OcrWindowOutcome, FeatureWindowError> {
        let on_translate = source.on_translate_text.take();
        let frame = source.frame;
        let cached_ocr = source.cached_ocr;
        let initial_lang = source.initial_lang;
        let font_pref = config.appearance.theme_font.clone();

        unsafe {
            let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let com_owned = com_hr.is_ok();
            if !com_owned && com_hr != RPC_E_CHANGED_MODE {
                return Err(FeatureWindowError::Window(format!("CoInitializeEx: {com_hr:?}")));
            }
            let res = run_ocr_window_inner(
                frame,
                cached_ocr,
                initial_lang,
                on_translate,
                config,
                &font_pref,
            );
            if com_owned {
                CoUninitialize();
            }
            res
        }
    }

    unsafe fn run_ocr_window_inner(
        frame: RgbaFrame,
        cached_ocr: Option<OcrResult>,
        initial_lang: Option<String>,
        mut on_translate: Option<crate::ui_contract::OcrTranslateCallback<'_>>,
        config: &AppConfig,
        font_pref: &str,
    ) -> Result<OcrWindowOutcome, FeatureWindowError> {
        unsafe {
            let (hwnd, mut renderer, supports_alpha, dpi, w_dip, h_dip) =
                create_frameless_glass_window(
                    "SwiftPin_LiquidGlassOcr_v2",
                    "Pip 点影 — 文字识别 (OCR)",
                    ocr_glass_wnd_proc,
                    OCR_DEFAULT_W,
                    OCR_DEFAULT_H,
                    font_pref,
                    1,
                )?;

            // Upload screenshot ONCE onto GPU ID2D1Bitmap1 (< 2 ms)
            renderer.upload_slot(0, &frame);

            let mut state = OcrGlassState::new(frame.clone(), cached_ocr, initial_lang, config, None);
            let acrylic_ok = supports_alpha && apply_glass_dwm_chrome(hwnd, state.is_dark, true);
            state.backdrop_active = acrylic_ok;
            if !acrylic_ok {
                let _ = apply_glass_dwm_chrome(hwnd, state.is_dark, false);
            }
            let layout = state.compute_layout(w_dip, h_dip);
            let needs_ocr = state.loading_ocr;
            let init_lang_tag = state.ctrl.language_tag.clone();
            let active_gen = Arc::clone(&state.active_gen);
            let gen_id = active_gen.load(Ordering::Acquire);

            let live_raw = Box::into_raw(Box::new(RefCell::new(LiveOcrWindow {
                state,
                layout,
                dpi,
                w_dip,
                h_dip,
                renderer: Some(renderer),
                pending: VecDeque::new(),
                closed: false,
                tracking_mouse: false,
                anim_active: false,
                last_anim_tick: None,
                cur_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                cur_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                cur_ibeam: LoadCursorW(None, IDC_IBEAM).unwrap_or_default(),
                cur_sizewe: LoadCursorW(None, IDC_SIZEWE).unwrap_or_default(),
                cur_sizeall: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
            })));
            let cell: &RefCell<LiveOcrWindow> = &*live_raw;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, live_raw as isize);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            {
                let mut w = cell.borrow_mut();
                w.sync_timers(hwnd);
                w.paint_now();
            }
            let _ = ShowWindow(hwnd, SW_SHOW);

            // Spawn background OCR + parallel fast QR worker AFTER window is already painted & visible (< 12 ms!)
            spawn_ocr_bg_worker(hwnd, frame, init_lang_tag, gen_id, active_gen, needs_ocr, true);

            let mut msg = MSG::default();
            while !cell.borrow().closed {
                let ret = GetMessageW(&mut msg, None, 0, 0).0;
                if ret == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                    break;
                }
                if ret < 0 {
                    break;
                }
                coalesce_mousemove_msg(hwnd, &mut msg);
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);

                // Drain deferred actions strictly OUTSIDE RefCell borrows!
                while let Some(act) = { cell.borrow_mut().pending.pop_front() } {
                    match act {
                        DeferredOcrAction::Minimize => {
                            let _ = ShowWindow(hwnd, SW_MINIMIZE);
                        }
                        DeferredOcrAction::ToggleMaximize => {
                            if IsZoomed(hwnd).as_bool() {
                                let _ = ShowWindow(hwnd, SW_RESTORE);
                            } else {
                                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                            }
                        }
                        DeferredOcrAction::ToggleTopmost => {
                            let top = cell.borrow().state.topmost;
                            let _ = SetWindowPos(
                                hwnd,
                                Some(if top { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                        DeferredOcrAction::OpenQrUrl(url) => {
                            open_url_win32(hwnd, &url);
                        }
                        DeferredOcrAction::TranslateText(text, ocr_opt) => {
                            if let Some(ref mut cb) = on_translate {
                                cb(text, ocr_opt);
                            } else {
                                let fr = cell.borrow().state.frame.clone();
                                let tr_src = TranslateAsyncSource::new(fr, config.system.proxy.clone())
                                    .with_cached_ocr(ocr_opt)
                                    .with_initial_source_text(Some(text));
                                let _ = open_translation_window_async_impl(tr_src, config);
                            }
                        }
                        DeferredOcrAction::ExportWav => {
                            if let Some(path) = browse_save_file(
                                hwnd,
                                "WAV 音频文件 (*.wav)\0*.wav\0\0",
                                "wav",
                                "ocr_speech.wav",
                            ) {
                                let mut w = cell.borrow_mut();
                                w.state.ctrl.text = w.state.editor.text.clone();
                                let lang = w.state.ctrl.language_tag.clone();
                                match w.state.ctrl.save_tts_wav(&path, &lang) {
                                    Ok(n) => w.show_toast(hwnd, format!("已导出语音 WAV ({} KB) ✓", n.div_ceil(1024)), GTone::Ok),
                                    Err(e) => w.show_toast(hwnd, format!("导出 WAV 失败：{e}"), GTone::Danger),
                                }
                                w.invalidate(hwnd);
                            }
                        }
                        DeferredOcrAction::CopyImageToClipboard => {
                            let fr = cell.borrow().state.frame.clone();
                            let _ = write_image_to_clipboard(
                                &fr,
                                ClipboardImageFileMode::Disabled,
                                None,
                                &std::env::temp_dir(),
                            );
                            let mut w = cell.borrow_mut();
                            w.show_toast(hwnd, "已复制原图到剪贴板 ✓", GTone::Ok);
                            w.invalidate(hwnd);
                        }
                    }
                }
            }

            // Strict zero-idle-RAM teardown: cancel in-flight workers -> kill timers -> drop ALL COM/D2D/DWrite -> DestroyWindow!
            let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
            let _ = KillTimer(Some(hwnd), TIMER_CARET_ID);
            let _ = KillTimer(Some(hwnd), TIMER_TOAST_ID);
            let _ = KillTimer(Some(hwnd), TIMER_ANIM_ID);
            {
                let mut w = cell.borrow_mut();
                w.state.active_gen.fetch_add(1, Ordering::AcqRel);
                w.state.editor.clear_com();
                w.renderer = None;
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            let live = Box::from_raw(live_raw).into_inner();
            Ok(live.state.ctrl.outcome)
        }
    }

    unsafe extern "system" fn ocr_glass_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if msg == WM_NCCALCSIZE && wparam.0 != 0 {
                if IsZoomed(hwnd).as_bool() {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    let monitor = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONEAREST);
                    params.rgrc[0] = glass_work_area(monitor);
                }
                return LRESULT(0);
            }
            if msg == WM_ERASEBKGND {
                return LRESULT(1);
            }
            // Always reclaim posted Box payloads even if userdata is gone!
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<LiveOcrWindow>;
            if ptr.is_null() {
                if msg == WM_APP_OCR_READY && lparam.0 != 0 {
                    drop(Box::from_raw(lparam.0 as *mut OcrReadyPayload));
                    return LRESULT(0);
                }
                if msg == WM_APP_OCR_QR_READY && lparam.0 != 0 {
                    drop(Box::from_raw(lparam.0 as *mut Vec<BarcodeResult>));
                    return LRESULT(0);
                }
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            super::dialog::refit_on_work_area_change(hwnd, msg, wparam);
            let cell = &*ptr;

            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let _ = BeginPaint(hwnd, &mut ps);
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.paint_now();
                    }
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_SIZE | WM_DPICHANGED => {
                    if msg == WM_SIZE && lparam.0 == 0 {
                        return LRESULT(0);
                    }
                    if msg == WM_DPICHANGED && lparam.0 != 0 {
                        apply_glass_dpi_rect(hwnd, &*(lparam.0 as *const RECT));
                    }
                    // A DPI change need not change the client pixel size or send WM_SIZE.
                    let (dpi, cw, ch, wd, hd) = query_hwnd_metrics(hwnd);
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.state.is_maximized = IsZoomed(hwnd).as_bool();
                        if (w.dpi, w.w_dip, w.h_dip) != (dpi, wd, hd) {
                            w.dpi = dpi;
                            w.w_dip = wd;
                            w.h_dip = hd;
                            if let Some(ref mut r) = w.renderer {
                                r.resize(cw, ch, dpi);
                            }
                            w.state.dropdown = None;
                            w.rebuild_layout();
                        }
                        w.paint_now();
                    }
                    LRESULT(0)
                }
                WM_APP_OCR_READY => {
                    let payload = if lparam.0 != 0 {
                        Some(Box::from_raw(lparam.0 as *mut OcrReadyPayload))
                    } else {
                        None
                    };
                    if let (Some(p), Ok(mut w)) = (payload, cell.try_borrow_mut()) {
                        let gen_id = wparam.0 as u64;
                        if gen_id == w.state.active_gen.load(Ordering::Acquire) {
                            match p.result {
                                Ok(ocr) => w.state.apply_ocr_result(ocr, p.elapsed_ms),
                                Err(e) => {
                                    w.state.loading_ocr = false;
                                    w.state.ocr_error = Some(format!("识别失败：{e}"));
                                }
                            }
                            w.sync_timers(hwnd);
                            w.rebuild_layout();
                            w.invalidate(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_APP_OCR_QR_READY => {
                    let payload = if lparam.0 != 0 {
                        Some(Box::from_raw(lparam.0 as *mut Vec<BarcodeResult>))
                    } else {
                        None
                    };
                    if let (Some(qrs), Ok(mut w)) = (payload, cell.try_borrow_mut())
                        && !qrs.is_empty()
                    {
                        w.state.qr_results = *qrs;
                        w.rebuild_layout();
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_APP_TTS_DONE => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        let ok = wparam.0 != 0;
                        w.show_toast(
                            hwnd,
                            if ok { "语音朗读完成 ✓" } else { "未找到可用本地语音包" },
                            if ok { GTone::Ok } else { GTone::Warn },
                        );
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_LBUTTONDOWN => {
                    let needs_cap = if let Ok(mut w_guard) = cell.try_borrow_mut() {
                        let w = &mut *w_guard;
                        let scale = w.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                        let hit = w.state.hit_test(&w.layout, px, py);
                        w.state.pressed = hit;
                        let mut cap = false;

                        if w.state.dropdown.is_some()
                            && !matches!(hit, Some(OcrHit::DropdownItem(_)) | Some(OcrHit::LangPicker))
                        {
                            w.state.dropdown = None;
                        }
                        if hit != Some(OcrHit::Editor) && w.state.editor.focused {
                            w.state.editor.focused = false;
                            w.sync_timers(hwnd);
                        }

                        match hit {
                            Some(OcrHit::CapMin) => w.pending.push_back(DeferredOcrAction::Minimize),
                            Some(OcrHit::CapMax) => w.pending.push_back(DeferredOcrAction::ToggleMaximize),
                            Some(OcrHit::CapClose) => w.closed = true,
                            Some(OcrHit::LangPicker) => {
                                if w.state.dropdown.is_some() {
                                    w.state.dropdown = None;
                                } else {
                                    let sel = OCR_WINDOW_LANGUAGES
                                        .iter()
                                        .position(|(c, _)| c.eq_ignore_ascii_case(&w.state.ctrl.language_tag))
                                        .unwrap_or(0);
                                    w.state.dropdown = Some(GlassDropdown {
                                        tag: 0,
                                        anchor: w.layout.lang_btn,
                                        options: OCR_WINDOW_LANGUAGES
                                            .iter()
                                            .map(|(c, l)| ((*c).to_string(), (*l).to_string()))
                                            .collect(),
                                        selected: sel,
                                        scroll_idx: 0,
                                    });
                                }
                            }
                            Some(OcrHit::DropdownItem(idx)) => {
                                if let Some(dd) = w.state.dropdown.take()
                                    && let Some((code, label)) = dd.options.get(idx)
                                {
                                    w.trigger_language_reocr(hwnd, code, label);
                                }
                            }
                            Some(OcrHit::ToggleImage) => {
                                w.state.ctrl.show_original_image = !w.state.ctrl.show_original_image;
                                w.rebuild_layout();
                            }
                            Some(OcrHit::FontDec) => {
                                w.state.font_size = (w.state.font_size - 1.0).clamp(11.0, 22.0);
                            }
                            Some(OcrHit::FontInc) => {
                                w.state.font_size = (w.state.font_size + 1.0).clamp(11.0, 22.0);
                            }
                            Some(OcrHit::Topmost) => {
                                w.state.topmost = !w.state.topmost;
                                w.pending.push_back(DeferredOcrAction::ToggleTopmost);
                            }
                            Some(OcrHit::QrOpen) => {
                                if let Some(qr) = w.state.active_qr() {
                                    let url = qr.payload.clone();
                                    w.pending.push_back(DeferredOcrAction::OpenQrUrl(url));
                                }
                            }
                            Some(OcrHit::QrCopy) => {
                                if let Some(qr) = w.state.active_qr() {
                                    let p = qr.payload.clone();
                                    copy_text_to_clipboard(hwnd, &p);
                                    w.show_toast(hwnd, "已复制二维码内容 ✓", GTone::Ok);
                                }
                            }
                            Some(OcrHit::QrDismiss) => {
                                w.state.qr_dismissed = true;
                                w.rebuild_layout();
                            }
                            Some(OcrHit::Splitter) => {
                                w.state.dragging_splitter = true;
                                cap = true;
                            }
                            Some(OcrHit::ZoomOut) => {
                                if let Some(c) = w.layout.image_canvas {
                                    w.state.viewport.zoom_at_smooth(c, w.state.frame.width, w.state.frame.height, c.x + c.w * 0.5, c.y + c.h * 0.5, 0.8);
                                    w.ensure_anim_timer(hwnd);
                                }
                            }
                            Some(OcrHit::ZoomReset) => {
                                w.state.viewport.reset_smooth();
                                w.ensure_anim_timer(hwnd);
                            }
                            Some(OcrHit::ZoomIn) => {
                                if let Some(c) = w.layout.image_canvas {
                                    w.state.viewport.zoom_at_smooth(c, w.state.frame.width, w.state.frame.height, c.x + c.w * 0.5, c.y + c.h * 0.5, 1.25);
                                    w.ensure_anim_timer(hwnd);
                                }
                            }
                            Some(OcrHit::CopyImage) => {
                                w.pending.push_back(DeferredOcrAction::CopyImageToClipboard);
                            }
                            Some(OcrHit::ImageCanvas) => {
                                if let Some(canvas) = w.layout.image_canvas {
                                    let space = (GetKeyState(VK_SPACE.0 as i32) as u16 & 0x8000) != 0;
                                    if !space
                                        && let Some((ix, iy)) = w.state.viewport.screen_to_image(
                                            canvas,
                                            w.state.frame.width,
                                            w.state.frame.height,
                                            px,
                                            py,
                                        )
                                        && let Some(sp_idx) = w.state.hit_test_span(ix, iy)
                                    {
                                        w.state.sel_anchor_span = Some(sp_idx);
                                        w.state.sel_focus_span = Some(sp_idx);
                                        w.state.dragging_text_on_image = true;
                                        w.state.sync_image_selection_to_editor();
                                        w.sync_copy_sel_btn();
                                        cap = true;
                                    } else {
                                        w.state.sel_anchor_span = None;
                                        w.state.sel_focus_span = None;
                                        w.state.dragging_pan = Some((px, py, w.state.viewport.pan_x, w.state.viewport.pan_y));
                                        cap = true;
                                    }
                                }
                            }
                            Some(OcrHit::LayoutSeg(i)) => {
                                w.state.ctrl.layout = match i {
                                    1 => OcrLayoutMode::MergeLines,
                                    2 => OcrLayoutMode::PreserveLines,
                                    _ => OcrLayoutMode::SmartParagraph,
                                };
                                w.state.rebuild_formatted_spans(false);
                                w.rebuild_layout();
                            }
                            Some(OcrHit::ToggleSpaces) => {
                                w.state.ctrl.remove_spaces = !w.state.ctrl.remove_spaces;
                                w.state.rebuild_formatted_spans(false);
                                w.rebuild_layout();
                            }
                            Some(OcrHit::CyclePunct) => {
                                w.state.ctrl.punctuation = match w.state.ctrl.punctuation {
                                    PunctuationMode::KeepOriginal => PunctuationMode::HalfWidthAscii,
                                    PunctuationMode::HalfWidthAscii => PunctuationMode::FullWidthCjk,
                                    PunctuationMode::FullWidthCjk => PunctuationMode::KeepOriginal,
                                };
                                w.state.rebuild_formatted_spans(false);
                                w.rebuild_layout();
                            }
                            Some(OcrHit::ToggleVertical) => {
                                w.state.ctrl.vertical_order = if w.state.ctrl.vertical_order == VerticalOrder::RightToLeft {
                                    VerticalOrder::LeftToRight
                                } else {
                                    VerticalOrder::RightToLeft
                                };
                                w.state.rebuild_formatted_spans(false);
                                w.rebuild_layout();
                            }
                            Some(OcrHit::TranslateBtn) => {
                                let sel = w.state.editor.selected_text();
                                let text = if !sel.trim().is_empty() {
                                    sel
                                } else {
                                    w.state.editor.text.clone()
                                };
                                let ocr_opt = (!w.state.loading_ocr && !w.state.ctrl.ocr.blocks.is_empty())
                                    .then(|| w.state.ctrl.ocr.clone());
                                w.pending.push_back(DeferredOcrAction::TranslateText(text, ocr_opt));
                            }
                            Some(OcrHit::TtsBtn) => {
                                let sel = w.state.editor.selected_text();
                                let txt = if !sel.trim().is_empty() { sel } else { w.state.editor.text.clone() };
                                if spawn_background_tts(
                                    hwnd,
                                    Arc::clone(&w.state.tts_busy),
                                    txt,
                                    w.state.ctrl.language_tag.clone(),
                                ) {
                                    w.show_toast(hwnd, "正在后台朗读语音…", GTone::Accent);
                                }
                            }
                            Some(OcrHit::ExportWavBtn) => w.pending.push_back(DeferredOcrAction::ExportWav),
                            Some(OcrHit::Editor) => {
                                let rect = w.layout.editor_rect;
                                let fsz = w.state.font_size;
                                let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                                if let Some(ref r) = w.renderer {
                                    let pos = w.state.editor.hit_test_pos(&r.dwrite_factory, &r.fonts.ui_family, fsz, rect, px, py);
                                    w.state.editor.caret_u16 = pos;
                                    if !shift {
                                        w.state.editor.anchor_u16 = pos;
                                    }
                                }
                                w.state.editor.focused = true;
                                w.state.editor.dragging_sel = true;
                                w.state.caret_visible = true;
                                w.state.sel_anchor_span = None;
                                w.state.sel_focus_span = None;
                                w.sync_timers(hwnd);
                                w.sync_copy_sel_btn();
                                cap = true;
                            }
                            Some(OcrHit::ToggleCopyCloses) => {
                                w.state.ctrl.copy_all_closes = !w.state.ctrl.copy_all_closes;
                            }
                            Some(OcrHit::CopySelBtn) => {
                                let sel = w.state.editor.selected_text();
                                if !sel.is_empty() {
                                    let n = sel.chars().count();
                                    copy_text_to_clipboard(hwnd, &sel);
                                    w.state.ctrl.outcome.copied_text = Some(sel);
                                    if w.state.ctrl.copy_selected_closes {
                                        w.state.ctrl.outcome.closed_after_copy = true;
                                        w.closed = true;
                                    } else {
                                        w.show_toast(hwnd, format!("✓ 已复制选中 {n} 字"), GTone::Ok);
                                    }
                                }
                            }
                            Some(OcrHit::CopyAllBtn) => {
                                let txt = w.state.editor.text.clone();
                                let n = txt.chars().count();
                                copy_text_to_clipboard(hwnd, &txt);
                                w.state.ctrl.outcome.copied_text = Some(txt);
                                if w.state.ctrl.copy_all_closes {
                                    w.state.ctrl.outcome.closed_after_copy = true;
                                    w.closed = true;
                                } else {
                                    w.show_toast(hwnd, format!("✓ 已复制全文 {n} 字"), GTone::Ok);
                                }
                            }
                            Some(OcrHit::CopyAndCloseBtn) => {
                                let sel = w.state.editor.selected_text();
                                let txt = if !sel.is_empty() { sel } else { w.state.editor.text.clone() };
                                copy_text_to_clipboard(hwnd, &txt);
                                w.state.ctrl.outcome.copied_text = Some(txt);
                                w.state.ctrl.outcome.closed_after_copy = true;
                                w.closed = true;
                            }
                            None => {}
                        }
                        w.invalidate(hwnd);
                        cap
                    } else {
                        false
                    };
                    if needs_cap {
                        SetCapture(hwnd);
                    }
                    LRESULT(0)
                }
                WM_LBUTTONUP => {
                    let rel = if let Ok(mut w) = cell.try_borrow_mut() {
                        let was = w.state.dragging_text_on_image
                            || w.state.dragging_pan.is_some()
                            || w.state.dragging_splitter
                            || w.state.editor.dragging_sel;
                        w.state.dragging_text_on_image = false;
                        w.state.dragging_pan = None;
                        w.state.dragging_splitter = false;
                        w.state.editor.dragging_sel = false;
                        if w.state.pressed.take().is_some() || was {
                            w.invalidate(hwnd);
                        }
                        was
                    } else {
                        false
                    };
                    if rel {
                        let _ = ReleaseCapture();
                    }
                    LRESULT(0)
                }
                WM_MBUTTONDOWN => {
                    let cap = if let Ok(mut w) = cell.try_borrow_mut() {
                        let scale = w.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                        if w.layout.image_canvas.is_some_and(|r| r.contains(px, py)) {
                            w.state.dragging_pan = Some((px, py, w.state.viewport.pan_x, w.state.viewport.pan_y));
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if cap {
                        SetCapture(hwnd);
                    }
                    LRESULT(0)
                }
                WM_MBUTTONUP => {
                    let rel = if let Ok(mut w) = cell.try_borrow_mut() {
                        w.state.dragging_pan.take().is_some()
                    } else {
                        false
                    };
                    if rel {
                        let _ = ReleaseCapture();
                    }
                    LRESULT(0)
                }
                _ => {
                    let Ok(mut w_guard) = cell.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wparam, lparam);
                    };
                    let w = &mut *w_guard;
                    match msg {
                        WM_GETMINMAXINFO => {
                            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                            mmi.ptMinTrackSize = glass_min_track(hwnd, OCR_MIN_W, OCR_MIN_H);
                            LRESULT(0)
                        }
                        WM_NCHITTEST => {
                            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                            let mut pt = POINT { x: sx, y: sy };
                            let _ = ScreenToClient(hwnd, &mut pt);
                            let scale = w.dpi / 96.0;
                            let dx = pt.x as f32 / scale;
                            let dy = pt.y as f32 / scale;
                            if !IsZoomed(hwnd).as_bool() {
                                let b = 6.0;
                                let l = dx < b;
                                let r = dx >= w.w_dip - b;
                                let t = dy < b;
                                let bt = dy >= w.h_dip - b;
                                if t && l { return LRESULT(HTTOPLEFT as isize); }
                                if t && r { return LRESULT(HTTOPRIGHT as isize); }
                                if bt && l { return LRESULT(HTBOTTOMLEFT as isize); }
                                if bt && r { return LRESULT(HTBOTTOMRIGHT as isize); }
                                if l { return LRESULT(HTLEFT as isize); }
                                if r { return LRESULT(HTRIGHT as isize); }
                                if t { return LRESULT(HTTOP as isize); }
                                if bt { return LRESULT(HTBOTTOM as isize); }
                            }
                            if w.layout.topbar.contains(dx, dy)
                                && w.state.hit_test(&w.layout, dx, dy).is_none()
                            {
                                return LRESULT(HTCAPTION as isize);
                            }
                            LRESULT(HTCLIENT as isize)
                        }
                        WM_LBUTTONDBLCLK => {
                            let scale = w.dpi / 96.0;
                            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                            if w.layout.topbar.contains(px, py)
                                && w.state.hit_test(&w.layout, px, py).is_none()
                            {
                                w.pending.push_back(DeferredOcrAction::ToggleMaximize);
                                return LRESULT(0);
                            }
                            // Double-click on OCR image selects entire line/paragraph!
                            if let Some(canvas) = w.layout.image_canvas
                                && let Some((ix, iy)) = w.state.viewport.screen_to_image(
                                    canvas,
                                    w.state.frame.width,
                                    w.state.frame.height,
                                    px,
                                    py,
                                )
                                && let Some(sp_idx) = w.state.hit_test_span(ix, iy)
                            {
                                let blk = w.state.spans[sp_idx].block_idx;
                                let line = w.state.spans[sp_idx].line_idx;
                                let first = w.state.spans.iter().position(|s| s.block_idx == blk && s.line_idx == line).unwrap_or(sp_idx);
                                let last = w.state.spans.iter().rposition(|s| s.block_idx == blk && s.line_idx == line).unwrap_or(sp_idx);
                                w.state.sel_anchor_span = Some(first);
                                w.state.sel_focus_span = Some(last);
                                w.state.sync_image_selection_to_editor();
                                w.sync_copy_sel_btn();
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_MOUSEMOVE => {
                            if !w.tracking_mouse {
                                let mut tme = TRACKMOUSEEVENT {
                                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                    dwFlags: TME_LEAVE,
                                    hwndTrack: hwnd,
                                    dwHoverTime: 0,
                                };
                                let _ = TrackMouseEvent(&mut tme);
                                w.tracking_mouse = true;
                            }
                            let scale = w.dpi / 96.0;
                            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;

                            if w.state.dragging_splitter {
                                let total_w = (w.w_dip - SHELL_PAD * 2.0).max(1.0);
                                w.state.splitter_ratio = ((px - SHELL_PAD) / total_w).clamp(0.28, 0.65);
                                w.rebuild_layout();
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if let Some((sx, sy, spx, spy)) = w.state.dragging_pan {
                                w.state.viewport.pan_immediate(spx + (px - sx), spy + (py - sy));
                                w.ensure_anim_timer(hwnd);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if w.state.dragging_text_on_image {
                                if let Some(canvas) = w.layout.image_canvas
                                    && let Some((ix, iy)) = w.state.viewport.screen_to_image(
                                        canvas,
                                        w.state.frame.width,
                                        w.state.frame.height,
                                        px,
                                        py,
                                    )
                                    && let Some(sp_idx) = w.state.nearest_span_for_drag(ix, iy)
                                {
                                    if w.state.sel_focus_span != Some(sp_idx) {
                                        w.state.sel_focus_span = Some(sp_idx);
                                        w.state.sync_image_selection_to_editor();
                                        w.sync_copy_sel_btn();
                                        w.invalidate(hwnd);
                                    }
                                }
                                return LRESULT(0);
                            }
                            if w.state.editor.dragging_sel {
                                let rect = w.layout.editor_rect;
                                let fsz = w.state.font_size;
                                if let Some(ref r) = w.renderer {
                                    let pos = w.state.editor.hit_test_pos(&r.dwrite_factory, &r.fonts.ui_family, fsz, rect, px, py);
                                    if w.state.editor.caret_u16 != pos {
                                        w.state.editor.caret_u16 = pos;
                                        w.sync_copy_sel_btn();
                                        w.invalidate(hwnd);
                                    }
                                }
                                return LRESULT(0);
                            }

                            let next_hover = w.state.hit_test(&w.layout, px, py);
                            let next_span = if next_hover == Some(OcrHit::ImageCanvas)
                                && let Some(canvas) = w.layout.image_canvas
                                && let Some((ix, iy)) = w.state.viewport.screen_to_image(
                                    canvas,
                                    w.state.frame.width,
                                    w.state.frame.height,
                                    px,
                                    py,
                                ) {
                                w.state.hit_test_span(ix, iy)
                            } else {
                                None
                            };
                            if next_hover != w.state.hover || next_span != w.state.hovered_span {
                                w.state.hover = next_hover;
                                w.state.hovered_span = next_span;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_MOUSELEAVE => {
                            w.tracking_mouse = false;
                            if w.state.hover.is_some() || w.state.hovered_span.is_some() {
                                w.state.hover = None;
                                w.state.hovered_span = None;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_SETCURSOR => {
                            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                                let hc = if w.state.dragging_pan.is_some() {
                                    w.cur_sizeall
                                } else if w.state.dragging_splitter || w.state.hover == Some(OcrHit::Splitter) {
                                    w.cur_sizewe
                                } else if w.state.hovered_span.is_some() || w.state.hover == Some(OcrHit::Editor) {
                                    w.cur_ibeam
                                } else if w.state.hover.is_some() && w.state.hover != Some(OcrHit::ImageCanvas) {
                                    w.cur_hand
                                } else {
                                    w.cur_arrow
                                };
                                if !hc.is_invalid() {
                                    SetCursor(Some(hc));
                                    return LRESULT(1);
                                }
                            }
                            DefWindowProcW(hwnd, msg, wparam, lparam)
                        }
                        WM_MOUSEWHEEL => {
                            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
                            let steps = coalesce_wheel_steps(hwnd, delta);
                            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                            let mut pt = POINT { x: sx, y: sy };
                            let _ = ScreenToClient(hwnd, &mut pt);
                            let scale = w.dpi / 96.0;
                            let px = pt.x as f32 / scale;
                            let py = pt.y as f32 / scale;

                            if let Some(ref mut dd) = w.state.dropdown {
                                let max_off = dd.options.len().saturating_sub(dd.max_vis(w.h_dip));
                                let step_rows = steps.abs().round().max(1.0) as usize;
                                if steps < 0.0 {
                                    dd.scroll_idx = (dd.scroll_idx + step_rows).min(max_off);
                                } else if steps > 0.0 {
                                    dd.scroll_idx = dd.scroll_idx.saturating_sub(step_rows);
                                }
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if let Some(canvas) = w.layout.image_canvas
                                && canvas.contains(px, py)
                            {
                                let factor = if steps > 0.0 { 1.15f32.powf(steps) } else { (1.0 / 1.15f32).powf(-steps) };
                                w.state.viewport.zoom_at_smooth(canvas, w.state.frame.width, w.state.frame.height, px, py, factor);
                                w.ensure_anim_timer(hwnd);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if w.layout.editor_rect.contains(px, py) {
                                let vh = GlassTextEditor::viewport(w.layout.editor_rect).h;
                                w.state.editor.scroll_by_smooth(-steps * 52.0, vh);
                                w.ensure_anim_timer(hwnd);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            LRESULT(0)
                        }
                        WM_CHAR => {
                            if w.state.editor.focused {
                                let unit = (wparam.0 & 0xFFFF) as u16;
                                if w.state.editor.handle_char_unit(unit) {
                                    w.state.caret_visible = true;
                                    w.sync_copy_sel_btn();
                                    w.invalidate(hwnd);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_KEYDOWN => {
                            let vk = (wparam.0 & 0xFFFF) as u16;
                            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

                            if vk == VK_ESCAPE.0 {
                                if w.state.dropdown.is_some() {
                                    w.state.dropdown = None;
                                    w.invalidate(hwnd);
                                } else {
                                    w.closed = true;
                                }
                                return LRESULT(0);
                            }
                            if ctrl && vk == b'L' as u16 {
                                w.state.ctrl.cycle_layout();
                                w.state.rebuild_formatted_spans(false);
                                let lbl = match w.state.ctrl.layout {
                                    OcrLayoutMode::SmartParagraph => "智能分段",
                                    OcrLayoutMode::MergeLines => "合并换行",
                                    OcrLayoutMode::PreserveLines => "保留换行",
                                };
                                w.show_toast(hwnd, format!("已切换布局：{lbl} (Ctrl+L)"), GTone::Accent);
                                w.rebuild_layout();
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if ctrl && vk == b'Q' as u16 {
                                let sel = w.state.editor.selected_text();
                                let text = if !sel.trim().is_empty() { sel } else { w.state.editor.text.clone() };
                                let ocr_opt = (!w.state.loading_ocr && !w.state.ctrl.ocr.blocks.is_empty())
                                    .then(|| w.state.ctrl.ocr.clone());
                                w.pending.push_back(DeferredOcrAction::TranslateText(text, ocr_opt));
                                return LRESULT(0);
                            }
                            if ctrl && vk == b'C' as u16 {
                                let sel = w.state.editor.selected_text();
                                let txt = if !sel.is_empty() { sel } else { w.state.editor.text.clone() };
                                let n = txt.chars().count();
                                copy_text_to_clipboard(hwnd, &txt);
                                w.state.ctrl.outcome.copied_text = Some(txt);
                                if shift {
                                    w.state.ctrl.outcome.closed_after_copy = true;
                                    w.closed = true;
                                } else {
                                    w.show_toast(hwnd, format!("✓ 已复制 {n} 字"), GTone::Ok);
                                }
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if ctrl && vk == b'A' as u16 {
                                w.state.editor.select_all();
                                w.sync_copy_sel_btn();
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if w.state.editor.focused {
                                let rect = w.layout.editor_rect;
                                let fsz = w.state.font_size;
                                if ctrl && vk == b'V' as u16 {
                                    if let Some(p) = read_clipboard_text_win32(hwnd) {
                                        let _ = w.state.editor.replace_selection(&p.replace("\r\n", "\n"));
                                    }
                                } else if ctrl && vk == b'X' as u16 {
                                    let sel = w.state.editor.selected_text();
                                    if !sel.is_empty() {
                                        copy_text_to_clipboard(hwnd, &sel);
                                        let _ = w.state.editor.replace_selection("");
                                    }
                                } else if ctrl && vk == b'Z' as u16 {
                                    let _ = w.state.editor.undo();
                                } else if vk == VK_BACK.0 {
                                    let _ = w.state.editor.backspace();
                                } else if vk == VK_DELETE.0 {
                                    let _ = w.state.editor.delete_forward();
                                } else if vk == VK_RETURN.0 {
                                    let _ = w.state.editor.replace_selection("\n");
                                } else if vk == VK_LEFT.0 {
                                    w.state.editor.move_left(shift);
                                } else if vk == VK_RIGHT.0 {
                                    w.state.editor.move_right(shift);
                                } else if vk == VK_UP.0 || vk == VK_DOWN.0 {
                                    if let Some(ref r) = w.renderer {
                                        w.state.editor.move_vertical(&r.dwrite_factory, &r.fonts.ui_family, fsz, rect, vk == VK_UP.0, shift);
                                    }
                                } else if vk == VK_HOME.0 {
                                    w.state.editor.caret_u16 = 0;
                                    if !shift { w.state.editor.anchor_u16 = 0; }
                                } else if vk == VK_END.0 {
                                    let len = utf16_len(&w.state.editor.text);
                                    w.state.editor.caret_u16 = len;
                                    if !shift { w.state.editor.anchor_u16 = len; }
                                }
                                if let Some(ref r) = w.renderer {
                                    w.state.editor.ensure_caret_visible(&r.dwrite_factory, &r.fonts.ui_family, fsz, rect);
                                }
                                w.state.caret_visible = true;
                                w.sync_copy_sel_btn();
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_TIMER => {
                            if wparam.0 == TIMER_ANIM_ID {
                                let now = Instant::now();
                                let dt = w
                                    .last_anim_tick
                                    .map(|t| now.saturating_duration_since(t).as_secs_f32())
                                    .unwrap_or(1.0 / 120.0);
                                w.last_anim_tick = Some(now);
                                let vh = GlassTextEditor::viewport(w.layout.editor_rect).h;
                                let vp_more = w.state.viewport.step_smooth(dt);
                                let ed_more = w.state.editor.step_smooth_scroll(dt, vh);
                                if !vp_more && !ed_more {
                                    w.ensure_anim_timer(hwnd);
                                }
                                w.invalidate(hwnd);
                            } else if wparam.0 == TIMER_SHIMMER_ID {
                                if w.state.loading_ocr {
                                    w.state.shimmer_phase = (w.state.shimmer_phase + 0.035) % 1.0;
                                    w.invalidate(hwnd);
                                } else {
                                    let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
                                }
                            } else if wparam.0 == TIMER_CARET_ID {
                                w.state.caret_visible = !w.state.caret_visible;
                                w.invalidate(hwnd);
                            } else if wparam.0 == TIMER_TOAST_ID {
                                let _ = KillTimer(Some(hwnd), TIMER_TOAST_ID);
                                w.state.toast = None;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_ACTIVATE => {
                            w.invalidate(hwnd);
                            LRESULT(0)
                        }
                        WM_CLOSE | WM_DESTROY => {
                            w.closed = true;
                            LRESULT(0)
                        }
                        _ => {
                            // DefWindowProcW dispatches nested move, resize and DPI messages.
                            drop(w_guard);
                            DefWindowProcW(hwnd, msg, wparam, lparam)
                        }
                    }
                }
            }
        }
    }

    // ========================================================================
    // B. Liquid Glass Async AI Translation Window (`open_translation_window_async_impl`)
    // ========================================================================

    const TR_DEFAULT_W: f32 = 1080.0;
    const TR_DEFAULT_H: f32 = 700.0;
    const TR_MIN_W: f32 = 480.0;
    const TR_MIN_H: f32 = 320.0;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum TrDisplayMode {
        InPlaceImage = 0,
        CardText = 1,
        DualSplit = 2,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum TrHit {
        CapMin,
        CapMax,
        CapClose,
        ModeSeg(usize),
        Topmost,
        SwapLangs,
        TargetLangBtn,
        FallbackLangBtn,
        PeekOriginalBtn,
        RetranslateBtn,
        ImageSingleCanvas,
        ImageLeftCanvas,
        ImageRightCanvas,
        SrcMergeLines,
        SrcSplitIdents,
        SrcTts,
        SrcCopy,
        SrcEditor,
        DstRetry,
        DstTts,
        DstCopy,
        DstEditor,
        ZoomOut,
        ZoomReset,
        ZoomIn,
        PinToDesktop,
        CopyTrImage,
        SaveTrImage,
        FooterTts,
        FooterCopyText,
        DropdownItem(usize),
    }

    enum DeferredTrAction {
        Minimize,
        ToggleMaximize,
        ToggleTopmost,
        PinTranslatedImage(RgbaFrame),
        CopyTranslatedImage(RgbaFrame),
        SaveTranslatedImage(RgbaFrame),
    }

    struct TrGlassLayout {
        win_w: f32,
        win_h: f32,
        topbar: GRect,
        badge: GRect,
        mode_seg: GRect,
        topmost_btn: GRect,
        cap_min: GRect,
        cap_max: GRect,
        cap_close: GRect,
        lang_bar: GRect,
        src_lang_pill: GRect,
        swap_btn: GRect,
        target_lang_btn: GRect,
        fallback_lang_btn: GRect,
        peek_btn: GRect,
        retranslate_btn: GRect,
        body_rect: GRect,
        // Image modes
        single_canvas: Option<GRect>,
        left_pane: Option<GRect>,
        left_canvas: Option<GRect>,
        right_pane: Option<GRect>,
        right_canvas: Option<GRect>,
        // Text mode
        src_card: Option<GRect>,
        src_merge_btn: Option<GRect>,
        src_split_btn: Option<GRect>,
        src_tts_btn: Option<GRect>,
        src_copy_btn: Option<GRect>,
        src_editor_rect: Option<GRect>,
        dst_card: Option<GRect>,
        dst_retry_btn: Option<GRect>,
        dst_tts_btn: Option<GRect>,
        dst_copy_btn: Option<GRect>,
        dst_editor_rect: Option<GRect>,
        // Bottom action bar
        bottom_bar: GRect,
        zoom_out_btn: Option<GRect>,
        zoom_reset_btn: Option<GRect>,
        zoom_in_btn: Option<GRect>,
        pin_btn: GRect,
        copy_img_btn: GRect,
        save_img_btn: GRect,
        footer_tts_btn: GRect,
        footer_copy_btn: GRect,
    }

    struct TrGlassState {
        frame: RgbaFrame,
        cached_ocr: Option<OcrResult>,
        ctrl: TranslationWindowState,
        provider: TranslationProviderConfig,
        proxy: ProxyConfig,
        display_mode: TrDisplayMode,
        src_editor: GlassTextEditor,
        dst_editor: GlassTextEditor,
        viewport: GlassImageViewport,
        is_dark: bool,
        backdrop_active: bool,
        is_maximized: bool,
        topmost: bool,
        peek_original: bool,
        loading_stage: Option<String>,
        streaming_active: bool,
        elapsed_ms: Option<u64>,
        error_msg: Option<String>,
        shimmer_phase: f32,
        caret_visible: bool,
        hovered_region: Option<usize>,
        dragging_pan: Option<(f32, f32, f32, f32)>,
        hover: Option<TrHit>,
        pressed: Option<TrHit>,
        dropdown: Option<GlassDropdown>,
        toast: Option<GlassToast>,
        tts_busy: Arc<AtomicBool>,
        active_gen: Arc<AtomicU64>,
    }

    impl TrGlassState {
        fn new(
            frame: RgbaFrame,
            cached_ocr: Option<OcrResult>,
            initial_source_text: Option<String>,
            initial_result: Option<TranslationResult>,
            initial_mode: Option<TranslationMode>,
            proxy: ProxyConfig,
            config: &AppConfig,
            dark_override: Option<bool>,
        ) -> Self {
            let mut ctrl = TranslationWindowState::new(&frame, initial_result.as_ref(), config);
            if let Some(m) = initial_mode {
                ctrl.mode = m;
            }
            let display_mode = if ctrl.mode == TranslationMode::ImageToImage {
                TrDisplayMode::InPlaceImage
            } else {
                TrDisplayMode::CardText
            };
            let src_txt = if !ctrl.result.source_text.is_empty() {
                ctrl.result.source_text.clone()
            } else if let Some(s) = initial_source_text {
                ctrl.result.source_text = s.clone();
                s
            } else if let Some(ref ocr) = cached_ocr {
                let t = ocr.format_text(
                    OcrLayoutMode::SmartParagraph,
                    false,
                    PunctuationMode::KeepOriginal,
                    VerticalOrder::RightToLeft,
                );
                ctrl.result.source_text = t.clone();
                t
            } else {
                String::new()
            };
            let dst_txt = ctrl.result.translated_text.clone();
            let has_ready = initial_result
                .as_ref()
                .is_some_and(|r| !r.translated_text.trim().is_empty());
            let loading_stage = if has_ready {
                None
            } else if src_txt.trim().is_empty() && cached_ocr.is_none() {
                Some("正在离线识别截图文字…".to_string())
            } else {
                Some("正在批量翻译中…".to_string())
            };
            Self {
                frame,
                cached_ocr,
                ctrl,
                provider: config.system.translation.provider.clone(),
                proxy,
                display_mode,
                src_editor: GlassTextEditor::new(src_txt, false),
                dst_editor: GlassTextEditor::new(dst_txt, true),
                viewport: GlassImageViewport::default(),
                is_dark: resolve_dark(config.appearance.theme_mode, dark_override),
                backdrop_active: false,
                is_maximized: false,
                topmost: false,
                peek_original: false,
                loading_stage,
                streaming_active: false,
                elapsed_ms: if has_ready { Some(0) } else { None },
                error_msg: None,
                shimmer_phase: 0.0,
                caret_visible: true,
                hovered_region: None,
                dragging_pan: None,
                hover: None,
                pressed: None,
                dropdown: None,
                toast: None,
                tts_busy: Arc::new(AtomicBool::new(false)),
                active_gen: Arc::new(AtomicU64::new(1)),
            }
        }

        fn provider_label(&self) -> &'static str {
            match self.provider {
                TranslationProviderConfig::BuiltInDefault => "内置极速引擎",
                TranslationProviderConfig::OpenAiCompatible { .. } => "OpenAI / AI 模型",
                TranslationProviderConfig::Youdao { .. } => "有道智云",
                TranslationProviderConfig::Baidu { .. } => "百度翻译",
                TranslationProviderConfig::CustomHttp { .. } => "自定义接口",
            }
        }

        fn hit_test_region(&self, ix: f32, iy: f32) -> Option<usize> {
            for (i, reg) in self.ctrl.result.regions.iter().enumerate() {
                if ix >= reg.bounds.x - 3.0
                    && ix <= reg.bounds.right() + 3.0
                    && iy >= reg.bounds.y - 3.0
                    && iy <= reg.bounds.bottom() + 3.0
                {
                    return Some(i);
                }
            }
            None
        }

        fn compute_layout(&self, win_w: f32, win_h: f32) -> TrGlassLayout {
            let full_w = (win_w - SHELL_PAD * 2.0).max(1.0);
            let topbar = GRect::new(SHELL_PAD, SHELL_PAD, full_w, TOPBAR_H);
            let badge = GRect::new(topbar.x + 12.0, topbar.y + 10.0, 26.0, 26.0);

            let cap_sz = if full_w < 400.0 { 26.0 } else { 32.0 };
            let cap_y = topbar.y + (TOPBAR_H - cap_sz) * 0.5;
            let cap_close = GRect::new(topbar.right() - 8.0 - cap_sz, cap_y, cap_sz, cap_sz);
            let cap_max = GRect::new(cap_close.x - 2.0 - cap_sz, cap_y, cap_sz, cap_sz);
            let cap_min = GRect::new(cap_max.x - 2.0 - cap_sz, cap_y, cap_sz, cap_sz);
            let topmost_btn = GRect::new(cap_min.x - 16.0 - 54.0, topbar.y + 9.0, 54.0, 28.0);

            let mode_x = badge.right() + if full_w < 550.0 { 10.0 } else { 86.0 };
            let seg_w = (topmost_btn.x - mode_x - 8.0).min(420.0);
            let mode_seg = GRect::new(mode_x, topbar.y + 8.0, seg_w, 30.0);

            // Give the language pickers a separate row on narrow portrait displays.
            let wrap = full_w < 436.0 && win_h >= 400.0;
            let (gap, lang_h, footer_h) = if win_h < 320.0 {
                (4.0, 36.0, 40.0)
            } else {
                (8.0, 42.0, FOOTER_H)
            };
            let lang_bar = GRect::new(SHELL_PAD, topbar.bottom() + gap, full_w, if wrap { 76.0 } else { lang_h });
            let row = GRect::new(lang_bar.x + 8.0, lang_bar.y + (lang_h - 28.0) * 0.5, full_w - 16.0, 28.0);
            let (src_lang_pill, swap_btn, target_lang_btn, fallback_lang_btn, peek_btn, retranslate_btn) = if wrap {
                let [src, swap, target, fallback] = glass_row(row, [128.0, 32.0, 118.0, 128.0], 4.0, false);
                let [peek, retry] = glass_row(GRect { y: row.y + 34.0, ..row }, [154.0, 92.0], 8.0, true);
                (src, swap, target, fallback, peek, retry)
            } else {
                let widths = if full_w < 640.0 {
                    [86.0, 32.0, 86.0, 104.0, 80.0, 72.0]
                } else {
                    [128.0, 32.0, 118.0, 128.0, 154.0, 92.0]
                };
                let [src, swap, target, fallback, mut peek, mut retry] = glass_row(row, widths, 5.0, false);
                let space = row.right() - retry.right();
                peek.x += space;
                retry.x += space;
                (src, swap, target, fallback, peek, retry)
            };

            let bottom_bar = GRect::new(SHELL_PAD, win_h - SHELL_PAD - footer_h, full_w, footer_h);
            let body_top = lang_bar.bottom() + gap;
            let body_h = (bottom_bar.y - gap - body_top).max(1.0);
            let body_rect = GRect::new(SHELL_PAD, body_top, full_w, body_h);

            let mut single_canvas = None;
            let mut left_pane = None;
            let mut left_canvas = None;
            let mut right_pane = None;
            let mut right_canvas = None;
            let mut src_card = None;
            let mut src_merge_btn = None;
            let mut src_split_btn = None;
            let mut src_tts_btn = None;
            let mut src_copy_btn = None;
            let mut src_editor_rect = None;
            let mut dst_card = None;
            let mut dst_retry_btn = None;
            let mut dst_tts_btn = None;
            let mut dst_copy_btn = None;
            let mut dst_editor_rect = None;

            match self.display_mode {
                TrDisplayMode::InPlaceImage => {
                    single_canvas = Some(GRect::new(
                        body_rect.x + 10.0,
                        body_rect.y + 10.0,
                        body_rect.w - 20.0,
                        body_rect.h - 20.0,
                    ));
                }
                TrDisplayMode::DualSplit => {
                    let half = ((body_rect.w - PANE_GAP) * 0.5).floor();
                    let lp = GRect::new(body_rect.x, body_rect.y, half, body_rect.h);
                    let rp = GRect::new(lp.right() + PANE_GAP, body_rect.y, body_rect.w - half - PANE_GAP, body_rect.h);
                    left_canvas = Some(GRect::new(lp.x + 10.0, lp.y + 36.0, lp.w - 20.0, (lp.h - 46.0).max(1.0)));
                    right_canvas = Some(GRect::new(rp.x + 10.0, rp.y + 36.0, rp.w - 20.0, (rp.h - 46.0).max(1.0)));
                    left_pane = Some(lp);
                    right_pane = Some(rp);
                }
                TrDisplayMode::CardText => {
                    let (sc, dc) = if full_w < 460.0 && body_rect.h >= 260.0 {
                        let half = ((body_rect.h - PANE_GAP) * 0.5).floor();
                        let sc = GRect { h: half, ..body_rect };
                        (sc, GRect { y: sc.bottom() + PANE_GAP, ..sc })
                    } else {
                        let half = ((body_rect.w - PANE_GAP) * 0.5).floor();
                        let sc = GRect { w: half, ..body_rect };
                        (sc, GRect { x: sc.right() + PANE_GAP, w: body_rect.w - half - PANE_GAP, ..sc })
                    };
                    let header = |card: GRect| {
                        let left = if card.w < 204.0 { 8.0 } else { 46.0 };
                        GRect::new(card.x + left, card.y + 10.0, card.w - left - 8.0, 26.0)
                    };
                    let editor = |card: GRect| {
                        let gap = if card.h < 120.0 { 4.0 } else { 8.0 };
                        let top = card.y + 36.0 + gap;
                        GRect::new(card.x + 10.0, top, card.w - 20.0, (card.bottom() - top - gap - 2.0).max(1.0))
                    };
                    let widths = if sc.w < 310.0 { [44.0, 44.0, 40.0, 40.0] } else { [68.0, 68.0, 54.0, 54.0] };
                    let [s_merge, s_split, s_tts, s_copy] = glass_row(header(sc), widths, 4.0, true);
                    src_editor_rect = Some(editor(sc));
                    src_card = Some(sc);
                    src_merge_btn = Some(s_merge);
                    src_split_btn = Some(s_split);
                    src_tts_btn = Some(s_tts);
                    src_copy_btn = Some(s_copy);

                    let [d_tts, d_copy] = glass_row(header(dc), [54.0, 72.0], 6.0, true);
                    let de = editor(dc);
                    dst_retry_btn = self.error_msg.as_ref().map(|_| {
                        GRect::new(de.x + 10.0, de.y + (de.h - 34.0).min(80.0), 88.0, 30.0)
                    });
                    dst_editor_rect = Some(de);
                    dst_card = Some(dc);
                    dst_tts_btn = Some(d_tts);
                    dst_copy_btn = Some(d_copy);
                }
            }

            // Bottom bar buttons
            let by = bottom_bar.y + (bottom_bar.h - 32.0) * 0.5;
            let (zoom_out_btn, zoom_reset_btn, zoom_in_btn) = if self.display_mode != TrDisplayMode::CardText {
                let row = GRect::new(bottom_bar.x + 8.0, by + 2.0, 122.0, 28.0);
                let [zo, zr, zi] = glass_row(row, [28.0, 58.0, 28.0], 4.0, false);
                (Some(zo), Some(zr), Some(zi))
            } else {
                (None, None, None)
            };

            let start = zoom_in_btn.map_or(bottom_bar.x + 8.0, |zi| zi.right() + 6.0);
            let actions = GRect::new(start, by, bottom_bar.right() - start - 8.0, 32.0);
            let [pin_btn, copy_img_btn, save_img_btn, footer_tts_btn, footer_copy_btn] =
                glass_row(actions, [88.0, 82.0, 82.0, 84.0, 94.0], 4.0, true);

            TrGlassLayout {
                win_w,
                win_h,
                topbar,
                badge,
                mode_seg,
                topmost_btn,
                cap_min,
                cap_max,
                cap_close,
                lang_bar,
                src_lang_pill,
                swap_btn,
                target_lang_btn,
                fallback_lang_btn,
                peek_btn,
                retranslate_btn,
                body_rect,
                single_canvas,
                left_pane,
                left_canvas,
                right_pane,
                right_canvas,
                src_card,
                src_merge_btn,
                src_split_btn,
                src_tts_btn,
                src_copy_btn,
                src_editor_rect,
                dst_card,
                dst_retry_btn,
                dst_tts_btn,
                dst_copy_btn,
                dst_editor_rect,
                bottom_bar,
                zoom_out_btn,
                zoom_reset_btn,
                zoom_in_btn,
                pin_btn,
                copy_img_btn,
                save_img_btn,
                footer_tts_btn,
                footer_copy_btn,
            }
        }

        fn hit_test(&self, l: &TrGlassLayout, px: f32, py: f32) -> Option<TrHit> {
            if let Some(ref dd) = self.dropdown
                && let Some(idx) = dd.hit_item(l.win_w, l.win_h, px, py)
            {
                return Some(TrHit::DropdownItem(idx));
            }
            if l.cap_close.contains(px, py) { return Some(TrHit::CapClose); }
            if l.cap_max.contains(px, py) { return Some(TrHit::CapMax); }
            if l.cap_min.contains(px, py) { return Some(TrHit::CapMin); }
            if l.topmost_btn.contains(px, py) { return Some(TrHit::Topmost); }
            if l.mode_seg.contains(px, py) {
                let sw = (l.mode_seg.w - 4.0) / 3.0;
                let idx = (((px - (l.mode_seg.x + 2.0)) / sw).floor() as isize).clamp(0, 2) as usize;
                return Some(TrHit::ModeSeg(idx));
            }
            if l.swap_btn.contains(px, py) { return Some(TrHit::SwapLangs); }
            if l.target_lang_btn.contains(px, py) { return Some(TrHit::TargetLangBtn); }
            if l.fallback_lang_btn.contains(px, py) { return Some(TrHit::FallbackLangBtn); }
            if l.peek_btn.contains(px, py) { return Some(TrHit::PeekOriginalBtn); }
            if l.retranslate_btn.contains(px, py) { return Some(TrHit::RetranslateBtn); }

            if l.single_canvas.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::ImageSingleCanvas); }
            if l.left_canvas.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::ImageLeftCanvas); }
            if l.right_canvas.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::ImageRightCanvas); }

            if l.src_merge_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::SrcMergeLines); }
            if l.src_split_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::SrcSplitIdents); }
            if l.src_tts_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::SrcTts); }
            if l.src_copy_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::SrcCopy); }
            if l.src_editor_rect.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::SrcEditor); }

            if l.dst_retry_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::DstRetry); }
            if l.dst_tts_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::DstTts); }
            if l.dst_copy_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::DstCopy); }
            if l.dst_editor_rect.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::DstEditor); }

            if l.zoom_out_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::ZoomOut); }
            if l.zoom_reset_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::ZoomReset); }
            if l.zoom_in_btn.is_some_and(|r| r.contains(px, py)) { return Some(TrHit::ZoomIn); }
            if l.pin_btn.contains(px, py) { return Some(TrHit::PinToDesktop); }
            if l.copy_img_btn.contains(px, py) { return Some(TrHit::CopyTrImage); }
            if l.save_img_btn.contains(px, py) { return Some(TrHit::SaveTrImage); }
            if l.footer_tts_btn.contains(px, py) { return Some(TrHit::FooterTts); }
            if l.footer_copy_btn.contains(px, py) { return Some(TrHit::FooterCopyText); }
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_tr_glass_frame(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        dwrite: &IDWriteFactory,
        fonts: &GlassFonts,
        state: &mut TrGlassState,
        layout: &TrGlassLayout,
        orig_bmp: Option<&ID2D1Bitmap>,
        tr_bmp: Option<&ID2D1Bitmap>,
        scale: f32,
        use_acrylic: bool,
    ) -> Result<(), FeatureWindowError> {
        let theme = GTheme::resolve(state.is_dark);
        let white = GColor::rgb(255, 255, 255);
        unsafe {
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();

            // 1. Ambient Liquid Glass Shell
            draw_glass_shell_bg(rt, cache, &theme, layout.win_w, layout.win_h, scale, use_acrylic);

            // 2. Topbar (`AI 翻译` + Mode Segmented Pill + Pin + Caption Buttons)
            draw_glass_pane(rt, cache, &theme, layout.topbar, false, scale);
            let br = layout.badge;
            draw_g_shadow(rt, cache, br, 7.0, 1.5, 1.5, GColor::rgba(0, 0, 0, 0.25));
            if let Some(ref bg) = cache.badge_cyan_grad {
                bg.SetStartPoint(g_pt!(br.x, br.y));
                bg.SetEndPoint(g_pt!(br.x, br.bottom()));
                rt.FillRoundedRectangle(&br.to_rounded(7.0), bg);
            }
            draw_g_specular_top(rt, cache, br, 5.0, GColor::rgba(255, 255, 255, 0.44), scale);
            cache.draw_text(rt, "译", &fonts.badge_center, br, white);
            if layout.mode_seg.x >= br.right() + 80.0 {
                cache.draw_text(
                    rt,
                    "AI 翻译",
                    &fonts.title,
                    GRect::new(br.right() + 10.0, layout.topbar.y, 72.0, TOPBAR_H),
                    theme.text_ink,
                );
            }

            let mode_hov = match state.hover {
                Some(TrHit::ModeSeg(i)) => Some(i),
                _ => None,
            };
            draw_g_segmented(
                rt,
                cache,
                fonts,
                &theme,
                layout.mode_seg,
                if layout.mode_seg.w < 168.0 {
                    &["覆盖", "对照", "双屏"]
                } else if layout.mode_seg.w < 350.0 {
                    &["图译图", "图译文", "双屏对比"]
                } else {
                    &["图译图 (原位覆盖)", "图译文 (对照)", "原图译图 (双屏)"]
                },
                state.display_mode as usize,
                mode_hov,
                scale,
            );

            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.topmost_btn,
                "置顶",
                if state.topmost { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(TrHit::Topmost),
                state.pressed == Some(TrHit::Topmost),
                true,
                scale,
            );
            let cap_hov = match state.hover {
                Some(TrHit::CapMin) => Some(0),
                Some(TrHit::CapMax) => Some(1),
                Some(TrHit::CapClose) => Some(2),
                _ => None,
            };
            draw_g_caption_buttons(
                rt,
                cache,
                &theme,
                layout.cap_min,
                layout.cap_max,
                layout.cap_close,
                cap_hov,
                state.is_maximized,
                scale,
            );

            // 3. Language & Hold-to-Peek Control Bar
            draw_glass_pane(rt, cache, &theme, layout.lang_bar, true, scale);
            let det = &state.ctrl.result.detected_source_lang;
            let src_lbl = if det.is_empty() {
                "自动检测".to_string()
            } else if layout.src_lang_pill.w < 96.0 {
                translation_lang_label_zh(det).to_string()
            } else {
                format!("自动 · {}", translation_lang_label_zh(det))
            };
            rt.FillRoundedRectangle(&layout.src_lang_pill.to_rounded(14.0), cache.brush(theme.panel_alt));
            rt.DrawRoundedRectangle(&layout.src_lang_pill.inset(0.5, 0.5).to_rounded(13.5), cache.brush(theme.card_border), 0.9, None);
            cache.draw_text(rt, &src_lbl, &fonts.small_center, layout.src_lang_pill, theme.text_ink);

            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.swap_btn,
                "⇄",
                GPillVariant::AccentSoft,
                state.hover == Some(TrHit::SwapLangs),
                state.pressed == Some(TrHit::SwapLangs),
                true,
                scale,
            );

            let tgt_lbl = format!("{} ▾", translation_lang_label_zh(&state.ctrl.target_lang));
            let tgt_open = state.dropdown.as_ref().is_some_and(|d| d.tag == 1);
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.target_lang_btn,
                &tgt_lbl,
                if tgt_open { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(TrHit::TargetLangBtn),
                state.pressed == Some(TrHit::TargetLangBtn),
                true,
                scale,
            );

            let fb_triggered = !state.ctrl.result.effective_target_lang.is_empty()
                && !state.ctrl.result.effective_target_lang.eq_ignore_ascii_case(&state.ctrl.target_lang)
                && state.ctrl.target_lang != "auto";
            let fb_lbl = if fb_triggered {
                format!("已回退: {}", translation_lang_label_zh(&state.ctrl.result.effective_target_lang))
            } else {
                format!("备用: {} ▾", translation_lang_label_zh(&state.ctrl.fallback_lang))
            };
            let fb_open = state.dropdown.as_ref().is_some_and(|d| d.tag == 2);
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.fallback_lang_btn,
                &fb_lbl,
                if fb_triggered || fb_open { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(TrHit::FallbackLangBtn),
                state.pressed == Some(TrHit::FallbackLangBtn),
                true,
                scale,
            );

            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.peek_btn,
                if layout.peek_btn.w < 130.0 {
                    if state.peek_original { "原图" } else { "按住对比" }
                } else if state.peek_original { "正在查看原图" } else { "按住对比原图 (Space)" },
                if state.peek_original { GPillVariant::ActiveChip } else { GPillVariant::Secondary },
                state.hover == Some(TrHit::PeekOriginalBtn),
                state.pressed == Some(TrHit::PeekOriginalBtn) || state.peek_original,
                true,
                scale,
            );
            draw_g_pill_btn(
                rt,
                cache,
                fonts,
                &theme,
                layout.retranslate_btn,
                if state.loading_stage.is_some() { "翻译中…" } else if layout.retranslate_btn.w < 58.0 { "重译" } else { "重新翻译" },
                GPillVariant::AccentSoft,
                state.hover == Some(TrHit::RetranslateBtn),
                state.pressed == Some(TrHit::RetranslateBtn),
                true,
                scale,
            );

            // 4. Main Content Surface (3 Modes!)
            match state.display_mode {
                TrDisplayMode::InPlaceImage => {
                    draw_glass_pane(rt, cache, &theme, layout.body_rect, false, scale);
                    if let Some(canvas) = layout.single_canvas {
                        rt.PushAxisAlignedClip(&canvas.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                        let showing_orig = state.peek_original || tr_bmp.is_none();
                        let active_bmp = if showing_orig { orig_bmp } else { tr_bmp };
                        if let Some(bmp) = active_bmp {
                            state.viewport.paint_bitmap(rt, cache, &theme, canvas, bmp, state.frame.width, state.frame.height);
                        }
                        if !showing_orig {
                            if let Some(hi) = state.hovered_region
                                && let Some(reg) = state.ctrl.result.regions.get(hi)
                            {
                                let sr = state.viewport.image_rect_to_screen(canvas, state.frame.width, state.frame.height, reg.bounds);
                                rt.FillRoundedRectangle(&sr.inset(-2.0, -2.0).to_rounded(4.0), cache.brush(theme.accent.with_alpha(0.16)));
                                rt.DrawRoundedRectangle(&sr.inset(-2.0, -2.0).to_rounded(4.0), cache.brush(theme.accent.with_alpha(0.75)), 1.3, None);
                            }
                        }
                        if let Some(ref stage) = state.loading_stage {
                            draw_g_image_scan_shimmer(rt, cache, &theme, canvas, state.shimmer_phase);
                            let pill = GRect::new(canvas.x + (canvas.w - 236.0) * 0.5, canvas.y + 16.0, 236.0, 30.0);
                            draw_g_shadow(rt, cache, pill, 15.0, 3.0, 2.0, theme.shadow);
                            rt.FillRoundedRectangle(&pill.to_rounded(15.0), cache.brush(theme.popover_bg.with_alpha(0.92)));
                            rt.DrawRoundedRectangle(&pill.inset(0.5, 0.5).to_rounded(14.5), cache.brush(theme.accent.with_alpha(0.55)), 1.0, None);
                            cache.draw_text(rt, stage, &fonts.small_center, pill, theme.accent);
                        } else if state.peek_original {
                            let badge_r = GRect::new(canvas.right() - 126.0, canvas.y + 12.0, 114.0, 26.0);
                            rt.FillRoundedRectangle(&badge_r.to_rounded(13.0), cache.brush(theme.accent));
                            cache.draw_text(rt, "原图对比预览", &fonts.pill_bold, badge_r, white);
                        }
                        rt.PopAxisAlignedClip();
                    }
                }
                TrDisplayMode::DualSplit => {
                    if let (Some(lp), Some(lc), Some(rp), Some(rc)) =
                        (layout.left_pane, layout.left_canvas, layout.right_pane, layout.right_canvas)
                    {
                        draw_glass_pane(rt, cache, &theme, lp, true, scale);
                        draw_glass_pane(rt, cache, &theme, rp, false, scale);

                        // Headers
                        let lh_r = GRect::new(lp.x + 14.0, lp.y + 7.0, (lp.w - 28.0).min(140.0), 22.0);
                        rt.FillRoundedRectangle(&lh_r.to_rounded(11.0), cache.brush(theme.panel_alt));
                        cache.draw_text(rt, "原图 · Original", &fonts.pill_bold, lh_r, theme.text_muted);

                        let rh_txt = if state.loading_stage.is_some() {
                            "译图 · 正在生成…"
                        } else {
                            "译图 · Translated (WCAG)"
                        };
                        let rh_r = GRect::new(rp.x + 14.0, rp.y + 7.0, (rp.w - 28.0).min(174.0), 22.0);
                        rt.FillRoundedRectangle(&rh_r.to_rounded(11.0), cache.brush(theme.accent_soft));
                        cache.draw_text(rt, rh_txt, &fonts.pill_bold, rh_r, theme.accent);

                        // Left: Original GPU bitmap
                        rt.PushAxisAlignedClip(&lc.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                        if let Some(bmp) = orig_bmp {
                            state.viewport.paint_bitmap(rt, cache, &theme, lc, bmp, state.frame.width, state.frame.height);
                        }
                        if let Some(hi) = state.hovered_region
                            && let Some(reg) = state.ctrl.result.regions.get(hi)
                        {
                            let sr = state.viewport.image_rect_to_screen(lc, state.frame.width, state.frame.height, reg.bounds);
                            rt.FillRoundedRectangle(&sr.inset(-2.0, -2.0).to_rounded(4.0), cache.brush(theme.accent.with_alpha(0.18)));
                            rt.DrawRoundedRectangle(&sr.inset(-2.0, -2.0).to_rounded(4.0), cache.brush(theme.accent.with_alpha(0.85)), 1.4, None);
                        }
                        rt.PopAxisAlignedClip();

                        // Right: Translated GPU bitmap (or peek original if holding Space!)
                        rt.PushAxisAlignedClip(&rc.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                        let right_bmp = if state.peek_original { orig_bmp } else { tr_bmp.or(orig_bmp) };
                        if let Some(bmp) = right_bmp {
                            state.viewport.paint_bitmap(rt, cache, &theme, rc, bmp, state.frame.width, state.frame.height);
                        }
                        if let Some(hi) = state.hovered_region
                            && let Some(reg) = state.ctrl.result.regions.get(hi)
                        {
                            let sr = state.viewport.image_rect_to_screen(rc, state.frame.width, state.frame.height, reg.bounds);
                            rt.FillRoundedRectangle(&sr.inset(-2.0, -2.0).to_rounded(4.0), cache.brush(theme.status_ok.with_alpha(0.16)));
                            rt.DrawRoundedRectangle(&sr.inset(-2.0, -2.0).to_rounded(4.0), cache.brush(theme.status_ok.with_alpha(0.85)), 1.4, None);
                        }
                        if let Some(ref stage) = state.loading_stage {
                            draw_g_image_scan_shimmer(rt, cache, &theme, rc, state.shimmer_phase);
                            let width = (rc.w - 12.0).min(220.0);
                            let pill = GRect::new(rc.x + (rc.w - width) * 0.5, rc.y + 14.0, width, 28.0);
                            rt.FillRoundedRectangle(&pill.to_rounded(14.0), cache.brush(theme.popover_bg.with_alpha(0.92)));
                            cache.draw_text(rt, stage, &fonts.small_center, pill, theme.accent);
                        }
                        rt.PopAxisAlignedClip();
                    }
                }
                TrDisplayMode::CardText => {
                    if let (Some(sc), Some(se), Some(dc), Some(de)) =
                        (layout.src_card, layout.src_editor_rect, layout.dst_card, layout.dst_editor_rect)
                    {
                        draw_glass_pane(rt, cache, &theme, sc, true, scale);
                        draw_glass_pane(rt, cache, &theme, dc, false, scale);

                        let title_width = |card: GRect, first: Option<GRect>| {
                            first.map_or(card.w - 24.0, |r| (r.x - card.x - 16.0).max(0.0))
                        };
                        let src_title_w = title_width(sc, layout.src_merge_btn);
                        let dst_title_w = title_width(dc, layout.dst_tts_btn);
                        cache.draw_text(
                            rt,
                            if src_title_w < 134.0 { "原文" } else { "原文 · Ctrl+Enter 重译" },
                            &fonts.body_med,
                            GRect::new(sc.x + 10.0, sc.y + 10.0, src_title_w, 26.0),
                            theme.text_ink,
                        );
                        if let Some(r) = layout.src_merge_btn {
                            draw_g_pill_btn(rt, cache, fonts, &theme, r, if r.w < 58.0 { "合并" } else { "合并换行" }, GPillVariant::Secondary, state.hover == Some(TrHit::SrcMergeLines), state.pressed == Some(TrHit::SrcMergeLines), true, scale);
                        }
                        if let Some(r) = layout.src_split_btn {
                            draw_g_pill_btn(rt, cache, fonts, &theme, r, if r.w < 58.0 { "拆分" } else { "拆分标识" }, GPillVariant::Secondary, state.hover == Some(TrHit::SrcSplitIdents), state.pressed == Some(TrHit::SrcSplitIdents), true, scale);
                        }
                        if let Some(r) = layout.src_tts_btn {
                            draw_g_pill_btn(rt, cache, fonts, &theme, r, "朗读", GPillVariant::Secondary, state.hover == Some(TrHit::SrcTts), state.pressed == Some(TrHit::SrcTts), true, scale);
                        }
                        if let Some(r) = layout.src_copy_btn {
                            draw_g_pill_btn(rt, cache, fonts, &theme, r, "复制", GPillVariant::Secondary, state.hover == Some(TrHit::SrcCopy), state.pressed == Some(TrHit::SrcCopy), true, scale);
                        }
                        state.src_editor.paint(
                            rt,
                            cache,
                            dwrite,
                            fonts,
                            &theme,
                            se,
                            13.5,
                            state.caret_visible,
                            "正在识别原文，或直接输入文本后按 Ctrl+Enter 翻译…",
                        );

                        let dst_title = match state.elapsed_ms {
                            Some(ms) if ms > 0 => format!("译文 · {} ({ms} ms)", state.provider_label()),
                            _ => format!("译文 · {}", state.provider_label()),
                        };
                        cache.draw_text(
                            rt,
                            if dst_title_w < 90.0 { "译文" } else { &dst_title },
                            &fonts.body_med,
                            GRect::new(dc.x + 10.0, dc.y + 10.0, dst_title_w, 26.0),
                            theme.text_ink,
                        );
                        if let Some(r) = layout.dst_tts_btn {
                            draw_g_pill_btn(rt, cache, fonts, &theme, r, "朗读", GPillVariant::Secondary, state.hover == Some(TrHit::DstTts), state.pressed == Some(TrHit::DstTts), true, scale);
                        }
                        if let Some(r) = layout.dst_copy_btn {
                            draw_g_pill_btn(rt, cache, fonts, &theme, r, "复制译文", GPillVariant::AccentSoft, state.hover == Some(TrHit::DstCopy), state.pressed == Some(TrHit::DstCopy), true, scale);
                        }

                        if let Some(ref err) = state.error_msg {
                            rt.FillRoundedRectangle(&de.to_rounded(12.0), cache.brush(theme.status_danger.with_alpha(0.11)));
                            rt.DrawRoundedRectangle(&de.inset(0.5, 0.5).to_rounded(11.5), cache.brush(theme.status_danger.with_alpha(0.38)), 1.0, None);
                            let brief = de.h < 112.0;
                            cache.draw_text(
                                rt,
                                if brief { err } else { "翻译连接失败，请检查网络或代理设置" },
                                &fonts.body_med,
                                GRect::new(de.x + 10.0, de.y + 4.0, de.w - 20.0, 22.0),
                                theme.status_danger,
                            );
                            if !brief {
                                cache.draw_text(
                                    rt, err, &fonts.small_med,
                                    GRect::new(de.x + 10.0, de.y + 34.0, de.w - 20.0, 24.0),
                                    theme.text_muted,
                                );
                            }
                            if let Some(rb) = layout.dst_retry_btn {
                                draw_g_pill_btn(rt, cache, fonts, &theme, rb, "立即重试", GPillVariant::PrimaryGlass, state.hover == Some(TrHit::DstRetry), state.pressed == Some(TrHit::DstRetry), true, scale);
                            }
                        } else if let Some(ref stage) = state.loading_stage && !state.streaming_active {
                            rt.FillRoundedRectangle(&de.to_rounded(12.0), cache.brush(theme.surface_bg.with_alpha(if theme.is_dark { 0.85 } else { 0.94 })));
                            rt.DrawRoundedRectangle(&de.inset(0.5, 0.5).to_rounded(11.5), cache.brush(theme.card_border), 1.0, None);
                            draw_g_shimmer_skeleton(rt, cache, fonts, &theme, de, state.shimmer_phase, stage);
                        } else {
                            state.dst_editor.paint(
                                rt,
                                cache,
                                dwrite,
                                fonts,
                                &theme,
                                de,
                                13.5,
                                false,
                                "等待翻译结果…",
                            );
                        }
                    }
                }
            }

            // 5. Bottom Floating Liquid Glass Action Bar
            draw_glass_pane(rt, cache, &theme, layout.bottom_bar, false, scale);
            if let (Some(zo), Some(zr), Some(zi)) =
                (layout.zoom_out_btn, layout.zoom_reset_btn, layout.zoom_in_btn)
            {
                draw_g_pill_btn(rt, cache, fonts, &theme, zo, "−", GPillVariant::Secondary, state.hover == Some(TrHit::ZoomOut), state.pressed == Some(TrHit::ZoomOut), true, scale);
                let ztxt = format!("{:.0}%", state.viewport.zoom * 100.0);
                draw_g_pill_btn(rt, cache, fonts, &theme, zr, &ztxt, GPillVariant::Secondary, state.hover == Some(TrHit::ZoomReset), state.pressed == Some(TrHit::ZoomReset), true, scale);
                draw_g_pill_btn(rt, cache, fonts, &theme, zi, "+", GPillVariant::Secondary, state.hover == Some(TrHit::ZoomIn), state.pressed == Some(TrHit::ZoomIn), true, scale);
                let stat_r = GRect::new(zi.right() + 12.0, layout.bottom_bar.y, (layout.pin_btn.x - zi.right() - 20.0).max(0.0), layout.bottom_bar.h);
                let info = match state.elapsed_ms {
                    Some(ms) if ms > 0 => format!("{} · {} 段 · {ms} ms", state.provider_label(), state.ctrl.result.regions.len()),
                    _ => format!("{} · 滚轮缩放 / 拖动平移", state.provider_label()),
                };
                cache.draw_text(rt, &info, &fonts.subtitle, stat_r, theme.text_subtle);
            } else {
                let stat_r = GRect::new(layout.bottom_bar.x + 14.0, layout.bottom_bar.y, (layout.pin_btn.x - layout.bottom_bar.x - 24.0).max(0.0), layout.bottom_bar.h);
                let info = format!(
                    "{} · 按 Ctrl+Enter 重译 · 切换目标语言自动重译",
                    state.provider_label()
                );
                cache.draw_text(rt, &info, &fonts.subtitle, stat_r, theme.text_subtle);
            }

            draw_g_pill_btn(rt, cache, fonts, &theme, layout.pin_btn, if layout.pin_btn.w < 58.0 { "贴图" } else { "贴到桌面" }, GPillVariant::AccentSoft, state.hover == Some(TrHit::PinToDesktop), state.pressed == Some(TrHit::PinToDesktop), true, scale);
            draw_g_pill_btn(rt, cache, fonts, &theme, layout.copy_img_btn, if layout.copy_img_btn.w < 58.0 { "拷图" } else { "复制译图" }, GPillVariant::Secondary, state.hover == Some(TrHit::CopyTrImage), state.pressed == Some(TrHit::CopyTrImage), true, scale);
            draw_g_pill_btn(rt, cache, fonts, &theme, layout.save_img_btn, if layout.save_img_btn.w < 58.0 { "存图" } else { "保存译图" }, GPillVariant::Secondary, state.hover == Some(TrHit::SaveTrImage), state.pressed == Some(TrHit::SaveTrImage), true, scale);
            let tts_lbl = if layout.footer_tts_btn.w < 68.0 { "朗读" } else if state.tts_busy.load(Ordering::Relaxed) { "朗读中…" } else { "朗读 TTS" };
            draw_g_pill_btn(rt, cache, fonts, &theme, layout.footer_tts_btn, tts_lbl, GPillVariant::Secondary, state.hover == Some(TrHit::FooterTts), state.pressed == Some(TrHit::FooterTts), true, scale);
            draw_g_pill_btn(rt, cache, fonts, &theme, layout.footer_copy_btn, if layout.footer_copy_btn.w < 58.0 { "复制" } else { "复制译文" }, GPillVariant::PrimaryGlass, state.hover == Some(TrHit::FooterCopyText), state.pressed == Some(TrHit::FooterCopyText), true, scale);

            // 6. Floating Language Dropdown
            if let Some(ref dd) = state.dropdown {
                let hov = match state.hover {
                    Some(TrHit::DropdownItem(i)) => Some(i),
                    _ => None,
                };
                dd.paint(rt, cache, fonts, &theme, layout.win_w, layout.win_h, hov, scale);
            }

            // 7. Floating Toast
            if let Some(ref toast) = state.toast {
                draw_g_toast(rt, cache, fonts, &theme, layout.win_w, layout.bottom_bar.y, toast);
            }

            rt.EndDraw(None, None)
                .map_err(|e| FeatureWindowError::Window(format!("Translate EndDraw: {e}")))?;
        }
        Ok(())
    }

    struct TrReadyPayload {
        result: Result<(TranslationResult, Option<RgbaFrame>, Option<OcrResult>), String>,
        elapsed_ms: u64,
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_translate_bg_worker(
        hwnd: HWND,
        frame: RgbaFrame,
        cached_ocr: Option<OcrResult>,
        edited_source: Option<String>,
        existing_regions: Vec<TranslationRegion>,
        provider: TranslationProviderConfig,
        proxy: ProxyConfig,
        target_lang: String,
        fallback_lang: Option<String>,
        want_image_overlay: bool,
        allow_streaming: bool,
        gen_id: u64,
        active_gen: Arc<AtomicU64>,
    ) {
        let hwnd_raw = hwnd.0 as usize;
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let backend = ConfigurableTranslateBackend::new(provider).with_proxy(proxy);

            let is_stale = || active_gen.load(Ordering::Acquire) != gen_id;
            let h = HWND(hwnd_raw as *mut c_void);

            // Stage 1: Ensure OCR if needed
            let ocr_opt = if cached_ocr.is_some() {
                cached_ocr
            } else if edited_source.as_ref().is_none_or(|s| s.trim().is_empty()) {
                match WinRtOcrEngine::new().recognize(&frame, None) {
                    Ok(ocr) => {
                        if is_stale() {
                            return;
                        }
                        let boxed = Box::into_raw(Box::new(ocr.clone()));
                        let ok = unsafe {
                            IsWindow(Some(h)).as_bool()
                                && PostMessageW(
                                    Some(h),
                                    WM_APP_TR_OCR_READY,
                                    WPARAM(gen_id as usize),
                                    LPARAM(boxed as isize),
                                )
                                .is_ok()
                        };
                        if !ok {
                            unsafe { drop(Box::from_raw(boxed)); }
                            return;
                        }
                        Some(ocr)
                    }
                    Err(e) => {
                        if !is_stale() {
                            let boxed = Box::into_raw(Box::new(TrReadyPayload {
                                result: Err(format!("本地 OCR 识别失败：{e}")),
                                elapsed_ms: t0.elapsed().as_millis() as u64,
                            }));
                            let ok = unsafe {
                                IsWindow(Some(h)).as_bool()
                                    && PostMessageW(Some(h), WM_APP_TR_READY, WPARAM(gen_id as usize), LPARAM(boxed as isize)).is_ok()
                            };
                            if !ok {
                                unsafe { drop(Box::from_raw(boxed)); }
                            }
                        }
                        return;
                    }
                }
            } else {
                None
            };

            if is_stale() {
                return;
            }

            // Stage 2: Fast single-request batch translation (or SSE streaming for CardText AI models)
            let req = TranslationRequest {
                source_text: edited_source.clone().filter(|s| !s.trim().is_empty()),
                source_lang: None,
                target_lang,
                fallback_lang,
                mode: if want_image_overlay {
                    TranslationMode::ImageToImage
                } else {
                    TranslationMode::ImageToText
                },
            };

            let tr_res: Result<TranslationResult, String> = if edited_source
                .as_ref()
                .is_none_or(|s| s.trim().is_empty())
                && let Some(ref ocr) = ocr_opt
                && !ocr.blocks.is_empty()
            {
                backend
                    .translate_image_blocks(&frame, ocr, &req)
                    .map_err(|e| e.to_string())
            } else if allow_streaming && req.source_text.is_some() {
                let mut last_post = Instant::now() - Duration::from_millis(50);
                let mut acc = String::new();
                let res = backend
                    .translate_text_streaming(&req, |chunk| {
                        if is_stale() {
                            return;
                        }
                        acc.push_str(chunk);
                        if last_post.elapsed() >= Duration::from_millis(33) {
                            last_post = Instant::now();
                            let boxed = Box::into_raw(Box::new(acc.clone()));
                            let ok = unsafe {
                                IsWindow(Some(h)).as_bool()
                                    && PostMessageW(Some(h), WM_APP_TR_CHUNK, WPARAM(gen_id as usize), LPARAM(boxed as isize)).is_ok()
                            };
                            if !ok {
                                unsafe { drop(Box::from_raw(boxed)); }
                            }
                        }
                    })
                    .map_err(|e| e.to_string());
                res.map(|mut r| {
                    if r.regions.is_empty() && !existing_regions.is_empty() {
                        let dst_lines: Vec<&str> = r.translated_text.lines().collect();
                        if dst_lines.len() == existing_regions.len() {
                            r.regions = existing_regions
                                .iter()
                                .cloned()
                                .enumerate()
                                .map(|(i, mut reg)| {
                                    reg.translated_text = dst_lines[i].trim().to_string();
                                    reg
                                })
                                .collect();
                        } else {
                            r.regions = existing_regions.clone();
                        }
                    }
                    r
                })
            } else if let Some(ref ocr) = ocr_opt
                && !ocr.blocks.is_empty()
                && want_image_overlay
            {
                backend
                    .translate_image_blocks(&frame, ocr, &req)
                    .map_err(|e| e.to_string())
            } else {
                backend
                    .translate_text(&req)
                    .map_err(|e| e.to_string())
                    .map(|mut r| {
                        if r.regions.is_empty() && !existing_regions.is_empty() {
                            let dst_lines: Vec<&str> = r.translated_text.lines().collect();
                            if dst_lines.len() == existing_regions.len() {
                                r.regions = existing_regions
                                    .iter()
                                    .cloned()
                                    .enumerate()
                                    .map(|(i, mut reg)| {
                                        reg.translated_text = dst_lines[i].trim().to_string();
                                        reg
                                    })
                                    .collect();
                            }
                        }
                        r
                    })
            };

            if is_stale() {
                return;
            }

            // Stage 3: Render high-fidelity WCAG in-place translated overlay on worker thread!
            let final_res = tr_res.map(|mut res| {
                if res.regions.is_empty() && !res.translated_text.trim().is_empty() {
                    res.regions.push(TranslationRegion {
                        bounds: RectF::new(
                            12.0,
                            12.0,
                            (frame.width as f32 - 24.0).max(24.0),
                            (frame.height as f32 - 24.0).max(24.0),
                        ),
                        source_text: res.source_text.clone(),
                        translated_text: res.translated_text.clone(),
                    });
                }
                let overlay = if !res.regions.is_empty() {
                    Some(render_translated_image_overlay(&frame, &res))
                } else {
                    None
                };
                (res, overlay, ocr_opt)
            });

            let payload = Box::into_raw(Box::new(TrReadyPayload {
                result: final_res,
                elapsed_ms: t0.elapsed().as_millis() as u64,
            }));
            let ok = unsafe {
                IsWindow(Some(h)).as_bool()
                    && PostMessageW(
                        Some(h),
                        WM_APP_TR_READY,
                        WPARAM(gen_id as usize),
                        LPARAM(payload as isize),
                    )
                    .is_ok()
            };
            if !ok {
                unsafe { drop(Box::from_raw(payload)); }
            }
        });
    }

    struct LiveTrWindow {
        state: TrGlassState,
        layout: TrGlassLayout,
        dpi: f32,
        w_dip: f32,
        h_dip: f32,
        renderer: Option<GlassRenderer>,
        pending: VecDeque<DeferredTrAction>,
        closed: bool,
        tracking_mouse: bool,
        anim_active: bool,
        last_anim_tick: Option<Instant>,
        last_stream_paint: Option<Instant>,
        cur_arrow: HCURSOR,
        cur_hand: HCURSOR,
        cur_ibeam: HCURSOR,
        cur_sizeall: HCURSOR,
    }

    impl LiveTrWindow {
        fn rebuild_layout(&mut self) {
            self.layout = self.state.compute_layout(self.w_dip, self.h_dip);
        }

        fn ensure_anim_timer(&mut self, hwnd: HWND) {
            let need = self.state.viewport.is_animating()
                || self.state.src_editor.is_scroll_animating()
                || self.state.dst_editor.is_scroll_animating();
            if need && !self.anim_active {
                self.anim_active = true;
                self.last_anim_tick = Some(Instant::now());
                unsafe {
                    let _ = SetTimer(Some(hwnd), TIMER_ANIM_ID, 8, None);
                }
            } else if !need && self.anim_active {
                self.anim_active = false;
                self.last_anim_tick = None;
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_ANIM_ID);
                }
            }
        }

        fn invalidate(&self, hwnd: HWND) {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }

        fn show_toast(&mut self, hwnd: HWND, msg: impl Into<String>, tone: GTone) {
            self.state.toast = Some(GlassToast {
                message: msg.into(),
                tone,
                expires_at: Instant::now() + Duration::from_millis(2100),
            });
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_TOAST_ID, 2200, None);
            }
        }

        fn sync_timers(&self, hwnd: HWND) {
            unsafe {
                if self.state.loading_stage.is_some() {
                    let _ = SetTimer(Some(hwnd), TIMER_SHIMMER_ID, 33, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
                }
                if self.state.src_editor.focused {
                    let _ = SetTimer(Some(hwnd), TIMER_CARET_ID, 530, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_CARET_ID);
                }
            }
        }

        fn paint_now(&mut self) {
            let Some(ref mut r) = self.renderer else { return };
            let Some(rt) = r.render_target() else { return };
            if r.cache.is_none() {
                r.cache = unsafe { GlassBrushCache::create(&rt, &r.d2d1_factory) };
            }
            let Some(ref mut cache) = r.cache else { return };
            let orig_bmp = r.bitmaps.first().and_then(|b| b.as_ref());
            let tr_bmp = r.bitmaps.get(1).and_then(|b| b.as_ref());
            let scale = (self.dpi / 96.0).max(1.0);
            let use_acrylic = self.state.backdrop_active;
            let _ = paint_tr_glass_frame(
                &rt,
                cache,
                &r.dwrite_factory,
                &r.fonts,
                &mut self.state,
                &self.layout,
                orig_bmp,
                tr_bmp,
                scale,
                use_acrylic,
            );
            r.present();
        }

        fn trigger_async_translate(&mut self, hwnd: HWND, use_edited_source: bool) {
            let gen_id = self.state.active_gen.fetch_add(1, Ordering::AcqRel) + 1;
            self.state.error_msg = None;
            self.state.streaming_active = false;
            self.state.shimmer_phase = 0.0;
            let edited = if use_edited_source && !self.state.src_editor.text.trim().is_empty() {
                Some(self.state.src_editor.text.clone())
            } else {
                None
            };
            self.state.loading_stage = Some(
                if edited.is_none() && self.state.cached_ocr.is_none() {
                    "正在离线识别截图文字…".to_string()
                } else {
                    format!(
                        "正在翻译为{}…",
                        translation_lang_label_zh(&self.state.ctrl.target_lang)
                    )
                },
            );
            self.sync_timers(hwnd);
            self.rebuild_layout();
            spawn_translate_bg_worker(
                hwnd,
                self.state.frame.clone(),
                self.state.cached_ocr.clone(),
                edited,
                self.state.ctrl.result.regions.clone(),
                self.state.provider.clone(),
                self.state.proxy.clone(),
                self.state.ctrl.target_lang.clone(),
                self.state
                    .ctrl
                    .enable_fallback
                    .then(|| self.state.ctrl.fallback_lang.clone()),
                self.state.display_mode != TrDisplayMode::CardText,
                self.state.display_mode == TrDisplayMode::CardText,
                gen_id,
                Arc::clone(&self.state.active_gen),
            );
        }
    }

    pub(super) fn open_translation_window_async_impl(
        mut source: TranslateAsyncSource<'_>,
        config: &AppConfig,
    ) -> Result<TranslationWindowOutcome, FeatureWindowError> {
        let on_pin = source.on_pin_translated_image.take();
        let font_pref = config.appearance.theme_font.clone();

        unsafe {
            let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let com_owned = com_hr.is_ok();
            if !com_owned && com_hr != RPC_E_CHANGED_MODE {
                return Err(FeatureWindowError::Window(format!("CoInitializeEx: {com_hr:?}")));
            }
            let res = run_tr_window_inner(source, on_pin, config, &font_pref);
            if com_owned {
                CoUninitialize();
            }
            res
        }
    }

    unsafe fn run_tr_window_inner(
        source: TranslateAsyncSource<'_>,
        mut on_pin: Option<crate::ui_contract::PinTranslatedImageCallback<'_>>,
        config: &AppConfig,
        font_pref: &str,
    ) -> Result<TranslationWindowOutcome, FeatureWindowError> {
        unsafe {
            let (hwnd, mut renderer, supports_alpha, dpi, w_dip, h_dip) =
                create_frameless_glass_window(
                    "SwiftPin_LiquidGlassTranslate_v2",
                    "Pip 点影 — AI 翻译",
                    tr_glass_wnd_proc,
                    TR_DEFAULT_W,
                    TR_DEFAULT_H,
                    font_pref,
                    2,
                )?;

            // Upload original screenshot ONCE to GPU slot 0 (< 2 ms)
            renderer.upload_slot(0, &source.frame);

            let mut state = TrGlassState::new(
                source.frame,
                source.cached_ocr,
                source.initial_source_text,
                source.initial_result,
                source.initial_mode,
                source.proxy,
                config,
                None,
            );
            if let Some(ref ov) = state.ctrl.rendered_overlay {
                renderer.upload_slot(1, ov);
            }
            let acrylic_ok = supports_alpha && apply_glass_dwm_chrome(hwnd, state.is_dark, true);
            state.backdrop_active = acrylic_ok;
            if !acrylic_ok {
                let _ = apply_glass_dwm_chrome(hwnd, state.is_dark, false);
            }
            let layout = state.compute_layout(w_dip, h_dip);
            let should_auto_run = state.loading_stage.is_some();

            let live_raw = Box::into_raw(Box::new(RefCell::new(LiveTrWindow {
                state,
                layout,
                dpi,
                w_dip,
                h_dip,
                renderer: Some(renderer),
                pending: VecDeque::new(),
                closed: false,
                tracking_mouse: false,
                anim_active: false,
                last_anim_tick: None,
                last_stream_paint: None,
                cur_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                cur_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                cur_ibeam: LoadCursorW(None, IDC_IBEAM).unwrap_or_default(),
                cur_sizeall: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
            })));
            let cell: &RefCell<LiveTrWindow> = &*live_raw;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, live_raw as isize);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            {
                let mut w = cell.borrow_mut();
                w.sync_timers(hwnd);
                w.paint_now();
            }
            let _ = ShowWindow(hwnd, SW_SHOW);

            // Launch async OCR + batch translation AFTER window is painted & visible (< 12 ms!)
            if should_auto_run {
                let mut w = cell.borrow_mut();
                let use_src = !w.state.src_editor.text.trim().is_empty() && w.state.cached_ocr.is_none();
                w.trigger_async_translate(hwnd, use_src);
            }

            let mut msg = MSG::default();
            while !cell.borrow().closed {
                let ret = GetMessageW(&mut msg, None, 0, 0).0;
                if ret == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                    break;
                }
                if ret < 0 {
                    break;
                }
                coalesce_mousemove_msg(hwnd, &mut msg);
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);

                while let Some(act) = { cell.borrow_mut().pending.pop_front() } {
                    match act {
                        DeferredTrAction::Minimize => {
                            let _ = ShowWindow(hwnd, SW_MINIMIZE);
                        }
                        DeferredTrAction::ToggleMaximize => {
                            if IsZoomed(hwnd).as_bool() {
                                let _ = ShowWindow(hwnd, SW_RESTORE);
                            } else {
                                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                            }
                        }
                        DeferredTrAction::ToggleTopmost => {
                            let top = cell.borrow().state.topmost;
                            let _ = SetWindowPos(
                                hwnd,
                                Some(if top { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                        DeferredTrAction::PinTranslatedImage(img) => {
                            if let Some(ref mut cb) = on_pin {
                                cb(img);
                                let mut w = cell.borrow_mut();
                                w.show_toast(hwnd, "✓ 已将译图贴到桌面", GTone::Ok);
                                w.invalidate(hwnd);
                            } else {
                                let _ = write_image_to_clipboard(
                                    &img,
                                    ClipboardImageFileMode::Disabled,
                                    None,
                                    &std::env::temp_dir(),
                                );
                                let mut w = cell.borrow_mut();
                                w.show_toast(hwnd, "已复制译图（独立模式下可粘贴为贴图）", GTone::Accent);
                                w.invalidate(hwnd);
                            }
                        }
                        DeferredTrAction::CopyTranslatedImage(img) => {
                            let _ = write_image_to_clipboard(
                                &img,
                                ClipboardImageFileMode::Disabled,
                                None,
                                &std::env::temp_dir(),
                            );
                            let mut w = cell.borrow_mut();
                            w.show_toast(hwnd, "✓ 已复制译图到剪贴板", GTone::Ok);
                            w.invalidate(hwnd);
                        }
                        DeferredTrAction::SaveTranslatedImage(img) => {
                            if let Some(p) = browse_save_file(
                                hwnd,
                                "PNG 图片 (*.png)\0*.png\0\0",
                                "png",
                                "translated.png",
                            ) {
                                let opts = ExportOptions { format: ExportFormat::Png, ..Default::default() };
                                let res = export_image_bytes(&img, None, &opts)
                                    .map_err(FeatureWindowError::from)
                                    .and_then(|b| write_file_checked(&p, &b));
                                let mut w = cell.borrow_mut();
                                match res {
                                    Ok(()) => w.show_toast(hwnd, "✓ 已保存译图 PNG", GTone::Ok),
                                    Err(e) => w.show_toast(hwnd, format!("保存失败：{e}"), GTone::Danger),
                                }
                                w.invalidate(hwnd);
                            }
                        }
                    }
                }
            }

            // Strict zero-idle-RAM COM teardown BEFORE DestroyWindow & CoUninitialize!
            let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
            let _ = KillTimer(Some(hwnd), TIMER_CARET_ID);
            let _ = KillTimer(Some(hwnd), TIMER_TOAST_ID);
            let _ = KillTimer(Some(hwnd), TIMER_ANIM_ID);
            {
                let mut w = cell.borrow_mut();
                w.state.active_gen.fetch_add(1, Ordering::AcqRel);
                w.state.src_editor.clear_com();
                w.state.dst_editor.clear_com();
                w.renderer = None;
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            let live = Box::from_raw(live_raw).into_inner();
            let dst = live.state.dst_editor.text;
            Ok(TranslationWindowOutcome {
                translated_text: (!dst.is_empty()).then_some(dst),
                translated_image: live.state.ctrl.rendered_overlay,
            })
        }
    }

    unsafe extern "system" fn tr_glass_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if msg == WM_NCCALCSIZE && wparam.0 != 0 {
                if IsZoomed(hwnd).as_bool() {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    let monitor = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONEAREST);
                    params.rgrc[0] = glass_work_area(monitor);
                }
                return LRESULT(0);
            }
            if msg == WM_ERASEBKGND {
                return LRESULT(1);
            }
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<LiveTrWindow>;
            if ptr.is_null() {
                if lparam.0 != 0 {
                    match msg {
                        WM_APP_TR_OCR_READY => {
                            drop(Box::from_raw(lparam.0 as *mut OcrResult));
                            return LRESULT(0);
                        }
                        WM_APP_TR_CHUNK => {
                            drop(Box::from_raw(lparam.0 as *mut String));
                            return LRESULT(0);
                        }
                        WM_APP_TR_READY => {
                            drop(Box::from_raw(lparam.0 as *mut TrReadyPayload));
                            return LRESULT(0);
                        }
                        _ => {}
                    }
                }
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            super::dialog::refit_on_work_area_change(hwnd, msg, wparam);
            let cell = &*ptr;

            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let _ = BeginPaint(hwnd, &mut ps);
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.paint_now();
                    }
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_SIZE | WM_DPICHANGED => {
                    if msg == WM_SIZE && lparam.0 == 0 {
                        return LRESULT(0);
                    }
                    if msg == WM_DPICHANGED && lparam.0 != 0 {
                        apply_glass_dpi_rect(hwnd, &*(lparam.0 as *const RECT));
                    }
                    // A DPI change need not change the client pixel size or send WM_SIZE.
                    let (dpi, cw, ch, wd, hd) = query_hwnd_metrics(hwnd);
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.state.is_maximized = IsZoomed(hwnd).as_bool();
                        if (w.dpi, w.w_dip, w.h_dip) != (dpi, wd, hd) {
                            w.dpi = dpi;
                            w.w_dip = wd;
                            w.h_dip = hd;
                            if let Some(ref mut r) = w.renderer {
                                r.resize(cw, ch, dpi);
                            }
                            w.state.dropdown = None;
                            w.rebuild_layout();
                        }
                        w.paint_now();
                    }
                    LRESULT(0)
                }
                WM_APP_TR_OCR_READY => {
                    let ocr = if lparam.0 != 0 {
                        Some(Box::from_raw(lparam.0 as *mut OcrResult))
                    } else {
                        None
                    };
                    if let (Some(ocr), Ok(mut w)) = (ocr, cell.try_borrow_mut())
                        && wparam.0 as u64 == w.state.active_gen.load(Ordering::Acquire)
                    {
                        let text = ocr.format_text(
                            OcrLayoutMode::SmartParagraph,
                            false,
                            PunctuationMode::KeepOriginal,
                            VerticalOrder::RightToLeft,
                        );
                        let det = detect_language(&text);
                        w.state.ctrl.result.detected_source_lang = det.clone();
                        w.state.src_editor.set_text_reset(text);
                        w.state.cached_ocr = Some(*ocr);
                        w.state.loading_stage = Some(format!(
                            "已识别({}) · 正在翻译为{}…",
                            translation_lang_label_zh(&det),
                            translation_lang_label_zh(&w.state.ctrl.target_lang)
                        ));
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_APP_TR_CHUNK => {
                    let mut latest_gen = wparam.0 as u64;
                    let mut latest_chunk = if lparam.0 != 0 {
                        Some(Box::from_raw(lparam.0 as *mut String))
                    } else {
                        None
                    };
                    // Coalesce burst streaming SSE chunks so rapid tokens don't re-layout the entire
                    // DirectWrite paragraph per token, while always reclaiming intermediate Box allocations.
                    let mut extra = MSG::default();
                    while PeekMessageW(&mut extra, Some(hwnd), WM_APP_TR_CHUNK, WM_APP_TR_CHUNK, PM_REMOVE).as_bool() {
                        latest_gen = extra.wParam.0 as u64;
                        if extra.lParam.0 != 0 {
                            latest_chunk = Some(Box::from_raw(extra.lParam.0 as *mut String));
                        }
                    }
                    if let (Some(acc), Ok(mut w)) = (latest_chunk, cell.try_borrow_mut())
                        && latest_gen == w.state.active_gen.load(Ordering::Acquire)
                    {
                        w.state.streaming_active = true;
                        w.state.dst_editor.set_text_reset(*acc);
                        let now = Instant::now();
                        let should_paint = w
                            .last_stream_paint
                            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(16));
                        if should_paint {
                            w.last_stream_paint = Some(now);
                            w.invalidate(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_APP_TR_READY => {
                    let payload = if lparam.0 != 0 {
                        Some(Box::from_raw(lparam.0 as *mut TrReadyPayload))
                    } else {
                        None
                    };
                    if let (Some(p), Ok(mut w)) = (payload, cell.try_borrow_mut())
                        && wparam.0 as u64 == w.state.active_gen.load(Ordering::Acquire)
                    {
                        w.state.loading_stage = None;
                        w.state.streaming_active = false;
                        match p.result {
                            Ok((res, overlay, ocr_opt)) => {
                                w.state.error_msg = None;
                                w.state.elapsed_ms = Some(p.elapsed_ms);
                                if ocr_opt.is_some() {
                                    w.state.cached_ocr = ocr_opt;
                                }
                                if !res.source_text.is_empty() && w.state.src_editor.text.is_empty() {
                                    w.state.src_editor.set_text_reset(res.source_text.clone());
                                }
                                w.state.dst_editor.set_text_reset(res.translated_text.clone());
                                w.state.ctrl.result = res;
                                if let Some(ov) = overlay {
                                    if let Some(ref mut r) = w.renderer {
                                        r.upload_slot(1, &ov);
                                    }
                                    w.state.ctrl.rendered_overlay = Some(ov);
                                }
                            }
                            Err(e) => {
                                w.state.error_msg = Some(e);
                            }
                        }
                        w.sync_timers(hwnd);
                        w.rebuild_layout();
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_APP_TTS_DONE => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        let ok = wparam.0 != 0;
                        w.show_toast(
                            hwnd,
                            if ok { "朗读完成 ✓" } else { "未找到可用本地语音包" },
                            if ok { GTone::Ok } else { GTone::Warn },
                        );
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_LBUTTONDOWN => {
                    let needs_cap = if let Ok(mut w_guard) = cell.try_borrow_mut() {
                        let w = &mut *w_guard;
                        let scale = w.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                        let hit = w.state.hit_test(&w.layout, px, py);
                        w.state.pressed = hit;
                        let mut cap = false;

                        if w.state.dropdown.is_some()
                            && !matches!(hit, Some(TrHit::DropdownItem(_)) | Some(TrHit::TargetLangBtn) | Some(TrHit::FallbackLangBtn))
                        {
                            w.state.dropdown = None;
                        }
                        if hit != Some(TrHit::SrcEditor) && w.state.src_editor.focused {
                            w.state.src_editor.focused = false;
                            w.sync_timers(hwnd);
                        }
                        if hit != Some(TrHit::DstEditor) {
                            w.state.dst_editor.focused = false;
                        }

                        match hit {
                            Some(TrHit::CapMin) => w.pending.push_back(DeferredTrAction::Minimize),
                            Some(TrHit::CapMax) => w.pending.push_back(DeferredTrAction::ToggleMaximize),
                            Some(TrHit::CapClose) => w.closed = true,
                            Some(TrHit::Topmost) => {
                                w.state.topmost = !w.state.topmost;
                                w.pending.push_back(DeferredTrAction::ToggleTopmost);
                            }
                            Some(TrHit::ModeSeg(i)) => {
                                w.state.display_mode = match i {
                                    1 => TrDisplayMode::CardText,
                                    2 => TrDisplayMode::DualSplit,
                                    _ => TrDisplayMode::InPlaceImage,
                                };
                                w.state.ctrl.mode = if w.state.display_mode == TrDisplayMode::CardText {
                                    TranslationMode::ImageToText
                                } else {
                                    TranslationMode::ImageToImage
                                };
                                w.rebuild_layout();
                            }
                            Some(TrHit::SwapLangs) => {
                                let det = w.state.ctrl.result.detected_source_lang.clone();
                                let cur_tgt = w.state.ctrl.target_lang.clone();
                                let next_tgt = if !det.is_empty() && !det.eq_ignore_ascii_case(&cur_tgt) && det != "auto" {
                                    det
                                } else if cur_tgt != w.state.ctrl.fallback_lang {
                                    w.state.ctrl.fallback_lang.clone()
                                } else if cur_tgt == "zh-Hans" {
                                    "en".to_string()
                                } else {
                                    "zh-Hans".to_string()
                                };
                                w.state.ctrl.fallback_lang = if cur_tgt != "auto" { cur_tgt } else { "en".to_string() };
                                w.state.ctrl.target_lang = next_tgt;
                                let use_src = w.state.display_mode == TrDisplayMode::CardText;
                                w.trigger_async_translate(hwnd, use_src);
                            }
                            Some(TrHit::TargetLangBtn) => {
                                if w.state.dropdown.as_ref().is_some_and(|d| d.tag == 1) {
                                    w.state.dropdown = None;
                                } else {
                                    let sel = SUPPORTED_TRANSLATION_LANGUAGES
                                        .iter()
                                        .position(|(c, _)| *c == w.state.ctrl.target_lang)
                                        .unwrap_or(1);
                                    w.state.dropdown = Some(GlassDropdown {
                                        tag: 1,
                                        anchor: w.layout.target_lang_btn,
                                        options: SUPPORTED_TRANSLATION_LANGUAGES
                                            .iter()
                                            .map(|(c, _)| ((*c).to_string(), translation_lang_label_zh(c).to_string()))
                                            .collect(),
                                        selected: sel,
                                        scroll_idx: sel.saturating_sub(4),
                                    });
                                }
                            }
                            Some(TrHit::FallbackLangBtn) => {
                                if w.state.dropdown.as_ref().is_some_and(|d| d.tag == 2) {
                                    w.state.dropdown = None;
                                } else {
                                    let sel = SUPPORTED_TRANSLATION_LANGUAGES
                                        .iter()
                                        .position(|(c, _)| *c == w.state.ctrl.fallback_lang)
                                        .unwrap_or(3);
                                    w.state.dropdown = Some(GlassDropdown {
                                        tag: 2,
                                        anchor: w.layout.fallback_lang_btn,
                                        options: SUPPORTED_TRANSLATION_LANGUAGES
                                            .iter()
                                            .map(|(c, _)| ((*c).to_string(), translation_lang_label_zh(c).to_string()))
                                            .collect(),
                                        selected: sel,
                                        scroll_idx: sel.saturating_sub(4),
                                    });
                                }
                            }
                            Some(TrHit::DropdownItem(idx)) => {
                                if let Some(dd) = w.state.dropdown.take()
                                    && let Some((code, _)) = dd.options.get(idx)
                                {
                                    if dd.tag == 1 {
                                        w.state.ctrl.target_lang = code.clone();
                                    } else {
                                        w.state.ctrl.fallback_lang = code.clone();
                                    }
                                    let use_src = w.state.display_mode == TrDisplayMode::CardText;
                                    w.trigger_async_translate(hwnd, use_src);
                                }
                            }
                            Some(TrHit::PeekOriginalBtn) => {
                                w.state.peek_original = true;
                                cap = true;
                            }
                            Some(TrHit::RetranslateBtn) | Some(TrHit::DstRetry) => {
                                let use_src = w.state.display_mode == TrDisplayMode::CardText;
                                w.trigger_async_translate(hwnd, use_src);
                            }
                            Some(TrHit::ImageSingleCanvas)
                            | Some(TrHit::ImageLeftCanvas)
                            | Some(TrHit::ImageRightCanvas) => {
                                if let Some(hi) = w.state.hovered_region
                                    && let Some(reg) = w.state.ctrl.result.regions.get(hi)
                                {
                                    let txt = if hit == Some(TrHit::ImageLeftCanvas) {
                                        reg.source_text.clone()
                                    } else {
                                        reg.translated_text.clone()
                                    };
                                    if !txt.trim().is_empty() {
                                        copy_text_to_clipboard(hwnd, &txt);
                                        w.show_toast(hwnd, "✓ 已复制该区域译文", GTone::Ok);
                                    }
                                }
                                w.state.dragging_pan = Some((px, py, w.state.viewport.pan_x, w.state.viewport.pan_y));
                                cap = true;
                            }
                            Some(TrHit::SrcMergeLines) => {
                                let merged = merge_hard_line_breaks(&w.state.src_editor.text);
                                w.state.src_editor.set_text_preserve_undo(merged);
                                w.trigger_async_translate(hwnd, true);
                            }
                            Some(TrHit::SrcSplitIdents) => {
                                let split = split_code_identifiers(&w.state.src_editor.text);
                                w.state.src_editor.set_text_preserve_undo(split);
                                w.trigger_async_translate(hwnd, true);
                            }
                            Some(TrHit::SrcTts) => {
                                let txt = w.state.src_editor.text.clone();
                                let lang = w.state.ctrl.result.detected_source_lang.clone();
                                if spawn_background_tts(hwnd, Arc::clone(&w.state.tts_busy), txt, lang) {
                                    w.show_toast(hwnd, "正在后台朗读原文…", GTone::Accent);
                                }
                            }
                            Some(TrHit::SrcCopy) => {
                                let txt = w.state.src_editor.text.clone();
                                copy_text_to_clipboard(hwnd, &txt);
                                w.show_toast(hwnd, "✓ 已复制原文", GTone::Ok);
                            }
                            Some(TrHit::SrcEditor) => {
                                if let Some(rect) = w.layout.src_editor_rect {
                                    let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                                    if let Some(ref r) = w.renderer {
                                        let pos = w.state.src_editor.hit_test_pos(&r.dwrite_factory, &r.fonts.ui_family, 13.5, rect, px, py);
                                        w.state.src_editor.caret_u16 = pos;
                                        if !shift { w.state.src_editor.anchor_u16 = pos; }
                                    }
                                    w.state.src_editor.focused = true;
                                    w.state.src_editor.dragging_sel = true;
                                    w.state.caret_visible = true;
                                    w.sync_timers(hwnd);
                                    cap = true;
                                }
                            }
                            Some(TrHit::DstEditor) => {
                                if let Some(rect) = w.layout.dst_editor_rect {
                                    let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                                    if let Some(ref r) = w.renderer {
                                        let pos = w.state.dst_editor.hit_test_pos(&r.dwrite_factory, &r.fonts.ui_family, 13.5, rect, px, py);
                                        w.state.dst_editor.caret_u16 = pos;
                                        if !shift { w.state.dst_editor.anchor_u16 = pos; }
                                    }
                                    w.state.dst_editor.focused = true;
                                    w.state.dst_editor.dragging_sel = true;
                                    cap = true;
                                }
                            }
                            Some(TrHit::DstTts) | Some(TrHit::FooterTts) => {
                                let txt = w.state.dst_editor.text.clone();
                                let lang = if !w.state.ctrl.result.effective_target_lang.is_empty() {
                                    w.state.ctrl.result.effective_target_lang.clone()
                                } else {
                                    w.state.ctrl.target_lang.clone()
                                };
                                if spawn_background_tts(hwnd, Arc::clone(&w.state.tts_busy), txt, lang) {
                                    w.show_toast(hwnd, "正在后台朗读译文…", GTone::Accent);
                                }
                            }
                            Some(TrHit::DstCopy) | Some(TrHit::FooterCopyText) => {
                                let sel = w.state.dst_editor.selected_text();
                                let txt = if !sel.is_empty() { sel } else { w.state.dst_editor.text.clone() };
                                if !txt.is_empty() {
                                    copy_text_to_clipboard(hwnd, &txt);
                                    w.show_toast(hwnd, "✓ 已复制译文到剪贴板", GTone::Ok);
                                }
                            }
                            Some(TrHit::ZoomOut) => {
                                let c = w.layout.single_canvas.or(w.layout.left_canvas).unwrap_or(w.layout.body_rect);
                                w.state.viewport.zoom_at_smooth(c, w.state.frame.width, w.state.frame.height, c.x + c.w * 0.5, c.y + c.h * 0.5, 0.8);
                                w.ensure_anim_timer(hwnd);
                            }
                            Some(TrHit::ZoomReset) => {
                                w.state.viewport.reset_smooth();
                                w.ensure_anim_timer(hwnd);
                            }
                            Some(TrHit::ZoomIn) => {
                                let c = w.layout.single_canvas.or(w.layout.left_canvas).unwrap_or(w.layout.body_rect);
                                w.state.viewport.zoom_at_smooth(c, w.state.frame.width, w.state.frame.height, c.x + c.w * 0.5, c.y + c.h * 0.5, 1.25);
                                w.ensure_anim_timer(hwnd);
                            }
                            Some(TrHit::PinToDesktop) => {
                                let img = w
                                    .state
                                    .ctrl
                                    .rendered_overlay
                                    .clone()
                                    .unwrap_or_else(|| w.state.frame.clone());
                                w.pending.push_back(DeferredTrAction::PinTranslatedImage(img));
                            }
                            Some(TrHit::CopyTrImage) => {
                                let img = w
                                    .state
                                    .ctrl
                                    .rendered_overlay
                                    .clone()
                                    .unwrap_or_else(|| w.state.frame.clone());
                                w.pending.push_back(DeferredTrAction::CopyTranslatedImage(img));
                            }
                            Some(TrHit::SaveTrImage) => {
                                let img = w
                                    .state
                                    .ctrl
                                    .rendered_overlay
                                    .clone()
                                    .unwrap_or_else(|| w.state.frame.clone());
                                w.pending.push_back(DeferredTrAction::SaveTranslatedImage(img));
                            }
                            None => {}
                        }
                        w.invalidate(hwnd);
                        cap
                    } else {
                        false
                    };
                    if needs_cap {
                        SetCapture(hwnd);
                    }
                    LRESULT(0)
                }
                WM_LBUTTONUP => {
                    let rel = if let Ok(mut w) = cell.try_borrow_mut() {
                        let was = w.state.dragging_pan.is_some()
                            || w.state.peek_original
                            || w.state.src_editor.dragging_sel
                            || w.state.dst_editor.dragging_sel;
                        w.state.dragging_pan = None;
                        w.state.peek_original = false;
                        w.state.src_editor.dragging_sel = false;
                        w.state.dst_editor.dragging_sel = false;
                        if w.state.pressed.take().is_some() || was {
                            w.invalidate(hwnd);
                        }
                        was
                    } else {
                        false
                    };
                    if rel {
                        let _ = ReleaseCapture();
                    }
                    LRESULT(0)
                }
                _ => {
                    let Ok(mut w_guard) = cell.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wparam, lparam);
                    };
                    let w = &mut *w_guard;
                    match msg {
                        WM_GETMINMAXINFO => {
                            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                            mmi.ptMinTrackSize = glass_min_track(hwnd, TR_MIN_W, TR_MIN_H);
                            LRESULT(0)
                        }
                        WM_NCHITTEST => {
                            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                            let mut pt = POINT { x: sx, y: sy };
                            let _ = ScreenToClient(hwnd, &mut pt);
                            let scale = w.dpi / 96.0;
                            let dx = pt.x as f32 / scale;
                            let dy = pt.y as f32 / scale;
                            if !IsZoomed(hwnd).as_bool() {
                                let b = 6.0;
                                let l = dx < b;
                                let r = dx >= w.w_dip - b;
                                let t = dy < b;
                                let bt = dy >= w.h_dip - b;
                                if t && l { return LRESULT(HTTOPLEFT as isize); }
                                if t && r { return LRESULT(HTTOPRIGHT as isize); }
                                if bt && l { return LRESULT(HTBOTTOMLEFT as isize); }
                                if bt && r { return LRESULT(HTBOTTOMRIGHT as isize); }
                                if l { return LRESULT(HTLEFT as isize); }
                                if r { return LRESULT(HTRIGHT as isize); }
                                if t { return LRESULT(HTTOP as isize); }
                                if bt { return LRESULT(HTBOTTOM as isize); }
                            }
                            if w.layout.topbar.contains(dx, dy)
                                && w.state.hit_test(&w.layout, dx, dy).is_none()
                            {
                                return LRESULT(HTCAPTION as isize);
                            }
                            LRESULT(HTCLIENT as isize)
                        }
                        WM_LBUTTONDBLCLK => {
                            let scale = w.dpi / 96.0;
                            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                            if w.layout.topbar.contains(px, py)
                                && w.state.hit_test(&w.layout, px, py).is_none()
                            {
                                w.pending.push_back(DeferredTrAction::ToggleMaximize);
                            }
                            LRESULT(0)
                        }
                        WM_MOUSEMOVE => {
                            if !w.tracking_mouse {
                                let mut tme = TRACKMOUSEEVENT {
                                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                    dwFlags: TME_LEAVE,
                                    hwndTrack: hwnd,
                                    dwHoverTime: 0,
                                };
                                let _ = TrackMouseEvent(&mut tme);
                                w.tracking_mouse = true;
                            }
                            let scale = w.dpi / 96.0;
                            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;

                            if let Some((sx, sy, spx, spy)) = w.state.dragging_pan {
                                w.state.viewport.pan_immediate(spx + (px - sx), spy + (py - sy));
                                w.ensure_anim_timer(hwnd);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if w.state.src_editor.dragging_sel
                                && let Some(rect) = w.layout.src_editor_rect
                                && let Some(ref r) = w.renderer
                            {
                                let pos = w.state.src_editor.hit_test_pos(&r.dwrite_factory, &r.fonts.ui_family, 13.5, rect, px, py);
                                if w.state.src_editor.caret_u16 != pos {
                                    w.state.src_editor.caret_u16 = pos;
                                    w.invalidate(hwnd);
                                }
                                return LRESULT(0);
                            }
                            if w.state.dst_editor.dragging_sel
                                && let Some(rect) = w.layout.dst_editor_rect
                                && let Some(ref r) = w.renderer
                            {
                                let pos = w.state.dst_editor.hit_test_pos(&r.dwrite_factory, &r.fonts.ui_family, 13.5, rect, px, py);
                                if w.state.dst_editor.caret_u16 != pos {
                                    w.state.dst_editor.caret_u16 = pos;
                                    w.invalidate(hwnd);
                                }
                                return LRESULT(0);
                            }

                            let next_hover = w.state.hit_test(&w.layout, px, py);
                            let active_canvas = match next_hover {
                                Some(TrHit::ImageSingleCanvas) => w.layout.single_canvas,
                                Some(TrHit::ImageLeftCanvas) => w.layout.left_canvas,
                                Some(TrHit::ImageRightCanvas) => w.layout.right_canvas,
                                _ => None,
                            };
                            let next_reg = active_canvas
                                .and_then(|c| w.state.viewport.screen_to_image(c, w.state.frame.width, w.state.frame.height, px, py))
                                .and_then(|(ix, iy)| w.state.hit_test_region(ix, iy));
                            if next_hover != w.state.hover || next_reg != w.state.hovered_region {
                                w.state.hover = next_hover;
                                w.state.hovered_region = next_reg;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_MOUSELEAVE => {
                            w.tracking_mouse = false;
                            if w.state.hover.is_some() || w.state.hovered_region.is_some() {
                                w.state.hover = None;
                                w.state.hovered_region = None;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_SETCURSOR => {
                            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                                let hc = if w.state.dragging_pan.is_some() {
                                    w.cur_sizeall
                                } else if w.state.hovered_region.is_some()
                                    || matches!(w.state.hover, Some(TrHit::SrcEditor) | Some(TrHit::DstEditor))
                                {
                                    w.cur_ibeam
                                } else if w.state.hover.is_some()
                                    && !matches!(
                                        w.state.hover,
                                        Some(TrHit::ImageSingleCanvas)
                                            | Some(TrHit::ImageLeftCanvas)
                                            | Some(TrHit::ImageRightCanvas)
                                    )
                                {
                                    w.cur_hand
                                } else {
                                    w.cur_arrow
                                };
                                if !hc.is_invalid() {
                                    SetCursor(Some(hc));
                                    return LRESULT(1);
                                }
                            }
                            DefWindowProcW(hwnd, msg, wparam, lparam)
                        }
                        WM_MOUSEWHEEL => {
                            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
                            let steps = coalesce_wheel_steps(hwnd, delta);
                            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                            let mut pt = POINT { x: sx, y: sy };
                            let _ = ScreenToClient(hwnd, &mut pt);
                            let scale = w.dpi / 96.0;
                            let px = pt.x as f32 / scale;
                            let py = pt.y as f32 / scale;

                            if let Some(ref mut dd) = w.state.dropdown {
                                let max_off = dd.options.len().saturating_sub(dd.max_vis(w.h_dip));
                                let step_rows = steps.abs().round().max(1.0) as usize;
                                if steps < 0.0 {
                                    dd.scroll_idx = (dd.scroll_idx + step_rows).min(max_off);
                                } else if steps > 0.0 {
                                    dd.scroll_idx = dd.scroll_idx.saturating_sub(step_rows);
                                }
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if let Some(c) = [w.layout.single_canvas, w.layout.left_canvas, w.layout.right_canvas]
                                .into_iter()
                                .flatten()
                                .find(|r| r.contains(px, py))
                            {
                                let factor = if steps > 0.0 { 1.15f32.powf(steps) } else { (1.0 / 1.15f32).powf(-steps) };
                                w.state.viewport.zoom_at_smooth(c, w.state.frame.width, w.state.frame.height, px, py, factor);
                                w.ensure_anim_timer(hwnd);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if let Some(sr) = w.layout.src_editor_rect && sr.contains(px, py) {
                                w.state.src_editor.scroll_by_smooth(-steps * 52.0, GlassTextEditor::viewport(sr).h);
                                w.ensure_anim_timer(hwnd);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if let Some(dr) = w.layout.dst_editor_rect && dr.contains(px, py) {
                                w.state.dst_editor.scroll_by_smooth(-steps * 52.0, GlassTextEditor::viewport(dr).h);
                                w.ensure_anim_timer(hwnd);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            LRESULT(0)
                        }
                        WM_CHAR => {
                            if w.state.src_editor.focused {
                                let unit = (wparam.0 & 0xFFFF) as u16;
                                if w.state.src_editor.handle_char_unit(unit) {
                                    w.state.caret_visible = true;
                                    w.invalidate(hwnd);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_KEYDOWN => {
                            let vk = (wparam.0 & 0xFFFF) as u16;
                            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

                            if vk == VK_ESCAPE.0 {
                                if w.state.dropdown.is_some() {
                                    w.state.dropdown = None;
                                    w.invalidate(hwnd);
                                } else {
                                    w.closed = true;
                                }
                                return LRESULT(0);
                            }
                            // Hold Spacebar -> Instant 0.1ms GPU peek original screenshot!
                            if vk == VK_SPACE.0 && !w.state.src_editor.focused && w.state.display_mode != TrDisplayMode::CardText {
                                if !w.state.peek_original {
                                    w.state.peek_original = true;
                                    w.invalidate(hwnd);
                                }
                                return LRESULT(0);
                            }
                            // Ctrl+Enter -> Instant re-translate edited source text!
                            if ctrl && vk == VK_RETURN.0 {
                                w.trigger_async_translate(hwnd, true);
                                w.invalidate(hwnd);
                                return LRESULT(0);
                            }
                            if ctrl && vk == b'C' as u16 {
                                let txt = if w.state.src_editor.focused && w.state.src_editor.has_selection() {
                                    w.state.src_editor.selected_text()
                                } else if w.state.dst_editor.has_selection() {
                                    w.state.dst_editor.selected_text()
                                } else {
                                    w.state.dst_editor.text.clone()
                                };
                                if !txt.is_empty() {
                                    copy_text_to_clipboard(hwnd, &txt);
                                    w.show_toast(hwnd, "✓ 已复制到剪贴板", GTone::Ok);
                                    w.invalidate(hwnd);
                                }
                                return LRESULT(0);
                            }
                            if w.state.src_editor.focused {
                                let rect = w.layout.src_editor_rect.unwrap_or(w.layout.body_rect);
                                if ctrl && vk == b'A' as u16 {
                                    w.state.src_editor.select_all();
                                } else if ctrl && vk == b'V' as u16 {
                                    if let Some(p) = read_clipboard_text_win32(hwnd) {
                                        let _ = w.state.src_editor.replace_selection(&p.replace("\r\n", "\n"));
                                    }
                                } else if ctrl && vk == b'X' as u16 {
                                    let sel = w.state.src_editor.selected_text();
                                    if !sel.is_empty() {
                                        copy_text_to_clipboard(hwnd, &sel);
                                        let _ = w.state.src_editor.replace_selection("");
                                    }
                                } else if ctrl && vk == b'Z' as u16 {
                                    let _ = w.state.src_editor.undo();
                                } else if vk == VK_BACK.0 {
                                    let _ = w.state.src_editor.backspace();
                                } else if vk == VK_DELETE.0 {
                                    let _ = w.state.src_editor.delete_forward();
                                } else if vk == VK_RETURN.0 {
                                    let _ = w.state.src_editor.replace_selection("\n");
                                } else if vk == VK_LEFT.0 {
                                    w.state.src_editor.move_left(shift);
                                } else if vk == VK_RIGHT.0 {
                                    w.state.src_editor.move_right(shift);
                                } else if vk == VK_UP.0 || vk == VK_DOWN.0 {
                                    if let Some(ref r) = w.renderer {
                                        w.state.src_editor.move_vertical(&r.dwrite_factory, &r.fonts.ui_family, 13.5, rect, vk == VK_UP.0, shift);
                                    }
                                } else if vk == VK_HOME.0 {
                                    w.state.src_editor.caret_u16 = 0;
                                    if !shift { w.state.src_editor.anchor_u16 = 0; }
                                } else if vk == VK_END.0 {
                                    let len = utf16_len(&w.state.src_editor.text);
                                    w.state.src_editor.caret_u16 = len;
                                    if !shift { w.state.src_editor.anchor_u16 = len; }
                                }
                                if let Some(ref r) = w.renderer {
                                    w.state.src_editor.ensure_caret_visible(&r.dwrite_factory, &r.fonts.ui_family, 13.5, rect);
                                }
                                w.state.caret_visible = true;
                                w.invalidate(hwnd);
                            } else if ctrl && vk == b'A' as u16 && w.state.dst_editor.focused {
                                w.state.dst_editor.select_all();
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_KEYUP => {
                            let vk = (wparam.0 & 0xFFFF) as u16;
                            if vk == VK_SPACE.0 && w.state.peek_original {
                                w.state.peek_original = false;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_KILLFOCUS => {
                            if w.state.peek_original {
                                w.state.peek_original = false;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_TIMER => {
                            if wparam.0 == TIMER_ANIM_ID {
                                let now = Instant::now();
                                let dt = w
                                    .last_anim_tick
                                    .map(|t| now.saturating_duration_since(t).as_secs_f32())
                                    .unwrap_or(1.0 / 120.0);
                                w.last_anim_tick = Some(now);
                                let vp_more = w.state.viewport.step_smooth(dt);
                                let src_vh = w
                                    .layout
                                    .src_editor_rect
                                    .map(|r| GlassTextEditor::viewport(r).h)
                                    .unwrap_or(200.0);
                                let dst_vh = w
                                    .layout
                                    .dst_editor_rect
                                    .map(|r| GlassTextEditor::viewport(r).h)
                                    .unwrap_or(200.0);
                                let src_more = w.state.src_editor.step_smooth_scroll(dt, src_vh);
                                let dst_more = w.state.dst_editor.step_smooth_scroll(dt, dst_vh);
                                if !vp_more && !src_more && !dst_more {
                                    w.ensure_anim_timer(hwnd);
                                }
                                w.invalidate(hwnd);
                            } else if wparam.0 == TIMER_SHIMMER_ID {
                                if w.state.loading_stage.is_some() {
                                    w.state.shimmer_phase = (w.state.shimmer_phase + 0.035) % 1.0;
                                    w.invalidate(hwnd);
                                } else {
                                    let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
                                }
                            } else if wparam.0 == TIMER_CARET_ID {
                                w.state.caret_visible = !w.state.caret_visible;
                                w.invalidate(hwnd);
                            } else if wparam.0 == TIMER_TOAST_ID {
                                let _ = KillTimer(Some(hwnd), TIMER_TOAST_ID);
                                w.state.toast = None;
                                w.invalidate(hwnd);
                            }
                            LRESULT(0)
                        }
                        WM_ACTIVATE => {
                            w.invalidate(hwnd);
                            LRESULT(0)
                        }
                        WM_CLOSE | WM_DESTROY => {
                            w.closed = true;
                            LRESULT(0)
                        }
                        _ => {
                            // DefWindowProcW dispatches nested move, resize and DPI messages.
                            drop(w_guard);
                            DefWindowProcW(hwnd, msg, wparam, lparam)
                        }
                    }
                }
            }
        }
    }

    // ========================================================================
    // C. Offline 150% HiDPI Preview Export (`render_ocr_preview_png_impl`,
    //    `render_translate_preview_png_impl`)
    // ========================================================================

    /// Synthesizes a razor-sharp 150% HiDPI sample document card with a deterministic
    /// mini QR code matrix so the OCR preview demonstrates Live Text selection,
    /// 1:1 bidirectional highlight, and QR code corner brackets + banner.
    fn synthesize_ocr_sample_card(
        font_pref: &str,
    ) -> Result<(RgbaFrame, OcrResult, BarcodeResult), FeatureWindowError> {
        let card_w = 520.0f32;
        let card_h = 400.0f32;
        let dpi = 144.0f32;
        let sc = dpi / 96.0;

        // Text lines placed in DIP coordinates; scaled by `sc` for exact pixel OcrResult bounds.
        let lines_spec: &[(&str, f32, f32, f32, f32, bool)] = &[
            ("Pip 点影 性能架构说明", 28.0, 32.0, 440.0, 30.0, true),
            ("WinDeck Liquid Glass Direct2D 1.1 异步渲染引擎。", 28.0, 84.0, 464.0, 24.0, false),
            ("冷启动与闲置内存 < 12 MiB，144 Hz 丝滑缩放平移。", 28.0, 120.0, 464.0, 24.0, false),
            ("支持图上直接拖选文字、双向高亮定位与极速二维码识别。", 28.0, 156.0, 464.0, 24.0, false),
            ("离线 Windows OCR 与并行二维码扫描，开窗零卡顿。", 28.0, 192.0, 464.0, 24.0, false),
            ("项目地址：https://github.com/Hukerr/SwiftPin", 28.0, 244.0, 340.0, 24.0, false),
            ("扫描右侧二维码访问文档与发布页", 28.0, 286.0, 300.0, 22.0, false),
        ];
        let qr_rect = GRect::new(388.0, 256.0, 96.0, 96.0);

        let (pw, ph, rgba) = render_wic_to_rgba(card_w, card_h, dpi, font_pref, |rt, cache, _dw, fonts, _scale| {
            unsafe {
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                rt.BeginDraw();

                // Clean daylight editorial paper card so it contrasts nicely inside Dark & Light glass frames
                rt.Clear(Some(&GColor::rgb(246, 248, 252).to_d2d()));
                let outer = GRect::new(10.0, 10.0, card_w - 20.0, card_h - 20.0);
                rt.FillRoundedRectangle(&outer.to_rounded(14.0), cache.brush(GColor::rgb(255, 255, 255)));
                rt.DrawRoundedRectangle(
                    &outer.inset(0.5, 0.5).to_rounded(13.5),
                    cache.brush(GColor::rgba(15, 23, 42, 0.12)),
                    1.0,
                    None,
                );

                // Subtle top accent bar
                rt.FillRoundedRectangle(
                    &GRect::new(28.0, 22.0, 64.0, 4.0).to_rounded(2.0),
                    cache.brush(GColor::rgb(59, 130, 246)),
                );
                // Divider below title
                rt.DrawLine(
                    g_pt!(28.0, 72.0),
                    g_pt!(card_w - 28.0, 72.0),
                    cache.brush(GColor::rgba(15, 23, 42, 0.08)),
                    1.0,
                    None,
                );

                // Crisp typography lines
                for &(txt, x, y, w, h, is_title) in lines_spec {
                    let r = GRect::new(x, y, w, h);
                    let col = if is_title {
                        GColor::rgb(15, 23, 42)
                    } else if txt.contains("https://") {
                        GColor::rgb(37, 99, 235)
                    } else {
                        GColor::rgb(51, 65, 85)
                    };
                    let fmt = if is_title { &fonts.title } else { &fonts.body_med };
                    cache.draw_text(rt, txt, fmt, r, col);
                }

                // Crisp 21x21 realistic QR code matrix in bottom-right
                rt.FillRoundedRectangle(&qr_rect.inset(-6.0, -6.0).to_rounded(8.0), cache.brush(GColor::rgb(248, 250, 252)));
                rt.DrawRoundedRectangle(
                    &qr_rect.inset(-5.5, -5.5).to_rounded(7.5),
                    cache.brush(GColor::rgba(15, 23, 42, 0.14)),
                    1.0,
                    None,
                );
                let cells = 21usize;
                let cs = qr_rect.w / cells as f32;
                let dark_ink = GColor::rgb(15, 23, 42);
                for gy in 0..cells {
                    for gx in 0..cells {
                        let in_tl = gx < 7 && gy < 7;
                        let in_tr = gx >= cells - 7 && gy < 7;
                        let in_bl = gx < 7 && gy >= cells - 7;
                        let filled = if in_tl || in_tr || in_bl {
                            let lx = if in_tr { gx - (cells - 7) } else { gx };
                            let ly = if in_bl { gy - (cells - 7) } else { gy };
                            lx == 0 || lx == 6 || ly == 0 || ly == 6 || ((2..=4).contains(&lx) && (2..=4).contains(&ly))
                        } else if gx == 7 || gy == 7 {
                            false
                        } else {
                            ((gx * 37 + gy * 73 + gx * gy * 11) % 5) < 2
                        };
                        if filled {
                            let cr = GRect::new(qr_rect.x + gx as f32 * cs, qr_rect.y + gy as f32 * cs, cs + 0.15, cs + 0.15);
                            rt.FillRectangle(&cr.to_d2d(), cache.brush(dark_ink));
                        }
                    }
                }

                rt.EndDraw(None, None)
                    .map_err(|e| FeatureWindowError::Window(format!("OCR sample EndDraw: {e}")))?;
            }
            Ok(())
        })?;

        let frame = RgbaFrame::from_vec(pw, ph, pw * 4, rgba)
            .ok_or_else(|| FeatureWindowError::Other("invalid OCR preview frame".into()))?;

        let mut ocr_lines = Vec::with_capacity(lines_spec.len());
        for &(txt, x, y, w, h, _) in lines_spec {
            let line_bounds = RectF::new(x * sc, y * sc, w * sc, h * sc);
            let words: Vec<OcrWord> = vec![OcrWord {
                text: txt.to_string(),
                bounds: line_bounds,
                confidence: 0.99,
            }];
            ocr_lines.push(OcrLine {
                text: txt.to_string(),
                bounds: line_bounds,
                words,
                is_vertical: false,
            });
        }
        let ocr = OcrResult {
            language_tag: "zh-Hans".into(),
            image_width: pw,
            image_height: ph,
            blocks: vec![OcrBlock {
                bounds: RectF::new(24.0 * sc, 28.0 * sc, 470.0 * sc, 290.0 * sc),
                lines: ocr_lines,
            }],
        };

        let qr = BarcodeResult {
            format: BarcodeFormat::QrCode,
            payload: "https://github.com/Hukerr/SwiftPin".into(),
            is_url: true,
            bounds: RectF::new(qr_rect.x * sc, qr_rect.y * sc, qr_rect.w * sc, qr_rect.h * sc),
        };
        Ok((frame, ocr, qr))
    }

    /// Synthesizes a crisp 150% HiDPI English release card screenshot and matching
    /// English→Chinese `TranslationResult` so `render_translated_image_overlay` renders
    /// a real WCAG-contrasted in-place translated bitmap for the Translation preview.
    fn synthesize_translate_sample_card(
        font_pref: &str,
    ) -> Result<(RgbaFrame, TranslationResult), FeatureWindowError> {
        let card_w = 540.0f32;
        let card_h = 390.0f32;
        let dpi = 144.0f32;
        let sc = dpi / 96.0;

        let blocks: &[(&str, &str, GRect, bool)] = &[
            (
                "Pip GPU Render Pipeline",
                "Pip 点影 GPU 渲染管线",
                GRect::new(28.0, 34.0, 480.0, 36.0),
                true,
            ),
            (
                "Instant < 12 ms Liquid Glass async windows with zero UI freeze.",
                "低于 12 ms 瞬开液态玻璃窗口，零卡顿。",
                GRect::new(28.0, 96.0, 484.0, 44.0),
                false,
            ),
            (
                "Hold Spacebar to compare original screenshot and WCAG overlay.",
                "按住空格键瞬时对比原图与高对比译图。",
                GRect::new(28.0, 162.0, 484.0, 44.0),
                false,
            ),
            (
                "Single-request batch translation with automatic language detection.",
                "单次批量翻译引擎，自动检测语言与排版。",
                GRect::new(28.0, 228.0, 484.0, 44.0),
                false,
            ),
            (
                "Pin translated image directly to desktop",
                "一键将译图固定贴在桌面",
                GRect::new(28.0, 302.0, 360.0, 38.0),
                false,
            ),
        ];

        let (pw, ph, rgba) = render_wic_to_rgba(card_w, card_h, dpi, font_pref, |rt, cache, _dw, fonts, _scale| {
            unsafe {
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                rt.BeginDraw();

                rt.Clear(Some(&GColor::rgb(244, 247, 253).to_d2d()));
                let card = GRect::new(10.0, 10.0, card_w - 20.0, card_h - 20.0);
                rt.FillRoundedRectangle(&card.to_rounded(14.0), cache.brush(GColor::rgb(255, 255, 255)));
                rt.DrawRoundedRectangle(
                    &card.inset(0.5, 0.5).to_rounded(13.5),
                    cache.brush(GColor::rgba(15, 23, 42, 0.12)),
                    1.0,
                    None,
                );

                // Subtle header cyan accent bar
                rt.FillRoundedRectangle(
                    &GRect::new(28.0, 22.0, 72.0, 4.0).to_rounded(2.0),
                    cache.brush(GColor::rgb(6, 182, 212)),
                );

                // Soft tinted card for the middle feature block & footer badge
                rt.FillRoundedRectangle(
                    &GRect::new(22.0, 88.0, 496.0, 192.0).to_rounded(10.0),
                    cache.brush(GColor::rgb(248, 250, 252)),
                );
                rt.FillRoundedRectangle(
                    &GRect::new(22.0, 296.0, 376.0, 48.0).to_rounded(10.0),
                    cache.brush(GColor::rgb(224, 242, 254)),
                );

                for &(en, _, rect, is_title) in blocks {
                    let fmt = if is_title { &fonts.title } else { &fonts.body_med };
                    let col = if is_title {
                        GColor::rgb(15, 23, 42)
                    } else if rect.y > 290.0 {
                        GColor::rgb(3, 105, 161)
                    } else {
                        GColor::rgb(51, 65, 85)
                    };
                    cache.draw_text(rt, en, fmt, rect, col);
                }

                rt.EndDraw(None, None)
                    .map_err(|e| FeatureWindowError::Window(format!("Translate sample EndDraw: {e}")))?;
            }
            Ok(())
        })?;

        let frame = RgbaFrame::from_vec(pw, ph, pw * 4, rgba)
            .ok_or_else(|| FeatureWindowError::Other("invalid OCR preview frame".into()))?;

        let regions: Vec<TranslationRegion> = blocks
            .iter()
            .map(|&(en, zh, r, _)| TranslationRegion {
                bounds: RectF::new(r.x * sc, r.y * sc, r.w * sc, r.h * sc),
                source_text: en.to_string(),
                translated_text: zh.to_string(),
            })
            .collect();
        let source_text = blocks.iter().map(|b| b.0).collect::<Vec<_>>().join("\n");
        let translated_text = blocks.iter().map(|b| b.1).collect::<Vec<_>>().join("\n");

        let tr = TranslationResult {
            detected_source_lang: "en".into(),
            effective_target_lang: "zh-Hans".into(),
            source_text,
            translated_text,
            regions,
        };
        Ok((frame, tr))
    }

    // ========================================================================
    // 3. WinDeck Liquid Glass Software Update Dialog (`open_update_dialog`)
    // ========================================================================

    const UPDATE_DEFAULT_W: f32 = 520.0;
    const UPDATE_DEFAULT_H: f32 = 440.0;

    fn format_v_tag(ver: &str) -> String {
        let cleaned = crate::updater::normalize_version_str(ver);
        if cleaned.is_empty() {
            format!("v{}", crate::updater::current_app_version())
        } else {
            format!("v{cleaned}")
        }
    }

    fn format_bytes_human(bytes: u64) -> String {
        if bytes >= 1024 * 1024 {
            format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
        } else if bytes >= 1024 {
            format!("{:.0} KB", bytes as f64 / 1024.0)
        } else if bytes > 0 {
            format!("{bytes} B")
        } else {
            String::new()
        }
    }

    fn format_download_progress_label(
        downloaded: u64,
        total: u64,
        verifying: bool,
    ) -> (String, String) {
        if verifying {
            return ("正在校验 SHA-256 完整性...".into(), "校验中".into());
        }
        if total > 0 {
            let pct = downloaded.saturating_mul(100).checked_div(total).unwrap_or(0).min(100);
            let dl_s = format_bytes_human(downloaded.max(1));
            let tot_s = format_bytes_human(total);
            (
                format!("正在下载新版... {dl_s} / {tot_s} ({pct}%)"),
                format!("{pct}%"),
            )
        } else {
            let dl_s = if downloaded > 0 {
                format_bytes_human(downloaded)
            } else {
                "0.0 MB".into()
            };
            (format!("正在下载新版... {dl_s}"), "下载中".into())
        }
    }

    fn format_changelog_for_display(raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return "本次更新包含性能调优与稳定性改进，建议升级至最新版本。".into();
        }
        let mut out = Vec::new();
        for line in trimmed.replace("\r\n", "\n").lines() {
            let l = line.trim();
            if l.is_empty() {
                if !out.is_empty() && out.last().map(|s: &String| !s.is_empty()).unwrap_or(false) {
                    out.push(String::new());
                }
                continue;
            }
            let cleaned = l.replace("**", "").replace('`', "");
            if let Some(h) = cleaned
                .strip_prefix("### ")
                .or_else(|| cleaned.strip_prefix("## "))
                .or_else(|| cleaned.strip_prefix("# "))
            {
                out.push(format!("▸ {}", h.trim()));
            } else if let Some(b) = cleaned
                .strip_prefix("- ")
                .or_else(|| cleaned.strip_prefix("* "))
            {
                out.push(format!("• {}", b.trim()));
            } else {
                out.push(cleaned);
            }
        }
        while out.last().map(|s| s.is_empty()).unwrap_or(false) {
            out.pop();
        }
        if out.is_empty() {
            "本次更新包含性能调优与稳定性改进，建议升级至最新版本。".into()
        } else {
            out.join("\n")
        }
    }

    #[derive(Debug, Clone)]
    enum UpdatePhase {
        Checking,
        UpToDate {
            current_version: String,
        },
        Available {
            release: ReleaseInfo,
        },
        Downloading {
            release: ReleaseInfo,
            downloaded: u64,
            total: u64,
            verifying: bool,
        },
        ReadyToInstall {
            release: ReleaseInfo,
            staged_path: PathBuf,
        },
        Error {
            message: String,
            previous_release: Option<ReleaseInfo>,
        },
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum UpdateHit {
        CloseBtn,
        SkipVersion,
        LaterOrCancel,
        PrimaryCta,
        OpenGithubReleases,
    }

    #[derive(Debug, Clone)]
    enum DeferredUpdateAction {
        OpenGithubReleases,
        StartCheck,
        StartDownload(ReleaseInfo),
    }

    struct UpdateTextLayoutCache {
        format: Option<IDWriteTextFormat>,
        layout: Option<IDWriteTextLayout>,
        key: Option<(String, u32)>,
        content_h: f32,
        scroll_y: f32,
    }

    impl Default for UpdateTextLayoutCache {
        fn default() -> Self {
            Self {
                format: None,
                layout: None,
                key: None,
                content_h: 0.0,
                scroll_y: 0.0,
            }
        }
    }

    impl UpdateTextLayoutCache {
        fn ensure_layout(
            &mut self,
            dwrite: &IDWriteFactory,
            font_family: &str,
            text: &str,
            wrap_w: f32,
            font_size: f32,
            line_h: f32,
        ) -> Option<&IDWriteTextLayout> {
            let w = wrap_w.max(40.0);
            let w_key = (w * 10.0).round() as u32;
            let same = self
                .key
                .as_ref()
                .map(|(t, k)| *k == w_key && t == text)
                .unwrap_or(false);
            if same && self.layout.is_some() {
                return self.layout.as_ref();
            }
            unsafe {
                if self.format.is_none() {
                    let fw = to_wide(font_family);
                    let lw = to_wide("zh-CN");
                    let fmt = dwrite
                        .CreateTextFormat(
                            PCWSTR(fw.as_ptr()),
                            None,
                            DWRITE_FONT_WEIGHT_NORMAL,
                            DWRITE_FONT_STYLE_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            font_size,
                            PCWSTR(lw.as_ptr()),
                        )
                        .ok()?;
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                    let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                    let _ = fmt.SetLineSpacing(
                        DWRITE_LINE_SPACING_METHOD_UNIFORM,
                        line_h,
                        line_h * 0.78,
                    );
                    self.format = Some(fmt);
                }
                let fmt = self.format.as_ref()?;
                let u16s: Vec<u16> = text.encode_utf16().collect();
                let layout = dwrite.CreateTextLayout(&u16s, fmt, w, 10_000.0).ok()?;
                let mut metrics = DWRITE_TEXT_METRICS::default();
                let _ = layout.GetMetrics(&mut metrics);
                self.content_h = metrics.height.max(line_h);
                self.layout = Some(layout);
                self.key = Some((text.to_string(), w_key));
                self.layout.as_ref()
            }
        }

        fn clamp_scroll(&mut self, view_h: f32) {
            let max_s = (self.content_h - view_h).max(0.0);
            self.scroll_y = self.scroll_y.clamp(0.0, max_s);
        }

        fn scroll_by(&mut self, delta: f32, view_h: f32) -> bool {
            let old = self.scroll_y;
            let max_s = (self.content_h - view_h).max(0.0);
            self.scroll_y = (self.scroll_y + delta).clamp(0.0, max_s);
            (self.scroll_y - old).abs() > 0.1
        }

        fn clear_com(&mut self) {
            self.layout = None;
            self.format = None;
            self.key = None;
        }
    }

    struct UpdateLayout {
        win_w: f32,
        win_h: f32,
        pane: GRect,
        topbar: GRect,
        badge_rect: GRect,
        close_btn: GRect,
        body: GRect,
        footer: GRect,
        version_strip: GRect,
        notes_card: GRect,
        notes_viewport: GRect,
        progress_card: Option<GRect>,
        btn_left: Option<(GRect, UpdateHit, &'static str, GPillVariant)>,
        btn_secondary: Option<(GRect, UpdateHit, &'static str, GPillVariant)>,
        btn_primary: Option<(GRect, UpdateHit, &'static str, GPillVariant)>,
    }

    impl UpdateLayout {
        fn error_box(&self) -> GRect {
            let (top, bottom) = if self.body.h < 220.0 { (90.0, 8.0) } else { (114.0, 40.0) };
            GRect::new(self.body.x + 18.0, self.body.y + top, self.body.w - 36.0, self.body.h - top - bottom)
        }
    }

    struct UpdateGlassState {
        is_dark: bool,
        backdrop_active: bool,
        channel: ReleaseChannel,
        proxy: ProxyConfig,
        staging_dir: PathBuf,
        current_version: String,
        phase: UpdatePhase,
        notes_cache: UpdateTextLayoutCache,
        error_cache: UpdateTextLayoutCache,
        shimmer_phase: f32,
        hover: Option<UpdateHit>,
        pressed: Option<UpdateHit>,
        toast: Option<GlassToast>,
        active_gen: Arc<AtomicU64>,
        cancel_dl: Arc<AtomicBool>,
        outcome: UpdateDialogOutcome,
    }

    impl UpdateGlassState {
        fn new(
            config: &AppConfig,
            launch: UpdateDialogLaunch,
            dark_override: Option<bool>,
        ) -> Self {
            let is_dark = resolve_dark(config.appearance.theme_mode, dark_override);
            let current_version = crate::updater::current_app_version().to_string();
            let staging_dir = launch
                .staging_dir
                .unwrap_or_else(crate::updater::default_updates_dir);
            let phase = match (launch.initial_release, launch.pre_staged_path) {
                (Some(release), Some(staged_path)) => UpdatePhase::ReadyToInstall {
                    release,
                    staged_path,
                },
                (Some(release), None) => UpdatePhase::Available { release },
                (None, _) => UpdatePhase::Checking,
            };
            Self {
                is_dark,
                backdrop_active: false,
                channel: config.system.release_channel,
                proxy: config.system.proxy.clone(),
                staging_dir,
                current_version,
                phase,
                notes_cache: UpdateTextLayoutCache::default(),
                error_cache: UpdateTextLayoutCache::default(),
                shimmer_phase: 0.0,
                hover: None,
                pressed: None,
                toast: None,
                active_gen: Arc::new(AtomicU64::new(1)),
                cancel_dl: Arc::new(AtomicBool::new(false)),
                outcome: UpdateDialogOutcome::Dismissed,
            }
        }

        fn needs_shimmer(&self) -> bool {
            matches!(
                self.phase,
                UpdatePhase::Checking | UpdatePhase::Downloading { .. }
            )
        }

        fn apply_check_outcome(&mut self, outcome: UpdateCheckOutcome) {
            self.notes_cache.scroll_y = 0.0;
            match outcome {
                UpdateCheckOutcome::UpToDate { current_version } => {
                    self.phase = UpdatePhase::UpToDate { current_version };
                }
                UpdateCheckOutcome::Available(release) => {
                    self.phase = UpdatePhase::Available { release };
                }
                UpdateCheckOutcome::Failed(message) => {
                    self.phase = UpdatePhase::Error {
                        message,
                        previous_release: None,
                    };
                }
            }
        }

        fn apply_download_event(&mut self, ev: UpdateDownloadEvent) {
            match ev {
                UpdateDownloadEvent::Progress { downloaded, total } => {
                    if let UpdatePhase::Downloading {
                        downloaded: d,
                        total: t,
                        verifying,
                        ..
                    } = &mut self.phase
                    {
                        *d = downloaded;
                        if total > 0 {
                            *t = total;
                        }
                        *verifying = false;
                    }
                }
                UpdateDownloadEvent::Verifying => {
                    if let UpdatePhase::Downloading {
                        downloaded,
                        total,
                        verifying,
                        ..
                    } = &mut self.phase
                    {
                        if *total > 0 {
                            *downloaded = *total;
                        }
                        *verifying = true;
                    }
                }
                UpdateDownloadEvent::ReadyToInstall {
                    staged_path,
                    release,
                } => {
                    self.phase = UpdatePhase::ReadyToInstall {
                        release,
                        staged_path,
                    };
                }
                UpdateDownloadEvent::Failed(message) => {
                    let prev = match &self.phase {
                        UpdatePhase::Downloading { release, .. } => Some(release.clone()),
                        UpdatePhase::Available { release } => Some(release.clone()),
                        _ => None,
                    };
                    self.phase = UpdatePhase::Error {
                        message,
                        previous_release: prev,
                    };
                }
            }
        }

        fn clear_com(&mut self) {
            self.notes_cache.clear_com();
            self.error_cache.clear_com();
        }

        fn compute_layout(&self, win_w: f32, win_h: f32) -> UpdateLayout {
            let pane = GRect::new(
                SHELL_PAD,
                SHELL_PAD,
                (win_w - SHELL_PAD * 2.0).max(1.0),
                (win_h - SHELL_PAD * 2.0).max(1.0),
            );
            let topbar = GRect::new(pane.x, pane.y, pane.w, 54.0);
            let badge_rect = GRect::new(topbar.x + 16.0, topbar.y + 13.0, 28.0, 28.0);
            let close_btn = GRect::new(topbar.right() - 42.0, topbar.y + 12.0, 30.0, 30.0);
            let compact = pane.h < 360.0;
            let (gap, footer_h) = if win_h < 280.0 {
                (3.0, 38.0)
            } else if compact {
                (6.0, 46.0)
            } else {
                (10.0, 56.0)
            };
            let footer = GRect::new(pane.x, pane.bottom() - footer_h, pane.w, footer_h);
            let body = GRect::new(
                pane.x + 16.0,
                topbar.bottom() + gap,
                pane.w - 32.0,
                (footer.y - topbar.bottom() - gap * 2.0).max(1.0),
            );

            let version_strip = GRect::new(body.x, body.y, body.w, if compact { 34.0 } else { 44.0 });
            let has_progress = matches!(
                self.phase,
                UpdatePhase::Downloading { .. } | UpdatePhase::ReadyToInstall { .. }
            );
            let progress_card = has_progress.then(|| {
                let h = if compact { 58.0 } else { 68.0 };
                GRect::new(body.x, body.bottom() - h, body.w, h)
            });
            let notes_bottom = progress_card.map_or(body.bottom(), |pc| pc.y - gap);
            let notes_top = version_strip.bottom() + gap;
            let notes_card = GRect::new(body.x, notes_top, body.w, (notes_bottom - notes_top).max(1.0));
            let header = if notes_card.h < 82.0 { 6.0 } else { 34.0 };
            let notes_viewport = GRect::new(
                notes_card.x + 14.0,
                notes_card.y + header,
                notes_card.w - 30.0,
                (notes_card.h - header - 6.0).max(1.0),
            );

            let btn_h = 32.0;
            let btn_y = footer.y + (footer.h - btn_h) * 0.5;
            let right_edge = footer.right() - 16.0;
            let left_edge = footer.x + 16.0;
            let row = GRect::new(left_edge, btn_y, right_edge - left_edge, btn_h);

            let (btn_left, btn_secondary, btn_primary) = match &self.phase {
                UpdatePhase::Checking => (
                    None,
                    Some((
                        GRect::new(right_edge - 84.0, btn_y, 84.0, btn_h),
                        UpdateHit::LaterOrCancel,
                        "取消",
                        GPillVariant::Secondary,
                    )),
                    None,
                ),
                UpdatePhase::UpToDate { .. } => (
                    None,
                    None,
                    Some((
                        GRect::new(right_edge - 92.0, btn_y, 92.0, btn_h),
                        UpdateHit::PrimaryCta,
                        "确定",
                        GPillVariant::PrimaryGlass,
                    )),
                ),
                UpdatePhase::Available { .. } => {
                    let [mut left, sec, pri] = glass_row(row, [96.0, 88.0, 136.0], 8.0, true);
                    left.x = left_edge;
                    (
                        Some((left, UpdateHit::SkipVersion, "跳过此版本", GPillVariant::Ghost)),
                        Some((sec, UpdateHit::LaterOrCancel, "稍后提醒", GPillVariant::Secondary)),
                        Some((
                            pri,
                            UpdateHit::PrimaryCta,
                            "立即下载并更新",
                            GPillVariant::PrimaryGlass,
                        )),
                    )
                }
                UpdatePhase::Downloading { .. } => (
                    None,
                    Some((
                        GRect::new(right_edge - 92.0, btn_y, 92.0, btn_h),
                        UpdateHit::LaterOrCancel,
                        "取消下载",
                        GPillVariant::Secondary,
                    )),
                    None,
                ),
                UpdatePhase::ReadyToInstall { .. } => {
                    let pri_w = 142.0;
                    let sec_w = 72.0;
                    let pri = GRect::new(right_edge - pri_w, btn_y, pri_w, btn_h);
                    let sec = GRect::new(pri.x - 10.0 - sec_w, btn_y, sec_w, btn_h);
                    (
                        None,
                        Some((sec, UpdateHit::LaterOrCancel, "稍后", GPillVariant::Secondary)),
                        Some((
                            pri,
                            UpdateHit::PrimaryCta,
                            "立即重启并更新",
                            GPillVariant::EmeraldGlass,
                        )),
                    )
                }
                UpdatePhase::Error { .. } => {
                    let [mut left, sec, pri] = glass_row(row, [142.0, 72.0, 88.0], 8.0, true);
                    left.x = left_edge;
                    (
                        Some((
                            left,
                            UpdateHit::OpenGithubReleases,
                            "前往 GitHub 下载",
                            GPillVariant::AccentSoft,
                        )),
                        Some((sec, UpdateHit::LaterOrCancel, "关闭", GPillVariant::Secondary)),
                        Some((pri, UpdateHit::PrimaryCta, "重试", GPillVariant::PrimaryGlass)),
                    )
                }
            };

            UpdateLayout {
                win_w,
                win_h,
                pane,
                topbar,
                badge_rect,
                close_btn,
                body,
                footer,
                version_strip,
                notes_card,
                notes_viewport,
                progress_card,
                btn_left,
                btn_secondary,
                btn_primary,
            }
        }

        fn hit_test(&self, layout: &UpdateLayout, px: f32, py: f32) -> Option<UpdateHit> {
            if layout.close_btn.contains(px, py) {
                return Some(UpdateHit::CloseBtn);
            }
            for opt in [layout.btn_primary, layout.btn_secondary, layout.btn_left] {
                if let Some((r, hit, _, _)) = opt
                    && r.contains(px, py)
                {
                    return Some(hit);
                }
            }
            None
        }
    }

    unsafe fn draw_update_badge_icon(
        rt: &ID2D1RenderTarget,
        cache: &GlassBrushCache,
        rect: GRect,
        scale: f32,
    ) {
        let rx = 8.5;
        unsafe {
            draw_g_shadow(
                rt,
                cache,
                rect,
                rx,
                2.0,
                1.5,
                GColor::rgba(0x00, 0x71, 0xE3, 0.34),
            );
            if let Some(ref grad) = cache.badge_cyan_grad {
                grad.SetStartPoint(g_pt!(rect.x, rect.y));
                grad.SetEndPoint(g_pt!(rect.right(), rect.bottom()));
                rt.FillRoundedRectangle(&rect.to_rounded(rx), grad);
            } else {
                rt.FillRoundedRectangle(
                    &rect.to_rounded(rx),
                    cache.brush(GColor::rgb(0x00, 0x71, 0xE3)),
                );
            }
            draw_g_specular_top(
                rt,
                cache,
                rect,
                rx * 0.85,
                GColor::rgba(255, 255, 255, 0.44),
                scale,
            );
            // Crisp upward sparkle/upgrade arrow vector glyph
            let white = cache.brush(GColor::rgb(255, 255, 255));
            let st = cache.round_stroke.as_ref();
            let cx = rect.x + rect.w * 0.5;
            let cy = rect.y + rect.h * 0.5;
            rt.DrawLine(g_pt!(cx, cy + 5.5), g_pt!(cx, cy - 5.2), white, 2.0, st);
            rt.DrawLine(g_pt!(cx - 4.8, cy - 0.8), g_pt!(cx, cy - 5.6), white, 2.0, st);
            rt.DrawLine(g_pt!(cx + 4.8, cy - 0.8), g_pt!(cx, cy - 5.6), white, 2.0, st);
            rt.DrawLine(
                g_pt!(cx - 5.2, cy + 7.2),
                g_pt!(cx + 5.2, cy + 7.2),
                white,
                1.7,
                st,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_update_version_strip(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        fonts: &GlassFonts,
        theme: &GTheme,
        strip: GRect,
        current_version: &str,
        release: &ReleaseInfo,
        scale: f32,
    ) {
        unsafe {
            rt.FillRoundedRectangle(&strip.to_rounded(11.0), cache.brush(theme.panel_alt));
            rt.DrawRoundedRectangle(
                &strip.inset(0.5, 0.5).to_rounded(10.5),
                cache.brush(theme.card_border),
                0.95,
                None,
            );
            draw_g_specular_top(
                rt,
                cache,
                strip,
                10.0,
                GColor::rgba(255, 255, 255, if theme.is_dark { 0.10 } else { 0.85 }),
                scale,
            );

            let cur_lbl = format_v_tag(current_version);
            let new_lbl = format_v_tag(&release.version);
            let cur_w = (cur_lbl.len() as f32 * 7.2 + 18.0).clamp(52.0, 96.0);
            let new_w = (new_lbl.len() as f32 * 7.4 + 22.0).clamp(58.0, 128.0).min(strip.w - cur_w - 51.0);
            let chip_h = 24.0;
            let chip_y = strip.y + (strip.h - chip_h) * 0.5;

            // Current version muted chip
            let cur_r = GRect::new(strip.x + 12.0, chip_y, cur_w, chip_h);
            rt.FillRoundedRectangle(&cur_r.to_rounded(12.0), cache.brush(theme.seg_bg));
            rt.DrawRoundedRectangle(
                &cur_r.inset(0.5, 0.5).to_rounded(11.5),
                cache.brush(theme.card_border),
                0.85,
                None,
            );
            cache.draw_text(rt, &cur_lbl, &fonts.small_center, cur_r, theme.text_muted);

            // Crisp vector right arrow `→`
            let ax0 = cur_r.right() + 7.0;
            let ax1 = ax0 + 13.0;
            let ay = strip.y + strip.h * 0.5;
            let st = cache.round_stroke.as_ref();
            let ab = cache.brush(theme.accent);
            rt.DrawLine(g_pt!(ax0, ay), g_pt!(ax1, ay), ab, 1.6, st);
            rt.DrawLine(g_pt!(ax1 - 4.2, ay - 3.8), g_pt!(ax1, ay), ab, 1.6, st);
            rt.DrawLine(g_pt!(ax1 - 4.2, ay + 3.8), g_pt!(ax1, ay), ab, 1.6, st);

            // Target new version glowing accent chip
            let new_r = GRect::new(ax1 + 7.0, chip_y, new_w, chip_h);
            rt.FillRoundedRectangle(&new_r.to_rounded(12.0), cache.brush(theme.accent_soft));
            rt.DrawRoundedRectangle(
                &new_r.inset(0.5, 0.5).to_rounded(11.5),
                cache.brush(theme.accent.with_alpha(0.55)),
                1.0,
                None,
            );
            cache.draw_text(rt, &new_lbl, &fonts.badge_center, new_r, theme.accent);

            // Right metadata chips: SHA-256 (optional) | Size | Channel
            let mut rx = strip.right() - 10.0;
            let meta_h = 22.0;
            let meta_y = strip.y + (strip.h - meta_h) * 0.5;
            let min_left = new_r.right() + 8.0;

            if release.expected_sha256.is_some() {
                let w = 62.0;
                if rx - w >= min_left {
                    let r = GRect::new(rx - w, meta_y, w, meta_h);
                    rt.FillRoundedRectangle(
                        &r.to_rounded(11.0),
                        cache.brush(theme.status_ok.with_alpha(0.14)),
                    );
                    rt.DrawRoundedRectangle(
                        &r.inset(0.5, 0.5).to_rounded(10.5),
                        cache.brush(theme.status_ok.with_alpha(0.40)),
                        0.85,
                        None,
                    );
                    cache.draw_text(rt, "SHA-256", &fonts.pill_bold, r, theme.status_ok);
                    rx = r.x - 6.0;
                }
            }

            let size_lbl = format_bytes_human(release.asset_size_bytes);
            if !size_lbl.is_empty() {
                let w = (size_lbl.len() as f32 * 6.8 + 16.0).clamp(56.0, 82.0);
                if rx - w >= min_left {
                    let r = GRect::new(rx - w, meta_y, w, meta_h);
                    rt.FillRoundedRectangle(&r.to_rounded(11.0), cache.brush(theme.seg_bg));
                    rt.DrawRoundedRectangle(
                        &r.inset(0.5, 0.5).to_rounded(10.5),
                        cache.brush(theme.card_border),
                        0.85,
                        None,
                    );
                    cache.draw_text(rt, &size_lbl, &fonts.pill_bold, r, theme.text_muted);
                    rx = r.x - 6.0;
                }
            }

            let (ch_lbl, ch_col) = if release.is_prerelease {
                ("测试版", theme.status_warn)
            } else {
                ("正式版", theme.accent)
            };
            let ch_w = 50.0;
            if rx - ch_w >= min_left {
                let r = GRect::new(rx - ch_w, meta_y, ch_w, meta_h);
                rt.FillRoundedRectangle(
                    &r.to_rounded(11.0),
                    cache.brush(ch_col.with_alpha(0.15)),
                );
                rt.DrawRoundedRectangle(
                    &r.inset(0.5, 0.5).to_rounded(10.5),
                    cache.brush(ch_col.with_alpha(0.42)),
                    0.85,
                    None,
                );
                cache.draw_text(rt, ch_lbl, &fonts.pill_bold, r, ch_col);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_update_notes_card(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        dwrite: &IDWriteFactory,
        fonts: &GlassFonts,
        theme: &GTheme,
        card: GRect,
        viewport: GRect,
        release: &ReleaseInfo,
        notes_cache: &mut UpdateTextLayoutCache,
        scale: f32,
    ) {
        unsafe {
            rt.FillRoundedRectangle(&card.to_rounded(12.0), cache.brush(theme.card_bg));
            rt.DrawRoundedRectangle(
                &card.inset(0.5, 0.5).to_rounded(11.5),
                cache.brush(theme.card_border),
                0.95,
                None,
            );
            draw_g_specular_top(
                rt,
                cache,
                card,
                11.0,
                GColor::rgba(255, 255, 255, if theme.is_dark { 0.12 } else { 0.90 }),
                scale,
            );

            if viewport.y >= card.y + 34.0 {
                // Card sub-header: Release title
                let title_str = if release.title.trim().is_empty() {
                    "更新日志"
                } else {
                    release.title.trim()
                };
                let hdr_r = GRect::new(card.x + 14.0, card.y + 4.0, card.w - 28.0, 24.0);
                cache.draw_text(rt, title_str, &fonts.small_med, hdr_r, theme.text_ink);
                let div_y = g_snap(card.y + 30.0, scale);
                rt.DrawLine(
                    g_pt!(card.x + 12.0, div_y),
                    g_pt!(card.right() - 12.0, div_y),
                    cache.brush(theme.card_border),
                    0.9,
                    None,
                );
            }

            // Scrollable DirectWrite release changelog
            let formatted = format_changelog_for_display(&release.notes);
            let has_layout = notes_cache
                .ensure_layout(
                    dwrite,
                    &fonts.ui_family,
                    &formatted,
                    viewport.w,
                    12.2,
                    19.5,
                )
                .is_some();
            notes_cache.clamp_scroll(viewport.h);
            let scroll_y = notes_cache.scroll_y;
            if has_layout && let Some(ref tl) = notes_cache.layout {
                rt.PushAxisAlignedClip(&viewport.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                rt.DrawTextLayout(
                    g_pt!(viewport.x, viewport.y - scroll_y),
                    tl,
                    cache.brush(theme.text_muted),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
                rt.PopAxisAlignedClip();
            }

            // Custom 5px Liquid Glass scrollbar thumb when notes overflow viewport
            if notes_cache.content_h > viewport.h + 2.0 {
                let track = GRect::new(
                    card.right() - 9.0,
                    viewport.y + 2.0,
                    5.0,
                    (viewport.h - 4.0).max(1.0),
                );
                let ratio = (viewport.h / notes_cache.content_h).clamp(0.14, 1.0);
                let thumb_h = (track.h * ratio).max(22.0).min(track.h);
                let max_s = (notes_cache.content_h - viewport.h).max(1.0);
                let frac = (notes_cache.scroll_y / max_s).clamp(0.0, 1.0);
                let thumb = GRect::new(
                    track.x,
                    track.y + (track.h - thumb_h) * frac,
                    track.w,
                    thumb_h,
                );
                rt.FillRoundedRectangle(&thumb.to_rounded(2.5), cache.brush(theme.scroll_thumb));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_update_glass_frame(
        rt: &ID2D1RenderTarget,
        cache: &mut GlassBrushCache,
        dwrite: &IDWriteFactory,
        fonts: &GlassFonts,
        state: &mut UpdateGlassState,
        layout: &UpdateLayout,
        scale: f32,
        use_acrylic: bool,
    ) -> Result<(), FeatureWindowError> {
        let theme = GTheme::resolve(state.is_dark);
        let st = cache.round_stroke.as_ref().cloned();
        let st_ref = st.as_ref();

        unsafe {
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();

            // 1. Ambient shell mesh / Win11 Acrylic backdrop + elevated glass pane
            draw_glass_shell_bg(rt, cache, &theme, layout.win_w, layout.win_h, scale, use_acrylic);
            draw_glass_pane(rt, cache, &theme, layout.pane, false, scale);

            // 2. Topbar: gradient badge + title + channel subtitle + native `×` close button
            draw_update_badge_icon(rt, cache, layout.badge_rect, scale);
            let title_x = layout.badge_rect.right() + 11.0;
            let title_w = (layout.close_btn.x - title_x - 10.0).max(120.0);
            cache.draw_text(
                rt,
                "软件更新 · Pip 点影",
                &fonts.title,
                GRect::new(title_x, layout.topbar.y + 8.0, title_w, 20.0),
                theme.text_ink,
            );
            let ch_txt = if state.channel == ReleaseChannel::Beta {
                "测试版通道"
            } else {
                "正式版通道"
            };
            let sub_txt = format!(
                "当前版本 {} · {}",
                format_v_tag(&state.current_version),
                ch_txt
            );
            cache.draw_text(
                rt,
                &sub_txt,
                &fonts.subtitle,
                GRect::new(title_x, layout.topbar.y + 28.0, title_w, 17.0),
                theme.text_subtle,
            );

            // Native frameless close `×` button
            let close_hov = state.hover == Some(UpdateHit::CloseBtn);
            if close_hov {
                rt.FillRoundedRectangle(
                    &layout.close_btn.to_rounded(7.5),
                    cache.brush(GColor::rgb(0xE8, 0x11, 0x23)),
                );
            }
            let cx = layout.close_btn.x + layout.close_btn.w * 0.5;
            let cy = layout.close_btn.y + layout.close_btn.h * 0.5;
            let close_col = if close_hov {
                GColor::rgb(255, 255, 255)
            } else {
                theme.text_muted
            };
            let cb = cache.brush(close_col);
            rt.DrawLine(g_pt!(cx - 4.5, cy - 4.5), g_pt!(cx + 4.5, cy + 4.5), cb, 1.4, st_ref);
            rt.DrawLine(g_pt!(cx + 4.5, cy - 4.5), g_pt!(cx - 4.5, cy + 4.5), cb, 1.4, st_ref);

            // Topbar divider hairline
            let top_div_y = g_snap(layout.topbar.bottom(), scale);
            rt.DrawLine(
                g_pt!(layout.pane.x + 12.0, top_div_y),
                g_pt!(layout.pane.right() - 12.0, top_div_y),
                cache.brush(theme.card_border),
                1.0,
                None,
            );

            // 3. Body content per update phase
            match state.phase.clone() {
                UpdatePhase::Checking => {
                    rt.FillRoundedRectangle(
                        &layout.body.to_rounded(12.0),
                        cache.brush(theme.card_bg),
                    );
                    rt.DrawRoundedRectangle(
                        &layout.body.inset(0.5, 0.5).to_rounded(11.5),
                        cache.brush(theme.card_border),
                        0.95,
                        None,
                    );
                    draw_g_shimmer_skeleton(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        GRect { h: layout.body.h - 28.0, ..layout.body },
                        state.shimmer_phase,
                        "正在检查 GitHub Releases...",
                    );
                    let src_r = GRect::new(
                        layout.body.x + 18.0,
                        layout.body.bottom() - 32.0,
                        layout.body.w - 36.0,
                        20.0,
                    );
                    cache.draw_text(
                        rt,
                        "更新源：github.com/Hukerr/SwiftPin · 全程按需 WinHTTP 零常驻占用",
                        &fonts.subtitle,
                        src_r,
                        theme.text_subtle,
                    );
                }
                UpdatePhase::UpToDate { current_version } => {
                    rt.FillRoundedRectangle(
                        &layout.body.to_rounded(12.0),
                        cache.brush(theme.card_bg),
                    );
                    rt.DrawRoundedRectangle(
                        &layout.body.inset(0.5, 0.5).to_rounded(11.5),
                        cache.brush(theme.status_ok.with_alpha(0.32)),
                        1.0,
                        None,
                    );
                    let mcx = layout.body.x + layout.body.w * 0.5;
                    let mcy = layout.body.y + (layout.body.h - 138.0).clamp(34.0, 84.0);
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: g_pt!(mcx, mcy),
                            radiusX: 30.0,
                            radiusY: 30.0,
                        },
                        cache.brush(theme.status_ok.with_alpha(0.14)),
                    );
                    rt.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: g_pt!(mcx, mcy),
                            radiusX: 29.0,
                            radiusY: 29.0,
                        },
                        cache.brush(theme.status_ok.with_alpha(0.50)),
                        1.4,
                        None,
                    );
                    let ok_b = cache.brush(theme.status_ok);
                    rt.DrawLine(
                        g_pt!(mcx - 10.0, mcy + 0.5),
                        g_pt!(mcx - 2.5, mcy + 8.5),
                        ok_b,
                        2.5,
                        st_ref,
                    );
                    rt.DrawLine(
                        g_pt!(mcx - 2.5, mcy + 8.5),
                        g_pt!(mcx + 11.0, mcy - 7.5),
                        ok_b,
                        2.5,
                        st_ref,
                    );

                    cache.draw_text(
                        rt,
                        "当前已是最新版本",
                        &fonts.body_center,
                        GRect::new(layout.body.x + 20.0, mcy + 42.0, layout.body.w - 40.0, 24.0),
                        theme.text_ink,
                    );
                    let v_lbl = format_v_tag(&current_version);
                    let pill_w = 88.0;
                    let pill_r = GRect::new(mcx - pill_w * 0.5, mcy + 74.0, pill_w, 24.0);
                    rt.FillRoundedRectangle(
                        &pill_r.to_rounded(12.0),
                        cache.brush(theme.status_ok.with_alpha(0.15)),
                    );
                    rt.DrawRoundedRectangle(
                        &pill_r.inset(0.5, 0.5).to_rounded(11.5),
                        cache.brush(theme.status_ok.with_alpha(0.45)),
                        0.9,
                        None,
                    );
                    cache.draw_text(rt, &v_lbl, &fonts.badge_center, pill_r, theme.status_ok);

                    if mcy + 132.0 <= layout.body.bottom() {
                        cache.draw_text(
                            rt,
                            "您正在运行 Pip 点影 最新稳定版本，无需更新。",
                            &fonts.small_center,
                            GRect::new(layout.body.x + 24.0, mcy + 110.0, layout.body.w - 48.0, 22.0),
                            theme.text_muted,
                        );
                    }
                }
                UpdatePhase::Available { release } => {
                    draw_update_version_strip(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        layout.version_strip,
                        &state.current_version,
                        &release,
                        scale,
                    );
                    draw_update_notes_card(
                        rt,
                        cache,
                        dwrite,
                        fonts,
                        &theme,
                        layout.notes_card,
                        layout.notes_viewport,
                        &release,
                        &mut state.notes_cache,
                        scale,
                    );
                }
                UpdatePhase::Downloading {
                    release,
                    downloaded,
                    total,
                    verifying,
                } => {
                    draw_update_version_strip(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        layout.version_strip,
                        &state.current_version,
                        &release,
                        scale,
                    );
                    draw_update_notes_card(
                        rt,
                        cache,
                        dwrite,
                        fonts,
                        &theme,
                        layout.notes_card,
                        layout.notes_viewport,
                        &release,
                        &mut state.notes_cache,
                        scale,
                    );

                    if let Some(pc) = layout.progress_card {
                        rt.FillRoundedRectangle(&pc.to_rounded(12.0), cache.brush(theme.panel_alt));
                        rt.DrawRoundedRectangle(
                            &pc.inset(0.5, 0.5).to_rounded(11.5),
                            cache.brush(theme.accent.with_alpha(0.35)),
                            1.0,
                            None,
                        );
                        let (status_lbl, pct_badge) =
                            format_download_progress_label(downloaded, total, verifying);
                        cache.draw_text(
                            rt,
                            &status_lbl,
                            &fonts.small_med,
                            GRect::new(pc.x + 14.0, pc.y + 11.0, pc.w - 86.0, 20.0),
                            theme.text_ink,
                        );
                        let pct_r = GRect::new(pc.right() - 68.0, pc.y + 11.0, 54.0, 20.0);
                        rt.FillRoundedRectangle(
                            &pct_r.to_rounded(10.0),
                            cache.brush(theme.accent_soft),
                        );
                        cache.draw_text(rt, &pct_badge, &fonts.pill_bold, pct_r, theme.accent);

                        // Animated Liquid Glass progress bar
                        let track = GRect::new(pc.x + 14.0, pc.y + 42.0, pc.w - 28.0, 10.0);
                        rt.FillRoundedRectangle(&track.to_rounded(5.0), cache.brush(theme.seg_bg));
                        let frac = if verifying {
                            1.0
                        } else if total > 0 {
                            (downloaded as f32 / total as f32).clamp(0.03, 1.0)
                        } else {
                            0.35
                        };
                        let fill_w = (track.w * frac).max(12.0);
                        let fill = GRect::new(track.x, track.y, fill_w, track.h);
                        let grad_opt = if verifying {
                            cache.btn_emerald_grad.as_ref()
                        } else {
                            cache.btn_pri_grad.as_ref()
                        };
                        if let Some(gb) = grad_opt {
                            gb.SetStartPoint(g_pt!(fill.x, fill.y));
                            gb.SetEndPoint(g_pt!(fill.right(), fill.bottom()));
                            rt.FillRoundedRectangle(&fill.to_rounded(5.0), gb);
                        } else {
                            rt.FillRoundedRectangle(
                                &fill.to_rounded(5.0),
                                cache.brush(theme.accent),
                            );
                        }
                        // Animated specular sweep across the filled bar
                        let sheen_x = fill.x + (fill.w + 48.0) * (state.shimmer_phase % 1.0) - 24.0;
                        let sheen = GRect::new(sheen_x, fill.y, 28.0, fill.h);
                        rt.PushAxisAlignedClip(&fill.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                        rt.FillRoundedRectangle(
                            &sheen.to_rounded(5.0),
                            cache.brush(GColor::rgba(255, 255, 255, 0.34)),
                        );
                        rt.PopAxisAlignedClip();
                    }
                }
                UpdatePhase::ReadyToInstall { release, .. } => {
                    draw_update_version_strip(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        layout.version_strip,
                        &state.current_version,
                        &release,
                        scale,
                    );
                    draw_update_notes_card(
                        rt,
                        cache,
                        dwrite,
                        fonts,
                        &theme,
                        layout.notes_card,
                        layout.notes_viewport,
                        &release,
                        &mut state.notes_cache,
                        scale,
                    );

                    if let Some(pc) = layout.progress_card {
                        rt.FillRoundedRectangle(
                            &pc.to_rounded(12.0),
                            cache.brush(theme.status_ok.with_alpha(if theme.is_dark { 0.14 } else { 0.10 })),
                        );
                        rt.DrawRoundedRectangle(
                            &pc.inset(0.5, 0.5).to_rounded(11.5),
                            cache.brush(theme.status_ok.with_alpha(0.42)),
                            1.0,
                            None,
                        );
                        let icx = pc.x + 28.0;
                        let icy = pc.y + pc.h * 0.5;
                        rt.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: g_pt!(icx, icy),
                                radiusX: 14.0,
                                radiusY: 14.0,
                            },
                            cache.brush(theme.status_ok),
                        );
                        let wb = cache.brush(GColor::rgb(255, 255, 255));
                        rt.DrawLine(
                            g_pt!(icx - 5.2, icy + 0.4),
                            g_pt!(icx - 1.2, icy + 4.4),
                            wb,
                            2.0,
                            st_ref,
                        );
                        rt.DrawLine(
                            g_pt!(icx - 1.2, icy + 4.4),
                            g_pt!(icx + 5.8, icy - 4.2),
                            wb,
                            2.0,
                            st_ref,
                        );

                        cache.draw_text(
                            rt,
                            "校验通过，准备就绪 ✓",
                            &fonts.body_med,
                            GRect::new(pc.x + 52.0, pc.y + 12.0, pc.w - 66.0, 22.0),
                            theme.status_ok,
                        );
                        cache.draw_text(
                            rt,
                            "已完成 SHA-256 完整性校验，点击「立即重启并更新」即可原子替换。",
                            &fonts.subtitle,
                            GRect::new(pc.x + 52.0, pc.y + 36.0, pc.w - 66.0, 20.0),
                            theme.text_muted,
                        );
                    }
                }
                UpdatePhase::Error { message, .. } => {
                    let rose = theme.status_danger;
                    rt.FillRoundedRectangle(
                        &layout.body.to_rounded(12.0),
                        cache.brush(rose.with_alpha(if theme.is_dark { 0.11 } else { 0.07 })),
                    );
                    rt.DrawRoundedRectangle(
                        &layout.body.inset(0.5, 0.5).to_rounded(11.5),
                        cache.brush(rose.with_alpha(0.38)),
                        1.0,
                        None,
                    );
                    let mcx = layout.body.x + layout.body.w * 0.5;
                    let err_box = layout.error_box();
                    let mcy = err_box.y - 62.0;
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: g_pt!(mcx, mcy),
                            radiusX: 22.0,
                            radiusY: 22.0,
                        },
                        cache.brush(rose.with_alpha(0.16)),
                    );
                    rt.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: g_pt!(mcx, mcy),
                            radiusX: 21.0,
                            radiusY: 21.0,
                        },
                        cache.brush(rose.with_alpha(0.50)),
                        1.3,
                        None,
                    );
                    let rb = cache.brush(rose);
                    rt.DrawLine(g_pt!(mcx, mcy - 8.0), g_pt!(mcx, mcy + 2.0), rb, 2.4, st_ref);
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: g_pt!(mcx, mcy + 7.5),
                            radiusX: 1.6,
                            radiusY: 1.6,
                        },
                        rb,
                    );

                    let headline = if message.contains("SHA-256") || message.contains("校验") {
                        "SHA-256 完整性校验失败"
                    } else {
                        "检查或下载更新失败"
                    };
                    cache.draw_text(
                        rt,
                        headline,
                        &fonts.body_center,
                        GRect::new(layout.body.x + 20.0, mcy + 30.0, layout.body.w - 40.0, 24.0),
                        rose,
                    );

                    // Keep long errors readable with the same wheel scrolling as notes.
                    rt.FillRoundedRectangle(&err_box.to_rounded(9.0), cache.brush(theme.card_bg));
                    rt.DrawRoundedRectangle(
                        &err_box.inset(0.5, 0.5).to_rounded(8.5),
                        cache.brush(theme.card_border),
                        0.85,
                        None,
                    );
                    let err_inner = err_box.inset(12.0, 10.0);
                    let has_layout = state.error_cache.ensure_layout(
                        dwrite,
                        &fonts.ui_family,
                        &message,
                        err_inner.w,
                        12.0,
                        18.5,
                    ).is_some();
                    state.error_cache.clamp_scroll(err_inner.h);
                    if has_layout && let Some(ref tl) = state.error_cache.layout {
                        rt.PushAxisAlignedClip(&err_inner.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                        rt.DrawTextLayout(
                            g_pt!(err_inner.x, err_inner.y - state.error_cache.scroll_y),
                            tl,
                            cache.brush(theme.text_ink),
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                        rt.PopAxisAlignedClip();
                    }

                    if err_box.bottom() <= layout.body.bottom() - 32.0 {
                        cache.draw_text(
                            rt,
                            "可点击「重试」，或点击「前往 GitHub 下载」手动获取最新版本。",
                            &fonts.subtitle,
                            GRect::new(
                                layout.body.x + 18.0,
                                layout.body.bottom() - 32.0,
                                layout.body.w - 36.0,
                                20.0,
                            ),
                            theme.text_muted,
                        );
                    }
                }
            }

            // 4. Footer hairline + status caption + Liquid Glass action pills
            let foot_div_y = g_snap(layout.footer.y, scale);
            rt.DrawLine(
                g_pt!(layout.pane.x + 12.0, foot_div_y),
                g_pt!(layout.pane.right() - 12.0, foot_div_y),
                cache.brush(theme.card_border),
                1.0,
                None,
            );

            // Left footer status caption (when no left button occupies that space)
            if layout.btn_left.is_none() {
                let right_limit = layout
                    .btn_secondary
                    .or(layout.btn_primary)
                    .map(|(r, _, _, _)| r.x - 12.0)
                    .unwrap_or(layout.footer.right() - 16.0);
                let status_r = GRect::new(
                    layout.footer.x + 16.0,
                    layout.footer.y,
                    (right_limit - (layout.footer.x + 16.0)).max(0.0),
                    layout.footer.h,
                );
                let (foot_txt, foot_col) = match &state.phase {
                    UpdatePhase::Checking => ("正在检查 GitHub Releases...".to_string(), theme.text_muted),
                    UpdatePhase::UpToDate { current_version } => (
                        format!("当前已是最新版本 ✓ ({})", format_v_tag(current_version)),
                        theme.status_ok,
                    ),
                    UpdatePhase::Downloading { verifying, .. } => (
                        if *verifying {
                            "正在校验 SHA-256 完整性...".into()
                        } else {
                            "正在通过安全通道下载...".into()
                        },
                        theme.text_muted,
                    ),
                    UpdatePhase::ReadyToInstall { .. } => {
                        ("校验通过，重启耗时 < 1 秒".into(), theme.status_ok)
                    }
                    _ => (String::new(), theme.text_muted),
                };
                if !foot_txt.is_empty() {
                    cache.draw_text(rt, &foot_txt, &fonts.small_med, status_r, foot_col);
                }
            }

            for opt in [layout.btn_left, layout.btn_secondary, layout.btn_primary] {
                if let Some((r, hit, lbl, var)) = opt {
                    draw_g_pill_btn(
                        rt,
                        cache,
                        fonts,
                        &theme,
                        r,
                        lbl,
                        var,
                        state.hover == Some(hit),
                        state.pressed == Some(hit),
                        true,
                        scale,
                    );
                }
            }

            if let Some(ref toast) = state.toast {
                draw_g_toast(rt, cache, fonts, &theme, layout.win_w, layout.footer.y, toast);
            }

            rt.EndDraw(None, None)
                .map_err(|e| FeatureWindowError::Window(format!("Update EndDraw: {e}")))
        }
    }

    fn spawn_update_check_worker(
        hwnd: HWND,
        channel: ReleaseChannel,
        proxy: ProxyConfig,
        gen_id: u64,
        active_gen: Arc<AtomicU64>,
    ) {
        let hwnd_raw = hwnd.0 as usize;
        std::thread::spawn(move || {
            let outcome = crate::updater::check_github_release(channel, &proxy, None);
            if active_gen.load(Ordering::Acquire) != gen_id {
                return;
            }
            let h = HWND(hwnd_raw as *mut c_void);
            let boxed = Box::into_raw(Box::new(outcome));
            let posted = unsafe {
                IsWindow(Some(h)).as_bool()
                    && PostMessageW(
                        Some(h),
                        WM_APP_UPD_CHECK_DONE,
                        WPARAM(gen_id as usize),
                        LPARAM(boxed as isize),
                    )
                    .is_ok()
            };
            if !posted {
                unsafe {
                    drop(Box::from_raw(boxed));
                }
            }
        });
    }

    fn spawn_update_download_worker(
        hwnd: HWND,
        release: ReleaseInfo,
        staging_dir: PathBuf,
        proxy: ProxyConfig,
        gen_id: u64,
        active_gen: Arc<AtomicU64>,
        cancel: Arc<AtomicBool>,
    ) {
        let hwnd_raw = hwnd.0 as usize;
        std::thread::spawn(move || {
            let mut last_progress_post = Instant::now() - Duration::from_millis(100);
            let _ = crate::updater::download_and_verify_release(
                &release,
                &staging_dir,
                &proxy,
                &cancel,
                |ev| {
                    if active_gen.load(Ordering::Acquire) != gen_id {
                        return;
                    }
                    if let UpdateDownloadEvent::Progress { downloaded, total } = ev {
                        let finished = total > 0 && downloaded >= total;
                        if !finished && last_progress_post.elapsed() < Duration::from_millis(32) {
                            return;
                        }
                        last_progress_post = Instant::now();
                    }
                    let h = HWND(hwnd_raw as *mut c_void);
                    let boxed = Box::into_raw(Box::new(ev));
                    let posted = unsafe {
                        IsWindow(Some(h)).as_bool()
                            && PostMessageW(
                                Some(h),
                                WM_APP_UPD_DL_EVENT,
                                WPARAM(gen_id as usize),
                                LPARAM(boxed as isize),
                            )
                            .is_ok()
                    };
                    if !posted {
                        unsafe {
                            drop(Box::from_raw(boxed));
                        }
                    }
                },
            );
        });
    }

    struct LiveUpdateWindow {
        state: UpdateGlassState,
        layout: UpdateLayout,
        dpi: f32,
        w_dip: f32,
        h_dip: f32,
        renderer: Option<GlassRenderer>,
        pending: VecDeque<DeferredUpdateAction>,
        closed: bool,
        tracking_mouse: bool,
        cur_arrow: HCURSOR,
        cur_hand: HCURSOR,
    }

    impl LiveUpdateWindow {
        fn rebuild_layout(&mut self) {
            self.layout = self.state.compute_layout(self.w_dip, self.h_dip);
        }

        fn invalidate(&self, hwnd: HWND) {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }

        fn sync_timers(&self, hwnd: HWND) {
            unsafe {
                if self.state.needs_shimmer() {
                    let _ = SetTimer(Some(hwnd), TIMER_SHIMMER_ID, 30, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
                }
            }
        }

        fn show_toast(&mut self, hwnd: HWND, msg: impl Into<String>, tone: GTone) {
            self.state.toast = Some(GlassToast {
                message: msg.into(),
                tone,
                expires_at: Instant::now() + Duration::from_millis(3000),
            });
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_TOAST_ID, 3100, None);
            }
        }

        fn paint_now(&mut self) {
            let scale = self.dpi / 96.0;
            let use_acrylic = self.state.backdrop_active;
            if let Some(ref mut r) = self.renderer
                && let Some(rt) = r.render_target()
                && let Some(ref mut cache) = r.cache
            {
                let _ = paint_update_glass_frame(
                    &rt,
                    cache,
                    &r.dwrite_factory,
                    &r.fonts,
                    &mut self.state,
                    &self.layout,
                    scale,
                    use_acrylic,
                );
                r.present();
            }
        }

        fn handle_hit_click(&mut self, hwnd: HWND, hit: UpdateHit) {
            match hit {
                UpdateHit::CloseBtn => {
                    self.state.outcome = UpdateDialogOutcome::Dismissed;
                    self.closed = true;
                }
                UpdateHit::SkipVersion => {
                    if let UpdatePhase::Available { ref release } = self.state.phase {
                        self.state.outcome =
                            UpdateDialogOutcome::SkipVersion(release.version.clone());
                        self.closed = true;
                    }
                }
                UpdateHit::LaterOrCancel => match self.state.phase.clone() {
                    UpdatePhase::Downloading { release, .. } => {
                        self.state.cancel_dl.store(true, Ordering::Release);
                        self.state.active_gen.fetch_add(1, Ordering::AcqRel);
                        self.state.phase = UpdatePhase::Available { release };
                        self.rebuild_layout();
                        self.sync_timers(hwnd);
                        self.show_toast(hwnd, "已取消下载", GTone::Warn);
                        self.invalidate(hwnd);
                    }
                    _ => {
                        self.state.outcome = UpdateDialogOutcome::Dismissed;
                        self.closed = true;
                    }
                },
                UpdateHit::OpenGithubReleases => {
                    self.pending
                        .push_back(DeferredUpdateAction::OpenGithubReleases);
                }
                UpdateHit::PrimaryCta => match self.state.phase.clone() {
                    UpdatePhase::UpToDate { .. } => {
                        self.state.outcome = UpdateDialogOutcome::Dismissed;
                        self.closed = true;
                    }
                    UpdatePhase::Available { release } => {
                        self.state.phase = UpdatePhase::Downloading {
                            release: release.clone(),
                            downloaded: 0,
                            total: release.asset_size_bytes,
                            verifying: false,
                        };
                        self.rebuild_layout();
                        self.sync_timers(hwnd);
                        self.pending
                            .push_back(DeferredUpdateAction::StartDownload(release));
                        self.invalidate(hwnd);
                    }
                    UpdatePhase::ReadyToInstall {
                        release,
                        staged_path,
                    } => {
                        self.state.outcome = UpdateDialogOutcome::RestartNow {
                            staged_path,
                            release,
                        };
                        self.closed = true;
                    }
                    UpdatePhase::Error {
                        previous_release, ..
                    } => {
                        if let Some(release) = previous_release {
                            self.state.phase = UpdatePhase::Downloading {
                                release: release.clone(),
                                downloaded: 0,
                                total: release.asset_size_bytes,
                                verifying: false,
                            };
                            self.rebuild_layout();
                            self.sync_timers(hwnd);
                            self.pending
                                .push_back(DeferredUpdateAction::StartDownload(release));
                        } else {
                            self.state.phase = UpdatePhase::Checking;
                            self.rebuild_layout();
                            self.sync_timers(hwnd);
                            self.pending.push_back(DeferredUpdateAction::StartCheck);
                        }
                        self.invalidate(hwnd);
                    }
                    _ => {}
                },
            }
        }
    }

    pub(super) fn open_update_dialog_impl(
        config: &AppConfig,
        launch: UpdateDialogLaunch,
    ) -> Result<UpdateDialogOutcome, FeatureWindowError> {
        let font_pref = config.appearance.theme_font.clone();
        unsafe {
            let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let com_owned = com_hr.is_ok();
            if !com_owned && com_hr != RPC_E_CHANGED_MODE {
                return Err(FeatureWindowError::Window(format!(
                    "CoInitializeEx: {com_hr:?}"
                )));
            }
            let res = run_update_dialog_inner(config, launch, &font_pref);
            if com_owned {
                CoUninitialize();
            }
            res
        }
    }

    unsafe fn run_update_dialog_inner(
        config: &AppConfig,
        launch: UpdateDialogLaunch,
        font_pref: &str,
    ) -> Result<UpdateDialogOutcome, FeatureWindowError> {
        unsafe {
            let (hwnd, renderer, supports_alpha, dpi, w_dip, h_dip) =
                create_frameless_glass_window(
                    "SwiftPin_LiquidGlassUpdater_v1",
                    "软件更新 · Pip 点影",
                    update_glass_wnd_proc,
                    UPDATE_DEFAULT_W,
                    UPDATE_DEFAULT_H,
                    font_pref,
                    0,
                )?;

            let mut state = UpdateGlassState::new(config, launch, None);
            let acrylic_ok = supports_alpha && apply_glass_dwm_chrome(hwnd, state.is_dark, true);
            state.backdrop_active = acrylic_ok;
            if !acrylic_ok {
                let _ = apply_glass_dwm_chrome(hwnd, state.is_dark, false);
            }
            let layout = state.compute_layout(w_dip, h_dip);
            let should_check = matches!(state.phase, UpdatePhase::Checking);
            let init_channel = state.channel;
            let init_proxy = state.proxy.clone();
            let active_gen = Arc::clone(&state.active_gen);
            let init_gen_id = active_gen.load(Ordering::Acquire);

            let live_raw = Box::into_raw(Box::new(RefCell::new(LiveUpdateWindow {
                state,
                layout,
                dpi,
                w_dip,
                h_dip,
                renderer: Some(renderer),
                pending: VecDeque::new(),
                closed: false,
                tracking_mouse: false,
                cur_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                cur_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            })));
            let cell: &RefCell<LiveUpdateWindow> = &*live_raw;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, live_raw as isize);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            {
                let mut w = cell.borrow_mut();
                w.sync_timers(hwnd);
                w.paint_now();
            }
            let _ = ShowWindow(hwnd, SW_SHOW);

            // Spawn async GitHub Releases check strictly AFTER window is painted & visible (< 12 ms!)
            if should_check {
                spawn_update_check_worker(hwnd, init_channel, init_proxy, init_gen_id, active_gen);
            }

            let mut msg = MSG::default();
            while !cell.borrow().closed {
                let ret = GetMessageW(&mut msg, None, 0, 0).0;
                if ret == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                    break;
                }
                if ret < 0 {
                    break;
                }
                coalesce_mousemove_msg(hwnd, &mut msg);
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);

                while let Some(act) = { cell.borrow_mut().pending.pop_front() } {
                    match act {
                        DeferredUpdateAction::OpenGithubReleases => {
                            open_url_win32(hwnd, crate::updater::GITHUB_RELEASES_PAGE_URL);
                        }
                        DeferredUpdateAction::StartCheck => {
                            let (ch, proxy, gen_id, ag) = {
                                let w = cell.borrow();
                                let next = w.state.active_gen.fetch_add(1, Ordering::AcqRel) + 1;
                                (
                                    w.state.channel,
                                    w.state.proxy.clone(),
                                    next,
                                    Arc::clone(&w.state.active_gen),
                                )
                            };
                            spawn_update_check_worker(hwnd, ch, proxy, gen_id, ag);
                        }
                        DeferredUpdateAction::StartDownload(release) => {
                            let (dir, proxy, gen_id, ag, cancel) = {
                                let mut w = cell.borrow_mut();
                                let next = w.state.active_gen.fetch_add(1, Ordering::AcqRel) + 1;
                                w.state.cancel_dl = Arc::new(AtomicBool::new(false));
                                (
                                    w.state.staging_dir.clone(),
                                    w.state.proxy.clone(),
                                    next,
                                    Arc::clone(&w.state.active_gen),
                                    Arc::clone(&w.state.cancel_dl),
                                )
                            };
                            spawn_update_download_worker(
                                hwnd, release, dir, proxy, gen_id, ag, cancel,
                            );
                        }
                    }
                }
            }

            // Strict zero-idle-RAM teardown: cancel in-flight workers -> kill timers -> drop ALL COM -> DestroyWindow!
            let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
            let _ = KillTimer(Some(hwnd), TIMER_TOAST_ID);
            {
                let mut w = cell.borrow_mut();
                w.state.cancel_dl.store(true, Ordering::Release);
                w.state.active_gen.fetch_add(1, Ordering::AcqRel);
                w.state.clear_com();
                w.renderer = None;
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            let live = Box::from_raw(live_raw).into_inner();
            Ok(live.state.outcome)
        }
    }

    unsafe extern "system" fn update_glass_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if msg == WM_NCCALCSIZE && wparam.0 != 0 {
                if IsZoomed(hwnd).as_bool() {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    let monitor = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONEAREST);
                    params.rgrc[0] = glass_work_area(monitor);
                }
                return LRESULT(0);
            }
            if msg == WM_ERASEBKGND {
                return LRESULT(1);
            }
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<LiveUpdateWindow>;
            if ptr.is_null() {
                if msg == WM_APP_UPD_CHECK_DONE && lparam.0 != 0 {
                    drop(Box::from_raw(lparam.0 as *mut UpdateCheckOutcome));
                    return LRESULT(0);
                }
                if msg == WM_APP_UPD_DL_EVENT && lparam.0 != 0 {
                    drop(Box::from_raw(lparam.0 as *mut UpdateDownloadEvent));
                    return LRESULT(0);
                }
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            super::dialog::refit_on_work_area_change(hwnd, msg, wparam);
            let cell = &*ptr;

            match msg {
                WM_GETMINMAXINFO => {
                    let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                    mmi.ptMinTrackSize = glass_min_track(hwnd, 360.0, 300.0);
                    LRESULT(0)
                }
                WM_NCHITTEST => {
                    let sx = (lparam.0 & 0xFFFF) as i16 as i32;
                    let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let mut pt = POINT { x: sx, y: sy };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    if let Ok(w) = cell.try_borrow() {
                        let scale = w.dpi / 96.0;
                        let px = pt.x as f32 / scale;
                        let py = pt.y as f32 / scale;
                        if w.layout.topbar.contains(px, py)
                            && !w.layout.close_btn.contains(px, py)
                        {
                            return LRESULT(HTCAPTION as isize);
                        }
                    }
                    LRESULT(HTCLIENT as isize)
                }
                WM_SETCURSOR => {
                    if (lparam.0 & 0xFFFF) as u32 == HTCLIENT
                        && let Ok(w) = cell.try_borrow()
                    {
                        let cur = if w.state.hover.is_some() {
                            w.cur_hand
                        } else {
                            w.cur_arrow
                        };
                        let _ = SetCursor(Some(cur));
                        return LRESULT(1);
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_APP_UPD_CHECK_DONE => {
                    if lparam.0 != 0 {
                        let outcome = *Box::from_raw(lparam.0 as *mut UpdateCheckOutcome);
                        if let Ok(mut w) = cell.try_borrow_mut()
                            && w.state.active_gen.load(Ordering::Acquire) == wparam.0 as u64
                        {
                            w.state.apply_check_outcome(outcome);
                            w.rebuild_layout();
                            w.sync_timers(hwnd);
                            w.invalidate(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_APP_UPD_DL_EVENT => {
                    if lparam.0 != 0 {
                        let ev = *Box::from_raw(lparam.0 as *mut UpdateDownloadEvent);
                        if let Ok(mut w) = cell.try_borrow_mut()
                            && w.state.active_gen.load(Ordering::Acquire) == wparam.0 as u64
                        {
                            w.state.apply_download_event(ev);
                            w.rebuild_layout();
                            w.sync_timers(hwnd);
                            w.invalidate(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_SIZE | WM_DPICHANGED => {
                    if msg == WM_SIZE && lparam.0 == 0 {
                        return LRESULT(0);
                    }
                    if msg == WM_DPICHANGED && lparam.0 != 0 {
                        apply_glass_dpi_rect(hwnd, &*(lparam.0 as *const RECT));
                    }
                    // A DPI change need not change the client pixel size or send WM_SIZE.
                    let (dpi, cw, ch, wd, hd) = query_hwnd_metrics(hwnd);
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        if (w.dpi, w.w_dip, w.h_dip) != (dpi, wd, hd) {
                            w.dpi = dpi;
                            w.w_dip = wd;
                            w.h_dip = hd;
                            if let Some(ref mut r) = w.renderer {
                                r.resize(cw, ch, dpi);
                            }
                            w.rebuild_layout();
                        }
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_MOUSEMOVE => {
                    let need_track = if let Ok(mut w) = cell.try_borrow_mut() {
                        let scale = w.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                        let new_hov = w.state.hit_test(&w.layout, px, py);
                        if new_hov != w.state.hover {
                            w.state.hover = new_hov;
                            w.invalidate(hwnd);
                        }
                        if !w.tracking_mouse {
                            w.tracking_mouse = true;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if need_track {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    LRESULT(0)
                }
                WM_MOUSELEAVE => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.tracking_mouse = false;
                        if w.state.hover.is_some() || w.state.pressed.is_some() {
                            w.state.hover = None;
                            w.state.pressed = None;
                            w.invalidate(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_LBUTTONDOWN => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        let scale = w.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                        w.state.pressed = w.state.hit_test(&w.layout, px, py);
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_LBUTTONUP => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        let scale = w.dpi / 96.0;
                        let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                        let up_hit = w.state.hit_test(&w.layout, px, py);
                        let pressed = w.state.pressed.take();
                        if let Some(hit) = up_hit
                            && pressed == Some(hit)
                        {
                            w.handle_hit_click(hwnd, hit);
                        }
                        w.invalidate(hwnd);
                    }
                    LRESULT(0)
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        let scrolled = if matches!(w.state.phase, UpdatePhase::Error { .. }) {
                            let vh = w.layout.error_box().inset(12.0, 10.0).h;
                            w.state.error_cache.scroll_by(-delta * 42.0, vh)
                        } else {
                            let vh = w.layout.notes_viewport.h;
                            w.state.notes_cache.scroll_by(-delta * 42.0, vh)
                        };
                        if scrolled {
                            w.invalidate(hwnd);
                        }
                    }
                    LRESULT(0)
                }
                WM_KEYDOWN => {
                    let vk = (wparam.0 & 0xFFFF) as u16;
                    if vk == VK_ESCAPE.0
                        && let Ok(mut w) = cell.try_borrow_mut()
                    {
                        w.state.outcome = UpdateDialogOutcome::Dismissed;
                        w.closed = true;
                        return LRESULT(0);
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_TIMER => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        match wparam.0 {
                            TIMER_SHIMMER_ID => {
                                if w.state.needs_shimmer() {
                                    w.state.shimmer_phase =
                                        (w.state.shimmer_phase + 0.032) % 1.0;
                                    w.invalidate(hwnd);
                                } else {
                                    let _ = KillTimer(Some(hwnd), TIMER_SHIMMER_ID);
                                }
                            }
                            TIMER_TOAST_ID => {
                                w.state.toast = None;
                                let _ = KillTimer(Some(hwnd), TIMER_TOAST_ID);
                                w.invalidate(hwnd);
                            }
                            _ => {}
                        }
                    }
                    LRESULT(0)
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let _ = BeginPaint(hwnd, &mut ps);
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.paint_now();
                    }
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_CLOSE => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.state.outcome = UpdateDialogOutcome::Dismissed;
                        w.closed = true;
                    }
                    LRESULT(0)
                }
                WM_DESTROY => {
                    if let Ok(mut w) = cell.try_borrow_mut() {
                        w.closed = true;
                    }
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    pub(super) fn render_update_preview_png_impl(
        config: &AppConfig,
        out_path: &Path,
        dark_override: Option<bool>,
    ) -> Result<(), FeatureWindowError> {
        let sample_release = ReleaseInfo {
            version: "0.3.2".into(),
            tag_name: "v0.3.2".into(),
            title: "Pip（点影）v0.3.2 — 全新品牌图标与跨机零卡顿升级".into(),
            notes: concat!(
                "### 新增特性\n",
                "- 全新品牌 Pip（点影）与「燕尾一剪」多分辨率图标，设置与托盘原生矢量重绘。\n",
                "- 快捷键点击即录与全套功能窗口高 DPI / 多屏重塑，新增现代预览保存窗口。\n",
                "- 原生 GitHub Releases 自动与手动在线更新，内置 SHA-256 校验与无黑窗原子替换。\n",
                "\n",
                "### 性能优化\n",
                "- 跨机按屏帧调度、按屏选卡与截图性能诊断，保持零空闲驻留（< 2 MB / 0 重型 DLL）。\n",
                "- 双模式马赛克 / 高斯模糊与智能固定侧栏长截图，无错位拼接。"
            )
            .into(),
            html_url: crate::updater::GITHUB_RELEASES_PAGE_URL.into(),
            asset_name: "swiftpin.exe".into(),
            download_url: "https://github.com/Hukerr/SwiftPin/releases/download/v0.3.2/swiftpin.exe".into(),
            expected_sha256: Some(
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            ),
            asset_size_bytes: 12_795_904,
            is_prerelease: false,
        };
        let launch = UpdateDialogLaunch {
            initial_release: Some(sample_release),
            pre_staged_path: None,
            staging_dir: None,
        };
        let mut state = UpdateGlassState::new(config, launch, dark_override);
        state.current_version = "0.3.1".into();
        let layout = state.compute_layout(UPDATE_DEFAULT_W, UPDATE_DEFAULT_H);

        let (pw, ph, rgba) = render_wic_to_rgba(
            UPDATE_DEFAULT_W,
            UPDATE_DEFAULT_H,
            144.0,
            &config.appearance.theme_font,
            |rt, cache, dwrite, fonts, scale| {
                let res = paint_update_glass_frame(
                    rt,
                    cache,
                    dwrite,
                    fonts,
                    &mut state,
                    &layout,
                    scale,
                    false,
                );
                state.clear_com();
                res
            },
        )?;
        write_rgba_png(out_path, pw, ph, &rgba)
    }

    pub(super) fn render_ocr_preview_png_impl(
        config: &AppConfig,
        out_path: &Path,
        dark_override: Option<bool>,
    ) -> Result<(), FeatureWindowError> {
        let (frame, ocr, qr) = synthesize_ocr_sample_card(&config.appearance.theme_font)?;
        let mut state = OcrGlassState::new(
            frame,
            Some(ocr),
            Some("zh-Hans-CN".into()),
            config,
            dark_override,
        );
        state.qr_results = vec![qr];
        state.ocr_elapsed_ms = Some(42);
        state.loading_ocr = false;
        // Showcase 1:1 bidirectional Live Text selection spanning lines 2 & 3
        if state.spans.len() >= 3 {
            state.sel_anchor_span = Some(1);
            state.sel_focus_span = Some(2);
            state.sync_image_selection_to_editor();
            state.editor.focused = true;
        }
        let layout = state.compute_layout(OCR_DEFAULT_W, OCR_DEFAULT_H);

        let (pw, ph, rgba) = render_wic_to_rgba(
            OCR_DEFAULT_W,
            OCR_DEFAULT_H,
            144.0,
            &config.appearance.theme_font,
            |rt, cache, dwrite, fonts, scale| {
                let bmp = unsafe { upload_rgba_bitmap(rt, &state.frame) };
                let res = paint_ocr_glass_frame(
                    rt,
                    cache,
                    dwrite,
                    fonts,
                    &mut state,
                    &layout,
                    bmp.as_ref(),
                    scale,
                    false,
                );
                // Strictly release all COM resources before WIC Lock / CoUninitialize
                drop(bmp);
                state.editor.clear_com();
                res
            },
        )?;
        write_rgba_png(out_path, pw, ph, &rgba)
    }

    pub(super) fn render_translate_preview_png_impl(
        config: &AppConfig,
        out_path: &Path,
        dark_override: Option<bool>,
    ) -> Result<(), FeatureWindowError> {
        let (frame, tr) = synthesize_translate_sample_card(&config.appearance.theme_font)?;
        let mut state = TrGlassState::new(
            frame,
            None,
            None,
            Some(tr),
            Some(TranslationMode::ImageToImage),
            ProxyConfig::default(),
            config,
            dark_override,
        );
        // Showcase Dual Split (Original vs WCAG In-Place Translated) with synced region hover
        state.ctrl.target_lang = "zh-Hans".into();
        state.display_mode = TrDisplayMode::DualSplit;
        state.hovered_region = Some(1);
        state.elapsed_ms = Some(168);
        state.loading_stage = None;
        let layout = state.compute_layout(TR_DEFAULT_W, TR_DEFAULT_H);

        let (pw, ph, rgba) = render_wic_to_rgba(
            TR_DEFAULT_W,
            TR_DEFAULT_H,
            144.0,
            &config.appearance.theme_font,
            |rt, cache, dwrite, fonts, scale| {
                let orig_bmp = unsafe { upload_rgba_bitmap(rt, &state.frame) };
                let tr_bmp = state
                    .ctrl
                    .rendered_overlay
                    .as_ref()
                    .and_then(|ov| unsafe { upload_rgba_bitmap(rt, ov) });
                let res = paint_tr_glass_frame(
                    rt,
                    cache,
                    dwrite,
                    fonts,
                    &mut state,
                    &layout,
                    orig_bmp.as_ref(),
                    tr_bmp.as_ref(),
                    scale,
                    false,
                );
                // Strictly release all COM resources before WIC Lock / CoUninitialize
                drop(orig_bmp);
                drop(tr_bmp);
                state.src_editor.clear_com();
                state.dst_editor.clear_com();
                res
            },
        )?;
        write_rgba_png(out_path, pw, ph, &rgba)
    }

    #[cfg(test)]
    mod layout_tests {
        use super::*;

        fn check_row(area: GRect, buttons: &[GRect]) {
            let mut left = area.x;
            for r in buttons {
                assert!(r.w >= 18.0 && r.h >= 22.0, "small target {r:?}");
                assert!(r.x >= left - 0.01 && r.right() <= area.right() + 0.01
                    && r.y >= area.y && r.bottom() <= area.bottom(),
                    "{r:?} outside {area:?} or overlaps previous button at {left}");
                left = r.right();
            }
        }

        #[test]
        fn monitor_origin_and_suggested_dpi_bounds() {
            let work = RECT { left: -1920, top: -240, right: -48, bottom: 800 };
            let centered = fit_glass_rect(work, 800, 600, None);
            assert_eq!((centered.left, centered.top), (-1384, -20));
            assert_eq!(fit_glass_rect(work, 2400, 1500, None), work);
            let moved = fit_glass_rect(work, 960, 640, Some(POINT { x: -500, y: -320 }));
            assert_eq!((moved.right, moved.top), (work.right, work.top));
            assert_eq!((moved.right - moved.left, moved.bottom - moved.top), (960, 640));
        }

        // Logical sizes include a portrait monitor, the minimum track size, and 200% / 150%.
        const SIZES: [(f32, f32); 8] = [
            (320.0, 600.0), (400.0, 260.0), (512.0, 260.0),
            (360.0, 640.0), (480.0, 320.0), (640.0, 336.0),
            (1366.0 / 1.5, 728.0 / 1.5), (1200.0, 760.0),
        ];

        #[test]
        fn ocr_preview_qr_and_selection_stay_reachable() {
            let frame = RgbaFrame::from_vec(1, 1, 4, vec![0; 4]).unwrap();
            let mut state = OcrGlassState::new(frame, None, None, &AppConfig::default(), Some(true));
            state.ctrl.show_original_image = true;
            state.qr_results.push(BarcodeResult {
                format: BarcodeFormat::QrCode,
                payload: "https://example.invalid/".into(),
                is_url: true,
                bounds: RectF::new(0.0, 0.0, 1.0, 1.0),
            });
            state.editor = GlassTextEditor::new("选区".into(), false);
            state.editor.select_all();
            for (w, h) in SIZES {
                for ratio in [0.28, 0.65] {
                    state.splitter_ratio = ratio;
                    let l = state.compute_layout(w, h);
                    check_row(l.topbar, &[l.lang_btn, l.toggle_img_btn, l.font_dec_btn, l.font_inc_btn]);
                    assert!(l.font_inc_btn.right() <= l.topmost_btn.x || l.font_inc_btn.y >= l.topmost_btn.bottom());
                    check_row(l.qr_banner.unwrap(), &[l.qr_open_btn.unwrap(), l.qr_copy_btn.unwrap(), l.qr_dismiss_btn.unwrap()]);
                    check_row(l.zoom_hud.unwrap(), &[l.zoom_out_btn.unwrap(), l.zoom_reset_btn.unwrap(), l.zoom_in_btn.unwrap()]);
                    check_row(l.right_pane, &[l.layout_seg, l.spaces_chip, l.punct_chip, l.vert_chip]);
                    check_row(l.right_pane, &[l.translate_btn, l.tts_btn, l.wav_btn]);
                    check_row(l.footer_rect, &[l.copy_closes_chip, l.copy_sel_btn.unwrap(), l.copy_all_btn, l.copy_close_btn]);
                    assert!(GlassTextEditor::viewport(l.editor_rect).h >= 22.0 * 1.56);
                    assert!(l.editor_rect.bottom() <= l.footer_rect.y);
                    for (r, hit) in [(l.copy_img_btn.unwrap(), OcrHit::CopyImage),
                        (l.copy_sel_btn.unwrap(), OcrHit::CopySelBtn), (l.wav_btn, OcrHit::ExportWavBtn)] {
                        assert_eq!(state.hit_test(&l, r.x + r.w / 2.0, r.y + r.h / 2.0), Some(hit));
                    }
                }
            }
        }

        #[test]
        fn translation_modes_keep_actions_and_retry_inside_cards() {
            let frame = RgbaFrame::from_vec(1, 1, 4, vec![0; 4]).unwrap();
            let mut state = TrGlassState::new(frame, None, None, None, None,
                ProxyConfig::default(), &AppConfig::default(), Some(false));
            state.error_msg = Some("重试".into());
            for (w, h) in SIZES {
                for mode in [TrDisplayMode::CardText, TrDisplayMode::InPlaceImage, TrDisplayMode::DualSplit] {
                    state.display_mode = mode;
                    let l = state.compute_layout(w, h);
                    check_row(l.topbar, &[l.mode_seg, l.topmost_btn, l.cap_min, l.cap_max, l.cap_close]);
                    assert!((l.mode_seg.w - 4.0) / 3.0 >= 25.0);
                    check_row(l.lang_bar, &[l.src_lang_pill, l.swap_btn, l.target_lang_btn, l.fallback_lang_btn]);
                    check_row(l.lang_bar, &[l.peek_btn, l.retranslate_btn]);
                    assert!(l.peek_btn.x >= l.fallback_lang_btn.right() || l.peek_btn.y >= l.fallback_lang_btn.bottom());
                    check_row(l.bottom_bar, &[l.pin_btn, l.copy_img_btn, l.save_img_btn, l.footer_tts_btn, l.footer_copy_btn]);
                    if mode == TrDisplayMode::CardText {
                        check_row(l.src_card.unwrap(), &[l.src_merge_btn.unwrap(), l.src_split_btn.unwrap(),
                            l.src_tts_btn.unwrap(), l.src_copy_btn.unwrap()]);
                        let r = l.dst_retry_btn.unwrap();
                        let editor = l.dst_editor_rect.unwrap();
                        check_row(editor, &[r]);
                        assert!(r.y >= editor.y + 26.0, "retry overlaps error text");
                        assert_eq!(state.hit_test(&l, r.x + 10.0, r.y + 10.0), Some(TrHit::DstRetry));
                    } else {
                        assert!(l.zoom_in_btn.unwrap().right() < l.pin_btn.x);
                    }
                }
            }
        }

        #[test]
        fn update_notes_progress_and_footer_do_not_collide() {
            let release = ReleaseInfo {
                version: "0.3.2".into(), tag_name: "v0.3.2".into(), title: String::new(),
                notes: String::new(), html_url: String::new(), asset_name: String::new(),
                download_url: String::new(), expected_sha256: None, asset_size_bytes: 42,
                is_prerelease: false,
            };
            let launch = UpdateDialogLaunch { staging_dir: Some(PathBuf::new()), ..Default::default() };
            let mut state = UpdateGlassState::new(&AppConfig::default(), launch, Some(false));
            for phase in [
                UpdatePhase::Available { release: release.clone() },
                UpdatePhase::Downloading { release, downloaded: 1, total: 42, verifying: false },
                UpdatePhase::Error { message: "error".into(), previous_release: None },
            ] {
                state.phase = phase;
                for (w, h) in [(400.0, 260.0), (360.0, 300.0), (480.0, 320.0), (UPDATE_DEFAULT_W, UPDATE_DEFAULT_H)] {
                    let l = state.compute_layout(w, h);
                    assert!(l.notes_viewport.h >= 22.0 && l.notes_viewport.bottom() <= l.notes_card.bottom());
                    assert!(l.error_box().h >= 20.0 + 18.5 && l.error_box().bottom() <= l.body.bottom());
                    if let Some(p) = l.progress_card {
                        assert!(l.notes_card.bottom() < p.y && p.bottom() < l.footer.y);
                    }
                    let buttons = [l.btn_left, l.btn_secondary, l.btn_primary];
                    let row: Vec<_> = buttons.into_iter().flatten().map(|b| b.0).collect();
                    check_row(l.footer, &row);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn run_glass_unit_tests() {
        // 1. DirectWrite GlassTextEditor UTF-16 editing, selection & undo
        let mut ed = GlassTextEditor::new("Hello 世界".into(), false);
        ed.set_selection_u16(6, 8);
        assert_eq!(ed.selected_text(), "世界");
        assert!(ed.replace_selection("SwiftPin"));
        assert_eq!(ed.text, "Hello SwiftPin");
        assert!(ed.undo());
        assert_eq!(ed.text, "Hello 世界");

        // 2. Developer text cleanup utilities
        assert_eq!(
            split_code_identifiers("renderTranslatedImage win_http_pool"),
            "render Translated Image win http pool"
        );
        assert_eq!(
            merge_hard_line_breaks("第一行\n第二行\n\nNext\nline"),
            "第一行第二行\n\nNext line"
        );

        // 3. OCR Live Text bidirectional span hit-test & selection sync
        let cfg = AppConfig::default();
        let (frame, ocr, qr) = synthesize_ocr_sample_card(&cfg.appearance.theme_font).expect("sample card");
        let mut st = OcrGlassState::new(frame, Some(ocr), Some("zh-Hans".into()), &cfg, Some(true));
        st.qr_results = vec![qr];
        assert!(st.active_qr().is_some());
        assert!(st.spans.len() >= 5);
        st.sel_anchor_span = Some(1);
        st.sel_focus_span = Some(2);
        st.sync_image_selection_to_editor();
        let active = st.active_selected_spans();
        assert_eq!(active.len(), 2);
        assert!(st.editor.selected_text().contains("Direct2D"));
        let b1 = span_bounds_f(&st.spans[1]);
        assert_eq!(st.hit_test_span(b1.x + 12.0, b1.y + 8.0), Some(1));

        // 4. GlassTextEditor caches IDWriteTextFormat across text edits & width changes!
        let dwrite: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.expect("DWrite factory");
        let mut cached_ed = GlassTextEditor::new("Hello Smooth Glass".into(), false);
        assert!(cached_ed.ensure_layout(&dwrite, "Microsoft YaHei UI", 13.5, 320.0).is_some());
        assert_eq!(cached_ed.format_builds, 1);
        assert_eq!(cached_ed.layout_builds, 1);
        // Same text/width/size -> 0 format rebuilds, 0 layout rebuilds
        assert!(cached_ed.ensure_layout(&dwrite, "Microsoft YaHei UI", 13.5, 320.0).is_some());
        assert_eq!(cached_ed.format_builds, 1);
        assert_eq!(cached_ed.layout_builds, 1);
        // Width change + text edit at same font size -> STILL only 1 format build!
        assert!(cached_ed.ensure_layout(&dwrite, "Microsoft YaHei UI", 13.5, 420.0).is_some());
        cached_ed.set_text_preserve_undo("Hello Smooth Glass Updated!".into());
        assert!(cached_ed.ensure_layout(&dwrite, "Microsoft YaHei UI", 13.5, 420.0).is_some());
        assert_eq!(cached_ed.format_builds, 1, "IDWriteTextFormat must be cached across edits/resizes");
        assert_eq!(cached_ed.layout_builds, 3);
        // Font size change rebuilds format once
        assert!(cached_ed.ensure_layout(&dwrite, "Microsoft YaHei UI", 16.0, 420.0).is_some());
        assert_eq!(cached_ed.format_builds, 2);
        cached_ed.clear_com();

        // 5. Smooth wheel zoom & smooth editor scroll inertia converge cleanly
        let mut vp = GlassImageViewport::default();
        let pane = GRect::new(0.0, 0.0, 500.0, 400.0);
        vp.zoom_at_smooth(pane, 1000, 800, 250.0, 200.0, 1.5);
        assert!(vp.is_animating());
        for _ in 0..80 {
            let _ = vp.step_smooth(1.0 / 120.0);
        }
        assert!(!vp.is_animating());
        assert!((vp.zoom - 1.5).abs() < 0.01);
        vp.pan_immediate(42.0, -18.0);
        assert!(!vp.is_animating());
        assert!((vp.pan_x - 42.0).abs() < 1e-3);

        cached_ed.content_h = 900.0;
        cached_ed.scroll_by_smooth(180.0, 300.0);
        assert!(cached_ed.is_scroll_animating());
        for _ in 0..80 {
            let _ = cached_ed.step_smooth_scroll(1.0 / 120.0, 300.0);
        }
        assert!(!cached_ed.is_scroll_animating());
        assert!((cached_ed.scroll_y - 180.0).abs() < 0.5);

        // 6. Liquid Glass Update Dialog state machine, layout & formatting
        assert_eq!(format_v_tag("0.3.1"), "v0.3.1");
        assert_eq!(format_v_tag("v0.3.2"), "v0.3.2");
        assert_eq!(format_bytes_human(12_478_054), "11.9 MB");
        let (dl_msg, dl_pct) = format_download_progress_label(5_033_165, 12_582_912, false);
        assert!(dl_msg.contains("40%") && dl_pct == "40%");
        let (ver_msg, ver_pct) = format_download_progress_label(100, 100, true);
        assert!(ver_msg.contains("SHA-256") && ver_pct == "校验中");

        let mut upd = UpdateGlassState::new(&cfg, UpdateDialogLaunch::default(), Some(true));
        assert!(matches!(upd.phase, UpdatePhase::Checking));
        assert!(upd.needs_shimmer());
        let check_layout = upd.compute_layout(UPDATE_DEFAULT_W, UPDATE_DEFAULT_H);
        assert!(check_layout.btn_secondary.is_some());

        let sample_rel = ReleaseInfo {
            version: "0.3.2".into(),
            tag_name: "v0.3.2".into(),
            title: "v0.3.2".into(),
            notes: "### 新特性\n- 自动更新\n- 红色关闭按钮".into(),
            html_url: crate::updater::GITHUB_RELEASES_PAGE_URL.into(),
            asset_name: "swiftpin-windows-x64.exe".into(),
            download_url: "https://example.invalid/swiftpin.exe".into(),
            expected_sha256: Some("a".repeat(64)),
            asset_size_bytes: 12_478_054,
            is_prerelease: false,
        };
        upd.apply_check_outcome(UpdateCheckOutcome::Available(sample_rel.clone()));
        assert!(!upd.needs_shimmer());
        let avail_layout = upd.compute_layout(UPDATE_DEFAULT_W, UPDATE_DEFAULT_H);
        let (skip_r, _, _, _) = avail_layout.btn_left.expect("skip btn");
        let (pri_r, _, _, _) = avail_layout.btn_primary.expect("download btn");
        assert_eq!(
            upd.hit_test(&avail_layout, skip_r.x + 10.0, skip_r.y + 10.0),
            Some(UpdateHit::SkipVersion)
        );
        assert_eq!(
            upd.hit_test(&avail_layout, pri_r.x + 10.0, pri_r.y + 10.0),
            Some(UpdateHit::PrimaryCta)
        );

        upd.phase = UpdatePhase::Downloading {
            release: sample_rel.clone(),
            downloaded: 0,
            total: sample_rel.asset_size_bytes,
            verifying: false,
        };
        assert!(upd.needs_shimmer());
        upd.apply_download_event(UpdateDownloadEvent::Progress {
            downloaded: 4_000_000,
            total: 10_000_000,
        });
        upd.apply_download_event(UpdateDownloadEvent::Verifying);
        assert!(matches!(upd.phase, UpdatePhase::Downloading { verifying: true, .. }));
        upd.apply_download_event(UpdateDownloadEvent::ReadyToInstall {
            staged_path: PathBuf::from("swiftpin-v0.3.2.exe"),
            release: sample_rel.clone(),
        });
        assert!(!upd.needs_shimmer());
        assert!(matches!(upd.phase, UpdatePhase::ReadyToInstall { .. }));
        upd.apply_download_event(UpdateDownloadEvent::Failed("校验失败：SHA-256 不匹配".into()));
        assert!(matches!(upd.phase, UpdatePhase::Error { .. }));
        let err_layout = upd.compute_layout(UPDATE_DEFAULT_W, UPDATE_DEFAULT_H);
        let (gh_r, _, _, _) = err_layout.btn_left.expect("github fallback btn");
        assert_eq!(
            upd.hit_test(&err_layout, gh_r.x + 10.0, gh_r.y + 10.0),
            Some(UpdateHit::OpenGithubReleases)
        );
        upd.clear_com();
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::ocr::{OcrBlock, OcrLine, TranslationRegion};
    use core_types::recording::{FpsPreset, RecordingMode, RecordingSessionConfig};
    use screen_recorder::RecordingSession;

    fn gradient_test_frame(w: u32, h: u32) -> RgbaFrame {
        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                data[idx] = ((x * 255) / w.max(1)) as u8;
                data[idx + 1] = ((y * 255) / h.max(1)) as u8;
                data[idx + 2] = (((x ^ y) * 7) & 0xFF) as u8;
                data[idx + 3] = 255;
            }
        }
        RgbaFrame::from_vec(w, h, w * 4, data).unwrap()
    }

    #[test]
    fn live_compression_size_preview_and_modern_save_presets() {
        let frame = gradient_test_frame(240, 160);
        let mut cfg = AppConfig::default();
        let tpl = TemplateContext::default();

        cfg.save.manual_save.last_format = Some(ExportFormat::Pdf);
        let remembered = ModernSaveState::new(&frame, &cfg, &tpl);
        assert_eq!(remembered.options.format, ExportFormat::Pdf);
        assert!(remembered.filename.ends_with(".pdf"));
        cfg.save.manual_save.remember_last_extension = false;
        let mut save_state = ModernSaveState::new(&frame, &cfg, &tpl);
        assert_eq!(save_state.options.format, ExportFormat::Png);
        let png_size = save_state.refresh_size_preview(&frame, None).unwrap();
        assert!(png_size > 100);
        let label = format_modern_save_size_label(Some(png_size), 240 * 160 * 4, 100, ExportFormat::Png);
        assert!(label.contains("预估大小:"));
        assert!(label.contains("KB"));

        // Locked aspect ratio helper
        assert_eq!(save_state.locked_height_for_width(120), 80);
        assert_eq!(save_state.locked_width_for_height(80), 120);

        // Compare high quality vs low quality JPEG real-time encoded byte size!
        save_state.set_format(ExportFormat::Jpg);
        save_state.set_quality(95);
        let jpg_hi = save_state.refresh_size_preview(&frame, None).unwrap();
        save_state.set_quality(20);
        let jpg_lo = save_state.refresh_size_preview(&frame, None).unwrap();
        assert!(jpg_hi > jpg_lo, "Q=95 ({jpg_hi} B) should exceed Q=20 ({jpg_lo} B)");

        // PDF export estimation works cleanly
        save_state.set_format(ExportFormat::Pdf);
        let pdf_size = save_state.refresh_size_preview(&frame, None).unwrap();
        assert!(pdf_size > 200);
        assert!(save_state.filename.ends_with(".pdf"));

        // Shared presets apply cleanly
        save_state.apply_preset(0);
        assert_eq!(
            save_state.options.resize,
            ExportResize::Pixels {
                width: 1080,
                height: 1440
            }
        );
        assert_eq!(localize_preset_title(&save_state.presets[0]), "小红书笔记");

        // UI inputs: percentage resize (`50%`) takes precedence and shrinks uncompressed BMP to 1/4 pixels!
        save_state.set_format(ExportFormat::Bmp);
        save_state.options.resize = ExportResize::None;
        let full_bmp_size = save_state.refresh_size_preview(&frame, None).unwrap();
        save_state.apply_ui_inputs("100", "240", "160", "50");
        assert_eq!(save_state.options.resize, ExportResize::Percent(50.0));
        let half_bmp_size = save_state.refresh_size_preview(&frame, None).unwrap();
        assert!(
            half_bmp_size * 3 < full_bmp_size,
            "50% resize BMP ({half_bmp_size} B) should be ~1/4 of full BMP ({full_bmp_size} B)"
        );

        // UI inputs: pixel resize when pct == 100
        save_state.apply_ui_inputs("85", "120", "80", "100");
        assert_eq!(save_state.options.quality, 85);
        assert_eq!(
            save_state.options.resize,
            ExportResize::Pixels {
                width: 120,
                height: 80
            }
        );

        // Preview zoom > 1.0 magnifies large images by cropping centered source sub-rect
        let (sx1, sy1, sw1, sh1, _, _, _, _) =
            compute_preview_src_dst_rects(1920, 1080, 456, 286, 1.0);
        assert_eq!((sx1, sy1, sw1, sh1), (0, 0, 1920, 1080));
        let (sx2, sy2, sw2, sh2, _, _, dw2, dh2) =
            compute_preview_src_dst_rects(1920, 1080, 456, 286, 2.0);
        assert!(sw2 < 1920 && sh2 < 1080, "zoom 2x must crop source rect: ({sw2}x{sh2})");
        assert!(sx2 > 0 && sy2 > 0);
        assert!(dw2 <= 456 && dh2 <= 286);
        assert_eq!(resolve_ui_font_family(""), "Microsoft YaHei UI");
    }

    #[test]
    fn ocr_translation_table_formula_and_document_wiring() {
        let cfg = AppConfig::default();
        let frame = gradient_test_frame(200, 100);

        // 1. OCR window state: Ctrl+L layout cycling + punctuation
        let ocr = OcrResult {
            language_tag: "zh-Hans".into(),
            image_width: 200,
            image_height: 100,
            blocks: vec![OcrBlock {
                bounds: RectF::new(0.0, 0.0, 180.0, 60.0),
                lines: vec![
                    OcrLine {
                        text: "Hello world".into(),
                        bounds: RectF::new(0.0, 0.0, 120.0, 20.0),
                        words: Vec::new(),
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "next line，ok".into(),
                        bounds: RectF::new(0.0, 22.0, 120.0, 20.0),
                        words: Vec::new(),
                        is_vertical: false,
                    },
                ],
            }],
        };
        let mut ocr_state = OcrWindowState::new(ocr, &cfg);
        assert_eq!(ocr_state.layout, OcrLayoutMode::SmartParagraph);
        ocr_state.cycle_layout();
        assert_eq!(ocr_state.layout, OcrLayoutMode::MergeLines);
        ocr_state.cycle_layout();
        assert_eq!(ocr_state.layout, OcrLayoutMode::PreserveLines);
        assert!(ocr_state.text.contains('\n'));
        ocr_state.punctuation = PunctuationMode::HalfWidthAscii;
        ocr_state.reformat();
        assert!(ocr_state.text.contains("next line,ok"));

        // 2. Translation overlay + fallback language
        let tr = TranslationResult {
            detected_source_lang: "en".into(),
            effective_target_lang: "zh-Hans".into(),
            source_text: "Hello".into(),
            translated_text: "你好".into(),
            regions: vec![TranslationRegion {
                bounds: RectF::new(10.0, 10.0, 90.0, 30.0),
                source_text: "Hello".into(),
                translated_text: "你好".into(),
            }],
        };
        let mut tr_state = TranslationWindowState::new(&frame, Some(&tr), &cfg);
        let overlay = tr_state.render_overlay(&frame);
        assert_eq!((overlay.width, overlay.height), (200, 100));
        tr_state.target_lang = "zh-Hans".into();
        tr_state.fallback_lang = "en".into();
        assert_eq!(tr_state.effective_target_for_source("你好世界"), "en");

        // 3. Table edit, merge/split, sort, undo/redo + XLSX & CSV export
        let mut tbl = TableDocument::new(3, 2);
        tbl.set_cell_text(0, 0, "Name");
        tbl.set_cell_text(0, 1, "Score");
        tbl.set_cell_text(1, 0, "Bob");
        tbl.set_cell_text(1, 1, "80");
        tbl.set_cell_text(2, 0, "Alice");
        tbl.set_cell_text(2, 1, "95");
        let mut tbl_state = TableWindowState::new(tbl);
        assert!(tbl_state.table.sort_by_column(0, true));
        assert_eq!(tbl_state.table.rows[0][0].text, "Name"); // header protected!
        assert_eq!(tbl_state.table.rows[1][0].text, "Alice");
        tbl_state.insert_col(2);
        assert_eq!(tbl_state.table.col_count(), 3);
        assert!(tbl_state.delete_col(2));
        let xlsx = tbl_state.export_xlsx().unwrap();
        assert_eq!(&xlsx[0..2], b"PK"); // valid OOXML ZIP
        assert!(tbl_state.export_csv().contains("Alice,95"));

        // 4. Formula 7 delimiters + 7 copy formats + DOCX/SVG/PNG export
        let f_state = FormulaWindowState::new(vec![FormulaItem {
            id: 1,
            latex: r"\frac{a}{b} + \sqrt{x}".into(),
            bounds: RectF::default(),
            confidence: 0.99,
        }]);
        assert!(f_state.convert_current(FormulaCopyFormat::LaTeX).starts_with("$$"));
        assert!(f_state.convert_current(FormulaCopyFormat::MathMl).contains("<math"));
        assert!(f_state.convert_current(FormulaCopyFormat::Typst).contains("sqrt"));
        assert!(f_state.convert_current(FormulaCopyFormat::WordEditableEquation).contains("oMath"));
        assert!(f_state.export_svg_string().contains("<svg"));
        let f_docx = f_state.export_docx_bytes().unwrap();
        assert_eq!(&f_docx[0..2], b"PK");
        let f_png = f_state.export_png_bytes(&frame).unwrap();
        assert_eq!(&f_png[0..4], b"\x89PNG");

        // 5. Document Markdown edit + DOCX / PDF / LaTeX export
        let mut d_state = DocumentWindowState::new(StructuredDocument::default());
        d_state.apply_markdown_edit("# Title\n\nHello paragraph.\n\n- Item A\n- Item B");
        assert_eq!(d_state.doc.blocks.len(), 3);
        assert_eq!(&d_state.export_docx_bytes().unwrap()[0..2], b"PK");
        assert!(d_state.export_pdf_bytes(&frame).unwrap().starts_with(b"%PDF-"));
        assert!(d_state.export_latex().contains(r"\section{Title}"));
    }

    #[test]
    fn custom_capture_presets_stitch_canvas_and_recording_playback_export() {
        let cfg = AppConfig::default();

        // 1. Custom capture dialog state: presets, aspect lock, swap, delay, reuse last
        let last = PhysicalRect::new(100, 200, 800, 600);
        let mut cap = CustomCaptureState::new(&cfg, Some(last));
        assert!(cap.presets.len() >= 5);
        assert!(cap.apply_preset(0)); // 小红书笔记 1080x1440
        assert_eq!((cap.width, cap.height), (1080, 1440));
        cap.swap_dimensions();
        assert_eq!((cap.width, cap.height), (1440, 1080));
        let added = cap.add_current_as_preset();
        assert!(added.title.contains("自定义预设"));
        cap.delay_secs = CUSTOM_CAPTURE_DELAY_PRESETS[3]; // 3s
        cap.reuse_last_region = true;
        let spec = cap.to_spec();
        assert_eq!(spec.pos, Some(PhysicalPoint::new(100, 200)));
        assert_eq!((spec.width, spec.height), (800, 600));
        assert!((spec.delay_secs - 3.0).abs() < 1e-5);

        // 2. Stitch window state rendering via `render_canvas::render_stitch_canvas` + auto_arrange_grid
        let f1 = RgbaFrame::new_solid(60, 40, RgbaColor::rgb(200, 40, 40));
        let f2 = RgbaFrame::new_solid(80, 50, RgbaColor::rgb(40, 80, 200));
        let mut st = StitchWindowState::new(Vec::new());
        st.add_frame(f1, None);
        st.add_frame(f2, None);
        st.config.uniform_gap = 10;
        st.set_uniform_margin(5);
        st.config.background = StitchBackground::White;
        let stitched = st.rebuild_preview().unwrap();
        assert_eq!(stitched.width, 80 + 10);
        assert_eq!(stitched.height, 40 + 10 + 50 + 10);
        st.auto_arrange_grid();
        assert_eq!(st.config.layout, StitchLayoutMode::Free);
        assert!(st.preview.is_some());

        // 3. Recording playback state + spatial crop + real RecordedClip::export (Animated WebP)
        let tmp_dir = std::env::temp_dir().join(format!(
            "swiftpin_pb_test_{}",
            Uuid::new_v4().simple()
        ));
        let rec_cfg = RecordingSessionConfig {
            mode: RecordingMode::Normal,
            region: PhysicalRect::new(0, 0, 64, 48),
            fps: FpsPreset::Fps16,
            delay_secs: 0,
            audio: AudioMixConfig {
                record_system_audio: false,
                record_microphone: false,
                ..Default::default()
            },
            record_mouse_events: false,
            record_key_events: false,
            webcams: Vec::new(),
            use_hardware_encoder: false,
            quick_quality: RecordingQuality::Standard,
        };
        let mut session = RecordingSession::start(rec_cfg, tmp_dir.clone()).unwrap();
        let bgra1 = RgbaFrame::new_solid(64, 48, RgbaColor::rgb(255, 0, 0)).to_bgra();
        let bgra2 = RgbaFrame::new_solid(64, 48, RgbaColor::rgb(0, 255, 0)).to_bgra();
        session.push_video_frame(bgra1.clone(), 0).unwrap();
        session.push_video_frame(bgra2, 100).unwrap();
        session.push_video_frame(bgra1, 200).unwrap();
        let clip = session.stop_to_playback().unwrap();

        let mut pb = PlaybackWindowState::from_clip(&clip);
        let mut config = AppConfig::default();
        let recorder = &mut config.screenshot.recorder;
        recorder.smooth_mouse_trajectory = false;
        recorder.simplify_mouse_animation = false;
        recorder.key_history_count = 8;
        recorder.key_display_secs = 4;
        recorder.key_merge_max_chars = 12;
        pb.apply_preferences(&config, Some(RecordingFormat::Gif));
        assert_eq!(pb.format, RecordingFormat::Gif);
        assert!(!pb.mouse_overlay.smooth_trajectory);
        assert!(!pb.mouse_overlay.simplify_rapid_clicks);
        assert_eq!(pb.key_overlay.max_history_items, 8);
        assert_eq!(pb.key_overlay.display_duration_secs, 4);
        assert_eq!(pb.key_overlay.max_merged_chars, 12);
        pb.step_frame(1);
        assert_eq!(pb.current_frame, 1);
        pb.speed = PlaybackSpeed::new(1.5);
        pb.set_trim(0, 200);
        pb.apply_crop_inputs("4", "4", "48", "32");
        assert_eq!(pb.crop, Some(PhysicalRect::new(4, 4, 48, 32)));
        pb.apply_crop_inputs("", "", "", "");
        assert_eq!(pb.crop, None);
        pb.format = RecordingFormat::Webp;
        pb.progress_overlay.kind = ProgressOverlayKind::ProgressBar;

        let out_webp = tmp_dir.join("out.webp");
        pb.export_clip(&clip, &out_webp).unwrap();
        let webp_bytes = std::fs::read(&out_webp).unwrap();
        assert_eq!(&webp_bytes[0..4], b"RIFF");
        assert_eq!(&webp_bytes[8..12], b"WEBP");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn p0_p1_feature_window_overhaul_verification() {
        use core_types::ocr::{OcrError, OcrWord};

        struct StubTranslateBackend;
        impl TranslateBackend for StubTranslateBackend {
            fn name(&self) -> &'static str {
                "stub-test"
            }

            fn translate_text(
                &self,
                req: &TranslationRequest,
            ) -> Result<TranslationResult, OcrError> {
                let src = req.source_text.clone().unwrap_or_default();
                Ok(TranslationResult {
                    detected_source_lang: "en".into(),
                    effective_target_lang: req.target_lang.clone(),
                    translated_text: format!("译:{src}"),
                    source_text: src,
                    regions: Vec::new(),
                })
            }

            fn translate_image(
                &self,
                _frame: &RgbaFrame,
                req: &TranslationRequest,
            ) -> Result<TranslationResult, OcrError> {
                self.translate_text(req)
            }
        }

        let cfg = AppConfig::default();
        let src_frame = gradient_test_frame(240, 140);

        // P1-13: OCR clickable word hit-test & UTF-16 span matching
        let ocr = OcrResult {
            language_tag: "zh-Hans".into(),
            image_width: 240,
            image_height: 140,
            blocks: vec![OcrBlock {
                bounds: RectF::new(10.0, 10.0, 200.0, 40.0),
                lines: vec![OcrLine {
                    text: "你好 SwiftPin".into(),
                    bounds: RectF::new(10.0, 10.0, 200.0, 24.0),
                    words: vec![
                        OcrWord {
                            text: "你好".into(),
                            bounds: RectF::new(10.0, 10.0, 60.0, 24.0),
                            confidence: 0.99,
                        },
                        OcrWord {
                            text: "SwiftPin".into(),
                            bounds: RectF::new(80.0, 10.0, 110.0, 24.0),
                            confidence: 0.99,
                        },
                    ],
                    is_vertical: false,
                }],
            }],
        };
        let mut ocr_state = OcrWindowState::new(ocr, &cfg);
        let hit = ocr_state.hit_test_image_point(100.0, 20.0).expect("should hit SwiftPin");
        assert_eq!(hit.1, "SwiftPin");
        assert!(ocr_state.selected_box_idx.is_some());
        let span = OcrWindowState::find_utf16_span(&ocr_state.text, &hit.1).expect("span found");
        assert_eq!(span.1 - span.0, "SwiftPin".encode_utf16().count());

        // P0-19: Translation ImageToImage re-translation updates rendered_overlay in place
        let initial_tr = TranslationResult {
            detected_source_lang: "en".into(),
            effective_target_lang: "zh-Hans".into(),
            source_text: "Old".into(),
            translated_text: "旧".into(),
            regions: vec![TranslationRegion {
                bounds: RectF::new(20.0, 20.0, 120.0, 40.0),
                source_text: "Old".into(),
                translated_text: "旧".into(),
            }],
        };
        let mut tr_state = TranslationWindowState::new(&src_frame, Some(&initial_tr), &cfg);
        tr_state.mode = TranslationMode::ImageToImage;
        let res = tr_state
            .retranslate_for_mode(&src_frame, "Updated Text", &StubTranslateBackend)
            .expect("image-to-image retranslate succeeds");
        assert_eq!(res.translated_text, "译:Updated Text");
        assert!(tr_state.rendered_overlay.is_some());
        let ov = tr_state.rendered_overlay.as_ref().unwrap();
        assert_eq!((ov.width, ov.height), (src_frame.width, src_frame.height));
        assert_ne!(ov.data, src_frame.data, "overlay bitmap should repaint over source frame");

        // P0-20: Formula renders graphical bitmap and exports formula PNG (not source screenshot!)
        let mut f_state = FormulaWindowState::new(vec![FormulaItem {
            id: 1,
            latex: r"\frac{a+b}{c} = \sqrt{x^2 + y^2}".into(),
            bounds: RectF::default(),
            confidence: 0.98,
        }]);
        assert!(f_state.rendered_bitmap.width > 16 && f_state.rendered_bitmap.height > 16);
        let expected_export = f_state.render_export_bitmap();
        let formula_png = f_state.export_png_bytes(&src_frame).expect("formula PNG");
        let decoded_formula = decode_image_bytes_to_rgba(&formula_png).expect("decode formula PNG");
        assert_eq!(
            (decoded_formula.width, decoded_formula.height),
            (expected_export.width, expected_export.height),
            "exported PNG must be the rendered formula bitmap, not the raw 240x140 source frame"
        );
        let prev_w = f_state.rendered_bitmap.width;
        f_state.set_current_latex(r"\sum_{i=1}^{n} i^2 = \frac{n(n+1)(2n+1)}{6}".into());
        assert_ne!(f_state.rendered_bitmap.width, prev_w);

        // P0-21: Document preview pagination + multi-page PDF from edited Markdown (not source frame!)
        let mut d_state = DocumentWindowState::new(StructuredDocument::default());
        let mut long_md = String::from("# 第一章 概述\n\n");
        for i in 0..45 {
            long_md.push_str(&format!(
                "第 {} 段：SwiftPin 文档识别支持所见即所得排版预览与真实多页 PDF 导出测试内容。\n\n",
                i + 1
            ));
        }
        d_state.apply_markdown_edit(&long_md);
        d_state.rebuild_preview_pages();
        assert!(
            d_state.preview_pages.len() >= 2,
            "long document should paginate into >= 2 pages, got {}",
            d_state.preview_pages.len()
        );
        let pdf_bytes = d_state.export_pdf_bytes(&src_frame).expect("multi-page PDF");
        let pdf_str = String::from_utf8_lossy(&pdf_bytes);
        assert!(pdf_str.starts_with("%PDF-1.4"));
        assert!(pdf_str.contains("/Count "), "PDF should embed rendered document pages");

        // P1-15: Modern Save visual compressed_preview decoded from live JPEG bytes
        let tpl = TemplateContext::default();
        let mut save_state = ModernSaveState::new(&src_frame, &cfg, &tpl);
        save_state.set_format(ExportFormat::Jpg);
        save_state.set_quality(35);
        save_state.options.resize = ExportResize::Pixels { width: 120, height: 70 };
        let _ = save_state.refresh_size_preview(&src_frame, None).unwrap();
        let pv = save_state
            .compressed_preview
            .as_ref()
            .expect("compressed_preview should decode live JPEG bytes");
        assert_eq!((pv.width, pv.height), (120, 70));

        // P0-23: Stitch Free-mode hit-test, z-order raise, snap guides, and scale
        let f1 = RgbaFrame::new_solid(100, 60, RgbaColor::rgb(220, 60, 60));
        let f2 = RgbaFrame::new_solid(100, 60, RgbaColor::rgb(60, 120, 220));
        let mut st = StitchWindowState::new(Vec::new());
        st.add_frame(f1, None);
        st.add_frame(f2, None);
        st.config.layout = StitchLayoutMode::Free;
        st.items[0].0.position = PointF::new(20.0, 20.0);
        st.items[1].0.position = PointF::new(200.0, 24.0);
        let _ = st.rebuild_preview().unwrap();
        let hit0 = st.hit_test_free_item(30.0, 30.0);
        assert_eq!(hit0, Some(0));
        st.select_and_raise(0);
        assert!(st.items[0].0.z_order > st.items[1].0.z_order);
        // Move item 0 near item 1's Y=24 edge (within 10px snap threshold) -> snaps to 24.0!
        st.move_free_item_with_snap(0, PointF::new(30.0, 21.0), 10.0);
        assert!((st.items[0].0.position.y - 24.0).abs() < 1e-3);
        assert!(!st.snap_guides.is_empty());
        st.scale_free_item(0, 1.25);
        assert!((st.items[0].0.scale - 1.25).abs() < 1e-3);

        // P1-07: Playback live O(1) composited preview & show_webcam_overlay option
        let tmp_dir = std::env::temp_dir().join(format!(
            "swiftpin_pb_p107_{}",
            Uuid::new_v4().simple()
        ));
        let rec_cfg = RecordingSessionConfig {
            mode: RecordingMode::Normal,
            region: PhysicalRect::new(0, 0, 80, 60),
            fps: FpsPreset::Fps16,
            delay_secs: 0,
            audio: AudioMixConfig {
                record_system_audio: false,
                record_microphone: false,
                ..Default::default()
            },
            record_mouse_events: false,
            record_key_events: false,
            webcams: Vec::new(),
            use_hardware_encoder: false,
            quick_quality: RecordingQuality::Standard,
        };
        let mut sess = RecordingSession::start(rec_cfg, tmp_dir.clone()).unwrap();
        let bgra = RgbaFrame::new_solid(80, 60, RgbaColor::rgb(40, 160, 80)).to_bgra();
        sess.push_video_frame(bgra.clone(), 0).unwrap();
        sess.push_video_frame(bgra, 100).unwrap();
        let clip = sess.stop_to_playback().unwrap();
        let mut pb = PlaybackWindowState::from_clip(&clip);
        pb.apply_crop_inputs("10", "10", "40", "30");
        pb.show_webcam_overlay = false;
        assert!(!pb.build_export_options().show_webcam_overlay);
        let composited = pb.read_current_composited(&clip).expect("composited frame");
        assert_eq!((composited.width, composited.height), (40, 30));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn liquid_glass_ocr_and_translate_windows_and_previews() {
        glass_windows::run_glass_unit_tests();

        let cfg = AppConfig::default();
        let tmp_dir = std::env::temp_dir().join(format!(
            "swiftpin_glass_preview_{}",
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let ocr_dark = tmp_dir.join("ocr_dark.png");
        let ocr_light = tmp_dir.join("ocr_light.png");
        let tr_dark = tmp_dir.join("translate_dark.png");
        let tr_light = tmp_dir.join("translate_light.png");
        let upd_dark = tmp_dir.join("update_dark.png");
        let upd_light = tmp_dir.join("update_light.png");

        render_ocr_preview_png(&cfg, &ocr_dark, Some(true)).expect("render OCR dark preview");
        render_ocr_preview_png(&cfg, &ocr_light, Some(false)).expect("render OCR light preview");
        render_translate_preview_png(&cfg, &tr_dark, Some(true)).expect("render Translate dark preview");
        render_translate_preview_png(&cfg, &tr_light, Some(false)).expect("render Translate light preview");
        render_update_preview_png(&cfg, &upd_dark, Some(true)).expect("render Update dark preview");
        render_update_preview_png(&cfg, &upd_light, Some(false)).expect("render Update light preview");

        if let Ok(dump_dir) = std::env::var("SWIFTPIN_DUMP_UPDATE_PREVIEW_DIR") {
            let dump_path = PathBuf::from(dump_dir);
            let _ = std::fs::create_dir_all(&dump_path);
            let _ = std::fs::copy(&upd_dark, dump_path.join("update-dark.png"));
            let _ = std::fs::copy(&upd_light, dump_path.join("update-light.png"));
        }

        for p in [&ocr_dark, &ocr_light, &tr_dark, &tr_light, &upd_dark, &upd_light] {
            let bytes = std::fs::read(p).unwrap();
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "valid PNG signature: {:?}", p);
            assert!(
                bytes.len() > 20_000,
                "150% HiDPI glass preview should be rich (>20KB), got {} B for {:?}",
                bytes.len(),
                p
            );
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn stitch_free_drag_fast_path_skips_cpu_restitch_and_commits_on_release() {
        let f1 = RgbaFrame::new_solid(120, 80, RgbaColor::rgb(220, 60, 60));
        let f2 = RgbaFrame::new_solid(120, 80, RgbaColor::rgb(60, 120, 220));
        let mut st = StitchWindowState::new(Vec::new());
        st.add_frame(f1, None);
        st.add_frame(f2, None);
        st.config.layout = StitchLayoutMode::Free;
        st.items[0].0.position = PointF::new(20.0, 20.0);
        st.items[1].0.position = PointF::new(220.0, 24.0);
        let _ = st.rebuild_preview().unwrap();

        let origin = st.free_canvas_origin();
        let rev_before = st.preview_rev;

        // 50 fast-path mouse-move drag steps -> ZERO CPU render_stitch_canvas rebuilds!
        for step in 0..50 {
            let x = 20.0 + step as f32 * 1.5;
            let y = 18.0 + (step as f32 * 0.12);
            st.move_free_item_with_snap_fast(0, PointF::new(x, y), 10.0, origin);
        }
        assert_eq!(
            st.preview_rev, rev_before,
            "Active Free-mode drag MUST NOT invoke CPU render_stitch_canvas on every move!"
        );
        // Snapped cleanly to item 1's Y = 24.0 edge with active snap guide!
        assert!((st.items[0].0.position.y - 24.0).abs() < 1e-3);
        assert!(!st.snap_guides.is_empty());

        // Single commit rebuild on mouse release:
        let _ = st.rebuild_preview().unwrap();
        assert_eq!(st.preview_rev, rev_before + 1);
    }
}
