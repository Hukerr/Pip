//! AI & OpenAPI Translation (`Ctrl+Q` `[PRO/PAID]`), Image-to-Image In-Place Overlay Renderer,
//! and Offline Windows WinRT Text-to-Speech (`WinRtTtsBackend` `[PRO/PAID]`).
//!
//! Zero heavy HTTP/async runtime bloat: uses native Windows **WinHTTP** directly (`< 5 MB` RAM)
//! and pure-Rust SHA-256 / MD5 / JSON / URL-encoding helpers.

use crate::winrt_ocr::{ComGuard, WinRtOcrEngine};
use core_types::config::ProxyConfig;
use core_types::ocr::{
    SUPPORTED_TRANSLATION_LANGUAGES, TranslationProviderConfig, TranslationRegion, TtsAudioFormat,
};
use core_types::{
    OcrBackend, OcrError, RectF, RgbaFrame, TranslateBackend, TranslationRequest,
    TranslationResult, TtsAudioResult, TtsBackend, TtsRequest,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};
use windows::Media::SpeechSynthesis::SpeechSynthesizer;
use windows::Storage::Streams::{Buffer, IBuffer, InputStreamOptions};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT, DT_TOP,
    DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FW_NORMAL, OUT_DEFAULT_PRECIS, PROOF_QUALITY,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NAMED_PROXY,
    WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::Win32::System::WinRT::IBufferByteAccess;

// ============================================================================
// 1. Configurable Translation Backend (`OpenAI` / `Youdao` / `Baidu` / Custom HTTP)
// ============================================================================

const BUILTIN_GOOGLE_GTX_ENDPOINT: &str =
    "https://translate.googleapis.com/translate_a/single";
const BUILTIN_MYMEMORY_ENDPOINT: &str = "https://api.mymemory.translated.net/get";

/// Configurable AI / OpenAPI translation adapter supporting out-of-the-box zero-key
/// `BuiltInDefault` (Google Translate `gtx` + automatic MyMemory fallback), OpenAI-compatible
/// Chat Completions (GPT / Gemini / DeepSeek / local Ollama), Youdao Translate v3,
/// Baidu Fanyi API, and custom HTTP JSON endpoints over native Windows WinHTTP.
#[derive(Debug, Clone)]
pub struct ConfigurableTranslateBackend {
    config: TranslationProviderConfig,
    custom_endpoint: Option<(String, Option<String>)>,
    proxy: ProxyConfig,
}

impl ConfigurableTranslateBackend {
    pub fn new(config: TranslationProviderConfig) -> Self {
        Self {
            config,
            custom_endpoint: None,
            proxy: ProxyConfig::System,
        }
    }

    /// Creates a translator targeting a custom HTTP JSON endpoint expecting
    /// `{ "text": "...", "source_lang": "...", "target_lang": "..." }` and returning
    /// `{ "translated_text": "..." }` (or `{ "translation": "..." }`).
    pub fn custom_http(endpoint: impl Into<String>, bearer_token: Option<String>) -> Self {
        Self {
            config: TranslationProviderConfig::BuiltInDefault,
            custom_endpoint: Some((endpoint.into(), bearer_token)),
            proxy: ProxyConfig::System,
        }
    }

    /// Configures an explicit network proxy policy (`System` / `None` / `Http` / `Socks5`).
    pub fn with_proxy(mut self, proxy: ProxyConfig) -> Self {
        self.proxy = proxy;
        self
    }

    pub fn config(&self) -> &TranslationProviderConfig {
        &self.config
    }

    pub fn proxy(&self) -> &ProxyConfig {
        &self.proxy
    }

    fn execute_translation(
        &self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
        auto_detect_source: bool,
    ) -> Result<(String, Option<String>), OcrError> {
        if let Some((endpoint, token)) = &self.custom_endpoint {
            let translated = translate_via_custom_http(
                endpoint,
                token.as_deref(),
                text,
                source_lang,
                target_lang,
                &self.proxy,
            )?;
            return Ok((translated, None));
        }

        match &self.config {
            TranslationProviderConfig::BuiltInDefault => translate_via_builtin_endpoints(
                BUILTIN_GOOGLE_GTX_ENDPOINT,
                BUILTIN_MYMEMORY_ENDPOINT,
                &self.proxy,
                text,
                source_lang,
                target_lang,
                auto_detect_source,
            ),
            TranslationProviderConfig::OpenAiCompatible {
                endpoint,
                api_key,
                model,
            } => translate_via_openai(
                endpoint,
                api_key,
                model,
                text,
                source_lang,
                target_lang,
                &self.proxy,
            )
            .map(|t| (t, None)),
            TranslationProviderConfig::Youdao { app_id, app_secret } => translate_via_youdao(
                app_id,
                app_secret,
                text,
                source_lang,
                target_lang,
                &self.proxy,
            )
            .map(|t| (t, None)),
            TranslationProviderConfig::Baidu { app_id, app_secret } => translate_via_baidu(
                app_id,
                app_secret,
                text,
                source_lang,
                target_lang,
                &self.proxy,
            )
            .map(|t| (t, None)),
            TranslationProviderConfig::CustomHttp {
                endpoint,
                bearer_token,
            } => translate_via_custom_http(
                endpoint,
                Some(bearer_token.as_str()).filter(|s| !s.trim().is_empty()),
                text,
                source_lang,
                target_lang,
                &self.proxy,
            )
            .map(|t| (t, None)),
        }
    }
}

impl TranslateBackend for ConfigurableTranslateBackend {
    fn name(&self) -> &'static str {
        if self.custom_endpoint.is_some() {
            return "Custom HTTP Translator (WinHTTP)";
        }
        match &self.config {
            TranslationProviderConfig::BuiltInDefault => "Built-In Free Translator (WinHTTP)",
            TranslationProviderConfig::Youdao { .. } => "Youdao Translate API (WinHTTP)",
            TranslationProviderConfig::Baidu { .. } => "Baidu Translate API (WinHTTP)",
            TranslationProviderConfig::OpenAiCompatible { .. } => {
                "OpenAI-Compatible AI Translator (WinHTTP)"
            }
            TranslationProviderConfig::CustomHttp { .. } => "Custom HTTP Translator (WinHTTP)",
        }
    }

    fn translate_text(&self, req: &TranslationRequest) -> Result<TranslationResult, OcrError> {
        let source_text = req
            .source_text
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if source_text.is_empty() {
            return Ok(TranslationResult {
                detected_source_lang: "auto".into(),
                effective_target_lang: normalize_target_lang(&req.target_lang),
                source_text: String::new(),
                translated_text: String::new(),
                regions: Vec::new(),
            });
        }

        let explicit_source = req
            .source_lang
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .map(str::to_string);
        let auto_detect = explicit_source.is_none();
        let mut detected = explicit_source.unwrap_or_else(|| detect_language(&source_text));

        let effective_target =
            resolve_effective_target_lang(&detected, &req.target_lang, req.fallback_lang.as_deref());

        let (translated_text, provider_detected) =
            self.execute_translation(&source_text, &detected, &effective_target, auto_detect)?;
        if let Some(prov) = provider_detected {
            detected = prov;
        }

        Ok(TranslationResult {
            detected_source_lang: detected,
            effective_target_lang: effective_target,
            source_text,
            translated_text,
            regions: Vec::new(),
        })
    }

    fn translate_image(
        &self,
        frame: &RgbaFrame,
        req: &TranslationRequest,
    ) -> Result<TranslationResult, OcrError> {
        // 1. Run local offline WinRT OCR to extract source text + per-block bounding rects.
        let ocr_lang = req
            .source_lang
            .as_deref()
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
        let ocr = WinRtOcrEngine::new().recognize(frame, ocr_lang)?;
        if ocr.blocks.is_empty() {
            return Ok(TranslationResult {
                detected_source_lang: ocr.language_tag,
                effective_target_lang: normalize_target_lang(&req.target_lang),
                source_text: String::new(),
                translated_text: String::new(),
                regions: Vec::new(),
            });
        }

        let mut block_entries: Vec<(RectF, String)> = Vec::with_capacity(ocr.blocks.len());
        for block in &ocr.blocks {
            let block_text = block
                .lines
                .iter()
                .map(|l| l.text.trim())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !block_text.is_empty() {
                block_entries.push((block.bounds, block_text));
            }
        }
        let full_source = block_entries
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        let explicit_source = req
            .source_lang
            .as_deref()
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .map(str::to_string);
        let auto_detect = explicit_source.is_none();
        let mut detected = explicit_source.unwrap_or_else(|| detect_language(&full_source));

        let effective_target =
            resolve_effective_target_lang(&detected, &req.target_lang, req.fallback_lang.as_deref());

        // Translate all regions using newline separation so a single network call preserves
        // exact per-block boundaries for Image-to-Image replacement.
        let regions = if block_entries.len() == 1 {
            let (bounds, src) = &block_entries[0];
            let (dst, prov_lang) =
                self.execute_translation(src, &detected, &effective_target, auto_detect)?;
            if let Some(prov) = prov_lang {
                detected = prov;
            }
            vec![TranslationRegion {
                bounds: *bounds,
                source_text: src.clone(),
                translated_text: dst,
            }]
        } else {
            let joined = block_entries
                .iter()
                .map(|(_, t)| t.replace('\n', " "))
                .collect::<Vec<_>>()
                .join("\n");
            let (batch_out, prov_lang) =
                self.execute_translation(&joined, &detected, &effective_target, auto_detect)?;
            if let Some(prov) = prov_lang {
                detected = prov;
            }
            let translated_lines: Vec<&str> = batch_out.lines().collect();
            if translated_lines.len() == block_entries.len() {
                block_entries
                    .into_iter()
                    .zip(translated_lines)
                    .map(|((bounds, src), dst)| TranslationRegion {
                        bounds,
                        source_text: src,
                        translated_text: dst.trim().to_string(),
                    })
                    .collect()
            } else {
                // Fallback to per-block calls when provider altered newline counts.
                let mut out_regions = Vec::with_capacity(block_entries.len());
                for (bounds, src) in block_entries {
                    let (dst, _) =
                        self.execute_translation(&src, &detected, &effective_target, auto_detect)?;
                    out_regions.push(TranslationRegion {
                        bounds,
                        source_text: src,
                        translated_text: dst,
                    });
                }
                out_regions
            }
        };

        let translated_text = regions
            .iter()
            .map(|r| r.translated_text.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        Ok(TranslationResult {
            detected_source_lang: detected,
            effective_target_lang: effective_target,
            source_text: full_source,
            translated_text,
            regions,
        })
    }
}

// ============================================================================
// 2. Language Detection & Fallback Switching (All 17+ PixPin Languages)
// ============================================================================

/// Lightweight offline script & keyword classifier covering PixPin's 17+ supported languages.
pub fn detect_language(text: &str) -> String {
    let mut han = 0usize;
    let mut trad_han = 0usize;
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut cyrillic = 0usize;
    let mut arabic = 0usize;
    let mut thai = 0usize;
    let mut viet_diacritics = 0usize;
    let mut latin = 0usize;

    for c in text.chars() {
        let u = c as u32;
        match u {
            0x3040..=0x30FF | 0x31F0..=0x31FF => kana += 1,
            0xAC00..=0xD7AF | 0x1100..=0x11FF => hangul += 1,
            0x4E00..=0x9FFF => {
                han += 1;
                if is_common_traditional_han(c) {
                    trad_han += 1;
                }
            }
            0x0400..=0x04FF => cyrillic += 1,
            0x0600..=0x06FF => arabic += 1,
            0x0E00..=0x0E7F => thai += 1,
            0x1EA0..=0x1EF9 | 0x0110 | 0x0111 => {
                viet_diacritics += 1;
                latin += 1;
            }
            0x0041..=0x007A | 0x00C0..=0x024F => latin += 1,
            _ => {}
        }
    }

    if kana > 0 {
        return "ja".into();
    }
    if hangul > 0 {
        return "ko".into();
    }
    if han > 0 && han * 3 >= latin {
        return if trad_han * 4 >= han && trad_han >= 1 {
            "zh-Hant".into()
        } else {
            "zh-Hans".into()
        };
    }
    if cyrillic > latin {
        return "ru".into();
    }
    if arabic > latin {
        return "ar".into();
    }
    if thai > latin {
        return "th".into();
    }
    if viet_diacritics >= 2 {
        return "vi".into();
    }

    // Latin-script language hints (fr / de / es / pt / it / tr / id / ms / en).
    let lower = format!(" {} ", text.to_ascii_lowercase());
    if text.contains(['ß', 'ä', 'ö', 'ü', 'Ä', 'Ö', 'Ü'])
        || lower.contains(" und ")
        || lower.contains(" der ")
        || lower.contains(" die ")
    {
        return "de".into();
    }
    if text.contains(['ğ', 'ş', 'ı', 'İ']) {
        return "tr".into();
    }
    if text.contains(['ñ', '¿', '¡']) || lower.contains(" el ") && lower.contains(" que ") {
        return "es".into();
    }
    if text.contains(['ã', 'õ', 'ç']) && (lower.contains(" não ") || lower.contains(" para ")) {
        return "pt".into();
    }
    if text.contains(['é', 'è', 'ê', 'à', 'ç', 'œ'])
        && (lower.contains(" les ") || lower.contains(" des ") || lower.contains(" bonjour "))
    {
        return "fr".into();
    }
    if lower.contains(" della ") || lower.contains(" gli ") || lower.contains(" ciao ") {
        return "it".into();
    }
    if lower.contains(" yang ") && lower.contains(" dan ") {
        return "id".into();
    }

    "en".into()
}

fn is_common_traditional_han(c: char) -> bool {
    matches!(
        c,
        '繁' | '體' | '國' | '臺' | '灣' | '學' | '會' | '說' | '這' | '個' | '們' | '為'
            | '與' | '對' | '時' | '間' | '開' | '關' | '電' | '腦' | '網' | '頁' | '譯' | '語'
            | '書' | '寫' | '長' | '門' | '問' | '題' | '點' | '擊' | '設' | '置' | '圖' | '畫'
    )
}

fn normalize_target_lang(lang: &str) -> String {
    let trimmed = lang.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return "zh-Hans".into();
    }
    for &(code, _) in SUPPORTED_TRANSLATION_LANGUAGES {
        if code.eq_ignore_ascii_case(trimmed) {
            return code.to_string();
        }
    }
    trimmed.to_string()
}

fn same_language_family(a: &str, b: &str) -> bool {
    let al = a.trim().to_ascii_lowercase();
    let bl = b.trim().to_ascii_lowercase();
    if al == bl {
        return true;
    }
    // Keep zh-Hans vs zh-Hant distinct so users can translate Simplified <-> Traditional!
    if (al.starts_with("zh-hans") && bl.starts_with("zh-hant"))
        || (al.starts_with("zh-hant") && bl.starts_with("zh-hans"))
    {
        return false;
    }
    let ap = al.split('-').next().unwrap_or(&al);
    let bp = bl.split('-').next().unwrap_or(&bl);
    ap == bp
}

/// Resolves the effective target language, automatically switching to `fallback_lang`
/// (default `"en"`, or `"zh-Hans"` if source is already English) when source == target.
pub fn resolve_effective_target_lang(
    detected_source: &str,
    requested_target: &str,
    fallback_lang: Option<&str>,
) -> String {
    let target = normalize_target_lang(requested_target);
    if !same_language_family(detected_source, &target) {
        return target;
    }
    if let Some(fb) = fallback_lang.map(str::trim).filter(|s| !s.is_empty()) {
        let norm_fb = normalize_target_lang(fb);
        if !same_language_family(detected_source, &norm_fb) {
            return norm_fb;
        }
    }
    if same_language_family(detected_source, "en") {
        "zh-Hans".into()
    } else {
        "en".into()
    }
}

fn language_display_name(code: &str) -> &str {
    for &(c, name) in SUPPORTED_TRANSLATION_LANGUAGES {
        if c.eq_ignore_ascii_case(code) {
            return name;
        }
    }
    code
}

// ============================================================================
// 3. Provider Implementations (Built-In Free, OpenAI, Youdao v3, Baidu, Custom HTTP)
// ============================================================================

fn map_google_lang(code: &str) -> &'static str {
    match code.trim().to_ascii_lowercase().as_str() {
        "auto" | "" => "auto",
        "zh-hans" | "zh" | "zh-cn" | "zh-chs" => "zh-CN",
        "zh-hant" | "zh-tw" | "zh-hk" | "zh-cht" => "zh-TW",
        "en" | "en-us" | "en-gb" => "en",
        "ja" | "jp" => "ja",
        "ko" | "kor" => "ko",
        "fr" | "fra" => "fr",
        "de" => "de",
        "es" | "spa" => "es",
        "pt" => "pt",
        "id" => "id",
        "ms" | "may" => "ms",
        "it" => "it",
        "ru" => "ru",
        "th" => "th",
        "vi" | "vie" => "vi",
        "ar" | "ara" => "ar",
        "tr" => "tr",
        _ => "en",
    }
}

fn normalize_google_detected_lang(code: &str) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "zh-cn" | "zh-hans" | "zh" => "zh-Hans".into(),
        "zh-tw" | "zh-hk" | "zh-hant" => "zh-Hant".into(),
        other => {
            for &(c, _) in SUPPORTED_TRANSLATION_LANGUAGES {
                if c.eq_ignore_ascii_case(other) {
                    return c.to_string();
                }
            }
            if other.is_empty() {
                "auto".into()
            } else {
                code.trim().to_string()
            }
        }
    }
}

fn map_mymemory_lang(code: &str, fallback_text: &str) -> &'static str {
    let trimmed = code.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        let local = detect_language(fallback_text);
        return map_google_lang(&local);
    }
    map_google_lang(trimmed)
}

#[allow(clippy::too_many_arguments)]
fn translate_via_builtin_endpoints(
    google_endpoint: &str,
    mymemory_endpoint: &str,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
) -> Result<(String, Option<String>), OcrError> {
    let primary_res = translate_via_google_gtx(
        google_endpoint,
        proxy,
        text,
        source_lang,
        target_lang,
        auto_detect_source,
    );
    match primary_res {
        Ok(res) => Ok(res),
        Err(primary_err) => {
            match translate_via_mymemory(mymemory_endpoint, proxy, text, source_lang, target_lang) {
                Ok(translated) => Ok((translated, None)),
                Err(fallback_err) => Err(OcrError::Network(format!(
                    "内置免费翻译服务当前无法连接（请检查网络/代理设置，或在「设置 → 系统 → AI 翻译」中配置 OpenAI / DeepSeek / 本地 Ollama / 有道 / 百度翻译接口）。主线路：{primary_err}；备用线路：{fallback_err}"
                ))),
            }
        }
    }
}

fn translate_via_google_gtx(
    base_url: &str,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
) -> Result<(String, Option<String>), OcrError> {
    let sl = if auto_detect_source {
        "auto"
    } else {
        map_google_lang(source_lang)
    };
    let tl = map_google_lang(target_lang);
    let encoded_q = url_encode(text);
    let timeouts = WinHttpTimeouts::fast_builtin();

    let resp = if encoded_q.len() <= 1400 {
        let url = format!(
            "{base_url}?client=gtx&sl={}&tl={}&dt=t&q={encoded_q}",
            url_encode(sl),
            url_encode(tl),
        );
        winhttp_request("GET", &url, &[], &[], proxy, timeouts)?
    } else {
        let url = format!(
            "{base_url}?client=gtx&sl={}&tl={}&dt=t",
            url_encode(sl),
            url_encode(tl),
        );
        let form = format!("q={encoded_q}");
        let headers = vec![(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded; charset=utf-8".to_string(),
        )];
        winhttp_request("POST", &url, &headers, form.as_bytes(), proxy, timeouts)?
    };
    parse_google_gtx_response(&resp)
}

pub(crate) fn parse_google_gtx_response(resp_json: &str) -> Result<(String, Option<String>), OcrError> {
    let val = parse_json_value(resp_json)
        .map_err(|e| OcrError::Network(format!("内置翻译响应 JSON 解析失败：{e}")))?;
    let root = val
        .as_array()
        .ok_or_else(|| OcrError::Network("内置翻译响应格式无效（缺少顶层数组）".into()))?;
    let segments = root
        .first()
        .and_then(|v| v.as_array())
        .ok_or_else(|| OcrError::Network("内置翻译响应缺少译文分段".into()))?;

    let mut translated = String::new();
    for seg in segments {
        if let Some(arr) = seg.as_array()
            && let Some(piece) = arr.first().and_then(|v| v.as_str())
        {
            translated.push_str(piece);
        }
    }
    if translated.is_empty() {
        return Err(OcrError::Network("内置翻译返回空结果".into()));
    }
    let detected = root
        .get(2)
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(normalize_google_detected_lang);
    Ok((translated, detected))
}

fn translate_via_mymemory(
    base_url: &str,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
) -> Result<String, OcrError> {
    let src = map_mymemory_lang(source_lang, text);
    let dst = map_google_lang(target_lang);
    let langpair = format!("{src}|{dst}");
    let timeouts = WinHttpTimeouts::fast_builtin();

    // MyMemory public endpoint limits each query to ~500 characters; chunk multi-line inputs safely.
    let chunks = chunk_text_for_query(text, 440);
    let mut parts = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        if chunk.trim().is_empty() {
            parts.push(String::new());
            continue;
        }
        let url = format!(
            "{base_url}?q={}&langpair={}",
            url_encode(&chunk),
            url_encode(&langpair),
        );
        let resp = winhttp_request("GET", &url, &[], &[], proxy, timeouts)?;
        parts.push(parse_mymemory_response(&resp)?);
    }
    Ok(parts.join("\n"))
}

fn chunk_text_for_query(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for line in text.lines() {
        let line_len = line.chars().count();
        if line_len > max_chars {
            if !cur.is_empty() {
                chunks.push(std::mem::take(&mut cur));
                cur_len = 0;
            }
            let chars: Vec<char> = line.chars().collect();
            for slice in chars.chunks(max_chars) {
                chunks.push(slice.iter().collect());
            }
            continue;
        }
        let extra = usize::from(!cur.is_empty()) + line_len;
        if cur_len + extra > max_chars && !cur.is_empty() {
            chunks.push(std::mem::take(&mut cur));
            cur_len = 0;
        }
        if !cur.is_empty() {
            cur.push('\n');
            cur_len += 1;
        }
        cur.push_str(line);
        cur_len += line_len;
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

pub(crate) fn parse_mymemory_response(resp_json: &str) -> Result<String, OcrError> {
    let val = parse_json_value(resp_json)
        .map_err(|e| OcrError::Network(format!("MyMemory 响应 JSON 解析失败：{e}")))?;
    if let Some(status_val) = val.get("responseStatus") {
        let status_code = status_val
            .as_f64()
            .map(|n| n.round() as i64)
            .or_else(|| status_val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            .unwrap_or(200);
        if status_code != 200 {
            let details = val
                .get_str("responseDetails")
                .unwrap_or("MyMemory API 返回错误");
            return Err(OcrError::Network(format!(
                "MyMemory 错误 {status_code}：{details}"
            )));
        }
    }
    let translated = val
        .get("responseData")
        .and_then(|d| d.get_str("translatedText"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OcrError::Network("MyMemory 响应缺少 responseData.translatedText".into()))?;
    if translated.contains("QUERY LENGTH LIMIT EXCEEDED")
        || translated.contains("INVALID LANGUAGE PAIR")
    {
        return Err(OcrError::Network(format!("MyMemory 拒绝请求：{translated}")));
    }
    Ok(translated.to_string())
}

fn translate_via_openai(
    endpoint: &str,
    api_key: &str,
    model: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    proxy: &ProxyConfig,
) -> Result<String, OcrError> {
    if endpoint.trim().is_empty() {
        return Err(OcrError::ProviderNotConfigured(
            "OpenAI 兼容接口地址（Endpoint）为空，请在设置中填写。".into(),
        ));
    }
    let url = if endpoint.contains("/chat/completions") {
        endpoint.trim().to_string()
    } else {
        format!("{}/v1/chat/completions", endpoint.trim().trim_end_matches('/'))
    };
    let target_name = language_display_name(target_lang);
    let source_name = language_display_name(source_lang);
    let sys_prompt = format!(
        "You are a precise translator. Translate the user text from {source_name} to {target_name}. Preserve line breaks and output ONLY the translated text with no explanations."
    );
    let body = format!(
        r#"{{"model":{},"temperature":0.1,"messages":[{{"role":"system","content":{}}},{{"role":"user","content":{}}}]}}"#,
        json_quote(if model.trim().is_empty() { "gpt-4o-mini" } else { model }),
        json_quote(&sys_prompt),
        json_quote(text)
    );

    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !api_key.trim().is_empty() {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {}", api_key.trim()),
        ));
    }

    let resp = winhttp_request(
        "POST",
        &url,
        &headers,
        body.as_bytes(),
        proxy,
        WinHttpTimeouts::standard(),
    )?;
    extract_openai_message_content(&resp)
}

pub(crate) fn extract_openai_message_content(resp_json: &str) -> Result<String, OcrError> {
    let val = parse_json_value(resp_json)
        .map_err(|e| OcrError::Network(format!("Invalid OpenAI response JSON: {e}")))?;
    if let Some(err_msg) = val
        .get("error")
        .and_then(|e| e.get_str("message").or_else(|| e.as_str()))
    {
        return Err(OcrError::Network(format!("API error: {err_msg}")));
    }
    let content = val
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|c0| c0.get("message"))
        .and_then(|m| m.get_str("content"))
        .ok_or_else(|| {
            OcrError::Network("OpenAI response missing choices[0].message.content".into())
        })?;
    Ok(content.trim().to_string())
}

fn translate_via_youdao(
    app_id: &str,
    app_secret: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    proxy: &ProxyConfig,
) -> Result<String, OcrError> {
    if app_id.trim().is_empty() || app_secret.trim().is_empty() {
        return Err(OcrError::ProviderNotConfigured(
            "有道翻译需要填写应用 ID (App ID) 与应用密钥 (App Secret)。".into(),
        ));
    }
    let curtime = unix_timestamp_secs().to_string();
    let salt = format!("sp{curtime}{}", text.len());
    let input = youdao_truncate(text);
    let sign_raw = format!("{app_id}{input}{salt}{curtime}{app_secret}");
    let sign = sha256_hex(sign_raw.as_bytes());

    let from = map_youdao_lang(source_lang);
    let to = map_youdao_lang(target_lang);
    let form = format!(
        "q={}&from={}&to={}&appKey={}&salt={}&sign={}&signType=v3&curtime={}",
        url_encode(text),
        url_encode(from),
        url_encode(to),
        url_encode(app_id),
        url_encode(&salt),
        sign,
        curtime
    );

    let headers = vec![(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    )];
    let resp = winhttp_request(
        "POST",
        "https://openapi.youdao.com/api",
        &headers,
        form.as_bytes(),
        proxy,
        WinHttpTimeouts::standard(),
    )?;
    parse_youdao_response(&resp)
}

fn youdao_truncate(q: &str) -> String {
    let chars: Vec<char> = q.chars().collect();
    let len = chars.len();
    if len <= 20 {
        q.to_string()
    } else {
        let head: String = chars[..10].iter().collect();
        let tail: String = chars[len - 10..].iter().collect();
        format!("{head}{len}{tail}")
    }
}

fn map_youdao_lang(code: &str) -> &'static str {
    match code.to_ascii_lowercase().as_str() {
        "zh-hans" | "zh" => "zh-CHS",
        "zh-hant" => "zh-CHT",
        "en" => "en",
        "ja" => "ja",
        "ko" => "ko",
        "fr" => "fr",
        "de" => "de",
        "es" => "es",
        "pt" => "pt",
        "id" => "id",
        "ms" => "ms",
        "it" => "it",
        "ru" => "ru",
        "th" => "th",
        "vi" => "vi",
        "ar" => "ar",
        "tr" => "tr",
        _ => "auto",
    }
}

fn parse_youdao_response(resp_json: &str) -> Result<String, OcrError> {
    let val = parse_json_value(resp_json)
        .map_err(|e| OcrError::Network(format!("Invalid Youdao response JSON: {e}")))?;
    if let Some(code) = val.get_str("errorCode")
        && code != "0"
    {
        return Err(OcrError::Network(format!("Youdao API errorCode={code}")));
    }
    let arr = val
        .get("translation")
        .and_then(|v| v.as_array())
        .ok_or_else(|| OcrError::Network("Youdao response missing `translation` array".into()))?;
    let parts: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
    Ok(parts.join("\n"))
}

fn translate_via_baidu(
    app_id: &str,
    app_secret: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    proxy: &ProxyConfig,
) -> Result<String, OcrError> {
    if app_id.trim().is_empty() || app_secret.trim().is_empty() {
        return Err(OcrError::ProviderNotConfigured(
            "百度翻译需要填写 APP ID 与密钥 (Secret Key)。".into(),
        ));
    }
    let salt = format!("{}", unix_timestamp_secs());
    let sign_raw = format!("{app_id}{text}{salt}{app_secret}");
    let sign = md5_hex(sign_raw.as_bytes());
    let from = map_baidu_lang(source_lang);
    let to = map_baidu_lang(target_lang);
    let form = format!(
        "q={}&from={}&to={}&appid={}&salt={}&sign={}",
        url_encode(text),
        url_encode(from),
        url_encode(to),
        url_encode(app_id),
        url_encode(&salt),
        sign
    );

    let headers = vec![(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    )];
    let resp = winhttp_request(
        "POST",
        "https://fanyi-api.baidu.com/api/trans/vip/translate",
        &headers,
        form.as_bytes(),
        proxy,
        WinHttpTimeouts::standard(),
    )?;
    parse_baidu_response(&resp)
}

fn map_baidu_lang(code: &str) -> &'static str {
    match code.to_ascii_lowercase().as_str() {
        "zh-hans" | "zh" => "zh",
        "zh-hant" => "cht",
        "en" => "en",
        "ja" => "jp",
        "ko" => "kor",
        "fr" => "fra",
        "de" => "de",
        "es" => "spa",
        "pt" => "pt",
        "id" => "id",
        "ms" => "may",
        "it" => "it",
        "ru" => "ru",
        "th" => "th",
        "vi" => "vie",
        "ar" => "ara",
        "tr" => "tr",
        _ => "auto",
    }
}

fn parse_baidu_response(resp_json: &str) -> Result<String, OcrError> {
    let val = parse_json_value(resp_json)
        .map_err(|e| OcrError::Network(format!("Invalid Baidu response JSON: {e}")))?;
    if let Some(code) = val.get_str("error_code") {
        let msg = val.get_str("error_msg").unwrap_or("unknown");
        return Err(OcrError::Network(format!("Baidu API error {code}: {msg}")));
    }
    let arr = val
        .get("trans_result")
        .and_then(|v| v.as_array())
        .ok_or_else(|| OcrError::Network("Baidu response missing `trans_result`".into()))?;
    let parts: Vec<&str> = arr.iter().filter_map(|item| item.get_str("dst")).collect();
    Ok(parts.join("\n"))
}

fn translate_via_custom_http(
    endpoint: &str,
    bearer_token: Option<&str>,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    proxy: &ProxyConfig,
) -> Result<String, OcrError> {
    if endpoint.trim().is_empty() {
        return Err(OcrError::ProviderNotConfigured(
            "自定义 HTTP 翻译接口地址为空，请在设置中填写。".into(),
        ));
    }
    let body = format!(
        r#"{{"text":{},"source_lang":{},"target_lang":{}}}"#,
        json_quote(text),
        json_quote(source_lang),
        json_quote(target_lang)
    );
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(tok) = bearer_token
        && !tok.trim().is_empty()
    {
        headers.push(("Authorization".to_string(), format!("Bearer {}", tok.trim())));
    }
    let resp = winhttp_request(
        "POST",
        endpoint,
        &headers,
        body.as_bytes(),
        proxy,
        WinHttpTimeouts::standard(),
    )?;
    let val = parse_json_value(&resp)
        .map_err(|e| OcrError::Network(format!("Invalid custom HTTP response JSON: {e}")))?;
    val.get_str("translated_text")
        .or_else(|| val.get_str("translation"))
        .or_else(|| val.get_str("text"))
        .or_else(|| val.get_str("result"))
        .map(str::to_string)
        .ok_or_else(|| {
            OcrError::Network("Custom translation response missing `translated_text`".into())
        })
}

// ============================================================================
// 4. Native Windows WinHTTP Client (Zero `reqwest`/`tokio`/`openssl` Bloat)
// ============================================================================

#[derive(Clone, Copy)]
struct WinHttpTimeouts {
    resolve_ms: i32,
    connect_ms: i32,
    send_ms: i32,
    receive_ms: i32,
}

impl WinHttpTimeouts {
    fn fast_builtin() -> Self {
        Self {
            resolve_ms: 3_500,
            connect_ms: 4_500,
            send_ms: 8_000,
            receive_ms: 10_000,
        }
    }

    fn standard() -> Self {
        Self {
            resolve_ms: 10_000,
            connect_ms: 10_000,
            send_ms: 20_000,
            receive_ms: 30_000,
        }
    }
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid WinHTTP handle opened by WinHttpOpen/Connect/OpenRequest.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Sends an HTTP/HTTPS POST request using Windows native WinHTTP and returns the UTF-8 body.
pub(crate) fn winhttp_post(
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<String, OcrError> {
    winhttp_request(
        "POST",
        url,
        headers,
        body,
        &ProxyConfig::System,
        WinHttpTimeouts::standard(),
    )
}

fn winhttp_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    proxy: &ProxyConfig,
    timeouts: WinHttpTimeouts,
) -> Result<String, OcrError> {
    let url_wide: Vec<u16> = url.encode_utf16().collect();
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 4096];
    let mut extra_buf = vec![0u16; 4096];

    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };

    // SAFETY: Buffers live for the duration of `WinHttpCrackUrl` and lengths match buffer sizes.
    unsafe {
        WinHttpCrackUrl(&url_wide, 0, &mut comps)
            .map_err(|e| OcrError::Network(format!("Invalid URL `{url}`: {e}")))?;
    }

    let host_len = comps.dwHostNameLength as usize;
    let host_w: Vec<u16> = host_buf[..host_len]
        .iter()
        .copied()
        .chain(std::iter::once(0))
        .collect();

    let path_len = comps.dwUrlPathLength as usize;
    let extra_len = comps.dwExtraInfoLength as usize;
    let mut full_path: Vec<u16> = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        full_path.push(b'/' as u16);
    } else {
        full_path.extend_from_slice(&path_buf[..path_len]);
    }
    if extra_len > 0 {
        full_path.extend_from_slice(&extra_buf[..extra_len]);
    }
    full_path.push(0);

    let is_https = comps.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS;
    let port = comps.nPort;

    let agent: Vec<u16> = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) SwiftPin/0.1\0"
        .encode_utf16()
        .collect();
    let verb: Vec<u16> = format!("{method}\0").encode_utf16().collect();

    let proxy_wide: Vec<u16>;
    let bypass_wide: Vec<u16> = "<local>\0".encode_utf16().collect();
    let (access_type, proxy_ptr, bypass_ptr) = match proxy {
        ProxyConfig::None => (WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null()),
        ProxyConfig::Http { host, port } | ProxyConfig::Socks5 { host, port }
            if !host.trim().is_empty() && *port > 0 =>
        {
            proxy_wide = format!("{}:{}\0", host.trim(), port).encode_utf16().collect();
            (
                WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                PCWSTR(proxy_wide.as_ptr()),
                PCWSTR(bypass_wide.as_ptr()),
            )
        }
        _ => (
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
        ),
    };

    // SAFETY: Standard WinHTTP synchronous session -> connect -> request lifecycle with RAII cleanup.
    unsafe {
        let session = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            access_type,
            proxy_ptr,
            bypass_ptr,
            0,
        );
        if session.is_null() {
            return Err(OcrError::Network("WinHttpOpen failed".into()));
        }
        let session = WinHttpHandle(session);
        let _ = WinHttpSetTimeouts(
            session.0,
            timeouts.resolve_ms,
            timeouts.connect_ms,
            timeouts.send_ms,
            timeouts.receive_ms,
        );

        let connect = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if connect.is_null() {
            return Err(OcrError::Network(format!("WinHttpConnect failed for {url}")));
        }
        let connect = WinHttpHandle(connect);

        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(full_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            return Err(OcrError::Network("WinHttpOpenRequest failed".into()));
        }
        let request = WinHttpHandle(request);

        for (k, v) in headers {
            let line: Vec<u16> = format!("{k}: {v}\r\n").encode_utf16().collect();
            WinHttpAddRequestHeaders(
                request.0,
                &line,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
            .map_err(|e| OcrError::Network(format!("WinHttpAddRequestHeaders failed: {e}")))?;
        }

        let opt_ptr = if body.is_empty() {
            None
        } else {
            Some(body.as_ptr() as *const c_void)
        };
        let body_len = u32::try_from(body.len())
            .map_err(|_| OcrError::Network("Request body exceeds 4GB".into()))?;
        WinHttpSendRequest(request.0, None, opt_ptr, body_len, body_len, 0)
            .map_err(|e| OcrError::Network(format!("WinHttpSendRequest failed: {e}")))?;

        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| OcrError::Network(format!("WinHttpReceiveResponse failed: {e}")))?;

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        );

        let mut resp_bytes = Vec::new();
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &mut avail)
                .map_err(|e| OcrError::Network(format!("WinHttpQueryDataAvailable failed: {e}")))?;
            if avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                avail,
                &mut read,
            )
            .map_err(|e| OcrError::Network(format!("WinHttpReadData failed: {e}")))?;
            if read == 0 {
                break;
            }
            resp_bytes.extend_from_slice(&chunk[..read as usize]);
        }

        let body_str = String::from_utf8_lossy(&resp_bytes).into_owned();
        if status_code >= 400 {
            return Err(OcrError::Network(format!(
                "HTTP {status_code}: {}",
                body_str.chars().take(240).collect::<String>()
            )));
        }
        Ok(body_str)
    }
}

// ============================================================================
// 5. Image-to-Image In-Place Translated Overlay Renderer
// ============================================================================

/// Renders translated text regions cleanly back onto a copy of `frame` (Image-to-Image in-place
/// replacement): samples local surrounding background color, paints a clean patch over each source
/// OCR box, and draws auto-fitted wrapped text using native Windows GDI fonts.
pub fn render_translated_image_overlay(
    frame: &RgbaFrame,
    translation: &TranslationResult,
) -> RgbaFrame {
    if frame.width == 0 || frame.height == 0 || translation.regions.is_empty() {
        return frame.clone();
    }

    let w = frame.width;
    let h = frame.height;
    let out_stride = w * 4;
    let mut pixels = vec![0u8; (out_stride * h) as usize];
    for y in 0..h as usize {
        let src_row = &frame.data[y * frame.stride as usize..y * frame.stride as usize + (w as usize) * 4];
        let dst_row = &mut pixels[y * out_stride as usize..(y + 1) * out_stride as usize];
        dst_row.copy_from_slice(src_row);
    }

    for region in &translation.regions {
        let text = region.translated_text.trim();
        if text.is_empty() {
            continue;
        }
        let rx = (region.bounds.x.floor() as i32 - 2).clamp(0, w as i32 - 1) as u32;
        let ry = (region.bounds.y.floor() as i32 - 2).clamp(0, h as i32 - 1) as u32;
        let rx2 = (region.bounds.right().ceil() as i32 + 2).clamp((rx + 1) as i32, w as i32) as u32;
        let ry2 = (region.bounds.bottom().ceil() as i32 + 2).clamp((ry + 1) as i32, h as i32) as u32;
        let rw = rx2.saturating_sub(rx);
        let rh = ry2.saturating_sub(ry);
        if rw < 4 || rh < 4 {
            continue;
        }

        // 1. Sample surrounding perimeter median background color & pick high-contrast ink color.
        let bg = sample_border_background(frame, rx, ry, rx2, ry2);
        let bg_luma = (77 * bg[0] as u32 + 150 * bg[1] as u32 + 29 * bg[2] as u32) >> 8;
        let fg = if bg_luma >= 128 {
            [20u8, 20, 20]
        } else {
            [245u8, 245, 245]
        };

        // 2. Paint clean background patch with 1px feathered blend at edges.
        for py in ry..ry2 {
            let edge_y = py == ry || py + 1 == ry2;
            for px in rx..rx2 {
                let edge_x = px == rx || px + 1 == rx2;
                let idx = ((py * w + px) * 4) as usize;
                if edge_x || edge_y {
                    pixels[idx] = ((pixels[idx] as u16 + bg[0] as u16 * 3) / 4) as u8;
                    pixels[idx + 1] = ((pixels[idx + 1] as u16 + bg[1] as u16 * 3) / 4) as u8;
                    pixels[idx + 2] = ((pixels[idx + 2] as u16 + bg[2] as u16 * 3) / 4) as u8;
                    pixels[idx + 3] = 255;
                } else {
                    pixels[idx] = bg[0];
                    pixels[idx + 1] = bg[1];
                    pixels[idx + 2] = bg[2];
                    pixels[idx + 3] = 255;
                }
            }
        }

        // 3. Render auto-fitted translated text into a tight GDI DIB and blit onto `pixels`.
        draw_fitted_text_into_rgba(&mut pixels, w, h, rx, ry, rw, rh, text, bg, fg);
    }

    RgbaFrame::from_vec(w, h, out_stride, pixels).unwrap_or_else(|| frame.clone())
}

fn sample_border_background(frame: &RgbaFrame, x1: u32, y1: u32, x2: u32, y2: u32) -> [u8; 3] {
    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut bs = Vec::new();

    let mut push_px = |x: u32, y: u32| {
        if let Some(c) = frame.pixel_at(x, y) {
            rs.push(c.r);
            gs.push(c.g);
            bs.push(c.b);
        }
    };

    let top_y = y1.saturating_sub(1);
    let bot_y = y2.min(frame.height - 1);
    for x in x1..x2 {
        push_px(x, top_y);
        push_px(x, bot_y);
    }
    let left_x = x1.saturating_sub(1);
    let right_x = x2.min(frame.width - 1);
    for y in y1..y2 {
        push_px(left_x, y);
        push_px(right_x, y);
    }

    if rs.is_empty() {
        return [255, 255, 255];
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    [rs[mid], gs[mid], bs[mid]]
}

#[allow(clippy::too_many_arguments)]
fn draw_fitted_text_into_rgba(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    ox: u32,
    oy: u32,
    rw: u32,
    rh: u32,
    text: &str,
    bg: [u8; 3],
    fg: [u8; 3],
) {
    // SAFETY: Off-screen GDI DIBSection rendering scoped strictly to this call; all handles freed.
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: rw as i32,
                biHeight: -(rh as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return;
        };
        if bits.is_null() {
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);
            return;
        }
        let old_bmp = SelectObject(hdc, hbmp.into());

        // Fill DIB with background color.
        let count = (rw as usize) * (rh as usize);
        let dib = std::slice::from_raw_parts_mut(bits as *mut u8, count * 4);
        for px in dib.chunks_exact_mut(4) {
            px[0] = bg[2];
            px[1] = bg[1];
            px[2] = bg[0];
            px[3] = 255;
        }

        SetBkMode(hdc, TRANSPARENT);
        let colorref = (fg[0] as u32) | ((fg[1] as u32) << 8) | ((fg[2] as u32) << 16);
        SetTextColor(hdc, windows::Win32::Foundation::COLORREF(colorref));

        let face_wide: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let mut wide_text: Vec<u16> = text.encode_utf16().collect();

        // Auto-fit font size descending until wrapped text fits inside `(rw, rh)`.
        let pad = 2i32;
        let inner_w = (rw as i32 - pad * 2).max(4);
        let inner_h = (rh as i32 - pad * 2).max(4);
        let mut font_px = (rh as i32).clamp(10, 48);
        let mut chosen_font = None;

        while font_px >= 9 {
            let hfont = CreateFontW(
                -font_px,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                PROOF_QUALITY,
                0,
                PCWSTR(face_wide.as_ptr()),
            );
            let old = SelectObject(hdc, hfont.into());
            let mut calc = RECT {
                left: 0,
                top: 0,
                right: inner_w,
                bottom: inner_h,
            };
            let measured_h = DrawTextW(
                hdc,
                &mut wide_text,
                &mut calc,
                DT_LEFT | DT_TOP | DT_WORDBREAK | DT_CALCRECT,
            );
            SelectObject(hdc, old);
            if measured_h <= inner_h || font_px <= 10 {
                chosen_font = Some(hfont);
                break;
            }
            let _ = DeleteObject(hfont.into());
            font_px = (font_px - 2).max(9);
        }

        if let Some(hfont) = chosen_font {
            let old_font = SelectObject(hdc, hfont.into());
            let mut draw_rect = RECT {
                left: pad,
                top: pad,
                right: (rw as i32 - pad).max(pad + 1),
                bottom: (rh as i32 - pad).max(pad + 1),
            };
            DrawTextW(
                hdc,
                &mut wide_text,
                &mut draw_rect,
                DT_LEFT | DT_TOP | DT_WORDBREAK,
            );
            SelectObject(hdc, old_font);
            let _ = DeleteObject(hfont.into());
        }

        // Copy DIB BGRA -> destination RGBA.
        for y in 0..rh {
            let dy = oy + y;
            if dy >= dst_h {
                break;
            }
            for x in 0..rw {
                let dx = ox + x;
                if dx >= dst_w {
                    break;
                }
                let si = ((y * rw + x) * 4) as usize;
                let di = ((dy * dst_w + dx) * 4) as usize;
                dst[di] = dib[si + 2];
                dst[di + 1] = dib[si + 1];
                dst[di + 2] = dib[si];
                dst[di + 3] = 255;
            }
        }

        SelectObject(hdc, old_bmp);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc);
    }
}

// ============================================================================
// 6. Offline Windows WinRT TTS Backend (`WinRtTtsBackend`)
// ============================================================================

/// Zero-idle-RAM local Windows offline speech synthesis backend (`Windows.Media.SpeechSynthesis`).
#[derive(Debug, Clone, Copy, Default)]
pub struct WinRtTtsBackend;

impl WinRtTtsBackend {
    pub fn new() -> Self {
        Self
    }

    /// Lists all installed offline Windows TTS voices as `(language_tag, display_name)`.
    pub fn list_available_voices() -> Result<Vec<(String, String)>, OcrError> {
        let _com = ComGuard::init_mta()?;
        let voices = SpeechSynthesizer::AllVoices().map_err(|e| {
            OcrError::BackendUnavailable(format!("SpeechSynthesizer::AllVoices failed: {e}"))
        })?;
        let count = voices.Size().unwrap_or(0);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(v) = voices.GetAt(i) {
                let lang = v.Language().map(|s| s.to_string()).unwrap_or_default();
                let name = v.DisplayName().map(|s| s.to_string()).unwrap_or_default();
                if !lang.is_empty() {
                    out.push((lang, name));
                }
            }
        }
        Ok(out)
    }

    /// Synthesizes `text` offline into playable PCM WAV bytes (`RIFF....WAVE`).
    pub fn synthesize_wav(
        &self,
        text: &str,
        language_tag: &str,
        rate: f32,
    ) -> Result<Vec<u8>, OcrError> {
        if text.trim().is_empty() {
            return Err(OcrError::RecognitionFailed("TTS input text is empty".into()));
        }
        let _com = ComGuard::init_mta()?;

        let synth = SpeechSynthesizer::new().map_err(|e| {
            OcrError::BackendUnavailable(format!("SpeechSynthesizer::new failed: {e}"))
        })?;

        // Pick best matching voice for `language_tag` if specified.
        let req_lang = language_tag.trim().to_ascii_lowercase();
        if !req_lang.is_empty() && req_lang != "auto"
            && let Ok(voices) = SpeechSynthesizer::AllVoices()
        {
            let count = voices.Size().unwrap_or(0);
            let req_primary = req_lang.split('-').next().unwrap_or(&req_lang);
            let mut exact_voice = None;
            let mut family_voice = None;
            for i in 0..count {
                if let Ok(v) = voices.GetAt(i)
                    && let Ok(vlang) = v.Language()
                {
                    let vl = vlang.to_string().to_ascii_lowercase();
                    if vl == req_lang || vl.starts_with(&format!("{req_lang}-")) {
                        exact_voice = Some(v);
                        break;
                    }
                    if family_voice.is_none() && vl.split('-').next() == Some(req_primary) {
                        family_voice = Some(v);
                    }
                }
            }
            if let Some(voice) = exact_voice.or(family_voice) {
                let _ = synth.SetVoice(&voice);
            }
        }

        // Apply speaking rate (WinRT accepts 0.5..=6.0, default 1.0).
        if let Ok(opts) = synth.Options() {
            let clamped = if rate.is_finite() && rate > 0.0 {
                (rate as f64).clamp(0.5, 6.0)
            } else {
                1.0
            };
            let _ = opts.SetSpeakingRate(clamped);
        }

        let stream = synth
            .SynthesizeTextToStreamAsync(&HSTRING::from(text))
            .map_err(|e| OcrError::RecognitionFailed(format!("SynthesizeTextToStreamAsync failed: {e}")))?
            .join()
            .map_err(|e| OcrError::RecognitionFailed(format!("TTS synthesis join failed: {e}")))?;

        let total_size = stream
            .Size()
            .map_err(|e| OcrError::RecognitionFailed(format!("SpeechSynthesisStream::Size failed: {e}")))?
            as usize;
        let _ = stream.Seek(0);

        let mut wav_bytes = Vec::with_capacity(total_size);
        let chunk_cap: u32 = 65_536;
        let winrt_buf = Buffer::Create(chunk_cap)
            .map_err(|e| OcrError::RecognitionFailed(format!("Buffer::Create failed: {e}")))?;
        let ibuf: IBuffer = winrt_buf
            .cast()
            .map_err(|e| OcrError::RecognitionFailed(format!("Cast IBuffer failed: {e}")))?;

        while wav_bytes.len() < total_size {
            let remaining = (total_size - wav_bytes.len()).min(chunk_cap as usize) as u32;
            let read_ibuf = stream
                .ReadAsync(&ibuf, remaining, InputStreamOptions::None)
                .map_err(|e| OcrError::RecognitionFailed(format!("Stream::ReadAsync failed: {e}")))?
                .join()
                .map_err(|e| OcrError::RecognitionFailed(format!("Stream::ReadAsync join failed: {e}")))?;
            let got = read_ibuf.Length().unwrap_or(0) as usize;
            if got == 0 {
                break;
            }
            let byte_access: IBufferByteAccess = read_ibuf.cast().map_err(|e| {
                OcrError::RecognitionFailed(format!("IBufferByteAccess cast failed: {e}"))
            })?;
            // SAFETY: `got <= capacity` bytes were populated by `ReadAsync`.
            unsafe {
                let ptr = byte_access.Buffer().map_err(|e| {
                    OcrError::RecognitionFailed(format!("IBufferByteAccess::Buffer failed: {e}"))
                })?;
                let slice = std::slice::from_raw_parts(ptr, got);
                wav_bytes.extend_from_slice(slice);
            }
        }

        let _ = stream.Close();
        let _ = synth.Close();

        if wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
            return Err(OcrError::RecognitionFailed(
                "Synthesized audio stream did not contain a valid RIFF/WAVE header".into(),
            ));
        }

        Ok(wav_bytes)
    }

    /// Synthesizes text to WAV and plays it immediately via Windows `PlaySoundW`.
    pub fn speak_now(&self, text: &str, language_tag: &str, rate: f32) -> Result<(), OcrError> {
        let wav = self.synthesize_wav(text, language_tag, rate)?;
        // SAFETY: `SND_MEMORY | SND_SYNC` reads from `wav` synchronously while `wav` stays alive.
        let ok = unsafe {
            PlaySoundW(
                PCWSTR(wav.as_ptr() as *const u16),
                None,
                SND_MEMORY | SND_SYNC | SND_NODEFAULT,
            )
        };
        if ok.as_bool() {
            Ok(())
        } else {
            Err(OcrError::BackendUnavailable(
                "PlaySoundW could not play synthesized WAV audio".into(),
            ))
        }
    }
}

impl TtsBackend for WinRtTtsBackend {
    fn synthesize(&self, req: &TtsRequest) -> Result<TtsAudioResult, OcrError> {
        let wav = self.synthesize_wav(&req.text, &req.language_tag, req.rate)?;
        let sample_rate = parse_wav_sample_rate(&wav).unwrap_or(22_050);
        Ok(TtsAudioResult {
            format: TtsAudioFormat::Wav,
            sample_rate,
            bytes: wav,
        })
    }
}

fn parse_wav_sample_rate(wav: &[u8]) -> Option<u32> {
    if wav.len() >= 28 && &wav[0..4] == b"RIFF" && &wav[8..12] == b"WAVE" {
        Some(u32::from_le_bytes(wav[24..28].try_into().ok()?))
    } else {
        None
    }
}

// ============================================================================
// 7. Zero-Dependency Utilities: JSON Parser/Serializer, SHA-256, MD5, Base64, URL Encode
// ============================================================================

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r"\\"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            '\x08' => out.push_str(r"\b"),
            '\x0C' => out.push_str(r"\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Minimal RFC-8259 JSON value tree (zero extra crate dependencies).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsonVal {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Array(Vec<JsonVal>),
    Object(HashMap<String, JsonVal>),
}

impl JsonVal {
    pub(crate) fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Object(map) => map.get(key),
            _ => None,
        }
    }

    pub(crate) fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            JsonVal::Number(n) => Some(*n),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

pub(crate) fn parse_json_value(input: &str) -> Result<JsonVal, String> {
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    let v = p.parse_value()?;
    Ok(v)
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\n' | b'\r' | b'\t')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonVal::Str),
            Some(b't') => self.expect_lit(b"true", JsonVal::Bool(true)),
            Some(b'f') => self.expect_lit(b"false", JsonVal::Bool(false)),
            Some(b'n') => self.expect_lit(b"null", JsonVal::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            other => Err(format!("Unexpected token at {}: {other:?}", self.pos)),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("Invalid literal at {}", self.pos))
        }
    }

    fn parse_object(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        let mut map = HashMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("Expected ':' at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(map));
                }
                _ => return Err(format!("Expected ',' or '}}' at {}", self.pos)),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(format!("Expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("Expected '\"' at {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "Unexpected EOF in string escape".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0C'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code)
                            && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                        {
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            let combined = 0x10000
                                + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            if let Some(ch) = char::from_u32(combined) {
                                out.push(ch);
                            }
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    _ => out.push(esc as char),
                }
            } else {
                // Copy UTF-8 character cleanly.
                let rest = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "Invalid UTF-8 in JSON string".to_string())?;
                let ch = rest.chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Unterminated JSON string".into())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("Incomplete \\u escape".into());
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "Invalid hex escape".to_string())?;
        self.pos += 4;
        u16::from_str_radix(hex, 16).map_err(|_| format!("Invalid hex digits: {hex}"))
    }

    fn parse_number(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
            )
        {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "Invalid number UTF-8".to_string())?;
        s.parse::<f64>()
            .map(JsonVal::Number)
            .map_err(|_| format!("Invalid number: {s}"))
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 returning lowercase 64-char hex (used by Youdao v3 auth).
fn sha256_hex(msg: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (msg.len() as u64) * 8;
    let mut padded = msg.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        let _ = write!(out, "{word:08x}");
    }
    out
}

/// Pure-Rust RFC 1321 MD5 returning lowercase 32-char hex (used by Baidu Fanyi auth).
fn md5_hex(msg: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let mut a0 = 0x67452301u32;
    let mut b0 = 0xefcdab89u32;
    let mut c0 = 0x98badcfeu32;
    let mut d0 = 0x10325476u32;

    let bit_len = (msg.len() as u64) * 8;
    let mut padded = msg.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    for block in padded.chunks_exact(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = String::with_capacity(32);
    for w in [a0, b0, c0, d0] {
        for byte in w.to_le_bytes() {
            let _ = write!(out, "{byte:02x}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::TranslationMode;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn live_winrt_tts_synthesizes_valid_wav_audio() {
        let tts = WinRtTtsBackend::new();
        let req = TtsRequest {
            text: "Hello SwiftPin".into(),
            language_tag: "en-US".into(),
            rate: 1.0,
            format: TtsAudioFormat::Wav,
        };
        let audio = tts.synthesize(&req).expect("live WinRT TTS synthesize");
        assert_eq!(audio.format, TtsAudioFormat::Wav);
        assert!(audio.bytes.len() > 44, "WAV payload unexpectedly small");
        assert_eq!(&audio.bytes[0..4], b"RIFF");
        assert_eq!(&audio.bytes[8..12], b"WAVE");
        assert!(
            audio.sample_rate >= 8_000 && audio.sample_rate <= 96_000,
            "Unexpected WAV sample rate: {}",
            audio.sample_rate
        );
    }

    #[test]
    fn crypto_hashes_and_fallback_language_switching() {
        // Known NIST/RFC test vectors for SHA-256 and MD5
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");

        // Language detection
        assert_eq!(detect_language("你好世界，这是测试"), "zh-Hans");
        assert_eq!(detect_language("繁體中文電腦畫面翻譯"), "zh-Hant");
        assert_eq!(detect_language("こんにちは世界"), "ja");
        assert_eq!(detect_language("안녕하세요"), "ko");
        assert_eq!(detect_language("Hello SwiftPin"), "en");

        // Fallback language switching when source == target
        assert_eq!(
            resolve_effective_target_lang("zh-Hans", "zh-Hans", Some("en")),
            "en"
        );
        assert_eq!(resolve_effective_target_lang("en", "en", None), "zh-Hans");
        assert_eq!(
            resolve_effective_target_lang("en", "ja", Some("zh-Hans")),
            "ja"
        );
    }

    #[test]
    fn live_winhttp_openai_compatible_translate_and_fallback() {
        // Spin up a local loopback HTTP server to exercise real Windows WinHTTP end-to-end!
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]);
            assert!(req_str.contains("POST /v1/chat/completions"));
            assert!(req_str.contains("Authorization: Bearer test-key-123"));

            let body = r#"{"choices":[{"message":{"role":"assistant","content":"Hello World"}}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let backend = ConfigurableTranslateBackend::new(
            TranslationProviderConfig::OpenAiCompatible {
                endpoint: format!("http://127.0.0.1:{}", addr.port()),
                api_key: "test-key-123".into(),
                model: "gpt-4o-mini".into(),
            },
        );

        // Source is zh-Hans AND target is zh-Hans -> must automatically switch to fallback `en`!
        let result = backend
            .translate_text(&TranslationRequest {
                source_text: Some("你好世界".into()),
                source_lang: None,
                target_lang: "zh-Hans".into(),
                fallback_lang: Some("en".into()),
                mode: TranslationMode::ImageToText,
            })
            .expect("WinHTTP loopback translation");

        server.join().unwrap();
        assert_eq!(result.detected_source_lang, "zh-Hans");
        assert_eq!(result.effective_target_lang, "en");
        assert_eq!(result.translated_text, "Hello World");
    }

    #[test]
    fn render_translated_image_overlay_replaces_box_cleanly() {
        let base = crate::winrt_ocr::render_text_bitmap_gdi(
            360,
            100,
            &[("Original Source", 24, 24, 28)],
            (250, 250, 250),
            (20, 20, 20),
        )
        .unwrap();

        let tr = TranslationResult {
            detected_source_lang: "en".into(),
            effective_target_lang: "zh-Hans".into(),
            source_text: "Original Source".into(),
            translated_text: "译文覆盖测试".into(),
            regions: vec![TranslationRegion {
                bounds: RectF::new(20.0, 20.0, 280.0, 44.0),
                source_text: "Original Source".into(),
                translated_text: "译文覆盖测试".into(),
            }],
        };

        let overlaid = render_translated_image_overlay(&base, &tr);
        assert_eq!((overlaid.width, overlaid.height), (360, 100));
        // Pixels inside the target box must have changed from the source text bitmap.
        assert_ne!(overlaid.data.as_ref(), base.data.as_ref());
        // Must contain dark ink pixels rendered for the translated text inside the box.
        let mut dark_pixels = 0usize;
        for y in 20..64 {
            for x in 20..300 {
                if let Some(c) = overlaid.pixel_at(x, y)
                    && c.r < 120
                {
                    dark_pixels += 1;
                }
            }
        }
        assert!(
            dark_pixels > 40,
            "Expected newly rendered translated glyph pixels inside overlay box, got {dark_pixels}"
        );
    }

    #[test]
    fn live_end_to_end_translate_image_and_provider_helpers() {
        // BuiltInDefault is now an active zero-key WinHTTP translator (not an unconfigured stub).
        let builtin = ConfigurableTranslateBackend::new(TranslationProviderConfig::BuiltInDefault);
        assert_eq!(builtin.name(), "Built-In Free Translator (WinHTTP)");

        // Explicitly misconfigured BYO providers still return ProviderNotConfigured.
        let empty_openai = ConfigurableTranslateBackend::new(
            TranslationProviderConfig::OpenAiCompatible {
                endpoint: String::new(),
                api_key: String::new(),
                model: "gpt-4o-mini".into(),
            },
        );
        let err = empty_openai.translate_text(&TranslationRequest {
            source_text: Some("Hello".into()),
            source_lang: None,
            target_lang: "zh-Hans".into(),
            fallback_lang: None,
            mode: TranslationMode::ImageToText,
        });
        assert!(matches!(err, Err(OcrError::ProviderNotConfigured(_))));

        // Verify Google GTX & MyMemory response parsers.
        let (gtx_text, gtx_lang) = parse_google_gtx_response(
            r#"[[["你好，","Hello, ",null,null,10],["世界！","world!",null,null,10]],null,"en"]"#,
        )
        .unwrap();
        assert_eq!(gtx_text, "你好，世界！");
        assert_eq!(gtx_lang.as_deref(), Some("en"));

        let (gtx_zh, gtx_zh_lang) = parse_google_gtx_response(
            r#"[[["Hello","你好",null,null,10]],null,"zh-CN"]"#,
        )
        .unwrap();
        assert_eq!(gtx_zh, "Hello");
        assert_eq!(gtx_zh_lang.as_deref(), Some("zh-Hans"));

        assert_eq!(
            parse_mymemory_response(
                r#"{"responseData":{"translatedText":"你好世界"},"responseStatus":200}"#
            )
            .unwrap(),
            "你好世界"
        );
        assert!(parse_mymemory_response(
            r#"{"responseData":{"translatedText":""},"responseStatus":403,"responseDetails":"Quota"}"#
        )
        .is_err());

        // Verify Youdao truncation & response parsing + Baidu response parsing.
        assert_eq!(youdao_truncate("short"), "short");
        assert_eq!(
            youdao_truncate("1234567890ABCDEFGHIJ1234567890"),
            "1234567890301234567890"
        );
        assert_eq!(
            parse_youdao_response(r#"{"errorCode":"0","translation":["你好"]}"#).unwrap(),
            "你好"
        );
        assert_eq!(
            parse_baidu_response(r#"{"trans_result":[{"src":"hi","dst":"你好"}]}"#).unwrap(),
            "你好"
        );

        // Verify installed Windows offline TTS voices.
        let voices = WinRtTtsBackend::list_available_voices().expect("TTS voices");
        assert!(!voices.is_empty(), "Expected at least one Windows TTS voice");

        // End-to-end live WinRT OCR -> live WinHTTP loopback custom translator -> image overlay!
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = r#"{"translated_text":"你好瞬贴"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let img = crate::winrt_ocr::render_text_bitmap_gdi(
            420,
            110,
            &[("Hello SwiftPin", 24, 28, 34)],
            (255, 255, 255),
            (15, 15, 15),
        )
        .unwrap();
        let backend = ConfigurableTranslateBackend::custom_http(
            format!("http://127.0.0.1:{port}/translate"),
            None,
        );
        let tr = backend
            .translate_image(
                &img,
                &TranslationRequest {
                    source_text: None,
                    source_lang: None,
                    target_lang: "zh-Hans".into(),
                    fallback_lang: Some("en".into()),
                    mode: TranslationMode::ImageToImage,
                },
            )
            .expect("translate_image end-to-end");
        srv.join().unwrap();

        assert!(!tr.regions.is_empty());
        assert_eq!(tr.translated_text, "你好瞬贴");
        let patched = render_translated_image_overlay(&img, &tr);
        assert_ne!(patched.data.as_ref(), img.data.as_ref());
    }

    #[test]
    fn builtin_default_winhttp_primary_fallback_and_offline_chinese_error() {
        // 1. Primary Google GTX endpoint succeeds over live WinHTTP GET.
        let primary = TcpListener::bind("127.0.0.1:0").expect("bind primary");
        let primary_port = primary.local_addr().unwrap().port();
        let primary_srv = std::thread::spawn(move || {
            let (mut stream, _) = primary.accept().expect("accept primary");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains("GET /translate_a/single?client=gtx&sl=auto&tl=zh-CN"));
            let body = r#"[[["你好，瞬贴","Hello, SwiftPin",null,null,10]],null,"en"]"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let (tr_text, det_lang) = translate_via_builtin_endpoints(
            &format!("http://127.0.0.1:{primary_port}/translate_a/single"),
            "http://127.0.0.1:1/get",
            &ProxyConfig::None,
            "Hello, SwiftPin",
            "en",
            "zh-Hans",
            true,
        )
        .expect("primary builtin translate");
        primary_srv.join().unwrap();
        assert_eq!(tr_text, "你好，瞬贴");
        assert_eq!(det_lang.as_deref(), Some("en"));

        // 2. Primary returns HTTP 503 -> automatic fallback to MyMemory succeeds!
        let fail_primary = TcpListener::bind("127.0.0.1:0").expect("bind fail_primary");
        let fail_port = fail_primary.local_addr().unwrap().port();
        let fail_srv = std::thread::spawn(move || {
            let (mut stream, _) = fail_primary.accept().expect("accept fail");
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let resp = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy";
            let _ = stream.write_all(resp.as_bytes());
        });

        let fallback = TcpListener::bind("127.0.0.1:0").expect("bind fallback");
        let fb_port = fallback.local_addr().unwrap().port();
        let fb_srv = std::thread::spawn(move || {
            let (mut stream, _) = fallback.accept().expect("accept fallback");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains("GET /get?q="));
            assert!(req.contains("langpair=en%7Czh-CN"));
            let body = r#"{"responseData":{"translatedText":"自动回退翻译成功"},"responseStatus":200}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let (fb_text, _) = translate_via_builtin_endpoints(
            &format!("http://127.0.0.1:{fail_port}/translate_a/single"),
            &format!("http://127.0.0.1:{fb_port}/get"),
            &ProxyConfig::None,
            "Fallback works",
            "en",
            "zh-Hans",
            true,
        )
        .expect("fallback builtin translate");
        fail_srv.join().unwrap();
        fb_srv.join().unwrap();
        assert_eq!(fb_text, "自动回退翻译成功");

        // 3. Both endpoints fail -> clear Chinese error message.
        let both_fail1 = TcpListener::bind("127.0.0.1:0").expect("bind bf1");
        let bf1_port = both_fail1.local_addr().unwrap().port();
        let bf1_srv = std::thread::spawn(move || {
            let (mut s, _) = both_fail1.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        let both_fail2 = TcpListener::bind("127.0.0.1:0").expect("bind bf2");
        let bf2_port = both_fail2.local_addr().unwrap().port();
        let bf2_srv = std::thread::spawn(move || {
            let (mut s, _) = both_fail2.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });

        let err = translate_via_builtin_endpoints(
            &format!("http://127.0.0.1:{bf1_port}/translate_a/single"),
            &format!("http://127.0.0.1:{bf2_port}/get"),
            &ProxyConfig::None,
            "Offline test",
            "en",
            "zh-Hans",
            true,
        )
        .unwrap_err();
        bf1_srv.join().unwrap();
        bf2_srv.join().unwrap();
        let msg = err.to_string();
        assert!(msg.contains("内置免费翻译服务当前无法连接"), "Unexpected error: {msg}");
    }
}
