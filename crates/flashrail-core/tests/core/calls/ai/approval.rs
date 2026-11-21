//! `ai::approval`: a card is held as outstanding, published, and given a window when none of Flashrail's is showing.

use std::sync::{Arc, Mutex};

use flashrail_core::ai::approval::{AiAsking, Asking};
use flashrail_core::presenter::{Call, Window};

use crate::support::core_in;

fn card(id: &str) -> Asking {
    Asking {
        id: id.into(),
        title: "Move to Recycle Bin".into(),
        subject: r"C:\Users\me\notes.txt".into(),
        touches: "your files".into(),
        instead: None,
        lasting: None,
    }
}

fn opened(calls: &[Call]) -> Vec<Window> {
    calls
        .iter()
        .filter_map(|call| match call {
            Call::Open(window, _) => Some(*window),
            _ => None,
        })
        .collect()
}

#[test]
fn raise() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let into = seen.clone();
    let _s = built
        .core
        .bus
        .subscribe::<AiAsking>(move |asking| into.lock().unwrap().push(asking.clone()));

    // The launcher is up, so it draws the card and nothing else is opened.
    built.shell.show(Window::Launcher);
    flashrail_core::ai::approval::raise(built.core, card("1"));

    assert_eq!(built.core.approval.outstanding(), Some(card("1")), "the card is held");
    assert_eq!(*seen.lock().unwrap(), vec![Some(card("1"))], "and published as the window was sent it");
    assert!(opened(&built.shell.calls()).is_empty(), "a showing window holds the card");

    // Nothing of Flashrail's is on screen: the Ask window is opened to hold it.
    built.shell.hide(Window::Launcher);
    built.shell.clear();
    flashrail_core::ai::approval::raise(built.core, card("2"));

    assert_eq!(opened(&built.shell.calls()), vec![Window::Ask]);
    assert_eq!(seen.lock().unwrap().len(), 2);
}
