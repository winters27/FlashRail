//! Routes that leave the root: a summon for a view the native launcher does not draw, a command
//! run by its id, and the settings, each named in place of the list or done.

use gpui::TestAppContext;
use flashrail_core::launcher::enter::{not_drawn, settings_not_drawn};
use flashrail_core::presenter::Summon;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};

use crate::{open_over, Launcher};

fn named(launcher: &mut Launcher) -> Option<String> {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.not_drawn().map(str::to_string))
}

fn summoned_for(launcher: &mut Launcher, request: Summon) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.summoned_for(&request, cx)));
    launcher.cx.run_until_parked();
}

/// The switcher, the welcome page and a command that opens a view are named in place of the
/// list; a command that is launched is launched, with nothing named.
#[gpui::test]
fn a_summon_names_what_is_not_drawn_and_launches_the_rest(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, std::sync::Arc::new(FakeBrain::new()));
    summoned_for(&mut launcher, Summon::Switcher);
    assert_eq!(named(&mut launcher), Some(not_drawn("The window switcher")));
    summoned_for(&mut launcher, Summon::Run("flashrail:clipboard".into()));
    assert_eq!(
        named(&mut launcher),
        Some(not_drawn("The clipboard history"))
    );
    launcher.pressed("down");
    summoned_for(&mut launcher, Summon::Run("app:notepad".into()));
    assert_eq!(named(&mut launcher), None);
    assert!(launcher
        .calls()
        .contains(&BrainCall::Launch("app:notepad".into())));
}

/// Ctrl and comma names the settings in place of the list and asks the brain for nothing.
#[gpui::test]
fn the_settings_chord_names_the_settings(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, std::sync::Arc::new(FakeBrain::new()));
    let before = launcher.calls().len();
    launcher.pressed("ctrl-,");
    assert_eq!(named(&mut launcher), Some(settings_not_drawn()));
    assert_eq!(
        launcher.calls()[before..],
        [],
        "the settings chord asked the brain for something"
    );
}
