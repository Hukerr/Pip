//! 懒加载原生 Win32 功能与 `[Pro 免费解锁]` 工具窗口（`SwiftPin 瞬贴`）。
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

use crate::clipboard::{
    decode_image_bytes_to_rgba, decode_image_file_to_rgba, write_image_to_clipboard,
};
use crate::settings_ui::translation_lang_label_zh;
use crate::ui_contract::{
    CustomCaptureDialogResult, CustomCaptureSpec, FeatureWindowError, ModernSaveChoice,
    OcrWindowOutcome, PlaybackExportOutcome, StitchCaptureCallback, StitchWindowOutcome,
    TranslationWindowOutcome,
};
use core_types::command::{ExportFormat, ExportOptions, ExportResize, ShotAction};
use core_types::config::{ClipboardImageFileMode, CustomCapturePreset, DialogStyle, ThemeMode};
use core_types::ocr::{
    DocumentBlock, FormulaCopyFormat, FormulaItem, LatexDelimiter, OcrBackend, OcrLayoutMode,
    OcrResult, PunctuationMode, SUPPORTED_TRANSLATION_LANGUAGES, StructuredDocument, TableAlign,
    TableBorderMode, TableCell, TableDocument, TranslateBackend, TranslationMode,
    TranslationRegion, TranslationRequest, TranslationResult, VerticalOrder,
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
    AnnotationScene, AppConfig, PhysicalPoint, PhysicalRect, PointF, RectF, RgbaColor, RgbaFrame,
};
use ocr_barcode::{
    ConfigurableTranslateBackend, WinRtOcrEngine, WinRtTtsBackend,
    convert_latex_formula_with_options, detect_language, export_document_docx_bytes,
    export_formula_docx_bytes, export_table_xlsx_bytes, render_translated_image_overlay,
    resolve_effective_target_lang,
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
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    COLORREF, GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, COLOR_WINDOW, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CALCRECT, DT_LEFT, DT_TOP, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FF_DONTCARE, FW_BOLD, FW_NORMAL, FillRect, GetDC, GetDIBits, GetStockObject, HALFTONE, HBRUSH,
    HDC, HFONT, HGDIOBJ, HOLLOW_BRUSH, InvalidateRect, LineTo, MoveToEx, OUT_DEFAULT_PRECIS,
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
    NM_DBLCLK, NMHDR, NMITEMACTIVATE, TBM_SETPOS, TBM_SETRANGE, TBS_AUTOTICKS, TBS_HORZ,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_END,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CB_ADDSTRING,
    CB_DELETESTRING, CB_GETCURSEL, CB_SETCURSEL, CBN_SELCHANGE, CBS_DROPDOWNLIST, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW,
    EN_CHANGE, EN_KILLFOCUS, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY,
    GetClassNameW, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW,
    GWLP_USERDATA, HMENU, IDC_ARROW, IsWindow, KillTimer, LB_ADDSTRING, LB_GETCURSEL,
    LB_RESETCONTENT, LB_SETCURSEL, LBN_SELCHANGE, LBS_NOTIFY, LoadCursorW, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WDA_EXCLUDEFROMCAPTURE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DROPFILES,
    WM_HSCROLL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NOTIFY,
    WM_PAINT, WM_SETFONT, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_CLIENTEDGE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_HSCROLL, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const WM_APP_TTS_DONE: u32 = WM_APP + 21;

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_SCROLLCARET: u32 = 0x00B7;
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

/// Lazily opens the native Win32 OCR Result Window and destroys all HWNDs/GDI handles on close.
pub fn open_ocr_window(
    frame: &RgbaFrame,
    ocr: &OcrResult,
    config: &AppConfig,
) -> Result<OcrWindowOutcome, FeatureWindowError> {
    let mut state = OcrWindowState::new(ocr.clone(), config);
    let dark = config.appearance.theme_mode == ThemeMode::Dark;

    struct OcrHost<'a> {
        frame: &'a RgbaFrame,
        state: &'a mut OcrWindowState,
        tts_busy: Arc<AtomicBool>,
        edit_hwnd: HWND,
        lang_cb: HWND,
        layout_cb: HWND,
        punct_cb: HWND,
        vert_cb: HWND,
        rm_space_chk: HWND,
        copy_close_chk: HWND,
        copy_sel_close_chk: HWND,
        copy_on_close_chk: HWND,
        status_hwnd: HWND,
    }

    let mut host = OcrHost {
        frame,
        state: &mut state,
        tts_busy: Arc::new(AtomicBool::new(false)),
        edit_hwnd: HWND::default(),
        lang_cb: HWND::default(),
        layout_cb: HWND::default(),
        punct_cb: HWND::default(),
        vert_cb: HWND::default(),
        rm_space_chk: HWND::default(),
        copy_close_chk: HWND::default(),
        copy_sel_close_chk: HWND::default(),
        copy_on_close_chk: HWND::default(),
        status_hwnd: HWND::default(),
    };

    run_modal_window(
        "SwiftPin_OcrWindow_v1",
        "SwiftPin 瞬贴 — 文字识别 (OCR)",
        1020,
        660,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            let lang_labels: Vec<&str> = OCR_WINDOW_LANGUAGES.iter().map(|(_, l)| *l).collect();
            let lang_idx = OCR_WINDOW_LANGUAGES
                .iter()
                .position(|(code, _)| code.eq_ignore_ascii_case(&h.state.language_tag))
                .unwrap_or(0);
            h.lang_cb = ui.combo(hwnd, 12, 12, 132, 112, &lang_labels, lang_idx);
            h.layout_cb = ui.combo(
                hwnd,
                150,
                12,
                104,
                101,
                &["智能分段", "合并换行", "保留换行"],
                match h.state.layout {
                    OcrLayoutMode::SmartParagraph => 0,
                    OcrLayoutMode::MergeLines => 1,
                    OcrLayoutMode::PreserveLines => 2,
                },
            );
            h.punct_cb = ui.combo(
                hwnd,
                260,
                12,
                136,
                102,
                &["标点：保持原样", "标点：英文半角", "标点：中文全角"],
                match h.state.punctuation {
                    PunctuationMode::KeepOriginal => 0,
                    PunctuationMode::HalfWidthAscii => 1,
                    PunctuationMode::FullWidthCjk => 2,
                },
            );
            h.vert_cb = ui.combo(
                hwnd,
                402,
                12,
                128,
                103,
                &["竖排：从右到左", "竖排：从左到右"],
                usize::from(h.state.vertical_order == VerticalOrder::LeftToRight),
            );
            h.rm_space_chk = ui.checkbox(hwnd, 538, 14, 82, 104, "去空格", h.state.remove_spaces);
            let _ = ui.button(hwnd, 626, 10, 96, 26, 105, "朗读 (TTS)", false);
            let _ = ui.button(hwnd, 728, 10, 120, 26, 106, "导出语音 (WAV)", false);
            let _ = ui.button(hwnd, 854, 10, 138, 26, 107, "显示 / 隐藏原图", false);

            h.edit_hwnd = ui.multiline_edit(hwnd, 492, 48, 500, 484, 108, &h.state.text, false, false);
            h.copy_close_chk = ui.checkbox(hwnd, 12, 542, 132, 109, "复制全文后关闭", h.state.copy_all_closes);
            h.copy_sel_close_chk = ui.checkbox(hwnd, 150, 542, 132, 113, "复制选中后关闭", h.state.copy_selected_closes);
            h.copy_on_close_chk = ui.checkbox(hwnd, 288, 542, 132, 114, "关闭窗口时复制", h.state.copy_on_close);
            h.status_hwnd = ui.static_lbl(
                hwnd,
                12,
                574,
                540,
                24,
                "点击左侧原图文字可高亮并同步选中右侧文本；按 Ctrl+L 切换段落布局。",
                false,
            );
            let _ = ui.button(hwnd, 566, 566, 118, 32, 115, "复制选中", false);
            let _ = ui.button(hwnd, 692, 566, 144, 32, 110, "复制全文", true);
            let _ = ui.button(hwnd, 844, 566, 148, 32, 111, "关闭", false);
        },
        |hwnd, dpi, msg, wparam, lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if h.state.show_original_image {
                        let rect = scaled_rect(12, 48, 480, 532, dpi);
                        paint_rgba_preview(hdc, h.frame, rect, 1.0);
                        // Paint clickable OCR word outlines + bright blue selected highlight box!
                        let avail_w = (rect.right - rect.left).max(1);
                        let avail_h = (rect.bottom - rect.top).max(1);
                        let (src_x, src_y, src_w, src_h, dx_rel, dy_rel, dst_w, dst_h) =
                            compute_preview_src_dst_rects(h.frame.width, h.frame.height, avail_w, avail_h, 1.0);
                        let sx = dst_w as f32 / (src_w.max(1) as f32);
                        let sy = dst_h as f32 / (src_h.max(1) as f32);
                        let base_x = rect.left + dx_rel;
                        let base_y = rect.top + dy_rel;
                        let old_brush = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
                        let subtle_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00B8A070));
                        let active_pen = CreatePen(PS_SOLID, 2, COLORREF(0x00F78504)); // RGB(4, 133, 247)
                        for (idx, box_item) in h.state.highlight_boxes.iter().enumerate() {
                            let is_sel = h.state.selected_box_idx == Some(idx);
                            let old_p = SelectObject(
                                hdc,
                                HGDIOBJ(if is_sel { active_pen.0 } else { subtle_pen.0 }),
                            );
                            let x1 = base_x + ((box_item.bounds.x - src_x as f32) * sx).round() as i32;
                            let y1 = base_y + ((box_item.bounds.y - src_y as f32) * sy).round() as i32;
                            let x2 = base_x + ((box_item.bounds.right() - src_x as f32) * sx).round() as i32;
                            let y2 = base_y + ((box_item.bounds.bottom() - src_y as f32) * sy).round() as i32;
                            let _ = Rectangle(hdc, x1, y1, x2.max(x1 + 2), y2.max(y1 + 2));
                            let _ = SelectObject(hdc, old_p);
                        }
                        let _ = SelectObject(hdc, old_brush);
                        let _ = DeleteObject(HGDIOBJ(subtle_pen.0));
                        let _ = DeleteObject(HGDIOBJ(active_pen.0));
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                if h.state.show_original_image {
                    let cx = (lparam.0 & 0xFFFF) as i16 as i32;
                    let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let rect = scaled_rect(12, 48, 480, 532, dpi);
                    if let Some((img_x, img_y)) =
                        client_to_preview_image_pt(cx, cy, rect, h.frame.width, h.frame.height, 1.0)
                        && let Some((_, word_txt)) = h.state.hit_test_image_point(img_x, img_y)
                    {
                        let cur_edit = get_text(h.edit_hwnd);
                        if let Some((start, end)) = OcrWindowState::find_utf16_span(&cur_edit, &word_txt) {
                            unsafe {
                                let _ = SetFocus(Some(h.edit_hwnd));
                                SendMessageW(
                                    h.edit_hwnd,
                                    EM_SETSEL,
                                    Some(WPARAM(start)),
                                    Some(LPARAM(end as isize)),
                                );
                                SendMessageW(h.edit_hwnd, EM_SCROLLCARET, None, None);
                            }
                        }
                        set_text(h.status_hwnd, &format!("已定位并选中文本：「{word_txt}」"));
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), Some(&rect), false);
                        }
                        return Some(LRESULT(0));
                    }
                }
                None
            }
            WM_APP_TTS_DONE => {
                let ok = wparam.0 != 0;
                set_text(
                    h.status_hwnd,
                    if ok {
                        "语音朗读完成。"
                    } else {
                        "语音朗读失败（未找到可用本地语音包）。"
                    },
                );
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                let ctrl_down = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
                if ctrl_down && wparam.0 == ('L' as usize) {
                    h.state.cycle_layout();
                    set_text(h.edit_hwnd, &h.state.text);
                    let idx = match h.state.layout {
                        OcrLayoutMode::SmartParagraph => 0,
                        OcrLayoutMode::MergeLines => 1,
                        OcrLayoutMode::PreserveLines => 2,
                    };
                    unsafe {
                        SendMessageW(h.layout_cb, CB_SETCURSEL, Some(WPARAM(idx)), Some(LPARAM(0)));
                    }
                    let mode_zh = match h.state.layout {
                        OcrLayoutMode::SmartParagraph => "智能分段",
                        OcrLayoutMode::MergeLines => "合并换行",
                        OcrLayoutMode::PreserveLines => "保留换行",
                    };
                    set_text(h.status_hwnd, &format!("已切换段落布局：{mode_zh} (Ctrl+L)"));
                    return Some(LRESULT(0));
                }
                None
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match (id, notify) {
                    (112, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.lang_cb, CB_GETCURSEL, None, None).0 } as usize;
                        if let Some((code, label)) = OCR_WINDOW_LANGUAGES.get(sel) {
                            h.state.language_tag = (*code).to_string();
                            let lang_opt = (*code != "auto").then_some(*code);
                            match WinRtOcrEngine::new().recognize(h.frame, lang_opt) {
                                Ok(new_ocr) => {
                                    h.state.set_ocr_result(new_ocr);
                                    set_text(h.edit_hwnd, &h.state.text);
                                    set_text(h.status_hwnd, &format!("已使用「{label}」重新识别完成。"));
                                    unsafe {
                                        let _ = InvalidateRect(Some(hwnd), None, true);
                                    }
                                }
                                Err(e) => {
                                    set_text(h.status_hwnd, &format!("切换识别语言失败（系统可能未安装该语言包）：{e}"));
                                }
                            }
                        }
                    }
                    (101, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.layout_cb, CB_GETCURSEL, None, None).0 };
                        h.state.layout = match sel {
                            1 => OcrLayoutMode::MergeLines,
                            2 => OcrLayoutMode::PreserveLines,
                            _ => OcrLayoutMode::SmartParagraph,
                        };
                        h.state.reformat();
                        set_text(h.edit_hwnd, &h.state.text);
                    }
                    (102, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.punct_cb, CB_GETCURSEL, None, None).0 };
                        h.state.punctuation = match sel {
                            1 => PunctuationMode::HalfWidthAscii,
                            2 => PunctuationMode::FullWidthCjk,
                            _ => PunctuationMode::KeepOriginal,
                        };
                        h.state.reformat();
                        set_text(h.edit_hwnd, &h.state.text);
                    }
                    (103, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.vert_cb, CB_GETCURSEL, None, None).0 };
                        h.state.vertical_order = if sel == 1 {
                            VerticalOrder::LeftToRight
                        } else {
                            VerticalOrder::RightToLeft
                        };
                        h.state.reformat();
                        set_text(h.edit_hwnd, &h.state.text);
                    }
                    (104, BN_CLICKED) => {
                        h.state.remove_spaces = get_checked(h.rm_space_chk);
                        h.state.reformat();
                        set_text(h.edit_hwnd, &h.state.text);
                    }
                    (105, BN_CLICKED) => {
                        h.state.text = get_text(h.edit_hwnd);
                        if spawn_background_tts(
                            hwnd,
                            Arc::clone(&h.tts_busy),
                            h.state.text.clone(),
                            h.state.language_tag.clone(),
                        ) {
                            set_text(h.status_hwnd, "正在后台朗读语音（界面不阻塞，可继续操作）...");
                        } else {
                            set_text(h.status_hwnd, "当前正在朗读或文本为空。");
                        }
                    }
                    (106, BN_CLICKED) => {
                        h.state.text = get_text(h.edit_hwnd);
                        if let Some(path) =
                            browse_save_file(hwnd, "WAV 音频文件 (*.wav)\0*.wav\0\0", "wav", "ocr_speech.wav")
                        {
                            match h.state.save_tts_wav(&path, &h.state.language_tag.clone()) {
                                Ok(n) => set_text(h.status_hwnd, &format!("已导出语音文件（{n} 字节）。")),
                                Err(e) => set_text(h.status_hwnd, &format!("导出 WAV 失败：{e}")),
                            }
                        }
                    }
                    (107, BN_CLICKED) => {
                        h.state.show_original_image = !h.state.show_original_image;
                        let x = if h.state.show_original_image { 492 } else { 12 };
                        let w = if h.state.show_original_image { 500 } else { 980 };
                        unsafe {
                            let _ = SetWindowPos(
                                h.edit_hwnd,
                                None,
                                dip(x, dpi),
                                dip(48, dpi),
                                dip(w, dpi),
                                dip(484, dpi),
                                SWP_NOZORDER,
                            );
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        }
                    }
                    (109, BN_CLICKED) => {
                        h.state.copy_all_closes = get_checked(h.copy_close_chk);
                    }
                    (113, BN_CLICKED) => {
                        h.state.copy_selected_closes = get_checked(h.copy_sel_close_chk);
                    }
                    (114, BN_CLICKED) => {
                        h.state.copy_on_close = get_checked(h.copy_on_close_chk);
                    }
                    (115, BN_CLICKED) => {
                        let full = get_text(h.edit_hwnd);
                        let selected = get_selected_edit_text(h.edit_hwnd, &full);
                        if selected.is_empty() {
                            set_text(h.status_hwnd, "未选中任何文本，请先在左侧点击文字或在右侧拖选。");
                        } else {
                            copy_text_to_clipboard(hwnd, &selected);
                            h.state.outcome.copied_text = Some(selected);
                            if h.state.copy_selected_closes {
                                h.state.outcome.closed_after_copy = true;
                                unsafe {
                                    let _ = DestroyWindow(hwnd);
                                }
                            } else {
                                set_text(h.status_hwnd, "已复制选中文本到剪贴板。");
                            }
                        }
                    }
                    (110, BN_CLICKED) => {
                        let txt = get_text(h.edit_hwnd);
                        h.state.text = txt.clone();
                        copy_text_to_clipboard(hwnd, &txt);
                        h.state.outcome.copied_text = Some(txt);
                        if h.state.copy_all_closes {
                            h.state.outcome.closed_after_copy = true;
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                        } else {
                            set_text(h.status_hwnd, "已复制识别全文到剪贴板。");
                        }
                    }
                    (111, BN_CLICKED) => {
                        if h.state.copy_on_close {
                            let txt = get_text(h.edit_hwnd);
                            copy_text_to_clipboard(hwnd, &txt);
                            h.state.outcome.copied_text = Some(txt);
                        }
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

    Ok(state.outcome)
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

/// Lazily opens the AI Translation Window (`图片到文本` / `图片到图片` + `原图译图对照`).
pub fn open_translation_window(
    frame: &RgbaFrame,
    initial: Option<TranslationResult>,
    config: &AppConfig,
) -> Result<TranslationWindowOutcome, FeatureWindowError> {
    let mut state = TranslationWindowState::new(frame, initial.as_ref(), config);
    let dark = config.appearance.theme_mode == ThemeMode::Dark;
    let provider = config.system.translation.provider.clone();
    let proxy = config.system.proxy.clone();

    struct TrHost<'a> {
        frame: &'a RgbaFrame,
        state: &'a mut TranslationWindowState,
        provider: core_types::ocr::TranslationProviderConfig,
        proxy: core_types::config::ProxyConfig,
        tts_busy: Arc<AtomicBool>,
        mode_cb: HWND,
        lang_cb: HWND,
        fb_cb: HWND,
        sync_chk: HWND,
        src_edit: HWND,
        dst_edit: HWND,
        status_lbl: HWND,
    }

    fn run_tr_retranslate(hwnd: HWND, h: &mut TrHost<'_>) {
        let edited = get_text(h.src_edit);
        let backend = ConfigurableTranslateBackend::new(h.provider.clone()).with_proxy(h.proxy.clone());
        let mode_tag = if h.state.mode == TranslationMode::ImageToImage {
            "图片到图片"
        } else {
            "图片到文本"
        };
        match h.state.retranslate_for_mode(h.frame, &edited, &backend) {
            Ok(res) => {
                set_text(h.src_edit, &res.source_text);
                set_text(h.dst_edit, &res.translated_text);
                set_text(
                    h.status_lbl,
                    &format!(
                        "{mode_tag}翻译完成（{} → {}）",
                        res.detected_source_lang,
                        translation_lang_label_zh(&res.effective_target_lang)
                    ),
                );
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
            }
            Err(e) => set_text(h.status_lbl, &format!("翻译出错：{e}")),
        }
    }

    let mut host = TrHost {
        frame,
        state: &mut state,
        provider,
        proxy,
        tts_busy: Arc::new(AtomicBool::new(false)),
        mode_cb: HWND::default(),
        lang_cb: HWND::default(),
        fb_cb: HWND::default(),
        sync_chk: HWND::default(),
        src_edit: HWND::default(),
        dst_edit: HWND::default(),
        status_lbl: HWND::default(),
    };

    run_modal_window(
        "SwiftPin_TranslateWindow_v1",
        "SwiftPin 瞬贴 — AI 翻译",
        1000,
        660,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            let lang_labels: Vec<&str> = SUPPORTED_TRANSLATION_LANGUAGES
                .iter()
                .map(|(code, _)| translation_lang_label_zh(code))
                .collect();
            let target_idx = SUPPORTED_TRANSLATION_LANGUAGES
                .iter()
                .position(|(c, _)| *c == h.state.target_lang)
                .unwrap_or(0);
            let fb_idx = SUPPORTED_TRANSLATION_LANGUAGES
                .iter()
                .position(|(c, _)| *c == h.state.fallback_lang)
                .unwrap_or(3);

            h.mode_cb = ui.combo(
                hwnd,
                12,
                12,
                130,
                201,
                &["图片到文本", "图片到图片"],
                usize::from(h.state.mode == TranslationMode::ImageToImage),
            );
            let _ = ui.static_lbl(hwnd, 150, 16, 68, 20, "目标语言：", false);
            h.lang_cb = ui.combo(hwnd, 218, 12, 132, 202, &lang_labels, target_idx);
            let _ = ui.static_lbl(hwnd, 358, 16, 68, 20, "备用语言：", false);
            h.fb_cb = ui.combo(hwnd, 426, 12, 132, 203, &lang_labels, fb_idx);
            h.sync_chk = ui.checkbox(hwnd, 566, 14, 124, 204, "原图译图对照", h.state.side_by_side_sync_zoom);
            let _ = ui.button(hwnd, 696, 10, 68, 26, 205, "缩放 -", false);
            let _ = ui.button(hwnd, 770, 10, 68, 26, 206, "缩放 +", false);
            let _ = ui.button(hwnd, 846, 10, 126, 26, 207, "重新翻译", true);

            let _ = ui.static_lbl(hwnd, 12, 336, 220, 20, "识别原文（可修改后重新翻译）：", false);
            let _ = ui.static_lbl(hwnd, 498, 336, 220, 20, "翻译结果：", false);
            h.src_edit = ui.multiline_edit(hwnd, 12, 358, 474, 200, 208, &h.state.result.source_text, false, false);
            h.dst_edit = ui.multiline_edit(hwnd, 498, 358, 474, 200, 209, &h.state.result.translated_text, false, false);

            let src_lang = if h.state.result.detected_source_lang.is_empty() {
                "自动检测"
            } else {
                h.state.result.detected_source_lang.as_str()
            };
            let dst_lang = if h.state.result.effective_target_lang.is_empty() {
                translation_lang_label_zh(&h.state.target_lang)
            } else {
                translation_lang_label_zh(&h.state.result.effective_target_lang)
            };
            h.status_lbl = ui.static_lbl(
                hwnd,
                12,
                576,
                404,
                24,
                &format!("源语言：{src_lang} → 目标语言：{dst_lang} | 缩放：{:.0}%", h.state.zoom * 100.0),
                false,
            );
            let _ = ui.button(hwnd, 424, 572, 92, 30, 213, "复制原文", false);
            let _ = ui.button(hwnd, 522, 572, 92, 30, 214, "保存译图", false);
            let _ = ui.button(hwnd, 620, 572, 86, 30, 210, "朗读", false);
            let _ = ui.button(hwnd, 712, 572, 124, 30, 211, "复制译文", true);
            let _ = ui.button(hwnd, 844, 572, 128, 30, 212, "关闭", false);
        },
        |hwnd, dpi, msg, wparam, _lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if h.state.mode == TranslationMode::ImageToImage && h.state.side_by_side_sync_zoom {
                        paint_rgba_preview(hdc, h.frame, scaled_rect(12, 46, 486, 330, dpi), h.state.zoom);
                        let overlay = h.state.rendered_overlay.as_ref().unwrap_or(h.frame);
                        paint_rgba_preview(hdc, overlay, scaled_rect(498, 46, 972, 330, dpi), h.state.zoom);
                    } else if h.state.mode == TranslationMode::ImageToImage {
                        let overlay = h.state.rendered_overlay.as_ref().unwrap_or(h.frame);
                        paint_rgba_preview(hdc, overlay, scaled_rect(12, 46, 972, 330, dpi), h.state.zoom);
                    } else {
                        paint_rgba_preview(hdc, h.frame, scaled_rect(12, 46, 972, 330, dpi), h.state.zoom);
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                Some(LRESULT(0))
            }
            WM_APP_TTS_DONE => {
                let ok = wparam.0 != 0;
                set_text(h.status_lbl, if ok { "译文朗读完成。" } else { "译文朗读失败。" });
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match (id, notify) {
                    (201, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.mode_cb, CB_GETCURSEL, None, None).0 };
                        h.state.mode = if sel == 1 {
                            TranslationMode::ImageToImage
                        } else {
                            TranslationMode::ImageToText
                        };
                        if h.state.mode == TranslationMode::ImageToImage {
                            if h.state.result.regions.is_empty() {
                                run_tr_retranslate(hwnd, h);
                            } else {
                                let _ = h.state.render_overlay(h.frame);
                            }
                        }
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        }
                    }
                    (202, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.lang_cb, CB_GETCURSEL, None, None).0 } as usize;
                        if let Some((code, _)) = SUPPORTED_TRANSLATION_LANGUAGES.get(sel) {
                            h.state.target_lang = (*code).to_string();
                            run_tr_retranslate(hwnd, h);
                        }
                    }
                    (203, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.fb_cb, CB_GETCURSEL, None, None).0 } as usize;
                        if let Some((code, _)) = SUPPORTED_TRANSLATION_LANGUAGES.get(sel) {
                            h.state.fallback_lang = (*code).to_string();
                            run_tr_retranslate(hwnd, h);
                        }
                    }
                    (204, BN_CLICKED) => {
                        h.state.side_by_side_sync_zoom = get_checked(h.sync_chk);
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        }
                    }
                    (205, BN_CLICKED) => {
                        h.state.set_zoom(h.state.zoom - 0.25);
                        set_text(h.status_lbl, &format!("当前预览缩放：{:.0}%", h.state.zoom * 100.0));
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        }
                    }
                    (206, BN_CLICKED) => {
                        h.state.set_zoom(h.state.zoom + 0.25);
                        set_text(h.status_lbl, &format!("当前预览缩放：{:.0}%", h.state.zoom * 100.0));
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        }
                    }
                    (207, BN_CLICKED) => {
                        run_tr_retranslate(hwnd, h);
                    }
                    (213, BN_CLICKED) => {
                        let src = get_text(h.src_edit);
                        copy_text_to_clipboard(hwnd, &src);
                        set_text(h.status_lbl, "已复制原文到剪贴板。");
                    }
                    (214, BN_CLICKED) => {
                        let img = h
                            .state
                            .rendered_overlay
                            .clone()
                            .unwrap_or_else(|| h.state.render_overlay(h.frame));
                        if let Some(p) = browse_save_file(
                            hwnd,
                            "PNG 图片 (*.png)\0*.png\0\0",
                            "png",
                            "translated.png",
                        ) {
                            let opts = ExportOptions {
                                format: ExportFormat::Png,
                                ..Default::default()
                            };
                            match export_image_bytes(&img, None, &opts)
                                .map_err(FeatureWindowError::from)
                                .and_then(|b| write_file_checked(&p, &b))
                            {
                                Ok(()) => set_text(h.status_lbl, "已保存图片到图片翻译结果。"),
                                Err(e) => set_text(h.status_lbl, &format!("保存译图失败：{e}")),
                            }
                        }
                    }
                    (210, BN_CLICKED) => {
                        let txt = get_text(h.dst_edit);
                        if spawn_background_tts(
                            hwnd,
                            Arc::clone(&h.tts_busy),
                            txt,
                            h.state.target_lang.clone(),
                        ) {
                            set_text(h.status_lbl, "正在后台朗读译文...");
                        }
                    }
                    (211, BN_CLICKED) => {
                        let txt = get_text(h.dst_edit);
                        h.state.result.translated_text = txt.clone();
                        copy_text_to_clipboard(hwnd, &txt);
                        set_text(h.status_lbl, "已复制译文到剪贴板。");
                    }
                    (212, BN_CLICKED) => {
                        h.state.result.translated_text = get_text(h.dst_edit);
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

    Ok(TranslationWindowOutcome {
        translated_text: if state.result.translated_text.is_empty() {
            None
        } else {
            Some(state.result.translated_text)
        },
        translated_image: state.rendered_overlay,
    })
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
    let mut state = TableWindowState::new(initial_table);
    let dark = false;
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
            if *prev_cols != total_lv_cols {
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
                let col_w = dip((536 / target_cols as i32).clamp(76, 180), dpi);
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
        "SwiftPin 瞬贴 — 表格识别",
        1020,
        660,
        dark,
        "Microsoft YaHei UI",
        &mut host,
        |hwnd, ui, h| {
            let _ = ui.button(hwnd, 12, 10, 74, 26, 301, "插入行", false);
            let _ = ui.button(hwnd, 92, 10, 74, 26, 302, "删除行", false);
            let _ = ui.button(hwnd, 172, 10, 74, 26, 303, "插入列", false);
            let _ = ui.button(hwnd, 252, 10, 74, 26, 304, "删除列", false);
            let _ = ui.button(hwnd, 334, 10, 96, 26, 305, "合并单元格", false);
            let _ = ui.button(hwnd, 436, 10, 96, 26, 306, "拆分单元格", false);
            let _ = ui.button(hwnd, 540, 10, 82, 26, 307, "升序排序", false);
            let _ = ui.button(hwnd, 628, 10, 82, 26, 308, "降序排序", false);
            let _ = ui.button(hwnd, 718, 10, 62, 26, 309, "撤销", false);
            let _ = ui.button(hwnd, 786, 10, 62, 26, 310, "重做", false);
            h.header_chk = ui.checkbox(hwnd, 860, 12, 130, 311, "含标题行", h.state.table.first_row_is_header);

            h.border_cb = ui.combo(
                hwnd,
                396,
                44,
                168,
                312,
                &["边框：无边框", "边框：外边框", "边框：所有单元格"],
                match h.state.table.border_mode {
                    TableBorderMode::None => 0,
                    TableBorderMode::OuterOnly => 1,
                    TableBorderMode::AllCells => 2,
                },
            );
            h.align_cb = ui.combo(
                hwnd,
                572,
                44,
                148,
                313,
                &["对齐：自动", "对齐：左对齐", "对齐：居中", "对齐：右对齐"],
                0,
            );
            let _ = ui.static_lbl(hwnd, 730, 48, 264, 20, "提示：双击网格内任意单元格即可就地编辑", false);
            let init_txt = h
                .state
                .table
                .rows
                .first()
                .and_then(|r| r.first())
                .map(|c| c.text.as_str())
                .unwrap_or("");
            h.cell_edit = ui.edit(hwnd, 396, 78, 476, 24, 315, init_txt);
            let _ = ui.button(hwnd, 880, 77, 114, 26, 316, "更新单元格", true);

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
                    | WS_BORDER
                    | WS_TABSTOP
                    | WS_VSCROLL
                    | WS_HSCROLL
                    | WINDOW_STYLE(LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS),
                WS_EX_CLIENTEDGE,
                dip(396, ui.dpi),
                dip(110, ui.dpi),
                dip(598, ui.dpi),
                dip(444, ui.dpi),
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

            h.status_lbl = ui.static_lbl(
                hwnd,
                12,
                574,
                444,
                24,
                "单击选中单元格、双击直接编辑，支持增删行列、合并/拆分、排序与导出 XLSX / CSV。",
                false,
            );
            let _ = ui.button(hwnd, 466, 570, 124, 30, 318, "复制表格", false);
            let _ = ui.button(hwnd, 598, 570, 130, 30, 319, "导出 XLSX", true);
            let _ = ui.button(hwnd, 736, 570, 124, 30, 320, "导出 CSV", false);
            let _ = ui.button(hwnd, 868, 570, 126, 30, 321, "完成", false);
        },
        |hwnd, dpi, msg, wparam, lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    paint_rgba_preview(hdc, h.frame, scaled_rect(12, 48, 384, 554, dpi), 1.0);
                    let _ = EndPaint(hwnd, &ps);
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
                                        let ex = dip(396, dpi) + sub_rc.left + 2;
                                        let ey = dip(110, dpi) + sub_rc.top + 2;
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
    let mut state = FormulaWindowState::new(initial_formulas);
    let dark = false;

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
        "SwiftPin 瞬贴 — 公式识别",
        1000,
        660,
        dark,
        "Microsoft YaHei UI",
        &mut host,
        |hwnd, ui, h| {
            h.delim_cb = ui.combo(
                hwnd,
                12,
                12,
                156,
                401,
                &[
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
            h.fmt_cb = ui.combo(
                hwnd,
                174,
                12,
                176,
                402,
                &[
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
            h.strip_chk = ui.checkbox(hwnd, 358, 14, 120, 403, "去除多余空格", h.state.strip_extra_spaces);
            let _ = ui.button(hwnd, 484, 10, 108, 26, 404, "复制公式", true);
            let _ = ui.button(hwnd, 600, 10, 120, 26, 405, "导出 DOCX", false);
            let _ = ui.button(hwnd, 728, 10, 118, 26, 406, "导出 SVG", false);
            let _ = ui.button(hwnd, 854, 10, 118, 26, 407, "导出 PNG", false);

            let _ = ui.static_lbl(hwnd, 344, 46, 220, 20, "公式实时图形渲染预览：", true);
            // Graphical LaTeX render canvas sits at (344, 68, 730, 214) painted in WM_PAINT!
            let _ = ui.static_lbl(hwnd, 344, 222, 200, 20, "LaTeX 源码编辑：", false);
            h.latex_edit = ui.multiline_edit(hwnd, 344, 244, 386, 134, 408, h.state.current_latex(), false, true);
            let _ = ui.static_lbl(hwnd, 344, 386, 240, 20, "当前复制格式转换预览：", false);
            let preview = h.state.convert_current(h.state.copy_format);
            h.preview_edit = ui.multiline_edit(hwnd, 344, 408, 386, 144, 409, &preview, true, true);

            let _ = ui.static_lbl(hwnd, 742, 46, 180, 20, "公式列表：", false);
            h.list_lb = ui.listbox(hwnd, 742, 68, 230, 484, 410, true);
            unsafe {
                for (i, item) in h.state.formulas.iter().enumerate() {
                    let row = to_wide(&format!("公式 #{}: {}", i + 1, item.latex));
                    SendMessageW(h.list_lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(row.as_ptr() as isize)));
                }
                SendMessageW(h.list_lb, LB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));
            }

            h.status_lbl = ui.static_lbl(
                hwnd,
                12,
                572,
                770,
                24,
                "上方实时图形渲染 LaTeX 数学排版；选择「公式图像」可复制真位图，导出 PNG 输出渲染公式图。",
                false,
            );
            let _ = ui.button(hwnd, 824, 568, 148, 30, 411, "关闭", false);
        },
        |hwnd, dpi, msg, wparam, _lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    // Left pane: source capture image
                    paint_rgba_preview(hdc, h.frame, scaled_rect(12, 48, 332, 552, dpi), 1.0);
                    // Top-center pane: REAL graphical rendered LaTeX formula bitmap!
                    let f_rect = scaled_rect(344, 68, 730, 214, dpi);
                    paint_rgba_preview_on_bg(
                        hdc,
                        &h.state.rendered_bitmap,
                        f_rect,
                        1.0,
                        COLORREF(0x00FFFFFF),
                    );
                    let border_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00CCCCCC));
                    let old_p = SelectObject(hdc, HGDIOBJ(border_pen.0));
                    let old_b = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
                    let _ = Rectangle(hdc, f_rect.left, f_rect.top, f_rect.right, f_rect.bottom);
                    let _ = SelectObject(hdc, old_b);
                    let _ = SelectObject(hdc, old_p);
                    let _ = DeleteObject(HGDIOBJ(border_pen.0));
                    let _ = EndPaint(hwnd, &ps);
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
                        let f_rect = scaled_rect(344, 68, 730, 214, dpi);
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
                            let f_rect = scaled_rect(344, 68, 730, 214, dpi);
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
        self.markdown = md.to_string();
        let mut blocks = Vec::new();
        for chunk in md.split("\n\n") {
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
    let mut state = DocumentWindowState::new(initial_document);
    let dark = false;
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
        "SwiftPin 瞬贴 — 文档识别",
        1020,
        660,
        dark,
        "Microsoft YaHei UI",
        &mut host,
        |hwnd, ui, h| {
            h.toggle_btn = ui.button(hwnd, 12, 10, 162, 26, 501, "切换到排版预览", true);
            let _ = ui.button(hwnd, 180, 10, 118, 26, 502, "复制 Markdown", false);
            let _ = ui.button(hwnd, 304, 10, 138, 26, 503, "导出 Word (.docx)", false);
            let _ = ui.button(hwnd, 448, 10, 96, 26, 504, "导出 PDF", false);
            let _ = ui.button(hwnd, 550, 10, 106, 26, 505, "导出 LaTeX", false);
            let _ = ui.button(hwnd, 662, 10, 126, 26, 506, "导出 Markdown", false);
            h.prev_page_btn = ui.button(hwnd, 804, 10, 88, 26, 509, "上一页", false);
            h.next_page_btn = ui.button(hwnd, 898, 10, 92, 26, 510, "下一页", false);
            unsafe {
                let _ = ShowWindow(h.prev_page_btn, SW_HIDE);
                let _ = ShowWindow(h.next_page_btn, SW_HIDE);
            }

            h.md_edit = ui.multiline_edit(hwnd, 472, 46, 518, 510, 507, &h.state.markdown, false, true);
            h.status_lbl = ui.static_lbl(
                hwnd,
                12,
                574,
                786,
                24,
                "当前视图：Markdown 源码编辑。点击左上角可切换排版预览；导出 PDF 将直接排版输出当前编辑内容。",
                false,
            );
            let _ = ui.button(hwnd, 842, 570, 148, 30, 508, "完成", false);
        },
        |hwnd, dpi, msg, wparam, _lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    paint_rgba_preview(hdc, h.frame, scaled_rect(12, 46, 460, 556, dpi), 1.0);
                    if h.state.preview_mode {
                        let pv_rect = scaled_rect(472, 46, 990, 556, dpi);
                        if let Some(page) = h.state.preview_pages.get(h.state.preview_page_idx) {
                            paint_rgba_preview_on_bg(
                                hdc,
                                page,
                                pv_rect,
                                1.0,
                                COLORREF(0x00F4F6F9),
                            );
                        }
                    }
                    let _ = EndPaint(hwnd, &ps);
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
                            set_text(h.toggle_btn, "切换到 Markdown 源码");
                            unsafe {
                                let _ = ShowWindow(h.md_edit, SW_HIDE);
                                let _ = ShowWindow(h.prev_page_btn, SW_SHOW);
                                let _ = ShowWindow(h.next_page_btn, SW_SHOW);
                                let _ = InvalidateRect(Some(hwnd), None, true);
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
                                let _ = InvalidateRect(Some(hwnd), None, true);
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
                "实时体积预览 — 预估大小: {:.1} KB ({} 字节，原始体积的 {:.1}%，{} / 质量 {})",
                b as f64 / 1024.0,
                b,
                ratio,
                export_format_display_name(fmt),
                quality
            )
        }
        None => "实时体积预览：当前编码格式暂不支持估算文件体积。".into(),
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
            format: config.save.manual_save.default_format,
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
    let dark = config.appearance.theme_mode == ThemeMode::Dark;
    let mut accepted = false;

    struct SaveHost<'a> {
        frame: &'a RgbaFrame,
        scene: Option<&'a AnnotationScene>,
        state: &'a mut ModernSaveState,
        accepted: &'a mut bool,
        updating_fields: bool,
        fmt_cb: HWND,
        qual_slider: HWND,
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

    let mut host = SaveHost {
        frame,
        scene,
        state: &mut state,
        accepted: &mut accepted,
        updating_fields: false,
        fmt_cb: HWND::default(),
        qual_slider: HWND::default(),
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
        "SwiftPin 瞬贴 — 保存图片",
        960,
        600,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            let mut y = 16;
            let _ = ui.static_lbl(hwnd, 444, y + 3, 96, 20, "保存格式：", false);
            let fmt_idx = EXPORT_FORMATS
                .iter()
                .position(|&f| f == h.state.options.format)
                .unwrap_or(0);
            h.fmt_cb = ui.combo(
                hwnd,
                544,
                y,
                384,
                601,
                &["PNG", "JPEG", "BMP", "WebP", "AVIF", "TIFF", "SVG", "PDF"],
                fmt_idx,
            );
            y += 34;

            let _ = ui.static_lbl(hwnd, 444, y + 4, 96, 20, "图像质量：", false);
            h.qual_slider = ui.trackbar(hwnd, 544, y, 204, 28, 620, 1, 100, h.state.options.quality as i32);
            h.qual_edit = ui.edit(hwnd, 756, y + 1, 56, 24, 602, &h.state.options.quality.to_string());
            let _ = ui.button(hwnd, 820, y, 108, 26, 605, "刷新体积预览", true);
            y += 36;

            let _ = ui.static_lbl(hwnd, 444, y + 3, 96, 20, "缩放 (像素)：", false);
            h.w_edit = ui.edit(hwnd, 544, y, 76, 24, 606, &h.state.orig_width.to_string());
            let _ = ui.static_lbl(hwnd, 624, y + 3, 14, 20, "×", false);
            h.h_edit = ui.edit(hwnd, 640, y, 76, 24, 607, &h.state.orig_height.to_string());
            let _ = ui.static_lbl(hwnd, 724, y + 3, 56, 20, "百分比：", false);
            h.pct_edit = ui.edit(hwnd, 782, y, 52, 24, 608, "100");
            let _ = ui.static_lbl(hwnd, 838, y + 3, 18, 20, "%", false);
            let _ = ui.button(hwnd, 856, y - 1, 72, 26, 609, "还原尺寸", false);
            y += 32;

            h.lock_aspect_chk = ui.checkbox(hwnd, 544, y, 160, 621, "锁定纵横比", h.state.lock_aspect);
            let _ = ui.button(hwnd, 724, y - 2, 100, 24, 603, "质量 -10", false);
            let _ = ui.button(hwnd, 830, y - 2, 98, 24, 604, "质量 +10", false);
            y += 32;

            let _ = ui.static_lbl(hwnd, 444, y + 3, 96, 20, "尺寸预设：", false);
            let preset_labels: Vec<String> = std::iter::once("(保持原尺寸)".to_string())
                .chain(
                    h.state
                        .presets
                        .iter()
                        .map(|p| format!("{} ({}×{})", localize_preset_title(p), p.width, p.height)),
                )
                .collect();
            let preset_refs: Vec<&str> = preset_labels.iter().map(String::as_str).collect();
            h.preset_cb = ui.combo(hwnd, 544, y, 384, 610, &preset_refs, 0);
            y += 34;

            let _ = ui.static_lbl(hwnd, 444, y + 3, 96, 20, "路径书签：", false);
            let bm_labels: Vec<&str> = if h.state.bookmarks.is_empty() {
                vec!["(暂无已配置的路径书签)"]
            } else {
                h.state.bookmarks.iter().map(String::as_str).collect()
            };
            h.bm_cb = ui.combo(hwnd, 544, y, 384, 611, &bm_labels, 0);
            y += 34;

            let _ = ui.static_lbl(hwnd, 444, y + 3, 96, 20, "保存目录：", false);
            h.dir_edit = ui.edit(hwnd, 544, y, 294, 24, 612, &h.state.target_dir.to_string_lossy());
            let _ = ui.button(hwnd, 844, y - 1, 84, 26, 613, "浏览...", false);
            y += 34;

            let _ = ui.static_lbl(hwnd, 444, y + 3, 96, 20, "文件名：", false);
            h.file_edit = ui.edit(hwnd, 544, y, 384, 24, 614, &h.state.filename);
            y += 34;

            h.exif_chk = ui.checkbox(hwnd, 444, y, 130, 615, "写入 EXIF", h.state.options.write_exif);
            h.copy_file_chk = ui.checkbox(hwnd, 586, y, 160, 616, "保存后复制文件", h.state.copy_file);
            h.copy_path_chk = ui.checkbox(hwnd, 756, y, 160, 617, "保存后复制路径", h.state.copy_path);
            y += 34;

            let raw_bytes = (h.frame.width as usize) * (h.frame.height as usize) * 4;
            h.size_lbl = ui.static_lbl(
                hwnd,
                444,
                y,
                486,
                48,
                &format_modern_save_size_label(
                    h.state.last_estimated_bytes,
                    raw_bytes,
                    h.state.options.quality,
                    h.state.options.format,
                ),
                true,
            );

            let _ = ui.button(hwnd, 682, 514, 118, 32, 618, "保存", true);
            let _ = ui.button(hwnd, 810, 514, 118, 32, 619, "取消", false);
        },
        |hwnd, dpi, msg, wparam, lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    // Render the LIVE compressed & decoded preview bitmap so quality/resize effects are truly visible!
                    let preview_src = h.state.compressed_preview.as_ref().unwrap_or(h.frame);
                    paint_rgba_preview(hdc, preview_src, scaled_rect(14, 16, 428, 546, dpi), 1.0);
                    let _ = EndPaint(hwnd, &ps);
                }
                Some(LRESULT(0))
            }
            WM_HSCROLL => {
                if lparam.0 == h.qual_slider.0 as isize {
                    let pos = unsafe { SendMessageW(h.qual_slider, TBM_GETPOS, None, None).0 }
                        .clamp(1, 100) as u8;
                    h.state.apply_ui_inputs(
                        &pos.to_string(),
                        &get_text(h.w_edit),
                        &get_text(h.h_edit),
                        &get_text(h.pct_edit),
                    );
                    h.updating_fields = true;
                    set_text(h.qual_edit, &pos.to_string());
                    h.updating_fields = false;
                    let raw_bytes = (h.frame.width as usize) * (h.frame.height as usize) * 4;
                    let est = h.state.refresh_size_preview(h.frame, h.scene).ok();
                    set_text(
                        h.size_lbl,
                        &format_modern_save_size_label(
                            est,
                            raw_bytes,
                            h.state.options.quality,
                            h.state.options.format,
                        ),
                    );
                    let pv_rect = scaled_rect(14, 16, 428, 546, dpi);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), Some(&pv_rect), false);
                    }
                    return Some(LRESULT(0));
                }
                None
            }
            WM_COMMAND => {
                if h.updating_fields {
                    return Some(LRESULT(0));
                }
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                let raw_bytes = (h.frame.width as usize) * (h.frame.height as usize) * 4;
                let mut recalc = false;
                match (id, notify) {
                    (601, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.fmt_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.state.set_format(EXPORT_FORMATS.get(sel).copied().unwrap_or(ExportFormat::Png));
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
                    (605, BN_CLICKED) => {
                        h.state.apply_ui_inputs(
                            &get_text(h.qual_edit),
                            &get_text(h.w_edit),
                            &get_text(h.h_edit),
                            &get_text(h.pct_edit),
                        );
                        recalc = true;
                    }
                    (606, EN_CHANGE) => {
                        if h.state.lock_aspect {
                            if let Ok(w) = get_text(h.w_edit).trim().parse::<u32>() {
                                let new_h = h.state.locked_height_for_width(w);
                                h.updating_fields = true;
                                set_text(h.h_edit, &new_h.to_string());
                                h.updating_fields = false;
                            }
                        }
                    }
                    (607, EN_CHANGE) => {
                        if h.state.lock_aspect {
                            if let Ok(ht) = get_text(h.h_edit).trim().parse::<u32>() {
                                let new_w = h.state.locked_width_for_height(ht);
                                h.updating_fields = true;
                                set_text(h.w_edit, &new_w.to_string());
                                h.updating_fields = false;
                            }
                        }
                    }
                    (609, BN_CLICKED) => {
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
                        set_text(h.pct_edit, "100");
                        h.updating_fields = false;
                        recalc = true;
                    }
                    (611, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.bm_cb, CB_GETCURSEL, None, None).0 } as usize;
                        h.state.apply_bookmark(sel);
                        set_text(h.dir_edit, &h.state.target_dir.to_string_lossy());
                    }
                    (613, BN_CLICKED) => {
                        let ext = h.state.options.format.extension();
                        if let Some(p) =
                            browse_save_file(hwnd, "所有文件 (*.*)\0*.*\0\0", ext, &h.state.filename)
                        {
                            if let Some(dir) = p.parent() {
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
                    let est = h.state.refresh_size_preview(h.frame, h.scene).ok();
                    set_text(
                        h.size_lbl,
                        &format_modern_save_size_label(
                            est,
                            raw_bytes,
                            h.state.options.quality,
                            h.state.options.format,
                        ),
                    );
                    let pv_rect = scaled_rect(14, 16, 428, 546, dpi);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), Some(&pv_rect), false);
                    }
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
    let dark = config.appearance.theme_mode == ThemeMode::Dark;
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
        "SwiftPin 瞬贴 — 自定义与延时截图",
        520,
        360,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            let mut y = 16;
            let _ = ui.static_lbl(hwnd, 16, y + 3, 90, 20, "预设管理：", false);
            let labels: Vec<String> = h
                .state
                .presets
                .iter()
                .map(|p| format!("{} ({}×{})", localize_preset_title(p), p.width, p.height))
                .collect();
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            h.preset_cb = ui.combo(hwnd, 110, y, 224, 701, &refs, 0);
            let _ = ui.button(hwnd, 340, y - 1, 74, 26, 712, "存为预设", false);
            let _ = ui.button(hwnd, 418, y - 1, 74, 26, 713, "删除预设", false);
            y += 38;

            let _ = ui.static_lbl(hwnd, 16, y + 3, 90, 20, "宽度 / 高度：", false);
            h.w_edit = ui.edit(hwnd, 110, y, 92, 24, 702, &h.state.width.to_string());
            let _ = ui.static_lbl(hwnd, 208, y + 3, 16, 20, "×", false);
            h.h_edit = ui.edit(hwnd, 226, y, 92, 24, 703, &h.state.height.to_string());
            let _ = ui.button(hwnd, 330, y - 1, 162, 26, 704, "交换宽高", false);
            y += 36;

            h.lock_chk = ui.checkbox(hwnd, 110, y, 160, 705, "锁定纵横比", h.state.lock_aspect);
            h.reuse_chk = ui.checkbox(hwnd, 286, y, 180, 706, "复用上次区域", h.state.reuse_last_region);
            y += 34;

            let _ = ui.static_lbl(hwnd, 16, y + 3, 90, 20, "位置 X / Y：", false);
            h.x_edit = ui.edit(hwnd, 110, y, 108, 24, 707, "");
            h.y_edit = ui.edit(hwnd, 226, y, 108, 24, 708, "");
            let _ = ui.static_lbl(hwnd, 342, y + 3, 150, 20, "(留空则跟随鼠标)", false);
            y += 38;

            let _ = ui.static_lbl(hwnd, 16, y + 3, 90, 20, "延时截图：", false);
            h.delay_cb = ui.combo(
                hwnd,
                110,
                y,
                224,
                709,
                &["无延迟", "0.5秒", "1秒", "3秒", "5秒", "10秒", "30秒", "60秒"],
                0,
            );
            y += 58;

            let _ = ui.button(hwnd, 240, y, 120, 32, 710, "开始截图", true);
            let _ = ui.button(hwnd, 372, y, 120, 32, 711, "取消", false);
        },
        |hwnd, _dpi, msg, wparam, _lparam, h| match msg {
            WM_COMMAND => {
                if h.updating {
                    return Some(LRESULT(0));
                }
                let id = (wparam.0 & 0xFFFF) as usize;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match (id, notify) {
                    (701, CBN_SELCHANGE) => {
                        let sel = unsafe { SendMessageW(h.preset_cb, CB_GETCURSEL, None, None).0 } as usize;
                        if h.state.apply_preset(sel) {
                            h.updating = true;
                            set_text(h.w_edit, &h.state.width.to_string());
                            set_text(h.h_edit, &h.state.height.to_string());
                            set_text(
                                h.x_edit,
                                &h.state.pos_x.map(|v| v.to_string()).unwrap_or_default(),
                            );
                            set_text(
                                h.y_edit,
                                &h.state.pos_y.map(|v| v.to_string()).unwrap_or_default(),
                            );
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
                                SendMessageW(
                                    h.delay_cb,
                                    CB_SETCURSEL,
                                    Some(WPARAM(delay_idx)),
                                    Some(LPARAM(0)),
                                );
                                SendMessageW(
                                    h.reuse_chk,
                                    BM_SETCHECK,
                                    Some(WPARAM(0)),
                                    Some(LPARAM(0)),
                                );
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
                            let idx = SendMessageW(h.preset_cb, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(label.as_ptr() as isize))).0;
                            if idx >= 0 {
                                SendMessageW(h.preset_cb, CB_SETCURSEL, Some(WPARAM(idx as usize)), Some(LPARAM(0)));
                            }
                        }
                    }
                    (713, BN_CLICKED) => {
                        let sel = unsafe { SendMessageW(h.preset_cb, CB_GETCURSEL, None, None).0 };
                        if sel >= 0 && h.state.presets.len() > 1 && (sel as usize) < h.state.presets.len() {
                            h.state.presets.remove(sel as usize);
                            unsafe {
                                SendMessageW(h.preset_cb, CB_DELETESTRING, Some(WPARAM(sel as usize)), Some(LPARAM(0)));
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
        font_bold: HFONT,
        font_small: HFONT,
    }

    unsafe extern "system" fn countdown_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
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
                        let w = dip(340, st.dpi);
                        let h = dip(64, st.dpi);
                        let bg = CreateSolidBrush(COLORREF(30 | (34 << 8) | (42 << 16)));
                        let full = RECT { left: 0, top: 0, right: w, bottom: h };
                        let _ = FillRect(hdc, &full, bg);
                        let _ = DeleteObject(HGDIOBJ(bg.0));

                        let border_pen = CreatePen(PS_SOLID, 2, COLORREF(0x00F78504));
                        let old_p = SelectObject(hdc, HGDIOBJ(border_pen.0));
                        let old_b = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
                        let _ = Rectangle(hdc, 1, 1, w - 1, h - 1);
                        let _ = SelectObject(hdc, old_b);
                        let _ = SelectObject(hdc, old_p);
                        let _ = DeleteObject(HGDIOBJ(border_pen.0));

                        let elapsed = st.started.elapsed().as_secs_f32().clamp(0.0, st.total_secs);
                        let rem = (st.total_secs - elapsed).max(0.0);
                        let ceil_sec = rem.ceil() as u32;
                        let main_txt = if rem >= 1.0 {
                            format!("延时截图倒计时：{ceil_sec}...（{rem:.1} 秒）")
                        } else {
                            format!("即将开始截图：{rem:.1} 秒...")
                        };
                        let sub_txt = "按 Esc 键可随时取消";

                        let _ = SetBkMode(hdc, TRANSPARENT);
                        let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
                        let old_f = SelectObject(hdc, HGDIOBJ(st.font_bold.0));
                        let mut main_w: Vec<u16> = main_txt.encode_utf16().collect();
                        let mut r1 = RECT {
                            left: dip(14, st.dpi),
                            top: dip(8, st.dpi),
                            right: w - dip(14, st.dpi),
                            bottom: dip(34, st.dpi),
                        };
                        let _ = DrawTextW(hdc, &mut main_w, &mut r1, DT_LEFT | DT_TOP);

                        let _ = SelectObject(hdc, HGDIOBJ(st.font_small.0));
                        let _ = SetTextColor(hdc, COLORREF(0x00D0D6E0));
                        let mut sub_w: Vec<u16> = sub_txt.encode_utf16().collect();
                        let mut r2 = RECT {
                            left: dip(14, st.dpi),
                            top: dip(34, st.dpi),
                            right: w - dip(14, st.dpi),
                            bottom: dip(52, st.dpi),
                        };
                        let _ = DrawTextW(hdc, &mut sub_w, &mut r2, DT_LEFT | DT_TOP);
                        let _ = SelectObject(hdc, old_f);

                        // Smooth bottom progress bar
                        let frac = (1.0 - (elapsed / st.total_secs)).clamp(0.0, 1.0);
                        let bar_w = ((w - dip(28, st.dpi)) as f32 * frac).round() as i32;
                        let bar_rc = RECT {
                            left: dip(14, st.dpi),
                            top: h - dip(10, st.dpi),
                            right: dip(14, st.dpi) + bar_w.max(2),
                            bottom: h - dip(5, st.dpi),
                        };
                        let bar_br = CreateSolidBrush(COLORREF(0x00F78504));
                        let _ = FillRect(hdc, &bar_rc, bar_br);
                        let _ = DeleteObject(HGDIOBJ(bar_br.0));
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

        let dpi = (GetDpiForSystem() as i32).max(96);
        let w = dip(340, dpi);
        let h = dip(64, dpi);
        let sx = GetSystemMetrics(SM_CXSCREEN).max(800);
        let x = (sx - w) / 2;
        let y = dip(28, dpi);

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

        let fonts = FontBundle::new("Microsoft YaHei UI", dpi);
        let mut st = CountdownState {
            started: Instant::now(),
            total_secs,
            completed: false,
            cancelled: false,
            show_banner,
            dpi,
            font_bold: fonts.bold,
            font_small: fonts.regular,
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut st as *mut CountdownState) as isize);
        if show_banner {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(hwnd), None, true);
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
        let (ox, oy) = self.free_canvas_origin();
        self.snap_guides = guides
            .into_iter()
            .map(|(is_v, coord)| (is_v, if is_v { coord - ox } else { coord - oy }))
            .collect();
        let _ = self.rebuild_preview();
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
    let dark = config.appearance.theme_mode == ThemeMode::Dark;
    let mut chosen_action: Option<ShotAction> = None;

    struct StitchHost<'a, 'cb> {
        state: &'a mut StitchWindowState,
        chosen_action: &'a mut Option<ShotAction>,
        capture_cb: &'a mut Option<StitchCaptureCallback<'cb>>,
        dragging: Option<(usize, PointF)>, // (item_idx, grab_offset_in_item_space)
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
        "SwiftPin 瞬贴 — 拼图",
        1040,
        668,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            unsafe {
                DragAcceptFiles(hwnd, true);
            }
            // Row 1: Sources + reorder + layout + auto-arrange
            let _ = ui.button(hwnd, 12, 10, 82, 26, 806, "添加图片", false);
            let _ = ui.button(hwnd, 98, 10, 56, 26, 813, "粘贴", false);
            let _ = ui.button(hwnd, 158, 10, 82, 26, 814, "新建截图", false);
            let _ = ui.button(hwnd, 244, 10, 52, 26, 818, "上移", false);
            let _ = ui.button(hwnd, 300, 10, 52, 26, 819, "下移", false);
            let _ = ui.button(hwnd, 356, 10, 68, 26, 807, "移除", false);

            let _ = ui.static_lbl(hwnd, 434, 15, 44, 20, "模式：", false);
            h.mode_cb = ui.combo(hwnd, 478, 12, 86, 801, &["纵向", "横向", "自由"], 0);
            let _ = ui.static_lbl(hwnd, 570, 15, 46, 20, "对齐：", false);
            h.align_cb = ui.combo(hwnd, 616, 12, 104, 815, &["居中对齐", "左 / 顶对齐", "右 / 底对齐"], 0);
            let _ = ui.button(hwnd, 728, 10, 108, 26, 816, "自由网格排列", false);
            let _ = ui.button(hwnd, 844, 10, 168, 26, 805, "应用间距 / 外边距 / 背景", false);

            // Row 2: Gap, Margin, Background
            let _ = ui.static_lbl(hwnd, 12, 46, 46, 20, "间距：", false);
            h.gap_edit = ui.edit(hwnd, 60, 42, 60, 24, 803, "0");
            let _ = ui.static_lbl(hwnd, 130, 46, 58, 20, "外边距：", false);
            h.margin_edit = ui.edit(hwnd, 190, 42, 60, 24, 804, "0");
            let _ = ui.static_lbl(hwnd, 264, 46, 46, 20, "背景：", false);
            h.bg_cb = ui.combo(hwnd, 312, 42, 140, 802, &["透明", "自动", "白色", "黑色", "自定义"], 0);
            let _ = ui.static_lbl(hwnd, 462, 46, 86, 20, "自定义背景色：", false);
            h.custom_bg_edit = ui.edit(hwnd, 550, 42, 92, 24, 817, "#F5F5F5");
            let _ = ui.static_lbl(hwnd, 654, 46, 360, 20, "自由模式下：画布内点击选中、拖动对齐吸附、滚轮缩放！", false);

            h.list_lb = ui.listbox(hwnd, 12, 76, 264, 480, 808, false);
            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);

            h.status_lbl = ui.static_lbl(
                hwnd,
                12,
                576,
                486,
                24,
                "支持添加/拖入 PNG/JPG/BMP/WebP/TIFF、粘贴、交互截图及自由模式拖动缩放。",
                false,
            );
            let _ = ui.button(hwnd, 512, 572, 118, 30, 809, "复制拼图", true);
            let _ = ui.button(hwnd, 638, 572, 118, 30, 810, "保存拼图", false);
            let _ = ui.button(hwnd, 764, 572, 114, 30, 811, "贴图", false);
            let _ = ui.button(hwnd, 886, 572, 126, 30, 812, "取消", false);
        },
        |hwnd, dpi, msg, wparam, lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let canvas_rc = scaled_rect(288, 76, 1012, 556, dpi);
                    if let Some(ref preview) = h.state.preview {
                        paint_rgba_preview(hdc, preview, canvas_rc, 1.0);
                        // In Free mode, paint bright selection outline + cyan alignment snap guides!
                        if h.state.config.layout == StitchLayoutMode::Free {
                            let avail_w = (canvas_rc.right - canvas_rc.left).max(1);
                            let avail_h = (canvas_rc.bottom - canvas_rc.top).max(1);
                            let (_, _, src_w, src_h, dx_rel, dy_rel, dst_w, dst_h) =
                                compute_preview_src_dst_rects(preview.width, preview.height, avail_w, avail_h, 1.0);
                            let sx = dst_w as f32 / (src_w.max(1) as f32);
                            let sy = dst_h as f32 / (src_h.max(1) as f32);
                            let bx = canvas_rc.left + dx_rel;
                            let by = canvas_rc.top + dy_rel;

                            if let Some(sel) = h.state.selected_idx
                                && let Some(ir) = h.state.item_canvas_rect(sel)
                            {
                                let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00F78504));
                                let old_p = SelectObject(hdc, HGDIOBJ(pen.0));
                                let old_b = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
                                let x1 = bx + (ir.x * sx).round() as i32;
                                let y1 = by + (ir.y * sy).round() as i32;
                                let x2 = bx + (ir.right() * sx).round() as i32;
                                let y2 = by + (ir.bottom() * sy).round() as i32;
                                let _ = Rectangle(hdc, x1, y1, x2, y2);
                                let _ = SelectObject(hdc, old_b);
                                let _ = SelectObject(hdc, old_p);
                                let _ = DeleteObject(HGDIOBJ(pen.0));
                            }
                            if !h.state.snap_guides.is_empty() {
                                let gpen = CreatePen(PS_SOLID, 1, COLORREF(0x00FFFF00)); // bright cyan
                                let old_p = SelectObject(hdc, HGDIOBJ(gpen.0));
                                for &(is_v, coord) in &h.state.snap_guides {
                                    if is_v {
                                        let gx = bx + (coord * sx).round() as i32;
                                        let _ = MoveToEx(hdc, gx, by, None);
                                        let _ = LineTo(hdc, gx, by + dst_h);
                                    } else {
                                        let gy = by + (coord * sy).round() as i32;
                                        let _ = MoveToEx(hdc, bx, gy, None);
                                        let _ = LineTo(hdc, bx + dst_w, gy);
                                    }
                                }
                                let _ = SelectObject(hdc, old_p);
                                let _ = DeleteObject(HGDIOBJ(gpen.0));
                            }
                        }
                    } else {
                        let bg = CreateSolidBrush(COLORREF(30 | (32 << 8) | (36 << 16)));
                        let _ = FillRect(hdc, &canvas_rc, bg);
                        let _ = DeleteObject(HGDIOBJ(bg.0));
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                if h.state.config.layout == StitchLayoutMode::Free
                    && let Some(ref preview) = h.state.preview
                {
                    let cx = (lparam.0 & 0xFFFF) as i16 as i32;
                    let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let canvas_rc = scaled_rect(288, 76, 1012, 556, dpi);
                    if let Some((px, py)) =
                        client_to_preview_image_pt(cx, cy, canvas_rc, preview.width, preview.height, 1.0)
                    {
                        if let Some(hit_idx) = h.state.hit_test_free_item(px, py) {
                            let (ox, oy) = h.state.free_canvas_origin();
                            let world_x = px + ox;
                            let world_y = py + oy;
                            let item_pos = h.state.items[hit_idx].0.position;
                            h.state.select_and_raise(hit_idx);
                            h.dragging = Some((
                                hit_idx,
                                PointF::new(world_x - item_pos.x, world_y - item_pos.y),
                            ));
                            let _ = h.state.rebuild_preview();
                            refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                            set_text(
                                h.status_lbl,
                                &format!(
                                    "已选中第 {} 项（自由模式：拖动移动含对齐吸附，滚轮缩放）",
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
                if let Some((drag_idx, grab_off)) = h.dragging
                    && let Some(ref preview) = h.state.preview
                {
                    let cx = (lparam.0 & 0xFFFF) as i16 as i32;
                    let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let canvas_rc = scaled_rect(288, 76, 1012, 556, dpi);
                    let (pw, ph) = (preview.width, preview.height);
                    if let Some((px, py)) =
                        client_to_preview_image_pt_unclamped(cx, cy, canvas_rc, pw, ph, 1.0)
                    {
                        let (ox, oy) = h.state.free_canvas_origin();
                        let target_pos = PointF::new(
                            (px + ox - grab_off.x).max(0.0),
                            (py + oy - grab_off.y).max(0.0),
                        );
                        h.state.move_free_item_with_snap(drag_idx, target_pos, 10.0);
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
                    let canvas_rc = scaled_rect(288, 76, 1012, 556, dpi);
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
                    let delta = ((wparam.0 >> 16) as u16) as i16;
                    let factor = if delta > 0 { 1.1 } else { 1.0 / 1.1 };
                    h.state.scale_free_item(sel, factor);
                    refresh_stitch_list(h.list_lb, &h.state.items, h.state.selected_idx);
                    let sc = h.state.items[sel].0.scale * 100.0;
                    set_text(h.status_lbl, &format!("已缩放第 {} 项至 {:.0}%", sel + 1, sc));
                    let canvas_rc = scaled_rect(288, 76, 1012, 556, dpi);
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
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, true);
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
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, true);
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
/// with interactive Win32 Trackbar Timeline Scrubber, `[PRO]` Start/End Trim sliders,
/// O(1) live composited frame rendering (`read_frame_composited`), and real Webcam overlay toggle.
pub fn open_recording_playback_window(
    clip: &RecordedClip,
    config: &AppConfig,
) -> Result<Option<PlaybackExportOutcome>, FeatureWindowError> {
    let mut state = PlaybackWindowState::from_clip(clip);
    let dark = config.appearance.theme_mode == ThemeMode::Dark;
    let mut outcome: Option<PlaybackExportOutcome> = None;

    struct PbHost<'a> {
        clip: &'a RecordedClip,
        state: &'a mut PlaybackWindowState,
        outcome: &'a mut Option<PlaybackExportOutcome>,
        cur_frame: Option<RgbaFrame>,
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

    let first_frame = state.read_current_composited(clip);
    let mut host = PbHost {
        clip,
        state: &mut state,
        outcome: &mut outcome,
        cur_frame: first_frame,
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

    fn refresh_pb_frame(hwnd: HWND, dpi: i32, h: &mut PbHost<'_>) {
        h.cur_frame = h.state.read_current_composited(h.clip);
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
        let pv = scaled_rect(12, 12, 988, 360, dpi);
        unsafe {
            let _ = InvalidateRect(Some(hwnd), Some(&pv), false);
        }
    }

    run_modal_window(
        "SwiftPin_RecordingPlayback_v1",
        "SwiftPin 瞬贴 — 录屏回放与导出",
        1020,
        720,
        dark,
        &config.appearance.theme_font,
        &mut host,
        |hwnd, ui, h| {
            // Interactive Timeline Scrubber right beneath video preview (`y = 368`)!
            let max_frame_idx = h.state.total_frames.saturating_sub(1).max(1) as i32;
            let _ = ui.static_lbl(hwnd, 12, 372, 66, 20, "时间轴：", false);
            h.scrubber_tb = ui.trackbar(hwnd, 80, 368, 908, 28, 930, 0, max_frame_idx, 0);

            // Interactive [PRO] Trim Start / End sliders (`y = 400`)!
            let _ = ui.static_lbl(hwnd, 12, 405, 86, 20, "剪辑起点：", false);
            h.trim_s_tb = ui.trackbar(hwnd, 100, 401, 290, 26, 931, 0, 1000, 0);
            h.trim_s_edit = ui.edit(hwnd, 396, 402, 70, 24, 905, "0");
            let _ = ui.static_lbl(hwnd, 470, 405, 24, 20, "ms", false);

            let _ = ui.static_lbl(hwnd, 504, 405, 86, 20, "剪辑终点：", false);
            h.trim_e_tb = ui.trackbar(hwnd, 592, 401, 290, 26, 932, 0, 1000, 1000);
            h.trim_e_edit = ui.edit(hwnd, 888, 402, 74, 24, 906, &h.state.trim_end_ms.to_string());
            let _ = ui.static_lbl(hwnd, 966, 405, 24, 20, "ms", false);

            // Row 1: Playback, Speed, Format
            let _ = ui.button(hwnd, 12, 438, 96, 28, 901, "播放 / 暂停", true);
            let _ = ui.button(hwnd, 114, 438, 70, 28, 902, "上一帧", false);
            let _ = ui.button(hwnd, 190, 438, 70, 28, 903, "下一帧", false);

            let _ = ui.static_lbl(hwnd, 274, 444, 46, 20, "倍速：", false);
            h.spd_cb = ui.combo(
                hwnd,
                322,
                440,
                84,
                904,
                &["0.2x", "0.5x", "0.75x", "1.0x", "1.25x", "1.5x", "2.0x"],
                3,
            );

            let _ = ui.static_lbl(hwnd, 424, 444, 72, 20, "导出格式：", false);
            h.fmt_cb = ui.combo(hwnd, 498, 440, 120, 907, &["MP4", "GIF", "WebP", "APNG"], 0);

            let _ = ui.static_lbl(hwnd, 636, 444, 58, 20, "进度条：", false);
            h.prog_cb = ui.combo(
                hwnd,
                696,
                440,
                190,
                915,
                &["隐藏", "文字倒计时", "底部进度条"],
                0,
            );

            // Row 2: Spatial Crop + Dual-Track Audio Volume / Mute
            let _ = ui.static_lbl(hwnd, 12, 480, 134, 20, "空间裁剪 (X/Y/宽/高)：", false);
            h.crop_x_edit = ui.edit(hwnd, 148, 476, 46, 24, 920, "");
            h.crop_y_edit = ui.edit(hwnd, 198, 476, 46, 24, 921, "");
            h.crop_w_edit = ui.edit(hwnd, 248, 476, 52, 24, 922, "");
            h.crop_h_edit = ui.edit(hwnd, 304, 476, 52, 24, 923, "");
            let _ = ui.button(hwnd, 362, 475, 68, 26, 925, "应用裁剪", false);
            let _ = ui.button(hwnd, 434, 475, 68, 26, 924, "清除裁剪", false);

            let _ = ui.static_lbl(hwnd, 514, 480, 82, 20, "系统音量 %：", false);
            h.sys_vol_edit = ui.edit(hwnd, 598, 476, 48, 24, 908, "100");
            h.sys_mute_chk = ui.checkbox(hwnd, 652, 478, 58, 909, "静音", false);

            let _ = ui.static_lbl(hwnd, 720, 480, 96, 20, "麦克风音量 %：", false);
            h.mic_vol_edit = ui.edit(hwnd, 818, 476, 48, 24, 910, "100");
            h.mic_mute_chk = ui.checkbox(hwnd, 872, 478, 58, 911, "静音", false);

            // Row 3: Live Composited Overlays (Mouse, Keys, Webcam)
            h.mouse_chk = ui.checkbox(hwnd, 12, 516, 152, 912, "鼠标点击动画", h.state.mouse_overlay.show_cursor);
            h.key_chk = ui.checkbox(hwnd, 176, 516, 124, 913, "按键显示", h.state.key_overlay.enabled);
            let cam_label = if h.clip.has_webcam_overlays() {
                "摄像头画中画 (已录制)"
            } else {
                "摄像头画中画"
            };
            h.cam_chk = ui.checkbox(hwnd, 312, 516, 180, 914, cam_label, h.state.show_webcam_overlay);

            h.status_lbl = ui.static_lbl(
                hwnd,
                12,
                558,
                976,
                24,
                &format!(
                    "第 1 / {} 帧  |  总时长：{} ms @ {} FPS  |  拖动时间轴或起止滑块实时预览",
                    h.state.total_frames.max(1),
                    h.state.duration_ms,
                    h.state.fps
                ),
                false,
            );
            let _ = ui.button(hwnd, 506, 610, 150, 32, 916, "导出保存", true);
            let _ = ui.button(hwnd, 666, 610, 160, 32, 918, "复制到剪贴板", false);
            let _ = ui.button(hwnd, 836, 610, 148, 32, 917, "关闭", false);
        },
        |hwnd, dpi, msg, wparam, lparam, h| match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if let Some(ref fr) = h.cur_frame {
                        paint_rgba_preview(hdc, fr, scaled_rect(12, 12, 988, 360, dpi), 1.0);
                    }
                    let _ = EndPaint(hwnd, &ps);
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

#[inline]
fn scaled_rect(left: i32, top: i32, right: i32, bottom: i32, dpi: i32) -> RECT {
    RECT {
        left: dip(left, dpi),
        top: dip(top, dpi),
        right: dip(right, dpi),
        bottom: dip(bottom, dpi),
    }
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
}

impl FontBundle {
    fn new(family: &str, dpi: i32) -> Self {
        let fam = resolve_ui_font_family(family);
        let fam_w = to_wide(fam);
        let h_ui = -dip(14, dpi);
        let h_code = -dip(13, dpi);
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
            Self {
                regular: mk(PCWSTR(fam_w.as_ptr()), FW_NORMAL.0 as i32, h_ui),
                bold: mk(PCWSTR(fam_w.as_ptr()), FW_BOLD.0 as i32, h_ui),
                mono: mk(PCWSTR(fam_w.as_ptr()), FW_NORMAL.0 as i32, h_code),
            }
        }
    }
}

impl Drop for FontBundle {
    fn drop(&mut self) {
        unsafe {
            for f in [self.regular, self.bold, self.mono] {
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

impl<'a> UiKit<'a> {
    fn static_lbl(&self, parent: HWND, x: i32, y: i32, w: i32, h: i32, text: &str, bold: bool) -> HWND {
        make_ctrl(
            parent,
            "STATIC",
            text,
            WS_CHILD | WS_VISIBLE,
            WINDOW_EX_STYLE(0),
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(h, self.dpi),
            0,
            if bold { self.fonts.bold } else { self.fonts.regular },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn button(&self, parent: HWND, x: i32, y: i32, w: i32, h: i32, id: usize, text: &str, bold: bool) -> HWND {
        make_ctrl(
            parent,
            "BUTTON",
            text,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            WINDOW_EX_STYLE(0),
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(h, self.dpi),
            id,
            if bold { self.fonts.bold } else { self.fonts.regular },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn checkbox(&self, parent: HWND, x: i32, y: i32, w: i32, id: usize, text: &str, checked: bool) -> HWND {
        let h = make_ctrl(
            parent,
            "BUTTON",
            text,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            WINDOW_EX_STYLE(0),
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(22, self.dpi),
            id,
            self.fonts.regular,
        );
        unsafe {
            SendMessageW(h, BM_SETCHECK, Some(WPARAM(usize::from(checked))), Some(LPARAM(0)));
        }
        h
    }

    #[allow(clippy::too_many_arguments)]
    fn edit(&self, parent: HWND, x: i32, y: i32, w: i32, h: i32, id: usize, text: &str) -> HWND {
        make_ctrl(
            parent,
            "EDIT",
            text,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            WS_EX_CLIENTEDGE,
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(h, self.dpi),
            id,
            self.fonts.regular,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn multiline_edit(
        &self,
        parent: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        id: usize,
        text: &str,
        readonly: bool,
        mono: bool,
    ) -> HWND {
        let mut flags = ES_MULTILINE | ES_AUTOVSCROLL;
        if readonly {
            flags |= ES_READONLY;
        }
        make_ctrl(
            parent,
            "EDIT",
            text,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | WS_VSCROLL | WS_HSCROLL | WINDOW_STYLE(flags as u32),
            WS_EX_CLIENTEDGE,
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(h, self.dpi),
            id,
            if mono { self.fonts.mono } else { self.fonts.regular },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn listbox(&self, parent: HWND, x: i32, y: i32, w: i32, h: i32, id: usize, mono: bool) -> HWND {
        make_ctrl(
            parent,
            "LISTBOX",
            "",
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
            WS_EX_CLIENTEDGE,
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(h, self.dpi),
            id,
            if mono { self.fonts.mono } else { self.fonts.regular },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn combo(&self, parent: HWND, x: i32, y: i32, w: i32, id: usize, items: &[&str], sel: usize) -> HWND {
        let cb = make_ctrl(
            parent,
            "COMBOBOX",
            "",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            WINDOW_EX_STYLE(0),
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(260, self.dpi),
            id,
            self.fonts.regular,
        );
        unsafe {
            for item in items {
                let w_item = to_wide(item);
                SendMessageW(cb, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w_item.as_ptr() as isize)));
            }
            if !items.is_empty() {
                SendMessageW(cb, CB_SETCURSEL, Some(WPARAM(sel.min(items.len() - 1))), Some(LPARAM(0)));
            }
        }
        cb
    }

    #[allow(clippy::too_many_arguments)]
    fn trackbar(
        &self,
        parent: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        id: usize,
        min_val: i32,
        max_val: i32,
        pos: i32,
    ) -> HWND {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            let _ = InitCommonControlsEx(&icc);
        }
        let tb = make_ctrl(
            parent,
            "msctls_trackbar32",
            "",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(TBS_HORZ | TBS_AUTOTICKS),
            WINDOW_EX_STYLE(0),
            dip(x, self.dpi),
            dip(y, self.dpi),
            dip(w, self.dpi),
            dip(h, self.dpi),
            id,
            self.fonts.regular,
        );
        unsafe {
            let range = ((max_val as u32 & 0xFFFF) << 16) | (min_val as u32 & 0xFFFF);
            SendMessageW(tb, TBM_SETRANGE, Some(WPARAM(1)), Some(LPARAM(range as isize)));
            SendMessageW(tb, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(pos.clamp(min_val, max_val) as isize)));
        }
        tb
    }
}

trait ModalDispatch {
    fn handle(&mut self, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT>;
}

struct ModalClosure<'a, T, F>
where
    F: FnMut(HWND, i32, u32, WPARAM, LPARAM, &mut T) -> Option<LRESULT>,
{
    state: &'a mut T,
    dpi: i32,
    handler: F,
}

impl<'a, T, F> ModalDispatch for ModalClosure<'a, T, F>
where
    F: FnMut(HWND, i32, u32, WPARAM, LPARAM, &mut T) -> Option<LRESULT>,
{
    fn handle(&mut self, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        (self.handler)(hwnd, self.dpi, msg, wparam, lparam, self.state)
    }
}

struct ModalRunner<'a> {
    dispatcher: &'a mut dyn ModalDispatch,
    closed: bool,
}

#[allow(clippy::too_many_arguments)]
fn run_modal_window<T, Init, Handler>(
    class_name: &str,
    title: &str,
    width: i32,
    height: i32,
    dark_mode: bool,
    font_family: &str,
    state: &mut T,
    init_ui: Init,
    handler: Handler,
) -> Result<(), FeatureWindowError>
where
    Init: FnOnce(HWND, &UiKit<'_>, &mut T),
    Handler: FnMut(HWND, i32, u32, WPARAM, LPARAM, &mut T) -> Option<LRESULT>,
{
    let class_w = to_wide(class_name);
    let title_w = to_wide(title);

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(PCWSTR::null())
            .map_err(|e| FeatureWindowError::Window(format!("GetModuleHandleW 失败: {e}")))?
            .into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(generic_modal_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut c_void),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let sx = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sy = GetSystemMetrics(SM_CYSCREEN).max(600);
        let sys_dpi = (GetDpiForSystem() as i32).max(96);
        let max_dpi_w = ((sx - 40) * 96) / width.max(1);
        let max_dpi_h = ((sy - 60) * 96) / height.max(1);
        let mut eff_dpi = sys_dpi.min(max_dpi_w).min(max_dpi_h).max(96);

        let init_w = dip(width, eff_dpi);
        let init_h = dip(height, eff_dpi);
        let x = ((sx - init_w) / 2).max(16);
        let y = ((sy - init_h) / 2).max(16);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN | WS_VISIBLE,
            x,
            y,
            init_w,
            init_h,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| FeatureWindowError::Window(format!("CreateWindowExW 失败: {e}")))?;

        let win_dpi = (GetDpiForWindow(hwnd) as i32).max(96);
        eff_dpi = win_dpi.min(max_dpi_w).min(max_dpi_h).max(96);
        let final_w = dip(width, eff_dpi);
        let final_h = dip(height, eff_dpi);
        let final_x = ((sx - final_w) / 2).max(16);
        let final_y = ((sy - final_h) / 2).max(16);
        let _ = SetWindowPos(hwnd, None, final_x, final_y, final_w, final_h, SWP_NOZORDER);

        let fonts = FontBundle::new(font_family, eff_dpi);
        set_font(hwnd, fonts.regular);

        let use_dark = BOOL::from(dark_mode);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &use_dark as *const BOOL as *const c_void,
            std::mem::size_of::<BOOL>() as u32,
        );

        let ui = UiKit {
            fonts: &fonts,
            dpi: eff_dpi,
        };
        init_ui(hwnd, &ui, state);

        let mut closure = ModalClosure {
            state,
            dpi: eff_dpi,
            handler,
        };
        let mut runner = ModalRunner {
            dispatcher: &mut closure,
            closed: false,
        };
        let runner_ptr: *mut ModalRunner<'_> = &mut runner;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, runner_ptr as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(hwnd, None, final_x, final_y, 0, 0, SWP_NOZORDER | SWP_NOSIZE);
        let _ = InvalidateRect(Some(hwnd), None, true);

        let mut msg = MSG::default();
        while !(*runner_ptr).closed {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret == 0 {
                // Re-post external WM_QUIT so parent app-shell loop terminates cleanly.
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            if ret < 0 {
                break;
            }
            // Forward key shortcuts to modal dispatcher even when a child control has focus:
            // - Ctrl+<Key> (e.g., Ctrl+L layout toggle in OCR window)
            // - Return / Escape (e.g., Table inline cell editor commit/cancel)
            // - Space / Left / Right / Home / End when NOT typing in an EDIT control (e.g., Playback scrubber)
            if msg.message == WM_KEYDOWN && msg.hwnd != hwnd {
                let vk = (msg.wParam.0 & 0xFFFF) as u16;
                let ctrl_down = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let is_edit_ctrl = {
                    let mut cls = [0u16; 32];
                    let n = GetClassNameW(msg.hwnd, &mut cls) as usize;
                    String::from_utf16_lossy(&cls[..n]).eq_ignore_ascii_case("Edit")
                };
                let forward = ctrl_down
                    || vk == VK_RETURN.0
                    || vk == VK_ESCAPE.0
                    || (!is_edit_ctrl
                        && (vk == VK_SPACE.0
                            || vk == VK_LEFT.0
                            || vk == VK_RIGHT.0
                            || vk == VK_HOME.0
                            || vk == VK_END.0));
                if forward
                    && (*runner_ptr)
                        .dispatcher
                        .handle(hwnd, WM_KEYDOWN, msg.wParam, msg.lParam)
                        .is_some()
                {
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Destroy HWND BEFORE clearing GWLP_USERDATA & dropping runner so WM_DESTROY (e.g. KillTimer) runs cleanly!
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    Ok(())
}

unsafe extern "system" fn generic_modal_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let runner_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ModalRunner<'_>;
        if !runner_ptr.is_null() {
            let runner = &mut *runner_ptr;
            if let Some(res) = runner.dispatcher.handle(hwnd, msg, wparam, lparam) {
                if msg == WM_DESTROY {
                    runner.closed = true;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                return res;
            }
            if msg == WM_DESTROY {
                runner.closed = true;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return LRESULT(0);
            }
        }
        match msg {
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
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

/// Blit an [`RgbaFrame`] into a GDI preview rectangle with dark letterbox background and true zoom.
unsafe fn paint_rgba_preview(hdc: HDC, frame: &RgbaFrame, rect: RECT, zoom: f32) {
    unsafe {
        paint_rgba_preview_on_bg(hdc, frame, rect, zoom, COLORREF(30 | (32 << 8) | (36 << 16)));
    }
}

/// Blit an [`RgbaFrame`] into a GDI preview rectangle with a custom letterbox background color and
/// `HALFTONE` bilinear smoothing.
unsafe fn paint_rgba_preview_on_bg(
    hdc: HDC,
    frame: &RgbaFrame,
    rect: RECT,
    zoom: f32,
    bg_color: COLORREF,
) {
    unsafe {
        let bg = CreateSolidBrush(bg_color);
        let _ = FillRect(hdc, &rect, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        if frame.width == 0 || frame.height == 0 {
            return;
        }
        let bgra = frame.to_bgra();
        let avail_w = (rect.right - rect.left).max(1);
        let avail_h = (rect.bottom - rect.top).max(1);
        let (src_x, src_y, src_w, src_h, dst_x_rel, dst_y_rel, dst_w, dst_h) =
            compute_preview_src_dst_rects(bgra.width, bgra.height, avail_w, avail_h, zoom);
        let dst_x = rect.left + dst_x_rel;
        let dst_y = rect.top + dst_y_rel;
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

/// Extracts the currently highlighted substring from a Win32 `EDIT` control via `EM_GETSEL`.
fn get_selected_edit_text(edit_hwnd: HWND, full_text: &str) -> String {
    let mut start: u32 = 0;
    let mut end: u32 = 0;
    unsafe {
        SendMessageW(
            edit_hwnd,
            EM_GETSEL,
            Some(WPARAM(&mut start as *mut u32 as usize)),
            Some(LPARAM(&mut end as *mut u32 as isize)),
        );
    }
    if end <= start {
        return String::new();
    }
    let utf16: Vec<u16> = full_text.encode_utf16().collect();
    let s = (start as usize).min(utf16.len());
    let e = (end as usize).min(utf16.len());
    if e <= s {
        return String::new();
    }
    String::from_utf16_lossy(&utf16[s..e])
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
        let cfg = AppConfig::default();
        let tpl = TemplateContext::default();

        let mut save_state = ModernSaveState::new(&frame, &cfg, &tpl);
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
}
