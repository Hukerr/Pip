//! Multi-space color math (RGB, HEX, BGR, HSV/HSB, HSL, HSI, CMYK, CIE XYZ, CIE Lab,
//! Oklab, Oklch), CSS/text color parser (for Color Pin), and PixPin's Custom Color Format
//! Template Engine (`%Re`/`%Gr`/`%Bl`/`%Al`/`%Hu`/`%Sl`/`%Li`/`%Sb`/`%Va`/`%Na` + advanced
//! spaces + format suffixes `b`/`x`/`X`/`h`/`H`/`f`/`F`).

use serde::{Deserialize, Serialize};

/// 8-bit sRGB color with alpha channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for RgbaColor {
    fn default() -> Self {
        Self::rgba(0, 0, 0, 255)
    }
}

impl RgbaColor {
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };
    pub const BRAND_BLUE: Self = Self {
        r: 4,
        g: 133,
        b: 247,
        a: 255,
    };

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn to_hex_lower(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn to_hex_upper(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn to_hsv(self) -> HsvColor {
        let r = self.r as f64 / 255.0;
        let g = self.g as f64 / 255.0;
        let b = self.b as f64 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let h = compute_hue(r, g, b, max, delta);
        let s = if max == 0.0 { 0.0 } else { delta / max };
        HsvColor {
            h,
            s: s * 100.0,
            v: max * 100.0,
        }
    }

    pub fn to_hsl(self) -> HslColor {
        let r = self.r as f64 / 255.0;
        let g = self.g as f64 / 255.0;
        let b = self.b as f64 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let l = (max + min) * 0.5;
        let h = compute_hue(r, g, b, max, delta);
        let s = if delta == 0.0 {
            0.0
        } else {
            delta / (1.0 - (2.0 * l - 1.0).abs())
        };
        HslColor {
            h,
            s: s * 100.0,
            l: l * 100.0,
        }
    }

    pub fn to_hsi(self) -> HsiColor {
        let r = self.r as f64 / 255.0;
        let g = self.g as f64 / 255.0;
        let b = self.b as f64 / 255.0;
        let i = (r + g + b) / 3.0;
        let min = r.min(g).min(b);
        let s = if i == 0.0 { 0.0 } else { 1.0 - min / i };
        let num = 0.5 * ((r - g) + (r - b));
        let den = ((r - g).powi(2) + (r - b) * (g - b)).sqrt();
        let h = if den < 1e-12 {
            0.0
        } else {
            let theta = (num / den).clamp(-1.0, 1.0).acos().to_degrees();
            if b <= g {
                theta
            } else {
                360.0 - theta
            }
        };
        HsiColor {
            h,
            s: s * 100.0,
            i: i * 100.0,
        }
    }

    pub fn to_cmyk(self) -> CmykColor {
        let r = self.r as f64 / 255.0;
        let g = self.g as f64 / 255.0;
        let b = self.b as f64 / 255.0;
        let k = 1.0 - r.max(g).max(b);
        if (1.0 - k).abs() < 1e-12 {
            return CmykColor {
                c: 0.0,
                m: 0.0,
                y: 0.0,
                k: 100.0,
            };
        }
        let denom = 1.0 - k;
        CmykColor {
            c: ((1.0 - r - k) / denom) * 100.0,
            m: ((1.0 - g - k) / denom) * 100.0,
            y: ((1.0 - b - k) / denom) * 100.0,
            k: k * 100.0,
        }
    }

    pub fn to_xyz(self) -> XyzColor {
        let r = srgb_to_linear(self.r as f64 / 255.0);
        let g = srgb_to_linear(self.g as f64 / 255.0);
        let b = srgb_to_linear(self.b as f64 / 255.0);
        XyzColor {
            x: (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) * 100.0,
            y: (0.2126729 * r + 0.7151522 * g + 0.0721750 * b) * 100.0,
            z: (0.0193339 * r + 0.1191920 * g + 0.9503041 * b) * 100.0,
        }
    }

    pub fn to_lab(self) -> LabColor {
        let xyz = self.to_xyz();
        // D65 reference white
        let fx = lab_f(xyz.x / 95.047);
        let fy = lab_f(xyz.y / 100.000);
        let fz = lab_f(xyz.z / 108.883);
        LabColor {
            l: 116.0 * fy - 16.0,
            a: 500.0 * (fx - fy),
            b: 200.0 * (fy - fz),
        }
    }

    pub fn to_oklab(self) -> OklabColor {
        let r = srgb_to_linear(self.r as f64 / 255.0);
        let g = srgb_to_linear(self.g as f64 / 255.0);
        let b = srgb_to_linear(self.b as f64 / 255.0);
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        OklabColor {
            l: 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            a: 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            b: 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        }
    }

    pub fn to_oklch(self) -> OklchColor {
        let ok = self.to_oklab();
        let c = (ok.a * ok.a + ok.b * ok.b).sqrt();
        let mut h = ok.b.atan2(ok.a).to_degrees();
        if h < 0.0 {
            h += 360.0;
        }
        OklchColor { l: ok.l, c, h }
    }

    pub fn nearest_color_name(self) -> &'static str {
        let mut best = "black";
        let mut best_dist = u32::MAX;
        for &(name, r, g, b) in NAMED_COLORS {
            let dr = self.r as i32 - r as i32;
            let dg = self.g as i32 - g as i32;
            let db = self.b as i32 - b as i32;
            let d = (dr * dr + dg * dg + db * db) as u32;
            if d < best_dist {
                best_dist = d;
                best = name;
            }
        }
        best
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HsvColor {
    pub h: f64,
    pub s: f64,
    pub v: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HslColor {
    pub h: f64,
    pub s: f64,
    pub l: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HsiColor {
    pub h: f64,
    pub s: f64,
    pub i: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CmykColor {
    pub c: f64,
    pub m: f64,
    pub y: f64,
    pub k: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct XyzColor {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LabColor {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OklabColor {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OklchColor {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

fn compute_hue(r: f64, g: f64, b: f64, max: f64, delta: f64) -> f64 {
    if delta < 1e-12 {
        return 0.0;
    }
    let raw = if (max - r).abs() < 1e-12 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (max - g).abs() < 1e-12 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    if raw < 0.0 {
        raw + 360.0
    } else {
        raw
    }
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn lab_f(t: f64) -> f64 {
    if t > 0.008856 {
        t.cbrt()
    } else {
        7.787 * t + 16.0 / 116.0
    }
}

fn hsl_to_rgba(h: f64, s_pct: f64, l_pct: f64, a: u8) -> RgbaColor {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let s = (s_pct / 100.0).clamp(0.0, 1.0);
    let l = (l_pct / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (r1, g1, b1) = match h {
        v if v < 60.0 => (c, x, 0.0),
        v if v < 120.0 => (x, c, 0.0),
        v if v < 180.0 => (0.0, c, x),
        v if v < 240.0 => (0.0, x, c),
        v if v < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    RgbaColor::rgba(
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        a,
    )
}

/// Compact set of standard color keywords for Color Pin detection and `%Na` lookup.
const NAMED_COLORS: &[(&str, u8, u8, u8)] = &[
    ("black", 0, 0, 0),
    ("white", 255, 255, 255),
    ("gray", 128, 128, 128),
    ("silver", 192, 192, 192),
    ("red", 255, 0, 0),
    ("darkred", 139, 0, 0),
    ("crimson", 220, 20, 60),
    ("coral", 255, 127, 80),
    ("orange", 255, 165, 0),
    ("gold", 255, 215, 0),
    ("yellow", 255, 255, 0),
    ("olive", 128, 128, 0),
    ("lime", 0, 255, 0),
    ("green", 0, 128, 0),
    ("teal", 0, 128, 128),
    ("cyan", 0, 255, 255),
    ("skyblue", 135, 206, 235),
    ("dodgerblue", 30, 144, 255),
    ("blue", 0, 0, 255),
    ("navy", 0, 0, 128),
    ("indigo", 75, 0, 130),
    ("purple", 128, 0, 128),
    ("violet", 238, 130, 238),
    ("magenta", 255, 0, 255),
    ("pink", 255, 192, 203),
    ("brown", 165, 42, 42),
    ("tan", 210, 180, 140),
    ("beige", 245, 245, 220),
    ("ivory", 255, 255, 240),
    ("slategray", 112, 128, 144),
];

/// Parse clipboard color strings (HEX, CSS `rgb/rgba/hsl/hsla`, named colors, comma RGB/RGBA)
/// for SwiftPin's automatic Color Pin feature.
pub fn parse_color_text(input: &str) -> Option<RgbaColor> {
    let s = input.trim();
    if s.is_empty() || s.len() > 64 {
        return None;
    }
    let lower = s.to_ascii_lowercase();

    if lower == "transparent" {
        return Some(RgbaColor::TRANSPARENT);
    }
    if let Some(&(_, r, g, b)) = NAMED_COLORS.iter().find(|&&(n, _, _, _)| n == lower) {
        return Some(RgbaColor::rgb(r, g, b));
    }

    // Hex forms: #RGB, #RGBA, #RRGGBB, #RRGGBBAA
    if let Some(hex) = lower.strip_prefix('#') {
        return parse_hex_digits(hex);
    }

    // CSS rgb(...) / rgba(...)
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_rgb_components(inner);
    }

    // CSS hsl(...) / hsla(...)
    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace())
            .filter(|t| !t.is_empty())
            .collect();
        if parts.len() == 3 || parts.len() == 4 {
            let h: f64 = parts[0].trim_end_matches("deg").parse().ok()?;
            let s_val: f64 = parts[1].trim_end_matches('%').parse().ok()?;
            let l_val: f64 = parts[2].trim_end_matches('%').parse().ok()?;
            let a = if parts.len() == 4 {
                parse_alpha_component(parts[3])?
            } else {
                255
            };
            return Some(hsl_to_rgba(h, s_val, l_val, a));
        }
        return None;
    }

    // Bare comma-separated numeric RGB(A): e.g. "4, 133, 247" or "4,133,247,128"
    if lower.contains(',') {
        return parse_rgb_components(&lower);
    }

    None
}

fn parse_hex_digits(hex: &str) -> Option<RgbaColor> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(RgbaColor::rgb(r, g, b))
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some(RgbaColor::rgba(r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(RgbaColor::rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(RgbaColor::rgba(r, g, b, a))
        }
        _ => None,
    }
}

fn parse_rgb_components(inner: &str) -> Option<RgbaColor> {
    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace())
        .filter(|t| !t.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let r: u8 = parts[0].parse().ok()?;
    let g: u8 = parts[1].parse().ok()?;
    let b: u8 = parts[2].parse().ok()?;
    let a = if parts.len() == 4 {
        parse_alpha_component(parts[3])?
    } else {
        255
    };
    Some(RgbaColor::rgba(r, g, b, a))
}

fn parse_alpha_component(s: &str) -> Option<u8> {
    if let Some(pct) = s.strip_suffix('%') {
        let v: f64 = pct.parse().ok()?;
        return Some((v.clamp(0.0, 100.0) * 2.55).round() as u8);
    }
    if s.contains('.') {
        let v: f64 = s.parse().ok()?;
        return Some((v.clamp(0.0, 1.0) * 255.0).round() as u8);
    }
    if let Ok(iv) = s.parse::<u16>() {
        if iv <= 1 {
            return Some((iv as u8) * 255);
        }
        if iv <= 255 {
            return Some(iv as u8);
        }
    }
    None
}

/// Configured color format slot in the magnifier / color picker (`Shift` cycles enabled formats).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorFormatEntry {
    pub id: String,
    pub name: String,
    pub template: String,
    pub enabled: bool,
    pub builtin: bool,
}

impl ColorFormatEntry {
    /// PixPin's 6 built-in formats (RGB and #HEX enabled by default).
    pub fn default_list() -> Vec<Self> {
        vec![
            Self {
                id: "rgb".into(),
                name: "RGB".into(),
                template: "rgb(%Re, %Gr, %Bl)".into(),
                enabled: true,
                builtin: true,
            },
            Self {
                id: "hash_hex".into(),
                name: "#HEX".into(),
                template: "#%Rex%Grx%Blx".into(),
                enabled: true,
                builtin: true,
            },
            Self {
                id: "bgr".into(),
                name: "BGR".into(),
                template: "bgr(%Bl, %Gr, %Re)".into(),
                enabled: false,
                builtin: true,
            },
            Self {
                id: "hex".into(),
                name: "HEX".into(),
                template: "%ReX%GrX%BlX".into(),
                enabled: false,
                builtin: true,
            },
            Self {
                id: "hsv".into(),
                name: "HSV".into(),
                template: "hsv(%Hu, %Sb%, %Va%)".into(),
                enabled: false,
                builtin: true,
            },
            Self {
                id: "hsl".into(),
                name: "HSL".into(),
                template: "hsl(%Hu, %Sl%, %Li%)".into(),
                enabled: false,
                builtin: true,
            },
        ]
    }
}

fn format_channel(val: u8, suffix: Option<char>) -> String {
    match suffix {
        Some('x') => format!("{val:02x}"),
        Some('X') => format!("{val:02X}"),
        Some('h') => format!("{:x}", val >> 4),
        Some('H') => format!("{:X}", val >> 4),
        Some('f') => format!("{:.2}", val as f64 / 255.0),
        Some('F') => {
            let s = format!("{:.2}", val as f64 / 255.0);
            if let Some(rest) = s.strip_prefix("0.") {
                format!(".{rest}")
            } else {
                s
            }
        }
        _ => val.to_string(),
    }
}

/// Evaluate PixPin's Custom Color Format Template Engine.
///
/// Supported tokens:
/// - `%%`: literal `%`
/// - `%Re[s]`, `%Gr[s]`, `%Bl[s]`, `%Al[s]` where optional suffix `s` is `b` (0-255, default),
///   `x`/`X` (2-digit hex), `h`/`H` (1-digit hex), `f`/`F` (0..1 float with/without leading zero)
/// - `%Hu` (hue deg), `%Sl` (HSL saturation %), `%Li` (HSL lightness %),
///   `%Sb` (HSB/HSV saturation %), `%Va` (HSV value %), `%Na` (nearest color name)
/// - Advanced spaces: `%CmykC`, `%CmykM`, `%CmykY`, `%CmykK`, `%CMYK`,
///   `%HsiH`, `%HsiS`, `%HsiI`, `%HSI`,
///   `%XyzX`, `%XyzY`, `%XyzZ`, `%XYZ`,
///   `%LabL`, `%LabA`, `%LabB`, `%LAB`,
///   `%OklabL`, `%OklabA`, `%OklabB`, `%OKLAB`,
///   `%OklchL`, `%OklchC`, `%OklchH`, `%OKLCH`
pub fn format_color_template(template: &str, color: RgbaColor) -> String {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len() + 16);
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'%' {
            let ch = template[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let rest = &template[i + 1..];
        if rest.starts_with('%') {
            out.push('%');
            i += 2;
            continue;
        }

        // Longest-first advanced space tokens
        if let Some((rendered, consumed)) = try_match_advanced_token(rest, color) {
            out.push_str(&rendered);
            i += 1 + consumed;
            continue;
        }

        // 2-char base RGBA tokens with optional 1-char format suffix
        let channel_match = if rest.starts_with("Re") {
            Some(color.r)
        } else if rest.starts_with("Gr") {
            Some(color.g)
        } else if rest.starts_with("Bl") {
            Some(color.b)
        } else if rest.starts_with("Al") {
            Some(color.a)
        } else {
            None
        };

        if let Some(ch_val) = channel_match {
            let after = &rest[2..];
            let suffix = after
                .chars()
                .next()
                .filter(|c| matches!(c, 'b' | 'x' | 'X' | 'h' | 'H' | 'f' | 'F'));
            out.push_str(&format_channel(ch_val, suffix));
            i += 1 + 2 + usize::from(suffix.is_some());
            continue;
        }

        // 2-char HSL/HSV/Name tokens
        if rest.starts_with("Hu") {
            out.push_str(&format!("{}", color.to_hsl().h.round() as i32));
            i += 3;
            continue;
        }
        if rest.starts_with("Sl") {
            out.push_str(&format!("{}", color.to_hsl().s.round() as i32));
            i += 3;
            continue;
        }
        if rest.starts_with("Li") {
            out.push_str(&format!("{}", color.to_hsl().l.round() as i32));
            i += 3;
            continue;
        }
        if rest.starts_with("Sb") {
            out.push_str(&format!("{}", color.to_hsv().s.round() as i32));
            i += 3;
            continue;
        }
        if rest.starts_with("Va") {
            out.push_str(&format!("{}", color.to_hsv().v.round() as i32));
            i += 3;
            continue;
        }
        if rest.starts_with("Na") {
            out.push_str(color.nearest_color_name());
            i += 3;
            continue;
        }

        // Unknown `%` sequence: preserve literal `%`
        out.push('%');
        i += 1;
    }

    out
}

fn try_match_advanced_token(rest: &str, color: RgbaColor) -> Option<(String, usize)> {
    let prefixes: &[(&str, fn(RgbaColor) -> String)] = &[
        ("OklabL", |c| format!("{:.4}", c.to_oklab().l)),
        ("OklabA", |c| format!("{:.4}", c.to_oklab().a)),
        ("OklabB", |c| format!("{:.4}", c.to_oklab().b)),
        ("OklchL", |c| format!("{:.4}", c.to_oklch().l)),
        ("OklchC", |c| format!("{:.4}", c.to_oklch().c)),
        ("OklchH", |c| format!("{:.2}", c.to_oklch().h)),
        ("OKLAB", |c| {
            let o = c.to_oklab();
            format!("oklab({:.4} {:.4} {:.4})", o.l, o.a, o.b)
        }),
        ("OKLCH", |c| {
            let o = c.to_oklch();
            format!("oklch({:.4} {:.4} {:.2})", o.l, o.c, o.h)
        }),
        ("CmykC", |c| format!("{:.0}", c.to_cmyk().c)),
        ("CmykM", |c| format!("{:.0}", c.to_cmyk().m)),
        ("CmykY", |c| format!("{:.0}", c.to_cmyk().y)),
        ("CmykK", |c| format!("{:.0}", c.to_cmyk().k)),
        ("CMYK", |c| {
            let k = c.to_cmyk();
            format!(
                "cmyk({:.0}%, {:.0}%, {:.0}%, {:.0}%)",
                k.c, k.m, k.y, k.k
            )
        }),
        ("HsiH", |c| format!("{:.0}", c.to_hsi().h)),
        ("HsiS", |c| format!("{:.0}", c.to_hsi().s)),
        ("HsiI", |c| format!("{:.0}", c.to_hsi().i)),
        ("HSI", |c| {
            let h = c.to_hsi();
            format!("hsi({:.0}, {:.0}%, {:.0}%)", h.h, h.s, h.i)
        }),
        ("XyzX", |c| format!("{:.2}", c.to_xyz().x)),
        ("XyzY", |c| format!("{:.2}", c.to_xyz().y)),
        ("XyzZ", |c| format!("{:.2}", c.to_xyz().z)),
        ("XYZ", |c| {
            let x = c.to_xyz();
            format!("xyz({:.2}, {:.2}, {:.2})", x.x, x.y, x.z)
        }),
        ("LabL", |c| format!("{:.2}", c.to_lab().l)),
        ("LabA", |c| format!("{:.2}", c.to_lab().a)),
        ("LabB", |c| format!("{:.2}", c.to_lab().b)),
        ("LAB", |c| {
            let l = c.to_lab();
            format!("lab({:.2} {:.2} {:.2})", l.l, l.a, l.b)
        }),
    ];
    for &(tok, f) in prefixes {
        if rest.starts_with(tok) {
            return Some((f(color), tok.len()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_template_engine_matches_pixpin_examples() {
        let c = RgbaColor::rgb(4, 133, 247);
        assert_eq!(
            format_color_template("rgb(%Re, %Gr, %Bl)", c),
            "rgb(4, 133, 247)"
        );
        assert_eq!(format_color_template("#%Rex%Grx%Blx", c), "#0485f7");
        assert_eq!(
            format_color_template("--brand: #%ReX%GrX%BlX;", c),
            "--brand: #0485F7;"
        );
        assert_eq!(format_color_template("100%% %Reh%GrH", c), "100% 08");
        let half = RgbaColor::rgba(128, 0, 255, 128);
        assert_eq!(format_color_template("%Ref %ReF %Alf", half), "0.50 .50 0.50");
        assert!(format_color_template("%OKLCH", c).starts_with("oklch("));
        assert!(format_color_template("%CMYK", c).starts_with("cmyk("));
    }

    #[test]
    fn color_text_parser_handles_all_pin_inputs() {
        assert_eq!(parse_color_text("#0485F7"), Some(RgbaColor::rgb(4, 133, 247)));
        assert_eq!(parse_color_text("#08f"), Some(RgbaColor::rgb(0, 136, 255)));
        assert_eq!(
            parse_color_text("rgba(4, 133, 247, 0.5)"),
            Some(RgbaColor::rgba(4, 133, 247, 128))
        );
        assert_eq!(
            parse_color_text("4,133,247,128"),
            Some(RgbaColor::rgba(4, 133, 247, 128))
        );
        assert_eq!(parse_color_text("skyblue"), Some(RgbaColor::rgb(135, 206, 235)));
        assert_eq!(parse_color_text("hsl(0, 100%, 50%)"), Some(RgbaColor::rgb(255, 0, 0)));
        assert_eq!(parse_color_text("not a color"), None);
    }
}
