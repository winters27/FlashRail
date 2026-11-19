//! `launcher::enter`: Enter on a result row, carried out by the brain.

use sill_core::launcher::enter::{open as enter_open, Follow};
use sill_core::launcher::rows::Row;

use crate::support::core_in;

fn row(id: &str, mode: &str, title: &str, subtitle: &str) -> Row {
    Row {
        id: id.to_string(),
        title: title.to_string(),
        matched: Vec::new(),
        source: String::new(),
        kind: String::new(),
        mode: mode.to_string(),
        subtitle: subtitle.to_string(),
        target: title.to_string(),
        toggle: None,
    }
}

/// An answer is copied by its own action, with the sum it answers; a row whose view is not
/// drawn natively is refused by name; a row with no rule of its own goes through the index,
/// which says so for an id it does not hold.
#[test]
fn open() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let run = |r: Row| {
        built
            .core
            .threads
            .handle()
            .block_on(enter_open(built.core, r, "2+2".to_string()))
    };

    let copied = run(row("answer:2+2", "answer", "4", "2+2")).expect("the answer is copied");
    assert_eq!(copied.follow, Follow::Nothing);
    assert_eq!(
        built.platform.clipboard().text.as_deref(),
        Some("4"),
        "Enter on an answer did not copy it"
    );

    assert_eq!(
        run(row("sill:clipboard", "builtin", "Clipboard History", "")),
        Err("The clipboard history is not drawn natively yet".to_string())
    );

    assert_eq!(
        run(row("app:nowhere", "app", "Nowhere", "")),
        Err("no such command: app:nowhere".to_string())
    );
}
