//! Built-in offline Windows WinRT OCR engine (`Windows.Media.Ocr.OcrEngine`).
//!
//! Zero binary bloat & zero idle RAM: `WinRtOcrEngine` holds no persistent COM/WinRT objects;
//! every call lazily initializes WinRT/COM on the calling thread (via RAII guard), applies
//! adaptive 2× Catmull-Rom upscaling + 20 px border-matched padding + mild contrast normalization
//! for small/low-DPI crops directly in BGRA8, runs `RecognizeAsync().join()`, remaps every word
//! & line bounding box back to exact original crop coordinates, and drops all handles immediately.

use core_types::{
    BgraFrame, OcrBackend, OcrBlock, OcrError, OcrLayoutMode, OcrLine, OcrResult, OcrWord,
    PhysicalRect, PunctuationMode, RectF, RgbaFrame, VerticalOrder,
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

/// Border padding added around crops before WinRT OCR to prevent edge-character clipping.
const OCR_BORDER_PAD_PX: u32 = 20;
/// Maximum working dimension when adaptive 2× upscaling is applied.
const OCR_UPSCALE_MAX_DIM: u32 = 4096;

/// Exact bidirectional mapping between a recognized OCR word (or fallback line when `words` is
/// empty) and its UTF-16 code-unit range `[utf16_start, utf16_end)` inside the formatted string
/// produced by [`format_ocr_with_spans`].
///
/// UTF-16 offsets match Win32 `EM_SETSEL` / `EM_GETSEL` and DirectWrite `DWRITE_TEXT_RANGE`
/// indices directly, even in the presence of CJK text, repeated words, or astral emoji.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcrTextSpan {
    pub block_idx: usize,
    pub line_idx: usize,
    pub word_idx: usize,
    pub utf16_start: usize,
    pub utf16_end: usize,
    pub bounds: PhysicalRect,
}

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

    /// Recognizes text directly from a native DXGI/D2D `BgraFrame` without any RGBA↔BGRA swap.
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

// ============================================================================
// Adaptive 2× Catmull-Rom Upscaling + Border-Matched Padding + Contrast Polish
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct PreprocessedOcrBitmap {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub pad: u32,
    pub luma_span: u8,
}

/// Decides `(scale, pad)` for WinRT OCR preprocessing:
/// - Small/low-DPI crops (`width < 640 || height < 240`) get 2× Catmull-Rom upscaling when
///   resulting dimensions stay within `4096` (and `max_dim`).
/// - Always adds a `20 px` border-matched margin when dimensions permit so edge glyphs are never
///   clipped by WinRT OCR.
pub(crate) fn choose_ocr_preprocess_params(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let want_upscale = width < 640 || height < 240;
    let cap = max_dim.min(OCR_UPSCALE_MAX_DIM);
    let pad = OCR_BORDER_PAD_PX;

    if want_upscale
        && width
            .saturating_mul(2)
            .saturating_add(pad.saturating_mul(2))
            <= cap
        && height
            .saturating_mul(2)
            .saturating_add(pad.saturating_mul(2))
            <= cap
    {
        return (2, pad);
    }

    if width.saturating_add(pad.saturating_mul(2)) <= max_dim
        && height.saturating_add(pad.saturating_mul(2)) <= max_dim
    {
        (1, pad)
    } else {
        (1, 0)
    }
}

/// Converts raw BGRA8 or RGBA8 input directly into a tight BGRA8 working buffer (zero double-swap
/// for `BgraFrame`, alpha-polarity aware compositing for translucent `RgbaFrame`), then applies
/// adaptive 2× exact fixed-point Catmull-Rom upscaling, mild contrast normalization (only when
/// dynamic range is compressed), and border-matched padding.
pub(crate) fn preprocess_for_ocr(
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    is_bgra: bool,
    max_dim: u32,
) -> PreprocessedOcrBitmap {
    let w = width as usize;
    let h = height as usize;
    let stride_usize = stride as usize;
    let row_bytes = w * 4;

    // Step 1: Build tight BGRA8 source plane directly (no BGRA -> RGBA -> BGRA round-trip!).
    let mut src_bgra = vec![0u8; w * h * 4];
    if is_bgra {
        for y in 0..h {
            let src_row = &data[y * stride_usize..y * stride_usize + row_bytes];
            let dst_row = &mut src_bgra[y * row_bytes..(y + 1) * row_bytes];
            dst_row.copy_from_slice(src_row);
            // Force alpha = 255 for uniform processing (GDI bitmaps may carry alpha=0).
            for px in dst_row.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
    } else {
        // Detect if frame has translucent pixels; pick light/dark backing based on opaque luma.
        let backing = detect_rgba_alpha_backing(data, w, h, stride_usize);
        for y in 0..h {
            let src_row = &data[y * stride_usize..y * stride_usize + row_bytes];
            let dst_row = &mut src_bgra[y * row_bytes..(y + 1) * row_bytes];
            match backing {
                None => {
                    // Opaque fast path (or all-zero GDI alpha): direct RGBA -> BGRA swap.
                    for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                        d[3] = 255;
                    }
                }
                Some([bb, bg, br]) => {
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
                            d[0] = ((s[2] as u16 * af + bb as u16 * inv + 127) / 255) as u8;
                            d[1] = ((s[1] as u16 * af + bg as u16 * inv + 127) / 255) as u8;
                            d[2] = ((s[0] as u16 * af + br as u16 * inv + 127) / 255) as u8;
                            d[3] = 255;
                        }
                    }
                }
            }
        }
    }

    // Step 2: Estimate luma dynamic range (p05..p95) and apply mild contrast stretch ONLY when
    // contrast is compressed (`p95 - p05 < 110`).
    let (p05, p95) = estimate_luma_percentiles_bgra(&src_bgra, w, h);
    let luma_span = p95.saturating_sub(p05);
    if luma_span < 110 && luma_span >= 8 {
        let mut lut = [0u8; 256];
        let denom = luma_span as f32;
        for (i, slot) in lut.iter_mut().enumerate() {
            let t = ((i as f32 - p05 as f32) / denom).clamp(0.0, 1.0);
            *slot = (12.0 + t * 233.0).round().clamp(0.0, 255.0) as u8;
        }
        for px in src_bgra.chunks_exact_mut(4) {
            px[0] = lut[px[0] as usize];
            px[1] = lut[px[1] as usize];
            px[2] = lut[px[2] as usize];
        }
    }

    // Step 3: Sample median border BGRA color from outer 2px strip so padding matches dark or light UI.
    let border_bgra = sample_border_median_bgra(&src_bgra, w, h);

    // Step 4: Adaptive 2× Catmull-Rom upscaling + 20px border-matched padding.
    let (scale, pad) = choose_ocr_preprocess_params(width, height, max_dim);
    let scaled_w = w * (scale as usize);
    let scaled_h = h * (scale as usize);
    let out_w = scaled_w + (pad as usize) * 2;
    let out_h = scaled_h + (pad as usize) * 2;

    let mut out = vec![0u8; out_w * out_h * 4];
    if pad > 0 {
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&border_bgra);
        }
    }

    if scale == 2 {
        upscale_2x_catmull_rom_bgra_into(&src_bgra, w, h, &mut out, out_w, pad as usize);
    } else {
        let pad_u = pad as usize;
        for y in 0..h {
            let src_row = &src_bgra[y * row_bytes..(y + 1) * row_bytes];
            let dst_off = ((y + pad_u) * out_w + pad_u) * 4;
            out[dst_off..dst_off + row_bytes].copy_from_slice(src_row);
        }
    }

    PreprocessedOcrBitmap {
        bgra: out,
        width: out_w as u32,
        height: out_h as u32,
        scale,
        pad,
        luma_span,
    }
}

/// Returns `Some([b, g, r])` compositing background when RGBA has genuine translucency, or `None`
/// when all pixels are opaque (or all alpha == 0 from GDI).
fn detect_rgba_alpha_backing(data: &[u8], w: usize, h: usize, stride: usize) -> Option<[u8; 3]> {
    let step_x = (w / 48).max(1);
    let step_y = (h / 48).max(1);
    let mut opaque_count = 0usize;
    let mut translucent_count = 0usize;
    let mut opaque_luma_sum = 0u64;

    let mut y = 0;
    while y < h {
        let row = &data[y * stride..y * stride + w * 4];
        let mut x = 0;
        while x < w {
            let off = x * 4;
            let a = row[off + 3];
            if a == 255 {
                opaque_count += 1;
                let luma = (77 * row[off] as u64 + 150 * row[off + 1] as u64 + 29 * row[off + 2] as u64) >> 8;
                opaque_luma_sum += luma;
            } else {
                translucent_count += 1;
            }
            x += step_x;
        }
        y += step_y;
    }

    if translucent_count == 0 || opaque_count == 0 {
        return None;
    }
    let mean_luma = opaque_luma_sum / (opaque_count as u64);
    if mean_luma > 175 {
        // Light text on transparent background -> composite over dark #181A20 (BGRA: 32, 26, 24).
        Some([32, 26, 24])
    } else {
        // Dark/normal text on transparent background -> composite over crisp white.
        Some([255, 255, 255])
    }
}

fn estimate_luma_percentiles_bgra(bgra: &[u8], w: usize, h: usize) -> (u8, u8) {
    let mut hist = [0u32; 256];
    let step_x = (w / 64).max(1);
    let step_y = (h / 64).max(1);
    let mut total = 0u32;

    let mut y = 0;
    while y < h {
        let row_off = y * w * 4;
        let mut x = 0;
        while x < w {
            let off = row_off + x * 4;
            let b = bgra[off] as u32;
            let g = bgra[off + 1] as u32;
            let r = bgra[off + 2] as u32;
            let luma = ((77 * r + 150 * g + 29 * b + 128) >> 8) as usize;
            hist[luma.min(255)] += 1;
            total += 1;
            x += step_x;
        }
        y += step_y;
    }

    if total == 0 {
        return (0, 255);
    }
    let t05 = (total / 20).max(1);
    let t95 = total.saturating_sub(total / 20).max(1);
    let mut acc = 0u32;
    let mut p05 = 0u8;
    let mut p95 = 255u8;
    let mut found_05 = false;
    for (val, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if !found_05 && acc >= t05 {
            p05 = val as u8;
            found_05 = true;
        }
        if acc >= t95 {
            p95 = val as u8;
            break;
        }
    }
    (p05, p95)
}

fn sample_border_median_bgra(bgra: &[u8], w: usize, h: usize) -> [u8; 4] {
    if w == 0 || h == 0 {
        return [255, 255, 255, 255];
    }
    let step_x = (w / 128).max(1);
    let step_y = (h / 128).max(1);
    let mut bs = Vec::with_capacity(512);
    let mut gs = Vec::with_capacity(512);
    let mut rs = Vec::with_capacity(512);

    let mut push = |x: usize, y: usize| {
        let off = (y * w + x) * 4;
        bs.push(bgra[off]);
        gs.push(bgra[off + 1]);
        rs.push(bgra[off + 2]);
    };

    for row_y in [0, 1.min(h - 1), h.saturating_sub(2), h - 1] {
        let mut x = 0;
        while x < w {
            push(x, row_y);
            x += step_x;
        }
    }
    for col_x in [0, 1.min(w - 1), w.saturating_sub(2), w - 1] {
        let mut y = 0;
        while y < h {
            push(col_x, y);
            y += step_y;
        }
    }

    bs.sort_unstable();
    gs.sort_unstable();
    rs.sort_unstable();
    let mid = bs.len() / 2;
    [bs[mid], gs[mid], rs[mid], 255]
}

/// Exact fixed-point separable 2× Catmull-Rom cubic upscaler with pixel-center alignment
/// (`src = (dst + 0.5) / 2.0 - 0.5`), writing directly into the padded interior of `dst`.
///
/// Exact Catmull-Rom rational weights (denominator 128):
/// - Even output (`dst = 2*i`, phase `-0.25` from `i`): `[-3, 29, 111, -9]` on `[i-2, i-1, i, i+1]`?
///   Wait: let's keep exact symmetry around pixel `i`:
///   - `dst = 2*i` lies at `src = i - 0.25` (distance `0.25` left of `i`, `0.75` right of `i-1`):
///     samples `[i-1, i, i+1, i-2]` -> ordered `[i-2, i-1, i, i+1]` with distances `[1.75, 0.75, 0.25, 1.25]`:
///     weights `[-3, 29, 111, -9] / 128`.
///   - `dst = 2*i + 1` lies at `src = i + 0.25` (distance `0.25` right of `i`, `0.75` left of `i+1`):
///     ordered `[i-1, i, i+1, i+2]` with distances `[1.25, 0.25, 0.75, 1.75]`:
///     weights `[-9, 111, 29, -3] / 128`.
fn upscale_2x_catmull_rom_bgra_into(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst: &mut [u8],
    dst_w: usize,
    pad: usize,
) {
    let mid_w = src_w * 2;
    let mut horiz = vec![0u8; mid_w * src_h * 4];

    // Pass 1: Horizontal 2× Catmull-Rom (`src_w × src_h` -> `mid_w × src_h`).
    let max_x = src_w - 1;
    for y in 0..src_h {
        let srow = &src[y * src_w * 4..(y + 1) * src_w * 4];
        let hrow = &mut horiz[y * mid_w * 4..(y + 1) * mid_w * 4];
        for i in 0..src_w {
            let xm2 = i.saturating_sub(2) * 4;
            let xm1 = i.saturating_sub(1) * 4;
            let x0 = i * 4;
            let xp1 = (i + 1).min(max_x) * 4;
            let xp2 = (i + 2).min(max_x) * 4;

            let d_even = (i * 2) * 4;
            let d_odd = d_even + 4;
            for c in 0..3 {
                let v_even = -3 * srow[xm2 + c] as i32
                    + 29 * srow[xm1 + c] as i32
                    + 111 * srow[x0 + c] as i32
                    - 9 * srow[xp1 + c] as i32;
                hrow[d_even + c] = ((v_even + 64) >> 7).clamp(0, 255) as u8;

                let v_odd = -9 * srow[xm1 + c] as i32
                    + 111 * srow[x0 + c] as i32
                    + 29 * srow[xp1 + c] as i32
                    - 3 * srow[xp2 + c] as i32;
                hrow[d_odd + c] = ((v_odd + 64) >> 7).clamp(0, 255) as u8;
            }
            hrow[d_even + 3] = 255;
            hrow[d_odd + 3] = 255;
        }
    }

    // Pass 2: Vertical 2× Catmull-Rom (`mid_w × src_h` -> padded interior of `dst`).
    let max_y = src_h - 1;
    let mid_row_bytes = mid_w * 4;
    for j in 0..src_h {
        let ym2 = j.saturating_sub(2) * mid_row_bytes;
        let ym1 = j.saturating_sub(1) * mid_row_bytes;
        let y0 = j * mid_row_bytes;
        let yp1 = (j + 1).min(max_y) * mid_row_bytes;
        let yp2 = (j + 2).min(max_y) * mid_row_bytes;

        let rm2 = &horiz[ym2..ym2 + mid_row_bytes];
        let rm1 = &horiz[ym1..ym1 + mid_row_bytes];
        let r0 = &horiz[y0..y0 + mid_row_bytes];
        let rp1 = &horiz[yp1..yp1 + mid_row_bytes];
        let rp2 = &horiz[yp2..yp2 + mid_row_bytes];

        let dst_even_off = ((pad + j * 2) * dst_w + pad) * 4;
        let dst_odd_off = ((pad + j * 2 + 1) * dst_w + pad) * 4;

        let (before_odd, from_odd) = dst.split_at_mut(dst_odd_off);
        let d_even_row = &mut before_odd[dst_even_off..dst_even_off + mid_row_bytes];
        let d_odd_row = &mut from_odd[..mid_row_bytes];

        for k in 0..mid_w {
            let o = k * 4;
            for c in 0..3 {
                let v_even = -3 * rm2[o + c] as i32
                    + 29 * rm1[o + c] as i32
                    + 111 * r0[o + c] as i32
                    - 9 * rp1[o + c] as i32;
                d_even_row[o + c] = ((v_even + 64) >> 7).clamp(0, 255) as u8;

                let v_odd = -9 * rm1[o + c] as i32
                    + 111 * r0[o + c] as i32
                    + 29 * rp1[o + c] as i32
                    - 3 * rp2[o + c] as i32;
                d_odd_row[o + c] = ((v_odd + 64) >> 7).clamp(0, 255) as u8;
            }
            d_even_row[o + 3] = 255;
            d_odd_row[o + 3] = 255;
        }
    }
}

/// Maps a WinRT OCR bounding rectangle from preprocessed `(scale, pad)` pixel coordinates back to
/// exact original crop coordinates clamped within `[0..orig_w, 0..orig_h]`.
pub(crate) fn remap_rect_from_preprocessed(
    rect: RectF,
    pad: u32,
    scale: u32,
    orig_w: u32,
    orig_h: u32,
) -> RectF {
    let s = (scale.max(1)) as f32;
    let p = pad as f32;
    let max_w = orig_w as f32;
    let max_h = orig_h as f32;
    let x1 = ((rect.x - p) / s).clamp(0.0, max_w);
    let y1 = ((rect.y - p) / s).clamp(0.0, max_h);
    let x2 = ((rect.right() - p) / s).clamp(x1, max_w);
    let y2 = ((rect.bottom() - p) / s).clamp(y1, max_h);
    let rw = (x2 - x1).max(0.5).min((max_w - x1).max(0.0));
    let rh = (y2 - y1).max(0.5).min((max_h - y1).max(0.0));
    RectF::new(x1, y1, rw, rh)
}

fn run_winrt_ocr_on_bgra(
    engine: &OcrEngine,
    bgra: &[u8],
    width: u32,
    height: u32,
    pad: u32,
    scale: u32,
    orig_w: u32,
    orig_h: u32,
) -> Result<Vec<OcrLine>, OcrError> {
    let total_bytes = bgra.len();
    let total_bytes_u32 =
        u32::try_from(total_bytes).map_err(|_| OcrError::InvalidImageSize { width, height })?;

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
        dst.copy_from_slice(bgra);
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

    let lines = extract_lines_from_winrt(&winrt_result, pad, scale, orig_w, orig_h)?;
    let _ = bitmap.Close();
    Ok(lines)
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
    let _total_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or(OcrError::InvalidImageSize { width, height })?;
    if (stride as usize) < row_bytes
        || data.len() < (stride as usize).saturating_mul(height as usize)
    {
        return Err(OcrError::InvalidImageSize { width, height });
    }

    let (engine, resolved_lang) = create_engine_for_language(language_tag)?;
    let is_bgra = pixel_format == BitmapPixelFormat::Bgra8;
    let mut prep = preprocess_for_ocr(data, width, height, stride, is_bgra, max_dim);

    let mut raw_lines = run_winrt_ocr_on_bgra(
        &engine,
        &prep.bgra,
        prep.width,
        prep.height,
        prep.pad,
        prep.scale,
        width,
        height,
    )?;

    // Smart empty-result retry: if WinRT returned 0 lines on a non-blank image (e.g., neon or
    // colored text on dark backgrounds), invert luminance once and retry.
    if raw_lines.is_empty() && prep.luma_span >= 24 {
        for px in prep.bgra.chunks_exact_mut(4) {
            px[0] = 255u8.saturating_sub(px[0]);
            px[1] = 255u8.saturating_sub(px[1]);
            px[2] = 255u8.saturating_sub(px[2]);
        }
        if let Ok(inv_lines) = run_winrt_ocr_on_bgra(
            &engine,
            &prep.bgra,
            prep.width,
            prep.height,
            prep.pad,
            prep.scale,
            width,
            height,
        ) && !inv_lines.is_empty()
        {
            raw_lines = inv_lines;
        }
    }

    let blocks = group_lines_into_blocks(raw_lines);

    Ok(OcrResult {
        language_tag: resolved_lang,
        image_width: width,
        image_height: height,
        blocks,
    })
}

fn extract_lines_from_winrt(
    winrt_result: &windows::Media::Ocr::OcrResult,
    pad: u32,
    scale: u32,
    orig_w: u32,
    orig_h: u32,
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
            let raw_rect = match wword.BoundingRect() {
                Ok(r) => RectF::new(r.X, r.Y, r.Width.max(0.0), r.Height.max(0.0)),
                Err(_) => RectF::default(),
            };
            let rect = remap_rect_from_preprocessed(raw_rect, pad, scale, orig_w, orig_h);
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

// ============================================================================
// Smart Gap-Aware CJK/Latin Spacing
// ============================================================================

fn is_cjk_ideograph_or_kana(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x2FFF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xAC00..=0xD7AF
    )
}

fn is_cjk_punct(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x303F | 0xFF00..=0xFFEF
    )
}

fn is_cjk_char(c: char) -> bool {
    is_cjk_ideograph_or_kana(c) || is_cjk_punct(c)
}

/// Gap-aware word spacer combining Unicode script class + WinRT bounding-box gap:
/// - Strips artificial WinRT spaces between CJK glyphs (`瞬 贴` -> `瞬贴`), preserving only
///   intentional wide column gaps (`gap > 0.95 * line_height`).
/// - Preserves genuine spaces between CJK and Latin/digits (`中文 word 中文`) when the visual box
///   gap exceeds `0.14 * line_height`.
/// - Keeps spaces between Latin/numeric tokens while suppressing around tight brackets/punctuation.
pub(crate) fn needs_word_space_smart(
    prev_word: &OcrWord,
    next_word: &OcrWord,
    line_height: f32,
) -> bool {
    let Some(lc) = prev_word.text.chars().last() else {
        return false;
    };
    let Some(rc) = next_word.text.chars().next() else {
        return false;
    };
    if lc.is_whitespace() || rc.is_whitespace() {
        return false;
    }

    let l_cjk = is_cjk_ideograph_or_kana(lc);
    let r_cjk = is_cjk_ideograph_or_kana(rc);
    let l_cjk_p = is_cjk_punct(lc);
    let r_cjk_p = is_cjk_punct(rc);

    let has_boxes = prev_word.bounds.width > 0.0 && next_word.bounds.width > 0.0;
    let gap = next_word.bounds.x - prev_word.bounds.right();
    let lh = line_height.max(8.0);

    // 1. CJK <-> CJK or CJK punctuation: always strip WinRT's artificial space unless wide column gap.
    if (l_cjk && r_cjk) || l_cjk_p || r_cjk_p {
        return has_boxes && gap > lh * 0.95;
    }

    // 2. Mixed CJK <-> Latin/Digit (`中文 word 中文`): preserve space when visual gap exists.
    if l_cjk != r_cjk {
        if has_boxes {
            return gap > lh * 0.14;
        }
        return false;
    }

    // 3. Latin/Digit <-> Latin/Digit: suppress around tight brackets/punctuation.
    if matches!(lc, '(' | '[' | '{' | '/' | '\\' | '`' | '@' | '#') {
        return false;
    }
    if matches!(rc, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '%') {
        return false;
    }
    true
}

/// Joins WinRT `OcrWord`s using gap-aware CJK/Latin spacing.
pub(crate) fn reconstruct_line_text(words: &[OcrWord]) -> String {
    if words.is_empty() {
        return String::new();
    }
    let line_h = median_f32(words.iter().map(|w| w.bounds.height)).max(10.0);
    let mut out = String::new();
    for (idx, w) in words.iter().enumerate() {
        if idx > 0 && needs_word_space_smart(&words[idx - 1], w, line_h) {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

/// Text-only word spacer for joining lines across breaks (when no single horizontal word gap applies).
pub(crate) fn needs_line_join_space(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().last() else {
        return false;
    };
    let Some(rc) = right.chars().next() else {
        return false;
    };
    if lc.is_whitespace() || rc.is_whitespace() {
        return false;
    }
    let l_cjk = is_cjk_char(lc);
    let r_cjk = is_cjk_char(rc);
    if l_cjk && r_cjk {
        return false;
    }
    if is_cjk_punct(lc) || is_cjk_punct(rc) {
        return false;
    }
    // Mixed CJK <-> Latin/Digit across wrapped lines: keep a clean space between CJK and Latin words.
    if l_cjk != r_cjk {
        return lc.is_ascii_alphanumeric() || rc.is_ascii_alphanumeric();
    }
    if matches!(lc, '(' | '[' | '{' | '/' | '\\' | '`' | '@' | '#') {
        return false;
    }
    if matches!(rc, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '%') {
        return false;
    }
    true
}

fn median_f32(iter: impl Iterator<Item = f32>) -> f32 {
    let mut vals: Vec<f32> = iter.filter(|v| v.is_finite() && *v > 0.0).collect();
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    vals[vals.len() / 2]
}

// ============================================================================
// Recursive XY-Cut Multi-Column Ordering & Block Grouping
// ============================================================================

/// Orders horizontal OCR items (lines or blocks) in true multi-column reading order via
/// recursive XY-Cut: full-width headers first, then left column top-to-bottom, right column
/// top-to-bottom, and full-width footers last.
pub(crate) fn xy_cut_order_indices(rects: &[RectF]) -> Vec<usize> {
    let median_h = median_f32(rects.iter().map(|r| r.height)).max(10.0);
    xy_cut_order_indices_with_h(rects, median_h)
}

/// Like [`xy_cut_order_indices`] but uses an explicit reference line height `ref_line_h` for
/// column-gutter thresholds (critical when ordering tall multi-line `OcrBlock`s!).
pub(crate) fn xy_cut_order_indices_with_h(rects: &[RectF], ref_line_h: f32) -> Vec<usize> {
    if rects.len() <= 1 {
        return (0..rects.len()).collect();
    }
    let parts = xy_cut_partition_indices(rects, ref_line_h.max(10.0));
    let mut out = Vec::with_capacity(rects.len());
    for part in parts {
        out.extend(part);
    }
    out
}

/// Partitions horizontal OCR items into leaf XY-Cut reading-order zones (e.g., full-width header,
/// left column, right column, full-width footer), each internally sorted top-to-bottom.
fn xy_cut_partition_indices(rects: &[RectF], ref_line_h: f32) -> Vec<Vec<usize>> {
    if rects.is_empty() {
        return Vec::new();
    }
    let all: Vec<usize> = (0..rects.len()).collect();
    let mut zones = Vec::new();
    xy_cut_partition_recurse(rects, &all, ref_line_h.max(10.0), 0, &mut zones);
    zones
}

fn xy_cut_partition_recurse(
    rects: &[RectF],
    indices: &[usize],
    median_h: f32,
    depth: usize,
    zones: &mut Vec<Vec<usize>>,
) {
    if indices.is_empty() {
        return;
    }
    if indices.len() == 1 || depth >= 8 {
        let mut sorted = Vec::with_capacity(indices.len());
        append_sorted_single_column(rects, indices, &mut sorted);
        zones.push(sorted);
        return;
    }

    // 1. Attempt a clean vertical X-gutter cut splitting non-overlapping columns.
    if let Some((left, right)) = find_clean_x_cut(rects, indices, median_h) {
        xy_cut_partition_recurse(rects, &left, median_h, depth + 1, zones);
        xy_cut_partition_recurse(rects, &right, median_h, depth + 1, zones);
        return;
    }

    // 2. If full-width headers/footers bridge the X-gutter, attempt a horizontal Y-band split so
    //    any multi-column middle region can still be X-cut cleanly!
    if let Some(y_bands) = find_y_bands_for_multicolumn(rects, indices, median_h) {
        for band in y_bands {
            xy_cut_partition_recurse(rects, &band, median_h, depth + 1, zones);
        }
        return;
    }

    // 3. Base case: single column, top-to-bottom with same-row left-to-right tie-breaking.
    let mut sorted = Vec::with_capacity(indices.len());
    append_sorted_single_column(rects, indices, &mut sorted);
    zones.push(sorted);
}

fn find_clean_x_cut(
    rects: &[RectF],
    indices: &[usize],
    median_h: f32,
) -> Option<(Vec<usize>, Vec<usize>)> {
    if indices.len() < 4 {
        return None;
    }
    let mut x_intervals: Vec<(f32, f32)> = indices
        .iter()
        .map(|&i| (rects[i].x, rects[i].right()))
        .collect();
    x_intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));

    let min_gutter = median_h * 2.2;
    let mut cur_max_x = x_intervals[0].1;
    let mut best_split_x: Option<(f32, f32)> = None; // (gap_width, split_mid_x)

    for &(start, end) in &x_intervals[1..] {
        let gap = start - cur_max_x;
        if gap >= min_gutter {
            let split_x = (cur_max_x + start) * 0.5;
            if best_split_x.is_none_or(|(best_gap, _)| gap > best_gap) {
                best_split_x = Some((gap, split_x));
            }
        }
        cur_max_x = cur_max_x.max(end);
    }

    let (_, split_x) = best_split_x?;
    let mut left = Vec::new();
    let mut right = Vec::new();
    for &i in indices {
        if rects[i].right() <= split_x {
            left.push(i);
        } else if rects[i].x >= split_x {
            right.push(i);
        } else {
            return None;
        }
    }

    // Require at least 2 lines/items per column AND vertical Y-overlap between left & right columns
    // (avoids mistaking a single stepped indented paragraph for two columns).
    if left.len() < 2 || right.len() < 2 {
        return None;
    }
    let left_y0 = left.iter().map(|&i| rects[i].y).fold(f32::INFINITY, f32::min);
    let left_y1 = left
        .iter()
        .map(|&i| rects[i].bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    let right_y0 = right
        .iter()
        .map(|&i| rects[i].y)
        .fold(f32::INFINITY, f32::min);
    let right_y1 = right
        .iter()
        .map(|&i| rects[i].bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    let y_overlap = left_y1.min(right_y1) - left_y0.max(right_y0);
    if y_overlap <= 0.0 {
        return None;
    }

    Some((left, right))
}

fn find_y_bands_for_multicolumn(
    rects: &[RectF],
    indices: &[usize],
    median_h: f32,
) -> Option<Vec<Vec<usize>>> {
    if indices.len() < 5 {
        return None;
    }
    let min_x = indices
        .iter()
        .map(|&i| rects[i].x)
        .fold(f32::INFINITY, f32::min);
    let max_x = indices
        .iter()
        .map(|&i| rects[i].right())
        .fold(f32::NEG_INFINITY, f32::max);
    let span_x = (max_x - min_x).max(1.0);

    // Check if there are any wide/bridging lines AND narrower lines; otherwise Y-band split isn't needed.
    let has_wide = indices.iter().any(|&i| rects[i].width > span_x * 0.55);
    let narrow_count = indices
        .iter()
        .filter(|&&i| rects[i].width <= span_x * 0.48)
        .count();
    if !has_wide || narrow_count < 4 {
        return None;
    }

    // Sort by Y and split at clean horizontal gaps where no rect straddles the cut.
    let mut by_y: Vec<usize> = indices.to_vec();
    by_y.sort_by(|&a, &b| {
        rects[a]
            .y
            .partial_cmp(&rects[b].y)
            .unwrap_or(Ordering::Equal)
    });

    let mut bands: Vec<Vec<usize>> = Vec::new();
    let mut cur_band = vec![by_y[0]];
    let mut cur_max_y = rects[by_y[0]].bottom();
    let min_y_gap = median_h * 0.45;

    for &idx in &by_y[1..] {
        if rects[idx].y - cur_max_y >= min_y_gap {
            bands.push(std::mem::take(&mut cur_band));
        }
        cur_max_y = cur_max_y.max(rects[idx].bottom());
        cur_band.push(idx);
    }
    if !cur_band.is_empty() {
        bands.push(cur_band);
    }

    // Only accept the Y-band split if at least one resulting band actually contains a clean X-cut!
    if bands.len() >= 2
        && bands
            .iter()
            .any(|b| find_clean_x_cut(rects, b, median_h).is_some())
    {
        Some(bands)
    } else {
        None
    }
}

fn append_sorted_single_column(rects: &[RectF], indices: &[usize], out: &mut Vec<usize>) {
    let mut sorted = indices.to_vec();
    sorted.sort_by(|&a, &b| {
        let ra = rects[a];
        let rb = rects[b];
        let min_h = ra.height.min(rb.height).max(8.0);
        if (ra.center().y - rb.center().y).abs() < min_h * 0.45 {
            ra.x.partial_cmp(&rb.x).unwrap_or(Ordering::Equal)
        } else {
            ra.y.partial_cmp(&rb.y).unwrap_or(Ordering::Equal)
        }
    });
    out.extend(sorted);
}

/// Groups raw OCR lines into logical `OcrBlock`s using XY-Cut multi-column ordering,
/// vertical spacing, horizontal alignment, font-size consistency, and vertical column clustering.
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

    // Partition horizontal lines into XY-Cut reading-order zones (headers, columns, footers) and
    // group lines strictly within each zone so column text never merges into a full-width title!
    if !horiz.is_empty() {
        let rects: Vec<RectF> = horiz.iter().map(|l| l.bounds).collect();
        let ref_line_h = median_f32(rects.iter().map(|r| r.height)).max(10.0);
        let zones = xy_cut_partition_indices(&rects, ref_line_h);
        let mut slots: Vec<Option<OcrLine>> = horiz.into_iter().map(Some).collect();

        for zone in zones {
            let mut zone_blocks: Vec<OcrBlock> = Vec::new();
            for idx in zone {
                let Some(line) = slots[idx].take() else {
                    continue;
                };
                let mut best_block: Option<usize> = None;
                let mut best_score = f32::INFINITY;

                for (bi, block) in zone_blocks.iter().enumerate() {
                    let Some(last) = block.lines.last() else {
                        continue;
                    };
                    if last.is_vertical {
                        continue;
                    }
                    let ref_h = last.bounds.height.max(line.bounds.height).max(10.0);
                    let min_h = last.bounds.height.min(line.bounds.height).max(1.0);
                    if ref_h / min_h > 1.45 {
                        continue;
                    }

                    let gap_y = line.bounds.y - last.bounds.bottom();
                    if gap_y < -ref_h * 0.4 || gap_y > ref_h * 0.90 {
                        continue;
                    }

                    let overlap_x = (block.bounds.right().min(line.bounds.right())
                        - block.bounds.x.max(line.bounds.x))
                    .max(0.0);
                    let left_diff = (line.bounds.x - block.bounds.x).abs();
                    let same_column = overlap_x > 0.0 || left_diff <= ref_h * 2.5;
                    if !same_column {
                        continue;
                    }

                    let indented_new_para = (line.bounds.x - block.bounds.x) > ref_h * 1.4
                        && ends_with_sentence_punct(&last.text);
                    if indented_new_para {
                        continue;
                    }

                    let same_row =
                        (line.bounds.center().y - last.bounds.center().y).abs() < ref_h * 0.45;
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
                    zone_blocks[bi].bounds = zone_blocks[bi].bounds.union(line.bounds);
                    zone_blocks[bi].lines.push(line);
                } else {
                    zone_blocks.push(OcrBlock {
                        bounds: line.bounds,
                        lines: vec![line],
                    });
                }
            }
            blocks.extend(zone_blocks);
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

    blocks
}

// ============================================================================
// Smart Paragraph Heuristics, Hyphen De-Wrap, and Bidirectional Span Mapping
// ============================================================================

fn ends_with_sentence_punct(text: &str) -> bool {
    text.trim_end()
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | ':' | '：' | ';'))
}

fn ends_with_continuation_punct(text: &str) -> bool {
    text.trim_end()
        .chars()
        .last()
        .is_some_and(|c| matches!(c, ',' | '，' | '、' | '-' | '—' | '(' | '（' | '《'))
}

pub(crate) fn starts_with_list_prefix(text: &str) -> bool {
    let t = text.trim_start();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with("•")
        || t.starts_with("·")
        || t.starts_with("▪")
        || t.starts_with("▸")
        || t.starts_with("— ")
        || t.starts_with("[ ]")
        || t.starts_with("[x]")
        || t.starts_with("[X]")
        || t.starts_with('（')
    {
        return true;
    }
    if let Some(first) = t.chars().next()
        && ('①'..='⑳').contains(&first)
    {
        return true;
    }
    // Match numbered lists like `1.`, `2)`, `12、` or `(1)`.
    if let Some(rest) = t.strip_prefix('(') {
        let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && rest.chars().nth(digits) == Some(')') {
            return true;
        }
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=3).contains(&digits) {
        if let Some(sep) = t.chars().nth(digits)
            && matches!(sep, '.' | ')' | '）' | '、')
        {
            // Reject decimal numbers like `3.14` (where `.` is immediately followed by a digit).
            if sep == '.'
                && t.chars()
                    .nth(digits + 1)
                    .is_some_and(|c| c.is_ascii_digit())
            {
                return false;
            }
            return true;
        }
    }
    false
}

/// Returns `true` if `prev_text` ends with an ASCII word hyphen (`[a-zA-Z]-`, NOT `--`) and
/// `curr_text` starts with a lowercase ASCII letter (`[a-z]`), indicating a hyphenated line wrap
/// (e.g., `"algo-"` + `"rithm"` -> `"algorithm"`).
pub(crate) fn should_dehyphenate(prev_text: &str, curr_text: &str) -> bool {
    let prev = prev_text.trim_end();
    let curr = curr_text.trim_start();
    let mut prev_chars = prev.chars().rev();
    let last = prev_chars.next();
    let second_last = prev_chars.next();
    let first_curr = curr.chars().next();
    last == Some('-')
        && second_last.is_some_and(|c| c.is_ascii_alphabetic())
        && first_curr.is_some_and(|c| c.is_ascii_lowercase())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineJoinAction {
    Newline,
    Space,
    Direct,
    Dehyphenate,
}

struct BlockLayoutMetrics {
    left: f32,
    width: f32,
    median_h: f32,
    median_gap: f32,
    line_count: usize,
}

fn compute_block_metrics(lines: &[&OcrLine]) -> BlockLayoutMetrics {
    let left = lines
        .iter()
        .map(|l| l.bounds.x)
        .fold(f32::INFINITY, f32::min);
    let right = lines
        .iter()
        .map(|l| l.bounds.right())
        .fold(f32::NEG_INFINITY, f32::max);
    let width = if right.is_finite() && left.is_finite() {
        (right - left).max(1.0)
    } else {
        1.0
    };
    let median_h = median_f32(lines.iter().map(|l| l.bounds.height)).max(12.0);
    let median_gap = median_f32(
        lines
            .windows(2)
            .map(|w| (w[1].bounds.y - w[0].bounds.bottom()).max(0.0)),
    );
    BlockLayoutMetrics {
        left: if left.is_finite() { left } else { 0.0 },
        width,
        median_h,
        median_gap,
        line_count: lines.len(),
    }
}

fn decide_line_join(
    prev: &OcrLine,
    curr: &OcrLine,
    metrics: &BlockLayoutMetrics,
    layout: OcrLayoutMode,
    remove_spaces: bool,
) -> LineJoinAction {
    match layout {
        OcrLayoutMode::PreserveLines => LineJoinAction::Newline,
        OcrLayoutMode::MergeLines => {
            if should_dehyphenate(&prev.text, &curr.text) {
                LineJoinAction::Dehyphenate
            } else if !remove_spaces && needs_line_join_space(&prev.text, &curr.text) {
                LineJoinAction::Space
            } else {
                LineJoinAction::Direct
            }
        }
        OcrLayoutMode::SmartParagraph => {
            let h = metrics.median_h;
            let gap_y = curr.bounds.y - prev.bounds.bottom();

            // 1. Large vertical gap between lines.
            if gap_y > h * 0.62 {
                return LineJoinAction::Newline;
            }
            if metrics.line_count >= 3
                && metrics.median_gap > 1.0
                && gap_y > metrics.median_gap * 1.45
                && gap_y > h * 0.35
            {
                return LineJoinAction::Newline;
            }

            // 2. Font-size / heading height jump.
            let prev_h = prev.bounds.height.max(1.0);
            let curr_h = curr.bounds.height.max(1.0);
            if prev_h.max(curr_h) / prev_h.min(curr_h) > 1.35 {
                return LineJoinAction::Newline;
            }

            // 3. First-line paragraph indentation (e.g. Chinese 2-char indent or English paragraph indent).
            let curr_indent = curr.bounds.x - metrics.left;
            let prev_indent = prev.bounds.x - metrics.left;
            if curr_indent > h * 1.25 && prev_indent < h * 0.6 {
                return LineJoinAction::Newline;
            }

            // 4. List / bullet / numbered item prefix.
            if starts_with_list_prefix(&curr.text) {
                return LineJoinAction::Newline;
            }

            // 5. Right-margin fill ratio + sentence punctuation heuristics.
            let fill_ratio = ((prev.bounds.right() - metrics.left) / metrics.width).clamp(0.0, 1.0);
            if fill_ratio < 0.84 && ends_with_sentence_punct(&prev.text) {
                return LineJoinAction::Newline;
            }
            if fill_ratio < 0.62 && !ends_with_continuation_punct(&prev.text) {
                return LineJoinAction::Newline;
            }

            // 6. Wrapped line continuation -> de-hyphenate or join cleanly.
            if should_dehyphenate(&prev.text, &curr.text) {
                LineJoinAction::Dehyphenate
            } else if !remove_spaces && needs_line_join_space(&prev.text, &curr.text) {
                LineJoinAction::Space
            } else {
                LineJoinAction::Direct
            }
        }
    }
}

/// Formats an [`OcrResult`] into clean copyable text AND returns an exact sorted `Vec<OcrTextSpan>`
/// mapping every word (or fallback line) to its exact `[utf16_start, utf16_end)` UTF-16 range and
/// original image `PhysicalRect` for 1:1 bidirectional highlighting in OCR & Pin windows.
pub fn format_ocr_with_spans(
    result: &OcrResult,
    layout: OcrLayoutMode,
    remove_spaces: bool,
    punctuation: PunctuationMode,
    vertical_order: VerticalOrder,
) -> (String, Vec<OcrTextSpan>) {
    if result.blocks.is_empty() {
        return (String::new(), Vec::new());
    }

    let has_vertical = result
        .blocks
        .iter()
        .any(|b| b.lines.iter().any(|l| l.is_vertical));

    let mut out = String::new();
    let mut utf16_pos = 0usize;
    let mut spans: Vec<OcrTextSpan> = Vec::new();
    let mut open_double = true;
    let mut open_single = true;

    let push_raw = |out: &mut String, utf16_pos: &mut usize, s: &str| {
        out.push_str(s);
        *utf16_pos += s.encode_utf16().count();
    };

    if has_vertical {
        let mut entries: Vec<(usize, usize, &OcrLine)> = Vec::new();
        for (bi, block) in result.blocks.iter().enumerate() {
            for (li, line) in block.lines.iter().enumerate() {
                entries.push((bi, li, line));
            }
        }
        entries.sort_by(|a, b| match vertical_order {
            VerticalOrder::RightToLeft => b
                .2
                .bounds
                .x
                .partial_cmp(&a.2.bounds.x)
                .unwrap_or(Ordering::Equal),
            VerticalOrder::LeftToRight => a
                .2
                .bounds
                .x
                .partial_cmp(&b.2.bounds.x)
                .unwrap_or(Ordering::Equal),
        });
        let line_refs: Vec<&OcrLine> = entries.iter().map(|e| e.2).collect();
        let metrics = compute_block_metrics(&line_refs);
        emit_lines_with_spans(
            &entries,
            &metrics,
            layout,
            remove_spaces,
            punctuation,
            &mut open_double,
            &mut open_single,
            &mut out,
            &mut utf16_pos,
            &mut spans,
        );
    } else {
        // Respect XY-Cut multi-column order across blocks using true line height (not tall block height!).
        let block_rects: Vec<RectF> = result.blocks.iter().map(|b| b.bounds).collect();
        let ref_line_h = median_f32(
            result
                .blocks
                .iter()
                .flat_map(|b| b.lines.iter().map(|l| l.bounds.height)),
        )
        .max(10.0);
        let block_order = xy_cut_order_indices_with_h(&block_rects, ref_line_h);

        let mut prev_emitted_block_last: Option<&OcrLine> = None;
        for bi in block_order {
            let block = &result.blocks[bi];
            if block.lines.is_empty() {
                continue;
            }
            if let Some(prev_last) = prev_emitted_block_last
                && !out.is_empty()
            {
                match layout {
                    OcrLayoutMode::PreserveLines | OcrLayoutMode::SmartParagraph => {
                        push_raw(&mut out, &mut utf16_pos, "\n");
                    }
                    OcrLayoutMode::MergeLines => {
                        if let Some(first_line) = block.lines.first()
                            && !remove_spaces
                            && !should_dehyphenate(&prev_last.text, &first_line.text)
                            && needs_line_join_space(&out, &first_line.text)
                        {
                            push_raw(&mut out, &mut utf16_pos, " ");
                        }
                    }
                }
            }

            let entries: Vec<(usize, usize, &OcrLine)> = block
                .lines
                .iter()
                .enumerate()
                .map(|(li, l)| (bi, li, l))
                .collect();
            let line_refs: Vec<&OcrLine> = block.lines.iter().collect();
            let metrics = compute_block_metrics(&line_refs);

            emit_lines_with_spans(
                &entries,
                &metrics,
                layout,
                remove_spaces,
                punctuation,
                &mut open_double,
                &mut open_single,
                &mut out,
                &mut utf16_pos,
                &mut spans,
            );
            prev_emitted_block_last = block.lines.last();
        }
    }

    (out, spans)
}

#[allow(clippy::too_many_arguments)]
fn emit_lines_with_spans(
    entries: &[(usize, usize, &OcrLine)],
    metrics: &BlockLayoutMetrics,
    layout: OcrLayoutMode,
    remove_spaces: bool,
    punctuation: PunctuationMode,
    open_double: &mut bool,
    open_single: &mut bool,
    out: &mut String,
    utf16_pos: &mut usize,
    spans: &mut Vec<OcrTextSpan>,
) {
    let mut joins: Vec<LineJoinAction> = Vec::with_capacity(entries.len());
    for i in 0..entries.len() {
        if i == 0 {
            joins.push(LineJoinAction::Direct);
        } else {
            joins.push(decide_line_join(
                entries[i - 1].2,
                entries[i].2,
                metrics,
                layout,
                remove_spaces,
            ));
        }
    }

    for (idx, &(block_idx, line_idx, line)) in entries.iter().enumerate() {
        if idx > 0 {
            match joins[idx] {
                LineJoinAction::Newline => {
                    out.push('\n');
                    *utf16_pos += 1;
                }
                LineJoinAction::Space => {
                    out.push(' ');
                    *utf16_pos += 1;
                }
                LineJoinAction::Direct | LineJoinAction::Dehyphenate => {}
            }
        }

        let strip_trailing_hyphen = entries
            .get(idx + 1)
            .is_some()
            && joins.get(idx + 1) == Some(&LineJoinAction::Dehyphenate);

        if line.words.is_empty() {
            let raw_text = if strip_trailing_hyphen {
                line.text.trim_end().strip_suffix('-').unwrap_or(&line.text)
            } else {
                line.text.as_str()
            };
            let start = *utf16_pos;
            push_normalized_segment(
                raw_text,
                remove_spaces,
                punctuation,
                open_double,
                open_single,
                out,
                utf16_pos,
            );
            let end = *utf16_pos;
            if end > start {
                spans.push(OcrTextSpan {
                    block_idx,
                    line_idx,
                    word_idx: 0,
                    utf16_start: start,
                    utf16_end: end,
                    bounds: line.bounds.to_physical_round(),
                });
            }
        } else {
            let line_h = median_f32(line.words.iter().map(|w| w.bounds.height)).max(10.0);
            let last_non_empty_wi = line.words.iter().rposition(|w| !w.text.trim().is_empty());

            for (wi, word) in line.words.iter().enumerate() {
                if wi > 0
                    && !remove_spaces
                    && needs_word_space_smart(&line.words[wi - 1], word, line_h)
                {
                    out.push(' ');
                    *utf16_pos += 1;
                }
                let raw_word = if strip_trailing_hyphen && last_non_empty_wi == Some(wi) {
                    word.text
                        .trim_end()
                        .strip_suffix('-')
                        .unwrap_or(&word.text)
                } else {
                    word.text.as_str()
                };
                let start = *utf16_pos;
                push_normalized_segment(
                    raw_word,
                    remove_spaces,
                    punctuation,
                    open_double,
                    open_single,
                    out,
                    utf16_pos,
                );
                let end = *utf16_pos;
                if end > start {
                    spans.push(OcrTextSpan {
                        block_idx,
                        line_idx,
                        word_idx: wi,
                        utf16_start: start,
                        utf16_end: end,
                        bounds: word.bounds.to_physical_round(),
                    });
                }
            }
        }
    }
}

fn push_normalized_segment(
    segment: &str,
    remove_spaces: bool,
    punctuation: PunctuationMode,
    open_double: &mut bool,
    open_single: &mut bool,
    out: &mut String,
    utf16_pos: &mut usize,
) {
    let chars: Vec<char> = segment.chars().collect();
    let is_url_like = segment.contains("://") || segment.starts_with("www.");

    for (i, &c) in chars.iter().enumerate() {
        if remove_spaces && matches!(c, ' ' | '\t' | '\u{3000}') {
            continue;
        }
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1).copied();
        let mapped = match punctuation {
            PunctuationMode::KeepOriginal => c,
            PunctuationMode::HalfWidthAscii => match c {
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
            },
            PunctuationMode::FullWidthCjk => {
                if is_url_like {
                    c
                } else {
                    match c {
                        ',' => '，',
                        '.' => {
                            // Preserve decimals (`3.14`) and version strings (`v1.2.3`).
                            if prev.is_some_and(|p| p.is_ascii_digit())
                                && next.is_some_and(|n| n.is_ascii_digit())
                            {
                                '.'
                            } else {
                                '。'
                            }
                        }
                        '!' => '！',
                        '?' => '？',
                        ':' => {
                            // Preserve timestamps (`12:30`) and URL schemes (`http://`).
                            if (prev.is_some_and(|p| p.is_ascii_digit())
                                && next.is_some_and(|n| n.is_ascii_digit()))
                                || next == Some('/')
                            {
                                ':'
                            } else {
                                '：'
                            }
                        }
                        ';' => '；',
                        '(' => '（',
                        ')' => '）',
                        '[' => '【',
                        ']' => '】',
                        '"' => {
                            let q = if *open_double { '“' } else { '”' };
                            *open_double = !*open_double;
                            q
                        }
                        '\'' => {
                            let q = if *open_single { '‘' } else { '’' };
                            *open_single = !*open_single;
                            q
                        }
                        _ => c,
                    }
                }
            }
        };
        out.push(mapped);
        *utf16_pos += mapped.len_utf16();
    }
}

/// Full PixPin OCR post-processing formatter supporting all layout modes
/// (`SmartParagraph`, `MergeLines`, `PreserveLines`), space stripping, full/half-width
/// punctuation normalization, XY-Cut multi-column reading order, hyphen de-wrapping, and
/// vertical reading order (`RightToLeft` / `LeftToRight`).
pub fn post_process_ocr_text(
    ocr: &OcrResult,
    layout: OcrLayoutMode,
    remove_spaces: bool,
    punctuation: PunctuationMode,
    vertical_order: VerticalOrder,
) -> String {
    format_ocr_with_spans(ocr, layout, remove_spaces, punctuation, vertical_order).0
}

/// Returns all `OcrTextSpan`s overlapping the UTF-16 selection `[utf16_start, utf16_end)`.
/// When `utf16_start == utf16_end` (caret without selection), returns the span containing the caret.
pub fn find_spans_in_utf16_range(
    spans: &[OcrTextSpan],
    utf16_start: usize,
    utf16_end: usize,
) -> Vec<OcrTextSpan> {
    let lo = utf16_start.min(utf16_end);
    let hi = utf16_start.max(utf16_end);
    if lo == hi {
        spans
            .iter()
            .copied()
            .filter(|s| lo >= s.utf16_start && lo < s.utf16_end)
            .collect()
    } else {
        spans
            .iter()
            .copied()
            .filter(|s| s.utf16_start < hi && s.utf16_end > lo)
            .collect()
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
    fn live_winrt_ocr_small_crop_2x_upscale_and_exact_coord_remap() {
        // Small low-DPI crop (240x64, tight 4px margin, 14px font) triggers 2x Catmull-Rom
        // upscaling + 20px border-matched padding and must remap coords back to original space!
        let (scale, pad) = choose_ocr_preprocess_params(240, 64, 10_000);
        assert_eq!(scale, 2);
        assert_eq!(pad, OCR_BORDER_PAD_PX);

        // Verify pure math inverse coordinate remap.
        let remapped = remap_rect_from_preprocessed(
            RectF::new(20.0 + 40.0 * 2.0, 20.0 + 16.0 * 2.0, 80.0 * 2.0, 14.0 * 2.0),
            20,
            2,
            240,
            64,
        );
        assert!((remapped.x - 40.0).abs() < 0.01);
        assert!((remapped.y - 16.0).abs() < 0.01);
        assert!((remapped.width - 80.0).abs() < 0.01);
        assert!((remapped.height - 14.0).abs() < 0.01);

        // Verify cap prevents exceeding 4096px.
        let (big_scale, _) = choose_ocr_preprocess_params(3000, 180, 10_000);
        assert_eq!(big_scale, 1, "3000*2 > 4096 must stay at 1x");

        // Live WinRT OCR on a compact dark-mode 16px crop with tight edges.
        let frame = render_text_bitmap_gdi(
            260,
            64,
            &[("SwiftPin 2026", 12, 20, 18)],
            (24, 28, 36),
            (238, 242, 248),
        )
        .unwrap();
        let bgra = frame.to_bgra();
        let engine = WinRtOcrEngine::new();
        let langs = engine.available_languages().expect("available languages");
        let en_lang = langs
            .iter()
            .find(|l| l.to_ascii_lowercase().starts_with("en"))
            .map(String::as_str);

        let res = engine
            .recognize_bgra(&bgra, en_lang)
            .expect("small crop BGRA OCR");
        assert_eq!((res.image_width, res.image_height), (260, 64));
        assert!(!res.blocks.is_empty(), "Expected small crop recognition to succeed");

        // Every word & line box MUST lie cleanly in original [0..260, 0..64] near y≈20..42!
        let mut all_words = Vec::new();
        for b in &res.blocks {
            for l in &b.lines {
                assert!(l.bounds.x >= 0.0 && l.bounds.right() <= 260.5);
                assert!(l.bounds.y >= 0.0 && l.bounds.bottom() <= 64.5);
                assert!(
                    l.bounds.y >= 10.0 && l.bounds.y <= 34.0,
                    "Line Y {:?} not accurately remapped near drawn y=20",
                    l.bounds
                );
                all_words.extend(l.words.iter());
            }
        }
        assert!(!all_words.is_empty());
        let text = post_process_ocr_text(
            &res,
            OcrLayoutMode::PreserveLines,
            false,
            PunctuationMode::KeepOriginal,
            VerticalOrder::RightToLeft,
        );
        assert!(
            text.contains("2026") || text.to_ascii_lowercase().contains("swiftpin"),
            "Expected small-crop OCR text, got: {text:?}"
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
    fn format_ocr_with_spans_bidirectional_mapping_and_repeated_words() {
        let ocr = OcrResult {
            language_tag: "en-US".into(),
            image_width: 600,
            image_height: 200,
            blocks: vec![OcrBlock {
                bounds: RectF::new(10.0, 10.0, 500.0, 60.0),
                lines: vec![
                    OcrLine {
                        text: "the cat and the algo-".into(),
                        bounds: RectF::new(10.0, 10.0, 480.0, 22.0),
                        words: vec![
                            OcrWord {
                                text: "the".into(),
                                bounds: RectF::new(10.0, 10.0, 36.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "cat".into(),
                                bounds: RectF::new(52.0, 10.0, 36.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "and".into(),
                                bounds: RectF::new(94.0, 10.0, 40.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "the".into(),
                                bounds: RectF::new(140.0, 10.0, 36.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "algo-".into(),
                                bounds: RectF::new(182.0, 10.0, 60.0, 22.0),
                                confidence: 1.0,
                            },
                        ],
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "rithm 🚀 中文 Rust 中文".into(),
                        bounds: RectF::new(10.0, 36.0, 480.0, 22.0),
                        words: vec![
                            OcrWord {
                                text: "rithm".into(),
                                bounds: RectF::new(10.0, 36.0, 52.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "🚀".into(),
                                bounds: RectF::new(68.0, 36.0, 22.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "中".into(),
                                bounds: RectF::new(96.0, 36.0, 20.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "文".into(),
                                bounds: RectF::new(117.0, 36.0, 20.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "Rust".into(),
                                bounds: RectF::new(145.0, 36.0, 45.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "中".into(),
                                bounds: RectF::new(198.0, 36.0, 20.0, 22.0),
                                confidence: 1.0,
                            },
                            OcrWord {
                                text: "文".into(),
                                bounds: RectF::new(219.0, 36.0, 20.0, 22.0),
                                confidence: 1.0,
                            },
                        ],
                        is_vertical: false,
                    },
                ],
            }],
        };

        let (formatted, spans) = format_ocr_with_spans(
            &ocr,
            OcrLayoutMode::SmartParagraph,
            false,
            PunctuationMode::KeepOriginal,
            VerticalOrder::RightToLeft,
        );

        // Verify hyphenation de-wrap (`algo-` + `rithm` -> `algorithm`) AND gap-aware CJK/Latin
        // spacing (`中文 Rust 中文`, with `中`+`文` joined without spurious space!).
        assert_eq!(formatted, "the cat and the algorithm 🚀 中文 Rust 中文");
        assert_eq!(spans.len(), 12);

        let utf16: Vec<u16> = formatted.encode_utf16().collect();
        let slice_of = |s: &OcrTextSpan| String::from_utf16(&utf16[s.utf16_start..s.utf16_end]).unwrap();

        // Repeated word `"the"` #1 vs #2 must have distinct UTF-16 ranges & distinct image boxes!
        assert_eq!(slice_of(&spans[0]), "the");
        assert_eq!(spans[0].bounds.x, 10);
        assert_eq!(slice_of(&spans[3]), "the");
        assert_eq!(spans[3].bounds.x, 140);
        assert!(spans[3].utf16_start > spans[0].utf16_end);

        // De-hyphenated word halves map cleanly to `"algo"` and `"rithm"`.
        assert_eq!(slice_of(&spans[4]), "algo");
        assert_eq!(slice_of(&spans[5]), "rithm");
        assert_eq!(spans[4].utf16_end, spans[5].utf16_start);

        // Astral emoji `🚀` takes 2 UTF-16 code units; subsequent CJK & Latin offsets stay exact!
        assert_eq!(slice_of(&spans[6]), "🚀");
        assert_eq!(spans[6].utf16_end - spans[6].utf16_start, 2);
        assert_eq!(slice_of(&spans[9]), "Rust");
        assert_eq!(spans[9].bounds.x, 145);

        // Reverse lookup (Right editor selection -> Left image boxes) hits exact 2nd `"the"`.
        let hits = find_spans_in_utf16_range(&spans, spans[3].utf16_start, spans[3].utf16_end);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].word_idx, 3);
        assert_eq!(hits[0].bounds.x, 140);
    }

    #[test]
    fn xy_cut_multi_column_and_smart_paragraph_indentation() {
        // Construct a 2-column layout (full-width title + 3 lines left col + 3 lines right col)
        // in interleaved Y order, and verify XY-Cut reads Title -> Left Col -> Right Col!
        let lines = vec![
            OcrLine {
                text: "Annual Report Title".into(),
                bounds: RectF::new(20.0, 10.0, 560.0, 24.0),
                words: vec![],
                is_vertical: false,
            },
            OcrLine {
                text: "Left col line 1".into(),
                bounds: RectF::new(20.0, 60.0, 220.0, 20.0),
                words: vec![],
                is_vertical: false,
            },
            OcrLine {
                text: "Right col line 1".into(),
                bounds: RectF::new(340.0, 60.0, 220.0, 20.0),
                words: vec![],
                is_vertical: false,
            },
            OcrLine {
                text: "Left col line 2.".into(),
                bounds: RectF::new(20.0, 86.0, 150.0, 20.0),
                words: vec![],
                is_vertical: false,
            },
            OcrLine {
                text: "Right col line 2.".into(),
                bounds: RectF::new(340.0, 86.0, 150.0, 20.0),
                words: vec![],
                is_vertical: false,
            },
            OcrLine {
                text: "Left col para 2".into(),
                bounds: RectF::new(52.0, 112.0, 190.0, 20.0), // indented new paragraph
                words: vec![],
                is_vertical: false,
            },
            OcrLine {
                text: "Right col para 2".into(),
                bounds: RectF::new(372.0, 112.0, 190.0, 20.0), // indented new paragraph
                words: vec![],
                is_vertical: false,
            },
        ];

        let blocks = group_lines_into_blocks(lines);
        let ocr = OcrResult {
            language_tag: "en-US".into(),
            image_width: 600,
            image_height: 200,
            blocks,
        };
        let text = post_process_ocr_text(
            &ocr,
            OcrLayoutMode::SmartParagraph,
            false,
            PunctuationMode::KeepOriginal,
            VerticalOrder::RightToLeft,
        );
        let pos_title = text.find("Annual Report Title").unwrap();
        let pos_l1 = text.find("Left col line 1").unwrap();
        let pos_l2 = text.find("Left col para 2").unwrap();
        let pos_r1 = text.find("Right col line 1").unwrap();
        let pos_r2 = text.find("Right col para 2").unwrap();
        assert!(
            pos_title < pos_l1 && pos_l1 < pos_l2 && pos_l2 < pos_r1 && pos_r1 < pos_r2,
            "XY-Cut reading order failed, got:\n{text}"
        );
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
