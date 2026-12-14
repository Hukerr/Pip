//! Scrolling / Long Screenshot Stitcher (`LongShotStitcher`).
//!
//! Features:
//! - Unified strip-major streaming buffer supporting **both** Vertical and Horizontal scrolling
//!   (plus Scanner Drag continuation).
//! - Fast row/column luminance + horizontal-gradient + RGB fingerprints (`LineSig`) for coarse
//!   candidate generation followed by full-pixel SAD + NCC verification.
//! - Smart Multi-Region Sticky Suppression (symmetric for Vertical & Horizontal):
//!   * Sticky scroll-axis bars (fixed top headers & bottom footers; left/right bars in Horizontal)
//!     are never duplicated — `sticky_head` is kept once at the start and `sticky_tail` is stored
//!     separately and composited once at the end in `finalize()` and `build_preview_thumbnail()`.
//!   * Static lateral sidebars (left/right fixed sidebars in Vertical; sticky top/bottom bars in
//!     Horizontal) are detected per-step (locking on even if a sidebar scrolls briefly and then
//!     hits its bottom, while tolerating shifting TOC active-highlight rows!), excluded from
//!     overlap matching, cleanly filled with dominant sidebar background + preserved 1–2px divider
//!     hairlines, and any pinned sidebar bottom footer is retroactively erased once from its
//!     original position and stamped **exactly once** at the bottom!
//! - `[PRO/PAID]` `auto_trim_on_reverse`: detects reverse scrolling back over previously stitched
//!   content and cleanly rolls back the stitched length to the matched reverse anchor.
//! - Manual non-destructive trim operations: `J` (`TrimBefore`), `K` (`TrimAfter`), and
//!   `DeleteMiddleBand`.
//! - Super-long mode detection (`> 29,000 px`, capped at `MAX_PNG_LONG_PX = 2,000,000 px`).
//! - Auto-scroll wheel injection (`send_auto_scroll_step`) via Win32 `SendInput`.

use crate::monitor::DpiAwarenessGuard;
use crate::CaptureError;
use core_types::{
    BgraFrame, LongShotConfig, LongShotTrimOp, PhysicalPoint, ScrollDirection, MAX_PNG_LONG_PX,
};
use std::collections::HashMap;
use std::mem::size_of;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

const SIG_SAMPLES: usize = 32;
const MATCH_CONFIDENCE_THRESHOLD: f32 = 0.72;
const MAX_ACCEPTABLE_MAD: f32 = 14.0;
const MIN_TEXTURE_STD: f32 = 3.0;
const MIN_LATERAL_BAND: usize = 8;
const STICKY_EDGE_MAX_MAD: f32 = 4.0;
const STATIC_COL_CHAN_TOL: u8 = 8;
const STATIC_COL_MIN_UNCHANGED_RATIO: f32 = 0.85;

#[inline]
fn max_bgr_diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    let db = a[0].abs_diff(b[0]);
    let dg = a[1].abs_diff(b[1]);
    let dr = a[2].abs_diff(b[2]);
    db.max(dg).max(dr)
}

#[inline]
fn pixel_bgr(buf: &[u8], byte_off: usize) -> [u8; 3] {
    [buf[byte_off], buf[byte_off + 1], buf[byte_off + 2]]
}

/// Compact per-line visual fingerprint used for O(N) coarse overlap scanning.
#[derive(Debug, Clone, Copy)]
struct LineSig {
    luma: [u8; SIG_SAMPLES],
    grad: [i8; SIG_SAMPLES],
    mean_bgr: [u8; 3],
    energy: u32,
}

impl LineSig {
    fn from_bgra_line(line: &[u8], x_start: usize, x_end: usize) -> Self {
        let span = x_end.saturating_sub(x_start).max(1);
        let mut luma = [0u8; SIG_SAMPLES];
        let mut sum_b: u64 = 0;
        let mut sum_g: u64 = 0;
        let mut sum_r: u64 = 0;

        for (i, slot) in luma.iter_mut().enumerate() {
            let x = x_start + (i * span) / SIG_SAMPLES;
            let idx = (x * 4).min(line.len().saturating_sub(4));
            let b = line[idx] as u32;
            let g = line[idx + 1] as u32;
            let r = line[idx + 2] as u32;
            *slot = ((29 * b + 150 * g + 77 * r) >> 8) as u8;
            sum_b += b as u64;
            sum_g += g as u64;
            sum_r += r as u64;
        }

        let mut grad = [0i8; SIG_SAMPLES];
        let mut energy: u32 = 0;
        for i in 0..SIG_SAMPLES {
            let next = luma[(i + 1) % SIG_SAMPLES] as i16;
            let curr = luma[i] as i16;
            let d = (next - curr).clamp(-127, 127);
            grad[i] = d as i8;
            if i + 1 < SIG_SAMPLES {
                energy += d.unsigned_abs() as u32;
            }
        }

        Self {
            luma,
            grad,
            mean_bgr: [
                (sum_b / SIG_SAMPLES as u64) as u8,
                (sum_g / SIG_SAMPLES as u64) as u8,
                (sum_r / SIG_SAMPLES as u64) as u8,
            ],
            energy,
        }
    }

    #[inline]
    fn distance(&self, other: &Self) -> u32 {
        let mut luma_diff: u32 = 0;
        let mut grad_diff: u32 = 0;
        for i in 0..SIG_SAMPLES {
            luma_diff += (self.luma[i] as i32 - other.luma[i] as i32).unsigned_abs();
            grad_diff += (self.grad[i] as i32 - other.grad[i] as i32).unsigned_abs();
        }
        let rgb_diff = (self.mean_bgr[0] as i32 - other.mean_bgr[0] as i32).unsigned_abs()
            + (self.mean_bgr[1] as i32 - other.mean_bgr[1] as i32).unsigned_abs()
            + (self.mean_bgr[2] as i32 - other.mean_bgr[2] as i32).unsigned_abs();
        luma_diff + (grad_diff / 2) + rgb_diff * 4
    }
}

/// Active horizontal/vertical inner span excluding scrollbar border bands when wide enough.
#[inline]
fn inner_cross_span(cross_dim: u32) -> (usize, usize) {
    let w = cross_dim as usize;
    if w >= 120 {
        // Mask outer 4% on start edge and 6% on end edge (typical scrollbar sits on right/bottom).
        let left = (w * 4) / 100;
        let right = w - (w * 6) / 100;
        if right > left + 16 {
            return (left, right);
        }
    }
    (0, w)
}

/// Convert an incoming `BgraFrame` into strip-major layout along `direction`:
/// - `Vertical`: `(cross = width, along = height)`, each line is a row.
/// - `Horizontal`: `(cross = height, along = width)`, each line is a column (transposed).
fn frame_to_strips(frame: &BgraFrame, direction: ScrollDirection) -> (u32, u32, Vec<u8>) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let src_stride = frame.stride as usize;

    match direction {
        ScrollDirection::Vertical => {
            let line_bytes = w * 4;
            let mut out = vec![0u8; line_bytes * h];
            for y in 0..h {
                let s = y * src_stride;
                let d = y * line_bytes;
                out[d..d + line_bytes].copy_from_slice(&frame.data[s..s + line_bytes]);
            }
            (frame.width, frame.height, out)
        }
        ScrollDirection::Horizontal => {
            // Transpose: `along = width` lines, each of length `cross = height` pixels.
            let line_bytes = h * 4;
            let mut out = vec![0u8; line_bytes * w];
            for y in 0..h {
                let row_off = y * src_stride;
                for x in 0..w {
                    let s = row_off + x * 4;
                    let d = x * line_bytes + y * 4;
                    out[d..d + 4].copy_from_slice(&frame.data[s..s + 4]);
                }
            }
            (frame.height, frame.width, out)
        }
    }
}

fn compute_sigs_range(
    strips: &[u8],
    cross_dim: u32,
    y_start: usize,
    y_end: usize,
    x0: usize,
    x1: usize,
) -> Vec<LineSig> {
    let line_bytes = (cross_dim as usize) * 4;
    let mut sigs = Vec::with_capacity(y_end.saturating_sub(y_start));
    for y in y_start..y_end {
        let slice = &strips[y * line_bytes..(y + 1) * line_bytes];
        sigs.push(LineSig::from_bgra_line(slice, x0, x1));
    }
    sigs
}

/// Exact pixel-level MAD (mean absolute channel diff `0..255`) between two single lines.
fn line_pixel_mad(a: &[u8], b: &[u8], x0: usize, x1: usize) -> f32 {
    let span = x1.saturating_sub(x0);
    if span == 0 {
        return 0.0;
    }
    let step = if span > 512 { 4 } else if span > 256 { 2 } else { 1 };
    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    let mut x = x0;
    while x < x1 {
        let idx = x * 4;
        sum += (a[idx] as i32 - b[idx] as i32).unsigned_abs() as u64;
        sum += (a[idx + 1] as i32 - b[idx + 1] as i32).unsigned_abs() as u64;
        sum += (a[idx + 2] as i32 - b[idx + 2] as i32).unsigned_abs() as u64;
        count += 3;
        x += step;
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
}

/// Evaluate full-pixel overlap fidelity (MAD, NCC, luminance std-dev) between:
/// `pano[p .. p + overlap]` and `curr[curr_start .. curr_start + overlap]` across `[x0 .. x1)`.
#[allow(clippy::too_many_arguments)]
fn verify_overlap_pixels_span(
    pano: &[u8],
    curr: &[u8],
    cross_dim: u32,
    p: usize,
    curr_start: usize,
    overlap: usize,
    x0: usize,
    x1: usize,
) -> (f32, f32, f32) {
    if overlap == 0 {
        return (255.0, 0.0, 0.0);
    }
    let line_bytes = (cross_dim as usize) * 4;
    let x_span = x1.saturating_sub(x0);
    if x_span == 0 {
        return (255.0, 0.0, 0.0);
    }

    let x_step = if x_span > 512 {
        4
    } else if x_span > 256 {
        2
    } else {
        1
    };
    let y_step = if overlap > 160 { 2 } else { 1 };

    let mut sad_sum: u64 = 0;
    let mut chan_count: u64 = 0;

    // Online sums for luminance NCC:
    let mut n: f64 = 0.0;
    let mut sum_a: f64 = 0.0;
    let mut sum_b: f64 = 0.0;
    let mut sum_aa: f64 = 0.0;
    let mut sum_bb: f64 = 0.0;
    let mut sum_ab: f64 = 0.0;

    let mut dy = 0;
    while dy < overlap {
        let p_off = (p + dy) * line_bytes;
        let c_off = (curr_start + dy) * line_bytes;
        let mut x = x0;
        while x < x1 {
            let pi = p_off + x * 4;
            let ci = c_off + x * 4;
            let pb = pano[pi] as i32;
            let pg = pano[pi + 1] as i32;
            let pr = pano[pi + 2] as i32;
            let cb = curr[ci] as i32;
            let cg = curr[ci + 1] as i32;
            let cr = curr[ci + 2] as i32;

            sad_sum += (pb - cb).unsigned_abs() as u64
                + (pg - cg).unsigned_abs() as u64
                + (pr - cr).unsigned_abs() as u64;
            chan_count += 3;

            let la = ((29 * pb + 150 * pg + 77 * pr) >> 8) as f64;
            let lb = ((29 * cb + 150 * cg + 77 * cr) >> 8) as f64;
            n += 1.0;
            sum_a += la;
            sum_b += lb;
            sum_aa += la * la;
            sum_bb += lb * lb;
            sum_ab += la * lb;

            x += x_step;
        }
        dy += y_step;
    }

    let mad = if chan_count == 0 {
        255.0
    } else {
        sad_sum as f32 / chan_count as f32
    };

    if n < 2.0 {
        return (mad, if mad < 2.0 { 1.0 } else { 0.0 }, 0.0);
    }

    let var_a = (sum_aa - (sum_a * sum_a) / n).max(0.0);
    let var_b = (sum_bb - (sum_b * sum_b) / n).max(0.0);
    let std_a = (var_a / n).sqrt() as f32;
    let std_b = (var_b / n).sqrt() as f32;
    let min_std = std_a.min(std_b);

    let denom = (var_a * var_b).sqrt();
    let ncc = if denom > 1e-6 {
        let cov = sum_ab - (sum_a * sum_b) / n;
        (cov / denom).clamp(-1.0, 1.0) as f32
    } else if mad < 2.0 {
        1.0
    } else {
        0.0
    };

    (mad, ncc, min_std)
}

#[derive(Debug, Clone, Copy)]
struct MatchCandidate {
    anchor: usize,
    mad: f32,
    confidence: f32,
    rank_score: f32,
    is_reverse: bool,
    core_start: usize,
    core_end: usize,
}

/// Search `pano_sigs` (whose index `0` corresponds to panorama line `pano_sig_offset`) over
/// `[min_p..body_end]` for the best alignment of `curr_sigs[core_start..core_end]` across `[x0..x1)`.
#[allow(clippy::too_many_arguments)]
fn find_best_match(
    pano: &[u8],
    pano_sigs: &[LineSig],
    pano_sig_offset: usize,
    body_end: usize,
    curr: &[u8],
    curr_sigs: &[LineSig],
    cross_dim: u32,
    current_anchor: usize,
    core_start: usize,
    core_end: usize,
    x0: usize,
    x1: usize,
) -> Option<MatchCandidate> {
    let core_len = core_end.saturating_sub(core_start);
    if core_len < 4 || body_end < 4 {
        return None;
    }

    let min_overlap = (core_len / 6)
        .clamp(4, 32)
        .min(core_len.saturating_sub(1).max(1));
    if body_end < min_overlap {
        return None;
    }

    let max_p = body_end - min_overlap;
    // Search full history up to 16 viewports back (or full panorama if moderate) for reverse scroll.
    let min_p = current_anchor
        .saturating_sub((core_len * 16).max(4096))
        .max(pano_sig_offset);
    if min_p > max_p {
        return None;
    }

    // Keep top coarse candidates separately for forward & reverse directions so a strong
    // reverse match is never crowded out by forward candidates (and vice versa).
    let mut top_forward: Vec<(f32, usize, usize)> = Vec::with_capacity(8);
    let mut top_reverse: Vec<(f32, usize, usize)> = Vec::with_capacity(8);

    let insert_top = |list: &mut Vec<(f32, usize, usize)>, score: f32, p: usize, ov: usize| {
        if list.len() < 6 {
            list.push((score, p, ov));
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
        } else if score < list[list.len() - 1].0 {
            let last = list.len() - 1;
            list[last] = (score, p, ov);
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
    };

    for p in min_p..=max_p {
        if p == current_anchor {
            continue;
        }
        let overlap = (body_end - p).min(core_len);
        if overlap < min_overlap {
            continue;
        }
        if (p + overlap).saturating_sub(pano_sig_offset) > pano_sigs.len() {
            continue;
        }

        let step = if overlap > 96 { 2 } else { 1 };
        let mut weighted_dist: u64 = 0;
        let mut weight_sum: u64 = 0;
        let mut dy = 0;
        while dy < overlap {
            let ps = &pano_sigs[p + dy - pano_sig_offset];
            let cs = &curr_sigs[core_start + dy];
            // Upweight textured lines so blank horizontal bands don't dominate coarse score.
            let w = 1 + ((ps.energy.max(cs.energy)) >> 7).min(8) as u64;
            weighted_dist += (ps.distance(cs) as u64) * w;
            weight_sum += w;
            dy += step;
        }
        let coarse_err = weighted_dist as f32 / weight_sum.max(1) as f32;

        if p > current_anchor {
            insert_top(&mut top_forward, coarse_err, p, overlap);
        } else {
            insert_top(&mut top_reverse, coarse_err, p, overlap);
        }
    }

    let mut best: Option<MatchCandidate> = None;

    for (is_reverse, list) in [(false, &top_forward), (true, &top_reverse)] {
        for &(_coarse, p, overlap) in list {
            let (mad, ncc, min_std) =
                verify_overlap_pixels_span(pano, curr, cross_dim, p, core_start, overlap, x0, x1);

            if mad > MAX_ACCEPTABLE_MAD {
                continue;
            }
            let textured = min_std >= MIN_TEXTURE_STD;
            if textured && ncc < 0.85 {
                continue;
            }
            if !textured && mad > 2.0 {
                continue;
            }

            let mad_term = (1.0 - mad / 25.0).clamp(0.0, 1.0);
            let ncc_term = if textured {
                ((ncc - 0.5) / 0.5).clamp(0.0, 1.0)
            } else {
                mad_term
            };
            let confidence = (0.55 * mad_term + 0.45 * ncc_term).clamp(0.0, 1.0);
            let overlap_ratio = overlap as f32 / core_len as f32;
            let rank_score = confidence + 0.08 * overlap_ratio;

            let cand = MatchCandidate {
                anchor: p,
                mad,
                confidence,
                rank_score,
                is_reverse,
                core_start,
                core_end,
            };

            let better = match best {
                None => true,
                Some(prev) => {
                    if (cand.rank_score - prev.rank_score).abs() <= 0.005 {
                        cand.anchor.abs_diff(current_anchor) < prev.anchor.abs_diff(current_anchor)
                    } else {
                        cand.rank_score > prev.rank_score
                    }
                }
            };
            if better {
                best = Some(cand);
            }
        }
    }

    best
}

// ============================================================================
// Multi-Region Sticky Scroll-Axis Bars & Static Lateral Sidebar Detection
// ============================================================================

/// Detect contiguous sticky header / footer bands along the scroll axis within active columns `[x0..x1)`.
/// - Vertical: `(sticky_top_rows, sticky_bottom_rows)`
/// - Horizontal: `(sticky_left_cols, sticky_right_cols)`
fn detect_sticky_scroll_edges(
    prev: &[u8],
    curr: &[u8],
    cross_dim: u32,
    along_len: u32,
    active_x0: usize,
    active_x1: usize,
) -> (usize, usize) {
    let h = along_len as usize;
    let line_bytes = (cross_dim as usize) * 4;
    let max_sticky = (h / 3).min(h.saturating_sub(16));
    if max_sticky < 4 || active_x1 <= active_x0 {
        return (0, 0);
    }

    let mut head = 0usize;
    while head < max_sticky {
        let p_line = &prev[head * line_bytes..(head + 1) * line_bytes];
        let c_line = &curr[head * line_bytes..(head + 1) * line_bytes];
        if line_pixel_mad(p_line, c_line, active_x0, active_x1) <= STICKY_EDGE_MAX_MAD {
            head += 1;
        } else {
            break;
        }
    }

    let mut tail = 0usize;
    while tail < max_sticky && (head + tail + 16) <= h {
        let y = h - 1 - tail;
        let p_line = &prev[y * line_bytes..(y + 1) * line_bytes];
        let c_line = &curr[y * line_bytes..(y + 1) * line_bytes];
        if line_pixel_mad(p_line, c_line, active_x0, active_x1) <= STICKY_EDGE_MAX_MAD {
            tail += 1;
        } else {
            break;
        }
    }

    (
        if head >= 4 { head } else { 0 },
        if tail >= 4 { tail } else { 0 },
    )
}

/// Detected stationary lateral sidebar band in strip-major cross coordinates `[x0..x1)`.
/// - Vertical: left sidebar `[0..static_left_w)` or right sidebar `[w - static_right_w..w)`.
/// - Horizontal: sticky top header `[0..static_top_h)` or sticky bottom bar `[h - static_bottom_h..h)`.
#[derive(Debug, Clone)]
struct LateralBandInfo {
    x0: usize,
    x1: usize,
    bg_bgr: [u8; 3],
    /// Preserved 1–2px boundary divider hairline columns `(col_x, bgr)` right at the inner edge.
    dividers: Vec<(usize, [u8; 3])>,
}

/// Saved pinned bottom footer captured from a stationary lateral sidebar.
#[derive(Debug, Clone)]
struct SavedLateralFooter {
    /// Lateral range `[x0..x1)` in strip-major cross coordinates.
    x0: usize,
    x1: usize,
    /// Height along the scroll axis (number of strips).
    height: usize,
    /// Latest strip-major BGRA pixels (`height * (x1 - x0) * 4` bytes) stamped once at the bottom.
    pixels: Vec<u8>,
    /// Body strip index where this footer was retroactively erased from `self.lines`.
    erased_at_y: usize,
    /// Exact original pixels erased at `erased_at_y` (enables 100% lossless reverse-scroll rollback).
    original_erased_pixels: Vec<u8>,
}

/// Compute quantized 6-bit mode BGR color from a bucket map and return its exact average BGR.
fn dominant_bgr_from_buckets(buckets: &HashMap<u32, (u32, u64, u64, u64)>) -> ([u8; 3], u32) {
    let mut best_count = 0u32;
    let mut best_bgr = [255u8, 255, 255];
    for &(cnt, sb, sg, sr) in buckets.values() {
        if cnt > best_count {
            best_count = cnt;
            best_bgr = [
                (sb / cnt as u64) as u8,
                (sg / cnt as u64) as u8,
                (sr / cnt as u64) as u8,
            ];
        }
    }
    (best_bgr, best_count)
}

#[inline]
fn bgr_bucket_key(bgr: [u8; 3]) -> u32 {
    (((bgr[0] as u32) >> 2) << 12) | (((bgr[1] as u32) >> 2) << 6) | ((bgr[2] as u32) >> 2)
}

#[derive(Debug, Clone, Copy)]
struct ColProfile {
    bg: [u8; 3],
    is_solid_line: bool,
    prev_has_texture: bool,
}

/// Analyze a single column `x` across `sample_ys` in `prev` (for background color, solid hairline,
/// and textured content detection), reusing `buckets` to avoid heap churn.
fn profile_column(
    prev: &[u8],
    line_bytes: usize,
    x: usize,
    sample_ys: &[usize],
    buckets: &mut HashMap<u32, (u32, u64, u64, u64)>,
) -> ColProfile {
    buckets.clear();
    let x_off = x * 4;
    for &y in sample_ys {
        let px = pixel_bgr(prev, y * line_bytes + x_off);
        let key = bgr_bucket_key(px);
        let e = buckets.entry(key).or_insert((0, 0, 0, 0));
        e.0 += 1;
        e.1 += px[0] as u64;
        e.2 += px[1] as u64;
        e.3 += px[2] as u64;
    }
    let (bg, _) = dominant_bgr_from_buckets(buckets);

    let mut near_bg = 0usize;
    let mut textured = 0usize;
    for &y in sample_ys {
        let px = pixel_bgr(prev, y * line_bytes + x_off);
        let diff = max_bgr_diff(px, bg);
        if diff <= 8 {
            near_bg += 1;
        }
        if diff > 10 {
            textured += 1;
        }
    }
    let total = sample_ys.len().max(1);
    let is_solid_line = (near_bg * 100) >= (total * 85);
    let prev_has_texture = textured >= 2;
    ColProfile {
        bg,
        is_solid_line,
        prev_has_texture,
    }
}

/// Compute dominant sidebar background color across interior columns & sampled rows.
fn sample_sidebar_background(
    buf: &[u8],
    line_bytes: usize,
    cols: &[usize],
    sample_ys: &[usize],
    buckets: &mut HashMap<u32, (u32, u64, u64, u64)>,
) -> [u8; 3] {
    buckets.clear();
    let col_step = (cols.len() / 32).max(1);
    for &y in sample_ys {
        let row_off = y * line_bytes;
        let mut i = 0;
        while i < cols.len() {
            let px = pixel_bgr(buf, row_off + cols[i] * 4);
            let key = bgr_bucket_key(px);
            let e = buckets.entry(key).or_insert((0, 0, 0, 0));
            e.0 += 1;
            e.1 += px[0] as u64;
            e.2 += px[1] as u64;
            e.3 += px[2] as u64;
            i += col_step;
        }
    }
    dominant_bgr_from_buckets(buckets).0
}

/// Snap a candidate static lateral run (ordered outward-to-inward, length `raw_len`) cleanly to any
/// vertical divider hairline or background color step between the sidebar and the main pane's blank margin.
fn snap_lateral_boundary(
    profiles: &[ColProfile],
    raw_len: usize,
    last_textured_idx: usize,
    sidebar_bg: [u8; 3],
) -> usize {
    let scan_start = last_textured_idx + 1;
    if scan_start >= raw_len {
        return raw_len;
    }

    // Walk backward from the inner edge (`raw_len - 1`) to identify a uniform main-pane margin
    // or a 1–3px vertical divider hairline.
    let edge_bg = profiles[raw_len - 1].bg;
    let mut p = raw_len;
    while p > scan_start
        && profiles[p - 1].is_solid_line
        && max_bgr_diff(profiles[p - 1].bg, edge_bg) <= 4
    {
        p -= 1;
    }
    let tail_len = raw_len - p;

    if max_bgr_diff(edge_bg, sidebar_bg) >= 6 {
        if tail_len <= 3 {
            // 1–3px contrasting divider hairline right at `raw_len` -> keep it!
            raw_len
        } else {
            // Main pane's different-colored blank margin -> strip `[p..raw_len)`!
            // Any 1–3px divider at `p - 1` remains cleanly inside `[0..p)`.
            p
        }
    } else {
        // Same background color as sidebar: check if a 1–3px contrasting divider sits at `p - 1`.
        if p > scan_start
            && profiles[p - 1].is_solid_line
            && max_bgr_diff(profiles[p - 1].bg, sidebar_bg) >= 6
        {
            p
        } else {
            raw_len
        }
    }
}

/// Analyze one lateral side (ordered outward-to-inward in `side_cols`, up to `max_lat` columns).
#[allow(clippy::too_many_arguments)]
fn finalize_lateral_side(
    prev: &[u8],
    curr: &[u8],
    line_bytes: usize,
    side_cols: &[usize],
    sample_ys: &[usize],
    append_ys: &[usize],
    buckets: &mut HashMap<u32, (u32, u64, u64, u64)>,
) -> Option<LateralBandInfo> {
    let raw_len = side_cols.len();
    if raw_len < MIN_LATERAL_BAND {
        return None;
    }

    // Profile each candidate column in `prev`.
    let mut profiles = Vec::with_capacity(raw_len);
    for &x in side_cols {
        profiles.push(profile_column(prev, line_bytes, x, sample_ys, buckets));
    }

    // Require genuine textured sidebar content in `prev` (rejects empty single-column margins!).
    let any_prev_texture = profiles.iter().any(|p| p.prev_has_texture);
    if !any_prev_texture {
        return None;
    }

    // Compute preliminary sidebar background from the textured region.
    let prelim_last_tex = profiles
        .iter()
        .rposition(|p| p.prev_has_texture)
        .unwrap_or(0);
    let prelim_bg = sample_sidebar_background(
        prev,
        line_bytes,
        &side_cols[..=prelim_last_tex],
        sample_ys,
        buckets,
    );

    // Phase-2 condition (b): verify the newly-appended bottom band is stationary (identical at
    // `dy = 0` vs `prev`, or matches sidebar background — NOT genuinely scrolling content!).
    let mut confirmed_len = raw_len;
    if !append_ys.is_empty() {
        let app_total = append_ys.len();
        confirmed_len = 0;
        for (i, &x) in side_cols.iter().enumerate() {
            let x_off = x * 4;
            let col_bg = profiles[i].bg;
            let mut ok = 0usize;
            for &y in append_ys {
                let row_off = y * line_bytes + x_off;
                let p_bgr = pixel_bgr(prev, row_off);
                let c_bgr = pixel_bgr(curr, row_off);
                if max_bgr_diff(p_bgr, c_bgr) <= STATIC_COL_CHAN_TOL
                    || max_bgr_diff(c_bgr, prelim_bg) <= STATIC_COL_CHAN_TOL
                    || max_bgr_diff(c_bgr, col_bg) <= STATIC_COL_CHAN_TOL
                {
                    ok += 1;
                }
            }
            // Allow up to ~1 active TOC highlight line falling inside the append band (>= 60% ok)
            // for textured sidebar columns; be stricter (>= 85% ok) on blank outer/trailing columns.
            let min_pct = if i <= prelim_last_tex { 60 } else { 85 };
            if (ok * 100) >= (app_total * min_pct) {
                confirmed_len = i + 1;
            } else {
                break;
            }
        }
    }

    if confirmed_len < MIN_LATERAL_BAND {
        return None;
    }

    let last_tex = profiles[..confirmed_len]
        .iter()
        .rposition(|p| p.prev_has_texture)?;
    let sidebar_bg = sample_sidebar_background(
        prev,
        line_bytes,
        &side_cols[..=last_tex],
        sample_ys,
        buckets,
    );
    let snapped_len = snap_lateral_boundary(&profiles, confirmed_len, last_tex, sidebar_bg);
    if snapped_len < MIN_LATERAL_BAND {
        return None;
    }

    let snapped_cols = &side_cols[..snapped_len];
    // Re-sample dominant background color excluding the 1–2px inner boundary divider & 1px outer edge.
    let bg_slice = if snapped_len >= 6 {
        &snapped_cols[1..snapped_len - 2]
    } else {
        snapped_cols
    };
    let final_bg = sample_sidebar_background(prev, line_bytes, bg_slice, sample_ys, buckets);

    // Detect 1–2px vertical divider hairlines at the inner boundary facing the scrolling pane,
    // plus any 1–2px outer window frame border at the outer edge (so both stay unbroken AND
    // neither interferes with sidebar footer gap detection!).
    let mut dividers = Vec::new();
    for back in 0..2.min(snapped_len) {
        let idx = snapped_len - 1 - back;
        let prof = profiles[idx];
        if prof.is_solid_line && max_bgr_diff(prof.bg, final_bg) >= 6 {
            dividers.push((snapped_cols[idx], prof.bg));
        } else {
            break;
        }
    }
    for front in 0..2.min(snapped_len.saturating_sub(2)) {
        let prof = profiles[front];
        if prof.is_solid_line && max_bgr_diff(prof.bg, final_bg) >= 6 {
            dividers.push((snapped_cols[front], prof.bg));
        } else {
            break;
        }
    }

    let first_x = snapped_cols[0];
    let last_x = snapped_cols[snapped_len - 1];
    let (x0, x1) = if first_x <= last_x {
        (first_x, last_x + 1)
    } else {
        (last_x, first_x + 1)
    };

    Some(LateralBandInfo {
        x0,
        x1,
        bg_bgr: final_bg,
        dividers,
    })
}

/// Detect stationary lateral sidebars (`static_left_w`, `static_right_w` for Vertical;
/// `static_top_h`, `static_bottom_h` for Horizontal) by comparing `prev` and `curr` per-column.
///
/// - When `scroll_dy == None` (Phase 1, pre-match): scans `core_y0..core_y1` for columns with
///   `>= 85%` zero-shift stationarity (`|prev - curr| <= 8`) to exclude sidebars from matching.
/// - When `scroll_dy == Some(dy)` (Phase 2, post-match): additionally rejects columns that
///   genuinely match at shift `dy` (e.g. a sidebar that is still scrolling!) and verifies that the
///   newly-appended bottom band `[core_y1 - dy .. core_y1)` is stationary.
fn detect_static_lateral_bands(
    prev: &[u8],
    curr: &[u8],
    cross_dim: u32,
    along_len: u32,
    core_y0: usize,
    core_y1: usize,
    scroll_dy: Option<usize>,
) -> (Option<LateralBandInfo>, Option<LateralBandInfo>) {
    let w = cross_dim as usize;
    let h = along_len as usize;
    let core_y1 = core_y1.min(h);
    let core_len = core_y1.saturating_sub(core_y0);
    let max_lat = (w * 45) / 100;
    if w < 32 || core_len < 16 || max_lat < MIN_LATERAL_BAND {
        return (None, None);
    }

    let line_bytes = w * 4;
    let y_step = (core_len / 128).max(1);
    let mut sample_ys = Vec::with_capacity((core_len / y_step) + 1);
    let mut y = core_y0;
    while y < core_y1 {
        sample_ys.push(y);
        y += y_step;
    }
    if sample_ys.last().copied() != Some(core_y1 - 1) {
        sample_ys.push(core_y1 - 1);
    }
    let total_samples = sample_ys.len();

    // Row-major pass 1: per-column zero-shift stationarity across `core_y0..core_y1`.
    let mut unchanged = vec![0u32; w];
    for &sy in &sample_ys {
        let row_off = sy * line_bytes;
        for (x, slot) in unchanged.iter_mut().enumerate() {
            let off = row_off + x * 4;
            if max_bgr_diff(pixel_bgr(prev, off), pixel_bgr(curr, off)) <= STATIC_COL_CHAN_TOL {
                *slot += 1;
            }
        }
    }

    // Optional Phase-2 scroll-vs-static check: if a column's content genuinely moved upward by `dy`
    // (i.e. `curr[x, y] ≈ prev[x, y + dy]` much closer than `prev[x, y]`), it is scrolling!
    let mut col_scrolling = vec![false; w];
    let mut append_ys = Vec::new();
    if let Some(dy) = scroll_dy {
        if dy > 0 && dy < core_len {
            let shift_y_end = core_y1 - dy;
            let shift_span = shift_y_end - core_y0;
            if shift_span >= 8 {
                let s_step = (shift_span / 64).max(1);
                let mut zero_sum = vec![0u64; w];
                let mut shift_sum = vec![0u64; w];
                let mut first_match_bgr: Vec<Option<[u8; 3]>> = vec![None; w];
                let mut has_distinct_match = vec![false; w];
                let mut s_count = 0u64;
                let mut sy = core_y0;
                while sy < shift_y_end {
                    let c_row = sy * line_bytes;
                    let p0_row = sy * line_bytes;
                    let pd_row = (sy + dy) * line_bytes;
                    for x in 0..w {
                        let x4 = x * 4;
                        let c = pixel_bgr(curr, c_row + x4);
                        let p0 = pixel_bgr(prev, p0_row + x4);
                        let pd = pixel_bgr(prev, pd_row + x4);
                        zero_sum[x] += c[0].abs_diff(p0[0]) as u64
                            + c[1].abs_diff(p0[1]) as u64
                            + c[2].abs_diff(p0[2]) as u64;
                        shift_sum[x] += c[0].abs_diff(pd[0]) as u64
                            + c[1].abs_diff(pd[1]) as u64
                            + c[2].abs_diff(pd[2]) as u64;
                        // Witness a true scroll displacement (requires both leading bg->fg and
                        // trailing fg->bg matched colors so a single TOC highlight disappearing
                        // near the top edge can never masquerade as scrolling!).
                        if !has_distinct_match[x]
                            && max_bgr_diff(c, pd) <= STATIC_COL_CHAN_TOL
                            && max_bgr_diff(c, p0) > 12
                        {
                            match first_match_bgr[x] {
                                None => first_match_bgr[x] = Some(c),
                                Some(first) => {
                                    if max_bgr_diff(c, first) > 12 {
                                        has_distinct_match[x] = true;
                                    }
                                }
                            }
                        }
                    }
                    s_count += 3;
                    sy += s_step;
                }
                let denom = s_count.max(1) as f32;
                for x in 0..w {
                    let zero_mad = zero_sum[x] as f32 / denom;
                    let shift_mad = shift_sum[x] as f32 / denom;
                    if has_distinct_match[x]
                        && zero_mad > 2.5
                        && shift_mad * 2.0 + 1.5 < zero_mad
                    {
                        col_scrolling[x] = true;
                    }
                }
            }

            let app_y0 = core_y1.saturating_sub(dy).max(core_y0);
            let app_len = core_y1 - app_y0;
            let a_step = (app_len / 64).max(1);
            let mut ay = app_y0;
            while ay < core_y1 {
                append_ys.push(ay);
                ay += a_step;
            }
            if append_ys.last().copied() != Some(core_y1 - 1) {
                append_ys.push(core_y1 - 1);
            }
        }
    }

    let min_unchanged = ((total_samples as f32) * STATIC_COL_MIN_UNCHANGED_RATIO).ceil() as u32;

    // Contiguous inward scan from `x = 0`.
    let mut start_cols = Vec::new();
    for x in 0..max_lat {
        if !col_scrolling[x] && unchanged[x] >= min_unchanged {
            start_cols.push(x);
        } else {
            break;
        }
    }

    // Contiguous inward scan from `x = w - 1`.
    let mut end_cols = Vec::new();
    for offset in 0..max_lat {
        let x = w - 1 - offset;
        if !col_scrolling[x] && unchanged[x] >= min_unchanged {
            end_cols.push(x);
        } else {
            break;
        }
    }

    let mut buckets: HashMap<u32, (u32, u64, u64, u64)> = HashMap::with_capacity(32);
    let mut left_band = finalize_lateral_side(
        prev,
        curr,
        line_bytes,
        &start_cols,
        &sample_ys,
        &append_ys,
        &mut buckets,
    );
    let mut right_band = finalize_lateral_side(
        prev,
        curr,
        line_bytes,
        &end_cols,
        &sample_ys,
        &append_ys,
        &mut buckets,
    );

    // Ensure an active scrolling center span of at least max(20% width, 16px) remains.
    let min_active = (w / 5).max(16);
    if let (Some(l), Some(r)) = (&left_band, &right_band) {
        if r.x0.saturating_sub(l.x1) < min_active {
            // Keep the wider (primary) sidebar if both together would squeeze the scrolling center.
            if (l.x1 - l.x0) >= (r.x1 - r.x0) {
                right_band = None;
            } else {
                left_band = None;
            }
        }
    }

    (left_band, right_band)
}

/// Detect whether a stationary lateral sidebar `[band.x0..band.x1)` has a pinned bottom footer
/// (e.g. Tencent Docs `使用 腾讯文档 发布 ?`, Notion footer, Feishu footer, tinted bottom bar)
/// sitting at the bottom of `core_y0..core_y1`.
///
/// Returns `Some((footer_y0, footer_h))` where `footer_y0 + footer_h == core_y1`.
fn detect_sidebar_footer(
    prev: &[u8],
    curr: &[u8],
    cross_dim: u32,
    core_y0: usize,
    core_y1: usize,
    band: &LateralBandInfo,
) -> Option<(usize, usize)> {
    let core_len = core_y1.saturating_sub(core_y0);
    let max_footer_h = (core_len / 3).min(140);
    if max_footer_h < 6 || band.x1 <= band.x0 + 4 {
        return None;
    }

    // Exclude preserved boundary divider columns from inner footer row scans.
    let mut inner_x0 = band.x0;
    let mut inner_x1 = band.x1;
    for &(dx, _) in &band.dividers {
        if dx == inner_x0 {
            inner_x0 += 1;
        } else if dx + 1 == inner_x1 {
            inner_x1 -= 1;
        }
    }
    if inner_x1 <= inner_x0 + 2 {
        return None;
    }

    let line_bytes = (cross_dim as usize) * 4;
    let inner_w = inner_x1 - inner_x0;
    let scan_top = core_y1.saturating_sub(max_footer_h + 16).max(core_y0);

    // Row classification helpers over `[inner_x0 .. inner_x1)`:
    let is_static_row = |y: usize| -> bool {
        let p_line = &prev[y * line_bytes..(y + 1) * line_bytes];
        let c_line = &curr[y * line_bytes..(y + 1) * line_bytes];
        line_pixel_mad(p_line, c_line, inner_x0, inner_x1) <= STICKY_EDGE_MAX_MAD
    };

    let row_non_bg_count = |y: usize| -> usize {
        let row_off = y * line_bytes;
        let mut non_bg = 0usize;
        for x in inner_x0..inner_x1 {
            if max_bgr_diff(pixel_bgr(curr, row_off + x * 4), band.bg_bgr) > 10 {
                non_bg += 1;
            }
        }
        non_bg
    };

    let is_bg_row = |y: usize| -> bool { row_non_bg_count(y) == 0 };

    // Detect a 1–3px horizontal separator hairline spanning >= 75% of the sidebar inner width
    // in a uniform color distinct from `band.bg_bgr`.
    let is_h_divider_row = |y: usize| -> Option<[u8; 3]> {
        let row_off = y * line_bytes;
        let mid_bgr = pixel_bgr(curr, row_off + (inner_x0 + inner_w / 2) * 4);
        if max_bgr_diff(mid_bgr, band.bg_bgr) < 8 {
            return None;
        }
        let mut match_mid = 0usize;
        for x in inner_x0..inner_x1 {
            if max_bgr_diff(pixel_bgr(curr, row_off + x * 4), mid_bgr) <= 6 {
                match_mid += 1;
            }
        }
        if (match_mid * 100) >= (inner_w * 75) {
            Some(mid_bgr)
        } else {
            None
        }
    };

    // Case 1: Flush-bottom tinted/solid footer bar whose background differs from `band.bg_bgr`.
    {
        let probe_y = core_y1 - 1;
        if is_static_row(probe_y) {
            let mut buckets: HashMap<u32, (u32, u64, u64, u64)> = HashMap::with_capacity(16);
            let probe_top = core_y1.saturating_sub(4).max(core_y0);
            for y in probe_top..core_y1 {
                let row_off = y * line_bytes;
                for x in inner_x0..inner_x1 {
                    let px = pixel_bgr(curr, row_off + x * 4);
                    let e = buckets.entry(bgr_bucket_key(px)).or_insert((0, 0, 0, 0));
                    e.0 += 1;
                    e.1 += px[0] as u64;
                    e.2 += px[1] as u64;
                    e.3 += px[2] as u64;
                }
            }
            let (bar_bg, _) = dominant_bgr_from_buckets(&buckets);
            if max_bgr_diff(bar_bg, band.bg_bgr) >= 8 {
                let row_off = probe_y * line_bytes;
                let mut bottom_match = 0usize;
                for x in inner_x0..inner_x1 {
                    if max_bgr_diff(pixel_bgr(curr, row_off + x * 4), bar_bg) <= 8 {
                        bottom_match += 1;
                    }
                }
                if (bottom_match * 100) >= (inner_w * 70) {
                    let min_top = core_y1.saturating_sub(max_footer_h).max(core_y0);
                    let mut top = probe_y;
                    let mut valid = true;
                    while top > min_top {
                        let next_y = top - 1;
                        let r_off = next_y * line_bytes;
                        let mut bar_cnt = 0usize;
                        let mut bg_cnt = 0usize;
                        for x in inner_x0..inner_x1 {
                            let px = pixel_bgr(curr, r_off + x * 4);
                            if max_bgr_diff(px, bar_bg) <= 8 {
                                bar_cnt += 1;
                            }
                            if max_bgr_diff(px, band.bg_bgr) <= 8 {
                                bg_cnt += 1;
                            }
                        }
                        if (bg_cnt * 100) >= (inner_w * 60) {
                            break;
                        }
                        if !is_static_row(next_y) {
                            valid = false;
                            break;
                        }
                        if (bar_cnt * 100) >= (inner_w * 35) || is_h_divider_row(next_y).is_some() {
                            top = next_y;
                        } else {
                            break;
                        }
                    }
                    let fh = core_y1 - top;
                    if valid && fh >= 8 && fh <= max_footer_h {
                        // Ensure the tinted bar actually ends before reaching `min_top` (i.e. it's a
                        // bottom footer bar, not the entire sidebar having a different tint).
                        if top > core_y0 && (top > min_top || is_bg_row(top - 1)) {
                            return Some((top, fh));
                        }
                    }
                }
            }
        }
    }

    // Case 2: Standard pinned footer separated by a blank gap OR a 1–3px horizontal top border.
    let max_pad = (core_len / 6).min(48);
    let mut y = core_y1;
    let mut pad_rows = 0usize;
    while y > scan_top && pad_rows <= max_pad {
        y -= 1;
        if !is_static_row(y) {
            return None;
        }
        if !is_bg_row(y) {
            break;
        }
        pad_rows += 1;
    }
    if pad_rows > max_pad || is_bg_row(y) {
        return None;
    }

    let content_bot = y + 1;
    let gap_threshold = if core_len >= 240 { 10 } else { 8 };
    let min_footer_top = core_y1.saturating_sub(max_footer_h).max(core_y0);

    let mut last_content_y = y;
    let mut blank_run = 0usize;
    let mut cur = y;

    loop {
        if is_bg_row(cur) {
            blank_run += 1;
            if blank_run >= gap_threshold {
                let fh = core_y1 - last_content_y;
                return if fh >= 6 && fh <= max_footer_h {
                    Some((last_content_y, fh))
                } else {
                    None
                };
            }
        } else {
            if !is_static_row(cur) {
                return None;
            }
            // Check for a 1–3px horizontal separator line above the footer content.
            if content_bot.saturating_sub(cur) >= 8 && cur >= min_footer_top {
                if let Some(div_color) = is_h_divider_row(cur) {
                    let mut div_top = cur;
                    let mut thickness = 1usize;
                    while div_top > core_y0 && thickness <= 3 {
                        if let Some(above_color) = is_h_divider_row(div_top - 1) {
                            if max_bgr_diff(above_color, div_color) <= 6 {
                                div_top -= 1;
                                thickness += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    if thickness <= 3 {
                        let fh = core_y1 - div_top;
                        if fh >= 6 && fh <= max_footer_h {
                            return Some((div_top, fh));
                        }
                    }
                }
            }
            blank_run = 0;
            last_content_y = cur;
        }

        if cur == core_y0 {
            // Reached the top of the scrolling core: if there was blank space above the footer,
            // accept it; if non-bg content ran continuously all the way to `core_y0`, reject.
            let fh = core_y1 - last_content_y;
            return if blank_run > 0 && fh >= 6 && fh <= max_footer_h {
                Some((last_content_y, fh))
            } else {
                None
            };
        }

        if cur <= min_footer_top && blank_run == 0 {
            // Reached max footer height while still inside dense continuous content (e.g. full-height
            // TOC with no footer) -> do NOT yank regular TOC content down to the bottom.
            return None;
        }
        if cur <= scan_top {
            return None;
        }

        cur -= 1;
    }
}

/// Fill rows `[y_start..y_end)` in lateral band `[band.x0..band.x1)` with the sidebar's clean
/// dominant background color and preserved 1–2px boundary divider hairlines.
fn fill_lateral_band_rows(
    buf: &mut [u8],
    cross_dim: u32,
    y_start: usize,
    y_end: usize,
    band: &LateralBandInfo,
) {
    let line_bytes = (cross_dim as usize) * 4;
    let bg_px = [band.bg_bgr[0], band.bg_bgr[1], band.bg_bgr[2], 255u8];
    for y in y_start..y_end {
        let row_off = y * line_bytes;
        for x in band.x0..band.x1 {
            let off = row_off + x * 4;
            buf[off..off + 4].copy_from_slice(&bg_px);
        }
        for &(div_x, div_bgr) in &band.dividers {
            if div_x >= band.x0 && div_x < band.x1 {
                let off = row_off + div_x * 4;
                buf[off] = div_bgr[0];
                buf[off + 1] = div_bgr[1];
                buf[off + 2] = div_bgr[2];
                buf[off + 3] = 255;
            }
        }
    }
}

/// Determine the tight horizontal range `[trim_x0..trim_x1)` within `band` to capture for a
/// `SavedLateralFooter` (always keeps any vertical divider, and trims trailing uniform padding
/// on borderless same-color sidebars so stamping never overwrites wide main-pane elements).
fn footer_capture_x_range(
    curr: &[u8],
    cross_dim: u32,
    y0: usize,
    y1: usize,
    band: &LateralBandInfo,
    is_start_side: bool,
) -> (usize, usize) {
    let has_inner_divider = band.dividers.iter().any(|&(dx, _)| {
        if is_start_side {
            dx + 2 >= band.x1
        } else {
            dx <= band.x0 + 1
        }
    });
    if has_inner_divider {
        return (band.x0, band.x1);
    }
    let line_bytes = (cross_dim as usize) * 4;
    if is_start_side {
        let mut max_non_bg = band.x0;
        for y in y0..y1 {
            let row_off = y * line_bytes;
            for x in band.x0..band.x1 {
                if max_bgr_diff(pixel_bgr(curr, row_off + x * 4), band.bg_bgr) > 8 {
                    max_non_bg = max_non_bg.max(x);
                }
            }
        }
        (band.x0, (max_non_bg + 3).min(band.x1))
    } else {
        let mut min_non_bg = band.x1.saturating_sub(1);
        for y in y0..y1 {
            let row_off = y * line_bytes;
            for x in band.x0..band.x1 {
                if max_bgr_diff(pixel_bgr(curr, row_off + x * 4), band.bg_bgr) > 8 {
                    min_non_bg = min_non_bg.min(x);
                }
            }
        }
        (min_non_bg.saturating_sub(2).max(band.x0), band.x1)
    }
}

fn copy_rect_from_strips(
    strips: &[u8],
    cross_dim: u32,
    y0: usize,
    height: usize,
    x0: usize,
    x1: usize,
) -> Vec<u8> {
    let line_bytes = (cross_dim as usize) * 4;
    let rect_w_bytes = (x1 - x0) * 4;
    let mut out = vec![0u8; height * rect_w_bytes];
    for r in 0..height {
        let src = (y0 + r) * line_bytes + x0 * 4;
        let dst = r * rect_w_bytes;
        out[dst..dst + rect_w_bytes].copy_from_slice(&strips[src..src + rect_w_bytes]);
    }
    out
}

fn stamp_rect_into_strips(
    strips: &mut [u8],
    cross_dim: u32,
    y0: usize,
    height: usize,
    x0: usize,
    x1: usize,
    rect_pixels: &[u8],
) {
    let line_bytes = (cross_dim as usize) * 4;
    let rect_w_bytes = (x1 - x0) * 4;
    for r in 0..height {
        let dst = (y0 + r) * line_bytes + x0 * 4;
        let src = r * rect_w_bytes;
        strips[dst..dst + rect_w_bytes].copy_from_slice(&rect_pixels[src..src + rect_w_bytes]);
    }
}

// ============================================================================
// Public `LongShotStitcher`
// ============================================================================

/// Scrolling / Long Screenshot Stitcher (Vertical + Horizontal, Auto-Scroll, Scanner Drag,
/// Smart Multi-Region Sticky Sidebar & Header/Footer Suppression, `[PRO/PAID]` Auto-Trim on
/// Reverse Scroll, manual `J`/`K`/middle-delete trims, and `> 29,000 px` Super-Long mode).
pub struct LongShotStitcher {
    config: LongShotConfig,
    /// Perpendicular dimension (`width` for Vertical, `height` for Horizontal).
    cross_dim: u32,
    /// Single viewport length along scroll axis (`height` for Vertical, `width` for Horizontal).
    viewport_len: u32,
    /// Strip-major stitched body buffer (`body_len * cross_dim * 4` bytes; excludes `saved_sticky_tail`).
    lines: Vec<u8>,
    /// Per-line visual fingerprints (`sigs.len() == body_len`).
    sigs: Vec<LineSig>,
    /// Cross-axis span `[x0..x1)` over which `self.sigs` was computed.
    sig_span: (usize, usize),
    /// Last matched viewport in strip-major order (length = `viewport_len`).
    last_viewport: Vec<u8>,
    /// Index in `lines` where the latest matched viewport's scrolling core starts.
    current_anchor: usize,
    /// Currently detected sticky header / footer band sizes along the scroll axis.
    sticky_head: usize,
    sticky_tail: usize,
    /// Latest full-width sticky bottom/right bar strip (`sticky_tail * cross_dim * 4` bytes),
    /// composited ONCE at the very end in `finalize()` and `build_preview_thumbnail()`.
    saved_sticky_tail: Vec<u8>,
    /// Pinned bottom/end footer captured from a stationary start-side lateral sidebar
    /// (left sidebar in Vertical, sticky top header in Horizontal), stamped ONCE at the bottom.
    saved_start_footer: Option<SavedLateralFooter>,
    /// Pinned bottom/end footer captured from a stationary end-side lateral sidebar
    /// (right sidebar in Vertical, sticky bottom bar in Horizontal), stamped ONCE at the bottom.
    saved_end_footer: Option<SavedLateralFooter>,
    /// Last detected static lateral sidebar widths (for reverse-scroll match recovery).
    last_static_start: usize,
    last_static_end: usize,
    /// Metadata preserved from first frame.
    origin: PhysicalPoint,
    dpi_scale: f32,
    hdr_applied: bool,
    last_confidence: f32,
    frame_count: usize,
}

impl LongShotStitcher {
    pub fn new(config: LongShotConfig) -> Self {
        Self {
            config,
            cross_dim: 0,
            viewport_len: 0,
            lines: Vec::new(),
            sigs: Vec::new(),
            sig_span: (0, 0),
            last_viewport: Vec::new(),
            current_anchor: 0,
            sticky_head: 0,
            sticky_tail: 0,
            saved_sticky_tail: Vec::new(),
            saved_start_footer: None,
            saved_end_footer: None,
            last_static_start: 0,
            last_static_end: 0,
            origin: PhysicalPoint::default(),
            dpi_scale: 1.0,
            hdr_applied: false,
            last_confidence: 1.0,
            frame_count: 0,
        }
    }

    pub fn config(&self) -> &LongShotConfig {
        &self.config
    }

    pub fn set_auto_trim_on_reverse(&mut self, enabled: bool) {
        self.config.auto_trim_on_reverse = enabled;
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    pub fn last_confidence(&self) -> f32 {
        self.last_confidence
    }

    /// Current viewport offset along the scroll axis (for live preview green-box indicator).
    pub fn current_viewport_offset(&self) -> u32 {
        self.current_anchor.saturating_sub(self.sticky_head) as u32
    }

    /// Total stitched length along the active scroll axis (height for Vertical, width for Horizontal),
    /// including any separately stored sticky bottom/right bar.
    pub fn total_length(&self) -> u32 {
        (self.sigs.len() + self.sticky_tail) as u32
    }

    /// Clear all stitched state and reset for a fresh capture (`L` reset).
    pub fn reset(&mut self) {
        self.cross_dim = 0;
        self.viewport_len = 0;
        self.lines.clear();
        self.sigs.clear();
        self.sig_span = (0, 0);
        self.last_viewport.clear();
        self.current_anchor = 0;
        self.sticky_head = 0;
        self.sticky_tail = 0;
        self.saved_sticky_tail.clear();
        self.saved_start_footer = None;
        self.saved_end_footer = None;
        self.last_static_start = 0;
        self.last_static_end = 0;
        self.last_confidence = 1.0;
        self.frame_count = 0;
    }

    /// Ensure panorama signatures over `match_span` are ready for matching.
    /// Returns `None` when `self.sigs` itself matches `match_span` (zero-allocation fast path),
    /// or `Some((window_sigs, min_p))` when the panorama is huge (`> 4096` lines) and we compute
    /// signatures only over the active search window.
    fn prepare_match_sigs(
        &mut self,
        body_end: usize,
        core_len: usize,
        match_span: (usize, usize),
    ) -> Option<(Vec<LineSig>, usize)> {
        if self.sig_span == match_span {
            return None;
        }
        if self.sigs.len() <= 4096 {
            self.sigs = compute_sigs_range(
                &self.lines,
                self.cross_dim,
                0,
                self.sigs.len(),
                match_span.0,
                match_span.1,
            );
            self.sig_span = match_span;
            None
        } else {
            let min_p = self
                .current_anchor
                .saturating_sub((core_len * 16).max(4096));
            let win_sigs = compute_sigs_range(
                &self.lines,
                self.cross_dim,
                min_p,
                body_end,
                match_span.0,
                match_span.1,
            );
            Some((win_sigs, min_p))
        }
    }

    /// Evaluate unmasked and sticky-edge-masked match candidates over `match_span`, proving whether
    /// any candidate sticky header/footer is genuine rather than coincidental blank margin.
    fn match_with_span(
        &mut self,
        curr_strips: &[u8],
        match_span: (usize, usize),
    ) -> Option<(MatchCandidate, usize, usize)> {
        let h = self.viewport_len as usize;
        let (x0, x1) = match_span;
        let curr_sigs = compute_sigs_range(curr_strips, self.cross_dim, 0, h, x0, x1);

        let body_len = self.sigs.len();
        let temp_sigs = self.prepare_match_sigs(body_len, h, match_span);
        let (pano_sigs, pano_sig_offset): (&[LineSig], usize) = match temp_sigs {
            Some((ref v, off)) => (v.as_slice(), off),
            None => (self.sigs.as_slice(), 0),
        };

        // Evaluate unmasked match across full viewport [0..h].
        let unmasked = find_best_match(
            &self.lines,
            pano_sigs,
            pano_sig_offset,
            body_len,
            curr_strips,
            &curr_sigs,
            self.cross_dim,
            self.current_anchor,
            0,
            h,
            x0,
            x1,
        );

        // Detect potential sticky scroll-axis header / footer bands within active columns `[x0..x1)`.
        let (cand_head, cand_tail) = detect_sticky_scroll_edges(
            &self.last_viewport,
            curr_strips,
            self.cross_dim,
            self.viewport_len,
            x0,
            x1,
        );

        if cand_head == 0 && cand_tail == 0 {
            return unmasked.map(|u| (u, 0, 0));
        }

        let core_start = cand_head;
        let core_end = h.saturating_sub(cand_tail);
        // If `cand_tail` exceeds `self.sticky_tail` (e.g. first frame revealing a sticky bottom bar),
        // exclude the not-yet-peeled tail rows from the end of `self.lines` when matching.
        let extra_tail_in_lines = cand_tail.saturating_sub(self.sticky_tail);
        let masked_body_end = body_len.saturating_sub(extra_tail_in_lines);
        let ref_anchor = self
            .current_anchor
            .saturating_sub(self.sticky_head)
            .saturating_add(core_start);

        let masked = find_best_match(
            &self.lines,
            pano_sigs,
            pano_sig_offset,
            masked_body_end,
            curr_strips,
            &curr_sigs,
            self.cross_dim,
            ref_anchor,
            core_start,
            core_end,
            x0,
            x1,
        );

        let Some(mut m) = masked else {
            return unmasked.map(|u| (u, 0, 0));
        };

        if m.confidence < MATCH_CONFIDENCE_THRESHOLD {
            return unmasked.map(|u| (u, 0, 0));
        }

        // Prove whether `cand_head` and `cand_tail` are genuinely sticky (did NOT scroll with content).
        let dy_signed = (m.anchor as isize) - (ref_anchor as isize);

        let head_proven = if cand_head == 0 {
            false
        } else if self.sticky_head > 0 && cand_head >= self.sticky_head {
            true
        } else if m.anchor >= cand_head {
            let (shifted_mad, _, _) = verify_overlap_pixels_span(
                &self.lines,
                curr_strips,
                self.cross_dim,
                m.anchor - cand_head,
                0,
                cand_head,
                x0,
                x1,
            );
            shifted_mad > STICKY_EDGE_MAX_MAD
        } else {
            false
        };

        let tail_proven = if cand_tail == 0 {
            false
        } else if self.sticky_tail > 0 && cand_tail >= self.sticky_tail {
            true
        } else if dy_signed > 0 {
            let dy = dy_signed as usize;
            let yc_start = (h - cand_tail).saturating_sub(dy).max(cand_head);
            let yc_end = h.saturating_sub(dy).min(h - cand_tail);
            if yc_end > yc_start {
                let len = yc_end - yc_start;
                let yp_start = yc_start + dy;
                let (shifted_mad, _, _) = verify_overlap_pixels_span(
                    &self.last_viewport,
                    curr_strips,
                    self.cross_dim,
                    yp_start,
                    yc_start,
                    len,
                    x0,
                    x1,
                );
                shifted_mad > STICKY_EDGE_MAX_MAD
            } else {
                false
            }
        } else if dy_signed < 0 {
            let dy = (-dy_signed) as usize;
            let yp_start = (h - cand_tail).saturating_sub(dy).max(cand_head);
            let yp_end = h.saturating_sub(dy).min(h - cand_tail);
            if yp_end > yp_start {
                let len = yp_end - yp_start;
                let yc_start = yp_start + dy;
                let (shifted_mad, _, _) = verify_overlap_pixels_span(
                    &self.last_viewport,
                    curr_strips,
                    self.cross_dim,
                    yp_start,
                    yc_start,
                    len,
                    x0,
                    x1,
                );
                shifted_mad > STICKY_EDGE_MAX_MAD
            } else {
                false
            }
        } else {
            false
        };

        if !head_proven && !tail_proven {
            // Neither edge proved sticky (just matching uniform top/bottom margins).
            return match unmasked {
                Some(u) if u.confidence >= MATCH_CONFIDENCE_THRESHOLD => Some((u, 0, 0)),
                _ => {
                    m.core_end = h;
                    Some((m, m.core_start, 0))
                }
            };
        }

        // If `cand_tail` was only a uniform margin while `cand_head` was truly sticky, keep full bottom.
        let eff_tail = if tail_proven {
            cand_tail
        } else {
            m.core_end = h;
            0
        };
        let eff_head = m.core_start;

        match unmasked {
            Some(u) => {
                // Masked wins whenever sticky bars are proven AND masked fidelity matches or beats unmasked!
                if m.mad <= u.mad + 0.5 || u.confidence < MATCH_CONFIDENCE_THRESHOLD {
                    Some((m, eff_head, eff_tail))
                } else {
                    Some((u, 0, 0))
                }
            }
            None => Some((m, eff_head, eff_tail)),
        }
    }

    /// Retroactively handle pinned sidebar footer capture/erasure (on first lock-on) or live refresh.
    #[allow(clippy::too_many_arguments)]
    fn handle_lateral_footer_on_forward(
        &mut self,
        curr_strips: &[u8],
        effective_body_end: usize,
        core_y0: usize,
        core_y1: usize,
        band: Option<&LateralBandInfo>,
        is_start_side: bool,
    ) {
        let Some(band) = band else {
            // Sidebar is actively scrolling on this step -> drop any previously saved pinned footer
            // so we never stamp stale pixels over newly scrolled sidebar content.
            if is_start_side {
                self.saved_start_footer = None;
            } else {
                self.saved_end_footer = None;
            }
            return;
        };

        let existing_present = if is_start_side {
            self.saved_start_footer.is_some()
        } else {
            self.saved_end_footer.is_some()
        };

        if !existing_present {
            if let Some((footer_y0, footer_h)) = detect_sidebar_footer(
                &self.last_viewport,
                curr_strips,
                self.cross_dim,
                core_y0,
                core_y1,
                band,
            ) {
                if effective_body_end >= footer_h {
                    let erase_y0 = effective_body_end - footer_h;
                    // Verify `self.lines[erase_y0..effective_body_end]` actually holds that footer.
                    let (check_mad, _, _) = verify_overlap_pixels_span(
                        &self.lines,
                        &self.last_viewport,
                        self.cross_dim,
                        erase_y0,
                        footer_y0,
                        footer_h,
                        band.x0,
                        band.x1,
                    );
                    if check_mad <= 8.0 {
                        let (cap_x0, cap_x1) = footer_capture_x_range(
                            curr_strips,
                            self.cross_dim,
                            footer_y0,
                            footer_y0 + footer_h,
                            band,
                            is_start_side,
                        );
                        let original_erased_pixels = copy_rect_from_strips(
                            &self.lines,
                            self.cross_dim,
                            erase_y0,
                            footer_h,
                            cap_x0,
                            cap_x1,
                        );
                        let pixels = copy_rect_from_strips(
                            curr_strips,
                            self.cross_dim,
                            footer_y0,
                            footer_h,
                            cap_x0,
                            cap_x1,
                        );

                        // Cleanly backfill the footer's original position with sidebar bg + divider!
                        fill_lateral_band_rows(
                            &mut self.lines,
                            self.cross_dim,
                            erase_y0,
                            effective_body_end,
                            band,
                        );

                        // Keep `self.sigs` in sync if `sig_span` happened to touch `band`.
                        if band.x0 < self.sig_span.1 && band.x1 > self.sig_span.0 {
                            let updated = compute_sigs_range(
                                &self.lines,
                                self.cross_dim,
                                erase_y0,
                                effective_body_end,
                                self.sig_span.0,
                                self.sig_span.1,
                            );
                            self.sigs[erase_y0..effective_body_end].copy_from_slice(&updated);
                        }

                        let saved = SavedLateralFooter {
                            x0: cap_x0,
                            x1: cap_x1,
                            height: footer_h,
                            pixels,
                            erased_at_y: erase_y0,
                            original_erased_pixels,
                        };
                        if is_start_side {
                            self.saved_start_footer = Some(saved);
                        } else {
                            self.saved_end_footer = Some(saved);
                        }
                    }
                }
            }
        } else {
            // Refresh stored footer pixels from the latest viewport if still aligned & stationary.
            let slot = if is_start_side {
                &mut self.saved_start_footer
            } else {
                &mut self.saved_end_footer
            };
            if let Some(saved) = slot {
                if core_y1 >= saved.height && saved.x0 >= band.x0 && saved.x1 <= band.x1 {
                    let fy0 = core_y1 - saved.height;
                    let (still_static_mad, _, _) = verify_overlap_pixels_span(
                        &self.last_viewport,
                        curr_strips,
                        self.cross_dim,
                        fy0,
                        fy0,
                        saved.height,
                        saved.x0,
                        saved.x1,
                    );
                    if still_static_mad <= STICKY_EDGE_MAX_MAD {
                        saved.pixels = copy_rect_from_strips(
                            curr_strips,
                            self.cross_dim,
                            fy0,
                            saved.height,
                            saved.x0,
                            saved.x1,
                        );
                    }
                }
            }
        }
    }

    /// Reconcile a saved lateral footer during `[PRO]` reverse-scroll auto-trim rollback.
    fn reconcile_lateral_footer_on_rollback(
        lines: &mut [u8],
        sigs: &mut [LineSig],
        cross_dim: u32,
        sig_span: (usize, usize),
        footer_slot: &mut Option<SavedLateralFooter>,
        new_body_end: usize,
        sidebar_still_static: bool,
    ) {
        let Some(saved) = footer_slot.as_ref() else {
            return;
        };
        let erased_end = saved.erased_at_y + saved.height;
        if new_body_end <= saved.erased_at_y {
            *footer_slot = None;
        } else if new_body_end < erased_end || !sidebar_still_static {
            // Restore original pre-erase pixels into `lines` so rollback is 100% lossless!
            let total_rows = sigs.len();
            if erased_end <= total_rows {
                stamp_rect_into_strips(
                    lines,
                    cross_dim,
                    saved.erased_at_y,
                    saved.height,
                    saved.x0,
                    saved.x1,
                    &saved.original_erased_pixels,
                );
                if saved.x0 < sig_span.1 && saved.x1 > sig_span.0 {
                    let updated = compute_sigs_range(
                        lines,
                        cross_dim,
                        saved.erased_at_y,
                        erased_end,
                        sig_span.0,
                        sig_span.1,
                    );
                    sigs[saved.erased_at_y..erased_end].copy_from_slice(&updated);
                }
            }
            *footer_slot = None;
        }
    }

    /// Materialize separately stored lateral footers and full-width `saved_sticky_tail` directly
    /// into `self.lines` / `self.sigs` (used when manual trims cut into the bottom footer region).
    fn bake_all_footers_into_lines(&mut self) {
        let body_len = self.sigs.len();
        if let Some(f) = self.saved_start_footer.take() {
            if body_len >= f.height {
                let y0 = body_len - f.height;
                stamp_rect_into_strips(
                    &mut self.lines,
                    self.cross_dim,
                    y0,
                    f.height,
                    f.x0,
                    f.x1,
                    &f.pixels,
                );
                if f.x0 < self.sig_span.1 && f.x1 > self.sig_span.0 {
                    let updated = compute_sigs_range(
                        &self.lines,
                        self.cross_dim,
                        y0,
                        body_len,
                        self.sig_span.0,
                        self.sig_span.1,
                    );
                    self.sigs[y0..body_len].copy_from_slice(&updated);
                }
            }
        }
        if let Some(f) = self.saved_end_footer.take() {
            if body_len >= f.height {
                let y0 = body_len - f.height;
                stamp_rect_into_strips(
                    &mut self.lines,
                    self.cross_dim,
                    y0,
                    f.height,
                    f.x0,
                    f.x1,
                    &f.pixels,
                );
                if f.x0 < self.sig_span.1 && f.x1 > self.sig_span.0 {
                    let updated = compute_sigs_range(
                        &self.lines,
                        self.cross_dim,
                        y0,
                        body_len,
                        self.sig_span.0,
                        self.sig_span.1,
                    );
                    self.sigs[y0..body_len].copy_from_slice(&updated);
                }
            }
        }
        if self.sticky_tail > 0 && !self.saved_sticky_tail.is_empty() {
            let tail_sigs = compute_sigs_range(
                &self.saved_sticky_tail,
                self.cross_dim,
                0,
                self.sticky_tail,
                self.sig_span.0,
                self.sig_span.1,
            );
            self.lines.extend_from_slice(&self.saved_sticky_tail);
            self.sigs.extend_from_slice(&tail_sigs);
            self.saved_sticky_tail.clear();
            self.sticky_tail = 0;
        }
    }

    /// Feed a newly captured viewport frame; returns `(new_total_length, match_confidence, was_auto_trimmed)`.
    ///
    /// - On exact duplicate / stationary viewport: returns `(current_len, 1.0, false)`.
    /// - On forward scroll or Scanner Drag: appends only the newly revealed scrolling band,
    ///   suppressing sticky headers/footers and static lateral sidebars cleanly.
    /// - On reverse scroll with `[PRO]` `auto_trim_on_reverse == true`: rolls back the stitched
    ///   tail to the matched reverse anchor and returns `was_auto_trimmed = true`.
    /// - On temporary match failure (scrolled too fast / switched window): preserves existing
    ///   panorama safely and returns low `match_confidence` so the user can scroll back to recover.
    pub fn push_frame(&mut self, frame: &BgraFrame) -> Result<(u32, f32, bool), CaptureError> {
        if frame.width == 0 || frame.height == 0 {
            return Err(CaptureError::StitchFailed(
                "cannot push empty frame to LongShotStitcher".into(),
            ));
        }

        let (cross, along, curr_strips) = frame_to_strips(frame, self.config.direction);
        let default_span = inner_cross_span(cross);

        // First frame initializes the panorama.
        if self.sigs.is_empty() {
            let curr_sigs = compute_sigs_range(
                &curr_strips,
                cross,
                0,
                along as usize,
                default_span.0,
                default_span.1,
            );
            self.cross_dim = cross;
            self.viewport_len = along;
            self.lines = curr_strips.clone();
            self.sigs = curr_sigs;
            self.sig_span = default_span;
            self.last_viewport = curr_strips;
            self.current_anchor = 0;
            self.sticky_head = 0;
            self.sticky_tail = 0;
            self.saved_sticky_tail.clear();
            self.saved_start_footer = None;
            self.saved_end_footer = None;
            self.last_static_start = 0;
            self.last_static_end = 0;
            self.origin = frame.origin;
            self.dpi_scale = frame.dpi_scale;
            self.hdr_applied = frame.hdr_applied;
            self.last_confidence = 1.0;
            self.frame_count = 1;
            return Ok((along, 1.0, false));
        }

        if cross != self.cross_dim || along != self.viewport_len {
            return Err(CaptureError::StitchFailed(format!(
                "frame dimensions mismatch: expected cross={} along={}, got cross={} along={}",
                self.cross_dim, self.viewport_len, cross, along
            )));
        }

        let w = self.cross_dim as usize;
        let h = self.viewport_len as usize;
        let line_bytes = w * 4;

        // Fast check: stationary viewport (user hasn't scrolled yet).
        let (same_mad, _, _) = verify_overlap_pixels_span(
            &self.last_viewport,
            &curr_strips,
            self.cross_dim,
            0,
            0,
            h,
            default_span.0,
            default_span.1,
        );
        if same_mad < 1.2 {
            self.last_confidence = 1.0;
            return Ok((self.total_length(), 1.0, false));
        }

        // Phase 1: Preliminary lateral static-sidebar detection so fixed sidebars never dilute
        // overlap matching or sticky top/bottom bar detection!
        let (cand_lat_start, cand_lat_end) =
            detect_static_lateral_bands(&self.last_viewport, &curr_strips, cross, along, 0, h, None);

        let min_active = (w / 5).max(16);
        let lat_x0 = default_span
            .0
            .max(cand_lat_start.as_ref().map_or(0, |b| b.x1));
        let lat_x1 = default_span
            .1
            .min(cand_lat_end.as_ref().map_or(w, |b| b.x0));
        let active_span = if lat_x1.saturating_sub(lat_x0) >= min_active {
            (lat_x0, lat_x1)
        } else {
            default_span
        };

        // Attempt overlap match over the active scrolling columns `[active_span.0 .. active_span.1)`.
        let mut chosen = self.match_with_span(&curr_strips, active_span);

        // Safe fallback: if lateral-masked match failed, retry on `default_span` (and vice versa
        // if a previously detected sidebar was cleaned in `self.lines` and user scrolled back).
        let chosen_ok = chosen
            .as_ref()
            .is_some_and(|(m, _, _)| m.confidence >= MATCH_CONFIDENCE_THRESHOLD);
        if !chosen_ok && active_span != default_span {
            let fallback = self.match_with_span(&curr_strips, default_span);
            if fallback
                .as_ref()
                .is_some_and(|(m, _, _)| m.confidence >= MATCH_CONFIDENCE_THRESHOLD)
            {
                chosen = fallback;
            }
        } else if !chosen_ok
            && active_span == default_span
            && (self.last_static_start > 0 || self.last_static_end > 0)
        {
            let prev_x0 = default_span.0.max(self.last_static_start);
            let prev_x1 = default_span.1.min(w.saturating_sub(self.last_static_end));
            if prev_x1.saturating_sub(prev_x0) >= min_active {
                let fallback = self.match_with_span(&curr_strips, (prev_x0, prev_x1));
                if fallback
                    .as_ref()
                    .is_some_and(|(m, _, _)| m.confidence >= MATCH_CONFIDENCE_THRESHOLD)
                {
                    chosen = fallback;
                }
            }
        }

        let Some((m, active_head, active_tail)) = chosen else {
            self.last_confidence = 0.0;
            return Ok((self.total_length(), 0.0, false));
        };

        self.last_confidence = m.confidence;
        if m.confidence < MATCH_CONFIDENCE_THRESHOLD {
            // Temporary match failure — keep panorama intact so user can scroll back to recover.
            return Ok((self.total_length(), m.confidence, false));
        }

        let core_len = m.core_end - m.core_start;
        self.frame_count += 1;

        if m.is_reverse {
            // User scrolled backward into previously stitched region.
            if self.config.auto_trim_on_reverse {
                // [PRO/PAID] Roll back the stitched tail to the end of this reverse-matched viewport.
                let new_body_end = (m.anchor + core_len).min(self.sigs.len());

                let (rev_start, rev_end) = detect_static_lateral_bands(
                    &self.last_viewport,
                    &curr_strips,
                    cross,
                    along,
                    active_head,
                    h - active_tail,
                    None,
                );
                Self::reconcile_lateral_footer_on_rollback(
                    &mut self.lines,
                    &mut self.sigs,
                    self.cross_dim,
                    self.sig_span,
                    &mut self.saved_start_footer,
                    new_body_end,
                    rev_start.is_some(),
                );
                Self::reconcile_lateral_footer_on_rollback(
                    &mut self.lines,
                    &mut self.sigs,
                    self.cross_dim,
                    self.sig_span,
                    &mut self.saved_end_footer,
                    new_body_end,
                    rev_end.is_some(),
                );

                self.sigs.truncate(new_body_end);
                self.lines.truncate(new_body_end * line_bytes);

                // Store latest full-width sticky bottom bar separately (never duplicated into `lines`).
                self.sticky_tail = active_tail;
                if active_tail > 0 {
                    let tail_start = m.core_end;
                    self.saved_sticky_tail.clear();
                    self.saved_sticky_tail.extend_from_slice(
                        &curr_strips[tail_start * line_bytes..h * line_bytes],
                    );
                } else {
                    self.saved_sticky_tail.clear();
                }

                self.current_anchor = m.anchor;
                self.sticky_head = active_head;
                self.last_viewport = curr_strips;
                return Ok((self.total_length(), m.confidence, true));
            } else {
                // Non-destructive reverse tracking: move green tracking box without trimming.
                self.current_anchor = m.anchor;
                self.sticky_head = active_head;
                self.last_viewport = curr_strips;
                return Ok((self.total_length(), m.confidence, false));
            }
        }

        // Forward scroll (or Scanner Drag continuation):
        // If this step newly discovered (or grew) a full-width sticky bottom bar, peel those rows
        // off the end of `self.lines` once so `self.lines` holds ONLY the scrolling body.
        let extra_tail_in_lines = active_tail.saturating_sub(self.sticky_tail);
        let effective_body_end = self.sigs.len().saturating_sub(extra_tail_in_lines);
        let desired_body_end = m.anchor + core_len;

        if desired_body_end > effective_body_end {
            if extra_tail_in_lines > 0 {
                self.sigs.truncate(effective_body_end);
                self.lines.truncate(effective_body_end * line_bytes);
            }

            let overlap = effective_body_end - m.anchor;
            let append_start = m.core_start + overlap;
            let max_body_lines = (MAX_PNG_LONG_PX as usize).saturating_sub(active_tail);
            let available_slots = max_body_lines.saturating_sub(self.sigs.len());
            let new_count = (m.core_end - append_start).min(available_slots);

            if new_count > 0 {
                let scroll_dy = m.core_end - append_start;
                let core_y0 = active_head;
                let core_y1 = h - active_tail;

                // Phase 2: Confirm stationary lateral sidebars with known exact `scroll_dy` &
                // newly-appended bottom band `[core_y1 - dy .. core_y1)`.
                let (lat_start, lat_end) = detect_static_lateral_bands(
                    &self.last_viewport,
                    &curr_strips,
                    cross,
                    along,
                    core_y0,
                    core_y1,
                    Some(scroll_dy),
                );

                // Retroactively capture & erase any pinned sidebar bottom footer from `self.lines`
                // BEFORE appending new rows so it appears EXACTLY ONCE at the final bottom!
                self.handle_lateral_footer_on_forward(
                    &curr_strips,
                    effective_body_end,
                    core_y0,
                    core_y1,
                    lat_start.as_ref(),
                    true,
                );
                self.handle_lateral_footer_on_forward(
                    &curr_strips,
                    effective_body_end,
                    core_y0,
                    core_y1,
                    lat_end.as_ref(),
                    false,
                );

                let append_end = append_start + new_count;
                let appended_y0 = self.sigs.len();
                self.lines.extend_from_slice(
                    &curr_strips[append_start * line_bytes..append_end * line_bytes],
                );
                let appended_y1 = appended_y0 + new_count;

                // Cleanly fill stationary sidebar columns in newly appended rows with dominant
                // sidebar background + preserved 1–2px vertical divider hairline (ZERO repetition!).
                if let Some(ref band) = lat_start {
                    fill_lateral_band_rows(&mut self.lines, cross, appended_y0, appended_y1, band);
                }
                if let Some(ref band) = lat_end {
                    fill_lateral_band_rows(&mut self.lines, cross, appended_y0, appended_y1, band);
                }

                // Append matching `LineSig`s directly from the finalized `self.lines` rows.
                let new_sigs = compute_sigs_range(
                    &self.lines,
                    self.cross_dim,
                    appended_y0,
                    appended_y1,
                    self.sig_span.0,
                    self.sig_span.1,
                );
                self.sigs.extend_from_slice(&new_sigs);

                self.last_static_start = lat_start.as_ref().map_or(0, |b| b.x1);
                self.last_static_end = lat_end.as_ref().map_or(0, |b| w - b.x0);
            }

            // Store latest full-width sticky bottom/right bar separately to composite ONCE at end.
            self.sticky_tail = active_tail;
            if active_tail > 0 {
                let tail_start = m.core_end;
                self.saved_sticky_tail.clear();
                self.saved_sticky_tail
                    .extend_from_slice(&curr_strips[tail_start * line_bytes..h * line_bytes]);
            } else {
                self.saved_sticky_tail.clear();
            }
        }

        self.current_anchor = m.anchor;
        self.sticky_head = active_head;
        self.last_viewport = curr_strips;

        Ok((self.total_length(), m.confidence, false))
    }

    /// Apply manual `J` (`TrimBefore`), `K` (`TrimAfter`), or middle-band delete trim operations.
    /// Returns `true` if the panorama was modified, `false` if the operation was out-of-range/no-op.
    pub fn apply_trim(&mut self, op: LongShotTrimOp) -> bool {
        let total = self.total_length() as usize;
        if total <= 1 || self.cross_dim == 0 {
            return false;
        }
        let line_bytes = (self.cross_dim as usize) * 4;
        let body_len = self.sigs.len();
        let max_lat_footer_h = self
            .saved_start_footer
            .as_ref()
            .map_or(0, |f| f.height)
            .max(self.saved_end_footer.as_ref().map_or(0, |f| f.height));

        match op {
            LongShotTrimOp::TrimBefore(pos) => {
                let pos = pos as usize;
                if pos == 0 || pos >= total {
                    return false;
                }
                // Keep bottom footers live when trimming safely above them; otherwise bake first.
                if pos < body_len && (body_len - pos) >= max_lat_footer_h {
                    self.sigs.drain(0..pos);
                    self.lines.drain(0..pos * line_bytes);
                    self.current_anchor = self.current_anchor.saturating_sub(pos);
                    self.sticky_head = 0;
                    if let Some(ref mut f) = self.saved_start_footer {
                        f.erased_at_y = f.erased_at_y.saturating_sub(pos);
                    }
                    if let Some(ref mut f) = self.saved_end_footer {
                        f.erased_at_y = f.erased_at_y.saturating_sub(pos);
                    }
                    true
                } else {
                    self.bake_all_footers_into_lines();
                    self.sigs.drain(0..pos);
                    self.lines.drain(0..pos * line_bytes);
                    self.current_anchor = self.current_anchor.saturating_sub(pos);
                    self.sticky_head = 0;
                    true
                }
            }
            LongShotTrimOp::TrimAfter(pos) => {
                let pos = pos as usize;
                if pos == 0 || pos >= total {
                    return false;
                }
                // Baking guarantees exact visual coordinates when trimming the bottom edge.
                self.bake_all_footers_into_lines();
                self.sigs.truncate(pos);
                self.lines.truncate(pos * line_bytes);
                self.current_anchor = self.current_anchor.min(pos.saturating_sub(1));
                self.sticky_tail = 0;
                true
            }
            LongShotTrimOp::DeleteMiddleBand { start, end } => {
                let start = start as usize;
                let end = end as usize;
                if start >= end || end > total || (end - start) >= total {
                    return false;
                }
                let removed = end - start;
                let touches_bottom =
                    end > body_len.saturating_sub(max_lat_footer_h) || (body_len - removed) < max_lat_footer_h;
                if !touches_bottom {
                    self.sigs.drain(start..end);
                    self.lines.drain(start * line_bytes..end * line_bytes);
                    if self.current_anchor >= end {
                        self.current_anchor -= removed;
                    } else if self.current_anchor > start {
                        self.current_anchor = start;
                    }
                    if start == 0 {
                        self.sticky_head = 0;
                    }
                    if let Some(ref mut f) = self.saved_start_footer {
                        if f.erased_at_y >= end {
                            f.erased_at_y -= removed;
                        } else if f.erased_at_y > start {
                            f.erased_at_y = start;
                        }
                    }
                    if let Some(ref mut f) = self.saved_end_footer {
                        if f.erased_at_y >= end {
                            f.erased_at_y -= removed;
                        } else if f.erased_at_y > start {
                            f.erased_at_y = start;
                        }
                    }
                    true
                } else {
                    self.bake_all_footers_into_lines();
                    self.sigs.drain(start..end);
                    self.lines.drain(start * line_bytes..end * line_bytes);
                    if self.current_anchor >= end {
                        self.current_anchor -= removed;
                    } else if self.current_anchor > start {
                        self.current_anchor = start;
                    }
                    if start == 0 {
                        self.sticky_head = 0;
                    }
                    if end == total {
                        self.sticky_tail = 0;
                    }
                    true
                }
            }
        }
    }

    /// Returns `true` if the stitched dimensions exceed `config.super_long_threshold` (default 29,000 px),
    /// activating PixPin's save-only Super-Long mode.
    pub fn is_super_long(&self) -> bool {
        let (w, h) = self.preview_dimensions();
        self.config.is_super_long(w, h)
    }

    /// Returns current live preview `(width, height)` in pixels.
    pub fn preview_dimensions(&self) -> (u32, u32) {
        let len = self.total_length();
        if len == 0 || self.cross_dim == 0 {
            return (0, 0);
        }
        match self.config.direction {
            ScrollDirection::Vertical => (self.cross_dim, len),
            ScrollDirection::Horizontal => (len, self.cross_dim),
        }
    }

    /// Read a single opaque BGRA `u32` pixel at `(along_idx, cross_idx)` with virtual compositing
    /// of any saved lateral sidebar footers and full-width sticky bottom bar (zero cloning!).
    #[inline]
    fn sample_composited_pixel(
        &self,
        along_idx: usize,
        cross_idx: usize,
        strip_bytes: usize,
        body_len: usize,
    ) -> u32 {
        let opaque_mask = u32::from_le_bytes([0, 0, 0, 255]);
        if along_idx >= body_len {
            let s = (along_idx - body_len) * strip_bytes + cross_idx * 4;
            // SAFETY: Caller guarantees `along_idx < body_len + self.sticky_tail` and `cross_idx < cross_dim`.
            return unsafe {
                std::ptr::read_unaligned(self.saved_sticky_tail.as_ptr().add(s).cast::<u32>())
                    | opaque_mask
            };
        }
        if let Some(ref f) = self.saved_start_footer {
            if body_len >= f.height
                && along_idx >= body_len - f.height
                && cross_idx >= f.x0
                && cross_idx < f.x1
            {
                let row = along_idx - (body_len - f.height);
                let s = (row * (f.x1 - f.x0) + (cross_idx - f.x0)) * 4;
                // SAFETY: Bounds checked above against `f.pixels` size.
                return unsafe {
                    std::ptr::read_unaligned(f.pixels.as_ptr().add(s).cast::<u32>()) | opaque_mask
                };
            }
        }
        if let Some(ref f) = self.saved_end_footer {
            if body_len >= f.height
                && along_idx >= body_len - f.height
                && cross_idx >= f.x0
                && cross_idx < f.x1
            {
                let row = along_idx - (body_len - f.height);
                let s = (row * (f.x1 - f.x0) + (cross_idx - f.x0)) * 4;
                // SAFETY: Bounds checked above against `f.pixels` size.
                return unsafe {
                    std::ptr::read_unaligned(f.pixels.as_ptr().add(s).cast::<u32>()) | opaque_mask
                };
            }
        }
        let s = along_idx * strip_bytes + cross_idx * 4;
        // SAFETY: Caller guarantees `along_idx < body_len` and `cross_idx < cross_dim`.
        unsafe {
            std::ptr::read_unaligned(self.lines.as_ptr().add(s).cast::<u32>()) | opaque_mask
        }
    }

    /// Build a compact downsampled preview thumbnail directly from `self.lines` (+ any saved
    /// sticky footers) with stride stepping — **ZERO full-panorama cloning** (`< 0.3 ms` even on
    /// 200 MiB super-long shots!).
    ///
    /// Preserves aspect ratio within `(max_w, max_h)` and never upscales small panoramas.
    /// Works directly on both `Vertical` (row-major) and `Horizontal` (column-major) strip buffers
    /// without transposing the full panorama.
    pub fn build_preview_thumbnail(&self, max_w: u32, max_h: u32) -> Option<BgraFrame> {
        let body_len = self.sigs.len();
        let total_len = body_len + self.sticky_tail;
        if total_len == 0 || self.cross_dim == 0 || max_w == 0 || max_h == 0 {
            return None;
        }

        let (src_w, src_h) = self.preview_dimensions();
        if src_w == 0 || src_h == 0 {
            return None;
        }

        let (dw, dh) = if src_w <= max_w && src_h <= max_h {
            (src_w, src_h)
        } else {
            let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
            let w = ((src_w as f64 * scale).round() as u32).clamp(1, max_w);
            let h = ((src_h as f64 * scale).round() as u32).clamp(1, max_h);
            (w, h)
        };

        let dw_usize = dw as usize;
        let dh_usize = dh as usize;
        let out_stride = dw_usize * 4;
        let total_bytes = out_stride.checked_mul(dh_usize)?;
        let mut out: Vec<u8> = Vec::with_capacity(total_bytes);

        // Precompute exact integer source coordinate lookup tables (zero float math in inner loop).
        let src_w_u64 = src_w as u64;
        let src_h_u64 = src_h as u64;
        let dw_u64 = dw as u64;
        let dh_u64 = dh as u64;
        let max_sx = (src_w - 1) as usize;
        let max_sy = (src_h - 1) as usize;

        let mut sx_map = Vec::with_capacity(dw_usize);
        for x in 0..dw_usize {
            let sx = (((x as u64) * src_w_u64) / dw_u64) as usize;
            sx_map.push(sx.min(max_sx));
        }

        let strip_bytes = (self.cross_dim as usize) * 4;
        let spare = &mut out.spare_capacity_mut()[..total_bytes];
        let dst_base = spare.as_mut_ptr().cast::<u8>();
        let src_lines = self.lines.as_slice();
        let opaque_mask = u32::from_le_bytes([0, 0, 0, 255]);

        let max_lat_h = self
            .saved_start_footer
            .as_ref()
            .map_or(0, |f| f.height)
            .max(self.saved_end_footer.as_ref().map_or(0, |f| f.height));
        let fast_body_limit = body_len.saturating_sub(max_lat_h);
        let has_any_footer =
            self.sticky_tail > 0 || self.saved_start_footer.is_some() || self.saved_end_footer.is_some();

        match self.config.direction {
            ScrollDirection::Vertical => {
                // `self.lines` stores `body_len` rows of `cross_dim` BGRA pixels.
                for y in 0..dh_usize {
                    let sy = ((((y as u64) * src_h_u64) / dh_u64) as usize).min(max_sy);
                    let dst_row_off = y * out_stride;
                    if sy < fast_body_limit {
                        // Zero-branch fast path for > 95% of rows!
                        let src_row_off = sy * strip_bytes;
                        for (x, &sx) in sx_map.iter().enumerate() {
                            let s = src_row_off + sx * 4;
                            let d = dst_row_off + x * 4;
                            // SAFETY: `s + 4 <= src_lines.len()` and `d + 4 <= total_bytes`.
                            unsafe {
                                let px = std::ptr::read_unaligned(src_lines.as_ptr().add(s).cast::<u32>())
                                    | opaque_mask;
                                std::ptr::write_unaligned(dst_base.add(d).cast::<u32>(), px);
                            }
                        }
                    } else if sy >= body_len {
                        // Full-width sticky bottom bar row.
                        let tail_row_off = (sy - body_len) * strip_bytes;
                        let tail_slice = self.saved_sticky_tail.as_slice();
                        for (x, &sx) in sx_map.iter().enumerate() {
                            let s = tail_row_off + sx * 4;
                            let d = dst_row_off + x * 4;
                            // SAFETY: `s + 4 <= tail_slice.len()` and `d + 4 <= total_bytes`.
                            unsafe {
                                let px = std::ptr::read_unaligned(tail_slice.as_ptr().add(s).cast::<u32>())
                                    | opaque_mask;
                                std::ptr::write_unaligned(dst_base.add(d).cast::<u32>(), px);
                            }
                        }
                    } else {
                        // Bottom lateral-footer compositing rows.
                        for (x, &sx) in sx_map.iter().enumerate() {
                            let px = self.sample_composited_pixel(sy, sx, strip_bytes, body_len);
                            let d = dst_row_off + x * 4;
                            // SAFETY: `d + 4 <= total_bytes`.
                            unsafe {
                                std::ptr::write_unaligned(dst_base.add(d).cast::<u32>(), px);
                            }
                        }
                    }
                }
            }
            ScrollDirection::Horizontal => {
                // `self.lines` stores `body_len` columns of `cross_dim` BGRA pixels (`col = x`, `row = y`).
                if !has_any_footer {
                    let col_offsets: Vec<usize> = sx_map.iter().map(|&sx| sx * strip_bytes).collect();
                    for y in 0..dh_usize {
                        let sy = ((((y as u64) * src_h_u64) / dh_u64) as usize).min(max_sy);
                        let sy_byte = sy * 4;
                        let dst_row_off = y * out_stride;
                        for (x, &col_off) in col_offsets.iter().enumerate() {
                            let s = col_off + sy_byte;
                            let d = dst_row_off + x * 4;
                            // SAFETY: `s + 4 <= src_lines.len()` and `d + 4 <= total_bytes`.
                            unsafe {
                                let px = std::ptr::read_unaligned(src_lines.as_ptr().add(s).cast::<u32>())
                                    | opaque_mask;
                                std::ptr::write_unaligned(dst_base.add(d).cast::<u32>(), px);
                            }
                        }
                    }
                } else {
                    for y in 0..dh_usize {
                        let sy = ((((y as u64) * src_h_u64) / dh_u64) as usize).min(max_sy);
                        let dst_row_off = y * out_stride;
                        for (x, &sx) in sx_map.iter().enumerate() {
                            let px = self.sample_composited_pixel(sx, sy, strip_bytes, body_len);
                            let d = dst_row_off + x * 4;
                            // SAFETY: `d + 4 <= total_bytes`.
                            unsafe {
                                std::ptr::write_unaligned(dst_base.add(d).cast::<u32>(), px);
                            }
                        }
                    }
                }
            }
        }

        // SAFETY: Every pixel in `0..dh` x `0..dw` was written above.
        unsafe {
            out.set_len(total_bytes);
        }

        let mut frame = BgraFrame::from_vec(dw, dh, dw * 4, out)?;
        frame.origin = self.origin;
        frame.dpi_scale = self.dpi_scale;
        frame.hdr_applied = self.hdr_applied;
        Some(frame)
    }

    /// Materialize the stitched panorama into a final `BgraFrame`, compositing any saved pinned
    /// sidebar footers and full-width sticky bottom/right bar **exactly once** at the end.
    pub fn finalize(&self) -> Result<BgraFrame, CaptureError> {
        let body_len = self.sigs.len();
        let total_len = body_len + self.sticky_tail;
        if total_len == 0 || self.cross_dim == 0 {
            return Err(CaptureError::StitchFailed(
                "cannot finalize empty LongShotStitcher".into(),
            ));
        }

        let strip_bytes = (self.cross_dim as usize) * 4;
        let (out_w, out_h, data) = match self.config.direction {
            ScrollDirection::Vertical => {
                let mut out = Vec::with_capacity(total_len * strip_bytes);
                out.extend_from_slice(&self.lines);
                if self.sticky_tail > 0 {
                    out.extend_from_slice(&self.saved_sticky_tail);
                }
                if let Some(ref f) = self.saved_start_footer {
                    if body_len >= f.height {
                        stamp_rect_into_strips(
                            &mut out,
                            self.cross_dim,
                            body_len - f.height,
                            f.height,
                            f.x0,
                            f.x1,
                            &f.pixels,
                        );
                    }
                }
                if let Some(ref f) = self.saved_end_footer {
                    if body_len >= f.height {
                        stamp_rect_into_strips(
                            &mut out,
                            self.cross_dim,
                            body_len - f.height,
                            f.height,
                            f.x0,
                            f.x1,
                            &f.pixels,
                        );
                    }
                }
                (self.cross_dim, total_len as u32, out)
            }
            ScrollDirection::Horizontal => {
                // Untranspose strip-major columns (`total_len` columns of `cross_dim` pixels)
                // directly into row-major BGRA, compositing saved lateral & scroll-axis footers!
                let w = total_len;
                let h = self.cross_dim as usize;
                let col_bytes = h * 4;
                let row_bytes = w * 4;
                let mut out = vec![0u8; row_bytes * h];

                for x in 0..body_len {
                    let col_off = x * col_bytes;
                    for y in 0..h {
                        let s = col_off + y * 4;
                        let d = y * row_bytes + x * 4;
                        out[d..d + 4].copy_from_slice(&self.lines[s..s + 4]);
                    }
                }
                for t in 0..self.sticky_tail {
                    let x = body_len + t;
                    let col_off = t * col_bytes;
                    for y in 0..h {
                        let s = col_off + y * 4;
                        let d = y * row_bytes + x * 4;
                        out[d..d + 4].copy_from_slice(&self.saved_sticky_tail[s..s + 4]);
                    }
                }

                // Stamp any saved lateral footers (e.g. right-aligned badge in sticky top/bottom bar).
                for footer in [&self.saved_start_footer, &self.saved_end_footer]
                    .into_iter()
                    .flatten()
                {
                    if body_len >= footer.height {
                        let x_start = body_len - footer.height;
                        let span_y = footer.x1 - footer.x0;
                        for dx in 0..footer.height {
                            let dst_x = x_start + dx;
                            for dy in 0..span_y {
                                let dst_y = footer.x0 + dy;
                                let s = (dx * span_y + dy) * 4;
                                let d = dst_y * row_bytes + dst_x * 4;
                                out[d..d + 4].copy_from_slice(&footer.pixels[s..s + 4]);
                            }
                        }
                    }
                }

                (w as u32, h as u32, out)
            }
        };

        let mut frame = BgraFrame::from_vec(out_w, out_h, out_w * 4, data)
            .ok_or_else(|| CaptureError::StitchFailed("failed to construct stitched BgraFrame".into()))?;
        frame.origin = self.origin;
        frame.dpi_scale = self.dpi_scale;
        frame.hdr_applied = self.hdr_applied;
        Ok(frame)
    }

    /// Inject a vertical (`MOUSEEVENTF_WHEEL`) or horizontal (`MOUSEEVENTF_HWHEEL`) smooth wheel
    /// scroll step at `target` via Win32 `SendInput` (for auto-scroll `A` mode).
    ///
    /// Convention follows Win32 `WHEEL_DELTA` (`120` per detent): negative `delta` scrolls down,
    /// positive `delta` scrolls up (Vertical); positive `delta` scrolls right (Horizontal).
    pub fn send_auto_scroll_step(
        target: PhysicalPoint,
        direction: ScrollDirection,
        delta: i32,
    ) {
        if delta == 0 {
            return;
        }
        let _dpi = DpiAwarenessGuard::per_monitor_v2();

        let mut cur = POINT::default();
        let need_move = unsafe { GetCursorPos(&mut cur).is_err() }
            || cur.x != target.x
            || cur.y != target.y;
        if need_move {
            let _ = unsafe { SetCursorPos(target.x, target.y) };
        }

        let flag = match direction {
            ScrollDirection::Vertical => MOUSEEVENTF_WHEEL,
            ScrollDirection::Horizontal => MOUSEEVENTF_HWHEEL,
        };

        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: flag,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };

        unsafe {
            let _ = SendInput(&[input], size_of::<INPUT>() as i32);
        }
    }
}
