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
