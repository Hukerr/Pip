//! Built-in offline Windows WinRT OCR engine (`Windows.Media.Ocr.OcrEngine`).
//!
//! Zero binary bloat & zero idle RAM: `WinRtOcrEngine` holds no persistent COM/WinRT objects;
//! every call lazily initializes WinRT/COM on the calling thread (via RAII guard), builds the
//! `SoftwareBitmap` and `OcrEngine` on demand, runs `RecognizeAsync().join()`, and drops all
//! handles immediately upon return.

use core_types::{
    BgraFrame, OcrBackend, OcrBlock, OcrError, OcrLayoutMode, OcrLine, OcrResult, OcrWord,
    PunctuationMode, RectF, RgbaFrame, VerticalOrder,
};
use std::cmp::Ordering;
use windows::core::{HSTRING, Interface};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{Buffer, IBuffer};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::IBufferByteAccess;

/// RAII COM/WinRT apartment initializer that tolerates threads already initialized as STA or MTA.
pub(crate) struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    pub(crate) fn init_mta() -> Result<Self, OcrError> {
        // SAFETY: Standard Win32 COM initialization for the current thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Calling thread already initialized COM (e.g., STA UI thread) — reuse existing apartment.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(OcrError::BackendUnavailable(format!(
                "CoInitializeEx failed: {hr:?}"
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired strictly with a successful `CoInitializeEx` on the same thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Built-in offline Windows WinRT OCR engine (`Windows.Media.Ocr`, zero idle footprint).
#[derive(Debug, Clone, Copy, Default)]
pub struct WinRtOcrEngine;

impl WinRtOcrEngine {
    /// Creates a lightweight zero-footprint handle; no WinRT or COM resources are allocated here.
    pub fn new() -> Self {
        Self
    }

    /// Enumerates all installed Windows OCR recognizer languages as `(language_tag, display_name)`.
    pub fn list_installed_languages() -> Result<Vec<(String, String)>, OcrError> {
        let _com = ComGuard::init_mta()?;
        let langs = OcrEngine::AvailableRecognizerLanguages().map_err(|e| {
            OcrError::BackendUnavailable(format!(
                "OcrEngine::AvailableRecognizerLanguages failed: {e}"
            ))
        })?;
        let count = langs.Size().map_err(|e| {
            OcrError::BackendUnavailable(format!("AvailableRecognizerLanguages::Size failed: {e}"))
        })?;
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(lang) = langs.GetAt(i) {
                let tag = lang
                    .LanguageTag()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let display = lang
                    .DisplayName()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| tag.clone());
                if !tag.is_empty() {
                    out.push((tag, display));
                }
            }
        }
        Ok(out)
    }

    /// Maximum width or height accepted by Windows WinRT OCR on this OS build.
    pub fn max_image_dimension() -> u32 {
        let _com = ComGuard::init_mta();
        OcrEngine::MaxImageDimension().unwrap_or(10_000)
    }

    /// Recognizes text directly from a native DXGI/D2D `BgraFrame` without RGBA channel swapping.
    pub fn recognize_bgra(
        &self,
        frame: &BgraFrame,
        language_tag: Option<&str>,
    ) -> Result<OcrResult, OcrError> {
        recognize_raw_32bpp(
            &frame.data,
            frame.width,
            frame.height,
            frame.stride,
            BitmapPixelFormat::Bgra8,
            language_tag,
        )
    }

    /// Recognizes text from an `RgbaFrame`.
    pub fn recognize_rgba(
        &self,
        frame: &RgbaFrame,
        language_tag: Option<&str>,
    ) -> Result<OcrResult, OcrError> {
        recognize_raw_32bpp(
            &frame.data,
            frame.width,
            frame.height,
            frame.stride,
            BitmapPixelFormat::Rgba8,
            language_tag,
        )
    }
}

impl OcrBackend for WinRtOcrEngine {
    fn name(&self) -> &'static str {
        "WinRT Windows.Media.Ocr"
    }

    fn available_languages(&self) -> Result<Vec<String>, OcrError> {
        Ok(Self::list_installed_languages()?
            .into_iter()
            .map(|(tag, _)| tag)
            .collect())
    }

    fn recognize(
        &self,
        frame: &RgbaFrame,
        language_tag: Option<&str>,
    ) -> Result<OcrResult, OcrError> {
        self.recognize_rgba(frame, language_tag)
    }
}

fn create_engine_for_language(language_tag: Option<&str>) -> Result<(OcrEngine, String), OcrError> {
    let requested = language_tag
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));

    if let Some(tag) = requested {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag))
            && OcrEngine::IsLanguageSupported(&lang).unwrap_or(false)
            && let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang)
        {
            let resolved_tag = engine
                .RecognizerLanguage()
                .and_then(|l| l.LanguageTag())
                .map(|s| s.to_string())
                .unwrap_or_else(|_| tag.to_string());
            return Ok((engine, resolved_tag));
        }

        // Prefix/family fallback (e.g. "en" -> "en-GB", "zh-Hans" -> "zh-Hans-CN").
        let norm_req = tag.to_ascii_lowercase();
        let req_primary = norm_req.split('-').next().unwrap_or(&norm_req);
        if let Ok(available) = OcrEngine::AvailableRecognizerLanguages() {
            let count = available.Size().unwrap_or(0);
            let mut prefix_match: Option<Language> = None;
            let mut family_match: Option<Language> = None;
            for i in 0..count {
                if let Ok(lang) = available.GetAt(i) {
                    let avail_tag = lang
                        .LanguageTag()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let lower = avail_tag.to_ascii_lowercase();
                    if lower == norm_req || lower.starts_with(&format!("{norm_req}-")) {
                        prefix_match = Some(lang);
                        break;
                    }
                    let avail_primary = lower.split('-').next().unwrap_or("");
                    if family_match.is_none() && avail_primary == req_primary {
                        family_match = Some(lang);
                    }
                }
            }
            if let Some(lang) = prefix_match.or(family_match)
                && let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang)
            {
                let resolved_tag = lang
                    .LanguageTag()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| tag.to_string());
                return Ok((engine, resolved_tag));
            }
        }

        return Err(OcrError::LanguageNotInstalled(tag.to_string()));
    }

    // Auto mode: prefer user profile languages, then fall back to first available recognizer.
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        let resolved_tag = engine
            .RecognizerLanguage()
            .and_then(|l| l.LanguageTag())
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "auto".to_string());
        return Ok((engine, resolved_tag));
    }

    if let Ok(available) = OcrEngine::AvailableRecognizerLanguages()
        && available.Size().unwrap_or(0) > 0
        && let Ok(lang) = available.GetAt(0)
        && let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang)
    {
        let resolved_tag = lang
            .LanguageTag()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "auto".to_string());
        return Ok((engine, resolved_tag));
    }

    Err(OcrError::BackendUnavailable(
        "No Windows OCR language packs are installed".to_string(),
    ))
}

fn recognize_raw_32bpp(
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    pixel_format: BitmapPixelFormat,
    language_tag: Option<&str>,
) -> Result<OcrResult, OcrError> {
    let _com = ComGuard::init_mta()?;

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(10_000);
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return Err(OcrError::InvalidImageSize { width, height });
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(OcrError::InvalidImageSize { width, height })?;
    let total_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or(OcrError::InvalidImageSize { width, height })?;
    if (stride as usize) < row_bytes
        || data.len() < (stride as usize).saturating_mul(height as usize)
    {
        return Err(OcrError::InvalidImageSize { width, height });
    }
    let total_bytes_u32 =
        u32::try_from(total_bytes).map_err(|_| OcrError::InvalidImageSize { width, height })?;

    let (engine, resolved_lang) = create_engine_for_language(language_tag)?;

    // Build contiguous WinRT Buffer. Convert RGBA -> BGRA (compositing alpha over white so
    // transparent PNG captures keep crisp contrast) and pass `BitmapAlphaMode::Ignore` so GDI
    // bitmaps with zeroed alpha channels also OCR cleanly.
    let winrt_buffer = Buffer::Create(total_bytes_u32)
        .map_err(|e| OcrError::RecognitionFailed(format!("Buffer::Create failed: {e}")))?;
    winrt_buffer
        .SetLength(total_bytes_u32)
        .map_err(|e| OcrError::RecognitionFailed(format!("Buffer::SetLength failed: {e}")))?;

    let byte_access: IBufferByteAccess = winrt_buffer.cast().map_err(|e| {
        OcrError::RecognitionFailed(format!("Cast to IBufferByteAccess failed: {e}"))
    })?;
    // SAFETY: `winrt_buffer` was allocated with capacity and length `total_bytes_u32`.
    unsafe {
        let dst_ptr = byte_access.Buffer().map_err(|e| {
            OcrError::RecognitionFailed(format!("IBufferByteAccess::Buffer failed: {e}"))
        })?;
        let dst = std::slice::from_raw_parts_mut(dst_ptr, total_bytes);
        if pixel_format == BitmapPixelFormat::Bgra8 {
            if stride as usize == row_bytes {
                dst.copy_from_slice(&data[..total_bytes]);
            } else {
                for y in 0..height as usize {
                    let src_row = &data[y * stride as usize..y * stride as usize + row_bytes];
                    let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
                    dst_row.copy_from_slice(src_row);
                }
            }
        } else {
            // Convert RGBA8 -> BGRA8, compositing translucent pixels over white for optimal OCR.
            for y in 0..height as usize {
                let src_row = &data[y * stride as usize..y * stride as usize + row_bytes];
                let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
                for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    let a = s[3];
                    if a == 255 {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                        d[3] = 255;
                    } else {
                        let af = a as u16;
                        let inv = 255 - af;
                        d[0] = ((s[2] as u16 * af + 255 * inv + 127) / 255) as u8;
                        d[1] = ((s[1] as u16 * af + 255 * inv + 127) / 255) as u8;
                        d[2] = ((s[0] as u16 * af + 255 * inv + 127) / 255) as u8;
                        d[3] = 255;
                    }
                }
            }
        }
    }

    let ibuf: IBuffer = winrt_buffer
        .cast()
        .map_err(|e| OcrError::RecognitionFailed(format!("Cast to IBuffer failed: {e}")))?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Ignore,
    )
    .map_err(|e| {
        OcrError::RecognitionFailed(format!(
            "SoftwareBitmap::CreateCopyWithAlphaFromBuffer failed: {e}"
        ))
    })?;

    let winrt_result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| OcrError::RecognitionFailed(format!("OcrEngine::RecognizeAsync failed: {e}")))?
        .join()
        .map_err(|e| OcrError::RecognitionFailed(format!("RecognizeAsync::join failed: {e}")))?;

    let raw_lines = extract_lines_from_winrt(&winrt_result)?;
    let blocks = group_lines_into_blocks(raw_lines);

    // Explicitly close SoftwareBitmap before returning to ensure immediate release.
    let _ = bitmap.Close();

    Ok(OcrResult {
        language_tag: resolved_lang,
        image_width: width,
        image_height: height,
        blocks,
    })
}

fn extract_lines_from_winrt(
    winrt_result: &windows::Media::Ocr::OcrResult,
) -> Result<Vec<OcrLine>, OcrError> {
    let lines_view = winrt_result
        .Lines()
        .map_err(|e| OcrError::RecognitionFailed(format!("OcrResult::Lines failed: {e}")))?;
    let line_count = lines_view.Size().unwrap_or(0);
    let mut lines = Vec::with_capacity(line_count as usize);

    for i in 0..line_count {
        let Ok(wline) = lines_view.GetAt(i) else {
            continue;
        };
        let words_view = match wline.Words() {
            Ok(w) => w,
            Err(_) => continue,
        };
        let word_count = words_view.Size().unwrap_or(0);
        let mut words = Vec::with_capacity(word_count as usize);
        let mut line_bounds = RectF::default();

        for wi in 0..word_count {
            let Ok(wword) = words_view.GetAt(wi) else {
                continue;
            };
            let text = wword.Text().map(|s| s.to_string()).unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            let rect = match wword.BoundingRect() {
                Ok(r) => RectF::new(r.X, r.Y, r.Width.max(0.0), r.Height.max(0.0)),
                Err(_) => RectF::default(),
            };
            line_bounds = line_bounds.union(rect);
            words.push(OcrWord {
                text,
                bounds: rect,
                confidence: 1.0,
            });
        }

        if words.is_empty() {
            continue;
        }

        let is_vertical = detect_vertical_line(&words, line_bounds);
        let text = reconstruct_line_text(&words);
        lines.push(OcrLine {
            text,
            bounds: line_bounds,
            words,
            is_vertical,
        });
    }

    Ok(lines)
}

/// Detects whether an OCR line is vertically oriented (e.g. traditional CJK vertical column).
pub(crate) fn detect_vertical_line(words: &[OcrWord], line_bounds: RectF) -> bool {
    if words.len() >= 2 {
        let vertical_span = line_bounds.height;
        let horizontal_span = line_bounds.width.max(1.0);
        if vertical_span > horizontal_span * 1.65 {
            let mut monotonic_y = 0usize;
            for pair in words.windows(2) {
                let dy = pair[1].bounds.center().y - pair[0].bounds.center().y;
                let dx = (pair[1].bounds.center().x - pair[0].bounds.center().x).abs();
                if dy > 0.0 && dy > dx * 1.2 {
                    monotonic_y += 1;
                }
            }
            if monotonic_y * 2 >= words.len().saturating_sub(1) {
                return true;
            }
        }
    } else if let Some(w) = words.first()
        && w.text.chars().count() >= 2
        && w.bounds.height > w.bounds.width.max(1.0) * 1.8
    {
        return true;
    }
    false
}

/// Joins WinRT `OcrWord`s while eliminating artificial spaces that WinRT inserts between CJK glyphs.
pub(crate) fn reconstruct_line_text(words: &[OcrWord]) -> String {
    let mut out = String::new();
    for (idx, w) in words.iter().enumerate() {
        if idx > 0 && needs_word_space(&out, &w.text) {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x2FFF
            | 0x3000..=0x303F
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

fn needs_word_space(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().last() else {
        return false;
    };
    let Some(rc) = right.chars().next() else {
        return false;
    };
    if lc.is_whitespace() || rc.is_whitespace() {
        return false;
    }
    if is_cjk_char(lc) || is_cjk_char(rc) {
        return false;
    }
    // Avoid space right after opening bracket or right before closing punctuation.
    if matches!(lc, '(' | '[' | '{' | '/' | '\\') {
        return false;
    }
    if matches!(rc, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}') {
        return false;
    }
    true
}

/// Groups raw OCR lines into logical `OcrBlock`s by vertical spacing, horizontal alignment,
/// indentation, and orientation (horizontal vs vertical columns).
pub fn group_lines_into_blocks(mut lines: Vec<OcrLine>) -> Vec<OcrBlock> {
    if lines.is_empty() {
        return Vec::new();
    }

    let mut horiz: Vec<OcrLine> = Vec::new();
    let mut vert: Vec<OcrLine> = Vec::new();
    for line in lines.drain(..) {
        if line.is_vertical {
            vert.push(line);
        } else {
            horiz.push(line);
        }
    }

    let mut blocks: Vec<OcrBlock> = Vec::new();

    // Sort horizontal lines top-to-bottom (with minor Y-band tolerance for same-row ordering).
    horiz.sort_by(|a, b| {
        let min_h = a.bounds.height.min(b.bounds.height).max(8.0);
        if (a.bounds.center().y - b.bounds.center().y).abs() < min_h * 0.45 {
            a.bounds
                .x
                .partial_cmp(&b.bounds.x)
                .unwrap_or(Ordering::Equal)
        } else {
            a.bounds
                .y
                .partial_cmp(&b.bounds.y)
                .unwrap_or(Ordering::Equal)
        }
    });

    for line in horiz {
        // Find an existing horizontal block that this line logically continues.
        let mut best_block: Option<usize> = None;
        let mut best_score = f32::INFINITY;

        for (bi, block) in blocks.iter().enumerate() {
            let Some(last) = block.lines.last() else {
                continue;
            };
            if last.is_vertical {
                continue;
            }
            let ref_h = last.bounds.height.max(line.bounds.height).max(10.0);
            let min_h = last.bounds.height.min(line.bounds.height).max(1.0);
            let h_ratio = ref_h / min_h;
            if h_ratio > 1.55 {
                // Likely heading vs body height transition -> separate block.
                continue;
            }

            let gap_y = line.bounds.y - last.bounds.bottom();
            // Reject lines that are too far below or significantly above the last line.
            if gap_y < -ref_h * 0.4 || gap_y > ref_h * 1.15 {
                continue;
            }

            // Require horizontal overlap OR consistent left alignment (avoid merging separate columns).
            let overlap_x =
                (block.bounds.right().min(line.bounds.right()) - block.bounds.x.max(line.bounds.x))
                    .max(0.0);
            let left_diff = (line.bounds.x - block.bounds.x).abs();
            let same_column = overlap_x > 0.0 || left_diff <= ref_h * 2.5;
            if !same_column {
                continue;
            }

            // Detect explicit new-paragraph indentation after sentence end.
            let indented_new_para = (line.bounds.x - block.bounds.x) > ref_h * 1.4
                && ends_with_sentence_punct(&last.text);
            if indented_new_para {
                continue;
            }

            // Reject two tokens side-by-side on the same visual row separated by a wide column gap
            // (keep them in separate blocks only if they are distant columns, otherwise keep in same block
            // when gap is small).
            let same_row = (line.bounds.center().y - last.bounds.center().y).abs() < ref_h * 0.45;
            if same_row {
                let horiz_gap = line.bounds.x - last.bounds.right();
                if horiz_gap > ref_h * 3.0 {
                    continue;
                }
            }

            let score = gap_y.abs() + left_diff * 0.25;
            if score < best_score {
                best_score = score;
                best_block = Some(bi);
            }
        }

        if let Some(bi) = best_block {
            blocks[bi].bounds = blocks[bi].bounds.union(line.bounds);
            blocks[bi].lines.push(line);
        } else {
            blocks.push(OcrBlock {
                bounds: line.bounds,
                lines: vec![line],
            });
        }
    }

    // Group vertical text lines by column proximity (sorted right-to-left by default).
    if !vert.is_empty() {
        vert.sort_by(|a, b| {
            b.bounds
                .x
                .partial_cmp(&a.bounds.x)
                .unwrap_or(Ordering::Equal)
        });
        let mut v_blocks: Vec<OcrBlock> = Vec::new();
        for line in vert {
            if let Some(prev) = v_blocks.last_mut()
                && let Some(last) = prev.lines.last()
            {
                let col_w = last.bounds.width.max(line.bounds.width).max(12.0);
                let dx = (last.bounds.x - line.bounds.right()).abs();
                let overlap_y = (prev.bounds.bottom().min(line.bounds.bottom())
                    - prev.bounds.y.max(line.bounds.y))
                .max(0.0);
                if dx <= col_w * 1.8 && overlap_y > 0.0 {
                    prev.bounds = prev.bounds.union(line.bounds);
                    prev.lines.push(line);
                    continue;
                }
            }
            v_blocks.push(OcrBlock {
                bounds: line.bounds,
                lines: vec![line],
            });
        }
        blocks.extend(v_blocks);
    }

    // Final top-to-bottom, left-to-right ordering of blocks.
    blocks.sort_by(|a, b| {
        if (a.bounds.y - b.bounds.y).abs() < 12.0 {
            a.bounds
                .x
                .partial_cmp(&b.bounds.x)
                .unwrap_or(Ordering::Equal)
        } else {
            a.bounds
                .y
                .partial_cmp(&b.bounds.y)
                .unwrap_or(Ordering::Equal)
        }
    });
    blocks
}

fn ends_with_sentence_punct(text: &str) -> bool {
    text.trim_end()
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | ':' | '：' | ';'))
}

/// Full PixPin OCR post-processing formatter supporting all layout modes
/// (`SmartParagraph`, `MergeLines`, `PreserveLines`), space stripping, full/half-width
/// punctuation normalization, and vertical reading order (`RightToLeft` / `LeftToRight`).
pub fn post_process_ocr_text(
    ocr: &OcrResult,
    layout: OcrLayoutMode,
    remove_spaces: bool,
    punctuation: PunctuationMode,
    vertical_order: VerticalOrder,
) -> String {
    if ocr.blocks.is_empty() {
        return String::new();
    }

    let has_vertical = ocr
        .blocks
        .iter()
        .any(|b| b.lines.iter().any(|l| l.is_vertical));

    let mut out = String::new();

    if has_vertical {
        // Order all lines according to vertical column reading order.
        let mut lines: Vec<&OcrLine> = ocr.blocks.iter().flat_map(|b| b.lines.iter()).collect();
        lines.sort_by(|a, b| match vertical_order {
            VerticalOrder::RightToLeft => b
                .bounds
                .x
                .partial_cmp(&a.bounds.x)
                .unwrap_or(Ordering::Equal),
            VerticalOrder::LeftToRight => a
                .bounds
                .x
                .partial_cmp(&b.bounds.x)
                .unwrap_or(Ordering::Equal),
        });
        append_formatted_lines(&mut out, &lines, layout, remove_spaces);
    } else {
        for (bi, block) in ocr.blocks.iter().enumerate() {
            if block.lines.is_empty() {
                continue;
            }
            if bi > 0 && !out.is_empty() {
                match layout {
                    OcrLayoutMode::PreserveLines | OcrLayoutMode::SmartParagraph => out.push('\n'),
                    OcrLayoutMode::MergeLines => {
                        if let Some(first_line) = block.lines.first()
                            && !remove_spaces
                            && needs_word_space(&out, &first_line.text)
                        {
                            out.push(' ');
                        }
                    }
                }
            }
            let refs: Vec<&OcrLine> = block.lines.iter().collect();
            append_formatted_lines(&mut out, &refs, layout, remove_spaces);
        }
    }

    if remove_spaces {
        out = out
            .lines()
            .map(|l| l.replace([' ', '\t', '\u{3000}'], ""))
            .collect::<Vec<_>>()
            .join("\n");
    }

    normalize_punctuation(&out, punctuation)
}

fn append_formatted_lines(
    out: &mut String,
    lines: &[&OcrLine],
    layout: OcrLayoutMode,
    remove_spaces: bool,
) {
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            let prev = lines[idx - 1];
            match layout {
                OcrLayoutMode::PreserveLines => out.push('\n'),
                OcrLayoutMode::MergeLines => {
                    if !remove_spaces && needs_word_space(out, &line.text) {
                        out.push(' ');
                    }
                }
                OcrLayoutMode::SmartParagraph => {
                    let gap_y = line.bounds.y - prev.bounds.bottom();
                    let line_h = prev.bounds.height.max(12.0);
                    if gap_y > line_h * 0.65 || ends_with_sentence_punct(&prev.text) {
                        out.push('\n');
                    } else if !remove_spaces && needs_word_space(out, &line.text) {
                        out.push(' ');
                    }
                }
            }
        }
        out.push_str(&line.text);
    }
}

fn normalize_punctuation(text: &str, mode: PunctuationMode) -> String {
    match mode {
        PunctuationMode::KeepOriginal => text.to_string(),
        PunctuationMode::HalfWidthAscii => text
            .chars()
            .map(|c| match c {
                '，' | '、' => ',',
                '。' => '.',
                '！' => '!',
                '？' => '?',
                '：' => ':',
                '；' => ';',
                '（' => '(',
                '）' => ')',
                '【' | '「' | '『' => '[',
                '】' | '」' | '』' => ']',
                '《' => '<',
                '》' => '>',
                '“' | '”' => '"',
                '‘' | '’' => '\'',
                '～' => '~',
                '－' | '—' => '-',
                _ => c,
            })
            .collect(),
        PunctuationMode::FullWidthCjk => {
            let mut out = String::with_capacity(text.len() + 8);
            let mut open_double = true;
            let mut open_single = true;
            for c in text.chars() {
                let mapped = match c {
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
                    '"' => {
                        let q = if open_double { '“' } else { '”' };
                        open_double = !open_double;
                        q
                    }
                    '\'' => {
                        let q = if open_single { '‘' } else { '’' };
                        open_single = !open_single;
                        q
                    }
                    _ => c,
                };
                out.push(mapped);
            }
            out
        }
    }
}

/// Renders crisp Windows GDI text into an `RgbaFrame` (used by live OCR and overlay tests).
#[cfg(test)]
pub(crate) fn render_text_bitmap_gdi(
    width: u32,
    height: u32,
    lines: &[(&str, i32, i32, i32)], // (text, x, y, font_height_px)
    bg_rgb: (u8, u8, u8),
    fg_rgb: (u8, u8, u8),
) -> Option<RgbaFrame> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC,
        CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_LEFT, DT_NOCLIP,
        DT_SINGLELINE, DT_TOP, DeleteDC, DeleteObject, DrawTextW, FW_NORMAL, OUT_DEFAULT_PRECIS,
        PROOF_QUALITY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    };

    if width == 0 || height == 0 {
        return None;
    }

    // SAFETY: Standard off-screen GDI DIBSection rendering; all GDI handles are released before return.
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

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);
            return None;
        }

        let old_bmp = SelectObject(hdc, hbmp.into());

        // Fill background (BGRA in DIB).
        let pixel_count = (width as usize) * (height as usize);
        let dib_slice = std::slice::from_raw_parts_mut(bits as *mut u8, pixel_count * 4);
        for px in dib_slice.chunks_exact_mut(4) {
            px[0] = bg_rgb.2;
            px[1] = bg_rgb.1;
            px[2] = bg_rgb.0;
            px[3] = 255;
        }

        SetBkMode(hdc, TRANSPARENT);
        let colorref = (fg_rgb.0 as u32) | ((fg_rgb.1 as u32) << 8) | ((fg_rgb.2 as u32) << 16);
        SetTextColor(hdc, windows::Win32::Foundation::COLORREF(colorref));

        let face_wide: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        for &(text, x, y, font_h) in lines {
            let hfont = CreateFontW(
                -font_h.abs(),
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
                windows::core::PCWSTR(face_wide.as_ptr()),
            );
            let old_font = SelectObject(hdc, hfont.into());
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut rect = RECT {
                left: x,
                top: y,
                right: width as i32,
                bottom: height as i32,
            };
            DrawTextW(
                hdc,
                &mut wide,
                &mut rect,
                DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOCLIP,
            );
            SelectObject(hdc, old_font);
            let _ = DeleteObject(hfont.into());
        }

        // Convert BGRA DIB -> RGBA frame (force alpha=255 since GDI zeroes alpha on drawn pixels).
        let mut rgba = vec![0u8; pixel_count * 4];
        for (s, d) in dib_slice.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }

        SelectObject(hdc, old_bmp);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc);

        RgbaFrame::from_vec(width, height, width * 4, rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_winrt_list_installed_languages() {
        let langs = WinRtOcrEngine::list_installed_languages().expect("WinRT OCR language query");
        assert!(
            !langs.is_empty(),
            "Expected at least one Windows OCR language pack installed on this Win11 host"
        );
        for (tag, display) in &langs {
            assert!(!tag.is_empty());
            assert!(!display.is_empty());
        }
    }

    #[test]
    fn live_winrt_ocr_recognizes_rendered_text_bitmap() {
        let frame = render_text_bitmap_gdi(
            640,
            180,
            &[
                ("SwiftPin OCR Engine 2026", 32, 30, 36),
                ("Hello Windows WinRT", 32, 95, 36),
            ],
            (255, 255, 255),
            (15, 15, 15),
        )
        .expect("GDI text bitmap creation");

        let engine = WinRtOcrEngine::new();
        let langs = engine.available_languages().expect("available languages");
        let en_lang = langs
            .iter()
            .find(|l| l.to_ascii_lowercase().starts_with("en"))
            .map(String::as_str);

        let result = engine
            .recognize(&frame, en_lang)
            .expect("live WinRT OCR recognize");
        assert_eq!(result.image_width, 640);
        assert_eq!(result.image_height, 180);
        assert!(
            !result.blocks.is_empty(),
            "Expected non-empty OCR blocks from crisp rendered text"
        );

        let joined = post_process_ocr_text(
            &result,
            OcrLayoutMode::PreserveLines,
            false,
            PunctuationMode::KeepOriginal,
            VerticalOrder::RightToLeft,
        );
        let lower = joined.to_ascii_lowercase();
        assert!(
            lower.contains("swiftpin") || lower.contains("hello") || lower.contains("windows"),
            "Expected recognized text to contain rendered words, got: {joined:?}"
        );
    }

    #[test]
    fn live_winrt_ocr_bgra_and_invalid_dimensions() {
        let engine = WinRtOcrEngine::new();
        let empty = RgbaFrame::from_vec(0, 0, 0, Vec::new()).unwrap();
        assert!(matches!(
            engine.recognize(&empty, None),
            Err(OcrError::InvalidImageSize {
                width: 0,
                height: 0
            })
        ));

        let frame = render_text_bitmap_gdi(
            480,
            120,
            &[("Rust Native OCR", 24, 32, 34)],
            (255, 255, 255),
            (0, 0, 0),
        )
        .unwrap();
        let bgra = frame.to_bgra();
        let res = engine.recognize_bgra(&bgra, None).expect("BGRA OCR");
        assert!(!res.blocks.is_empty());
    }

    #[test]
    fn pixpin_post_processing_modes_and_vertical_order() {
        let ocr = OcrResult {
            language_tag: "zh-Hans-CN".into(),
            image_width: 600,
            image_height: 300,
            blocks: vec![
                OcrBlock {
                    bounds: RectF::new(10.0, 10.0, 300.0, 50.0),
                    lines: vec![
                        OcrLine {
                            text: "Hello world".into(),
                            bounds: RectF::new(10.0, 10.0, 200.0, 20.0),
                            words: vec![],
                            is_vertical: false,
                        },
                        OcrLine {
                            text: "from Rust.".into(),
                            bounds: RectF::new(10.0, 34.0, 200.0, 20.0),
                            words: vec![],
                            is_vertical: false,
                        },
                    ],
                },
                OcrBlock {
                    bounds: RectF::new(10.0, 90.0, 300.0, 22.0),
                    lines: vec![OcrLine {
                        text: "你好，世界！".into(),
                        bounds: RectF::new(10.0, 90.0, 200.0, 22.0),
                        words: vec![],
                        is_vertical: false,
                    }],
                },
            ],
        };

        assert_eq!(
            post_process_ocr_text(
                &ocr,
                OcrLayoutMode::SmartParagraph,
                false,
                PunctuationMode::HalfWidthAscii,
                VerticalOrder::RightToLeft,
            ),
            "Hello world from Rust.\n你好,世界!"
        );

        assert_eq!(
            post_process_ocr_text(
                &ocr,
                OcrLayoutMode::MergeLines,
                true,
                PunctuationMode::FullWidthCjk,
                VerticalOrder::RightToLeft,
            ),
            "HelloworldfromRust。你好，世界！"
        );

        let vert_ocr = OcrResult {
            language_tag: "zh-Hant".into(),
            image_width: 200,
            image_height: 300,
            blocks: vec![OcrBlock {
                bounds: RectF::new(20.0, 10.0, 100.0, 200.0),
                lines: vec![
                    OcrLine {
                        text: "左列".into(),
                        bounds: RectF::new(20.0, 10.0, 24.0, 120.0),
                        words: vec![],
                        is_vertical: true,
                    },
                    OcrLine {
                        text: "右列".into(),
                        bounds: RectF::new(80.0, 10.0, 24.0, 120.0),
                        words: vec![],
                        is_vertical: true,
                    },
                ],
            }],
        };

        assert_eq!(
            post_process_ocr_text(
                &vert_ocr,
                OcrLayoutMode::PreserveLines,
                false,
                PunctuationMode::KeepOriginal,
                VerticalOrder::RightToLeft,
            ),
            "右列\n左列"
        );
        assert_eq!(
            post_process_ocr_text(
                &vert_ocr,
                OcrLayoutMode::PreserveLines,
                false,
                PunctuationMode::KeepOriginal,
                VerticalOrder::LeftToRight,
            ),
            "左列\n右列"
        );
    }

    #[test]
    fn live_winrt_ocr_cjk_spacing_cleanup() {
        let engine = WinRtOcrEngine::new();
        let langs = engine.available_languages().expect("available languages");
        let Some(zh_lang) = langs
            .iter()
            .find(|l| l.to_ascii_lowercase().starts_with("zh"))
            .map(String::as_str)
        else {
            return;
        };

        let frame = render_text_bitmap_gdi(
            560,
            130,
            &[("瞬贴离线文字识别引擎", 28, 36, 40)],
            (255, 255, 255),
            (10, 10, 10),
        )
        .unwrap();
        let res = engine
            .recognize(&frame, Some(zh_lang))
            .expect("live Chinese WinRT OCR");
        let text = post_process_ocr_text(
            &res,
            OcrLayoutMode::PreserveLines,
            false,
            PunctuationMode::KeepOriginal,
            VerticalOrder::RightToLeft,
        );
        assert!(
            !text.contains("瞬 贴") && !text.is_empty(),
            "Expected CJK artificial spaces stripped, got: {text:?}"
        );
    }
}
