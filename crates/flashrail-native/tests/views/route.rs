//! Routes that leave the root: a summon for a view the native launcher does not draw, a command
//! run by its id, and the settings, each named in place of the list or done.

use flashrail_core::presenter::Summon;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use gpui::TestAppContext;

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
        .update(|window, cx| view.update(cx, |view, cx| view.summoned_for(&request, window, cx)));
    launcher.cx.run_until_parked();
}

/// An unported summon is named in place of the list; native embedded views switch launcher
/// mode directly; a command that is launched is launched, with nothing named.
#[gpui::test]
fn a_summon_names_what_is_not_drawn_and_launches_the_rest(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, std::sync::Arc::new(FakeBrain::new()));
    summoned_for(&mut launcher, Summon::ActOn(Vec::new()));
    assert_eq!(named(&mut launcher), None);
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        flashrail_native::ui::launcher::LauncherMode::Selection(_)
    )));
    summoned_for(&mut launcher, Summon::Switcher);
    assert_eq!(named(&mut launcher), None);
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        flashrail_native::ui::launcher::LauncherMode::Switcher(_)
    )));
    summoned_for(&mut launcher, Summon::Run("flashrail:appVolume".into()));
    assert_eq!(named(&mut launcher), None);
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        flashrail_native::ui::launcher::LauncherMode::ListSubview(s)
            if s.kind == flashrail_native::ui::wave2_list::ListSubviewKind::AppVolume
    )));
    launcher.pressed("escape");
    launcher.pressed("down");
    summoned_for(&mut launcher, Summon::Run("app:notepad".into()));
    assert_eq!(named(&mut launcher), None);
    assert!(launcher
        .calls()
        .contains(&BrainCall::Launch("app:notepad".into())));
}

/// Ctrl and comma opens the native Settings window via the brain.
#[gpui::test]
fn the_settings_chord_names_the_settings(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, std::sync::Arc::new(FakeBrain::new()));
    let before = launcher.calls().len();
    launcher.pressed("ctrl-,");
    assert_eq!(named(&mut launcher), None);
    assert_eq!(
        launcher.calls()[before..],
        [BrainCall::OpenSettings(None)],
        "the settings chord did not ask the brain to open Settings"
    );
}
