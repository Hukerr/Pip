//! Exercise real HWNDs and fonts without showing a window or capturing the desktop.
//! Set SWIFTPIN_DIALOG_PREVIEWS to a directory to also inspect the WM_PRINTCLIENT images.
use super::super::*;
use super::*;
use core_types::config::ThemeMode;
use core_types::ocr::DocumentBlock;
use core_types::recording::{FpsPreset, RecordingMode, RecordingSessionConfig};
use screen_recorder::RecordingSession;
use std::path::Path;

thread_local! { static PREVIEW: Cell<bool> = const { Cell::new(false) }; }

fn dump(hwnd: HWND, path: &Path, w: i32, h: i32) {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, HGDIOBJ(bmp.0));
        let draw = |c| {
            SendMessageW(
                c,
                WM_PRINTCLIENT,
                Some(WPARAM(dc.0 as usize)),
                Some(LPARAM(4 | 16)),
            );
        };
        draw(hwnd);
        let mut next = GetWindow(hwnd, GW_CHILD);
        while let Ok(c) = next {
            next = GetWindow(c, GW_HWNDNEXT);
            if GetWindowLongW(c, GWL_STYLE) as u32 & WS_VISIBLE.0 == 0 {
                continue;
            }
            let mut r = RECT::default();
            GetClientRect(c, &mut r).unwrap();
            let mut p = [POINT::default()];
            MapWindowPoints(Some(c), Some(hwnd), &mut p);
            let saved = SaveDC(dc);
            let _ = SetViewportOrgEx(dc, p[0].x, p[0].y, None);
            let _ = IntersectClipRect(dc, 0, 0, r.right, r.bottom);
            draw(c);
            if control_class(c) == "syslistview32" {
                let header = HWND(SendMessageW(c, LVM_GETHEADER, None, None).0 as _);
                let mut hr = RECT::default();
                GetClientRect(header, &mut hr).unwrap();
                let _ = IntersectClipRect(dc, 0, 0, hr.right, hr.bottom);
                draw(header);
            }
            let _ = RestoreDC(dc, saved);
        }
        let _ = GdiFlush();
        for p in std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize).chunks_exact(4)
        {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(dc);
    }
    let mut png = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(path).unwrap()),
        w as u32,
        h as u32,
    );
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    png.write_header().unwrap().write_image_data(&rgb).unwrap();
}

fn check_text_fit(hwnd: HWND, view: &View) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let measure = |s: &str, font: HFONT, w: i32, h: i32| {
            if s.is_empty() {
                return;
            }
            let buf: Vec<_> = s.encode_utf16().collect();
            let old = SelectObject(dc, HGDIOBJ(font.0));
            let mut extent = windows::Win32::Foundation::SIZE::default();
            assert!(GetTextExtentPoint32W(dc, &buf, &mut extent).as_bool());
            SelectObject(dc, old);
            assert!(
                extent.cx <= w && extent.cy <= h,
                "{:?} at {} dpi: {s} needs {}×{}, got {w}×{h}",
                view.kind,
                view.dpi,
                extent.cx,
                extent.cy
            );
        };
        for &(r, s, heading) in &view.layout.labels {
            let px = view.px(r);
            let font = if heading {
                view.fonts.heading
            } else {
                view.fonts.regular
            };
            measure(s, font, px.right - px.left, px.bottom - px.top);
        }
        for &(id, _) in &view.layout.controls {
            let c = child(hwnd, id);
            if control_class(c) != "button" {
                continue;
            }
            let font = HFONT(SendMessageW(c, WM_GETFONT, None, None).0 as *mut _);
            let mut r = RECT::default();
            GetClientRect(c, &mut r).unwrap();
            let check = GetWindowLongW(c, GWL_STYLE) & BS_TYPEMASK == BS_AUTOCHECKBOX;
            let inset = dip(if check { 24 } else { 4 }, view.dpi);
            measure(
                &get_text(c),
                font,
                r.right - inset,
                r.bottom - dip(4, view.dpi),
            );
        }
        let _ = DeleteDC(dc);
    }
}

fn check_save_fields(hwnd: HWND) {
    // Exercise the controls after multiple DPI transitions, not just the data model.
    let field = |id| child(hwnd, id);
    set_text(field(608), "50");
    assert_eq!(get_text(field(606)), "320");
    assert_eq!(get_text(field(607)), "240");
    set_text(field(606), "400");
    assert_eq!(get_text(field(607)), "300");
    assert!(get_text(field(STATUS)).contains("尺寸已修改"));
    assert!(get_text(field(608)).is_empty());
    unsafe {
        SendMessageW(field(609), BM_CLICK, None, None);
    }
    assert_eq!(get_text(field(606)), "640");
    assert_eq!(get_text(field(607)), "480");
    assert_eq!(get_text(field(608)), "100");
    unsafe {
        use windows::Win32::UI::Controls::{TB_ENDTRACK, TB_THUMBPOSITION, TB_THUMBTRACK};
        let slider = field(620);
        let notify = |code| {
            SendMessageW(
                hwnd,
                WM_HSCROLL,
                Some(WPARAM(code as usize)),
                Some(LPARAM(slider.0 as isize)),
            );
        };
        SendMessageW(slider, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(65)));
        notify(TB_THUMBTRACK);
        assert_eq!(get_text(field(602)), "65");
        assert!(get_text(field(STATUS)).contains("松开"));
        notify(TB_THUMBPOSITION);
        notify(TB_ENDTRACK);
        assert!(get_text(field(STATUS)).contains("画质 65"));
    }
}

pub(super) fn render_if_requested(hwnd: HWND, runner: &Runner<'_>) -> bool {
    if !PREVIEW.get() {
        return false;
    }
    let path = std::env::var_os("SWIFTPIN_DIALOG_PREVIEWS").map(PathBuf::from);
    let kind = runner.view.borrow().kind;
    let name = if matches!(kind, Kind::Rename(_)) {
        "Rename".to_owned()
    } else {
        format!("{kind:?}")
    };
    let (iw, ih) = kind.ideal();
    let theme = if runner.view.borrow().dark {
        "dark"
    } else {
        "light"
    };
    for (dpi, w, h) in [
        (96, iw, ih),
        (120, 800, 508),
        (144, iw, ih),
        (168, 640, 332),
        (240, 434, 254),
        (192, 360, 240),
    ] {
        let mut r = rect(0, 0, dip(w, dpi), dip(h, dpi));
        unsafe {
            AdjustWindowRectExForDpi(
                &mut r,
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                false,
                WINDOW_EX_STYLE(0),
                GetDpiForWindow(hwnd),
            )
            .unwrap();
        }
        {
            let mut v = runner.view.borrow_mut();
            let old = std::mem::replace(&mut v.fonts, FontBundle::new(runner.family, dpi));
            v.dpi = dpi;
            v.offset = [0; 2];
            move_to(hwnd, r);
            v.relayout(hwnd, true);
            drop(old);
            check_text_fit(hwnd, &v);
            assert!(
                v.extent[0] <= v.viewport[0],
                "{kind:?} {dpi} should need only vertical scrolling"
            );
            for &(id, _) in &v.layout.controls {
                let c = child(hwnd, id);
                assert!(!c.0.is_null(), "{kind:?} missing control {id}");
                if id == 606 {
                    assert_eq!(get_text(c), "640");
                }
                if control_class(c) != "msctls_trackbar32" {
                    assert_ne!(
                        unsafe { SendMessageW(c, WM_GETFONT, None, None).0 },
                        0,
                        "{kind:?} no font {id}"
                    );
                }
            }
        }
        let save = |suffix: &str| {
            if let Some(dir) = path.as_ref() {
                let [cw, ch] = runner.view.borrow().viewport;
                std::fs::create_dir_all(dir).unwrap();
                dump(
                    hwnd,
                    &dir.join(format!("{name}-{theme}-{dpi}{suffix}.png")),
                    cw,
                    ch,
                );
            }
        };
        save("");
        let mut v = runner.view.borrow_mut();
        v.reveal(hwnd, kind.primary());
        let b = v.px(v
            .layout
            .controls
            .iter()
            .find(|(id, _)| *id == kind.primary())
            .unwrap()
            .1);
        assert!(
            b.left >= 0 && b.top >= 0 && b.right <= v.viewport[0] && b.bottom <= v.viewport[1],
            "{kind:?} {dpi} unreachable primary"
        );
        let scrolled = v.offset != [0; 2];
        drop(v);
        if scrolled {
            save("-scroll");
        }
    }
    if kind == Kind::Save {
        check_save_fields(hwnd);
    }
    true
}

fn sample() -> RgbaFrame {
    let (w, h) = (640u32, 480u32);
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let xf = x as f32 / w as f32;
            let yf = y as f32 / h as f32;
            let light = (yf * 1.6).min(1.);
            let mut rgb = [
                (54. + 201. * light) as u8,
                (111. + 91. * light) as u8,
                (184. - 25. * light) as u8,
            ];
            if (xf - 0.70).powi(2) * 1.78 + (yf - 0.38).powi(2) < 0.011 {
                rgb = [255, 245, 212];
            }
            for (i, palette) in [[141, 141, 182], [91, 106, 157], [53, 76, 127], [24, 45, 83]]
                .into_iter()
                .enumerate()
            {
                let a = i as f32;
                if yf
                    > 0.53
                        + 0.105 * a
                        + 0.090 * (xf * (6. + a) + a * 2.6).sin()
                        + 0.023 * (xf * 24. + a).cos()
                {
                    rgb = palette;
                }
            }
            pixels.extend_from_slice(&rgb);
            pixels.push(255);
        }
    }
    RgbaFrame::from_vec(w, h, w * 4, pixels).unwrap()
}

#[test]
fn feature_dialogs_fit_and_reveal_primary_controls() {
    PREVIEW.set(true);
    let frame = sample();
    let tmp_dir =
        std::env::temp_dir().join(format!("swiftpin_preview_{}", Uuid::new_v4().simple()));
    let rec_cfg = RecordingSessionConfig {
        mode: RecordingMode::Normal,
        region: PhysicalRect::new(0, 0, 640, 480),
        fps: FpsPreset::Fps16,
        delay_secs: 0,
        audio: AudioMixConfig {
            record_system_audio: false,
            record_microphone: false,
            ..Default::default()
        },
        record_mouse_events: false,
        record_key_events: false,
        webcams: vec![],
        use_hardware_encoder: false,
        quick_quality: RecordingQuality::Standard,
    };
    let mut session = RecordingSession::start(rec_cfg, tmp_dir.clone()).unwrap();
    session.push_video_frame(frame.to_bgra(), 0).unwrap();
    session.push_video_frame(frame.to_bgra(), 125).unwrap();
    let clip = session.stop_to_playback().unwrap();
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let mut cfg = AppConfig::default();
        cfg.appearance.theme_mode = theme;
        cfg.appearance.save_dialog_style = DialogStyle::Modern;
        cfg.save.manual_save.filename_template = "山间日落.png".into();
        let ctx = TemplateContext {
            my_desktop: r"C:\Pictures\SwiftPin".into(),
            ..Default::default()
        };
        open_modern_save_dialog(&frame, None, &cfg, &ctx).unwrap();
        open_custom_capture_dialog(&cfg, None).unwrap();
        assert!(prompt_pin_rename_dialog(HWND::default(), Some("山间日落"), &cfg).is_none());
        let mut table = TableDocument::new(5, 3);
        table.set_cell_text(0, 0, "项目");
        table.set_cell_text(0, 1, "尺寸");
        table.set_cell_text(0, 2, "格式");
        table.set_cell_text(1, 0, "山间日落");
        table.set_cell_text(1, 1, "640 × 480");
        table.set_cell_text(1, 2, "PNG");
        open_table_window_with_config(&frame, table, &cfg).unwrap();
        open_document_window_with_config(
            &frame,
            StructuredDocument {
                title: None,
                blocks: vec![
                    DocumentBlock::Heading {
                        level: 1,
                        text: "山间日落".into(),
                    },
                    DocumentBlock::Paragraph("日落时分，山峦逐渐隐入暮色。".into()),
                ],
            },
            &cfg,
        )
        .unwrap();
        open_formula_window_with_config(
            &frame,
            vec![FormulaItem {
                id: 1,
                latex: "a^2 + b^2 = c^2".into(),
                confidence: 1.0,
                bounds: RectF::default(),
            }],
            &cfg,
        )
        .unwrap();
        open_stitch_window(
            vec![
                (Some("日落.png".into()), frame.clone()),
                (Some("远山.png".into()), frame.clone()),
            ],
            &cfg,
        )
        .unwrap();
        open_recording_playback_window(&clip, &cfg).unwrap();
    }
    drop(clip);
    let _ = std::fs::remove_dir_all(tmp_dir);
    PREVIEW.set(false);
}
