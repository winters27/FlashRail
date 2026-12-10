//! Headless GPUI view tests for Wave 3 native Capture Overlay, 13-tool Markup
//! Studio, Frameless Pin Window, and Recording Countdown / REC HUD.

use flashrail_core::display_map::DesktopGeometry;
use flashrail_core::markup::{Annotation, OutputFrame, Point2, Rgba, StepLook, StepShape, Tool};
use flashrail_core::preferences::{Appearance, Screenshot};
use flashrail_core::presenter::Look;
use flashrail_core::record::{EncoderKind, RecordConfig, RecordFormat, RecordPhase, RecordSnapshot};
use flashrail_native::ui::capture::markup::MarkupView;
use flashrail_native::ui::capture::backdrop;
use flashrail_native::ui::capture::editor::event::EdEvent;
use flashrail_native::ui::capture::editor::host::HostFacts;
use flashrail_native::ui::capture::editor::Overlay;
use flashrail_native::ui::capture::outcome::{color_pick_answered, ColorAnswer};
use flashrail_native::ui::capture::overlay::{OverlayView, Wake};
use flashrail_native::ui::capture::pin::PinView;
use flashrail_native::ui::capture::raster::{render_scene_png, synthetic_desktop_scene};
use flashrail_native::ui::capture::record_hud::RecordHudView;
use flashrail_native::ui::theme;
use gpui::{TestAppContext, VisualTestContext};

#[gpui::test]
fn capture_overlay_renders_dark_and_light_modes(cx: &mut TestAppContext) {
    backdrop::look::apply(backdrop::look::Look::EDITOR);
    let mut seat = crate::capture_overlay::open_picker(
        cx,
        (640, 400),
        1.0,
        crate::capture_overlay::plain(),
    );
    let before = seat.frame_hash();

    seat.drag((40.0, 40.0), (260.0, 180.0));
    seat.released(260.0, 180.0);
    assert_ne!(before, seat.frame_hash(), "a released drag redraws the screen");
    let tiles = seat.tiles();
    assert!(seat.painted(&tiles), "the first look's tiles are painted");

    backdrop::look::apply(backdrop::look::Look {
        scheme: backdrop::look::Scheme::Mono,
        background: backdrop::look::Background::Black,
    });
    seat.send(EdEvent::Redraw);
    let tiles = seat.tiles();
    assert!(seat.painted(&tiles), "the second look's tiles are painted");
    backdrop::look::apply(backdrop::look::Look::EDITOR);

    let (view, cx) = cx.add_window_view(|_, cx| {
        let shot = image::ImageBuffer::from_pixel(640, 400, image::Rgba([255, 59, 48, 255]));
        let overlay = Overlay::new_for_color_pick(
            HostFacts::headless((0, 0), (640, 400)),
            None,
            DesktopGeometry::bitmap(640, 400),
            shot,
            Screenshot::default(),
        );
        OverlayView::new(overlay, Wake::new(), cx)
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.focus(window, cx)));
    cx.simulate_mouse_move(
        gpui::point(gpui::px(120.0), gpui::px(100.0)),
        None,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_down(
        gpui::point(gpui::px(120.0), gpui::px(100.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(gpui::px(120.0), gpui::px(100.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();

    let answers: Vec<_> = view
        .update(cx, |v, _| v.take_outcomes())
        .iter()
        .filter_map(color_pick_answered)
        .collect();
    assert!(
        matches!(answers.as_slice(), [ColorAnswer::Picked(_)]),
        "a click in the colour pick answers with the colour under it"
    );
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
