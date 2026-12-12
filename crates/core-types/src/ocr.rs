//! OCR, Layout Reconstruction, QR & 20+ Industrial Barcode Types, Editable Table Document,
//! LaTeX Formula (7 delimiters & 7 copy formats), Structured Document, AI Translation (17+ langs),
//! TTS, and pluggable backend traits (`OcrBackend`, `TranslateBackend`, `TtsBackend`).

use crate::annotation::UndoStack;
use crate::frame::RgbaFrame;
use crate::geometry::RectF;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Unified error type for OCR, Barcode, Translation, and TTS backends.
#[derive(Debug, Error)]
pub enum OcrError {
    #[error("OCR backend unavailable: {0}")]
    BackendUnavailable(String),
    #[error("language pack not installed: {0}")]
    LanguageNotInstalled(String),
    #[error("image dimension out of supported bounds: {width}x{height}")]
    InvalidImageSize { width: u32, height: u32 },
    #[error("recognition failed: {0}")]
    RecognitionFailed(String),
    #[error("provider not configured: {0}")]
    ProviderNotConfigured(String),
    #[error("network or API error: {0}")]
    Network(String),
}

/// OCR paragraph reconstruction mode (`Ctrl+L` cycles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OcrLayoutMode {
    #[default]
    SmartParagraph,
    MergeLines,
    PreserveLines,
}

/// OCR punctuation normalization mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PunctuationMode {
    #[default]
    KeepOriginal,
    HalfWidthAscii,
    FullWidthCjk,
}

/// Vertical text column reading direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VerticalOrder {
    #[default]
    RightToLeft,
    LeftToRight,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrWord {
    pub text: String,
    pub bounds: RectF,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub bounds: RectF,
    pub words: Vec<OcrWord>,
    pub is_vertical: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrBlock {
    pub bounds: RectF,
    pub lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OcrResult {
    pub language_tag: String,
    pub image_width: u32,
    pub image_height: u32,
    pub blocks: Vec<OcrBlock>,
}

impl OcrResult {
    /// Reconstruct text cleanly from OCR blocks using PixPin's layout options.
    pub fn format_text(
        &self,
        layout: OcrLayoutMode,
        remove_spaces: bool,
        punctuation: PunctuationMode,
        vertical_order: VerticalOrder,
    ) -> String {
        let mut lines: Vec<&OcrLine> = self.blocks.iter().flat_map(|b| b.lines.iter()).collect();
        if lines.iter().any(|l| l.is_vertical) {
            lines.sort_by(|a, b| match vertical_order {
                VerticalOrder::RightToLeft => b
                    .bounds
                    .x
                    .partial_cmp(&a.bounds.x)
                    .unwrap_or(std::cmp::Ordering::Equal),
                VerticalOrder::LeftToRight => a
                    .bounds
                    .x
                    .partial_cmp(&b.bounds.x)
                    .unwrap_or(std::cmp::Ordering::Equal),
            });
        }

        let mut out = String::new();
        for (idx, line) in lines.iter().enumerate() {
            if idx > 0 {
                match layout {
                    OcrLayoutMode::PreserveLines => out.push('\n'),
                    OcrLayoutMode::MergeLines => {
                        if !remove_spaces && needs_space_join(&out, &line.text) {
                            out.push(' ');
                        }
                    }
                    OcrLayoutMode::SmartParagraph => {
                        let prev = lines[idx - 1];
                        let gap_y = line.bounds.y - prev.bounds.bottom();
                        let line_h = prev.bounds.height.max(12.0);
                        let ends_sentence = prev
                            .text
                            .trim_end()
                            .chars()
                            .last()
                            .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | ':'));
                        if gap_y > line_h * 0.65 || ends_sentence {
                            out.push('\n');
                        } else if !remove_spaces && needs_space_join(&out, &line.text) {
                            out.push(' ');
                        }
                    }
                }
            }
            out.push_str(&line.text);
        }

        if remove_spaces {
            out = out
                .lines()
                .map(|l| l.replace([' ', '\t'], ""))
                .collect::<Vec<_>>()
                .join("\n");
        }
        convert_punctuation(&out, punctuation)
    }
}

fn needs_space_join(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().last() else {
        return false;
    };
    let Some(rc) = right.chars().next() else {
        return false;
    };
    lc.is_ascii_alphanumeric() && rc.is_ascii_alphanumeric()
}

fn convert_punctuation(s: &str, mode: PunctuationMode) -> String {
    match mode {
        PunctuationMode::KeepOriginal => s.to_string(),
        PunctuationMode::HalfWidthAscii => s
            .chars()
            .map(|c| match c {
                '，' => ',',
                '。' => '.',
                '！' => '!',
                '？' => '?',
                '：' => ':',
                '；' => ';',
                '（' => '(',
                '）' => ')',
                '【' => '[',
                '】' => ']',
                '“' | '”' => '"',
                '‘' | '’' => '\'',
                '、' => ',',
                _ => c,
            })
            .collect(),
        PunctuationMode::FullWidthCjk => s
            .chars()
            .map(|c| match c {
                ',' => '，',
                '.' => '。',
                '!' => '！',
                '?' => '？',
                ':' => '：',
                ';' => '；',
                '(' => '（',
                ')' => '）',
                '[' => '【',
                ']' => '】',
                _ => c,
            })
            .collect(),
    }
}

/// QR (Free) + 20+ Industrial 1D/2D Barcode Formats (`[PRO/PAID]` in PixPin, built-in free here).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BarcodeFormat {
    QrCode,
    MicroQr,
    Code128,
    Code39,
    Code93,
    Ean8,
    Ean13,
    UpcA,
    UpcE,
    UpcEanExtension,
    Itf,
    Codabar,
    DataMatrix,
    Pdf417,
    MicroPdf417,
    Aztec,
    MaxiCode,
    Rss14,
    RssExpanded,
    Telepen,
    Pharmacode,
    Msi,
    Plessey,
}

impl BarcodeFormat {
    pub fn is_pro_industrial(self) -> bool {
        !matches!(self, BarcodeFormat::QrCode | BarcodeFormat::MicroQr)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarcodeResult {
    pub format: BarcodeFormat,
    pub payload: String,
    pub bounds: RectF,
    pub is_url: bool,
}

/// Editable Table Recognition document (`Shift+Q` `[PRO/PAID]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TableAlign {
    #[default]
    Auto,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TableBorderMode {
    None,
    OuterOnly,
    #[default]
    AllCells,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableCell {
    pub text: String,
    pub row_span: u32,
    pub col_span: u32,
    /// True if this slot is covered by an earlier merged anchor cell.
    pub covered: bool,
    pub align: TableAlign,
}

impl Default for TableCell {
    fn default() -> Self {
        Self {
            text: String::new(),
            row_span: 1,
            col_span: 1,
            covered: false,
            align: TableAlign::Auto,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableDocument {
    pub rows: Vec<Vec<TableCell>>,
    pub border_mode: TableBorderMode,
    pub first_row_is_header: bool,
    #[serde(skip)]
    undo_stack: UndoStack<Vec<Vec<TableCell>>>,
}

impl TableDocument {
    pub fn new(row_count: usize, col_count: usize) -> Self {
        Self {
            rows: vec![vec![TableCell::default(); col_count]; row_count],
            border_mode: TableBorderMode::AllCells,
            first_row_is_header: true,
            undo_stack: UndoStack::new(64),
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn col_count(&self) -> usize {
        self.rows.first().map_or(0, Vec::len)
    }

    pub fn set_cell_text(&mut self, r: usize, c: usize, text: impl Into<String>) -> bool {
        if r < self.row_count() && c < self.col_count() {
            self.undo_stack.push_checkpoint(self.rows.clone());
            self.rows[r][c].text = text.into();
            return true;
        }
        false
    }

    pub fn merge_cells(&mut self, r1: usize, c1: usize, r2: usize, c2: usize) -> bool {
        let (sr, er) = (r1.min(r2), r1.max(r2));
        let (sc, ec) = (c1.min(c2), c1.max(c2));
        if er >= self.row_count() || ec >= self.col_count() || (sr == er && sc == ec) {
            return false;
        }
        self.undo_stack.push_checkpoint(self.rows.clone());
        let anchor_text = self.rows[sr][sc].text.clone();
        self.rows[sr][sc].row_span = (er - sr + 1) as u32;
        self.rows[sr][sc].col_span = (ec - sc + 1) as u32;
        self.rows[sr][sc].covered = false;
        self.rows[sr][sc].text = anchor_text;
        for r in sr..=er {
            for c in sc..=ec {
                if r == sr && c == sc {
                    continue;
                }
                self.rows[r][c] = TableCell {
                    text: String::new(),
                    row_span: 1,
                    col_span: 1,
                    covered: true,
                    align: TableAlign::Auto,
                };
            }
        }
        true
    }

    pub fn split_cell(&mut self, r: usize, c: usize) -> bool {
        if r >= self.row_count() || c >= self.col_count() {
            return false;
        }
        let rs = self.rows[r][c].row_span as usize;
        let cs = self.rows[r][c].col_span as usize;
        if rs <= 1 && cs <= 1 {
            return false;
        }
        self.undo_stack.push_checkpoint(self.rows.clone());
        for rr in r..(r + rs).min(self.row_count()) {
            for cc in c..(c + cs).min(self.col_count()) {
                self.rows[rr][cc].row_span = 1;
                self.rows[rr][cc].col_span = 1;
                self.rows[rr][cc].covered = false;
            }
        }
        true
    }

    pub fn insert_row(&mut self, index: usize) {
        let cols = self.col_count();
        self.undo_stack.push_checkpoint(self.rows.clone());
        let pos = index.min(self.rows.len());
        self.rows.insert(pos, vec![TableCell::default(); cols]);
    }

    pub fn delete_row(&mut self, index: usize) -> bool {
        if index >= self.rows.len() {
            return false;
        }
        self.undo_stack.push_checkpoint(self.rows.clone());
        self.rows.remove(index);
        true
    }

    pub fn sort_by_column(&mut self, col: usize, ascending: bool) -> bool {
        if col >= self.col_count() {
            return false;
        }
        // Reject sort if any row-spanning merge exists (matches PixPin spec)
        if self
            .rows
            .iter()
            .flatten()
            .any(|cell| cell.row_span > 1)
        {
            return false;
        }
        self.undo_stack.push_checkpoint(self.rows.clone());
        let start = usize::from(self.first_row_is_header && !self.rows.is_empty());
        self.rows[start..].sort_by(|a, b| {
            let ord = a[col].text.cmp(&b[col].text);
            if ascending {
                ord
            } else {
                ord.reverse()
            }
        });
        true
    }

    pub fn undo(&mut self) -> bool {
        if !self.undo_stack.can_undo() {
            return false;
        }
        let cur = std::mem::take(&mut self.rows);
        if let Some(prev) = self.undo_stack.undo(cur) {
            self.rows = prev;
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if !self.undo_stack.can_redo() {
            return false;
        }
        let cur = std::mem::take(&mut self.rows);
        if let Some(next) = self.undo_stack.redo(cur) {
            self.rows = next;
            true
        } else {
            false
        }
    }

    pub fn to_csv(&self, fill_merged_cells: bool) -> String {
        let mut out = String::new();
        for (r_idx, row) in self.rows.iter().enumerate() {
            if r_idx > 0 {
                out.push('\n');
            }
            for (c_idx, cell) in row.iter().enumerate() {
                if c_idx > 0 {
                    out.push(',');
                }
                let text = if cell.covered && fill_merged_cells {
                    self.find_merge_anchor_text(r_idx, c_idx)
                } else if cell.covered {
                    ""
                } else {
                    cell.text.as_str()
                };
                if text.contains([',', '"', '\n', '\r']) {
                    out.push('"');
                    out.push_str(&text.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(text);
                }
            }
        }
        out
    }

    fn find_merge_anchor_text(&self, r: usize, c: usize) -> &str {
        for rr in (0..=r).rev() {
            for cc in (0..=c).rev() {
                let cell = &self.rows[rr][cc];
                if !cell.covered
                    && rr + (cell.row_span as usize) > r
                    && cc + (cell.col_span as usize) > c
                {
                    return cell.text.as_str();
                }
            }
        }
        ""
    }
}

/// 7 LaTeX formula delimiters (`Shift+F` `[PRO/PAID]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LatexDelimiter {
    None,
    SingleDollar,
    Paren,
    #[default]
    DoubleDollar,
    Bracket,
    Equation,
    EquationStar,
}

/// 7 Formula copy formats (`Shift+F` `[PRO/PAID]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FormulaCopyFormat {
    #[default]
    LaTeX,
    PlainText,
    FormulaImage,
    MathMl,
    AsciiMath,
    Typst,
    WordEditableEquation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormulaItem {
    pub id: u64,
    pub latex: String,
    pub bounds: RectF,
    pub confidence: f32,
}

impl FormulaItem {
    pub fn wrap_latex(&self, delimiter: LatexDelimiter, strip_extra_spaces: bool) -> String {
        let body = if strip_extra_spaces {
            self.latex.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            self.latex.trim().to_string()
        };
        match delimiter {
            LatexDelimiter::None => body,
            LatexDelimiter::SingleDollar => format!("${body}$"),
            LatexDelimiter::Paren => format!(r"\({body}\)"),
            LatexDelimiter::DoubleDollar => format!("$${body}$$"),
            LatexDelimiter::Bracket => format!(r"\[{body}\]"),
            LatexDelimiter::Equation => format!("\\begin{{equation}}\n{body}\n\\end{{equation}}"),
            LatexDelimiter::EquationStar => {
                format!("\\begin{{equation*}}\n{body}\n\\end{{equation*}}")
            }
        }
    }
}

/// Structured Document Recognition output (`Shift+E` `[PRO/PAID]`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DocumentBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    List {
        ordered: bool,
        items: Vec<String>,
    },
    Table(TableDocument),
    Formula(FormulaItem),
    Image {
        caption: String,
        asset_name: String,
        width: u32,
        height: u32,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StructuredDocument {
    pub title: Option<String>,
    pub blocks: Vec<DocumentBlock>,
}

impl StructuredDocument {
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        for (i, block) in self.blocks.iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            match block {
                DocumentBlock::Heading { level, text } => {
                    let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                    out.push_str(&format!("{hashes} {text}"));
                }
                DocumentBlock::Paragraph(p) => out.push_str(p),
                DocumentBlock::List { ordered, items } => {
                    for (idx, it) in items.iter().enumerate() {
                        if idx > 0 {
                            out.push('\n');
                        }
                        if *ordered {
                            out.push_str(&format!("{}. {it}", idx + 1));
                        } else {
                            out.push_str(&format!("- {it}"));
                        }
                    }
                }
                DocumentBlock::Table(tbl) => {
                    for (r, row) in tbl.rows.iter().enumerate() {
                        out.push('|');
                        for cell in row {
                            out.push(' ');
                            out.push_str(&cell.text.replace('|', "\\|"));
                            out.push_str(" |");
                        }
                        out.push('\n');
                        if r == 0 {
                            out.push('|');
                            for _ in row {
                                out.push_str(" --- |");
                            }
                            out.push('\n');
                        }
                    }
                }
                DocumentBlock::Formula(f) => {
                    out.push_str(&f.wrap_latex(LatexDelimiter::DoubleDollar, false));
                }
                DocumentBlock::Image {
                    caption,
                    asset_name,
                    ..
                } => {
                    out.push_str(&format!("![{caption}]({asset_name})"));
                }
            }
        }
        out
    }

    pub fn to_latex(&self) -> String {
        let mut out = String::from("\\documentclass{article}\n\\usepackage{amsmath,graphicx}\n\\begin{document}\n");
        for block in &self.blocks {
            match block {
                DocumentBlock::Heading { level, text } => {
                    let cmd = match level {
                        1 => "section",
                        2 => "subsection",
                        _ => "subsubsection",
                    };
                    out.push_str(&format!("\\{cmd}{{{text}}}\n"));
                }
                DocumentBlock::Paragraph(p) => {
                    out.push_str(p);
                    out.push_str("\n\n");
                }
                DocumentBlock::List { ordered, items } => {
                    let env = if *ordered { "enumerate" } else { "itemize" };
                    out.push_str(&format!("\\begin{{{env}}}\n"));
                    for it in items {
                        out.push_str(&format!("  \\item {it}\n"));
                    }
                    out.push_str(&format!("\\end{{{env}}}\n"));
                }
                DocumentBlock::Table(tbl) => {
                    let cols = "l".repeat(tbl.col_count().max(1));
                    out.push_str(&format!("\\begin{{tabular}}{{{cols}}}\n"));
                    for row in &tbl.rows {
                        let line = row
                            .iter()
                            .map(|c| c.text.as_str())
                            .collect::<Vec<_>>()
                            .join(" & ");
                        out.push_str(&format!("  {line} \\\\\n"));
                    }
                    out.push_str("\\end{tabular}\n");
                }
                DocumentBlock::Formula(f) => {
                    out.push_str(&f.wrap_latex(LatexDelimiter::Bracket, false));
                    out.push('\n');
                }
                DocumentBlock::Image { asset_name, .. } => {
                    out.push_str(&format!(
                        "\\includegraphics{{pixmarkdown-assets/{asset_name}}}\n"
                    ));
                }
            }
        }
        out.push_str("\\end{document}\n");
        out
    }
}

/// 17+ target languages supported by AI Translation (`Ctrl+Q` `[PRO/PAID]`).
pub const SUPPORTED_TRANSLATION_LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Follow System"),
    ("zh-Hans", "Simplified Chinese"),
    ("zh-Hant", "Traditional Chinese"),
    ("en", "English"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("fr", "French"),
    ("de", "German"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("id", "Indonesian"),
    ("ms", "Malay"),
    ("it", "Italian"),
    ("ru", "Russian"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("ar", "Arabic"),
    ("tr", "Turkish"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TranslationMode {
    #[default]
    ImageToText,
    ImageToImage,
}

/// Translation provider selector for Settings Tab 1 & BYO API configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TranslationProviderKind {
    #[default]
    BuiltInDefault,
    OpenAiCompatible,
    Youdao,
    Baidu,
    CustomHttp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslationProviderConfig {
    BuiltInDefault,
    Youdao {
        app_id: String,
        app_secret: String,
    },
    Baidu {
        app_id: String,
        app_secret: String,
    },
    OpenAiCompatible {
        endpoint: String,
        api_key: String,
        model: String,
    },
    CustomHttp {
        endpoint: String,
        bearer_token: String,
    },
}

impl Default for TranslationProviderConfig {
    fn default() -> Self {
        Self::BuiltInDefault
    }
}

impl TranslationProviderConfig {
    pub const fn kind(&self) -> TranslationProviderKind {
        match self {
            Self::BuiltInDefault => TranslationProviderKind::BuiltInDefault,
            Self::OpenAiCompatible { .. } => TranslationProviderKind::OpenAiCompatible,
            Self::Youdao { .. } => TranslationProviderKind::Youdao,
            Self::Baidu { .. } => TranslationProviderKind::Baidu,
            Self::CustomHttp { .. } => TranslationProviderKind::CustomHttp,
        }
    }

    pub fn endpoint(&self) -> &str {
        match self {
            Self::OpenAiCompatible { endpoint, .. } | Self::CustomHttp { endpoint, .. } => {
                endpoint.as_str()
            }
            _ => "",
        }
    }

    pub fn api_key(&self) -> &str {
        match self {
            Self::OpenAiCompatible { api_key, .. } => api_key.as_str(),
            Self::CustomHttp { bearer_token, .. } => bearer_token.as_str(),
            _ => "",
        }
    }

    pub fn app_id(&self) -> &str {
        match self {
            Self::Youdao { app_id, .. } | Self::Baidu { app_id, .. } => app_id.as_str(),
            _ => "",
        }
    }

    pub fn app_secret(&self) -> &str {
        match self {
            Self::Youdao { app_secret, .. } | Self::Baidu { app_secret, .. } => app_secret.as_str(),
            _ => "",
        }
    }

    pub fn model(&self) -> &str {
        match self {
            Self::OpenAiCompatible { model, .. } => model.as_str(),
            _ => "",
        }
    }

    pub fn from_parts(
        kind: TranslationProviderKind,
        endpoint: impl Into<String>,
        api_key: impl Into<String>,
        app_id: impl Into<String>,
        app_secret: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        match kind {
            TranslationProviderKind::BuiltInDefault => Self::BuiltInDefault,
            TranslationProviderKind::OpenAiCompatible => Self::OpenAiCompatible {
                endpoint: endpoint.into(),
                api_key: api_key.into(),
                model: model.into(),
            },
            TranslationProviderKind::Youdao => Self::Youdao {
                app_id: app_id.into(),
                app_secret: app_secret.into(),
            },
            TranslationProviderKind::Baidu => Self::Baidu {
                app_id: app_id.into(),
                app_secret: app_secret.into(),
            },
            TranslationProviderKind::CustomHttp => Self::CustomHttp {
                endpoint: endpoint.into(),
                bearer_token: api_key.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationRequest {
    pub source_text: Option<String>,
    pub source_lang: Option<String>,
    pub target_lang: String,
    pub fallback_lang: Option<String>,
    pub mode: TranslationMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationRegion {
    pub bounds: RectF,
    pub source_text: String,
    pub translated_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TranslationResult {
    pub detected_source_lang: String,
    pub effective_target_lang: String,
    pub source_text: String,
    pub translated_text: String,
    pub regions: Vec<TranslationRegion>,
}

/// Text-to-Speech request and audio payload (`[PRO/PAID]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TtsAudioFormat {
    #[default]
    Wav,
    Mp3,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsRequest {
    pub text: String,
    pub language_tag: String,
    pub rate: f32,
    pub format: TtsAudioFormat,
}

#[derive(Debug, Clone)]
pub struct TtsAudioResult {
    pub format: TtsAudioFormat,
    pub sample_rate: u32,
    pub bytes: Vec<u8>,
}

/// Pluggable OCR backend trait (implemented by WinRT OCR & optional ONNX RapidOCR).
pub trait OcrBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn available_languages(&self) -> Result<Vec<String>, OcrError>;
    fn recognize(&self, frame: &RgbaFrame, language_tag: Option<&str>)
        -> Result<OcrResult, OcrError>;
}

/// Pluggable AI / OpenAPI Translation backend trait.
pub trait TranslateBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn translate_text(&self, req: &TranslationRequest) -> Result<TranslationResult, OcrError>;
    fn translate_image(
        &self,
        frame: &RgbaFrame,
        req: &TranslationRequest,
    ) -> Result<TranslationResult, OcrError>;
}

/// Pluggable Text-to-Speech backend trait (WinRT SpeechSynthesizer offline or custom cloud).
pub trait TtsBackend: Send + Sync {
    fn synthesize(&self, req: &TtsRequest) -> Result<TtsAudioResult, OcrError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_layout_and_punctuation_formatting() {
        let res = OcrResult {
            language_tag: "zh-Hans-CN".into(),
            image_width: 800,
            image_height: 200,
            blocks: vec![OcrBlock {
                bounds: RectF::new(0.0, 0.0, 400.0, 100.0),
                lines: vec![
                    OcrLine {
                        text: "Hello world".into(),
                        bounds: RectF::new(0.0, 0.0, 200.0, 20.0),
                        words: vec![],
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "from Rust!".into(),
                        bounds: RectF::new(0.0, 24.0, 200.0, 20.0),
                        words: vec![],
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "第二段，测试。".into(),
                        bounds: RectF::new(0.0, 80.0, 200.0, 20.0),
                        words: vec![],
                        is_vertical: false,
                    },
                ],
            }],
        };

        let smart = res.format_text(
            OcrLayoutMode::SmartParagraph,
            false,
            PunctuationMode::HalfWidthAscii,
            VerticalOrder::RightToLeft,
        );
        assert_eq!(smart, "Hello world from Rust!\n第二段,测试.");
    }

    #[test]
    fn table_merge_sort_csv_and_formula_delimiters() {
        let mut tbl = TableDocument::new(3, 2);
        tbl.set_cell_text(0, 0, "Name");
        tbl.set_cell_text(0, 1, "Score");
        tbl.set_cell_text(1, 0, "Bob");
        tbl.set_cell_text(1, 1, "90");
        tbl.set_cell_text(2, 0, "Alice");
        tbl.set_cell_text(2, 1, "95");
        assert!(tbl.sort_by_column(0, true));
        assert_eq!(tbl.rows[1][0].text, "Alice");

        assert!(tbl.merge_cells(1, 0, 1, 1));
        assert_eq!(tbl.to_csv(true), "Name,Score\nAlice,Alice\nBob,90");
        assert_eq!(tbl.to_csv(false), "Name,Score\nAlice,\nBob,90");
        assert!(tbl.undo());
        assert!(!tbl.rows[1][1].covered);

        let f = FormulaItem {
            id: 1,
            latex: r"  E = m c^2  ".into(),
            bounds: RectF::default(),
            confidence: 0.99,
        };
        assert_eq!(f.wrap_latex(LatexDelimiter::DoubleDollar, true), "$$E = m c^2$$");
        assert_eq!(f.wrap_latex(LatexDelimiter::Paren, true), r"\(E = m c^2\)");
    }
}
