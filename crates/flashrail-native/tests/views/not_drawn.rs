//! A view Enter reaches that the launcher does not draw natively yet: named in place of the list,
//! in the empty list's style, with nothing on the status line, until the next key, press, query,
//! summon or hide.

use gpui::{point, px, Modifiers, TestAppContext};
use flashrail_core::launcher::enter::{not_drawn, Follow, Opened, NOT_DRAWN_HINT};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};

use crate::{open_over, row, Launcher};

/// The view's name drawn in place of the list, if it is.
fn named(launcher: &mut Launcher) -> Option<String> {
    let said = launcher
        .view
        .read_with(launcher.cx, |view, _| view.not_drawn().map(str::to_string));
    let drawn = launcher.cx.debug_bounds("not-drawn").is_some();
    assert_eq!(
        said.is_some(),
        drawn,
        "the view's name is held ({said:?}) but drawn: {drawn}"
    );
    if drawn {
        assert!(
            launcher.cx.debug_bounds("empty").is_none(),
            "the empty list's words are drawn under the view's name"
        );
    }
    said
}

fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

#[gpui::test]
fn a_view_enter_cannot_open_is_named_in_place_of_the_list_until_the_next_key(
    cx: &mut TestAppContext,
) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("builtin", "Clipboard History", "", "Command"),
        row("app", "Firefox", "", "Application"),
    ]);
    let refused = not_drawn("The clipboard history");
    assert_eq!(
        refused,
        "The clipboard history is not in the native launcher yet"
    );
    assert_eq!(
        NOT_DRAWN_HINT,
        "It comes to this launcher in a later update."
    );
    brain.set_opened(Ok(Opened {
        message: refused.clone(),
        follow: Follow::NotDrawn,
    }));
    let mut launcher = open_over(cx, brain.clone());
    let ids = launcher.ids();
    assert_eq!(named(&mut launcher), None);

    launcher.pressed("enter");
    assert_eq!(named(&mut launcher), Some(refused.clone()));
    assert_eq!(
        status(&mut launcher),
        "",
        "the status line says it over the view's name"
    );
    assert_eq!(launcher.ids(), ids, "the rows under it are kept");
    assert_eq!(launcher.selected(), 0);
    let opens = brain
        .calls()
        .iter()
        .filter(|call| matches!(call, BrainCall::Open(..)))
        .count();
    assert_eq!(opens, 1);

    // Any key gives the list back, and is then routed as it would have been.
    launcher.pressed("down");
    assert_eq!(
        named(&mut launcher),
        None,
        "a key leaves the view's name up"
    );
    assert_eq!(
        launcher.selected(),
        1,
        "the key that cleared it did not move the selection"
    );

    // A new query.
    launcher.pressed("enter");
    assert_eq!(named(&mut launcher), Some(refused.clone()));
    launcher.typed("f");
    assert_eq!(
        named(&mut launcher),
        None,
        "a new query leaves the view's name up"
    );
    assert_eq!(launcher.query(), "f");

    // A press anywhere.
    launcher.pressed("enter");
    assert_eq!(named(&mut launcher), Some(refused.clone()));
    launcher
        .cx
        .simulate_click(point(px(40.), px(20.)), Modifiers::default());
    assert_eq!(
        named(&mut launcher),
        None,
        "a press leaves the view's name up"
    );

    // A hide, and a summon.
    let view = launcher.view.clone();
    launcher.pressed("enter");
    assert_eq!(named(&mut launcher), Some(refused.clone()));
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    assert_eq!(
        named(&mut launcher),
        None,
        "a hide leaves the view's name up"
    );
    launcher.pressed("enter");
    assert_eq!(named(&mut launcher), Some(refused.clone()));
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.run_until_parked();
    assert_eq!(
        named(&mut launcher),
        None,
        "a summon leaves the view's name up"
    );
}
