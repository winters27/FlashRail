//! `actions::extension`: a contributed action finds its command in the core's index when it runs.

use sill_core::action::ActionCtx;
use sill_core::registry::CommandRecord;

use crate::support::core_in;

#[test]
fn command_record() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    let record: CommandRecord = serde_json::from_value(serde_json::json!({
        "id": "word-count:count",
        "extension": "word-count",
        "extensionTitle": "Word Count",
        "command": "count",
        "title": "Count Words",
        "mode": "no-view",
        "entrypoint": "dist/count.js",
    }))
    .expect("a command record");
    built
        .core
        .registry
        .update_index(|index| index.commands.push(record));

    let ctx = ActionCtx::new(built.core);
    let found = sill_core::actions::extension::command_record(&ctx, "word-count:count")
        .expect("the indexed command is found");
    assert_eq!(
        (found.title.as_str(), found.entrypoint.as_str()),
        ("Count Words", "dist/count.js"),
        "the record the index holds now"
    );

    built
        .core
        .registry
        .update_index(|index| index.commands.clear());
    assert_eq!(
        sill_core::actions::extension::command_record(&ctx, "word-count:count").err().as_deref(),
        Some("no such command: word-count:count"),
        "a command removed since the panel was drawn is refused, not run from a held copy"
    );
}
