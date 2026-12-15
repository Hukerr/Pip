//! Comprehensive unit & integration tests for `render-canvas`:
//! - All 13 PixPin annotation tools + non-rectangular CaptureRegion + corner radius + Shadow/Border
//! - `[PRO/PAID]` Smart Erase local offline inpainting
//! - Multi-format export (PNG+EXIF, JPEG+quality+EXIF, BMP, WebP+EXIF, TIFF 300DPI, AVIF, SVG, `[PRO]` Multi-page PDF + Resize)
//! - Multi-Image Stitch Canvas (Vertical, Horizontal, Free, AutoEdgeSample)
//! - `GpuContext` lazy-init -> ensure_initialized -> release_resources lifecycle on live host GPU
//! - `OverlayState` & `ToolbarLayout` across negative-coordinate mixed-DPI multi-monitor virtual desktop

use core_types::annotation::{
    AnnotationKind, AnnotationScene, AnnotationToolKind, ArrowAnnotation, ArrowComment,
    ArrowCommentOrientation, ArrowShape, AutoMosaicAnnotation, EndpointMarker, EraserAnnotation,
    EraserRegion, GeometryAnnotation, GeometryShape, HighlighterAnnotation, HighlighterBlend,
    HighlighterGeometry, LineCapStyle, LineDashStyle, LineJoinStyle, MagnifierCalloutAnnotation,
    MagnifierCalloutShape, MagnifierConnector, MosaicAnnotation, MosaicEffect, MosaicRegion,
    PencilAnnotation, PolylineAnnotation, PrivacyDetection, PrivacyKind, SerialBadgeStyle,
    SerialNote, SerialNumberAnnotation, SerialNumberFormat, SizeTier, SpotlightAnnotation,
    SpotlightShape, TextAnnotation, TextBackground, TextStroke, TextWrapMode, WatermarkAnnotation,
    WatermarkLayout,
};
use core_types::command::{
    CaptureFrameEffect, ExportFormat, ExportOptions, ExportResize, PdfExportConfig, ShotAction,
};
use core_types::geometry::{
    CaptureRegion, CaptureShapeMode, MonitorInfo, PhysicalPoint, PhysicalRect, PointF, RectF,
    RegionBoolOp, RegionShape, VirtualDesktop,
};
use core_types::stitch::{
    StitchAlign, StitchBackground, StitchCanvasConfig, StitchItem, StitchLayoutMode, StitchMargins,
};
use core_types::config::{
    CaptureWheelAction, QrDetectMode, SecondaryEditMode, UiDetectionMode,
};
use core_types::ocr::{BarcodeFormat, BarcodeResult};
use core_types::{AppConfig, BgraFrame, RgbaColor, RgbaFrame};
use render_canvas::gpu_annot::{prepare_scene_gpu_caches, render_scene_gpu};
use render_canvas::{
    apply_smart_erase_inpaint, arrow_head_metrics, build_tapered_arrow_polygon, build_wavy_points,
    catmull_rom_to_cubic_beziers, composite_annotations, compute_loupe_position_hysteresis,
    compute_magnifier_metrics, compute_smart_erase_roi, export_image_bytes, export_image_to_file,
    rdp_simplify, render_mosaic_preview_png, render_stitch_canvas, smooth_ink_ema,
    step_nonlinear_stroke_width, DirtyMonitorTracker, GpuContext, KeyMods, LivePreviewRef,
    LoupeQuadrant, MonitorRenderCache, NoopOverlayHost, OverlayHost, OverlayState, ToolbarCommand,
    ToolbarIconKind, WheelHudState, CURATED_COMMON_PALETTE, CURATED_HIGHLIGHTER_PALETTE,
    STROKE_WIDTH_STEPS,
};
use std::io::Cursor;
use std::time::{Duration, Instant};

fn make_gradient_frame(w: u32, h: u32) -> RgbaFrame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            data[i] = ((x * 255) / w.max(1)) as u8;
            data[i + 1] = ((y * 255) / h.max(1)) as u8;
            data[i + 2] = 128;
            data[i + 3] = 255;
        }
    }
    RgbaFrame::from_vec(w, h, w * 4, data).unwrap()
}

fn make_checker_frame(w: u32, h: u32) -> RgbaFrame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let light = ((x / 4) + (y / 4)) % 2 == 0;
            let v = if light { 230 } else { 30 };
            data[i] = v;
            data[i + 1] = v;
            data[i + 2] = v;
            data[i + 3] = 255;
        }
    }
    RgbaFrame::from_vec(w, h, w * 4, data).unwrap()
}

fn count_diff_pixels(a: &RgbaFrame, b: &RgbaFrame) -> usize {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let mut diff = 0usize;
    for y in 0..a.height {
        for x in 0..a.width {
            if a.pixel_at(x, y) != b.pixel_at(x, y) {
                diff += 1;
            }
        }
    }
    diff
}

// ============================================================================
// 1. All 13 PixPin Annotation Tools + Region Clip + Corner Radius + Frame Effects
// ============================================================================

#[test]
fn all_13_annotation_tools_render_visually_and_accurately() {
    let base = RgbaFrame::new_solid(240, 240, RgbaColor::WHITE);

    // Tool #1: Geometry (Rounded Rect + Rotated Ring Sector + Dash)
    {
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(15.0, 15.0, 70.0, 50.0),
            shape: GeometryShape::Rectangle { corner_radius: 10.0 },
            filled: true,
            stroke_width: 3.0,
            dash: LineDashStyle::Solid,
            color: RgbaColor::rgb(220, 40, 40),
            opacity: 1.0,
            rotation_deg: 15.0,
        }));
        scene.push(AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(110.0, 20.0, 90.0, 90.0),
            shape: GeometryShape::Ellipse {
                start_deg: 0.0,
                sweep_deg: 210.0,
                inner_ratio: 0.45,
            },
            filled: false,
            stroke_width: 4.0,
            dash: LineDashStyle::DashDot,
            color: RgbaColor::BRAND_BLUE,
            opacity: 0.9,
            rotation_deg: 0.0,
        }));
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        assert!(count_diff_pixels(&base, &out) > 2500);
        // Center of filled red rect should be red
        assert_eq!(out.pixel_at(50, 40), Some(RgbaColor::rgb(220, 40, 40)));
    }

    // Tool #2: Polyline (Catmull-Rom smooth + Wavy + Filled Polygon + Start/End Markers)
    {
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Polyline(PolylineAnnotation {
            points: vec![
                PointF::new(20.0, 50.0),
                PointF::new(80.0, 20.0),
                PointF::new(140.0, 80.0),
                PointF::new(200.0, 40.0),
            ],
            smooth_curve: true,
            filled_polygon: false,
            dash: LineDashStyle::Wavy,
            join: LineJoinStyle::Miter,
            cap: LineCapStyle::Square,
            start_marker: EndpointMarker::Diamond,
            end_marker: EndpointMarker::Arrow,
            stroke_width: 3.0,
            color: RgbaColor::rgb(30, 140, 60),
            opacity: 1.0,
        }));
        scene.push(AnnotationKind::Polyline(PolylineAnnotation {
            points: vec![
                PointF::new(30.0, 140.0),
                PointF::new(110.0, 130.0),
                PointF::new(90.0, 200.0),
            ],
            smooth_curve: false,
            filled_polygon: true,
            dash: LineDashStyle::Solid,
            join: LineJoinStyle::Round,
            cap: LineCapStyle::Round,
            start_marker: EndpointMarker::Dot,
            end_marker: EndpointMarker::Cross,
            stroke_width: 2.0,
            color: RgbaColor::rgb(120, 40, 200),
            opacity: 0.75,
        }));
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        assert!(count_diff_pixels(&base, &out) > 2000);
    }

    // Tool #3: Arrow (all 10 shapes + Bezier bend + inline comment badge)
    {
        let shapes = [
            ArrowShape::StraightSingle,
            ArrowShape::StraightDouble,
            ArrowShape::LineSingle,
            ArrowShape::LineDouble,
            ArrowShape::SolidSingle,
            ArrowShape::SolidDouble,
            ArrowShape::TaperedOutline,
            ArrowShape::TaperedFilled,
            ArrowShape::DimensionLine,
            ArrowShape::DimensionArrow,
        ];
        for (i, &shape) in shapes.iter().enumerate() {
            let mut scene = AnnotationScene::default();
            scene.push(AnnotationKind::Arrow(ArrowAnnotation {
                start: PointF::new(20.0, 40.0),
                end: PointF::new(200.0, 120.0),
                bend_control: (i % 2 == 0).then_some(PointF::new(110.0, 20.0)),
                shape,
                dash: if i % 3 == 0 {
                    LineDashStyle::Dash
                } else {
                    LineDashStyle::Solid
                },
                stroke_width: 4.0,
                color: RgbaColor::rgb(230, 60, 40),
                opacity: 1.0,
                comment: (i == 0).then(|| ArrowComment {
                    text: "Step".into(),
                    orientation: ArrowCommentOrientation::FollowArrow,
                    font_family: "Microsoft YaHei UI".into(),
                    font_size: Some(14.0),
                    bold: true,
                    italic: false,
                    text_color: RgbaColor::WHITE,
                    background: Some(RgbaColor::rgb(30, 30, 40)),
                }),
            }));
            let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
            assert!(
                count_diff_pixels(&base, &out) > 300,
                "Arrow shape {shape:?} produced too few pixels"
            );
        }
    }

    // Tool #4: Serial Number (all 5 formats & 5 styles + pointer arrow + note w/ guide line)
    {
        let mut scene = AnnotationScene::default();
        let configs = [
            (1, SerialNumberFormat::Arabic, SerialBadgeStyle::FilledCircle, 35.0),
            (4, SerialNumberFormat::Roman, SerialBadgeStyle::OutlinedFilledCircle, 85.0),
            (2, SerialNumberFormat::LowerAlpha, SerialBadgeStyle::HollowCircle, 135.0),
            (3, SerialNumberFormat::UpperAlpha, SerialBadgeStyle::TextOnly, 180.0),
            (5, SerialNumberFormat::Chinese, SerialBadgeStyle::RoundedSquare, 120.0),
        ];
        for (idx, (num, fmt, style, x)) in configs.into_iter().enumerate() {
            let y = if idx == 4 { 150.0 } else { 55.0 };
            scene.push(AnnotationKind::SerialNumber(SerialNumberAnnotation {
                position: PointF::new(x, y),
                number: num,
                format: fmt,
                style,
                radius: 16.0,
                color: RgbaColor::BRAND_BLUE,
                foreground_color: None,
                opacity: 1.0,
                arrow_tip: (idx == 0).then_some(PointF::new(12.0, 95.0)),
                text_size: SizeTier::Medium,
                arrow_size: SizeTier::Large,
                note: (idx == 4).then(|| SerialNote {
                    text: "Click".into(),
                    offset: PointF::new(40.0, -8.0),
                    show_guide_line: true,
                    stroke: Some((1.5, RgbaColor::WHITE)),
                }),
            }));
        }
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        assert!(count_diff_pixels(&base, &out) > 2000);
    }

    // Tool #5: Pencil (smooth stroke + dash)
    {
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Pencil(PencilAnnotation {
            points: vec![
                PointF::new(15.0, 20.0),
                PointF::new(60.0, 75.0),
                PointF::new(130.0, 35.0),
                PointF::new(210.0, 120.0),
            ],
            smoothed: true,
            dash: LineDashStyle::Dot,
            stroke_width: 5.0,
            color: RgbaColor::rgb(20, 20, 20),
            opacity: 0.9,
        }));
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        assert!(count_diff_pixels(&base, &out) > 400);
    }

    // Tool #6: Highlighter — verify TRUE Multiply blend vs SemiTransparent math!
    {
        let mut split_bytes = vec![255u8; 100 * 60 * 4];
        // Left half white (255,255,255), right half black (0,0,0)
        for y in 0..60 {
            for x in 50..100 {
                let i = ((y * 100 + x) * 4) as usize;
                split_bytes[i] = 0;
                split_bytes[i + 1] = 0;
                split_bytes[i + 2] = 0;
                split_bytes[i + 3] = 255;
            }
        }
        let split_base = RgbaFrame::from_vec(100, 60, 400, split_bytes).unwrap();
        let yellow = RgbaColor::rgb(255, 235, 59);

        let mut scene_mult = AnnotationScene::default();
        scene_mult.push(AnnotationKind::Highlighter(HighlighterAnnotation {
            geometry: HighlighterGeometry::Rect(RectF::new(10.0, 10.0, 80.0, 40.0)),
            blend: HighlighterBlend::Multiply,
            stroke_width: 16.0,
            color: yellow,
            opacity: 1.0,
        }));
        let out_mult = composite_annotations(&split_base, &scene_mult, None, 0, None).unwrap();
        // On white background: white * yellow = yellow
        assert_eq!(out_mult.pixel_at(25, 30), Some(yellow));
        // On black text/background: black * yellow = crisp black (0,0,0)!
        assert_eq!(out_mult.pixel_at(75, 30), Some(RgbaColor::BLACK));

        let mut scene_semi = AnnotationScene::default();
        scene_semi.push(AnnotationKind::Highlighter(HighlighterAnnotation {
            geometry: HighlighterGeometry::Line {
                start: PointF::new(10.0, 30.0),
                end: PointF::new(90.0, 30.0),
            },
            blend: HighlighterBlend::SemiTransparent,
            stroke_width: 24.0,
            color: yellow,
            opacity: 0.5,
        }));
        let out_semi = composite_annotations(&split_base, &scene_semi, None, 0, None).unwrap();
        // SemiTransparent tints black toward yellow (~128, 118, 30)
        let on_black = out_semi.pixel_at(75, 30).unwrap();
        assert!(on_black.r > 100 && on_black.g > 90);
    }

    // Tools #7 & #8: Mosaic (Pixelate, GaussianBlur, SolidFill, SmartErase) & AutoMosaic
    {
        let checker = make_checker_frame(160, 120);
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::Rect {
                bounds: RectF::new(10.0, 10.0, 40.0, 40.0),
                corner_radius: 4.0,
                rotation_deg: 0.0,
            },
            effect: MosaicEffect::Pixelate,
            strength: 50,
        }));
        scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::BrushStroke {
                points: vec![PointF::new(70.0, 25.0), PointF::new(110.0, 45.0)],
                width: 20.0,
            },
            effect: MosaicEffect::GaussianBlur,
            strength: 40,
        }));
        scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::Rect {
                bounds: RectF::new(10.0, 70.0, 40.0, 35.0),
                corner_radius: 0.0,
                rotation_deg: 0.0,
            },
            effect: MosaicEffect::SolidFill {
                color: RgbaColor::rgb(12, 34, 56),
            },
            strength: 50,
        }));
        scene.push(AnnotationKind::AutoMosaic(AutoMosaicAnnotation {
            detections: vec![
                PrivacyDetection {
                    id: 1,
                    kind: PrivacyKind::Phone,
                    bounds: RectF::new(70.0, 70.0, 40.0, 24.0),
                    group_key: None,
                    masked: true,
                },
                PrivacyDetection {
                    id: 2,
                    kind: PrivacyKind::Email,
                    bounds: RectF::new(115.0, 70.0, 35.0, 24.0),
                    group_key: None,
                    masked: false,
                },
            ],
            effect: MosaicEffect::SolidFill {
                color: RgbaColor::BLACK,
            },
            strength: 50,
            sync_similar: true,
        }));

        let out = composite_annotations(&checker, &scene, None, 0, None).unwrap();
        assert_eq!(out.pixel_at(25, 85), Some(RgbaColor::rgb(12, 34, 56)));
        // Masked AutoMosaic detection is black; unmasked detection untouched!
        assert_eq!(out.pixel_at(90, 82), Some(RgbaColor::BLACK));
        assert_eq!(out.pixel_at(130, 82), checker.pixel_at(130, 82));
        // Pixelated & blurred regions differ from raw high-contrast checker
        assert!(count_diff_pixels(&checker, &out) > 2000);
    }

    // Tool #9: Text (multi-line, bold, stroke, background box, callout arrow, rotation)
    {
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Text(TextAnnotation {
            position: PointF::new(40.0, 50.0),
            max_width: Some(150.0),
            text: "Hello\nSwiftPin 瞬贴".into(),
            font_family: "Microsoft YaHei UI".into(),
            font_size: 20.0,
            bold: true,
            italic: true,
            rtl: false,
            color: RgbaColor::rgb(255, 255, 255),
            stroke: Some(TextStroke {
                color: RgbaColor::rgb(10, 10, 10),
                width: 2.0,
            }),
            background: Some(TextBackground {
                color: RgbaColor::BRAND_BLUE,
                opacity: 0.9,
                corner_radius: 8.0,
                padding: 8.0,
            }),
            callout_tip: Some(PointF::new(20.0, 140.0)),
            rotation_deg: 5.0,
            scale: 1.1,
            wrap_mode: TextWrapMode::WordOrAnywhere,
        }));
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        assert!(count_diff_pixels(&base, &out) > 1500);
    }

    // Tool #10: Eraser — restores base image ONLY, preserving base pattern!
    {
        let grad = make_gradient_frame(120, 100);
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(10.0, 10.0, 100.0, 80.0),
            shape: GeometryShape::Rectangle { corner_radius: 0.0 },
            filled: true,
            stroke_width: 2.0,
            dash: LineDashStyle::Solid,
            color: RgbaColor::rgb(255, 0, 0),
            opacity: 1.0,
            rotation_deg: 0.0,
        }));
        // Erase the right half of the red box
        scene.push(AnnotationKind::Eraser(EraserAnnotation {
            region: EraserRegion::Rect(RectF::new(60.0, 5.0, 60.0, 90.0)),
            secondary_editable: true,
        }));
        let out = composite_annotations(&grad, &scene, None, 0, None).unwrap();
        // Left half still solid red
        assert_eq!(out.pixel_at(30, 50), Some(RgbaColor::rgb(255, 0, 0)));
        // Right half restored pixel-for-pixel to original gradient base!
        assert_eq!(out.pixel_at(85, 50), grad.pixel_at(85, 50));
    }

    // Tool #11: Spotlight — multi-region union without double-darkening overlap!
    {
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Spotlight(SpotlightAnnotation {
            bounds: RectF::new(20.0, 20.0, 80.0, 80.0),
            shape: SpotlightShape::Rectangle,
            corner_radius: 8.0,
            mask_opacity: 0.70,
            border: Some((2.0, RgbaColor::BRAND_BLUE)),
        }));
        scene.push(AnnotationKind::Spotlight(SpotlightAnnotation {
            bounds: RectF::new(70.0, 40.0, 90.0, 90.0),
            shape: SpotlightShape::Ellipse,
            corner_radius: 0.0,
            mask_opacity: 0.70,
            border: Some((2.0, RgbaColor::BRAND_BLUE)),
        }));
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        // Inside spotlight 1, inside spotlight 2, and inside overlap -> all remain pure white (255)!
        assert_eq!(out.pixel_at(45, 55), Some(RgbaColor::WHITE));
        assert_eq!(out.pixel_at(125, 85), Some(RgbaColor::WHITE));
        assert_eq!(out.pixel_at(85, 75), Some(RgbaColor::WHITE));
        // Outside union -> darkened to ~30% of 255 (~76)
        let outside = out.pixel_at(220, 220).unwrap();
        assert!((outside.r as i32 - 76).abs() <= 2);
    }

    // Tool #12: Magnifier Callout — zoom + filter_annotations true/false + all 4 connectors
    {
        let mut scene = AnnotationScene::default();
        // Paint bright green square at (40,40)
        scene.push(AnnotationKind::Geometry(GeometryAnnotation {
            bounds: RectF::new(25.0, 25.0, 30.0, 30.0),
            shape: GeometryShape::Rectangle { corner_radius: 0.0 },
            filled: true,
            stroke_width: 1.0,
            dash: LineDashStyle::Solid,
            color: RgbaColor::rgb(0, 220, 0),
            opacity: 1.0,
            rotation_deg: 0.0,
        }));
        // Magnifier with filter_annotations = true samples white base instead of green box!
        scene.push(AnnotationKind::MagnifierCallout(MagnifierCalloutAnnotation {
            source_center: PointF::new(40.0, 40.0),
            display_bounds: RectF::new(120.0, 20.0, 80.0, 80.0),
            shape: MagnifierCalloutShape::Ellipse,
            corner_radius: 0.0,
            zoom: 2.5,
            connector: MagnifierConnector::ShapeFrame,
            filter_annotations: true,
            anti_alias: true,
            shadow: true,
            border_color: RgbaColor::BRAND_BLUE,
            border_width: 3.0,
        }));
        // Magnifier with filter_annotations = false captures the green annotation!
        scene.push(AnnotationKind::MagnifierCallout(MagnifierCalloutAnnotation {
            source_center: PointF::new(40.0, 40.0),
            display_bounds: RectF::new(120.0, 120.0, 80.0, 80.0),
            shape: MagnifierCalloutShape::Rectangle,
            corner_radius: 8.0,
            zoom: 2.0,
            connector: MagnifierConnector::DotLine,
            filter_annotations: false,
            anti_alias: false,
            shadow: false,
            border_color: RgbaColor::rgb(30, 30, 30),
            border_width: 2.0,
        }));
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        assert_eq!(out.pixel_at(160, 60), Some(RgbaColor::WHITE));
        assert_eq!(out.pixel_at(160, 160), Some(RgbaColor::rgb(0, 220, 0)));
    }

    // Tool #13: Watermark — DiagonalTile + dynamic time tokens + Fixed Anchor
    {
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Watermark(WatermarkAnnotation {
            text_template: "CONFIDENTIAL $yyyy-MM-dd$".into(),
            layout: WatermarkLayout::DiagonalTile,
            opacity_percent: 45,
            font_size: 16.0,
            tile_spacing: 15,
            color: RgbaColor::rgb(200, 30, 30),
            auto_contrast_stroke: true,
            font_family: "Microsoft YaHei UI".into(),
        }));
        let out = composite_annotations(&base, &scene, None, 0, None).unwrap();
        assert!(count_diff_pixels(&base, &out) > 1000);
    }
}

#[test]
fn non_rectangular_region_clip_corner_radius_and_frame_effects() {
    let base = RgbaFrame::new_solid(120, 100, RgbaColor::rgb(50, 120, 220));
    let empty = AnnotationScene::default();

    // 1. Non-rectangular region: outer rect with subtracted interior hole
    let mut region = CaptureRegion {
        mode: CaptureShapeMode::MultiWindow,
        ops: vec![
            (
                RegionBoolOp::Add,
                RegionShape::Window {
                    hwnd: 1,
                    bounds: PhysicalRect::new(0, 0, 120, 100),
                },
            ),
            (
                RegionBoolOp::Subtract,
                RegionShape::Rect(PhysicalRect::new(40, 30, 40, 40)),
            ),
        ],
        corner_radius: 0,
    };
    let clipped = composite_annotations(&base, &empty, Some(&region), 20, None).unwrap();
    // Rounded corner (0,0) is transparent
    assert_eq!(clipped.pixel_at(0, 0).unwrap().a, 0);
    // Subtracted interior hole (60,50) is transparent
    assert_eq!(clipped.pixel_at(60, 50).unwrap().a, 0);
    // Solid interior (20,50) is opaque
    assert_eq!(clipped.pixel_at(20, 50).unwrap().a, 255);

    // 2. Border effect expands dimensions cleanly
    region.ops.pop();
    let bordered = composite_annotations(
        &base,
        &empty,
        None,
        12,
        Some(CaptureFrameEffect::Border {
            width: 6,
            color: RgbaColor::rgb(255, 0, 0),
        }),
    )
    .unwrap();
    assert_eq!((bordered.width, bordered.height), (132, 112));
    assert_eq!(bordered.pixel_at(66, 2), Some(RgbaColor::rgb(255, 0, 0)));

    // 3. Drop Shadow effect expands dimensions with blurred shadow alpha outside original frame
    let shadowed = composite_annotations(
        &base,
        &empty,
        None,
        12,
        Some(CaptureFrameEffect::Shadow {
            strength: 50,
            color: RgbaColor::rgba(0, 0, 0, 220),
        }),
    )
    .unwrap();
    assert!(shadowed.width > base.width && shadowed.height > base.height);
    // Below bottom edge should have non-zero soft shadow alpha (< 255)
    let shadow_px = shadowed.pixel_at(shadowed.width / 2, shadowed.height - 6).unwrap();
    assert!(shadow_px.a > 0 && shadow_px.a < 220);
}

// ============================================================================
// 2. `[PRO/PAID]` Smart Erase Local Offline Inpainting
// ============================================================================

#[test]
fn smart_erase_inpaint_smoothly_reconstructs_gradient_and_preserves_exterior() {
    let w = 96u32;
    let h = 96u32;
    let truth = make_gradient_frame(w, h);
    let mut corrupted = truth.data.to_vec();
    let mut mask = vec![false; (w * h) as usize];

    // Paint an intrusive bright magenta square over [38..56, 38..56]
    for y in 38..56 {
        for x in 38..56 {
            let idx = (y * w + x) as usize;
            mask[idx] = true;
            corrupted[idx * 4] = 255;
            corrupted[idx * 4 + 1] = 0;
            corrupted[idx * 4 + 2] = 255;
            corrupted[idx * 4 + 3] = 255;
        }
    }

    apply_smart_erase_inpaint(&mut corrupted, w, h, &mask);

    // 1. Unmasked pixels must remain 100% untouched
    for i in 0..(w * h) as usize {
        if !mask[i] {
            assert_eq!(
                &corrupted[i * 4..i * 4 + 4],
                &truth.data[i * 4..i * 4 + 4],
                "Unmasked pixel {i} was modified!"
            );
        }
    }

    // 2. Masked patch must closely reconstruct the smooth linear gradient (tiny MAE)
    let mut err_sum = 0.0f64;
    let mut cnt = 0usize;
    for y in 38..56 {
        for x in 38..56 {
            let p4 = ((y * w + x) * 4) as usize;
            for c in 0..3 {
                err_sum += (corrupted[p4 + c] as f64 - truth.data[p4 + c] as f64).abs();
            }
            cnt += 3;
        }
    }
    let mae = err_sum / cnt as f64;
    assert!(
        mae < 5.0,
        "Smart Erase MAE over smooth gradient was too high: {mae:.2}"
    );
}

// ============================================================================
// 3. Multi-Format Export (PNG, JPEG, BMP, WebP, TIFF, AVIF, SVG, [PRO] Multi-Page PDF)
// ============================================================================

#[test]
fn export_all_formats_headers_roundtrip_resize_and_multipage_pdf() {
    let frame = make_gradient_frame(160, 120);
    let mut scene = AnnotationScene::default();
    scene.push(AnnotationKind::Geometry(GeometryAnnotation {
        bounds: RectF::new(20.0, 20.0, 50.0, 40.0),
        shape: GeometryShape::Rectangle { corner_radius: 6.0 },
        filled: false,
        stroke_width: 3.0,
        dash: LineDashStyle::Dash,
        color: RgbaColor::rgb(255, 50, 50),
        opacity: 1.0,
        rotation_deg: 0.0,
    }));
    scene.push(AnnotationKind::Text(TextAnnotation {
        position: PointF::new(30.0, 75.0),
        max_width: None,
        text: "Export Test".into(),
        font_family: "Microsoft YaHei UI".into(),
        font_size: 16.0,
        bold: true,
        italic: false,
        rtl: false,
        color: RgbaColor::WHITE,
        stroke: None,
        background: None,
        callout_tip: None,
        rotation_deg: 0.0,
        scale: 1.0,
        wrap_mode: TextWrapMode::NoWrap,
    }));

    // 1. PNG + EXIF + Resize 50% round-trip
    let png_opts = ExportOptions {
        format: ExportFormat::Png,
        write_exif: true,
        resize: ExportResize::Percent(50.0),
        ..Default::default()
    };
    let png_bytes = export_image_bytes(&frame, Some(&scene), &png_opts).unwrap();
    assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");
    assert!(png_bytes.windows(4).any(|w| w == b"eXIf"));
    let dec = png::Decoder::new(Cursor::new(&png_bytes));
    let reader = dec.read_info().unwrap();
    assert_eq!((reader.info().width, reader.info().height), (80, 60));

    // 2. JPEG + quality comparison (Modern Save Dialog live size preview) + EXIF
    let jpg_hi = export_image_bytes(
        &frame,
        Some(&scene),
        &ExportOptions {
            format: ExportFormat::Jpg,
            quality: 98,
            write_exif: true,
            ..Default::default()
        },
    )
    .unwrap();
    let jpg_lo = export_image_bytes(
        &frame,
        Some(&scene),
        &ExportOptions {
            format: ExportFormat::Jpg,
            quality: 20,
            write_exif: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(&jpg_hi[0..2], &[0xFF, 0xD8]);
    assert_eq!(&jpg_hi[2..4], &[0xFF, 0xE1]);
    assert!(jpg_hi.windows(6).any(|w| w == b"Exif\0\0"));
    assert_eq!(&jpg_hi[jpg_hi.len() - 2..], &[0xFF, 0xD9]);
    assert!(
        jpg_lo.len() < jpg_hi.len(),
        "Low quality JPEG ({}) should be smaller than high quality ({})",
        jpg_lo.len(),
        jpg_hi.len()
    );

    // 3. BMP
    let bmp_bytes = export_image_bytes(
        &frame,
        None,
        &ExportOptions {
            format: ExportFormat::Bmp,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(&bmp_bytes[0..2], b"BM");
    assert_eq!(bmp_bytes.len(), 14 + 40 + (160 * 120 * 4));

    // 4. WebP (plain + EXIF round-trip)
    let webp_plain = export_image_bytes(
        &frame,
        None,
        &ExportOptions {
            format: ExportFormat::Webp,
            write_exif: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(&webp_plain[0..4], b"RIFF");
    assert_eq!(&webp_plain[8..12], b"WEBP");
    let webp_dec = image_webp::WebPDecoder::new(Cursor::new(&webp_plain)).unwrap();
    assert_eq!(webp_dec.dimensions(), (160, 120));

    let webp_exif = export_image_bytes(
        &frame,
        None,
        &ExportOptions {
            format: ExportFormat::Webp,
            write_exif: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(&webp_exif[12..16], b"VP8X");
    assert!(webp_exif.windows(4).any(|w| w == b"EXIF"));

    // 5. TIFF (WIC 300 DPI lossless with alpha)
    let tiff_bytes = export_image_bytes(
        &frame,
        Some(&scene),
        &ExportOptions {
            format: ExportFormat::Tiff,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        &tiff_bytes[0..4] == b"II*\0" || &tiff_bytes[0..4] == b"MM\0*",
        "Invalid TIFF magic header"
    );

    // 6. AVIF (either valid ftyp box if system AV1 extension installed, or clean Export error)
    let avif_res = export_image_bytes(
        &frame,
        None,
        &ExportOptions {
            format: ExportFormat::Avif,
            quality: 80,
            ..Default::default()
        },
    );
    if let Ok(avif_bytes) = avif_res {
        assert!(avif_bytes.len() > 16 && &avif_bytes[4..8] == b"ftyp");
    }

    // 7. SVG (vector annotations + embedded base PNG + corner clipPath)
    let svg_bytes = export_image_bytes(
        &frame,
        Some(&scene),
        &ExportOptions {
            format: ExportFormat::Svg,
            corner_radius: 10,
            ..Default::default()
        },
    )
    .unwrap();
    let svg_str = String::from_utf8(svg_bytes).unwrap();
    assert!(svg_str.contains("<svg "));
    assert!(svg_str.contains("data:image/png;base64,"));
    assert!(svg_str.contains("clipPath"));
    assert!(svg_str.contains("<rect "));
    assert!(svg_str.contains("Export Test"));

    // 8. `[PRO/PAID]` Multi-page PDF pagination for long screenshot (300 x 1800 onto A4)
    let long_img = make_gradient_frame(300, 1800);
    let pdf_bytes = export_image_bytes(
        &long_img,
        None,
        &ExportOptions {
            format: ExportFormat::Pdf,
            quality: 100,
            pdf: PdfExportConfig {
                margin_mm: 10.0,
                paginate_long_image: true,
                page_width_mm: 210.0,
                page_height_mm: 297.0,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4\n"));
    let pdf_ascii = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_ascii.contains("/Count 4") || pdf_ascii.contains("/Count 5"));
    assert!(pdf_ascii.contains("xref\n"));
    assert!(pdf_ascii.contains("%%EOF"));

    // 9. `export_image_to_file` round-trip (clean up temp file)
    let tmp_path = std::env::temp_dir().join("swiftpin_render_canvas_export_test.png");
    let written = export_image_to_file(&tmp_path, &frame, Some(&scene), &png_opts).unwrap();
    assert_eq!(written, png_bytes.len());
    assert!(tmp_path.exists());
    let _ = std::fs::remove_file(&tmp_path);
}

// ============================================================================
// 4. Multi-Image Stitch Canvas (Vertical, Horizontal, Free, AutoEdgeSample)
// ============================================================================

#[test]
fn stitch_canvas_vertical_horizontal_free_and_auto_edge_color() {
    let f1 = RgbaFrame::new_solid(80, 40, RgbaColor::rgb(240, 230, 200));
    let f2 = RgbaFrame::new_solid(120, 60, RgbaColor::rgb(240, 230, 200));
    let item1 = StitchItem {
        id: 1,
        source_path: None,
        width: 80,
        height: 40,
        position: PointF::new(0.0, 0.0),
        scale: 1.0,
        z_order: 1,
    };
    let item2 = StitchItem {
        id: 2,
        source_path: None,
        width: 120,
        height: 60,
        position: PointF::new(50.0, 20.0),
        scale: 0.5,
        z_order: 2,
    };

    // Vertical Center with individual gap + margins + AutoEdgeSample
    let v_cfg = StitchCanvasConfig {
        layout: StitchLayoutMode::Vertical(StitchAlign::Center),
        uniform_gap: 4,
        individual_gaps: vec![12],
        margins: StitchMargins {
            top: 10,
            right: 8,
            bottom: 10,
            left: 8,
        },
        background: StitchBackground::AutoEdgeSample,
        ..Default::default()
    };
    let v_out = render_stitch_canvas(&[(item1.clone(), f1.clone()), (item2.clone(), f2.clone())], &v_cfg)
        .unwrap();
    // item1: 80x40, item2 scaled 0.5: 60x30 => content_w=80, content_h=40+12+30=82 => 96 x 102
    assert_eq!((v_out.width, v_out.height), (96, 102));
    // Margin pixel (2,2) must match auto-detected edge color (240, 230, 200)!
    assert_eq!(v_out.pixel_at(2, 2), Some(RgbaColor::rgb(240, 230, 200)));

    // Horizontal End alignment with fixed_height
    let h_cfg = StitchCanvasConfig {
        layout: StitchLayoutMode::Horizontal(StitchAlign::End),
        fixed_height: Some(80),
        uniform_gap: 10,
        background: StitchBackground::Black,
        ..Default::default()
    };
    let h_out = render_stitch_canvas(&[(item1.clone(), f1.clone()), (item2.clone(), f2.clone())], &h_cfg)
        .unwrap();
    assert_eq!(h_out.height, 80);
    // f1 (80x40 -> 160x80) + gap 10 + f2 (120x60 -> 160x80) = 330
    assert_eq!(h_out.width, 330);
    // Gap column at x=165 is black
    assert_eq!(h_out.pixel_at(165, 40), Some(RgbaColor::BLACK));

    // Free layout honoring z_order & position
    let red_f = RgbaFrame::new_solid(40, 40, RgbaColor::rgb(255, 0, 0));
    let blue_f = RgbaFrame::new_solid(40, 40, RgbaColor::rgb(0, 0, 255));
    let free_a = StitchItem {
        id: 1,
        source_path: None,
        width: 40,
        height: 40,
        position: PointF::new(0.0, 0.0),
        scale: 1.0,
        z_order: 10, // on top!
    };
    let free_b = StitchItem {
        id: 2,
        source_path: None,
        width: 40,
        height: 40,
        position: PointF::new(20.0, 0.0),
        scale: 1.0,
        z_order: 1, // underneath
    };
    let free_out = render_stitch_canvas(
        &[(free_a, red_f), (free_b, blue_f)],
        &StitchCanvasConfig {
            layout: StitchLayoutMode::Free,
            background: StitchBackground::Transparent,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!((free_out.width, free_out.height), (60, 40));
    // Overlap pixel (25, 20) must be red (higher z_order=10)
    assert_eq!(free_out.pixel_at(25, 20), Some(RgbaColor::rgb(255, 0, 0)));
    // Non-overlap right pixel (50, 20) is blue
    assert_eq!(free_out.pixel_at(50, 20), Some(RgbaColor::rgb(0, 0, 255)));
}

// ============================================================================
// 5. `GpuContext` Lazy-Init -> Initialize -> Release -> Re-init Lifecycle
// ============================================================================

#[test]
fn gpu_context_lazy_init_and_release_lifecycle() {
    let mut gpu = GpuContext::new_lazy();
    assert!(!gpu.is_initialized());
    assert!(gpu.d3d11_device().is_none());
    assert!(gpu.d2d1_context().is_none());
    assert!(gpu.dwrite_factory().is_none());
    assert!(gpu.dcomp_device().is_none());
    assert!(gpu.wic_factory().is_none());

    gpu.ensure_initialized().expect("GpuContext init failed on host");
    assert!(gpu.is_initialized());
    assert!(gpu.d3d11_device().is_some());
    assert!(gpu.d3d11_context().is_some());
    assert!(gpu.dxgi_device().is_some());
    assert!(gpu.d2d1_factory().is_some());
    assert!(gpu.d2d1_device().is_some());
    assert!(gpu.d2d1_context().is_some());
    assert!(gpu.dwrite_factory().is_some());
    assert!(gpu.dcomp_device().is_some());
    assert!(gpu.wic_factory().is_some());

    // Idempotent second call
    gpu.ensure_initialized().unwrap();

    // Release drops every COM handle cleanly
    gpu.release_resources();
    assert!(!gpu.is_initialized());
    assert!(gpu.d3d11_device().is_none());
    assert!(gpu.wic_factory().is_none());

    // Can re-initialize cleanly after idle drop
    gpu.ensure_initialized().unwrap();
    assert!(gpu.is_initialized());
    gpu.release_resources();
}

// ============================================================================
// 6. `OverlayState` & `ToolbarLayout` Multi-Monitor Negative-Coord & Shortcuts
// ============================================================================

#[test]
fn overlay_state_handles_negative_multi_monitor_and_all_pixpin_shortcuts() {
    let mon1 = MonitorInfo {
        id: 1,
        device_name: r"\\.\DISPLAY1".into(),
        adapter_index: 0,
        output_index: 0,
        bounds: PhysicalRect::new(0, 0, 3840, 2160),
        work_area: PhysicalRect::new(0, 0, 3840, 2088),
        dpi_x: 144,
        dpi_y: 144,
        is_primary: true,
        is_hdr: false,
        refresh_hz: 60,
    };
    let mon_neg = MonitorInfo {
        id: 3,
        device_name: r"\\.\DISPLAY3".into(),
        adapter_index: 0,
        output_index: 2,
        bounds: PhysicalRect::new(-1920, 1080, 1920, 1080),
        work_area: PhysicalRect::new(-1920, 1080, 1920, 1040),
        dpi_x: 96,
        dpi_y: 96,
        is_primary: false,
        is_hdr: false,
        refresh_hz: 60,
    };
    let desktop = VirtualDesktop::from_monitors(vec![mon1.clone(), mon_neg.clone()]);
    let frames = vec![
        (mon1, BgraFrame::new_solid(3840, 2160, RgbaColor::rgb(10, 20, 30))),
        (mon_neg.clone(), BgraFrame::new_solid(1920, 1080, RgbaColor::rgb(4, 133, 247))),
    ];

    let cfg = AppConfig::default();
    let mut state = OverlayState::new(cfg, desktop.clone(), None, None);

    // Move cursor onto negative-coordinate monitor DISPLAY3
    state.cursor_pos = PhysicalPoint::new(-500, 1500);

    // Ctrl+A x1 selects negative-coordinate monitor; Ctrl+A x2 selects ALL monitors!
    let ctrl = KeyMods { ctrl: true, shift: false, alt: false };
    state.handle_key_down(b'A' as u16, ctrl, &frames, false);
    assert_eq!(state.selection_rect(), mon_neg.bounds);
    state.handle_key_down(b'A' as u16, ctrl, &frames, false);
    assert_eq!(state.selection_rect(), desktop.bounds);

    // Start fresh overlay state, drag selection on negative monitor & verify toolbar stays clamped inside negative monitor
    state = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);
    state.handle_mouse_down(PhysicalPoint::new(-1200, 1200), KeyMods::default());
    state.handle_mouse_move(PhysicalPoint::new(-800, 1500), KeyMods::default());
    state.handle_mouse_up(PhysicalPoint::new(-800, 1500), KeyMods::default());
    assert_eq!(state.selection_rect(), PhysicalRect::new(-1200, 1200, 400, 300));
    assert!(state.toolbar_layout.visible);
    assert!(state.toolbar_layout.primary_bar.left() >= mon_neg.bounds.left());
    assert!(state.toolbar_layout.primary_bar.right() <= mon_neg.bounds.right());

    // Arrow move 1px, Shift+Arrow shrink 1px, Ctrl+Arrow expand 1px
    let before = state.selection_rect();
    state.handle_key_down(0x27, KeyMods::default(), &frames, false); // VK_RIGHT
    assert_eq!(state.selection_rect().x, before.x + 1);
    state.handle_key_down(0x27, KeyMods { shift: true, ..Default::default() }, &frames, false);
    assert_eq!(state.selection_rect().width, before.width - 1);
    state.handle_key_down(0x27, ctrl, &frames, false);
    assert_eq!(state.selection_rect().width, before.width);

    // WASD moves cursor 1px
    let c0 = state.cursor_pos;
    state.handle_key_down(b'D' as u16, KeyMods::default(), &frames, false);
    state.handle_key_down(b'W' as u16, KeyMods::default(), &frames, false);
    assert_eq!(state.cursor_pos, c0.offset(1, -1));

    // Ctrl+Tab cycles all 4 capture modes
    state.handle_key_down(0x09, ctrl, &frames, false);
    assert_eq!(state.region.mode, CaptureShapeMode::Freehand);
    state.handle_key_down(0x09, ctrl, &frames, false);
    assert!(matches!(state.region.mode, CaptureShapeMode::Polyline { .. }));
    state.handle_key_down(0x09, ctrl, &frames, false);
    assert_eq!(state.region.mode, CaptureShapeMode::MultiWindow);
    state.handle_key_down(0x09, ctrl, &frames, false);
    assert_eq!(state.region.mode, CaptureShapeMode::Rectangle);

    // Shift+1..7 selects tools; C in active tool acts as eyedropper!
    let shift = KeyMods { shift: true, ..Default::default() };
    state.handle_key_down(b'3' as u16, shift, &frames, false);
    assert_eq!(state.tool_style.active_tool, Some(AnnotationToolKind::Arrow));
    state.cursor_pos = PhysicalPoint::new(-900, 1300);
    state.handle_key_down(b'C' as u16, KeyMods::default(), &frames, false);
    assert_eq!(state.tool_style.shared_color, RgbaColor::rgb(4, 133, 247));
    assert!(!state.is_done());

    // Deselect tool, cycle color format with standalone Shift (down+up), toggle P abs/rel coords, then C picks color & closes!
    state.execute_toolbar_command(ToolbarCommand::SelectTool(AnnotationToolKind::Arrow));
    assert_eq!(state.tool_style.active_tool, None);
    state.handle_key_down(b'P' as u16, KeyMods::default(), &frames, false);
    assert!(state.relative_coords);
    assert!(state.format_cursor_coords().starts_with("相对("));
    state.handle_key_down(0x10, KeyMods::default(), &frames, false); // VK_SHIFT down alone does NOT cycle yet
    assert_eq!(state.color_format_idx, 0);
    state.handle_key_up(0x10); // standalone Shift key-up cycles RGB -> #HEX
    assert_eq!(state.color_format_idx, 1);
    state.handle_key_down(b'C' as u16, KeyMods::default(), &frames, false);
    let outcome = state.outcome.expect("Color pick should produce OverlayOutcome");
    assert_eq!(outcome.action, ShotAction::Close);
    assert_eq!(outcome.picked_color.as_deref(), Some("#0485f7"));

    // Verify all major PixPin post-capture action shortcuts
    let action_cases: &[(u16, KeyMods, ShotAction)] = &[
        (0x0D, KeyMods::default(), ShotAction::Copy),                   // Enter
        (b'T' as u16, ctrl, ShotAction::Pin),                           // Ctrl+T
        (b'S' as u16, ctrl, ShotAction::Save),                          // Ctrl+S
        (b'S' as u16, KeyMods { ctrl: true, shift: true, alt: false }, ShotAction::QuickSave),
        (b'P' as u16, ctrl, ShotAction::Print),                         // Ctrl+P
        (b'L' as u16, KeyMods::default(), ShotAction::LongShot),        // L
        (b'G' as u16, KeyMods::default(), ShotAction::GifShot),         // G
        (b'C' as u16, shift, ShotAction::CopyOcrText),                  // Shift+C
        (b'E' as u16, shift, ShotAction::OcrDocument),                  // Shift+E
        (b'Q' as u16, shift, ShotAction::OcrTable),                     // Shift+Q
        (b'F' as u16, shift, ShotAction::LatexRecognition),             // Shift+F
        (b'Q' as u16, ctrl, ShotAction::Translate),                     // Ctrl+Q
        (b'W' as u16, KeyMods { alt: true, ..Default::default() }, ShotAction::WinRoi),
        (b'D' as u16, KeyMods { alt: true, ..Default::default() }, ShotAction::Stitch),
    ];
    for &(vk, mods, expected) in action_cases {
        let mut st = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);
        st.cursor_pos = PhysicalPoint::new(-500, 1500);
        st.handle_key_down(vk, mods, &frames, false);
        assert_eq!(
            st.outcome.as_ref().map(|o| o.action),
            Some(expected),
            "Shortcut vk=0x{vk:X} mods={mods:?} did not emit {expected:?}"
        );
    }

    // Verify all 13 tool hotkeys Shift+1..0/-/=/[
    let mut tool_state = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);
    let tool_keys: &[(u16, AnnotationToolKind)] = &[
        (0x31, AnnotationToolKind::Geometry),
        (0x32, AnnotationToolKind::Polyline),
        (0x33, AnnotationToolKind::Arrow),
        (0x34, AnnotationToolKind::SerialNumber),
        (0x35, AnnotationToolKind::Pencil),
        (0x36, AnnotationToolKind::Highlighter),
        (0x37, AnnotationToolKind::Mosaic),
        (0xDB, AnnotationToolKind::AutoMosaic),        // VK_OEM_4 '['
        (0x38, AnnotationToolKind::Text),
        (0x39, AnnotationToolKind::Eraser),
        (0x30, AnnotationToolKind::Spotlight),
        (0xBB, AnnotationToolKind::MagnifierCallout),  // VK_OEM_PLUS '='
        (0xBD, AnnotationToolKind::Watermark),         // VK_OEM_MINUS '-'
    ];
    for &(vk, expected_tool) in tool_keys {
        tool_state.handle_key_down(vk, shift, &frames, false);
        assert_eq!(tool_state.tool_style.active_tool, Some(expected_tool));
    }

    // Verify Undo/Redo, Space toggle toolbar, F1 hints, F5 refresh, wheel param adjust, and Esc cancel
    let mut ed = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(PhysicalRect::new(-1200, 1200, 400, 300))),
        None,
    );
    ed.select_tool(AnnotationToolKind::Geometry);
    let w0 = ed.tool_style.stroke_width;
    ed.handle_mouse_wheel(2, KeyMods::default());
    assert!(ed.tool_style.stroke_width > w0);
    ed.handle_mouse_down(PhysicalPoint::new(-1150, 1250), KeyMods::default());
    ed.handle_mouse_move(PhysicalPoint::new(-1050, 1350), KeyMods::default());
    ed.handle_mouse_up(PhysicalPoint::new(-1050, 1350), KeyMods::default());
    assert_eq!(ed.scene.items.len(), 1);
    ed.handle_key_down(b'Z' as u16, ctrl, &frames, false);
    assert_eq!(ed.scene.items.len(), 0);
    ed.handle_key_down(b'Y' as u16, ctrl, &frames, false);
    assert_eq!(ed.scene.items.len(), 1);
    ed.handle_key_down(0x20, KeyMods::default(), &frames, false); // Space hides toolbar
    assert!(!ed.show_toolbar);
    ed.handle_key_down(0x70, KeyMods::default(), &frames, false); // F1 hints
    assert!(ed.show_shortcut_hints);
    ed.handle_key_down(0x74, KeyMods::default(), &frames, false); // F5 refresh
    assert_eq!(ed.refresh_requested, 1);
    // With confirm_key_close=true and 1 annotation present, 1st Esc prompts confirm, 2nd Esc cancels!
    ed.handle_key_down(0x1B, KeyMods::default(), &frames, false);
    assert!(ed.pending_close_confirm);
    assert!(!ed.cancelled);
    ed.handle_key_down(0x1B, KeyMods::default(), &frames, false);
    assert!(ed.cancelled);
}

#[test]
fn smart_erase_via_mosaic_tool_and_pdf_variants_and_narrow_monitor_toolbar() {
    // 1. SmartErase invoked directly through composite_annotations MosaicAnnotation
    let truth = make_gradient_frame(80, 80);
    let mut dirty = truth.data.to_vec();
    for y in 30..46 {
        for x in 30..46 {
            let p4 = ((y * 80 + x) * 4) as usize;
            dirty[p4..p4 + 4].copy_from_slice(&[255, 0, 0, 255]);
        }
    }
    let dirty_frame = RgbaFrame::from_vec(80, 80, 320, dirty).unwrap();
    let mut scene = AnnotationScene::default();
    scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
        region: MosaicRegion::Rect {
            bounds: RectF::new(29.0, 29.0, 18.0, 18.0),
            corner_radius: 0.0,
            rotation_deg: 0.0,
        },
        effect: MosaicEffect::SmartErase,
        strength: 50,
    }));
    let cleaned = composite_annotations(&dirty_frame, &scene, None, 0, None).unwrap();
    let center_px = cleaned.pixel_at(38, 38).unwrap();
    let truth_px = truth.pixel_at(38, 38).unwrap();
    assert!((center_px.r as i32 - truth_px.r as i32).abs() < 8);
    assert!((center_px.g as i32 - truth_px.g as i32).abs() < 8);

    // 2. Fit-mode PDF + lossy DCTDecode PDF + aspect-preserving Pixel resize
    let fit_pdf = export_image_bytes(
        &truth,
        None,
        &ExportOptions {
            format: ExportFormat::Pdf,
            quality: 80,
            resize: ExportResize::Pixels { width: 64, height: 0 },
            pdf: PdfExportConfig {
                margin_mm: 5.0,
                paginate_long_image: false,
                page_width_mm: 0.0,
                page_height_mm: 0.0,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert!(fit_pdf.starts_with(b"%PDF-1.4\n"));
    let fit_s = String::from_utf8_lossy(&fit_pdf);
    assert!(fit_s.contains("/Count 1"));
    assert!(fit_s.contains("/Filter /DCTDecode"));
    assert!(fit_s.contains("/Width 64 /Height 64"));

    // 3. Narrow negative-coordinate monitor at 200% DPI must never panic when clamping toolbar
    let tiny_mon = MonitorInfo {
        id: 9,
        device_name: r"\\.\DISPLAY9".into(),
        adapter_index: 1,
        output_index: 0,
        bounds: PhysicalRect::new(-400, -300, 400, 300),
        work_area: PhysicalRect::new(-400, -300, 400, 300),
        dpi_x: 192,
        dpi_y: 192,
        is_primary: false,
        is_hdr: false,
        refresh_hz: 60,
    };
    let vd = VirtualDesktop::from_monitors(vec![tiny_mon]);
    let st = OverlayState::new(
        AppConfig::default(),
        vd,
        Some(CaptureRegion::from_rect(PhysicalRect::new(-350, -250, 200, 150))),
        None,
    );
    assert!(st.toolbar_layout.visible);
}

#[test]
fn svg_watermark_layouts_and_live_text_typing_and_commit() {
    let base = RgbaFrame::new_solid(300, 200, RgbaColor::WHITE);

    // 1. SVG Watermark: Center must NOT rotate, must use text-anchor="middle";
    //    BottomRight must use text-anchor="end"; DiagonalTile must emit rotated tiled stamps with non-(0,0) pivot.
    {
        let mut sc_center = AnnotationScene::default();
        sc_center.push(AnnotationKind::Watermark(WatermarkAnnotation {
            text_template: "CENTER_MARK".into(),
            layout: WatermarkLayout::Center,
            opacity_percent: 40,
            font_size: 20.0,
            tile_spacing: 20,
            color: RgbaColor::rgb(20, 20, 20),
            auto_contrast_stroke: false,
            font_family: "Microsoft YaHei UI".into(),
        }));
        let svg_c = String::from_utf8(
            export_image_bytes(
                &base,
                Some(&sc_center),
                &ExportOptions {
                    format: ExportFormat::Svg,
                    ..Default::default()
                },
            )
            .unwrap(),
        )
        .unwrap();
        assert!(svg_c.contains("CENTER_MARK"));
        assert!(svg_c.contains("text-anchor=\"middle\""));
        assert!(!svg_c.contains("rotate(-30"), "Center watermark must not be rotated");

        let mut sc_br = AnnotationScene::default();
        sc_br.push(AnnotationKind::Watermark(WatermarkAnnotation {
            text_template: "RIGHT_MARK".into(),
            layout: WatermarkLayout::BottomRight,
            opacity_percent: 40,
            font_size: 18.0,
            tile_spacing: 20,
            color: RgbaColor::rgb(20, 20, 20),
            auto_contrast_stroke: false,
            font_family: "Microsoft YaHei UI".into(),
        }));
        let svg_br = String::from_utf8(
            export_image_bytes(
                &base,
                Some(&sc_br),
                &ExportOptions {
                    format: ExportFormat::Svg,
                    ..Default::default()
                },
            )
            .unwrap(),
        )
        .unwrap();
        assert!(svg_br.contains("RIGHT_MARK"));
        assert!(svg_br.contains("text-anchor=\"end\""));

        let mut sc_tile = AnnotationScene::default();
        sc_tile.push(AnnotationKind::Watermark(WatermarkAnnotation {
            text_template: "TILE".into(),
            layout: WatermarkLayout::DiagonalTile,
            opacity_percent: 30,
            font_size: 16.0,
            tile_spacing: 15,
            color: RgbaColor::rgb(80, 80, 80),
            auto_contrast_stroke: false,
            font_family: "Microsoft YaHei UI".into(),
        }));
        let svg_t = String::from_utf8(
            export_image_bytes(
                &base,
                Some(&sc_tile),
                &ExportOptions {
                    format: ExportFormat::Svg,
                    ..Default::default()
                },
            )
            .unwrap(),
        )
        .unwrap();
        assert!(svg_t.matches("rotate(-30 ").count() >= 4);
        assert!(!svg_t.contains("rotate(-30)"));
    }

    // 2. Interactive Text tool (Shift+8): live WM_CHAR typing, suppressing capture shortcuts, commit & prune empty
    let mon = MonitorInfo {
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
    };
    let desktop = VirtualDesktop::from_monitors(vec![mon.clone()]);
    let frames = vec![(mon, BgraFrame::new_solid(1920, 1080, RgbaColor::WHITE))];
    let mut st = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(PhysicalRect::new(100, 100, 500, 400))),
        None,
    );

    // Select Text tool & click inside selection -> enters live typing mode with empty text
    st.select_tool(AnnotationToolKind::Text);
    st.handle_mouse_down(PhysicalPoint::new(160, 180), KeyMods::default());
    let edit_id = st.editing_text_id.expect("Clicking Text tool should enter editing mode");
    assert_eq!(st.scene.items.len(), 1);

    // Pressing single-letter capture shortcuts (L, G, Q, C) while typing must NOT exit overlay!
    for vk in [b'L' as u16, b'G' as u16, b'Q' as u16, b'C' as u16, 0x0D] {
        st.handle_key_down(vk, KeyMods::default(), &frames, false);
        assert!(!st.is_done(), "Capture shortcut 0x{vk:X} fired while typing text!");
    }

    // Type custom multi-line UTF-16 text including emoji surrogate pair, CJK, and Backspace
    for ch in "Hello LGQCx".chars() {
        assert!(st.handle_char(ch));
    }
    assert!(st.handle_char('\u{0008}')); // Backspace removes trailing 'x'
    assert!(st.handle_char('\r'));       // Enter inserts newline
    let mut utf16_buf = [0u16; 2];
    for ch in "瞬贴🚀".chars() {
        for u in ch.encode_utf16(&mut utf16_buf).iter().copied() {
            st.handle_utf16_code_unit(u);
        }
    }

    // Alt+Arrow nudges active text position 1px while still editing
    st.handle_key_down(0x27, KeyMods { alt: true, ..Default::default() }, &frames, false);

    // Esc commits text WITHOUT cancelling the overlay!
    st.handle_key_down(0x1B, KeyMods::default(), &frames, false);
    assert_eq!(st.editing_text_id, None);
    assert!(!st.cancelled);

    let item = st.scene.items.iter().find(|it| it.id == edit_id).unwrap();
    match &item.kind {
        AnnotationKind::Text(t) => {
            assert_eq!(t.text, "Hello LGQC\n瞬贴🚀");
            assert_eq!(t.position.x, 61.0); // 60 + 1px Alt+Right nudge
        }
        other => panic!("Expected Text annotation, got {other:?}"),
    }

    // Clicking Text tool and immediately pressing Esc with empty text prunes the empty item cleanly
    st.handle_mouse_down(PhysicalPoint::new(300, 300), KeyMods::default());
    assert!(st.editing_text_id.is_some());
    assert_eq!(st.scene.items.len(), 2);
    st.handle_key_down(0x1B, KeyMods::default(), &frames, false);
    assert_eq!(st.editing_text_id, None);
    assert_eq!(st.scene.items.len(), 1);
    assert!(!st.cancelled);

    // With 1 text annotation present and confirm_key_close=true, next Esc prompts confirm, then confirms cancel
    st.handle_key_down(0x1B, KeyMods::default(), &frames, false);
    assert!(st.pending_close_confirm);
    assert!(!st.cancelled);
    st.handle_key_down(0x1B, KeyMods::default(), &frames, false);
    assert!(st.cancelled);
}

// ============================================================================
// 7. Full OverlayHost Live Wiring, 4 Capture Modes, Secondary Editing & Guard Tests
// ============================================================================

struct MockOverlayHost {
    ui_calls: Vec<(PhysicalPoint, UiDetectionMode)>,
    ui_hierarchy: Vec<PhysicalRect>,
    multi_windows: Vec<PhysicalRect>,
    refresh_calls: Vec<bool>,
    refresh_color: RgbaColor,
    auto_mosaic_detections: Vec<PrivacyDetection>,
    barcodes: Vec<BarcodeResult>,
    shot_history: Vec<(RgbaFrame, AnnotationScene)>,
    region_history: Vec<PhysicalRect>,
}

impl MockOverlayHost {
    fn new() -> Self {
        Self {
            ui_calls: Vec::new(),
            ui_hierarchy: vec![
                PhysicalRect::new(220, 220, 120, 40), // deepest button
                PhysicalRect::new(200, 180, 400, 300), // panel
                PhysicalRect::new(100, 100, 800, 600), // top-level window
            ],
            multi_windows: vec![
                PhysicalRect::new(100, 100, 400, 300),
                PhysicalRect::new(250, 200, 350, 250),
            ],
            refresh_calls: Vec::new(),
            refresh_color: RgbaColor::rgb(12, 200, 88),
            auto_mosaic_detections: vec![
                PrivacyDetection {
                    id: 1,
                    kind: PrivacyKind::Nickname,
                    bounds: RectF::new(20.0, 20.0, 80.0, 24.0),
                    group_key: Some("nick:alice".into()),
                    masked: true,
                },
                PrivacyDetection {
                    id: 2,
                    kind: PrivacyKind::Nickname,
                    bounds: RectF::new(20.0, 80.0, 80.0, 24.0),
                    group_key: Some("nick:alice".into()),
                    masked: true,
                },
                PrivacyDetection {
                    id: 3,
                    kind: PrivacyKind::Phone,
                    bounds: RectF::new(140.0, 20.0, 100.0, 24.0),
                    group_key: None,
                    masked: true,
                },
            ],
            barcodes: vec![BarcodeResult {
                format: BarcodeFormat::QrCode,
                payload: "https://swiftpin.example.com/demo".into(),
                bounds: RectF::new(10.0, 10.0, 80.0, 80.0),
                is_url: true,
            }],
            shot_history: Vec::new(),
            region_history: vec![
                PhysicalRect::new(50, 60, 320, 240),
                PhysicalRect::new(300, 200, 640, 480),
            ],
        }
    }
}

impl OverlayHost for MockOverlayHost {
    fn detect_ui_element(
        &mut self,
        pt: PhysicalPoint,
        mode: UiDetectionMode,
    ) -> Option<Vec<PhysicalRect>> {
        self.ui_calls.push((pt, mode));
        match mode {
            UiDetectionMode::Disabled => None,
            UiDetectionMode::WindowsOnly => {
                for &w in &self.multi_windows {
                    if w.contains(pt) {
                        return Some(vec![w]);
                    }
                }
                self.ui_hierarchy.last().copied().map(|r| vec![r])
            }
            UiDetectionMode::DetectElements => Some(self.ui_hierarchy.clone()),
        }
    }

    fn refresh_monitors(&mut self, include_cursor: bool) -> Option<Vec<(MonitorInfo, BgraFrame)>> {
        self.refresh_calls.push(include_cursor);
        let mon = MonitorInfo {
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
        };
        Some(vec![(
            mon,
            BgraFrame::new_solid(1920, 1080, self.refresh_color),
        )])
    }

    fn detect_auto_mosaic(&mut self, _crop: &RgbaFrame) -> Vec<PrivacyDetection> {
        self.auto_mosaic_detections.clone()
    }

    fn detect_barcodes(&mut self, _crop: &RgbaFrame) -> Vec<BarcodeResult> {
        self.barcodes.clone()
    }

    fn load_screenshot_history(&mut self, index: usize) -> Option<(RgbaFrame, AnnotationScene)> {
        self.shot_history.get(index).cloned()
    }

    fn load_region_history(&mut self, index: usize) -> Option<PhysicalRect> {
        self.region_history.get(index).copied()
    }
}

fn make_single_hd_desktop() -> (MonitorInfo, VirtualDesktop, Vec<(MonitorInfo, BgraFrame)>) {
    let mon = MonitorInfo {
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
    };
    let desktop = VirtualDesktop::from_monitors(vec![mon.clone()]);
    let frames = vec![(
        mon.clone(),
        BgraFrame::new_solid(1920, 1080, RgbaColor::rgb(240, 240, 240)),
    )];
    (mon, desktop, frames)
}

#[test]
fn requested_capture_action_applies_only_to_confirmation() {
    struct Confirm(ShotAction);
    impl OverlayHost for Confirm {
        fn confirmation_action(&self) -> Option<ShotAction> {
            Some(self.0)
        }
    }
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let region = CaptureRegion::from_rect(PhysicalRect::new(100, 100, 400, 300));
    for action in [ShotAction::Pin, ShotAction::CopyOcrText, ShotAction::LongShot, ShotAction::GifShot] {
        let mut host = Confirm(action);
        let mut state = OverlayState::new(AppConfig::default(), desktop.clone(), Some(region.clone()), None);
        state.handle_key_down_with_host(0x0D, KeyMods::default(), false, &mut frames, false, &mut host);
        assert_eq!(state.outcome.take().unwrap().action, action);
        state.handle_mouse_dblclick_with_host(PhysicalPoint::new(200, 200), &mut host, &frames);
        assert_eq!(state.outcome.take().unwrap().action, action);
        let ctrl = KeyMods { ctrl: true, ..Default::default() };
        state.handle_key_down_with_host(b'C' as u16, ctrl, false, &mut frames, false, &mut host);
        assert_eq!(state.outcome.take().unwrap().action, ShotAction::Copy);
    }
}

#[test]
fn overlay_host_uia_f5_automosaic_qr_and_history_work_end_to_end() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();

    // Seed screenshot history with 1 editable annotation
    let mut hist_scene = AnnotationScene::default();
    hist_scene.push(AnnotationKind::Geometry(GeometryAnnotation {
        bounds: RectF::new(10.0, 10.0, 50.0, 30.0),
        shape: GeometryShape::Rectangle { corner_radius: 4.0 },
        filled: false,
        stroke_width: 2.0,
        dash: LineDashStyle::Solid,
        color: RgbaColor::rgb(255, 0, 0),
        opacity: 1.0,
        rotation_deg: 0.0,
    }));
    let hist_frame = RgbaFrame::new_solid(400, 300, RgbaColor::rgb(80, 90, 200));
    host.shot_history.push((hist_frame.clone(), hist_scene));

    let mut cfg = AppConfig::default();
    cfg.screenshot.wheel_action = CaptureWheelAction::SwitchElementHierarchy;
    cfg.screenshot.qr_detect_mode = QrDetectMode::Auto;
    let mut state = OverlayState::new(cfg, desktop, None, None);

    // 1. Live UIA hover -> deepest element, wheel traverses hierarchy, Tab toggles WindowsOnly
    state.handle_mouse_move_with_host(
        PhysicalPoint::new(260, 235),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert_eq!(state.hover_rect, Some(PhysicalRect::new(220, 220, 120, 40)));
    // Wheel up traverses to parent panel (index 1)
    state.handle_mouse_wheel_with_host(1, KeyMods::default(), &mut host);
    assert_eq!(state.hover_rect, Some(PhysicalRect::new(200, 180, 400, 300)));
    // Tab toggles DetectElements -> WindowsOnly and re-queries!
    state.handle_key_down_with_host(0x09, KeyMods::default(), false, &mut frames, false, &mut host);
    assert_eq!(state.ui_detect_mode, UiDetectionMode::WindowsOnly);
    assert_eq!(state.hover_rect, Some(PhysicalRect::new(100, 100, 400, 300)));

    // Clicking hover rect selects it AND auto-scans QR banner (`QrDetectMode::Auto`)!
    state.handle_mouse_down_with_host(
        PhysicalPoint::new(260, 235),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    state.handle_mouse_up_with_host(
        PhysicalPoint::new(260, 235),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(state.selection_rect(), PhysicalRect::new(100, 100, 400, 300));
    assert!(state.qr_banner_visible);
    assert_eq!(state.detected_barcodes.len(), 1);

    // 2. Right-click quick-annotate detected UI element while Geometry tool is active!
    state.select_tool_with_host(AnnotationToolKind::Geometry, &mut host, &frames);
    state.ui_detect_mode = UiDetectionMode::DetectElements;
    assert_eq!(state.scene.items.len(), 0);
    state.handle_right_click_with_host(PhysicalPoint::new(260, 235), &mut host);
    assert_eq!(state.scene.items.len(), 1);
    // Selection is (100,100) so detected (220,220,120,40) becomes local (120,120,120,40)
    match &state.scene.items[0].kind {
        AnnotationKind::Geometry(g) => assert_eq!(g.bounds, RectF::new(120.0, 120.0, 120.0, 40.0)),
        other => panic!("Expected quick-annotated Geometry, got {other:?}"),
    }

    // 3. Live F5 Refresh & Backtick Cursor Toggle preserve selection & annotations!
    state.handle_key_down_with_host(0x74, KeyMods::default(), false, &mut frames, false, &mut host); // F5
    assert_eq!(host.refresh_calls, vec![false]);
    assert!(state.frames_refreshed);
    assert_eq!(state.selection_rect(), PhysicalRect::new(100, 100, 400, 300));
    assert_eq!(state.scene.items.len(), 1);
    assert_eq!(frames[0].1.pixel_at(10, 10), Some(RgbaColor::rgb(12, 200, 88)));

    state.handle_key_down_with_host(0xC0, KeyMods::default(), false, &mut frames, false, &mut host); // `
    assert!(state.include_cursor);
    assert_eq!(host.refresh_calls, vec![false, true]);

    // 4. Live Auto-Mosaic (`Shift+[`): calls detect_auto_mosaic, synced group_key click toggle, Ctrl+Drag manual box
    state.handle_key_down_with_host(
        0xDB,
        KeyMods { shift: true, ..Default::default() },
        false,
        &mut frames,
        false,
        &mut host,
    );
    assert_eq!(state.tool_style.active_tool, Some(AnnotationToolKind::AutoMosaic));
    let am_idx = state
        .scene
        .items
        .iter()
        .position(|it| matches!(it.kind, AnnotationKind::AutoMosaic(_)))
        .expect("AutoMosaic item should be created by host.detect_auto_mosaic");
    // Clicking first nick:alice box at local (40,30) -> world (140,130) unmasks BOTH nick:alice detections!
    state.handle_mouse_down_with_host(
        PhysicalPoint::new(140, 130),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    if let AnnotationKind::AutoMosaic(ref am) = state.scene.items[am_idx].kind {
        assert!(!am.detections[0].masked);
        assert!(!am.detections[1].masked, "Synced group_key must toggle together");
        assert!(am.detections[2].masked, "Unrelated phone detection stays masked");
    }
    // Ctrl+Drag adds a manual privacy box!
    let ctrl = KeyMods { ctrl: true, ..Default::default() };
    state.handle_mouse_down_with_host(
        PhysicalPoint::new(260, 260),
        ctrl,
        &mut host,
        &mut frames,
        true,
        false,
    );
    state.handle_mouse_move_with_host(PhysicalPoint::new(320, 300), ctrl, &mut host, false);
    state.handle_mouse_up_with_host(PhysicalPoint::new(320, 300), ctrl, &mut host, &frames);
    if let AnnotationKind::AutoMosaic(ref am) = state.scene.items[am_idx].kind {
        assert_eq!(am.detections.len(), 4);
        assert_eq!(am.detections[3].kind, PrivacyKind::Manual);
    }

    // 5. Region History (`R` / `Shift+R`) & Screenshot History (`,` / `.`)
    state.handle_key_down_with_host(b'R' as u16, KeyMods::default(), false, &mut frames, false, &mut host);
    assert_eq!(state.selection_rect(), PhysicalRect::new(50, 60, 320, 240));
    state.handle_key_down_with_host(b'R' as u16, KeyMods::default(), false, &mut frames, false, &mut host);
    assert_eq!(state.selection_rect(), PhysicalRect::new(300, 200, 640, 480));
    state.handle_key_down_with_host(
        b'R' as u16,
        KeyMods { shift: true, ..Default::default() },
        false,
        &mut frames,
        false,
        &mut host,
    );
    assert_eq!(state.selection_rect(), PhysicalRect::new(50, 60, 320, 240));

    // `,` loads historical screenshot + editable annotations
    state.handle_key_down_with_host(0xBC, KeyMods::default(), false, &mut frames, false, &mut host); // VK_OEM_COMMA
    assert_eq!(state.shot_history_idx, Some(0));
    assert!(state.history_base_override.is_some());
    assert_eq!(state.scene.items.len(), 1);
    // `.` steps back to live screen
    state.handle_key_down_with_host(0xBE, KeyMods::default(), false, &mut frames, false, &mut host); // VK_OEM_PERIOD
    assert_eq!(state.shot_history_idx, None);
    assert!(state.history_base_override.is_none());

    // Recall history again and click live QR "复制二维码内容" -> populates qr_text & base_override!
    state.handle_key_down_with_host(0xBC, KeyMods::default(), false, &mut frames, false, &mut host);
    state.handle_key_down_with_host(b'Q' as u16, KeyMods::default(), false, &mut frames, false, &mut host);
    if !state.qr_banner_visible {
        state.handle_key_down_with_host(b'Q' as u16, KeyMods::default(), false, &mut frames, false, &mut host);
    }
    assert!(state.qr_banner_visible);
    let copy_center = state.qr_copy_btn.center();
    state.handle_mouse_down_with_host(
        copy_center,
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    let out = state.outcome.expect("Clicking QR Copy button should produce OverlayOutcome");
    assert_eq!(out.action, ShotAction::CopyQrCodeText);
    assert_eq!(
        out.qr_text.as_deref(),
        Some("https://swiftpin.example.com/demo")
    );
    assert_eq!(
        out.base_override.as_ref().map(|f| (f.width, f.height)),
        Some((400, 300))
    );
}

#[test]
fn polyline_click_vertices_and_multiwindow_boolean_add_subtract() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();

    // 1. Polyline capture mode: true click-to-place vertices, double-click closes with ZERO duplicate vertex!
    let mut cfg = AppConfig::default();
    cfg.screenshot.polyline_corner_radius = 6;
    let mut poly = OverlayState::new(cfg, desktop.clone(), None, None);
    poly.region.mode = CaptureShapeMode::Polyline { corner_radius: 6 };
    let clicks = [
        PhysicalPoint::new(100, 100),
        PhysicalPoint::new(300, 100),
        PhysicalPoint::new(300, 260),
        PhysicalPoint::new(100, 260),
    ];
    for pt in clicks {
        poly.handle_mouse_down_with_host(pt, KeyMods::default(), &mut host, &mut frames, true, false);
        poly.handle_mouse_up_with_host(pt, KeyMods::default(), &mut host, &frames);
    }
    // Simulate Win32 LBUTTONDOWN right before LBUTTONDBLCLK at the final vertex (100,260)!
    poly.handle_mouse_down_with_host(
        PhysicalPoint::new(100, 260),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    poly.handle_mouse_dblclick_with_host(PhysicalPoint::new(100, 260), &mut host, &frames);
    assert!(poly.active_polyline_verts.is_empty());
    assert_eq!(poly.region.ops.len(), 1);
    match &poly.region.ops[0] {
        (RegionBoolOp::Add, RegionShape::Polygon { points, corner_radius }) => {
            assert_eq!(points.len(), 4, "Closing double-click must NOT duplicate final vertex");
            assert_eq!(*corner_radius, 6.0);
        }
        other => panic!("Expected Add Polygon, got {other:?}"),
    }
    // Verify compositor respects polyline polygon corner_radius (sharp corner pixel (0,0) clipped transparent!)
    let base = RgbaFrame::new_solid(200, 160, RgbaColor::rgb(20, 120, 220));
    let clipped = composite_annotations(&base, &AnnotationScene::default(), Some(&poly.region), 0, None).unwrap();
    assert_eq!(clipped.pixel_at(0, 0).unwrap().a, 0);
    assert_eq!(clipped.pixel_at(100, 80).unwrap().a, 255);

    // 2. Multi-Window capture mode with InfoBar [+ 增加区域] / [- 减去区域] boolean ops!
    let mut mw = OverlayState::new(AppConfig::default(), desktop, None, None);
    mw.region.mode = CaptureShapeMode::MultiWindow;
    // Click Window 1 (100,100,400,300) -> Add
    mw.handle_mouse_down_with_host(
        PhysicalPoint::new(150, 150),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    assert_eq!(mw.region.ops.len(), 1);
    assert_eq!(mw.region.ops[0].0, RegionBoolOp::Add);
    // Verify InfoBar has clickable [- 减去区域] button and click it!
    let sub_btn = mw
        .toolbar_layout
        .info_buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::SetBoolOp(RegionBoolOp::Subtract))
        .expect("InfoBar must expose [- 减去区域] toggle in MultiWindow mode")
        .bounds
        .center();
    mw.handle_mouse_down_with_host(sub_btn, KeyMods::default(), &mut host, &mut frames, true, false);
    assert_eq!(mw.region_bool_op, RegionBoolOp::Subtract);
    // Click Window 2 (250,200,350,250) at (550,260) (outside Window 1 & toolbar) -> Subtract!
    mw.handle_mouse_down_with_host(
        PhysicalPoint::new(550, 260),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    assert_eq!(mw.region.ops.len(), 2);
    assert_eq!(mw.region.ops[1].0, RegionBoolOp::Subtract);
    assert!(mw.region.contains_point(PointF::new(120.0, 120.0)));
    assert!(!mw.region.contains_point(PointF::new(300.0, 250.0)));
}

#[test]
fn standalone_shift_guard_builtin_shortcuts_stitch_and_outcome_effects() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();

    // 1. Standalone Shift guard: Shift+1, Shift+C, Shift+Arrow NEVER cycle color_format_idx!
    let mut st = OverlayState::new(
        AppConfig::default(),
        desktop.clone(),
        Some(CaptureRegion::from_rect(PhysicalRect::new(100, 100, 400, 300))),
        None,
    );
    let shift_mod = KeyMods { shift: true, ..Default::default() };
    // Press Shift down, then '1' (Shift+1 Geometry tool), then release Shift -> MUST NOT cycle color format!
    st.handle_key_down_with_host(0x10, KeyMods::default(), false, &mut frames, false, &mut host);
    st.handle_key_down_with_host(b'1' as u16, shift_mod, false, &mut frames, false, &mut host);
    st.handle_key_up(0x10);
    assert_eq!(st.tool_style.active_tool, Some(AnnotationToolKind::Geometry));
    assert_eq!(st.color_format_idx, 0, "Shift+1 must NOT cycle color format!");

    // Press Shift down, then VK_RIGHT (Shift+Arrow shrink), then release Shift -> MUST NOT cycle!
    st.handle_key_down_with_host(0x10, KeyMods::default(), false, &mut frames, false, &mut host);
    st.handle_key_down_with_host(0x27, shift_mod, false, &mut frames, false, &mut host);
    st.handle_key_up(0x10);
    assert_eq!(st.color_format_idx, 0, "Shift+Arrow must NOT cycle color format!");

    // Standalone Shift down + up with NO intervening key DOES cycle!
    st.handle_key_down_with_host(0x10, KeyMods::default(), false, &mut frames, false, &mut host);
    assert_eq!(st.color_format_idx, 0, "Must only cycle on key-up");
    st.handle_key_up(0x10);
    assert_eq!(st.color_format_idx, 1, "Standalone Shift key-up must cycle color format");

    // 2. Simulated wheel via `=` (`0xBB`) and `-` (`0xBD`) adjusts active tool stroke width!
    let w0 = st.tool_style.stroke_width;
    st.handle_key_down_with_host(0xBB, KeyMods::default(), false, &mut frames, false, &mut host);
    assert!(st.tool_style.stroke_width > w0);
    st.handle_key_down_with_host(0xBD, KeyMods::default(), false, &mut frames, false, &mut host);
    assert_eq!(st.tool_style.stroke_width, w0);

    // 3. Customized BuiltInShortcutsConfig (`screenshot.pin` rebound to `F9`) + Numpad merge (`Shift+Num2`)
    let mut custom_cfg = AppConfig::default();
    custom_cfg
        .builtin_shortcuts
        .screenshot
        .insert("pin".into(), "F9".into());
    let mut cst = OverlayState::new(
        custom_cfg,
        desktop.clone(),
        Some(CaptureRegion::from_rect(PhysicalRect::new(100, 100, 400, 300))),
        None,
    );
    // Shift+Numpad2 (`0x62`) selects Polyline when `merge_numpad_with_main == true`!
    cst.handle_key_down_with_host(0x62, shift_mod, true, &mut frames, false, &mut host);
    assert_eq!(cst.tool_style.active_tool, Some(AnnotationToolKind::Polyline));
    // Rebound `F9` (`0x78`) triggers Pin!
    cst.handle_key_down_with_host(0x78, KeyMods::default(), false, &mut frames, false, &mut host);
    assert_eq!(cst.outcome.as_ref().map(|o| o.action), Some(ShotAction::Pin));

    // 4. InfoBar Corner Radius, Shadow/Border, W×H numeric edit & Toolbar "拼图" -> ShotAction::Stitch!
    let mut fx_st = OverlayState::new(
        AppConfig::default(),
        desktop.clone(),
        Some(CaptureRegion::from_rect(PhysicalRect::new(100, 100, 400, 300))),
        None,
    );
    // Click W×H in InfoBar, type "640x480\r"
    let dim_btn = fx_st
        .toolbar_layout
        .info_buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::EditDimensions)
        .unwrap()
        .bounds
        .center();
    fx_st.handle_mouse_down(dim_btn, KeyMods::default());
    assert!(fx_st.editing_dims_buf.is_some());
    fx_st.editing_dims_buf = Some(String::new());
    for ch in "640x480\r".chars() {
        fx_st.handle_char(ch);
    }
    assert_eq!(fx_st.selection_rect().width, 640);
    assert_eq!(fx_st.selection_rect().height, 480);

    // Click 圆角 & 阴影/边框 in InfoBar
    let corner_btn = fx_st
        .toolbar_layout
        .info_buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::CycleCornerRadius)
        .unwrap()
        .bounds
        .center();
    fx_st.handle_mouse_down(corner_btn, KeyMods::default());
    fx_st.handle_mouse_down(corner_btn, KeyMods::default()); // 0 -> 8 -> 16
    assert_eq!(fx_st.corner_radius, 16);

    let effect_btn = fx_st
        .toolbar_layout
        .info_buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::CycleFrameEffect)
        .unwrap()
        .bounds
        .center();
    fx_st.handle_mouse_down(effect_btn, KeyMods::default()); // None -> Shadow
    assert!(matches!(fx_st.frame_effect, Some(CaptureFrameEffect::Shadow { .. })));

    // Open `···` Liquid Glass overflow popover and click "拼图" tile -> ShotAction::Stitch + corner_radius + frame_effect!
    let more_btn = fx_st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::ToggleSecondaryDrawer)
        .unwrap()
        .bounds
        .center();
    fx_st.handle_mouse_down(more_btn, KeyMods::default());
    let stitch_btn = fx_st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::OpenStitch)
        .unwrap()
        .bounds
        .center();
    fx_st.handle_mouse_down(stitch_btn, KeyMods::default());
    let outcome = fx_st.outcome.expect("OpenStitch must produce OverlayOutcome");
    assert_eq!(outcome.action, ShotAction::Stitch);
    assert_eq!(outcome.corner_radius, 16);
    assert!(matches!(
        outcome.frame_effect,
        Some(CaptureFrameEffect::Shadow { .. })
    ));

    // 5. Toolbar flip-above non-overlap (`P2-01`) & full 1..=100x Magnifier metrics (`P1-06`)
    let bottom_sel = PhysicalRect::new(200, 760, 800, 300);
    let mut flip_st = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(bottom_sel)),
        None,
    );
    flip_st.select_tool(AnnotationToolKind::Geometry);
    assert!(
        flip_st.toolbar_layout.primary_bar.bottom() <= bottom_sel.top(),
        "Primary bar should flip above bottom selection"
    );
    if let Some(sec) = flip_st.toolbar_layout.secondary_bar {
        assert!(
            sec.bottom() <= flip_st.toolbar_layout.primary_bar.top(),
            "Flipped secondary bar must stack ABOVE primary bar, never overlapping selection!"
        );
    }
    if let Some(pop) = flip_st.toolbar_layout.style_popover {
        assert!(
            pop.bottom() <= bottom_sel.top(),
            "Flipped style popover must NOT overlap selection!"
        );
    }

    let (_, c1, v1) = compute_magnifier_metrics(1, 1.0);
    let (_, c11, v11) = compute_magnifier_metrics(11, 1.0);
    let (_, c100, v100) = compute_magnifier_metrics(100, 1.0);
    assert!(c1 < c11 && c11 < c100, "Magnifier zoom must span full 1..=100x range");
    assert!(v1 > v11 && v11 > v100);
}

#[test]
fn corner_drag_is_undoable_and_privacy_detection_respects_the_setting() {
    let (_, desktop, frames) = make_single_hd_desktop();
    let mut cfg = AppConfig::default();
    cfg.annotation.auto_mosaic_privacy_enabled = false;
    let region = CaptureRegion::from_rect(PhysicalRect::new(100, 100, 600, 400));
    let mut state = OverlayState::new(cfg, desktop, Some(region), None);
    assert!(!state.run_auto_mosaic_with_host(&mut MockOverlayHost::new(), &frames));
    assert!(state.scene.items.is_empty());
    state.select_tool(AnnotationToolKind::Geometry);
    let mods = KeyMods::default();
    state.handle_mouse_down(PhysicalPoint::new(150, 150), mods);
    state.handle_mouse_move(PhysicalPoint::new(300, 260), mods);
    state.handle_mouse_up(PhysicalPoint::new(300, 260), mods);
    let radius = |s: &OverlayState| match &s.scene.items[0].kind {
        AnnotationKind::Geometry(GeometryAnnotation {
            shape: GeometryShape::Rectangle { corner_radius }, ..
        }) => *corner_radius,
        _ => panic!("expected a rectangle"),
    };
    let old = radius(&state);
    state.handle_mouse_down(PhysicalPoint::new(164 + old as i32, 164), mods);
    state.handle_mouse_move(PhysicalPoint::new(192, 164), mods);
    state.handle_mouse_up(PhysicalPoint::new(192, 164), mods);
    assert_eq!(radius(&state), 28.0);
    state.scene.undo();
    assert_eq!(radius(&state), old);
}

#[test]
fn secondary_editing_watermark_shift_constraints_and_no_double_composite() {
    let (_, desktop, _frames) = make_single_hd_desktop();
    let sel = PhysicalRect::new(100, 100, 600, 400);
    let mut st = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(sel)),
        None,
    );

    // 1. Shift square constraint on Geometry + handle resize + outer rotation (15° Shift snap)
    st.select_tool(AnnotationToolKind::Geometry);
    let shift = KeyMods { shift: true, ..Default::default() };
    st.handle_mouse_down(PhysicalPoint::new(150, 150), shift);
    st.handle_mouse_move(PhysicalPoint::new(250, 190), shift); // dx=100, dy=40 -> snapped to 100x100 square!
    st.handle_mouse_up(PhysicalPoint::new(250, 190), shift);
    let geo_id = st.scene.selected_id.unwrap();
    match &st.scene.items[0].kind {
        AnnotationKind::Geometry(g) => {
            assert_eq!(g.bounds.width, g.bounds.height);
            assert_eq!(g.bounds.width, 100.0);
        }
        other => panic!("Expected Geometry, got {other:?}"),
    }
    // Drag bottom-right resize handle at local (150,150) -> world (250,250) by (+30, +20)
    st.handle_mouse_down(PhysicalPoint::new(250, 250), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(280, 270), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(280, 270), KeyMods::default());
    match &st.scene.items.iter().find(|i| i.id == geo_id).unwrap().kind {
        AnnotationKind::Geometry(g) => {
            assert_eq!(g.bounds.width, 130.0);
            assert_eq!(g.bounds.height, 120.0);
        }
        _ => unreachable!(),
    }
    // Drag outer rotation handle above top-center (local x=115, y=50-22=28 -> world (215,128))
    st.handle_mouse_down(PhysicalPoint::new(215, 128), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(280, 210), shift);
    st.handle_mouse_up(PhysicalPoint::new(280, 210), shift);
    match &st.scene.items.iter().find(|i| i.id == geo_id).unwrap().kind {
        AnnotationKind::Geometry(g) => {
            assert!(g.rotation_deg.abs() > 1.0, "Rotation handle must rotate Geometry");
            assert!((g.rotation_deg % 15.0).abs() < 1e-3, "Shift rotation must snap to 15°");
        }
        _ => unreachable!(),
    }

    // 2. Arrow: Bezier midpoint bend handle + double-click inline comment!
    st.select_tool(AnnotationToolKind::Arrow);
    st.handle_mouse_down(PhysicalPoint::new(200, 300), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(400, 300), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(400, 300), KeyMods::default());
    let arr_id = st.scene.selected_id.unwrap();
    // Bend handle sits at midpoint world (300,300); drag up to (300,250)
    st.handle_mouse_down(PhysicalPoint::new(300, 300), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(300, 250), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(300, 250), KeyMods::default());
    match &st.scene.items.iter().find(|i| i.id == arr_id).unwrap().kind {
        AnnotationKind::Arrow(a) => assert!(a.bend_control.is_some()),
        _ => unreachable!(),
    }
    // Double-click Arrow -> inline comment typing
    st.handle_mouse_dblclick(PhysicalPoint::new(300, 250));
    assert_eq!(st.editing_arrow_comment_id, Some(arr_id));
    for ch in "步骤A\r".chars() {
        st.handle_char(ch);
    }
    assert_eq!(st.editing_arrow_comment_id, None);
    match &st.scene.items.iter().find(|i| i.id == arr_id).unwrap().kind {
        AnnotationKind::Arrow(a) => {
            assert_eq!(a.comment.as_ref().map(|c| c.text.as_str()), Some("步骤A"));
        }
        _ => unreachable!(),
    }

    // 3. SerialNumber: 4-corner buttons (toggle arrow, style cycle, note edit, delete)
    st.select_tool(AnnotationToolKind::SerialNumber);
    st.handle_mouse_down(PhysicalPoint::new(500, 250), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(500, 250), KeyMods::default());
    let sn_id = st.scene.selected_id.unwrap();
    // Position is local (400,150), radius=14, off=25:
    // bottom-right toggle_arrow = local (425,175) -> world (525,275)
    st.handle_mouse_down(PhysicalPoint::new(525, 275), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(525, 275), KeyMods::default());
    // bottom-left cycle_style = local (375,175) -> world (475,275)
    st.handle_mouse_down(PhysicalPoint::new(475, 275), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(475, 275), KeyMods::default());
    // top-left edit_note = local (375,125) -> world (475,225)
    st.handle_mouse_down(PhysicalPoint::new(475, 225), KeyMods::default());
    assert_eq!(st.editing_serial_note_id, Some(sn_id));
    for ch in "注释\r".chars() {
        st.handle_char(ch);
    }
    match &st.scene.items.iter().find(|i| i.id == sn_id).unwrap().kind {
        AnnotationKind::SerialNumber(sn) => {
            assert!(sn.arrow_tip.is_some());
            assert_ne!(sn.style, SerialBadgeStyle::FilledCircle);
            assert_eq!(sn.note.as_ref().map(|n| n.text.as_str()), Some("注释"));
        }
        _ => unreachable!(),
    }
    // top-right delete = local (425,125) -> world (525,225)
    st.handle_mouse_down(PhysicalPoint::new(525, 225), KeyMods::default());
    assert!(st.scene.items.iter().all(|i| i.id != sn_id));

    // 4. Watermark inline text edit + layout cycling
    st.select_tool(AnnotationToolKind::Watermark);
    assert!(st.editing_watermark);
    st.tool_style.watermark_text.clear();
    for ch in "内部资料 $yyyy$\r".chars() {
        st.handle_char(ch);
    }
    assert!(!st.editing_watermark);
    st.execute_toolbar_command(ToolbarCommand::CycleVariant);
    let wm = st
        .scene
        .items
        .iter()
        .find_map(|it| match &it.kind {
            AnnotationKind::Watermark(w) => Some(w),
            _ => None,
        })
        .expect("Watermark item should exist");
    assert_eq!(wm.text_template, "内部资料 $yyyy$");
    assert_eq!(wm.layout, WatermarkLayout::TopLeft);

    // 4b. MagnifierCallout: independent drag of sampling box (`source_center`) vs lens (`display_bounds`)
    st.select_tool(AnnotationToolKind::MagnifierCallout);
    st.handle_mouse_down(PhysicalPoint::new(200, 200), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(320, 200), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(320, 200), KeyMods::default());
    let mc_id = st.scene.selected_id.unwrap();
    let (src0, disp0) = match &st.scene.items.iter().find(|i| i.id == mc_id).unwrap().kind {
        AnnotationKind::MagnifierCallout(mc) => (mc.source_center, mc.display_bounds),
        _ => unreachable!(),
    };
    // Drag sampling box at local (100,100) -> world (200,200) by (+20, +10)
    st.handle_mouse_down(PhysicalPoint::new(200, 200), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(220, 210), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(220, 210), KeyMods::default());
    match &st.scene.items.iter().find(|i| i.id == mc_id).unwrap().kind {
        AnnotationKind::MagnifierCallout(mc) => {
            assert_eq!(mc.source_center, PointF::new(src0.x + 20.0, src0.y + 10.0));
            assert_eq!(mc.display_bounds, disp0, "Dragging source box must not move lens");
        }
        _ => unreachable!(),
    }
    // Drag lens interior at world (320,200) by (0, +25)
    st.handle_mouse_down(PhysicalPoint::new(320, 200), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(320, 225), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(320, 225), KeyMods::default());
    match &st.scene.items.iter().find(|i| i.id == mc_id).unwrap().kind {
        AnnotationKind::MagnifierCallout(mc) => {
            assert_eq!(mc.source_center, PointF::new(src0.x + 20.0, src0.y + 10.0), "Dragging lens must not move source");
            assert_eq!(mc.display_bounds.y, disp0.y + 25.0);
        }
        _ => unreachable!(),
    }

    // 5. SecondaryEditMode::TextOnly honors text-only restriction
    st.config.annotation.secondary_edit_mode = SecondaryEditMode::TextOnly;
    st.select_tool(AnnotationToolKind::Geometry);
    assert_eq!(st.scene.items.iter().filter(|i| i.id == geo_id).count(), 1);

    // 6. export_image_bytes with `scene: None` does NOT double-composite (`P0-06`)
    let base = RgbaFrame::new_solid(64, 64, RgbaColor::WHITE);
    let mut hl_scene = AnnotationScene::default();
    hl_scene.push(AnnotationKind::Highlighter(HighlighterAnnotation {
        geometry: HighlighterGeometry::Rect(RectF::new(0.0, 0.0, 64.0, 64.0)),
        blend: HighlighterBlend::SemiTransparent,
        stroke_width: 10.0,
        color: RgbaColor::rgb(255, 0, 0),
        opacity: 0.5,
    }));
    let once = composite_annotations(&base, &hl_scene, None, 0, None).unwrap();
    let exported_png = export_image_bytes(
        &once,
        None,
        &ExportOptions {
            format: ExportFormat::Png,
            ..Default::default()
        },
    )
    .unwrap();
    let mut dec = png::Decoder::new(Cursor::new(&exported_png)).read_info().unwrap();
    let mut decoded = vec![0u8; dec.output_buffer_size().unwrap()];
    dec.next_frame(&mut decoded).unwrap();
    assert_eq!(
        &decoded[0..4],
        &once.data[0..4],
        "Passing already-composited frame with scene=None must preserve exact pixel alpha/color without double-compositing"
    );
}

// ============================================================================
// 14. Sub-Detent Wheel Accumulator, Full 13-Tool Wheel Matrix, Live Editing & HUD Lifecycle
// ============================================================================

fn make_test_primary_monitor() -> MonitorInfo {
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
    }
}

#[test]
fn remapped_overlay_controls_ignore_old_keys_and_release_refresh() {
    let mut cfg = AppConfig::default();
    cfg.builtin_shortcuts.screenshot.insert("toggle_toolbar".into(), "F6".into());
    cfg.builtin_shortcuts.screenshot.insert("refresh_frame".into(), "F7".into());
    cfg.builtin_shortcuts.shared.insert("close".into(), "F8".into());
    let desktop = VirtualDesktop::from_monitors(vec![make_test_primary_monitor()]);
    let sel = CaptureRegion::from_rect(PhysicalRect::new(100, 100, 800, 600));
    let mut st = OverlayState::new(cfg, desktop, Some(sel), None);
    let visible = st.show_toolbar;
    for vk in [0x20, 0x74, 0x1B] {
        st.handle_key_down(vk, KeyMods::default(), &[], false);
        assert!(!st.f5_held && !st.cancelled && st.show_toolbar == visible);
        st.handle_key_up(vk);
    }
    st.handle_key_down(0x75, KeyMods::default(), &[], false);
    assert_ne!(st.show_toolbar, visible);
    st.handle_key_down(0x76, KeyMods::default(), &[], false);
    assert!(st.f5_held);
    st.handle_key_up(0x76);
    assert!(!st.f5_held);
    st.handle_key_down(0x77, KeyMods::default(), &[], false);
    assert!(st.cancelled);
}

#[test]
fn wheel_accumulator_full_13_tool_matrix_live_edit_and_hud_lifecycle() {
    let mon = make_test_primary_monitor();
    let desktop = VirtualDesktop::from_monitors(vec![mon]);
    let sel = CaptureRegion::from_rect(PhysicalRect::new(100, 100, 800, 600));
    let mut st = OverlayState::new(AppConfig::default(), desktop, Some(sel), None);
    st.cursor_pos = PhysicalPoint::new(400, 350);
    let mut noop = NoopOverlayHost;
    let ctrl = KeyMods {
        ctrl: true,
        shift: false,
        alt: false,
    };
    let shift = KeyMods {
        ctrl: false,
        shift: true,
        alt: false,
    };

    // 1. Non-linear stroke step ladder verification
    assert_eq!(STROKE_WIDTH_STEPS.first(), Some(&1.0));
    assert_eq!(STROKE_WIDTH_STEPS.last(), Some(&50.0));
    assert_eq!(step_nonlinear_stroke_width(3.0, 1, 50.0), 4.0);
    assert_eq!(step_nonlinear_stroke_width(6.0, 1, 50.0), 8.0);
    assert_eq!(step_nonlinear_stroke_width(8.0, -1, 50.0), 6.0);

    // 2. Sub-detent precision wheel accumulator: 3x (+30) = 90 (no fire yet), 4th (+30) = 120 -> 1 detent!
    st.select_tool(AnnotationToolKind::Geometry);
    let w_init = st.tool_style.stroke_width;
    assert!(!st.handle_raw_wheel_delta(30, KeyMods::default(), &mut noop));
    assert!(!st.handle_raw_wheel_delta(30, KeyMods::default(), &mut noop));
    assert!(!st.handle_raw_wheel_delta(30, KeyMods::default(), &mut noop));
    assert_eq!(st.tool_style.stroke_width, w_init);
    assert_eq!(st.wheel_accum, 90);
    assert!(st.handle_raw_wheel_delta(30, KeyMods::default(), &mut noop));
    assert_eq!(st.wheel_accum, 0);
    assert!(st.tool_style.stroke_width > w_init);
    // Direction reversal clears partial accumulator before accumulating opposite sign
    assert!(!st.handle_raw_wheel_delta(40, KeyMods::default(), &mut noop));
    assert_eq!(st.wheel_accum, 40);
    assert!(!st.handle_raw_wheel_delta(-40, KeyMods::default(), &mut noop));
    assert_eq!(st.wheel_accum, -40);

    // 3. Full 13-tool Wheel / Ctrl+Wheel / Shift+Wheel Matrix + HUD Pill readings!
    let all_tools = [
        AnnotationToolKind::Geometry,
        AnnotationToolKind::Polyline,
        AnnotationToolKind::Arrow,
        AnnotationToolKind::SerialNumber,
        AnnotationToolKind::Pencil,
        AnnotationToolKind::Highlighter,
        AnnotationToolKind::Mosaic,
        AnnotationToolKind::AutoMosaic,
        AnnotationToolKind::Text,
        AnnotationToolKind::Eraser,
        AnnotationToolKind::Spotlight,
        AnnotationToolKind::MagnifierCallout,
        AnnotationToolKind::Watermark,
    ];
    for tool in all_tools {
        st.scene.selected_id = None;
        st.select_tool(tool);
        st.editing_watermark = false;
        assert!(
            st.handle_mouse_wheel(1, KeyMods::default()),
            "Wheel must adjust primary param for {tool:?}"
        );
        let hud = st.wheel_hud.as_ref().expect("Wheel HUD must appear");
        assert!(!hud.label.is_empty() && !hud.value_text.is_empty());

        assert!(
            st.handle_mouse_wheel(1, ctrl),
            "Ctrl+Wheel must adjust secondary param for {tool:?}"
        );
        assert!(st.wheel_hud.is_some());

        assert!(
            st.handle_mouse_wheel(1, shift),
            "Shift+Wheel must adjust tertiary/fallback param for {tool:?}"
        );
    }

    // Specific tool matrix checks:
    // Text: Wheel adjusts font size, Ctrl+Wheel adjusts background opacity
    st.select_tool(AnnotationToolKind::Text);
    let fs0 = st.tool_style.text_font_size;
    let bg_op0 = st.tool_style.text_bg_opacity;
    st.handle_mouse_wheel(2, KeyMods::default());
    assert!(st.tool_style.text_font_size > fs0);
    st.handle_mouse_wheel(-2, ctrl);
    assert!(st.tool_style.text_bg_opacity < bg_op0);

    // SerialNumber: Wheel adjusts badge radius, Ctrl+Wheel adjusts next sequence number!
    st.select_tool(AnnotationToolKind::SerialNumber);
    let sr0 = st.tool_style.serial_radius;
    let sn0 = st.scene.next_serial;
    st.handle_mouse_wheel(1, KeyMods::default());
    assert!(st.tool_style.serial_radius > sr0);
    st.handle_mouse_wheel(3, ctrl);
    assert_eq!(st.scene.next_serial, sn0 + 3);

    // Mosaic: brush mode adjusts brush width; rect mode adjusts strength; Ctrl+Wheel adjusts strength!
    st.select_tool(AnnotationToolKind::Mosaic);
    st.tool_style.mosaic_is_rect = false;
    let mb0 = st.tool_style.mosaic_brush_width;
    st.handle_mouse_wheel(1, KeyMods::default());
    assert!(st.tool_style.mosaic_brush_width > mb0);
    st.tool_style.mosaic_is_rect = true;
    let ms0 = st.tool_style.mosaic_strength;
    st.handle_mouse_wheel(1, KeyMods::default());
    assert!(st.tool_style.mosaic_strength > ms0);
    let ms1 = st.tool_style.mosaic_strength;
    st.handle_mouse_wheel(-1, ctrl);
    assert!(st.tool_style.mosaic_strength < ms1);

    // Spotlight: Wheel adjusts dark mask opacity, Ctrl+Wheel adjusts border width!
    st.select_tool(AnnotationToolKind::Spotlight);
    let sp_op0 = st.tool_style.spotlight_opacity;
    st.handle_mouse_wheel(-1, KeyMods::default());
    assert!(st.tool_style.spotlight_opacity < sp_op0);
    let sp_bw0 = st.tool_style.spotlight_border_width;
    st.handle_mouse_wheel(2, ctrl);
    assert!(st.tool_style.spotlight_border_width > sp_bw0);

    // MagnifierCallout: Wheel adjusts magnification (+/-0.2x)
    st.select_tool(AnnotationToolKind::MagnifierCallout);
    let mz0 = st.tool_style.magnifier_zoom;
    st.handle_mouse_wheel(1, KeyMods::default());
    assert!((st.tool_style.magnifier_zoom - (mz0 + 0.2)).abs() < 1e-3);

    // 4. Live wheel editing of a SELECTED annotation (EVEN when active_tool is None!) + 400ms Undo coalescing!
    st.select_tool(AnnotationToolKind::Geometry);
    st.tool_style.stroke_width = 3.0;
    st.handle_mouse_down(PhysicalPoint::new(200, 200), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(360, 320), KeyMods::default());
    st.handle_mouse_up(PhysicalPoint::new(360, 320), KeyMods::default());
    let geo_id = st.scene.selected_id.expect("Drawn geometry must be selected");
    // Deselect active drawing tool so active_tool == None while annotation remains selected!
    st.tool_style.active_tool = None;
    // Scroll 3 rapid ticks within 400ms -> should live-resize stroke AND coalesce into 1 Undo step!
    assert!(st.handle_mouse_wheel(1, KeyMods::default()));
    assert!(st.handle_mouse_wheel(1, KeyMods::default()));
    assert!(st.handle_mouse_wheel(1, KeyMods::default()));
    let resized_w = match &st.scene.items.iter().find(|i| i.id == geo_id).unwrap().kind {
        AnnotationKind::Geometry(g) => g.stroke_width,
        _ => unreachable!(),
    };
    assert!(resized_w > 3.0, "Live wheel must resize selected annotation stroke");
    // ONE single Undo restores original 3.0 stroke width!
    assert!(st.scene.undo());
    let undone_w = match &st.scene.items.iter().find(|i| i.id == geo_id).unwrap().kind {
        AnnotationKind::Geometry(g) => g.stroke_width,
        _ => unreachable!(),
    };
    assert_eq!(
        undone_w, 3.0,
        "3 rapid wheel ticks within 400ms must coalesce into ONE single Undo step!"
    );

    // 5. Alt+Wheel loupe zoom when no active tool & no selected annotation
    st.scene.selected_id = None;
    st.tool_style.active_tool = None;
    st.alt_held = true;
    let lz0 = st.config.screenshot.magnifier.zoom_factor;
    assert!(st.handle_mouse_wheel(1, KeyMods::default()));
    assert!(st.config.screenshot.magnifier.zoom_factor > lz0);
    st.alt_held = false;

    // 6. Transient WheelHudState lifecycle (fade-in -> hold -> fade-out -> expired -> 0% idle GPU!)
    let mut hud = WheelHudState::new(
        "线宽",
        "6 px".into(),
        0.35,
        RgbaColor::rgb(239, 68, 68),
        false,
    );
    let t0 = Instant::now();
    hud.updated_at = t0;
    let (a_in, y_in) = hud.sample(t0 + Duration::from_millis(20)).unwrap();
    assert!(a_in > 0.0 && a_in < 1.0 && y_in > 0.0);
    let (a_hold, y_hold) = hud.sample(t0 + Duration::from_millis(400)).unwrap();
    assert!((a_hold - 1.0).abs() < 1e-4 && y_hold.abs() < 1e-4);
    let (a_out, _) = hud.sample(t0 + Duration::from_millis(1080)).unwrap();
    assert!(a_out > 0.0 && a_out < 1.0);
    assert!(hud.sample(t0 + Duration::from_millis(1250)).is_none());

    st.wheel_hud = Some(hud);
    assert!(st.needs_anim_tick(t0 + Duration::from_millis(400)));
    assert!(st.step_animations(t0 + Duration::from_millis(1300)));
    assert!(st.wheel_hud.is_none());
    assert!(
        !st.needs_anim_tick(t0 + Duration::from_millis(1300)),
        "After HUD expires and springs settle, needs_anim_tick MUST be false (0% idle GPU!)"
    );
}

// ============================================================================
// 15. Space+Drag Move-in-Flight, Alt+Drag Center-Scale & Proximity Auto-Dodge
// ============================================================================

#[test]
fn space_drag_move_in_flight_alt_center_scale_and_proximity_auto_dodge() {
    let mon = make_test_primary_monitor();
    let desktop = VirtualDesktop::from_monitors(vec![mon]);
    let mut st = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);

    // 1. Space+Drag move-in-flight while CreatingRect
    st.handle_mouse_down(PhysicalPoint::new(200, 200), KeyMods::default());
    st.handle_mouse_move(PhysicalPoint::new(400, 350), KeyMods::default());
    assert_eq!(st.selection_rect(), PhysicalRect::new(200, 200, 200, 150));
    // Hold Space and drag by (+50, +40) -> selection translates keeping exact 200x150 size!
    st.space_held = true;
    st.handle_mouse_move(PhysicalPoint::new(450, 390), KeyMods::default());
    assert_eq!(st.selection_rect(), PhysicalRect::new(250, 240, 200, 150));
    // Release Space and continue dragging by (+30, +20) -> zero jump!
    st.space_held = false;
    st.handle_mouse_move(PhysicalPoint::new(480, 410), KeyMods::default());
    assert_eq!(st.selection_rect(), PhysicalRect::new(250, 240, 230, 170));
    st.handle_mouse_up(PhysicalPoint::new(480, 410), KeyMods::default());
    assert_eq!(st.selection_rect(), PhysicalRect::new(250, 240, 230, 170));

    // 2. Alt+Drag center-scale resizing on BottomRight handle
    let sel0 = st.selection_rect();
    let center0 = sel0.center();
    let alt = KeyMods {
        ctrl: false,
        shift: false,
        alt: true,
    };
    st.handle_mouse_down(PhysicalPoint::new(sel0.right(), sel0.bottom()), alt);
    st.handle_mouse_move(
        PhysicalPoint::new(sel0.right() + 20, sel0.bottom() + 10),
        alt,
    );
    st.handle_mouse_up(
        PhysicalPoint::new(sel0.right() + 20, sel0.bottom() + 10),
        alt,
    );
    let sel1 = st.selection_rect();
    assert_eq!(sel1.width, sel0.width + 40);
    assert_eq!(sel1.height, sel0.height + 20);
    assert!((sel1.center().x - center0.x).abs() <= 1);
    assert!((sel1.center().y - center0.y).abs() <= 1);

    // 3. Proximity Auto-Dodge when fullscreen selection docks toolbar INSIDE selection!
    let full_sel = CaptureRegion::from_rect(PhysicalRect::new(0, 0, 1920, 1080));
    let mut fs = OverlayState::new(AppConfig::default(), desktop, Some(full_sel), None);
    assert!(
        fs.toolbar_layout.docked_inside_selection,
        "Fullscreen selection must dock toolbar inside bottom-right with proximity auto-dodge!"
    );
    fs.select_tool(AnnotationToolKind::Pencil);
    // Start drawing outside toolbar, then drag right through toolbar area
    let bar_center = fs.toolbar_layout.primary_bar.center();
    fs.handle_mouse_down(PhysicalPoint::new(100, 100), KeyMods::default());
    fs.handle_mouse_move(bar_center, KeyMods::default());
    assert!(
        (fs.target_toolbar_dodge_alpha() - 0.18).abs() < 1e-3,
        "Dragging near inside-docked toolbar must target 18% dodge opacity!"
    );
    // Advance spring animation until toolbar_dodge_alpha drops below 0.55 (auto-dodge pass-through!)
    let mut now = Instant::now();
    for _ in 0..40 {
        now += Duration::from_millis(16);
        fs.step_animations(now);
    }
    assert!(
        fs.toolbar_dodge_alpha < 0.25 && fs.is_toolbar_dodging(),
        "Toolbar dodge alpha must smoothly converge to ~0.18 (got {})",
        fs.toolbar_dodge_alpha
    );
    // Clicking right over the dodged toolbar passes through to draw instead of activating a toolbar button!
    fs.handle_mouse_up(bar_center, KeyMods::default());
    let count_before = fs.scene.items.len();
    fs.handle_mouse_down(bar_center, KeyMods::default());
    fs.handle_mouse_move(bar_center.offset(30, 10), KeyMods::default());
    fs.handle_mouse_up(bar_center.offset(30, 10), KeyMods::default());
    assert!(
        fs.scene.items.len() > count_before,
        "Drawing while toolbar is dodging must pass cleanly underneath!"
    );
}

// ============================================================================
// 16. Five-Monitor Per-Monitor Dirty Bitmask & Zero Idle GPU Invariant
// ============================================================================

#[test]
fn dirty_monitor_bitmask_five_monitors_and_zero_idle_redraws() {
    let bounds = vec![
        PhysicalRect::new(-1920, 0, 1920, 1080),
        PhysicalRect::new(0, 0, 3840, 2160),
        PhysicalRect::new(3840, 0, 2560, 1440),
        PhysicalRect::new(0, -1440, 2560, 1440),
        PhysicalRect::new(2560, -1080, 1920, 1080),
    ];
    let mut tracker = DirtyMonitorTracker::new();
    // At rest: 0 dirty monitors!
    assert!(!tracker.is_any_dirty());
    assert_eq!(tracker.dirty_count(), 0);

    // Cursor move solely on monitor #2 (4K primary -> right QHD monitor #2)
    tracker.mark_point(&bounds, PhysicalPoint::new(4100, 500));
    assert_eq!(tracker.dirty_count(), 1);
    assert!(tracker.is_dirty(2));
    assert!(!tracker.is_dirty(0));
    assert!(!tracker.is_dirty(1));
    assert!(!tracker.is_dirty(3));
    assert!(!tracker.is_dirty(4));

    let mask = tracker.take_mask();
    assert_eq!(mask, 1u32 << 2);
    assert!(!tracker.is_any_dirty());

    // Selection spanning negative left monitor #0 and primary monitor #1
    tracker.mark_rect(&bounds, PhysicalRect::new(-300, 200, 800, 400));
    assert_eq!(tracker.dirty_count(), 2);
    assert!(tracker.is_dirty(0));
    assert!(tracker.is_dirty(1));
    assert!(!tracker.is_dirty(2));

    tracker.clear();
    tracker.mark_all(bounds.len());
    assert_eq!(tracker.dirty_count(), 5);
    assert_eq!(tracker.take_mask(), 0b11111);
}

// ============================================================================
// 17. Async OverlayHost QR / UIA Non-Blocking Push & Inline Text Caret/Selection/IME
// ============================================================================

#[derive(Default)]
struct AsyncMockHost {
    async_qr_requests: Vec<u64>,
    pending_qr_result: Option<(u64, Vec<BarcodeResult>)>,
    pending_uia: Option<Vec<PhysicalRect>>,
}

impl OverlayHost for AsyncMockHost {
    fn request_async_barcodes(&mut self, seq: u64, _crop: RgbaFrame, _notify_hwnd: isize) -> bool {
        self.async_qr_requests.push(seq);
        true
    }
    fn poll_async_barcodes(&mut self) -> Option<(u64, Vec<BarcodeResult>)> {
        self.pending_qr_result.take()
    }
    fn poll_async_uia(
        &mut self,
        _pt: PhysicalPoint,
        _mode: UiDetectionMode,
    ) -> Option<Vec<PhysicalRect>> {
        self.pending_uia.take()
    }
}

#[test]
fn async_overlay_host_barcodes_uia_and_inline_text_caret_selection_ime() {
    let mon = make_test_primary_monitor();
    let desktop = VirtualDesktop::from_monitors(vec![mon.clone()]);
    let frame = BgraFrame::new_solid(1920, 1080, RgbaColor::rgb(240, 242, 248));
    let mut frames = vec![(mon, frame)];
    let mut host = AsyncMockHost::default();

    let mut cfg = AppConfig::default();
    cfg.screenshot.qr_detect_mode = QrDetectMode::Auto;
    let mut st = OverlayState::new(cfg, desktop, None, None);
    // Simulate active native HWND so OverlayState uses non-blocking request_async_barcodes!
    st.notify_hwnd = 0x1234;

    // 1. Async UIA delivery & hover spring convergence
    let uia_r = PhysicalRect::new(100, 120, 420, 300);
    assert!(st.apply_async_uia(vec![uia_r]));
    assert_eq!(st.hover_rect, Some(uia_r));
    assert!(st.visual_hover_rect.is_some());
    // Move to a second UIA rect -> smooth spring animates and converges to idle!
    let uia_r2 = PhysicalRect::new(300, 200, 500, 360);
    assert!(st.apply_async_uia(vec![uia_r2]));
    let mut now = Instant::now();
    assert!(st.needs_anim_tick(now));
    for _ in 0..80 {
        now += Duration::from_millis(16);
        st.step_animations(now);
    }
    assert!(
        !st.needs_anim_tick(now),
        "Hover spring must settle completely so idle GPU drops to 0%!"
    );

    // 2. WM_LBUTTONUP triggers non-blocking request_async_barcodes instead of sync stall!
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(150, 150),
        KeyMods::default(),
        &mut host,
        &mut frames,
        false,
        false,
    );
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(650, 550),
        KeyMods::default(),
        &mut host,
        false,
    );
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(650, 550),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(host.async_qr_requests.len(), 1);
    let seq = host.async_qr_requests[0];
    // Stale sequence result must be ignored!
    assert!(!st.apply_async_barcodes(seq - 1, vec![]));
    // Matching sequence populates QR banner!
    assert!(st.apply_async_barcodes(
        seq,
        vec![BarcodeResult {
            format: BarcodeFormat::QrCode,
            payload: "https://swiftpin.app".into(),
            is_url: true,
            bounds: RectF::new(10.0, 10.0, 80.0, 80.0),
        }]
    ));
    assert!(st.qr_banner_visible);
    assert_eq!(st.detected_barcodes.len(), 1);

    // 3. Full UTF-16 inline text caret, Shift+Arrows selection, Home/End/Delete, Ctrl+A & IME string
    st.select_tool(AnnotationToolKind::Text);
    st.handle_mouse_down(PhysicalPoint::new(240, 240), KeyMods::default());
    let tid = st.editing_text_id.expect("Clicking with Text tool must start inline edit");
    for ch in "Hello世界".chars() {
        st.handle_char(ch);
    }
    assert_eq!(st.text_cursor_utf16, 7);
    // Left arrow twice -> before "世界"
    st.handle_key_down(0x25 /* VK_LEFT */, KeyMods::default(), &frames, false);
    st.handle_key_down(0x25 /* VK_LEFT */, KeyMods::default(), &frames, false);
    assert_eq!(st.text_cursor_utf16, 5);
    // Insert '!' between Hello and 世界
    st.handle_char('!');
    // Shift+Left selects '!', replace with ' '
    let shift = KeyMods {
        ctrl: false,
        shift: true,
        alt: false,
    };
    st.handle_key_down(0x25 /* VK_LEFT */, shift, &frames, false);
    assert_eq!(st.text_anchor_utf16, Some(6));
    assert_eq!(st.text_cursor_utf16, 5);
    st.handle_char(' ');
    // Home + Delete removes 'H'
    st.handle_key_down(0x24 /* VK_HOME */, KeyMods::default(), &frames, false);
    st.handle_key_down(0x2E /* VK_DELETE */, KeyMods::default(), &frames, false);
    let txt = match &st.scene.items.iter().find(|i| i.id == tid).unwrap().kind {
        AnnotationKind::Text(t) => t.text.clone(),
        _ => unreachable!(),
    };
    assert_eq!(txt, "ello 世界");
    // Ctrl+A + Backspace (`WM_CHAR('\x08')`) clears cleanly without double-deleting on `WM_KEYDOWN(VK_BACK)`
    let ctrl = KeyMods {
        ctrl: true,
        shift: false,
        alt: false,
    };
    st.handle_key_down(b'A' as u16, ctrl, &frames, false);
    assert!(!st.handle_key_down(0x08 /* VK_BACK */, KeyMods::default(), &frames, false));
    assert!(st.handle_char('\x08'));
    let txt_empty = match &st.scene.items.iter().find(|i| i.id == tid).unwrap().kind {
        AnnotationKind::Text(t) => t.text.clone(),
        _ => unreachable!(),
    };
    assert_eq!(txt_empty, "");
}

// ============================================================================
// 18. Pure GPU Math, 3-Stage Ink Smoothing, Loupe Hysteresis & Liquid Glass Toolbar
// ============================================================================

#[test]
fn gpu_annot_math_ink_smoothing_loupe_hysteresis_and_liquid_glass_toolbar() {
    // 1. 3-stage ink smoothing (EMA + Catmull-Rom + RDP simplification)
    let smoothed = smooth_ink_ema(PointF::new(10.0, 10.0), PointF::new(20.0, 30.0));
    assert!((smoothed.x - 16.5).abs() < 1e-4 && (smoothed.y - 23.0).abs() < 1e-4);

    let curve_pts = vec![
        PointF::new(0.0, 0.0),
        PointF::new(10.0, 20.0),
        PointF::new(30.0, 25.0),
        PointF::new(50.0, 5.0),
    ];
    let cubics = catmull_rom_to_cubic_beziers(&curve_pts);
    assert_eq!(cubics.len(), 3);
    assert_eq!(cubics.last().unwrap().2, *curve_pts.last().unwrap());

    // 40 collinear points + 1 sharp corner -> RDP simplifies cleanly while preserving endpoints & corner
    let mut dense = Vec::new();
    for i in 0..=20 {
        dense.push(PointF::new(i as f32 * 5.0, 0.0));
    }
    for i in 1..=20 {
        dense.push(PointF::new(100.0, i as f32 * 5.0));
    }
    let simp = rdp_simplify(&dense, 0.75);
    assert_eq!(simp.len(), 3, "RDP should reduce L-shape to exact 3 corner points");
    assert_eq!(simp[1], PointF::new(100.0, 0.0));

    // 2. Proportional swept-chevron arrow metrics, tapered arrow polygon, wavy line, SmartErase ROI
    let m4 = arrow_head_metrics(4.0);
    let m16 = arrow_head_metrics(16.0);
    assert!(m16.head_len > m4.head_len && m4.shaft_stop < m4.head_len);
    let poly = build_tapered_arrow_polygon(
        PointF::new(10.0, 10.0),
        PointF::new(210.0, 10.0),
        Some(PointF::new(110.0, -40.0)),
        6.0,
    );
    assert!(poly.len() >= 10);
    let wavy = build_wavy_points(&[PointF::new(0.0, 0.0), PointF::new(120.0, 0.0)], 4.0);
    assert!(wavy.len() > 10);
    let roi = compute_smart_erase_roi(
        &MosaicRegion::Rect {
            bounds: RectF::new(100.0, 80.0, 60.0, 40.0),
            corner_radius: 0.0,
            rotation_deg: 0.0,
        },
        1920,
        1080,
        24,
    )
    .unwrap();
    assert_eq!(roi, PhysicalRect::new(76, 56, 108, 88));

    // 3. Magnifier loupe 12 DIP hysteresis quadrant flip (zero jitter near screen edge!)
    let mut quad = LoupeQuadrant::default();
    let (x1, _y1) = compute_loupe_position_hysteresis(
        &mut quad, 1700.0, 400.0, 210.0, 260.0, 1920.0, 1080.0, 1.0, &[],
    );
    assert_eq!(quad.x_sign, -1, "Near right edge must flip left");
    assert!(x1 + 210.0 <= 1920.0);
    // Tiny 4px move back inside boundary (< 12 DIP hysteresis deadband) MUST NOT flip back!
    let _ = compute_loupe_position_hysteresis(
        &mut quad, 1682.0, 400.0, 210.0, 260.0, 1920.0, 1080.0, 1.0, &[],
    );
    assert_eq!(quad.x_sign, -1, "Hysteresis deadband prevents flicker!");

    // 4. Liquid Glass 4-zone Toolbar & Anchored Style Sub-Toolbar geometry
    assert_eq!(CURATED_COMMON_PALETTE.len(), 9);
    assert_eq!(CURATED_HIGHLIGHTER_PALETTE.len(), 6);
    let mon = make_test_primary_monitor();
    let desktop = VirtualDesktop::from_monitors(vec![mon]);
    let sel = CaptureRegion::from_rect(PhysicalRect::new(200, 180, 720, 420));
    let mut st = OverlayState::new(AppConfig::default(), desktop, Some(sel), None);
    st.select_tool(AnnotationToolKind::Geometry);
    assert_eq!(st.toolbar_layout.primary_dividers.len(), 3);
    assert!(st.toolbar_layout.style_popover.is_some());
    assert!(st.toolbar_layout.popover_caret_x.is_some());
    // Must contain 4 proportional thickness dots (SetSizeTier), numeric readout pill, and segmented mode buttons!
    assert_eq!(
        st.toolbar_layout
            .buttons
            .iter()
            .filter(|b| matches!(b.command, ToolbarCommand::SetSizeTier(_)))
            .count(),
        4
    );
    assert!(st
        .toolbar_layout
        .buttons
        .iter()
        .any(|b| b.command == ToolbarCommand::SetGeometryEllipse(true)));
    assert!(st
        .toolbar_layout
        .buttons
        .iter()
        .any(|b| b.command == ToolbarCommand::SetGeometryFilled(true)));
    assert!(st
        .toolbar_layout
        .buttons
        .iter()
        .any(|b| b.command == ToolbarCommand::PrimaryParamPill));
}

// ============================================================================
// 19. Clean Start, Right-Click Selection Reset / Drag Abort & Cursor-Anchored Range Control
// ============================================================================

#[test]
fn clean_start_and_cursor_anchored_range_control_ignore_centered_hover() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();
    // Simulate a large centered window returned by UIA/Window detector
    let centered_win = PhysicalRect::new(560, 240, 800, 600);
    host.ui_hierarchy = vec![centered_win];

    let mut st = OverlayState::new(AppConfig::default(), desktop, None, None);
    assert!(st.selection_rect().is_empty());
    assert!(st.would_right_click_cancel());

    // Even if centered hover was previously populated, dragging from cursor (120, 90) -> (420, 310)
    // must transition PendingHoverOrCreate -> CreatingRect anchored strictly at (120, 90), never centered.
    st.update_hover_detection_with_host(PhysicalPoint::new(960, 540), &mut host, false);
    assert_eq!(st.hover_rect, Some(centered_win));

    // Move cursor to arbitrary start position (120, 90); centered hover is still active,
    // yet dragging >= 4px transitions PendingHoverOrCreate -> CreatingRect anchored at (120, 90).
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(120, 90),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert_eq!(st.hover_rect, Some(centered_win));
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(120, 90),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(420, 310),
        KeyMods::default(),
        &mut host,
        false,
    );
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(420, 310),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(st.selection_rect(), PhysicalRect::new(120, 90, 300, 220));
    assert!(!st.cancelled);
}

#[test]
fn right_click_clears_active_selection_suppresses_hover_and_restores_cursor_drag() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();
    let centered_win = PhysicalRect::new(560, 240, 800, 600);
    host.ui_hierarchy = vec![centered_win];

    // Case 1: Pre-populated initial_region (e.g., centered rect) with click_outside_to_expand = true
    let mut cfg = AppConfig::default();
    cfg.screenshot.click_outside_to_expand = true;
    cfg.screenshot.qr_detect_mode = QrDetectMode::Auto;
    let mut st = OverlayState::new(
        cfg.clone(),
        desktop.clone(),
        Some(CaptureRegion::from_rect(centered_win)),
        None,
    );
    st.qr_banner_visible = true;
    st.detected_barcodes = host.barcodes.clone();
    assert!(!st.would_right_click_cancel());

    let rclick_pt = PhysicalPoint::new(80, 60);
    assert!(st.handle_right_click_with_host(rclick_pt, &mut host));
    assert!(!st.cancelled, "Right-click with active selection must clear, not exit");
    assert!(st.selection_rect().is_empty());
    assert_eq!(st.hover_rect, None);
    assert_eq!(st.visual_hover_rect, None);
    assert!(!st.selected_from_hover);
    assert!(!st.qr_banner_visible);
    assert!(st.detected_barcodes.is_empty());

    // Hover suppression must hold at rclick_pt and < 4px jitter (both sync and async UIA)
    assert!(!st.update_hover_detection_with_host(rclick_pt, &mut host, false));
    assert_eq!(st.hover_rect, None);
    st.handle_mouse_move_with_host(
        rclick_pt.offset(2, -2),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert_eq!(st.hover_rect, None);
    assert!(!st.apply_async_uia(vec![centered_win]));
    assert_eq!(st.hover_rect, None);

    // Immediate left-drag from (80, 60) -> (260, 200) must create new rect rather than expanding centered_win!
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(80, 60),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(260, 200),
        KeyMods::default(),
        &mut host,
        false,
    );
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(260, 200),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(st.selection_rect(), PhysicalRect::new(80, 60, 180, 140));

    // Case 2: Selection created via clicked UIA hover rect, then cleared via right-click,
    // and verify hover resumes once cursor moves >= 4px away from right-click point.
    let mut st2 = OverlayState::new(cfg, desktop, None, None);
    st2.handle_mouse_move_with_host(
        PhysicalPoint::new(700, 400),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert_eq!(st2.hover_rect, Some(centered_win));
    st2.handle_mouse_down_with_host(
        PhysicalPoint::new(700, 400),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st2.handle_mouse_up_with_host(
        PhysicalPoint::new(700, 400),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(st2.selection_rect(), centered_win);
    assert!(st2.selected_from_hover);

    let rpt2 = PhysicalPoint::new(700, 400);
    assert!(st2.handle_right_click_with_host(rpt2, &mut host));
    assert!(!st2.cancelled);
    assert!(st2.selection_rect().is_empty());
    assert_eq!(st2.hover_rect, None);

    // Moving >= 4px lifts hover suppression and resumes live UIA hover detection
    st2.handle_mouse_move_with_host(
        rpt2.offset(5, 0),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert_eq!(st2.hover_rect, Some(centered_win));
}

#[test]
fn right_click_aborts_inflight_drag_without_exiting() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();

    // 1. CreatingRect aborted by right-click
    let mut st = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(100, 100),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(300, 260),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert!(!st.would_right_click_cancel());
    assert!(st.handle_right_click_with_host(PhysicalPoint::new(300, 260), &mut host));
    assert!(!st.cancelled);
    assert!(st.selection_rect().is_empty());

    // 2. PendingHoverOrCreate aborted by right-click
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(260, 235),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert!(st.hover_rect.is_some());
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(260, 235),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    assert!(!st.would_right_click_cancel());
    assert!(st.handle_right_click_with_host(PhysicalPoint::new(260, 235), &mut host));
    assert!(!st.cancelled);
    assert!(st.selection_rect().is_empty());
    assert_eq!(st.hover_rect, None);

    // 3. MultiWindow CreatingRect with prior committed window keeps prior ops intact!
    let mut mw = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);
    mw.region.mode = CaptureShapeMode::MultiWindow;
    mw.handle_mouse_down_with_host(
        PhysicalPoint::new(150, 150),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    assert_eq!(mw.region.ops.len(), 1);
    // Click empty spot outside windows (1700, 900) where host returns no window -> CreatingRect fallback
    let mut empty_host = NoopOverlayHost;
    mw.handle_mouse_move_with_host(
        PhysicalPoint::new(1700, 900),
        KeyMods::default(),
        &mut empty_host,
        false,
    );
    mw.handle_mouse_down_with_host(
        PhysicalPoint::new(1700, 900),
        KeyMods::default(),
        &mut empty_host,
        &mut frames,
        true,
        false,
    );
    mw.handle_mouse_move_with_host(
        PhysicalPoint::new(1800, 980),
        KeyMods::default(),
        &mut empty_host,
        false,
    );
    assert!(mw.handle_right_click_with_host(PhysicalPoint::new(1800, 980), &mut empty_host));
    assert!(!mw.cancelled);
    assert_eq!(
        mw.region.ops.len(),
        1,
        "Aborting in-flight MultiWindow sub-drag must preserve prior committed windows"
    );

    // 4. MovingSelection & ResizingSelection restore start_rect
    let orig_sel = PhysicalRect::new(100, 100, 500, 400);
    let mut sel_st = OverlayState::new(
        AppConfig::default(),
        desktop.clone(),
        Some(CaptureRegion::from_rect(orig_sel)),
        None,
    );
    // Interior move from (300, 300) -> (380, 360), then right-click abort
    sel_st.handle_mouse_down(PhysicalPoint::new(300, 300), KeyMods::default());
    sel_st.handle_mouse_move(PhysicalPoint::new(380, 360), KeyMods::default());
    assert_ne!(sel_st.selection_rect(), orig_sel);
    assert!(sel_st.handle_right_click(PhysicalPoint::new(380, 360)));
    assert!(!sel_st.cancelled);
    assert_eq!(sel_st.selection_rect(), orig_sel);

    // BottomRight handle resize from (600, 500) -> (720, 620), then right-click abort
    sel_st.handle_mouse_down(PhysicalPoint::new(600, 500), KeyMods::default());
    sel_st.handle_mouse_move(PhysicalPoint::new(720, 620), KeyMods::default());
    assert_ne!(sel_st.selection_rect(), orig_sel);
    assert!(sel_st.handle_right_click(PhysicalPoint::new(720, 620)));
    assert!(!sel_st.cancelled);
    assert_eq!(sel_st.selection_rect(), orig_sel);

    // 5. DrawingAnnotation & all annotation secondary edit drags restore original item without cancelling
    let mut ann_st = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(PhysicalRect::new(100, 100, 600, 400))),
        None,
    );
    ann_st.select_tool(AnnotationToolKind::Geometry);
    // 5a. DrawingAnnotation abort
    ann_st.handle_mouse_down(PhysicalPoint::new(150, 150), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(260, 260), KeyMods::default());
    assert!(!ann_st.would_right_click_cancel());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(260, 260)));
    assert!(!ann_st.cancelled);
    assert!(ann_st.scene.items.is_empty());
    assert_eq!(ann_st.tool_style.active_tool, Some(AnnotationToolKind::Geometry));

    // Commit a Geometry box at local (50, 50, 100, 100) -> world (150..250, 150..250)
    ann_st.handle_mouse_down(PhysicalPoint::new(150, 150), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(250, 250), KeyMods::default());
    ann_st.handle_mouse_up(PhysicalPoint::new(250, 250), KeyMods::default());
    let geo_id = ann_st.scene.selected_id.unwrap();
    let geo_before = ann_st.scene.items.iter().find(|i| i.id == geo_id).unwrap().clone();

    // 5b. MovingAnnotation (hit top stroke away from corners/midpoint at world (175, 150))
    ann_st.handle_mouse_down(PhysicalPoint::new(175, 150), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(225, 200), KeyMods::default());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(225, 200)));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == geo_id).unwrap(), &geo_before);

    // 5c. ResizingAnnotation (BottomRight handle at world (250, 250))
    ann_st.handle_mouse_down(PhysicalPoint::new(250, 250), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(310, 310), KeyMods::default());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(310, 310)));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == geo_id).unwrap(), &geo_before);

    // 5d. RotatingAnnotation (top-center rotation handle at local (100, 28) -> world (200, 128))
    ann_st.handle_mouse_down(PhysicalPoint::new(200, 128), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(260, 180), KeyMods::default());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(260, 180)));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == geo_id).unwrap(), &geo_before);

    // 5e. DraggingArrowHandle (bend midpoint at world (300, 300))
    ann_st.select_tool(AnnotationToolKind::Arrow);
    ann_st.handle_mouse_down(PhysicalPoint::new(200, 300), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(400, 300), KeyMods::default());
    ann_st.handle_mouse_up(PhysicalPoint::new(400, 300), KeyMods::default());
    let arr_id = ann_st.scene.selected_id.unwrap();
    let arr_before = ann_st.scene.items.iter().find(|i| i.id == arr_id).unwrap().clone();
    ann_st.handle_mouse_down(PhysicalPoint::new(300, 300), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(300, 240), KeyMods::default());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(300, 240)));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == arr_id).unwrap(), &arr_before);

    // 5f. DraggingSerialArrowTip
    ann_st.select_tool(AnnotationToolKind::SerialNumber);
    ann_st.handle_mouse_down(PhysicalPoint::new(450, 250), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(520, 290), KeyMods::default());
    ann_st.handle_mouse_up(PhysicalPoint::new(520, 290), KeyMods::default());
    let sn_id = ann_st.scene.selected_id.unwrap();
    let sn_before = ann_st.scene.items.iter().find(|i| i.id == sn_id).unwrap().clone();
    ann_st.handle_mouse_down(PhysicalPoint::new(520, 290), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(560, 330), KeyMods::default());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(560, 330)));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == sn_id).unwrap(), &sn_before);

    // 5g. DraggingMagnifierSource & DraggingMagnifierLens
    ann_st.select_tool(AnnotationToolKind::MagnifierCallout);
    ann_st.handle_mouse_down(PhysicalPoint::new(200, 220), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(340, 220), KeyMods::default());
    ann_st.handle_mouse_up(PhysicalPoint::new(340, 220), KeyMods::default());
    let mc_id = ann_st.scene.selected_id.unwrap();
    let mc_before = ann_st.scene.items.iter().find(|i| i.id == mc_id).unwrap().clone();
    // Drag source box at (200, 220)
    ann_st.handle_mouse_down(PhysicalPoint::new(200, 220), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(230, 240), KeyMods::default());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(230, 240)));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == mc_id).unwrap(), &mc_before);
    // Drag lens at (340, 220)
    ann_st.handle_mouse_down(PhysicalPoint::new(340, 220), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(370, 260), KeyMods::default());
    assert!(ann_st.handle_right_click(PhysicalPoint::new(370, 260)));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == mc_id).unwrap(), &mc_before);
}

#[test]
fn zero_drag_1x1_click_release_resets_selection() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = NoopOverlayHost;
    let mut cfg = AppConfig::default();
    cfg.screenshot.click_outside_to_expand = true;
    cfg.screenshot.ui_detect_mode = UiDetectionMode::Disabled;

    let mut st = OverlayState::new(cfg, desktop, None, None);
    assert_eq!(st.hover_rect, None);

    // Exact 0px click & release -> must NOT leave a 1x1 selection
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(250, 250),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(250, 250),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert!(st.selection_rect().is_empty());

    // < 2px jitter click & release -> must NOT leave a 1x1/2x2 selection
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(250, 250),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(251, 251),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert!(st.selection_rect().is_empty());

    // Subsequent drag from (80, 60) -> (260, 200) must start cleanly at (80, 60)
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(80, 60),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(260, 200),
        KeyMods::default(),
        &mut host,
        false,
    );
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(260, 200),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(st.selection_rect(), PhysicalRect::new(80, 60, 180, 140));
}

#[test]
fn history_recall_and_right_click_reset() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();
    let mut hist_scene = AnnotationScene::default();
    hist_scene.push(AnnotationKind::Geometry(GeometryAnnotation {
        bounds: RectF::new(10.0, 10.0, 40.0, 30.0),
        shape: GeometryShape::Rectangle { corner_radius: 0.0 },
        filled: false,
        stroke_width: 2.0,
        dash: LineDashStyle::Solid,
        color: RgbaColor::rgb(255, 0, 0),
        opacity: 1.0,
        rotation_deg: 0.0,
    }));
    host.shot_history
        .push((RgbaFrame::new_solid(400, 300, RgbaColor::rgb(50, 60, 70)), hist_scene));

    let mut st = OverlayState::new(AppConfig::default(), desktop, None, None);
    // Step into screenshot history via `,` (`VK_OEM_COMMA` = 0xBC)
    assert!(st.handle_key_down_with_host(0xBC, KeyMods::default(), false, &mut frames, false, &mut host));
    assert_eq!(st.shot_history_idx, Some(0));
    assert!(st.history_base_override.is_some());
    assert!(st.history_origin_rect.is_some());
    assert!(!st.selection_rect().is_empty());
    assert_eq!(st.scene.items.len(), 1);
    assert!(!st.would_right_click_cancel());

    // Right-click resets history recall + selection + annotations without exiting
    assert!(st.handle_right_click_with_host(PhysicalPoint::new(100, 100), &mut host));
    assert!(!st.cancelled);
    assert_eq!(st.shot_history_idx, None);
    assert!(st.history_base_override.is_none());
    assert_eq!(st.history_origin_rect, None);
    assert!(st.selection_rect().is_empty());
    assert!(st.scene.items.is_empty());
}

#[test]
fn fixed_canvas_editor_right_click_preserves_scene_and_cancels() {
    let (_, desktop, _frames) = make_single_hd_desktop();
    let mut host = MockOverlayHost::new();
    let fixed_rect = PhysicalRect::new(200, 150, 640, 480);

    let mut initial_scene = AnnotationScene::default();
    initial_scene.push(AnnotationKind::Geometry(GeometryAnnotation {
        bounds: RectF::new(20.0, 20.0, 100.0, 60.0),
        shape: GeometryShape::Rectangle { corner_radius: 4.0 },
        filled: false,
        stroke_width: 3.0,
        dash: LineDashStyle::Solid,
        color: RgbaColor::BRAND_BLUE,
        opacity: 1.0,
        rotation_deg: 0.0,
    }));

    let mut st = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(fixed_rect)),
        Some(initial_scene.clone()),
    );

    // With an active tool, right-click first deselects tool without cancelling or wiping scene
    st.select_tool(AnnotationToolKind::Pencil);
    assert!(!st.would_right_click_cancel());
    assert!(st.handle_right_click_with_host(PhysicalPoint::new(300, 300), &mut host));
    assert!(!st.cancelled);
    assert_eq!(st.tool_style.active_tool, None);
    assert_eq!(st.scene.items, initial_scene.items);
    assert_eq!(st.selection_rect(), fixed_rect);

    // With active_tool == None and no drag, fixed-canvas editor preserves scene & cancels on right-click
    assert!(st.would_right_click_cancel());
    assert!(st.handle_right_click_with_host(PhysicalPoint::new(300, 300), &mut host));
    assert!(st.cancelled);
    assert_eq!(st.scene.items, initial_scene.items);
    assert_eq!(st.selection_rect(), fixed_rect);
}

#[test]
fn right_click_cancels_only_when_clean() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = NoopOverlayHost;

    // 1. Clean state -> would_right_click_cancel() == true and right-click sets cancelled = true
    let mut clean = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);
    assert!(clean.region.is_empty());
    assert_eq!(clean.tool_style.active_tool, None);
    assert!(clean.would_right_click_cancel());
    assert!(clean.handle_right_click_with_host(PhysicalPoint::new(400, 400), &mut host));
    assert!(clean.cancelled);

    // 2. Active inline edit -> would_right_click_cancel() == false
    let mut inline = OverlayState::new(
        AppConfig::default(),
        desktop.clone(),
        Some(CaptureRegion::from_rect(PhysicalRect::new(100, 100, 400, 300))),
        None,
    );
    inline.select_tool(AnnotationToolKind::Text);
    inline.handle_mouse_down(PhysicalPoint::new(200, 200), KeyMods::default());
    assert!(inline.editing_text_id.is_some());
    assert!(!inline.would_right_click_cancel());

    // 3. Active capture polyline vertices -> would_right_click_cancel() == false
    let mut poly = OverlayState::new(AppConfig::default(), desktop.clone(), None, None);
    poly.region.mode = CaptureShapeMode::Polyline { corner_radius: 0 };
    poly.handle_mouse_down_with_host(
        PhysicalPoint::new(100, 100),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    assert!(!poly.active_polyline_verts.is_empty());
    assert!(!poly.would_right_click_cancel());

    // 4. Active annotation polyline vertices -> would_right_click_cancel() == false
    let mut ann_poly = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(PhysicalRect::new(100, 100, 400, 300))),
        None,
    );
    ann_poly.select_tool(AnnotationToolKind::Polyline);
    ann_poly.handle_mouse_down(PhysicalPoint::new(150, 150), KeyMods::default());
    assert!(!ann_poly.active_ann_polyline_verts.is_empty());
    assert!(!ann_poly.would_right_click_cancel());
}

#[test]
fn esc_aborts_inflight_drag_without_leaving_stray_rect_or_exiting() {
    let (_, desktop, mut frames) = make_single_hd_desktop();
    let mut host = NoopOverlayHost;
    let mut cfg = AppConfig::default();
    cfg.screenshot.click_outside_to_expand = true;
    cfg.screenshot.ui_detect_mode = UiDetectionMode::Disabled;

    // 1. Esc during CreatingRect (with hover_rect == None) aborts cleanly without leaving a 1x1 box
    let mut st = OverlayState::new(cfg.clone(), desktop.clone(), None, None);
    assert_eq!(st.hover_rect, None);
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(200, 200),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    assert!(st.handle_key_down_with_host(
        0x1B, // VK_ESCAPE
        KeyMods::default(),
        false,
        &mut frames,
        false,
        &mut host,
    ));
    assert!(!st.cancelled);
    assert!(st.selection_rect().is_empty());
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(200, 200),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert!(!st.cancelled);
    assert!(
        st.selection_rect().is_empty(),
        "Releasing LMB after Esc drag-abort must NOT leave a stray 1x1 box"
    );

    // Subsequent drag starts cleanly from cursor rather than expanding anything
    st.handle_mouse_down_with_host(
        PhysicalPoint::new(80, 60),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    st.handle_mouse_move_with_host(
        PhysicalPoint::new(260, 200),
        KeyMods::default(),
        &mut host,
        false,
    );
    st.handle_mouse_up_with_host(
        PhysicalPoint::new(260, 200),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(st.selection_rect(), PhysicalRect::new(80, 60, 180, 140));

    // 2. Esc during MovingSelection restores start_rect without exiting
    let orig_sel = PhysicalRect::new(100, 100, 500, 400);
    let mut sel_st = OverlayState::new(
        cfg.clone(),
        desktop.clone(),
        Some(CaptureRegion::from_rect(orig_sel)),
        None,
    );
    sel_st.handle_mouse_down_with_host(
        PhysicalPoint::new(300, 300),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    sel_st.handle_mouse_move_with_host(
        PhysicalPoint::new(390, 370),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert_ne!(sel_st.selection_rect(), orig_sel);
    assert!(sel_st.handle_key_down_with_host(
        0x1B,
        KeyMods::default(),
        false,
        &mut frames,
        false,
        &mut host,
    ));
    assert!(!sel_st.cancelled);
    assert_eq!(sel_st.selection_rect(), orig_sel);
    sel_st.handle_mouse_up_with_host(
        PhysicalPoint::new(390, 370),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert_eq!(sel_st.selection_rect(), orig_sel);
    assert!(!sel_st.cancelled);

    // 3. Esc during MovingAnnotation restores original AnnotationItem without exiting
    let mut ann_st = OverlayState::new(
        cfg,
        desktop,
        Some(CaptureRegion::from_rect(orig_sel)),
        None,
    );
    ann_st.select_tool(AnnotationToolKind::Geometry);
    ann_st.handle_mouse_down(PhysicalPoint::new(150, 150), KeyMods::default());
    ann_st.handle_mouse_move(PhysicalPoint::new(250, 250), KeyMods::default());
    ann_st.handle_mouse_up(PhysicalPoint::new(250, 250), KeyMods::default());
    let geo_id = ann_st.scene.selected_id.unwrap();
    let geo_before = ann_st.scene.items.iter().find(|i| i.id == geo_id).unwrap().clone();

    // Drag top stroke of Geometry at (175, 150) -> (235, 210), then press Esc
    ann_st.handle_mouse_down_with_host(
        PhysicalPoint::new(175, 150),
        KeyMods::default(),
        &mut host,
        &mut frames,
        true,
        false,
    );
    ann_st.handle_mouse_move_with_host(
        PhysicalPoint::new(235, 210),
        KeyMods::default(),
        &mut host,
        false,
    );
    assert!(ann_st.handle_key_down_with_host(
        0x1B,
        KeyMods::default(),
        false,
        &mut frames,
        false,
        &mut host,
    ));
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == geo_id).unwrap(), &geo_before);
    ann_st.handle_mouse_up_with_host(
        PhysicalPoint::new(235, 210),
        KeyMods::default(),
        &mut host,
        &frames,
    );
    assert!(!ann_st.cancelled);
    assert_eq!(ann_st.scene.items.iter().find(|i| i.id == geo_id).unwrap(), &geo_before);
}

// ============================================================================
// 20. Modular Resizable Toolbar, `···` Popover Hit-Testing & Live Icon Sizing
// ============================================================================

#[test]
fn modular_toolbar_presets_custom_visibility_and_reordering() {
    use core_types::config::{ToolbarModuleId, ToolbarModuleVisibility, ToolbarPreset};

    let (_, desktop, _) = make_single_hd_desktop();
    let sel = CaptureRegion::from_rect(PhysicalRect::new(240, 140, 900, 320));

    // 1. MinimalDaily default: 14 visible modules (incl. Red Close) + `···` = 15 primary buttons, 3 zone dividers, 17 `InMoreMenu` tiles
    let mut cfg = AppConfig::default();
    assert_eq!(cfg.screenshot.toolbar_modules.preset, ToolbarPreset::MinimalDaily);
    assert_eq!(cfg.screenshot.toolbar_modules.icon_size_px, 22);
    let mut st = OverlayState::new(cfg.clone(), desktop.clone(), Some(sel.clone()), None);
    assert!(!st.show_secondary_drawer, "··· popover must start collapsed by default");
    assert_eq!(st.toolbar_layout.buttons.len(), 15, "MinimalDaily = 14 visible + ···");
    assert_eq!(st.toolbar_layout.primary_dividers.len(), 3);
    assert_eq!(st.toolbar_layout.primary_bar.height, 48, "22px icon -> 38px cell + 10px = 48 DIP");
    let first_btn = &st.toolbar_layout.buttons[0];
    assert_eq!(first_btn.bounds.width, 38);
    assert_eq!(first_btn.bounds.height, 38);

    // Open `···` popover -> 17 InMoreMenu tiles + [−] + [+] + [⚙ 定制模块] = 20 extra buttons
    st.execute_toolbar_command(ToolbarCommand::ToggleSecondaryDrawer);
    assert!(st.toolbar_layout.more_popover.is_some());
    assert!(st.toolbar_layout.more_popover_caret_x.is_some());
    let tile_count = st.toolbar_layout.buttons.iter().filter(|b| b.is_tile_button).count();
    assert_eq!(tile_count, 17, "MinimalDaily must tuck 17 modules cleanly inside ··· popover");

    // 2. UltraClean preset: 10 visible (incl. Red Close) + `···` = 11 primary buttons, 21 InMoreMenu tiles
    cfg.screenshot.toolbar_modules.apply_preset(ToolbarPreset::UltraClean);
    let mut ultra = OverlayState::new(cfg.clone(), desktop.clone(), Some(sel.clone()), None);
    assert_eq!(ultra.toolbar_layout.buttons.len(), 11);
    ultra.execute_toolbar_command(ToolbarCommand::ToggleSecondaryDrawer);
    assert_eq!(
        ultra.toolbar_layout.buttons.iter().filter(|b| b.is_tile_button).count(),
        21
    );

    // 3. FullPro preset: 22 visible (incl. Red Close) + `···` = 23 primary buttons, 9 InMoreMenu tiles
    cfg.screenshot.toolbar_modules.apply_preset(ToolbarPreset::FullPro);
    let mut full = OverlayState::new(cfg.clone(), desktop.clone(), Some(sel.clone()), None);
    assert_eq!(full.toolbar_layout.buttons.len(), 23);
    full.execute_toolbar_command(ToolbarCommand::ToggleSecondaryDrawer);
    assert_eq!(
        full.toolbar_layout.buttons.iter().filter(|b| b.is_tile_button).count(),
        9
    );

    // 4. Custom visibility (`Hidden`) & custom module reordering
    let mut custom_cfg = AppConfig::default();
    custom_cfg
        .screenshot
        .toolbar_modules
        .set_visibility(ToolbarModuleId::Translate, ToolbarModuleVisibility::Hidden);
    custom_cfg
        .screenshot
        .toolbar_modules
        .set_visibility(ToolbarModuleId::Print, ToolbarModuleVisibility::Hidden);
    // Move Arrow ahead of RectEllipse
    assert!(custom_cfg
        .screenshot
        .toolbar_modules
        .move_module(ToolbarModuleId::Arrow, -1));
    let mut cst = OverlayState::new(custom_cfg, desktop, Some(sel), None);
    cst.execute_toolbar_command(ToolbarCommand::ToggleSecondaryDrawer);
    assert!(
        !cst.toolbar_layout
            .buttons
            .iter()
            .any(|b| b.module_id == Some(ToolbarModuleId::Translate)),
        "Hidden module must be absent from primary bar AND ··· popover"
    );
    assert!(
        !cst.toolbar_layout
            .buttons
            .iter()
            .any(|b| b.module_id == Some(ToolbarModuleId::Print)),
        "Hidden overflow module must be absent from ··· popover"
    );
    let arrow_x = cst
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.module_id == Some(ToolbarModuleId::Arrow))
        .unwrap()
        .bounds
        .left();
    let rect_x = cst
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.module_id == Some(ToolbarModuleId::RectEllipse))
        .unwrap()
        .bounds
        .left();
    assert!(
        arrow_x < rect_x,
        "Custom module order must reflect directly in primary toolbar X layout"
    );
}

#[test]
fn more_popover_hit_testing_live_icon_sizing_and_open_toolbar_settings() {
    let (_, desktop, _) = make_single_hd_desktop();
    let sel = CaptureRegion::from_rect(PhysicalRect::new(200, 120, 960, 280));
    let mut st = OverlayState::new(AppConfig::default(), desktop, Some(sel), None);

    // 1. Click `···` button to open Liquid Glass overflow popover
    let more_pt = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::ToggleSecondaryDrawer)
        .unwrap()
        .bounds
        .center();
    st.handle_mouse_down(more_pt, KeyMods::default());
    assert!(st.show_secondary_drawer);
    assert!(st.toolbar_layout.more_popover.is_some());

    // 2. Click `[+]` repeatedly to reach 36px max (keeps popover OPEN, scales cell_w = icon_px + 16!)
    for expected in (24u8..=36u8).step_by(2) {
        let plus_pt = st
            .toolbar_layout
            .buttons
            .iter()
            .find(|b| b.command == ToolbarCommand::AdjustToolbarIconSize(2))
            .unwrap()
            .bounds
            .center();
        st.handle_mouse_down(plus_pt, KeyMods::default());
        assert!(st.show_secondary_drawer, "[+] must keep ··· popover open for rapid sizing");
        assert_eq!(st.config.screenshot.toolbar_modules.icon_size_px, expected);
        assert_eq!(st.updated_toolbar_icon_size, Some(expected));
        assert_eq!(
            st.toolbar_layout.buttons[0].bounds.width,
            (expected as u32) + 16
        );
        assert_eq!(
            st.toolbar_layout.primary_bar.height,
            (expected as u32) + 16 + 10
        );
    }
    // At 36px, `[+]` button must be disabled
    let plus_at_max = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::AdjustToolbarIconSize(2))
        .unwrap();
    assert!(!plus_at_max.enabled);

    // 3. Click `[−]` down to 16px min
    for expected in (16u8..=34u8).rev().step_by(2) {
        let minus_pt = st
            .toolbar_layout
            .buttons
            .iter()
            .find(|b| b.command == ToolbarCommand::AdjustToolbarIconSize(-2))
            .unwrap()
            .bounds
            .center();
        st.handle_mouse_down(minus_pt, KeyMods::default());
        assert_eq!(st.config.screenshot.toolbar_modules.icon_size_px, expected);
        assert_eq!(st.toolbar_layout.buttons[0].bounds.width, (expected as u32) + 16);
    }
    let minus_at_min = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::AdjustToolbarIconSize(-2))
        .unwrap();
    assert!(!minus_at_min.enabled);

    // Bump back to 28px and click an `InMoreMenu` annotation tile (Highlighter) -> activates & closes popover!
    for _ in 0..6 {
        let plus_pt = st
            .toolbar_layout
            .buttons
            .iter()
            .find(|b| b.command == ToolbarCommand::AdjustToolbarIconSize(2))
            .unwrap()
            .bounds
            .center();
        st.handle_mouse_down(plus_pt, KeyMods::default());
    }
    assert_eq!(st.updated_toolbar_icon_size, Some(28));

    let hl_tile_pt = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::SelectTool(AnnotationToolKind::Highlighter))
        .unwrap()
        .bounds
        .center();
    st.handle_mouse_down(hl_tile_pt, KeyMods::default());
    assert_eq!(st.tool_style.active_tool, Some(AnnotationToolKind::Highlighter));
    assert!(
        !st.show_secondary_drawer,
        "Clicking a tool tile inside ··· popover must auto-close the popover!"
    );

    // 4. Re-open `···` popover and click `⚙ 定制模块` -> exits with ShotAction::OpenToolbarSettings + persisted icon size!
    let more_pt2 = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::ToggleSecondaryDrawer)
        .unwrap()
        .bounds
        .center();
    st.handle_mouse_down(more_pt2, KeyMods::default());
    let cfg_pt = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.command == ToolbarCommand::OpenToolbarSettings)
        .unwrap()
        .bounds
        .center();
    st.handle_mouse_down(cfg_pt, KeyMods::default());
    let outcome = st
        .outcome
        .expect("Clicking ⚙ 定制模块 must emit OverlayOutcome");
    assert_eq!(outcome.action, ShotAction::OpenToolbarSettings);
    assert_eq!(outcome.updated_toolbar_icon_size, Some(28));
}

// ============================================================================
// 21. Ship-Grade Zero-Lag Invariants: Zero-Clone Live Preview, 0ms Layer-1 Hover,
//     Async Auto-Mosaic, Reusable GPU Blur/Multiply Scratch Bitmaps & Preview PNG
// ============================================================================

#[test]
fn zero_clone_live_preview_zero_ema_tip_lag_and_deferred_single_toolbar_recompute() {
    use render_canvas::LivePreviewRef;

    let (_, desktop, _) = make_single_hd_desktop();
    let sel = PhysicalRect::new(100, 100, 800, 500);
    let mut st = OverlayState::new(
        AppConfig::default(),
        desktop,
        Some(CaptureRegion::from_rect(sel)),
        None,
    );
    st.select_tool(AnnotationToolKind::Pencil);
    assert!(!st.has_active_draw_preview());

    // Begin Pencil drag and trace rapid zigzag points
    st.handle_mouse_down(PhysicalPoint::new(150, 150), KeyMods::default());
    for i in 1..=25 {
        st.handle_mouse_move(
            PhysicalPoint::new(150 + i * 12, 150 + (i % 3) * 14),
            KeyMods::default(),
        );
    }
    let final_mouse = PhysicalPoint::new(520, 260);
    st.handle_mouse_move(final_mouse, KeyMods::default());
    assert!(st.has_active_draw_preview());

    // Zero-copy LivePreviewRef must borrow the internal slice directly (pointer stability across calls!)
    // AND expose exact cursor pixel as `live_tip` (ZERO EMA tip lag!)
    let (ptr1, len1, tip1, last_ema) = match st.live_preview_ref() {
        Some(LivePreviewRef::Pencil {
            points, live_tip, ..
        }) => (points.as_ptr(), points.len(), live_tip, *points.last().unwrap()),
        _ => panic!("Expected borrowed LivePreviewRef::Pencil"),
    };
    let ptr2 = match st.live_preview_ref() {
        Some(LivePreviewRef::Pencil { points, .. }) => points.as_ptr(),
        _ => panic!("Expected borrowed LivePreviewRef::Pencil"),
    };
    assert_eq!(ptr1, ptr2, "live_preview_ref() must borrow internal Vec without cloning!");
    assert!(len1 >= 10);
    assert_eq!(tip1, PointF::new((final_mouse.x - sel.x) as f32, (final_mouse.y - sel.y) as f32));
    assert!(
        last_ema.distance_to(tip1) > 1.0,
        "EMA interior point lags during rapid sweep, proving live_tip eliminates visual tip lag!"
    );

    // Releasing finishes the stroke at the exact cursor pixel
    st.handle_mouse_up(final_mouse, KeyMods::default());
    assert!(!st.has_active_draw_preview());

    // Deferred toolbar recompute inside high-frequency selection drag burst
    st.select_tool(AnnotationToolKind::Pencil); // toggle tool off so dragging moves selection
    st.defer_toolbar_recompute = true;
    let initial_bar = st.toolbar_layout.primary_bar;
    st.handle_mouse_down(PhysicalPoint::new(300, 300), KeyMods::default());
    for step in 1..=64 {
        st.handle_mouse_move(PhysicalPoint::new(300 + step * 2, 300 + step), KeyMods::default());
    }
    // Toolbar layout stayed untouched during the 64-message burst (0 wasted layouts!)
    assert_eq!(st.toolbar_layout.primary_bar, initial_bar);
    // Single flush updates toolbar ONCE for the latest exact selection!
    assert!(st.flush_toolbar_if_dirty());
    assert_ne!(st.toolbar_layout.primary_bar, initial_bar);
    assert!(!st.flush_toolbar_if_dirty());
}

#[test]
fn zero_ms_layer1_hover_responsiveness_and_async_auto_mosaic_nonblocking() {
    struct CountingAsyncHost {
        hover_calls: usize,
        sync_auto_mosaic_calls: usize,
        async_auto_mosaic_calls: usize,
        last_seq: u64,
    }
    impl OverlayHost for CountingAsyncHost {
        fn detect_ui_element(
            &mut self,
            pt: PhysicalPoint,
            _mode: UiDetectionMode,
        ) -> Option<Vec<PhysicalRect>> {
            self.hover_calls += 1;
            Some(vec![PhysicalRect::new(pt.x - 40, pt.y - 30, 180, 120)])
        }
        fn detect_auto_mosaic(&mut self, _crop: &RgbaFrame) -> Vec<PrivacyDetection> {
            self.sync_auto_mosaic_calls += 1;
            Vec::new()
        }
        fn request_async_auto_mosaic(
            &mut self,
            seq: u64,
            _crop: RgbaFrame,
            _notify_hwnd: isize,
        ) -> bool {
            self.async_auto_mosaic_calls += 1;
            self.last_seq = seq;
            true
        }
    }

    let (_, desktop, frames) = make_single_hd_desktop();
    let mut cfg = AppConfig::default();
    cfg.appearance.selection_switch_animation = false; // instant 0ms snap mode
    let mut st = OverlayState::new(cfg, desktop, None, None);
    let mut host = CountingAsyncHost {
        hover_calls: 0,
        sync_auto_mosaic_calls: 0,
        async_auto_mosaic_calls: 0,
        last_seq: 0,
    };

    // Rapid 20-move sweep in < 1 ms with `throttle = true`: MUST run all 20 Layer-1 queries (0 ms cap!)
    for i in 0..20 {
        let pt = PhysicalPoint::new(200 + i * 15, 220 + i * 5);
        assert!(st.update_hover_detection_with_host(pt, &mut host, true));
        assert_eq!(st.hover_rect, Some(PhysicalRect::new(pt.x - 40, pt.y - 30, 180, 120)));
        assert_eq!(
            st.visual_hover_rect,
            Some(RectF::new((pt.x - 40) as f32, (pt.y - 30) as f32, 180.0, 120.0))
        );
    }
    assert_eq!(host.hover_calls, 20, "Layer-1 hover must respond at full native rate (0 ms throttle)!");

    // Identical stationary pixel with `throttle = true` is cleanly skipped
    let same_pt = PhysicalPoint::new(200 + 19 * 15, 220 + 19 * 5);
    assert!(!st.update_hover_detection_with_host(same_pt, &mut host, true));
    assert_eq!(host.hover_calls, 20);

    // Async Auto-Mosaic (`WM_APP_AUTOMOSAIC_READY`): NEVER blocks on sync `detect_auto_mosaic` when notify_hwnd != 0!
    let sel = PhysicalRect::new(100, 100, 320, 200);
    st.region = CaptureRegion::from_rect(sel);
    st.notify_hwnd = 0x1234;
    assert!(st.run_auto_mosaic_with_host(&mut host, &frames));
    assert_eq!(host.async_auto_mosaic_calls, 1);
    assert_eq!(host.sync_auto_mosaic_calls, 0);

    // Stale seq ignored; matching seq applied cleanly!
    let fake_det = vec![PrivacyDetection {
        id: 1,
        kind: PrivacyKind::Phone,
        bounds: RectF::new(12.0, 12.0, 96.0, 24.0),
        group_key: Some("phone".into()),
        masked: true,
    }];
    assert!(!st.apply_async_auto_mosaic(host.last_seq + 99, fake_det.clone()));
    assert!(st.scene.items.is_empty());
    assert!(st.apply_async_auto_mosaic(host.last_seq, fake_det));
    assert_eq!(st.scene.items.len(), 1);
    assert!(matches!(st.scene.items[0].kind, AnnotationKind::AutoMosaic(_)));
}

#[test]
fn gpu_scratch_bitmap_reuse_for_live_blur_and_multiply_plus_toolbar_preview_png() {
    use render_canvas::gpu_annot::{prepare_scene_gpu_caches, render_scene_gpu, LivePreviewRef};
    use render_canvas::{render_toolbar_preview_png, MonitorRenderCache};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    // 1. Verify zero per-move GPU bitmap reallocations during 20 live GaussianBlur & Multiply drags!
    let mut gpu = GpuContext::new_lazy();
    gpu.ensure_initialized().expect("GpuContext init");
    let d2d = gpu.d2d1_context().unwrap().clone();
    let factory = gpu.d2d1_factory().unwrap().clone();
    let dwrite = gpu.dwrite_factory().unwrap().clone();

    let w = 640u32;
    let h = 480u32;
    let mon = MonitorInfo {
        id: 1,
        device_name: r"\\.\DISPLAY1".into(),
        adapter_index: 0,
        output_index: 0,
        bounds: PhysicalRect::new(0, 0, w, h),
        work_area: PhysicalRect::new(0, 0, w, h),
        dpi_x: 96,
        dpi_y: 96,
        is_primary: true,
        is_hdr: false,
        refresh_hz: 60,
    };
    let sel = PhysicalRect::new(20, 20, 560, 400);
    let scene = AnnotationScene::default();
    let bgra = vec![128u8; (w * h * 4) as usize];
    let src_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    let tgt_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    let frozen_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(bgra.as_ptr().cast()), w * 4, &src_props)
            .unwrap()
    };
    let target_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &tgt_props)
            .unwrap()
    };
    let mut cache = MonitorRenderCache::new(&d2d).unwrap();

    let mut allocs_after_first = 0u32;
    for step in 0..20 {
        let end_x = 120.0 + (step as f32) * 4.0; // stays within initial 256px scratch bucket!
        let blur_prev = LivePreviewRef::Owned(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::Rect {
                bounds: RectF::new(20.0, 20.0, end_x, 120.0),
                corner_radius: 4.0,
                rotation_deg: 0.0,
            },
            effect: MosaicEffect::GaussianBlur,
            strength: 45,
        }));
        prepare_scene_gpu_caches(
            &d2d, &target_bmp, &dwrite, &mut cache, &frozen_bmp, &mon, sel, &scene, Some(&blur_prev), None,
        );
        unsafe {
            d2d.SetTarget(&target_bmp);
            d2d.BeginDraw();
            render_scene_gpu(
                &d2d, &factory, &dwrite, &mut cache, &frozen_bmp, &mon, sel, None, &scene, Some(&blur_prev), false, None,
            );
            d2d.EndDraw(None, None).unwrap();
        }

        let hl_prev = LivePreviewRef::Owned(AnnotationKind::Highlighter(HighlighterAnnotation {
            geometry: HighlighterGeometry::Line {
                start: PointF::new(40.0, 220.0),
                end: PointF::new(100.0 + (step as f32) * 4.0, 220.0),
            },
            blend: HighlighterBlend::Multiply,
            stroke_width: 22.0,
            color: RgbaColor::rgb(255, 241, 118),
            opacity: 0.6,
        }));
        prepare_scene_gpu_caches(
            &d2d, &target_bmp, &dwrite, &mut cache, &frozen_bmp, &mon, sel, &scene, Some(&hl_prev), None,
        );
        unsafe {
            d2d.SetTarget(&target_bmp);
            d2d.BeginDraw();
            render_scene_gpu(
                &d2d, &factory, &dwrite, &mut cache, &frozen_bmp, &mon, sel, None, &scene, Some(&hl_prev), false, None,
            );
            d2d.EndDraw(None, None).unwrap();
        }

        if step == 0 {
            allocs_after_first = cache.scratch_alloc_count;
            assert!(allocs_after_first >= 4, "Initial scratch warmup allocates blur + 3 multiply scratch bitmaps");
        } else {
            assert_eq!(
                cache.scratch_alloc_count, allocs_after_first,
                "Step {step} must perform ZERO per-move GPU bitmap reallocations!"
            );
        }
    }

    drop(cache);
    drop(frozen_bmp);
    drop(target_bmp);
    drop(dwrite);
    drop(factory);
    drop(d2d);
    gpu.release_resources();

    // 2. Verify real hidden HWND + DXGI_ALPHA_MODE_IGNORE swapchain + deferred DComp::Commit()
    {
        use windows::core::w;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HMENU, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
            WS_POPUP,
        };
        let mut gpu_sc = GpuContext::new_lazy();
        gpu_sc.ensure_initialized().expect("GpuContext init for swapchain test");
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                w!(""),
                WS_POPUP, // Strictly WITHOUT WS_VISIBLE (Zero Blank Flash!)
                0,
                0,
                320,
                200,
                None,
                Some(HMENU::default()),
                Some(hinst.into()),
                None,
            )
            .expect("hidden overlay test HWND")
        };
        let sc = gpu_sc
            .create_monitor_swapchain_deferred(hwnd, 320, 200, 96.0, 96.0)
            .expect("create_monitor_swapchain_deferred must succeed");
        // A composition driver may require premultiplied alpha. Wait for frame 0
        // before touching its back buffer, exactly as in the modal overlay.
        if let Some(handle) = sc.latency_handle {
            use windows::Win32::Foundation::WAIT_OBJECT_0;
            use windows::Win32::System::Threading::WaitForSingleObjectEx;
            assert_eq!(unsafe { WaitForSingleObjectEx(handle, 1000, false) }, WAIT_OBJECT_0);
        }
        unsafe {
            sc.d2d_context.BeginDraw();
            sc.d2d_context.EndDraw(None, None).expect("Frame 0 EndDraw");
        }
        assert!(sc.present_nonblocking().expect("first DXGI frame"));
        gpu_sc.commit_dcomp().expect("Single batched DComp::Commit()");
        drop(sc);
        gpu_sc.release_resources();
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    // 3. Verify `render_toolbar_preview_png` produces a crisp 150% HiDPI PNG with `···` popover!
    let tmp_png = std::env::var_os("SWIFTPIN_DUMP_TOOLBAR_PREVIEW")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("swiftpin_v3_toolbar_preview_test.png"));
    let keep_dump = std::env::var_os("SWIFTPIN_DUMP_TOOLBAR_PREVIEW").is_some();
    let _ = std::fs::remove_file(&tmp_png);
    let mut cfg = AppConfig::default();
    if let Ok(sz) = std::env::var("SWIFTPIN_DUMP_ICON_PX") {
        if let Ok(px) = sz.parse::<u8>() {
            cfg.screenshot.toolbar_modules.set_icon_size_px(px);
        }
    }
    render_toolbar_preview_png(&cfg, true, &tmp_png)
        .expect("render_toolbar_preview_png must succeed headlessly");
    let bytes = std::fs::read(&tmp_png).expect("preview PNG must exist");
    assert!(bytes.len() > 8_000, "preview PNG should be rich non-empty image (got {} bytes)", bytes.len());
    assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10], "valid PNG signature");
    if !keep_dump {
        let _ = std::fs::remove_file(&tmp_png);
    }
}

// ============================================================================
// Dual-Mode Mosaic / Blur (`涂抹画笔` + `拖动方框`) Commercial UX & GPU Parity Tests
// ============================================================================

#[test]
fn mosaic_multi_box_rect_workflow_and_mixed_brush_coexistence() {
    let mut cfg = AppConfig::default();
    cfg.annotation.default_mosaic_shape = core_types::config::MosaicShape::Rect;
    cfg.annotation.default_mosaic_mode = core_types::config::MosaicMode::GaussianBlur;

    let desktop = VirtualDesktop::from_monitors(vec![make_test_primary_monitor()]);
    let sel = CaptureRegion::from_rect(PhysicalRect::new(100, 100, 800, 500));
    let mut st = OverlayState::new(cfg, desktop, Some(sel), None);

    // Config defaults must initialize ActiveToolStyle directly into `拖动方框` + `GaussianBlur`!
    assert!(st.tool_style.mosaic_is_rect);
    assert_eq!(st.tool_style.mosaic_shape(), core_types::config::MosaicShape::Rect);
    assert_eq!(st.tool_style.mosaic_effect, MosaicEffect::GaussianBlur);

    // Activate Mosaic tool
    st.select_tool(AnnotationToolKind::Mosaic);
    assert_eq!(st.tool_style.active_tool, Some(AnnotationToolKind::Mosaic));

    let none = KeyMods::default();
    let drag_box = |st: &mut OverlayState, x0: i32, y0: i32, x1: i32, y1: i32| {
        st.handle_mouse_down(PhysicalPoint::new(100 + x0, 100 + y0), none);
        st.handle_mouse_move(PhysicalPoint::new(100 + (x0 + x1) / 2, 100 + (y0 + y1) / 2), none);
        st.handle_mouse_move(PhysicalPoint::new(100 + x1, 100 + y1), none);
        st.handle_mouse_up(PhysicalPoint::new(100 + x1, 100 + y1), none);
    };

    // 1. Drag 3 completely independent Mosaic Rect boxes in sequence!
    drag_box(&mut st, 30, 30, 160, 90);
    let id1 = st.scene.selected_id.expect("Box #1 selected after release");
    drag_box(&mut st, 220, 40, 380, 120);
    let id2 = st.scene.selected_id.expect("Box #2 selected after release");
    drag_box(&mut st, 60, 180, 260, 260);
    let id3 = st.scene.selected_id.expect("Box #3 selected after release");

    assert_ne!(id1, id2);
    assert_ne!(id2, id3);
    assert_eq!(st.scene.items.len(), 3, "All 3 boxes must remain distinct");

    // 2. Accidental 0px click on empty space must NOT push a degenerate 0x0 Mosaic Rect
    st.handle_mouse_down(PhysicalPoint::new(620, 420), none);
    st.handle_mouse_up(PhysicalPoint::new(620, 420), none);
    assert_eq!(st.scene.items.len(), 3, "Stray empty click must not create 0x0 Mosaic Rect");

    // 3. Click inside Box #1 -> selects Box #1, wheel live-updates ONLY Box #1's intensity!
    let orig_s2 = match &st.scene.items[1].kind {
        AnnotationKind::Mosaic(m) => m.strength,
        _ => panic!("expected Mosaic"),
    };
    st.handle_mouse_down(PhysicalPoint::new(100 + 80, 100 + 60), none);
    st.handle_mouse_up(PhysicalPoint::new(100 + 80, 100 + 60), none);
    assert_eq!(st.scene.selected_id, Some(id1), "Clicking inside Box #1 selects Box #1");

    let s1_before = st.tool_style.mosaic_strength;
    assert!(st.handle_mouse_wheel(2, none));
    assert!(st.tool_style.mosaic_strength > s1_before);
    let hud = st.wheel_hud.as_ref().expect("Wheel HUD must display blur strength");
    assert_eq!(hud.label, "模糊强度");

    let s1_after = match &st.scene.items[0].kind {
        AnnotationKind::Mosaic(m) => m.strength,
        _ => panic!("expected Mosaic"),
    };
    let s2_after = match &st.scene.items[1].kind {
        AnnotationKind::Mosaic(m) => m.strength,
        _ => panic!("expected Mosaic"),
    };
    assert_eq!(s1_after, st.tool_style.mosaic_strength);
    assert_eq!(s2_after, orig_s2, "Wheel must update ONLY selected Box #1, leaving Box #2 untouched");

    // 4. Move Box #1 by (+20, +10) and verify bounds shifted
    let b1_before = match &st.scene.items[0].kind {
        AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::Rect { bounds, .. },
            ..
        }) => *bounds,
        _ => panic!("expected Mosaic Rect"),
    };
    st.handle_mouse_down(PhysicalPoint::new(100 + 80, 100 + 60), none);
    st.handle_mouse_move(PhysicalPoint::new(100 + 100, 100 + 70), none);
    st.handle_mouse_up(PhysicalPoint::new(100 + 100, 100 + 70), none);
    let b1_after = match &st.scene.items[0].kind {
        AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::Rect { bounds, .. },
            ..
        }) => *bounds,
        _ => panic!("expected Mosaic Rect"),
    };
    assert!((b1_after.x - (b1_before.x + 20.0)).abs() < 1.0);
    assert!((b1_after.y - (b1_before.y + 10.0)).abs() < 1.0);

    // 5. Switch Box #1 to SmartErase -> queues async inpaint ID!
    st.execute_toolbar_command(ToolbarCommand::SetMosaicEffect(3));
    assert!(st.pending_smart_erase_ids().contains(&id1));

    // 6. Delete Box #1 via Delete key -> Boxes #2 and #3 remain intact!
    st.handle_key_down(0x2E /* VK_DELETE */, none, &[], false);
    assert_eq!(st.scene.items.len(), 2);
    assert!(st.scene.items.iter().all(|it| it.id != id1));

    // 7. Switch to Brush mode (`涂抹画笔`) and paint directly OVER Box #2 -> MUST paint Brush stroke
    //    without hijacking Box #2 or flipping back to Rect mode!
    st.execute_toolbar_command(ToolbarCommand::SetMosaicEffect(0)); // Pixelate
    st.execute_toolbar_command(ToolbarCommand::SetMosaicRectMode(false));
    assert!(!st.tool_style.mosaic_is_rect);
    st.handle_mouse_down(PhysicalPoint::new(100 + 260, 100 + 70), none);
    assert!(
        st.is_freehand_stroke_drag(),
        "Brush mode drag must be freehand even when starting inside an existing Mosaic Rect!"
    );
    st.handle_mouse_move(PhysicalPoint::new(100 + 340, 100 + 95), none);
    st.handle_mouse_move(PhysicalPoint::new(100 + 440, 100 + 140), none);
    st.handle_mouse_up(PhysicalPoint::new(100 + 440, 100 + 140), none);

    assert!(!st.tool_style.mosaic_is_rect, "Brushing over a Rect must keep Brush mode active");
    assert_eq!(st.scene.items.len(), 3, "2 Rects + 1 Brush stroke coexist cleanly");
    assert!(matches!(
        &st.scene.items[2].kind,
        AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::BrushStroke { points, .. },
            effect: MosaicEffect::Pixelate,
            ..
        }) if points.len() >= 3
    ));

    // 8. Undo / Redo cleanly removes and restores the Brush stroke while preserving the Rects!
    assert!(st.scene.undo());
    assert_eq!(st.scene.items.len(), 2);
    assert!(st.scene.redo());
    assert_eq!(st.scene.items.len(), 3);
}

#[test]
fn mosaic_tab_toggle_wheel_and_style_subtoolbar_hit_testing() {
    let desktop = VirtualDesktop::from_monitors(vec![make_test_primary_monitor()]);
    let sel = CaptureRegion::from_rect(PhysicalRect::new(160, 120, 960, 480));
    let mut st = OverlayState::new(AppConfig::default(), desktop, Some(sel), None);
    st.select_tool(AnnotationToolKind::Mosaic);
    st.flush_toolbar_if_dirty();

    // Default starts in `涂抹画笔` + `马赛克` (`Pixelate`)
    assert!(!st.tool_style.mosaic_is_rect);
    assert_eq!(st.tool_style.mosaic_effect, MosaicEffect::Pixelate);

    let none = KeyMods::default();
    let ctrl = KeyMods {
        ctrl: true,
        ..Default::default()
    };

    // 1. Pressing Tab while Mosaic is active toggles Brush <-> Rect + transient HUD toast!
    assert!(st.handle_key_down(0x09 /* VK_TAB */, none, &[], false));
    assert!(st.tool_style.mosaic_is_rect);
    let hud_rect = st.wheel_hud.as_ref().expect("Tab must show mode toast");
    assert_eq!(hud_rect.value_text, "马赛克 · 拖动方框");
    assert!(!hud_rect.show_progress);

    assert!(st.handle_key_down(0x09 /* VK_TAB */, none, &[], false));
    assert!(!st.tool_style.mosaic_is_rect);
    let hud_brush = st.wheel_hud.as_ref().expect("Tab back must show brush toast");
    assert_eq!(hud_brush.value_text, "马赛克 · 涂抹画笔");

    // 2. Wheel in Brush mode adjusts brush width (8..=120 px); Ctrl+Wheel adjusts intensity (4..=40)!
    let bw0 = st.tool_style.mosaic_brush_width;
    let ms0 = st.tool_style.mosaic_strength;
    assert!(st.handle_mouse_wheel(2, none));
    assert!(st.tool_style.mosaic_brush_width > bw0);
    assert_eq!(st.tool_style.mosaic_strength, ms0);
    assert_eq!(st.wheel_hud.as_ref().unwrap().label, "笔刷");

    assert!(st.handle_mouse_wheel(2, ctrl));
    assert!(st.tool_style.mosaic_strength > ms0);
    assert!(st.tool_style.mosaic_strength <= 40);
    assert_eq!(st.wheel_hud.as_ref().unwrap().label, "强度");

    // 3. Wheel in Rect mode adjusts intensity (4..=40) with effect-specific HUD label!
    assert!(st.handle_key_down(0x09 /* VK_TAB */, none, &[], false));
    assert!(st.tool_style.mosaic_is_rect);
    let ms1 = st.tool_style.mosaic_strength;
    assert!(st.handle_mouse_wheel(-1, none));
    assert!(st.tool_style.mosaic_strength < ms1);
    assert!(st.tool_style.mosaic_strength >= 4);
    assert_eq!(st.wheel_hud.as_ref().unwrap().label, "马赛克");

    // 4. Style Sub-Toolbar layout & hit-testing: clicks ALL 6 Mosaic buttons cleanly!
    st.flush_toolbar_if_dirty();
    assert!(st.toolbar_layout.style_popover.is_some());
    assert_eq!(
        st.toolbar_layout.style_segment_tracks.len(),
        2,
        "Mosaic Style Sub-Toolbar must have 2 distinct segmented control tracks (Shape + Effect)"
    );
    assert!(st.toolbar_layout.style_dividers.len() >= 2);

    let find_btn = |st: &OverlayState, label: &str| -> PhysicalPoint {
        st.toolbar_layout
            .buttons
            .iter()
            .find(|b| b.label == label)
            .unwrap_or_else(|| panic!("Missing Mosaic sub-toolbar button `{label}`"))
            .bounds
            .center()
    };

    // Verify vector icons on Shape segmented buttons
    let brush_btn = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.label == "涂抹画笔")
        .expect("涂抹画笔 button");
    assert_eq!(brush_btn.icon_kind, Some(ToolbarIconKind::MosaicBrush));
    let rect_btn = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.label == "拖动方框")
        .expect("拖动方框 button");
    assert_eq!(rect_btn.icon_kind, Some(ToolbarIconKind::MosaicRect));

    // Click `涂抹画笔` -> `拖动方框` -> `模糊` -> `纯色` -> color swatch -> `擦除` -> `马赛克`
    let pt_brush = find_btn(&st, "涂抹画笔");
    st.handle_mouse_down(pt_brush, none);
    assert!(!st.tool_style.mosaic_is_rect);

    st.flush_toolbar_if_dirty();
    let pt_rect = find_btn(&st, "拖动方框");
    st.handle_mouse_down(pt_rect, none);
    assert!(st.tool_style.mosaic_is_rect);

    st.flush_toolbar_if_dirty();
    let pt_blur = find_btn(&st, "模糊");
    st.handle_mouse_down(pt_blur, none);
    assert_eq!(st.tool_style.mosaic_effect, MosaicEffect::GaussianBlur);

    // No color swatches in Blur mode
    st.flush_toolbar_if_dirty();
    assert!(
        !st.toolbar_layout.buttons.iter().any(|b| b.swatch_color.is_some()),
        "Swatches hidden in GaussianBlur mode"
    );

    let pt_solid = find_btn(&st, "纯色");
    st.handle_mouse_down(pt_solid, none);
    assert!(matches!(st.tool_style.mosaic_effect, MosaicEffect::SolidFill { .. }));

    // Color swatches MUST appear in `纯色` mode, and clicking a swatch updates fill color!
    st.flush_toolbar_if_dirty();
    let swatch_btn = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.swatch_color == Some(RgbaColor::WHITE))
        .expect("White swatch must appear in SolidFill mode")
        .bounds
        .center();
    st.handle_mouse_down(swatch_btn, none);
    assert_eq!(
        st.tool_style.mosaic_effect,
        MosaicEffect::SolidFill {
            color: RgbaColor::WHITE
        }
    );

    // Switching to Eraser while Mosaic is in SolidFill MUST NOT leak color swatches onto Eraser!
    st.select_tool(AnnotationToolKind::Eraser);
    st.flush_toolbar_if_dirty();
    assert!(
        !st.toolbar_layout.buttons.iter().any(|b| b.swatch_color.is_some()),
        "Eraser sub-toolbar must never show color swatches even when Mosaic is in SolidFill mode"
    );
    st.select_tool(AnnotationToolKind::Mosaic);

    st.flush_toolbar_if_dirty();
    let pt_erase = find_btn(&st, "擦除");
    st.handle_mouse_down(pt_erase, none);
    assert_eq!(st.tool_style.mosaic_effect, MosaicEffect::SmartErase);

    st.flush_toolbar_if_dirty();
    let pt_pix = find_btn(&st, "马赛克");
    st.handle_mouse_down(pt_pix, none);
    assert_eq!(st.tool_style.mosaic_effect, MosaicEffect::Pixelate);
}

#[test]
fn mosaic_brush_cpu_and_gpu_strict_stroke_mask_and_zero_hole_self_overlap() {
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_NONE,
        D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_MAP_OPTIONS_READ,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    // 1. CPU compositor verification: diagonal brush stroke with Pixelate AND GaussianBlur
    //    Pixels ON the stroke change; pixels OFF the stroke INSIDE the stroke's bounding box are 100% UNCHANGED!
    let checker = make_checker_frame(240, 240);
    for effect in [MosaicEffect::Pixelate, MosaicEffect::GaussianBlur] {
        let mut scene = AnnotationScene::default();
        // Diagonal stroke from (30, 30) -> (120, 120) -> (210, 210), width = 24px.
        // Its bounding box spans [18..222, 18..222], so (200, 40) and (40, 200) are well INSIDE
        // the bounding box yet ~113px away from the diagonal stroke!
        scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::BrushStroke {
                points: vec![
                    PointF::new(30.0, 30.0),
                    PointF::new(120.0, 120.0),
                    PointF::new(210.0, 210.0),
                ],
                width: 24.0,
            },
            effect,
            strength: 12,
        }));
        let out = composite_annotations(&checker, &scene, None, 0, None).unwrap();

        // Off-stroke corners INSIDE the stroke's bounding box MUST be 100% pixel-identical!
        for &(ox, oy) in &[(195u32, 42u32), (200, 45), (42, 195), (45, 200)] {
            assert_eq!(
                out.pixel_at(ox, oy),
                checker.pixel_at(ox, oy),
                "CPU {effect:?} brush must NOT leak into off-stroke bbox pixel ({ox}, {oy})!"
            );
        }

        // Pixels ON the diagonal stroke must be visibly pixelated / blurred (not identical to raw high-freq checker)
        let mut on_stroke_changed = 0usize;
        for step in 0..30 {
            let p = 40 + step * 5;
            if out.pixel_at(p, p) != checker.pixel_at(p, p) {
                on_stroke_changed += 1;
            }
        }
        assert!(
            on_stroke_changed >= 15,
            "CPU {effect:?} brush must visibly modify pixels along stroke (changed={on_stroke_changed})"
        );
    }

    // 2. Real Direct2D 1.1 GPU pixel readback test:
    //    Self-intersecting X-shaped Brush stroke (Pixelate & GaussianBlur) + zero per-move scratch leaks!
    let mut gpu = GpuContext::new_lazy();
    gpu.ensure_initialized().expect("GpuContext init");
    let d2d = gpu.d2d1_context().unwrap().clone();
    let factory = gpu.d2d1_factory().unwrap().clone();
    let dwrite = gpu.dwrite_factory().unwrap().clone();

    let w = 240u32;
    let h = 240u32;
    let mon = MonitorInfo {
        id: 1,
        device_name: r"\\.\DISPLAY1".into(),
        adapter_index: 0,
        output_index: 0,
        bounds: PhysicalRect::new(0, 0, w, h),
        work_area: PhysicalRect::new(0, 0, w, h),
        dpi_x: 96,
        dpi_y: 96,
        is_primary: true,
        is_hdr: false,
        refresh_hz: 144,
    };
    let sel = mon.bounds;

    // Fine 2x2 black/white checkerboard in BGRA so ANY real pixelation or blur turns (0,0,0)/(255,255,255) into mid-gray!
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = if ((x / 2) + (y / 2)) % 2 == 0 { 255u8 } else { 0u8 };
            let i = ((y * w + x) * 4) as usize;
            bgra[i] = v;
            bgra[i + 1] = v;
            bgra[i + 2] = v;
            bgra[i + 3] = 255;
        }
    }

    let src_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    let tgt_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    let staging_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: std::mem::ManuallyDrop::new(None),
    };

    let frozen_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(bgra.as_ptr().cast()), w * 4, &src_props)
            .unwrap()
    };
    let target_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &tgt_props).unwrap()
    };
    let staging_bmp = unsafe {
        d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &staging_props).unwrap()
    };
    let mut cache = MonitorRenderCache::new(&d2d).unwrap();

    // Test BOTH Pixelate AND GaussianBlur with a self-crossing X-loop brush stroke!
    for effect in [MosaicEffect::Pixelate, MosaicEffect::GaussianBlur] {
        let mut scene = AnnotationScene::default();
        scene.push(AnnotationKind::Mosaic(MosaicAnnotation {
            region: MosaicRegion::BrushStroke {
                points: vec![
                    PointF::new(40.0, 40.0),
                    PointF::new(200.0, 200.0),
                    PointF::new(200.0, 120.0),
                    PointF::new(40.0, 200.0),
                    PointF::new(200.0, 40.0),
                ],
                width: 26.0,
            },
            effect,
            strength: 16,
        }));

        prepare_scene_gpu_caches(
            &d2d, &target_bmp, &dwrite, &mut cache, &frozen_bmp, &mon, sel, &scene, None, None,
        );
        unsafe {
            d2d.SetTarget(&target_bmp);
            d2d.BeginDraw();
            d2d.DrawBitmap(
                &frozen_bmp,
                None,
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
            render_scene_gpu(
                &d2d, &factory, &dwrite, &mut cache, &frozen_bmp, &mon, sel, None, &scene, None,
                false, None,
            );
            d2d.EndDraw(None, None).unwrap();
            staging_bmp.CopyFromBitmap(None, &target_bmp, None).unwrap();
            let mapped = staging_bmp.Map(D2D1_MAP_OPTIONS_READ).unwrap();
            let read_px = |x: u32, y: u32| -> u8 {
                let ptr = mapped.bits.add((y as usize) * (mapped.pitch as usize) + (x as usize) * 4);
                *ptr // B channel (R=G=B for grayscale checker)
            };

            // (120, 120) is the exact SELF-INTERSECTION center of the X stroke!
            // With D2D1_FILL_MODE_WINDING, it MUST be blurred/pixelated (mid-gray ~80..180, NOT raw 0 or 255)!
            let center_val = read_px(120, 120);
            assert!(
                (40..=215).contains(&center_val),
                "GPU {effect:?} self-intersection center (120,120) must NOT punch a hole! got={center_val}"
            );

            // (120, 36) is INSIDE the bounding box [27..213, 27..213] yet OFF the X stroke!
            // It MUST remain 100% UNCHANGED raw 0/255 checkerboard!
            for &(ox, oy) in &[(120u32, 36u32), (122, 36), (36, 120), (36, 122)] {
                let expected = if ((ox / 2) + (oy / 2)) % 2 == 0 { 255u8 } else { 0u8 };
                let got = read_px(ox, oy);
                assert_eq!(
                    got, expected,
                    "GPU {effect:?} brush must NOT leak into off-stroke bbox pixel ({ox},{oy})!"
                );
            }
            let _ = staging_bmp.Unmap();
        }
    }

    // 3. Verify live zero-alloc GPU preview for MosaicBrush GaussianBlur across 15 mouse moves!
    let empty_scene = AnnotationScene::default();
    let mut brush_pts = vec![PointF::new(30.0, 60.0)];
    let mut allocs_after_warmup = 0u32;
    for step in 0..15 {
        let tip = PointF::new(40.0 + step as f32 * 8.0, 60.0 + ((step % 4) as f32) * 10.0);
        let prev = LivePreviewRef::MosaicBrush {
            points: &brush_pts,
            live_tip: tip,
            width: 28.0,
            effect: MosaicEffect::GaussianBlur,
            strength: 14,
        };
        prepare_scene_gpu_caches(
            &d2d, &target_bmp, &dwrite, &mut cache, &frozen_bmp, &mon, sel, &empty_scene,
            Some(&prev), None,
        );
        unsafe {
            d2d.SetTarget(&target_bmp);
            d2d.BeginDraw();
            render_scene_gpu(
                &d2d, &factory, &dwrite, &mut cache, &frozen_bmp, &mon, sel, None, &empty_scene,
                Some(&prev), false, None,
            );
            d2d.EndDraw(None, None).unwrap();
        }
        brush_pts.push(tip);
        if step == 0 {
            allocs_after_warmup = cache.scratch_alloc_count;
        } else {
            assert_eq!(
                cache.scratch_alloc_count, allocs_after_warmup,
                "Live MosaicBrush GPU GaussianBlur move {step} must perform ZERO bitmap reallocs!"
            );
        }
    }

    drop(cache);
    drop(staging_bmp);
    drop(target_bmp);
    drop(frozen_bmp);
    drop(dwrite);
    drop(factory);
    drop(d2d);
    gpu.release_resources();

    // 4. Verify `render_mosaic_preview_png` produces valid PNGs in Brush, Rect, and SolidFill modes!
    let cfg = AppConfig::default();
    for (tag, rect_mode, solid_fill) in [
        ("brush", false, false),
        ("rect", true, false),
        ("solid", false, true),
    ] {
        let out_p = std::env::temp_dir().join(format!("swiftpin_mosaic_preview_{tag}_test.png"));
        let _ = std::fs::remove_file(&out_p);
        render_mosaic_preview_png(&cfg, rect_mode, solid_fill, &out_p)
            .expect("render_mosaic_preview_png must succeed");
        let bytes = std::fs::read(&out_p).expect("mosaic preview PNG must exist");
        assert!(bytes.len() > 12_000, "rich mosaic preview PNG ({tag})");
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let _ = std::fs::remove_file(&out_p);
    }
}

#[test]
fn toolbar_red_close_button_presets_legacy_migration_and_one_click_cancel() {
    use core_types::config::{
        ToolbarModuleEntry, ToolbarModuleId, ToolbarModuleVisibility, ToolbarModulesConfig,
        ToolbarPreset,
    };
    use render_canvas::render_toolbar_preview_png;

    let (_, desktop, _) = make_single_hd_desktop();
    let sel = CaptureRegion::from_rect(PhysicalRect::new(220, 120, 920, 340));

    // 1. All 3 built-in presets expose `ToolbarModuleId::Close` Visible right next to `Copy`
    for preset in [
        ToolbarPreset::MinimalDaily,
        ToolbarPreset::UltraClean,
        ToolbarPreset::FullPro,
    ] {
        let mut cfg = AppConfig::default();
        cfg.screenshot.toolbar_modules.apply_preset(preset);
        let st = OverlayState::new(cfg, desktop.clone(), Some(sel.clone()), None);

        let copy_idx = st
            .toolbar_layout
            .buttons
            .iter()
            .position(|b| b.module_id == Some(ToolbarModuleId::Copy))
            .expect("Copy button must be visible in primary toolbar");
        let close_idx = st
            .toolbar_layout
            .buttons
            .iter()
            .position(|b| b.module_id == Some(ToolbarModuleId::Close))
            .expect("Close button must be visible in primary toolbar");
        assert_eq!(
            close_idx,
            copy_idx + 1,
            "Red Close button must sit immediately next to Copy in {preset:?}"
        );
        let copy_btn = &st.toolbar_layout.buttons[copy_idx];
        let close_btn = &st.toolbar_layout.buttons[close_idx];
        assert_eq!(close_btn.icon_kind, Some(ToolbarIconKind::Close));
        assert_eq!(close_btn.command, ToolbarCommand::ExecuteAction(ShotAction::Close));
        assert_eq!(close_btn.tooltip, "取消截图 (Esc)");
        assert!(close_btn.is_danger_hover, "Close button must carry red danger pill styling");
        assert!(close_btn.enabled);
        assert!(
            close_btn.bounds.left() >= copy_btn.bounds.right(),
            "Close button must not overlap Copy CTA"
        );
    }

    // 2. Legacy v0.3.0 config (no `Close` in saved `modules`) automatically shows red `×` next to `Copy`
    let legacy_entries: Vec<ToolbarModuleEntry> = ToolbarModuleId::ALL
        .iter()
        .copied()
        .filter(|&id| id != ToolbarModuleId::Close)
        .map(|id| ToolbarModuleEntry {
            id,
            visibility: if matches!(
                id,
                ToolbarModuleId::RectEllipse
                    | ToolbarModuleId::Arrow
                    | ToolbarModuleId::Pin
                    | ToolbarModuleId::Save
                    | ToolbarModuleId::Copy
            ) {
                ToolbarModuleVisibility::Visible
            } else {
                ToolbarModuleVisibility::InMoreMenu
            },
        })
        .collect();
    let mut legacy_cfg = AppConfig::default();
    legacy_cfg.screenshot.toolbar_modules = ToolbarModulesConfig {
        icon_size_px: 22,
        preset: ToolbarPreset::Custom,
        modules: legacy_entries,
    };
    let legacy_st = OverlayState::new(legacy_cfg, desktop.clone(), Some(sel.clone()), None);
    let legacy_copy = legacy_st
        .toolbar_layout
        .buttons
        .iter()
        .position(|b| b.module_id == Some(ToolbarModuleId::Copy))
        .unwrap();
    let legacy_close = legacy_st
        .toolbar_layout
        .buttons
        .iter()
        .position(|b| b.module_id == Some(ToolbarModuleId::Close))
        .expect("Legacy config migration must insert Close visible on primary bar");
    assert_eq!(legacy_close, legacy_copy + 1);

    // 3. Clicking Red `×` IMMEDIATELY cancels & exits in 1 single click even with active selection,
    //    committed annotations, `confirm_key_close = true`, active style sub-toolbar, and open `···` popover!
    let mut cfg = AppConfig::default();
    cfg.screenshot.confirm_key_close = true;
    let mut st = OverlayState::new(cfg.clone(), desktop, Some(sel), None);
    // Activate Geometry tool (opens Style Sub-Toolbar) + commit a rectangle annotation
    st.execute_toolbar_command(ToolbarCommand::SelectTool(AnnotationToolKind::Geometry));
    assert!(st.toolbar_layout.style_popover.is_some());
    st.scene.push(AnnotationKind::Geometry(GeometryAnnotation {
        shape: GeometryShape::Rectangle { corner_radius: 4.0 },
        bounds: RectF::new(20.0, 20.0, 180.0, 90.0),
        color: RgbaColor::rgb(255, 59, 48),
        stroke_width: 3.0,
        dash: LineDashStyle::Solid,
        filled: false,
        opacity: 1.0,
        rotation_deg: 0.0,
    }));
    // Also open `···` overflow popover simultaneously
    st.execute_toolbar_command(ToolbarCommand::ToggleSecondaryDrawer);
    assert!(st.show_secondary_drawer);
    assert!(!st.is_done());

    let close_pt = st
        .toolbar_layout
        .buttons
        .iter()
        .find(|b| b.module_id == Some(ToolbarModuleId::Close))
        .expect("Red Close button must be present")
        .bounds
        .center();
    assert!(st.handle_mouse_down(close_pt, KeyMods::default()));
    assert!(st.cancelled, "Clicking Red Close button must immediately cancel capture");
    assert!(st.is_done(), "Clicking Red Close button must immediately terminate overlay");
    assert!(
        st.outcome.is_none(),
        "1-click Close must yield None (no export/copy side effects)"
    );
    assert!(
        !st.pending_close_confirm,
        "1-click Close button must bypass confirm_key_close prompt"
    );

    // 4. Verify `render_toolbar_preview_png` renders cleanly with Red `×` button in both Dark & Light themes
    for (tag, mode) in [
        ("dark", core_types::config::ThemeMode::Dark),
        ("light", core_types::config::ThemeMode::Light),
    ] {
        let mut pcfg = AppConfig::default();
        pcfg.appearance.theme_mode = mode;
        let out_p = std::env::temp_dir().join(format!("swiftpin_toolbar_close_{tag}_test.png"));
        let _ = std::fs::remove_file(&out_p);
        render_toolbar_preview_png(&pcfg, true, &out_p)
            .expect("render_toolbar_preview_png must succeed");
        let bytes = std::fs::read(&out_p).expect("toolbar preview PNG must exist");
        assert!(bytes.len() > 15_000);
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let _ = std::fs::remove_file(&out_p);
    }
}
