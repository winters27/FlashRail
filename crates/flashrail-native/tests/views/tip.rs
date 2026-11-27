//! The Windows-key tip (E5b): drawn under the search row on a summon the brain chose it for, over
//! an empty field only, and never with a card up.

use std::sync::Arc;

use flashrail_native::ui::brain::FakeBrain;
use flashrail_native::ui::launcher::{TIP_HEIGHT, TIP_SIZE};
use gpui::TestAppContext;

use crate::{open_over, row, Launcher};

fn drawn(launcher: &mut Launcher) {
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn tip(launcher: &mut Launcher) -> Option<f32> {
    drawn(launcher);
    launcher
        .cx
        .debug_bounds("windows-key-tip")
        .map(|bounds| f32::from(bounds.size.height))
}

fn summoned(shows: bool, cx: &mut TestAppContext) -> Launcher<'_> {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    brain.set_windows_key_tip(shows);
    open_over(cx, brain)
}

/// Chosen by the brain, the tip is one 36 px line and its 1 px rule over an empty field; a letter
/// typed takes it away, and emptying the field brings it back.
#[gpui::test]
fn the_tip_is_drawn_over_an_empty_field_only(cx: &mut TestAppContext) {
    let mut launcher = summoned(true, cx);
    assert_eq!(tip(&mut launcher), Some(TIP_HEIGHT + 1.0), "the tip is not one line and its rule");
    assert_eq!(TIP_SIZE, 12.0);
    launcher.typed("f");
    assert_eq!(tip(&mut launcher), None, "the tip stayed with a letter typed");
    launcher.pressed("backspace");
    assert_eq!(tip(&mut launcher), Some(TIP_HEIGHT + 1.0), "the tip did not come back");
}

/// A summon the brain did not choose it for draws none.
#[gpui::test]
fn no_tip_unless_the_brain_chose_it(cx: &mut TestAppContext) {
    let mut launcher = summoned(false, cx);
    assert_eq!(tip(&mut launcher), None);
}
