//! `tray`: the icon follows its setting, made and destroyed on the UI thread, and a
//! click does what its button means.

use std::time::{Duration, Instant};

use flashrail_core::platform::{Platform, PlatformCall, PlatformEvent, TrayButton};
use flashrail_core::presenter::{Call, Summon};

use crate::support::core_in;

/// With the icon switched off, a launcher window made after one that could not be takes down
/// the icon the failure held up.
#[test]
fn window_back() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "general": { "showInTray": false } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    flashrail_core::status::report(
        built.core,
        flashrail_core::tray::WINDOW_TROUBLE,
        "The launcher window could not be made.",
        None,
    );
    flashrail_core::tray::apply(built.core, true);
    built.shell.run_pending();
    assert!(
        built.platform.tray_exists(),
        "the failure did not hold the icon up"
    );

    flashrail_core::tray::window_back(built.core);
    let started = Instant::now();
    while built.platform.tray_exists() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the icon stayed up against the setting once the window was back"
        );
        built.shell.run_pending();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!built
        .core
        .status
        .all()
        .iter()
        .any(|one| one.id == flashrail_core::tray::WINDOW_TROUBLE));
}

/// While the launcher window could not be made, switching the icon off leaves it up,
/// and makes it when there is none; once the window is there, off is off again.
#[test]
fn apply_keeps_the_icon_while_the_window_cannot_open() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    flashrail_core::status::report(
        built.core,
        flashrail_core::tray::WINDOW_TROUBLE,
        "The launcher window could not be made.",
        None,
    );

    flashrail_core::tray::apply(built.core, false);
    built.shell.run_pending();
    assert!(
        built.platform.tray_exists(),
        "Flashrail was left with no window and no icon"
    );

    flashrail_core::status::resolved(built.core, flashrail_core::tray::WINDOW_TROUBLE);
    flashrail_core::tray::apply(built.core, false);
    built.shell.run_pending();
    assert!(
        !built.platform.tray_exists(),
        "the setting was not honoured once the window was back"
    );
}

/// On, off, on: the icon is made, destroyed and made again, each as a job on the UI
/// thread, with the tooltip Flashrail gives it; asked for while it is up, nothing changes.
#[test]
fn apply() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    flashrail_core::tray::apply(built.core, true);
    assert!(!built.platform.tray_exists(), "made off the UI thread");
    built.shell.run_pending();
    assert!(built.platform.tray_exists());

    flashrail_core::tray::apply(built.core, true);
    flashrail_core::tray::apply(built.core, false);
    flashrail_core::tray::apply(built.core, true);
    built.shell.run_pending();

    let tray: Vec<PlatformCall> = built
        .platform
        .calls()
        .into_iter()
        .filter(|call| {
            matches!(
                call,
                PlatformCall::CreateTray(_) | PlatformCall::DestroyTray
            )
        })
        .collect();
    assert_eq!(
        tray,
        vec![
            PlatformCall::CreateTray("Flashrail".to_string()),
            PlatformCall::DestroyTray,
            PlatformCall::CreateTray("Flashrail".to_string()),
        ]
    );
    assert!(built.platform.tray_exists());
    assert!(built.core.status.all().iter().all(|one| one.id != "tray"));
}

/// The left button toggles the launcher, the right one shows the menu where it was
/// clicked, the middle one does nothing.
#[test]
fn clicked() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    flashrail_core::tray::clicked(built.core, TrayButton::Right, (1900, 1050));
    flashrail_core::tray::clicked(built.core, TrayButton::Middle, (1900, 1050));
    flashrail_core::tray::clicked(built.core, TrayButton::Left, (1900, 1050));

    let calls = built.shell.calls();
    assert_eq!(calls[0], Call::TrayMenu((1900, 1050)));
    assert_eq!(
        calls
            .iter()
            .filter(|call| matches!(call, Call::TrayMenu(_)))
            .count(),
        1,
        "the middle button showed the menu"
    );
    assert!(
        calls[1..]
            .iter()
            .any(|call| matches!(call, Call::Summon(Summon::Toggle { .. }))),
        "the left button did {calls:?}"
    );
}

/// At start the icon goes up, and a click on it reaches the brain through the
/// platform's events.
#[test]
fn start() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert!(built.core.start());
    built.shell.run_pending();
    assert!(built.platform.tray_exists(), "the icon is on by default");

    built.platform.raise(PlatformEvent::Tray {
        button: TrayButton::Right,
        at: (40, 50),
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !built.shell.calls().contains(&Call::TrayMenu((40, 50))) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        built.shell.calls().contains(&Call::TrayMenu((40, 50))),
        "the click did not reach the menu: {:?}",
        built.shell.calls()
    );
}
