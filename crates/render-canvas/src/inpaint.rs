//! `[PRO/PAID]` Local offline Smart Erase inpainting engine (pure Rust).
//!
//! Combines:
//! 1. **Telea Fast Marching Method (FMM)** with Eikonal distance propagation and clamped
//!    first-order gradient extrapolation across the masked boundary,
//! 2. **Harmonic SOR membrane relaxation** to eliminate medial-axis shock creases while
//!    preserving smooth linear gradients identically, and
//! 3. **Boundary patch-guided texture residual synthesis** when surrounding pixels exhibit
//!    real high-frequency texture, so erased objects blend seamlessly into their background.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

const STATE_KNOWN: u8 = 0;
const STATE_BAND: u8 = 1;
const STATE_INSIDE: u8 = 2;
const INF_DIST: f32 = 1.0e9;

#[derive(Debug, Clone, Copy)]
struct HeapNode {
    dist: f32,
    idx: usize,
}

impl PartialEq for HeapNode {
    fn eq(&self, other: &Self) -> bool {
        self.idx == other.idx && self.dist.to_bits() == other.dist.to_bits()
    }
}

impl Eq for HeapNode {}

impl PartialOrd for HeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap: reverse float comparison
        other
            .dist
            .partial_cmp(&self.dist)
            .unwrap_or(Ordering::Equal)
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

/// Local offline Smart Erase (`[PRO/PAID]`) inpainting helper for the Mosaic tool.
///
/// Reconstructs pixels where `mask[y * width + x] == true` inside `frame` (tightly packed RGBA8)
/// from surrounding known pixels without modifying unmasked pixels.
pub fn apply_smart_erase_inpaint(frame: &mut [u8], width: u32, height: u32, mask: &[bool]) {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return;
    }
    let expected_px = match w.checked_mul(h) {
        Some(n) => n,
        None => return,
    };
    if mask.len() < expected_px || frame.len() < expected_px * 4 {
        return;
    }

    // Find tight bounding box of the masked region so large images run fast.
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut masked_count = 0usize;

    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            if mask[row + x] {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                masked_count += 1;
            }
        }
    }

    if masked_count == 0 || masked_count == expected_px {
        return;
    }

    let pad = 20usize;
    let rx0 = min_x.saturating_sub(pad);
    let ry0 = min_y.saturating_sub(pad);
    let rx1 = (max_x + pad + 1).min(w);
    let ry1 = (max_y + pad + 1).min(h);
    let rw = rx1 - rx0;
    let rh = ry1 - ry0;
    let rn = rw * rh;

    // Extract local ROI working buffers
    let mut img = vec![[0.0f32; 4]; rn];
    let mut state = vec![STATE_KNOWN; rn];
    let mut orig_mask = vec![false; rn];
    let mut t_dist = vec![0.0f32; rn];

    for ly in 0..rh {
        let gy = ry0 + ly;
        for lx in 0..rw {
            let gx = rx0 + lx;
            let li = ly * rw + lx;
            let gi = gy * w + gx;
            let p4 = gi * 4;
            img[li] = [
                frame[p4] as f32,
                frame[p4 + 1] as f32,
                frame[p4 + 2] as f32,
                frame[p4 + 3] as f32,
            ];
            if mask[gi] {
                state[li] = STATE_INSIDE;
                orig_mask[li] = true;
                t_dist[li] = INF_DIST;
            }
        }
    }

    // 1. Seed initial narrow band (INSIDE pixels 4-adjacent to KNOWN pixels)
    let mut heap = BinaryHeap::with_capacity(masked_count.min(4096));
    for ly in 0..rh {
        for lx in 0..rw {
            let li = ly * rw + lx;
            if state[li] != STATE_INSIDE {
                continue;
            }
            let touches_known = (lx > 0 && state[li - 1] == STATE_KNOWN)
                || (lx + 1 < rw && state[li + 1] == STATE_KNOWN)
                || (ly > 0 && state[li - rw] == STATE_KNOWN)
                || (ly + 1 < rh && state[li + rw] == STATE_KNOWN);
            if touches_known {
                state[li] = STATE_BAND;
                t_dist[li] = 1.0;
                heap.push(HeapNode { dist: 1.0, idx: li });
            }
        }
    }

    // 2. Telea Fast Marching Method propagation
    let radius: i32 = 5;
    while let Some(node) = heap.pop() {
        let idx = node.idx;
        if state[idx] == STATE_KNOWN {
            continue;
        }
        state[idx] = STATE_KNOWN;

        let x = idx % rw;
        let y = idx / rw;

        // Inpaint pixel `idx` from KNOWN neighborhood within radius `R`
        img[idx] = telea_inpaint_pixel(&img, &state, &t_dist, rw, rh, x, y, radius);

        // Update 4-connected neighbors via Eikonal solver
        let neighbors = [
            (x > 0).then(|| idx - 1),
            (x + 1 < rw).then(|| idx + 1),
            (y > 0).then(|| idx - rw),
            (y + 1 < rh).then(|| idx + rw),
        ];
        for n_opt in neighbors.into_iter().flatten() {
            if state[n_opt] == STATE_KNOWN {
                continue;
            }
            let nx = n_opt % rw;
            let ny = n_opt / rw;
            let d = solve_eikonal_4(&state, &t_dist, rw, rh, nx, ny);
            if d < t_dist[n_opt] {
                t_dist[n_opt] = d;
                state[n_opt] = STATE_BAND;
                heap.push(HeapNode {
                    dist: d,
                    idx: n_opt,
                });
            }
        }
    }

    // 3. Harmonic SOR relaxation inside the mask to remove FMM shock seams while preserving gradients.
    // Optimal SOR relaxation factor for a hole of diameter D ≈ 2 * max_t converges in ~5 * max_t passes.
    let max_t = orig_mask
        .iter()
        .enumerate()
        .filter(|(_, m)| **m)
        .map(|(i, _)| t_dist[i])
        .fold(0.0f32, f32::max);
    let diameter = (max_t * 2.0 + 4.0).max(6.0);
    let omega = (2.0 / (1.0 + std::f32::consts::PI / diameter)).clamp(1.35, 1.88);
    let sor_iters = ((max_t * 6.5).round() as usize).clamp(48, 180);
    let masked_indices: Vec<usize> = orig_mask
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.then_some(i))
        .collect();

    for _ in 0..sor_iters {
        for &li in &masked_indices {
            let lx = li % rw;
            let ly = li / rw;
            let mut sum = [0.0f32; 4];
            let mut cnt = 0.0f32;
            if lx > 0 {
                let p = img[li - 1];
                for c in 0..4 {
                    sum[c] += p[c];
                }
                cnt += 1.0;
            }
            if lx + 1 < rw {
                let p = img[li + 1];
                for c in 0..4 {
                    sum[c] += p[c];
                }
                cnt += 1.0;
            }
            if ly > 0 {
                let p = img[li - rw];
                for c in 0..4 {
                    sum[c] += p[c];
                }
                cnt += 1.0;
            }
            if ly + 1 < rh {
                let p = img[li + rw];
                for c in 0..4 {
                    sum[c] += p[c];
                }
                cnt += 1.0;
            }
            if cnt > 0.0 {
                for c in 0..4 {
                    let avg = sum[c] / cnt;
                    img[li][c] = (img[li][c] + omega * (avg - img[li][c])).clamp(0.0, 255.0);
                }
            }
        }
    }

    // 4. Patch-guided high-frequency texture residual transfer (only if surrounding region is textured)
    apply_texture_residual_guidance(&mut img, &orig_mask, &t_dist, rw, rh);

    // 5. Commit reconstructed pixels back to `frame` (leaving all unmasked pixels untouched)
    for &li in &masked_indices {
        let lx = li % rw;
        let ly = li / rw;
        let gi = (ry0 + ly) * w + (rx0 + lx);
        let p4 = gi * 4;
        frame[p4] = img[li][0].round().clamp(0.0, 255.0) as u8;
        frame[p4 + 1] = img[li][1].round().clamp(0.0, 255.0) as u8;
        frame[p4 + 2] = img[li][2].round().clamp(0.0, 255.0) as u8;
        frame[p4 + 3] = img[li][3].round().clamp(0.0, 255.0) as u8;
    }
}

fn solve_eikonal_pair(t1: f32, t2: f32) -> f32 {
    let a = t1.min(t2);
    let b = t1.max(t2);
    if a >= INF_DIST * 0.5 {
        return INF_DIST;
    }
    if b >= INF_DIST * 0.5 || (b - a) >= 1.0 {
        a + 1.0
    } else {
        let disc = (2.0 - (b - a) * (b - a)).max(0.0);
        0.5 * (a + b + disc.sqrt())
    }
}

fn solve_eikonal_4(
    state: &[u8],
    t_dist: &[f32],
    rw: usize,
    rh: usize,
    x: usize,
    y: usize,
) -> f32 {
    let idx = y * rw + x;
    let tl = if x > 0 && state[idx - 1] == STATE_KNOWN {
        t_dist[idx - 1]
    } else {
        INF_DIST
    };
    let tr = if x + 1 < rw && state[idx + 1] == STATE_KNOWN {
        t_dist[idx + 1]
    } else {
        INF_DIST
    };
    let tu = if y > 0 && state[idx - rw] == STATE_KNOWN {
        t_dist[idx - rw]
    } else {
        INF_DIST
    };
    let td = if y + 1 < rh && state[idx + rw] == STATE_KNOWN {
        t_dist[idx + rw]
    } else {
        INF_DIST
    };

    let tx = tl.min(tr);
    let ty = tu.min(td);
    solve_eikonal_pair(tx, ty)
}

#[allow(clippy::too_many_arguments)]
fn telea_inpaint_pixel(
    img: &[[f32; 4]],
    state: &[u8],
    t_dist: &[f32],
    rw: usize,
    rh: usize,
    x: usize,
    y: usize,
    radius: i32,
) -> [f32; 4] {
    let idx = y * rw + x;
    let t_p = t_dist[idx];

    // Estimate grad(T) at p from known 4-neighbors
    let grad_tx = match (
        x > 0 && state[idx - 1] == STATE_KNOWN,
        x + 1 < rw && state[idx + 1] == STATE_KNOWN,
    ) {
        (true, true) => 0.5 * (t_dist[idx + 1] - t_dist[idx - 1]),
        (true, false) => t_p - t_dist[idx - 1],
        (false, true) => t_dist[idx + 1] - t_p,
        (false, false) => 0.0,
    };
    let grad_ty = match (
        y > 0 && state[idx - rw] == STATE_KNOWN,
        y + 1 < rh && state[idx + rw] == STATE_KNOWN,
    ) {
        (true, true) => 0.5 * (t_dist[idx + rw] - t_dist[idx - rw]),
        (true, false) => t_p - t_dist[idx - rw],
        (false, true) => t_dist[idx + rw] - t_p,
        (false, false) => 0.0,
    };

    let mut sum = [0.0f32; 4];
    let mut sum_w = 0.0f32;
    let r2 = (radius * radius) as f32;

    let xi = x as i32;
    let yi = y as i32;
    let y_min = (yi - radius).max(0);
    let y_max = (yi + radius).min(rh as i32 - 1);
    let x_min = (xi - radius).max(0);
    let x_max = (xi + radius).min(rw as i32 - 1);

    for qy in y_min..=y_max {
        let ry = (yi - qy) as f32;
        for qx in x_min..=x_max {
            if qx == xi && qy == yi {
                continue;
            }
            let rx = (xi - qx) as f32;
            let d2 = rx * rx + ry * ry;
            if d2 > r2 {
                continue;
            }
            let qidx = (qy as usize) * rw + (qx as usize);
            if state[qidx] != STATE_KNOWN {
                continue;
            }

            let dist = d2.sqrt();
            let dir = ((rx * grad_tx + ry * grad_ty).abs() / dist).max(1.0e-3);
            let dst = 1.0 / (d2 * dist);
            let lev = 1.0 / (1.0 + (t_p - t_dist[qidx]).abs());
            let w = dir * dst * lev;

            // Clamped first-order gradient extrapolation from known pixel q
            let qx_u = qx as usize;
            let qy_u = qy as usize;
            let has_l = qx_u > 0 && state[qidx - 1] == STATE_KNOWN;
            let has_r = qx_u + 1 < rw && state[qidx + 1] == STATE_KNOWN;
            let has_u = qy_u > 0 && state[qidx - rw] == STATE_KNOWN;
            let has_d = qy_u + 1 < rh && state[qidx + rw] == STATE_KNOWN;

            let qpx = img[qidx];
            for c in 0..4 {
                let gx = match (has_l, has_r) {
                    (true, true) => 0.5 * (img[qidx + 1][c] - img[qidx - 1][c]),
                    (true, false) => qpx[c] - img[qidx - 1][c],
                    (false, true) => img[qidx + 1][c] - qpx[c],
                    (false, false) => 0.0,
                };
                let gy = match (has_u, has_d) {
                    (true, true) => 0.5 * (img[qidx + rw][c] - img[qidx - rw][c]),
                    (true, false) => qpx[c] - img[qidx - rw][c],
                    (false, true) => img[qidx + rw][c] - qpx[c],
                    (false, false) => 0.0,
                };
                // Mild damping prevents overshoot on sharp edges while preserving linear gradients
                let delta = (gx * rx + gy * ry).clamp(-40.0, 40.0) * 0.85;
                let pred = (qpx[c] + delta).clamp(0.0, 255.0);
                sum[c] += w * pred;
            }
            sum_w += w;
        }
    }

    if sum_w > 1.0e-9 {
        [
            (sum[0] / sum_w).clamp(0.0, 255.0),
            (sum[1] / sum_w).clamp(0.0, 255.0),
            (sum[2] / sum_w).clamp(0.0, 255.0),
            (sum[3] / sum_w).clamp(0.0, 255.0),
        ]
    } else {
        img[idx]
    }
}

/// Transfer subtle high-frequency texture detail from known ring samples around the mask
/// whenever the surrounding region has real texture (skipped for smooth gradients/solids).
fn apply_texture_residual_guidance(
    img: &mut [[f32; 4]],
    orig_mask: &[bool],
    t_dist: &[f32],
    rw: usize,
    rh: usize,
) {
    if rw < 5 || rh < 5 {
        return;
    }

    // Collect high-frequency residuals (pixel - 3x3 local mean) from a known collar ring
    struct RingSample {
        x: i32,
        y: i32,
        mean: [f32; 3],
        residual: [f32; 3],
    }

    let mut samples = Vec::new();
    let mut energy_sum = 0.0f32;

    for y in 1..(rh - 1) {
        for x in 1..(rw - 1) {
            let li = y * rw + x;
            if orig_mask[li] {
                continue;
            }
            // Only sample known pixels whose 3x3 neighborhood is entirely known
            let all_known = !orig_mask[li - 1]
                && !orig_mask[li + 1]
                && !orig_mask[li - rw]
                && !orig_mask[li + rw]
                && !orig_mask[li - rw - 1]
                && !orig_mask[li - rw + 1]
                && !orig_mask[li + rw - 1]
                && !orig_mask[li + rw + 1];
            if !all_known {
                continue;
            }

            let mut mean = [0.0f32; 3];
            for dy in -1i32..=1 {
                let row = ((y as i32 + dy) as usize) * rw;
                for dx in -1i32..=1 {
                    let p = img[row + (x as i32 + dx) as usize];
                    for c in 0..3 {
                        mean[c] += p[c];
                    }
                }
            }
            for c in 0..3 {
                mean[c] /= 9.0;
            }
            let res = [
                img[li][0] - mean[0],
                img[li][1] - mean[1],
                img[li][2] - mean[2],
            ];
            let mag = (res[0] * res[0] + res[1] * res[1] + res[2] * res[2]).sqrt();
            energy_sum += mag;
            samples.push(RingSample {
                x: x as i32,
                y: y as i32,
                mean,
                residual: res,
            });
        }
    }

    if samples.len() < 16 {
        return;
    }

    let avg_energy = energy_sum / samples.len() as f32;
    // Skip texture synthesis on clean flat/gradient regions (e.g. UI surfaces, smooth gradients)
    if avg_energy < 3.5 {
        return;
    }

    // Cap sample set deterministically for O(N) speed
    let stride = (samples.len() / 256).max(1);
    let compact: Vec<&RingSample> = samples.iter().step_by(stride).collect();

    for y in 0..rh {
        for x in 0..rw {
            let li = y * rw + x;
            if !orig_mask[li] {
                continue;
            }
            // Smooth ramp-in away from seam so boundary continuity is preserved
            let blend = ((t_dist[li] - 1.0) * 0.25).clamp(0.0, 0.55);
            if blend <= 0.01 {
                continue;
            }
            let cur = img[li];
            // Pick best color-matched & spatially coherent sample with periodic phase offset
            let phase = (x.wrapping_mul(31) ^ y.wrapping_mul(17)) % compact.len();
            let mut best = compact[phase];
            let mut best_cost = f32::INFINITY;
            // Inspect up to 16 strided candidates from `phase`
            let probes = compact.len().min(16);
            for k in 0..probes {
                let s = compact[(phase + k * 7) % compact.len()];
                let dc = (cur[0] - s.mean[0]).abs()
                    + (cur[1] - s.mean[1]).abs()
                    + (cur[2] - s.mean[2]).abs();
                let dd = ((x as i32 - s.x).abs() + (y as i32 - s.y).abs()) as f32 * 0.35;
                let cost = dc + dd;
                if cost < best_cost {
                    best_cost = cost;
                    best = s;
                }
            }
            for c in 0..3 {
                img[li][c] = (cur[c] + best.residual[c] * blend).clamp(0.0, 255.0);
            }
        }
    }
}
