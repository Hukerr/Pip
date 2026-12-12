//! LaTeX Formula Recognition (`Shift+F` `[PRO/PAID]`), Recursive-Descent Math AST Parser,
//! 7-Format / 7-Delimiter Converter (`LaTeX`, `PlainText`, `MathMl`, `AsciiMath`, `Typst`,
//! `WordEditableEquation` OMML, `FormulaImage` SVG), local OCR math detector, DOCX exporter,
//! and optional VLM / LaTeX-OCR endpoint hook.

use core_types::{
    DocumentBlock, FormulaCopyFormat, FormulaItem, LatexDelimiter, OcrError, OcrResult, RectF,
    RgbaFrame, StructuredDocument,
};
use std::fmt::Write as _;

/// Optional remote VLM / LaTeX-OCR endpoint configuration for formula recognition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormulaEndpointConfig {
    /// OpenAI-compatible multimodal Vision API (`POST /v1/chat/completions` with base64 PNG).
    OpenAiVision {
        endpoint: String,
        api_key: String,
        model: String,
    },
    /// Custom HTTP LaTeX-OCR JSON service (`POST { "image_base64": "..." }` -> `{ "latex": "..." }`).
    CustomLatexOcr {
        endpoint: String,
        api_key: Option<String>,
    },
}

/// Formats a LaTeX expression using any of PixPin's 7 delimiter modes and optional space stripping.
pub fn format_latex_with_delimiter(
    latex: &str,
    delimiter: LatexDelimiter,
    strip_extra_spaces: bool,
) -> String {
    let cleaned = strip_outer_delimiters(latex);
    let item = FormulaItem {
        id: 0,
        latex: cleaned.to_string(),
        bounds: RectF::default(),
        confidence: 1.0,
    };
    item.wrap_latex(delimiter, strip_extra_spaces)
}

/// Converts a LaTeX math string into any of PixPin's 7 copy formats:
/// `LaTeX`, `PlainText`, `MathMl`, `AsciiMath`, `Typst`, `WordEditableEquation` (OMML),
/// and `FormulaImage` (self-contained vector SVG).
pub fn convert_latex_formula(latex: &str, format: FormulaCopyFormat) -> String {
    convert_latex_formula_with_options(latex, format, LatexDelimiter::None, true)
}

/// Converts a LaTeX math string into any of the 7 copy formats with explicit delimiter and
/// space-normalization options (applicable to `FormulaCopyFormat::LaTeX`).
pub fn convert_latex_formula_with_options(
    latex: &str,
    format: FormulaCopyFormat,
    delimiter: LatexDelimiter,
    strip_extra_spaces: bool,
) -> String {
    let inner = strip_outer_delimiters(latex);
    match format {
        FormulaCopyFormat::LaTeX => {
            format_latex_with_delimiter(inner, delimiter, strip_extra_spaces)
        }
        FormulaCopyFormat::PlainText => {
            let ast = parse_latex(inner);
            render_plain_text(&ast)
        }
        FormulaCopyFormat::MathMl => {
            let ast = parse_latex(inner);
            let mut body = String::new();
            render_mathml(&ast, &mut body);
            format!(
                r#"<math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mrow>{body}</mrow></math>"#
            )
        }
        FormulaCopyFormat::AsciiMath => {
            let ast = parse_latex(inner);
            render_asciimath(&ast).trim().to_string()
        }
        FormulaCopyFormat::Typst => {
            let ast = parse_latex(inner);
            let inner_typst = render_typst(&ast);
            format!("$ {} $", inner_typst.trim())
        }
        FormulaCopyFormat::WordEditableEquation => {
            let ast = parse_latex(inner);
            let mut body = String::new();
            render_omml(&ast, &mut body);
            format!(
                r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{body}</m:oMath>"#
            )
        }
        FormulaCopyFormat::FormulaImage => {
            let ast = parse_latex(inner);
            render_svg(&ast)
        }
    }
}

/// Produces an `<m:oMath>...</m:oMath>` element (without outer namespace declarations) ready to
/// embed inside a WordprocessingML `word/document.xml`.
pub(crate) fn latex_to_omml_element(latex: &str) -> String {
    let inner = strip_outer_delimiters(latex);
    let ast = parse_latex(inner);
    let mut body = String::new();
    render_omml(&ast, &mut body);
    format!("<m:oMath>{body}</m:oMath>")
}

/// Exports one or more formulas into a valid Microsoft Word `.docx` document with editable OMML
/// math equations (`<m:oMathPara><m:oMath>...</m:oMath></m:oMathPara>`).
pub fn export_formula_docx_bytes(formulas: &[FormulaItem]) -> Result<Vec<u8>, OcrError> {
    let doc = StructuredDocument {
        title: Some("Formulas".to_string()),
        blocks: formulas
            .iter()
            .cloned()
            .map(DocumentBlock::Formula)
            .collect(),
    };
    crate::table_doc::export_document_docx_bytes(&doc)
}

/// Local offline heuristic formula detector over OCR output (detects LaTeX snippets, Unicode math
/// expressions, and algebraic equations while rejecting Windows paths and normal prose).
pub fn detect_formulas_from_ocr(ocr: &OcrResult) -> Vec<FormulaItem> {
    let mut out = Vec::new();
    let mut next_id = 1u64;

    for block in &ocr.blocks {
        for line in &block.lines {
            let trimmed = line.text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(conf) = formula_confidence(trimmed) {
                let latex = normalize_ocr_math_to_latex(trimmed);
                if !latex.is_empty() {
                    out.push(FormulaItem {
                        id: next_id,
                        latex,
                        bounds: line.bounds,
                        confidence: conf,
                    });
                    next_id += 1;
                }
            }
        }
    }
    out
}

/// Checks whether a text snippet looks like a standalone math formula (used by document layout
/// classification and formula extraction).
pub(crate) fn looks_like_math_expression(text: &str) -> bool {
    formula_confidence(text).is_some()
}

fn formula_confidence(text: &str) -> Option<f32> {
    let s = text.trim();
    if s.len() < 3 || s.len() > 2000 {
        return None;
    }
    // Reject Windows filesystem paths (e.g. `C:\Users\...`) and URLs.
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || (s.len() >= 3
            && s.as_bytes()[0].is_ascii_alphabetic()
            && s.as_bytes()[1] == b':'
            && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/'))
    {
        return None;
    }

    // Explicit LaTeX delimiters or core commands.
    if (s.starts_with("$$") && s.ends_with("$$"))
        || (s.starts_with('$') && s.ends_with('$') && s.len() > 2)
        || (s.starts_with(r"\(") && s.ends_with(r"\)"))
        || (s.starts_with(r"\[") && s.ends_with(r"\]"))
        || s.contains(r"\begin{")
        || s.contains(r"\frac")
        || s.contains(r"\sqrt")
        || s.contains(r"\sum")
        || s.contains(r"\int")
        || s.contains(r"\alpha")
        || s.contains(r"\beta")
        || s.contains(r"\lim")
    {
        return Some(0.96);
    }

    // Count mathematical signals vs natural language words.
    let mut math_symbols = 0u32;
    let mut greek_or_ops = 0u32;
    let mut has_equals = false;
    let mut has_caret_or_sup = false;

    for c in s.chars() {
        match c {
            '∑' | '∏' | '∫' | '∬' | '∮' | '√' | '±' | '∓' | '≤' | '≥' | '≠' | '≈' | '≡' | '∞'
            | '∂' | '∇' | '∀' | '∃' | '∈' | '∉' | '⊂' | '⊆' | '∪' | '∩' | '→' | '⇒' | '⇔'
            | '×' | '÷' | '·' => {
                math_symbols += 2;
                greek_or_ops += 1;
            }
            'α'..='ω' | 'Α'..='Ω' => {
                math_symbols += 1;
                greek_or_ops += 1;
            }
            '⁰' | '¹' | '²' | '³' | '⁴' | '⁵' | '⁶' | '⁷' | '⁸' | '⁹' | '₀' | '₁' | '₂' | '₃'
            | '^' => {
                math_symbols += 1;
                has_caret_or_sup = true;
            }
            '=' => {
                has_equals = true;
                math_symbols += 1;
            }
            '+' | '-' | '*' | '/' | '<' | '>' => {
                math_symbols += 1;
            }
            _ => {}
        }
    }

    // Reject prose lines containing many CJK words or long natural English sentences.
    let cjk_count = s
        .chars()
        .filter(|&c| (0x4E00..=0x9FFF).contains(&(c as u32)))
        .count();
    if cjk_count >= 4 {
        return None;
    }
    let long_alpha_words = s
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| w.len() >= 5 && !is_math_function_name(w))
        .count();
    if long_alpha_words >= 3 {
        return None;
    }

    if greek_or_ops >= 1 && math_symbols >= 2 {
        return Some(0.88);
    }
    if has_equals && (has_caret_or_sup || math_symbols >= 2) && s.len() <= 120 {
        return Some(0.82);
    }
    None
}

fn is_math_function_name(w: &str) -> bool {
    matches!(
        w.to_ascii_lowercase().as_str(),
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "log"
            | "ln"
            | "exp"
            | "lim"
            | "max"
            | "min"
            | "sup"
            | "inf"
            | "det"
            | "dim"
            | "gcd"
            | "mod"
            | "sqrt"
            | "frac"
            | "alpha"
            | "beta"
            | "gamma"
            | "delta"
            | "theta"
            | "lambda"
            | "sigma"
            | "omega"
    )
}

/// Converts OCR Unicode math characters into clean LaTeX syntax.
pub(crate) fn normalize_ocr_math_to_latex(input: &str) -> String {
    let stripped = strip_outer_delimiters(input);
    let mut out = String::with_capacity(stripped.len() + 16);
    for c in stripped.chars() {
        match c {
            '±' => out.push_str(r"\pm "),
            '∓' => out.push_str(r"\mp "),
            '×' => out.push_str(r"\times "),
            '÷' => out.push_str(r"\div "),
            '·' => out.push_str(r"\cdot "),
            '≤' => out.push_str(r"\leq "),
            '≥' => out.push_str(r"\geq "),
            '≠' => out.push_str(r"\neq "),
            '≈' => out.push_str(r"\approx "),
            '≡' => out.push_str(r"\equiv "),
            '∞' => out.push_str(r"\infty "),
            '∑' => out.push_str(r"\sum "),
            '∏' => out.push_str(r"\prod "),
            '∫' => out.push_str(r"\int "),
            '√' => out.push_str(r"\sqrt"),
            '∂' => out.push_str(r"\partial "),
            '∇' => out.push_str(r"\nabla "),
            '∀' => out.push_str(r"\forall "),
            '∃' => out.push_str(r"\exists "),
            '∈' => out.push_str(r"\in "),
            '∉' => out.push_str(r"\notin "),
            '⊂' => out.push_str(r"\subset "),
            '⊆' => out.push_str(r"\subseteq "),
            '∪' => out.push_str(r"\cup "),
            '∩' => out.push_str(r"\cap "),
            '→' => out.push_str(r"\rightarrow "),
            '⇒' => out.push_str(r"\Rightarrow "),
            '↔' => out.push_str(r"\leftrightarrow "),
            '⇔' => out.push_str(r"\Leftrightarrow "),
            'α' => out.push_str(r"\alpha "),
            'β' => out.push_str(r"\beta "),
            'γ' => out.push_str(r"\gamma "),
            'δ' => out.push_str(r"\delta "),
            'ε' | 'ϵ' => out.push_str(r"\epsilon "),
            'θ' => out.push_str(r"\theta "),
            'λ' => out.push_str(r"\lambda "),
            'μ' => out.push_str(r"\mu "),
            'π' => out.push_str(r"\pi "),
            'ρ' => out.push_str(r"\rho "),
            'σ' => out.push_str(r"\sigma "),
            'τ' => out.push_str(r"\tau "),
            'φ' | 'ϕ' => out.push_str(r"\phi "),
            'ω' => out.push_str(r"\omega "),
            'Δ' => out.push_str(r"\Delta "),
            'Σ' => out.push_str(r"\Sigma "),
            'Ω' => out.push_str(r"\Omega "),
            '⁰' => out.push_str("^0"),
            '¹' => out.push_str("^1"),
            '²' => out.push_str("^2"),
            '³' => out.push_str("^3"),
            '⁴' => out.push_str("^4"),
            '⁵' => out.push_str("^5"),
            '⁶' => out.push_str("^6"),
            '⁷' => out.push_str("^7"),
            '⁸' => out.push_str("^8"),
            '⁹' => out.push_str("^9"),
            '₀' => out.push_str("_0"),
            '₁' => out.push_str("_1"),
            '₂' => out.push_str("_2"),
            '₃' => out.push_str("_3"),
            '₄' => out.push_str("_4"),
            '₅' => out.push_str("_5"),
            '₆' => out.push_str("_6"),
            '₇' => out.push_str("_7"),
            '₈' => out.push_str("_8"),
            '₉' => out.push_str("_9"),
            _ => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Optional VLM / LaTeX-OCR remote formula recognizer using native WinHTTP + pure-Rust PNG encoding.
pub fn recognize_formulas_via_endpoint(
    frame: &RgbaFrame,
    config: &FormulaEndpointConfig,
) -> Result<Vec<FormulaItem>, OcrError> {
    let png_bytes = crate::table_doc::encode_rgba_stored_png(frame)?;
    let b64 = crate::translate_tts::base64_encode(&png_bytes);
    let bounds = RectF::new(0.0, 0.0, frame.width as f32, frame.height as f32);

    match config {
        FormulaEndpointConfig::OpenAiVision {
            endpoint,
            api_key,
            model,
        } => {
            let url = if endpoint.ends_with("/chat/completions") {
                endpoint.clone()
            } else {
                format!("{}/v1/chat/completions", endpoint.trim_end_matches('/'))
            };
            let body = format!(
                r#"{{"model":{},"messages":[{{"role":"user","content":[{{"type":"text","text":"Transcribe all mathematical formulas in this image as pure LaTeX, one formula per line without markdown fences."}},{{"type":"image_url","image_url":{{"url":"data:image/png;base64,{}"}}}}]}}],"temperature":0}}"#,
                crate::translate_tts::json_quote(model),
                b64
            );
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !api_key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
            }
            let resp = crate::translate_tts::winhttp_post(&url, &headers, body.as_bytes())?;
            let content = crate::translate_tts::extract_openai_message_content(&resp)?;
            Ok(split_latex_lines_to_items(&content, bounds))
        }
        FormulaEndpointConfig::CustomLatexOcr { endpoint, api_key } => {
            let body = format!(
                r#"{{"image_base64":{}}}"#,
                crate::translate_tts::json_quote(&b64)
            );
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if let Some(key) = api_key
                && !key.is_empty()
            {
                headers.push(("Authorization".to_string(), format!("Bearer {key}")));
            }
            let resp = crate::translate_tts::winhttp_post(endpoint, &headers, body.as_bytes())?;
            let parsed = crate::translate_tts::parse_json_value(&resp)
                .map_err(|e| OcrError::Network(format!("Invalid LaTeX-OCR JSON: {e}")))?;
            let latex = parsed
                .get_str("latex")
                .or_else(|| parsed.get_str("result"))
                .or_else(|| parsed.get_str("text"))
                .ok_or_else(|| {
                    OcrError::RecognitionFailed("Response missing `latex`/`result` field".into())
                })?;
            Ok(split_latex_lines_to_items(latex, bounds))
        }
    }
}

fn split_latex_lines_to_items(text: &str, bounds: RectF) -> Vec<FormulaItem> {
    let mut items = Vec::new();
    let mut id = 1u64;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        let clean = strip_outer_delimiters(trimmed);
        if !clean.is_empty() {
            items.push(FormulaItem {
                id,
                latex: clean.to_string(),
                bounds,
                confidence: 0.95,
            });
            id += 1;
        }
    }
    items
}

pub(crate) fn strip_outer_delimiters(input: &str) -> &str {
    let mut s = input.trim();
    loop {
        if let Some(inner) = s.strip_prefix("$$").and_then(|x| x.strip_suffix("$$")) {
            s = inner.trim();
        } else if let Some(inner) = s.strip_prefix('$').and_then(|x| x.strip_suffix('$')) {
            s = inner.trim();
        } else if let Some(inner) = s.strip_prefix(r"\[").and_then(|x| x.strip_suffix(r"\]")) {
            s = inner.trim();
        } else if let Some(inner) = s.strip_prefix(r"\(").and_then(|x| x.strip_suffix(r"\)")) {
            s = inner.trim();
        } else if let Some(inner) = s
            .strip_prefix(r"\begin{equation*}")
            .and_then(|x| x.strip_suffix(r"\end{equation*}"))
        {
            s = inner.trim();
        } else if let Some(inner) = s
            .strip_prefix(r"\begin{equation}")
            .and_then(|x| x.strip_suffix(r"\end{equation}"))
        {
            s = inner.trim();
        } else {
            break;
        }
    }
    s
}

// ============================================================================
// Recursive-Descent LaTeX Math Tokenizer & AST Parser
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Command(String),
    Number(String),
    Char(char),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Caret,
    Underscore,
    Ampersand,
    DoubleBackslash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccentKind {
    Hat,
    Bar,
    Vec,
    Tilde,
    Dot,
    DDot,
}

#[derive(Debug, Clone, PartialEq)]
enum MathNode {
    Seq(Vec<MathNode>),
    Number(String),
    Ident(String),
    Func(String),
    Text(String),
    Symbol(String), // canonical LaTeX command name or raw operator char
    Frac {
        num: Box<MathNode>,
        den: Box<MathNode>,
    },
    Sqrt {
        degree: Option<Box<MathNode>>,
        body: Box<MathNode>,
    },
    Script {
        base: Box<MathNode>,
        sub: Option<Box<MathNode>>,
        sup: Option<Box<MathNode>>,
    },
    Delim {
        left: String,
        right: String,
        body: Box<MathNode>,
    },
    Accent {
        kind: AccentKind,
        body: Box<MathNode>,
    },
    Matrix {
        env: String,
        rows: Vec<Vec<MathNode>>,
    },
}

fn tokenize(input: &str) -> Vec<Token> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '{' => {
                tokens.push(Token::LBrace);
                i += 1;
            }
            '}' => {
                tokens.push(Token::RBrace);
                i += 1;
            }
            '[' => {
                tokens.push(Token::LBracket);
                i += 1;
            }
            ']' => {
                tokens.push(Token::RBracket);
                i += 1;
            }
            '^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            '_' => {
                tokens.push(Token::Underscore);
                i += 1;
            }
            '&' => {
                tokens.push(Token::Ampersand);
                i += 1;
            }
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    break;
                }
                if chars[i] == '\\' {
                    tokens.push(Token::DoubleBackslash);
                    i += 1;
                } else if chars[i].is_ascii_alphabetic() {
                    let start = i;
                    while i < chars.len() && chars[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let cmd: String = chars[start..i].iter().collect();
                    tokens.push(Token::Command(cmd));
                } else {
                    let sym = chars[i];
                    i += 1;
                    // Spacing commands like `\,`, `\;`, `\!`, `\ `
                    if matches!(sym, ',' | ';' | ':' | '!' | ' ') {
                        continue;
                    }
                    tokens.push(Token::Command(sym.to_string()));
                }
            }
            '0'..='9' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_digit()
                        || (chars[i] == '.'
                            && i + 1 < chars.len()
                            && chars[i + 1].is_ascii_digit()))
                {
                    i += 1;
                }
                let num: String = chars[start..i].iter().collect();
                tokens.push(Token::Number(num));
            }
            _ => {
                tokens.push(Token::Char(c));
                i += 1;
            }
        }
    }
    tokens
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let t = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn parse_seq_until<F: Fn(&Token) -> bool>(&mut self, stop: F) -> MathNode {
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            if stop(tok) {
                break;
            }
            if let Some(node) = self.parse_scripted_atom() {
                items.push(node);
            } else {
                self.pos += 1;
            }
        }
        match items.len() {
            0 => MathNode::Seq(Vec::new()),
            1 => items.pop().unwrap(),
            _ => MathNode::Seq(items),
        }
    }

    fn parse_scripted_atom(&mut self) -> Option<MathNode> {
        let base = self.parse_atom()?;
        let mut sub: Option<Box<MathNode>> = None;
        let mut sup: Option<Box<MathNode>> = None;

        loop {
            match self.peek() {
                Some(Token::Underscore) => {
                    self.next();
                    let arg = self.parse_arg();
                    sub = Some(Box::new(arg));
                }
                Some(Token::Caret) => {
                    self.next();
                    let arg = self.parse_arg();
                    sup = Some(Box::new(arg));
                }
                _ => break,
            }
        }

        if sub.is_some() || sup.is_some() {
            Some(MathNode::Script {
                base: Box::new(base),
                sub,
                sup,
            })
        } else {
            Some(base)
        }
    }

    fn parse_arg(&mut self) -> MathNode {
        match self.peek() {
            Some(Token::LBrace) => {
                self.next();
                let inner = self.parse_seq_until(|t| matches!(t, Token::RBrace));
                if matches!(self.peek(), Some(Token::RBrace)) {
                    self.next();
                }
                inner
            }
            _ => self.parse_atom().unwrap_or_else(|| MathNode::Seq(Vec::new())),
        }
    }

    fn parse_raw_group_text(&mut self) -> String {
        if !matches!(self.peek(), Some(Token::LBrace)) {
            return match self.next() {
                Some(Token::Char(c)) => c.to_string(),
                Some(Token::Number(n)) => n,
                Some(Token::Command(c)) => c,
                _ => String::new(),
            };
        }
        self.next(); // consume '{'
        let mut out = String::new();
        let mut depth = 1usize;
        while let Some(tok) = self.next() {
            match tok {
                Token::LBrace => {
                    depth += 1;
                    out.push('{');
                }
                Token::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push('}');
                }
                Token::Char(c) => out.push(c),
                Token::Number(n) => out.push_str(&n),
                Token::Command(cmd) => {
                    if let Some(sym) = lookup_symbol(&cmd) {
                        out.push_str(sym.unicode);
                    } else {
                        out.push_str(&cmd);
                    }
                }
                Token::LBracket => out.push('['),
                Token::RBracket => out.push(']'),
                Token::Caret => out.push('^'),
                Token::Underscore => out.push('_'),
                Token::Ampersand => out.push('&'),
                Token::DoubleBackslash => out.push(' '),
            }
        }
        out
    }

    fn parse_delim_token(&mut self) -> String {
        match self.next() {
            Some(Token::Char('.')) => String::new(),
            Some(Token::Char(c)) => c.to_string(),
            Some(Token::LBracket) => "[".to_string(),
            Some(Token::RBracket) => "]".to_string(),
            Some(Token::Command(cmd)) => match cmd.as_str() {
                "{" | "lbrace" => "{".to_string(),
                "}" | "rbrace" => "}".to_string(),
                "|" | "Vert" => "‖".to_string(),
                "vert" => "|".to_string(),
                "langle" => "⟨".to_string(),
                "rangle" => "⟩".to_string(),
                "lfloor" => "⌊".to_string(),
                "rfloor" => "⌋".to_string(),
                "lceil" => "⌈".to_string(),
                "rceil" => "⌉".to_string(),
                _ => cmd,
            },
            _ => String::new(),
        }
    }

    fn parse_atom(&mut self) -> Option<MathNode> {
        let tok = self.next()?;
        match tok {
            Token::LBrace => {
                let inner = self.parse_seq_until(|t| matches!(t, Token::RBrace));
                if matches!(self.peek(), Some(Token::RBrace)) {
                    self.next();
                }
                Some(inner)
            }
            Token::Number(n) => Some(MathNode::Number(n)),
            Token::LBracket => Some(MathNode::Symbol("[".into())),
            Token::RBracket => Some(MathNode::Symbol("]".into())),
            Token::Char(c) => {
                if c.is_alphabetic() {
                    Some(MathNode::Ident(c.to_string()))
                } else {
                    Some(MathNode::Symbol(c.to_string()))
                }
            }
            Token::Command(cmd) => self.parse_command(cmd),
            Token::RBrace | Token::Caret | Token::Underscore | Token::Ampersand | Token::DoubleBackslash => {
                None
            }
        }
    }

    fn parse_command(&mut self, cmd: String) -> Option<MathNode> {
        match cmd.as_str() {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_arg();
                let den = self.parse_arg();
                Some(MathNode::Frac {
                    num: Box::new(num),
                    den: Box::new(den),
                })
            }
            "sqrt" => {
                let degree = if matches!(self.peek(), Some(Token::LBracket)) {
                    self.next();
                    let deg = self.parse_seq_until(|t| matches!(t, Token::RBracket));
                    if matches!(self.peek(), Some(Token::RBracket)) {
                        self.next();
                    }
                    Some(Box::new(deg))
                } else {
                    None
                };
                let body = self.parse_arg();
                Some(MathNode::Sqrt {
                    degree,
                    body: Box::new(body),
                })
            }
            "left" => {
                let left = self.parse_delim_token();
                let body = self.parse_seq_until(|t| {
                    matches!(t, Token::Command(c) if c == "right")
                });
                let right = if matches!(self.peek(), Some(Token::Command(c)) if c == "right") {
                    self.next();
                    self.parse_delim_token()
                } else {
                    String::new()
                };
                Some(MathNode::Delim {
                    left,
                    right,
                    body: Box::new(body),
                })
            }
            "text" | "textrm" | "mathrm" | "operatorname" => {
                let txt = self.parse_raw_group_text();
                Some(MathNode::Text(txt))
            }
            "mathbf" | "boldsymbol" | "mathbb" | "mathcal" | "mathit" | "mathsf" => {
                Some(self.parse_arg())
            }
            "hat" | "widehat" => Some(MathNode::Accent {
                kind: AccentKind::Hat,
                body: Box::new(self.parse_arg()),
            }),
            "bar" | "overline" => Some(MathNode::Accent {
                kind: AccentKind::Bar,
                body: Box::new(self.parse_arg()),
            }),
            "vec" | "overrightarrow" => Some(MathNode::Accent {
                kind: AccentKind::Vec,
                body: Box::new(self.parse_arg()),
            }),
            "tilde" | "widetilde" => Some(MathNode::Accent {
                kind: AccentKind::Tilde,
                body: Box::new(self.parse_arg()),
            }),
            "dot" => Some(MathNode::Accent {
                kind: AccentKind::Dot,
                body: Box::new(self.parse_arg()),
            }),
            "ddot" => Some(MathNode::Accent {
                kind: AccentKind::DDot,
                body: Box::new(self.parse_arg()),
            }),
            "begin" => {
                let env = self.parse_raw_group_text();
                let mut rows: Vec<Vec<MathNode>> = Vec::new();
                let mut cur_row: Vec<MathNode> = Vec::new();
                loop {
                    let cell = self.parse_seq_until(|t| {
                        matches!(
                            t,
                            Token::Ampersand | Token::DoubleBackslash
                        ) || matches!(t, Token::Command(c) if c == "end")
                    });
                    cur_row.push(cell);
                    match self.peek() {
                        Some(Token::Ampersand) => {
                            self.next();
                        }
                        Some(Token::DoubleBackslash) => {
                            self.next();
                            rows.push(std::mem::take(&mut cur_row));
                        }
                        Some(Token::Command(c)) if c == "end" => {
                            self.next();
                            let _ = self.parse_raw_group_text();
                            if !cur_row.is_empty() {
                                rows.push(cur_row);
                            }
                            break;
                        }
                        _ => {
                            if !cur_row.is_empty() {
                                rows.push(cur_row);
                            }
                            break;
                        }
                    }
                }
                Some(MathNode::Matrix { env, rows })
            }
            // Sizing / styling no-ops.
            "displaystyle" | "textstyle" | "scriptstyle" | "limits" | "nolimits" | "quad"
            | "qquad" | "big" | "Big" | "bigg" | "Bigg" => Some(MathNode::Seq(Vec::new())),
            // Standard named math functions.
            "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "arcsin" | "arccos" | "arctan"
            | "sinh" | "cosh" | "tanh" | "log" | "ln" | "exp" | "lim" | "max" | "min"
            | "sup" | "inf" | "det" | "dim" | "gcd" | "arg" | "deg" | "Pr" => {
                Some(MathNode::Func(cmd))
            }
            _ => Some(MathNode::Symbol(cmd)),
        }
    }
}

fn parse_latex(latex: &str) -> MathNode {
    let tokens = tokenize(latex);
    let mut parser = Parser::new(tokens);
    parser.parse_seq_until(|_| false)
}

// ============================================================================
// Comprehensive Math Symbol Dictionary
// ============================================================================

struct SymbolInfo {
    unicode: &'static str,
    is_ident: bool, // `<mi>` vs `<mo>` in MathML
    asciimath: &'static str,
    typst: &'static str,
    is_nary: bool,
}

fn lookup_symbol(sym: &str) -> Option<SymbolInfo> {
    let info = match sym {
        // Greek lowercase
        "alpha" => SymbolInfo { unicode: "α", is_ident: true, asciimath: "alpha", typst: "alpha", is_nary: false },
        "beta" => SymbolInfo { unicode: "β", is_ident: true, asciimath: "beta", typst: "beta", is_nary: false },
        "gamma" => SymbolInfo { unicode: "γ", is_ident: true, asciimath: "gamma", typst: "gamma", is_nary: false },
        "delta" => SymbolInfo { unicode: "δ", is_ident: true, asciimath: "delta", typst: "delta", is_nary: false },
        "epsilon" | "varepsilon" => SymbolInfo { unicode: "ε", is_ident: true, asciimath: "epsilon", typst: "epsilon", is_nary: false },
        "zeta" => SymbolInfo { unicode: "ζ", is_ident: true, asciimath: "zeta", typst: "zeta", is_nary: false },
        "eta" => SymbolInfo { unicode: "η", is_ident: true, asciimath: "eta", typst: "eta", is_nary: false },
        "theta" | "vartheta" => SymbolInfo { unicode: "θ", is_ident: true, asciimath: "theta", typst: "theta", is_nary: false },
        "iota" => SymbolInfo { unicode: "ι", is_ident: true, asciimath: "iota", typst: "iota", is_nary: false },
        "kappa" => SymbolInfo { unicode: "κ", is_ident: true, asciimath: "kappa", typst: "kappa", is_nary: false },
        "lambda" => SymbolInfo { unicode: "λ", is_ident: true, asciimath: "lambda", typst: "lambda", is_nary: false },
        "mu" => SymbolInfo { unicode: "μ", is_ident: true, asciimath: "mu", typst: "mu", is_nary: false },
        "nu" => SymbolInfo { unicode: "ν", is_ident: true, asciimath: "nu", typst: "nu", is_nary: false },
        "xi" => SymbolInfo { unicode: "ξ", is_ident: true, asciimath: "xi", typst: "xi", is_nary: false },
        "pi" | "varpi" => SymbolInfo { unicode: "π", is_ident: true, asciimath: "pi", typst: "pi", is_nary: false },
        "rho" | "varrho" => SymbolInfo { unicode: "ρ", is_ident: true, asciimath: "rho", typst: "rho", is_nary: false },
        "sigma" | "varsigma" => SymbolInfo { unicode: "σ", is_ident: true, asciimath: "sigma", typst: "sigma", is_nary: false },
        "tau" => SymbolInfo { unicode: "τ", is_ident: true, asciimath: "tau", typst: "tau", is_nary: false },
        "upsilon" => SymbolInfo { unicode: "υ", is_ident: true, asciimath: "upsilon", typst: "upsilon", is_nary: false },
        "phi" | "varphi" => SymbolInfo { unicode: "φ", is_ident: true, asciimath: "phi", typst: "phi", is_nary: false },
        "chi" => SymbolInfo { unicode: "χ", is_ident: true, asciimath: "chi", typst: "chi", is_nary: false },
        "psi" => SymbolInfo { unicode: "ψ", is_ident: true, asciimath: "psi", typst: "psi", is_nary: false },
        "omega" => SymbolInfo { unicode: "ω", is_ident: true, asciimath: "omega", typst: "omega", is_nary: false },
        // Greek uppercase
        "Gamma" => SymbolInfo { unicode: "Γ", is_ident: true, asciimath: "Gamma", typst: "Gamma", is_nary: false },
        "Delta" => SymbolInfo { unicode: "Δ", is_ident: true, asciimath: "Delta", typst: "Delta", is_nary: false },
        "Theta" => SymbolInfo { unicode: "Θ", is_ident: true, asciimath: "Theta", typst: "Theta", is_nary: false },
        "Lambda" => SymbolInfo { unicode: "Λ", is_ident: true, asciimath: "Lambda", typst: "Lambda", is_nary: false },
        "Xi" => SymbolInfo { unicode: "Ξ", is_ident: true, asciimath: "Xi", typst: "Xi", is_nary: false },
        "Pi" => SymbolInfo { unicode: "Π", is_ident: true, asciimath: "Pi", typst: "Pi", is_nary: false },
        "Sigma" => SymbolInfo { unicode: "Σ", is_ident: true, asciimath: "Sigma", typst: "Sigma", is_nary: false },
        "Phi" => SymbolInfo { unicode: "Φ", is_ident: true, asciimath: "Phi", typst: "Phi", is_nary: false },
        "Psi" => SymbolInfo { unicode: "Ψ", is_ident: true, asciimath: "Psi", typst: "Psi", is_nary: false },
        "Omega" => SymbolInfo { unicode: "Ω", is_ident: true, asciimath: "Omega", typst: "Omega", is_nary: false },
        // Big N-ary operators
        "sum" => SymbolInfo { unicode: "∑", is_ident: false, asciimath: "sum", typst: "sum", is_nary: true },
        "prod" => SymbolInfo { unicode: "∏", is_ident: false, asciimath: "prod", typst: "product", is_nary: true },
        "int" => SymbolInfo { unicode: "∫", is_ident: false, asciimath: "int", typst: "integral", is_nary: true },
        "iint" => SymbolInfo { unicode: "∬", is_ident: false, asciimath: "iint", typst: "integral.double", is_nary: true },
        "oint" => SymbolInfo { unicode: "∮", is_ident: false, asciimath: "oint", typst: "integral.cont", is_nary: true },
        "bigcup" => SymbolInfo { unicode: "⋃", is_ident: false, asciimath: "uuu", typst: "union.big", is_nary: true },
        "bigcap" => SymbolInfo { unicode: "⋂", is_ident: false, asciimath: "nnn", typst: "sect.big", is_nary: true },
        // Arithmetic & relations
        "pm" => SymbolInfo { unicode: "±", is_ident: false, asciimath: "+-", typst: "plus.minus", is_nary: false },
        "mp" => SymbolInfo { unicode: "∓", is_ident: false, asciimath: "-+", typst: "minus.plus", is_nary: false },
        "times" => SymbolInfo { unicode: "×", is_ident: false, asciimath: "xx", typst: "times", is_nary: false },
        "div" => SymbolInfo { unicode: "÷", is_ident: false, asciimath: "-:", typst: "div", is_nary: false },
        "cdot" => SymbolInfo { unicode: "·", is_ident: false, asciimath: "*", typst: "dot", is_nary: false },
        "ast" => SymbolInfo { unicode: "∗", is_ident: false, asciimath: "**", typst: "ast", is_nary: false },
        "circ" => SymbolInfo { unicode: "∘", is_ident: false, asciimath: "@", typst: "circle.tiny", is_nary: false },
        "leq" | "le" => SymbolInfo { unicode: "≤", is_ident: false, asciimath: "<=", typst: "<=", is_nary: false },
        "geq" | "ge" => SymbolInfo { unicode: "≥", is_ident: false, asciimath: ">=", typst: ">=", is_nary: false },
        "neq" | "ne" => SymbolInfo { unicode: "≠", is_ident: false, asciimath: "!=", typst: "!=", is_nary: false },
        "approx" => SymbolInfo { unicode: "≈", is_ident: false, asciimath: "~~", typst: "approx", is_nary: false },
        "equiv" => SymbolInfo { unicode: "≡", is_ident: false, asciimath: "-=", typst: "equiv", is_nary: false },
        "sim" => SymbolInfo { unicode: "∼", is_ident: false, asciimath: "~", typst: "tilde.op", is_nary: false },
        "propto" => SymbolInfo { unicode: "∝", is_ident: false, asciimath: "prop", typst: "prop", is_nary: false },
        "ll" => SymbolInfo { unicode: "≪", is_ident: false, asciimath: "<<", typst: "lt.double", is_nary: false },
        "gg" => SymbolInfo { unicode: "≫", is_ident: false, asciimath: ">>", typst: "gt.double", is_nary: false },
        // Calculus, logic & sets
        "infty" => SymbolInfo { unicode: "∞", is_ident: true, asciimath: "oo", typst: "infinity", is_nary: false },
        "partial" => SymbolInfo { unicode: "∂", is_ident: false, asciimath: "del", typst: "diff", is_nary: false },
        "nabla" => SymbolInfo { unicode: "∇", is_ident: false, asciimath: "grad", typst: "nabla", is_nary: false },
        "forall" => SymbolInfo { unicode: "∀", is_ident: false, asciimath: "AA", typst: "forall", is_nary: false },
        "exists" => SymbolInfo { unicode: "∃", is_ident: false, asciimath: "EE", typst: "exists", is_nary: false },
        "in" => SymbolInfo { unicode: "∈", is_ident: false, asciimath: "in", typst: "in", is_nary: false },
        "notin" => SymbolInfo { unicode: "∉", is_ident: false, asciimath: "!in", typst: "in.not", is_nary: false },
        "subset" => SymbolInfo { unicode: "⊂", is_ident: false, asciimath: "sub", typst: "subset", is_nary: false },
        "subseteq" => SymbolInfo { unicode: "⊆", is_ident: false, asciimath: "sube", typst: "subset.eq", is_nary: false },
        "supset" => SymbolInfo { unicode: "⊃", is_ident: false, asciimath: "sup", typst: "supset", is_nary: false },
        "supseteq" => SymbolInfo { unicode: "⊇", is_ident: false, asciimath: "supe", typst: "supset.eq", is_nary: false },
        "cup" => SymbolInfo { unicode: "∪", is_ident: false, asciimath: "uu", typst: "union", is_nary: false },
        "cap" => SymbolInfo { unicode: "∩", is_ident: false, asciimath: "nn", typst: "sect", is_nary: false },
        "emptyset" | "varnothing" => SymbolInfo { unicode: "∅", is_ident: true, asciimath: "O/", typst: "emptyset", is_nary: false },
        "neg" | "lnot" => SymbolInfo { unicode: "¬", is_ident: false, asciimath: "not", typst: "not", is_nary: false },
        "land" | "wedge" => SymbolInfo { unicode: "∧", is_ident: false, asciimath: "^^", typst: "and", is_nary: false },
        "lor" | "vee" => SymbolInfo { unicode: "∨", is_ident: false, asciimath: "vv", typst: "or", is_nary: false },
        "perp" => SymbolInfo { unicode: "⊥", is_ident: false, asciimath: "_|_", typst: "perp", is_nary: false },
        "angle" => SymbolInfo { unicode: "∠", is_ident: false, asciimath: "/_", typst: "angle", is_nary: false },
        "degree" => SymbolInfo { unicode: "°", is_ident: false, asciimath: "deg", typst: "degree", is_nary: false },
        // Arrows
        "rightarrow" | "to" => SymbolInfo { unicode: "→", is_ident: false, asciimath: "->", typst: "arrow.r", is_nary: false },
        "leftarrow" | "gets" => SymbolInfo { unicode: "←", is_ident: false, asciimath: "<-", typst: "arrow.l", is_nary: false },
        "leftrightarrow" => SymbolInfo { unicode: "↔", is_ident: false, asciimath: "<->", typst: "arrow.l.r", is_nary: false },
        "Rightarrow" | "implies" => SymbolInfo { unicode: "⇒", is_ident: false, asciimath: "=>", typst: "arrow.r.double", is_nary: false },
        "Leftarrow" => SymbolInfo { unicode: "⇐", is_ident: false, asciimath: "<=", typst: "arrow.l.double", is_nary: false },
        "Leftrightarrow" | "iff" => SymbolInfo { unicode: "⇔", is_ident: false, asciimath: "<=>", typst: "arrow.l.r.double", is_nary: false },
        "mapsto" => SymbolInfo { unicode: "↦", is_ident: false, asciimath: "|->", typst: "arrow.r.bar", is_nary: false },
        // Dots & misc
        "dots" | "ldots" => SymbolInfo { unicode: "…", is_ident: false, asciimath: "...", typst: "dots.h", is_nary: false },
        "cdots" => SymbolInfo { unicode: "⋯", is_ident: false, asciimath: "cdots", typst: "dots.c", is_nary: false },
        "vdots" => SymbolInfo { unicode: "⋮", is_ident: false, asciimath: "vdots", typst: "dots.v", is_nary: false },
        "ddots" => SymbolInfo { unicode: "⋱", is_ident: false, asciimath: "ddots", typst: "dots.down", is_nary: false },
        "{" => SymbolInfo { unicode: "{", is_ident: false, asciimath: "{", typst: "{", is_nary: false },
        "}" => SymbolInfo { unicode: "}", is_ident: false, asciimath: "}", typst: "}", is_nary: false },
        "%" => SymbolInfo { unicode: "%", is_ident: false, asciimath: "%", typst: "%", is_nary: false },
        _ => return None,
    };
    Some(info)
}

fn is_binary_op_str(s: &str) -> bool {
    matches!(
        s,
        "+" | "-" | "=" | "<" | ">" | "pm" | "mp" | "times" | "div" | "cdot" | "leq" | "le"
            | "geq" | "ge" | "neq" | "ne" | "approx" | "equiv" | "in" | "notin" | "subset"
            | "subseteq" | "cup" | "cap" | "rightarrow" | "to" | "Rightarrow" | "iff"
            | "Leftrightarrow" | "leftrightarrow"
    )
}

// ============================================================================
// Target 2: PlainText (Clean Readable Unicode Math)
// ============================================================================

fn render_plain_text(node: &MathNode) -> String {
    match node {
        MathNode::Seq(items) => {
            let mut out = String::new();
            for (idx, item) in items.iter().enumerate() {
                let piece = render_plain_text(item);
                if piece.is_empty() {
                    continue;
                }
                let is_op = matches!(item, MathNode::Symbol(s) if is_binary_op_str(s));
                let is_unary_minus = idx == 0 && matches!(item, MathNode::Symbol(s) if s == "-" || s == "+");
                if is_op && !is_unary_minus {
                    if !out.ends_with(' ') && !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(&piece);
                    out.push(' ');
                } else {
                    if idx > 0
                        && matches!(items[idx - 1], MathNode::Func(_))
                        && !piece.starts_with('(')
                    {
                        out.push(' ');
                    }
                    out.push_str(&piece);
                }
            }
            out.trim().to_string()
        }
        MathNode::Number(n) | MathNode::Ident(n) | MathNode::Text(n) | MathNode::Func(n) => {
            n.clone()
        }
        MathNode::Symbol(s) => lookup_symbol(s)
            .map(|i| i.unicode.to_string())
            .unwrap_or_else(|| s.clone()),
        MathNode::Frac { num, den } => {
            let ns = render_plain_text(num);
            let ds = render_plain_text(den);
            let n_wrap = needs_plain_parens(num, &ns);
            let d_wrap = needs_plain_parens(den, &ds);
            format!(
                "{}/{}",
                if n_wrap { format!("({ns})") } else { ns },
                if d_wrap { format!("({ds})") } else { ds }
            )
        }
        MathNode::Sqrt { degree, body } => {
            let bs = render_plain_text(body);
            let prefix = match degree {
                Some(d) => {
                    let ds = render_plain_text(d);
                    to_unicode_superscript(&ds).unwrap_or_else(|| format!("{ds}"))
                }
                None => String::new(),
            };
            if is_simple_atom(body) {
                format!("{prefix}√{bs}")
            } else {
                format!("{prefix}√({bs})")
            }
        }
        MathNode::Script { base, sub, sup } => {
            let mut out = render_plain_text(base);
            if let Some(sb) = sub {
                let s = render_plain_text(sb);
                if let Some(uni) = to_unicode_subscript(&s) {
                    out.push_str(&uni);
                } else if is_simple_atom(sb) {
                    out.push('_');
                    out.push_str(&s);
                } else {
                    let _ = write!(out, "_({s})");
                }
            }
            if let Some(sp) = sup {
                let s = render_plain_text(sp);
                if let Some(uni) = to_unicode_superscript(&s) {
                    out.push_str(&uni);
                } else if is_simple_atom(sp) {
                    out.push('^');
                    out.push_str(&s);
                } else {
                    let _ = write!(out, "^({s})");
                }
            }
            out
        }
        MathNode::Delim { left, right, body } => {
            format!("{left}{}{right}", render_plain_text(body))
        }
        MathNode::Accent { kind, body } => {
            let combining = match kind {
                AccentKind::Hat => '\u{0302}',
                AccentKind::Bar => '\u{0304}',
                AccentKind::Vec => '\u{20D7}',
                AccentKind::Tilde => '\u{0303}',
                AccentKind::Dot => '\u{0307}',
                AccentKind::DDot => '\u{0308}',
            };
            let b = render_plain_text(body);
            format!("{b}{combining}")
        }
        MathNode::Matrix { rows, .. } => {
            let row_strs: Vec<String> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(render_plain_text)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .collect();
            format!("[{}]", row_strs.join("; "))
        }
    }
}

fn is_simple_atom(node: &MathNode) -> bool {
    matches!(
        node,
        MathNode::Number(_) | MathNode::Ident(_) | MathNode::Symbol(_)
    )
}

fn needs_plain_parens(node: &MathNode, rendered: &str) -> bool {
    if is_simple_atom(node) {
        return false;
    }
    rendered.len() > 1
}

fn to_unicode_superscript(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let mut out = String::new();
    for c in s.chars() {
        let mapped = match c {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            '9' => '⁹',
            '+' => '⁺',
            '-' => '⁻',
            '=' => '⁼',
            '(' => '⁽',
            ')' => '⁾',
            'n' => 'ⁿ',
            'i' => 'ⁱ',
            _ => return None,
        };
        out.push(mapped);
    }
    Some(out)
}

fn to_unicode_subscript(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let mut out = String::new();
    for c in s.chars() {
        let mapped = match c {
            '0' => '₀',
            '1' => '₁',
            '2' => '₂',
            '3' => '₃',
            '4' => '₄',
            '5' => '₅',
            '6' => '₆',
            '7' => '₇',
            '8' => '₈',
            '9' => '₉',
            '+' => '₊',
            '-' => '₋',
            '=' => '₌',
            '(' => '₍',
            ')' => '₎',
            'a' => 'ₐ',
            'e' => 'ₑ',
            'i' => 'ᵢ',
            'j' => 'ⱼ',
            'k' => 'ₖ',
            'm' => 'ₘ',
            'n' => 'ₙ',
            'o' => 'ₒ',
            'p' => 'ₚ',
            'r' => 'ᵣ',
            's' => 'ₛ',
            't' => 'ₜ',
            'u' => 'ᵤ',
            'v' => 'ᵥ',
            'x' => 'ₓ',
            _ => return None,
        };
        out.push(mapped);
    }
    Some(out)
}

// ============================================================================
// Target 3: MathML
// ============================================================================

fn render_mathml(node: &MathNode, out: &mut String) {
    match node {
        MathNode::Seq(items) => {
            if items.len() == 1 {
                render_mathml(&items[0], out);
            } else {
                out.push_str("<mrow>");
                for item in items {
                    render_mathml(item, out);
                }
                out.push_str("</mrow>");
            }
        }
        MathNode::Number(n) => {
            let _ = write!(out, "<mn>{}</mn>", xml_escape(n));
        }
        MathNode::Ident(id) => {
            let _ = write!(out, "<mi>{}</mi>", xml_escape(id));
        }
        MathNode::Func(f) => {
            let _ = write!(out, r#"<mi mathvariant="normal">{}</mi>"#, xml_escape(f));
        }
        MathNode::Text(t) => {
            let _ = write!(out, "<mtext>{}</mtext>", xml_escape(t));
        }
        MathNode::Symbol(s) => {
            if let Some(info) = lookup_symbol(s) {
                let tag = if info.is_ident { "mi" } else { "mo" };
                let _ = write!(out, "<{tag}>{}</{tag}>", xml_escape(info.unicode));
            } else {
                let _ = write!(out, "<mo>{}</mo>", xml_escape(s));
            }
        }
        MathNode::Frac { num, den } => {
            out.push_str("<mfrac>");
            render_mathml_grouped(num, out);
            render_mathml_grouped(den, out);
            out.push_str("</mfrac>");
        }
        MathNode::Sqrt { degree, body } => {
            if let Some(deg) = degree {
                out.push_str("<mroot>");
                render_mathml_grouped(body, out);
                render_mathml_grouped(deg, out);
                out.push_str("</mroot>");
            } else {
                out.push_str("<msqrt>");
                render_mathml(body, out);
                out.push_str("</msqrt>");
            }
        }
        MathNode::Script { base, sub, sup } => {
            let is_big = matches!(base.as_ref(), MathNode::Symbol(s) if lookup_symbol(s).is_some_and(|i| i.is_nary))
                || matches!(base.as_ref(), MathNode::Func(f) if f == "lim" || f == "max" || f == "min");
            match (sub, sup) {
                (Some(sb), Some(sp)) => {
                    let tag = if is_big { "munderover" } else { "msubsup" };
                    let _ = write!(out, "<{tag}>");
                    render_mathml_grouped(base, out);
                    render_mathml_grouped(sb, out);
                    render_mathml_grouped(sp, out);
                    let _ = write!(out, "</{tag}>");
                }
                (Some(sb), None) => {
                    let tag = if is_big { "munder" } else { "msub" };
                    let _ = write!(out, "<{tag}>");
                    render_mathml_grouped(base, out);
                    render_mathml_grouped(sb, out);
                    let _ = write!(out, "</{tag}>");
                }
                (None, Some(sp)) => {
                    let tag = if is_big { "mover" } else { "msup" };
                    let _ = write!(out, "<{tag}>");
                    render_mathml_grouped(base, out);
                    render_mathml_grouped(sp, out);
                    let _ = write!(out, "</{tag}>");
                }
                (None, None) => render_mathml(base, out),
            }
        }
        MathNode::Delim { left, right, body } => {
            out.push_str("<mrow>");
            if !left.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(left));
            }
            render_mathml(body, out);
            if !right.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(right));
            }
            out.push_str("</mrow>");
        }
        MathNode::Accent { kind, body } => {
            let sym = match kind {
                AccentKind::Hat => "^",
                AccentKind::Bar => "¯",
                AccentKind::Vec => "→",
                AccentKind::Tilde => "~",
                AccentKind::Dot => "˙",
                AccentKind::DDot => "¨",
            };
            out.push_str(r#"<mover accent="true">"#);
            render_mathml_grouped(body, out);
            let _ = write!(out, "<mo>{}</mo></mover>", xml_escape(sym));
        }
        MathNode::Matrix { env, rows } => {
            let (l, r) = matrix_delimiters(env);
            out.push_str("<mrow>");
            if !l.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(l));
            }
            out.push_str("<mtable>");
            for row in rows {
                out.push_str("<mtr>");
                for cell in row {
                    out.push_str("<mtd>");
                    render_mathml(cell, out);
                    out.push_str("</mtd>");
                }
                out.push_str("</mtr>");
            }
            out.push_str("</mtable>");
            if !r.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(r));
            }
            out.push_str("</mrow>");
        }
    }
}

fn render_mathml_grouped(node: &MathNode, out: &mut String) {
    match node {
        MathNode::Seq(_) => render_mathml(node, out),
        _ => render_mathml(node, out),
    }
}

fn matrix_delimiters(env: &str) -> (&'static str, &'static str) {
    match env {
        "pmatrix" => ("(", ")"),
        "bmatrix" => ("[", "]"),
        "Bmatrix" => ("{", "}"),
        "vmatrix" => ("|", "|"),
        "Vmatrix" => ("‖", "‖"),
        "cases" => ("{", ""),
        _ => ("", ""),
    }
}

// ============================================================================
// Target 4: AsciiMath
// ============================================================================

fn render_asciimath(node: &MathNode) -> String {
    match node {
        MathNode::Seq(items) => {
            let mut out = String::new();
            for (idx, item) in items.iter().enumerate() {
                let piece = render_asciimath(item);
                if piece.is_empty() {
                    continue;
                }
                let is_op = matches!(item, MathNode::Symbol(s) if is_binary_op_str(s));
                let is_unary = idx == 0 && matches!(item, MathNode::Symbol(s) if s == "-" || s == "+");
                if is_op && !is_unary {
                    if !out.ends_with(' ') && !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(&piece);
                    out.push(' ');
                } else {
                    let prev_word = out.chars().last().is_some_and(|c| c.is_ascii_alphabetic());
                    let cur_word = piece.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
                    if prev_word && cur_word && out.len() >= 2 {
                        let prev_was_keyword = matches!(
                            items.get(idx.wrapping_sub(1)),
                            Some(MathNode::Func(_) | MathNode::Symbol(_))
                        );
                        if prev_was_keyword {
                            out.push(' ');
                        }
                    }
                    out.push_str(&piece);
                }
            }
            out.trim().to_string()
        }
        MathNode::Number(n) | MathNode::Ident(n) | MathNode::Func(n) => n.clone(),
        MathNode::Text(t) => format!("\"{t}\""),
        MathNode::Symbol(s) => lookup_symbol(s)
            .map(|i| i.asciimath.to_string())
            .unwrap_or_else(|| s.clone()),
        MathNode::Frac { num, den } => {
            let n = render_asciimath(num);
            let d = render_asciimath(den);
            let nw = if is_simple_atom(num) { n } else { format!("({n})") };
            let dw = if is_simple_atom(den) { d } else { format!("({d})") };
            format!("{nw}/{dw}")
        }
        MathNode::Sqrt { degree, body } => {
            let b = render_asciimath(body);
            if let Some(deg) = degree {
                format!("root({})({})", render_asciimath(deg), b)
            } else {
                format!("sqrt({b})")
            }
        }
        MathNode::Script { base, sub, sup } => {
            let mut out = render_asciimath(base);
            if let Some(sb) = sub {
                let s = render_asciimath(sb);
                if is_simple_atom(sb) {
                    let _ = write!(out, "_{s}");
                } else {
                    let _ = write!(out, "_({s})");
                }
            }
            if let Some(sp) = sup {
                let s = render_asciimath(sp);
                if is_simple_atom(sp) {
                    let _ = write!(out, "^{s}");
                } else {
                    let _ = write!(out, "^({s})");
                }
            }
            out
        }
        MathNode::Delim { left, right, body } => {
            let l = if left.is_empty() { "(:" } else { left.as_str() };
            let r = if right.is_empty() { ":)" } else { right.as_str() };
            format!("{l}{}{r}", render_asciimath(body))
        }
        MathNode::Accent { kind, body } => {
            let cmd = match kind {
                AccentKind::Hat => "hat",
                AccentKind::Bar => "bar",
                AccentKind::Vec => "vec",
                AccentKind::Tilde => "tilde",
                AccentKind::Dot => "dot",
                AccentKind::DDot => "ddot",
            };
            format!("{cmd}({})", render_asciimath(body))
        }
        MathNode::Matrix { env, rows } => {
            let (l, r) = match env.as_str() {
                "bmatrix" => ("[", "]"),
                _ => ("(", ")"),
            };
            let body = rows
                .iter()
                .map(|row| {
                    format!(
                        "{l}{}{r}",
                        row.iter().map(render_asciimath).collect::<Vec<_>>().join(", ")
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{l}{body}{r}")
        }
    }
}

// ============================================================================
// Target 5: Typst
// ============================================================================

fn render_typst(node: &MathNode) -> String {
    match node {
        MathNode::Seq(items) => {
            let mut parts: Vec<String> = Vec::new();
            for item in items {
                let p = render_typst(item);
                if !p.is_empty() {
                    parts.push(p);
                }
            }
            // Join with spaces cleanly (Typst requires spaces between adjacent single-letter variables
            // like `a c` so `ac` isn't treated as an unknown identifier).
            let mut out = String::new();
            for (i, p) in parts.iter().enumerate() {
                if i > 0 {
                    let prev_is_unary = i == 1 && (parts[0] == "-" || parts[0] == "+");
                    if !prev_is_unary {
                        out.push(' ');
                    }
                }
                out.push_str(p);
            }
            out
        }
        MathNode::Number(n) | MathNode::Ident(n) | MathNode::Func(n) => n.clone(),
        MathNode::Text(t) => format!("\"{}\"", t.replace('"', "\\\"")),
        MathNode::Symbol(s) => lookup_symbol(s)
            .map(|i| i.typst.to_string())
            .unwrap_or_else(|| s.clone()),
        MathNode::Frac { num, den } => {
            format!("frac({}, {})", render_typst(num), render_typst(den))
        }
        MathNode::Sqrt { degree, body } => {
            if let Some(deg) = degree {
                format!("root({}, {})", render_typst(deg), render_typst(body))
            } else {
                format!("sqrt({})", render_typst(body))
            }
        }
        MathNode::Script { base, sub, sup } => {
            let mut out = render_typst(base);
            if let Some(sb) = sub {
                let s = render_typst(sb);
                if is_simple_atom(sb) {
                    let _ = write!(out, "_{s}");
                } else {
                    let _ = write!(out, "_({s})");
                }
            }
            if let Some(sp) = sup {
                let s = render_typst(sp);
                if is_simple_atom(sp) {
                    let _ = write!(out, "^{s}");
                } else {
                    let _ = write!(out, "^({s})");
                }
            }
            out
        }
        MathNode::Delim { left, right, body } => {
            let l = if left.is_empty() { "" } else { left.as_str() };
            let r = if right.is_empty() { "" } else { right.as_str() };
            format!("lr({l} {} {r})", render_typst(body))
        }
        MathNode::Accent { kind, body } => {
            let cmd = match kind {
                AccentKind::Hat => "hat",
                AccentKind::Bar => "overline",
                AccentKind::Vec => "arrow",
                AccentKind::Tilde => "tilde",
                AccentKind::Dot => "dot",
                AccentKind::DDot => "dot.double",
            };
            format!("{cmd}({})", render_typst(body))
        }
        MathNode::Matrix { env, rows } => {
            let body = rows
                .iter()
                .map(|r| r.iter().map(render_typst).collect::<Vec<_>>().join(", "))
                .collect::<Vec<_>>()
                .join("; ");
            if env == "cases" {
                format!("cases({body})")
            } else {
                format!("mat({body})")
            }
        }
    }
}

// ============================================================================
// Target 6: Word OMML (`<m:oMath>`)
// ============================================================================

fn render_omml(node: &MathNode, out: &mut String) {
    match node {
        MathNode::Seq(items) => {
            for item in items {
                render_omml(item, out);
            }
        }
        MathNode::Number(n) => {
            omml_run(n, false, out);
        }
        MathNode::Ident(id) => {
            omml_run(id, false, out);
        }
        MathNode::Func(f) | MathNode::Text(f) => {
            omml_run(f, true, out);
        }
        MathNode::Symbol(s) => {
            let txt = lookup_symbol(s).map(|i| i.unicode).unwrap_or(s.as_str());
            omml_run(txt, false, out);
        }
        MathNode::Frac { num, den } => {
            out.push_str("<m:f><m:num>");
            render_omml(num, out);
            out.push_str("</m:num><m:den>");
            render_omml(den, out);
            out.push_str("</m:den></m:f>");
        }
        MathNode::Sqrt { degree, body } => {
            if let Some(deg) = degree {
                out.push_str("<m:rad><m:radPr><m:degHide m:val=\"0\"/></m:radPr><m:deg>");
                render_omml(deg, out);
                out.push_str("</m:deg><m:e>");
                render_omml(body, out);
                out.push_str("</m:e></m:rad>");
            } else {
                out.push_str("<m:rad><m:radPr><m:degHide m:val=\"1\"/></m:radPr><m:deg/><m:e>");
                render_omml(body, out);
                out.push_str("</m:e></m:rad>");
            }
        }
        MathNode::Script { base, sub, sup } => {
            // Check for big N-ary operator (`\sum`, `\int`, `\prod`).
            if let MathNode::Symbol(s) = base.as_ref()
                && let Some(info) = lookup_symbol(s)
                && info.is_nary
            {
                let sub_hide = if sub.is_some() { "0" } else { "1" };
                let sup_hide = if sup.is_some() { "0" } else { "1" };
                let _ = write!(
                    out,
                    r#"<m:nary><m:naryPr><m:chr m:val="{}"/><m:subHide m:val="{sub_hide}"/><m:supHide m:val="{sup_hide}"/></m:naryPr><m:sub>"#,
                    xml_escape(info.unicode)
                );
                if let Some(sb) = sub {
                    render_omml(sb, out);
                }
                out.push_str("</m:sub><m:sup>");
                if let Some(sp) = sup {
                    render_omml(sp, out);
                }
                out.push_str("</m:sup><m:e/></m:nary>");
                return;
            }

            match (sub, sup) {
                (Some(sb), Some(sp)) => {
                    out.push_str("<m:sSubSup><m:e>");
                    render_omml(base, out);
                    out.push_str("</m:e><m:sub>");
                    render_omml(sb, out);
                    out.push_str("</m:sub><m:sup>");
                    render_omml(sp, out);
                    out.push_str("</m:sup></m:sSubSup>");
                }
                (Some(sb), None) => {
                    out.push_str("<m:sSub><m:e>");
                    render_omml(base, out);
                    out.push_str("</m:e><m:sub>");
                    render_omml(sb, out);
                    out.push_str("</m:sub></m:sSub>");
                }
                (None, Some(sp)) => {
                    out.push_str("<m:sSup><m:e>");
                    render_omml(base, out);
                    out.push_str("</m:e><m:sup>");
                    render_omml(sp, out);
                    out.push_str("</m:sup></m:sSup>");
                }
                (None, None) => render_omml(base, out),
            }
        }
        MathNode::Delim { left, right, body } => {
            let _ = write!(
                out,
                r#"<m:d><m:dPr><m:begChr m:val="{}"/><m:endChr m:val="{}"/></m:dPr><m:e>"#,
                xml_escape(left),
                xml_escape(right)
            );
            render_omml(body, out);
            out.push_str("</m:e></m:d>");
        }
        MathNode::Accent { kind, body } => {
            let chr = match kind {
                AccentKind::Hat => "\u{0302}",
                AccentKind::Bar => "\u{0304}",
                AccentKind::Vec => "\u{20D7}",
                AccentKind::Tilde => "\u{0303}",
                AccentKind::Dot => "\u{0307}",
                AccentKind::DDot => "\u{0308}",
            };
            let _ = write!(
                out,
                r#"<m:acc><m:accPr><m:chr m:val="{}"/></m:accPr><m:e>"#,
                xml_escape(chr)
            );
            render_omml(body, out);
            out.push_str("</m:e></m:acc>");
        }
        MathNode::Matrix { env, rows } => {
            let (l, r) = matrix_delimiters(env);
            let wrapped = !l.is_empty() || !r.is_empty();
            if wrapped {
                let _ = write!(
                    out,
                    r#"<m:d><m:dPr><m:begChr m:val="{}"/><m:endChr m:val="{}"/></m:dPr><m:e>"#,
                    xml_escape(l),
                    xml_escape(r)
                );
            }
            out.push_str("<m:m>");
            for row in rows {
                out.push_str("<m:mr>");
                for cell in row {
                    out.push_str("<m:e>");
                    render_omml(cell, out);
                    out.push_str("</m:e>");
                }
                out.push_str("</m:mr>");
            }
            out.push_str("</m:m>");
            if wrapped {
                out.push_str("</m:e></m:d>");
            }
        }
    }
}

fn omml_run(text: &str, normal_upright: bool, out: &mut String) {
    if text.is_empty() {
        return;
    }
    if normal_upright {
        let _ = write!(
            out,
            r#"<m:r><m:rPr><m:nor/></m:rPr><m:t xml:space="preserve">{}</m:t></m:r>"#,
            xml_escape(text)
        );
    } else {
        let _ = write!(
            out,
            r#"<m:r><m:t xml:space="preserve">{}</m:t></m:r>"#,
            xml_escape(text)
        );
    }
}

// ============================================================================
// Target 7: Clean Vector SVG Formula Layout Renderer (`FormulaImage`)
// ============================================================================

struct SvgBox {
    width: f32,
    ascent: f32,
    descent: f32,
    elements: String,
}

impl SvgBox {
    fn height(&self) -> f32 {
        self.ascent + self.descent
    }
}

fn render_svg(ast: &MathNode) -> String {
    let layout = layout_svg_node(ast, 26.0);
    let pad = 16.0f32;
    let total_w = (layout.width + pad * 2.0).max(40.0);
    let total_h = (layout.height() + pad * 2.0).max(40.0);
    let baseline_y = pad + layout.ascent;
    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.1}" height="{h:.1}" viewBox="0 0 {w:.1} {h:.1}">"##,
            r##"<rect width="100%" height="100%" fill="white"/>"##,
            r##"<g transform="translate({pad:.1},{by:.1})" fill="#111111" stroke="#111111" font-family="Cambria Math, Times New Roman, serif">"##,
            r##"{body}</g></svg>"##
        ),
        w = total_w,
        h = total_h,
        pad = pad,
        by = baseline_y,
        body = layout.elements
    )
}

fn layout_svg_node(node: &MathNode, font_size: f32) -> SvgBox {
    match node {
        MathNode::Seq(items) => {
            let mut x = 0.0f32;
            let mut ascent = font_size * 0.72;
            let mut descent = font_size * 0.25;
            let mut elements = String::new();
            for (idx, item) in items.iter().enumerate() {
                let is_op = matches!(item, MathNode::Symbol(s) if is_binary_op_str(s));
                let is_unary = idx == 0 && matches!(item, MathNode::Symbol(s) if s == "-" || s == "+");
                let gap = if is_op && !is_unary { font_size * 0.22 } else { 0.0 };
                if idx > 0 {
                    x += gap;
                }
                let child = layout_svg_node(item, font_size);
                ascent = ascent.max(child.ascent);
                descent = descent.max(child.descent);
                let _ = write!(
                    elements,
                    r#"<g transform="translate({x:.1},0)">{}</g>"#,
                    child.elements
                );
                x += child.width + if is_op && !is_unary { gap } else { 1.5 };
            }
            SvgBox {
                width: x.max(0.0),
                ascent,
                descent,
                elements,
            }
        }
        MathNode::Number(n) => svg_text_box(n, font_size, false),
        MathNode::Ident(id) => svg_text_box(id, font_size, true),
        MathNode::Func(f) | MathNode::Text(f) => svg_text_box(f, font_size, false),
        MathNode::Symbol(s) => {
            let (txt, italic) = match lookup_symbol(s) {
                Some(info) => (info.unicode, info.is_ident),
                None => (s.as_str(), false),
            };
            svg_text_box(txt, font_size, italic)
        }
        MathNode::Frac { num, den } => {
            let sub_fs = (font_size * 0.82).max(11.0);
            let nb = layout_svg_node(num, sub_fs);
            let db = layout_svg_node(den, sub_fs);
            let pad_x = 5.0;
            let width = nb.width.max(db.width) + pad_x * 2.0;
            let bar_y = -font_size * 0.30;
            let num_x = (width - nb.width) * 0.5;
            let den_x = (width - db.width) * 0.5;
            let num_y = bar_y - 4.0 - nb.descent;
            let den_y = bar_y + 4.0 + db.ascent;
            let ascent = (-num_y + nb.ascent).max(font_size * 0.8);
            let descent = (den_y + db.descent).max(font_size * 0.3);
            let elements = format!(
                r#"<g transform="translate({num_x:.1},{num_y:.1})">{}</g><line x1="2" y1="{bar_y:.1}" x2="{x2:.1}" y2="{bar_y:.1}" stroke-width="1.4"/><g transform="translate({den_x:.1},{den_y:.1})">{}</g>"#,
                nb.elements,
                db.elements,
                x2 = width - 2.0
            );
            SvgBox {
                width,
                ascent,
                descent,
                elements,
            }
        }
        MathNode::Sqrt { degree, body } => {
            let bb = layout_svg_node(body, font_size);
            let rad_w = font_size * 0.65;
            let deg_extra = if let Some(d) = degree {
                let db = layout_svg_node(d, (font_size * 0.55).max(9.0));
                db.width * 0.7
            } else {
                0.0
            };
            let top_y = -(bb.ascent + 3.0);
            let bot_y = bb.descent + 1.0;
            let bx = deg_extra + rad_w;
            let total_w = bx + bb.width + 4.0;
            let mut elements = String::new();
            if let Some(d) = degree {
                let db = layout_svg_node(d, (font_size * 0.55).max(9.0));
                let _ = write!(
                    elements,
                    r#"<g transform="translate(0,{:.1})">{}</g>"#,
                    top_y + db.ascent + 2.0,
                    db.elements
                );
            }
            let _ = write!(
                elements,
                r#"<polyline points="{x0:.1},{mid:.1} {x1:.1},{bot:.1} {x2:.1},{top:.1} {x3:.1},{top:.1}" fill="none" stroke-width="1.4" stroke-linejoin="round"/><g transform="translate({x2:.1},0)">{}</g>"#,
                bb.elements,
                x0 = deg_extra + 1.0,
                mid = (top_y + bot_y) * 0.45,
                x1 = deg_extra + rad_w * 0.42,
                bot = bot_y,
                x2 = bx,
                top = top_y,
                x3 = total_w - 1.0
            );
            SvgBox {
                width: total_w,
                ascent: bb.ascent + 5.0,
                descent: bb.descent + 2.0,
                elements,
            }
        }
        MathNode::Script { base, sub, sup } => {
            let bb = layout_svg_node(base, font_size);
            let script_fs = (font_size * 0.65).max(10.0);
            let mut elements = bb.elements;
            let mut max_script_w = 0.0f32;
            let mut ascent = bb.ascent;
            let mut descent = bb.descent;
            if let Some(sp) = sup {
                let sb = layout_svg_node(sp, script_fs);
                let sy = -font_size * 0.42;
                let _ = write!(
                    elements,
                    r#"<g transform="translate({:.1},{sy:.1})">{}</g>"#,
                    bb.width + 1.0,
                    sb.elements
                );
                max_script_w = max_script_w.max(sb.width + 1.0);
                ascent = ascent.max(-sy + sb.ascent);
            }
            if let Some(sb_node) = sub {
                let sb = layout_svg_node(sb_node, script_fs);
                let sy = font_size * 0.25;
                let _ = write!(
                    elements,
                    r#"<g transform="translate({:.1},{sy:.1})">{}</g>"#,
                    bb.width + 1.0,
                    sb.elements
                );
                max_script_w = max_script_w.max(sb.width + 1.0);
                descent = descent.max(sy + sb.descent);
            }
            SvgBox {
                width: bb.width + max_script_w,
                ascent,
                descent,
                elements,
            }
        }
        MathNode::Delim { left, right, body } => {
            let bb = layout_svg_node(body, font_size);
            let lb = svg_text_box(left, font_size * 1.1, false);
            let rb = svg_text_box(right, font_size * 1.1, false);
            let elements = format!(
                r#"{}<g transform="translate({:.1},0)">{}</g><g transform="translate({:.1},0)">{}</g>"#,
                lb.elements,
                lb.width,
                bb.elements,
                lb.width + bb.width,
                rb.elements
            );
            SvgBox {
                width: lb.width + bb.width + rb.width,
                ascent: bb.ascent.max(lb.ascent),
                descent: bb.descent.max(lb.descent),
                elements,
            }
        }
        MathNode::Accent { kind, body } => {
            let bb = layout_svg_node(body, font_size);
            let sym = match kind {
                AccentKind::Hat => "^",
                AccentKind::Bar => "¯",
                AccentKind::Vec => "→",
                AccentKind::Tilde => "~",
                AccentKind::Dot => "·",
                AccentKind::DDot => "¨",
            };
            let ay = -(bb.ascent + 2.0);
            let elements = format!(
                r#"{}<text x="{:.1}" y="{ay:.1}" font-size="{:.1}" text-anchor="middle" stroke="none">{}</text>"#,
                bb.elements,
                bb.width * 0.5,
                font_size * 0.7,
                xml_escape(sym)
            );
            SvgBox {
                width: bb.width,
                ascent: bb.ascent + font_size * 0.35,
                descent: bb.descent,
                elements,
            }
        }
        MathNode::Matrix { rows, .. } => {
            let cell_fs = (font_size * 0.85).max(12.0);
            let row_h = cell_fs * 1.4;
            let total_h = (rows.len().max(1) as f32) * row_h;
            let mut max_w = 0.0f32;
            let mut elements = String::new();
            let start_y = -total_h * 0.5 + cell_fs * 0.75;
            for (ri, row) in rows.iter().enumerate() {
                let mut cx = 8.0f32;
                let cy = start_y + (ri as f32) * row_h;
                for cell in row {
                    let cb = layout_svg_node(cell, cell_fs);
                    let _ = write!(
                        elements,
                        r#"<g transform="translate({cx:.1},{cy:.1})">{}</g>"#,
                        cb.elements
                    );
                    cx += cb.width + 14.0;
                }
                max_w = max_w.max(cx);
            }
            SvgBox {
                width: max_w + 8.0,
                ascent: total_h * 0.5 + 4.0,
                descent: total_h * 0.5 + 4.0,
                elements,
            }
        }
    }
}

fn svg_text_box(text: &str, font_size: f32, italic: bool) -> SvgBox {
    if text.is_empty() {
        return SvgBox {
            width: 0.0,
            ascent: font_size * 0.7,
            descent: font_size * 0.2,
            elements: String::new(),
        };
    }
    let width = text
        .chars()
        .map(|c| {
            if c.is_ascii() {
                font_size * 0.58
            } else {
                font_size * 0.82
            }
        })
        .sum::<f32>()
        .max(font_size * 0.4);
    let style = if italic {
        r#" font-style="italic""#
    } else {
        ""
    };
    let elements = format!(
        r#"<text x="0" y="0" font-size="{font_size:.1}"{style} stroke="none">{}</text>"#,
        xml_escape(text)
    );
    SvgBox {
        width,
        ascent: font_size * 0.76,
        descent: font_size * 0.24,
        elements,
    }
}

pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control characters.
            '\x00'..='\x08' | '\x0B' | '\x0C' | '\x0E'..='\x1F' => {}
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{OcrBlock, OcrLine};

    #[test]
    fn quadratic_formula_converts_across_all_7_formats_and_7_delimiters() {
        let latex = r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}";

        // All 7 delimiters
        assert_eq!(
            format_latex_with_delimiter(latex, LatexDelimiter::None, true),
            latex
        );
        assert_eq!(
            format_latex_with_delimiter(latex, LatexDelimiter::SingleDollar, true),
            format!("${latex}$")
        );
        assert_eq!(
            format_latex_with_delimiter(latex, LatexDelimiter::Paren, true),
            format!(r"\({latex}\)")
        );
        assert_eq!(
            format_latex_with_delimiter(latex, LatexDelimiter::DoubleDollar, true),
            format!("$${latex}$$")
        );
        assert_eq!(
            format_latex_with_delimiter(latex, LatexDelimiter::Bracket, true),
            format!(r"\[{latex}\]")
        );
        assert!(
            format_latex_with_delimiter(latex, LatexDelimiter::Equation, true)
                .starts_with(r"\begin{equation}")
        );
        assert!(
            format_latex_with_delimiter(latex, LatexDelimiter::EquationStar, true)
                .starts_with(r"\begin{equation*}")
        );

        // 1. LaTeX
        let out_latex = convert_latex_formula(latex, FormulaCopyFormat::LaTeX);
        assert_eq!(out_latex, latex);

        // 2. PlainText (Unicode math)
        let out_plain = convert_latex_formula(latex, FormulaCopyFormat::PlainText);
        assert!(out_plain.contains('±'), "plain={out_plain}");
        assert!(out_plain.contains('√'), "plain={out_plain}");
        assert!(out_plain.contains('²'), "plain={out_plain}");
        assert!(out_plain.contains("2a"), "plain={out_plain}");

        // 3. MathML
        let out_mml = convert_latex_formula(latex, FormulaCopyFormat::MathMl);
        assert!(out_mml.starts_with(r#"<math xmlns="http://www.w3.org/1998/Math/MathML""#));
        assert!(out_mml.contains("<mfrac>"));
        assert!(out_mml.contains("<msqrt>"));
        assert!(out_mml.contains("<msup>"));
        assert!(out_mml.contains("±"));
        assert!(out_mml.ends_with("</math>"));

        // 4. AsciiMath
        let out_ascii = convert_latex_formula(latex, FormulaCopyFormat::AsciiMath);
        assert!(out_ascii.contains("+-"), "asciimath={out_ascii}");
        assert!(out_ascii.contains("sqrt("), "asciimath={out_ascii}");
        assert!(out_ascii.contains("b^2"), "asciimath={out_ascii}");
        assert!(out_ascii.contains("/(2a)"), "asciimath={out_ascii}");

        // 5. Typst
        let out_typst = convert_latex_formula(latex, FormulaCopyFormat::Typst);
        assert!(out_typst.starts_with("$ ") && out_typst.ends_with(" $"));
        assert!(out_typst.contains("frac("), "typst={out_typst}");
        assert!(out_typst.contains("plus.minus"), "typst={out_typst}");
        assert!(out_typst.contains("sqrt("), "typst={out_typst}");

        // 6. Word OMML
        let out_omml = convert_latex_formula(latex, FormulaCopyFormat::WordEditableEquation);
        assert!(out_omml.contains("<m:oMath"));
        assert!(out_omml.contains("<m:f><m:num>"));
        assert!(out_omml.contains("<m:rad>"));
        assert!(out_omml.contains("<m:sSup>"));
        assert!(out_omml.contains("</m:oMath>"));

        // 7. FormulaImage SVG
        let out_svg = convert_latex_formula(latex, FormulaCopyFormat::FormulaImage);
        assert!(out_svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(out_svg.contains("<line"));
        assert!(out_svg.contains("<polyline"));
        assert!(out_svg.ends_with("</svg>"));
    }

    #[test]
    fn converts_nary_greek_and_delim_expressions() {
        let expr = r"\sum_{i=1}^{n} \alpha_i \leq \int_0^\infty \left(\frac{x}{2}\right)^2 dx";
        let plain = convert_latex_formula(expr, FormulaCopyFormat::PlainText);
        assert!(plain.contains('∑') && plain.contains('α') && plain.contains('≤') && plain.contains('∫') && plain.contains('∞'));

        let mml = convert_latex_formula(expr, FormulaCopyFormat::MathMl);
        assert!(mml.contains("<munderover>"));

        let omml = convert_latex_formula(expr, FormulaCopyFormat::WordEditableEquation);
        assert!(omml.contains("<m:nary>"));
        assert!(omml.contains("<m:d>"));

        let typst = convert_latex_formula(expr, FormulaCopyFormat::Typst);
        assert!(typst.contains("sum_") && typst.contains("integral_") && typst.contains("infinity"));
    }

    #[test]
    fn detects_formulas_from_ocr_and_rejects_paths() {
        let ocr = OcrResult {
            language_tag: "en-US".into(),
            image_width: 800,
            image_height: 400,
            blocks: vec![OcrBlock {
                bounds: RectF::new(10.0, 10.0, 500.0, 200.0),
                lines: vec![
                    OcrLine {
                        text: r"C:\Users\Alice\Documents\notes.txt".into(),
                        bounds: RectF::new(10.0, 10.0, 300.0, 20.0),
                        words: vec![],
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "E = mc²".into(),
                        bounds: RectF::new(10.0, 50.0, 120.0, 24.0),
                        words: vec![],
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "∑ α ≤ ∞".into(),
                        bounds: RectF::new(10.0, 90.0, 150.0, 24.0),
                        words: vec![],
                        is_vertical: false,
                    },
                ],
            }],
        };

        let found = detect_formulas_from_ocr(&ocr);
        assert_eq!(found.len(), 2, "Expected 2 formulas, got: {found:?}");
        assert!(found[0].latex.contains("mc^2"));
        assert!(found[1].latex.contains(r"\sum"));
    }
}
