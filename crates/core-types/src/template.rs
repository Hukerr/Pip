//! PixPin Filename, Path Variable, and Watermark Dynamic Time Token Template Engine.
//!
//! Supports:
//! - `$yyyy-MM-dd_HH-mm-ss$` datetime patterns with `$$` literal escape
//! - `%var%` context & environment variables with `%%` literal escape:
//!   `%title%`, `%process%`, `%width%`, `%height%`, `%os%`, `%MYDOCUMENTS%`, `%MYDESKTOP%`,
//!   `%ONEDRIVE%`, `%COMPUTERNAME%`, `%USERNAME%`, `%uuid%`, `%uuidv7%`, `%timestampS%`, `%timestampMS%`
//! - Modifiers inside `%...%`: `!` (strip file extension) and `#N` (truncate to N Unicode chars),
//!   composable in either order (e.g. `%process!#12%`, `%title#10%`)
//! - Automatic Windows illegal filename character sanitization (`<>:"/\|?*` -> `-`)

use chrono::{DateTime, Local, Timelike};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Runtime metadata provided when rendering a filename or path template.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateContext {
    pub now: DateTime<Local>,
    pub window_title: String,
    pub process_name: String,
    pub width: u32,
    pub height: u32,
    pub os_name: String,
    pub my_documents: String,
    pub my_desktop: String,
    pub onedrive: String,
    pub computer_name: String,
    pub username: String,
    /// Optional fixed UUIDs for deterministic unit testing; generated dynamically if `None`.
    pub fixed_uuid: Option<String>,
    pub fixed_uuidv7: Option<String>,
}

impl Default for TemplateContext {
    fn default() -> Self {
        Self::from_env(Local::now(), "", "", 0, 0)
    }
}

impl TemplateContext {
    pub fn from_env(
        now: DateTime<Local>,
        window_title: impl Into<String>,
        process_name: impl Into<String>,
        width: u32,
        height: u32,
    ) -> Self {
        let userprofile = std::env::var("USERPROFILE").unwrap_or_default();
        let my_documents = if userprofile.is_empty() {
            String::new()
        } else {
            format!(r"{userprofile}\Documents")
        };
        let my_desktop = if userprofile.is_empty() {
            String::new()
        } else {
            format!(r"{userprofile}\Desktop")
        };
        let onedrive = std::env::var("OneDrive")
            .or_else(|_| std::env::var("ONEDRIVE"))
            .unwrap_or_default();
        let computer_name = std::env::var("COMPUTERNAME").unwrap_or_default();
        let username = std::env::var("USERNAME").unwrap_or_default();

        Self {
            now,
            window_title: window_title.into(),
            process_name: process_name.into(),
            width,
            height,
            os_name: if cfg!(target_os = "windows") {
                "windows".into()
            } else {
                "mac".into()
            },
            my_documents,
            my_desktop,
            onedrive,
            computer_name,
            username,
            fixed_uuid: None,
            fixed_uuidv7: None,
        }
    }
}

/// Sanitize characters disallowed in Windows filenames by replacing them with `-`.
pub fn sanitize_filename_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control() {
            out.push('-');
        } else {
            out.push(ch);
        }
    }
    out.trim_end_matches([' ', '.']).to_string()
}

/// Expand a filename-only template (sanitizing the final filename).
pub fn expand_filename_template(template: &str, ctx: &TemplateContext) -> String {
    let raw = expand_template_raw(template, ctx, true);
    sanitize_filename_component(&raw)
}

/// Expand a full path template (e.g. `%MYDESKTOP%\SwiftPin_$yyyy-MM-dd_HH-mm-ss$.png`).
/// Directory variables (`%MYDOCUMENTS%`, `%MYDESKTOP%`, `%ONEDRIVE%`) preserve path separators,
/// while dynamic metadata variables (`%title%`, `%process%`, etc.) are filename-sanitized.
pub fn expand_path_template(template: &str, ctx: &TemplateContext) -> String {
    expand_template_raw(template, ctx, false)
}

/// Expand dynamic time tokens embedded inside Watermark text (`$yyyy-MM-dd$`, `$HH:mm:ss$`, etc.).
pub fn expand_watermark_tokens(text: &str, now: DateTime<Local>) -> String {
    expand_dollar_time_blocks(text, now)
}

fn expand_template_raw(template: &str, ctx: &TemplateContext, sanitize_all_vars: bool) -> String {
    let time_expanded = expand_dollar_time_blocks(template, ctx.now);
    expand_percent_vars(&time_expanded, ctx, sanitize_all_vars)
}

fn expand_dollar_time_blocks(input: &str, now: DateTime<Local>) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if i + 1 < chars.len() && chars[i + 1] == '$' {
            out.push('$');
            i += 2;
            continue;
        }
        // Find closing `$`
        let start = i + 1;
        let mut end = start;
        while end < chars.len() && chars[end] != '$' {
            end += 1;
        }
        if end < chars.len() {
            let pattern: String = chars[start..end].iter().collect();
            out.push_str(&format_qt_datetime(&pattern, now));
            i = end + 1;
        } else {
            // Unclosed `$` — emit literally
            out.push('$');
            i += 1;
        }
    }
    out
}

/// Format Qt/PixPin date-time patterns (`yyyy`, `yy`, `MM`, `M`, `dd`, `d`, `HH`, `H`, `hh`, `h`,
/// `mm`, `m`, `ss`, `s`, `zzz`, `AP`, `ap`).
pub fn format_qt_datetime(pattern: &str, now: DateTime<Local>) -> String {
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut i = 0;
    let bytes = pattern.as_bytes();
    while i < bytes.len() {
        let rest = &pattern[i..];
        if rest.starts_with("yyyy") {
            out.push_str(&now.format("%Y").to_string());
            i += 4;
        } else if rest.starts_with("yy") {
            out.push_str(&now.format("%y").to_string());
            i += 2;
        } else if rest.starts_with("MM") {
            out.push_str(&now.format("%m").to_string());
            i += 2;
        } else if rest.starts_with('M') {
            out.push_str(&now.format("%-m").to_string());
            i += 1;
        } else if rest.starts_with("dd") {
            out.push_str(&now.format("%d").to_string());
            i += 2;
        } else if rest.starts_with('d') {
            out.push_str(&now.format("%-d").to_string());
            i += 1;
        } else if rest.starts_with("HH") {
            out.push_str(&now.format("%H").to_string());
            i += 2;
        } else if rest.starts_with('H') {
            out.push_str(&now.format("%-H").to_string());
            i += 1;
        } else if rest.starts_with("hh") {
            out.push_str(&now.format("%I").to_string());
            i += 2;
        } else if rest.starts_with('h') {
            out.push_str(&now.format("%-I").to_string());
            i += 1;
        } else if rest.starts_with("mm") {
            out.push_str(&now.format("%M").to_string());
            i += 2;
        } else if rest.starts_with('m') {
            out.push_str(&now.format("%-M").to_string());
            i += 1;
        } else if rest.starts_with("ss") {
            out.push_str(&now.format("%S").to_string());
            i += 2;
        } else if rest.starts_with('s') {
            out.push_str(&now.format("%-S").to_string());
            i += 1;
        } else if rest.starts_with("zzz") {
            out.push_str(&format!("{:03}", now.nanosecond() / 1_000_000));
            i += 3;
        } else if rest.starts_with("AP") {
            out.push_str(&now.format("%p").to_string());
            i += 2;
        } else if rest.starts_with("ap") {
            out.push_str(&now.format("%p").to_string().to_ascii_lowercase());
            i += 2;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn expand_percent_vars(input: &str, ctx: &TemplateContext, sanitize_all_vars: bool) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if i + 1 < chars.len() && chars[i + 1] == '%' {
            out.push('%');
            i += 2;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while end < chars.len() && chars[end] != '%' {
            end += 1;
        }
        if end < chars.len() {
            let token: String = chars[start..end].iter().collect();
            if let Some(val) = resolve_var_token(&token, ctx, sanitize_all_vars) {
                out.push_str(&val);
                i = end + 1;
                continue;
            }
        }
        out.push('%');
        i += 1;
    }
    out
}

fn resolve_var_token(
    token: &str,
    ctx: &TemplateContext,
    sanitize_all_vars: bool,
) -> Option<String> {
    // Parse variable base name + optional modifiers (`!` strip ext, `#N` truncate)
    let mut base_end = token.len();
    for (idx, ch) in token.char_indices() {
        if ch == '!' || ch == '#' {
            base_end = idx;
            break;
        }
    }
    let name = &token[..base_end];
    let mods = &token[base_end..];

    let (mut val, is_path_var) = match name {
        "title" => (ctx.window_title.clone(), false),
        "process" => (ctx.process_name.clone(), false),
        "width" => (ctx.width.to_string(), false),
        "height" => (ctx.height.to_string(), false),
        "os" => (ctx.os_name.clone(), false),
        "MYDOCUMENTS" => (ctx.my_documents.clone(), true),
        "MYDESKTOP" => (ctx.my_desktop.clone(), true),
        "ONEDRIVE" => (ctx.onedrive.clone(), true),
        "COMPUTERNAME" => (ctx.computer_name.clone(), false),
        "USERNAME" => (ctx.username.clone(), false),
        "uuid" => (
            ctx.fixed_uuid
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            false,
        ),
        "uuidv7" => (
            ctx.fixed_uuidv7
                .clone()
                .unwrap_or_else(|| Uuid::now_v7().to_string()),
            false,
        ),
        "timestampS" => (ctx.now.timestamp().to_string(), false),
        "timestampMS" => (ctx.now.timestamp_millis().to_string(), false),
        _ => return None,
    };

    // Apply modifiers in order: strip extension `!` and truncate `#N`
    let mut strip_ext = false;
    let mut truncate_len: Option<usize> = None;
    let mut idx = 0;
    let mbytes = mods.as_bytes();
    while idx < mbytes.len() {
        match mbytes[idx] {
            b'!' => {
                strip_ext = true;
                idx += 1;
            }
            b'#' => {
                idx += 1;
                let num_start = idx;
                while idx < mbytes.len() && mbytes[idx].is_ascii_digit() {
                    idx += 1;
                }
                if idx > num_start {
                    truncate_len = mods[num_start..idx].parse::<usize>().ok();
                }
            }
            _ => return None,
        }
    }

    if strip_ext {
        if let Some(dot) = val.rfind('.') {
            if dot > 0 {
                val.truncate(dot);
            }
        }
    }
    if let Some(max_chars) = truncate_len {
        val = val.chars().take(max_chars).collect();
    }
    if sanitize_all_vars || !is_path_var {
        val = sanitize_filename_component(&val);
    }

    Some(val)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn sample_ctx() -> TemplateContext {
        let now = Local.with_ymd_and_hms(2026, 12, 12, 9, 5, 7).unwrap();
        TemplateContext {
            now,
            window_title: "Hello:World/Test?*中文标题很长".into(),
            process_name: "chrome.exe".into(),
            width: 1920,
            height: 1080,
            os_name: "windows".into(),
            my_documents: r"C:\Users\Alice\Documents".into(),
            my_desktop: r"C:\Users\Alice\Desktop".into(),
            onedrive: r"C:\Users\Alice\OneDrive".into(),
            computer_name: "WORKSTATION".into(),
            username: "Alice".into(),
            fixed_uuid: Some("11111111-2222-4333-8444-555555555555".into()),
            fixed_uuidv7: Some("01900000-0000-7000-8000-000000000001".into()),
        }
    }

    #[test]
    fn filename_and_path_templates_with_modifiers_and_escapes() {
        let ctx = sample_ctx();
        let name = expand_filename_template(
            "SwiftPin_$yyyy-MM-dd_HH-mm-ss$_%process!#4%_%title#12%_$$100%%.png",
            &ctx,
        );
        assert_eq!(name, "SwiftPin_2026-12-12_09-05-07_chro_Hello-World-_$100%.png");

        let full = expand_path_template(
            r"%MYDESKTOP%\%width%x%height%_%os%_%uuidv7%.png",
            &ctx,
        );
        assert_eq!(
            full,
            r"C:\Users\Alice\Desktop\1920x1080_windows_01900000-0000-7000-8000-000000000001.png"
        );
    }

    #[test]
    fn watermark_time_tokens_expand() {
        let now = Local.with_ymd_and_hms(2026, 3, 4, 14, 2, 9).unwrap();
        assert_eq!(
            expand_watermark_tokens("Confidential $yyyy-MM-dd HH:mm:ss$ ($$)", now),
            "Confidential 2026-03-04 14:02:09 ($)"
        );
    }
}
