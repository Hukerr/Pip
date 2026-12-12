//! Fast pure-Rust QR (`rqrr`) + 20+ Industrial 1D/2D Barcode (`rxing`) scanner.
//!
//! - `[FREE]` fast path: `rqrr` grayscale grid detection & decode (including dark-mode inverted pass).
//! - `[PRO/PAID]` full path: `rxing` `MultiFormatReader` / `GenericMultipleBarcodeReader` with
//!   `TRY_HARDER` + `ALSO_INVERTED` covering Code128, Code39, Code93, EAN-8, EAN-13, UPC-A,
//!   UPC-E, ITF, Codabar, DataMatrix, PDF417, Aztec, MaxiCode, RSS/GS1, Telepen, MicroQR, QR.

use core_types::{BarcodeFormat, BarcodeResult, RectF, RgbaFrame};
use rxing::common::{GlobalHistogramBinarizer, HybridBinarizer};
use rxing::multi::{GenericMultipleBarcodeReader, MultipleBarcodeReader};
use rxing::{
    BarcodeFormat as RxFormat, BinaryBitmap, DecodeHints, Luma8LuminanceSource, MultiFormatReader,
    RXingResult, Reader,
};
use std::collections::HashSet;

/// Ultra-fast pure-Rust QR-only scanner powered strictly by `rqrr` (`< 8 ms` typical).
///
/// Designed for asynchronous background QR detection on capture release (`WM_LBUTTONUP`) and
/// OCR windows: NEVER invokes the heavy multi-pass 20-format `rxing` industrial scanner.
/// Automatically handles both dark-on-light and inverted light-on-dark QR codes.
pub fn scan_qr_fast(frame: &RgbaFrame) -> Vec<BarcodeResult> {
    if frame.width < 8 || frame.height < 8 {
        return Vec::new();
    }

    let (mut luma, w, h, scale) = rgba_to_luma_for_qr(frame);
    let mut results = Vec::new();

    // Pass 1: Normal dark-on-light QR via `rqrr`.
    scan_rqrr(&luma, w, h, scale, frame.width as f32, frame.height as f32, &mut results);

    // Pass 2: In-place inverted pass for white-on-dark QR (zero extra allocation).
    if results.is_empty() {
        for v in &mut luma {
            *v = 255u8.saturating_sub(*v);
        }
        scan_rqrr(&luma, w, h, scale, frame.width as f32, frame.height as f32, &mut results);
    }

    deduplicate_barcodes(results)
}

/// Scans an `RgbaFrame` for QR codes (`rqrr` fast path) and optionally all 20+ industrial
/// 1D/2D barcode formats (`rxing`), deduplicating overlapping hits.
///
/// When `include_industrial == false`, this runs ONLY [`scan_qr_fast`] (`rqrr`, `< 8 ms`) and
/// NEVER invokes slow multi-pass `rxing` scanning.
pub fn scan_barcodes(frame: &RgbaFrame, include_industrial: bool) -> Vec<BarcodeResult> {
    if frame.width < 8 || frame.height < 8 {
        return Vec::new();
    }

    if !include_industrial {
        return scan_qr_fast(frame);
    }

    let luma = rgba_to_luma(frame);
    let w = frame.width as usize;
    let h = frame.height as usize;

    let mut results = Vec::new();

    // 1. Fast pure-Rust QR path via `rqrr` (normal + inverted pass for white-on-dark QR).
    scan_rqrr(&luma, w, h, 1.0, frame.width as f32, frame.height as f32, &mut results);
    if results.is_empty() {
        let inverted: Vec<u8> = luma.iter().map(|&v| 255u8.saturating_sub(v)).collect();
        scan_rqrr(&inverted, w, h, 1.0, frame.width as f32, frame.height as f32, &mut results);
    }

    // 2. Full `rxing` multi-format scan (industrial 1D/2D + QR/MicroQR fallback).
    let rx_formats = build_rxing_format_set(true);
    let hints = DecodeHints {
        TryHarder: Some(true),
        AlsoInverted: Some(true),
        PossibleFormats: Some(rx_formats),
        ..Default::default()
    };

    scan_rxing_pass(&luma, frame.width, frame.height, &hints, false, &mut results);

    // If industrial scanning found no 1D/2D hit or we want vertical 1D coverage, also try 90° CW rotation.
    if !results.iter().any(|r| r.format.is_pro_industrial()) {
        let rotated = rotate_luma_90_cw(&luma, w, h);
        let mut rot_results = Vec::new();
        scan_rxing_pass(
            &rotated,
            frame.height,
            frame.width,
            &hints,
            true,
            &mut rot_results,
        );
        // CW rotation: dst(x' = h - 1 - y, y' = x) => inverse: x = y', y = h - 1 - x'.
        for mut item in rot_results {
            let x1 = item.bounds.y.clamp(0.0, frame.width as f32);
            let x2 = item.bounds.bottom().clamp(0.0, frame.width as f32);
            let y1 = (frame.height as f32 - item.bounds.right()).clamp(0.0, frame.height as f32);
            let y2 = (frame.height as f32 - item.bounds.x).clamp(0.0, frame.height as f32);
            item.bounds = RectF::new(
                x1.min(x2),
                y1.min(y2),
                (x2 - x1).abs().max(1.0),
                (y2 - y1).abs().max(1.0),
            );
            results.push(item);
        }
    }

    deduplicate_barcodes(results)
}

/// Converts RGBA -> luma for fast QR scanning, applying 2× box downscale on huge (>1600 px) frames
/// so 4K captures stay well under `< 8 ms` while small/normal crops stay at native 1:1 resolution.
fn rgba_to_luma_for_qr(frame: &RgbaFrame) -> (Vec<u8>, usize, usize, f32) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w <= 1600 && h <= 1600 {
        return (rgba_to_luma(frame), w, h, 1.0);
    }
    let dw = (w / 2).max(1);
    let dh = (h / 2).max(1);
    let stride = frame.stride as usize;
    let mut out = Vec::with_capacity(dw * dh);
    let px_luma = |row: &[u8], x: usize| -> u32 {
        let o = x * 4;
        let a = row[o + 3] as u32;
        let (r, g, b) = if a == 255 {
            (row[o] as u32, row[o + 1] as u32, row[o + 2] as u32)
        } else {
            let inv = 255 - a;
            (
                (row[o] as u32 * a + 255 * inv) / 255,
                (row[o + 1] as u32 * a + 255 * inv) / 255,
                (row[o + 2] as u32 * a + 255 * inv) / 255,
            )
        };
        (77 * r + 150 * g + 29 * b + 128) >> 8
    };
    for y in 0..dh {
        let r0 = &frame.data[(y * 2) * stride..(y * 2) * stride + w * 4];
        let r1 = &frame.data[(y * 2 + 1) * stride..(y * 2 + 1) * stride + w * 4];
        for x in 0..dw {
            let sum = px_luma(r0, x * 2)
                + px_luma(r0, x * 2 + 1)
                + px_luma(r1, x * 2)
                + px_luma(r1, x * 2 + 1);
            out.push(((sum + 2) >> 2) as u8);
        }
    }
    (out, dw, dh, 2.0)
}

fn rgba_to_luma(frame: &RgbaFrame) -> Vec<u8> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let stride = frame.stride as usize;
    let mut luma = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = &frame.data[y * stride..y * stride + w * 4];
        for px in row.chunks_exact(4) {
            // Composite against white background if transparent so transparent QR PNGs decode cleanly.
            let a = px[3] as u32;
            let (r, g, b) = if a == 255 {
                (px[0] as u32, px[1] as u32, px[2] as u32)
            } else {
                let inv = 255 - a;
                (
                    (px[0] as u32 * a + 255 * inv) / 255,
                    (px[1] as u32 * a + 255 * inv) / 255,
                    (px[2] as u32 * a + 255 * inv) / 255,
                )
            };
            let y_val = ((77 * r + 150 * g + 29 * b + 128) >> 8) as u8;
            luma.push(y_val);
        }
    }
    luma
}

fn rotate_luma_90_cw(luma: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let nx = h - 1 - y;
            let ny = x;
            out[ny * h + nx] = luma[y * w + x];
        }
    }
    out
}

fn scan_rqrr(
    luma: &[u8],
    w: usize,
    h: usize,
    scale: f32,
    orig_w: f32,
    orig_h: f32,
    out: &mut Vec<BarcodeResult>,
) {
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| luma[y * w + x]);
    let grids = prepared.detect_grids();
    for grid in grids {
        let Ok((_meta, payload)) = grid.decode() else {
            continue;
        };
        if payload.is_empty() {
            continue;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for pt in &grid.bounds {
            min_x = min_x.min(pt.x as f32 * scale);
            min_y = min_y.min(pt.y as f32 * scale);
            max_x = max_x.max(pt.x as f32 * scale);
            max_y = max_y.max(pt.y as f32 * scale);
        }
        let bounds = RectF::new(
            min_x.clamp(0.0, orig_w),
            min_y.clamp(0.0, orig_h),
            (max_x - min_x).max(1.0).min(orig_w),
            (max_y - min_y).max(1.0).min(orig_h),
        );
        let is_url = is_url_payload(&payload);
        out.push(BarcodeResult {
            format: BarcodeFormat::QrCode,
            payload,
            bounds,
            is_url,
        });
    }
}

fn build_rxing_format_set(include_industrial: bool) -> HashSet<RxFormat> {
    let mut set = HashSet::new();
    set.insert(RxFormat::QR_CODE);
    set.insert(RxFormat::MICRO_QR_CODE);
    set.insert(RxFormat::RECTANGULAR_MICRO_QR_CODE);
    if include_industrial {
        set.insert(RxFormat::CODE_128);
        set.insert(RxFormat::CODE_39);
        set.insert(RxFormat::CODE_93);
        set.insert(RxFormat::EAN_8);
        set.insert(RxFormat::EAN_13);
        set.insert(RxFormat::UPC_A);
        set.insert(RxFormat::UPC_E);
        set.insert(RxFormat::UPC_EAN_EXTENSION);
        set.insert(RxFormat::ITF);
        set.insert(RxFormat::CODABAR);
        set.insert(RxFormat::DATA_MATRIX);
        set.insert(RxFormat::PDF_417);
        set.insert(RxFormat::AZTEC);
        set.insert(RxFormat::MAXICODE);
        set.insert(RxFormat::RSS_14);
        set.insert(RxFormat::RSS_EXPANDED);
        set.insert(RxFormat::TELEPEN);
    }
    set
}

fn scan_rxing_pass(
    luma: &[u8],
    width: u32,
    height: u32,
    hints: &DecodeHints,
    single_only: bool,
    out: &mut Vec<BarcodeResult>,
) {
    // Pass A: HybridBinarizer (best for uneven lighting & 2D codes).
    let before_count = out.len();
    if let Ok(source) = Luma8LuminanceSource::new(luma.to_vec(), width, height) {
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
        run_rxing_readers(&mut bitmap, luma, width, height, hints, single_only, out);
    }

    // Pass B: GlobalHistogramBinarizer (very crisp for 1D screenshots and high-contrast labels).
    if (out.len() == before_count || !single_only)
        && let Ok(source) = Luma8LuminanceSource::new(luma.to_vec(), width, height)
    {
        let mut bitmap = BinaryBitmap::new(GlobalHistogramBinarizer::new(source));
        run_rxing_readers(&mut bitmap, luma, width, height, hints, single_only, out);
    }
}

fn run_rxing_readers<B: rxing::Binarizer>(
    bitmap: &mut BinaryBitmap<B>,
    luma: &[u8],
    width: u32,
    height: u32,
    hints: &DecodeHints,
    single_only: bool,
    out: &mut Vec<BarcodeResult>,
) {
    if !single_only {
        let mut multi = GenericMultipleBarcodeReader::new(MultiFormatReader::default());
        if let Ok(found) = multi.decode_multiple_with_hints(bitmap, hints)
            && !found.is_empty()
        {
            for res in found {
                if let Some(converted) = convert_rxing_result(&res, luma, width, height) {
                    out.push(converted);
                }
            }
            return;
        }
    }

    // Direct MultiFormatReader fallback (handles single 1D/DataMatrix/PDF417 when recursive cropper skips).
    let mut single = MultiFormatReader::default();
    if let Ok(res) = single.decode_with_hints(bitmap, hints)
        && let Some(converted) = convert_rxing_result(&res, luma, width, height)
    {
        out.push(converted);
    }
}

fn convert_rxing_result(
    res: &RXingResult,
    luma: &[u8],
    width: u32,
    height: u32,
) -> Option<BarcodeResult> {
    let format = map_rxing_format(*res.getBarcodeFormat())?;
    let payload = res.getText().to_string();
    if payload.is_empty() {
        return None;
    }

    let pts = res.getPoints();
    let bounds = if pts.is_empty() {
        RectF::new(0.0, 0.0, width as f32, height as f32)
    } else {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for p in pts {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        let mut x = min_x.clamp(0.0, width as f32);
        let mut y = min_y.clamp(0.0, height as f32);
        let mut bw = (max_x - min_x).max(1.0);
        let mut bh = (max_y - min_y).max(1.0);

        // 1D barcode readers return two points on a single scanline (`bh <= 2.0`).
        // Expand vertically by tracing high-contrast bar columns above & below the scanline.
        if bh <= 4.0 && bw >= 16.0 {
            let (top_y, bot_y) = expand_1d_vertical_band(
                luma,
                width as usize,
                height as usize,
                x as usize,
                (x + bw).min(width as f32) as usize,
                y.round() as usize,
            );
            y = top_y as f32;
            bh = ((bot_y - top_y) as f32).max((bw * 0.22).min(height as f32)).max(12.0);
            if y + bh > height as f32 {
                y = (height as f32 - bh).max(0.0);
            }
        }
        // Slight padding so mosaic/highlight boxes wrap outer quiet-zone bars cleanly.
        x = x.clamp(0.0, width as f32);
        bw = bw.min((width as f32 - x).max(1.0));
        RectF::new(x, y, bw, bh.min((height as f32 - y).max(1.0)))
    };

    let is_url = is_url_payload(&payload);
    Some(BarcodeResult {
        format,
        payload,
        bounds,
        is_url,
    })
}

fn expand_1d_vertical_band(
    luma: &[u8],
    w: usize,
    h: usize,
    x1: usize,
    x2: usize,
    seed_y: usize,
) -> (usize, usize) {
    let x1 = x1.min(w.saturating_sub(1));
    let x2 = x2.clamp(x1 + 1, w);
    let seed_y = seed_y.min(h.saturating_sub(1));

    let row_has_bars = |row_y: usize| -> bool {
        let base = row_y * w;
        let mut min_v = 255u8;
        let mut max_v = 0u8;
        let mut transitions = 0usize;
        let mut prev_dark = luma[base + x1] < 128;
        for x in x1..x2 {
            let v = luma[base + x];
            min_v = min_v.min(v);
            max_v = max_v.max(v);
            let dark = v < 128;
            if dark != prev_dark {
                transitions += 1;
                prev_dark = dark;
            }
        }
        max_v.saturating_sub(min_v) >= 50 && transitions >= 6
    };

    let mut top = seed_y;
    while top > 0 && row_has_bars(top - 1) {
        top -= 1;
    }
    let mut bot = seed_y;
    while bot + 1 < h && row_has_bars(bot + 1) {
        bot += 1;
    }
    (top, bot + 1)
}

fn map_rxing_format(fmt: RxFormat) -> Option<BarcodeFormat> {
    Some(match fmt {
        RxFormat::QR_CODE => BarcodeFormat::QrCode,
        RxFormat::MICRO_QR_CODE | RxFormat::RECTANGULAR_MICRO_QR_CODE => BarcodeFormat::MicroQr,
        RxFormat::CODE_128 => BarcodeFormat::Code128,
        RxFormat::CODE_39 => BarcodeFormat::Code39,
        RxFormat::CODE_93 => BarcodeFormat::Code93,
        RxFormat::EAN_8 => BarcodeFormat::Ean8,
        RxFormat::EAN_13 => BarcodeFormat::Ean13,
        RxFormat::UPC_A => BarcodeFormat::UpcA,
        RxFormat::UPC_E => BarcodeFormat::UpcE,
        RxFormat::UPC_EAN_EXTENSION => BarcodeFormat::UpcEanExtension,
        RxFormat::ITF => BarcodeFormat::Itf,
        RxFormat::CODABAR => BarcodeFormat::Codabar,
        RxFormat::DATA_MATRIX => BarcodeFormat::DataMatrix,
        RxFormat::PDF_417 => BarcodeFormat::Pdf417,
        RxFormat::AZTEC => BarcodeFormat::Aztec,
        RxFormat::MAXICODE => BarcodeFormat::MaxiCode,
        RxFormat::RSS_14 => BarcodeFormat::Rss14,
        RxFormat::RSS_EXPANDED => BarcodeFormat::RssExpanded,
        RxFormat::TELEPEN => BarcodeFormat::Telepen,
        RxFormat::DXFilmEdge | RxFormat::UNSUPORTED_FORMAT => return None,
    })
}

pub(crate) fn is_url_payload(payload: &str) -> bool {
    let p = payload.trim().to_ascii_lowercase();
    p.starts_with("http://")
        || p.starts_with("https://")
        || p.starts_with("ftp://")
        || p.starts_with("www.")
        || p.starts_with("mailto:")
        || p.starts_with("tel:")
        || p.starts_with("wxp://")
        || p.starts_with("weixin://")
}

fn rect_iou(a: RectF, b: RectF) -> f32 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = a.right().min(b.right());
    let y2 = a.bottom().min(b.bottom());
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    if inter <= 0.0 {
        return 0.0;
    }
    let area_a = (a.width * a.height).max(1.0);
    let area_b = (b.width * b.height).max(1.0);
    inter / (area_a + area_b - inter).max(1.0)
}

fn deduplicate_barcodes(items: Vec<BarcodeResult>) -> Vec<BarcodeResult> {
    let mut kept: Vec<BarcodeResult> = Vec::new();
    for item in items {
        let mut merged = false;
        for existing in &mut kept {
            let same_payload = existing.payload == item.payload;
            let same_format = existing.format == item.format;
            let iou = rect_iou(existing.bounds, item.bounds);
            let center_inside = existing.bounds.contains(item.bounds.center())
                || item.bounds.contains(existing.bounds.center());
            if same_payload && (same_format || iou > 0.15 || center_inside) {
                // Keep the result with a cleaner, tighter non-degenerate box.
                let ex_area = existing.bounds.width * existing.bounds.height;
                let it_area = item.bounds.width * item.bounds.height;
                if it_area > 16.0 && (ex_area <= 16.0 || it_area < ex_area * 0.9) {
                    existing.bounds = item.bounds;
                }
                merged = true;
                break;
            }
        }
        if !merged {
            kept.push(item);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::RgbaColor;
    use rxing::{MultiFormatWriter, Writer};

    fn render_barcode_rgba(
        payload: &str,
        fmt: RxFormat,
        width: i32,
        height: i32,
        margin: u32,
    ) -> RgbaFrame {
        let writer = MultiFormatWriter;
        let matrix = writer
            .encode(payload, &fmt, width, height)
            .expect("rxing MultiFormatWriter encode");
        let mw = matrix.getWidth();
        let mh = matrix.getHeight();
        let fw = mw + margin * 2;
        let fh = mh + margin * 2;
        let mut buf = vec![255u8; (fw * fh * 4) as usize];
        for y in 0..mh {
            for x in 0..mw {
                if matrix.get(x, y) {
                    let dx = x + margin;
                    let dy = y + margin;
                    let idx = ((dy * fw + dx) * 4) as usize;
                    buf[idx] = 0;
                    buf[idx + 1] = 0;
                    buf[idx + 2] = 0;
                    buf[idx + 3] = 255;
                }
            }
        }
        RgbaFrame::from_vec(fw, fh, fw * 4, buf).unwrap()
    }

    fn composite_side_by_side(a: &RgbaFrame, b: &RgbaFrame, gap: u32) -> RgbaFrame {
        let w = a.width + gap + b.width;
        let h = a.height.max(b.height);
        let mut out = vec![255u8; (w * h * 4) as usize];
        let blit = |dst: &mut [u8], src: &RgbaFrame, ox: u32, oy: u32| {
            for y in 0..src.height {
                for x in 0..src.width {
                    let si = (y * src.stride + x * 4) as usize;
                    let di = (((oy + y) * w + (ox + x)) * 4) as usize;
                    dst[di..di + 4].copy_from_slice(&src.data[si..si + 4]);
                }
            }
        };
        blit(&mut out, a, 0, (h - a.height) / 2);
        blit(&mut out, b, a.width + gap, (h - b.height) / 2);
        RgbaFrame::from_vec(w, h, w * 4, out).unwrap()
    }

    #[test]
    fn decodes_qr_code_and_detects_url() {
        let frame = render_barcode_rgba(
            "https://swiftpin.dev/docs",
            RxFormat::QR_CODE,
            240,
            240,
            24,
        );
        let results = scan_barcodes(&frame, false);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].format, BarcodeFormat::QrCode);
        assert_eq!(results[0].payload, "https://swiftpin.dev/docs");
        assert!(results[0].is_url);
        assert!(results[0].bounds.width > 50.0 && results[0].bounds.height > 50.0);
    }

    #[test]
    fn decodes_code128_ean13_and_datamatrix_industrial_barcodes() {
        // Code128
        let code128 = render_barcode_rgba("SWIFTPIN-2026", RxFormat::CODE_128, 360, 100, 24);
        assert!(
            scan_barcodes(&code128, false).is_empty(),
            "Industrial barcodes must be filtered out when include_industrial=false"
        );
        let res128 = scan_barcodes(&code128, true);
        assert_eq!(res128.len(), 1);
        assert_eq!(res128[0].format, BarcodeFormat::Code128);
        assert_eq!(res128[0].payload, "SWIFTPIN-2026");
        assert!(res128[0].bounds.height >= 20.0);

        // EAN-13 (valid check digit: 4006381333931)
        let ean13 = render_barcode_rgba("4006381333931", RxFormat::EAN_13, 300, 120, 24);
        let res_ean = scan_barcodes(&ean13, true);
        assert_eq!(res_ean.len(), 1);
        assert_eq!(res_ean[0].format, BarcodeFormat::Ean13);
        assert_eq!(res_ean[0].payload, "4006381333931");

        // DataMatrix
        let dm = render_barcode_rgba("DM-PRO-998877", RxFormat::DATA_MATRIX, 200, 200, 30);
        let res_dm = scan_barcodes(&dm, true);
        assert_eq!(res_dm.len(), 1);
        assert_eq!(res_dm[0].format, BarcodeFormat::DataMatrix);
        assert_eq!(res_dm[0].payload, "DM-PRO-998877");
    }

    #[test]
    fn decodes_combined_qr_and_code128_with_dedup() {
        let qr = render_barcode_rgba("https://example.org/qr", RxFormat::QR_CODE, 220, 220, 24);
        let c128 = render_barcode_rgba("BOX-0042", RxFormat::CODE_128, 320, 110, 24);
        let combined = composite_side_by_side(&qr, &c128, 48);

        let all = scan_barcodes(&combined, true);
        assert!(
            all.iter()
                .any(|r| r.format == BarcodeFormat::QrCode && r.payload == "https://example.org/qr"),
            "Missing QR code in combined image: {all:?}"
        );
        assert!(
            all.iter()
                .any(|r| r.format == BarcodeFormat::Code128 && r.payload == "BOX-0042"),
            "Missing Code128 in combined image: {all:?}"
        );
        assert_eq!(all.len(), 2, "Expected deduplicated 2 barcodes, got: {all:?}");

        // Blank image returns empty cleanly.
        let blank = RgbaFrame::new_solid(128, 128, RgbaColor::WHITE);
        assert!(scan_barcodes(&blank, true).is_empty());
    }

    #[test]
    fn decodes_vertical_code128_and_additional_industrial_formats() {
        // Rotate a horizontal Code128 90° clockwise to verify vertical barcode recovery.
        let horiz = render_barcode_rgba("VERT-90-OK", RxFormat::CODE_128, 320, 100, 24);
        let mut tf = core_types::ImageTransform::default();
        tf.rotate_cw();
        let vert = horiz.apply_transform(&tf);
        let v_res = scan_barcodes(&vert, true);
        assert_eq!(v_res.len(), 1, "Expected rotated Code128 decode, got: {v_res:?}");
        assert_eq!(v_res[0].format, BarcodeFormat::Code128);
        assert_eq!(v_res[0].payload, "VERT-90-OK");

        // Additional industrial formats: Code39, ITF, Aztec, PDF417.
        let c39 = render_barcode_rgba("CODE39TEST", RxFormat::CODE_39, 360, 100, 24);
        assert_eq!(scan_barcodes(&c39, true)[0].format, BarcodeFormat::Code39);

        let itf = render_barcode_rgba("123456789012", RxFormat::ITF, 340, 100, 24);
        assert_eq!(scan_barcodes(&itf, true)[0].format, BarcodeFormat::Itf);

        let aztec = render_barcode_rgba("AZTEC-OK", RxFormat::AZTEC, 220, 220, 24);
        assert_eq!(scan_barcodes(&aztec, true)[0].format, BarcodeFormat::Aztec);

        let pdf417 = render_barcode_rgba("PDF417-PAYLOAD", RxFormat::PDF_417, 420, 140, 24);
        assert_eq!(scan_barcodes(&pdf417, true)[0].format, BarcodeFormat::Pdf417);
    }

    #[test]
    fn scan_qr_fast_decodes_normal_and_inverted_without_rxing() {
        // 1. Normal black-on-white QR code.
        let qr = render_barcode_rgba("https://swiftpin.dev/fast-qr", RxFormat::QR_CODE, 220, 220, 24);
        let res = scan_qr_fast(&qr);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].format, BarcodeFormat::QrCode);
        assert_eq!(res[0].payload, "https://swiftpin.dev/fast-qr");
        assert!(res[0].is_url);

        // 2. Inverted white-on-dark QR code (dark mode screenshot).
        let mut inv_bytes = qr.data.to_vec();
        for px in inv_bytes.chunks_exact_mut(4) {
            px[0] = 255 - px[0];
            px[1] = 255 - px[1];
            px[2] = 255 - px[2];
        }
        let inv_qr = RgbaFrame::from_vec(qr.width, qr.height, qr.stride, inv_bytes).unwrap();
        let inv_res = scan_qr_fast(&inv_qr);
        assert_eq!(inv_res.len(), 1);
        assert_eq!(inv_res[0].payload, "https://swiftpin.dev/fast-qr");

        // 3. Industrial Code128 is skipped cleanly without invoking rxing.
        let code128 = render_barcode_rgba("SKIP-INDUSTRIAL", RxFormat::CODE_128, 360, 100, 24);
        assert!(scan_qr_fast(&code128).is_empty());
        assert!(scan_barcodes(&code128, false).is_empty());

        // 4. Blank image finishes fast cleanly.
        let blank = RgbaFrame::new_solid(1280, 720, RgbaColor::WHITE);
        assert!(scan_qr_fast(&blank).is_empty());
    }
}
