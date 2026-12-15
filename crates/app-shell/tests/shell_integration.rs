//! Integration tests for `app-shell` core Win32 subsystems (Tray, Hotkeys, Floating Ball,
//! Global Mouse, Clipboard, Disk-Backed History, and 4-State Memory Reaper).

use app_shell::clipboard::{
    classify_file_list, classify_text_payload, decode_image_bytes_to_bgra,
    downscale_for_hdpi_copy, encode_png_bytes_fast, ClipboardPinPayload,
};
use app_shell::floating_ball::{
    command_for_toolbar_slot, should_auto_hide_floating_bar, snap_to_monitor_edge,
    toolbar_slot_at_x, tooltip_for_state, FloatingBallWindow, TOOLBAR_BUTTONS,
};
use app_shell::global_mouse::{
    compute_badge_rect, compute_dim_mask_rects, compute_edge_rects, global_gesture_action_label,
    has_any_enabled_gesture, match_global_gesture, GlobalMouseHook,
};
use app_shell::history::{
    cleanup_old_files, maybe_auto_save, resolve_save_path, should_auto_save_for_action, AppPaths,
    RegionHistory, ScreenshotHistory,
};
use app_shell::hotkeys::{
    builtin_action_display_name, format_hotkey_conflicts, is_process_ignored, match_ll_binding,
    parse_hotkey, CopyMacroGuard, HotkeyManager, HotkeyRegistrationReport, LlHotkeyBinding,
};
use app_shell::longshot_ui::{compute_longshot_window_rects, is_long_shot_active};
use app_shell::memory_reaper::{
    compact_process_heaps, query_process_memory_kb, trim_working_set, MemoryReaper, ReaperAction,
    ResidencyState,
};
use app_shell::ui_contract::{
    FeaturePreviewKind, FeaturePreviewSpec, OcrAsyncSource, ProxySettings, ReleaseInfo,
    TranslateAsyncSource, UpdateCheckOutcome, UpdateDialogLaunch, UpdateDialogOutcome,
    UpdateDownloadEvent,
};
use app_shell::updater::{
    backup_path_for_exe, check_github_release_for_version, cleanup_after_update,
    current_app_version, download_and_verify_release_with_min_size, is_newer_version,
    is_version_skipped, parse_semver, sha256_file, sha256_hex, swap_executable_files,
    GITHUB_RELEASES_PAGE_URL, GITHUB_REPO,
};
use app_shell::recording_ui::{
    build_webcam_config_for_region, compute_recording_hud_rects, draw_ink_segment,
    format_elapsed_ms, is_recording_hud_active, paint_ink_segment_premul_bgra, HighResTimerGuard,
};
use app_shell::tray::{
    tray_click_to_command, TrayIcon, TrayMenuAction, DEFAULT_TRAY_TOOLTIP, TOAST_TITLE_DEFAULT,
};
use core_types::config::{
    FloatingBarMode, GlobalMouseSettings, ModifierKeys, MouseChord, MouseTrigger,
    NameConflictPolicy, PinSettings, ProxyConfig, ReleaseChannel, SaveSettings,
    ShortcutsAndActionsSettings, SystemSettings, TrayClickAction, TrayIconStyle, UpdatePolicy,
};
use core_types::annotation::{GeometryAnnotation, GeometryShape};
use core_types::{
    AnnotationKind, AnnotationScene, AppCommand, CaptureRegion, PhysicalPoint, PhysicalRect, RectF,
    ResidencyProfile, RgbaColor, RgbaFrame, ShotAction, TemplateContext,
};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;

#[test]
fn memory_reaper_ultra_low_and_hot_standby_profiles() {
    let t0 = Instant::now();
    let mut ultra = MemoryReaper::new(
        ResidencyProfile::UltraLowMemory { idle_ttl_secs: 60 },
        true,
    );
    ultra.on_session_start();
    assert_eq!(ultra.on_session_end(0, t0), ReaperAction::ReleaseCaptureOnly);
    assert_eq!(ultra.tick(t0 + Duration::from_secs(59)), ReaperAction::None);
    assert_eq!(
        ultra.tick(t0 + Duration::from_secs(60)),
        ReaperAction::ReleaseAllAndTrim
    );
    assert_eq!(ultra.state(), ResidencyState::DormantTray);

    let mut hot = MemoryReaper::new(ResidencyProfile::HotStandby, true);
    hot.on_session_start();
    assert_eq!(hot.on_session_end(0, t0), ReaperAction::ReleaseCaptureOnly);
    assert_eq!(hot.tick(t0 + Duration::from_secs(9999)), ReaperAction::None);

    assert!(trim_working_set());
    let (_ws_kb, priv_kb) = query_process_memory_kb();
    assert!(priv_kb > 0);
}

#[test]
fn live_floating_ball_and_tray_lifecycle_clean_teardown() {
    let mut ball = FloatingBallWindow::create(
        HWND::default(),
        FloatingBarMode::FloatingBall,
        60,
        PhysicalPoint::new(40, 200),
    )
    .expect("create floating ball");
    assert!(ball.is_visible());
    ball.set_mode(FloatingBarMode::ExpandedToolbar, 80);
    assert!(ball.is_visible());
    ball.set_mode(FloatingBarMode::Disabled, 60);
    assert!(!ball.is_visible());
    drop(ball);

    // Hidden tray icon creation should succeed without polluting user tray
    assert_eq!(DEFAULT_TRAY_TOOLTIP, "Pip 点影");
    assert_eq!(TOAST_TITLE_DEFAULT, "点影 Pip");
    let tray = TrayIcon::create(HWND::default(), TrayIconStyle::Hidden, DEFAULT_TRAY_TOOLTIP)
        .expect("create hidden tray");
    drop(tray);

    assert_eq!(TOOLBAR_BUTTONS.len(), 8);
    assert_eq!(TOOLBAR_BUTTONS[0].label, "截图");
    assert_eq!(TOOLBAR_BUTTONS[5].label, "文字识别");
    assert_eq!(toolbar_slot_at_x(12), Some(0));
    assert_eq!(
        command_for_toolbar_slot(6),
        AppCommand::OpenStitchWindow
    );
    assert!(tooltip_for_state(FloatingBarMode::FloatingBall, None).contains("点影"));

    assert_eq!(
        tray_click_to_command(TrayClickAction::OpenSettings),
        Some(AppCommand::OpenSettingsWindow { initial_tab: None })
    );
}

#[test]
fn hotkeys_and_global_mouse_full_coverage() {
    let defaults = ShortcutsAndActionsSettings::default();
    assert_eq!(defaults.actions.len(), 15);
    assert!(defaults.intercept_print_screen);
    assert!(defaults
        .actions
        .iter()
        .any(|a| a.id == "capture_prtsc" && a.hotkey.as_deref() == Some("PrtSc")));
    assert!(defaults
        .actions
        .iter()
        .any(|a| a.id == "toggle_record" && a.hotkey.as_deref() == Some("Ctrl+Shift+R")));
    for act in &defaults.actions {
        if let Some(hk) = act.hotkey.as_deref() {
            assert!(
                parse_hotkey(hk).is_some(),
                "failed to parse default hotkey {hk}"
            );
        }
    }

    // PrtSc aliases, OEM punctuation, numpad, F24, Ctrl++, and invalid rejection
    for alias in ["PrtSc", "PrintScreen", "Print", "SysRq", "PrtScr", "PrtScn"] {
        assert_eq!(parse_hotkey(alias).unwrap().vk, 0x2C);
    }
    assert!(parse_hotkey("Ctrl++").is_some());
    assert!(parse_hotkey("Pause").is_some());
    assert!(parse_hotkey("Ctrl+;").is_some());
    assert!(parse_hotkey("Ctrl+/").is_some());
    assert!(parse_hotkey(r"Ctrl+\").is_some());
    assert!(parse_hotkey("Ctrl+'").is_some());
    assert!(parse_hotkey("Ctrl+Numpad0").is_some());
    assert!(parse_hotkey("F24").is_some());
    assert!(parse_hotkey("Ctrl+Bogus+A").is_none());
    assert!(parse_hotkey("Ctrl+A+B").is_none());

    let prtsc_bind = LlHotkeyBinding {
        id: 101,
        parsed: parse_hotkey("PrtSc").unwrap(),
    };
    assert_eq!(
        match_ll_binding(&[prtsc_bind], 0x2C, false, false, false, false).map(|b| b.id),
        Some(101)
    );

    let mut mgr = HotkeyManager::new(HWND::default());
    mgr.set_disabled(true);
    mgr.unregister_all();
    assert!(!mgr.is_ll_fallback_active());

    let ignore = vec!["*\\Games\\*".into(), "obs64".into()];
    assert!(is_process_ignored(&ignore, "obs64.exe", r"C:\OBS\obs64.exe"));
    assert!(is_process_ignored(
        &ignore,
        "app.exe",
        r"E:\Games\Title\app.exe"
    ));

    let mut gm = GlobalMouseSettings::default();
    assert!(has_any_enabled_gesture(&gm));
    gm.capture_formula = MouseChord::new(true, true, false, false, MouseTrigger::X1Drag);
    let cs = ModifierKeys {
        ctrl: true,
        shift: true,
        alt: false,
        win: false,
    };
    assert_eq!(
        match_global_gesture(&gm, cs, MouseTrigger::X1Drag),
        Some(ShotAction::LatexRecognition)
    );

    // All-none global mouse settings MUST spawn zero hook threads
    let empty = GlobalMouseSettings {
        capture_and_pin: MouseChord::NONE,
        capture_and_copy: MouseChord::NONE,
        capture_and_copy_text: MouseChord::NONE,
        capture_and_quick_save: MouseChord::NONE,
        capture_and_translate: MouseChord::NONE,
        capture_and_edit: MouseChord::NONE,
        capture_and_save: MouseChord::NONE,
        capture_long_shot: MouseChord::NONE,
        capture_gif: MouseChord::NONE,
        capture_formula: MouseChord::NONE,
        show_dim_mask: false,
        ignore_apps: vec![],
    };
    assert!(GlobalMouseHook::start_if_needed(empty, HWND::default())
        .unwrap()
        .is_none());

    assert_eq!(builtin_action_display_name("screenshot"), Some("截图"));
    assert_eq!(
        builtin_action_display_name("capture_prtsc"),
        Some("快速截图 (PrtSc)")
    );
    assert_eq!(
        builtin_action_display_name("toggle_record"),
        Some("开始/停止录屏")
    );
    assert_eq!(
        builtin_action_display_name("disable_hotkeys"),
        Some("禁用全局快捷键")
    );
    let report = HotkeyRegistrationReport {
        registered: 14,
        ll_fallback_count: 1,
        conflicts: vec![("screenshot".into(), "Ctrl+1".into())],
    };
    assert!(format_hotkey_conflicts(&report, &defaults).contains("截图 (Ctrl+1)"));
    assert_eq!(global_gesture_action_label(ShotAction::Pin), "截图并贴图");
    assert_eq!(global_gesture_action_label(ShotAction::Stitch), "拼图");
    assert_eq!(
        global_gesture_action_label(ShotAction::LatexRecognition),
        "公式识别"
    );

    let mut guard = CopyMacroGuard::default();
    let now = Instant::now();
    guard.record_mouse_up(now);
    assert!(guard.should_ignore_synthetic_copy(true, now + Duration::from_millis(80)));
}

#[test]
fn wic_clipboard_file_classification_config_migration_and_hud_layouts() {
    let tmp = std::env::temp_dir().join(format!("swiftpin_wic_{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    // 1. Legacy config.toml migration injects PrtSc + Recording actions automatically
    let mut legacy = core_types::AppConfig::default();
    legacy
        .shortcuts
        .actions
        .retain(|a| a.id != "capture_prtsc" && a.id != "toggle_record" && a.id != "pause_record");
    paths.save_config(&legacy).unwrap();
    let migrated = paths.load_config();
    assert!(migrated
        .shortcuts
        .actions
        .iter()
        .any(|a| a.id == "capture_prtsc" && a.hotkey.as_deref() == Some("PrtSc")));
    assert!(migrated
        .shortcuts
        .actions
        .iter()
        .any(|a| a.id == "toggle_record" && a.hotkey.as_deref() == Some("Ctrl+Shift+R")));

    // 2. Single JPG & BMP files classify as Image Pins via Windows WIC (`P0-18`)
    let sample = RgbaFrame::new_solid(24, 18, RgbaColor::BRAND_BLUE);
    let jpg_path = tmp.join("photo.jpg");
    let bmp_path = tmp.join("bitmap.bmp");
    render_canvas::export_image_to_file(
        &jpg_path,
        &sample,
        None,
        &core_types::ExportOptions {
            format: core_types::ExportFormat::Jpg,
            quality: 90,
            ..Default::default()
        },
    )
    .unwrap();
    render_canvas::export_image_to_file(
        &bmp_path,
        &sample,
        None,
        &core_types::ExportOptions {
            format: core_types::ExportFormat::Bmp,
            ..Default::default()
        },
    )
    .unwrap();

    let pin_cfg = PinSettings::default();
    let jpg_payload = classify_file_list(&[jpg_path.clone()], &pin_cfg);
    assert!(
        matches!(jpg_payload, Some(ClipboardPinPayload::Image(ref f)) if f.width == 24 && f.height == 18),
        "single JPG file must pin as Image Pin"
    );
    let bmp_payload = classify_file_list(&[bmp_path.clone()], &pin_cfg);
    assert!(
        matches!(bmp_payload, Some(ClipboardPinPayload::Image(ref f)) if f.width == 24 && f.height == 18),
        "single BMP file must pin as Image Pin"
    );
    let raw_jpg = std::fs::read(&jpg_path).unwrap();
    assert!(decode_image_bytes_to_bgra(&raw_jpg).is_some());

    // 3. Long Screenshot & Recording HUD helpers
    assert!(!is_long_shot_active());
    assert!(!is_recording_hud_active());
    let work = PhysicalRect::new(0, 0, 1920, 1040);
    let reg = PhysicalRect::new(120, 120, 640, 480);
    let (_lb, lp, lt) = compute_longshot_window_rects(reg, work);
    assert!(lp.right() <= work.right() && lt.bottom() <= work.bottom());
    let (_rb, rh) = compute_recording_hud_rects(reg, work);
    assert!(rh.bottom() <= work.bottom());
    assert_eq!(format_elapsed_ms(12_340), "00:12.3");
    let cam = build_webcam_config_for_region("cam".into(), reg);
    assert!(cam.enabled);
    let mut ink = RgbaFrame::new_solid(32, 32, RgbaColor::TRANSPARENT);
    draw_ink_segment(&mut ink, (2, 2), (16, 16), 2, RgbaColor::rgba(255, 0, 0, 255));
    assert_eq!(ink.pixel_at(8, 8), Some(RgbaColor::rgba(255, 0, 0, 255)));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn disk_backed_history_preserves_editable_annotations_and_region_ring() {
    let tmp = std::env::temp_dir().join(format!("swiftpin_int_{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    let mut shot_hist = ScreenshotHistory::load(paths.history_dir.clone(), 100);
    let mut scene = AnnotationScene::default();
    scene.push(AnnotationKind::Geometry(GeometryAnnotation {
        bounds: RectF::new(5.0, 5.0, 40.0, 30.0),
        shape: GeometryShape::Rectangle { corner_radius: 4.0 },
        filled: false,
        stroke_width: 2.0,
        dash: Default::default(),
        color: RgbaColor::BRAND_BLUE,
        opacity: 1.0,
        rotation_deg: 0.0,
    }));

    let frame = RgbaFrame::new_solid(64, 48, RgbaColor::rgb(20, 40, 80));
    let reg = CaptureRegion::from_rect(PhysicalRect::new(10, 20, 64, 48));
    shot_hist.push(&frame, &reg, &scene).unwrap();
    assert_eq!(shot_hist.len(), 1);

    let (decoded_bgra, restored_reg, restored_scene) = shot_hist.step_prev().unwrap();
    assert_eq!((decoded_bgra.width, decoded_bgra.height), (64, 48));
    assert_eq!(restored_reg.bounding_box(), PhysicalRect::new(10, 20, 64, 48));
    assert_eq!(restored_scene.items.len(), 1);

    let mut reg_hist = RegionHistory::load(paths.regions_file.clone(), 100);
    reg_hist.push(PhysicalRect::new(0, 0, 100, 100));
    reg_hist.push(PhysicalRect::new(-500, -200, 300, 200));
    assert_eq!(reg_hist.last(), Some(PhysicalRect::new(-500, -200, 300, 200)));
    assert_eq!(reg_hist.step_prev(), Some(PhysicalRect::new(-500, -200, 300, 200)));
    assert_eq!(reg_hist.step_prev(), Some(PhysicalRect::new(0, 0, 100, 100)));
    assert_eq!(reg_hist.step_next(), Some(PhysicalRect::new(-500, -200, 300, 200)));
    reg_hist.set_limit(1);
    assert_eq!(reg_hist.len(), 1);
    assert_eq!(reg_hist.step_prev(), Some(PhysicalRect::new(-500, -200, 300, 200)));
    assert_eq!(RegionHistory::load(paths.regions_file.clone(), 100).len(), 1);

    // Auto-save 7-trigger matrix & path collision check
    let mut save_cfg = SaveSettings::default();
    save_cfg.auto_save.enabled = true;
    save_cfg.auto_save.path_template = format!(r"{}\auto.png", paths.temp_dir.display());
    for act in [
        ShotAction::Copy,
        ShotAction::Pin,
        ShotAction::CopyOcrText,
        ShotAction::Translate,
        ShotAction::Save,
        ShotAction::LongShot,
        ShotAction::ImageEdit,
    ] {
        assert!(should_auto_save_for_action(&save_cfg.auto_save, act));
    }
    let ctx = TemplateContext::default();
    let p1 = maybe_auto_save(&frame, Some(&scene), ShotAction::Pin, &save_cfg, &ctx)
        .unwrap()
        .unwrap();
    let p2 = resolve_save_path(
        &save_cfg.auto_save.path_template,
        &ctx,
        NameConflictPolicy::AppendNumber,
    );
    assert_ne!(p1, p2);
    assert_eq!(cleanup_old_files(&paths.temp_dir, "png", 365), 0);

    // Floating ball helpers & clipboard classifier
    let sys = SystemSettings::default();
    assert!(should_auto_hide_floating_bar(&sys, true, false, None));
    let snapped = snap_to_monitor_edge(
        PhysicalPoint::new(1900, 500),
        44,
        44,
        PhysicalRect::new(0, 0, 1920, 1040),
        24,
    );
    assert!(snapped.x > 1876);

    let pin_cfg = PinSettings::default();
    assert!(matches!(
        classify_text_payload("rgb(4, 133, 247)", None, &pin_cfg),
        Some(ClipboardPinPayload::Color { .. })
    ));
    let mut f200 = RgbaFrame::new_solid(100, 80, RgbaColor::WHITE);
    f200.dpi_scale = 2.0;
    let f100 = downscale_for_hdpi_copy(&f200, 2.0, Some(100));
    assert_eq!((f100.width, f100.height), (50, 40));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn perf_1000x_lazy_history_heap_compact_fast_png_and_async_ui_contracts() {
    let tmp = std::env::temp_dir().join(format!("swiftpin_perf1000x_{}", uuid::Uuid::new_v4()));
    let paths = AppPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    // 1. Lazy disk history & pre-encoded PNG reuse
    let frame = RgbaFrame::new_solid(48, 32, RgbaColor::rgba(32, 128, 255, 255));
    let fast_png = encode_png_bytes_fast(&frame).expect("encode fast PNG");
    let decoded = decode_image_bytes_to_bgra(&fast_png).expect("decode fast PNG");
    assert_eq!((decoded.width, decoded.height), (48, 32));
    assert_eq!(decoded.pixel_at(10, 10), Some(RgbaColor::rgba(32, 128, 255, 255)));

    let reg = CaptureRegion::from_rect(PhysicalRect::new(0, 0, 48, 32));
    let scene = AnnotationScene::default();
    let hist = ScreenshotHistory::load(paths.history_dir.clone(), 10);
    assert!(!hist.is_loaded(), "ScreenshotHistory must be lazy at startup");
    hist.push_preencoded_png(&fast_png, &reg, &scene).unwrap();
    assert!(hist.is_loaded());
    assert_eq!(hist.len(), 1);

    let hist_reopen = ScreenshotHistory::load(paths.history_dir.clone(), 10);
    assert!(!hist_reopen.is_loaded());
    assert_eq!(hist_reopen.len(), 1);
    assert!(hist_reopen.is_loaded());

    // 2. HeapCompact + trim_working_set
    assert!(compact_process_heaps() >= 1);
    assert!(trim_working_set());

    // 3. Async OCR / Translation UI contracts & preview specs
    let mut tr_called = false;
    let mut ocr_src = OcrAsyncSource::new(frame.clone())
        .with_initial_lang(Some("zh-Hans-CN".into()))
        .with_translate_callback(|text, _ocr| {
            assert_eq!(text, "hello");
            tr_called = true;
        });
    assert!(ocr_src.cached_ocr.is_none());
    if let Some(cb) = ocr_src.on_translate_text.as_mut() {
        cb("hello".into(), None);
    }
    drop(ocr_src);
    assert!(tr_called);

    let mut pinned = false;
    let mut tr_src = TranslateAsyncSource::new(frame.clone(), ProxySettings::default())
        .with_initial_source_text(Some("source".into()))
        .with_pin_callback(|img| {
            assert_eq!((img.width, img.height), (48, 32));
            pinned = true;
        });
    if let Some(cb) = tr_src.on_pin_translated_image.as_mut() {
        cb(frame);
    }
    drop(tr_src);
    assert!(pinned);

    let spec = FeaturePreviewSpec {
        kind: FeaturePreviewKind::Ocr,
        out_path: tmp.join("ocr.png"),
        dark_override: Some(true),
    };
    assert_eq!(spec.kind, FeaturePreviewKind::Ocr);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn v3_shell_smooth_global_mouse_geometry_and_recording_zero_clone_helpers() {
    // 1. Global mouse 4-edge + 4-dim-strip + compact badge geometry (0 full-screen DIBs)
    let vscreen = PhysicalRect::new(-1920, 0, 5760, 2160);
    let sel = PhysicalRect::new(200, 150, 640, 480);
    let edges = compute_edge_rects(sel, 2);
    assert_eq!(edges[0], PhysicalRect::new(200, 150, 640, 2));
    assert_eq!(edges[1], PhysicalRect::new(200, 628, 640, 2));
    assert_eq!(edges[2], PhysicalRect::new(200, 152, 2, 476));
    assert_eq!(edges[3], PhysicalRect::new(838, 152, 2, 476));

    let dims = compute_dim_mask_rects(sel, vscreen);
    let total_dim_area: u64 = dims.iter().map(|r| r.width as u64 * r.height as u64).sum();
    assert_eq!(
        total_dim_area + sel.width as u64 * sel.height as u64,
        vscreen.width as u64 * vscreen.height as u64
    );
    let badge = compute_badge_rect(sel, 160, 24, vscreen);
    assert_eq!(badge, PhysicalRect::new(200, 122, 160, 24));
    assert_eq!(
        global_gesture_action_label(ShotAction::OpenToolbarSettings),
        "定制工具栏"
    );

    // 2. Recording RAII 1ms timer guard & incremental dirty-rect BGRA ink painting
    {
        let timer = HighResTimerGuard::acquire(1);
        assert!(timer.is_active());
    }
    let mut dib = vec![0u8; 110 * 90 * 4];
    let dirty = paint_ink_segment_premul_bgra(
        &mut dib,
        110,
        90,
        5,
        (12, 12),
        (24, 18),
        3,
        RgbaColor::rgba(239, 68, 68, 255),
    )
    .expect("incremental ink returns tight dirty rect");
    assert!(dirty.right - dirty.left < 30 && dirty.bottom - dirty.top < 20);
}

#[test]
fn v31_updater_engine_end_to_end_semver_sha256_loopback_and_atomic_swap() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

    assert_eq!(GITHUB_REPO, "Hukerr/SwiftPin");
    assert_eq!(current_app_version(), env!("CARGO_PKG_VERSION"));
    assert!(parse_semver(current_app_version()).is_some());
    assert!(is_newer_version("v0.3.2", "0.3.1"));
    assert!(is_newer_version("0.4.0", "0.4.0-beta.1"));
    assert!(is_newer_version("v0.4.0-beta.2", "0.4.0-beta.1"));
    assert!(is_version_skipped("0.3.2", Some("v0.3.2")));

    // Config persistence for `skipped_version`, `update_policy`, and `release_channel`
    let mut cfg = core_types::AppConfig::default();
    cfg.system.update_policy = UpdatePolicy::AutoUpgrade;
    cfg.system.release_channel = ReleaseChannel::Beta;
    cfg.system.skipped_version = Some("0.3.2".into());
    let toml_str = cfg.to_toml_string().unwrap();
    let roundtrip = core_types::AppConfig::from_toml_str(&toml_str).unwrap();
    assert_eq!(roundtrip.system.update_policy, UpdatePolicy::AutoUpgrade);
    assert_eq!(roundtrip.system.release_channel, ReleaseChannel::Beta);
    assert_eq!(roundtrip.system.skipped_version.as_deref(), Some("0.3.2"));

    // Verify `TrayMenuAction::CheckForUpdates` & `UpdateDialogOutcome` contract variants compile cleanly
    assert_ne!(
        TrayMenuAction::CheckForUpdates,
        TrayMenuAction::ToggleFloatingBall
    );
    assert_eq!(UpdateDialogLaunch::default().initial_release, None);
    assert_eq!(UpdateDialogOutcome::Dismissed, UpdateDialogOutcome::Dismissed);

    // NIST FIPS 180-4 SHA-256 verification
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    // Live loopback HTTP test: release metadata -> download -> SHA-256 verify -> atomic exe swap -> cleanup
    let mut fake_exe = b"MZ\x90\x00SWIFTPIN_V032_PAYLOAD".to_vec();
    fake_exe.extend_from_slice(&[0xABu8; 2048]);
    let expected_sha = sha256_hex(&fake_exe);
    let exe_bytes = fake_exe.clone();
    let sha_for_server = expected_sha.clone();

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let base_url = format!("http://127.0.0.1:{port}");
    let dl_url = format!("{base_url}/releases/download/v0.3.2/swiftpin-windows-x64.exe");
    let dl_url_srv = dl_url.clone();

    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
            let (ct, body) = if path == "/repos/Hukerr/SwiftPin/releases/latest" {
                let json = serde_json::json!({
                    "tag_name": "v0.3.2",
                    "name": "SwiftPin v0.3.2",
                    "body": format!("Release notes\nSHA-256: `{sha_for_server}`"),
                    "html_url": GITHUB_RELEASES_PAGE_URL,
                    "draft": false,
                    "prerelease": false,
                    "assets": [{
                        "name": "swiftpin-windows-x64.exe",
                        "browser_download_url": dl_url_srv,
                        "size": exe_bytes.len(),
                        "digest": format!("sha256:{sha_for_server}")
                    }]
                });
                ("application/json", serde_json::to_vec(&json).unwrap())
            } else {
                ("application/octet-stream", exe_bytes.clone())
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });

    let release: ReleaseInfo = match check_github_release_for_version(
        "0.3.1",
        ReleaseChannel::Stable,
        &ProxyConfig::None,
        Some(&base_url),
    ) {
        UpdateCheckOutcome::Available(r) => r,
        other => panic!("expected Available release, got {other:?}"),
    };
    assert_eq!(release.version, "0.3.2");
    assert_eq!(release.download_url, dl_url);
    assert_eq!(release.expected_sha256.as_deref(), Some(expected_sha.as_str()));

    let tmp = std::env::temp_dir().join(format!("swiftpin_upd_e2e_{}", uuid::Uuid::new_v4()));
    let updates_dir = tmp.join("updates");
    let cancel = AtomicBool::new(false);
    let mut events = Vec::new();
    let staged = download_and_verify_release_with_min_size(
        &release,
        &updates_dir,
        &ProxyConfig::None,
        &cancel,
        64,
        |ev| events.push(ev),
    )
    .expect("download & verify should pass");
    assert_eq!(sha256_file(&staged).unwrap(), expected_sha);
    assert!(events.iter().any(|e| matches!(e, UpdateDownloadEvent::Verifying)));
    assert!(events
        .iter()
        .any(|e| matches!(e, UpdateDownloadEvent::ReadyToInstall { .. })));

    let fake_running_exe = tmp.join("swiftpin.exe");
    std::fs::write(&fake_running_exe, b"MZ\x90\x00OLD_V031_EXE").unwrap();
    let backup = swap_executable_files(&fake_running_exe, &staged).expect("atomic swap succeeds");
    assert_eq!(backup, backup_path_for_exe(&fake_running_exe));
    assert_eq!(sha256_file(&fake_running_exe).unwrap(), expected_sha);
    assert_eq!(std::fs::read(&backup).unwrap(), b"MZ\x90\x00OLD_V031_EXE");

    let toast = cleanup_after_update(None, Some(&backup), Some(&release.version));
    assert_eq!(toast.as_deref(), Some("Pip 点影 已成功更新至 v0.3.2"));
    assert!(!backup.exists());

    let _ = std::fs::remove_dir_all(&tmp);
    let _ = server.join();
}
