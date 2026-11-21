//! `commands::store`: browsing, preparing, installing and managing extensions.
//!
//! The catalogue is a fresh copy written where the core keeps it before the
//! core is built, so every read that does not refresh is answered with no
//! server at all; a refresh is answered by a server on 127.0.0.1. Nothing
//! reaches Raycast or GitHub, and nothing is downloaded or built: every
//! install stops at a refusal before the network.

use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::action::Capability;
use flashrail_core::commands::store::{self as commands, ExtensionPreference, Installed, InstalledCommand, Pinned};
use flashrail_core::core::Core;
use flashrail_core::store::catalog::{self, Catalog};
use flashrail_core::store::{self, Origin, Query, Staging};

use crate::support::{core_in, json_ok, serving, within};

fn catalog() -> Arc<Catalog> {
    Arc::new(Catalog {
        format: 1,
        fetched_at: 1_700_000_000,
        listings: Vec::new(),
    })
}

/// Seconds since the epoch.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock after 1970")
        .as_secs() as i64
}

/// One listing as the store's index writes it, for Windows, with one view command.
fn raw(name: &str, revision: &str, downloads: u64, author: Option<&str>) -> serde_json::Value {
    let mut listing = serde_json::json!({
        "name": name,
        "title": name,
        "relative_path": format!("extensions/{}", name.replace(' ', "-")),
        "commit_sha": revision,
        "download_count": downloads,
        "platforms": ["Windows"],
        "commands": [{ "name": "run", "title": "Run", "mode": "view" }],
    });
    if let Some(author) = author {
        listing["author"] = serde_json::json!({ "handle": author });
    }
    listing
}

/// A page of the index holding `listings`.
fn page(listings: Vec<serde_json::Value>) -> String {
    serde_json::json!({ "data": listings }).to_string()
}

/// A catalogue fetched a moment ago, written where the core reads it.
fn shelf(data: &std::path::Path, listings: Vec<serde_json::Value>) {
    catalog::write_cache(
        &catalog::cache_path(data),
        &Catalog {
            format: catalog::FORMAT,
            fetched_at: now(),
            listings: catalog::listings_in(&page(listings)).expect("the listings parse"),
        },
    );
}

/// The installed extensions' index, as an install writes it.
fn indexed(data: &std::path::Path, rows: Vec<serde_json::Value>) {
    let home = store::extensions_home(data);
    std::fs::create_dir_all(&home).expect("the extensions folder");
    std::fs::write(store::index_file(&home), serde_json::to_string(&rows).unwrap()).expect("the index");
}

/// One row of that index.
fn row(extension: &str, command: &str, mode: &str) -> serde_json::Value {
    serde_json::json!({
        "id": format!("{extension}:{command}"),
        "extension": extension,
        "extensionTitle": extension,
        "command": command,
        "title": "Run",
        "mode": mode,
        "entrypoint": format!("{command}.js"),
    })
}

/// Installs `directory` from the store at `revision`.
fn from_store(data: &std::path::Path, directory: &str, revision: &str, at: i64) {
    store::write_origin(
        &store::extensions_home(data),
        directory,
        &Origin::store(directory, &format!("extensions/{directory}"), "ada", revision, Vec::new(), at),
    )
    .expect("the origin is written");
}

/// Every scan's count from now on, so a case can wait for the scan a removal ends with.
fn scanned(core: &'static Core) -> (flashrail_core::bus::Subscription, std::sync::mpsc::Receiver<usize>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let subscription = core.bus.subscribe::<flashrail_core::RegistryUpdated>(move |total| {
        let _ = tx.lock().unwrap().send(*total);
    });
    (subscription, rx)
}

/// One timer at a time, and a catalogue nobody reaches for is let go once it has sat idle.
#[test]
fn start_idle_watchdog() {
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;

    core.store.hold(catalog());
    assert!(
        commands::start_idle_watchdog(core),
        "the first catalogue held starts the timer"
    );
    assert!(
        !commands::start_idle_watchdog(core),
        "a second open starts no second timer"
    );
    assert!(core.store.held().is_some(), "a catalogue just held is kept for five minutes");
}

/// The same timer, looking every 20 ms and letting go after 100 ms of nobody reaching.
#[test]
fn start_idle_watchdog_lets_go_when_idle() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    core.store.hold(catalog());
    assert!(commands::watch_idle(
        core,
        Duration::from_millis(20),
        Duration::from_millis(100)
    ));

    let deadline = Instant::now() + Duration::from_secs(10);
    while core.store.idle_for().is_some() {
        assert!(Instant::now() < deadline, "the idle catalogue was never let go");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(core.store.held().is_none(), "the catalogue is gone");
    assert!(
        commands::watch_idle(core, Duration::from_millis(20), Duration::from_millis(100)),
        "the ended timer can be started again"
    );
}

/// The idle watch lets go only of a catalogue nothing reached for within the timeout, deciding
/// and letting go in one step: one reached for since stays held.
#[test]
fn start_idle_watchdog_keeps_a_catalogue_reached_for() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    core.store.hold(catalog());
    assert_eq!(
        core.store.forget_if_idle(Duration::from_secs(3_600)),
        None,
        "a catalogue just reached for was let go"
    );
    assert!(core.store.held().is_some(), "the catalogue is kept");
    assert!(
        core.store.forget_if_idle(Duration::ZERO).is_some(),
        "an idle catalogue is let go"
    );
    assert!(core.store.held().is_none(), "the catalogue is gone");
    assert_eq!(core.store.forget_if_idle(Duration::ZERO), None, "nothing is left to let go");
}

/// One screen: the catalogue by downloads, what is installed and behind, and a folder install the index does not carry.
#[test]
fn store_browse() {
    let temp = crate::support::data_dir();
    shelf(
        temp.path(),
        vec![raw("alpha", "aaa2", 10, Some("ada")), raw("beta", "bbb1", 5, Some("ada"))],
    );
    from_store(temp.path(), "alpha", "aaa1", 1_700_000_000);
    store::write_origin(&store::extensions_home(temp.path()), "mine", &Origin::folder(temp.path(), 1))
        .expect("a folder install");
    indexed(temp.path(), vec![row("mine", "run", "view")]);
    let core = core_in(temp.path()).core;

    let browse = within(core, "the browse", commands::store_browse(core, Query::default(), false))
        .expect("the store opens from the copy on disk");

    let names: Vec<&str> = browse.rows.iter().map(|it| it.name.as_str()).collect();
    assert_eq!(names, vec!["alpha", "beta", "mine"]);
    assert_eq!(
        browse.rows[0].installed,
        Some(store::Installed {
            revision: "aaa1".to_string(),
            source: "store".to_string(),
            outdated: true
        })
    );
    assert_eq!(browse.rows[1].installed, None);
    assert!(browse.rows[2].native, "the folder install is here because it is installed");
    assert_eq!((browse.total, browse.matched, browse.updates), (2, 3, 1));
    assert!(core.store.held().is_some(), "the store holds the catalogue it opened");
}

/// A refresh reads the index page by page until an empty one, and keeps what it read.
#[test]
fn store_browse_at() {
    let temp = crate::support::data_dir();
    shelf(temp.path(), vec![raw("alpha", "aaa1", 10, Some("ada"))]);
    let core = core_in(temp.path()).core;

    let (port, server) = serving(vec![
        json_ok(&page(vec![raw("gamma", "ggg1", 3, Some("ada"))])),
        json_ok(&page(Vec::new())),
    ]);
    let browse = within(
        core,
        "the refresh",
        commands::store_browse_at(core, Query::default(), true, &format!("http://127.0.0.1:{port}/index")),
    )
    .expect("the refresh");

    assert_eq!(
        server.join().unwrap(),
        vec![
            "GET /index?per_page=500&page=1 HTTP/1.1",
            "GET /index?per_page=500&page=2 HTTP/1.1"
        ]
    );
    let names: Vec<&str> = browse.rows.iter().map(|it| it.name.as_str()).collect();
    assert_eq!(names, vec!["gamma"]);
    let kept = catalog::read_cache(&catalog::cache_path(temp.path())).expect("kept");
    assert_eq!(kept.listings.len(), 1);
}

/// Pictures already fetched come back as they were; a name the catalogue lacks, or one with no author, has none.
#[test]
fn store_gallery() {
    let temp = crate::support::data_dir();
    shelf(
        temp.path(),
        vec![raw("pictures", "ppp1", 1, Some("ada")), raw("anonymous", "nnn1", 1, None)],
    );
    let core = core_in(temp.path()).core;
    let shots = vec!["https://files.example.org/one.png".to_string()];
    core.store.remember_gallery("pictures", shots.clone());

    assert_eq!(within(core, "a known gallery", commands::store_gallery(core, "pictures".into())), Ok(shots));
    assert_eq!(within(core, "no author", commands::store_gallery(core, "anonymous".into())), Ok(Vec::new()));
    assert_eq!(within(core, "not listed", commands::store_gallery(core, "nowhere".into())), Ok(Vec::new()));
}

/// Leaving the store parks the catalogue rather than dropping it.
#[test]
fn store_close() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    core.store.hold(catalog());

    assert_eq!(within(core, "the close", commands::store_close()), Ok(()));
    assert!(core.store.held().is_some(), "still held for the idle timer to decide");
}

/// Refused for a name not listed, while an update holds the staging folder, and for a name that cannot be a folder; the turn is given back.
#[test]
fn store_prepare() {
    let temp = crate::support::data_dir();
    shelf(temp.path(), vec![raw("odd name", "ooo1", 1, Some("ada"))]);
    let core = core_in(temp.path()).core;
    let prepare = |name: &str| within(core, "the prepare", commands::store_prepare(core, name.to_string())).err();

    assert_eq!(prepare("nowhere"), Some("the store has no extension called nowhere".to_string()));

    core.store.hold_staging(Staging::Background).expect("an update's turn");
    assert_eq!(prepare("odd name"), Some("Flashrail is updating extensions. Try again in a moment.".to_string()));
    core.store.release_staging(Staging::Background);

    assert_eq!(prepare("odd name"), Some("odd name is not a name this can install".to_string()));
    assert_eq!(core.store.hold_staging(Staging::Background), Ok(()), "a failed fetch gives the turn back");
    assert!(!store::install::staging_home(temp.path()).exists(), "nothing was staged");
}

/// A name that cannot be a folder is refused before anything is built.
#[test]
fn store_install() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let refused = within(core, "the install", commands::store_install(core, "not/a/name".into())).err();

    assert_eq!(refused, Some("not/a/name is not a name this can install".to_string()));
    assert!(!store::extensions_home(temp.path()).join("not").exists(), "nothing was installed");
}

/// However an install ends, the person's turn with the staging folder ends with it.
#[test]
fn drop() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    core.store.hold_staging(Staging::Person).expect("the person's turn");

    let ended = within(core, "the install", commands::store_install(core, "not/a/name".into()));

    assert!(ended.is_err());
    assert_eq!(core.store.hold_staging(Staging::Background), Ok(()), "the turn was given back");
}

/// A prepared install nobody accepted is thrown away, and the turn ends.
#[test]
fn store_discard() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let staged = store::install::staging_home(temp.path()).join("alpha");
    std::fs::create_dir_all(&staged).expect("a staged install");
    std::fs::write(staged.join("package.json"), "{}").expect("its manifest");
    core.store.hold_staging(Staging::Person).expect("the person's turn");

    assert_eq!(within(core, "the discard", commands::store_discard(core)), Ok(()));

    assert!(!store::install::staging_home(temp.path()).exists(), "the staging folder is gone");
    assert_eq!(core.store.hold_staging(Staging::Background), Ok(()), "the turn was given back");
}

/// Removing takes the folder and the grants, says which of the two happened, and rescans.
#[test]
fn store_uninstall() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    from_store(temp.path(), "alpha", "aaa1", 1);
    let core = core_in(temp.path()).core;
    core.grants.grant(core, "alpha", &[Capability::Network]);
    let (_scanning, scans) = scanned(core);

    assert_eq!(
        within(core, "the removal", commands::store_uninstall(core, "alpha".into())),
        Ok("Removed alpha".to_string())
    );
    assert_eq!(
        within(core, "a second removal", commands::store_uninstall(core, "ghost".into())),
        Ok("ghost was not installed".to_string())
    );

    assert!(!store::extensions_home(temp.path()).join("alpha").exists(), "its folder is gone");
    assert_eq!(core.grants.held("alpha"), Vec::new(), "and what it was allowed");
    for _ in 0..2 {
        scans.recv_timeout(Duration::from_secs(120)).expect("each removal rescans");
    }
}

/// Each installed extension with its commands, its provenance and what it may reach, from files alone.
#[test]
fn installed_extensions() {
    let temp = crate::support::data_dir();
    from_store(temp.path(), "alpha", "aaa1", 1_700_000_000);
    let mut run = row("alpha", "run", "view");
    run["icon"] = serde_json::json!("alpha.png");
    indexed(
        temp.path(),
        vec![run, row("alpha", "menu", "menu-bar"), row("Calculator", "open", "app")],
    );
    let core = core_in(temp.path()).core;
    core.grants.grant(core, "alpha", &[Capability::ClipboardRead]);

    let mut found = within(core, "the list", commands::installed_extensions(core)).expect("read");

    assert_eq!(found.len(), 1, "an application row is not an extension");
    let permissions = std::mem::take(&mut found[0].permissions);
    assert_eq!(
        found.remove(0),
        Installed {
            extension: "alpha".into(),
            title: "alpha".into(),
            icon: Some("alpha.png".into()),
            commands: vec![
                InstalledCommand {
                    id: "alpha:run".into(),
                    title: "Run".into(),
                    subtitle: String::new(),
                    mode: "view".into(),
                    runnable: true
                },
                InstalledCommand {
                    id: "alpha:menu".into(),
                    title: "Run".into(),
                    subtitle: String::new(),
                    mode: "menu-bar".into(),
                    runnable: false
                },
            ],
            source: "store".into(),
            revision: "aaa1".into(),
            path: "extensions/alpha".into(),
            installed_at: 1_700_000_000,
            permissions: Vec::new(),
        }
    );
    let granted: Vec<Capability> = permissions.iter().filter(|it| it.granted).map(|it| it.capability).collect();
    assert_eq!(granted, vec![Capability::ClipboardRead]);
    assert!(permissions.iter().any(|it| it.capability == Capability::Network), "the ungranted are offered too");
}

/// alpha's two settings: an API key for the whole extension and a page size of its one command.
fn with_settings(data: &std::path::Path) {
    let mut run = row("alpha", "run", "view");
    run["preferences"] = serde_json::json!({ "pageSize": "20" });
    run["manifest"] = serde_json::json!({
        "preferences": [
            { "name": "apiKey", "type": "password", "title": "API key", "required": true },
            { "name": "pageSize", "type": "textfield", "title": "Page size", "default": "20" }
        ],
        "own": ["pageSize"]
    });
    indexed(data, vec![run]);
}

/// A set secret is reported as set, never as itself; an unset command setting answers its default.
#[test]
fn extension_preferences() {
    let temp = crate::support::data_dir();
    with_settings(temp.path());
    let core = core_in(temp.path()).core;
    within(
        core,
        "the key is set",
        commands::set_extension_preference(core, "alpha".into(), String::new(), "apiKey".into(), "s3cret".into()),
    )
    .expect("set");

    let rows = within(core, "the settings", commands::extension_preferences(core, "alpha".into())).expect("read");

    assert_eq!(
        rows,
        vec![
            ExtensionPreference {
                command: String::new(),
                command_title: String::new(),
                name: "apiKey".into(),
                kind: "password".into(),
                title: "API key".into(),
                description: String::new(),
                required: true,
                choices: Vec::new(),
                value: serde_json::Value::Bool(true),
                is_default: false,
            },
            ExtensionPreference {
                command: "run".into(),
                command_title: "Run".into(),
                name: "pageSize".into(),
                kind: "textfield".into(),
                title: "Page size".into(),
                description: String::new(),
                required: false,
                choices: Vec::new(),
                value: "20".into(),
                is_default: true,
            },
        ]
    );
}

/// A setting is written in its own scope, a secret sealed, an empty value unset, and an undeclared one refused.
#[test]
fn set_extension_preference() {
    use flashrail_core::exthost::preferences;

    let temp = crate::support::data_dir();
    with_settings(temp.path());
    let core = core_in(temp.path()).core;
    let set = |command: &str, name: &str, value: &str| {
        within(
            core,
            "the setting",
            commands::set_extension_preference(core, "alpha".into(), command.into(), name.into(), value.into()),
        )
    };

    assert_eq!(set("run", "pageSize", "50"), Ok(()));
    assert_eq!(set("", "apiKey", "s3cret"), Ok(()));
    assert_eq!(set("", "nope", "x"), Err("alpha has no setting called nope".to_string()));

    let held = preferences::load(temp.path());
    let page = held.in_scope(&preferences::command_scope("alpha", "run")).and_then(|it| it.get("pageSize"));
    assert_eq!(page, Some(&serde_json::json!("50")));
    let key = held
        .in_scope(&preferences::extension_scope("alpha"))
        .and_then(|it| it.get("apiKey"))
        .and_then(|it| it.as_str())
        .expect("the key is stored");
    assert!(flashrail_core::secrets::is_sealed(key), "sealed, not {key}");

    assert_eq!(set("run", "pageSize", ""), Ok(()));
    assert_eq!(preferences::load(temp.path()).in_scope(&preferences::command_scope("alpha", "run")), None);
}

/// One permission given from the settings panel is held.
#[test]
fn grant_extension_permission() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert_eq!(
        within(core, "the grant", commands::grant_extension_permission(core, "alpha".into(), Capability::Network)),
        Ok(())
    );
    assert_eq!(core.grants.held("alpha"), vec![Capability::Network]);
}

/// What is installed and where each came from, by name.
#[test]
fn store_pins() {
    let temp = crate::support::data_dir();
    from_store(temp.path(), "beta", "bbb1", 2);
    store::write_origin(&store::extensions_home(temp.path()), "alpha", &Origin::folder(std::path::Path::new("D:/work/alpha"), 1))
        .expect("a folder install");
    let core = core_in(temp.path()).core;

    assert_eq!(
        within(core, "the pins", commands::store_pins(core)),
        Ok(vec![
            Pinned {
                extension: "alpha".into(),
                source: "folder".into(),
                revision: String::new(),
                path: "D:/work/alpha".into(),
                installed_at: 1
            },
            Pinned {
                extension: "beta".into(),
                source: "store".into(),
                revision: "bbb1".into(),
                path: "extensions/beta".into(),
                installed_at: 2
            },
        ])
    );
}

/// This copy can install: it has the Node the extensions run in.
#[test]
fn store_ready() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert_eq!(within(core, "the question", commands::store_ready(core)), Ok(true));
}
