//! `commands::extension_updates`: what is behind, asking the store, and applying.
//!
//! The store is a server on 127.0.0.1 named through `Endpoints`, or a file
//! written before the core is built; nothing here reaches Raycast or GitHub,
//! and nothing is downloaded or built.

use std::sync::{Arc, Mutex};

use flashrail_core::action::ActionCtx;
use flashrail_core::commands::extension_updates::{self as extension_updates, Endpoints, ExtensionUpdatesChanged};
use flashrail_core::core::Core;
use flashrail_core::store::updates::{self, Behind, Doing, Failure, Known, Standing};
use flashrail_core::store::{self, Origin, Staging};

use crate::support::{core_in, fixture_command, json_ok, serving, within, EndsHost};

/// Seconds since the epoch.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock after 1970")
        .as_secs() as i64
}

/// One extension behind, installed in `extension` and published as `listing` by ada.
fn behind(extension: &str, listing: &str, from: &str, to: &str) -> Behind {
    Behind {
        extension: extension.to_string(),
        listing: listing.to_string(),
        author: "ada".to_string(),
        folder: format!("extensions/{listing}"),
        title: extension.to_string(),
        from: from.to_string(),
        to: to.to_string(),
    }
}

/// What was last checked, written where the core reads it before it is built.
fn checked(data: &std::path::Path, checked_at: i64, behind: Vec<Behind>) {
    updates::save(
        data,
        &Known {
            format: 1,
            checked_at,
            behind,
        },
    )
    .expect("the standing is written");
}

/// Installs `directory` as a store extension at `revision`, with an index row titled `title`.
fn installed_from_store(data: &std::path::Path, directory: &str, revision: &str, title: &str) {
    let home = store::extensions_home(data);
    store::write_origin(
        &home,
        directory,
        &Origin::store(directory, &format!("extensions/{directory}"), "ada", revision, Vec::new(), 1_700_000_000),
    )
    .expect("the origin is written");

    let index = store::index_file(&home);
    let mut rows: Vec<serde_json::Value> = std::fs::read_to_string(&index)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    rows.push(serde_json::json!({
        "id": format!("{directory}:run"),
        "extension": directory,
        "extensionTitle": title,
        "command": "run",
        "title": "Run",
        "mode": "view",
        "entrypoint": "run.js",
    }));
    std::fs::write(&index, serde_json::to_string(&rows).unwrap()).expect("the index is written");
}

/// Everything announced on the core's bus from now on.
fn announced(core: &'static Core) -> (flashrail_core::bus::Subscription, Arc<Mutex<Vec<Standing>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let into = seen.clone();
    let subscription = core
        .bus
        .subscribe::<ExtensionUpdatesChanged>(move |standing| into.lock().unwrap().push(standing.clone()));
    (subscription, seen)
}

/// Every scan's count from now on, so a case can wait for the scan a batch ends with.
fn scanned(core: &'static Core) -> (flashrail_core::bus::Subscription, std::sync::mpsc::Receiver<usize>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let subscription = core.bus.subscribe::<flashrail_core::RegistryUpdated>(move |total| {
        let _ = tx.lock().unwrap().send(*total);
    });
    (subscription, rx)
}

/// Every running command of the extension is unloaded, and only of that extension.
#[test]
fn quiesce() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // No host: nothing to put down, and none is started to be told so.
    within(core, "a quiesce with nothing running", extension_updates::quiesce(core, "fixture"));
    assert!(within(core, "the host", flashrail_core::host::running_host(&core.host)).is_none());

    let ctx = ActionCtx::new(core);
    let open = |extension: &str| {
        within(
            core,
            "the command to open",
            flashrail_core::actions::open_extension_command(
                &ctx,
                &fixture_command("list-command.js", extension),
                extension,
                None,
            ),
        )
        .expect("the command opens")
        .session
        .expect("a running command")
    };
    let updated = open("fixture");
    let _ends = EndsHost(core);
    let kept = open("bystander");

    within(core, "the quiesce", extension_updates::quiesce(core, "fixture"));

    let host = within(core, "the host", flashrail_core::host::running_host(&core.host))
        .expect("putting one extension down leaves the host running");
    assert_eq!(host.extension_of(&updated), None, "the extension being updated was put down");
    assert_eq!(host.extension_of(&kept).as_deref(), Some("bystander"), "and nothing else was");
}

/// The standing goes out on the core's bus as it is, every time it is announced.
#[test]
fn announce() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (_listening, seen) = announced(core);

    let checked = Standing {
        asking: vec!["Hacker News".to_string()],
        checked_at: 1_700_000_000,
        ..Standing::default()
    };
    extension_updates::announce(core, checked.clone());
    extension_updates::announce(core, Standing::default());

    assert_eq!(*seen.lock().unwrap(), vec![checked, Standing::default()]);
}

/// A window that has just opened reads what the last run wrote, with no request.
#[test]
fn extension_updates() {
    let temp = crate::support::data_dir();
    checked(temp.path(), 1_700_000_000, vec![behind("alpha", "alpha", "aaa1", "aaa2")]);
    let core = core_in(temp.path()).core;

    let standing = within(core, "the standing", extension_updates::extension_updates(core)).expect("read");
    assert_eq!(
        standing,
        Standing {
            behind: vec![behind("alpha", "alpha", "aaa1", "aaa2")],
            checked_at: 1_700_000_000,
            ..Standing::default()
        }
    );
}

/// An extension updated anywhere leaves the list, on disk too, and the change is announced.
#[test]
fn now_current() {
    let temp = crate::support::data_dir();
    checked(
        temp.path(),
        1_700_000_000,
        vec![behind("alpha", "alpha", "aaa1", "aaa2"), behind("beta", "beta", "bbb1", "bbb2")],
    );
    let core = core_in(temp.path()).core;
    // The launcher has read the row, as it does on every summon.
    within(core, "the standing", extension_updates::extension_updates(core)).expect("read");
    let (_listening, seen) = announced(core);

    extension_updates::now_current(core, "alpha");

    let left = Standing {
        behind: vec![behind("beta", "beta", "bbb1", "bbb2")],
        checked_at: 1_700_000_000,
        ..Standing::default()
    };
    assert_eq!(*seen.lock().unwrap(), vec![left]);
    assert_eq!(
        updates::load(temp.path()).behind,
        vec![behind("beta", "beta", "bbb1", "bbb2")],
        "the file says so too"
    );

    // An install before anything of this run has read the list keeps the rest of it.
    let unread = crate::support::data_dir();
    checked(
        unread.path(),
        1_700_000_000,
        vec![behind("alpha", "alpha", "aaa1", "aaa2"), behind("beta", "beta", "bbb1", "bbb2")],
    );
    let fresh = core_in(unread.path()).core;
    extension_updates::now_current(fresh, "alpha");
    assert_eq!(
        updates::load(unread.path()).behind,
        vec![behind("beta", "beta", "bbb1", "bbb2")],
        "only the one installed left the file"
    );
}

/// Switched off, an unforced check does nothing; forced with nothing from the store, it only notes the time.
#[test]
fn check() {
    let temp = crate::support::data_dir();
    std::fs::write(temp.path().join("preferences.json"), r#"{ "store": { "checkUpdates": false } }"#)
        .expect("the preferences");
    let core = core_in(temp.path()).core;
    let (_listening, seen) = announced(core);

    within(core, "an unforced check", extension_updates::check(core, false));
    assert_eq!(updates::load(temp.path()).checked_at, 0, "switched off, nothing was asked");
    assert!(!updates::cache_path(temp.path()).exists(), "and nothing written");

    // A folder install is not asked about, so nothing here can reach the store.
    store::write_origin(
        &store::extensions_home(temp.path()),
        "mine",
        &Origin::folder(temp.path(), 1_700_000_000),
    )
    .expect("a folder install");
    let before = now();
    within(core, "a forced check", extension_updates::check(core, true));
    let known = updates::load(temp.path());
    assert!(known.checked_at >= before, "the time moved: {}", known.checked_at);
    assert_eq!(known.behind, Vec::new());
    assert_eq!(*seen.lock().unwrap(), Vec::new(), "a check that finds nothing announces nothing");
    assert_eq!(core.extension_updates.read(temp.path()).doing, Doing::Nothing);
}

/// Each store install is asked about by its listing, and the one published anew is behind, by its own title.
#[test]
fn check_at() {
    let temp = crate::support::data_dir();
    installed_from_store(temp.path(), "alpha", "aaa1", "Alpha Tools");
    installed_from_store(temp.path(), "beta", "bbb1", "Beta Tools");
    let core = core_in(temp.path()).core;
    let (_listening, seen) = announced(core);

    let (port, server) = serving(vec![
        json_ok(r#"{"commit_sha":"aaa2"}"#),
        json_ok(r#"{"commit_sha":"bbb1"}"#),
    ]);
    let index = format!("http://127.0.0.1:{port}/index");
    let listings = format!("http://127.0.0.1:{port}/listings");
    within(
        core,
        "the check",
        extension_updates::check_at(core, Endpoints { index: &index, listings: &listings }, true),
    );

    assert_eq!(
        server.join().unwrap(),
        vec!["GET /listings/ada/alpha HTTP/1.1", "GET /listings/ada/beta HTTP/1.1"]
    );
    let alpha = Behind {
        title: "Alpha Tools".to_string(),
        ..behind("alpha", "alpha", "aaa1", "aaa2")
    };
    assert_eq!(updates::load(temp.path()).behind, vec![alpha.clone()]);
    let standing = seen.lock().unwrap().clone();
    assert_eq!(standing.len(), 1, "announced once: {standing:?}");
    assert_eq!(standing[0].behind, vec![alpha]);
    assert_eq!(standing[0].doing, Doing::Nothing);
}

/// The asked are answered out of a refreshed catalogue, which the store then holds and the disk keeps.
#[test]
fn from_catalog() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let page = r#"{"data":[
        {"name":"alpha","title":"Alpha","relative_path":"extensions/alpha","commit_sha":"aaa2",
         "author":{"handle":"ada"},"platforms":["Windows"],"commands":[{"name":"run","title":"Run","mode":"view"}]},
        {"name":"beta","title":"Beta","relative_path":"extensions/beta","commit_sha":"bbb1",
         "author":{"handle":"ada"},"platforms":["Windows"],"commands":[{"name":"run","title":"Run","mode":"view"}]}
    ]}"#;
    let (port, server) = serving(vec![json_ok(page), json_ok(r#"{"data":[]}"#)]);
    let asking = |directory: &str, revision: &str| updates::Askable {
        directory: directory.to_string(),
        listing: directory.to_string(),
        author: "ada".to_string(),
        folder: format!("extensions/{directory}"),
        origin: Origin::store(directory, &format!("extensions/{directory}"), "ada", revision, Vec::new(), 1),
    };

    let found = within(
        core,
        "the catalogue",
        extension_updates::from_catalog(
            core,
            &format!("http://127.0.0.1:{port}/index"),
            &[asking("alpha", "aaa1"), asking("beta", "bbb1")],
        ),
    );

    assert_eq!(found, Ok(vec![behind("alpha", "alpha", "aaa1", "aaa2")]));
    assert_eq!(
        server.join().unwrap(),
        vec![
            "GET /index?per_page=500&page=1 HTTP/1.1",
            "GET /index?per_page=500&page=2 HTTP/1.1"
        ]
    );
    let held = core.store.held().expect("the store holds what was fetched");
    let names: Vec<&str> = held.listings.iter().map(|it| it.name.as_str()).collect();
    assert_eq!(names, vec!["alpha", "beta"]);
    let kept = store::catalog::read_cache(&store::catalog::cache_path(temp.path())).expect("kept on disk");
    assert_eq!(kept.listings.len(), 2);
}

/// One whose name cannot be a folder is refused before anything is fetched or staged.
#[test]
fn apply_one() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let refused = within(
        core,
        "the update",
        extension_updates::apply_one(core, &behind("odd", "not/a/name", "aaa1", "aaa2")),
    );

    assert_eq!(refused, Err("not/a/name is not a name this can install".to_string()));
    assert!(!store::install::staging_home(temp.path()).exists(), "nothing was staged");
}

/// A batch runs on the staging lock, says what failed and why, and gives the lock back.
#[test]
fn apply() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    checked(temp.path(), 1_700_000_000, vec![behind("odd", "not/a/name", "aaa1", "aaa2")]);
    let core = core_in(temp.path()).core;
    let (_listening, seen) = announced(core);

    // Somebody is installing from the store: the batch waits for the next check.
    core.store.hold_staging(Staging::Person).expect("the person's turn");
    within(core, "a deferred batch", extension_updates::apply(core, None));
    let deferred = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(
        deferred.iter().map(|it| it.doing.clone()).collect::<Vec<_>>(),
        vec![Doing::Nothing],
        "a deferred batch says nothing runs, so a row marked running before it lets go"
    );
    assert!(deferred[0].failed.is_empty(), "nothing was tried");
    assert_eq!(core.store.hold_staging(Staging::Background), Err(Staging::Person), "the person still has it");
    core.store.release_staging(Staging::Person);

    let (_scanning, scans) = scanned(core);
    within(core, "the batch", extension_updates::apply(core, None));
    scans
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("the batch ends with one scan");

    let why = "not/a/name is not a name this can install".to_string();
    let standing = seen.lock().unwrap().clone();
    assert_eq!(
        standing.first().map(|it| it.doing.clone()),
        Some(Doing::Applying {
            title: "odd".to_string(),
            done: 1,
            total: 1
        })
    );
    let last = standing.last().expect("the end of the batch is announced");
    assert_eq!(last.doing, Doing::Nothing);
    assert_eq!(last.failed, vec![Failure { title: "odd".to_string(), why }]);
    assert_eq!(last.behind, vec![behind("odd", "not/a/name", "aaa1", "aaa2")], "still behind");
    assert_eq!(core.store.hold_staging(Staging::Background), Ok(()), "the lock was given back");
}

/// A batch ended by a panic out of one of its updates, or dropped unfinished, lets the
/// staging lock go and says once that nothing runs, so a row marked running at the press
/// lets go and the next batch is not refused.
#[test]
fn a_batch_ended_by_a_panic_lets_the_lock_go_and_says_nothing_runs() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (_listening, seen) = announced(core);

    let hold = extension_updates::BatchHold::take(core).expect("the lock is free");
    core.extension_updates.set_doing(Doing::Applying {
        title: "odd".to_string(),
        done: 1,
        total: 1,
    });
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _held = hold;
        panic!("an update panicked");
    }));

    assert!(ended.is_err(), "the panic went through");
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .map(|it| it.doing.clone())
            .collect::<Vec<_>>(),
        vec![Doing::Nothing],
        "the end says once that nothing runs"
    );
    assert_eq!(core.extension_updates.read(temp.path()).doing, Doing::Nothing);
    assert_eq!(core.store.hold_staging(Staging::Person), Ok(()), "the lock was let go");
}

/// Naming an extension that is not behind applies nothing and takes no lock.
#[test]
fn apply_extension_updates() {
    let temp = crate::support::data_dir();
    checked(temp.path(), 1_700_000_000, vec![behind("alpha", "alpha", "aaa1", "aaa2")]);
    let core = core_in(temp.path()).core;
    let (_listening, seen) = announced(core);

    let answered = within(
        core,
        "the press",
        extension_updates::apply_extension_updates(core, Some("beta".to_string())),
    );

    assert_eq!(answered, Ok(()));
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .map(|it| it.doing.clone())
            .collect::<Vec<_>>(),
        vec![Doing::Nothing],
        "nothing to apply still says nothing runs"
    );
    assert_eq!(core.store.hold_staging(Staging::Person), Ok(()), "no batch took the lock");
    assert_eq!(
        core.extension_updates.read(temp.path()).behind,
        vec![behind("alpha", "alpha", "aaa1", "aaa2")]
    );
}

/// An unforced check inside six hours of the last one changes nothing; forced, it asks again.
///
/// Nothing is installed from the store, so even asking again opens no socket:
/// the answer it records is that nothing is behind.
#[test]
fn check_extension_updates() {
    let temp = crate::support::data_dir();
    let now = now();
    checked(temp.path(), now, vec![behind("alpha", "alpha", "aaa1", "aaa2")]);
    let core = core_in(temp.path()).core;
    let (_listening, seen) = announced(core);

    within(core, "the summon's check", extension_updates::check_extension_updates(core, false));
    assert_eq!(
        updates::load(temp.path()),
        Known {
            format: 1,
            checked_at: now,
            behind: vec![behind("alpha", "alpha", "aaa1", "aaa2")]
        },
        "not asked again"
    );
    assert_eq!(*seen.lock().unwrap(), Vec::new());

    within(core, "a forced check", extension_updates::check_extension_updates(core, true));
    assert_eq!(updates::load(temp.path()).behind, Vec::new(), "asked again, and nothing is behind");
    assert_eq!(seen.lock().unwrap().len(), 1, "the list changed, so it was announced");
}
