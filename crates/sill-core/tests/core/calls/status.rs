//! `status`: a trouble reaches the event the settings window reads and the tray's tooltip.

use std::sync::{Arc, Mutex};

use sill_core::platform::{Platform, PlatformCall};
use sill_core::status::{StatusChanged, Trouble};

use crate::support::{core_in, Built};

/// Every payload of the status event, in order.
fn heard(built: &Built) -> (Arc<Mutex<Vec<Vec<Trouble>>>>, sill_core::bus::Subscription) {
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

#[test]
fn report() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    built.platform.create_tray("Sill").expect("the fake tray");
    let (seen, _s) = heard(&built);

    sill_core::status::report(built.core, "tray", "The tray could not be made.", Some("general"));
    sill_core::status::report(built.core, "tray", "The tray could not be made.", Some("general"));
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
    assert_eq!(tooltips(&built), vec!["Sill: The tray could not be made.".to_string()]);
}

#[test]
fn resolved() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    sill_core::status::report(built.core, "autostart", "The login entry could not be written.", None);
    let (seen, _s) = heard(&built);

    sill_core::status::resolved(built.core, "autostart");
    sill_core::status::resolved(built.core, "autostart");

    assert_eq!(*seen.lock().unwrap(), vec![Vec::<Trouble>::new()], "withdrawing nothing announces nothing");
    assert!(built.core.status.all().is_empty());
}

#[test]
fn refresh() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    sill_core::status::report(built.core, "a", "One.", None);
    sill_core::status::report(built.core, "b", "Two.", None);
    built.shell.run_pending();
    built.platform.create_tray("Sill").expect("the fake tray");

    sill_core::status::refresh(built.core);
    built.shell.run_pending();

    assert_eq!(
        tooltips(&built),
        vec!["Sill: 2 things are not working. Open settings to see them.".to_string()],
        "a tray made after the reports still gets them"
    );
}

#[test]
fn resolved_group() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    sill_core::status::unreadable(built.core, sill_core::status::Surface::Settings, "the themes", "denied", "");
    sill_core::status::report(built.core, "tray", "Kept.", None);

    sill_core::status::readable_again(built.core, sill_core::status::Surface::Settings);

    let left: Vec<String> = built.core.status.all().into_iter().map(|t| t.id).collect();
    assert_eq!(left, vec!["tray".to_string()]);
}
