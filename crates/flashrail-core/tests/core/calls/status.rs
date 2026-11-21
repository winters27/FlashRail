//! `status`: a trouble reaches the event the settings window reads and the tray's tooltip.

use std::sync::{Arc, Mutex};

use flashrail_core::platform::{Platform, PlatformCall};
use flashrail_core::status::{StatusChanged, Trouble};

use crate::support::{core_in, Built};

/// Every payload of the status event, in order.
fn heard(built: &Built) -> (Arc<Mutex<Vec<Vec<Trouble>>>>, flashrail_core::bus::Subscription) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let into = seen.clone();
    let subscription = built
        .core
        .bus
        .subscribe::<StatusChanged>(move |troubles| into.lock().unwrap().push(troubles.clone()));
    (seen, subscription)
}

fn tooltips(built: &Built) -> Vec<String> {
    built
        .platform
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            PlatformCall::SetTrayTooltip(line) => Some(line),
            _ => None,
        })
        .collect()
}

fn ids(built: &Built) -> Vec<String> {
    built
        .core
        .status
        .all()
        .into_iter()
        .map(|trouble| trouble.id)
        .collect()
}

/// A start after a crash raises its trouble; the summon that shows its notice withdraws it,
/// and so does a clean quit nobody saw it before.
#[test]
fn a_crash_is_a_trouble_until_its_notice_is_seen_or_flashrail_quits() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    assert_eq!(flashrail_core::crash::notice_seen(built.core), None);

    flashrail_core::crash::restarted_after(built.core, "code=0x4c; uptime_ms=5");
    assert_eq!(ids(&built), vec![flashrail_core::crash::CRASHED]);
    let notice = flashrail_core::crash::notice_seen(built.core).expect("the notice");
    assert!(notice.contains("code=0x4c"), "{notice}");
    assert!(ids(&built).is_empty(), "seen, it is withdrawn");
    assert_eq!(
        flashrail_core::crash::notice_seen(built.core),
        None,
        "shown once"
    );

    flashrail_core::crash::restarted_after(built.core, "code=0x4c; uptime_ms=5");
    flashrail_core::commands::system::quit_app(built.core);
    assert!(ids(&built).is_empty(), "a clean quit withdraws it");
}

/// A COM call refused on the UI thread is a trouble once the presenter reports it, once
/// however often it is reported, and the run's start withdraws it. The refusal is made on a
/// thread of the case's own, marked as the UI thread, before any apartment is entered.
#[test]
fn a_refusal_on_the_ui_thread_is_a_trouble_until_the_next_start() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (raised, again) = std::thread::spawn(move || {
        flashrail_core::main_thread::mark();
        flashrail_core::com::report_refusals(core);
        let before = core.status.all().len();
        assert!(flashrail_core::com::winrt("a case's call").is_err());
        flashrail_core::com::report_refusals(core);
        let raised = core.status.all();
        flashrail_core::status::resolved(core, flashrail_core::com::ON_UI_THREAD);
        flashrail_core::com::report_refusals(core);
        ((before, raised), core.status.all().len())
    })
    .join()
    .expect("the case's thread");
    assert_eq!(raised.0, 0, "nothing was refused before");
    assert_eq!(
        raised.1.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec![flashrail_core::com::ON_UI_THREAD]
    );
    assert_eq!(again, 0, "a refusal is reported once");

    std::thread::spawn(move || {
        flashrail_core::main_thread::mark();
        let _ = flashrail_core::com::winrt("a case's call");
        flashrail_core::com::report_refusals(core);
    })
    .join()
    .expect("the case's thread");
    assert_eq!(ids(&built), vec![flashrail_core::com::ON_UI_THREAD]);
    assert!(built.core.start(), "the case's core starts");
    assert!(ids(&built).is_empty(), "the start withdraws it");
}

#[test]
fn report() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.create_tray("Flashrail").expect("the fake tray");
    let (seen, _s) = heard(&built);

    flashrail_core::status::report(built.core, "tray", "The tray could not be made.", Some("general"));
    flashrail_core::status::report(built.core, "tray", "The tray could not be made.", Some("general"));
    built.shell.run_pending();

    assert_eq!(
        *seen.lock().unwrap(),
        vec![vec![Trouble {
            id: "tray".into(),
            message: "The tray could not be made.".into(),
            section: Some("general".into()),
        }]],
        "the same trouble twice is one announcement"
    );
    assert_eq!(tooltips(&built), vec!["Flashrail: The tray could not be made.".to_string()]);
}

#[test]
fn resolved() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    flashrail_core::status::report(built.core, "autostart", "The login entry could not be written.", None);
    let (seen, _s) = heard(&built);

    flashrail_core::status::resolved(built.core, "autostart");
    flashrail_core::status::resolved(built.core, "autostart");

    assert_eq!(*seen.lock().unwrap(), vec![Vec::<Trouble>::new()], "withdrawing nothing announces nothing");
    assert!(built.core.status.all().is_empty());
}

#[test]
fn refresh() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    flashrail_core::status::report(built.core, "a", "One.", None);
    flashrail_core::status::report(built.core, "b", "Two.", None);
    built.shell.run_pending();
    built.platform.create_tray("Flashrail").expect("the fake tray");

    flashrail_core::status::refresh(built.core);
    built.shell.run_pending();

    assert_eq!(
        tooltips(&built),
        vec!["Flashrail: 2 things are not working. Open settings to see them.".to_string()],
        "a tray made after the reports still gets them"
    );
}

#[test]
fn resolved_group() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    flashrail_core::status::unreadable(built.core, flashrail_core::status::Surface::Settings, "the themes", "denied", "");
    flashrail_core::status::report(built.core, "tray", "Kept.", None);

    flashrail_core::status::readable_again(built.core, flashrail_core::status::Surface::Settings);

    let left: Vec<String> = built.core.status.all().into_iter().map(|t| t.id).collect();
    assert_eq!(left, vec!["tray".to_string()]);
}
