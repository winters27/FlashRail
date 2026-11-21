//! `commands::diagnostics`: what the About and Advanced panels report, read from the core.

use flashrail_core::registry::CommandRecord;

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

    let said = serde_json::to_value(flashrail_core::commands::diagnostics::gather(core))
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

/// The panel's reading is the gatherer's, for the same index.
#[test]
fn diagnostics() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    core.registry.update_index(|index| index.commands.push(app("Paint")));

    let read = core
        .threads
        .handle()
        .block_on(flashrail_core::commands::diagnostics::diagnostics(core))
        .expect("the reading");
    let said = serde_json::to_value(read).expect("JSON");

    assert_eq!(said["indexedCommands"], 1);
    assert_eq!(said["dataDir"], temp.path().to_string_lossy().as_ref());
    assert_eq!(said["version"], env!("CARGO_PKG_VERSION"));
}

/// The bundle is written into the data folder, holds the facts and the core's troubles, and is opened.
#[test]
fn export_diagnostics() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    core.registry.update_index(|index| index.commands.push(app("Paint")));

    let written = core
        .threads
        .handle()
        .block_on(flashrail_core::commands::diagnostics::export_diagnostics(core))
        .expect("the bundle is written");

    let path = std::path::Path::new(&written);
    assert_eq!(path.parent(), Some(temp.path()), "in the data folder");
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("flashrail-diagnostics-") && name.ends_with(".txt"), "{name}");
    let text = std::fs::read_to_string(path).expect("readable");
    assert!(text.contains(env!("CARGO_PKG_VERSION")), "the version is in it");
    assert_eq!(
        built.platform.calls().last(),
        Some(&flashrail_core::platform::PlatformCall::Open {
            target: written.clone(),
            with: None
        }),
        "opened so it can be read before it is sent"
    );
}
