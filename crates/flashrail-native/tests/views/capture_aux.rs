//! Pure-model tests for auxiliary capture windows (multi-pin hover pill,
//! keyboard/mouse actions, DPI physical-size retention, and unpin editable
//! handoff into the editor).

use std::time::{Duration, Instant};

use flashrail_core::display_map::MonitorRect;
use flashrail_core::markup::{Annotation, Point2, Rgba, Stroke};
use flashrail_core::preferences::Screenshot;
use flashrail_native::ui::capture::editor::{chosen_for, tall_for};
use flashrail_native::ui::capture::markup::EditorView;
use flashrail_native::ui::capture::pin::{
    PinAction, PinBtn, PinCursor, PinEditable, PinEvent, PinKey, PinMods, PinMouseButton,
    PinPayload, PinView,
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
