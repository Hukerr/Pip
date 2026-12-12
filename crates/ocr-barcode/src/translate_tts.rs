//! AI & OpenAPI Translation (`Ctrl+Q` `[PRO/PAID]`), High-Fidelity Image-to-Image In-Place
//! Overlay Renderer, and Offline Windows WinRT Text-to-Speech (`WinRtTtsBackend` `[PRO/PAID]`).
//!
//! Performance & Zero-Idle-RAM Design:
//! - Pooled native Windows **WinHTTP** session & keep-alive connection pool with HTTP/2 and
//!   automatic gzip/deflate decompression (`release_http_pool()` tears everything down cleanly on
//!   idle without ever loading `winhttp.dll` when unused).
//! - Adaptive **850 ms hedged free-endpoint race** across Google GTX, Microsoft Edge/Bing
//!   Translator, and MyMemory with a 10-minute winner health cache (zero 26-second hangs!).
//! - Semantic paragraph merging + collision-proof **single-request batch translation**
//!   (`translate_image_blocks`) + live SSE token streaming (`translate_text_streaming`).
//! - Variance-guided in-place overlay rendering (solid median feather / Coons-Laplace gradient
//!   inpainting / frosted backdrop pill) + true **WCAG 2.1 ≥ 4.5:1** contrast + binary-search
//!   auto-fitted 2× supersampled typography.

use crate::winrt_ocr::{
    ComGuard, WinRtOcrEngine, needs_line_join_space, should_dehyphenate, starts_with_list_prefix,
    xy_cut_order_indices,
};
use core_types::config::ProxyConfig;
use core_types::ocr::{
    SUPPORTED_TRANSLATION_LANGUAGES, TranslationProviderConfig, TranslationRegion, TtsAudioFormat,
};
use core_types::{
    OcrBackend, OcrError, OcrLine, OcrResult, RectF, RgbaFrame, TranslateBackend,
    TranslationRequest, TranslationResult, TtsAudioResult, TtsBackend, TtsRequest,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};
use windows::Media::SpeechSynthesis::SpeechSynthesizer;
use windows::Storage::Streams::{Buffer, IBuffer, InputStreamOptions};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET,
    DIB_RGB_COLORS, DT_CALCRECT, DT_EDITCONTROL, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_RTLREADING,
    DT_TOP, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FW_NORMAL, OUT_DEFAULT_PRECIS,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NAMED_PROXY,
    WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_DECOMPRESSION_FLAG_DEFLATE, WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DECOMPRESSION,
    WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, WINHTTP_PROTOCOL_FLAG_HTTP2, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
    WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::Win32::System::WinRT::IBufferByteAccess;

// ============================================================================
// 1. Configurable Translation Backend (`BuiltIn` / `OpenAI` / `Youdao` / `Baidu` / Custom HTTP)
// ============================================================================

const BUILTIN_GOOGLE_GTX_ENDPOINT: &str = "https://translate.googleapis.com/translate_a/single";
const BUILTIN_BING_AUTH_ENDPOINT: &str = "https://edge.microsoft.com/translate/auth";
const BUILTIN_BING_TRANSLATE_ENDPOINT: &str =
    "https://api-edge.cognitive.microsofttranslator.com/translate";
const BUILTIN_MYMEMORY_ENDPOINT: &str = "https://api.mymemory.translated.net/get";

/// Hedged stagger delay before racing the secondary free translation endpoint.
const BUILTIN_HEDGE_DELAY_MS: u64 = 850;
/// Duration to cache the fastest healthy built-in free translation endpoint.
const ENDPOINT_WINNER_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// Failure circuit-breaker cooldown duration for an unhealthy free endpoint.
const ENDPOINT_FAILURE_COOLDOWN: Duration = Duration::from_secs(60);

/// Configurable AI / OpenAPI translation adapter supporting out-of-the-box zero-key
/// `BuiltInDefault` (hedged Google GTX + Edge/Bing + MyMemory with 10-min health cache),
/// OpenAI-compatible Chat Completions (GPT / Gemini / DeepSeek / local Ollama with SSE streaming),
/// Youdao Translate v3, Baidu Fanyi API, and custom HTTP JSON endpoints over pooled WinHTTP.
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

    /// Translates text with optional live SSE token streaming for `OpenAiCompatible` endpoints
    /// (OpenAI / DeepSeek / Gemini / local Ollama). For non-streaming providers, invokes `on_chunk`
    /// once with the complete translated text upon completion.
    pub fn translate_text_streaming<F>(
        &self,
        req: &TranslationRequest,
        mut on_chunk: F,
    ) -> Result<TranslationResult, OcrError>
    where
        F: FnMut(&str),
    {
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

        if self.custom_endpoint.is_none()
            && let TranslationProviderConfig::OpenAiCompatible {
                endpoint,
                api_key,
                model,
            } = &self.config
        {
            let translated_text = translate_via_openai_streaming(
                endpoint,
                api_key,
                model,
                &source_text,
                &detected,
                &effective_target,
                &self.proxy,
                &mut on_chunk,
            )?;
            return Ok(TranslationResult {
                detected_source_lang: detected,
                effective_target_lang: effective_target,
                source_text,
                translated_text,
                regions: Vec::new(),
            });
        }

        let (translated_text, provider_detected) =
            self.execute_translation(&source_text, &detected, &effective_target, auto_detect)?;
        if let Some(prov) = provider_detected {
            detected = prov;
        }
        if !translated_text.is_empty() {
            on_chunk(&translated_text);
        }

        Ok(TranslationResult {
            detected_source_lang: detected,
            effective_target_lang: effective_target,
            source_text,
            translated_text,
            regions: Vec::new(),
        })
    }

    /// Merges nearby OCR lines into semantic paragraph blocks and translates ALL blocks in ONE
    /// single collision-proof batch HTTP request (JSON array for LLMs / native array for Bing /
    /// collision-proof indexed markers for MT & custom HTTP), cutting image translation time 5×–15×.
    ///
    /// Accepts a pre-computed `OcrResult` so OCR windows and Floating Pins can reuse cached OCR
    /// results with zero redundant WinRT OCR!
    pub fn translate_image_blocks(
        &self,
        frame: &RgbaFrame,
        ocr: &OcrResult,
        req: &TranslationRequest,
    ) -> Result<TranslationResult, OcrError> {
        if ocr.blocks.is_empty() {
            return Ok(TranslationResult {
                detected_source_lang: ocr.language_tag.clone(),
                effective_target_lang: normalize_target_lang(&req.target_lang),
                source_text: String::new(),
                translated_text: String::new(),
                regions: Vec::new(),
            });
        }

        let block_entries = merge_ocr_blocks_for_translation(frame, ocr);
        if block_entries.is_empty() {
            return Ok(TranslationResult {
                detected_source_lang: ocr.language_tag.clone(),
                effective_target_lang: normalize_target_lang(&req.target_lang),
                source_text: String::new(),
                translated_text: String::new(),
                regions: Vec::new(),
            });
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

        let (translated_blocks, prov_lang) = if block_entries.len() == 1 {
            let (dst, prov) = self.execute_translation(
                &block_entries[0].1,
                &detected,
                &effective_target,
                auto_detect,
            )?;
            (vec![dst], prov)
        } else {
            let sources: Vec<&str> = block_entries.iter().map(|(_, s)| s.as_str()).collect();
            self.execute_batch_translation(&sources, &detected, &effective_target, auto_detect)?
        };

        if let Some(prov) = prov_lang {
            detected = prov;
        }

        let regions: Vec<TranslationRegion> = block_entries
            .into_iter()
            .zip(translated_blocks)
            .map(|((bounds, src), dst)| TranslationRegion {
                bounds,
                source_text: src,
                translated_text: dst.trim().to_string(),
            })
            .collect();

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
            TranslationProviderConfig::BuiltInDefault => translate_via_builtin_hedged_default(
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

    fn execute_batch_translation(
        &self,
        blocks: &[&str],
        source_lang: &str,
        target_lang: &str,
        auto_detect_source: bool,
    ) -> Result<(Vec<String>, Option<String>), OcrError> {
        // Path A: OpenAI-compatible LLMs -> strict single-request JSON array contract.
        if self.custom_endpoint.is_none()
            && let TranslationProviderConfig::OpenAiCompatible {
                endpoint,
                api_key,
                model,
            } = &self.config
        {
            if let Ok(items) = translate_batch_via_openai_json(
                endpoint,
                api_key,
                model,
                blocks,
                source_lang,
                target_lang,
                &self.proxy,
            ) {
                return Ok((items, None));
            }
        }

        // Path B: Collision-proof indexed sentinel batching (single HTTP call for ALL providers).
        let tag = choose_collision_proof_tag(blocks);
        let packed = pack_indexed_batch(blocks, &tag);
        let (batch_out, prov_lang) =
            self.execute_translation(&packed, source_lang, target_lang, auto_detect_source)?;

        let parsed = unpack_indexed_batch(&batch_out, &tag, blocks.len());
        let missing_count = parsed.iter().filter(|s| s.is_none()).count();
        if missing_count == 0 {
            let results = parsed.into_iter().map(|o| o.unwrap_or_default()).collect();
            return Ok((results, prov_lang));
        }

        // Secondary fast check: if provider stripped markers but kept exact line count (still 1 HTTP call!).
        if missing_count == blocks.len() {
            let clean_lines: Vec<&str> = batch_out
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            if clean_lines.len() == blocks.len() {
                return Ok((
                    clean_lines.into_iter().map(str::to_string).collect(),
                    prov_lang,
                ));
            }
        }

        // Partial recovery: re-translate ONLY the missing indices using bounded parallelism (<= 4).
        let mut results: Vec<String> = parsed.into_iter().map(|o| o.unwrap_or_default()).collect();
        let missing_indices: Vec<usize> = results
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.trim().is_empty().then_some(i))
            .collect();

        if !missing_indices.is_empty() {
            for chunk in missing_indices.chunks(4) {
                let chunk_res: Vec<(usize, Result<String, OcrError>)> = std::thread::scope(|s| {
                    let handles: Vec<_> = chunk
                        .iter()
                        .map(|&idx| {
                            let src = blocks[idx];
                            s.spawn(move || {
                                let r = self
                                    .execute_translation(
                                        src,
                                        source_lang,
                                        target_lang,
                                        auto_detect_source,
                                    )
                                    .map(|(t, _)| t);
                                (idx, r)
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join().unwrap_or_else(|_| {
                                (0, Err(OcrError::Network("Batch translation worker panicked".into())))
                            })
                        })
                        .collect()
                });
                for (idx, res) in chunk_res {
                    results[idx] = res?;
                }
            }
        }

        Ok((results, prov_lang))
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
        let ocr_lang = req
            .source_lang
            .as_deref()
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
        let ocr = WinRtOcrEngine::new().recognize(frame, ocr_lang)?;
        self.translate_image_blocks(frame, &ocr, req)
    }
}

// ============================================================================
// 1b. Semantic Block Merging & Collision-Proof Batch Packing
// ============================================================================

/// Merges nearby OCR lines into cohesive semantic paragraph blocks for translation, respecting
/// column boundaries (XY-Cut), font-size consistency, indentation, list prefixes, and background
/// color continuity on `frame` (so dark UI buttons never merge with light body paragraphs).
pub fn merge_ocr_blocks_for_translation(
    frame: &RgbaFrame,
    ocr: &OcrResult,
) -> Vec<(RectF, String)> {
    let mut horiz_lines: Vec<&OcrLine> = Vec::new();
    let mut vert_lines: Vec<&OcrLine> = Vec::new();
    for block in &ocr.blocks {
        for line in &block.lines {
            if line.text.trim().is_empty() {
                continue;
            }
            if line.is_vertical {
                vert_lines.push(line);
            } else {
                horiz_lines.push(line);
            }
        }
    }

    let mut out: Vec<(RectF, String)> = Vec::new();

    if !horiz_lines.is_empty() {
        let rects: Vec<RectF> = horiz_lines.iter().map(|l| l.bounds).collect();
        let order = xy_cut_order_indices(&rects);

        struct PendingBlock {
            bounds: RectF,
            last_bounds: RectF,
            last_text: String,
            text: String,
            bg_rgb: [u8; 3],
        }

        let mut merged: Vec<PendingBlock> = Vec::new();
        for idx in order {
            let line = horiz_lines[idx];
            let ltext = line.text.trim();
            if ltext.is_empty() {
                continue;
            }
            let lbg = sample_rect_border_median(frame, line.bounds);

            let mut target_idx: Option<usize> = None;
            let mut best_gap = f32::INFINITY;

            for (bi, blk) in merged.iter().enumerate() {
                let ref_h = blk.last_bounds.height.max(line.bounds.height).max(10.0);
                let min_h = blk.last_bounds.height.min(line.bounds.height).max(1.0);
                if ref_h / min_h > 1.35 {
                    continue;
                }

                let gap_y = line.bounds.y - blk.last_bounds.bottom();
                if gap_y < -ref_h * 0.35 || gap_y > ref_h * 0.78 {
                    continue;
                }

                // Require column alignment (X overlap > 20% of narrower line OR left/center aligned).
                let overlap_x = (blk.bounds.right().min(line.bounds.right())
                    - blk.bounds.x.max(line.bounds.x))
                .max(0.0);
                let min_w = blk.bounds.width.min(line.bounds.width).max(1.0);
                let left_diff = (line.bounds.x - blk.bounds.x).abs();
                let center_diff = (line.bounds.center().x - blk.bounds.center().x).abs();
                let aligned = overlap_x > min_w * 0.20
                    || left_diff <= ref_h * 1.5
                    || center_diff <= ref_h * 1.5;
                if !aligned {
                    continue;
                }

                // Do not merge across distinct background colors (e.g., button badge vs body card).
                let rgb_dist = (lbg[0] as i32 - blk.bg_rgb[0] as i32).abs()
                    + (lbg[1] as i32 - blk.bg_rgb[1] as i32).abs()
                    + (lbg[2] as i32 - blk.bg_rgb[2] as i32).abs();
                if rgb_dist > 96 {
                    continue;
                }

                // Do not merge across bullet/list boundaries or indented new paragraphs.
                if starts_with_list_prefix(ltext) {
                    continue;
                }
                let indented = (line.bounds.x - blk.bounds.x) > ref_h * 1.35;
                let prev_ended = blk
                    .last_text
                    .chars()
                    .last()
                    .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？'));
                if indented && prev_ended {
                    continue;
                }

                if gap_y.abs() < best_gap {
                    best_gap = gap_y.abs();
                    target_idx = Some(bi);
                }
            }

            if let Some(bi) = target_idx {
                let blk = &mut merged[bi];
                if should_dehyphenate(&blk.text, ltext) {
                    if let Some(stripped) = blk.text.trim_end().strip_suffix('-') {
                        blk.text = stripped.to_string();
                    }
                    blk.text.push_str(ltext);
                } else {
                    if needs_line_join_space(&blk.text, ltext) {
                        blk.text.push(' ');
                    }
                    blk.text.push_str(ltext);
                }
                blk.bounds = blk.bounds.union(line.bounds);
                blk.last_bounds = line.bounds;
                blk.last_text = ltext.to_string();
            } else {
                merged.push(PendingBlock {
                    bounds: line.bounds,
                    last_bounds: line.bounds,
                    last_text: ltext.to_string(),
                    text: ltext.to_string(),
                    bg_rgb: lbg,
                });
            }
        }

        for blk in merged {
            out.push((blk.bounds, blk.text));
        }
    }

    for line in vert_lines {
        let t = line.text.trim();
        if !t.is_empty() {
            out.push((line.bounds, t.to_string()));
        }
    }

    out
}

fn sample_rect_border_median(frame: &RgbaFrame, rect: RectF) -> [u8; 3] {
    if frame.width == 0 || frame.height == 0 {
        return [255, 255, 255];
    }
    let x1 = (rect.x.floor() as i32 - 2).clamp(0, frame.width as i32 - 1) as u32;
    let y1 = (rect.y.floor() as i32 - 2).clamp(0, frame.height as i32 - 1) as u32;
    let x2 = (rect.right().ceil() as i32 + 2).clamp((x1 + 1) as i32, frame.width as i32) as u32;
    let y2 = (rect.bottom().ceil() as i32 + 2).clamp((y1 + 1) as i32, frame.height as i32) as u32;
    analyze_border_collar(frame, x1, y1, x2, y2).median_rgb
}

pub(crate) fn choose_collision_proof_tag(blocks: &[&str]) -> String {
    const CANDIDATES: &[&str] = &["SPSEG", "SPXSEG", "SPZSEG", "SPBLK", "SPQ9X"];
    for &cand in CANDIDATES {
        if blocks.iter().all(|b| !b.contains(cand)) {
            return cand.to_string();
        }
    }
    let mut suffix = 1u32;
    loop {
        let cand = format!("SPSEG{suffix}X");
        if blocks.iter().all(|b| !b.contains(&cand)) {
            return cand;
        }
        suffix += 1;
    }
}

pub(crate) fn pack_indexed_batch(blocks: &[&str], tag: &str) -> String {
    let mut out = String::new();
    for (i, blk) in blocks.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let _ = writeln!(out, "<<<{tag}_{i}>>>");
        out.push_str(blk.trim());
    }
    out
}

/// Parses an indexed batch translation response back into `expected_len` ordered slots WITHOUT
/// altering any non-marker text (preserving Chinese `《书名》` and user symbols byte-for-byte!).
/// Tolerates whitespace, casing, or full-width bracket substitutions (`《《《` / `》》》`) around
/// the sentinel tag inserted by neural machine translators.
pub(crate) fn unpack_indexed_batch(
    response: &str,
    tag: &str,
    expected_len: usize,
) -> Vec<Option<String>> {
    let mut results: Vec<Option<String>> = vec![None; expected_len];
    let tag_upper = tag.to_ascii_uppercase();
    let prefix = format!("{tag_upper}_");

    const OPENS: &[&str] = &["<<<", "《《《", "＜＜＜"];
    const CLOSES: &[&str] = &[">>>", "》》》", "＞＞＞"];

    let mut markers: Vec<(usize, usize, usize)> = Vec::new(); // (byte_start, byte_end, block_idx)
    let mut pos = 0usize;
    while pos < response.len() {
        let rest = &response[pos..];
        let mut next_open: Option<(usize, usize)> = None; // (rel_start, open_len)
        for &op in OPENS {
            if let Some(rel) = rest.find(op)
                && next_open.is_none_or(|(best, _)| rel < best)
            {
                next_open = Some((rel, op.len()));
            }
        }
        let Some((rel_open, open_len)) = next_open else {
            break;
        };
        let start = pos + rel_open;
        let inner_start = start + open_len;
        let after_open = &response[inner_start..];
        let mut next_close: Option<(usize, usize)> = None;
        for &cl in CLOSES {
            if let Some(rel) = after_open.find(cl)
                && next_close.is_none_or(|(best, _)| rel < best)
            {
                next_close = Some((rel, cl.len()));
            }
        }
        let Some((rel_close, close_len)) = next_close else {
            break;
        };
        let end = inner_start + rel_close + close_len;
        let inner = &after_open[..rel_close];
        let compact: String = inner
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase();
        if let Some(num_str) = compact.strip_prefix(&prefix)
            && let Ok(idx) = num_str.parse::<usize>()
            && idx < expected_len
        {
            markers.push((start, end, idx));
            pos = end;
        } else {
            // Not our sentinel tag (e.g. user's own `<<<...>>>` payload); advance past opening token.
            pos = inner_start;
        }
    }

    for i in 0..markers.len() {
        let (_, body_start, idx) = markers[i];
        let body_end = markers
            .get(i + 1)
            .map(|m| m.0)
            .unwrap_or(response.len());
        let segment = response[body_start..body_end].trim();
        if !segment.is_empty() && results[idx].is_none() {
            results[idx] = Some(segment.to_string());
        }
    }

    results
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
// 3. Hedged Built-In Free Endpoint Race + 10-Minute Endpoint Health Cache
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FreeEndpointKind {
    GoogleGtx,
    BingEdge,
    MyMemory,
}

#[derive(Debug, Clone)]
pub(crate) enum FreeEndpointSpec {
    GoogleGtx {
        base_url: String,
    },
    BingEdge {
        auth_url: String,
        translate_url: String,
    },
    MyMemory {
        base_url: String,
    },
}

impl FreeEndpointSpec {
    fn kind(&self) -> FreeEndpointKind {
        match self {
            Self::GoogleGtx { .. } => FreeEndpointKind::GoogleGtx,
            Self::BingEdge { .. } => FreeEndpointKind::BingEdge,
            Self::MyMemory { .. } => FreeEndpointKind::MyMemory,
        }
    }
}

#[derive(Default)]
struct EndpointHealthState {
    preferred_winner: Option<(FreeEndpointKind, Instant)>,
    ewma_rtt_ms: HashMap<FreeEndpointKind, f64>,
    cooldown_until: HashMap<FreeEndpointKind, Instant>,
}

impl EndpointHealthState {
    fn record_success(&mut self, kind: FreeEndpointKind, elapsed: Duration) {
        let now = Instant::now();
        self.preferred_winner = Some((kind, now));
        self.cooldown_until.remove(&kind);
        let ms = elapsed.as_secs_f64() * 1000.0;
        let entry = self.ewma_rtt_ms.entry(kind).or_insert(ms);
        *entry = *entry * 0.65 + ms * 0.35;
    }

    fn record_failure(&mut self, kind: FreeEndpointKind) {
        let now = Instant::now();
        self.cooldown_until
            .insert(kind, now + ENDPOINT_FAILURE_COOLDOWN);
        if self.preferred_winner.is_some_and(|(w, _)| w == kind) {
            self.preferred_winner = None;
        }
    }

    fn rank_endpoints(&self, specs: &[FreeEndpointSpec]) -> Vec<FreeEndpointSpec> {
        let now = Instant::now();
        let active_winner = self
            .preferred_winner
            .filter(|(_, ts)| now.saturating_duration_since(*ts) < ENDPOINT_WINNER_CACHE_TTL)
            .map(|(k, _)| k);

        let mut indexed: Vec<(usize, FreeEndpointSpec)> =
            specs.iter().cloned().enumerate().collect();
        indexed.sort_by(|(ia, a), (ib, b)| {
            let ka = a.kind();
            let kb = b.kind();
            let a_cool = self.cooldown_until.get(&ka).is_some_and(|&t| t > now);
            let b_cool = self.cooldown_until.get(&kb).is_some_and(|&t| t > now);
            // 1. Healthy endpoints strictly ahead of cooled-down endpoints.
            match a_cool.cmp(&b_cool) {
                std::cmp::Ordering::Equal => {}
                ord => return ord,
            }
            // 2. Cached 10-minute winner strictly first among healthy endpoints!
            let a_win = active_winner == Some(ka);
            let b_win = active_winner == Some(kb);
            match b_win.cmp(&a_win) {
                std::cmp::Ordering::Equal => {}
                ord => return ord,
            }
            // 3. Sort by measured EWMA latency if both measured, else preserve declaration order.
            match (self.ewma_rtt_ms.get(&ka), self.ewma_rtt_ms.get(&kb)) {
                (Some(ra), Some(rb)) => ra.partial_cmp(rb).unwrap_or(std::cmp::Ordering::Equal),
                _ => ia.cmp(ib),
            }
        });
        indexed.into_iter().map(|(_, s)| s).collect()
    }
}

static ENDPOINT_HEALTH: OnceLock<Mutex<EndpointHealthState>> = OnceLock::new();
static BING_TOKEN_CACHE: OnceLock<Mutex<Option<(String, Instant)>>> = OnceLock::new();

fn health_cache() -> &'static Mutex<EndpointHealthState> {
    ENDPOINT_HEALTH.get_or_init(|| Mutex::new(EndpointHealthState::default()))
}

#[cfg(test)]
pub(crate) fn reset_endpoint_health_cache() {
    if let Some(m) = ENDPOINT_HEALTH.get()
        && let Ok(mut guard) = m.lock()
    {
        *guard = EndpointHealthState::default();
    }
    if let Some(m) = BING_TOKEN_CACHE.get()
        && let Ok(mut guard) = m.lock()
    {
        *guard = None;
    }
}

fn translate_via_builtin_hedged_default(
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
) -> Result<(String, Option<String>), OcrError> {
    let specs = vec![
        FreeEndpointSpec::GoogleGtx {
            base_url: BUILTIN_GOOGLE_GTX_ENDPOINT.to_string(),
        },
        FreeEndpointSpec::BingEdge {
            auth_url: BUILTIN_BING_AUTH_ENDPOINT.to_string(),
            translate_url: BUILTIN_BING_TRANSLATE_ENDPOINT.to_string(),
        },
        FreeEndpointSpec::MyMemory {
            base_url: BUILTIN_MYMEMORY_ENDPOINT.to_string(),
        },
    ];
    translate_via_hedged_specs(
        &specs,
        proxy,
        text,
        source_lang,
        target_lang,
        auto_detect_source,
        BUILTIN_HEDGE_DELAY_MS,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn translate_via_builtin_endpoints(
    google_endpoint: &str,
    mymemory_endpoint: &str,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
) -> Result<(String, Option<String>), OcrError> {
    let specs = vec![
        FreeEndpointSpec::GoogleGtx {
            base_url: google_endpoint.to_string(),
        },
        FreeEndpointSpec::MyMemory {
            base_url: mymemory_endpoint.to_string(),
        },
    ];
    translate_via_hedged_specs(
        &specs,
        proxy,
        text,
        source_lang,
        target_lang,
        auto_detect_source,
        BUILTIN_HEDGE_DELAY_MS,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn translate_via_hedged_specs(
    specs: &[FreeEndpointSpec],
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
    hedge_delay_ms: u64,
    use_health_cache: bool,
) -> Result<(String, Option<String>), OcrError> {
    let ordered: Vec<FreeEndpointSpec> = if use_health_cache {
        health_cache()
            .lock()
            .map(|h| h.rank_endpoints(specs))
            .unwrap_or_else(|_| specs.to_vec())
    } else {
        specs.to_vec()
    };

    if ordered.is_empty() {
        return Err(OcrError::Network("没有可用的内置翻译线路".into()));
    }

    let (tx, rx) = mpsc::channel::<(
        usize,
        FreeEndpointKind,
        Result<(String, Option<String>), OcrError>,
        Duration,
    )>();
    let mut aborts: Vec<Arc<RequestAbortHandle>> = Vec::with_capacity(ordered.len());
    let mut errors: Vec<(FreeEndpointKind, String)> = Vec::new();
    let mut completed = 0usize;

    let launch_one = |idx: usize,
                      spec: FreeEndpointSpec,
                      tx: &mpsc::Sender<_>,
                      aborts: &mut Vec<Arc<RequestAbortHandle>>| {
        let abort = Arc::new(RequestAbortHandle::new());
        aborts.push(Arc::clone(&abort));
        let tx_c = tx.clone();
        let proxy_c = proxy.clone();
        let text_c = text.to_string();
        let src_c = source_lang.to_string();
        let dst_c = target_lang.to_string();
        let kind = spec.kind();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let res = execute_free_endpoint(
                &spec,
                &proxy_c,
                &text_c,
                &src_c,
                &dst_c,
                auto_detect_source,
                Some(&abort),
            );
            let _ = tx_c.send((idx, kind, res, t0.elapsed()));
        });
    };

    // Start primary immediately.
    launch_one(0, ordered[0].clone(), &tx, &mut aborts);
    let mut next_to_launch = 1usize;

    while completed < ordered.len() {
        let recv_res = if next_to_launch < ordered.len() {
            rx.recv_timeout(Duration::from_millis(hedge_delay_ms))
        } else {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };

        match recv_res {
            Ok((_idx, kind, Ok(val), elapsed)) => {
                // Cancel all other in-flight losing requests immediately!
                for a in &aborts {
                    a.abort();
                }
                if use_health_cache
                    && let Ok(mut h) = health_cache().lock()
                {
                    h.record_success(kind, elapsed);
                }
                return Ok(val);
            }
            Ok((_idx, kind, Err(err), _elapsed)) => {
                completed += 1;
                if use_health_cache
                    && let Ok(mut h) = health_cache().lock()
                {
                    h.record_failure(kind);
                }
                errors.push((kind, err.to_string()));
                // Fast failover: launch next endpoint immediately without waiting out hedge delay!
                if next_to_launch < ordered.len() {
                    let i = next_to_launch;
                    launch_one(i, ordered[i].clone(), &tx, &mut aborts);
                    next_to_launch += 1;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Hedge timer expired — race the next endpoint in parallel!
                if next_to_launch < ordered.len() {
                    let i = next_to_launch;
                    launch_one(i, ordered[i].clone(), &tx, &mut aborts);
                    next_to_launch += 1;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let summary = errors
        .iter()
        .map(|(k, e)| format!("{k:?}: {e}"))
        .collect::<Vec<_>>()
        .join("；");
    Err(OcrError::Network(format!(
        "内置免费翻译服务当前无法连接（请检查网络/代理设置，或在「设置 → 系统 → AI 翻译」中配置 OpenAI / DeepSeek / 本地 Ollama / 有道 / 百度翻译接口）。详情：{summary}"
    )))
}

fn execute_free_endpoint(
    spec: &FreeEndpointSpec,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
    abort: Option<&RequestAbortHandle>,
) -> Result<(String, Option<String>), OcrError> {
    match spec {
        FreeEndpointSpec::GoogleGtx { base_url } => translate_via_google_gtx(
            base_url,
            proxy,
            text,
            source_lang,
            target_lang,
            auto_detect_source,
            abort,
        ),
        FreeEndpointSpec::BingEdge {
            auth_url,
            translate_url,
        } => translate_via_bing_edge(
            auth_url,
            translate_url,
            proxy,
            text,
            source_lang,
            target_lang,
            auto_detect_source,
            abort,
        ),
        FreeEndpointSpec::MyMemory { base_url } => {
            translate_via_mymemory(base_url, proxy, text, source_lang, target_lang, abort)
                .map(|t| (t, None))
        }
    }
}

// ============================================================================
// 4. Provider Implementations (Google GTX, Edge/Bing, MyMemory, OpenAI, Youdao, Baidu, Custom)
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

fn map_bing_lang(code: &str) -> &'static str {
    match code.trim().to_ascii_lowercase().as_str() {
        "zh-hans" | "zh" | "zh-cn" | "zh-chs" => "zh-Hans",
        "zh-hant" | "zh-tw" | "zh-hk" | "zh-cht" => "zh-Hant",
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

fn translate_via_google_gtx(
    base_url: &str,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
    abort: Option<&RequestAbortHandle>,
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
        winhttp_request_with_abort("GET", &url, &[], &[], proxy, timeouts, abort)?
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
        winhttp_request_with_abort("POST", &url, &headers, form.as_bytes(), proxy, timeouts, abort)?
    };
    parse_google_gtx_response(&resp)
}

pub(crate) fn parse_google_gtx_response(
    resp_json: &str,
) -> Result<(String, Option<String>), OcrError> {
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

#[allow(clippy::too_many_arguments)]
fn translate_via_bing_edge(
    auth_url: &str,
    translate_url: &str,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    auto_detect_source: bool,
    abort: Option<&RequestAbortHandle>,
) -> Result<(String, Option<String>), OcrError> {
    let timeouts = WinHttpTimeouts::fast_builtin();
    let token = fetch_or_get_bing_edge_token(auth_url, proxy, timeouts, abort)?;
    let tl = map_bing_lang(target_lang);
    let url = if auto_detect_source {
        format!("{translate_url}?api-version=3.0&to={}", url_encode(tl))
    } else {
        let sl = map_bing_lang(source_lang);
        format!(
            "{translate_url}?api-version=3.0&from={}&to={}",
            url_encode(sl),
            url_encode(tl)
        )
    };
    let body = format!(r#"[{{"Text":{}}}]"#, json_quote(text));
    let headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Authorization".to_string(), format!("Bearer {token}")),
    ];
    let resp =
        match winhttp_request_with_abort("POST", &url, &headers, body.as_bytes(), proxy, timeouts, abort) {
            Ok(r) => r,
            Err(e) => {
                // Invalidate cached token on 401/403 so next call refreshes cleanly.
                if e.to_string().contains("401") || e.to_string().contains("403") {
                    if let Some(m) = BING_TOKEN_CACHE.get()
                        && let Ok(mut g) = m.lock()
                    {
                        *g = None;
                    }
                }
                return Err(e);
            }
        };
    parse_bing_edge_response(&resp)
}

fn fetch_or_get_bing_edge_token(
    auth_url: &str,
    proxy: &ProxyConfig,
    timeouts: WinHttpTimeouts,
    abort: Option<&RequestAbortHandle>,
) -> Result<String, OcrError> {
    let cache = BING_TOKEN_CACHE.get_or_init(|| Mutex::new(None));
    if auth_url == BUILTIN_BING_AUTH_ENDPOINT
        && let Ok(guard) = cache.lock()
        && let Some((tok, ts)) = guard.as_ref()
        && ts.elapsed() < Duration::from_secs(7 * 60)
    {
        return Ok(tok.clone());
    }

    let tok = winhttp_request_with_abort("GET", auth_url, &[], &[], proxy, timeouts, abort)?;
    let trimmed = tok.trim().to_string();
    if trimmed.is_empty() {
        return Err(OcrError::Network("Edge 翻译令牌响应为空".into()));
    }
    if auth_url == BUILTIN_BING_AUTH_ENDPOINT
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some((trimmed.clone(), Instant::now()));
    }
    Ok(trimmed)
}

pub(crate) fn parse_bing_edge_response(
    resp_json: &str,
) -> Result<(String, Option<String>), OcrError> {
    let val = parse_json_value(resp_json)
        .map_err(|e| OcrError::Network(format!("Edge/Bing 翻译响应 JSON 解析失败：{e}")))?;
    let first = val
        .as_array()
        .and_then(|arr| arr.first())
        .ok_or_else(|| OcrError::Network("Edge/Bing 翻译响应缺少结果数组".into()))?;
    let translated = first
        .get("translations")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|t| t.get_str("text"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OcrError::Network("Edge/Bing 翻译响应缺少 translations[0].text".into()))?;
    let detected = first
        .get("detectedLanguage")
        .and_then(|d| d.get_str("language"))
        .filter(|s| !s.trim().is_empty())
        .map(normalize_google_detected_lang);
    Ok((translated.to_string(), detected))
}

fn translate_via_mymemory(
    base_url: &str,
    proxy: &ProxyConfig,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    abort: Option<&RequestAbortHandle>,
) -> Result<String, OcrError> {
    let src = map_mymemory_lang(source_lang, text);
    let dst = map_google_lang(target_lang);
    let langpair = format!("{src}|{dst}");
    let timeouts = WinHttpTimeouts::fast_builtin();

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
        let resp = winhttp_request_with_abort("GET", &url, &[], &[], proxy, timeouts, abort)?;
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

fn openai_chat_url(endpoint: &str) -> Result<String, OcrError> {
    if endpoint.trim().is_empty() {
        return Err(OcrError::ProviderNotConfigured(
            "OpenAI 兼容接口地址（Endpoint）为空，请在设置中填写。".into(),
        ));
    }
    Ok(if endpoint.contains("/chat/completions") {
        endpoint.trim().to_string()
    } else {
        format!("{}/v1/chat/completions", endpoint.trim().trim_end_matches('/'))
    })
}

fn openai_headers(api_key: &str) -> Vec<(String, String)> {
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !api_key.trim().is_empty() {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {}", api_key.trim()),
        ));
    }
    headers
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
    let url = openai_chat_url(endpoint)?;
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
    let headers = openai_headers(api_key);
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

#[allow(clippy::too_many_arguments)]
fn translate_batch_via_openai_json(
    endpoint: &str,
    api_key: &str,
    model: &str,
    blocks: &[&str],
    source_lang: &str,
    target_lang: &str,
    proxy: &ProxyConfig,
) -> Result<Vec<String>, OcrError> {
    let url = openai_chat_url(endpoint)?;
    let target_name = language_display_name(target_lang);
    let source_name = language_display_name(source_lang);
    let n = blocks.len();
    let sys_prompt = format!(
        "You are a precise translator. Translate each string in the input JSON array from {source_name} to {target_name}. Return ONLY a valid JSON array of strings with the EXACT same length ({n}). Do not merge, split, omit, or add commentary."
    );
    let mut arr_json = String::from("[");
    for (i, blk) in blocks.iter().enumerate() {
        if i > 0 {
            arr_json.push(',');
        }
        arr_json.push_str(&json_quote(blk));
    }
    arr_json.push(']');

    let body = format!(
        r#"{{"model":{},"temperature":0.1,"messages":[{{"role":"system","content":{}}},{{"role":"user","content":{}}}]}}"#,
        json_quote(if model.trim().is_empty() { "gpt-4o-mini" } else { model }),
        json_quote(&sys_prompt),
        json_quote(&arr_json)
    );
    let headers = openai_headers(api_key);
    let resp = winhttp_request(
        "POST",
        &url,
        &headers,
        body.as_bytes(),
        proxy,
        WinHttpTimeouts::standard(),
    )?;
    let content = extract_openai_message_content(&resp)?;
    parse_llm_json_string_array(&content, n)
}

fn parse_llm_json_string_array(content: &str, expected_len: usize) -> Result<Vec<String>, OcrError> {
    let trimmed = content.trim();
    // Strip optional ```json ... ``` markdown fence.
    let unwrapped = if let Some(s) = trimmed.find('[')
        && let Some(e) = trimmed.rfind(']')
        && e > s
    {
        &trimmed[s..=e]
    } else {
        trimmed
    };
    let val = parse_json_value(unwrapped)
        .map_err(|e| OcrError::Network(format!("Batch LLM JSON array parse failed: {e}")))?;
    let arr = val
        .as_array()
        .ok_or_else(|| OcrError::Network("Batch LLM output is not a JSON array".into()))?;
    if arr.len() != expected_len {
        return Err(OcrError::Network(format!(
            "Batch LLM array length mismatch: expected {expected_len}, got {}",
            arr.len()
        )));
    }
    let mut out = Vec::with_capacity(expected_len);
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| OcrError::Network("Batch LLM array element is not a string".into()))?;
        out.push(s.trim().to_string());
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn translate_via_openai_streaming<F: FnMut(&str)>(
    endpoint: &str,
    api_key: &str,
    model: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    proxy: &ProxyConfig,
    on_chunk: &mut F,
) -> Result<String, OcrError> {
    let url = openai_chat_url(endpoint)?;
    let target_name = language_display_name(target_lang);
    let source_name = language_display_name(source_lang);
    let sys_prompt = format!(
        "You are a precise translator. Translate the user text from {source_name} to {target_name}. Preserve line breaks and output ONLY the translated text with no explanations."
    );
    let body = format!(
        r#"{{"model":{},"temperature":0.1,"stream":true,"messages":[{{"role":"system","content":{}}},{{"role":"user","content":{}}}]}}"#,
        json_quote(if model.trim().is_empty() { "gpt-4o-mini" } else { model }),
        json_quote(&sys_prompt),
        json_quote(text)
    );
    let mut headers = openai_headers(api_key);
    headers.push(("Accept".to_string(), "text/event-stream".to_string()));

    let mut accumulated = String::new();
    let mut line_buf = String::new();
    let mut saw_sse_data = false;
    let mut raw_fallback = String::new();

    winhttp_request_streaming(
        "POST",
        &url,
        &headers,
        body.as_bytes(),
        proxy,
        WinHttpTimeouts::standard(),
        None,
        |chunk_bytes| {
            let chunk_str = String::from_utf8_lossy(chunk_bytes);
            if !saw_sse_data {
                raw_fallback.push_str(&chunk_str);
            }
            line_buf.push_str(&chunk_str);
            while let Some(nl) = line_buf.find('\n') {
                let line = line_buf[..nl].trim().to_string();
                line_buf.drain(..=nl);
                if let Some(payload) = line.strip_prefix("data:") {
                    saw_sse_data = true;
                    let payload = payload.trim();
                    if payload.is_empty() || payload == "[DONE]" {
                        continue;
                    }
                    if let Ok(val) = parse_json_value(payload)
                        && let Some(delta) = extract_sse_delta_text(&val)
                        && !delta.is_empty()
                    {
                        accumulated.push_str(&delta);
                        on_chunk(&delta);
                    }
                }
            }
        },
    )?;

    // Flush any trailing unterminated SSE line.
    let tail = line_buf.trim();
    if let Some(payload) = tail.strip_prefix("data:") {
        saw_sse_data = true;
        let payload = payload.trim();
        if !payload.is_empty()
            && payload != "[DONE]"
            && let Ok(val) = parse_json_value(payload)
            && let Some(delta) = extract_sse_delta_text(&val)
            && !delta.is_empty()
        {
            accumulated.push_str(&delta);
            on_chunk(&delta);
        }
    }

    if !saw_sse_data && !raw_fallback.trim().is_empty() {
        // Server ignored `"stream": true` and returned a single JSON chat completion body.
        let content = extract_openai_message_content(&raw_fallback)?;
        if !content.is_empty() {
            on_chunk(&content);
        }
        return Ok(content);
    }

    Ok(accumulated.trim().to_string())
}

fn extract_sse_delta_text(val: &JsonVal) -> Option<String> {
    let c0 = val.get("choices")?.as_array()?.first()?;
    if let Some(delta_text) = c0.get("delta").and_then(|d| d.get_str("content")) {
        return Some(delta_text.to_string());
    }
    if let Some(msg_text) = c0.get("message").and_then(|m| m.get_str("content")) {
        return Some(msg_text.to_string());
    }
    None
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
// 5. Pooled Native Windows WinHTTP Client (HTTP/2 + Keep-Alive + Idle Reaper Release)
// ============================================================================

#[derive(Clone, Copy)]
struct WinHttpTimeouts {
    resolve_ms: i32,
    connect_ms: i32,
    send_ms: i32,
    receive_ms: i32,
}

impl WinHttpTimeouts {
    /// Tight built-in free-endpoint timeouts (never hangs 10–26 seconds!).
    fn fast_builtin() -> Self {
        Self {
            resolve_ms: 2_000,
            connect_ms: 2_500,
            send_ms: 4_000,
            receive_ms: 5_000,
        }
    }

    fn standard() -> Self {
        Self {
            resolve_ms: 5_000,
            connect_ms: 6_000,
            send_ms: 12_000,
            receive_ms: 25_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ProxyKey {
    System,
    None,
    Named(String),
}

impl ProxyKey {
    fn from_config(proxy: &ProxyConfig) -> Self {
        match proxy {
            ProxyConfig::None => Self::None,
            ProxyConfig::Http { host, port } | ProxyConfig::Socks5 { host, port }
                if !host.trim().is_empty() && *port > 0 =>
            {
                Self::Named(format!("{}:{}", host.trim(), port))
            }
            _ => Self::System,
        }
    }
}

struct WinHttpSessionHandle(*mut c_void);
// SAFETY: Microsoft explicitly documents WinHTTP session HINTERNET handles as thread-safe
// for concurrent `WinHttpConnect` / request operations.
unsafe impl Send for WinHttpSessionHandle {}
unsafe impl Sync for WinHttpSessionHandle {}

impl Drop for WinHttpSessionHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid WinHTTP session handle opened by `WinHttpOpen`.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct WinHttpConnHandle {
    _session: Arc<WinHttpSessionHandle>,
    handle: *mut c_void,
}
// SAFETY: Microsoft explicitly documents WinHTTP connection HINTERNET handles as thread-safe
// for concurrent `WinHttpOpenRequest` calls; `_session` keeps the parent session alive.
unsafe impl Send for WinHttpConnHandle {}
unsafe impl Sync for WinHttpConnHandle {}

impl Drop for WinHttpConnHandle {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: Valid WinHTTP connect handle opened by `WinHttpConnect`.
            unsafe {
                let _ = WinHttpCloseHandle(self.handle);
            }
        }
    }
}

struct SessionPoolEntry {
    session: Arc<WinHttpSessionHandle>,
    conns: HashMap<(String, u16), Arc<WinHttpConnHandle>>,
}

struct WinHttpSessionPool {
    entries: HashMap<ProxyKey, SessionPoolEntry>,
}

impl WinHttpSessionPool {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn acquire_connection(
        &mut self,
        proxy: &ProxyConfig,
        host_lower: &str,
        host_w: &[u16],
        port: u16,
    ) -> Result<Arc<WinHttpConnHandle>, OcrError> {
        let key = ProxyKey::from_config(proxy);
        if self.entries.len() >= 4 && !self.entries.contains_key(&key) {
            self.entries.clear();
        }
        let entry = match self.entries.get_mut(&key) {
            Some(e) => e,
            None => {
                let session = open_pooled_winhttp_session(proxy)?;
                self.entries.insert(
                    key.clone(),
                    SessionPoolEntry {
                        session: Arc::new(session),
                        conns: HashMap::new(),
                    },
                );
                self.entries.get_mut(&key).unwrap()
            }
        };

        let conn_key = (host_lower.to_string(), port);
        if let Some(existing) = entry.conns.get(&conn_key) {
            return Ok(Arc::clone(existing));
        }

        if entry.conns.len() >= 24 {
            entry.conns.clear();
        }

        // SAFETY: `entry.session.0` is a valid WinHTTP session handle; `host_w` is NUL-terminated.
        let raw_conn = unsafe { WinHttpConnect(entry.session.0, PCWSTR(host_w.as_ptr()), port, 0) };
        if raw_conn.is_null() {
            return Err(OcrError::Network(format!(
                "WinHttpConnect failed for {host_lower}:{port}"
            )));
        }
        let conn = Arc::new(WinHttpConnHandle {
            _session: Arc::clone(&entry.session),
            handle: raw_conn,
        });
        entry.conns.insert(conn_key, Arc::clone(&conn));
        Ok(conn)
    }
}

static WINHTTP_POOL: OnceLock<Mutex<Option<WinHttpSessionPool>>> = OnceLock::new();

fn open_pooled_winhttp_session(proxy: &ProxyConfig) -> Result<WinHttpSessionHandle, OcrError> {
    let agent: Vec<u16> = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) SwiftPin/0.2\0"
        .encode_utf16()
        .collect();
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

    // SAFETY: Standard WinHTTP session initialization + HTTP/2 & gzip option enablement.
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
        // Enable HTTP/2 multiplexing + keep-alive & automatic gzip/deflate decompression.
        let http2_flags = WINHTTP_PROTOCOL_FLAG_HTTP2.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(session as *const c_void),
            WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
            Some(&http2_flags),
        );
        let decomp_flags =
            (WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE).to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(session as *const c_void),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&decomp_flags),
        );
        Ok(WinHttpSessionHandle(session))
    }
}

/// Releases all pooled WinHTTP session & keep-alive connection handles (and cached free-endpoint
/// auth tokens) for zero idle RAM.
///
/// Safe to call during `MemoryReaper` idle cleanup even before any network request has ever been
/// issued: if the pool was never initialized, this returns immediately WITHOUT touching
/// `winhttp.dll` (preserving delay-load zero-DLL residency at idle!).
pub fn release_http_pool() {
    if let Some(pool_lock) = WINHTTP_POOL.get()
        && let Ok(mut guard) = pool_lock.lock()
    {
        *guard = None;
    }
    if let Some(tok_lock) = BING_TOKEN_CACHE.get()
        && let Ok(mut guard) = tok_lock.lock()
    {
        *guard = None;
    }
}

/// Thread-safe, single-close cancellation handle for an in-flight WinHTTP request.
struct RequestAbortHandle {
    aborted: AtomicBool,
    req_handle: AtomicUsize,
}

impl RequestAbortHandle {
    fn new() -> Self {
        Self {
            aborted: AtomicBool::new(false),
            req_handle: AtomicUsize::new(0),
        }
    }

    fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    fn attach(&self, handle: *mut c_void) -> bool {
        self.req_handle.store(handle as usize, Ordering::Release);
        if self.aborted.load(Ordering::Acquire) {
            self.close_once();
            return false;
        }
        true
    }

    fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
        self.close_once();
    }

    fn close_once(&self) {
        let ptr = self.req_handle.swap(0, Ordering::AcqRel);
        if ptr != 0 {
            // SAFETY: Atomic `swap(0)` guarantees `WinHttpCloseHandle` is called at most once.
            unsafe {
                let _ = WinHttpCloseHandle(ptr as *mut c_void);
            }
        }
    }
}

struct ScopedWinHttpRequest<'a> {
    owned_or_shared: RequestOwner<'a>,
}

enum RequestOwner<'a> {
    Shared(&'a RequestAbortHandle),
    Local(*mut c_void),
}

impl<'a> ScopedWinHttpRequest<'a> {
    fn handle(&self) -> *mut c_void {
        match &self.owned_or_shared {
            RequestOwner::Shared(a) => a.req_handle.load(Ordering::Acquire) as *mut c_void,
            RequestOwner::Local(p) => *p,
        }
    }
}

impl Drop for ScopedWinHttpRequest<'_> {
    fn drop(&mut self) {
        match &mut self.owned_or_shared {
            RequestOwner::Shared(a) => a.close_once(),
            RequestOwner::Local(p) => {
                if !p.is_null() {
                    // SAFETY: Valid unshared WinHTTP request handle.
                    unsafe {
                        let _ = WinHttpCloseHandle(*p);
                    }
                    *p = std::ptr::null_mut();
                }
            }
        }
    }
}

/// Sends an HTTP/HTTPS POST request using pooled Windows native WinHTTP and returns the UTF-8 body.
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
    winhttp_request_with_abort(method, url, headers, body, proxy, timeouts, None)
}

fn winhttp_request_with_abort(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    proxy: &ProxyConfig,
    timeouts: WinHttpTimeouts,
    abort: Option<&RequestAbortHandle>,
) -> Result<String, OcrError> {
    let mut resp_bytes = Vec::new();
    winhttp_request_streaming(
        method,
        url,
        headers,
        body,
        proxy,
        timeouts,
        abort,
        |chunk| resp_bytes.extend_from_slice(chunk),
    )?;
    Ok(String::from_utf8_lossy(&resp_bytes).into_owned())
}

#[allow(clippy::too_many_arguments)]
fn winhttp_request_streaming<F: FnMut(&[u8])>(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    proxy: &ProxyConfig,
    timeouts: WinHttpTimeouts,
    abort: Option<&RequestAbortHandle>,
    mut on_bytes: F,
) -> Result<(), OcrError> {
    if abort.is_some_and(RequestAbortHandle::is_aborted) {
        return Err(OcrError::Network("Request cancelled".into()));
    }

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
    let host_lower = String::from_utf16_lossy(&host_buf[..host_len]).to_ascii_lowercase();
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
    let verb: Vec<u16> = format!("{method}\0").encode_utf16().collect();

    // Acquire pooled session + keep-alive connection handle.
    let conn = {
        let pool_lock = WINHTTP_POOL.get_or_init(|| Mutex::new(None));
        let mut guard = pool_lock
            .lock()
            .map_err(|_| OcrError::Network("WinHTTP pool mutex poisoned".into()))?;
        let pool = guard.get_or_insert_with(WinHttpSessionPool::new);
        pool.acquire_connection(proxy, &host_lower, &host_w, port)?
    };

    if abort.is_some_and(RequestAbortHandle::is_aborted) {
        return Err(OcrError::Network("Request cancelled".into()));
    }

    // SAFETY: Standard WinHTTP request lifecycle over pooled `conn` with RAII/atomic cleanup.
    unsafe {
        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let raw_req = WinHttpOpenRequest(
            conn.handle,
            PCWSTR(verb.as_ptr()),
            PCWSTR(full_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if raw_req.is_null() {
            return Err(OcrError::Network("WinHttpOpenRequest failed".into()));
        }

        let req = match abort {
            Some(a) => {
                if !a.attach(raw_req) {
                    return Err(OcrError::Network("Request cancelled".into()));
                }
                ScopedWinHttpRequest {
                    owned_or_shared: RequestOwner::Shared(a),
                }
            }
            None => ScopedWinHttpRequest {
                owned_or_shared: RequestOwner::Local(raw_req),
            },
        };

        let hreq = req.handle();
        if hreq.is_null() {
            return Err(OcrError::Network("Request cancelled".into()));
        }

        let _ = WinHttpSetTimeouts(
            hreq,
            timeouts.resolve_ms,
            timeouts.connect_ms,
            timeouts.send_ms,
            timeouts.receive_ms,
        );

        for (k, v) in headers {
            let line: Vec<u16> = format!("{k}: {v}\r\n").encode_utf16().collect();
            WinHttpAddRequestHeaders(
                hreq,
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
        WinHttpSendRequest(hreq, None, opt_ptr, body_len, body_len, 0)
            .map_err(|e| OcrError::Network(format!("WinHttpSendRequest failed: {e}")))?;

        WinHttpReceiveResponse(hreq, std::ptr::null_mut())
            .map_err(|e| OcrError::Network(format!("WinHttpReceiveResponse failed: {e}")))?;

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            hreq,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        );

        if status_code >= 400 {
            let mut err_bytes = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(hreq, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let to_read = avail.min(chunk.len() as u32);
                let mut read: u32 = 0;
                if WinHttpReadData(hreq, chunk.as_mut_ptr() as *mut c_void, to_read, &mut read)
                    .is_err()
                    || read == 0
                {
                    break;
                }
                err_bytes.extend_from_slice(&chunk[..read as usize]);
                if err_bytes.len() >= 1024 {
                    break;
                }
            }
            let body_str = String::from_utf8_lossy(&err_bytes);
            return Err(OcrError::Network(format!(
                "HTTP {status_code}: {}",
                body_str.chars().take(240).collect::<String>()
            )));
        }

        let mut chunk = vec![0u8; 8192];
        loop {
            if abort.is_some_and(RequestAbortHandle::is_aborted) {
                return Err(OcrError::Network("Request cancelled".into()));
            }
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(hreq, &mut avail)
                .map_err(|e| OcrError::Network(format!("WinHttpQueryDataAvailable failed: {e}")))?;
            if avail == 0 {
                break;
            }
            if (avail as usize) > chunk.len() && avail <= 262_144 {
                chunk.resize(avail as usize, 0);
            }
            let to_read = avail.min(chunk.len() as u32);
            let mut read: u32 = 0;
            WinHttpReadData(
                hreq,
                chunk.as_mut_ptr() as *mut c_void,
                to_read,
                &mut read,
            )
            .map_err(|e| OcrError::Network(format!("WinHttpReadData failed: {e}")))?;
            if read == 0 {
                break;
            }
            on_bytes(&chunk[..read as usize]);
        }

        Ok(())
    }
}

// ============================================================================
// 6. High-Fidelity Image-to-Image In-Place Translated Overlay Renderer
// ============================================================================

/// Computes true WCAG 2.1 relative luminance in `[0.0, 1.0]` for an sRGB `[R, G, B]` triple.
pub fn wcag_relative_luminance(rgb: [u8; 3]) -> f32 {
    fn lin(c: u8) -> f32 {
        let s = c as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

/// Computes the WCAG 2.1 luminance contrast ratio in `[1.0, 21.0]` between two sRGB colors.
pub fn wcag_contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f32 {
    let l1 = wcag_relative_luminance(a);
    let l2 = wcag_relative_luminance(b);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Selects a razor-sharp legible ink color guaranteed to achieve WCAG 2.1 contrast `>= 4.5:1`
/// against `bg`, preserving `orig_ink` whenever it already meets WCAG AA (`>= 4.5:1`)!
pub fn select_wcag_ink_color(bg: [u8; 3], orig_ink: Option<[u8; 3]>) -> [u8; 3] {
    if let Some(ink) = orig_ink
        && wcag_contrast_ratio(ink, bg) >= 4.5
    {
        return ink;
    }

    // Refined near-black vs near-white (comfortable typography on most backgrounds).
    const SOFT_DARK: [u8; 3] = [20, 22, 26];
    const SOFT_LIGHT: [u8; 3] = [247, 248, 250];
    let c_dark = wcag_contrast_ratio(SOFT_DARK, bg);
    let c_light = wcag_contrast_ratio(SOFT_LIGHT, bg);
    let best_soft = if c_dark >= c_light {
        (SOFT_DARK, c_dark)
    } else {
        (SOFT_LIGHT, c_light)
    };
    if best_soft.1 >= 4.5 {
        return best_soft.0;
    }

    // On narrow neutral mid-tones (L ≈ 0.16..0.21), use pure crisp ink to guarantee >= 4.5:1.
    const PURE_DARK: [u8; 3] = [4, 5, 7];
    const PURE_LIGHT: [u8; 3] = [255, 255, 255];
    if wcag_contrast_ratio(PURE_DARK, bg) >= wcag_contrast_ratio(PURE_LIGHT, bg) {
        PURE_DARK
    } else {
        PURE_LIGHT
    }
}

#[derive(Debug, Clone, Copy)]
struct BorderColorStats {
    median_rgb: [u8; 3],
    sigma: f32,
}

fn analyze_border_collar(
    frame: &RgbaFrame,
    x1: u32,
    y1: u32,
    x2: u32,
    y2: u32,
) -> BorderColorStats {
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

    // Sample a 3px outer perimeter collar around the box for robust median & variance estimation.
    for ring in 1..=3u32 {
        let top_y = y1.saturating_sub(ring);
        let bot_y = (y2 + ring - 1).min(frame.height - 1);
        for x in x1..x2 {
            push_px(x, top_y);
            push_px(x, bot_y);
        }
        let left_x = x1.saturating_sub(ring);
        let right_x = (x2 + ring - 1).min(frame.width - 1);
        for y in y1..y2 {
            push_px(left_x, y);
            push_px(right_x, y);
        }
    }

    if rs.is_empty() {
        return BorderColorStats {
            median_rgb: [255, 255, 255],
            sigma: 0.0,
        };
    }

    let n = rs.len() as f32;
    let mean_r = rs.iter().map(|&v| v as f32).sum::<f32>() / n;
    let mean_g = gs.iter().map(|&v| v as f32).sum::<f32>() / n;
    let mean_b = bs.iter().map(|&v| v as f32).sum::<f32>() / n;

    let var_r = rs.iter().map(|&v| (v as f32 - mean_r).powi(2)).sum::<f32>() / n;
    let var_g = gs.iter().map(|&v| (v as f32 - mean_g).powi(2)).sum::<f32>() / n;
    let var_b = bs.iter().map(|&v| (v as f32 - mean_b).powi(2)).sum::<f32>() / n;
    let sigma = (var_r + var_g + var_b).sqrt();

    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;

    BorderColorStats {
        median_rgb: [rs[mid], gs[mid], bs[mid]],
        sigma,
    }
}

/// Estimates the original text foreground ink color from interior pixels most contrasting with `bg`.
fn estimate_original_ink_color(
    frame: &RgbaFrame,
    x1: u32,
    y1: u32,
    x2: u32,
    y2: u32,
    bg: [u8; 3],
) -> Option<[u8; 3]> {
    let rw = x2.saturating_sub(x1);
    let rh = y2.saturating_sub(y1);
    if rw < 4 || rh < 4 {
        return None;
    }
    let step_x = (rw / 48).max(1);
    let step_y = (rh / 32).max(1);

    let mut samples: Vec<(u32, [u8; 3])> = Vec::new();
    let mut y = y1;
    while y < y2 {
        let mut x = x1;
        while x < x2 {
            if let Some(c) = frame.pixel_at(x, y) {
                let dist = (c.r as i32 - bg[0] as i32).unsigned_abs()
                    + (c.g as i32 - bg[1] as i32).unsigned_abs()
                    + (c.b as i32 - bg[2] as i32).unsigned_abs();
                if dist >= 60 {
                    samples.push((dist, [c.r, c.g, c.b]));
                }
            }
            x += step_x;
        }
        y += step_y;
    }

    if samples.len() < 4 {
        return None;
    }
    samples.sort_by(|a, b| b.0.cmp(&a.0));
    let take = (samples.len() / 3).clamp(3, 64).min(samples.len());
    let mut rs: Vec<u8> = samples[..take].iter().map(|s| s.1[0]).collect();
    let mut gs: Vec<u8> = samples[..take].iter().map(|s| s.1[1]).collect();
    let mut bs: Vec<u8> = samples[..take].iter().map(|s| s.1[2]).collect();
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = take / 2;
    Some([rs[mid], gs[mid], bs[mid]])
}

/// Renders translated text regions cleanly back onto a copy of `frame` (Image-to-Image in-place
/// replacement):
/// 1. Classifies per-block border pixel variance (`sigma`):
///    - Solid/clean UI (`sigma < 14`): ultra-fast robust median fill with 2 px feathered border.
///    - Gradient / soft texture (`14 <= sigma < 42`): Coons-Patch bilinear boundary interpolation
///      + harmonic Laplace diffusion seamlessly reconstructing gradients with zero rectangle seam.
///    - High-frequency photo (`sigma >= 42`): Coons-Patch smooth inpaint + adaptive rounded frosted
///      contrast pill.
/// 2. Computes true **WCAG 2.1 luminance contrast (`>= 4.5:1`)** preserving original ink polarity
///    whenever accessible, guaranteeing razor-sharp legibility on every background.
/// 3. Binary-searches optimal font size (`O(log N)`) with language-appropriate typography and crisp
///    2× supersampled anti-aliased word wrapping (zero overflow or clipping!).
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
        let src_row =
            &frame.data[y * frame.stride as usize..y * frame.stride as usize + (w as usize) * 4];
        let dst_row = &mut pixels[y * out_stride as usize..(y + 1) * out_stride as usize];
        dst_row.copy_from_slice(src_row);
    }

    let font_face = select_font_for_lang(&translation.effective_target_lang);
    let is_rtl = translation
        .effective_target_lang
        .trim()
        .eq_ignore_ascii_case("ar");

    for (reg_idx, region) in translation.regions.iter().enumerate() {
        let text = region.translated_text.trim();
        if text.is_empty() {
            continue;
        }
        let mut rx = (region.bounds.x.floor() as i32 - 3).clamp(0, w as i32 - 1) as u32;
        let ry = (region.bounds.y.floor() as i32 - 2).clamp(0, h as i32 - 1) as u32;
        let mut rx2 =
            (region.bounds.right().ceil() as i32 + 3).clamp((rx + 1) as i32, w as i32) as u32;
        let ry2 =
            (region.bounds.bottom().ceil() as i32 + 2).clamp((ry + 1) as i32, h as i32) as u32;
        if rx2.saturating_sub(rx) < 4 || ry2.saturating_sub(ry) < 4 {
            continue;
        }

        // 1. Analyze border median, texture variance, and original text ink color.
        let stats = analyze_border_collar(frame, rx, ry, rx2, ry2);
        let bg = stats.median_rgb;
        let orig_ink = estimate_original_ink_color(frame, rx, ry, rx2, ry2, bg);
        let fg = select_wcag_ink_color(bg, orig_ink);

        // 2. Allow a modest non-overlapping horizontal expansion (up to +10%, max 12px) on flat UI
        //    backgrounds when translated text expands beyond source length (e.g. zh -> en).
        if stats.sigma < 14.0 && text.chars().count() > region.source_text.chars().count() + 4 {
            let expand = ((rx2 - rx) / 10).min(12);
            if expand > 0 {
                let cand_x1 = rx.saturating_sub(expand / 2);
                let cand_x2 = (rx2 + expand).min(w);
                let cand_rect = RectF::new(
                    cand_x1 as f32,
                    ry as f32,
                    (cand_x2 - cand_x1) as f32,
                    (ry2 - ry) as f32,
                );
                let collides = translation.regions.iter().enumerate().any(|(oi, other)| {
                    oi != reg_idx && rects_overlap(cand_rect, other.bounds)
                });
                if !collides {
                    rx = cand_x1;
                    rx2 = cand_x2;
                }
            }
        }

        let rw = rx2.saturating_sub(rx);
        let rh = ry2.saturating_sub(ry);

        // 3. Variance-guided background erasure (solid feather vs Coons-Laplace inpaint vs pill).
        if stats.sigma < 14.0 {
            erase_solid_feathered(&mut pixels, w, rx, ry, rx2, ry2, bg);
        } else if stats.sigma < 42.0 {
            erase_coons_laplace_inpaint(&mut pixels, w, h, rx, ry, rx2, ry2);
        } else {
            erase_coons_laplace_inpaint(&mut pixels, w, h, rx, ry, rx2, ry2);
            apply_frosted_backdrop_pill(&mut pixels, w, rx, ry, rx2, ry2, bg, fg);
        }

        // 4. Render binary-search auto-fitted crisp typography over the reconstructed background.
        let use_halo = stats.sigma >= 20.0;
        draw_fitted_text_into_rgba(
            &mut pixels,
            w,
            h,
            rx,
            ry,
            rw,
            rh,
            text,
            font_face,
            is_rtl,
            fg,
            use_halo,
        );
    }

    RgbaFrame::from_vec(w, h, out_stride, pixels).unwrap_or_else(|| frame.clone())
}

fn rects_overlap(a: RectF, b: RectF) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

fn select_font_for_lang(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "zh-hant" => "Microsoft JhengHei UI",
        "ja" => "Yu Gothic UI",
        "ko" => "Malgun Gothic",
        "en" | "de" | "fr" | "es" | "pt" | "it" | "ru" | "tr" | "vi" | "id" | "ms" | "ar" => {
            "Segoe UI"
        }
        _ => "Microsoft YaHei UI",
    }
}

/// Fast `< 0.1 ms` flat-background patch with 2-pixel smooth alpha feathering at the perimeter.
fn erase_solid_feathered(
    pixels: &mut [u8],
    w: u32,
    rx: u32,
    ry: u32,
    rx2: u32,
    ry2: u32,
    bg: [u8; 3],
) {
    for py in ry..ry2 {
        let dy = (py - ry).min((ry2 - 1) - py);
        for px in rx..rx2 {
            let dx = (px - rx).min((rx2 - 1) - px);
            let dist = dx.min(dy);
            let idx = ((py * w + px) * 4) as usize;
            let alpha_num: u16 = match dist {
                0 => 102, // 40% blend on outer pixel
                1 => 204, // 80% blend on 2nd ring
                _ => 255, // 100% solid interior
            };
            if alpha_num == 255 {
                pixels[idx] = bg[0];
                pixels[idx + 1] = bg[1];
                pixels[idx + 2] = bg[2];
                pixels[idx + 3] = 255;
            } else {
                let inv = 255 - alpha_num;
                pixels[idx] = ((pixels[idx] as u16 * inv + bg[0] as u16 * alpha_num + 127) / 255) as u8;
                pixels[idx + 1] =
                    ((pixels[idx + 1] as u16 * inv + bg[1] as u16 * alpha_num + 127) / 255) as u8;
                pixels[idx + 2] =
                    ((pixels[idx + 2] as u16 * inv + bg[2] as u16 * alpha_num + 127) / 255) as u8;
                pixels[idx + 3] = 255;
            }
        }
    }
}

/// Smooth Coons-Patch bilinear boundary reconstruction + 16-iteration harmonic Laplace relaxation
/// inside `[rx..rx2, ry..ry2]`, seamlessly reconstructing gradients and soft photo backdrops.
fn erase_coons_laplace_inpaint(
    pixels: &mut [u8],
    w: u32,
    h: u32,
    rx: u32,
    ry: u32,
    rx2: u32,
    ry2: u32,
) {
    let rw = (rx2 - rx) as usize;
    let rh = (ry2 - ry) as usize;
    if rw == 0 || rh == 0 {
        return;
    }

    let sample = |x: u32, y: u32| -> [f32; 3] {
        let cx = x.min(w - 1);
        let cy = y.min(h - 1);
        let idx = ((cy * w + cx) * 4) as usize;
        [
            pixels[idx] as f32,
            pixels[idx + 1] as f32,
            pixels[idx + 2] as f32,
        ]
    };

    let top_y = ry.saturating_sub(1);
    let bot_y = ry2.min(h - 1);
    let left_x = rx.saturating_sub(1);
    let right_x = rx2.min(w - 1);

    let top: Vec<[f32; 3]> = (0..rw).map(|x| sample(rx + x as u32, top_y)).collect();
    let bot: Vec<[f32; 3]> = (0..rw).map(|x| sample(rx + x as u32, bot_y)).collect();
    let left: Vec<[f32; 3]> = (0..rh).map(|y| sample(left_x, ry + y as u32)).collect();
    let right: Vec<[f32; 3]> = (0..rh).map(|y| sample(right_x, ry + y as u32)).collect();

    let tl = sample(left_x, top_y);
    let tr = sample(right_x, top_y);
    let bl = sample(left_x, bot_y);
    let br = sample(right_x, bot_y);

    // 1. Initialize with Coons-Patch (exact for any linear or bilinear 2D gradient!).
    let mut grid = vec![[0.0f32; 3]; rw * rh];
    let denom_x = (rw.saturating_sub(1)).max(1) as f32;
    let denom_y = (rh.saturating_sub(1)).max(1) as f32;
    for y in 0..rh {
        let v = (y as f32 + 0.5) / (denom_y + 1.0);
        let iv = 1.0 - v;
        for x in 0..rw {
            let u = (x as f32 + 0.5) / (denom_x + 1.0);
            let iu = 1.0 - u;
            let mut rgb = [0.0f32; 3];
            for c in 0..3 {
                let val = iu * left[y][c] + u * right[y][c] + iv * top[x][c] + v * bot[x][c]
                    - (iu * iv * tl[c] + u * iv * tr[c] + iu * v * bl[c] + u * v * br[c]);
                rgb[c] = val.clamp(0.0, 255.0);
            }
            grid[y * rw + x] = rgb;
        }
    }

    // 2. Bounded Gauss-Seidel Laplace smoothing (16 iterations) to remove any boundary noise spikes.
    let iters = if rw * rh <= 80_000 { 16 } else { 8 };
    for _ in 0..iters {
        for y in 0..rh {
            for x in 0..rw {
                let n_up = if y == 0 { top[x] } else { grid[(y - 1) * rw + x] };
                let n_dn = if y + 1 == rh {
                    bot[x]
                } else {
                    grid[(y + 1) * rw + x]
                };
                let n_lt = if x == 0 { left[y] } else { grid[y * rw + (x - 1)] };
                let n_rt = if x + 1 == rw {
                    right[y]
                } else {
                    grid[y * rw + (x + 1)]
                };
                let cell = &mut grid[y * rw + x];
                for c in 0..3 {
                    let avg = 0.25 * (n_up[c] + n_dn[c] + n_lt[c] + n_rt[c]);
                    cell[c] = cell[c] * 0.2 + avg * 0.8;
                }
            }
        }
    }

    for y in 0..rh {
        let py = ry + y as u32;
        for x in 0..rw {
            let px = rx + x as u32;
            let idx = ((py * w + px) * 4) as usize;
            let rgb = grid[y * rw + x];
            pixels[idx] = rgb[0].round().clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = rgb[1].round().clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = rgb[2].round().clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = 255;
        }
    }
}

/// Composites a Google-Lens-style adaptive rounded translucent contrast pill over extreme busy
/// photo textures so translated glyphs remain effortlessly readable.
#[allow(clippy::too_many_arguments)]
fn apply_frosted_backdrop_pill(
    pixels: &mut [u8],
    w: u32,
    rx: u32,
    ry: u32,
    rx2: u32,
    ry2: u32,
    bg: [u8; 3],
    fg: [u8; 3],
) {
    let rw = (rx2 - rx) as f32;
    let rh = (ry2 - ry) as f32;
    let radius = 4.0f32.min(rw * 0.25).min(rh * 0.25);

    for py in ry..ry2 {
        let ly = (py - ry) as f32 + 0.5;
        for px in rx..rx2 {
            let lx = (px - rx) as f32 + 0.5;
            // Signed distance to rounded rect interior.
            let qx = (lx - rw * 0.5).abs() - (rw * 0.5 - radius);
            let qy = (ly - rh * 0.5).abs() - (rh * 0.5 - radius);
            let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
            if dist > 0.5 {
                continue;
            }
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            let is_border = dist > -1.0;
            let (tint, base_a) = if is_border {
                (fg, 0.14 * cov)
            } else {
                (bg, 0.84 * cov)
            };
            let inv = 1.0 - base_a;
            let idx = ((py * w + px) * 4) as usize;
            pixels[idx] = (pixels[idx] as f32 * inv + tint[0] as f32 * base_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = (pixels[idx + 1] as f32 * inv + tint[1] as f32 * base_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = (pixels[idx + 2] as f32 * inv + tint[2] as f32 * base_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = 255;
        }
    }
}

/// Binary-searches the largest font size in `[8, max_px]` that fits wrapped `text` inside
/// `(inner_w, inner_h)` without clipping, then draws crisp anti-aliased glyphs (2× supersampled
/// grayscale alpha mask over the actual inpainted background pixels, with subtle halo on textured
/// regions; falling back to 1× ClearType onto the background DIB for giant regions).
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
    font_face: &str,
    is_rtl: bool,
    fg: [u8; 3],
    use_halo: bool,
) {
    let supersample: u32 = if (rw as u64) * (rh as u64) <= 250_000 {
        2
    } else {
        1
    };

    // SAFETY: Off-screen GDI DIBSection rendering scoped strictly to this call; all handles freed.
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return;
        }

        let face_wide: Vec<u16> = format!("{font_face}\0").encode_utf16().collect();
        let mut wide_text: Vec<u16> = text.encode_utf16().collect();

        let pad = 2i32;
        let inner_w = (rw as i32 - pad * 2).max(4);
        let inner_h = (rh as i32 - pad * 2).max(4);
        let align_flags = if is_rtl {
            DT_RIGHT | DT_RTLREADING
        } else {
            DT_LEFT
        };
        let wrap_flags = align_flags | DT_TOP | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;

        // 1. Binary search optimal font size in `[8, hi]` (O(log N) <= 6 iterations!).
        let mut lo = 8i32;
        let mut hi = (rh as i32).clamp(10, 56);
        let mut best_px = lo;
        let mut best_measured_h = inner_h;

        while lo <= hi {
            let mid = (lo + hi) / 2;
            let hfont = CreateFontW(
                -mid,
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
                CLEARTYPE_QUALITY,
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
            let measured_h = DrawTextW(hdc, &mut wide_text, &mut calc, wrap_flags | DT_CALCRECT);
            SelectObject(hdc, old);
            let _ = DeleteObject(hfont.into());

            let measured_w = calc.right - calc.left;
            if measured_h > 0 && measured_h <= inner_h && measured_w <= inner_w + 1 {
                best_px = mid;
                best_measured_h = measured_h;
                lo = mid + 1;
            } else {
                hi = mid - 1;
            }
        }

        let offset_y = ((inner_h - best_measured_h).max(0)) / 2;

        if supersample == 2 {
            // Render crisp 2× supersampled white-on-black alpha mask, downsample 2×2 to grayscale
            // coverage, and blend exact WCAG `fg` (+ optional subtle contrast halo) over `dst`!
            let sw = rw * 2;
            let sh = rh * 2;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: sw as i32,
                    biHeight: -(sh as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(hbmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(hdc);
                return;
            };
            if bits.is_null() {
                let _ = DeleteObject(hbmp.into());
                let _ = DeleteDC(hdc);
                return;
            }
            let old_bmp = SelectObject(hdc, hbmp.into());
            let dib_len = (sw as usize) * (sh as usize) * 4;
            let dib = std::slice::from_raw_parts_mut(bits as *mut u8, dib_len);
            dib.fill(0);

            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));

            let hfont = CreateFontW(
                -(best_px * 2),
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
                ANTIALIASED_QUALITY,
                0,
                PCWSTR(face_wide.as_ptr()),
            );
            let old_font = SelectObject(hdc, hfont.into());
            let mut draw_rect = RECT {
                left: pad * 2,
                top: (pad + offset_y) * 2,
                right: ((rw as i32 - pad).max(pad + 1)) * 2,
                bottom: ((rh as i32 - pad).max(pad + 1)) * 2,
            };
            DrawTextW(hdc, &mut wide_text, &mut draw_rect, wrap_flags);
            SelectObject(hdc, old_font);
            let _ = DeleteObject(hfont.into());

            // Box-downsample 2×2 luminance to coverage alpha [0..255].
            let mut alpha = vec![0u8; (rw as usize) * (rh as usize)];
            for y in 0..rh as usize {
                let r0 = (y * 2) * (sw as usize) * 4;
                let r1 = (y * 2 + 1) * (sw as usize) * 4;
                for x in 0..rw as usize {
                    let x0 = (x * 2) * 4;
                    let x1 = x0 + 4;
                    let sum = dib[r0 + x0 + 1] as u32
                        + dib[r0 + x1 + 1] as u32
                        + dib[r1 + x0 + 1] as u32
                        + dib[r1 + x1 + 1] as u32;
                    alpha[y * (rw as usize) + x] = ((sum + 2) >> 2) as u8;
                }
            }

            SelectObject(hdc, old_bmp);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);

            // Optional subtle 1px opposite-luminance halo on textured backgrounds.
            if use_halo {
                let halo_rgb: [u8; 3] = if wcag_relative_luminance(fg) > 0.5 {
                    [0, 0, 0]
                } else {
                    [255, 255, 255]
                };
                for y in 0..rh as usize {
                    let dy = oy + y as u32;
                    if dy >= dst_h {
                        break;
                    }
                    for x in 0..rw as usize {
                        let dx = ox + x as u32;
                        if dx >= dst_w {
                            break;
                        }
                        let mut max_nb = 0u8;
                        let y_lo = y.saturating_sub(1);
                        let y_hi = (y + 1).min(rh as usize - 1);
                        let x_lo = x.saturating_sub(1);
                        let x_hi = (x + 1).min(rw as usize - 1);
                        for ny in y_lo..=y_hi {
                            for nx in x_lo..=x_hi {
                                max_nb = max_nb.max(alpha[ny * (rw as usize) + nx]);
                            }
                        }
                        if max_nb > 16 {
                            let ha = (max_nb as u16 * 115) / 255; // ~45% max soft halo
                            let inv = 255 - ha;
                            let di = ((dy * dst_w + dx) * 4) as usize;
                            dst[di] = ((dst[di] as u16 * inv + halo_rgb[0] as u16 * ha + 127) / 255) as u8;
                            dst[di + 1] =
                                ((dst[di + 1] as u16 * inv + halo_rgb[1] as u16 * ha + 127) / 255) as u8;
                            dst[di + 2] =
                                ((dst[di + 2] as u16 * inv + halo_rgb[2] as u16 * ha + 127) / 255) as u8;
                        }
                    }
                }
            }

            // Alpha-composite exact WCAG `fg` text over reconstructed `dst` pixels.
            for y in 0..rh as usize {
                let dy = oy + y as u32;
                if dy >= dst_h {
                    break;
                }
                for x in 0..rw as usize {
                    let dx = ox + x as u32;
                    if dx >= dst_w {
                        break;
                    }
                    let a = alpha[y * (rw as usize) + x] as u16;
                    if a == 0 {
                        continue;
                    }
                    let inv = 255 - a;
                    let di = ((dy * dst_w + dx) * 4) as usize;
                    dst[di] = ((dst[di] as u16 * inv + fg[0] as u16 * a + 127) / 255) as u8;
                    dst[di + 1] = ((dst[di + 1] as u16 * inv + fg[1] as u16 * a + 127) / 255) as u8;
                    dst[di + 2] = ((dst[di + 2] as u16 * inv + fg[2] as u16 * a + 127) / 255) as u8;
                    dst[di + 3] = 255;
                }
            }
        } else {
            // 1× ClearType fast path for very large regions (>250K px), copying actual background!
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
            let Ok(hbmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(hdc);
                return;
            };
            if bits.is_null() {
                let _ = DeleteObject(hbmp.into());
                let _ = DeleteDC(hdc);
                return;
            }
            let old_bmp = SelectObject(hdc, hbmp.into());
            let dib = std::slice::from_raw_parts_mut(
                bits as *mut u8,
                (rw as usize) * (rh as usize) * 4,
            );
            for y in 0..rh {
                let dy = (oy + y).min(dst_h - 1);
                for x in 0..rw {
                    let dx = (ox + x).min(dst_w - 1);
                    let di = ((dy * dst_w + dx) * 4) as usize;
                    let si = ((y * rw + x) * 4) as usize;
                    dib[si] = dst[di + 2];
                    dib[si + 1] = dst[di + 1];
                    dib[si + 2] = dst[di];
                    dib[si + 3] = 255;
                }
            }

            SetBkMode(hdc, TRANSPARENT);
            let colorref = (fg[0] as u32) | ((fg[1] as u32) << 8) | ((fg[2] as u32) << 16);
            SetTextColor(hdc, windows::Win32::Foundation::COLORREF(colorref));

            let hfont = CreateFontW(
                -best_px,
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
                CLEARTYPE_QUALITY,
                0,
                PCWSTR(face_wide.as_ptr()),
            );
            let old_font = SelectObject(hdc, hfont.into());
            let mut draw_rect = RECT {
                left: pad,
                top: pad + offset_y,
                right: (rw as i32 - pad).max(pad + 1),
                bottom: (rh as i32 - pad).max(pad + 1),
            };
            DrawTextW(hdc, &mut wide_text, &mut draw_rect, wrap_flags);
            SelectObject(hdc, old_font);
            let _ = DeleteObject(hfont.into());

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
}

// ============================================================================
// 7. Offline Windows WinRT TTS Backend (`WinRtTtsBackend`)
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

        let req_lang = language_tag.trim().to_ascii_lowercase();
        if !req_lang.is_empty()
            && req_lang != "auto"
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
            .map_err(|e| {
                OcrError::RecognitionFailed(format!("SynthesizeTextToStreamAsync failed: {e}"))
            })?
            .join()
            .map_err(|e| OcrError::RecognitionFailed(format!("TTS synthesis join failed: {e}")))?;

        let total_size = stream
            .Size()
            .map_err(|e| {
                OcrError::RecognitionFailed(format!("SpeechSynthesisStream::Size failed: {e}"))
            })? as usize;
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
                .map_err(|e| {
                    OcrError::RecognitionFailed(format!("Stream::ReadAsync join failed: {e}"))
                })?;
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
// 8. Zero-Dependency Utilities: JSON Parser/Serializer, SHA-256, MD5, Base64, URL Encode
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
    use core_types::{OcrBlock, RgbaColor, TranslationMode};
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
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");

        assert_eq!(detect_language("你好世界，这是测试"), "zh-Hans");
        assert_eq!(detect_language("繁體中文電腦畫面翻譯"), "zh-Hant");
        assert_eq!(detect_language("こんにちは世界"), "ja");
        assert_eq!(detect_language("안녕하세요"), "ko");
        assert_eq!(detect_language("Hello SwiftPin"), "en");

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
        release_http_pool();
    }

    #[test]
    fn single_request_batch_translation_and_sse_streaming() {
        // 1. Verify multi-block `translate_image_blocks` issues EXACTLY ONE HTTP request!
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind batch loopback");
        let port = listener.local_addr().unwrap().port();
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);

        let srv = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept batch");
            req_count_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains("POST /v1/chat/completions"));
            // Return strict JSON array matching 3 merged semantic blocks!
            let content = r#"["标题一","第一段合并后的完整翻译。","底部提示"]"#;
            let body = format!(
                r#"{{"choices":[{{"message":{{"role":"assistant","content":{}}}}}]}}"#,
                json_quote(content)
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let frame = RgbaFrame::new_solid(400, 260, RgbaColor::WHITE);
        let ocr = OcrResult {
            language_tag: "en-US".into(),
            image_width: 400,
            image_height: 260,
            blocks: vec![OcrBlock {
                bounds: RectF::new(20.0, 20.0, 340.0, 220.0),
                lines: vec![
                    // Heading (large font -> separate semantic block 0)
                    OcrLine {
                        text: "Heading One".into(),
                        bounds: RectF::new(20.0, 20.0, 200.0, 32.0),
                        words: vec![],
                        is_vertical: false,
                    },
                    // Two consecutive body lines -> MUST merge into single semantic block 1!
                    OcrLine {
                        text: "First paragraph wrapped".into(),
                        bounds: RectF::new(20.0, 80.0, 300.0, 18.0),
                        words: vec![],
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "cleanly across lines.".into(),
                        bounds: RectF::new(20.0, 102.0, 220.0, 18.0),
                        words: vec![],
                        is_vertical: false,
                    },
                    // Distant footer -> separate semantic block 2
                    OcrLine {
                        text: "Footer note".into(),
                        bounds: RectF::new(20.0, 200.0, 140.0, 18.0),
                        words: vec![],
                        is_vertical: false,
                    },
                ],
            }],
        };

        let backend = ConfigurableTranslateBackend::new(
            TranslationProviderConfig::OpenAiCompatible {
                endpoint: format!("http://127.0.0.1:{port}"),
                api_key: "sk-batch".into(),
                model: "gpt-4o-mini".into(),
            },
        )
        .with_proxy(ProxyConfig::None);

        let tr = backend
            .translate_image_blocks(
                &frame,
                &ocr,
                &TranslationRequest {
                    source_text: None,
                    source_lang: Some("en".into()),
                    target_lang: "zh-Hans".into(),
                    fallback_lang: None,
                    mode: TranslationMode::ImageToImage,
                },
            )
            .expect("single-request batch translation");
        srv.join().unwrap();

        assert_eq!(
            req_count.load(Ordering::SeqCst),
            1,
            "All 3 semantic blocks must translate in exactly 1 HTTP request!"
        );
        assert_eq!(tr.regions.len(), 3);
        assert_eq!(tr.regions[0].translated_text, "标题一");
        assert_eq!(tr.regions[1].source_text, "First paragraph wrapped cleanly across lines.");
        assert_eq!(tr.regions[1].translated_text, "第一段合并后的完整翻译。");
        assert_eq!(tr.regions[2].translated_text, "底部提示");

        // 2. Verify collision-proof indexed delimiter roundtrip (including MT full-width bracket
        //    conversion AND preserving Chinese `《瞬贴》` book quotes untouched!).
        let blocks = ["First <<<SPSEG_0>>> block", "Second\n《瞬贴》", "Third"];
        let tag = choose_collision_proof_tag(&blocks);
        assert_ne!(tag, "SPSEG", "Collision-proof tag must avoid input text");
        let packed = pack_indexed_batch(&blocks, &tag);
        // Simulate MT rewriting only the outer sentinel brackets into full-width `《《《 ... 》》》`.
        let mut simulated_mt = packed;
        for i in 0..blocks.len() {
            simulated_mt = simulated_mt.replace(
                &format!("<<<{tag}_{i}>>>"),
                &format!("《《《 {tag}_{i} 》》》"),
            );
        }
        let unpacked = unpack_indexed_batch(&simulated_mt, &tag, blocks.len());
        assert_eq!(unpacked[0].as_deref(), Some("First <<<SPSEG_0>>> block"));
        assert_eq!(unpacked[1].as_deref(), Some("Second\n《瞬贴》"));
        assert_eq!(unpacked[2].as_deref(), Some("Third"));

        // 3. Verify live WinHTTP SSE token streaming (`translate_text_streaming`).
        let sse_listener = TcpListener::bind("127.0.0.1:0").expect("bind sse");
        let sse_port = sse_listener.local_addr().unwrap().port();
        let sse_srv = std::thread::spawn(move || {
            let (mut s, _) = sse_listener.accept().expect("accept sse");
            // Read full HTTP headers + body (WinHTTP may send headers & body in 2 TCP segments).
            let mut req_bytes = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut expected_total: Option<usize> = None;
            loop {
                let n = s.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                req_bytes.extend_from_slice(&tmp[..n]);
                if expected_total.is_none()
                    && let Some(hdr_end) = req_bytes.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let hdr_str = String::from_utf8_lossy(&req_bytes[..hdr_end]);
                    let content_len = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    expected_total = Some(hdr_end + 4 + content_len);
                }
                if let Some(total) = expected_total
                    && req_bytes.len() >= total
                {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&req_bytes);
            assert!(
                req.contains(r#""stream":true"#),
                "Expected SSE stream flag in POST body, got: {req}"
            );
            let sse_body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"，世界\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse_body.len(),
                sse_body
            );
            let _ = s.write_all(resp.as_bytes());
        });

        let sse_backend = ConfigurableTranslateBackend::new(
            TranslationProviderConfig::OpenAiCompatible {
                endpoint: format!("http://127.0.0.1:{sse_port}"),
                api_key: "sk-sse".into(),
                model: "deepseek-chat".into(),
            },
        )
        .with_proxy(ProxyConfig::None);
        let mut chunks = Vec::new();
        let sse_res = sse_backend
            .translate_text_streaming(
                &TranslationRequest {
                    source_text: Some("Hello world".into()),
                    source_lang: Some("en".into()),
                    target_lang: "zh-Hans".into(),
                    fallback_lang: None,
                    mode: TranslationMode::ImageToText,
                },
                |tok| chunks.push(tok.to_string()),
            )
            .expect("SSE streaming translation");
        sse_srv.join().unwrap();
        assert_eq!(chunks, vec!["你好", "，世界"]);
        assert_eq!(sse_res.translated_text, "你好，世界");
        release_http_pool();
    }

    #[test]
    fn hedged_race_bypasses_stalled_primary_and_caches_winner() {
        reset_endpoint_health_cache();

        // Primary stalls for 3.5 seconds (simulating a blocked/black-holed endpoint).
        let stalled_primary = TcpListener::bind("127.0.0.1:0").expect("bind stalled");
        let stalled_port = stalled_primary.local_addr().unwrap().port();
        let _stalled_srv = std::thread::spawn(move || {
            if let Ok((mut s, _)) = stalled_primary.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                std::thread::sleep(Duration::from_millis(3500));
            }
        });

        // Secondary (MyMemory mock) responds immediately for 2 calls.
        let fast_secondary = TcpListener::bind("127.0.0.1:0").expect("bind fast secondary");
        let sec_port = fast_secondary.local_addr().unwrap().port();
        let sec_srv = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut s, _) = fast_secondary.accept().expect("accept secondary");
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let body = r#"{"responseData":{"translatedText":"并发竞速秒回"},"responseStatus":200}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let specs = vec![
            FreeEndpointSpec::GoogleGtx {
                base_url: format!("http://127.0.0.1:{stalled_port}/translate_a/single"),
            },
            FreeEndpointSpec::MyMemory {
                base_url: format!("http://127.0.0.1:{sec_port}/get"),
            },
        ];

        // 1st call: hedge fires at 200 ms -> secondary wins well before primary's 3.5s stall!
        let t0 = Instant::now();
        let (txt1, _) = translate_via_hedged_specs(
            &specs,
            &ProxyConfig::None,
            "Hedge race test",
            "en",
            "zh-Hans",
            true,
            200,
            true,
        )
        .expect("hedged secondary win");
        let dt1 = t0.elapsed();
        assert_eq!(txt1, "并发竞速秒回");
        assert!(
            dt1 < Duration::from_millis(1800),
            "Hedged race took too long ({dt1:?}); should bypass 3.5s stalled primary!"
        );

        // 2nd call: health cache remembers secondary won -> skips stalled primary & returns fast!
        let t1 = Instant::now();
        let (txt2, _) = translate_via_hedged_specs(
            &specs,
            &ProxyConfig::None,
            "Cached winner test",
            "en",
            "zh-Hans",
            true,
            200,
            true,
        )
        .expect("cached winner fast hit");
        let dt2 = t1.elapsed();
        sec_srv.join().unwrap();
        assert_eq!(txt2, "并发竞速秒回");
        assert!(
            dt2 < Duration::from_millis(500),
            "Cached winner should respond immediately without waiting for hedge, got {dt2:?}"
        );
        release_http_pool();
    }

    #[test]
    fn wcag_contrast_and_in_place_overlay_quality() {
        // Verify WCAG 2.1 contrast >= 4.5:1 across light, dark, mid-gray, bright yellow, and blue!
        let test_bgs = [
            [255, 255, 255],
            [240, 244, 248],
            [128, 128, 128],
            [118, 118, 118],
            [255, 235, 59],
            [24, 28, 36],
            [0, 0, 0],
            [33, 150, 243],
            [198, 40, 40],
        ];
        for bg in test_bgs {
            let ink = select_wcag_ink_color(bg, None);
            let ratio = wcag_contrast_ratio(ink, bg);
            assert!(
                ratio >= 4.5,
                "WCAG contrast {ratio:.2} < 4.5 for bg={bg:?}, ink={ink:?}"
            );
        }
        // Preserves accessible original colored ink (e.g., vivid blue link on white bg).
        let blue_link = [13, 71, 161];
        assert_eq!(
            select_wcag_ink_color([255, 255, 255], Some(blue_link)),
            blue_link
        );

        // Gradient background inpainting + dark-mode overlay test!
        let w = 360u32;
        let h = 110u32;
        let mut grad = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                // Smooth dark navy -> slate blue gradient (triggers Coons-Laplace branch!).
                grad[idx] = (18 + (x * 45 / w)) as u8;
                grad[idx + 1] = (24 + (y * 35 / h)) as u8;
                grad[idx + 2] = (46 + (x * 60 / w)) as u8;
                grad[idx + 3] = 255;
            }
        }
        let grad_frame = RgbaFrame::from_vec(w, h, w * 4, grad).unwrap();
        let tr = TranslationResult {
            detected_source_lang: "en".into(),
            effective_target_lang: "zh-Hans".into(),
            source_text: "Gradient Text".into(),
            translated_text: "渐变背景高对比度无损译文测试".into(),
            regions: vec![TranslationRegion {
                bounds: RectF::new(24.0, 24.0, 280.0, 56.0),
                source_text: "Gradient Text".into(),
                translated_text: "渐变背景高对比度无损译文测试".into(),
            }],
        };
        let rendered = render_translated_image_overlay(&grad_frame, &tr);
        assert_ne!(rendered.data.as_ref(), grad_frame.data.as_ref());
        // On dark navy gradient, rendered text MUST use bright light ink (many bright pixels > 180).
        let mut bright_glyph_px = 0usize;
        for y in 24..80 {
            for x in 24..304 {
                if let Some(c) = rendered.pixel_at(x, y)
                    && c.r > 180
                    && c.g > 180
                    && c.b > 180
                {
                    bright_glyph_px += 1;
                }
            }
        }
        assert!(
            bright_glyph_px > 60,
            "Expected crisp bright WCAG glyphs over dark gradient, got {bright_glyph_px}"
        );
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
        assert_ne!(overlaid.data.as_ref(), base.data.as_ref());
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
        let builtin = ConfigurableTranslateBackend::new(TranslationProviderConfig::BuiltInDefault);
        assert_eq!(builtin.name(), "Built-In Free Translator (WinHTTP)");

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

        // Verify Google GTX, Bing Edge, and MyMemory response parsers.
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

        let (bing_txt, bing_lang) = parse_bing_edge_response(
            r#"[{"detectedLanguage":{"language":"en","score":1.0},"translations":[{"text":"瞬贴极速翻译","to":"zh-Hans"}]}]"#,
        )
        .unwrap();
        assert_eq!(bing_txt, "瞬贴极速翻译");
        assert_eq!(bing_lang.as_deref(), Some("en"));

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

        let voices = WinRtTtsBackend::list_available_voices().expect("TTS voices");
        assert!(!voices.is_empty(), "Expected at least one Windows TTS voice");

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
        release_http_pool();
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
            let resp =
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy";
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
            let body =
                r#"{"responseData":{"translatedText":"自动回退翻译成功"},"responseStatus":200}"#;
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
            let _ = s.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        });
        let both_fail2 = TcpListener::bind("127.0.0.1:0").expect("bind bf2");
        let bf2_port = both_fail2.local_addr().unwrap().port();
        let bf2_srv = std::thread::spawn(move || {
            let (mut s, _) = both_fail2.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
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
        assert!(
            msg.contains("内置免费翻译服务当前无法连接"),
            "Unexpected error: {msg}"
        );
        release_http_pool();
    }
}
