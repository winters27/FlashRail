//! `commands::diagnostics`: what the About and Advanced panels report, read from the core.

use sill_core::registry::CommandRecord;

use crate::support::{core_in, fixture_command};

fn app(title: &str) -> CommandRecord {
    serde_json::from_value(serde_json::json!({
        "id": format!("apps:{title}"),
        "extension": "apps",
        "extensionTitle": "Applications",
        "command": title,
        "title": title,
        "mode": "app",
        "entrypoint": format!(r"C:\Programs\{title}.exe"),
    }))
    .expect("a command record")
}

/// The version, the data folder, what the index holds by source and by extension, and the machine's Node.
#[test]
fn gather() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    core.registry.update_index(|index| {
        index.commands.push(app("Paint"));
        index.commands.push(app("Notepad"));
        index.commands.push(fixture_command("list-command.js", "fixture"));
    });

    let said = serde_json::to_value(sill_core::commands::diagnostics::gather(core))
        .expect("the reading is JSON");

    assert_eq!(said["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(said["dataDir"], temp.path().to_string_lossy().as_ref());
    assert_eq!(said["indexedCommands"], 3);
    assert_eq!(said["launchedEntries"], 0, "nothing has been launched in a new data folder");
    assert_eq!(
        said["extensions"],
        serde_json::json!([{ "id": "fixture", "title": "fixture", "commands": 1 }]),
        "the extensions are the index's own, not its applications"
    );
    let by_source = said["bySource"].as_array().expect("a count per source");
    assert!(
        by_source.contains(&serde_json::json!({ "mode": "app", "count": 2 })),
        "the applications are counted as one source: {by_source:?}"
    );
    assert_eq!(said["nodeInstalled"], true, "the runtime the repository fetched is found");
    assert_eq!(
        said["keyboardHookInstalled"], false,
        "the hook is a fact about the machine, and a built core has not installed it"
    );
}
