//! Every place the brain means "the launcher" or one of Flashrail's windows asks the
//! presenter, and asks for the right thing: one case per place, each holding the
//! exact `Shell` call, its arguments and its order.

use std::time::Instant;

use flashrail_core::exthost::{Bridge, Clip};
use flashrail_core::host_bridge::FlashrailBridge;
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::platform::PlatformCall;
use flashrail_core::preferences::{Backdrop, Theme};
use flashrail_core::presenter::{Call, Dismiss, LauncherSize, Look, Summon, Window};

use crate::support::{core_in, Built};

fn built() -> (crate::support::DataDir, Built) {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    (temp, built)
}

#[test]
fn the_switcher_key_summons_the_switcher() {
    let (_temp, built) = built();
    flashrail_core::summon::show_switcher(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::Switcher)]);
}

#[test]
fn acting_on_a_selection_summons_its_actions_and_nothing_for_none() {
    let (_temp, built) = built();
    flashrail_core::summon::show_actions(built.core, &[]);
    assert!(built.shell.calls().is_empty(), "an empty selection puts nothing up");

    let object = Object {
        kind: ObjectKind::Text,
        id: "text:hello".to_string(),
        target: "hello".to_string(),
        title: "hello".to_string(),
        mode: String::new(),
        address: None,
        program: None,
    };
    flashrail_core::summon::show_actions(built.core, std::slice::from_ref(&object));
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::ActOn(vec![object]))]);
}

#[test]
fn a_tray_entry_summons_with_its_command_or_plainly() {
    let (_temp, built) = built();
    flashrail_core::summon::show_with(built.core, Some("clipboard".to_string()));
    let before = Instant::now();
    flashrail_core::summon::show_with(built.core, None);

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
    flashrail_core::summon::show_welcome(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::Welcome)]);
}

#[test]
fn the_summon_key_toggles_with_its_press_time() {
    let (_temp, built) = built();
    let pressed_at = Instant::now();
    flashrail_core::summon::toggle_main(built.core, pressed_at);
    assert_eq!(built.shell.calls(), vec![Call::Summon(Summon::Toggle { pressed_at })]);
}

#[test]
fn anything_visible_is_the_presenters_answer() {
    let (_temp, built) = built();
    assert!(!flashrail_core::summon::anything_visible(built.core));
    built.shell.show(Window::Launcher);
    assert!(flashrail_core::summon::anything_visible(built.core));
    assert_eq!(built.shell.calls(), vec![Call::AnythingVisible, Call::AnythingVisible]);
}

#[test]
fn dismissing_the_launcher_hands_the_focus_back() {
    let (_temp, built) = built();
    flashrail_core::dismiss_main(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
}

#[test]
fn a_loss_of_focus_is_hidden_by_the_presenter_that_saw_it() {
    let (_temp, built) = built();
    assert!(flashrail_core::summon::blurred(built.core, built.core.launcher.stamp()));
    assert!(
        built.shell.calls().is_empty(),
        "the presenter hides a blurred launcher itself and hands nothing back"
    );
}

/// The second half of every paste: the launcher out of the way, then Ctrl+V,
/// and not before the presenter has put it away.
#[test]
fn a_paste_puts_the_launcher_away_first() {
    let (_temp, built) = built();
    let delivering = built
        .core
        .threads
        .handle()
        .spawn(flashrail_core::dictation::paste::deliver(built.core));
    // Until the paste has asked for the launcher to be put away. The 20 s only turns a request
    // that never comes into a failure.
    let until = Instant::now() + std::time::Duration::from_secs(20);
    while built.shell.calls().is_empty() && Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Then several times the settle: a paste that timed itself from the request
    // rather than from the answer would have pressed Ctrl+V by now. Time for a press that
    // should not come to come; it cannot fail a build that is right.
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
    assert!(
        built.platform.calls().is_empty(),
        "pasted before the launcher was put away"
    );

    built.shell.run_pending();
    built
        .core
        .threads
        .handle()
        .block_on(delivering)
        .expect("the paste ran");
    assert_eq!(built.platform.calls(), vec![PlatformCall::Paste]);
}

/// An extension's paste: written, the launcher out of the way, then pasted.
#[test]
fn an_extension_paste_steps_the_launcher_aside() {
    let (_temp, built) = built();
    let _presenter = crate::support::presenting(&built.shell);
    let bridge = FlashrailBridge::new(built.core);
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
    let refused = FlashrailBridge::new(built.core).open("", None);
    assert!(refused.is_err(), "an empty target opens nothing");
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
}

#[test]
fn the_row_count_resizes_the_launcher() {
    let (_temp, built) = built();
    let mut appearance = flashrail_core::preferences::Appearance::default();
    flashrail_core::apply_window_size(built.core, &appearance);
    appearance.visible_rows = 6;
    flashrail_core::apply_window_size(built.core, &appearance);
    // Raycast's 475 at the default nine rows, then three rows of 40 fewer.
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::ResizeLauncher(LauncherSize {
                width: 750.0,
                height: 475.0,
                compact: None,
            }),
            Call::ResizeLauncher(LauncherSize {
                width: 750.0,
                height: 355.0,
                compact: None,
            }),
        ]
    );
}

#[test]
fn a_new_backdrop_restyles_every_window() {
    let (_temp, built) = built();
    let appearance = flashrail_core::preferences::Appearance {
        backdrop: Backdrop::Blur,
        tint_alpha: 120,
        theme: Theme::Graphite,
        glass_strength: 0.5,
        chroma_strength: 1.5,
        font: flashrail_core::preferences::InterfaceFont::Inter,
        ..Default::default()
    };
    flashrail_core::apply_backdrops(built.core, &appearance);
    assert_eq!(
        built.shell.calls(),
        vec![Call::Restyle(Look {
            backdrop: Backdrop::Blur,
            tint_alpha: 120,
            theme: Theme::Graphite,
            glass_strength: 0.5,
            chroma_strength: 1.5,
            font: flashrail_core::preferences::InterfaceFont::Inter,
            effects: flashrail_core::preferences::Effects::Full,
        })]
    );
}

#[test]
fn a_right_click_on_the_tray_shows_its_menu_at_the_pointer() {
    let (_temp, built) = built();
    flashrail_core::show_tray_menu(built.core, (1900, 1050));
    assert_eq!(built.shell.calls(), vec![Call::TrayMenu((1900, 1050))]);
}

/// Settings open at a section, carried in the route; a presenter that cannot draw
/// them says so rather than opening nothing silently.
#[test]
fn settings_open_at_their_section() {
    let (_temp, built) = built();
    let refused = flashrail_core::commands::settings::settings_window(built.core, Some("general"));
    assert_eq!(
        refused.err().as_deref(),
        Some("the Settings window is not drawn natively yet")
    );

    built.shell.draws(Window::Settings);
    flashrail_core::commands::settings::settings_window(built.core, None).expect("drawn");
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::Open(Window::Settings, "settings?section=general".to_string()),
            Call::Open(Window::Settings, "settings".to_string()),
        ]
    );
}

#[test]
fn the_dictation_panel_opens_on_its_route() {
    let (_temp, built) = built();
    built.shell.draws(Window::Dictation);
    flashrail_core::dictation::panel::show(
        built.core,
        flashrail_core::dictation::panel::PanelStatus::Listening,
    )
    .expect("drawn");
    assert_eq!(
        built.shell.calls(),
        vec![Call::Open(Window::Dictation, "dictation".to_string())]
    );
}

#[test]
fn the_ai_window_opens_on_its_route() {
    let (_temp, built) = built();
    built.shell.draws(Window::Ask);
    flashrail_core::commands::ai::ask_window(built.core).expect("drawn");
    assert_eq!(built.shell.calls(), vec![Call::Open(Window::Ask, "ask".to_string())]);
}

#[test]
fn a_note_opens_with_its_id_in_the_route() {
    let (_temp, built) = built();
    let refused = flashrail_core::commands::notes::show_note(built.core, "n-1");
    assert_eq!(
        refused.err().as_deref(),
        Some("could not show the notes window: the Note window is not drawn natively yet")
    );
    assert_eq!(built.shell.calls(), vec![Call::Open(Window::Note, "note?id=n-1".to_string())]);
}

/// The capture picker never offers one of Flashrail's own windows, nor a minimised one.
#[test]
fn the_capture_picker_leaves_out_flashrails_own_windows() {
    let (_temp, built) = built();
    built.shell.own(Some(30), vec![30, 40]);
    let window = |id: isize, minimized: bool| flashrail_core::windowing::Window {
        id,
        title: format!("window {id}"),
        app: "App".to_string(),
        app_path: String::new(),
        pid: 1,
        minimized,
        maximized: false,
        rect: flashrail_core::windowing::Rect { x: 0, y: 0, width: 10, height: 10 },
        monitor: 0,
        elsewhere: false,
        desktop: None,
    };

    let offered = flashrail_core::commands::system::capture_targets_of(
        built.core,
        vec![window(10, false), window(20, true), window(30, false), window(40, false)],
    );
    assert_eq!(offered.iter().map(|one| one.id).collect::<Vec<_>>(), vec![10]);
    assert_eq!(built.shell.calls(), vec![Call::OwnWindows]);
}

/// Confetti lands on the launcher's screen, and on every screen when there is no launcher.
#[test]
fn confetti_is_thrown_over_the_launchers_screen() {
    let (_temp, built) = built();
    assert_eq!(
        flashrail_core::commands::system::launcher_screen(built.core),
        flashrail_core::capture::virtual_screen()
    );
    assert_eq!(built.shell.calls(), vec![Call::LauncherHwnd]);
}

/// The Hello prompt stands in front of one of Flashrail's own windows, the launcher first.
#[test]
fn the_hello_prompt_stands_in_front_of_flashrails_own_window() {
    let (_temp, built) = built();
    built.shell.own(Some(30), vec![40]);
    assert_eq!(flashrail_core::ai::tools::standing_in_front_of(built.core), 30);
    built.shell.own(None, vec![40]);
    assert_eq!(flashrail_core::ai::tools::standing_in_front_of(built.core), 40);
    assert_eq!(
        built.shell.calls(),
        vec![Call::LauncherHwnd, Call::LauncherHwnd, Call::OwnWindows]
    );
}

#[test]
fn the_end_of_a_capture_refocuses_the_launcher() {
    let (_temp, built) = built();
    flashrail_core::keep_main_through_capture(built.core);
    assert!(built.shell.calls().is_empty(), "taking the hold asks the presenter nothing");
    flashrail_core::capture_over(built.core);
    assert_eq!(built.shell.calls(), vec![Call::RefocusLauncher, Call::RunOnMain]);
}

fn with_a_screen(built: &Built) {
    built.platform.set_screen(flashrail_core::platform::FakeScreen {
        area: (0, 0, 4, 2),
        bgra: [0, 0, 0, 255],
    });
}

/// The capture key asks for the overlay, holding the launcher first; a
/// presenter that cannot draw it is asked before the screen is read or the
/// launcher held.
#[test]
fn the_capture_key_puts_the_overlay_up_over_a_held_launcher() {
    let (_temp, built) = built();
    with_a_screen(&built);
    let up = || {
        built
            .core
            .threads
            .handle()
            .block_on(flashrail_core::commands::system::put_overlay_up(built.core))
    };

    assert_eq!(up(), Err("the Capture window is not drawn natively yet".to_string()));
    assert_eq!(built.shell.calls(), vec![Call::CanOpen(Window::Capture)]);
    assert!(built.platform.calls().is_empty(), "the screen was not read");
    assert!(built.core.dismiss_on_blur.dismisses(), "no hold was taken");

    built.shell.clear();
    built.shell.draws(Window::Capture);
    up().expect("drawn");
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::CanOpen(Window::Capture),
            Call::Open(Window::Capture, "capture".to_string()),
        ]
    );
    assert_eq!(built.platform.calls(), vec![PlatformCall::CaptureRegion((0, 0, 4, 2))]);
    assert!(!built.core.dismiss_on_blur.dismisses(), "the overlay holds the launcher");
}

/// Taking the overlay down puts it away, gives the launcher the keyboard back
/// and lets go of it; cancelling does the same and keeps nothing.
#[test]
fn the_overlay_is_put_away_and_the_launcher_refocused() {
    let (_temp, built) = built();
    with_a_screen(&built);
    built.shell.draws(Window::Capture);
    let core = built.core;

    core.threads
        .handle()
        .block_on(flashrail_core::commands::system::put_overlay_up(core))
        .expect("drawn");
    built.shell.clear();
    core.threads
        .handle()
        .block_on(flashrail_core::commands::system::take_overlay_down(core));
    assert_eq!(
        built.shell.calls(),
        vec![Call::PutAway(Window::Capture), Call::RefocusLauncher, Call::RunOnMain]
    );
    built.shell.run_pending();
    assert!(core.dismiss_on_blur.dismisses());
    assert!(core.frozen.0.lock().unwrap().is_none());

    core.threads
        .handle()
        .block_on(flashrail_core::commands::system::put_overlay_up(core))
        .expect("drawn");
    built.shell.clear();
    flashrail_core::commands::system::cancel_overlay(core);
    assert_eq!(
        built.shell.calls(),
        vec![Call::PutAway(Window::Capture), Call::RefocusLauncher, Call::RunOnMain]
    );
    built.shell.run_pending();
    assert!(core.dismiss_on_blur.dismisses());
    assert!(core.frozen.0.lock().unwrap().is_none());
}

/// A 3 by 2 picture as a PNG.
fn a_png() -> Vec<u8> {
    flashrail_core::capture::Shot {
        pixels: [0, 0, 0, 255].repeat(6),
        width: 3,
        height: 2,
    }
    .to_png()
    .expect("a PNG")
}

fn as_data_uri(png: &[u8]) -> String {
    use base64::Engine;
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    )
}

/// A picture from the history opens in the editor with the launcher put away
/// first; a presenter that cannot draw the editor is asked before anything else.
#[test]
fn a_history_picture_opens_the_editor_after_the_launcher_goes() {
    use flashrail_core::clipboard::kind::Kind;
    use flashrail_core::clipboard::store::Recording;

    let (_temp, built) = built();
    let core = built.core;
    let store = core.clipboard_history.as_ref().expect("the history opens").store();
    let id = store
        .record(Recording {
            hash: "picture",
            kind: Kind::Image,
            text: "",
            html: None,
            app: None,
            app_path: None,
            bytes: 0,
            now: 1_700_000_000,
        })
        .expect("a row");
    store.put_blob(id, &a_png()).expect("its picture");
    drop(store);

    assert_eq!(
        flashrail_core::commands::system::mark_up(core, id),
        Err("the Markup window is not drawn natively yet".to_string())
    );
    assert_eq!(built.shell.calls(), vec![Call::CanOpen(Window::Markup)]);
    assert!(core.marking.0.lock().unwrap().is_none());

    built.shell.clear();
    built.shell.draws(Window::Markup);
    flashrail_core::commands::system::mark_up(core, id).expect("drawn");
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::CanOpen(Window::Markup),
            Call::Dismiss(Dismiss::Restore),
            Call::Open(Window::Markup, "markup".to_string()),
        ]
    );
    assert_eq!(core.marking.0.lock().unwrap().clone(), Some(a_png()));
}

/// Finishing and cancelling both put the editor away and keep nothing of the picture.
#[test]
fn the_editor_is_put_away_when_finished_or_cancelled() {
    let (_temp, built) = built();
    let core = built.core;

    *core.marking.0.lock().unwrap() = Some(a_png());
    let said = flashrail_core::commands::system::finish_marking(core, &as_data_uri(&a_png()));
    assert_eq!(said, Ok("Copied a marked-up 3x2 picture".to_string()));
    assert_eq!(built.shell.calls(), vec![Call::PutAway(Window::Markup)]);
    assert!(core.marking.0.lock().unwrap().is_none());

    built.shell.clear();
    *core.marking.0.lock().unwrap() = Some(a_png());
    flashrail_core::commands::system::cancel_marking(core);
    assert_eq!(built.shell.calls(), vec![Call::PutAway(Window::Markup)]);
    assert!(core.marking.0.lock().unwrap().is_none());
}

/// Pins enqueue onto the inbox in order, notify the presenter for each pin,
/// drop entries on refusal, and keep multiple pins out of capture targets.
#[test]
fn pins_enqueue_in_order_and_drop_on_refusal() {
    let (_temp, built) = built();
    let core = built.core;
    let png = a_png();
    let picture = as_data_uri(&png);

    assert_eq!(
        flashrail_core::commands::system::pin(core, &picture),
        Err("could not show the pin: the Pin window is not drawn natively yet".to_string())
    );
    assert!(core.pinning.0.lock().unwrap().is_empty());

    built.shell.draws(Window::Pin);
    flashrail_core::commands::system::pin(core, &picture).expect("first pin");
    flashrail_core::commands::system::pin_bytes(core, png.clone(), None).expect("second pin");
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::Open(Window::Pin, "pin".to_string()),
            Call::Open(Window::Pin, "pin".to_string()),
            Call::Open(Window::Pin, "pin".to_string()),
        ]
    );
    let queued = flashrail_core::commands::system::take_pending_pins(core);
    assert_eq!(queued.len(), 2);
    assert_eq!((queued[0].width, queued[0].height), (3, 2));
    assert_eq!((queued[1].width, queued[1].height), (3, 2));
    assert!(core.pinning.0.lock().unwrap().is_empty());

    built.shell.clear();
    built.shell.own(Some(10), vec![10, 60, 61]);
    let window = |id: isize| flashrail_core::windowing::Window {
        id,
        title: format!("window {id}"),
        app: "App".to_string(),
        app_path: String::new(),
        pid: 1,
        minimized: false,
        maximized: false,
        rect: flashrail_core::windowing::Rect { x: 0, y: 0, width: 10, height: 10 },
        monitor: 0,
        elsewhere: false,
        desktop: None,
    };
    let offered = flashrail_core::commands::system::capture_targets_of(
        core,
        vec![window(5), window(60), window(61)],
    );
    assert_eq!(offered.iter().map(|w| w.id).collect::<Vec<_>>(), vec![5]);
    assert_eq!(built.shell.calls(), vec![Call::OwnWindows]);
}

/// Confetti opens over the launcher's screen and is put away once it has fallen.
#[test]
fn confetti_opens_and_is_put_away_once_fallen() {
    let (_temp, built) = built();
    built.shell.draws(Window::Confetti);

    flashrail_core::commands::system::confetti(built.core).expect("drawn");
    flashrail_core::commands::system::confetti_fallen(built.core);
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::LauncherHwnd,
            Call::Open(Window::Confetti, "confetti".to_string()),
            Call::PutAway(Window::Confetti),
        ]
    );
}
