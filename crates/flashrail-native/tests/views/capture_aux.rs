//! Pure-model tests for auxiliary capture windows (multi-pin hover pill,
//! keyboard/mouse actions, DPI physical-size retention, and unpin editable
//! handoff into the editor).

use std::time::{Duration, Instant};

use flashrail_core::commands::system::Region;
use flashrail_core::convert::{GifOpts, PictureKind, VideoPlan};
use flashrail_core::display_map::MonitorRect;
use flashrail_core::markup::{Annotation, Point2, Rgba, Stroke};
use flashrail_core::preferences::Screenshot;
use flashrail_core::record::{
    indicator_placement, DesktopBounds, PauseReason, RecordConfig, RecordFormat, Sound,
};
use flashrail_native::ui::capture::click_rings::{
    fade_alpha, ring_pixels, ClickRingPool, RingUpdate, FADE, POOL,
};
use flashrail_native::ui::capture::convert_image::{
    self as conv_img, Control as ImgCtl, ConvertImageAction, ConvertImageModel, ImgFormat,
    ImgResize, Status as ConvertStatus,
};
use flashrail_native::ui::capture::convert_video::{
    self as conv_vid, Control as VidCtl, ConvertVideoAction, ConvertVideoModel, GifFps, VidFormat,
    VidResize,
};
use flashrail_native::ui::capture::dialog_shell::{
    strip_buttons, DialogEvent, StripButton, DIALOG_H,
};
use flashrail_native::ui::capture::editor::{chosen_for, tall_for};
use flashrail_native::ui::capture::markup::EditorView;
use flashrail_native::ui::capture::pin::{
    PinAction, PinBtn, PinCursor, PinEditable, PinEvent, PinKey, PinMods, PinMouseButton,
    PinPayload, PinView,
};
use flashrail_native::ui::capture::rec_indicator::{
    pause_reason_line, size_at as indicator_size_at, sound_line, IndicatorCursor,
    RecordingIndicator, BUTTON,
};
use flashrail_native::ui::capture::scroll_hud::{
    count as scroll_count, shape as scroll_shape, ScrollHudModel,
};
use image::{ImageBuffer, Rgba as ImageRgba};

fn solid(w: u32, h: u32, rgba: [u8; 4]) -> ImageBuffer<ImageRgba<u8>, Vec<u8>> {
    ImageBuffer::from_pixel(w, h, ImageRgba(rgba))
}

#[test]
fn multi_pin_hover_pill_scales_and_hit_tests_cleanly() {
    let mut pin_a = PinView::new(
        PinPayload {
            rendered: solid(360, 240, [24, 28, 36, 255]),
            source: None,
        },
        1.0,
    );
    let pin_b = PinView::new(
        PinPayload {
            rendered: solid(360, 240, [48, 36, 28, 255]),
            source: None,
        },
        2.0,
    );

    let (pill_100, btns_100) = pin_a.pill_layout().expect("100% pill fits");
    let (pill_200, btns_200) = pin_b.pill_layout().expect("200% pill fits");
    assert!(
        pill_200.2 > pill_100.2 && pill_200.3 > pill_100.3,
        "200% hover pill scales larger in device pixels than 100%"
    );
    assert_eq!(
        btns_100.map(|(b, _)| b),
        [PinBtn::Edit, PinBtn::Copy, PinBtn::Close]
    );
    assert_eq!(
        btns_200.map(|(b, _)| b),
        [PinBtn::Edit, PinBtn::Copy, PinBtn::Close]
    );

    let t0 = Instant::now();
    for (btn, rect) in btns_100 {
        let pt = (rect.0 + rect.2 / 2, rect.1 + rect.3 / 2);
        let moved = pin_a.handle_event(PinEvent::CursorMoved(pt.0, pt.1));
        assert_eq!(moved.cursor, PinCursor::Pointer);
        assert_eq!(pin_a.hot(), Some(btn));
        let pressed = pin_a.handle_event(PinEvent::MousePressed {
            button: PinMouseButton::Left,
            at: pt,
            now: t0,
        });
        let want = match btn {
            PinBtn::Edit => PinAction::Edit,
            PinBtn::Copy => PinAction::Copy,
            PinBtn::Close => PinAction::Close,
        };
        assert_eq!(pressed.action, want);
        assert!(!pressed.begin_drag);
    }

    let left = pin_a.handle_event(PinEvent::CursorLeft);
    assert!(left.repaint);
    assert_eq!(left.cursor, PinCursor::Move);
    assert!(!pin_a.hovered());
    assert_eq!(pin_a.hot(), None);
}

#[test]
fn pin_actions_cover_keys_mouse_and_double_click_edges() {
    let mut pin = PinView::new(
        PinPayload {
            rendered: solid(300, 200, [20, 22, 26, 255]),
            source: None,
        },
        1.0,
    );
    let t0 = Instant::now();

    // Ctrl+E and Alt+E must not accidentally trigger Edit.
    assert_eq!(
        pin.handle_event(PinEvent::KeyPressed {
            key: PinKey::Char('e'),
            mods: PinMods {
                control: true,
                ..PinMods::default()
            },
        })
        .action,
        PinAction::Stay
    );
    assert_eq!(
        pin.handle_event(PinEvent::KeyPressed {
            key: PinKey::Char('e'),
            mods: PinMods {
                alt: true,
                ..PinMods::default()
            },
        })
        .action,
        PinAction::Stay
    );

    // Plain E / Enter = Edit, Ctrl+C = Copy, Esc / Right / Middle = Close.
    assert_eq!(
        pin.handle_event(PinEvent::KeyPressed {
            key: PinKey::Char('E'),
            mods: PinMods::default(),
        })
        .action,
        PinAction::Edit
    );
    assert_eq!(
        pin.handle_event(PinEvent::KeyPressed {
            key: PinKey::Enter,
            mods: PinMods::default(),
        })
        .action,
        PinAction::Edit
    );
    assert_eq!(
        pin.handle_event(PinEvent::KeyPressed {
            key: PinKey::Char('c'),
            mods: PinMods {
                control: true,
                ..PinMods::default()
            },
        })
        .action,
        PinAction::Copy
    );
    assert_eq!(
        pin.handle_event(PinEvent::KeyPressed {
            key: PinKey::Escape,
            mods: PinMods::default(),
        })
        .action,
        PinAction::Close
    );
    assert_eq!(
        pin.handle_event(PinEvent::MousePressed {
            button: PinMouseButton::Right,
            at: (20, 20),
            now: t0,
        })
        .action,
        PinAction::Close
    );
    assert_eq!(
        pin.handle_event(PinEvent::MousePressed {
            button: PinMouseButton::Middle,
            at: (20, 20),
            now: t0,
        })
        .action,
        PinAction::Close
    );

    // A slow second click (> 350 ms) or drifted click (> 8 px) starts a drag instead of Edit.
    let p1 = pin.handle_event(PinEvent::MousePressed {
        button: PinMouseButton::Left,
        at: (40, 40),
        now: t0,
    });
    assert_eq!(p1.action, PinAction::Stay);
    assert!(p1.begin_drag);

    let slow = pin.handle_event(PinEvent::MousePressed {
        button: PinMouseButton::Left,
        at: (40, 40),
        now: t0 + Duration::from_millis(400),
    });
    assert_eq!(slow.action, PinAction::Stay);
    assert!(slow.begin_drag);

    let drifted = pin.handle_event(PinEvent::MousePressed {
        button: PinMouseButton::Left,
        at: (55, 40),
        now: t0 + Duration::from_millis(500),
    });
    assert_eq!(drifted.action, PinAction::Stay);
    assert!(drifted.begin_drag);

    let fast_close = pin.handle_event(PinEvent::MousePressed {
        button: PinMouseButton::Left,
        at: (58, 44),
        now: t0 + Duration::from_millis(650),
    });
    assert_eq!(fast_close.action, PinAction::Edit);
    assert!(!fast_close.begin_drag);
}

#[test]
fn pin_dpi_change_locks_physical_bitmap_size_and_rescales_pill() {
    let mut pin = PinView::new(
        PinPayload {
            rendered: solid(420, 260, [30, 40, 50, 255]),
            source: None,
        },
        1.5,
    );
    let pill_150 = pin.pill_layout().expect("150% pill").0;

    let step = pin.handle_event(PinEvent::ScaleChanged(1.0));
    assert!(step.repaint);
    assert_eq!(pin.size(), (420, 260));
    assert!((pin.scale() - 1.0).abs() < 1e-4);
    let pill_100 = pin.pill_layout().expect("100% pill").0;
    assert!(pill_100.2 < pill_150.2);

    let step_200 = pin.handle_event(PinEvent::ScaleChanged(2.0));
    assert!(step_200.repaint);
    assert_eq!(pin.size(), (420, 260));
    let pill_200 = pin.pill_layout().expect("200% pill").0;
    assert!(pill_200.2 > pill_150.2);
}

#[test]
fn unpin_preserves_distinct_editable_ink_and_fits_region_or_tall_editor() {
    let mut arrow = Annotation::arrow(
        Stroke {
            color: Rgba::RED,
            thickness: 4.0,
        },
        Point2::new(20.0, 20.0),
    );
    arrow.extend(Point2::new(100.0, 80.0));
    let label = Annotation::text(Rgba::WHITE, Point2::new(30.0, 40.0), "kept");

    let mut pin_one = PinView::new(
        PinPayload {
            rendered: solid(300, 200, [10, 20, 30, 255]),
            source: Some(Box::new(PinEditable {
                base: solid(300, 200, [10, 20, 30, 255]),
                ink: vec![arrow],
            })),
        },
        1.0,
    );
    let pin_two = PinView::new(
        PinPayload {
            rendered: solid(300, 200, [40, 50, 60, 255]),
            source: Some(Box::new(PinEditable {
                base: solid(300, 200, [40, 50, 60, 255]),
                ink: vec![label.clone(), label],
            })),
        },
        1.0,
    );

    let (base_one, ink_one) = pin_one.take_editable();
    let (base_two, ink_two) = pin_two.into_editable();
    assert_eq!(ink_one.len(), 1);
    assert_eq!(ink_two.len(), 2);

    let monitors = [MonitorRect::new(0, 0, 1920, 1080)];
    let chosen = chosen_for(base_one.clone(), (240, 180, 300, 200), &monitors, 1.0)
        .expect("pinned capture fits detached region editor");
    assert_eq!(chosen.picture.dimensions(), (300, 200));

    let mut editor = EditorView::over(base_two, Screenshot::default()).expect("editor opens");
    editor.overlay_mut().restore_ink(ink_two);
    editor.run(Vec::new());
    assert!(
        editor.frame_png().is_some(),
        "restored ink renders cleanly in the reopened editor"
    );

    // Tall pin falls back to the scrolling tall editor when taller than the monitor.
    let tall_pic = solid(320, 2400, [18, 22, 28, 255]);
    assert!(chosen_for(tall_pic.clone(), (120, 40, 320, 2400), &monitors, 1.0).is_none());
    let tall = tall_for(tall_pic, 120, (0, 0, 1920, 1040), 1.0)
        .expect("tall pin opens in scrolling editor");
    assert_eq!(tall.picture.dimensions(), (320, 2400));
}

#[test]
fn scroll_hud_tracks_height_lost_hint_and_keeps_capture_area_uncovered() {
    let t0 = Instant::now();
    let work = (0, 0, 1920, 1040);
    let area = (300, 200, 600, 400);
    let mut hud = ScrollHudModel::new(area, work, 1.5, t0);
    assert_eq!(scroll_count(4_210), "4,210 px");
    let (wx, wy, ww, wh) = hud.window_rect();
    let (w, h) = (ww as usize, wh as usize);
    let mut buf = vec![0u32; w * h];

    let initial = hud.render_into(&mut buf, w, h, t0, false);
    assert!(initial.re_cut.is_none());
    let after_first = buf.clone();

    assert!(hud.set_height(4_210));
    let grown = hud.render_into(&mut buf, w, h, t0, true);
    assert!(grown.re_cut.is_none());
    assert_ne!(after_first, buf, "height update repaints top tag count");

    assert!(hud.set_lost(true));
    let lost = hud.render_into(&mut buf, w, h, t0, true);
    assert!(
        lost.re_cut.is_some(),
        "switching to lost hint re-cuts lower tag shape"
    );

    for (x0, y0, x1, y1) in scroll_shape(hud.place(), true) {
        let (dx0, dy0, dx1, dy1) = (wx + x0, wy + y0, wx + x1, wy + y1);
        let hits_area = dx0 < area.0 + area.2
            && dx1 > area.0
            && dy0 < area.1 + area.3
            && dy1 > area.1;
        assert!(!hits_area, "HUD cutout must never cover captured page area");
    }
}

#[test]
fn click_rings_pool_generates_premultiplied_rings_recycles_oldest_and_fades() {
    let (side_150, px_150) = ring_pixels(1.5);
    assert_eq!(side_150, 90);
    assert!(px_150.iter().all(|&p| {
        let a = p >> 24;
        ((p >> 16) & 0xFF) <= a && ((p >> 8) & 0xFF) <= a && (p & 0xFF) <= a
    }));
    assert_eq!(fade_alpha(Duration::ZERO), Some(255));
    assert_eq!(fade_alpha(FADE), None);

    let mut pool = ClickRingPool::default();
    assert_eq!(pool.len(), POOL);
    let t0 = Instant::now();
    for i in 0..4 {
        let trig = pool
            .trigger(200 + i * 20, 300, 1.0, t0 + Duration::from_millis(i as u64 * 10))
            .expect("slot assigned");
        if i == 3 {
            assert_eq!(trig.slot, 0, "fourth click recycles the oldest ring");
        }
    }
    assert_eq!(pool.active_count(), POOL);
    let hidden = pool.tick(t0 + FADE + Duration::from_millis(50));
    assert_eq!(
        hidden,
        vec![
            RingUpdate::Hide { slot: 0 },
            RingUpdate::Hide { slot: 1 },
            RingUpdate::Hide { slot: 2 },
        ]
    );
    assert_eq!(pool.active_count(), 0);
}

#[test]
fn recording_indicator_model_handles_states_dpi_drag_stop_and_placement() {
    let mut cfg = RecordConfig::default();
    cfg.sound = Sound::Both;
    assert_eq!(sound_line(&cfg), "Mic and PC sound");
    cfg.format = RecordFormat::Gif;
    assert_eq!(sound_line(&cfg), "GIF, no sound");

    let t0 = Instant::now();
    let mut ind = RecordingIndicator::new(1.0, "Mic and PC sound".to_owned(), true, t0);
    assert_eq!(ind.device_size(), (268, 56));
    assert_eq!(ind.rescale(1.5), indicator_size_at(1.5));
    assert_eq!(ind.rescale(1.0), (268, 56));

    // Drag outside Stop/Cancel, hover & click inside Stop/Cancel.
    let drag = ind.left_pressed((40, 20));
    assert!(drag.begin_drag && !drag.stop_requested);
    let over = ind.pointer_moved((BUTTON.x + 8, BUTTON.y + 8));
    assert_eq!(over.cursor, IndicatorCursor::Pointer);
    assert!(over.repaint);

    // Transition Starting -> Recording -> Paused -> Resumed.
    assert!(ind.started(t0 + Duration::from_secs(2)));
    assert_eq!(
        ind.elapsed(t0 + Duration::from_secs(12)),
        Duration::from_secs(10)
    );
    let why = pause_reason_line(PauseReason::Sleep);
    assert_eq!(why, "The computer went to sleep");
    assert!(ind.set_paused(Some(&why), t0 + Duration::from_secs(12)));
    assert_eq!(
        ind.elapsed(t0 + Duration::from_secs(60)),
        Duration::from_secs(10),
        "clock stops while paused"
    );
    assert!(ind.set_paused(None, t0 + Duration::from_secs(60)));
    assert_eq!(
        ind.elapsed(t0 + Duration::from_secs(65)),
        Duration::from_secs(15),
        "clock resumes cleanly from paused duration"
    );

    let stop = ind.left_pressed((BUTTON.x + 8, BUTTON.y + 8));
    assert!(stop.stop_requested);

    // Indicator placement keeps clear of a recorded region.
    let desktop = DesktopBounds::new(0, 0, 1920, 1080);
    let region = Region {
        left: 200,
        top: 120,
        width: 800,
        height: 600,
    };
    let spot = indicator_placement(desktop, Some(region), indicator_size_at(1.0), 24);
    assert!(spot.clear_of_region);
    assert_eq!((spot.x, spot.y), (1000 - 268, 720 + 24));
}

#[test]
fn convert_image_dialog_handles_formats_slider_dimming_render_and_actions() {
    let t0 = Instant::now();
    let mut model = ConvertImageModel::new(1.0, None, true);
    let initial_size = model.device_size();
    assert_eq!(initial_size, (conv_img::CARD_W, conv_img::CARD_H + DIALOG_H as u32));

    // Clicking Convert with no source reports an inline error without launching a job.
    let btn = conv_img::convert_button(conv_img::CARD);
    let no_src = model.handle_event(
        DialogEvent::LeftDown(btn.0 + 10, btn.1 + DIALOG_H + 10),
        t0,
    );
    assert!(no_src.action.is_none());
    assert_eq!(
        model.status(),
        &ConvertStatus::Failed("Choose an image to convert first.".to_owned())
    );

    // Clicking Source asks for the image file picker.
    let src_rect = model.form().rect_of(ImgCtl::Source).unwrap();
    let pick = model.handle_event(
        DialogEvent::LeftDown(src_rect.0 + 20, src_rect.1 + DIALOG_H + 20),
        t0,
    );
    assert_eq!(
        pick.action,
        Some(ConvertImageAction::PickFile {
            title: "Choose an image",
            extensions: conv_img::IMAGE_EXTENSIONS,
        })
    );
    assert!(model.set_picked(Some(Ok(std::path::PathBuf::from(r"C:\shots\hero.png")))));

    // Quality row is dimmed on PNG and WEBP (lossless) and rejects drags.
    let q_rect = model.form().rect_of(ImgCtl::Quality).unwrap();
    assert_eq!(
        conv_img::quality_helper(ImgFormat::Png),
        "PNG, WEBP, and BMP keep every pixel"
    );
    let ignored = model.handle_event(
        DialogEvent::LeftDown(q_rect.0 + 4, q_rect.1 + DIALOG_H + 20),
        t0,
    );
    assert!(!ignored.repaint);
    assert_eq!(model.quality(), 90);

    let webp_r = model.form().rect_of(ImgCtl::Format(ImgFormat::Webp)).unwrap();
    let _ = model.handle_event(
        DialogEvent::LeftDown(webp_r.0 + 4, webp_r.1 + DIALOG_H + 4),
        t0,
    );
    assert_eq!(model.format(), ImgFormat::Webp);
    assert_eq!(model.device_size(), initial_size);
    assert_eq!(
        conv_img::quality_helper(ImgFormat::Webp),
        "PNG, WEBP, and BMP keep every pixel"
    );

    // Switch to JPG and 50% (/2); height stays fixed, Quality becomes active, and Convert emits job.
    let jpg_r = model.form().rect_of(ImgCtl::Format(ImgFormat::Jpg)).unwrap();
    let _ = model.handle_event(
        DialogEvent::LeftDown(jpg_r.0 + 4, jpg_r.1 + DIALOG_H + 4),
        t0,
    );
    assert_eq!(model.format(), ImgFormat::Jpg);
    assert_eq!(model.device_size(), initial_size);
    assert_eq!(
        conv_img::quality_helper(ImgFormat::Jpg),
        "Smaller file at lower values"
    );

    let p50_r = model.form().rect_of(ImgCtl::Resize(ImgResize::P50)).unwrap();
    let _ = model.handle_event(
        DialogEvent::LeftDown(p50_r.0 + 4, p50_r.1 + DIALOG_H + 4),
        t0,
    );
    assert_eq!(model.resize_choice(), ImgResize::P50);

    let _ = model.handle_event(
        DialogEvent::LeftDown(q_rect.0 + q_rect.2 / 2, q_rect.1 + DIALOG_H + 20),
        t0,
    );
    let _ = model.handle_event(DialogEvent::LeftUp, t0);
    assert!((48..=52).contains(&model.quality()));

    let start = model.handle_event(
        DialogEvent::LeftDown(btn.0 + 10, btn.1 + DIALOG_H + 10),
        t0,
    );
    assert_eq!(
        start.action,
        Some(ConvertImageAction::StartConvert {
            src: std::path::PathBuf::from(r"C:\shots\hero.png"),
            dst: std::path::PathBuf::from(r"C:\shots\hero.flashrail.jpg"),
            kind: PictureKind::Jpg,
            quality: model.quality(),
            divisor: Some(2),
        })
    );

    // Render frame on glass through Working and Saved states; form locks while working and footer cancels.
    model.set_working(t0);
    assert!(model.converting());
    let locked = model.handle_event(
        DialogEvent::LeftDown(webp_r.0 + 4, webp_r.1 + DIALOG_H + 4),
        t0,
    );
    assert_eq!(model.format(), ImgFormat::Jpg);
    assert!(locked.action.is_none());
    let cancel = model.handle_event(
        DialogEvent::LeftDown(btn.0 + 10, btn.1 + DIALOG_H + 10),
        t0,
    );
    assert_eq!(cancel.action, Some(ConvertImageAction::CancelConvert));
    let (w, h) = model.device_size();
    let mut buf = vec![0u32; (w * h) as usize];
    model.render_into(&mut buf, w, h);
    assert!(buf.iter().any(|&p| p != 0));
    model.set_result(Ok(std::path::PathBuf::from(r"C:\shots\hero.flashrail.jpg")));
    assert!(!model.converting());
    let esc = model.handle_event(DialogEvent::Escape, t0);
    assert!(esc.close);
}

#[test]
fn convert_video_dialog_handles_all_formats_dimmed_reasons_plans_and_render() {
    let t0 = Instant::now();
    let mut model = ConvertVideoModel::new(1.0, None, true);
    let initial_size = model.device_size();
    assert_eq!(initial_size, (conv_vid::CARD_W, conv_vid::CARD_H + DIALOG_H as u32));

    // Verify all 5 formats preserve fixed height and exact Snapflare dimmed-row reasons.
    for fmt in conv_vid::FORMATS {
        let r = model.form().rect_of(VidCtl::Format(fmt)).unwrap();
        let _ = model.handle_event(
            DialogEvent::LeftDown(r.0 + 4, r.1 + DIALOG_H + 4),
            t0,
        );
        assert_eq!(model.format(), fmt);
        assert_eq!(model.card_height(), conv_vid::CARD_H);
        assert_eq!(model.device_size(), initial_size);
    }
    assert_eq!(
        conv_vid::quality_helper(VidFormat::Mkv),
        "MKV copies the video as it is"
    );
    assert_eq!(
        conv_vid::resize_helper(VidFormat::Mkv),
        "MKV copies the video as it is"
    );
    assert_eq!(conv_vid::fps_helper(VidFormat::Mp4), "GIF only");
    assert_eq!(
        conv_vid::quality_helper(VidFormat::Gif),
        "GIF sets its size by frame rate"
    );

    // Select GIF + 720p + 12 fps, set source, and verify StartConvert plan.
    assert!(model.set_picked(Some(Ok(std::path::PathBuf::from(r"D:\clips\demo.mp4")))));
    let gif_r = model.form().rect_of(VidCtl::Format(VidFormat::Gif)).unwrap();
    let _ = model.handle_event(
        DialogEvent::LeftDown(gif_r.0 + 4, gif_r.1 + DIALOG_H + 4),
        t0,
    );
    let p720_r = model.form().rect_of(VidCtl::Resize(VidResize::P720)).unwrap();
    let _ = model.handle_event(
        DialogEvent::LeftDown(p720_r.0 + 4, p720_r.1 + DIALOG_H + 4),
        t0,
    );
    let fps12_r = model.form().rect_of(VidCtl::Fps(GifFps::Twelve)).unwrap();
    let _ = model.handle_event(
        DialogEvent::LeftDown(fps12_r.0 + 4, fps12_r.1 + DIALOG_H + 4),
        t0,
    );
    let btn = conv_img::convert_button(conv_vid::CARD);
    let start = model.handle_event(
        DialogEvent::LeftDown(btn.0 + 10, btn.1 + DIALOG_H + 10),
        t0,
    );
    assert_eq!(
        start.action,
        Some(ConvertVideoAction::StartConvert {
            src: std::path::PathBuf::from(r"D:\clips\demo.mp4"),
            dst: std::path::PathBuf::from(r"D:\clips\demo.flashrail.gif"),
            plan: VideoPlan::Gif(GifOpts {
                fps: 12,
                scale: Some("scale='min(1280,iw)':'-2'"),
            }),
        })
    );

    // Strip controls (Minimize, drag, Close) and 150% DPI rescale render cleanly.
    let [(_, min_r), (_, close_r)] = strip_buttons(conv_vid::CARD_W as i32, DIALOG_H);
    assert!(
        model
            .handle_event(DialogEvent::LeftDown(min_r.0 + 4, min_r.1 + 4), t0)
            .minimize
    );
    assert!(
        model
            .handle_event(DialogEvent::LeftDown(120, 12), t0)
            .begin_drag
    );
    let rescaled = model.handle_event(
        DialogEvent::DpiChanged {
            scale: 1.5,
            work: None,
        },
        t0,
    );
    let (w, h) = rescaled.resize.expect("DPI change produces new size");
    let mut buf = vec![0u32; (w * h) as usize];
    model.render_into(&mut buf, w, h);
    assert!(buf.iter().any(|&p| p != 0));
    let _ = StripButton::Close;
    assert!(
        model
            .handle_event(
                DialogEvent::LeftDown(
                    ((close_r.0 + 4) as f32 * 1.5) as i32,
                    ((close_r.1 + 4) as f32 * 1.5) as i32,
                ),
                t0,
            )
            .close
    );
}
