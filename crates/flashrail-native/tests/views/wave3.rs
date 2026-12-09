//! Headless GPUI view tests for Wave 3 native Capture Overlay, 13-tool Markup
//! Studio, Frameless Pin Window, and Recording Countdown / REC HUD.

use flashrail_core::commands::system::Purpose;
use flashrail_core::markup::{Annotation, OutputFrame, Point2, Rgba, StepLook, StepShape, Tool};
use flashrail_core::preferences::{AfterCapture, Appearance, Screenshot, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::record::{EncoderKind, RecordConfig, RecordFormat, RecordPhase, RecordSnapshot};
use flashrail_native::ui::capture::markup::MarkupView;
use flashrail_native::ui::capture::overlay::{CaptureMode, CaptureOverlayView, LogicalRect};
use flashrail_native::ui::capture::pin::PinView;
use flashrail_native::ui::capture::raster::{render_scene_png, synthetic_desktop_scene};
use flashrail_native::ui::capture::record_hud::RecordHudView;
use flashrail_native::ui::theme;
use gpui::{TestAppContext, VisualTestContext};

#[gpui::test]
fn capture_overlay_renders_dark_and_light_modes(cx: &mut TestAppContext) {
    let dark = Look::of(&Appearance::default());
    let mut light_app = Appearance::default();
    light_app.theme = Theme::FrostLight;
    let light = Look::of(&light_app);

    let scene = synthetic_desktop_scene(320, 200, false);
    let png = render_scene_png(&scene, &[], None, OutputFrame::None).expect("renders");

    let (view, cx) = cx.add_window_view(|_, cx| {
        CaptureOverlayView::new(
            None,
            dark,
            theme::Loaded::default(),
            Purpose::Copy,
            AfterCapture::Edit,
            (0, 0),
            (640, 400),
            (640.0, 400.0),
            Some(png),
            Vec::new(),
            true,
            None,
            cx,
        )
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.seed_preview(
                CaptureMode::Area,
                Some(LogicalRect {
                    x: 40.0,
                    y: 40.0,
                    w: 220.0,
                    h: 140.0,
                }),
                Some((260.0, 180.0)),
                Some((10, 132, 255)),
                None,
                cx,
            );
        });
        window.refresh();
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_look(light, cx);
            v.seed_preview(
                CaptureMode::Colour,
                None,
                Some((120.0, 100.0)),
                Some((255, 59, 48)),
                None,
                cx,
            );
        });
        window.refresh();
    });
    cx.run_until_parked();

    let mode = view.read_with(cx, |v, _| v.mode);
    assert_eq!(mode, CaptureMode::Colour);

    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.will_close(window, cx));
    });
}

#[gpui::test]
fn markup_studio_draws_undoes_redoes_and_switches_frames(cx: &mut TestAppContext) {
    let dark = Look::of(&Appearance::default());
    let scene = synthetic_desktop_scene(400, 260, false);
    let png = render_scene_png(&scene, &[], None, OutputFrame::None).expect("renders");

    let (view, cx) = cx.add_window_view(|_, cx| {
        MarkupView::new(
            None,
            dark,
            theme::Loaded::default(),
            &Screenshot::default(),
            png,
            None,
            None,
            cx,
        )
        .expect("builds markup view")
    });

    let step = Annotation::step_styled(
        Point2::new(80.0, 80.0),
        1,
        StepLook::recipe(StepShape::Ringed, Rgba::RED),
    );
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.seed_scene(vec![step], Tool::Step, OutputFrame::Shadow, None, cx);
        });
        window.refresh();
    });
    cx.run_until_parked();

    assert_eq!(view.read_with(cx, |v, _| v.annotations.len()), 1);
    assert_eq!(view.read_with(cx, |v, _| v.frame), OutputFrame::Shadow);

    // Frame change records undo/redo cleanly.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.set_frame(OutputFrame::Border, cx));
    });
    assert_eq!(view.read_with(cx, |v, _| v.frame), OutputFrame::Border);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.undo(cx));
    });
    assert_eq!(view.read_with(cx, |v, _| v.frame), OutputFrame::Shadow);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.redo(cx));
    });
    assert_eq!(view.read_with(cx, |v, _| v.frame), OutputFrame::Border);

    // Clear, undo, redo cleanly.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.clear_all(cx));
    });
    assert_eq!(view.read_with(cx, |v, _| v.annotations.len()), 0);
    assert_eq!(view.read_with(cx, |v, _| v.next_step), 1);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.undo(cx));
    });
    assert_eq!(view.read_with(cx, |v, _| v.annotations.len()), 1);
    assert_eq!(view.read_with(cx, |v, _| v.next_step), 2);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.redo(cx));
    });
    assert_eq!(view.read_with(cx, |v, _| v.annotations.len()), 0);

    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.will_close(window, cx));
    });
}

#[gpui::test]
fn pin_window_shows_hover_pill_and_replaces_image_cleanly(cx: &mut TestAppContext) {
    let dark = Look::of(&Appearance::default());
    let scene = synthetic_desktop_scene(280, 180, false);
    let png = render_scene_png(&scene, &[], None, OutputFrame::None).expect("renders");

    let (view, cx) = cx.add_window_view(|_, cx| {
        PinView::new(
            None,
            dark,
            theme::Loaded::default(),
            png.clone(),
            280,
            180,
            1.0,
            true,
            None,
            None,
            None,
            cx,
        )
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_show_controls(true, cx);
            v.replace_image(png, 280, 180, 1.0, true, cx);
        });
        window.refresh();
    });
    cx.run_until_parked();

    assert!(view.read_with(cx, |v, _| v.show_controls));
    assert!(view.read_with(cx, |v, _| v.has_editable));

    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.will_close(window, cx));
    });
}

#[gpui::test]
fn record_hud_renders_countdown_and_live_recording_states(cx: &mut TestAppContext) {
    let dark = Look::of(&Appearance::default());
    let (view, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, cx| {
        RecordHudView::new(None, dark, theme::Loaded::default(), false, None, None, cx)
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.seed_snapshot(
                RecordSnapshot {
                    phase: RecordPhase::Countdown { remaining: 3 },
                    config: RecordConfig {
                        format: RecordFormat::Mp4,
                        encoder: EncoderKind::H264Nvenc,
                        ..RecordConfig::default()
                    },
                    encoder_badge: "NVENC",
                    ffmpeg_found: true,
                    ..RecordSnapshot::default()
                },
                cx,
            );
        });
        window.refresh();
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.snapshot.phase.clone()),
        RecordPhase::Countdown { remaining: 3 }
    );

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.seed_snapshot(
                RecordSnapshot {
                    phase: RecordPhase::Recording,
                    elapsed_ms: 15_000,
                    bytes_written: 4_200_000,
                    encoder_badge: "NVENC",
                    ffmpeg_found: true,
                    ..RecordSnapshot::default()
                },
                cx,
            );
        });
        window.refresh();
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.snapshot.phase.clone()),
        RecordPhase::Recording
    );

    cx.update(|_, cx| {
        view.update(cx, |v, _| v.will_close());
    });
}
