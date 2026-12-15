//! Comprehensive unit & native Win32 tests for `crates/pin-manager`.

use core_types::annotation::{
    GeometryAnnotation, GeometryShape, LineDashStyle, TextAnnotation, TextWrapMode,
};
use core_types::config::{OcrDoubleClickScope, PinRestoreOrder, PinSettings};
use core_types::{
    AnnotationItem, AnnotationKind, AnnotationScene, BgraFrame, DynamicImageFormat, MonitorInfo,
    OcrBlock, OcrLine, OcrResult, OcrWord, PhysicalPoint, PhysicalRect, PinContent, PointF, RectF,
    RgbaColor, TextMarkup, TextMarkupStyle, ThumbnailScaleMode, TransparencyHitMode,
    VirtualDesktop, ZoomAnchor,
};
use pin_manager::{
    ClickThroughStripAction, ColorCopyKind, FilePinAction, ImageTransformOp, KeyModifiers,
    MarkupMenuAction, NativePinWindow, PinAlignMode, PinCloseTrigger, PinEvent, PinKey, PinManager,
    PinRuntimeMode, PointerOcrOutcome, compute_zoomed_rect, decode_dynamic_bytes,
    is_probable_latex, layout_formula, needs_long_text_confirmation, strip_html_to_plain,
};
use std::path::PathBuf;

fn sample_ocr_result() -> OcrResult {
    OcrResult {
        language_tag: "en-US".into(),
        image_width: 300,
        image_height: 160,
        blocks: vec![
            OcrBlock {
                bounds: RectF::new(10.0, 10.0, 220.0, 50.0),
                lines: vec![
                    OcrLine {
                        text: "Hello SwiftPin".into(),
                        bounds: RectF::new(10.0, 10.0, 160.0, 20.0),
                        words: vec![
                            OcrWord {
                                text: "Hello".into(),
                                bounds: RectF::new(10.0, 10.0, 60.0, 20.0),
                                confidence: 0.99,
                            },
                            OcrWord {
                                text: "SwiftPin".into(),
                                bounds: RectF::new(80.0, 10.0, 90.0, 20.0),
                                confidence: 0.98,
                            },
                        ],
                        is_vertical: false,
                    },
                    OcrLine {
                        text: "World Today".into(),
                        bounds: RectF::new(10.0, 38.0, 160.0, 20.0),
                        words: vec![
                            OcrWord {
                                text: "World".into(),
                                bounds: RectF::new(10.0, 38.0, 65.0, 20.0),
                                confidence: 0.97,
                            },
                            OcrWord {
                                text: "Today".into(),
                                bounds: RectF::new(85.0, 38.0, 75.0, 20.0),
                                confidence: 0.96,
                            },
                        ],
                        is_vertical: false,
                    },
                ],
            },
            OcrBlock {
                bounds: RectF::new(10.0, 90.0, 140.0, 24.0),
                lines: vec![OcrLine {
                    text: "Second Block".into(),
                    bounds: RectF::new(10.0, 90.0, 140.0, 22.0),
                    words: vec![
                        OcrWord {
                            text: "Second".into(),
                            bounds: RectF::new(10.0, 90.0, 65.0, 22.0),
                            confidence: 0.99,
                        },
                        OcrWord {
                            text: "Block".into(),
                            bounds: RectF::new(82.0, 90.0, 60.0, 22.0),
                            confidence: 0.99,
                        },
                    ],
                    is_vertical: false,
                }],
            },
        ],
    }
}

fn encode_test_gif(colors: &[(u8, u8, u8)], delay_cs: u16) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut out, 8, 8, &[]).unwrap();
        encoder.set_repeat(gif::Repeat::Infinite).unwrap();
        for &(r, g, b) in colors {
            let mut pixels = Vec::with_capacity(8 * 8 * 4);
            for _ in 0..64 {
                pixels.extend_from_slice(&[r, g, b, 255]);
            }
            let mut frame = gif::Frame::from_rgba(8, 8, &mut pixels);
            frame.delay = delay_cs;
            encoder.write_frame(&frame).unwrap();
        }
    }
    out
}

fn encode_test_apng(colors: &[(u8, u8, u8)], delay_num: u16, delay_den: u16) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 6, 6);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_animated(colors.len() as u32, 0).unwrap();
        encoder.set_frame_delay(delay_num, delay_den).unwrap();
        let mut writer = encoder.write_header().unwrap();
        for &(r, g, b) in colors {
            let mut pixels = Vec::with_capacity(6 * 6 * 4);
            for _ in 0..36 {
                pixels.extend_from_slice(&[r, g, b, 255]);
            }
            writer.write_image_data(&pixels).unwrap();
        }
    }
    out
}

fn encode_test_webp_rgba(r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pixels = Vec::with_capacity(8 * 8 * 4);
    for _ in 0..64 {
        pixels.extend_from_slice(&[r, g, b, 255]);
    }
    let encoder = image_webp::WebPEncoder::new(&mut out);
    encoder
        .encode(&pixels, 8, 8, image_webp::ColorType::Rgba8)
        .unwrap();
    out
}

#[test]
fn all_seven_pin_types_creation_and_invariants() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    assert_eq!(mgr.runtime_mode(), PinRuntimeMode::Headless);
    assert_eq!(mgr.active_count(), 0);

    // 1. Image Pin + transforms + transparency mode + annotations toggle
    let img = BgraFrame::new_solid(120, 80, RgbaColor::rgba(200, 40, 20, 255));
    let mut scene = AnnotationScene::default();
    scene.items.push(AnnotationItem {
        id: 1,
        visible: true,
        kind: AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(10.0, 10.0, 30.0, 20.0),
            shape: GeometryShape::Rectangle { corner_radius: 0.0 },
            filled: true,
            stroke_width: 2.0,
            dash: LineDashStyle::Solid,
            color: RgbaColor::rgb(0, 255, 0),
            opacity: 1.0,
            rotation_deg: 0.0,
        }),
    });
    let img_id = mgr
        .create_image_pin(img, scene, PhysicalRect::new(50, 60, 120, 80))
        .unwrap();
    assert!(mgr.pin_state(img_id).unwrap().content.supports_annotation());
    assert!(mgr.pin_state(img_id).unwrap().content.persists_in_history());

    // Rotate CW (1), FlipH (3), Grayscale (5), Invert (6), Brightness +10% (7), Reset (0)
    mgr.handle_pin_key(img_id, PinKey::Digit1, KeyModifiers::default());
    assert_eq!(mgr.pin_state(img_id).unwrap().transform.rotation_steps, 1);
    assert_eq!(mgr.pin_state(img_id).unwrap().window_rect.width, 80);
    assert_eq!(mgr.pin_state(img_id).unwrap().window_rect.height, 120);
    mgr.handle_pin_key(img_id, PinKey::Digit3, KeyModifiers::default());
    mgr.handle_pin_key(img_id, PinKey::Digit5, KeyModifiers::default());
    mgr.handle_pin_key(img_id, PinKey::Digit6, KeyModifiers::default());
    mgr.handle_pin_key(img_id, PinKey::Digit7, KeyModifiers::default());
    assert!(mgr.pin_state(img_id).unwrap().transform.flip_h);
    assert!(mgr.pin_state(img_id).unwrap().transform.grayscale);
    assert!(mgr.pin_state(img_id).unwrap().transform.invert);
    assert_eq!(mgr.pin_state(img_id).unwrap().transform.brightness_percent, 10);
    mgr.handle_pin_key(img_id, PinKey::Digit0, KeyModifiers::default());
    assert!(mgr.pin_state(img_id).unwrap().transform.is_identity());

    assert!(mgr.set_transparency_mode(img_id, TransparencyHitMode::IgnoreMouse));
    assert!(mgr.apply_image_transform(img_id, ImageTransformOp::BrightnessDown));
    assert_eq!(mgr.pin_state(img_id).unwrap().transform.brightness_percent, -10);
    assert!(mgr.apply_image_transform(img_id, ImageTransformOp::Reset));
    assert_eq!(mgr.toggle_annotations_hidden(img_id), Some(true));
    let events = mgr.handle_pin_key(img_id, PinKey::Space, KeyModifiers::default());
    assert!(events.contains(&PinEvent::RequestAnnotationEditor(img_id)));

    // 2. Text Pin (rich HTML + `F` toggle strip HTML + `Ctrl+A` + `Ctrl+Shift+C` / `Ctrl+Alt+C`)
    assert_eq!(
        strip_html_to_plain("<b>Bold</b> &amp; <i>Italic</i>"),
        "Bold & Italic"
    );
    assert!(needs_long_text_confirmation(&"x".repeat(2049), mgr.settings()));
    assert!(!needs_long_text_confirmation("short", mgr.settings()));

    let txt_id = mgr
        .create_text_pin(
            "Hello SwiftPin".into(),
            Some("<b>Hello</b> <span style=\"color:#0485f7\">SwiftPin</span>".into()),
            PhysicalPoint::new(100, 100),
        )
        .unwrap();
    assert_eq!(mgr.toggle_text_ignore_html(txt_id), Some(true));
    assert_eq!(mgr.toggle_text_ignore_html(txt_id), Some(false));
    mgr.handle_pin_key(
        txt_id,
        PinKey::CharA,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    assert_eq!(mgr.selected_ocr_text(txt_id), "Hello SwiftPin");
    let copy_html_ev = mgr.handle_pin_key(
        txt_id,
        PinKey::CharC,
        KeyModifiers { ctrl: true, alt: true, shift: false },
    );
    assert!(matches!(copy_html_ev.first(), Some(PinEvent::CopyHtml { .. })));

    // 3. Color Pin
    let col_id = mgr
        .create_color_pin("#0485F7".into(), RgbaColor::BRAND_BLUE, PhysicalPoint::new(200, 100))
        .unwrap();
    let cinfo = mgr.color_pin_info(col_id).unwrap();
    assert_eq!(cinfo.hash_hex, "#0485F7");
    assert_eq!(cinfo.hex_upper, "0485F7");
    assert_eq!(cinfo.rgb_255, "rgb(4, 133, 247)");
    assert!(cinfo.hsv.starts_with("hsv("));
    assert!(cinfo.hsl.starts_with("hsl("));
    assert!(cinfo.cmyk.starts_with("cmyk("));
    assert_eq!(
        mgr.copy_color_pin_value(col_id, ColorCopyKind::HashHex).as_deref(),
        Some("#0485F7")
    );
    let col_surface = mgr.render_pin_surface(col_id).unwrap();
    assert!(col_surface.width > 100 && col_surface.height > 80);

    // 4. File Pin (verify 1/3 screen height cap + "...N items" overflow footer)
    mgr.set_screen_height_hint(600); // max card height = 200 px
    let paths: Vec<PathBuf> = (1..=25)
        .map(|i| PathBuf::from(format!(r"C:\Temp\report_{i:02}.pdf")))
        .collect();
    let file_id = mgr.create_file_pin(paths, PhysicalPoint::new(300, 100)).unwrap();
    let flayout = mgr.file_pin_layout(file_id).unwrap();
    assert!(flayout.card_height <= 200);
    assert_eq!(flayout.total_count, 25);
    assert!(flayout.overflow_count > 0);
    assert!(flayout.overflow_label.as_deref().unwrap().contains("共 25 项"));
    let copied_path = mgr
        .trigger_file_pin_action(file_id, FilePinAction::CopySinglePath(0))
        .unwrap();
    assert!(copied_path.ends_with("report_01.pdf"));

    // 5. Dynamic Pin (real GIF file decode + timer playback + speed + frame stepping)
    let gif_bytes = encode_test_gif(&[(255, 0, 0), (0, 255, 0), (0, 0, 255)], 5); // 50ms per frame
    let gif_path = std::env::temp_dir().join(format!(
        "swiftpin_test_{}.gif",
        std::process::id()
    ));
    std::fs::write(&gif_path, &gif_bytes).unwrap();
    let dyn_id = mgr
        .create_dynamic_pin(
            gif_path.clone(),
            DynamicImageFormat::Gif,
            PhysicalPoint::new(400, 100),
        )
        .unwrap();
    let _ = std::fs::remove_file(&gif_path);

    assert_eq!(mgr.dynamic_frame_counter(dyn_id).as_deref(), Some("1/3"));
    // Advance 60ms -> transitions frame 0 (red) -> frame 1 (green)
    let changed = mgr.tick_dynamic_pins(60);
    assert_eq!(changed, vec![dyn_id]);
    assert_eq!(mgr.dynamic_frame_counter(dyn_id).as_deref(), Some("2/3"));
    let surf = mgr.render_pin_surface(dyn_id).unwrap();
    // Center pixel should be green!
    let px = surf.pixel_at(4, 4).unwrap();
    assert!(px.g > 200 && px.r < 30 && px.b < 30, "expected green frame, got {px:?}");

    // ArrowRight pauses and steps to frame 2 (3/3); ArrowLeft steps back to frame 1 (2/3)
    mgr.handle_pin_key(dyn_id, PinKey::ArrowRight, KeyModifiers::default());
    assert_eq!(mgr.dynamic_frame_counter(dyn_id).as_deref(), Some("3/3"));
    assert!(matches!(
        mgr.pin_state(dyn_id).unwrap().content,
        PinContent::Dynamic { playing: false, .. }
    ));
    mgr.handle_pin_key(dyn_id, PinKey::ArrowLeft, KeyModifiers::default());
    assert_eq!(mgr.dynamic_frame_counter(dyn_id).as_deref(), Some("2/3"));
    // Space toggles play back on; Up/Down adjust speed x1.5 / /1.5; R resets to 1.0x
    mgr.handle_pin_key(dyn_id, PinKey::Space, KeyModifiers::default());
    mgr.handle_pin_key(dyn_id, PinKey::ArrowUp, KeyModifiers::default());
    if let PinContent::Dynamic { speed, playing, .. } = mgr.pin_state(dyn_id).unwrap().content {
        assert!(playing);
        assert!((speed - 1.5).abs() < 1e-3);
    }
    mgr.handle_pin_key(dyn_id, PinKey::CharR, KeyModifiers::default());
    if let PinContent::Dynamic { speed, .. } = mgr.pin_state(dyn_id).unwrap().content {
        assert!((speed - 1.0).abs() < 1e-3);
    }

    // Also verify real APNG & WebP decoding!
    let apng_bytes = encode_test_apng(&[(255, 20, 20), (20, 20, 255)], 1, 20);
    let apng_anim = decode_dynamic_bytes(&apng_bytes, DynamicImageFormat::Apng).unwrap();
    assert_eq!(apng_anim.frame_count(), 2);
    assert_eq!(apng_anim.frames[0].delay_ms, 50);
    assert_eq!(
        apng_anim.frames[1].frame.pixel_at(2, 2),
        Some(RgbaColor::rgb(20, 20, 255))
    );
    let webp_bytes = encode_test_webp_rgba(10, 180, 90);
    let webp_anim = decode_dynamic_bytes(&webp_bytes, DynamicImageFormat::AnimatedWebp).unwrap();
    assert_eq!(webp_anim.frame_count(), 1);
    assert_eq!(
        webp_anim.frames[0].frame.pixel_at(3, 3),
        Some(RgbaColor::rgb(10, 180, 90))
    );

    // 6. Live Window Pin + `P` freeze-to-image-pin conversion
    let live_id = mgr
        .create_live_window_pin(
            0x12345,
            PhysicalRect::new(0, 0, 320, 200),
            PhysicalRect::new(500, 100, 320, 200),
        )
        .unwrap();
    assert!(!mgr.pin_state(live_id).unwrap().content.persists_in_history());
    assert!(!mgr.pin_state(live_id).unwrap().content.supports_magnifier());
    let freeze_events = mgr.handle_pin_key(live_id, PinKey::CharP, KeyModifiers::default());
    let frozen_id = freeze_events
        .iter()
        .find_map(|ev| match ev {
            PinEvent::FrozenLiveWindowToImage { new_image_id, .. } => Some(*new_image_id),
            _ => None,
        })
        .expect("pressing P should convert live window pin into image pin");
    assert!(mgr.pin_state(live_id).is_none());
    assert!(matches!(
        mgr.pin_state(frozen_id).unwrap().content,
        PinContent::Image { .. }
    ));

    // 7. Formula Pin (LaTeX parser, path rejection, layout, MathML, SVG, HiDPI render)
    assert!(is_probable_latex(r"$$\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}$$"));
    assert!(!is_probable_latex(r"C:\Users\Alice\Documents\math.txt"));
    let latex = r"\sum_{i=1}^{n} \frac{1}{i^2} = \frac{\pi^2}{6} + \sqrt[3]{x^2}";
    let formula_id = mgr
        .create_formula_pin(latex.into(), PhysicalPoint::new(600, 100))
        .unwrap();
    let layout = layout_formula(latex, 24.0);
    assert!(layout.width > 80.0 && layout.height > 40.0);
    let mathml = mgr.formula_pin_mathml(formula_id).unwrap();
    assert!(mathml.contains("<munderover>"));
    assert!(mathml.contains("<mfrac>"));
    assert!(mathml.contains("<mroot>"));
    assert!(mathml.contains('π'));
    let svg = mgr.export_formula_pin_svg(formula_id).unwrap();
    assert!(svg.starts_with("<svg ") && svg.contains("<line ") && svg.contains("<polyline "));
    let fsurf = mgr.render_pin_surface(formula_id).unwrap();
    assert!(fsurf.width > 64 && fsurf.height > 36);

    assert_eq!(mgr.active_count(), 7);
}

#[test]
fn pin_groups_cycle_hide_restore_move_delete_and_stats() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let g_default = mgr.active_group_id();
    let g_work = mgr.create_group("Work".into(), RgbaColor::rgb(34, 197, 94));
    let g_ref = mgr.create_group("Design Ref".into(), RgbaColor::rgb(168, 85, 247));

    // Default group cannot be deleted
    assert!(!mgr.delete_group(g_default, None));

    let p1 = mgr
        .create_color_pin("#111111".into(), RgbaColor::rgb(17, 17, 17), PhysicalPoint::new(10, 10))
        .unwrap();
    let p2 = mgr
        .create_color_pin("#222222".into(), RgbaColor::rgb(34, 34, 34), PhysicalPoint::new(50, 10))
        .unwrap();
    mgr.hide_pin(p2); // Manually hidden inside Default group

    // Cycle to Work group -> p1 auto-hides
    assert_eq!(mgr.cycle_group(), g_work);
    assert!(mgr.pin_state(p1).unwrap().hidden);
    assert!(mgr.pin_state(p2).unwrap().hidden);

    let p3 = mgr
        .create_color_pin("#333333".into(), RgbaColor::rgb(51, 51, 51), PhysicalPoint::new(90, 10))
        .unwrap();
    let p4 = mgr
        .create_color_pin("#444444".into(), RgbaColor::rgb(68, 68, 68), PhysicalPoint::new(130, 10))
        .unwrap();
    assert!(mgr.close_pin(p4)); // enters Work group history

    let stats_work = mgr.group_stats(g_work).unwrap();
    assert_eq!(stats_work.unclosed_count, 1);
    assert_eq!(stats_work.history_count, 1);
    assert_eq!(stats_work.total_count, 2);

    // Cycle to Design Ref -> p3 hides; cycle back to Default -> p1 restores, p2 stays manually hidden!
    assert_eq!(mgr.cycle_group(), g_ref);
    assert!(mgr.pin_state(p3).unwrap().hidden);
    assert_eq!(mgr.cycle_group(), g_default);
    assert!(!mgr.pin_state(p1).unwrap().hidden);
    assert!(mgr.pin_state(p2).unwrap().hidden);

    // Move p1 to Design Ref -> hides since active group is Default
    mgr.move_pins_to_group(&[p1], g_ref);
    assert_eq!(mgr.pin_state(p1).unwrap().group_id, g_ref);
    assert!(mgr.pin_state(p1).unwrap().hidden);

    // Delete Work group migrating both active pins (p3) and history (p4) to Default
    assert!(mgr.delete_group(g_work, Some(g_default)));
    assert_eq!(mgr.pin_state(p3).unwrap().group_id, g_default);
    assert!(!mgr.pin_state(p3).unwrap().hidden);
    assert_eq!(mgr.history_for_group(g_default).len(), 1);
    assert_eq!(mgr.restore_last_closed(), Some(p4));
}

#[test]
fn repeated_clipboard_paste_respects_policy_and_restores_only_the_matching_pin() {
    use core_types::config::DuplicatePinPolicy;
    let mut settings = PinSettings::default();
    let mut mgr = PinManager::new_headless(settings.clone());
    let pos = PhysicalPoint::new(50, 80);
    let wanted = mgr.create_text_pin("first".into(), None, pos).unwrap();
    let other = mgr.create_text_pin("other".into(), None, pos).unwrap();
    mgr.hide_pin(wanted);
    settings.duplicate_policy = DuplicatePinPolicy::None;
    mgr.update_settings(settings.clone());
    assert!(mgr.reuse_clipboard_pin(wanted));
    assert!(mgr.pin_state(wanted).unwrap().hidden);
    settings.duplicate_policy = DuplicatePinPolicy::ShakeExisting;
    mgr.update_settings(settings.clone());
    assert!(mgr.reuse_clipboard_pin(wanted));
    assert!(!mgr.pin_state(wanted).unwrap().hidden);
    settings.duplicate_policy = DuplicatePinPolicy::CreateDuplicate;
    mgr.update_settings(settings.clone());
    assert!(!mgr.reuse_clipboard_pin(wanted));
    mgr.close_pin(wanted);
    mgr.close_pin(other);
    settings.duplicate_policy = DuplicatePinPolicy::RestoreFromHistory;
    mgr.update_settings(settings);
    assert!(mgr.reuse_clipboard_pin(wanted));
    assert!(mgr.pin_state(wanted).is_some());
    assert!(mgr.pin_state(other).is_none());
    assert_eq!(mgr.restore_last_closed(), Some(other));
}

#[test]
fn pin_history_restore_order_and_hide_close_destroy_semantics() {
    // Test 1: Restore by closed time (LIFO close order)
    let mut settings = PinSettings::default();
    settings.restore_order = PinRestoreOrder::ByClosedTime;
    settings.history_limit_per_group = 10;
    let mut mgr = PinManager::new_headless(settings);

    let p1 = mgr
        .create_color_pin("red".into(), RgbaColor::rgb(255, 0, 0), PhysicalPoint::new(0, 0))
        .unwrap();
    let p2 = mgr
        .create_color_pin("green".into(), RgbaColor::rgb(0, 255, 0), PhysicalPoint::new(10, 0))
        .unwrap();
    let p3 = mgr
        .create_color_pin("blue".into(), RgbaColor::rgb(0, 0, 255), PhysicalPoint::new(20, 0))
        .unwrap();

    // Hide does NOT reduce active_count or add to history
    assert!(mgr.hide_pin(p1));
    assert_eq!(mgr.active_count(), 3);
    assert!(mgr.history_for_group(1).is_empty());

    // Destroy removes permanently without adding to history
    assert!(mgr.destroy_pin(p3));
    assert_eq!(mgr.active_count(), 2);
    assert!(mgr.history_for_group(1).is_empty());

    // Close p2 then p1 -> ByClosedTime restores p1 first, then p2
    assert!(mgr.close_pin(p2));
    assert!(mgr.close_pin(p1));
    assert_eq!(mgr.active_count(), 0);
    assert_eq!(mgr.restore_last_closed(), Some(p1));
    assert_eq!(mgr.restore_last_closed(), Some(p2));
    assert_eq!(mgr.restore_last_closed(), None);

    // Test 2: Restore by created time (newest-created pin restores first even if closed earlier!)
    let mut s2 = mgr.settings().clone();
    s2.restore_order = PinRestoreOrder::ByCreatedTime;
    mgr.update_settings(s2);
    // p2 was created AFTER p1; close p2 first, then close p1
    assert!(mgr.close_pin(p2));
    assert!(mgr.close_pin(p1));
    assert_eq!(mgr.restore_last_closed(), Some(p2));
    assert_eq!(mgr.restore_last_closed(), Some(p1));

    // Test 3: Lock restrictions block keyboard/mouse close and move
    assert_eq!(mgr.toggle_lock(p1), Some(true));
    assert!(!mgr.close_pin_with_trigger(p1, PinCloseTrigger::Keyboard));
    assert!(!mgr.close_pin_with_trigger(p1, PinCloseTrigger::Mouse));
    let before = mgr.pin_state(p1).unwrap().window_rect;
    mgr.handle_pin_key(p1, PinKey::ArrowRight, KeyModifiers::default());
    assert_eq!(mgr.pin_state(p1).unwrap().window_rect, before);

    // Test 4: History limit = 0 disables recording
    let mut s3 = mgr.settings().clone();
    s3.history_limit_per_group = 0;
    mgr.update_settings(s3);
    assert!(mgr.close_pin(p1));
    assert_eq!(mgr.restore_last_closed(), None);
}

#[test]
fn click_through_opacity_and_mini_control_strip() {
    let mut settings = PinSettings::default();
    settings.default_opacity_percent = 90;
    settings.click_through_opacity_percent = 50;
    settings.show_click_through_toolbar = true;
    let mut mgr = PinManager::new_headless(settings);

    let id = mgr
        .create_color_pin("#0485F7".into(), RgbaColor::BRAND_BLUE, PhysicalPoint::new(200, 200))
        .unwrap();
    assert!((mgr.pin_state(id).unwrap().opacity - 0.9).abs() < 1e-4);

    // Enter click-through: opacity drops 0.9 -> 0.5
    mgr.toggle_click_through(id);
    assert!(mgr.pin_state(id).unwrap().click_through);
    assert!((mgr.pin_state(id).unwrap().opacity - 0.5).abs() < 1e-4);

    // Hover pin -> mini control strip appears
    assert!(mgr.update_click_through_hover(id, PhysicalPoint::new(220, 220)));
    let strip = mgr.click_through_strip(id).unwrap().clone();
    assert!(strip.visible);

    // Click `+` button on strip -> increases opacity to 0.6
    let plus_pt = PhysicalPoint::new(strip.bounds.x + 96, strip.bounds.y + 15);
    assert_eq!(
        mgr.handle_click_through_strip_click(id, plus_pt),
        Some(ClickThroughStripAction::IncreaseOpacity)
    );
    assert!((mgr.pin_state(id).unwrap().opacity - 0.6).abs() < 1e-4);

    // Click `Exit` button on strip -> exits click-through and restores pre-click-through opacity (0.9)
    let exit_pt = PhysicalPoint::new(strip.bounds.x + 140, strip.bounds.y + 15);
    assert_eq!(
        mgr.handle_click_through_strip_click(id, exit_pt),
        Some(ClickThroughStripAction::ExitClickThrough)
    );
    assert!(!mgr.pin_state(id).unwrap().click_through);
    assert!((mgr.pin_state(id).unwrap().opacity - 0.9).abs() < 1e-4);
    assert!(mgr.click_through_strip(id).is_none());

    // If user opacity was already 0.3 (< 0.5), entering click-through preserves 0.3!
    mgr.set_pin_opacity(id, 0.3);
    mgr.toggle_click_through(id);
    assert!((mgr.pin_state(id).unwrap().opacity - 0.3).abs() < 1e-4);
    mgr.toggle_click_through(id);
    assert!((mgr.pin_state(id).unwrap().opacity - 0.3).abs() < 1e-4);
}

#[test]
fn thumbnail_roi_pan_scroll_zoom_and_permanent_crop() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    // Create a 200x100 image where left half is red and right half is blue
    let mut bytes = vec![0u8; 200 * 100 * 4];
    for y in 0..100usize {
        for x in 0..200usize {
            let idx = (y * 200 + x) * 4;
            if x < 100 {
                bytes[idx..idx + 4].copy_from_slice(&[0, 0, 220, 255]); // Red BGRA
            } else {
                bytes[idx..idx + 4].copy_from_slice(&[220, 0, 0, 255]); // Blue BGRA
            }
        }
    }
    let frame = BgraFrame::from_vec(200, 100, 800, bytes).unwrap();
    let mut scene = AnnotationScene::default();
    scene.items.push(AnnotationItem {
        id: 1,
        visible: true,
        kind: AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(110.0, 20.0, 30.0, 20.0),
            shape: GeometryShape::Rectangle { corner_radius: 0.0 },
            filled: false,
            stroke_width: 2.0,
            dash: LineDashStyle::Solid,
            color: RgbaColor::WHITE,
            opacity: 1.0,
            rotation_deg: 0.0,
        }),
    });

    let id = mgr
        .create_image_pin(frame, scene, PhysicalRect::new(50, 50, 200, 100))
        .unwrap();
    mgr.add_text_markup(
        id,
        TextMarkup {
            id: 1,
            style: TextMarkupStyle::Highlight,
            color: RgbaColor::rgba(255, 235, 59, 160),
            word_rects: vec![RectF::new(120.0, 30.0, 40.0, 16.0)],
            text: "blue".into(),
        },
    );

    // Enter thumbnail mode with ROI on right half (blue region: x=100..180, y=10..70)
    assert!(mgr.set_pin_roi(id, RectF::new(100.0, 10.0, 80.0, 60.0)));
    assert!(mgr.pin_state(id).unwrap().thumbnail.active);
    assert_eq!(mgr.pin_state(id).unwrap().window_rect.width, 80);

    // Pan & scroll clamp nicely inside image bounds
    assert!(mgr.pan_pin_thumbnail(id, 10.0, 5.0));
    assert!(mgr.scroll_pin_thumbnail(id, 10.0));
    let thumb = mgr.pin_state(id).unwrap().thumbnail.clone();
    assert!((thumb.scroll_offset.x - 10.0).abs() < 1e-4);
    assert!((thumb.scroll_offset.y - 15.0).abs() < 1e-4);

    // Wheel zoom in ContentOnlyFixedWindow keeps window dimensions fixed while shrinking ROI
    let mut s = mgr.settings().clone();
    s.thumbnail_scale_mode = ThumbnailScaleMode::ContentOnlyFixedWindow;
    mgr.update_settings(s);
    // Re-enter to pick up scale mode and verify independent thumbnail scale memory
    mgr.set_pin_thumbnail_mode(id, false);
    assert_eq!(mgr.pin_state(id).unwrap().window_rect.width, 200);
    mgr.set_pin_roi(id, RectF::new(100.0, 10.0, 80.0, 60.0));
    let fixed_w = mgr.pin_state(id).unwrap().window_rect.width;
    mgr.handle_pin_wheel(id, 120, PhysicalPoint::new(90, 80), KeyModifiers::default());
    assert_eq!(mgr.pin_state(id).unwrap().window_rect.width, fixed_w);

    // Reset exact ROI and perform Permanent Crop -> image crops to 80x60 blue pixels and shifts annotation/markup!
    mgr.set_pin_roi(id, RectF::new(100.0, 10.0, 80.0, 60.0));
    assert!(mgr.crop_pin_permanently(id).unwrap());
    let st = mgr.pin_state(id).unwrap();
    assert!(!st.thumbnail.active);
    assert_eq!(st.window_rect.width, 80);
    assert_eq!(st.window_rect.height, 60);
    if let PinContent::Image {
        width,
        height,
        scene,
        ocr_markups,
        ..
    } = &st.content
    {
        assert_eq!((*width, *height), (80, 60));
        // Annotation shifted from (110, 20) by (-100, -10) -> (10, 10)
        assert_eq!(scene.items.len(), 1);
        assert!((scene.items[0].bounding_box().x - 10.0).abs() < 1e-3);
        // Markup shifted from (120, 30) -> (20, 20)
        assert_eq!(ocr_markups.len(), 1);
        assert!((ocr_markups[0].word_rects[0].x - 20.0).abs() < 1e-3);
    } else {
        panic!("expected image pin");
    }
}

#[test]
fn zoom_anchors_negative_coords_and_desktop_clamping() {
    // Negative virtual monitor coordinates matching multi-monitor topology (-1920, -1080)
    let r = PhysicalRect::new(-1600, -900, 200, 100);
    let cursor = PhysicalPoint::new(-1500, -850); // exact center of rect
    let zoomed = compute_zoomed_rect(r, 200, 100, 2.0, ZoomAnchor::Cursor, cursor);
    assert_eq!(zoomed, PhysicalRect::new(-1700, -950, 400, 200));

    let tl = compute_zoomed_rect(r, 200, 100, 1.5, ZoomAnchor::TopLeft, cursor);
    assert_eq!((tl.x, tl.y, tl.width, tl.height), (-1600, -900, 300, 150));

    let disabled = compute_zoomed_rect(r, 200, 100, 2.0, ZoomAnchor::Disabled, cursor);
    assert_eq!(disabled, r);

    // Wheel zoom, Alt+Wheel fine zoom, Ctrl+Wheel opacity, middle-click 100% toggle
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(200, 100, RgbaColor::BRAND_BLUE),
            AnnotationScene::default(),
            r,
        )
        .unwrap();
    mgr.handle_pin_wheel(
        id,
        120,
        cursor,
        KeyModifiers { alt: true, ..Default::default() },
    );
    assert!((mgr.pin_state(id).unwrap().scale - 1.01).abs() < 1e-3);
    mgr.handle_pin_wheel(
        id,
        -120,
        cursor,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    assert!((mgr.pin_state(id).unwrap().opacity - 0.95).abs() < 1e-3);

    // Middle-click resets to 100% scale + 100% opacity, second middle-click restores!
    mgr.handle_pin_middle_click(id, cursor);
    assert!((mgr.pin_state(id).unwrap().scale - 1.0).abs() < 1e-4);
    assert!((mgr.pin_state(id).unwrap().opacity - 1.0).abs() < 1e-4);
    mgr.handle_pin_middle_click(id, cursor);
    assert!((mgr.pin_state(id).unwrap().scale - 1.01).abs() < 1e-3);
    assert!((mgr.pin_state(id).unwrap().opacity - 0.95).abs() < 1e-3);

    // Display layout clamping preserves valid negative-monitor pin while rescuing offscreen pin
    let off_id = mgr
        .create_color_pin("#FF0000".into(), RgbaColor::rgb(255, 0, 0), PhysicalPoint::new(9000, 9000))
        .unwrap();
    let desktop = VirtualDesktop::from_monitors(vec![
        MonitorInfo {
            id: 1,
            device_name: r"\\.\DISPLAY1".into(),
            adapter_index: 0,
            output_index: 0,
            bounds: PhysicalRect::new(0, 0, 1920, 1080),
            work_area: PhysicalRect::new(0, 0, 1920, 1040),
            dpi_x: 96,
            dpi_y: 96,
            is_primary: true,
            is_hdr: false,
            refresh_hz: 60,
        },
        MonitorInfo {
            id: 2,
            device_name: r"\\.\DISPLAY3".into(),
            adapter_index: 0,
            output_index: 1,
            bounds: PhysicalRect::new(-1920, -1080, 1920, 1080),
            work_area: PhysicalRect::new(-1920, -1080, 1920, 1080),
            dpi_x: 96,
            dpi_y: 96,
            is_primary: false,
            is_hdr: false,
            refresh_hz: 60,
        },
    ]);
    let neg_rect_before = mgr.pin_state(id).unwrap().window_rect;
    mgr.ensure_pins_visible_on_desktop(&desktop);
    assert_eq!(mgr.pin_state(id).unwrap().window_rect, neg_rect_before);
    assert!(mgr.pin_state(off_id).unwrap().window_rect.x < 1920);
}

#[test]
fn multi_select_auto_align_hide_toggles_and_shake_to_hide() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let a = mgr
        .create_image_pin(
            BgraFrame::new_solid(100, 80, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(-500, 100, 100, 80),
        )
        .unwrap();
    let b = mgr
        .create_image_pin(
            BgraFrame::new_solid(120, 60, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(400, 500, 120, 60),
        )
        .unwrap();
    let c = mgr
        .create_image_pin(
            BgraFrame::new_solid(90, 70, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(700, 300, 90, 70),
        )
        .unwrap();

    // Ctrl+Click multi-select includes prior focused pin `c`
    mgr.ctrl_click_select(b);
    assert_eq!(mgr.selected_pins(), &[c, b]);
    mgr.ctrl_click_select(a);
    assert_eq!(mgr.selected_pins(), &[c, b, a]);

    // Auto-align relative to anchor `a` with gap = 12
    mgr.auto_align_selected(a, &[a, b, c], 12);
    assert_eq!(mgr.pin_state(a).unwrap().window_rect, PhysicalRect::new(-500, 100, 100, 80));
    assert_eq!(mgr.pin_state(b).unwrap().window_rect, PhysicalRect::new(-388, 100, 120, 60));
    assert_eq!(mgr.pin_state(c).unwrap().window_rect, PhysicalRect::new(-256, 100, 90, 70));

    // Also test ColumnDown alignment
    mgr.auto_align_with_mode(a, &[a, b], 10, PinAlignMode::ColumnDown);
    assert_eq!(mgr.pin_state(b).unwrap().window_rect, PhysicalRect::new(-500, 190, 120, 60));

    // Toggle hide all -> hides all; second call restores all
    assert!(mgr.toggle_hide_all());
    assert!(mgr.pin_state(a).unwrap().hidden && mgr.pin_state(b).unwrap().hidden);
    assert!(!mgr.toggle_hide_all());
    assert!(!mgr.pin_state(a).unwrap().hidden && !mgr.pin_state(b).unwrap().hidden);

    // Toggle hide except `a` -> hides `b` and `c`, keeps `a` visible
    mgr.toggle_hide_except(&[a]);
    assert!(!mgr.pin_state(a).unwrap().hidden);
    assert!(mgr.pin_state(b).unwrap().hidden && mgr.pin_state(c).unwrap().hidden);
    mgr.toggle_hide_except(&[a]);
    assert!(!mgr.pin_state(b).unwrap().hidden && !mgr.pin_state(c).unwrap().hidden);

    // Shake-to-hide: quick back-and-forth dragging of `a` hides `b` and `c`
    let samples = [
        (0, 100, 1000u64),
        (50, 100, 1040),
        (0, 100, 1080),
        (55, 100, 1120),
        (0, 100, 1160),
        (50, 100, 1200),
    ];
    let mut triggered = None;
    for (x, y, t) in samples {
        if let Some(res) = mgr.on_pin_drag_sample(a, PhysicalPoint::new(x, y), t) {
            triggered = Some(res);
            break;
        }
    }
    assert_eq!(triggered, Some(true));
    assert!(!mgr.pin_state(a).unwrap().hidden);
    assert!(mgr.pin_state(b).unwrap().hidden && mgr.pin_state(c).unwrap().hidden);

    // Second shake after cooldown restores `b` and `c`!
    let samples2 = [
        (0, 100, 2000u64),
        (50, 100, 2040),
        (0, 100, 2080),
        (55, 100, 2120),
        (0, 100, 2160),
        (50, 100, 2200),
    ];
    let mut restored = None;
    for (x, y, t) in samples2 {
        if let Some(res) = mgr.on_pin_drag_sample(a, PhysicalPoint::new(x, y), t) {
            restored = Some(res);
            break;
        }
    }
    assert_eq!(restored, Some(false));
    assert!(!mgr.pin_state(b).unwrap().hidden && !mgr.pin_state(c).unwrap().hidden);
}

#[test]
fn inline_ocr_selection_and_pro_5_color_text_markups() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(300, 160, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(0, 0, 300, 160),
        )
        .unwrap();
    mgr.attach_ocr_result(id, sample_ocr_result());

    // Alt+Drag bypasses text selection to move pin!
    assert_eq!(
        mgr.ocr_pointer_down(id, PointF::new(20.0, 18.0), true),
        PointerOcrOutcome::BypassToMovePin
    );

    // Drag across "Hello" -> "World" (multi-line reading-order selection)
    assert_eq!(
        mgr.ocr_pointer_down(id, PointF::new(20.0, 18.0), false),
        PointerOcrOutcome::StartedSelection
    );
    assert!(mgr.ocr_pointer_move(id, PointF::new(30.0, 45.0)));
    let menu = mgr
        .ocr_pointer_up(id, PointF::new(30.0, 45.0))
        .expect("[PRO] TextMarkupQuickMenu should appear after selection");
    assert_eq!(mgr.selected_ocr_text(id), "Hello SwiftPin\nWorld");

    // Verify Quick-Menu exposes Copy + Translate + 4 styles + 5 palette colors (11 buttons)
    assert_eq!(menu.buttons.len(), 11);
    let copy_btn = menu.buttons[0].bounds.center();
    assert_eq!(menu.hit_test(copy_btn), Some(MarkupMenuAction::CopySelectedText));
    let translate_btn = menu.buttons[1].bounds.center();
    assert_eq!(
        menu.hit_test(translate_btn),
        Some(MarkupMenuAction::TranslateSelectedText)
    );

    // Apply all 4 `[PRO/PAID]` styles with distinct colors from the 5-color palette
    let m1 = mgr
        .apply_markup_to_selection(id, TextMarkupStyle::Highlight, 0)
        .unwrap();
    let m2 = mgr
        .apply_markup_to_selection(id, TextMarkupStyle::WavyUnderline, 1)
        .unwrap();
    let m3 = mgr
        .apply_markup_to_selection(id, TextMarkupStyle::Underline, 2)
        .unwrap();
    let m4 = mgr
        .apply_markup_to_selection(id, TextMarkupStyle::Strikethrough, 3)
        .unwrap();
    assert_ne!(m1, m2);
    assert_ne!(m2, m3);
    assert_ne!(m3, m4);
    assert_eq!(mgr.hit_test_pin_markup(id, PointF::new(25.0, 18.0)), Some(m4));

    // Verify actual rendered BGRA pixels were modified inside the highlighted word box!
    let rendered = mgr.render_pin_surface(id).unwrap();
    let sample_px = rendered.pixel_at(25, 18).unwrap();
    assert_ne!(
        sample_px,
        RgbaColor::WHITE,
        "rendered Image Pin must visibly composite PRO text markups"
    );

    // Double-click SingleLine vs Paragraph scope
    let mut s = mgr.settings().clone();
    s.ocr_double_click_scope = OcrDoubleClickScope::SingleLine;
    mgr.update_settings(s);
    assert!(mgr.ocr_double_click(id, PointF::new(20.0, 18.0)));
    assert_eq!(mgr.selected_ocr_text(id), "Hello SwiftPin");

    let mut s2 = mgr.settings().clone();
    s2.ocr_double_click_scope = OcrDoubleClickScope::Paragraph;
    mgr.update_settings(s2);
    assert!(mgr.ocr_double_click(id, PointF::new(20.0, 18.0)));
    assert_eq!(mgr.selected_ocr_text(id), "Hello SwiftPin\nWorld Today");

    // Ctrl+A selects all blocks; `E` disables selection and clears
    mgr.handle_pin_key(
        id,
        PinKey::CharA,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    assert_eq!(
        mgr.selected_ocr_text(id),
        "Hello SwiftPin\nWorld Today\nSecond Block"
    );
    mgr.handle_pin_key(id, PinKey::CharE, KeyModifiers::default());
    assert!(mgr.selected_ocr_text(id).is_empty());
}

#[test]
fn session_json_export_and_restore_roundtrip() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let g_work = mgr.create_group("Work".into(), RgbaColor::rgb(16, 185, 129));

    // Active Image Pin with red pixel, OCR result & PRO markup in Default group
    let img_id = mgr
        .create_image_pin(
            BgraFrame::new_solid(120, 80, RgbaColor::rgb(210, 45, 30)),
            AnnotationScene::default(),
            PhysicalRect::new(10, 20, 120, 80),
        )
        .unwrap();
    mgr.attach_ocr_result(id_or(img_id), sample_ocr_result());
    mgr.add_text_markup(
        img_id,
        TextMarkup {
            id: 0,
            style: TextMarkupStyle::WavyUnderline,
            color: RgbaColor::rgb(255, 140, 0),
            word_rects: vec![RectF::new(4.0, 4.0, 20.0, 12.0)],
            text: "test".into(),
        },
    );
    mgr.set_pin_title(img_id, Some("Spec Shot".into()));

    // Closed Color Pin in Default history
    let closed_col = mgr
        .create_color_pin("#ABCDEF".into(), RgbaColor::rgb(0xAB, 0xCD, 0xEF), PhysicalPoint::new(80, 20))
        .unwrap();
    assert!(mgr.close_pin(closed_col));

    // Active Formula Pin in Work group + non-persisted LiveWindow Pin
    mgr.switch_to_group(g_work);
    let formula_id = mgr
        .create_formula_pin(r"\frac{a}{b}".into(), PhysicalPoint::new(150, 40))
        .unwrap();
    let _live_id = mgr
        .create_live_window_pin(
            0x9999,
            PhysicalRect::new(0, 0, 100, 100),
            PhysicalRect::new(300, 40, 100, 100),
        )
        .unwrap();

    let json = mgr.export_session_json().unwrap();
    assert!(!json.contains("LiveWindow"));

    // Restore into a fresh PinManager
    let mut restored_mgr = PinManager::new_headless(PinSettings::default());
    let restored_count = restored_mgr.restore_session_json(&json).unwrap();
    assert_eq!(restored_count, 2); // Image + Formula (LiveWindow excluded)
    assert_eq!(restored_mgr.active_group_id(), g_work);
    assert_eq!(restored_mgr.groups().len(), 2);
    assert!(!restored_mgr.pin_state(formula_id).unwrap().hidden);
    assert!(restored_mgr.pin_state(img_id).unwrap().hidden); // belongs to inactive group Default

    // Switch back to Default -> Image Pin restored with exact pixels, title, and PRO markup!
    restored_mgr.switch_to_group(1);
    let img_state = restored_mgr.pin_state(img_id).unwrap();
    assert!(!img_state.hidden);
    assert_eq!(img_state.title.as_deref(), Some("Spec Shot"));
    if let PinContent::Image { ocr_markups, .. } = &img_state.content {
        assert_eq!(ocr_markups.len(), 1);
        assert_eq!(ocr_markups[0].style, TextMarkupStyle::WavyUnderline);
    } else {
        panic!("expected image pin");
    }
    let surf = restored_mgr.render_pin_surface(img_id).unwrap();
    // Interior red pixel clear of border (2px), top-left markup, and bottom title pill (22px)
    let interior_px = surf.pixel_at(70, 30).unwrap();
    assert_eq!((interior_px.r, interior_px.g, interior_px.b), (210, 45, 30));
    // Bottom-center area should be darkened by the F2 title pill overlay
    let title_bg_px = surf.pixel_at(60, 68).unwrap();
    assert_ne!((title_bg_px.r, title_bg_px.g, title_bg_px.b), (210, 45, 30));

    // Per-group history also round-tripped cleanly!
    assert_eq!(restored_mgr.restore_last_closed(), Some(closed_col));
}

fn id_or(id: u64) -> u64 {
    id
}

#[cfg(target_os = "windows")]
#[test]
fn native_win32_lazy_hwnd_lifecycle_and_styles() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT,
    };

    // Zero overhead on construction: no HWNDs exist yet.
    let mut mgr = PinManager::new(PinSettings::default());
    assert_eq!(mgr.runtime_mode(), PinRuntimeMode::NativeWin32);
    assert_eq!(mgr.active_count(), 0);

    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(64, 48, RgbaColor::BRAND_BLUE),
            AnnotationScene::default(),
            PhysicalRect::new(40, 40, 64, 48),
        )
        .unwrap();

    let raw_hwnd = mgr.pin_hwnd(id).expect("native Win32 HWND must be created lazily");
    let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
    assert!(unsafe { IsWindow(Some(hwnd)).as_bool() });

    let ex = mgr.pin_ex_style(id).unwrap();
    assert_ne!(ex & WS_EX_TOPMOST.0, 0, "pin must start topmost");
    assert_ne!(ex & WS_EX_LAYERED.0, 0, "pin must be layered");
    assert_ne!(ex & WS_EX_TOOLWINDOW.0, 0, "topmost pin uses toolwindow style");
    assert_eq!(ex & WS_EX_TRANSPARENT.0, 0);

    // Unpin from topmost (`T`) -> switches to WS_EX_APPWINDOW so taskbar button appears!
    assert_eq!(mgr.toggle_topmost(id), Some(false));
    let ex_unpinned = mgr.pin_ex_style(id).unwrap();
    assert_eq!(ex_unpinned & WS_EX_TOPMOST.0, 0);
    assert_ne!(ex_unpinned & WS_EX_APPWINDOW.0, 0);

    // Toggle Click-Through ON -> sets WS_EX_TRANSPARENT + lowers opacity to 50%
    mgr.toggle_click_through(id);
    let ex_ct = mgr.pin_ex_style(id).unwrap();
    assert_ne!(ex_ct & WS_EX_TRANSPARENT.0, 0);
    assert!((mgr.pin_state(id).unwrap().opacity - 0.5).abs() < 1e-4);

    // Toggle Click-Through OFF -> clears WS_EX_TRANSPARENT + restores 100% opacity
    mgr.toggle_click_through(id);
    let ex_restored = mgr.pin_ex_style(id).unwrap();
    assert_eq!(ex_restored & WS_EX_TRANSPARENT.0, 0);
    assert!((mgr.pin_state(id).unwrap().opacity - 1.0).abs() < 1e-4);

    mgr.pump_native_messages();

    // Closing pin destroys native HWND cleanly -> zero idle HWND overhead!
    assert!(mgr.close_pin(id));
    assert_eq!(mgr.active_count(), 0);
    assert!(!unsafe { IsWindow(Some(hwnd)).as_bool() });
    mgr.release_resources();
}

#[cfg(target_os = "windows")]
#[test]
fn native_win32_live_window_dwm_thumbnail_hide_restore_and_freeze() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, IsWindowVisible};

    let mut settings = PinSettings::default();
    settings.live_window_hide_source = true;
    let mut mgr = PinManager::new(settings);

    // Create a real visible source HWND to mirror via Live Window PiP
    let src_pin = mgr
        .create_color_pin("#0485F7".into(), RgbaColor::BRAND_BLUE, PhysicalPoint::new(80, 80))
        .unwrap();
    let src_raw = mgr.pin_hwnd(src_pin).expect("source HWND created");
    let src_hwnd = HWND(src_raw as *mut core::ffi::c_void);
    assert!(unsafe { IsWindow(Some(src_hwnd)).as_bool() });
    assert!(unsafe { IsWindowVisible(src_hwnd).as_bool() });

    // Create Live Window Pin targeting the real source HWND with `live_window_hide_source = true`
    let live_id = mgr
        .create_live_window_pin(
            src_raw as u64,
            PhysicalRect::new(0, 0, 120, 80),
            PhysicalRect::new(420, 80, 120, 80),
        )
        .unwrap();
    let live_raw = mgr.pin_hwnd(live_id).expect("live pin HWND created");
    let live_hwnd = HWND(live_raw as *mut core::ffi::c_void);
    assert!(unsafe { IsWindow(Some(live_hwnd)).as_bool() });
    // Source window was hidden automatically while Live Window Pin is active
    assert!(!unsafe { IsWindowVisible(src_hwnd).as_bool() });

    let _ = mgr.poll_live_window_pins();
    if let PinContent::LiveWindow { source_closed, .. } = mgr.pin_state(live_id).unwrap().content {
        assert!(!source_closed);
    } else {
        panic!("expected LiveWindow pin");
    }

    // Freeze Live Window Pin (`P`) -> restores source window visibility & creates static Image Pin!
    let frozen_id = mgr.freeze_live_window_to_image_pin(live_id).unwrap();
    assert!(!unsafe { IsWindow(Some(live_hwnd)).as_bool() });
    assert!(
        unsafe { IsWindowVisible(src_hwnd).as_bool() },
        "closing/freezing live window pin must automatically restore hidden source window"
    );
    assert!(matches!(
        mgr.pin_state(frozen_id).unwrap().content,
        PinContent::Image { .. }
    ));

    mgr.destroy_all();
    assert_eq!(mgr.active_count(), 0);
    assert!(!unsafe { IsWindow(Some(src_hwnd)).as_bool() });
    mgr.release_resources();
}

#[test]
fn padded_dxgi_stride_image_pin_and_session_roundtrip() {
    // Simulates a DXGI 256-byte row-pitch staging texture for a 20x12 image (tight stride = 80, padded = 256)
    let w = 20u32;
    let h = 12u32;
    let padded_stride = 256u32;
    let mut raw = vec![0xAAu8; (padded_stride as usize) * (h as usize)];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let idx = y * (padded_stride as usize) + x * 4;
            raw[idx] = 240;     // B
            raw[idx + 1] = 120; // G
            raw[idx + 2] = 30;  // R
            raw[idx + 3] = 255; // A
        }
    }
    let padded_frame = BgraFrame::from_vec(w, h, padded_stride, raw).unwrap();
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let id = mgr
        .create_image_pin(
            padded_frame,
            AnnotationScene::default(),
            PhysicalRect::new(-100, -50, w, h),
        )
        .unwrap();
    let surf = mgr.render_pin_surface(id).unwrap();
    assert_eq!(surf.stride, w * 4);
    let px = surf.pixel_at(10, 6).unwrap();
    assert_eq!((px.r, px.g, px.b), (30, 120, 240));

    let json = mgr.export_session_json().unwrap();
    let mut restored = PinManager::new_headless(PinSettings::default());
    assert_eq!(restored.restore_session_json(&json).unwrap(), 1);
    let rsurf = restored.render_pin_surface(id).unwrap();
    let rpx = rsurf.pixel_at(10, 6).unwrap();
    assert_eq!((rpx.r, rpx.g, rpx.b), (30, 120, 240));

    // Also exercise NativePinWindow::present_surface directly with a padded-stride frame
    #[cfg(target_os = "windows")]
    {
        let mut raw2 = vec![0u8; (padded_stride as usize) * (h as usize)];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let idx = y * (padded_stride as usize) + x * 4;
                raw2[idx..idx + 4].copy_from_slice(&[240, 120, 30, if x < 10 { 0 } else { 255 }]);
            }
        }
        let padded2 = BgraFrame::from_vec(w, h, padded_stride, raw2).unwrap();
        let events = std::sync::Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::new()));
        let mut win = NativePinWindow::create(
            999,
            PhysicalRect::new(40, 40, w, h),
            true,
            true,
            false,
            TransparencyHitMode::IgnoreMouse,
            false,
            PinRuntimeMode::NativeWin32,
            events,
        )
        .unwrap();
        win.present_surface(&padded2, PhysicalRect::new(40, 40, w, h), 1.0);
        win.destroy();
    }
}

#[cfg(target_os = "windows")]
#[test]
fn native_win32_click_through_strip_clone_keeps_live_hwnd() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let mut mgr = PinManager::new(PinSettings::default());
    let id = mgr
        .create_color_pin("#0485F7".into(), RgbaColor::BRAND_BLUE, PhysicalPoint::new(140, 140))
        .unwrap();

    mgr.toggle_click_through(id);
    assert!(mgr.update_click_through_hover(id, PhysicalPoint::new(160, 160)));

    let live_strip_raw = mgr
        .click_through_strip(id)
        .and_then(|s| s.hwnd_raw())
        .expect("live ClickThroughMiniStrip HWND must exist when hovered");
    let strip_hwnd = HWND(live_strip_raw as *mut core::ffi::c_void);
    assert!(unsafe { IsWindow(Some(strip_hwnd)).as_bool() });

    // Cloning and dropping the snapshot MUST NOT destroy the manager's live strip HWND!
    {
        let snapshot = mgr.click_through_strip(id).unwrap().clone();
        assert_eq!(snapshot.hwnd_raw(), None);
        assert!(snapshot.visible);
    }
    assert!(
        unsafe { IsWindow(Some(strip_hwnd)).as_bool() },
        "dropping cloned ClickThroughMiniStrip must keep the live HWND alive"
    );

    // Exiting click-through destroys the live strip HWND cleanly.
    mgr.toggle_click_through(id);
    assert!(!unsafe { IsWindow(Some(strip_hwnd)).as_bool() });
    mgr.destroy_all();
}

#[cfg(target_os = "windows")]
#[test]
fn native_win32_live_window_dwm_rotation_minimize_close_banner_transitions() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_MINIMIZE, SW_RESTORE};

    let mut settings = PinSettings::default();
    settings.live_window_hide_source = false;
    let mut mgr = PinManager::new(settings);

    // Create a real visible top-level source HWND
    let src_pin = mgr
        .create_color_pin("#22C55E".into(), RgbaColor::rgb(34, 197, 94), PhysicalPoint::new(60, 60))
        .unwrap();
    let src_raw = mgr.pin_hwnd(src_pin).expect("source HWND created");
    let src_hwnd = HWND(src_raw as *mut core::ffi::c_void);

    let live_id = mgr
        .create_live_window_pin(
            src_raw as u64,
            PhysicalRect::new(0, 0, 160, 100),
            PhysicalRect::new(420, 60, 160, 100),
        )
        .unwrap();

    let initially_dwm = mgr.pin_uses_dwm_thumbnail(live_id);

    // Rotate 90° (`1`) -> switches off DWM thumbnail to UpdateLayeredWindow fallback surface
    mgr.handle_pin_key(live_id, PinKey::Digit1, KeyModifiers::default());
    assert!(!mgr.pin_uses_dwm_thumbnail(live_id));

    // Reset transform (`0`) -> restores DWM thumbnail if DWM was available
    mgr.handle_pin_key(live_id, PinKey::Digit0, KeyModifiers::default());
    assert_eq!(mgr.pin_uses_dwm_thumbnail(live_id), initially_dwm);

    // Minimize source window -> disables DWM thumbnail so paused banner renders via UpdateLayeredWindow
    unsafe {
        let _ = ShowWindow(src_hwnd, SW_MINIMIZE);
    }
    let _ = mgr.poll_live_window_pins();
    if let PinContent::LiveWindow { source_minimized, .. } = mgr.pin_state(live_id).unwrap().content {
        assert!(source_minimized);
    }
    assert!(!mgr.pin_uses_dwm_thumbnail(live_id));

    // Restore source window -> resumes DWM thumbnail cleanly
    unsafe {
        let _ = ShowWindow(src_hwnd, SW_RESTORE);
    }
    let _ = mgr.poll_live_window_pins();
    if let PinContent::LiveWindow { source_minimized, .. } = mgr.pin_state(live_id).unwrap().content {
        assert!(!source_minimized);
    }
    assert_eq!(mgr.pin_uses_dwm_thumbnail(live_id), initially_dwm);

    // Destroy source window -> marks source_closed & switches off DWM thumbnail for closed banner
    assert!(mgr.destroy_pin(src_pin));
    let _ = mgr.poll_live_window_pins();
    if let PinContent::LiveWindow { source_closed, .. } = mgr.pin_state(live_id).unwrap().content {
        assert!(source_closed);
    }
    assert!(!mgr.pin_uses_dwm_thumbnail(live_id));
    let banner_surface = mgr.render_pin_surface(live_id).unwrap();
    assert_eq!(banner_surface.width, 160);

    mgr.destroy_all();
    assert_eq!(mgr.active_count(), 0);
}

#[test]
fn transparent_image_pin_text_annotation_preserves_glyph_and_background_alpha() {
    let mut settings = PinSettings::default();
    settings.default_transparency_mode = TransparencyHitMode::IgnoreMouse;
    settings.show_shadow = false;
    let mut mgr = PinManager::new_headless(settings);

    let transparent_base = BgraFrame::new_solid(140, 70, RgbaColor::TRANSPARENT);
    let mut scene = AnnotationScene::default();
    scene.items.push(AnnotationItem {
        id: 1,
        visible: true,
        kind: AnnotationKind::Text(TextAnnotation {
            position: PointF::new(12.0, 12.0),
            max_width: None,
            text: "HELLO".into(),
            font_family: "Microsoft YaHei UI".into(),
            font_size: 20.0,
            bold: true,
            italic: false,
            rtl: false,
            color: RgbaColor::BLACK, // Pure black on transparent black (0,0,0,0) — hardest case!
            stroke: None,
            background: None,
            callout_tip: None,
            rotation_deg: 0.0,
            scale: 1.0,
            wrap_mode: TextWrapMode::NoWrap,
        }),
    });

    let id = mgr
        .create_image_pin(transparent_base, scene, PhysicalRect::new(0, 0, 140, 70))
        .unwrap();
    // Unfocus so focus border isn't drawn over test area
    mgr.set_focused_pin(None);

    let surf = mgr.render_pin_surface(id).unwrap();
    // Verify pure-black text glyphs received opaque alpha == 255 (visible under UpdateLayeredWindow)
    let mut opaque_glyph_pixels = 0usize;
    for y in 12..40u32 {
        for x in 12..100u32 {
            if surf.pixel_at(x, y).unwrap().a == 255 {
                opaque_glyph_pixels += 1;
            }
        }
    }
    assert!(
        opaque_glyph_pixels > 20,
        "text annotation glyphs on transparent PNG must have opaque alpha=255, found {opaque_glyph_pixels}"
    );

    // Verify untouched transparent region stays alpha == 0 (for IgnoreMouse pass-through)
    assert_eq!(surf.pixel_at(125, 58).unwrap().a, 0);
}

#[test]
fn chinese_context_menus_and_quick_menu_labels_for_all_pin_types() {
    use pin_manager::{PinContextAction, PinMenuEntry};

    fn collect_labels(entries: &[PinMenuEntry], out: &mut Vec<String>) {
        for e in entries {
            match e {
                PinMenuEntry::Separator => {}
                PinMenuEntry::Item { label, .. } => out.push(label.clone()),
                PinMenuEntry::Submenu { label, items } => {
                    out.push(label.clone());
                    collect_labels(items, out);
                }
            }
        }
    }

    let mut mgr = PinManager::new_headless(PinSettings::default());
    assert_eq!(mgr.groups()[0].name, "默认分组");

    // 1. Image Pin menu
    let img_id = mgr
        .create_image_pin(
            BgraFrame::new_solid(120, 80, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(0, 0, 120, 80),
        )
        .unwrap();
    let mut img_labels = Vec::new();
    collect_labels(&mgr.build_context_menu(img_id), &mut img_labels);
    for expected in [
        "复制图像",
        "复制原始图像",
        "另存为...",
        "文字识别 (OCR)",
        "翻译",
        "表格识别",
        "公式识别",
        "文档识别",
        "二维码识别",
        "标注 (Space)",
        "隐藏标注",
        "始终置顶 (T)",
        "锁定贴图 (L)",
        "鼠标穿透",
        "缩略图模式 (R)",
        "裁剪",
        "缩放 100%",
        "图像处理",
        "顺时针旋转 90°",
        "逆时针旋转 90°",
        "水平翻转",
        "垂直翻转",
        "灰度",
        "反色",
        "增加亮度",
        "降低亮度",
        "重置处理",
        "移至分组",
        "默认分组",
        "自动对齐",
        "隐藏其他",
        "关闭",
        "销毁",
    ] {
        assert!(
            img_labels.iter().any(|l| l == expected),
            "missing Image Pin Chinese menu item: {expected}"
        );
    }

    // Verify executing a context action works end-to-end
    assert_eq!(mgr.execute_context_action(img_id, PinContextAction::ToggleLock), None);
    assert!(mgr.pin_state(img_id).unwrap().locked);

    // 2. Color Pin menu + display lines
    let col_id = mgr
        .create_color_pin("#0485F7".into(), RgbaColor::BRAND_BLUE, PhysicalPoint::new(10, 10))
        .unwrap();
    let cinfo = mgr.color_pin_info(col_id).unwrap();
    assert!(cinfo.display_lines()[0].starts_with("原值:"));
    let mut col_labels = Vec::new();
    collect_labels(&mgr.build_context_menu(col_id), &mut col_labels);
    for prefix in ["复制 HEX", "复制 RGB", "复制 HSL", "复制 HSV", "复制 CMYK"] {
        assert!(
            col_labels.iter().any(|l| l.starts_with(prefix)),
            "missing Color Pin Chinese menu item starting with {prefix}"
        );
    }

    // 3. File Pin menu
    let file_id = mgr
        .create_file_pin(vec![PathBuf::from(r"C:\Temp\demo.txt")], PhysicalPoint::new(20, 20))
        .unwrap();
    let mut file_labels = Vec::new();
    collect_labels(&mgr.build_context_menu(file_id), &mut file_labels);
    for expected in ["打开文件", "复制文件", "复制路径", "在资源管理器中显示"] {
        assert!(file_labels.iter().any(|l| l == expected));
    }

    // 4. Dynamic Pin menu
    let gif_bytes = encode_test_gif(&[(255, 0, 0), (0, 255, 0)], 5);
    let dyn_id = mgr
        .create_dynamic_pin_from_bytes(
            PathBuf::from("anim.gif"),
            &gif_bytes,
            DynamicImageFormat::Gif,
            PhysicalPoint::new(30, 30),
        )
        .unwrap();
    let mut dyn_labels = Vec::new();
    collect_labels(&mgr.build_context_menu(dyn_id), &mut dyn_labels);
    for expected in ["播放/暂停", "上一帧", "下一帧", "加速", "减速", "重置倍速"] {
        assert!(dyn_labels.iter().any(|l| l == expected));
    }
    assert!(dyn_labels.iter().any(|l| l.contains("帧数 1/2")));

    // 5. Formula Pin menu
    let form_id = mgr
        .create_formula_pin(r"\frac{1}{2}".into(), PhysicalPoint::new(40, 40))
        .unwrap();
    let mut form_labels = Vec::new();
    collect_labels(&mgr.build_context_menu(form_id), &mut form_labels);
    for expected in ["复制 LaTeX", "复制 MathML", "另存为 SVG", "在 Word 中打开"] {
        assert!(form_labels.iter().any(|l| l == expected));
    }

    // 6. Live Window Pin menu
    let live_id = mgr
        .create_live_window_pin(
            0x1234,
            PhysicalRect::new(0, 0, 120, 80),
            PhysicalRect::new(50, 50, 120, 80),
        )
        .unwrap();
    let mut live_labels = Vec::new();
    collect_labels(&mgr.build_context_menu(live_id), &mut live_labels);
    assert!(live_labels.iter().any(|l| l == "按 P 转为图片贴图"));

    // 7. [PRO] Inline OCR Quick-Menu Chinese button labels & BGRA render
    mgr.attach_ocr_result(img_id, sample_ocr_result());
    mgr.handle_pin_key(
        img_id,
        PinKey::CharA,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    let qmenu = mgr.ocr_quick_menu(img_id).unwrap();
    let qlabels: Vec<&str> = qmenu.buttons.iter().take(6).map(|b| b.label()).collect();
    assert_eq!(qlabels, vec!["复制", "翻译", "高亮", "波浪", "下划线", "删除线"]);
    let qframe = qmenu.render_bgra();
    assert!(qframe.width >= 180 && qframe.height >= 28);
}

#[test]
fn pro_ocr_quick_menu_renders_onto_pin_surface_and_handles_clicks() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(360, 180, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(0, 0, 360, 180),
        )
        .unwrap();
    mgr.set_focused_pin(None);
    mgr.attach_ocr_result(id, sample_ocr_result());

    // Select "Hello" via drag -> quick menu appears and is composited directly onto render_pin_surface!
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: PointF::new(20.0, 18.0),
        screen_pt: PhysicalPoint::new(20, 18),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerMove {
        pin_id: id,
        client_pt: PointF::new(110.0, 18.0),
        screen_pt: PhysicalPoint::new(110, 18),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: PointF::new(110.0, 18.0),
        screen_pt: PhysicalPoint::new(110, 18),
        mods: KeyModifiers::default(),
        win: false,
    });

    let qmenu = mgr
        .ocr_quick_menu(id)
        .expect("quick menu must appear after OCR drag selection")
        .clone();
    assert_eq!(mgr.selected_ocr_text(id), "Hello SwiftPin");

    // Verify rendered surface actually paints the rounded dark Liquid Glass quick-menu pill inside anchor_bounds!
    let surf = mgr.render_pin_surface(id).unwrap();
    let probe_x = (qmenu.anchor_bounds.x + 12.0) as u32;
    let probe_y = (qmenu.anchor_bounds.y + 12.0) as u32;
    let pill_px = surf.pixel_at(probe_x, probe_y).unwrap();
    assert!(
        pill_px.r < 90 && pill_px.g < 90 && pill_px.b < 110,
        "expected dark Liquid Glass quick-menu pill composited onto pin surface, got {pill_px:?}"
    );

    // Click button 0 (`复制`) via native pointer input -> emits CopyPlainText without dragging pin!
    let copy_pt = qmenu.buttons[0].bounds.center();
    let before_rect = mgr.pin_state(id).unwrap().window_rect;
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: copy_pt,
        screen_pt: PhysicalPoint::new(copy_pt.x as i32, copy_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: copy_pt,
        screen_pt: PhysicalPoint::new(copy_pt.x as i32, copy_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    assert_eq!(mgr.pin_state(id).unwrap().window_rect, before_rect);
    let evs = mgr.take_events();
    assert!(evs.contains(&PinEvent::CopyPlainText {
        id,
        text: "Hello SwiftPin".into(),
    }));

    // Click button 1 (`翻译`) -> emits RequestTranslate(id) while keeping cached_ocr_result accessible!
    let translate_pt = qmenu.buttons[1].bounds.center();
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: translate_pt,
        screen_pt: PhysicalPoint::new(translate_pt.x as i32, translate_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: translate_pt,
        screen_pt: PhysicalPoint::new(translate_pt.x as i32, translate_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    let evs_tr = mgr.take_events();
    assert!(evs_tr.contains(&PinEvent::RequestTranslate(id)));
    assert!(mgr.cached_ocr_result(id).is_some());

    // Click button 3 (`波浪`) -> immediately adds WavyUnderline markup!
    let wavy_pt = qmenu.buttons[3].bounds.center();
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: wavy_pt,
        screen_pt: PhysicalPoint::new(wavy_pt.x as i32, wavy_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: wavy_pt,
        screen_pt: PhysicalPoint::new(wavy_pt.x as i32, wavy_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });

    // Click 3rd color swatch (button 8) -> adds markup with that swatch's color and updates selected_color_index!
    let swatch_pt = qmenu.buttons[8].bounds.center();
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: swatch_pt,
        screen_pt: PhysicalPoint::new(swatch_pt.x as i32, swatch_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: swatch_pt,
        screen_pt: PhysicalPoint::new(swatch_pt.x as i32, swatch_pt.y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });

    if let PinContent::Image { ocr_markups, .. } = &mgr.pin_state(id).unwrap().content {
        assert_eq!(ocr_markups.len(), 2);
        assert_eq!(ocr_markups[0].style, TextMarkupStyle::WavyUnderline);
        assert_eq!(ocr_markups[1].color, mgr.settings().text_markup_palette[2]);
    } else {
        panic!("expected Image pin");
    }
    assert_eq!(mgr.ocr_quick_menu(id).unwrap().selected_color_index, 2);
}

#[test]
fn right_drag_roi_crop_shift_pan_alt_bypass_and_shift_right_click_copy() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(300, 160, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(100, 100, 300, 160),
        )
        .unwrap();
    mgr.attach_ocr_result(id, sample_ocr_result());

    // 1. Short unmodified RightClick (< 5px) -> emits RequestContextMenu
    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonDown {
        pin_id: id,
        client_pt: PointF::new(50.0, 50.0),
        screen_pt: PhysicalPoint::new(150, 150),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonUp {
        pin_id: id,
        client_pt: PointF::new(51.0, 51.0),
        screen_pt: PhysicalPoint::new(151, 151),
        mods: KeyModifiers::default(),
        win: false,
    });
    assert!(mgr.take_events().contains(&PinEvent::RequestContextMenu {
        id,
        screen_pos: PhysicalPoint::new(151, 151),
    }));

    // 2. Short Shift+RightClick -> copies all OCR text when no partial selection is active!
    let shift_mods = KeyModifiers {
        shift: true,
        ..Default::default()
    };
    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonDown {
        pin_id: id,
        client_pt: PointF::new(50.0, 50.0),
        screen_pt: PhysicalPoint::new(150, 150),
        mods: shift_mods,
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonUp {
        pin_id: id,
        client_pt: PointF::new(50.0, 50.0),
        screen_pt: PhysicalPoint::new(150, 150),
        mods: shift_mods,
        win: false,
    });
    assert!(mgr.take_events().contains(&PinEvent::CopyPlainText {
        id,
        text: "Hello SwiftPin\nWorld Today\nSecond Block".into(),
    }));

    // 3. Alt+LeftDrag directly over an OCR word -> bypasses text selection and moves pin!
    let alt_mods = KeyModifiers {
        alt: true,
        ..Default::default()
    };
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: PointF::new(20.0, 18.0),
        screen_pt: PhysicalPoint::new(120, 118),
        mods: alt_mods,
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerMove {
        pin_id: id,
        client_pt: PointF::new(40.0, 28.0),
        screen_pt: PhysicalPoint::new(140, 128),
        mods: alt_mods,
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: PointF::new(40.0, 28.0),
        screen_pt: PhysicalPoint::new(140, 128),
        mods: alt_mods,
        win: false,
    });
    assert_eq!(mgr.pin_state(id).unwrap().window_rect.x, 120);
    assert_eq!(mgr.pin_state(id).unwrap().window_rect.y, 110);
    assert!(mgr.selected_ocr_text(id).is_empty());

    // 4. Right-Drag (>= 5px) -> renders live ROI overlay during drag, enters ROI mode on release!
    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonDown {
        pin_id: id,
        client_pt: PointF::new(40.0, 30.0),
        screen_pt: PhysicalPoint::new(160, 140),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerMove {
        pin_id: id,
        client_pt: PointF::new(160.0, 110.0),
        screen_pt: PhysicalPoint::new(280, 220),
        mods: KeyModifiers::default(),
        win: false,
    });
    // Outside the ROI box should be dimmed while dragging!
    let mid_drag_surf = mgr.render_pin_surface(id).unwrap();
    let dimmed_px = mid_drag_surf.pixel_at(10, 10).unwrap();
    assert!(
        dimmed_px.r < 200,
        "expected dim mask outside right-drag ROI box, got {dimmed_px:?}"
    );

    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonUp {
        pin_id: id,
        client_pt: PointF::new(160.0, 110.0),
        screen_pt: PhysicalPoint::new(280, 220),
        mods: KeyModifiers::default(),
        win: false,
    });
    let st = mgr.pin_state(id).unwrap();
    assert!(st.thumbnail.active);
    let roi = st.thumbnail.roi_rect.expect("ROI rect must be set");
    assert!((roi.x - 40.0).abs() < 1.5 && (roi.y - 30.0).abs() < 1.5);
    assert!((roi.width - 120.0).abs() < 1.5 && (roi.height - 80.0).abs() < 1.5);

    // 5. Shift+LeftDrag in ROI mode pans viewport without moving pin window!
    let rect_before_pan = mgr.pin_state(id).unwrap().window_rect;
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: PointF::new(60.0, 40.0),
        screen_pt: PhysicalPoint::new(180, 150),
        mods: shift_mods,
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerMove {
        pin_id: id,
        client_pt: PointF::new(40.0, 25.0),
        screen_pt: PhysicalPoint::new(160, 135),
        mods: shift_mods,
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: PointF::new(40.0, 25.0),
        screen_pt: PhysicalPoint::new(160, 135),
        mods: shift_mods,
        win: false,
    });
    assert_eq!(mgr.pin_state(id).unwrap().window_rect, rect_before_pan);
    assert!(mgr.pin_state(id).unwrap().thumbnail.scroll_offset.x > 10.0);
    assert!(mgr.pin_state(id).unwrap().thumbnail.scroll_offset.y > 10.0);
}

#[test]
fn in_place_update_pin_scene_raw_image_frame_and_f2_rename() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let g_work = mgr.create_group("设计".into(), RgbaColor::rgb(34, 197, 94));
    mgr.switch_to_group(g_work);

    let raw_color = RgbaColor::rgb(42, 160, 210);
    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(140, 90, raw_color),
            AnnotationScene::default(),
            PhysicalRect::new(220, 180, 140, 90),
        )
        .unwrap();
    mgr.set_pin_opacity(id, 0.75);
    mgr.toggle_topmost(id);
    mgr.toggle_lock(id);
    mgr.attach_ocr_result(id, sample_ocr_result());
    mgr.add_text_markup(
        id,
        TextMarkup {
            id: 0,
            style: TextMarkupStyle::Highlight,
            color: RgbaColor::rgba(255, 235, 59, 160),
            word_rects: vec![RectF::new(10.0, 10.0, 40.0, 16.0)],
            text: "Hello".into(),
        },
    );
    assert!(mgr.rename_pin(id, Some("旧标题".into())));

    // `F2` emits `PinEvent::RequestRename { id, current_title }`
    let f2_evs = mgr.handle_pin_key(id, PinKey::F2, KeyModifiers::default());
    assert!(f2_evs.contains(&PinEvent::RequestRename {
        id,
        current_title: Some("旧标题".into()),
    }));
    assert!(mgr.rename_pin(id, Some("新标题".into())));
    assert_eq!(mgr.pin_state(id).unwrap().title.as_deref(), Some("新标题"));

    // `raw_image_frame` returns clean raw pixels (no lock border at (0, 0)!)
    let (raw_frame, old_scene, rect) = mgr.raw_image_frame(id).unwrap();
    assert_eq!(raw_frame.pixel_at(0, 0), Some(raw_color));
    assert!(old_scene.items.is_empty());
    assert_eq!(rect, PhysicalRect::new(220, 180, 140, 90));

    // In-place `update_pin_scene` preserves PinId + ALL metadata + OCR + markups!
    let mut updated_scene = AnnotationScene::default();
    updated_scene.items.push(AnnotationItem {
        id: 42,
        visible: true,
        kind: AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(30.0, 20.0, 40.0, 30.0),
            shape: GeometryShape::Rectangle { corner_radius: 0.0 },
            filled: true,
            stroke_width: 2.0,
            dash: LineDashStyle::Solid,
            color: RgbaColor::rgb(255, 0, 0),
            opacity: 1.0,
            rotation_deg: 0.0,
        }),
    });
    assert!(mgr.update_pin_scene(id, updated_scene));

    let st = mgr.pin_state(id).unwrap();
    assert_eq!(st.id, id);
    assert_eq!(st.group_id, g_work);
    assert_eq!(st.window_rect, PhysicalRect::new(220, 180, 140, 90));
    assert!((st.opacity - 0.75).abs() < 1e-4);
    assert!(!st.topmost);
    assert!(st.locked);
    assert_eq!(st.title.as_deref(), Some("新标题"));
    if let PinContent::Image {
        scene, ocr_markups, ..
    } = &st.content
    {
        assert_eq!(scene.items.len(), 1);
        assert_eq!(scene.items[0].id, 42);
        assert_eq!(ocr_markups.len(), 1);
    } else {
        panic!("expected Image pin");
    }
    // Updated annotation is visibly painted!
    let surf = mgr.render_pin_surface(id).unwrap();
    let px = surf.pixel_at(45, 35).unwrap();
    assert_eq!((px.r, px.g, px.b), (255, 0, 0));
}

#[test]
fn single_pin_timer_tick_isolation_prevents_2n_plus_1_speedup() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let gif_bytes = encode_test_gif(&[(255, 0, 0), (0, 255, 0), (0, 0, 255)], 5); // 50ms/frame

    let gif_a = mgr
        .create_dynamic_pin_from_bytes(
            PathBuf::from("a.gif"),
            &gif_bytes,
            DynamicImageFormat::Gif,
            PhysicalPoint::new(10, 10),
        )
        .unwrap();
    let gif_b = mgr
        .create_dynamic_pin_from_bytes(
            PathBuf::from("b.gif"),
            &gif_bytes,
            DynamicImageFormat::Gif,
            PhysicalPoint::new(100, 10),
        )
        .unwrap();

    assert_eq!(mgr.dynamic_frame_counter(gif_a).as_deref(), Some("1/3"));
    assert_eq!(mgr.dynamic_frame_counter(gif_b).as_deref(), Some("1/3"));

    // Per-HWND WM_TIMER for `gif_a` MUST advance ONLY `gif_a`, NEVER `gif_b`!
    mgr.process_native_input(pin_manager::NativeWindowInput::TimerTick {
        pin_id: gif_a,
        timer_id: 1,
        dt_ms: 55,
    });
    assert_eq!(mgr.dynamic_frame_counter(gif_a).as_deref(), Some("2/3"));
    assert_eq!(
        mgr.dynamic_frame_counter(gif_b).as_deref(),
        Some("1/3"),
        "gif_b must NOT advance when gif_a's timer fires"
    );

    // Direct `tick_pin_by_id` on `gif_b` advances ONLY `gif_b`!
    assert!(mgr.tick_pin_by_id(gif_b, 55));
    assert_eq!(mgr.dynamic_frame_counter(gif_a).as_deref(), Some("2/3"));
    assert_eq!(mgr.dynamic_frame_counter(gif_b).as_deref(), Some("2/3"));
}

#[test]
fn multi_select_batch_move_zoom_hide_and_confirm_close() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let p1 = mgr
        .create_image_pin(
            BgraFrame::new_solid(100, 80, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(50, 50, 100, 80),
        )
        .unwrap();
    let p2 = mgr
        .create_image_pin(
            BgraFrame::new_solid(100, 80, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(200, 50, 100, 80),
        )
        .unwrap();

    // Ctrl+Click p1 (p2 was focused -> both p2 and p1 become selected!)
    let ctrl_mods = KeyModifiers {
        ctrl: true,
        ..Default::default()
    };
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: p1,
        client_pt: PointF::new(10.0, 10.0),
        screen_pt: PhysicalPoint::new(60, 60),
        mods: ctrl_mods,
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: p1,
        client_pt: PointF::new(10.0, 10.0),
        screen_pt: PhysicalPoint::new(60, 60),
        mods: ctrl_mods,
        win: false,
    });
    assert_eq!(mgr.selected_pins(), &[p2, p1]);

    // Drag p1 by (+30, +20) -> BOTH p1 and p2 move together!
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: p1,
        client_pt: PointF::new(10.0, 10.0),
        screen_pt: PhysicalPoint::new(60, 60),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerMove {
        pin_id: p1,
        client_pt: PointF::new(40.0, 30.0),
        screen_pt: PhysicalPoint::new(90, 80),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: p1,
        client_pt: PointF::new(40.0, 30.0),
        screen_pt: PhysicalPoint::new(90, 80),
        mods: KeyModifiers::default(),
        win: false,
    });
    assert_eq!(mgr.pin_state(p1).unwrap().window_rect.x, 80);
    assert_eq!(mgr.pin_state(p1).unwrap().window_rect.y, 70);
    assert_eq!(mgr.pin_state(p2).unwrap().window_rect.x, 230);
    assert_eq!(mgr.pin_state(p2).unwrap().window_rect.y, 70);

    // Wheel zoom on p1 -> BOTH p1 and p2 zoom together!
    mgr.handle_pin_wheel(p1, 120, PhysicalPoint::new(100, 90), KeyModifiers::default());
    assert!((mgr.pin_state(p1).unwrap().scale - 1.10).abs() < 1e-3);
    assert!((mgr.pin_state(p2).unwrap().scale - 1.10).abs() < 1e-3);

    // `B` hides ALL selected pins!
    mgr.handle_pin_key(p1, PinKey::CharB, KeyModifiers::default());
    assert!(mgr.pin_state(p1).unwrap().hidden);
    assert!(mgr.pin_state(p2).unwrap().hidden);
    mgr.show_pin(p1);
    mgr.show_pin(p2);

    // `Esc` with confirm_key_close = true emits RequestConfirmClose for BOTH pins!
    let evs = mgr.handle_pin_key(p1, PinKey::Escape, KeyModifiers::default());
    assert_eq!(
        evs,
        vec![PinEvent::RequestConfirmClose {
            ids: vec![p2, p1],
            destroy: false,
            trigger: PinCloseTrigger::Keyboard,
        }]
    );
    assert_eq!(mgr.active_count(), 2);
    assert_eq!(mgr.confirm_close_pins(&[p2, p1], false), 2);
    assert_eq!(mgr.active_count(), 0);
}

#[test]
fn pin_mouse_bindings_builtin_shortcuts_and_file_pin_row_hit_test() {
    use core_types::config::{BuiltInShortcutsConfig, MouseChord, MouseTrigger, PinMouseBindings};
    use pin_manager::{PinContextAction, PinMenuEntry};

    let mut settings = PinSettings::default();
    settings.confirm_mouse_close = false;
    let mut mgr = PinManager::new_headless(settings);

    let img_id = mgr
        .create_image_pin(
            BgraFrame::new_solid(120, 80, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(0, 0, 120, 80),
        )
        .unwrap();

    // 1. Verify ALL newly wired Pin shortcuts emit exact PinEvents
    let ev_save = mgr.handle_pin_key(
        img_id,
        PinKey::CharS,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    assert!(ev_save.contains(&PinEvent::RequestSave { id: img_id, quick: false }));

    let ev_qsave = mgr.handle_pin_key(
        img_id,
        PinKey::CharS,
        KeyModifiers { ctrl: true, shift: true, alt: false },
    );
    assert!(ev_qsave.contains(&PinEvent::RequestSave { id: img_id, quick: true }));

    let ev_print = mgr.handle_pin_key(
        img_id,
        PinKey::CharP,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    assert!(ev_print.contains(&PinEvent::RequestPrint(img_id)));

    let ev_ocr = mgr.handle_pin_key(
        img_id,
        PinKey::CharC,
        KeyModifiers { shift: true, ..Default::default() },
    );
    assert!(ev_ocr.contains(&PinEvent::RequestOcr(img_id)));

    let ev_tr = mgr.handle_pin_key(
        img_id,
        PinKey::CharQ,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    assert!(ev_tr.contains(&PinEvent::RequestTranslate(img_id)));

    let ev_doc = mgr.handle_pin_key(
        img_id,
        PinKey::CharE,
        KeyModifiers { shift: true, ..Default::default() },
    );
    assert!(ev_doc.contains(&PinEvent::RequestDocOcr(img_id)));

    let ev_tbl = mgr.handle_pin_key(
        img_id,
        PinKey::CharQ,
        KeyModifiers { shift: true, ..Default::default() },
    );
    assert!(ev_tbl.contains(&PinEvent::RequestTableOcr(img_id)));

    let ev_form = mgr.handle_pin_key(
        img_id,
        PinKey::CharF,
        KeyModifiers { shift: true, ..Default::default() },
    );
    assert!(ev_form.contains(&PinEvent::RequestFormulaOcr(img_id)));

    let ev_qr = mgr.handle_pin_key(
        img_id,
        PinKey::CharD,
        KeyModifiers { shift: true, ..Default::default() },
    );
    assert!(ev_qr.contains(&PinEvent::RequestQrScan(img_id)));

    let ev_stitch = mgr.handle_pin_key(
        img_id,
        PinKey::CharD,
        KeyModifiers { alt: true, ..Default::default() },
    );
    assert!(ev_stitch.contains(&PinEvent::RequestStitch(vec![img_id])));

    let ev_settings = mgr.handle_pin_key(
        img_id,
        PinKey::CharP,
        KeyModifiers { ctrl: true, shift: true, alt: false },
    );
    assert!(ev_settings.contains(&PinEvent::RequestOpenSettings));

    // 2. Customize BuiltInShortcutsConfig (rebind toggle_lock -> K + disable numpad merge)
    let mut bs = BuiltInShortcutsConfig::default();
    bs.pin_window.insert("toggle_lock".into(), "K".into());
    bs.merge_numpad_with_main = false;
    mgr.update_builtin_shortcuts(bs);

    // Old `L` does nothing; new `K` (0x4B) toggles lock!
    mgr.handle_pin_key(img_id, PinKey::CharL, KeyModifiers::default());
    assert!(!mgr.pin_state(img_id).unwrap().locked);
    mgr.handle_pin_vk(img_id, b'K' as u16, false, KeyModifiers::default(), false);
    assert!(mgr.pin_state(img_id).unwrap().locked);
    mgr.toggle_lock(img_id);

    // Numpad 1 (VK_NUMPAD1 = 0x61) ignored when merge_numpad_with_main == false
    mgr.handle_pin_vk(img_id, 0x61, true, KeyModifiers::default(), false);
    assert_eq!(mgr.pin_state(img_id).unwrap().transform.rotation_steps, 0);

    // 3. Customize PinMouseBindings (X1Click -> ToggleAnnotationToolbar, RightDoubleClick -> CopyAndClose)
    let mut pm = PinMouseBindings::default();
    pm.toggle_annotation_toolbar = MouseChord::new(false, false, false, false, MouseTrigger::X1Click);
    pm.copy_and_close = MouseChord::new(false, false, false, false, MouseTrigger::RightDoubleClick);
    mgr.update_pin_mouse_bindings(pm);
    let _ = mgr.take_events();

    mgr.process_native_input(pin_manager::NativeWindowInput::XButtonDown {
        pin_id: img_id,
        button: 1,
        client_pt: PointF::new(10.0, 10.0),
        screen_pt: PhysicalPoint::new(10, 10),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::XButtonUp {
        pin_id: img_id,
        button: 1,
        client_pt: PointF::new(10.0, 10.0),
        screen_pt: PhysicalPoint::new(10, 10),
        mods: KeyModifiers::default(),
        win: false,
    });
    assert!(mgr.take_events().contains(&PinEvent::RequestAnnotationEditor(img_id)));

    mgr.process_native_input(pin_manager::NativeWindowInput::RightDoubleClick {
        pin_id: img_id,
        client_pt: PointF::new(10.0, 10.0),
        screen_pt: PhysicalPoint::new(10, 10),
        mods: KeyModifiers::default(),
        win: false,
    });
    assert!(mgr.take_events().contains(&PinEvent::CopyImage(img_id)));
    assert!(mgr.pin_state(img_id).is_none(), "CopyAndClose must close pin");

    // 4. File Pin row hit-testing + PinEvent::CopyFiles(Vec<PathBuf>)
    let paths = vec![
        PathBuf::from(r"C:\Temp\alpha.txt"),
        PathBuf::from(r"C:\Temp\beta.txt"),
        PathBuf::from(r"C:\Temp\gamma.txt"),
        PathBuf::from(r"C:\Temp\delta.txt"),
    ];
    let file_id = mgr
        .create_file_pin(paths.clone(), PhysicalPoint::new(50, 50))
        .unwrap();
    let flayout = mgr.file_pin_layout(file_id).unwrap().clone();
    // Row 2 center Y in card coordinates
    let row2_y = (flayout.header_height + flayout.padding + 2 * flayout.row_height + 10) as f32;
    assert_eq!(mgr.hit_test_file_pin_row(file_id, PointF::new(40.0, row2_y)), Some(2));

    // Right-click on row 2 -> context menu binds index 2 (NOT hardcoded 0!)
    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonDown {
        pin_id: file_id,
        client_pt: PointF::new(40.0, row2_y),
        screen_pt: PhysicalPoint::new(90, 50 + row2_y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(pin_manager::NativeWindowInput::RightButtonUp {
        pin_id: file_id,
        client_pt: PointF::new(40.0, row2_y),
        screen_pt: PhysicalPoint::new(90, 50 + row2_y as i32),
        mods: KeyModifiers::default(),
        win: false,
    });
    let menu = mgr.build_context_menu(file_id);
    let has_row2_copy = menu.iter().any(|e| {
        matches!(
            e,
            PinMenuEntry::Item {
                action: Some(PinContextAction::FileAction(FilePinAction::CopySingleFile(2))),
                ..
            }
        )
    });
    assert!(has_row2_copy, "File Pin context menu must target hit-tested row 2");

    // Executing CopySingleFile(2) and CopyAllFiles emits real PinEvent::CopyFiles(Vec<PathBuf>)!
    let _ = mgr.take_events();
    mgr.execute_context_action(
        file_id,
        PinContextAction::FileAction(FilePinAction::CopySingleFile(2)),
    );
    assert_eq!(mgr.take_events(), vec![PinEvent::CopyFiles(vec![paths[2].clone()])]);

    mgr.execute_context_action(
        file_id,
        PinContextAction::FileAction(FilePinAction::CopyAllFiles),
    );
    assert_eq!(mgr.take_events(), vec![PinEvent::CopyFiles(paths)]);
}

#[cfg(target_os = "windows")]
#[test]
fn native_win32_click_through_strip_userdata_clicks_and_wm_quit_preservation() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, IsWindow, PeekMessageW, PostQuitMessage, SendMessageW, GWLP_USERDATA,
        MSG, PM_REMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_QUIT,
    };

    let mut mgr = PinManager::new(PinSettings::default());
    let id = mgr
        .create_color_pin("#0485F7".into(), RgbaColor::BRAND_BLUE, PhysicalPoint::new(160, 160))
        .unwrap();

    mgr.toggle_click_through(id);
    assert_eq!(mgr.update_all_click_through_hovers(PhysicalPoint::new(180, 180)), 1);

    let strip_raw = mgr
        .click_through_strip(id)
        .and_then(|s| s.hwnd_raw())
        .expect("strip HWND must be created on hover");
    let strip_hwnd = HWND(strip_raw as *mut core::ffi::c_void);
    assert!(unsafe { IsWindow(Some(strip_hwnd)).as_bool() });
    assert_ne!(
        unsafe { GetWindowLongPtrW(strip_hwnd, GWLP_USERDATA) },
        0,
        "ClickThroughMiniStrip HWND must have GWLP_USERDATA wired"
    );

    // Send real Win32 click to `+` button (client x=96, y=15) -> opacity rises 0.5 -> 0.6!
    let lp_plus = LPARAM((15 << 16) | 96);
    unsafe {
        let _ = SendMessageW(strip_hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(lp_plus));
        let _ = SendMessageW(strip_hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp_plus));
    }
    mgr.pump_native_messages();
    assert!((mgr.pin_state(id).unwrap().opacity - 0.6).abs() < 1e-4);

    // Keep hover active on pin (independent of real desktop cursor) and click `退出穿透` (x=145, y=15)
    assert_eq!(mgr.update_all_click_through_hovers(PhysicalPoint::new(180, 180)), 1);
    let strip_hwnd2 = HWND(
        mgr.click_through_strip(id)
            .and_then(|s| s.hwnd_raw())
            .expect("strip HWND active on hover") as *mut core::ffi::c_void,
    );
    let lp_exit = LPARAM((15 << 16) | 145);
    unsafe {
        let _ = SendMessageW(strip_hwnd2, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(lp_exit));
        let _ = SendMessageW(strip_hwnd2, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp_exit));
    }
    mgr.pump_native_messages();
    assert!(!mgr.pin_state(id).unwrap().click_through);
    assert!(!unsafe { IsWindow(Some(strip_hwnd2)).as_bool() });

    // Verify pump_native_messages NEVER pulls or swallows thread-level WM_QUIT!
    unsafe {
        PostQuitMessage(77);
    }
    mgr.pump_native_messages();
    let mut quit_msg = MSG::default();
    let still_present =
        unsafe { PeekMessageW(&mut quit_msg, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() };
    assert!(
        still_present && quit_msg.wParam.0 == 77,
        "pump_native_messages must NEVER swallow WM_QUIT"
    );

    mgr.destroy_all();
}

// ============================================================================
// Performance Overhaul Tests (Killer #6: SetWindowPos Drag Fast Path, Cached DIB,
// SIMD-Vectorized Resampler, Instant Event Notify, Unclipped Small-Pin Quick-Menu)
// ============================================================================

#[test]
fn move_only_fast_path_never_rerenders_surface_on_drag_nudge_or_opacity() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(320, 200, RgbaColor::rgb(40, 120, 220)),
            AnnotationScene::default(),
            PhysicalRect::new(100, 100, 320, 200),
        )
        .unwrap();

    let renders_after_create = mgr.surface_render_count();
    let pin_renders_after_create = mgr.pin_surface_render_count(id);
    assert!(renders_after_create >= 1);

    // 1. Simulate a 25-frame drag move via NativeWindowInput::PointerDown + PointerMove + PointerUp.
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerDown {
        pin_id: id,
        client_pt: PointF::new(50.0, 50.0),
        screen_pt: PhysicalPoint::new(150, 150),
        mods: KeyModifiers::default(),
        win: false,
    });
    for step in 1..=25 {
        mgr.process_native_input(pin_manager::NativeWindowInput::PointerMove {
            pin_id: id,
            client_pt: PointF::new(50.0, 50.0),
            screen_pt: PhysicalPoint::new(150 + step * 4, 150 + step * 3),
            mods: KeyModifiers::default(),
            win: false,
        });
    }
    mgr.process_native_input(pin_manager::NativeWindowInput::PointerUp {
        pin_id: id,
        client_pt: PointF::new(50.0, 50.0),
        screen_pt: PhysicalPoint::new(250, 225),
        mods: KeyModifiers::default(),
        win: false,
    });

    assert_eq!(
        mgr.pin_state(id).unwrap().window_rect,
        PhysicalRect::new(200, 175, 320, 200),
        "drag must update window_rect accurately"
    );
    assert_eq!(
        mgr.surface_render_count(),
        renders_after_create,
        "25 drag moves MUST NOT trigger a single surface recomposite!"
    );
    assert_eq!(
        mgr.pin_surface_render_count(id),
        pin_renders_after_create,
        "per-pin surface render count must stay constant during drag!"
    );

    // 2. Arrow-key nudge + move_selected_pins MUST NOT re-render surface either!
    mgr.handle_pin_key(id, PinKey::ArrowRight, KeyModifiers::default());
    mgr.handle_pin_key(id, PinKey::ArrowDown, KeyModifiers { shift: true, ..Default::default() });
    mgr.move_selected_pins(-10, 5);
    assert_eq!(
        mgr.surface_render_count(),
        renders_after_create,
        "arrow nudge and move_selected_pins must use move_pin_fast without re-rendering!"
    );

    // 3. Ctrl+Wheel opacity change & Wheel zoom MUST reuse cached surface without recomposite!
    let expected_opacity =
        (1.0 - mgr.settings().opacity_step_percent.max(1) as f32 / 100.0).clamp(0.1, 1.0);
    mgr.handle_pin_wheel(
        id,
        -120,
        PhysicalPoint::new(250, 200),
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    assert!((mgr.pin_state(id).unwrap().opacity - expected_opacity).abs() < 1e-4);
    assert_eq!(
        mgr.surface_render_count(),
        renders_after_create,
        "Ctrl+Wheel opacity adjust must use set_opacity_fast without re-rendering surface!"
    );

    mgr.handle_pin_wheel(
        id,
        120,
        PhysicalPoint::new(250, 200),
        KeyModifiers::default(),
    );
    assert!(mgr.pin_state(id).unwrap().window_rect.width > 320);
    assert_eq!(
        mgr.surface_render_count(),
        renders_after_create,
        "Wheel zoom must reuse cached_surface without re-compositing annotations/chrome!"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn native_win32_setwindowpos_fast_drag_dib_reuse_and_instant_notify() {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, PeekMessageW,
        RegisterClassW, SendMessageW, HWND_MESSAGE, MSG, PM_REMOVE, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_APP, WM_MOUSEMOVE, WNDCLASSW,
    };
    use windows::core::PCWSTR;

    unsafe extern "system" fn host_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    let class_w: Vec<u16> = "SwiftPinTestPinNotifyHostCls\0".encode_utf16().collect();
    let hinst = unsafe { GetModuleHandleW(None) }.unwrap();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(host_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    let _ = unsafe { RegisterClassW(&wc) };
    let host_hwnd = unsafe {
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
            Some(hinst.into()),
            None,
        )
    }
    .expect("host HWND_MESSAGE");

    const WM_TEST_PIN_WAKE: u32 = WM_APP + 88;
    let mut mgr = PinManager::new(PinSettings::default());
    mgr.set_event_notify_hwnd(host_hwnd.0 as isize, WM_TEST_PIN_WAKE);

    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(240, 160, RgbaColor::rgb(64, 156, 255)),
            AnnotationScene::default(),
            PhysicalRect::new(120, 120, 240, 160),
        )
        .unwrap();
    let pin_hwnd = HWND(mgr.pin_hwnd(id).unwrap() as *mut core::ffi::c_void);
    let renders_before = mgr.surface_render_count();

    // Drag pin via PinManager fast path -> actual Win32 HWND position moves via SetWindowPos
    // while surface_render_count stays strictly unchanged!
    mgr.move_selected_pins(45, 30);
    let mut wr = RECT::default();
    unsafe { GetWindowRect(pin_hwnd, &mut wr) }.unwrap();
    assert_eq!((wr.left, wr.top), (165, 150));
    assert_eq!(wr.right - wr.left, 240);
    assert_eq!(wr.bottom - wr.top, 160);
    assert_eq!(
        mgr.surface_render_count(),
        renders_before,
        "native Win32 move must use pure SetWindowPos fast path with zero recomposites"
    );

    // Send 5 rapid WM_MOUSEMOVE messages directly to the pin HWND -> verify instant
    // WM_TEST_PIN_WAKE push notification (zero 33 ms timer throttling!).
    mgr.pump_native_messages();
    let mut drain_msg = MSG::default();
    while unsafe {
        PeekMessageW(
            &mut drain_msg,
            Some(host_hwnd),
            WM_TEST_PIN_WAKE,
            WM_TEST_PIN_WAKE,
            PM_REMOVE,
        )
        .as_bool()
    } {}

    for step in 0..5 {
        let lp = LPARAM(((20 + step) << 16) | (30 + step * 2));
        unsafe {
            let _ = SendMessageW(pin_hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(lp));
        }
    }
    let mut wake_msg = MSG::default();
    let woke_immediately = unsafe {
        PeekMessageW(
            &mut wake_msg,
            Some(host_hwnd),
            WM_TEST_PIN_WAKE,
            WM_TEST_PIN_WAKE,
            PM_REMOVE,
        )
        .as_bool()
    };
    assert!(
        woke_immediately,
        "WM_MOUSEMOVE on pin HWND must immediately wake host HWND (no 33 ms timer stall!)"
    );

    // Verify CachedDib reuse directly on NativePinWindow across repeated same-size presents.
    let mut win = NativePinWindow::create(
        9999,
        PhysicalRect::new(40, 40, 128, 96),
        true,
        false,
        false,
        TransparencyHitMode::AcceptMouse,
        false,
        PinRuntimeMode::NativeWin32,
        std::sync::Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::new())),
    )
    .unwrap();
    let f = BgraFrame::new_solid(128, 96, RgbaColor::rgba(40, 120, 240, 200));
    win.present_surface(&f, PhysicalRect::new(40, 40, 128, 96), 1.0);
    win.present_surface(&f, PhysicalRect::new(40, 40, 128, 96), 0.8);
    win.present_surface(&f, PhysicalRect::new(40, 40, 128, 96), 0.6);
    assert_eq!(
        win.dib_alloc_count(),
        1,
        "CachedDib must reuse its HBITMAP across same-size presents!"
    );
    // Changing dimensions allocates a fresh DIB exactly once.
    win.present_surface(&f, PhysicalRect::new(40, 40, 192, 144), 1.0);
    assert_eq!(win.dib_alloc_count(), 2);
    win.destroy();

    mgr.clear_event_notify_hwnd();
    mgr.destroy_all();
    unsafe {
        let _ = DestroyWindow(host_hwnd);
    }
}

#[test]
fn quick_menu_clamping_for_small_pins_and_resampler_exactness() {
    use pin_manager::{ResampleScratch, TextMarkupQuickMenu, div255_round, resample_and_premultiply_bgra};

    // 1. Verify exact branchless `div255_round` across all 65,536 (c, a) pairs!
    for c in 0u32..=255 {
        for a in 0u32..=255 {
            let expected = ((c * a + 127) / 255) as u8;
            assert_eq!(div255_round(c * a), expected, "mismatch at c={c}, a={a}");
        }
    }

    // 2. Verify separable integer bilinear & 1:1 premultiply resampler accuracy.
    let src = BgraFrame::new_solid(64, 48, RgbaColor::rgba(200, 100, 50, 128));
    let mut scratch = ResampleScratch::default();
    let mut dst = vec![0u8; 96 * 72 * 4];
    resample_and_premultiply_bgra(&src, &mut dst, 96, 72, true, &mut scratch);
    let exp_b = div255_round(50 * 128);
    let exp_g = div255_round(100 * 128);
    let exp_r = div255_round(200 * 128);
    for px in dst.chunks_exact(4) {
        assert_eq!(px, &[exp_b, exp_g, exp_r, 128]);
    }

    // 3. Verify 3-tier WinDeck Liquid Glass Quick-Menu clamping NEVER clips off small pins!
    let palette = PinSettings::default().text_markup_palette;
    for (sw, sh) in [(600.0f32, 400.0f32), (360.0, 200.0), (220.0, 120.0), (150.0, 90.0)] {
        let sel = RectF::new(sw - 30.0, 4.0, 26.0, 18.0);
        let menu = TextMarkupQuickMenu::build(sel, sw, sh, palette, TextMarkupStyle::Highlight, 0);
        assert_eq!(menu.buttons.len(), 11);
        assert!(
            menu.anchor_bounds.x >= 0.0 && menu.anchor_bounds.right() <= sw + 0.5,
            "quick-menu X clipped on {sw}x{sh}: {:?}",
            menu.anchor_bounds
        );
        assert!(
            menu.anchor_bounds.y >= 0.0 && menu.anchor_bounds.bottom() <= sh + 0.5,
            "quick-menu Y clipped on {sw}x{sh}: {:?}",
            menu.anchor_bounds
        );
        for (i, b) in menu.buttons.iter().enumerate() {
            assert!(
                b.bounds.x >= menu.anchor_bounds.x - 0.5
                    && b.bounds.right() <= menu.anchor_bounds.right() + 0.5
                    && b.bounds.y >= menu.anchor_bounds.y - 0.5
                    && b.bounds.bottom() <= menu.anchor_bounds.bottom() + 0.5,
                "button {i} clipped outside quick-menu pill on {sw}x{sh}: btn={:?} pill={:?}",
                b.bounds,
                menu.anchor_bounds
            );
        }
        let rendered = menu.render_bgra();
        assert!(rendered.width <= sw.ceil() as u32 + 1);
    }
}

// ============================================================================
// Ship-Grade v0.3.0 Smoothness Tests (Zero-Round-Trip Direct Drag, <0.5ms Focus
// Border Fast Path, Coalesced Wheel + 100ms Deferred Sharpen, Fast OCR/ROI Overlay)
// ============================================================================

#[test]
fn focus_switch_and_lock_toggle_never_trigger_full_base_recomposite() {
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let mut scene = AnnotationScene::default();
    scene.items.push(AnnotationItem {
        id: 1,
        visible: true,
        kind: AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(40.0, 40.0, 80.0, 50.0),
            shape: GeometryShape::Rectangle { corner_radius: 0.0 },
            filled: true,
            stroke_width: 2.0,
            dash: LineDashStyle::Solid,
            color: RgbaColor::rgb(20, 180, 90),
            opacity: 1.0,
            rotation_deg: 0.0,
        }),
    });

    let pin_a = mgr
        .create_image_pin(
            BgraFrame::new_solid(640, 480, RgbaColor::rgb(240, 240, 245)),
            scene.clone(),
            PhysicalRect::new(40, 40, 640, 480),
        )
        .unwrap();
    let pin_b = mgr
        .create_image_pin(
            BgraFrame::new_solid(640, 480, RgbaColor::rgb(235, 245, 240)),
            scene,
            PhysicalRect::new(720, 40, 640, 480),
        )
        .unwrap();

    // Creating pin_b unfocused pin_a via border-only fast path (NOT a second base recomposite!).
    assert_eq!(mgr.pin_surface_render_count(pin_a), 1);
    assert_eq!(mgr.pin_surface_render_count(pin_b), 1);
    let renders_baseline = mgr.surface_render_count();
    let border_repaints_before = mgr.border_repaint_count();

    // Switch focus back and forth 20 times + cycle_focus + ctrl_click_select + clear_selection + toggle_lock!
    for i in 0..20 {
        let target = if i % 2 == 0 { pin_a } else { pin_b };
        mgr.set_focused_pin(Some(target));
    }
    let _ = mgr.cycle_focus();
    mgr.ctrl_click_select(pin_a);
    mgr.clear_selection();
    let _ = mgr.toggle_lock(pin_a);
    let _ = mgr.toggle_lock(pin_a);
    let gid = mgr.active_group_id();
    assert!(mgr.recolor_group(gid, RgbaColor::rgb(16, 185, 129)));

    // ZERO full base surface recomposites across all focus/selection/lock/color switches!
    assert_eq!(
        mgr.surface_render_count(),
        renders_baseline,
        "focus/lock/selection switches MUST NOT trigger full base surface re-composite!"
    );
    assert_eq!(mgr.pin_surface_render_count(pin_a), 1);
    assert_eq!(mgr.pin_surface_render_count(pin_b), 1);
    assert!(
        mgr.border_repaint_count() >= border_repaints_before + 40,
        "focus/lock switches should execute fast border-only repaints"
    );

    // Verify rendered visual correctness: focused pin has group border on (0,0), unfocused does not!
    mgr.set_focused_pin(Some(pin_a));
    let surf_a = mgr.render_pin_surface(pin_a).unwrap();
    let surf_b = mgr.render_pin_surface(pin_b).unwrap();
    assert_eq!(surf_a.pixel_at(0, 0), Some(RgbaColor::rgb(16, 185, 129)));
    assert_eq!(surf_b.pixel_at(0, 0), Some(RgbaColor::rgb(235, 245, 240)));

    // Static pins require zero periodic polling ticks!
    assert!(!mgr.needs_periodic_tick());
}

#[test]
fn rapid_wheel_zoom_coalescing_accuracy_and_large_pin_deferred_sharpen() {
    use pin_manager::{NativeWindowInput, TIMER_ID_ZOOM_SHARPEN, coalesce_native_inputs};
    use std::time::{Duration, Instant};

    // 1. Verify coalescing merges consecutive same-modifier wheel ticks and cancels opposite pairs!
    let cursor = PhysicalPoint::new(300, 240);
    let mut raw_burst = Vec::new();
    for _ in 0..8 {
        raw_burst.push(NativeWindowInput::Wheel {
            pin_id: 1,
            delta: 120,
            cursor,
            mods: KeyModifiers::default(),
            win: false,
        });
    }
    // Canceling pair on pin 2
    raw_burst.push(NativeWindowInput::Wheel {
        pin_id: 2,
        delta: 120,
        cursor,
        mods: KeyModifiers::default(),
        win: false,
    });
    raw_burst.push(NativeWindowInput::Wheel {
        pin_id: 2,
        delta: -120,
        cursor,
        mods: KeyModifiers::default(),
        win: false,
    });
    // Distinct modifier (Ctrl+Wheel) must NOT merge with plain Wheel
    raw_burst.push(NativeWindowInput::Wheel {
        pin_id: 1,
        delta: -120,
        cursor,
        mods: KeyModifiers { ctrl: true, ..Default::default() },
        win: false,
    });
    let merged = coalesce_native_inputs(raw_burst);
    assert_eq!(merged.len(), 2, "expected 1 coalesced zoom wheel + 1 Ctrl+Wheel (canceling pair dropped)");
    assert!(matches!(
        merged[0],
        NativeWindowInput::Wheel { pin_id: 1, delta: 960, .. }
    ));
    assert!(matches!(
        merged[1],
        NativeWindowInput::Wheel {
            pin_id: 1,
            delta: -120,
            mods: KeyModifiers { ctrl: true, .. },
            ..
        }
    ));

    // 2. Verify end-to-end scale accuracy + fast preview + 100ms deferred sharpen on large pin (> 512x512)!
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let large_id = mgr
        .create_image_pin(
            BgraFrame::new_solid(640, 600, RgbaColor::rgb(60, 120, 200)),
            AnnotationScene::default(),
            PhysicalRect::new(100, 100, 640, 600),
        )
        .unwrap();
    let renders_before = mgr.surface_render_count();

    // Enqueue 6 rapid +120 wheel ticks -> pump coalesces them into ONE zoom step!
    let ticks: Vec<NativeWindowInput> = (0..6)
        .map(|i| NativeWindowInput::Wheel {
            pin_id: large_id,
            delta: 120,
            cursor: PhysicalPoint::new(420 + i, 400),
            mods: KeyModifiers::default(),
            win: false,
        })
        .collect();
    mgr.enqueue_native_inputs(ticks);
    mgr.pump_native_messages();

    let expected_scale = 1.10_f32.powi(6);
    let actual_scale = mgr.pin_state(large_id).unwrap().scale;
    assert!(
        (actual_scale - expected_scale).abs() < 1e-4,
        "coalesced 6 wheel ticks must reach exact scale {expected_scale}, got {actual_scale}"
    );
    assert_eq!(
        mgr.surface_render_count(),
        renders_before,
        "wheel zoom must NOT re-composite base surface"
    );
    assert_eq!(
        mgr.pin_zoom_preview_count(large_id),
        1,
        "6 coalesced ticks should render exactly 1 fast interactive preview on >512x512 pin"
    );
    assert!(mgr.has_pending_zoom_sharpen(large_id));
    assert!(mgr.needs_periodic_tick());

    // 50ms later: still waiting for 100ms settle window
    let early = mgr.flush_pending_zoom_sharpen(Instant::now() + Duration::from_millis(40));
    assert!(early.is_empty());
    assert_eq!(mgr.pin_zoom_sharpen_count(large_id), 0);

    // 120ms later: fires ONE crisp separable bilinear sharpen pass!
    let sharpened = mgr.flush_pending_zoom_sharpen(Instant::now() + Duration::from_millis(120));
    assert_eq!(sharpened, vec![large_id]);
    assert_eq!(mgr.pin_zoom_sharpen_count(large_id), 1);
    assert!(!mgr.has_pending_zoom_sharpen(large_id));
    assert_eq!(mgr.surface_render_count(), renders_before);

    // Also verify HWND TIMER_ID_ZOOM_SHARPEN fires sharpen cleanly on next wheel zoom
    mgr.handle_pin_wheel(
        large_id,
        -240,
        PhysicalPoint::new(420, 400),
        KeyModifiers::default(),
    );
    assert!(mgr.has_pending_zoom_sharpen(large_id));
    mgr.process_native_input(NativeWindowInput::TimerTick {
        pin_id: large_id,
        timer_id: TIMER_ID_ZOOM_SHARPEN,
        dt_ms: 100,
    });
    assert!(!mgr.has_pending_zoom_sharpen(large_id));
    assert_eq!(mgr.pin_zoom_sharpen_count(large_id), 2);
    let expected_after_out = expected_scale * 0.90_f32.powi(2);
    assert!((mgr.pin_state(large_id).unwrap().scale - expected_after_out).abs() < 1e-4);

    // 3. Small pin (<= 512x512) zooms directly at crisp quality without deferred preview
    let small_id = mgr
        .create_image_pin(
            BgraFrame::new_solid(240, 180, RgbaColor::rgb(80, 140, 220)),
            AnnotationScene::default(),
            PhysicalRect::new(20, 20, 240, 180),
        )
        .unwrap();
    mgr.handle_pin_wheel(small_id, 120, PhysicalPoint::new(140, 110), KeyModifiers::default());
    assert_eq!(mgr.pin_zoom_preview_count(small_id), 0);
    assert!(!mgr.has_pending_zoom_sharpen(small_id));
}

#[test]
fn direct_screen_delta_drag_math_zero_drift_jitter_and_multisel_followers() {
    use pin_manager::{
        DirectDragFollower, DirectDragState, NativeWindowInput, compute_direct_drag_origin,
    };

    // 1. Pure direct screen-delta math across negative multi-monitor coords & 500 erratic moves!
    let start_cursor = PhysicalPoint::new(-1200, -400);
    let start_origin = PhysicalPoint::new(-1350, -520);
    let followers = vec![
        DirectDragFollower {
            pin_id: 2,
            hwnd_raw: 0x2000,
            start_origin: PhysicalPoint::new(-800, -500),
            size: (200, 150),
        },
        DirectDragFollower {
            pin_id: 3,
            hwnd_raw: 0x3000,
            start_origin: PhysicalPoint::new(100, 250),
            size: (320, 240),
        },
    ];
    let mut drag = DirectDragState::new(1, start_cursor, start_origin, (300, 200), followers);

    // Duplicate cursor sample produces None (zero redundant SetWindowPos!)
    assert_eq!(drag.step(start_cursor), None);

    let mut cur = start_cursor;
    for step in 1..=500i32 {
        let dx = ((step * 37) % 19) - 9;
        let dy = ((step * 23) % 17) - 8;
        cur = cur.offset(dx, dy);
        if let Some((origin, fmoves)) = drag.step(cur) {
            let expected = compute_direct_drag_origin(start_origin, start_cursor, cur);
            assert_eq!(origin, expected, "drift detected at step {step}");
            assert_eq!(fmoves.len(), 2);
            // Relative spacing between anchor and every follower stays invariant to the exact pixel!
            assert_eq!(fmoves[0].2.x - origin.x, -800 - (-1350));
            assert_eq!(fmoves[0].2.y - origin.y, -500 - (-520));
            assert_eq!(fmoves[1].2.x - origin.x, 100 - (-1350));
            assert_eq!(fmoves[1].2.y - origin.y, 250 - (-520));
        }
    }

    // Returning to exact start_cursor returns anchor & ALL followers to exact initial origins (0 drift!)
    let final_step = drag.step(start_cursor);
    if let Some((origin, fmoves)) = final_step {
        assert_eq!(origin, start_origin);
        assert_eq!(fmoves[0].2, PhysicalPoint::new(-800, -500));
        assert_eq!(fmoves[1].2, PhysicalPoint::new(100, 250));
    }
    assert_eq!(drag.last_origin, start_origin);
    assert_eq!(
        drag.current_follower_origins(),
        vec![
            (2, PhysicalPoint::new(-800, -500)),
            (3, PhysicalPoint::new(100, 250)),
        ]
    );

    // 2. Verify PinManager DirectDragBegin/Sync/End syncs logical rects + multi-select + Shake-to-Hide
    //    with ZERO full base surface recomposites!
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let p1 = mgr
        .create_image_pin(
            BgraFrame::new_solid(160, 120, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(100, 100, 160, 120),
        )
        .unwrap();
    let p2 = mgr
        .create_image_pin(
            BgraFrame::new_solid(160, 120, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(300, 100, 160, 120),
        )
        .unwrap();
    let renders_before = mgr.surface_render_count();

    mgr.process_native_input(NativeWindowInput::DirectDragBegin {
        pin_id: p1,
        client_pt: PointF::new(20.0, 20.0),
        screen_pt: PhysicalPoint::new(120, 120),
        mods: KeyModifiers::default(),
        win: false,
    });
    mgr.process_native_input(NativeWindowInput::DirectDragSync {
        pin_id: p1,
        screen_pt: PhysicalPoint::new(220, 190),
        new_origin: PhysicalPoint::new(200, 170),
        follower_origins: vec![(p2, PhysicalPoint::new(400, 170))],
        timestamp_ms: 100,
    });
    mgr.process_native_input(NativeWindowInput::DirectDragEnd {
        pin_id: p1,
        new_origin: PhysicalPoint::new(210, 175),
        follower_origins: vec![(p2, PhysicalPoint::new(410, 175))],
    });

    assert_eq!(mgr.pin_state(p1).unwrap().window_rect, PhysicalRect::new(210, 175, 160, 120));
    assert_eq!(mgr.pin_state(p2).unwrap().window_rect, PhysicalRect::new(410, 175, 160, 120));
    assert_eq!(
        mgr.surface_render_count(),
        renders_before,
        "direct drag begin/sync/end (including focus switch) MUST NOT recomposite base surface!"
    );
}

#[test]
fn fast_ocr_drag_selection_roi_pan_and_coord_roundtrip_avoid_base_recomposite() {
    use core_types::{ImageTransform, PinThumbnailState};
    use pin_manager::{
        NativeWindowInput, client_to_image_point, image_rect_to_client_rect,
    };

    // 1. Verify image_rect_to_client_rect is exact inverse of client_to_image_point across rotations/flips/ROI!
    let win_rect = PhysicalRect::new(50, 50, 480, 320);
    let base_rect = RectF::new(60.0, 40.0, 80.0, 24.0);
    for rot in 0..4u8 {
        for flip_h in [false, true] {
            for flip_v in [false, true] {
                let tf = ImageTransform {
                    rotation_steps: rot,
                    flip_h,
                    flip_v,
                    ..Default::default()
                };
                let thumb = PinThumbnailState::default();
                let client_r =
                    image_rect_to_client_rect(base_rect, win_rect, 300, 200, &tf, &thumb)
                        .expect("mapped client rect");
                let center_back = client_to_image_point(
                    client_r.center(),
                    win_rect,
                    300,
                    200,
                    &tf,
                    &thumb,
                );
                assert!(
                    (center_back.x - base_rect.center().x).abs() < 1.0
                        && (center_back.y - base_rect.center().y).abs() < 1.0,
                    "roundtrip mismatch rot={rot} fh={flip_h} fv={flip_v}: expected {:?}, got {:?}",
                    base_rect.center(),
                    center_back
                );
            }
        }
    }

    // 2. Verify OCR drag selection, double-click, Ctrl+A, live right-drag ROI, and Thumbnail pan
    //    NEVER trigger full base surface re-composite!
    let mut mgr = PinManager::new_headless(PinSettings::default());
    let id = mgr
        .create_image_pin(
            BgraFrame::new_solid(300, 160, RgbaColor::WHITE),
            AnnotationScene::default(),
            PhysicalRect::new(0, 0, 300, 160),
        )
        .unwrap();
    mgr.attach_ocr_result(id, sample_ocr_result());
    let renders_after_create = mgr.surface_render_count();

    // OCR drag across multiple words
    assert_eq!(
        mgr.ocr_pointer_down(id, PointF::new(20.0, 18.0), false),
        PointerOcrOutcome::StartedSelection
    );
    assert!(mgr.ocr_pointer_move(id, PointF::new(110.0, 18.0)));
    assert!(mgr.ocr_pointer_move(id, PointF::new(30.0, 45.0)));
    assert!(mgr.ocr_pointer_move(id, PointF::new(120.0, 45.0)));
    assert!(mgr.ocr_pointer_up(id, PointF::new(120.0, 45.0)).is_some());
    assert!(mgr.ocr_double_click(id, PointF::new(20.0, 18.0)));
    mgr.handle_pin_key(
        id,
        PinKey::CharA,
        KeyModifiers { ctrl: true, ..Default::default() },
    );
    let _ = mgr.apply_quick_menu_action(id, MarkupMenuAction::ClearSelection);

    assert_eq!(
        mgr.surface_render_count(),
        renders_after_create,
        "OCR drag selection, double-click, Ctrl+A, and ClearSelection MUST NOT recomposite base image!"
    );
    assert!(mgr.pin_overlay_repaint_count(id) >= 6);

    // Live Right-Drag ROI box over 10 moves -> ZERO base recomposites during drag!
    mgr.process_native_input(NativeWindowInput::RightButtonDown {
        pin_id: id,
        client_pt: PointF::new(20.0, 20.0),
        screen_pt: PhysicalPoint::new(20, 20),
        mods: KeyModifiers::default(),
        win: false,
    });
    for step in 1..=10 {
        let pt = PointF::new(20.0 + step as f32 * 14.0, 20.0 + step as f32 * 8.0);
        mgr.process_native_input(NativeWindowInput::PointerMove {
            pin_id: id,
            client_pt: pt,
            screen_pt: PhysicalPoint::new(pt.x as i32, pt.y as i32),
            mods: KeyModifiers::default(),
            win: false,
        });
    }
    assert_eq!(
        mgr.surface_render_count(),
        renders_after_create,
        "live right-drag ROI box updates MUST NOT recomposite base image!"
    );

    // Commit ROI into Thumbnail mode, then pan 15 times + ContentOnlyFixedWindow wheel zoom!
    let mut s = mgr.settings().clone();
    s.thumbnail_scale_mode = ThumbnailScaleMode::ContentOnlyFixedWindow;
    mgr.update_settings(s);
    mgr.process_native_input(NativeWindowInput::RightButtonUp {
        pin_id: id,
        client_pt: PointF::new(160.0, 100.0),
        screen_pt: PhysicalPoint::new(160, 100),
        mods: KeyModifiers::default(),
        win: false,
    });
    let renders_after_roi_commit = mgr.surface_render_count();

    for _ in 0..15 {
        assert!(mgr.pan_pin_thumbnail(id, 3.0, 2.0));
    }
    mgr.handle_pin_wheel(id, 120, PhysicalPoint::new(80, 50), KeyModifiers::default());
    assert_eq!(
        mgr.surface_render_count(),
        renders_after_roi_commit,
        "Thumbnail ROI panning and ContentOnlyFixedWindow zoom MUST NOT recomposite base image!"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn native_win32_focus_border_fast_path_wheel_coalescing_and_dib_reuse() {
    use pin_manager::{TIMER_ID_ZOOM_SHARPEN, NativeWindowInput};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_MOUSEWHEEL};

    let mut mgr = PinManager::new(PinSettings::default());
    let p1 = mgr
        .create_image_pin(
            BgraFrame::new_solid(600, 600, RgbaColor::rgb(64, 156, 255)),
            AnnotationScene::default(),
            PhysicalRect::new(80, 80, 600, 600),
        )
        .unwrap();
    let p2 = mgr
        .create_image_pin(
            BgraFrame::new_solid(600, 600, RgbaColor::rgb(255, 140, 64)),
            AnnotationScene::default(),
            PhysicalRect::new(720, 80, 600, 600),
        )
        .unwrap();
    let renders_after_create = mgr.surface_render_count();

    // 1. Switch focus 10 times on real Win32 layered HWNDs -> 0 base recomposites!
    for i in 0..10 {
        mgr.set_focused_pin(Some(if i % 2 == 0 { p1 } else { p2 }));
    }
    assert_eq!(
        mgr.surface_render_count(),
        renders_after_create,
        "native Win32 focus switches must repaint ONLY the 2px perimeter DIB without base recomposite!"
    );

    // 2. Send 6 rapid real WM_MOUSEWHEEL (+120) messages directly to p1's HWND!
    let p1_hwnd = HWND(mgr.pin_hwnd(p1).unwrap() as *mut core::ffi::c_void);
    let wp = WPARAM((120u16 as usize) << 16);
    let lp = LPARAM(((380i16 as u16 as isize) << 16) | (380i16 as u16 as isize));
    for _ in 0..6 {
        unsafe {
            let _ = SendMessageW(p1_hwnd, WM_MOUSEWHEEL, Some(wp), Some(lp));
        }
    }
    mgr.pump_native_messages();
    let expected_scale = 1.10_f32.powi(6);
    assert!(
        (mgr.pin_state(p1).unwrap().scale - expected_scale).abs() < 1e-4,
        "6 Win32 WM_MOUSEWHEEL messages must coalesce cleanly to exact final scale"
    );
    assert_eq!(mgr.pin_zoom_preview_count(p1), 1);
    assert!(mgr.has_pending_zoom_sharpen(p1));
    assert_eq!(mgr.surface_render_count(), renders_after_create);

    // Fire deferred sharpen timer -> crisp separable bilinear pass, still 0 base recomposites!
    mgr.process_native_input(NativeWindowInput::TimerTick {
        pin_id: p1,
        timer_id: TIMER_ID_ZOOM_SHARPEN,
        dt_ms: 100,
    });
    assert!(!mgr.has_pending_zoom_sharpen(p1));
    assert_eq!(mgr.pin_zoom_sharpen_count(p1), 1);
    assert_eq!(mgr.surface_render_count(), renders_after_create);

    // 3. Direct NativePinWindow DIB headroom reuse across incremental zoom + fast overlays!
    let mut win = NativePinWindow::create(
        8888,
        PhysicalRect::new(60, 60, 200, 160),
        true,
        false,
        false,
        TransparencyHitMode::AcceptMouse,
        false,
        PinRuntimeMode::NativeWin32,
        std::sync::Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::new())),
    )
    .unwrap();
    let content = BgraFrame::new_solid(200, 160, RgbaColor::rgb(40, 120, 220));
    let r0 = PhysicalRect::new(60, 60, 200, 160);
    win.present_surface_with_border(&content, r0, 1.0, true, Some((RgbaColor::BRAND_BLUE, 2)), &[], None, true);
    assert_eq!(win.dib_alloc_count(), 1);

    // Fast border-only repaint & OCR overlay & ROI overlay allocate ZERO new DIBs!
    assert!(win.repaint_border_only_fast(&content, None, r0, 1.0, false, None, None));
    assert!(win.repaint_border_only_fast(&content, None, r0, 1.0, false, None, Some((RgbaColor::rgb(255, 140, 0), 2))));
    assert!(win.present_ocr_overlay_fast(r0, 1.0, &[RectF::new(10.0, 10.0, 60.0, 20.0)], None, Some((RgbaColor::BRAND_BLUE, 2))));
    assert!(win.present_ocr_overlay_fast(r0, 1.0, &[], None, Some((RgbaColor::BRAND_BLUE, 2))));
    assert!(win.present_roi_drag_overlay_fast(r0, 1.0, Some(RectF::new(20.0, 20.0, 100.0, 80.0)), Some((RgbaColor::BRAND_BLUE, 2))));
    assert!(win.present_roi_drag_overlay_fast(r0, 1.0, None, Some((RgbaColor::BRAND_BLUE, 2))));
    assert_eq!(
        win.dib_alloc_count(),
        1,
        "border-only, OCR overlay, and ROI drag overlay fast paths must allocate ZERO new DIBs!"
    );

    // Zoom-in headroom reuses the DIB across consecutive small growth/shrink steps!
    win.present_surface_zoom_with_border(&content, None, PhysicalRect::new(60, 60, 220, 176), 1.0, false, false, None, None, &[], None, true);
    let allocs_after_grow = win.dib_alloc_count();
    assert_eq!(allocs_after_grow, 2);
    // +10% more fits inside the 25% headroom -> ZERO new CreateDIBSection!
    win.present_surface_zoom_with_border(&content, None, PhysicalRect::new(60, 60, 240, 192), 1.0, false, false, None, None, &[], None, true);
    // Zooming back down also fits inside headroom -> ZERO new CreateDIBSection!
    win.present_surface_zoom_with_border(&content, None, PhysicalRect::new(60, 60, 210, 168), 1.0, true, false, None, None, &[], None, true);
    assert_eq!(
        win.dib_alloc_count(),
        allocs_after_grow,
        "headroom CachedDib must reuse HBITMAP across consecutive zoom-in and zoom-out steps!"
    );
    win.destroy();
    mgr.destroy_all();
}
