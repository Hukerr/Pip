//! Comprehensive unit & live-machine integration tests for `screen-recorder`.

use core_types::{
    AudioMixConfig, BgraFrame, CropRect, FpsPreset, InputEventKind, KeyCategory, KeyOverlayStyle,
    MouseOverlayStyle, PhysicalPoint, PhysicalRect, PlaybackSpeed, ProgressOverlayKind,
    ProgressOverlayStyle, RecordedInputEvent, RecordedMouseButton, RecordingExportOptions,
    RecordingFormat, RecordingMode, RecordingQuality, RecordingSessionConfig, RgbaColor, RgbaFrame,
    TrimRange, WebcamOverlayConfig, WebcamShape,
};
use screen_recorder::{
    classify_key_event, composite_recording_frame, encode_animated_webp_frames, encode_apng_frames,
    encode_gif_frames, enumerate_webcams, mix_audio_tracks, probe_hardware_h264_encoders,
    FrameCompositeParams, InputEventHook, Mp4SinkEncoder, RecordedClip, RecordingSession,
    WasapiAudioCapture, TARGET_SAMPLE_RATE,
};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("swiftpin_rec_test_{prefix}_{ts}_{seq}"));
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Build an animated BGRA frame with a colored background and a moving bright box.
fn make_animated_bgra(width: u32, height: u32, frame_idx: u32, bg: RgbaColor) -> BgraFrame {
    let mut bytes = vec![0u8; (width * height * 4) as usize];
    let box_x = ((frame_idx * 10) % width.saturating_sub(20).max(1)) as u32;
    let box_y = ((frame_idx * 6) % height.saturating_sub(20).max(1)) as u32;

    for y in 0..height {
        for x in 0..width {
            let off = ((y * width + x) * 4) as usize;
            let in_box = x >= box_x && x < box_x + 18 && y >= box_y && y < box_y + 18;
            if in_box {
                bytes[off] = 40; // B
                bytes[off + 1] = 220; // G
                bytes[off + 2] = 250; // R
                bytes[off + 3] = 255; // A
            } else {
                bytes[off] = bg.b;
                bytes[off + 1] = bg.g;
                bytes[off + 2] = bg.r;
                bytes[off + 3] = bg.a;
            }
        }
    }
    BgraFrame::from_vec(width, height, width * 4, bytes).expect("valid bgra frame")
}

/// Build a synthetic RGBA frame with a static background and a moving 16x16 square.
fn make_delta_rgba(width: u32, height: u32, box_x: u32, box_y: u32, square: RgbaColor) -> RgbaFrame {
    let mut bytes = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let off = ((y * width + x) * 4) as usize;
            let in_sq = x >= box_x && x < box_x + 16 && y >= box_y && y < box_y + 16;
            let c = if in_sq {
                square
            } else {
                RgbaColor::rgb(28, 34, 48)
            };
            bytes[off] = c.r;
            bytes[off + 1] = c.g;
            bytes[off + 2] = c.b;
            bytes[off + 3] = c.a;
        }
    }
    RgbaFrame::from_vec(width, height, width * 4, bytes).expect("valid rgba frame")
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn live_probe_hardware_h264_encoders() {
    let encoders = probe_hardware_h264_encoders();
    println!("Detected MF H.264 encoders ({}): {:?}", encoders.len(), encoders);
    assert!(
        !encoders.is_empty(),
        "expected at least one Windows Media Foundation H.264 encoder on this machine"
    );
    // Verify none of the returned names are empty whitespace.
    for name in &encoders {
        assert!(!name.trim().is_empty());
    }
}

#[test]
fn live_mp4_sink_encoder_video_and_aac_audio() {
    let dir = TempDirGuard(unique_temp_dir("mp4_av"));
    let mp4_path = dir.0.join("synthetic_av.mp4");

    let width = 160u32;
    let height = 96u32;
    let fps = 24u32;
    let frame_dur_hns: i64 = 10_000_000 / (fps as i64);

    let mut enc = Mp4SinkEncoder::create(&mp4_path, width, height, fps, 1_500_000, true, true)
        .expect("Mp4SinkEncoder::create with HW+fallback and AAC audio");

    for i in 0..18u32 {
        let bg = RgbaColor::rgb((20 + i * 8) as u8, 40, (180 - i * 4) as u8);
        let frame = make_animated_bgra(width, height, i, bg);
        enc.write_video_frame_bgra(&frame.data, (i as i64) * frame_dur_hns, frame_dur_hns)
            .expect("write video frame");
    }

    // 750 ms stereo sine wave (440 Hz L, 880 Hz R) at 48 kHz.
    let audio_frames = (TARGET_SAMPLE_RATE as usize * 3) / 4;
    let mut pcm = Vec::with_capacity(audio_frames * 2);
    for n in 0..audio_frames {
        let t = n as f32 / TARGET_SAMPLE_RATE as f32;
        pcm.push(0.25 * (2.0 * std::f32::consts::PI * 440.0 * t).sin());
        pcm.push(0.25 * (2.0 * std::f32::consts::PI * 880.0 * t).sin());
    }
    enc.write_audio_pcm_f32(&pcm, 0)
        .expect("write AAC audio PCM");
    enc.finish().expect("finalize MP4");

    let data = std::fs::read(&mp4_path).expect("read output mp4");
    assert!(data.len() > 1024, "MP4 too small: {} bytes", data.len());
    assert_eq!(&data[4..8], b"ftyp", "missing ISO BMFF ftyp box header");
    assert!(contains_bytes(&data, b"moov"), "missing moov atom");

    // Also test software-only path with odd dimensions (auto-padded to even for H.264).
    let odd_path = dir.0.join("odd_sw.mp4");
    let mut sw_enc = Mp4SinkEncoder::create(&odd_path, 161, 91, 24, 900_000, false, false)
        .expect("SW Mp4SinkEncoder with odd dims");
    assert!(!sw_enc.is_hardware_accelerated());
    for i in 0..6u32 {
        let frame = make_animated_bgra(161, 91, i, RgbaColor::rgb(30, 60, 90));
        sw_enc
            .write_video_frame_bgra(&frame.data, (i as i64) * frame_dur_hns, frame_dur_hns)
            .expect("write odd video frame");
    }
    sw_enc.finish().expect("finalize SW odd MP4");
    let odd_data = std::fs::read(&odd_path).expect("read odd mp4");
    assert!(odd_data.len() > 512);
    assert_eq!(&odd_data[4..8], b"ftyp");
}

#[test]
fn live_wasapi_dual_track_capture_smoke() {
    let cap = WasapiAudioCapture::start(AudioMixConfig::default())
        .expect("WasapiAudioCapture::start should never fail");
    assert_eq!(cap.sample_rate(), TARGET_SAMPLE_RATE);
    std::thread::sleep(Duration::from_millis(40));
    cap.set_paused(true);
    std::thread::sleep(Duration::from_millis(20));
    cap.set_paused(false);
    std::thread::sleep(Duration::from_millis(20));
    let (sys_pcm, mic_pcm, rate) = cap.stop();
    assert_eq!(rate, 48_000);
    // Samples are interleaved stereo pairs.
    assert_eq!(sys_pcm.len() % 2, 0);
    assert_eq!(mic_pcm.len() % 2, 0);
}

#[test]
fn mix_audio_tracks_volume_mute_and_soft_clip() {
    let sys = [0.25f32, -0.25, 0.9, -0.9, 0.5, 0.5];
    let mic = [0.25f32, 0.25, 0.9, -0.9];

    // 1. Unity mix within linear region (|x| <= 0.8) & soft-clipping on loud sum (1.8 -> (0.8, 1.0)).
    let cfg = AudioMixConfig::default();
    let mixed = mix_audio_tracks(&sys, &mic, &cfg);
    assert_eq!(mixed.len(), sys.len());
    assert!((mixed[0] - 0.5).abs() < 1e-5);
    assert!(mixed[1].abs() < 1e-5);
    assert!(mixed[2] > 0.95 && mixed[2] < 1.0, "soft clip expected in (0.95, 1.0), got {}", mixed[2]);
    assert!(mixed[3] < -0.95 && mixed[3] > -1.0, "soft clip expected in (-1.0, -0.95), got {}", mixed[3]);
    // Tail where mic ended still carries system track.
    assert!((mixed[4] - 0.5).abs() < 1e-5);

    // 2. Independent mute flags & 2.0x boost.
    let sys_muted = AudioMixConfig {
        system_muted: true,
        mic_muted: false,
        mic_volume: 2.0,
        ..AudioMixConfig::default()
    };
    let only_mic = mix_audio_tracks(&sys, &mic, &sys_muted);
    assert!((only_mic[0] - 0.5).abs() < 1e-5);
    assert!((only_mic[1] - 0.5).abs() < 1e-5);
    assert!(only_mic[4].abs() < 1e-5);

    let both_muted = AudioMixConfig {
        system_muted: true,
        mic_muted: true,
        ..AudioMixConfig::default()
    };
    let silent = mix_audio_tracks(&sys, &mic, &both_muted);
    assert!(silent.iter().all(|&s| s == 0.0));
}

#[test]
fn encode_gif_dirty_rect_delta_and_progress_overlay() {
    let w = 120u32;
    let h = 80u32;
    let f0 = make_delta_rgba(w, h, 8, 12, RgbaColor::rgb(255, 80, 60));
    let f1 = make_delta_rgba(w, h, 8, 12, RgbaColor::rgb(255, 80, 60)); // identical -> coalesced!
    let f2 = make_delta_rgba(w, h, 24, 12, RgbaColor::rgb(60, 220, 120)); // small dirty patch
    let f3 = make_delta_rgba(w, h, 40, 12, RgbaColor::rgb(60, 140, 255)); // small dirty patch

    let frames = vec![(f0, 5u16), (f1, 5u16), (f2, 5u16), (f3, 5u16)];

    // 1. Without progress bar: verify dirty-rect cropping AND identical-frame coalescing.
    let gif_bytes =
        encode_gif_frames(&frames, RecordingQuality::Standard, None).expect("encode GIF");
    assert!(gif_bytes.len() > 64);
    assert_eq!(&gif_bytes[0..6], b"GIF89a");

    let mut decoder = gif::DecodeOptions::new()
        .read_info(Cursor::new(&gif_bytes))
        .expect("decode GIF header");
    assert_eq!(decoder.width(), w as u16);
    assert_eq!(decoder.height(), h as u16);

    let mut decoded_frames = Vec::new();
    while let Some(fr) = decoder.read_next_frame().expect("read GIF frame") {
        decoded_frames.push((fr.left, fr.top, fr.width, fr.height, fr.delay));
    }
    // Frame 0 + Frame 1 coalesced into 1 frame with delay 10cs, plus 2 delta frames = 3 total!
    assert_eq!(decoded_frames.len(), 3, "expected identical frame coalescing");
    assert_eq!(decoded_frames[0], (0, 0, w as u16, h as u16, 10));
    // Delta frames should be strictly smaller than full 120x80 canvas!
    assert!(
        decoded_frames[1].2 < w as u16 && decoded_frames[1].3 < h as u16,
        "expected dirty-rect sub-frame, got {:?}",
        decoded_frames[1]
    );
    assert!(
        decoded_frames[2].2 < w as u16 && decoded_frames[2].3 < h as u16,
        "expected dirty-rect sub-frame, got {:?}",
        decoded_frames[2]
    );

    // 2. With ProgressBar and CountdownText overlays (Light & Original presets).
    let bar_style = ProgressOverlayStyle {
        kind: ProgressOverlayKind::ProgressBar,
        size: 6.0,
        foreground: RgbaColor::BRAND_BLUE,
        background: RgbaColor::rgba(0, 0, 0, 200),
    };
    let gif_bar = encode_gif_frames(&frames, RecordingQuality::Light, Some(&bar_style))
        .expect("encode GIF with progress bar");
    assert_eq!(&gif_bar[0..6], b"GIF89a");

    let countdown_style = ProgressOverlayStyle {
        kind: ProgressOverlayKind::CountdownText,
        size: 14.0,
        foreground: RgbaColor::WHITE,
        background: RgbaColor::rgba(0, 0, 0, 200),
    };
    let gif_cd = encode_gif_frames(&frames, RecordingQuality::Original, Some(&countdown_style))
        .expect("encode GIF with countdown text");
    assert_eq!(&gif_cd[0..6], b"GIF89a");
}

#[test]
fn encode_animated_webp_spec_and_roundtrip_decode() {
    let w = 64u32;
    let h = 48u32;
    let f0 = make_delta_rgba(w, h, 4, 4, RgbaColor::rgb(255, 0, 0));
    let f1 = make_delta_rgba(w, h, 20, 4, RgbaColor::rgb(0, 255, 0));
    let f2 = make_delta_rgba(w, h, 36, 16, RgbaColor::rgb(0, 128, 255));
    let f3 = f2.clone(); // unchanged frame exercises minimal delta patch

    let input = vec![(f0.clone(), 40u32), (f1.clone(), 60u32), (f2.clone(), 80u32), (f3.clone(), 100u32)];
    let webp = encode_animated_webp_frames(&input).expect("encode animated WebP");

    assert_eq!(&webp[0..4], b"RIFF");
    assert_eq!(&webp[8..12], b"WEBP");
    assert_eq!(&webp[12..16], b"VP8X");
    assert_eq!(webp[20], 0x12, "VP8X flags must set ANIM (0x02) + ALPHA (0x10)");
    assert!(contains_bytes(&webp, b"ANIM"));
    assert!(contains_bytes(&webp, b"ANMF"));
    assert!(contains_bytes(&webp, b"VP8L"));

    // Round-trip decode using image-webp's spec decoder!
    let mut dec = image_webp::WebPDecoder::new(Cursor::new(&webp)).expect("WebPDecoder::new");
    assert!(dec.is_animated());
    assert!(dec.has_alpha());
    assert_eq!(dec.dimensions(), (w, h));
    assert_eq!(dec.num_frames(), 4);
    assert_eq!(dec.loop_duration(), 40 + 60 + 80 + 100);

    let mut buf = vec![0u8; (w * h * 4) as usize];
    for (expected_frame, expected_delay) in &input {
        let dur = dec.read_frame(&mut buf).expect("read_frame");
        assert_eq!(dur, *expected_delay);
        assert_eq!(
            buf.as_slice(),
            expected_frame.data.as_ref(),
            "lossless animated WebP frame must round-trip pixel-for-pixel"
        );
    }
}

#[test]
fn encode_apng_spec_chunks_and_roundtrip_decode() {
    let w = 48u32;
    let h = 36u32;
    let frames = vec![
        (make_delta_rgba(w, h, 2, 2, RgbaColor::rgb(255, 60, 60)), 50u32),
        (make_delta_rgba(w, h, 14, 8, RgbaColor::rgb(60, 255, 60)), 75u32),
        (make_delta_rgba(w, h, 26, 14, RgbaColor::rgb(60, 60, 255)), 100u32),
    ];

    let apng = encode_apng_frames(&frames).expect("encode APNG");
    assert_eq!(&apng[0..8], b"\x89PNG\r\n\x1a\n");
    assert!(contains_bytes(&apng, b"acTL"), "APNG missing acTL chunk");
    assert!(contains_bytes(&apng, b"fcTL"), "APNG missing fcTL chunk");
    assert!(contains_bytes(&apng, b"fdAT"), "APNG missing fdAT chunk");

    let decoder = png::Decoder::new(Cursor::new(&apng));
    let mut reader = decoder.read_info().expect("APNG read_info");
    let actl = reader
        .info()
        .animation_control()
        .expect("animation_control present");
    assert_eq!(actl.num_frames, 3);
    assert_eq!(actl.num_plays, 0);

    let mut frame_buf = vec![0u8; reader.output_buffer_size().unwrap()];
    for (expected, _) in &frames {
        let info = reader.next_frame(&mut frame_buf).expect("next APNG frame");
        assert_eq!((info.width, info.height), (w, h));
        assert_eq!(&frame_buf[..info.buffer_size()], expected.data.as_ref());
    }
}

#[test]
fn pro_rec_hud_composite_crop_mouse_keys_webcam_and_progress() {
    // Verify all 4 keystroke categories.
    assert_eq!(classify_key_event(0x41, false, false, false, false), ("A".into(), KeyCategory::Alphanumeric));
    assert_eq!(classify_key_event(0x11, true, false, false, false), ("Ctrl".into(), KeyCategory::Modifier));
    assert_eq!(classify_key_event(0x43, true, false, false, false), ("Ctrl+C".into(), KeyCategory::ShortcutCombo));
    assert_eq!(classify_key_event(0x74, false, false, false, false), ("F5".into(), KeyCategory::FunctionOther));

    // Negative multi-monitor origin test (-1920, -1080).
    let origin = PhysicalPoint::new(-1920, -1080);
    let base = RgbaFrame::new_solid(240, 160, RgbaColor::rgb(20, 24, 30));

    let events = vec![
        RecordedInputEvent {
            timestamp_ms: 100,
            kind: InputEventKind::MouseMove {
                pos: PhysicalPoint::new(-1920 + 60, -1080 + 50),
            },
        },
        RecordedInputEvent {
            timestamp_ms: 140,
            kind: InputEventKind::MouseButton {
                pos: PhysicalPoint::new(-1920 + 70, -1080 + 60),
                button: RecordedMouseButton::Left,
                pressed: true,
            },
        },
        RecordedInputEvent {
            timestamp_ms: 160,
            kind: InputEventKind::MouseWheel {
                pos: PhysicalPoint::new(-1920 + 70, -1080 + 60),
                delta_x: 0,
                delta_y: 120,
            },
        },
        // Consecutive chars -> merged into one pill "HI"
        RecordedInputEvent {
            timestamp_ms: 120,
            kind: InputEventKind::KeyPress {
                vk_code: 0x48,
                label: "H".into(),
                category: KeyCategory::Alphanumeric,
            },
        },
        RecordedInputEvent {
            timestamp_ms: 150,
            kind: InputEventKind::KeyPress {
                vk_code: 0x49,
                label: "I".into(),
                category: KeyCategory::Alphanumeric,
            },
        },
        RecordedInputEvent {
            timestamp_ms: 180,
            kind: InputEventKind::KeyPress {
                vk_code: 0x43,
                label: "Ctrl+C".into(),
                category: KeyCategory::ShortcutCombo,
            },
        },
    ];

    // Dual Webcam PiP (Camera 1 = Rect rotated 90 deg, Camera 2 = Circle mirrored + panned).
    let cam1_frame = RgbaFrame::new_solid(32, 24, RgbaColor::rgb(230, 40, 40));
    let cam2_frame = RgbaFrame::new_solid(32, 32, RgbaColor::rgb(40, 220, 80));
    let webcams = vec![
        (
            WebcamOverlayConfig {
                device_id: "cam1".into(),
                enabled: true,
                bounds: PhysicalRect::new(20, 20, 40, 30),
                shape: WebcamShape::Rectangle { corner_radius: 4.0 },
                rotation_steps: 1,
                mirror_horizontal: false,
                border_width: 2.0,
                border_color: RgbaColor::WHITE,
            },
            cam1_frame,
        ),
        (
            WebcamOverlayConfig {
                device_id: "cam2".into(),
                enabled: true,
                bounds: PhysicalRect::new(150, 20, 44, 44),
                shape: WebcamShape::Circle {
                    pan_x: 0.2,
                    pan_y: -0.1,
                },
                rotation_steps: 0,
                mirror_horizontal: true,
                border_width: 2.0,
                border_color: RgbaColor::BRAND_BLUE,
            },
            cam2_frame,
        ),
    ];

    let crop = CropRect::new(10, 10, 200, 140);
    let mouse_style = MouseOverlayStyle::default();
    let key_style = KeyOverlayStyle::default();
    let progress_style = ProgressOverlayStyle {
        kind: ProgressOverlayKind::ProgressBar,
        size: 6.0,
        foreground: RgbaColor::BRAND_BLUE,
        background: RgbaColor::rgba(0, 0, 0, 200),
    };

    let params = FrameCompositeParams {
        capture_origin: origin,
        crop: Some(crop),
        timestamp_ms: 200,
        export_elapsed_ms: 500,
        export_total_ms: 1000,
        events: &events,
        mouse_style: &mouse_style,
        key_style: &key_style,
        progress_style: &progress_style,
        webcams: &webcams,
    };

    let out = composite_recording_frame(&base, &params);
    assert_eq!((out.width, out.height), (200, 140));

    // Camera 1 center in cropped space: (20-10 + 20, 20-10 + 15) = (30, 25) -> bright red.
    let c1 = out.pixel_at(30, 25).unwrap();
    assert!(c1.r > 200 && c1.g < 80, "cam1 rect PiP missing: {c1:?}");

    // Camera 2 circle center in cropped space: (150-10 + 22, 20-10 + 22) = (162, 32) -> bright green.
    let c2 = out.pixel_at(162, 32).unwrap();
    assert!(c2.g > 180 && c2.r < 80, "cam2 circle PiP missing: {c2:?}");

    // Corner outside Camera 2's circular mask stays background dark gray.
    let c2_corner = out.pixel_at(141, 11).unwrap();
    assert_eq!(c2_corner, RgbaColor::rgb(20, 24, 30));

    // Progress bar at bottom left (50% filled) should be brand blue.
    let bar_left = out.pixel_at(20, 137).unwrap();
    assert_eq!(bar_left, RgbaColor::BRAND_BLUE);

    // Click ripple & cursor around local (60, 50) should modify pixels from background.
    let mut click_region_changed = false;
    for y in 40..75 {
        for x in 45..85 {
            if out.pixel_at(x, y).unwrap() != RgbaColor::rgb(20, 24, 30) {
                click_region_changed = true;
                break;
            }
        }
    }
    assert!(click_region_changed, "mouse cursor / click ripple not drawn");

    // Keystroke pill badges near bottom center should modify pixels above the progress bar.
    let mut key_region_changed = false;
    for y in 95..130 {
        for x in 40..160 {
            if out.pixel_at(x, y).unwrap() != RgbaColor::rgb(20, 24, 30) {
                key_region_changed = true;
                break;
            }
        }
    }
    assert!(key_region_changed, "keystroke overlay pill badges not drawn");
}

#[test]
fn pro_recording_session_export_trim_speed_crop_overlays_and_crash_recovery() {
    let dir = TempDirGuard(unique_temp_dir("session_e2e"));
    let recovery_root = dir.0.join("recovery");

    let region = PhysicalRect::new(-1920, 0, 120, 90);
    let cfg = RecordingSessionConfig {
        mode: RecordingMode::Normal,
        region,
        fps: FpsPreset::Custom(10), // 100 ms/frame
        delay_secs: 0,
        audio: AudioMixConfig {
            record_system_audio: false,
            record_microphone: false,
            ..AudioMixConfig::default()
        },
        record_mouse_events: false,
        record_key_events: false,
        webcams: Vec::new(),
        use_hardware_encoder: true,
        quick_quality: RecordingQuality::Standard,
    };

    let mut session =
        RecordingSession::start(cfg, recovery_root.clone()).expect("start Normal session");

    // Attach a live annotation marker in top-left corner (`边录边标注`).
    let mut annot_bytes = vec![0u8; 120 * 90 * 4];
    for y in 2..10 {
        for x in 2..10 {
            let off = (y * 120 + x) * 4;
            annot_bytes[off..off + 4].copy_from_slice(&[255, 255, 0, 255]);
        }
    }
    session.set_live_annotation_overlay(RgbaFrame::from_vec(120, 90, 120 * 4, annot_bytes));

    // Push 11 frames spanning 0..=1000 ms on active timeline, exercising a real 60 ms wall-clock
    // pause gap after frame 5 so pause-gap subtraction is verified end-to-end.
    let mut wall_pause_offset = 0u64;
    for i in 0..11u64 {
        let bg = RgbaColor::rgb((20 + i * 20) as u8, 40, (220 - i * 15) as u8);
        let frame = make_animated_bgra(120, 90, i as u32, bg);
        session
            .push_video_frame(frame, i * 100 + wall_pause_offset)
            .expect("push frame");
        if i == 5 {
            session.pause();
            assert!(session.is_paused());
            std::thread::sleep(Duration::from_millis(60));
            wall_pause_offset = 60;
            // Pushed while paused -> must be dropped!
            let dropped = make_animated_bgra(120, 90, 99, RgbaColor::WHITE);
            session
                .push_video_frame(dropped, 550)
                .expect("paused push ignored");
            session.resume();
            assert!(!session.is_paused());
        }
    }
    assert_eq!(session.recorded_frame_count(), 11);

    // Push synthetic mouse click + keystroke events inside the trimmed window (200..=800ms),
    // passing raw wall-clock timestamps (offset by the 60ms pause).
    session.push_input_event(RecordedInputEvent {
        timestamp_ms: 400 + wall_pause_offset,
        kind: InputEventKind::MouseButton {
            pos: PhysicalPoint::new(-1920 + 50, 40),
            button: RecordedMouseButton::Left,
            pressed: true,
        },
    });
    session.push_input_event(RecordedInputEvent {
        timestamp_ms: 420 + wall_pause_offset,
        kind: InputEventKind::KeyPress {
            vk_code: 0x53,
            label: "Ctrl+S".into(),
            category: KeyCategory::ShortcutCombo,
        },
    });

    let clip = session.stop_to_playback().expect("stop_to_playback");
    assert_eq!(clip.manifest.frame_count, 11);
    assert_eq!(clip.events.len(), 2);

    // Verify timestamps across all 11 frames are strictly increasing and pause gap was excluded.
    let mut prev_ts = None;
    for idx in 0..11 {
        let (ts, _) = clip.read_frame(idx).expect("read_frame").expect("frame");
        if let Some(p) = prev_ts {
            assert!(
                ts > p,
                "frame {idx} timestamp {ts} must be strictly greater than previous {p}"
            );
        }
        prev_ts = Some(ts);
    }
    let (ts5, _) = clip.read_frame(5).unwrap().unwrap();
    let (ts6, _) = clip.read_frame(6).unwrap().unwrap();
    // Raw wall gap between frame 5 (500ms) and frame 6 (660ms) was 160ms, minus >=60ms pause -> <=105ms!
    assert!(
        ts6.saturating_sub(ts5) <= 110,
        "expected pause gap to be subtracted between frame 5 ({ts5}) and frame 6 ({ts6})"
    );

    // Verify live annotation was baked into frame 0.
    let (_, f0_rgba) = clip.read_frame(0).expect("read_frame").expect("frame 0");
    assert_eq!(f0_rgba.pixel_at(5, 5), Some(RgbaColor::rgb(255, 255, 0)));

    // Verify Crash Recovery discovery finds this manifest and restores events!
    let recovered = RecordingSession::recover_crashed_sessions(&recovery_root);
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].session_id, clip.manifest.session_id);
    assert_eq!(recovered[0].frame_count, 11);

    let reopened = RecordedClip::from_recovery_manifest(recovered[0].clone())
        .expect("reopen recovered clip");
    assert_eq!(reopened.events.len(), 2);

    // Export options exercising ALL [PRO] features: Trim 200..800ms, 2.0x speed, Spatial Crop 80x60,
    // Mouse + Keystroke + Progress overlays!
    let base_opts = RecordingExportOptions {
        format: RecordingFormat::Gif,
        quality: RecordingQuality::Standard,
        trim: Some(TrimRange {
            start_ms: 200,
            end_ms: 800,
        }),
        crop: Some(CropRect::new(16, 12, 80, 60)),
        speed: PlaybackSpeed::new(2.0),
        audio: AudioMixConfig::default(),
        mouse_overlay: MouseOverlayStyle::default(),
        key_overlay: KeyOverlayStyle::default(),
        progress_overlay: ProgressOverlayStyle {
            kind: ProgressOverlayKind::ProgressBar,
            size: 4.0,
            foreground: RgbaColor::BRAND_BLUE,
            background: RgbaColor::rgba(0, 0, 0, 180),
        },
        show_webcam_overlay: true,
    };

    // 1. Export GIF and verify cropped dims + trimmed/2x-sped duration.
    let gif_out = dir.0.join("trimmed_2x.gif");
    reopened.export(&gif_out, &base_opts).expect("export GIF");
    let gif_bytes = std::fs::read(&gif_out).unwrap();
    assert_eq!(&gif_bytes[0..6], b"GIF89a");
    let mut dec = gif::DecodeOptions::new()
        .read_info(Cursor::new(&gif_bytes))
        .unwrap();
    assert_eq!((dec.width(), dec.height()), (80, 60));
    let mut total_delay_cs = 0u32;
    let mut gif_frame_count = 0usize;
    while let Some(fr) = dec.read_next_frame().unwrap() {
        total_delay_cs += u32::from(fr.delay);
        gif_frame_count += 1;
    }
    // 600ms trimmed span at 2.0x speed -> ~350ms (35 cs), definitely < 50 cs and >= 25 cs.
    assert!(gif_frame_count >= 5, "expected trimmed frames, got {gif_frame_count}");
    assert!(
        (25..=50).contains(&total_delay_cs),
        "expected ~35cs total duration at 2.0x speed, got {total_delay_cs}cs"
    );

    // 2. Export Animated WebP.
    let webp_out = dir.0.join("trimmed_2x.webp");
    let mut webp_opts = base_opts.clone();
    webp_opts.format = RecordingFormat::Webp;
    reopened.export(&webp_out, &webp_opts).expect("export WebP");
    let webp_bytes = std::fs::read(&webp_out).unwrap();
    let wdec = image_webp::WebPDecoder::new(Cursor::new(&webp_bytes)).unwrap();
    assert!(wdec.is_animated());
    assert_eq!(wdec.dimensions(), (80, 60));

    // 3. Export APNG.
    let apng_out = dir.0.join("trimmed_2x.png");
    let mut apng_opts = base_opts.clone();
    apng_opts.format = RecordingFormat::Apng;
    reopened.export(&apng_out, &apng_opts).expect("export APNG");
    let apng_bytes = std::fs::read(&apng_out).unwrap();
    assert!(contains_bytes(&apng_bytes, b"acTL"));
    assert!(contains_bytes(&apng_bytes, b"fcTL"));

    // 4. Export MP4 via Media Foundation.
    let mp4_out = dir.0.join("trimmed_2x.mp4");
    let mut mp4_opts = base_opts.clone();
    mp4_opts.format = RecordingFormat::Mp4;
    reopened.export(&mp4_out, &mp4_opts).expect("export MP4");
    let mp4_bytes = std::fs::read(&mp4_out).unwrap();
    assert!(mp4_bytes.len() > 512);
    assert_eq!(&mp4_bytes[4..8], b"ftyp");

    // 5. Cleanup spool removes manifest from recovery discovery.
    reopened.cleanup_spool().expect("cleanup spool");
    assert!(RecordingSession::recover_crashed_sessions(&recovery_root).is_empty());

    // 6. Test Quick Direct MP4 mode streaming straight to MP4.
    let quick_cfg = RecordingSessionConfig {
        mode: RecordingMode::QuickDirectMp4,
        region: PhysicalRect::new(0, 0, 128, 96),
        fps: FpsPreset::Fps24,
        delay_secs: 0,
        audio: AudioMixConfig {
            record_system_audio: false,
            record_microphone: false,
            ..AudioMixConfig::default()
        },
        record_mouse_events: false,
        record_key_events: false,
        webcams: Vec::new(),
        use_hardware_encoder: true,
        quick_quality: RecordingQuality::Light,
    };
    let mut quick_sess =
        RecordingSession::start(quick_cfg, recovery_root.clone()).expect("start QuickDirectMp4");
    for i in 0..4u64 {
        let f = make_animated_bgra(128, 96, i as u32, RgbaColor::rgb(40, 80, 120));
        quick_sess.push_video_frame(f, i * 42).expect("quick push");
    }
    // Exercise a real pause + overlapping/duplicate raw wall timestamps in QuickDirectMp4 to ensure
    // strictly increasing PTS (no duplicate timestamp_hns passed to IMFSinkWriter).
    quick_sess.pause();
    std::thread::sleep(Duration::from_millis(55));
    let ignored = make_animated_bgra(128, 96, 99, RgbaColor::WHITE);
    quick_sess
        .push_video_frame(ignored, 140)
        .expect("paused quick push ignored");
    quick_sess.resume();
    for i in 4..8u64 {
        let f = make_animated_bgra(128, 96, i as u32, RgbaColor::rgb(40, 80, 120));
        // Deliberately pass raw timestamps that would collide after pause subtraction on frame 4.
        let raw_ts = if i == 4 { 150 } else { i * 42 + 60 };
        quick_sess
            .push_video_frame(f, raw_ts)
            .expect("quick post-pause push");
    }
    let quick_clip = quick_sess.stop_to_playback().expect("stop QuickDirectMp4");
    assert_eq!(quick_clip.manifest.frame_count, 8);
    let quick_out = dir.0.join("quick_copy.mp4");
    quick_clip
        .export(&quick_out, &mp4_opts)
        .expect("export QuickDirectMp4");
    let quick_bytes = std::fs::read(&quick_out).unwrap();
    assert!(quick_bytes.len() > 512);
    assert_eq!(&quick_bytes[4..8], b"ftyp");
}

#[test]
fn live_transient_input_hook_and_webcam_enum_zero_idle() {
    // Webcam enumeration should never crash even if 0 cameras are attached.
    let _cams = enumerate_webcams();

    // Stress test: 10x immediate start->stop with ZERO sleep to verify no Win32 message-queue
    // PostThreadMessageW race / deadlock.
    for _ in 0..10 {
        let hook = InputEventHook::start(true, true).expect("install transient LL hooks");
        let _ = hook.stop();
    }

    // Transient input hook installs, pauses/resumes, and unhooks cleanly on stop.
    let hook = InputEventHook::start(true, true).expect("install transient LL hooks");
    hook.pause();
    std::thread::sleep(Duration::from_millis(15));
    hook.resume();
    hook.push_manual_event(RecordedInputEvent {
        timestamp_ms: 10,
        kind: InputEventKind::KeyPress {
            vk_code: 0x1B,
            label: "Esc".into(),
            category: KeyCategory::FunctionOther,
        },
    });
    let events = hook.stop();
    assert!(events
        .iter()
        .any(|e| matches!(&e.kind, InputEventKind::KeyPress { label, .. } if label == "Esc")));
}

#[test]
fn simulated_mid_recording_crash_recovery_and_pause_elapsed_clock() {
    let dir = TempDirGuard(unique_temp_dir("crash_sim"));
    let recovery_root = dir.0.join("recovery");

    let cfg = RecordingSessionConfig {
        mode: RecordingMode::Normal,
        region: PhysicalRect::new(0, 0, 64, 48),
        fps: FpsPreset::Fps24,
        delay_secs: 0,
        audio: AudioMixConfig {
            record_system_audio: false,
            record_microphone: false,
            ..AudioMixConfig::default()
        },
        record_mouse_events: false,
        record_key_events: false,
        webcams: Vec::new(),
        use_hardware_encoder: false,
        quick_quality: RecordingQuality::Standard,
    };

    {
        let mut session =
            RecordingSession::start(cfg, recovery_root.clone()).expect("start session");
        for i in 0..4u64 {
            let f = make_animated_bgra(64, 48, i as u32, RgbaColor::rgb(40, 50, 60));
            session.push_video_frame(f, i * 42).expect("push frame");
        }
        // Verify elapsed_ms() pauses cleanly during pause().
        session.pause();
        let at_pause = session.elapsed_ms();
        std::thread::sleep(Duration::from_millis(45));
        let while_paused = session.elapsed_ms();
        assert!(
            while_paused.abs_diff(at_pause) <= 15,
            "elapsed_ms should freeze while paused (at_pause={at_pause}, while_paused={while_paused})"
        );
        session.resume();

        // Simulate abrupt crash by dropping `session` WITHOUT calling `stop_to_playback()`!
    }

    // Recovery discovery must find the unfinished session and its frames on disk!
    let recovered = RecordingSession::recover_crashed_sessions(&recovery_root);
    assert_eq!(recovered.len(), 1, "expected 1 crashed session manifest");
    assert!(
        recovered[0].frame_count >= 1,
        "expected recovered frames > 0, got {}",
        recovered[0].frame_count
    );

    let clip =
        RecordedClip::from_recovery_manifest(recovered[0].clone()).expect("reopen crashed clip");
    let out_webp = dir.0.join("recovered_0_5x.webp");
    let opts = RecordingExportOptions {
        format: RecordingFormat::Webp,
        quality: RecordingQuality::Standard,
        trim: None,
        crop: None,
        speed: PlaybackSpeed::new(0.5),
        audio: AudioMixConfig::default(),
        mouse_overlay: MouseOverlayStyle::default(),
        key_overlay: KeyOverlayStyle::default(),
        progress_overlay: ProgressOverlayStyle::default(),
        show_webcam_overlay: true,
    };
    clip.export(&out_webp, &opts)
        .expect("export recovered clip at 0.5x");
    let bytes = std::fs::read(&out_webp).unwrap();
    let dec = image_webp::WebPDecoder::new(Cursor::new(&bytes)).unwrap();
    assert!(dec.is_animated());
    assert_eq!(dec.dimensions(), (64, 48));
}

#[test]
fn o1_random_seek_read_frame_and_read_frame_composited_overlays() {
    let dir = TempDirGuard(unique_temp_dir("o1_seek_composite"));
    let recovery_root = dir.0.join("recovery");

    let w = 200u32;
    let h = 140u32;
    let origin = PhysicalPoint::new(-1280, 100);
    let cfg = RecordingSessionConfig {
        mode: RecordingMode::Normal,
        region: PhysicalRect::new(origin.x, origin.y, w, h),
        fps: FpsPreset::Custom(20), // 50ms/frame
        delay_secs: 0,
        audio: AudioMixConfig {
            record_system_audio: false,
            record_microphone: false,
            ..AudioMixConfig::default()
        },
        record_mouse_events: false,
        record_key_events: false,
        webcams: Vec::new(),
        use_hardware_encoder: false,
        quick_quality: RecordingQuality::Standard,
    };

    let mut session =
        RecordingSession::start(cfg, recovery_root.clone()).expect("start O(1) seek session");

    // Attach a non-destructive synthetic webcam PiP override (bright red rectangle at (140, 20, 40, 30)).
    let cam_cfg = WebcamOverlayConfig {
        device_id: "virtual-cam-0".into(),
        enabled: true,
        bounds: PhysicalRect::new(140, 20, 40, 30),
        shape: WebcamShape::Rectangle { corner_radius: 2.0 },
        rotation_steps: 0,
        mirror_horizontal: false,
        border_width: 0.0,
        border_color: RgbaColor::WHITE,
    };
    let cam_frame = RgbaFrame::new_solid(40, 30, RgbaColor::rgb(240, 30, 30));
    session.set_webcam_frames_override(vec![(cam_cfg, cam_frame)]);

    // Push 12 frames with uniquely identifiable solid colors & timestamps 0, 50, 100, ..., 550 ms.
    let expected_colors: Vec<RgbaColor> = (0..12u8)
        .map(|i| RgbaColor::rgb(10 + i * 18, 20 + i * 10, 220 - i * 12))
        .collect();
    for (i, &col) in expected_colors.iter().enumerate() {
        let mut frame = BgraFrame::new_solid(w, h, col);
        frame.origin = origin;
        session
            .push_video_frame(frame, (i as u64) * 50)
            .expect("push solid frame");
    }

    // Record mouse click & keystroke active around frame 6 (ts = 300ms).
    session.push_input_event(RecordedInputEvent {
        timestamp_ms: 280,
        kind: InputEventKind::MouseButton {
            pos: PhysicalPoint::new(origin.x + 60, origin.y + 50),
            button: RecordedMouseButton::Left,
            pressed: true,
        },
    });
    session.push_input_event(RecordedInputEvent {
        timestamp_ms: 290,
        kind: InputEventKind::KeyPress {
            vk_code: 0x43,
            label: "Ctrl+C".into(),
            category: KeyCategory::ShortcutCombo,
        },
    });

    let clip = session.stop_to_playback().expect("stop_to_playback");
    assert_eq!(clip.frame_count(), 12);
    assert!(clip.has_webcam_overlays());

    // Verify compact frame index offsets advance by exact record size (28 header + w*h*4 payload).
    let idx = clip.frame_index();
    assert_eq!(idx.len(), 12);
    let record_stride = 28u64 + (w as u64) * (h as u64) * 4;
    for (i, &(offset, ts, fw, fh)) in idx.iter().enumerate() {
        assert_eq!(offset, 8 + (i as u64) * record_stride);
        assert_eq!(ts, (i as u64) * 50);
        assert_eq!((fw, fh), (w, h));
    }

    // Out-of-order O(1) random seeks return exact frames & timestamps.
    for &i in &[11usize, 0, 7, 3, 9, 1, 5, 10, 2] {
        let (ts, frame) = clip
            .read_frame(i)
            .expect("read_frame")
            .expect("frame exists");
        assert_eq!(ts, (i as u64) * 50);
        assert_eq!((frame.width, frame.height), (w, h));
        assert_eq!(frame.pixel_at(4, 4), Some(expected_colors[i]));
        // Raw spooled frame stays clean (webcam is non-destructive!).
        assert_eq!(frame.pixel_at(160, 35), Some(expected_colors[i]));
    }
    assert!(clip.read_frame(12).expect("oob read_frame").is_none());

    // Reopen from recovery manifest (header-only scan) and verify identical O(1) seek & binary search.
    let reopened = RecordedClip::from_recovery_manifest(clip.manifest.clone())
        .expect("reopen from manifest");
    assert_eq!(reopened.frame_index(), idx);
    assert!(reopened.has_webcam_overlays());
    assert_eq!(reopened.index_for_timestamp_ms(295), Some(6));
    assert_eq!(reopened.index_for_timestamp_ms(0), Some(0));
    assert_eq!(reopened.index_for_timestamp_ms(9999), Some(11));

    let (ts6, f6) = reopened.read_frame(6).unwrap().unwrap();
    assert_eq!(ts6, 300);
    assert_eq!(f6.pixel_at(10, 10), Some(expected_colors[6]));

    // Verify `read_frame_composited` renders spatial crop, mouse ripple, keystroke pill,
    // progress bar, AND toggles webcam PiP non-destructively via `show_webcam_overlay`!
    let mut opts = RecordingExportOptions {
        format: RecordingFormat::Mp4,
        quality: RecordingQuality::Standard,
        trim: None,
        crop: Some(CropRect::new(10, 10, 180, 120)),
        speed: PlaybackSpeed::default(),
        audio: AudioMixConfig::default(),
        mouse_overlay: MouseOverlayStyle::default(),
        key_overlay: KeyOverlayStyle::default(),
        progress_overlay: ProgressOverlayStyle {
            kind: ProgressOverlayKind::ProgressBar,
            size: 6.0,
            foreground: RgbaColor::BRAND_BLUE,
            background: RgbaColor::rgba(0, 0, 0, 200),
        },
        show_webcam_overlay: true,
    };

    let comp_with_cam = reopened
        .read_frame_composited(6, &opts)
        .expect("read_frame_composited with webcam");
    assert_eq!((comp_with_cam.width, comp_with_cam.height), (180, 120));

    // Webcam center in cropped coords: (140 - 10 + 20, 20 - 10 + 15) = (150, 25) -> bright red!
    let wc_on = comp_with_cam.pixel_at(150, 25).unwrap();
    assert!(
        wc_on.r > 210 && wc_on.g < 60,
        "expected webcam PiP pixel when show_webcam_overlay=true, got {wc_on:?}"
    );

    // Progress bar at bottom-left should be brand blue (~50% elapsed at ts=300/600ms).
    assert_eq!(comp_with_cam.pixel_at(12, 117), Some(RgbaColor::BRAND_BLUE));

    // Mouse click ripple around cropped (60-10, 50-10) = (50, 40) should differ from base color.
    let mut mouse_drawn = false;
    for y in 25..60 {
        for x in 35..70 {
            if comp_with_cam.pixel_at(x, y).unwrap() != expected_colors[6] {
                mouse_drawn = true;
                break;
            }
        }
    }
    assert!(mouse_drawn, "expected mouse click ripple in composited preview");

    // Keystroke pill near bottom-center above progress bar should differ from base color.
    let mut key_drawn = false;
    for y in 75..112 {
        for x in 35..145 {
            if comp_with_cam.pixel_at(x, y).unwrap() != expected_colors[6] {
                key_drawn = true;
                break;
            }
        }
    }
    assert!(key_drawn, "expected keystroke pill in composited preview");

    // Toggling `show_webcam_overlay = false` removes webcam PiP on the exact same frame!
    opts.show_webcam_overlay = false;
    let comp_no_cam = reopened
        .read_frame_composited(6, &opts)
        .expect("read_frame_composited without webcam");
    assert_eq!(
        comp_no_cam.pixel_at(150, 25),
        Some(expected_colors[6]),
        "webcam PiP should be hidden when show_webcam_overlay=false"
    );

    // Out-of-bounds `read_frame_composited` returns an explicit error.
    assert!(reopened.read_frame_composited(99, &opts).is_err());

    // Closing cached Windows file handles inside `cleanup_spool` must allow directory deletion!
    drop(clip);
    reopened
        .cleanup_spool()
        .expect("cleanup_spool succeeds after O(1) seeks");
    assert!(!reopened.manifest.temp_dir.exists());
}
