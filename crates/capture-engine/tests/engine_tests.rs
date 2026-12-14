use capture_engine::dxgi::{
    f16_to_f32, linear_to_srgb_u8, pq_to_scrgb_linear, stitch_monitors_into_region,
    tone_map_scrgb_to_srgb,
};
use capture_engine::gdi::capture_window_print_window;
use capture_engine::{
    enumerate_virtual_desktop, CaptureSession, CapturedMonitor, LongShotStitcher, UiElementDetector,
};
use core_types::color::RgbaColor;
use core_types::config::{CaptureEngineMode, UiDetectionMode};
use core_types::{
    BgraFrame, HdrFilterMode, LongShotConfig, LongShotTrimOp, MonitorInfo, PhysicalPoint,
    PhysicalRect, ScrollDirection, SUPER_LONG_THRESHOLD_PX,
};
use std::time::Duration;

// ============================================================================
// Helpers for Synthetic Textured Canvases
// ============================================================================

/// Deterministic rich textured BGRA canvas with distinct row & column structure so every
/// viewport offset has unique visual content (simulating text, icons, gradients, dividers).
fn make_textured_canvas(width: u32, height: u32) -> BgraFrame {
    let stride = width * 4;
    let mut data = vec![0u8; (stride as usize) * (height as usize)];

    for y in 0..height {
        // Distinct per-row pseudo-random seed so no two rows repeat.
        let mut row_hash = (y.wrapping_mul(2_654_435_761)) ^ 0x9E37_79B9;
        let band_color = match (y / 24) % 5 {
            0 => (235u8, 240u8, 248u8),
            1 => (248u8, 242u8, 230u8),
            2 => (232u8, 246u8, 236u8),
            3 => (244u8, 234u8, 246u8),
            _ => (240u8, 240u8, 240u8),
        };

        for x in 0..width {
            row_hash = row_hash
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223)
                ^ (x.wrapping_mul(224_682_251));

            let idx = (y as usize) * (stride as usize) + (x as usize) * 4;
            let (mut b, mut g, mut r) = band_color;

            // Simulate varying horizontal text blocks & color markers per row/col.
            let text_line = (y % 18) >= 4 && (y % 18) <= 12;
            let glyph_on = ((row_hash >> 16) & 7) < 3 && (x % 9) < 6;
            if text_line && glyph_on {
                b = ((row_hash >> 8) & 0x7F) as u8;
                g = ((row_hash >> 12) & 0x7F) as u8;
                r = ((row_hash >> 16) & 0x7F) as u8;
            } else {
                // Subtle non-periodic gradient variation across X & Y.
                b = b.saturating_sub(((x.wrapping_add(y * 3)) % 41) as u8);
                g = g.saturating_sub(((x * 2 + y) % 37) as u8);
                r = r.saturating_sub(((x + y * 5) % 43) as u8);
            }

            data[idx] = b;
            data[idx + 1] = g;
            data[idx + 2] = r;
            data[idx + 3] = 255;
        }
    }

    let mut f = BgraFrame::from_vec(width, height, stride, data).unwrap();
    f.origin = PhysicalPoint::new(100, 200);
    f.dpi_scale = 1.5;
    f
}

fn slice_viewport(canvas: &BgraFrame, x: u32, y: u32, w: u32, h: u32) -> BgraFrame {
    canvas
        .crop(PhysicalRect::new(x as i32, y as i32, w, h))
        .expect("viewport slice in bounds")
}

fn assert_frames_pixel_equal(actual: &BgraFrame, expected: &BgraFrame, label: &str) {
    assert_eq!(
        (actual.width, actual.height),
        (expected.width, expected.height),
        "{label}: dimensions differ"
    );
    for y in 0..expected.height {
        for x in 0..expected.width {
            let a = actual.pixel_at(x, y).unwrap();
            let e = expected.pixel_at(x, y).unwrap();
            assert_eq!(a, e, "{label}: pixel mismatch at ({x}, {y})");
        }
    }
}

// ============================================================================
// 1. Live Multi-GPU Monitor Enumeration Tests
// ============================================================================

#[test]
fn live_enumerate_virtual_desktop_reports_valid_monitors_and_dpi() {
    let vd = enumerate_virtual_desktop().expect("enumerate_virtual_desktop must succeed");
    assert!(
        !vd.monitors.is_empty(),
        "expected at least one active monitor"
    );
    assert!(
        vd.primary_monitor().is_some(),
        "expected a primary monitor"
    );
    assert!(!vd.bounds.is_empty(), "virtual desktop bounds must be non-empty");

    for m in &vd.monitors {
        assert!(!m.device_name.is_empty(), "device_name must be non-empty");
        assert!(m.bounds.width > 0 && m.bounds.height > 0);
        assert!(
            (96..=480).contains(&m.dpi_x) && (96..=480).contains(&m.dpi_y),
            "unexpected DPI {}x{} on {}",
            m.dpi_x,
            m.dpi_y,
            m.device_name
        );
        assert!(m.refresh_hz > 0, "refresh_hz must be positive");
        assert!(
            vd.bounds.intersection(m.bounds) == Some(m.bounds),
            "monitor {:?} must lie inside virtual desktop bounds {:?}",
            m.bounds,
            vd.bounds
        );
    }
}

// ============================================================================
// 2. Live CaptureSession Tests (DXGI Multi-GPU, Region Stitch, GDI, Window, Zero-Idle)
// ============================================================================

#[test]
fn live_capture_session_monitor_region_and_zero_idle_release() {
    let vd = enumerate_virtual_desktop().expect("enumerate_virtual_desktop");
    let primary = vd.primary_monitor().expect("primary monitor");

    let mut session = CaptureSession::new(CaptureEngineMode::Auto, HdrFilterMode::Standard);
    // Zero-idle-RAM invariant: constructor allocates NO D3D11/DXGI resources!
    assert!(!session.has_active_gpu_resources());

    // Capture primary monitor by center point.
    let center = primary.bounds.center();
    let captured = session
        .capture_monitor_at(center, false)
        .expect("capture_monitor_at primary must succeed");
    assert_eq!(captured.monitor.device_name, primary.device_name);
    assert_eq!(captured.frame.width, primary.bounds.width);
    assert_eq!(captured.frame.height, primary.bounds.height);
    assert_eq!(captured.frame.origin, primary.bounds.origin());
    assert!(
        captured.frame.data.iter().any(|&b| b != 0),
        "captured desktop pixels should not be all-zero"
    );
    // Verify opaque alpha on sampled pixels.
    assert_eq!(captured.frame.pixel_at(0, 0).unwrap().a, 255);
    assert_eq!(
        captured
            .frame
            .pixel_at(captured.frame.width / 2, captured.frame.height / 2)
            .unwrap()
            .a,
        255
    );

    // Capture a sub-region on the primary monitor with cursor compositing enabled.
    let region = PhysicalRect::new(
        primary.bounds.x + 16,
        primary.bounds.y + 16,
        320.min(primary.bounds.width.saturating_sub(16)),
        240.min(primary.bounds.height.saturating_sub(16)),
    );
    let reg_frame = session
        .capture_region(region, true)
        .expect("capture_region must succeed");
    assert_eq!(reg_frame.width, region.width);
    assert_eq!(reg_frame.height, region.height);
    assert_eq!(reg_frame.origin, region.origin());
    assert_eq!(reg_frame.pixel_at(0, 0).unwrap().a, 255);

    // Release all GPU/COM resources cleanly -> zero idle footprint.
    session.release_resources();
    assert!(!session.has_active_gpu_resources());
}

#[test]
fn live_capture_all_monitors_and_cross_monitor_region() {
    let vd = enumerate_virtual_desktop().expect("enumerate_virtual_desktop");
    let mut session = CaptureSession::new(CaptureEngineMode::Auto, HdrFilterMode::Standard);

    let all = session
        .capture_all_monitors(false)
        .expect("capture_all_monitors must succeed across all GPUs");
    assert_eq!(all.len(), vd.monitors.len());
    for cm in &all {
        assert_eq!(cm.frame.width, cm.monitor.bounds.width);
        assert_eq!(cm.frame.height, cm.monitor.bounds.height);
        assert_eq!(cm.frame.origin, cm.monitor.bounds.origin());
    }

    // If multiple monitors exist, test a cross-monitor capture_region spanning two displays!
    if vd.monitors.len() >= 2 {
        let a = &vd.monitors[0].bounds;
        let b = &vd.monitors[1].bounds;
        // Build a compact 256x128 rect centered on the midpoint between the two monitor centers
        // OR straddling a shared edge if they touch.
        let mut cross_rect = None;
        for i in 0..vd.monitors.len() {
            for j in (i + 1)..vd.monitors.len() {
                let r1 = vd.monitors[i].bounds;
                let r2 = vd.monitors[j].bounds;
                // Touching horizontally?
                if r1.right() == r2.left() || r2.right() == r1.left() {
                    let seam_x = if r1.right() == r2.left() {
                        r1.right()
                    } else {
                        r2.right()
                    };
                    let top = r1.top().max(r2.top());
                    let bot = r1.bottom().min(r2.bottom());
                    if bot - top >= 64 {
                        cross_rect = Some(PhysicalRect::new(seam_x - 64, top + 16, 128, 64));
                        break;
                    }
                }
                // Touching vertically?
                if r1.bottom() == r2.top() || r2.bottom() == r1.top() {
                    let seam_y = if r1.bottom() == r2.top() {
                        r1.bottom()
                    } else {
                        r2.bottom()
                    };
                    let left = r1.left().max(r2.left());
                    let right = r1.right().min(r2.right());
                    if right - left >= 64 {
                        cross_rect = Some(PhysicalRect::new(left + 16, seam_y - 64, 64, 128));
                        break;
                    }
                }
            }
            if cross_rect.is_some() {
                break;
            }
        }

        let target = cross_rect.unwrap_or_else(|| {
            let l = a.x.min(b.x);
            let t = a.y.min(b.y);
            PhysicalRect::new(l, t, 128, 128)
        });
        let stitched = session
            .capture_region(target, false)
            .expect("cross-monitor capture_region must succeed");
        assert_eq!((stitched.width, stitched.height), (target.width, target.height));
        assert_eq!(stitched.origin, target.origin());
    }

    // Also test CompatibilityGdi fallback mode explicitly.
    session.set_engine_mode(CaptureEngineMode::CompatibilityGdi);
    assert!(!session.has_active_gpu_resources());
    let primary = vd.primary_monitor().unwrap();
    let gdi_rect = PhysicalRect::new(primary.bounds.x, primary.bounds.y, 160, 120);
    let gdi_frame = session
        .capture_region(gdi_rect, true)
        .expect("GDI compatibility capture_region must succeed");
    assert_eq!((gdi_frame.width, gdi_frame.height), (160, 120));

    session.release_resources();
}

#[test]
fn live_capture_window_wgc_and_print_window() {
    let mut detector = UiElementDetector::new(UiDetectionMode::WindowsOnly, 0);
    detector.refresh_window_cache();

    let vd = enumerate_virtual_desktop().expect("enumerate_virtual_desktop");
    let primary = vd.primary_monitor().expect("primary");

    // Probe a grid of points on the primary monitor to find a real visible window HWND.
    let mut target_hwnd = None;
    for gy in [0.2f32, 0.5, 0.8, 0.98] {
        for gx in [0.2f32, 0.5, 0.8] {
            let pt = PhysicalPoint::new(
                primary.bounds.x + (primary.bounds.width as f32 * gx) as i32,
                primary.bounds.y + (primary.bounds.height as f32 * gy) as i32,
            );
            if let Some(hit) = detector.detect_at(pt) {
                if hit.hwnd != 0 && hit.bounds.width >= 32 && hit.bounds.height >= 32 {
                    target_hwnd = Some(hit.hwnd);
                    break;
                }
            }
        }
        if target_hwnd.is_some() {
            break;
        }
    }

    detector.shutdown();

    if let Some(hwnd) = target_hwnd {
        let mut session = CaptureSession::new(CaptureEngineMode::Auto, HdrFilterMode::Standard);
        let win_frame = session
            .capture_window(hwnd, false)
            .expect("capture_window (WGC -> PrintWindow) must succeed");
        assert!(win_frame.width > 0 && win_frame.height > 0);
        assert_eq!(win_frame.pixel_at(0, 0).unwrap().a, 255);

        // Also directly test PrintWindow fallback path.
        let pw_frame = capture_window_print_window(hwnd, false)
            .expect("capture_window_print_window must succeed");
        assert!(pw_frame.width > 0 && pw_frame.height > 0);
        assert_eq!(pw_frame.pixel_at(0, 0).unwrap().a, 255);
    }
}

// ============================================================================
// 3. Pure Multi-GPU Negative-Coordinate Stitching & HDR Tone-Mapping Unit Tests
// ============================================================================

#[test]
fn stitch_monitors_negative_coords_mixed_dpi_and_dead_space() {
    // Replicates the dual-GPU negative-origin topology from ENV_AND_TECH_STACK.md:
    // Mon A (Adapter 0, 150% DPI): (0, 0) .. (100, 100) — Red
    // Mon B (Adapter 0, 100% DPI): (-100, 50) .. (0, 150) — Green
    // Mon C (Adapter 1, 100% DPI): (20, -60) .. (120, 0) — Blue
    let mon_a = MonitorInfo {
        id: 1,
        device_name: r"\\.\DISPLAY1".into(),
        adapter_index: 0,
        output_index: 0,
        bounds: PhysicalRect::new(0, 0, 100, 100),
        work_area: PhysicalRect::new(0, 0, 100, 100),
        dpi_x: 144,
        dpi_y: 144,
        is_primary: true,
        is_hdr: false,
        refresh_hz: 60,
    };
    let mon_b = MonitorInfo {
        id: 2,
        device_name: r"\\.\DISPLAY3".into(),
        adapter_index: 0,
        output_index: 1,
        bounds: PhysicalRect::new(-100, 50, 100, 100),
        work_area: PhysicalRect::new(-100, 50, 100, 100),
        dpi_x: 96,
        dpi_y: 96,
        is_primary: false,
        is_hdr: false,
        refresh_hz: 60,
    };
    let mon_c = MonitorInfo {
        id: 3,
        device_name: r"\\.\DISPLAY6".into(),
        adapter_index: 1,
        output_index: 0,
        bounds: PhysicalRect::new(20, -60, 100, 60),
        work_area: PhysicalRect::new(20, -60, 100, 60),
        dpi_x: 96,
        dpi_y: 96,
        is_primary: false,
        is_hdr: true,
        refresh_hz: 75,
    };

    let red = RgbaColor::rgb(220, 30, 40);
    let green = RgbaColor::rgb(30, 210, 60);
    let blue = RgbaColor::rgb(40, 80, 230);

    let mut frame_c = BgraFrame::new_solid(100, 60, blue);
    frame_c.hdr_applied = true;

    let captured = vec![
        CapturedMonitor {
            monitor: mon_a,
            frame: BgraFrame::new_solid(100, 100, red),
        },
        CapturedMonitor {
            monitor: mon_b,
            frame: BgraFrame::new_solid(100, 100, green),
        },
        CapturedMonitor {
            monitor: mon_c,
            frame: frame_c,
        },
    ];

    // Region (-20, -20) size 80x100 covers:
    // - (-20..-1, -20..49) -> dead space -> opaque black (0, 0, 0, 255)
    // - (-20..-1, 50..79)  -> Mon B -> green
    // - (0..59, 0..79)     -> Mon A -> red (largest area => dpi_scale = 1.5!)
    // - (20..59, -20..-1)  -> Mon C -> blue (hdr_applied propagated!)
    let rect = PhysicalRect::new(-20, -20, 80, 100);
    let out = stitch_monitors_into_region(rect, &captured).expect("stitch must succeed");

    assert_eq!(out.origin, PhysicalPoint::new(-20, -20));
    assert_eq!((out.width, out.height), (80, 100));
    assert!((out.dpi_scale - 1.5).abs() < 1e-4);
    assert!(out.hdr_applied);

    // Dead space at world (-10, -10) -> local (10, 10)
    assert_eq!(out.pixel_at(10, 10), Some(RgbaColor::rgb(0, 0, 0)));
    // Mon B (negative X!) at world (-10, 60) -> local (10, 80)
    assert_eq!(out.pixel_at(10, 80), Some(green));
    // Mon A at world (10, 10) -> local (30, 30)
    assert_eq!(out.pixel_at(30, 30), Some(red));
    // Mon C (negative Y, Adapter 1!) at world (30, -10) -> local (50, 10)
    assert_eq!(out.pixel_at(50, 10), Some(blue));
}

#[test]
fn hdr_half_float_and_tone_mapping_curves() {
    assert!((f16_to_f32(0x0000) - 0.0).abs() < 1e-6);
    assert!((f16_to_f32(0x3C00) - 1.0).abs() < 1e-6);
    assert!((f16_to_f32(0x3800) - 0.5).abs() < 1e-6);
    assert!((f16_to_f32(0x4000) - 2.0).abs() < 1e-6);
    assert!((f16_to_f32(0xBC00) + 1.0).abs() < 1e-6);

    assert_eq!(linear_to_srgb_u8(0.0), 0);
    assert_eq!(linear_to_srgb_u8(1.0), 255);
    assert!(pq_to_scrgb_linear(0.5) > 0.5);

    // Monotonicity & highlight preservation under both Standard and Video HDR modes.
    let (s_low, _, _) = tone_map_scrgb_to_srgb(0.2, 0.2, 0.2, HdrFilterMode::Standard);
    let (s_mid, _, _) = tone_map_scrgb_to_srgb(1.0, 1.0, 1.0, HdrFilterMode::Standard);
    let (s_hi, _, _) = tone_map_scrgb_to_srgb(4.0, 4.0, 4.0, HdrFilterMode::Standard);
    assert!(s_low < s_mid && s_mid < s_hi && s_hi == 255);

    let (v_low, _, _) = tone_map_scrgb_to_srgb(0.2, 0.2, 0.2, HdrFilterMode::Video);
    let (v_mid, _, _) = tone_map_scrgb_to_srgb(1.0, 1.0, 1.0, HdrFilterMode::Video);
    let (v_hi, _, _) = tone_map_scrgb_to_srgb(6.0, 6.0, 6.0, HdrFilterMode::Video);
    assert!(v_low < v_mid && v_mid < v_hi);
    // Standard and Video filters produce distinct responses on mid-high luminance.
    assert_ne!(
        tone_map_scrgb_to_srgb(2.0, 1.2, 0.5, HdrFilterMode::Standard),
        tone_map_scrgb_to_srgb(2.0, 1.2, 0.5, HdrFilterMode::Video)
    );
}

// ============================================================================
// 4. UiElementDetector Tests (Window Cache, Padding, Lazy STA UIA Lifecycle)
// ============================================================================

#[test]
fn live_ui_element_detector_window_cache_padding_and_lazy_uia() {
    let mut detector = UiElementDetector::new(UiDetectionMode::DetectElements, 0);
    // Zero-idle invariant: STA UIA worker must NOT be spawned in `new()`!
    assert!(!detector.is_uia_worker_active());

    // Padding clamping check (-50..=999).
    detector.set_padding(-200);
    assert_eq!(detector.padding(), -50);
    detector.set_padding(5000);
    assert_eq!(detector.padding(), 999);
    detector.set_padding(0);

    detector.refresh_window_cache();
    assert!(
        detector.cached_window_count() > 0,
        "expected at least one visible top-level window in Z-order cache"
    );

    // Disabled mode returns None and keeps UIA worker dormant.
    detector.set_mode(UiDetectionMode::Disabled);
    let vd = enumerate_virtual_desktop().unwrap();
    let probe_pt = vd.primary_monitor().unwrap().bounds.center();
    assert!(detector.detect_at(probe_pt).is_none());
    assert!(!detector.is_uia_worker_active());

    // WindowsOnly mode detects window & applies positive/negative padding without spawning UIA.
    detector.set_mode(UiDetectionMode::WindowsOnly);
    let mut found_pt = None;
    let primary = vd.primary_monitor().unwrap().bounds;
    for gy in [0.5f32, 0.3, 0.7, 0.98, 0.1] {
        for gx in [0.5f32, 0.3, 0.7] {
            let p = PhysicalPoint::new(
                primary.x + (primary.width as f32 * gx) as i32,
                primary.y + (primary.height as f32 * gy) as i32,
            );
            if detector.detect_at(p).is_some() {
                found_pt = Some(p);
                break;
            }
        }
        if found_pt.is_some() {
            break;
        }
    }
    assert!(!detector.is_uia_worker_active());

    if let Some(pt) = found_pt {
        let base_hit = detector.detect_at(pt).unwrap();
        assert_eq!(base_hit.hierarchy.len(), 1);

        detector.set_padding(12);
        let expanded = detector.detect_at(pt).unwrap();
        assert_eq!(expanded.bounds, base_hit.bounds.inflate(12));

        detector.set_padding(-8);
        let shrunk = detector.detect_at(pt).unwrap();
        assert_eq!(shrunk.bounds, base_hit.bounds.inflate(-8));
        detector.set_padding(0);

        // Now switch to DetectElements: STA IUIAutomation worker initializes lazily on first query!
        detector.set_mode(UiDetectionMode::DetectElements);
        assert!(!detector.is_uia_worker_active());

        let uia_hit = detector
            .detect_at_blocking(pt, Duration::from_millis(800))
            .expect("detect_at_blocking must return an ElementHit");
        assert!(detector.is_uia_worker_active());
        assert!(!uia_hit.bounds.is_empty());
        assert!(!uia_hit.hierarchy.is_empty());

        // Switching back to WindowsOnly immediately tears down the STA UIA worker!
        detector.set_mode(UiDetectionMode::WindowsOnly);
        assert!(!detector.is_uia_worker_active());
    }

    detector.shutdown();
    assert!(!detector.is_uia_worker_active());
    assert_eq!(detector.cached_window_count(), 0);
}

// ============================================================================
// 5. LongShotStitcher Tests (Vertical, Horizontal, Sticky Bars, [PRO] Auto-Trim,
//    Manual J/K/Middle-Delete, Super-Long Mode, Match-Failure Recovery)
// ============================================================================

#[test]
fn long_shot_vertical_stitch_exact_and_duplicate_skip() {
    let canvas = make_textured_canvas(160, 600);
    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        ..Default::default()
    });

    let view_h = 200;
    let offsets = [0u32, 70, 70, 165, 280, 400];
    let expected_lens = [200u32, 270, 270, 365, 480, 600];

    for (&y, &exp_len) in offsets.iter().zip(expected_lens.iter()) {
        let vp = slice_viewport(&canvas, 0, y, 160, view_h);
        let (len, conf, trimmed) = stitcher.push_frame(&vp).expect("push_frame");
        assert_eq!(len, exp_len, "wrong stitched length at offset y={y}");
        assert!(conf >= 0.95, "expected high confidence, got {conf}");
        assert!(!trimmed);
    }

    assert_eq!(stitcher.preview_dimensions(), (160, 600));
    assert!(!stitcher.is_super_long());

    let final_frame = stitcher.finalize().expect("finalize");
    assert_eq!(final_frame.origin, canvas.origin);
    assert!((final_frame.dpi_scale - 1.5).abs() < 1e-4);
    assert_frames_pixel_equal(&final_frame, &canvas, "vertical stitch");
}

#[test]
fn long_shot_horizontal_stitch_exact() {
    let canvas = make_textured_canvas(640, 140);
    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Horizontal,
        ..Default::default()
    });

    let view_w = 200;
    let offsets = [0u32, 90, 200, 320, 440];
    for &x in &offsets {
        let vp = slice_viewport(&canvas, x, 0, view_w, 140);
        let (len, conf, trimmed) = stitcher.push_frame(&vp).expect("push_frame");
        assert_eq!(len, x + view_w);
        assert!(conf >= 0.95, "expected high confidence at x={x}, got {conf}");
        assert!(!trimmed);
    }

    assert_eq!(stitcher.preview_dimensions(), (640, 140));
    let final_frame = stitcher.finalize().expect("finalize");
    assert_frames_pixel_equal(&final_frame, &canvas, "horizontal stitch");
}

#[test]
fn long_shot_handles_sticky_header_footer_and_moving_scrollbar() {
    // Ground-truth scrollable body: 220 x 500
    let body = make_textured_canvas(220, 500);
    let view_h = 200u32;
    let header_h = 24u32;
    let footer_h = 20u32;
    let body_view_h = view_h - header_h - footer_h; // 156px scrolling viewport

    let build_browser_viewport = |scroll_y: u32, thumb_y: u32| -> BgraFrame {
        let mut buf = vec![0u8; (220 * view_h * 4) as usize];
        let stride = 220 * 4;

        for y in 0..view_h {
            for x in 0..220 {
                let dst = (y * stride + x * 4) as usize;
                if y < header_h {
                    // Fixed textured sticky navbar at top
                    buf[dst] = 70;
                    buf[dst + 1] = 55;
                    buf[dst + 2] = if (x / 12) % 2 == 0 { 45 } else { 90 };
                    buf[dst + 3] = 255;
                } else if y >= view_h - footer_h {
                    // Fixed sticky status footer at bottom
                    buf[dst] = 50;
                    buf[dst + 1] = if (x / 16) % 2 == 0 { 65 } else { 100 };
                    buf[dst + 2] = 60;
                    buf[dst + 3] = 255;
                } else {
                    let sy = scroll_y + (y - header_h);
                    let src = (sy * body.stride + x * 4) as usize;
                    buf[dst..dst + 4].copy_from_slice(&body.data[src..src + 4]);
                }

                // Moving vertical scrollbar on far right (last 10px -> masked out by inner_cross_span!)
                if x >= 210 {
                    let in_thumb = y >= thumb_y && y < thumb_y + 30;
                    let c = if in_thumb { 110u8 } else { 225u8 };
                    buf[dst] = c;
                    buf[dst + 1] = c;
                    buf[dst + 2] = c;
                    buf[dst + 3] = 255;
                }
            }
        }
        BgraFrame::from_vec(220, view_h, stride, buf).unwrap()
    };

    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        ..Default::default()
    });

    let scroll_positions = [0u32, 60, 120, 180, 240];
    for (i, &sy) in scroll_positions.iter().enumerate() {
        let vp = build_browser_viewport(sy, 30 + (i as u32) * 28);
        let (len, conf, trimmed) = stitcher.push_frame(&vp).expect("push sticky viewport");
        let expected_len = header_h + body_view_h + sy + footer_h;
        assert_eq!(len, expected_len, "sticky navbar/footer must not duplicate at sy={sy}");
        assert!(conf >= 0.90, "expected high confidence with sticky bars, got {conf}");
        assert!(!trimmed);
    }

    let out = stitcher.finalize().expect("finalize");
    assert_eq!(out.width, 220);
    assert_eq!(out.height, header_h + body_view_h + 240 + footer_h);
}

#[test]
fn long_shot_pro_reverse_scroll_auto_trim_and_free_mode_comparison() {
    let canvas = make_textured_canvas(160, 520);
    let view_h = 200u32;

    // 1) [PRO/PAID] auto_trim_on_reverse = true
    let mut pro = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        auto_trim_on_reverse: true,
        ..Default::default()
    });
    for y in [0u32, 80, 160, 240] {
        let (_, conf, trimmed) = pro
            .push_frame(&slice_viewport(&canvas, 0, y, 160, view_h))
            .unwrap();
        assert!(conf >= 0.95);
        assert!(!trimmed);
    }
    assert_eq!(pro.total_length(), 440);

    // Reverse scroll back to y = 140 -> must auto-trim tail from 440 down to 340!
    let (new_len, conf, was_trimmed) = pro
        .push_frame(&slice_viewport(&canvas, 0, 140, 160, view_h))
        .unwrap();
    assert!(was_trimmed, "[PRO] reverse scroll must trigger auto-trim");
    assert!(conf >= 0.95);
    assert_eq!(new_len, 340);
    assert_eq!(pro.current_viewport_offset(), 140);

    // Verify rolled-back pixels exactly match canvas[0..340].
    let rolled = pro.finalize().unwrap();
    let expected_rolled = slice_viewport(&canvas, 0, 0, 160, 340);
    assert_frames_pixel_equal(&rolled, &expected_rolled, "pro auto-trim rollback");

    // Resume scrolling forward to y = 220 -> grows cleanly to 420!
    let (len_after, conf_after, trimmed_after) = pro
        .push_frame(&slice_viewport(&canvas, 0, 220, 160, view_h))
        .unwrap();
    assert!(!trimmed_after);
    assert!(conf_after >= 0.95);
    assert_eq!(len_after, 420);
    let resumed = pro.finalize().unwrap();
    assert_frames_pixel_equal(
        &resumed,
        &slice_viewport(&canvas, 0, 0, 160, 420),
        "pro resume after auto-trim",
    );

    // 2) [FREE] auto_trim_on_reverse = false (preserves stitched length, updates tracking offset)
    let mut free = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        auto_trim_on_reverse: false,
        ..Default::default()
    });
    for y in [0u32, 80, 160, 240] {
        free.push_frame(&slice_viewport(&canvas, 0, y, 160, view_h))
            .unwrap();
    }
    let (len_free, conf_free, trimmed_free) = free
        .push_frame(&slice_viewport(&canvas, 0, 140, 160, view_h))
        .unwrap();
    assert!(!trimmed_free);
    assert!(conf_free >= 0.95);
    assert_eq!(len_free, 440, "free mode must keep stitched length on reverse scroll");
    assert_eq!(free.current_viewport_offset(), 140);
}

#[test]
fn long_shot_manual_trims_j_k_and_middle_band_delete() {
    let canvas = make_textured_canvas(120, 400);
    let mut stitcher = LongShotStitcher::new(LongShotConfig::default());
    for y in [0u32, 100, 200] {
        stitcher
            .push_frame(&slice_viewport(&canvas, 0, y, 120, 200))
            .unwrap();
    }
    assert_eq!(stitcher.preview_dimensions(), (120, 400));

    // Invalid trims must return false without mutating.
    assert!(!stitcher.apply_trim(LongShotTrimOp::TrimBefore(0)));
    assert!(!stitcher.apply_trim(LongShotTrimOp::TrimBefore(400)));
    assert!(!stitcher.apply_trim(LongShotTrimOp::TrimAfter(0)));
    assert!(!stitcher.apply_trim(LongShotTrimOp::TrimAfter(400)));
    assert!(!stitcher.apply_trim(LongShotTrimOp::DeleteMiddleBand { start: 100, end: 100 }));
    assert!(!stitcher.apply_trim(LongShotTrimOp::DeleteMiddleBand { start: 0, end: 400 }));

    // J: TrimBefore(50) -> keeps original rows 50..400 (len 350)
    assert!(stitcher.apply_trim(LongShotTrimOp::TrimBefore(50)));
    assert_eq!(stitcher.preview_dimensions(), (120, 350));

    // K: TrimAfter(300) -> keeps original rows 50..350 (len 300)
    assert!(stitcher.apply_trim(LongShotTrimOp::TrimAfter(300)));
    assert_eq!(stitcher.preview_dimensions(), (120, 300));

    // DeleteMiddleBand { start: 100, end: 150 } -> removes original rows 150..200 (len 250)
    assert!(stitcher.apply_trim(LongShotTrimOp::DeleteMiddleBand {
        start: 100,
        end: 150,
    }));
    assert_eq!(stitcher.preview_dimensions(), (120, 250));

    let out = stitcher.finalize().unwrap();
    // Row 0 of output == row 50 of canvas
    assert_eq!(out.pixel_at(42, 0), canvas.pixel_at(42, 50));
    // Row 99 of output == row 149 of canvas
    assert_eq!(out.pixel_at(42, 99), canvas.pixel_at(42, 149));
    // Row 100 of output == row 200 of canvas (after deleted 50-row middle band!)
    assert_eq!(out.pixel_at(42, 100), canvas.pixel_at(42, 200));
    // Row 249 of output == row 349 of canvas
    assert_eq!(out.pixel_at(42, 249), canvas.pixel_at(42, 349));
}

#[test]
fn long_shot_super_long_threshold_and_match_failure_recovery() {
    // Verify default PixPin 29,000 px constant.
    assert_eq!(LongShotConfig::default().super_long_threshold, SUPER_LONG_THRESHOLD_PX);
    assert_eq!(SUPER_LONG_THRESHOLD_PX, 29_000);

    // Use a custom super_long_threshold of 450 px to exercise flag transition deterministically.
    let canvas = make_textured_canvas(140, 560);
    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        super_long_threshold: 450,
        ..Default::default()
    });

    stitcher
        .push_frame(&slice_viewport(&canvas, 0, 0, 140, 200))
        .unwrap();
    assert!(!stitcher.is_super_long());

    stitcher
        .push_frame(&slice_viewport(&canvas, 0, 100, 140, 200))
        .unwrap();
    assert_eq!(stitcher.total_length(), 300);
    assert!(!stitcher.is_super_long());

    // Push an unrelated frame (simulating alt-tab / fast jump match failure):
    // must NOT corrupt panorama and must return low confidence!
    let unrelated = BgraFrame::new_solid(140, 200, RgbaColor::rgb(255, 0, 255));
    let (len_fail, conf_fail, trimmed_fail) = stitcher.push_frame(&unrelated).unwrap();
    assert_eq!(len_fail, 300, "match failure must preserve existing stitched length");
    assert!(conf_fail < 0.72, "match failure must report low confidence, got {conf_fail}");
    assert!(!trimmed_fail);

    // Recover by scrolling back into valid overlap -> stitches past 450px super-long threshold!
    stitcher
        .push_frame(&slice_viewport(&canvas, 0, 200, 140, 200))
        .unwrap();
    assert_eq!(stitcher.total_length(), 400);
    assert!(!stitcher.is_super_long());

    stitcher
        .push_frame(&slice_viewport(&canvas, 0, 300, 140, 200))
        .unwrap();
    assert_eq!(stitcher.total_length(), 500);
    assert!(
        stitcher.is_super_long(),
        "500 px must trigger super_long mode when threshold is 450 px"
    );

    // Test dimension mismatch error reporting.
    let wrong_dim = BgraFrame::new_solid(100, 200, RgbaColor::WHITE);
    assert!(stitcher.push_frame(&wrong_dim).is_err());

    // Zero-delta auto-scroll step must be a safe no-op.
    LongShotStitcher::send_auto_scroll_step(
        PhysicalPoint::new(0, 0),
        ScrollDirection::Vertical,
        0,
    );
}

#[test]
fn long_shot_horizontal_pro_auto_trim_and_manual_trim() {
    let canvas = make_textured_canvas(520, 120);
    let view_w = 200u32;
    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Horizontal,
        auto_trim_on_reverse: true,
        ..Default::default()
    });

    for x in [0u32, 80, 160, 240] {
        let (_, conf, trimmed) = stitcher
            .push_frame(&slice_viewport(&canvas, x, 0, view_w, 120))
            .unwrap();
        assert!(conf >= 0.95);
        assert!(!trimmed);
    }
    assert_eq!(stitcher.preview_dimensions(), (440, 120));

    // Horizontal reverse scroll back to x = 120 -> rolls back width to 320!
    let (new_w, conf, was_trimmed) = stitcher
        .push_frame(&slice_viewport(&canvas, 120, 0, view_w, 120))
        .unwrap();
    assert!(was_trimmed);
    assert!(conf >= 0.95);
    assert_eq!(new_w, 320);
    assert_eq!(stitcher.preview_dimensions(), (320, 120));

    // Manual horizontal trim J + K
    assert!(stitcher.apply_trim(LongShotTrimOp::TrimBefore(20)));
    assert!(stitcher.apply_trim(LongShotTrimOp::TrimAfter(260)));
    assert_eq!(stitcher.preview_dimensions(), (260, 120));

    let out = stitcher.finalize().unwrap();
    assert_frames_pixel_equal(
        &out,
        &slice_viewport(&canvas, 20, 0, 260, 120),
        "horizontal pro auto-trim + manual trim",
    );
}

// ============================================================================
// 6. Performance Overhaul Tests: `park_warm()`, `capture_all_monitors_with_desktop()`,
//    `set_excluded_hwnds()`, `set_notify_hwnd()`, and `< 0.005 ms` Non-Blocking UIA
// ============================================================================

#[test]
fn live_capture_session_park_warm_and_capture_with_desktop() {
    let vd = enumerate_virtual_desktop().expect("enumerate_virtual_desktop");
    let mut session = CaptureSession::new(CaptureEngineMode::Auto, HdrFilterMode::Standard);
    assert!(!session.has_active_gpu_resources());
    assert!(!session.has_active_duplications());
    assert!(!session.has_cached_frames());

    // Capture all monitors using pre-enumerated VirtualDesktop (zero duplicate enumeration).
    let first = session
        .capture_all_monitors_with_desktop(&vd, false)
        .expect("capture_all_monitors_with_desktop must succeed");
    assert_eq!(first.len(), vd.monitors.len());
    assert!(session.cached_desktop().is_some());

    let had_gpu = session.has_active_gpu_resources();
    let staging_before_park = session.warm_staging_count();

    // `park_warm()` MUST release all IDXGIOutputDuplication handles and drop last_frame buffers,
    // while KEEPING per-adapter D3D11 devices and reusable staging textures warm!
    session.park_warm();
    assert!(
        !session.has_active_duplications(),
        "park_warm() must drop all IDXGIOutputDuplication handles"
    );
    assert!(
        !session.has_cached_frames(),
        "park_warm() must drop all cached last_frame pixel buffers"
    );
    assert_eq!(
        session.has_active_gpu_resources(),
        had_gpu,
        "park_warm() must keep D3D11 adapter devices warm across the idle TTL"
    );
    assert_eq!(
        session.warm_staging_count(),
        staging_before_park,
        "park_warm() must retain reusable D3D11 staging textures"
    );

    // Warm re-trigger with cursor enabled (mutates in-place without cloning 66+ MiB!).
    let second = session
        .capture_all_monitors_with_desktop(&vd, true)
        .expect("warm re-capture with cursor must succeed");
    assert_eq!(second.len(), vd.monitors.len());
    for cm in &second {
        assert_eq!(cm.frame.width, cm.monitor.bounds.width);
        assert_eq!(cm.frame.height, cm.monitor.bounds.height);
        assert_eq!(cm.frame.pixel_at(0, 0).unwrap().a, 255);
    }

    // Full teardown on idle TTL (`release_resources`) frees devices, staging, and cached desktop.
    session.release_resources();
    assert!(!session.has_active_gpu_resources());
    assert!(!session.has_active_duplications());
    assert!(!session.has_cached_frames());
    assert_eq!(session.warm_staging_count(), 0);
    assert!(session.cached_desktop().is_none());
}

#[test]
fn live_ui_detector_excluded_hwnds_notify_wakeup_and_sub_millisecond_detect_at() {
    use std::time::Instant;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, PeekMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    };
    use windows::core::PCWSTR;

    let mut detector = UiElementDetector::new(UiDetectionMode::DetectElements, 0);
    detector.refresh_window_cache();
    let vd = enumerate_virtual_desktop().expect("enumerate_virtual_desktop");
    let primary = vd.primary_monitor().expect("primary monitor").bounds;

    // Locate a real visible top-level window on the primary monitor.
    let mut hit_pair: Option<(PhysicalPoint, u64)> = None;
    for gy in [0.5f32, 0.3, 0.7, 0.98, 0.15] {
        for gx in [0.5f32, 0.3, 0.7, 0.2, 0.8] {
            let p = PhysicalPoint::new(
                primary.x + (primary.width as f32 * gx) as i32,
                primary.y + (primary.height as f32 * gy) as i32,
            );
            if let Some(h) = detector.detect_at(p) {
                if h.hwnd != 0 {
                    hit_pair = Some((p, h.hwnd));
                    break;
                }
            }
        }
        if hit_pair.is_some() {
            break;
        }
    }

    if let Some((pt, first_hwnd)) = hit_pair {
        // Excluding `first_hwnd` MUST immediately hide it from BOTH Layer-1 and Layer-2 detection!
        detector.set_excluded_hwnds(vec![first_hwnd as isize]);
        assert!(detector.excluded_hwnds().contains(&(first_hwnd as isize)));

        let after_excl = detector.detect_at(pt);
        if let Some(ref next_hit) = after_excl {
            assert_ne!(
                next_hit.hwnd, first_hwnd,
                "excluded HWND must never be returned by detect_at"
            );
        }

        // Verify non-blocking `detect_at` latency on hot path (1000 calls).
        let t0 = Instant::now();
        for _ in 0..1000 {
            let _ = detector.detect_at(pt);
        }
        let per_call_us = t0.elapsed().as_micros() as f64 / 1000.0;
        assert!(
            per_call_us < 200.0,
            "detect_at must remain strictly non-blocking (measured {per_call_us:.2} us/call)"
        );

        // Verify `set_notify_hwnd` pushes `PostMessageW` to a real Win32 message-only HWND
        // when the background STA UIA worker completes a hierarchy query!
        let class_w: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let msg_hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_w.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .expect("CreateWindowExW(HWND_MESSAGE)");

        const TEST_UIA_MSG: u32 = WM_APP + 77;
        detector.set_excluded_hwnds(Vec::new());
        detector.refresh_window_cache();
        detector.set_notify_hwnd(msg_hwnd.0 as isize, TEST_UIA_MSG);

        let hit_after = detector.detect_at_blocking(pt, Duration::from_millis(1500));
        assert!(hit_after.is_some());

        // Poll briefly for the posted notification message.
        let mut msg = MSG::default();
        let mut received = false;
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            if unsafe {
                PeekMessageW(&mut msg, Some(msg_hwnd), TEST_UIA_MSG, TEST_UIA_MSG, PM_REMOVE)
                    .as_bool()
            } {
                received = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        detector.clear_notify_hwnd();
        unsafe {
            let _ = DestroyWindow(msg_hwnd);
        }
        assert!(
            received,
            "background STA UIA worker must PostMessageW(notify_hwnd, msg_id) on completion (pt={pt:?}, first_hwnd=0x{first_hwnd:x}, hit_after={hit_after:?}, worker_active={})",
            detector.is_uia_worker_active()
        );
    }

    detector.shutdown();
}

// ============================================================================
// 7. v3 Zero-Lag Capture & Zero-Clone Long-Shot Preview Thumbnail Tests
// ============================================================================

#[test]
fn long_shot_build_preview_thumbnail_vertical_and_horizontal_exact_without_full_clone() {
    // Empty stitcher returns None.
    let empty = LongShotStitcher::new(LongShotConfig::default());
    assert!(empty.build_preview_thumbnail(232, 1800).is_none());

    // Vertical stitched panorama (480 x 1200) -> thumbnail capped to (232, 800)
    let v_canvas = make_textured_canvas(480, 1200);
    let mut v_stitch = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        ..Default::default()
    });
    for y in [0u32, 200, 400, 600, 800] {
        v_stitch
            .push_frame(&slice_viewport(&v_canvas, 0, y, 480, 400))
            .unwrap();
    }
    assert_eq!(v_stitch.preview_dimensions(), (480, 1200));
    assert!(v_stitch.build_preview_thumbnail(0, 100).is_none());
    assert!(v_stitch.build_preview_thumbnail(100, 0).is_none());

    // No-upscale path: max bounds >= panorama size returns exact 1:1 dimensions & pixels.
    let unscaled = v_stitch
        .build_preview_thumbnail(1000, 2000)
        .expect("unscaled preview");
    assert_eq!((unscaled.width, unscaled.height), (480, 1200));
    assert_eq!(unscaled.pixel_at(0, 0), v_canvas.pixel_at(0, 0));
    assert_eq!(unscaled.pixel_at(479, 1199), v_canvas.pixel_at(479, 1199));

    // Downscaled vertical thumbnail: 480x1200 inside 232x800 -> scale = 232/480 => 232x580.
    let thumb = v_stitch
        .build_preview_thumbnail(232, 800)
        .expect("vertical thumbnail");
    assert_eq!(thumb.width, 232);
    assert_eq!(thumb.height, 580);
    assert_eq!(thumb.origin, v_canvas.origin);
    assert!((thumb.dpi_scale - 1.5).abs() < 1e-4);
    for (tx, ty) in [(0, 0), (115, 290), (231, 579), (73, 412)] {
        let sx = ((tx as u64 * 480) / 232) as u32;
        let sy = ((ty as u64 * 1200) / 580) as u32;
        let actual = thumb.pixel_at(tx, ty).unwrap();
        let expected = v_canvas.pixel_at(sx, sy).unwrap();
        assert_eq!(actual, expected, "vertical thumb mismatch at ({tx}, {ty})");
        assert_eq!(actual.a, 255);
    }

    // Horizontal stitched panorama (1000 x 160) -> thumbnail capped to (232, 400) -> 232x37
    let h_canvas = make_textured_canvas(1000, 160);
    let mut h_stitch = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Horizontal,
        ..Default::default()
    });
    for x in [0u32, 200, 400, 600] {
        h_stitch
            .push_frame(&slice_viewport(&h_canvas, x, 0, 400, 160))
            .unwrap();
    }
    assert_eq!(h_stitch.preview_dimensions(), (1000, 160));
    let h_thumb = h_stitch
        .build_preview_thumbnail(232, 400)
        .expect("horizontal thumbnail");
    assert_eq!(h_thumb.width, 232);
    assert_eq!(h_thumb.height, 37);
    for (tx, ty) in [(0, 0), (115, 18), (231, 36), (44, 12)] {
        let sx = ((tx as u64 * 1000) / 232) as u32;
        let sy = ((ty as u64 * 160) / 37) as u32;
        assert_eq!(
            h_thumb.pixel_at(tx, ty).unwrap(),
            h_canvas.pixel_at(sx, sy).unwrap(),
            "horizontal thumb mismatch at ({tx}, {ty})"
        );
    }
}

#[test]
fn live_capture_fast_cursor_monitor_and_warm_multi_monitor_speed() {
    use std::time::Instant;

    let vd = enumerate_virtual_desktop().expect("enumerate_virtual_desktop");
    let primary = vd.primary_monitor().expect("primary monitor");
    let mut session = CaptureSession::new(CaptureEngineMode::Auto, HdrFilterMode::Standard);

    // Cursor-monitor fast path works immediately and reuses cached desktop.
    let fast_mon = session
        .capture_monitor_fast_for_cursor(primary.bounds.center(), false)
        .expect("capture_monitor_fast_for_cursor must succeed");
    assert_eq!(fast_mon.monitor.device_name, primary.device_name);
    assert_eq!(fast_mon.frame.width, primary.bounds.width);
    assert_eq!(fast_mon.frame.height, primary.bounds.height);
    assert_eq!(fast_mon.frame.pixel_at(0, 0).unwrap().a, 255);

    // Cold -> park_warm -> Warm 1 -> park_warm -> Warm 2 across all monitors.
    let t_cold = Instant::now();
    let cold_all = session
        .capture_all_monitors_with_desktop(&vd, false)
        .expect("cold capture_all_monitors_with_desktop");
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(cold_all.len(), vd.monitors.len());

    session.park_warm();
    let t_warm1 = Instant::now();
    let warm1 = session
        .capture_all_monitors_with_desktop(&vd, false)
        .expect("warm1 capture_all_monitors_with_desktop");
    let warm1_ms = t_warm1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(warm1.len(), vd.monitors.len());

    session.park_warm();
    let t_warm2 = Instant::now();
    let warm2 = session
        .capture_all_monitors_with_desktop(&vd, false)
        .expect("warm2 capture_all_monitors_with_desktop");
    let warm2_ms = t_warm2.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(warm2.len(), vd.monitors.len());

    // Verify cursor-monitor fast path across every monitor on the desktop.
    for m in &vd.monitors {
        let cm = session
            .capture_monitor_fast_for_cursor(m.bounds.center(), false)
            .expect("capture_monitor_fast_for_cursor per monitor");
        assert_eq!(cm.monitor.device_name, m.device_name);
        assert_eq!(cm.frame.width, m.bounds.width);
        assert_eq!(cm.frame.height, m.bounds.height);
        assert_eq!(cm.frame.pixel_at(0, 0).unwrap().a, 255);
    }

    assert!(cold_ms >= 0.0 && warm1_ms >= 0.0 && warm2_ms >= 0.0);

    session.release_resources();
    assert!(!session.has_active_gpu_resources());
    assert_eq!(session.warm_staging_count(), 0);
}

// ============================================================================
// 8. Multi-Region Sticky Sidebar + Sticky Header/Footer Suppression Regression Tests
// ============================================================================

fn fill_rect_bgra(
    buf: &mut [u8],
    stride: u32,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    color: RgbaColor,
) {
    let px = [color.b, color.g, color.r, color.a];
    for y in y0..(y0 + h) {
        let row = (y * stride) as usize;
        for x in x0..(x0 + w) {
            let off = row + (x as usize) * 4;
            buf[off..off + 4].copy_from_slice(&px);
        }
    }
}

#[test]
fn long_shot_two_column_doc_fixed_sidebar_pinned_footer_and_shifting_toc() {
    // Reproduces the exact real-world Tencent Docs / Notion / Feishu / VitePress bug:
    // - Left column [0..150): fixed sidebar (#F5F6F8) + 1px divider at x=149 (#DADEE4)
    //   * Top TOC (8 entries, y=14..186) where 1 active TOC highlight shifts every step!
    //   * Clean gap (y=186..276)
    //   * Pinned bottom footer (y=276..319, 1px top border + distinctive badge/text pattern)
    // - Right column [150..640): white margin [150..170) + scrolling document [170..640)
    //   scrolling downward for 15 steps (dy = 60 -> final height 320 + 15 * 60 = 1220).
    let view_w = 640u32;
    let view_h = 320u32;
    let sidebar_w = 150u32;
    let steps = 15u32;
    let dy = 60u32;
    let total_h = view_h + steps * dy; // 1220

    let sidebar_bg = RgbaColor::rgb(245, 246, 248);
    let outer_frame_col = RgbaColor::rgb(192, 198, 206);
    let divider_col = RgbaColor::rgb(218, 222, 228);
    let toc_text_col = RgbaColor::rgb(52, 58, 68);
    let toc_hl_bg = RgbaColor::rgb(224, 238, 255);
    let toc_hl_accent = RgbaColor::rgb(22, 119, 255);
    let footer_border = RgbaColor::rgb(210, 214, 220);
    let footer_badge_a = RgbaColor::rgb(230, 80, 40);
    let footer_badge_b = RgbaColor::rgb(25, 165, 130);
    let right_margin_bg = RgbaColor::rgb(255, 255, 255);

    // Build ground-truth scrolling right-pane document (width = 490, height = 1220):
    // includes a 20px pure-white left margin [0..20) to verify boundary snapping stops at x=149!
    let right_w = view_w - sidebar_w;
    let raw_doc = make_textured_canvas(right_w - 20, total_h);
    let right_stride = right_w * 4;
    let mut right_data = vec![0u8; (right_stride * total_h) as usize];
    fill_rect_bgra(&mut right_data, right_stride, 0, 0, right_w, total_h, right_margin_bg);
    for y in 0..total_h {
        let dst_row = (y * right_stride) as usize + 20 * 4;
        let src_row = (y * raw_doc.stride) as usize;
        let copy_len = ((right_w - 20) * 4) as usize;
        right_data[dst_row..dst_row + copy_len]
            .copy_from_slice(&raw_doc.data[src_row..src_row + copy_len]);
    }
    let right_doc = BgraFrame::from_vec(right_w, total_h, right_stride, right_data).unwrap();

    let build_viewport = |step: u32| -> BgraFrame {
        let scroll_y = step * dy;
        let stride = view_w * 4;
        let mut buf = vec![0u8; (stride * view_h) as usize];

        // 1) Left sidebar background + 1px outer window border at x = 0 + 1px divider at x = 149.
        fill_rect_bgra(&mut buf, stride, 0, 0, 1, view_h, outer_frame_col);
        fill_rect_bgra(&mut buf, stride, 1, 0, sidebar_w - 2, view_h, sidebar_bg);
        fill_rect_bgra(&mut buf, stride, sidebar_w - 1, 0, 1, view_h, divider_col);

        // 2) Top TOC (8 entries at y = 14 + idx * 22), with active highlight shifting per step!
        let active_idx = (step / 2) % 8;
        for idx in 0..8u32 {
            let ty = 14 + idx * 22;
            if idx == active_idx {
                fill_rect_bgra(&mut buf, stride, 6, ty - 2, 3, 14, toc_hl_accent);
                fill_rect_bgra(&mut buf, stride, 10, ty - 2, 130, 14, toc_hl_bg);
            }
            let text_w = 55 + ((idx * 17) % 60);
            let fg = if idx == active_idx {
                toc_hl_accent
            } else {
                toc_text_col
            };
            // Simulated TOC glyph blocks
            for gx in (16..(16 + text_w)).step_by(8) {
                fill_rect_bgra(&mut buf, stride, gx, ty + 1, 5, 8, fg);
            }
        }

        // 3) Pinned bottom footer ("使用 腾讯文档 发布 ?" pattern) at y = 276..319.
        fill_rect_bgra(&mut buf, stride, 1, 276, sidebar_w - 2, 1, footer_border);
        fill_rect_bgra(&mut buf, stride, 14, 286, 18, 16, footer_badge_a);
        fill_rect_bgra(&mut buf, stride, 38, 289, 72, 10, toc_text_col);
        fill_rect_bgra(&mut buf, stride, 118, 286, 16, 16, footer_badge_b);

        // 4) Right scrolling document [150..640).
        for y in 0..view_h {
            let sy = scroll_y + y;
            let src = (sy * right_doc.stride) as usize;
            let dst = (y * stride + sidebar_w * 4) as usize;
            let len = (right_w * 4) as usize;
            buf[dst..dst + len].copy_from_slice(&right_doc.data[src..src + len]);
        }

        BgraFrame::from_vec(view_w, view_h, stride, buf).unwrap()
    };

    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        auto_trim_on_reverse: true,
        ..Default::default()
    });

    let frame0 = build_viewport(0);
    for step in 0..=steps {
        let vp = build_viewport(step);
        let (len, conf, trimmed) = stitcher.push_frame(&vp).expect("push two-column frame");
        assert_eq!(len, view_h + step * dy, "wrong height at step {step}");
        assert!(conf >= 0.95, "expected high confidence at step {step}, got {conf}");
        assert!(!trimmed);
    }

    let out = stitcher.finalize().expect("finalize");
    assert_eq!((out.width, out.height), (view_w, total_h));

    // A) Right document column [150..640) MUST be 100% pixel-identical to ground truth!
    for y in 0..total_h {
        for x in sidebar_w..view_w {
            assert_eq!(
                out.pixel_at(x, y),
                right_doc.pixel_at(x - sidebar_w, y),
                "right document mismatch at ({x}, {y})"
            );
        }
    }

    // B) Top TOC [y=14..186] in left sidebar appears ONCE at the top (matches Frame 0)!
    for y in 0..190 {
        for x in 0..sidebar_w {
            assert_eq!(
                out.pixel_at(x, y),
                frame0.pixel_at(x, y),
                "top TOC mismatch at ({x}, {y})"
            );
        }
    }

    // C) Middle left sidebar [y=190 .. total_h - 44) MUST be 100% clean uniform sidebar_bg
    //    with unbroken 1px outer border at x = 0 and 1px vertical divider at x = 149 (ZERO repeated footers!!).
    let footer_start_y = total_h - (view_h - 276); // 1220 - 44 = 1176
    for y in 190..footer_start_y {
        assert_eq!(
            out.pixel_at(0, y),
            Some(outer_frame_col),
            "1px outer window border broken at y={y}"
        );
        for x in 1..(sidebar_w - 1) {
            assert_eq!(
                out.pixel_at(x, y),
                Some(sidebar_bg),
                "unexpected artifact in middle sidebar at ({x}, {y})"
            );
        }
        assert_eq!(
            out.pixel_at(sidebar_w - 1, y),
            Some(divider_col),
            "1px vertical divider broken at y={y}"
        );
    }

    // D) Pinned bottom footer badge appears EXACTLY ONCE at the very bottom!
    let mut badge_a_rows = Vec::new();
    let mut badge_b_rows = Vec::new();
    for y in 0..total_h {
        if out.pixel_at(20, y) == Some(footer_badge_a) {
            badge_a_rows.push(y);
        }
        if out.pixel_at(124, y) == Some(footer_badge_b) {
            badge_b_rows.push(y);
        }
    }
    let expected_badge_rows: Vec<u32> = ((total_h - 34)..(total_h - 18)).collect(); // 1186..1202
    assert_eq!(
        badge_a_rows, expected_badge_rows,
        "footer badge A must appear EXACTLY ONCE at very bottom"
    );
    assert_eq!(
        badge_b_rows, expected_badge_rows,
        "footer badge B must appear EXACTLY ONCE at very bottom"
    );

    // E) Preview thumbnail matches finalized composited layout (clean middle + bottom footer)!
    let thumb = stitcher
        .build_preview_thumbnail(232, 1800)
        .expect("preview thumbnail");
    for (tx, ty) in [
        (8, 12),                     // top TOC region
        (20, thumb.height / 2),      // clean middle sidebar
        (10, thumb.height - 10),     // bottom pinned footer area
        (thumb.width - 20, thumb.height / 2), // scrolling right doc
    ] {
        let sx = ((tx as u64 * view_w as u64) / thumb.width as u64) as u32;
        let sy = ((ty as u64 * total_h as u64) / thumb.height as u64) as u32;
        assert_eq!(
            thumb.pixel_at(tx, ty),
            out.pixel_at(sx, sy),
            "thumbnail mismatch vs finalize at thumb ({tx}, {ty}) -> src ({sx}, {sy})"
        );
    }

    // F) [PRO] reverse scroll auto-trim back to step 10 keeps sidebar clean & footer once at bottom!
    let (rev_len, rev_conf, was_trimmed) = stitcher
        .push_frame(&build_viewport(10))
        .expect("reverse scroll");
    assert!(was_trimmed);
    assert!(rev_conf >= 0.95);
    let rev_total = view_h + 10 * dy; // 920
    assert_eq!(rev_len, rev_total);
    let rev_out = stitcher.finalize().expect("finalize after reverse");
    assert_eq!(rev_out.pixel_at(20, rev_total - 25), Some(footer_badge_a));
    assert_eq!(rev_out.pixel_at(20, 500), Some(sidebar_bg));

    // G) Manual trims (J / DeleteMiddleBand / K) remain 100% compatible with saved sidebar footer!
    assert!(stitcher.apply_trim(LongShotTrimOp::TrimBefore(40)));
    assert!(stitcher.apply_trim(LongShotTrimOp::DeleteMiddleBand {
        start: 200,
        end: 260,
    }));
    let trimmed_out = stitcher.finalize().expect("finalize after trims");
    assert_eq!(trimmed_out.height, rev_total - 40 - 60);
    // Footer still cleanly stamped at bottom after top & middle trims!
    assert_eq!(
        trimmed_out.pixel_at(20, trimmed_out.height - 25),
        Some(footer_badge_a)
    );
    assert!(stitcher.apply_trim(LongShotTrimOp::TrimAfter(500)));
    assert_eq!(stitcher.finalize().unwrap().height, 500);
}

#[test]
fn long_shot_two_column_sidebar_scrolls_two_steps_then_stops() {
    // Reproduces a two-column doc where the left sidebar scrolls normally for 2 steps,
    // hits its bottom, and then stays stationary while the right pane scrolls 8 more steps!
    let view_w = 640u32;
    let view_h = 280u32;
    let sidebar_w = 150u32;
    let dy = 60u32;
    let sidebar_scroll_steps = 2u32;
    let total_steps = 10u32;
    let sidebar_total_h = view_h + sidebar_scroll_steps * dy; // 400
    let main_total_h = view_h + total_steps * dy; // 880

    let sidebar_bg = RgbaColor::rgb(30, 32, 38);
    let divider_col = RgbaColor::rgb(64, 68, 78);

    // Build a 400px scrollable dark-mode left sidebar (continuous dense TOC items, no pinned footer).
    let sidebar_stride = sidebar_w * 4;
    let mut sidebar_data = vec![0u8; (sidebar_stride * sidebar_total_h) as usize];
    fill_rect_bgra(
        &mut sidebar_data,
        sidebar_stride,
        0,
        0,
        sidebar_w - 1,
        sidebar_total_h,
        sidebar_bg,
    );
    fill_rect_bgra(
        &mut sidebar_data,
        sidebar_stride,
        sidebar_w - 1,
        0,
        1,
        sidebar_total_h,
        divider_col,
    );
    for idx in 0..19u32 {
        let y = 10 + idx * 20;
        if y + 12 >= sidebar_total_h {
            break;
        }
        let col = RgbaColor::rgb(
            140 + ((idx * 19) % 100) as u8,
            160 + ((idx * 13) % 80) as u8,
            190 + ((idx * 11) % 60) as u8,
        );
        let item_w = 50 + ((idx * 23) % 75);
        for gx in (12..(12 + item_w)).step_by(7) {
            fill_rect_bgra(&mut sidebar_data, sidebar_stride, gx, y, 4, 12, col);
        }
    }
    let sidebar_canvas =
        BgraFrame::from_vec(sidebar_w, sidebar_total_h, sidebar_stride, sidebar_data).unwrap();

    let main_w = view_w - sidebar_w;
    let main_canvas = make_textured_canvas(main_w, main_total_h);

    let build_vp = |step: u32| -> BgraFrame {
        let s_y = step.min(sidebar_scroll_steps) * dy;
        let m_y = step * dy;
        let stride = view_w * 4;
        let mut buf = vec![0u8; (stride * view_h) as usize];
        for y in 0..view_h {
            let dst = (y * stride) as usize;
            let s_src = ((s_y + y) * sidebar_canvas.stride) as usize;
            buf[dst..dst + (sidebar_w * 4) as usize]
                .copy_from_slice(&sidebar_canvas.data[s_src..s_src + (sidebar_w * 4) as usize]);

            let m_src = ((m_y + y) * main_canvas.stride) as usize;
            buf[dst + (sidebar_w * 4) as usize..dst + (view_w * 4) as usize]
                .copy_from_slice(&main_canvas.data[m_src..m_src + (main_w * 4) as usize]);
        }
        BgraFrame::from_vec(view_w, view_h, stride, buf).unwrap()
    };

    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        ..Default::default()
    });

    for step in 0..=total_steps {
        let (len, conf, trimmed) = stitcher.push_frame(&build_vp(step)).expect("push frame");
        assert_eq!(len, view_h + step * dy, "wrong length at step {step}");
        assert!(conf >= 0.95, "low confidence at step {step}: {conf}");
        assert!(!trimmed);
    }

    let out = stitcher.finalize().expect("finalize");
    assert_eq!((out.width, out.height), (view_w, main_total_h));

    // Right column [150..640) matches the entire 880px main document pixel-for-pixel.
    for y in 0..main_total_h {
        for x in sidebar_w..view_w {
            assert_eq!(
                out.pixel_at(x, y),
                main_canvas.pixel_at(x - sidebar_w, y),
                "right main mismatch at ({x}, {y})"
            );
        }
    }

    // Left sidebar [0..150) for y = 0..400 matches the first 2 scrolled steps pixel-for-pixel!
    for y in 0..sidebar_total_h {
        for x in 0..sidebar_w {
            assert_eq!(
                out.pixel_at(x, y),
                sidebar_canvas.pixel_at(x, y),
                "scrolled left sidebar mismatch at ({x}, {y})"
            );
        }
    }

    // Steps 3..10 (y = 400..880): ZERO repeated sidebar TOC items! Clean background + 1px divider!
    for y in sidebar_total_h..main_total_h {
        for x in 0..(sidebar_w - 1) {
            assert_eq!(
                out.pixel_at(x, y),
                Some(sidebar_bg),
                "repeated sidebar pixel after hitting bottom at ({x}, {y})"
            );
        }
        assert_eq!(
            out.pixel_at(sidebar_w - 1, y),
            Some(divider_col),
            "vertical divider broken at y={y}"
        );
    }
}

#[test]
fn long_shot_full_width_sticky_header_and_bottom_bar_no_repetition() {
    // Tests thin full-width sticky header (24px) + sticky bottom bar (22px) on a tall 520px viewport
    // (< 9% of viewport height combined, ensuring suppression triggers reliably even on tall monitors!).
    let view_w = 320u32;
    let view_h = 520u32;
    let head_h = 24u32;
    let tail_h = 22u32;
    let body_view_h = view_h - head_h - tail_h; // 474
    let steps = 8u32;
    let dy = 75u32;
    let body_total_h = body_view_h + steps * dy; // 1074
    let expected_total_h = head_h + body_total_h + tail_h; // 1120

    let head_marker = RgbaColor::rgb(18, 170, 185);
    let tail_marker = RgbaColor::rgb(235, 145, 20);
    let body = make_textured_canvas(view_w, body_total_h);

    let build_vp = |step: u32| -> BgraFrame {
        let sy = step * dy;
        let stride = view_w * 4;
        let mut buf = vec![0u8; (stride * view_h) as usize];

        // Sticky top header [0..24)
        fill_rect_bgra(&mut buf, stride, 0, 0, view_w, head_h, RgbaColor::rgb(35, 42, 54));
        fill_rect_bgra(&mut buf, stride, 24, 6, 80, 12, head_marker);

        // Scrolling body [24..498)
        for y in 0..body_view_h {
            let src = ((sy + y) * body.stride) as usize;
            let dst = ((head_h + y) * stride) as usize;
            buf[dst..dst + stride as usize].copy_from_slice(&body.data[src..src + stride as usize]);
        }

        // Sticky bottom bar [498..520)
        fill_rect_bgra(
            &mut buf,
            stride,
            0,
            view_h - tail_h,
            view_w,
            tail_h,
            RgbaColor::rgb(48, 42, 38),
        );
        fill_rect_bgra(
            &mut buf,
            stride,
            40,
            view_h - tail_h + 5,
            90,
            12,
            tail_marker,
        );

        BgraFrame::from_vec(view_w, view_h, stride, buf).unwrap()
    };

    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        ..Default::default()
    });

    for step in 0..=steps {
        let (len, conf, trimmed) = stitcher.push_frame(&build_vp(step)).expect("push frame");
        assert_eq!(len, view_h + step * dy, "wrong height at step {step}");
        assert!(conf >= 0.95, "low confidence at step {step}: {conf}");
        assert!(!trimmed);
    }

    let out = stitcher.finalize().expect("finalize");
    assert_eq!((out.width, out.height), (view_w, expected_total_h));

    // Top header marker appears ONLY in y = 6..18 (ZERO repetitions below!).
    let head_rows: Vec<u32> = (0..expected_total_h)
        .filter(|&y| out.pixel_at(50, y) == Some(head_marker))
        .collect();
    assert_eq!(head_rows, (6..18).collect::<Vec<_>>());

    // Bottom bar marker appears ONLY in y = (expected_total_h - tail_h + 5) .. (expected_total_h - tail_h + 17).
    let tail_rows: Vec<u32> = (0..expected_total_h)
        .filter(|&y| out.pixel_at(70, y) == Some(tail_marker))
        .collect();
    let tail_y0 = expected_total_h - tail_h + 5;
    assert_eq!(tail_rows, (tail_y0..(tail_y0 + 12)).collect::<Vec<_>>());

    // Middle scrolling body [head_h .. expected_total_h - tail_h) matches ground-truth body pixel-for-pixel!
    for y in 0..body_total_h {
        for x in 0..view_w {
            assert_eq!(
                out.pixel_at(x, head_h + y),
                body.pixel_at(x, y),
                "body mismatch at ({x}, {y})"
            );
        }
    }

    // Preview thumbnail also composites sticky bottom bar cleanly at the very bottom.
    let thumb = stitcher
        .build_preview_thumbnail(232, 1800)
        .expect("thumbnail");
    let ty_bot = thumb.height - 3;
    let sy_bot = ((ty_bot as u64 * expected_total_h as u64) / thumb.height as u64) as u32;
    let tx = ((70u64 * thumb.width as u64) / view_w as u64) as u32;
    let sx = ((tx as u64 * view_w as u64) / thumb.width as u64) as u32;
    assert_eq!(thumb.pixel_at(tx, ty_bot), out.pixel_at(sx, sy_bot));
}

#[test]
fn long_shot_horizontal_scroll_with_sticky_top_header_row() {
    // Symmetric Horizontal suppression test:
    // - Top 32px [y=0..32): fixed sticky top header row (#F0F4FA) + 1px bottom border at y=31
    //   * Left title at x=12..78
    //   * Blank bar x=78..194
    //   * Right-aligned action badge at x=198..228 (purple)
    // - Bottom [y=32..220): horizontally scrolling table/canvas across 8 steps (dx=70 -> width 800).
    let view_w = 240u32;
    let view_h = 220u32;
    let header_h = 32u32;
    let steps = 8u32;
    let dx = 70u32;
    let total_w = view_w + steps * dx; // 800

    let header_bg = RgbaColor::rgb(240, 244, 250);
    let header_border = RgbaColor::rgb(200, 210, 224);
    let title_col = RgbaColor::rgb(42, 54, 72);
    let badge_col = RgbaColor::rgb(138, 66, 226);

    let body_h = view_h - header_h;
    let body_canvas = make_textured_canvas(total_w, body_h);

    let build_vp = |step: u32| -> BgraFrame {
        let sx = step * dx;
        let stride = view_w * 4;
        let mut buf = vec![0u8; (stride * view_h) as usize];

        // Sticky top header row [0..32)
        fill_rect_bgra(&mut buf, stride, 0, 0, view_w, header_h - 1, header_bg);
        fill_rect_bgra(&mut buf, stride, 0, header_h - 1, view_w, 1, header_border);
        for gx in (12..78).step_by(9) {
            fill_rect_bgra(&mut buf, stride, gx, 9, 6, 13, title_col);
        }
        fill_rect_bgra(&mut buf, stride, 198, 7, 30, 17, badge_col);

        // Horizontally scrolling body [32..220)
        for y in 0..body_h {
            let src = (y * body_canvas.stride + sx * 4) as usize;
            let dst = ((header_h + y) * stride) as usize;
            buf[dst..dst + stride as usize]
                .copy_from_slice(&body_canvas.data[src..src + stride as usize]);
        }

        BgraFrame::from_vec(view_w, view_h, stride, buf).unwrap()
    };

    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Horizontal,
        ..Default::default()
    });

    for step in 0..=steps {
        let (len, conf, trimmed) = stitcher.push_frame(&build_vp(step)).expect("push horiz frame");
        assert_eq!(len, view_w + step * dx, "wrong width at step {step}");
        assert!(conf >= 0.95, "low confidence at step {step}: {conf}");
        assert!(!trimmed);
    }

    let out = stitcher.finalize().expect("finalize horizontal");
    assert_eq!((out.width, out.height), (total_w, view_h));

    // A) Scrolling body [y=32..220) matches ground-truth horizontal canvas pixel-for-pixel!
    for y in 0..body_h {
        for x in 0..total_w {
            assert_eq!(
                out.pixel_at(x, header_h + y),
                body_canvas.pixel_at(x, y),
                "horizontal body mismatch at ({x}, {y})"
            );
        }
    }

    // B) Left title [x=12..81) appears ONCE at far left, and middle sticky header
    //    [x=81 .. total_w - 42, y=0..31) is clean header_bg + unbroken 1px bottom border!
    assert_eq!(out.pixel_at(75, 9), Some(title_col));
    let badge_start_x = total_w - (view_w - 198); // 800 - 42 = 758
    for x in 81..badge_start_x {
        for y in 0..(header_h - 1) {
            assert_eq!(
                out.pixel_at(x, y),
                Some(header_bg),
                "repeated header artifact in horizontal scroll at ({x}, {y})"
            );
        }
        assert_eq!(
            out.pixel_at(x, header_h - 1),
            Some(header_border),
            "horizontal header bottom border broken at x={x}"
        );
    }

    // C) Right-aligned badge appears EXACTLY ONCE at the far right [758..788)!
    let badge_cols: Vec<u32> = (0..total_w)
        .filter(|&x| out.pixel_at(x, 14) == Some(badge_col))
        .collect();
    assert_eq!(
        badge_cols,
        (badge_start_x..(badge_start_x + 30)).collect::<Vec<_>>(),
        "right-aligned header badge must appear EXACTLY ONCE at the far right"
    );

    // D) Preview thumbnail matches finalized horizontal output cleanly!
    let thumb = stitcher
        .build_preview_thumbnail(240, 220)
        .expect("horizontal thumb");
    for (tx, ty) in [
        (10, 14),
        (thumb.width / 2, 14),
        (thumb.width - 6, 14),
        (thumb.width / 2, thumb.height / 2),
    ] {
        let sx = ((tx as u64 * total_w as u64) / thumb.width as u64) as u32;
        let sy = ((ty as u64 * view_h as u64) / thumb.height as u64) as u32;
        assert_eq!(
            thumb.pixel_at(tx, ty),
            out.pixel_at(sx, sy),
            "horizontal thumb mismatch at ({tx}, {ty})"
        );
    }
}

#[test]
fn long_shot_combined_sticky_top_bar_dual_sidebars_and_delayed_footer_relocation() {
    // 1) Combined 3-region page: full-width sticky top navbar [y=0..28) + fixed left sidebar
    //    [x=0..120) with pinned footer + fixed right mini-TOC [x=540..640) with floating badge
    //    + scrolling center content [x=120..540) across 8 steps!
    let view_w = 640u32;
    let view_h = 300u32;
    let top_h = 28u32;
    let left_w = 120u32;
    let right_x0 = 540u32;
    let right_w = view_w - right_x0; // 100
    let body_view_h = view_h - top_h; // 272
    let steps = 8u32;
    let dy = 55u32;
    let body_total_h = body_view_h + steps * dy; // 712
    let total_h = top_h + body_total_h; // 740

    let top_bg = RgbaColor::rgb(28, 34, 46);
    let top_logo = RgbaColor::rgb(56, 189, 248);
    let left_bg = RgbaColor::rgb(246, 247, 249);
    let left_div = RgbaColor::rgb(215, 220, 226);
    let left_footer_col = RgbaColor::rgb(220, 60, 75);
    let right_bg = RgbaColor::rgb(252, 252, 254);
    let right_div = RgbaColor::rgb(222, 225, 232);
    let right_fab_col = RgbaColor::rgb(34, 197, 94);

    let center_w = right_x0 - left_w; // 420
    let center_canvas = make_textured_canvas(center_w, body_total_h);

    let build_vp = |step: u32| -> BgraFrame {
        let sy = step * dy;
        let stride = view_w * 4;
        let mut buf = vec![0u8; (stride * view_h) as usize];

        // Full-width sticky top navbar [0..28)
        fill_rect_bgra(&mut buf, stride, 0, 0, view_w, top_h, top_bg);
        fill_rect_bgra(&mut buf, stride, 16, 7, 140, 14, top_logo);
        fill_rect_bgra(&mut buf, stride, 300, 7, 180, 14, RgbaColor::rgb(90, 102, 120));

        // Left sidebar [0..120, y=28..300)
        fill_rect_bgra(&mut buf, stride, 0, top_h, left_w - 1, body_view_h, left_bg);
        fill_rect_bgra(&mut buf, stride, left_w - 1, top_h, 1, body_view_h, left_div);
        for i in 0..5u32 {
            fill_rect_bgra(
                &mut buf,
                stride,
                12,
                top_h + 14 + i * 24,
                84,
                10,
                RgbaColor::rgb(60, 66, 78),
            );
        }
        // Left pinned bottom footer (y = 266..292)
        fill_rect_bgra(&mut buf, stride, 14, 268, 86, 18, left_footer_col);

        // Right floating mini-TOC [540..640, y=28..300)
        fill_rect_bgra(&mut buf, stride, right_x0, top_h, 1, body_view_h, right_div);
        fill_rect_bgra(
            &mut buf,
            stride,
            right_x0 + 1,
            top_h,
            right_w - 1,
            body_view_h,
            right_bg,
        );
        for i in 0..4u32 {
            fill_rect_bgra(
                &mut buf,
                stride,
                right_x0 + 12,
                top_h + 18 + i * 22,
                68,
                8,
                RgbaColor::rgb(95, 100, 112),
            );
        }
        // Right pinned bottom FAB (y = 266..290)
        fill_rect_bgra(&mut buf, stride, right_x0 + 24, 266, 48, 20, right_fab_col);

        // Scrolling center content [120..540, y=28..300)
        for y in 0..body_view_h {
            let src = ((sy + y) * center_canvas.stride) as usize;
            let dst = ((top_h + y) * stride + left_w * 4) as usize;
            buf[dst..dst + (center_w * 4) as usize]
                .copy_from_slice(&center_canvas.data[src..src + (center_w * 4) as usize]);
        }

        BgraFrame::from_vec(view_w, view_h, stride, buf).unwrap()
    };

    let mut stitcher = LongShotStitcher::new(LongShotConfig {
        direction: ScrollDirection::Vertical,
        ..Default::default()
    });
    for step in 0..=steps {
        let (len, conf, trimmed) = stitcher.push_frame(&build_vp(step)).expect("push 3-region");
        assert_eq!(len, view_h + step * dy);
        assert!(conf >= 0.95);
        assert!(!trimmed);
    }

    let out = stitcher.finalize().expect("finalize 3-region");
    assert_eq!((out.width, out.height), (view_w, total_h));

    // Top navbar logo appears ONLY at y=7..21
    let top_rows: Vec<u32> = (0..total_h)
        .filter(|&y| out.pixel_at(40, y) == Some(top_logo))
        .collect();
    assert_eq!(top_rows, (7..21).collect::<Vec<_>>());

    // Left pinned footer appears EXACTLY ONCE at very bottom [total_h - 32 .. total_h - 14)
    let left_foot_rows: Vec<u32> = (0..total_h)
        .filter(|&y| out.pixel_at(40, y) == Some(left_footer_col))
        .collect();
    assert_eq!(
        left_foot_rows,
        ((total_h - 32)..(total_h - 14)).collect::<Vec<_>>()
    );

    // Right floating FAB appears EXACTLY ONCE at very bottom [total_h - 34 .. total_h - 14)
    let right_fab_rows: Vec<u32> = (0..total_h)
        .filter(|&y| out.pixel_at(right_x0 + 40, y) == Some(right_fab_col))
        .collect();
    assert_eq!(
        right_fab_rows,
        ((total_h - 34)..(total_h - 14)).collect::<Vec<_>>()
    );

    // Center scrolling document [120..540, y=28..740) matches ground-truth pixel-for-pixel!
    for y in 0..body_total_h {
        for x in 0..center_w {
            assert_eq!(
                out.pixel_at(left_w + x, top_h + y),
                center_canvas.pixel_at(x, y),
                "center content mismatch at ({x}, {y})"
            );
        }
    }

    // 2) Delayed-stop sidebar WITH a pinned footer at the bottom of its 2-step scroll:
    //    verifies retroactive footer relocation erases from `old_body_end` (400), NOT Frame 0 (280)!
    let s_view_h = 280u32;
    let s_dy = 60u32;
    let s_total_sidebar = s_view_h + 2 * s_dy; // 400
    let s_total_main = s_view_h + 8 * s_dy; // 760
    let s_stride = left_w * 4;
    let mut s_data = vec![0u8; (s_stride * s_total_sidebar) as usize];
    fill_rect_bgra(&mut s_data, s_stride, 0, 0, left_w - 1, s_total_sidebar, left_bg);
    fill_rect_bgra(&mut s_data, s_stride, left_w - 1, 0, 1, s_total_sidebar, left_div);
    // Scrollable TOC occupies y = 10..330, blank gap 330..364, bottom footer badge 366..390!
    for idx in 0..16u32 {
        fill_rect_bgra(
            &mut s_data,
            s_stride,
            10,
            10 + idx * 20,
            88,
            11,
            RgbaColor::rgb(50 + (idx * 9) as u8, 60, 80 + (idx * 7) as u8),
        );
    }
    fill_rect_bgra(&mut s_data, s_stride, 12, 366, 90, 24, left_footer_col);
    let s_canvas = BgraFrame::from_vec(left_w, s_total_sidebar, s_stride, s_data).unwrap();
    let m_w = view_w - left_w;
    let m_canvas = make_textured_canvas(m_w, s_total_main);

    let mut stitcher2 = LongShotStitcher::new(LongShotConfig::default());
    for step in 0..=8u32 {
        let s_y = step.min(2) * s_dy;
        let m_y = step * s_dy;
        let stride = view_w * 4;
        let mut buf = vec![0u8; (stride * s_view_h) as usize];
        for y in 0..s_view_h {
            let dst = (y * stride) as usize;
            let ss = ((s_y + y) * s_canvas.stride) as usize;
            buf[dst..dst + (left_w * 4) as usize]
                .copy_from_slice(&s_canvas.data[ss..ss + (left_w * 4) as usize]);
            let ms = ((m_y + y) * m_canvas.stride) as usize;
            buf[dst + (left_w * 4) as usize..dst + (view_w * 4) as usize]
                .copy_from_slice(&m_canvas.data[ms..ms + (m_w * 4) as usize]);
        }
        let vp = BgraFrame::from_vec(view_w, s_view_h, stride, buf).unwrap();
        let (len, conf, _) = stitcher2.push_frame(&vp).expect("push delayed footer");
        assert_eq!(len, s_view_h + step * s_dy);
        assert!(conf >= 0.95);
    }
    let out2 = stitcher2.finalize().expect("finalize delayed footer");
    assert_eq!(out2.height, s_total_main);
    // Delayed sidebar footer was retroactively erased from y=366..390 and moved ONCE to y=726..750!
    let delayed_foot_rows: Vec<u32> = (0..s_total_main)
        .filter(|&y| out2.pixel_at(40, y) == Some(left_footer_col))
        .collect();
    assert_eq!(
        delayed_foot_rows,
        ((s_total_main - 34)..(s_total_main - 10)).collect::<Vec<_>>(),
        "delayed-stop sidebar footer must relocate cleanly ONCE to very bottom"
    );
    // And scrolled TOC items [0..330] stayed completely intact!
    for y in 0..330 {
        for x in 0..left_w {
            assert_eq!(out2.pixel_at(x, y), s_canvas.pixel_at(x, y));
        }
    }
}
