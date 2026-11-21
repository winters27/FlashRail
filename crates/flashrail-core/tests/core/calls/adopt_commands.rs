//! The crate root's `adopt_commands`: the index's commands and the actions they and the
//! configured MCP servers contribute are replaced together.

use flashrail_core::registry::CommandRecord;

use crate::support::core_in;

/// An extension command that acts on files, as an extension's manifest declares it.
pub fn counts_words() -> CommandRecord {
    serde_json::from_value(serde_json::json!({
        "id": "word-count:count",
        "extension": "word-count",
        "extensionTitle": "Word Count",
        "command": "count",
        "title": "Count Words",
        "mode": "no-view",
        "entrypoint": "dist/count.js",
        "manifest": { "actsOn": ["file"] },
    }))
    .expect("a command record")
}

/// A data folder whose preferences configure one MCP server with one file action.
pub fn with_a_server() -> crate::support::DataDir {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "mcp": { "servers": [
            { "name": "notes", "command": "notes-server.exe",
              "actions": [{ "tool": "summarise", "title": "Summarise", "actsOn": ["file"] }] }
        ] } }"#,
    )
    .expect("the preferences are written");
    temp
}

/// The commands land in the index, and both halves of the contributed actions with them.
#[test]
fn replaces_both_halves() {
    let temp = with_a_server();
    let built = core_in(temp.path());
    let core = built.core;

    core.threads.handle().block_on(flashrail_core::adopt_commands(
        core,
        vec![counts_words()],
        Some(flashrail_core::registry::Aliases::new(&[flashrail_core::registry::Alias {
            alias: "wc".into(),
            command: "word-count:count".into(),
        }])),
    ));

    let index = core.registry.index();
    assert_eq!(
        index.commands.iter().map(|one| one.id.as_str()).collect::<Vec<_>>(),
        vec!["word-count:count"]
    );
    assert_eq!(index.aliases.for_command("word-count:count"), Some("wc"));
    assert!(core.actions.get("extension.word-count.count").is_some(), "the extension's action");
    assert!(core.actions.get("mcp.notes.summarise").is_some(), "the server's action");

    // A second adoption with no aliases replaces the commands and keeps the names.
    core.threads
        .handle()
        .block_on(flashrail_core::adopt_commands(core, Vec::new(), None));
    assert!(core.registry.index().commands.is_empty());
    assert_eq!(core.registry.index().aliases.for_command("word-count:count"), Some("wc"));
    assert!(
        core.actions.get("extension.word-count.count").is_none(),
        "an extension no longer indexed contributes nothing"
    );
    assert!(core.actions.get("mcp.notes.summarise").is_some());
}
