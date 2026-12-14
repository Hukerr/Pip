//! Scrolling / Long Screenshot Stitcher (`LongShotStitcher`).
//!
//! Features:
//! - Unified strip-major streaming buffer supporting **both** Vertical and Horizontal scrolling
//!   (plus Scanner Drag continuation).
//! - Fast row/column luminance + horizontal-gradient + RGB fingerprints (`LineSig`) for coarse
//!   candidate generation followed by full-pixel SAD + NCC verification.
//! - Automatic sticky header/footer & scrollbar border masking so fixed navbars/footers and
//!   moving scrollbars never corrupt overlap alignment.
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

fn compute_sigs(strips: &[u8], cross_dim: u32, along_len: u32) -> Vec<LineSig> {
    let line_bytes = (cross_dim as usize) * 4;
    let (x0, x1) = inner_cross_span(cross_dim);
    let mut sigs = Vec::with_capacity(along_len as usize);
    for i in 0..along_len as usize {
        let slice = &strips[i * line_bytes..(i + 1) * line_bytes];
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
/// `pano[p .. p + overlap]` and `curr[curr_start .. curr_start + overlap]`.
fn verify_overlap_pixels(
    pano: &[u8],
    curr: &[u8],
    cross_dim: u32,
    p: usize,
    curr_start: usize,
    overlap: usize,
) -> (f32, f32, f32) {
    if overlap == 0 {
        return (255.0, 0.0, 0.0);
    }
    let line_bytes = (cross_dim as usize) * 4;
    let (x0, x1) = inner_cross_span(cross_dim);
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

/// Search `pano_sigs[0..body_end]` for the best alignment of `curr_sigs[core_start..core_end]`.
#[allow(clippy::too_many_arguments)]
fn find_best_match(
    pano: &[u8],
    pano_sigs: &[LineSig],
    body_end: usize,
    curr: &[u8],
    curr_sigs: &[LineSig],
    cross_dim: u32,
    current_anchor: usize,
    core_start: usize,
    core_end: usize,
) -> Option<MatchCandidate> {
    let core_len = core_end.saturating_sub(core_start);
    if core_len < 4 || body_end < 4 {
        return None;
    }

    let min_overlap = (core_len / 6).clamp(4, 32).min(core_len.saturating_sub(1).max(1));
    if body_end < min_overlap {
        return None;
    }

    let max_p = body_end - min_overlap;
    // Search full history up to 16 viewports back (or full panorama if moderate) for reverse scroll.
    let min_p = current_anchor.saturating_sub((core_len * 16).max(4096));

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

        let step = if overlap > 96 { 2 } else { 1 };
        let mut weighted_dist: u64 = 0;
        let mut weight_sum: u64 = 0;
        let mut dy = 0;
        while dy < overlap {
            let ps = &pano_sigs[p + dy];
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
                verify_overlap_pixels(pano, curr, cross_dim, p, core_start, overlap);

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

/// Detect potential fixed sticky header / footer bands by comparing consecutive viewports.
fn detect_sticky_bands(
    prev: &[u8],
    curr: &[u8],
    cross_dim: u32,
    along_len: u32,
) -> (usize, usize) {
    let h = along_len as usize;
    let line_bytes = (cross_dim as usize) * 4;
    let (x0, x1) = inner_cross_span(cross_dim);
    let max_sticky = (h / 3).min(h.saturating_sub(16));
    if max_sticky < 4 {
        return (0, 0);
    }

    let mut head = 0usize;
    while head < max_sticky {
        let p_line = &prev[head * line_bytes..(head + 1) * line_bytes];
        let c_line = &curr[head * line_bytes..(head + 1) * line_bytes];
        if line_pixel_mad(p_line, c_line, x0, x1) < 2.5 {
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
        if line_pixel_mad(p_line, c_line, x0, x1) < 2.5 {
            tail += 1;
        } else {
            break;
        }
    }

    (if head >= 4 { head } else { 0 }, if tail >= 4 { tail } else { 0 })
}

// ============================================================================
// Public `LongShotStitcher`
// ============================================================================

/// Scrolling / Long Screenshot Stitcher (Vertical + Horizontal, Auto-Scroll, Scanner Drag,
/// `[PRO/PAID]` Auto-Trim on Reverse Scroll, manual `J`/`K`/middle-delete trims, and
/// `> 29,000 px` Super-Long mode detection).
pub struct LongShotStitcher {
    config: LongShotConfig,
    /// Perpendicular dimension (`width` for Vertical, `height` for Horizontal).
    cross_dim: u32,
    /// Single viewport length along scroll axis (`height` for Vertical, `width` for Horizontal).
    viewport_len: u32,
    /// Strip-major stitched panorama buffer (`total_len * cross_dim * 4` bytes).
    lines: Vec<u8>,
    /// Per-line visual fingerprints (`sigs.len() == total_len`).
    sigs: Vec<LineSig>,
    /// Last matched viewport in strip-major order (length = `viewport_len`).
    last_viewport: Vec<u8>,
    /// Index in `lines` where the latest matched viewport's scrolling core starts.
    current_anchor: usize,
    /// Currently detected sticky header / footer band sizes.
    sticky_head: usize,
    sticky_tail: usize,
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
            last_viewport: Vec::new(),
            current_anchor: 0,
            sticky_head: 0,
            sticky_tail: 0,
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

    /// Total stitched length along the active scroll axis (height for Vertical, width for Horizontal).
    pub fn total_length(&self) -> u32 {
        self.sigs.len() as u32
    }

    /// Clear all stitched state and reset for a fresh capture (`L` reset).
    pub fn reset(&mut self) {
        self.cross_dim = 0;
        self.viewport_len = 0;
        self.lines.clear();
        self.sigs.clear();
        self.last_viewport.clear();
        self.current_anchor = 0;
        self.sticky_head = 0;
        self.sticky_tail = 0;
        self.last_confidence = 1.0;
        self.frame_count = 0;
    }

    /// Feed a newly captured viewport frame; returns `(new_total_length, match_confidence, was_auto_trimmed)`.
    ///
    /// - On exact duplicate / stationary viewport: returns `(current_len, 1.0, false)`.
    /// - On forward scroll or Scanner Drag: appends only the newly revealed band.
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
        let curr_sigs = compute_sigs(&curr_strips, cross, along);

        // First frame initializes the panorama.
        if self.sigs.is_empty() {
            self.cross_dim = cross;
            self.viewport_len = along;
            self.lines = curr_strips.clone();
            self.sigs = curr_sigs;
            self.last_viewport = curr_strips;
            self.current_anchor = 0;
            self.sticky_head = 0;
            self.sticky_tail = 0;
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

        // Fast check: stationary viewport (user hasn't scrolled yet).
        let (same_mad, _, _) = verify_overlap_pixels(
            &self.last_viewport,
            &curr_strips,
            self.cross_dim,
            0,
            0,
            self.viewport_len as usize,
        );
        if same_mad < 1.2 {
            self.last_confidence = 1.0;
            return Ok((self.total_length(), 1.0, false));
        }

        let h = self.viewport_len as usize;
        let line_bytes = (self.cross_dim as usize) * 4;
        let old_body_end = self.sigs.len().saturating_sub(self.sticky_tail);

        // Evaluate unmasked match across full viewport [0..h].
        let unmasked = find_best_match(
            &self.lines,
            &self.sigs,
            old_body_end,
            &curr_strips,
            &curr_sigs,
            self.cross_dim,
            self.current_anchor,
            0,
            h,
        );

        // Detect potential sticky header / footer bands and evaluate masked core if present.
        let (cand_head, cand_tail) =
            detect_sticky_bands(&self.last_viewport, &curr_strips, self.cross_dim, self.viewport_len);
        let masked = if cand_head > 0 || cand_tail > 0 {
            let core_start = cand_head;
            let core_end = h.saturating_sub(cand_tail);
            // If this is the first frame revealing a sticky footer, exclude that footer from
            // the tail of the panorama body when matching the scrolling core.
            let masked_body_end = self
                .sigs
                .len()
                .saturating_sub(self.sticky_tail.max(cand_tail));
            // Adjust reference anchor when comparing sticky-masked core against panorama body.
            let ref_anchor = self
                .current_anchor
                .saturating_sub(self.sticky_head)
                .saturating_add(core_start);
            find_best_match(
                &self.lines,
                &self.sigs,
                masked_body_end,
                &curr_strips,
                &curr_sigs,
                self.cross_dim,
                ref_anchor,
                core_start,
                core_end,
            )
        } else {
            None
        };

        // Pick masked match only if it significantly beats unmasked (proves genuine sticky bar).
        let chosen = match (unmasked, masked) {
            (Some(u), Some(m)) => {
                let u_good = u.confidence >= MATCH_CONFIDENCE_THRESHOLD && u.mad <= 4.0;
                if !u_good && m.confidence >= MATCH_CONFIDENCE_THRESHOLD && m.mad < u.mad * 0.6 {
                    Some((m, cand_head, cand_tail))
                } else {
                    Some((u, 0, 0))
                }
            }
            (Some(u), None) => Some((u, 0, 0)),
            (None, Some(m)) => Some((m, cand_head, cand_tail)),
            (None, None) => None,
        };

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
                self.sigs.truncate(new_body_end);
                self.lines.truncate(new_body_end * line_bytes);

                // Re-attach latest sticky footer if present.
                if active_tail > 0 {
                    let tail_start = m.core_end;
                    self.sigs.extend_from_slice(&curr_sigs[tail_start..h]);
                    self.lines
                        .extend_from_slice(&curr_strips[tail_start * line_bytes..h * line_bytes]);
                }

                self.current_anchor = m.anchor;
                self.sticky_head = active_head;
                self.sticky_tail = active_tail;
                self.last_viewport = curr_strips;
                return Ok((self.total_length(), m.confidence, true));
            } else {
                // Non-destructive reverse tracking: move green tracking box without trimming.
                self.current_anchor = m.anchor;
                self.sticky_head = active_head;
                self.sticky_tail = active_tail;
                self.last_viewport = curr_strips;
                return Ok((self.total_length(), m.confidence, false));
            }
        }

        // Forward scroll (or Scanner Drag continuation):
        let effective_old_tail = if active_tail > 0 {
            self.sticky_tail.max(active_tail)
        } else {
            self.sticky_tail
        };
        let effective_body_end = self.sigs.len().saturating_sub(effective_old_tail);
        let desired_body_end = m.anchor + core_len;
        if desired_body_end > effective_body_end {
            // Strip previous sticky footer before appending newly revealed content.
            if effective_old_tail > 0 {
                self.sigs.truncate(effective_body_end);
                self.lines.truncate(effective_body_end * line_bytes);
            }

            let overlap = effective_body_end - m.anchor;
            let append_start = m.core_start + overlap;
            let max_body_lines = (MAX_PNG_LONG_PX as usize).saturating_sub(active_tail);
            let available_slots = max_body_lines.saturating_sub(self.sigs.len());
            let new_count = (m.core_end - append_start).min(available_slots);

            if new_count > 0 {
                let append_end = append_start + new_count;
                self.sigs.extend_from_slice(&curr_sigs[append_start..append_end]);
                self.lines.extend_from_slice(
                    &curr_strips[append_start * line_bytes..append_end * line_bytes],
                );
            }

            // Re-attach latest sticky footer at the end of the panorama.
            if active_tail > 0 {
                let tail_start = m.core_end;
                self.sigs.extend_from_slice(&curr_sigs[tail_start..h]);
                self.lines
                    .extend_from_slice(&curr_strips[tail_start * line_bytes..h * line_bytes]);
            }
        }

        self.current_anchor = m.anchor;
        self.sticky_head = active_head;
        self.sticky_tail = active_tail;
        self.last_viewport = curr_strips;

        Ok((self.total_length(), m.confidence, false))
    }

    /// Apply manual `J` (`TrimBefore`), `K` (`TrimAfter`), or middle-band delete trim operations.
    /// Returns `true` if the panorama was modified, `false` if the operation was out-of-range/no-op.
    pub fn apply_trim(&mut self, op: LongShotTrimOp) -> bool {
        let len = self.sigs.len();
        if len <= 1 || self.cross_dim == 0 {
            return false;
        }
        let line_bytes = (self.cross_dim as usize) * 4;

        match op {
            LongShotTrimOp::TrimBefore(pos) => {
                let pos = pos as usize;
                if pos == 0 || pos >= len {
                    return false;
                }
                self.sigs.drain(0..pos);
                self.lines.drain(0..pos * line_bytes);
                self.current_anchor = self.current_anchor.saturating_sub(pos);
                self.sticky_head = 0;
                true
            }
            LongShotTrimOp::TrimAfter(pos) => {
                let pos = pos as usize;
                if pos == 0 || pos >= len {
                    return false;
                }
                self.sigs.truncate(pos);
                self.lines.truncate(pos * line_bytes);
                self.current_anchor = self.current_anchor.min(pos.saturating_sub(1));
                self.sticky_tail = 0;
                true
            }
            LongShotTrimOp::DeleteMiddleBand { start, end } => {
                let start = start as usize;
                let end = end as usize;
                if start >= end || end > len || (end - start) >= len {
                    return false;
                }
                let removed = end - start;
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
                if end == len {
                    self.sticky_tail = 0;
                }
                true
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

    /// Build a compact downsampled preview thumbnail directly from `self.lines` with stride
    /// stepping — **ZERO full-panorama cloning** (`< 0.3 ms` even on 200 MiB super-long shots!).
    ///
    /// Preserves aspect ratio within `(max_w, max_h)` and never upscales small panoramas.
    /// Works directly on both `Vertical` (row-major) and `Horizontal` (column-major) strip buffers
    /// without transposing the full panorama.
    pub fn build_preview_thumbnail(&self, max_w: u32, max_h: u32) -> Option<BgraFrame> {
        let len = self.sigs.len();
        if len == 0 || self.cross_dim == 0 || max_w == 0 || max_h == 0 {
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

        match self.config.direction {
            ScrollDirection::Vertical => {
                // `self.lines` stores `len` rows of `cross_dim` BGRA pixels.
                for y in 0..dh_usize {
                    let sy = ((((y as u64) * src_h_u64) / dh_u64) as usize).min(max_sy);
                    let src_row_off = sy * strip_bytes;
                    let dst_row_off = y * out_stride;
                    for (x, &sx) in sx_map.iter().enumerate() {
                        let s = src_row_off + sx * 4;
                        let d = dst_row_off + x * 4;
                        // SAFETY: `s + 4 <= src_lines.len()` and `d + 4 <= total_bytes`.
                        unsafe {
                            let px = std::ptr::read_unaligned(src_lines.as_ptr().add(s).cast::<u32>())
                                | u32::from_le_bytes([0, 0, 0, 255]);
                            std::ptr::write_unaligned(dst_base.add(d).cast::<u32>(), px);
                        }
                    }
                }
            }
            ScrollDirection::Horizontal => {
                // `self.lines` stores `len` columns of `cross_dim` BGRA pixels (`col = x`, `row = y`).
                // Precompute column byte offsets so inner loop performs direct O(1) lookups with zero transpose!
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
                                | u32::from_le_bytes([0, 0, 0, 255]);
                            std::ptr::write_unaligned(dst_base.add(d).cast::<u32>(), px);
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

    /// Materialize the stitched panorama into a final `BgraFrame`.
    pub fn finalize(&self) -> Result<BgraFrame, CaptureError> {
        let len = self.sigs.len();
        if len == 0 || self.cross_dim == 0 {
            return Err(CaptureError::StitchFailed(
                "cannot finalize empty LongShotStitcher".into(),
            ));
        }

        let (out_w, out_h, data) = match self.config.direction {
            ScrollDirection::Vertical => (self.cross_dim, len as u32, self.lines.clone()),
            ScrollDirection::Horizontal => {
                // Untranspose strip-major columns (`len` columns of `cross_dim` pixels) back to row-major BGRA.
                let w = len;
                let h = self.cross_dim as usize;
                let col_bytes = h * 4;
                let row_bytes = w * 4;
                let mut out = vec![0u8; row_bytes * h];
                for x in 0..w {
                    let col_off = x * col_bytes;
                    for y in 0..h {
                        let s = col_off + y * 4;
                        let d = y * row_bytes + x * 4;
                        out[d..d + 4].copy_from_slice(&self.lines[s..s + 4]);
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
