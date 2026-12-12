//! LaTeX Mathematical Formula Parser, 2D Pretty-Layout Engine, High-DPI Surface Renderer,
//! Presentation MathML Converter, and Vector SVG Exporter for Formula Pins.

use core_types::{BgraFrame, RgbaColor};
use std::fmt::Write as _;

/// Heuristic detector matching PixPin's clipboard LaTeX auto-recognition:
/// accepts `$...$`, `$$...$$`, `\(...\)`, `\[...\]`, `\begin{...}`, or common math commands
/// up to 2000 chars, while explicitly rejecting Windows/UNC file paths (`C:\Users\...`).
pub fn is_probable_latex(input: &str) -> bool {
    let s = input.trim();
    if s.is_empty() || s.chars().count() > 2000 {
        return false;
    }
    // Reject Windows drive paths (`C:\...`) and UNC paths (`\\server\...`).
    let bytes = s.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return false;
    }
    if s.starts_with(r"\\") && !s.starts_with(r"\\[") {
        return false;
    }
    if (s.starts_with("$$") && s.ends_with("$$") && s.len() > 4)
        || (s.starts_with('$') && s.ends_with('$') && s.len() > 2 && !s[1..s.len() - 1].contains('\n'))
        || (s.starts_with(r"\(") && s.ends_with(r"\)"))
        || (s.starts_with(r"\[") && s.ends_with(r"\]"))
        || s.contains(r"\begin{")
    {
        return true;
    }
    const MATH_CMDS: &[&str] = &[
        r"\frac", r"\dfrac", r"\tfrac", r"\sqrt", r"\sum", r"\int", r"\prod", r"\lim",
        r"\alpha", r"\beta", r"\gamma", r"\delta", r"\theta", r"\lambda", r"\pi", r"\sigma",
        r"\omega", r"\infty", r"\partial", r"\nabla", r"\pm", r"\times", r"\cdot", r"\leq",
        r"\geq", r"\neq", r"\approx", r"\left(", r"\right)", r"\matrix", r"\vec", r"\hat",
    ];
    MATH_CMDS.iter().any(|cmd| s.contains(cmd))
}

/// Strip outer LaTeX delimiters (`$$...$$`, `$...$`, `\(...\)`, `\[...\]`, `\begin{equation}`).
pub fn strip_latex_delimiters(raw: &str) -> &str {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix("$$").and_then(|t| t.strip_suffix("$$")) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix('$').and_then(|t| t.strip_suffix('$')) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix(r"\(").and_then(|t| t.strip_suffix(r"\)")) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix(r"\[").and_then(|t| t.strip_suffix(r"\]")) {
        return inner.trim();
    }
    for env in ["equation*", "equation", "displaymath"] {
        let start_tag = format!("\\begin{{{env}}}");
        let end_tag = format!("\\end{{{env}}}");
        if let Some(inner) = s
            .strip_prefix(&start_tag)
            .and_then(|t| t.strip_suffix(&end_tag))
        {
            return inner.trim();
        }
    }
    s
}

/// AST node representing parsed LaTeX math structure.
#[derive(Debug, Clone, PartialEq)]
pub enum MathNode {
    Row(Vec<MathNode>),
    Number(String),
    Ident(String),
    Operator(String),
    Text(String),
    Space(f32),
    Fraction {
        num: Box<MathNode>,
        den: Box<MathNode>,
    },
    Sqrt {
        index: Option<Box<MathNode>>,
        radicand: Box<MathNode>,
    },
    Script {
        base: Box<MathNode>,
        sub: Option<Box<MathNode>>,
        sup: Option<Box<MathNode>>,
        /// Big operators (`\sum`, `\prod`, `\lim`, `\int`) stack limits above/below.
        limits: bool,
    },
    Delimited {
        left: String,
        body: Box<MathNode>,
        right: String,
    },
    Accent {
        accent: AccentKind,
        body: Box<MathNode>,
    },
    Styled {
        style: MathStyle,
        body: Box<MathNode>,
    },
    Matrix {
        left: String,
        right: String,
        rows: Vec<Vec<MathNode>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentKind {
    Overline,
    Underline,
    Hat,
    Bar,
    Vec,
    Tilde,
    Dot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathStyle {
    Normal,
    Italic,
    Bold,
    Roman,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Command(String),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Caret,
    Underscore,
    Ampersand,
    Newline,
    Char(char),
}

fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        match ch {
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
                    tokens.push(Token::Newline);
                    i += 1;
                } else if chars[i].is_ascii_alphabetic() {
                    let start = i;
                    while i < chars.len() && chars[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let cmd: String = chars[start..i].iter().collect();
                    tokens.push(Token::Command(cmd));
                } else {
                    let sym = chars[i].to_string();
                    tokens.push(Token::Command(sym));
                    i += 1;
                }
            }
            c if c.is_whitespace() => {
                i += 1;
            }
            c => {
                tokens.push(Token::Char(c));
                i += 1;
            }
        }
    }
    tokens
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_sequence(&mut self, stop_at_right: bool, stop_at_cell: bool) -> MathNode {
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            match tok {
                Token::RBrace => break,
                Token::Ampersand | Token::Newline if stop_at_cell => break,
                Token::Command(c) if stop_at_right && c == "right" => break,
                Token::Command(c) if c == "end" => break,
                _ => {
                    if let Some(node) = self.parse_scripted_atom() {
                        items.push(node);
                    } else {
                        self.pos += 1;
                    }
                }
            }
        }
        if items.len() == 1 {
            items.pop().unwrap()
        } else {
            MathNode::Row(items)
        }
    }

    fn parse_scripted_atom(&mut self) -> Option<MathNode> {
        let base = self.parse_atom()?;
        let mut sub = None;
        let mut sup = None;
        loop {
            match self.peek() {
                Some(Token::Underscore) => {
                    self.next();
                    sub = Some(Box::new(self.parse_arg()));
                }
                Some(Token::Caret) => {
                    self.next();
                    sup = Some(Box::new(self.parse_arg()));
                }
                _ => break,
            }
        }
        if sub.is_some() || sup.is_some() {
            let limits = is_big_limit_operator(&base);
            Some(MathNode::Script {
                base: Box::new(base),
                sub,
                sup,
                limits,
            })
        } else {
            Some(base)
        }
    }

    fn parse_arg(&mut self) -> MathNode {
        match self.peek() {
            Some(Token::LBrace) => {
                self.next();
                let node = self.parse_sequence(false, false);
                if matches!(self.peek(), Some(Token::RBrace)) {
                    self.next();
                }
                node
            }
            _ => self.parse_atom().unwrap_or_else(|| MathNode::Row(Vec::new())),
        }
    }

    fn parse_raw_group_text(&mut self) -> String {
        let mut out = String::new();
        if matches!(self.peek(), Some(Token::LBrace)) {
            self.next();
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
                    Token::Char(c) => out.push(*c),
                    Token::Command(cmd) => {
                        if let Some(sym) = lookup_latex_symbol(cmd) {
                            out.push_str(sym);
                        } else {
                            out.push_str(cmd);
                        }
                    }
                    Token::LBracket => out.push('['),
                    Token::RBracket => out.push(']'),
                    Token::Caret => out.push('^'),
                    Token::Underscore => out.push('_'),
                    Token::Ampersand => out.push('&'),
                    Token::Newline => out.push(' '),
                }
            }
        }
        out
    }

    fn parse_delimiter_token(&mut self) -> String {
        match self.next() {
            Some(Token::Char(c)) => {
                if *c == '.' {
                    String::new()
                } else {
                    c.to_string()
                }
            }
            Some(Token::LBracket) => "[".into(),
            Some(Token::RBracket) => "]".into(),
            Some(Token::Command(cmd)) => match cmd.as_str() {
                "{" => "{".into(),
                "}" => "}".into(),
                "|" | "Vert" => "‖".into(),
                "vert" => "|".into(),
                "langle" => "⟨".into(),
                "rangle" => "⟩".into(),
                "lfloor" => "⌊".into(),
                "rfloor" => "⌋".into(),
                "lceil" => "⌈".into(),
                "rceil" => "⌉".into(),
                "." => String::new(),
                other => lookup_latex_symbol(other).unwrap_or(other).to_string(),
            },
            _ => String::new(),
        }
    }

    fn parse_atom(&mut self) -> Option<MathNode> {
        match self.next()? {
            Token::LBrace => {
                let inner = self.parse_sequence(false, false);
                if matches!(self.peek(), Some(Token::RBrace)) {
                    self.next();
                }
                Some(inner)
            }
            Token::RBrace => None,
            Token::LBracket => Some(MathNode::Operator("[".into())),
            Token::RBracket => Some(MathNode::Operator("]".into())),
            Token::Caret | Token::Underscore => Some(MathNode::Row(Vec::new())),
            Token::Ampersand => Some(MathNode::Space(8.0)),
            Token::Newline => Some(MathNode::Space(8.0)),
            Token::Char(c) => {
                if c.is_ascii_digit() {
                    let mut num = c.to_string();
                    while let Some(Token::Char(d)) = self.peek() {
                        if d.is_ascii_digit() || *d == '.' {
                            num.push(*d);
                            self.next();
                        } else {
                            break;
                        }
                    }
                    Some(MathNode::Number(num))
                } else if c.is_alphabetic() {
                    Some(MathNode::Ident(c.to_string()))
                } else {
                    Some(MathNode::Operator(c.to_string()))
                }
            }
            Token::Command(cmd) => match cmd.as_str() {
                "frac" | "dfrac" | "tfrac" | "cfrac" => {
                    let num = Box::new(self.parse_arg());
                    let den = Box::new(self.parse_arg());
                    Some(MathNode::Fraction { num, den })
                }
                "sqrt" => {
                    let index = if matches!(self.peek(), Some(Token::LBracket)) {
                        self.next();
                        let mut idx_nodes = Vec::new();
                        while let Some(tok) = self.peek() {
                            if matches!(tok, Token::RBracket) {
                                self.next();
                                break;
                            }
                            if let Some(n) = self.parse_scripted_atom() {
                                idx_nodes.push(n);
                            } else {
                                self.pos += 1;
                            }
                        }
                        Some(Box::new(if idx_nodes.len() == 1 {
                            idx_nodes.pop().unwrap()
                        } else {
                            MathNode::Row(idx_nodes)
                        }))
                    } else {
                        None
                    };
                    let radicand = Box::new(self.parse_arg());
                    Some(MathNode::Sqrt { index, radicand })
                }
                "left" => {
                    let left = self.parse_delimiter_token();
                    let body = Box::new(self.parse_sequence(true, false));
                    let right = if matches!(self.peek(), Some(Token::Command(c)) if c == "right") {
                        self.next();
                        self.parse_delimiter_token()
                    } else {
                        String::new()
                    };
                    Some(MathNode::Delimited { left, body, right })
                }
                "right" => Some(MathNode::Operator(self.parse_delimiter_token())),
                "begin" => {
                    let env = self.parse_raw_group_text();
                    let (left, right) = match env.as_str() {
                        "pmatrix" => ("(", ")"),
                        "bmatrix" => ("[", "]"),
                        "Bmatrix" => ("{", "}"),
                        "vmatrix" => ("|", "|"),
                        "Vmatrix" => ("‖", "‖"),
                        "cases" => ("{", ""),
                        _ => ("", ""),
                    };
                    let mut rows = Vec::new();
                    let mut current_row = Vec::new();
                    while let Some(tok) = self.peek() {
                        match tok {
                            Token::Command(c) if c == "end" => {
                                self.next();
                                let _ = self.parse_raw_group_text();
                                break;
                            }
                            Token::Ampersand => {
                                self.next();
                                if current_row.is_empty() {
                                    current_row.push(MathNode::Row(Vec::new()));
                                }
                            }
                            Token::Newline => {
                                self.next();
                                rows.push(std::mem::take(&mut current_row));
                            }
                            _ => {
                                let cell = self.parse_sequence(false, true);
                                current_row.push(cell);
                                if matches!(self.peek(), Some(Token::Ampersand)) {
                                    self.next();
                                } else if matches!(self.peek(), Some(Token::Newline)) {
                                    self.next();
                                    rows.push(std::mem::take(&mut current_row));
                                }
                            }
                        }
                    }
                    if !current_row.is_empty() {
                        rows.push(current_row);
                    }
                    Some(MathNode::Matrix {
                        left: left.into(),
                        right: right.into(),
                        rows,
                    })
                }
                "overline" => Some(MathNode::Accent {
                    accent: AccentKind::Overline,
                    body: Box::new(self.parse_arg()),
                }),
                "underline" => Some(MathNode::Accent {
                    accent: AccentKind::Underline,
                    body: Box::new(self.parse_arg()),
                }),
                "hat" | "widehat" => Some(MathNode::Accent {
                    accent: AccentKind::Hat,
                    body: Box::new(self.parse_arg()),
                }),
                "bar" => Some(MathNode::Accent {
                    accent: AccentKind::Bar,
                    body: Box::new(self.parse_arg()),
                }),
                "vec" => Some(MathNode::Accent {
                    accent: AccentKind::Vec,
                    body: Box::new(self.parse_arg()),
                }),
                "tilde" | "widetilde" => Some(MathNode::Accent {
                    accent: AccentKind::Tilde,
                    body: Box::new(self.parse_arg()),
                }),
                "dot" => Some(MathNode::Accent {
                    accent: AccentKind::Dot,
                    body: Box::new(self.parse_arg()),
                }),
                "text" | "textrm" | "mbox" => Some(MathNode::Text(self.parse_raw_group_text())),
                "mathbf" | "boldsymbol" | "bm" => Some(MathNode::Styled {
                    style: MathStyle::Bold,
                    body: Box::new(self.parse_arg()),
                }),
                "mathrm" | "operatorname" => Some(MathNode::Styled {
                    style: MathStyle::Roman,
                    body: Box::new(self.parse_arg()),
                }),
                "mathit" => Some(MathNode::Styled {
                    style: MathStyle::Italic,
                    body: Box::new(self.parse_arg()),
                }),
                "mathbb" | "mathcal" | "mathfrak" | "mathsf" => Some(MathNode::Styled {
                    style: MathStyle::Bold,
                    body: Box::new(self.parse_arg()),
                }),
                "color" => {
                    let _color_name = self.parse_raw_group_text();
                    Some(self.parse_arg())
                }
                "," | "thinspace" => Some(MathNode::Space(3.0)),
                ":" | ";" | "medspace" => Some(MathNode::Space(5.0)),
                "quad" => Some(MathNode::Space(12.0)),
                "qquad" => Some(MathNode::Space(24.0)),
                "!" => Some(MathNode::Space(-2.0)),
                " " => Some(MathNode::Space(6.0)),
                "displaystyle" | "textstyle" | "scriptstyle" | "limits" | "nolimits" => {
                    Some(MathNode::Row(Vec::new()))
                }
                other => {
                    if let Some(sym) = lookup_latex_symbol(other) {
                        Some(MathNode::Operator(sym.to_string()))
                    } else if is_named_math_func(other) {
                        Some(MathNode::Text(other.to_string()))
                    } else {
                        Some(MathNode::Text(other.to_string()))
                    }
                }
            },
        }
    }
}

fn is_big_limit_operator(node: &MathNode) -> bool {
    match node {
        MathNode::Operator(op) => matches!(op.as_str(), "∑" | "∏" | "∫" | "∬" | "∮" | "⋃" | "⋂"),
        MathNode::Text(t) => matches!(t.as_str(), "lim" | "sup" | "inf" | "max" | "min" | "argmax" | "argmin"),
        _ => false,
    }
}

fn is_named_math_func(cmd: &str) -> bool {
    matches!(
        cmd,
        "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "arcsin" | "arccos" | "arctan"
            | "sinh" | "cosh" | "tanh" | "log" | "ln" | "exp" | "det" | "lim" | "sup"
            | "inf" | "max" | "min" | "gcd" | "deg" | "dim" | "ker" | "Pr" | "arg"
            | "argmax" | "argmin" | "mod"
    )
}

fn lookup_latex_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        // Greek lowercase
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" | "varpi" => "π",
        "rho" | "varrho" => "ρ",
        "sigma" | "varsigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" | "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        // Greek uppercase
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // Big operators & calculus
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        // Arithmetic & relations
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "div" => "÷",
        "cdot" | "centerdot" => "·",
        "circ" => "∘",
        "bullet" => "•",
        "star" => "⋆",
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "neq" | "ne" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        // Sets & logic
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "supset" => "⊃",
        "subseteq" => "⊆",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "bigcup" => "⋃",
        "bigcap" => "⋂",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "therefore" => "∴",
        "because" => "∵",
        // Arrows
        "rightarrow" | "to" => "→",
        "leftarrow" | "gets" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "uparrow" => "↑",
        "downarrow" => "↓",
        // Misc & delimiters
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "angle" => "∠",
        "degree" => "°",
        "perp" => "⊥",
        "parallel" => "∥",
        "prime" => "′",
        "hbar" => "ℏ",
        "ell" => "ℓ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "{" => "{",
        "}" => "}",
        "|" | "Vert" => "‖",
        "vert" => "|",
        "%" => "%",
        "$" => "$",
        "_" => "_",
        "#" => "#",
        "&" => "&",
        _ => return None,
    })
}

/// Parse raw LaTeX string into a `MathNode` AST.
pub fn parse_latex(raw: &str) -> MathNode {
    let cleaned = strip_latex_delimiters(raw);
    let tokens = tokenize(cleaned);
    let mut parser = Parser::new(&tokens);
    parser.parse_sequence(false, false)
}

/// Convert a LaTeX math expression into standard Presentation MathML.
pub fn latex_to_mathml(raw: &str) -> String {
    let ast = parse_latex(raw);
    let mut out = String::from(r#"<math xmlns="http://www.w3.org/1998/Math/MathML" display="block">"#);
    write_mathml(&ast, &mut out);
    out.push_str("</math>");
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn write_mathml(node: &MathNode, out: &mut String) {
    match node {
        MathNode::Row(items) => {
            out.push_str("<mrow>");
            for item in items {
                write_mathml(item, out);
            }
            out.push_str("</mrow>");
        }
        MathNode::Number(n) => {
            let _ = write!(out, "<mn>{}</mn>", xml_escape(n));
        }
        MathNode::Ident(id) => {
            let _ = write!(out, "<mi>{}</mi>", xml_escape(id));
        }
        MathNode::Operator(op) => {
            let _ = write!(out, "<mo>{}</mo>", xml_escape(op));
        }
        MathNode::Text(t) => {
            let _ = write!(out, "<mtext>{}</mtext>", xml_escape(t));
        }
        MathNode::Space(px) => {
            let em = (*px / 16.0).max(0.1);
            let _ = write!(out, r#"<mspace width="{em:.2}em"/>"#);
        }
        MathNode::Fraction { num, den } => {
            out.push_str("<mfrac>");
            write_mathml(num, out);
            write_mathml(den, out);
            out.push_str("</mfrac>");
        }
        MathNode::Sqrt { index, radicand } => {
            if let Some(idx) = index {
                out.push_str("<mroot>");
                write_mathml(radicand, out);
                write_mathml(idx, out);
                out.push_str("</mroot>");
            } else {
                out.push_str("<msqrt>");
                write_mathml(radicand, out);
                out.push_str("</msqrt>");
            }
        }
        MathNode::Script {
            base,
            sub,
            sup,
            limits,
        } => match (sub, sup, *limits) {
            (Some(lo), Some(hi), true) => {
                out.push_str("<munderover>");
                write_mathml(base, out);
                write_mathml(lo, out);
                write_mathml(hi, out);
                out.push_str("</munderover>");
            }
            (Some(lo), Some(hi), false) => {
                out.push_str("<msubsup>");
                write_mathml(base, out);
                write_mathml(lo, out);
                write_mathml(hi, out);
                out.push_str("</msubsup>");
            }
            (Some(lo), None, true) => {
                out.push_str("<munder>");
                write_mathml(base, out);
                write_mathml(lo, out);
                out.push_str("</munder>");
            }
            (Some(lo), None, false) => {
                out.push_str("<msub>");
                write_mathml(base, out);
                write_mathml(lo, out);
                out.push_str("</msub>");
            }
            (None, Some(hi), true) => {
                out.push_str("<mover>");
                write_mathml(base, out);
                write_mathml(hi, out);
                out.push_str("</mover>");
            }
            (None, Some(hi), false) => {
                out.push_str("<msup>");
                write_mathml(base, out);
                write_mathml(hi, out);
                out.push_str("</msup>");
            }
            (None, None, _) => write_mathml(base, out),
        },
        MathNode::Delimited { left, body, right } => {
            out.push_str("<mrow>");
            if !left.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(left));
            }
            write_mathml(body, out);
            if !right.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(right));
            }
            out.push_str("</mrow>");
        }
        MathNode::Accent { accent, body } => match accent {
            AccentKind::Underline => {
                out.push_str("<munder>");
                write_mathml(body, out);
                out.push_str(r#"<mo stretchy="true">_</mo></munder>"#);
            }
            _ => {
                let sym = match accent {
                    AccentKind::Overline | AccentKind::Bar => "¯",
                    AccentKind::Hat => "^",
                    AccentKind::Vec => "→",
                    AccentKind::Tilde => "~",
                    AccentKind::Dot => "˙",
                    AccentKind::Underline => "_",
                };
                out.push_str(r#"<mover accent="true">"#);
                write_mathml(body, out);
                let _ = write!(out, "<mo>{}</mo></mover>", xml_escape(sym));
            }
        },
        MathNode::Styled { style, body } => {
            let variant = match style {
                MathStyle::Bold => "bold",
                MathStyle::Italic => "italic",
                MathStyle::Normal | MathStyle::Roman => "normal",
            };
            let _ = write!(out, r#"<mstyle mathvariant="{variant}">"#);
            write_mathml(body, out);
            out.push_str("</mstyle>");
        }
        MathNode::Matrix { left, right, rows } => {
            out.push_str("<mrow>");
            if !left.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(left));
            }
            out.push_str("<mtable>");
            for row in rows {
                out.push_str("<mtr>");
                for cell in row {
                    out.push_str("<mtd>");
                    write_mathml(cell, out);
                    out.push_str("</mtd>");
                }
                out.push_str("</mtr>");
            }
            out.push_str("</mtable>");
            if !right.is_empty() {
                let _ = write!(out, r#"<mo stretchy="true">{}</mo>"#, xml_escape(right));
            }
            out.push_str("</mrow>");
        }
    }
}

/// Positioned drawing primitive produced by the 2D mathematical layout engine.
#[derive(Debug, Clone, PartialEq)]
pub enum FormulaDrawCmd {
    Text {
        x: f32,
        /// Baseline Y coordinate.
        baseline_y: f32,
        text: String,
        font_size: f32,
        italic: bool,
        bold: bool,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        thickness: f32,
    },
    Polyline {
        points: Vec<(f32, f32)>,
        thickness: f32,
    },
}

/// Complete 2D laid-out formula ready for SVG export or crisp HiDPI rasterization.
#[derive(Debug, Clone)]
pub struct FormulaLayout {
    pub width: f32,
    pub height: f32,
    pub baseline_y: f32,
    pub padding: f32,
    pub commands: Vec<FormulaDrawCmd>,
}

#[derive(Debug, Clone)]
struct LayoutBox {
    width: f32,
    ascent: f32,
    descent: f32,
    commands: Vec<FormulaDrawCmd>,
}

impl LayoutBox {
    fn height(&self) -> f32 {
        self.ascent + self.descent
    }

    fn shift(&mut self, dx: f32, dy: f32) {
        for cmd in &mut self.commands {
            match cmd {
                FormulaDrawCmd::Text { x, baseline_y, .. } => {
                    *x += dx;
                    *baseline_y += dy;
                }
                FormulaDrawCmd::Line { x1, y1, x2, y2, .. } => {
                    *x1 += dx;
                    *y1 += dy;
                    *x2 += dx;
                    *y2 += dy;
                }
                FormulaDrawCmd::Polyline { points, .. } => {
                    for (px, py) in points {
                        *px += dx;
                        *py += dy;
                    }
                }
            }
        }
    }
}

/// Compute exact 2D typographic layout for a LaTeX expression at `base_font_size` logical pixels.
pub fn layout_formula(raw: &str, base_font_size: f32) -> FormulaLayout {
    let ast = parse_latex(raw);
    let font_size = base_font_size.clamp(12.0, 96.0);
    let mut root = layout_node(&ast, font_size, MathStyle::Normal);
    let pad = (font_size * 0.65).max(12.0);
    let baseline_y = pad + root.ascent;
    root.shift(pad, baseline_y);
    FormulaLayout {
        width: (root.width + pad * 2.0).max(48.0),
        height: (root.height() + pad * 2.0).max(36.0),
        baseline_y,
        padding: pad,
        commands: root.commands,
    }
}

fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let mut w = 0.0f32;
    for ch in text.chars() {
        let factor = match ch {
            'i' | 'l' | 'I' | '1' | '.' | ',' | ':' | ';' | '|' => 0.38,
            'm' | 'w' | 'M' | 'W' | '∑' | '∏' | '∞' | 'Ω' | 'Φ' | 'Ψ' => 0.85,
            ' ' => 0.30,
            c if !c.is_ascii() && (c as u32) > 0x2E80 => 1.0,
            _ => 0.60,
        };
        w += font_size * factor;
    }
    w.max(font_size * 0.35)
}

fn layout_node(node: &MathNode, font_size: f32, style: MathStyle) -> LayoutBox {
    let min_fs = (font_size * 0.68).max(9.0);
    match node {
        MathNode::Row(items) => {
            let mut x = 0.0f32;
            let mut ascent = font_size * 0.72;
            let mut descent = font_size * 0.24;
            let mut cmds = Vec::new();
            for (idx, item) in items.iter().enumerate() {
                let mut child = layout_node(item, font_size, style);
                let is_bin_op = matches!(item, MathNode::Operator(op) if matches!(op.as_str(), "+" | "-" | "=" | "<" | ">" | "≤" | "≥" | "≠" | "≈" | "±" | "×" | "÷" | "→" | "⇒" | "⇔"));
                if is_bin_op && idx > 0 {
                    x += font_size * 0.18;
                }
                child.shift(x, 0.0);
                x += child.width;
                if is_bin_op {
                    x += font_size * 0.18;
                }
                ascent = ascent.max(child.ascent);
                descent = descent.max(child.descent);
                cmds.extend(child.commands);
            }
            LayoutBox {
                width: x,
                ascent,
                descent,
                commands: cmds,
            }
        }
        MathNode::Number(n) => {
            let w = estimate_text_width(n, font_size);
            LayoutBox {
                width: w,
                ascent: font_size * 0.75,
                descent: font_size * 0.20,
                commands: vec![FormulaDrawCmd::Text {
                    x: 0.0,
                    baseline_y: 0.0,
                    text: n.clone(),
                    font_size,
                    italic: false,
                    bold: style == MathStyle::Bold,
                }],
            }
        }
        MathNode::Ident(id) => {
            let w = estimate_text_width(id, font_size);
            LayoutBox {
                width: w,
                ascent: font_size * 0.75,
                descent: font_size * 0.24,
                commands: vec![FormulaDrawCmd::Text {
                    x: 0.0,
                    baseline_y: 0.0,
                    text: id.clone(),
                    font_size,
                    italic: style != MathStyle::Roman,
                    bold: style == MathStyle::Bold,
                }],
            }
        }
        MathNode::Operator(op) => {
            let big = matches!(op.as_str(), "∑" | "∏" | "∫" | "∬" | "∮" | "⋃" | "⋂");
            let fs = if big { font_size * 1.45 } else { font_size };
            let w = estimate_text_width(op, fs);
            let y_shift = if big { font_size * 0.16 } else { 0.0 };
            LayoutBox {
                width: w,
                ascent: fs * 0.78 - y_shift,
                descent: fs * 0.28 + y_shift,
                commands: vec![FormulaDrawCmd::Text {
                    x: 0.0,
                    baseline_y: y_shift,
                    text: op.clone(),
                    font_size: fs,
                    italic: false,
                    bold: style == MathStyle::Bold,
                }],
            }
        }
        MathNode::Text(t) => {
            let w = estimate_text_width(t, font_size);
            LayoutBox {
                width: w,
                ascent: font_size * 0.75,
                descent: font_size * 0.24,
                commands: vec![FormulaDrawCmd::Text {
                    x: 0.0,
                    baseline_y: 0.0,
                    text: t.clone(),
                    font_size,
                    italic: style == MathStyle::Italic,
                    bold: style == MathStyle::Bold,
                }],
            }
        }
        MathNode::Space(px) => LayoutBox {
            width: (*px).max(0.0),
            ascent: 0.0,
            descent: 0.0,
            commands: Vec::new(),
        },
        MathNode::Fraction { num, den } => {
            let sub_fs = (font_size * 0.86).max(10.0);
            let mut num_box = layout_node(num, sub_fs, style);
            let mut den_box = layout_node(den, sub_fs, style);
            let pad_x = font_size * 0.18;
            let bar_w = num_box.width.max(den_box.width) + pad_x * 2.0;
            let axis_y = -font_size * 0.28;
            let gap = (font_size * 0.14).max(2.5);
            let thickness = (font_size * 0.065).max(1.25);

            let num_dx = (bar_w - num_box.width) * 0.5;
            let num_dy = axis_y - gap - num_box.descent;
            num_box.shift(num_dx, num_dy);

            let den_dx = (bar_w - den_box.width) * 0.5;
            let den_dy = axis_y + gap + den_box.ascent;
            den_box.shift(den_dx, den_dy);

            let ascent = (-num_dy + num_box.ascent).max(font_size * 0.8);
            let descent = (den_dy + den_box.descent).max(font_size * 0.35);

            let mut cmds = num_box.commands;
            cmds.push(FormulaDrawCmd::Line {
                x1: 0.0,
                y1: axis_y,
                x2: bar_w,
                y2: axis_y,
                thickness,
            });
            cmds.extend(den_box.commands);
            LayoutBox {
                width: bar_w + font_size * 0.12,
                ascent,
                descent,
                commands: cmds,
            }
        }
        MathNode::Sqrt { index, radicand } => {
            let mut body = layout_node(radicand, font_size, style);
            let hook_w = font_size * 0.55;
            let top_pad = (font_size * 0.18).max(3.0);
            let thickness = (font_size * 0.065).max(1.25);

            let mut idx_w = 0.0f32;
            let mut cmds = Vec::new();
            if let Some(idx_node) = index {
                let mut idx_box = layout_node(idx_node, (font_size * 0.58).max(8.0), style);
                idx_w = (idx_box.width - hook_w * 0.3).max(0.0);
                idx_box.shift(0.0, -(body.ascent * 0.45));
                cmds.extend(idx_box.commands);
            }

            let rad_start_x = idx_w;
            let body_x = rad_start_x + hook_w;
            body.shift(body_x, 0.0);

            let top_y = -(body.ascent + top_pad);
            let bot_y = body.descent * 0.65;
            let mid_y = (top_y + bot_y) * 0.35;
            let end_x = body_x + body.width + font_size * 0.12;

            cmds.push(FormulaDrawCmd::Polyline {
                points: vec![
                    (rad_start_x, mid_y),
                    (rad_start_x + hook_w * 0.28, mid_y - font_size * 0.08),
                    (rad_start_x + hook_w * 0.52, bot_y),
                    (body_x - font_size * 0.05, top_y),
                    (end_x, top_y),
                ],
                thickness,
            });
            cmds.extend(body.commands);

            LayoutBox {
                width: end_x + font_size * 0.08,
                ascent: body.ascent + top_pad + thickness,
                descent: body.descent.max(bot_y + thickness),
                commands: cmds,
            }
        }
        MathNode::Script {
            base,
            sub,
            sup,
            limits,
        } => {
            let mut base_box = layout_node(base, font_size, style);
            let mut cmds = Vec::new();
            if *limits {
                let mut sub_box = sub.as_ref().map(|n| layout_node(n, min_fs, style));
                let mut sup_box = sup.as_ref().map(|n| layout_node(n, min_fs, style));
                let total_w = base_box
                    .width
                    .max(sub_box.as_ref().map_or(0.0, |b| b.width))
                    .max(sup_box.as_ref().map_or(0.0, |b| b.width));
                let gap = (font_size * 0.12).max(2.0);
                base_box.shift((total_w - base_box.width) * 0.5, 0.0);
                let mut ascent = base_box.ascent;
                let mut descent = base_box.descent;
                cmds.extend(base_box.commands);

                if let Some(mut sb) = sup_box.take() {
                    let dy = -(base_box.ascent + gap + sb.descent);
                    sb.shift((total_w - sb.width) * 0.5, dy);
                    ascent = ascent.max(-dy + sb.ascent);
                    cmds.extend(sb.commands);
                }
                if let Some(mut sb) = sub_box.take() {
                    let dy = base_box.descent + gap + sb.ascent;
                    sb.shift((total_w - sb.width) * 0.5, dy);
                    descent = descent.max(dy + sb.descent);
                    cmds.extend(sb.commands);
                }
                LayoutBox {
                    width: total_w + font_size * 0.14,
                    ascent,
                    descent,
                    commands: cmds,
                }
            } else {
                let script_x = base_box.width + font_size * 0.04;
                let mut max_w = base_box.width;
                let mut ascent = base_box.ascent;
                let mut descent = base_box.descent;
                cmds.extend(base_box.commands);

                if let Some(sup_node) = sup {
                    let mut sb = layout_node(sup_node, min_fs, style);
                    let dy = -(base_box.ascent * 0.52);
                    sb.shift(script_x, dy);
                    max_w = max_w.max(script_x + sb.width);
                    ascent = ascent.max(-dy + sb.ascent);
                    cmds.extend(sb.commands);
                }
                if let Some(sub_node) = sub {
                    let mut sb = layout_node(sub_node, min_fs, style);
                    let dy = base_box.descent + min_fs * 0.35;
                    sb.shift(script_x, dy);
                    max_w = max_w.max(script_x + sb.width);
                    descent = descent.max(dy + sb.descent);
                    cmds.extend(sb.commands);
                }
                LayoutBox {
                    width: max_w + font_size * 0.04,
                    ascent,
                    descent,
                    commands: cmds,
                }
            }
        }
        MathNode::Delimited { left, body, right } => {
            let mut inner = layout_node(body, font_size, style);
            wrap_with_delimiters(left, &mut inner, right, font_size)
        }
        MathNode::Accent { accent, body } => {
            let inner = layout_node(body, font_size, style);
            let mut cmds = inner.commands;
            let thickness = (font_size * 0.06).max(1.2);
            let mut ascent = inner.ascent;
            let mut descent = inner.descent;
            match accent {
                AccentKind::Overline | AccentKind::Bar => {
                    let y = -(inner.ascent + font_size * 0.12);
                    cmds.push(FormulaDrawCmd::Line {
                        x1: 0.0,
                        y1: y,
                        x2: inner.width,
                        y2: y,
                        thickness,
                    });
                    ascent = inner.ascent + font_size * 0.2;
                }
                AccentKind::Underline => {
                    let y = inner.descent + font_size * 0.12;
                    cmds.push(FormulaDrawCmd::Line {
                        x1: 0.0,
                        y1: y,
                        x2: inner.width,
                        y2: y,
                        thickness,
                    });
                    descent = inner.descent + font_size * 0.2;
                }
                _ => {
                    let sym = match accent {
                        AccentKind::Hat => "^",
                        AccentKind::Vec => "→",
                        AccentKind::Tilde => "~",
                        AccentKind::Dot => "·",
                        _ => "¯",
                    };
                    let acc_fs = (font_size * 0.72).max(10.0);
                    let acc_w = estimate_text_width(sym, acc_fs);
                    let y = -(inner.ascent + font_size * 0.06);
                    cmds.push(FormulaDrawCmd::Text {
                        x: (inner.width - acc_w) * 0.5,
                        baseline_y: y,
                        text: sym.into(),
                        font_size: acc_fs,
                        italic: false,
                        bold: false,
                    });
                    ascent = inner.ascent + acc_fs * 0.55;
                }
            }
            LayoutBox {
                width: inner.width,
                ascent,
                descent,
                commands: cmds,
            }
        }
        MathNode::Styled { style: s, body } => layout_node(body, font_size, *s),
        MathNode::Matrix { left, right, rows } => {
            let cell_fs = (font_size * 0.9).max(10.0);
            let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
            let mut laid_rows: Vec<Vec<LayoutBox>> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| layout_node(c, cell_fs, style))
                        .collect()
                })
                .collect();
            let mut col_widths = vec![0.0f32; col_count];
            let mut row_heights = Vec::with_capacity(laid_rows.len());
            for row in &laid_rows {
                let mut max_a = cell_fs * 0.72;
                let mut max_d = cell_fs * 0.24;
                for (ci, cell) in row.iter().enumerate() {
                    col_widths[ci] = col_widths[ci].max(cell.width);
                    max_a = max_a.max(cell.ascent);
                    max_d = max_d.max(cell.descent);
                }
                row_heights.push((max_a, max_d));
            }
            let col_gap = cell_fs * 0.75;
            let row_gap = cell_fs * 0.35;
            let total_w: f32 = col_widths.iter().sum::<f32>()
                + col_gap * (col_count.saturating_sub(1) as f32);
            let total_h: f32 = row_heights.iter().map(|(a, d)| a + d).sum::<f32>()
                + row_gap * (row_heights.len().saturating_sub(1) as f32);
            let top_y = -total_h * 0.5 - font_size * 0.25;

            let mut cmds = Vec::new();
            let mut cur_y = top_y;
            for (ri, row) in laid_rows.iter_mut().enumerate() {
                let (ra, rd) = row_heights[ri];
                let baseline = cur_y + ra;
                let mut cur_x = 0.0f32;
                for (ci, cell) in row.iter_mut().enumerate() {
                    let cw = col_widths[ci];
                    cell.shift(cur_x + (cw - cell.width) * 0.5, baseline);
                    cmds.extend(std::mem::take(&mut cell.commands));
                    cur_x += cw + col_gap;
                }
                cur_y += ra + rd + row_gap;
            }
            let mut inner = LayoutBox {
                width: total_w,
                ascent: -top_y,
                descent: (total_h + top_y).max(font_size * 0.25),
                commands: cmds,
            };
            wrap_with_delimiters(left, &mut inner, right, font_size)
        }
    }
}

fn wrap_with_delimiters(left: &str, inner: &mut LayoutBox, right: &str, font_size: f32) -> LayoutBox {
    let delim_h = inner.height().max(font_size);
    let delim_w = if delim_h > font_size * 1.4 {
        (font_size * 0.48).max(8.0)
    } else {
        (font_size * 0.38).max(6.0)
    };
    let top_y = -inner.ascent;
    let bot_y = inner.descent;
    let thickness = (font_size * 0.065).max(1.25);

    let mut x = 0.0f32;
    let mut cmds = Vec::new();
    if !left.is_empty() {
        push_stretch_delimiter(&mut cmds, left, x, top_y, bot_y, delim_w, font_size, thickness);
        x += delim_w + font_size * 0.08;
    }
    inner.shift(x, 0.0);
    cmds.extend(std::mem::take(&mut inner.commands));
    x += inner.width;
    if !right.is_empty() {
        x += font_size * 0.08;
        push_stretch_delimiter(&mut cmds, right, x, top_y, bot_y, delim_w, font_size, thickness);
        x += delim_w;
    }
    LayoutBox {
        width: x,
        ascent: inner.ascent,
        descent: inner.descent,
        commands: cmds,
    }
}

#[allow(clippy::too_many_arguments)]
fn push_stretch_delimiter(
    cmds: &mut Vec<FormulaDrawCmd>,
    delim: &str,
    x: f32,
    top_y: f32,
    bot_y: f32,
    width: f32,
    font_size: f32,
    thickness: f32,
) {
    let h = bot_y - top_y;
    if h <= font_size * 1.45 {
        cmds.push(FormulaDrawCmd::Text {
            x,
            baseline_y: 0.0,
            text: delim.to_string(),
            font_size,
            italic: false,
            bold: false,
        });
        return;
    }
    let mid_y = (top_y + bot_y) * 0.5;
    match delim {
        "(" => {
            cmds.push(FormulaDrawCmd::Polyline {
                points: vec![
                    (x + width * 0.85, top_y),
                    (x + width * 0.35, top_y + h * 0.22),
                    (x + width * 0.18, mid_y),
                    (x + width * 0.35, bot_y - h * 0.22),
                    (x + width * 0.85, bot_y),
                ],
                thickness,
            });
        }
        ")" => {
            cmds.push(FormulaDrawCmd::Polyline {
                points: vec![
                    (x + width * 0.15, top_y),
                    (x + width * 0.65, top_y + h * 0.22),
                    (x + width * 0.82, mid_y),
                    (x + width * 0.65, bot_y - h * 0.22),
                    (x + width * 0.15, bot_y),
                ],
                thickness,
            });
        }
        "[" => {
            cmds.push(FormulaDrawCmd::Polyline {
                points: vec![
                    (x + width * 0.85, top_y),
                    (x + width * 0.25, top_y),
                    (x + width * 0.25, bot_y),
                    (x + width * 0.85, bot_y),
                ],
                thickness,
            });
        }
        "]" => {
            cmds.push(FormulaDrawCmd::Polyline {
                points: vec![
                    (x + width * 0.15, top_y),
                    (x + width * 0.75, top_y),
                    (x + width * 0.75, bot_y),
                    (x + width * 0.15, bot_y),
                ],
                thickness,
            });
        }
        "{" => {
            cmds.push(FormulaDrawCmd::Polyline {
                points: vec![
                    (x + width * 0.85, top_y),
                    (x + width * 0.45, top_y + h * 0.08),
                    (x + width * 0.45, mid_y - h * 0.06),
                    (x + width * 0.12, mid_y),
                    (x + width * 0.45, mid_y + h * 0.06),
                    (x + width * 0.45, bot_y - h * 0.08),
                    (x + width * 0.85, bot_y),
                ],
                thickness,
            });
        }
        "}" => {
            cmds.push(FormulaDrawCmd::Polyline {
                points: vec![
                    (x + width * 0.15, top_y),
                    (x + width * 0.55, top_y + h * 0.08),
                    (x + width * 0.55, mid_y - h * 0.06),
                    (x + width * 0.88, mid_y),
                    (x + width * 0.55, mid_y + h * 0.06),
                    (x + width * 0.55, bot_y - h * 0.08),
                    (x + width * 0.15, bot_y),
                ],
                thickness,
            });
        }
        "|" => {
            cmds.push(FormulaDrawCmd::Line {
                x1: x + width * 0.5,
                y1: top_y,
                x2: x + width * 0.5,
                y2: bot_y,
                thickness,
            });
        }
        "‖" => {
            cmds.push(FormulaDrawCmd::Line {
                x1: x + width * 0.3,
                y1: top_y,
                x2: x + width * 0.3,
                y2: bot_y,
                thickness,
            });
            cmds.push(FormulaDrawCmd::Line {
                x1: x + width * 0.7,
                y1: top_y,
                x2: x + width * 0.7,
                y2: bot_y,
                thickness,
            });
        }
        _ => {
            cmds.push(FormulaDrawCmd::Text {
                x,
                baseline_y: 0.0,
                text: delim.to_string(),
                font_size: font_size * 1.25,
                italic: false,
                bold: false,
            });
        }
    }
}

/// Export a LaTeX formula as a standalone high-precision vector SVG document.
pub fn export_formula_svg(raw: &str, base_font_size: f32) -> String {
    let layout = layout_formula(raw, base_font_size);
    let mut svg = String::new();
    let _ = write!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.1}" height="{h:.1}" viewBox="0 0 {w:.1} {h:.1}">"##,
        w = layout.width,
        h = layout.height
    );
    svg.push_str("\n  <rect width=\"100%\" height=\"100%\" rx=\"8\" fill=\"#FFFFFF\"/>\n");
    for cmd in &layout.commands {
        match cmd {
            FormulaDrawCmd::Text {
                x,
                baseline_y,
                text,
                font_size,
                italic,
                bold,
            } => {
                let style = if *italic { "italic" } else { "normal" };
                let weight = if *bold { "700" } else { "400" };
                let _ = writeln!(
                    svg,
                    r##"  <text x="{x:.2}" y="{baseline_y:.2}" font-family="Cambria Math, STIX Two Math, Georgia, serif" font-size="{font_size:.2}" font-style="{style}" font-weight="{weight}" fill="#1E1E1E">{}</text>"##,
                    xml_escape(text)
                );
            }
            FormulaDrawCmd::Line {
                x1,
                y1,
                x2,
                y2,
                thickness,
            } => {
                let _ = writeln!(
                    svg,
                    r##"  <line x1="{x1:.2}" y1="{y1:.2}" x2="{x2:.2}" y2="{y2:.2}" stroke="#1E1E1E" stroke-width="{thickness:.2}" stroke-linecap="round"/>"##
                );
            }
            FormulaDrawCmd::Polyline { points, thickness } => {
                let pts = points
                    .iter()
                    .map(|(px, py)| format!("{px:.2},{py:.2}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let _ = writeln!(
                    svg,
                    r##"  <polyline points="{pts}" fill="none" stroke="#1E1E1E" stroke-width="{thickness:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
                );
            }
        }
    }
    svg.push_str("</svg>\n");
    svg
}

/// Render a LaTeX formula onto a crisp HiDPI `BgraFrame` using native Windows GDI font rasterization
/// (with anti-aliased vector strokes for fraction bars, radicals, and stretch delimiters).
pub fn render_formula_bgra(
    raw: &str,
    base_font_size: f32,
    dpi_scale: f32,
    foreground: RgbaColor,
    background: RgbaColor,
) -> BgraFrame {
    let scale = dpi_scale.clamp(1.0, 4.0);
    let layout = layout_formula(raw, base_font_size);
    let width = ((layout.width * scale).ceil() as u32).clamp(32, 4096);
    let height = ((layout.height * scale).ceil() as u32).clamp(24, 4096);

    #[cfg(target_os = "windows")]
    if let Some(frame) = render_formula_win32_gdi(&layout, width, height, scale, foreground, background) {
        return frame;
    }

    // Pure-Rust deterministic fallback rasterizer (used if GDI DC allocation ever fails).
    let mut frame = BgraFrame::new_solid(width, height, background);
    let mut pixels = frame.data.to_vec();
    for cmd in &layout.commands {
        draw_formula_cmd_software(&mut pixels, width, height, scale, cmd, foreground);
    }
    frame.data = std::sync::Arc::from(pixels);
    frame.dpi_scale = scale;
    frame
}

#[cfg(target_os = "windows")]
fn render_formula_win32_gdi(
    layout: &FormulaLayout,
    width: u32,
    height: u32,
    scale: f32,
    foreground: RgbaColor,
    background: RgbaColor,
) -> Option<BgraFrame> {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, SelectObject,
        SetBkMode, SetTextAlign, SetTextColor, TextOutW, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, FF_ROMAN,
        OUT_TT_PRECIS, TA_BASELINE, TA_LEFT, TRANSPARENT,
    };

    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm = match CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
            Ok(bm) if !bm.is_invalid() && !bits_ptr.is_null() => bm,
            _ => {
                let _ = DeleteDC(hdc);
                return None;
            }
        };

        let old_bm = SelectObject(hdc, hbm.into());
        let byte_len = (width as usize) * (height as usize) * 4;
        let slice = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, byte_len);

        // Fill background (opaque BGRA)
        for px in slice.chunks_exact_mut(4) {
            px[0] = background.b;
            px[1] = background.g;
            px[2] = background.r;
            px[3] = background.a;
        }

        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextAlign(hdc, TA_LEFT | TA_BASELINE);
        let colorref = COLORREF(
            (foreground.r as u32) | ((foreground.g as u32) << 8) | ((foreground.b as u32) << 16),
        );
        let _ = SetTextColor(hdc, colorref);

        let math_face: Vec<u16> = "Cambria Math\0".encode_utf16().collect();
        let cjk_face: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        for cmd in &layout.commands {
            if let FormulaDrawCmd::Text {
                x,
                baseline_y,
                text,
                font_size,
                italic,
                bold,
            } = cmd
            {
                let px_h = -((font_size * scale).round() as i32).max(8);
                let weight = if *bold { 700 } else { 400 };
                let has_cjk = text.chars().any(|c| (c as u32) >= 0x2E80);
                let active_face = if has_cjk { &cjk_face } else { &math_face };
                let hfont = CreateFontW(
                    px_h,
                    0,
                    0,
                    0,
                    weight,
                    u32::from(*italic),
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_TT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    FF_ROMAN.0 as u32,
                    windows::core::PCWSTR(active_face.as_ptr()),
                );
                if !hfont.is_invalid() {
                    let old_f = SelectObject(hdc, hfont.into());
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let _ = TextOutW(
                        hdc,
                        (*x * scale).round() as i32,
                        (*baseline_y * scale).round() as i32,
                        &wide,
                    );
                    let _ = SelectObject(hdc, old_f);
                    let _ = DeleteObject(hfont.into());
                }
            }
        }

        // GDI TextOutW zeroes alpha on touched pixels; restore opaque alpha across the card
        let mut pixels = slice.to_vec();
        for px in pixels.chunks_exact_mut(4) {
            px[3] = background.a.max(255);
        }

        // Draw crisp anti-aliased vector strokes (fraction bars, radicals, stretchy delimiters)
        for cmd in &layout.commands {
            match cmd {
                FormulaDrawCmd::Line { .. } | FormulaDrawCmd::Polyline { .. } => {
                    draw_formula_cmd_software(&mut pixels, width, height, scale, cmd, foreground);
                }
                FormulaDrawCmd::Text { .. } => {}
            }
        }

        let _ = SelectObject(hdc, old_bm);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc);

        let mut frame = BgraFrame::from_vec(width, height, width * 4, pixels)?;
        frame.dpi_scale = scale;
        Some(frame)
    }
}

fn draw_formula_cmd_software(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    scale: f32,
    cmd: &FormulaDrawCmd,
    color: RgbaColor,
) {
    match cmd {
        FormulaDrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            thickness,
        } => {
            draw_thick_line_bgra(
                pixels,
                width,
                height,
                *x1 * scale,
                *y1 * scale,
                *x2 * scale,
                *y2 * scale,
                (*thickness * scale).max(1.0),
                color,
            );
        }
        FormulaDrawCmd::Polyline { points, thickness } => {
            let th = (*thickness * scale).max(1.0);
            for win in points.windows(2) {
                draw_thick_line_bgra(
                    pixels,
                    width,
                    height,
                    win[0].0 * scale,
                    win[0].1 * scale,
                    win[1].0 * scale,
                    win[1].1 * scale,
                    th,
                    color,
                );
            }
        }
        FormulaDrawCmd::Text {
            x,
            baseline_y,
            text,
            font_size,
            ..
        } => {
            // Simple placeholder glyph box stroke if GDI was unavailable
            let gx = (*x * scale).round() as i32;
            let gy = ((*baseline_y - font_size * 0.7) * scale).round() as i32;
            let gw = (estimate_text_width(text, *font_size) * scale).round() as i32;
            let gh = (*font_size * 0.7 * scale).round() as i32;
            for py in gy.max(0)..(gy + gh).min(height as i32) {
                for px in gx.max(0)..(gx + gw).min(width as i32) {
                    if (px - gx) % 3 == 0 && (py - gy) % 2 == 0 {
                        let idx = ((py as usize) * (width as usize) + (px as usize)) * 4;
                        pixels[idx] = color.b;
                        pixels[idx + 1] = color.g;
                        pixels[idx + 2] = color.r;
                        pixels[idx + 3] = 255;
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_thick_line_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    thickness: f32,
    color: RgbaColor,
) {
    let half = (thickness * 0.5).max(0.5);
    let min_x = (x1.min(x2) - half - 1.0).floor().max(0.0) as i32;
    let max_x = (x1.max(x2) + half + 1.0).ceil().min((width - 1) as f32) as i32;
    let min_y = (y1.min(y2) - half - 1.0).floor().max(0.0) as i32;
    let max_y = (y1.max(y2) + half + 1.0).ceil().min((height - 1) as f32) as i32;

    let dx = x2 - x1;
    let dy = y2 - y1;
    let len_sq = dx * dx + dy * dy;

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let dist = if len_sq < 1e-6 {
                ((fx - x1).powi(2) + (fy - y1).powi(2)).sqrt()
            } else {
                let t = (((fx - x1) * dx + (fy - y1) * dy) / len_sq).clamp(0.0, 1.0);
                let proj_x = x1 + t * dx;
                let proj_y = y1 + t * dy;
                ((fx - proj_x).powi(2) + (fy - proj_y).powi(2)).sqrt()
            };
            let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let alpha = cov * (color.a as f32 / 255.0);
                let idx = ((py as usize) * (width as usize) + (px as usize)) * 4;
                blend_pixel_bgra(&mut pixels[idx..idx + 4], color, alpha);
            }
        }
    }
}

pub(crate) fn blend_pixel_bgra(dst: &mut [u8], src: RgbaColor, alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    dst[0] = (src.b as f32 * a + dst[0] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst[1] = (src.g as f32 * a + dst[1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst[2] = (src.r as f32 * a + dst[2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    let out_a = a + (dst[3] as f32 / 255.0) * inv;
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}
