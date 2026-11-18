//! Every place the brain means "the launcher" or one of Sill's windows asks the
//! presenter, and asks for the right thing: one case per place, each holding the
//! exact `Shell` call, its arguments and its order.

use std::time::Instant;

use sill_core::exthost::{Bridge, Clip};
use sill_core::host_bridge::SillBridge;
use sill_core::object::{Object, ObjectKind};
use sill_core::platform::PlatformCall;
use sill_core::preferences::{Backdrop, Theme};
use sill_core::presenter::{Call, Dismiss, LauncherSize, Look, Summon, Window};

use crate::support::{core_in, Built};

fn built() -> (tempfile::TempDir, Built) {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    (temp, built)
}

#[test]
fn the_switcher_key_summons_the_switcher() {
    let (_temp, built) = built();
    sill_core::summon::show_switcher(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::Switcher)]);
}

#[test]
fn acting_on_a_selection_summons_its_actions_and_nothing_for_none() {
    let (_temp, built) = built();
    sill_core::summon::show_actions(built.core, &[]);
    assert!(built.shell.calls().is_empty(), "an empty selection puts nothing up");

    let object = Object {
        kind: ObjectKind::Text,
        id: "text:hello".to_string(),
        target: "hello".to_string(),
        title: "hello".to_string(),
        mode: String::new(),
    };
    sill_core::summon::show_actions(built.core, std::slice::from_ref(&object));
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::ActOn(vec![object]))]);
}

#[test]
fn a_tray_entry_summons_with_its_command_or_plainly() {
    let (_temp, built) = built();
    sill_core::summon::show_with(built.core, Some("clipboard".to_string()));
    let before = Instant::now();
    sill_core::summon::show_with(built.core, None);

    let calls = built.shell.calls();
    assert_eq!(calls[0], Call::Summon(Summon::Run("clipboard".to_string())));
    match &calls[1] {
        Call::Summon(Summon::Show { pressed_at }) => {
            assert!(*pressed_at >= before, "stamped when it was asked for")
        }
        other => panic!("a plain show, not {other:?}"),
    }
    assert_eq!(calls.len(), 2);
}

#[test]
fn a_first_run_summons_the_welcome() {
    let (_temp, built) = built();
    sill_core::summon::show_welcome(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::Welcome)]);
}

#[test]
fn the_summon_key_toggles_with_its_press_time() {
    let (_temp, built) = built();
    let pressed_at = Instant::now();
    sill_core::summon::toggle_main(built.core, pressed_at);
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::Toggle { pressed_at })]);
}

#[test]
fn anything_visible_is_the_presenters_answer() {
    let (_temp, built) = built();
    assert!(!sill_core::summon::anything_visible(built.core));
    built.shell.show(Window::Launcher);
    assert!(sill_core::summon::anything_visible(built.core));
    assert_eq!(built.shell.calls(), vec![Call::AnythingVisible, Call::AnythingVisible]);
}

#[test]
fn dismissing_the_launcher_hands_the_focus_back() {
    let (_temp, built) = built();
    sill_core::dismiss_main(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
}

#[test]
fn a_loss_of_focus_is_hidden_by_the_presenter_that_saw_it() {
    let (_temp, built) = built();
    assert!(sill_core::summon::blurred(built.core, built.core.launcher.stamp()));
    assert!(
        built.shell.calls().is_empty(),
        "the presenter hides a blurred launcher itself and hands nothing back"
    );
}

/// The second half of every paste: the launcher out of the way, then Ctrl+V.
#[test]
fn a_paste_puts_the_launcher_away_first() {
    let (_temp, built) = built();
    sill_core::dictation::paste::deliver(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
    assert_eq!(built.platform.calls(), vec![PlatformCall::Paste]);
}

/// An extension's paste: written, the launcher out of the way, then pasted.
#[test]
fn an_extension_paste_steps_the_launcher_aside() {
    let (_temp, built) = built();
    let bridge = SillBridge::new(built.core);
    bridge
        .clipboard_paste(&Clip {
            text: Some("from an extension".to_string()),
            ..Clip::default()
        })
        .expect("the paste is delivered");
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::SetClipboardText("from an extension".to_string()),
            PlatformCall::Paste
        ]
    );
}

/// An extension opening something puts the launcher aside before anything opens.
#[test]
fn an_extension_opening_something_steps_the_launcher_aside() {
    let (_temp, built) = built();
    let refused = SillBridge::new(built.core).open("", None);
    assert!(refused.is_err(), "an empty target opens nothing");
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
}

#[test]
fn the_row_count_resizes_the_launcher() {
    let (_temp, built) = built();
    let appearance = sill_core::preferences::Appearance::default();
    sill_core::apply_window_size(built.core, &appearance);
    assert_eq!(
        built.shell.calls(),
        vec![Call::ResizeLauncher(LauncherSize {
            width: f64::from(appearance.window_width.clamp(560, 1100)),
            height: appearance.window_height(),
        })]
    );
}

#[test]
fn a_new_backdrop_restyles_every_window() {
    let (_temp, built) = built();
    sill_core::apply_backdrops(built.core, Backdrop::Blur, 120, Theme::Graphite);
    assert_eq!(
        built.shell.calls(),
        vec![Call::Restyle(Look {
            backdrop: Backdrop::Blur,
            tint_alpha: 120,
            theme: Theme::Graphite,
        })]
    );
}

#[test]
fn a_right_click_on_the_tray_shows_its_menu_at_the_pointer() {
    let (_temp, built) = built();
    sill_core::show_tray_menu(built.core, (1900, 1050));
    assert_eq!(built.shell.calls(), vec![Call::TrayMenu((1900, 1050))]);
}

#[test]
fn the_end_of_a_capture_refocuses_the_launcher() {
    let (_temp, built) = built();
    sill_core::keep_main_through_capture(built.core);
    assert!(built.shell.calls().is_empty(), "taking the hold asks the presenter nothing");
    sill_core::capture_over(built.core);
    assert_eq!(built.shell.calls(), vec![Call::RefocusLauncher]);
}
