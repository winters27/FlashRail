//! `ai::tools`: what the model is allowed to read, asked through the approval card.

use serde_json::{json, Value};
use flashrail_core::platform::{FakeScreen, PlatformCall};

use crate::support::core_in;

/// Runs `asking` on the core's runtime and answers the card it raises with `allowed`.
fn answered<F>(core: &'static flashrail_core::core::Core, allowed: bool, asking: F) -> F::Output
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let running = core.threads.handle().spawn(asking);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let card = loop {
        if let Some(card) = core.approval.outstanding() {
            break card;
        }
        assert!(std::time::Instant::now() < deadline, "no card was raised");
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    core.approval.decide(&card.id, allowed);
    core.threads.handle().block_on(running).expect("the asking ran")
}

/// A yes lets the reading go ahead; a no answers with the refusal the model is shown.
#[test]
fn ask() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let yes = answered(
        core,
        true,
        flashrail_core::ai::tools::ask(core, "Read a file", r"C:\outside\a.txt", "your files"),
    );
    assert_eq!(yes, None);

    let no = answered(
        core,
        false,
        flashrail_core::ai::tools::ask(core, "Read a file", r"C:\outside\a.txt", "your files"),
    );
    assert_eq!(
        no,
        Some(json!({
            "refused": true,
            "note": "They said no to Read a file. Do not ask for it again.",
        }))
    );
}

/// With no screen there is nothing to ask about; a refused card reads
/// nothing; private mode refuses after a yes, before the screen is read.
#[test]
fn read_screen() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let none = core
        .threads
        .handle()
        .block_on(flashrail_core::ai::tools::read_screen(core, &json!({})));
    assert_eq!(none, json!({ "error": "No screens were found." }));
    assert!(core.approval.outstanding().is_none(), "nothing was asked");

    built.platform.set_screen(FakeScreen {
        area: (0, 0, 4, 2),
        bgra: [0, 0, 0, 255],
    });
    let refused: Value = answered(core, false, async move {
        flashrail_core::ai::tools::read_screen(core, &json!({})).await
    });
    assert_eq!(
        refused,
        json!({
            "refused": true,
            "note": "They said no to Read the screen. Do not ask for it again.",
        })
    );

    core.privacy.set(true);
    let private: Value = answered(core, true, async move {
        flashrail_core::ai::tools::read_screen(core, &json!({})).await
    });
    assert_eq!(
        private,
        json!({ "error": "Private mode is on, so Flashrail is not capturing the screen." })
    );
    assert!(
        !built
            .platform
            .calls()
            .iter()
            .any(|call| matches!(call, PlatformCall::CaptureRegion(_))),
        "the screen was never read"
    );
}

/// The radios come from the core's reading of the switches, not a second one.
#[test]
fn system_state() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    // The reading the core holds for its second; the tool must answer from it.
    built.core.fresh_live.get(|| flashrail_core::system::Live {
        muted: false,
        dark: false,
        wifi: Some(true),
        bluetooth: Some(false),
        output: String::new(),
    });

    let state = flashrail_core::ai::tools::system_state(built.core);

    assert_eq!(state["wifi_on"], json!(true));
    assert_eq!(state["bluetooth_on"], json!(false));
    for key in [
        "volume_percent",
        "muted",
        "dark_mode",
        "drives",
        "memory",
        "power",
        "cpu_cores",
        "uptime_seconds",
        "displays",
        "local_ip",
    ] {
        assert!(state.get(key).is_some(), "{key} is said");
    }
    assert!(state["cpu_cores"].as_u64().unwrap_or(0) >= 1);
    assert!(state["drives"].is_array());
    assert!(state["displays"].is_array());
}

/// A data folder whose preferences ask for no Windows Hello prompt and name no hotkey.
fn without_hello() -> crate::support::DataDir {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "ai": { "helloForHeavyActions": false },
             "hotkey": { "open": [], "switcher": "", "capture": "", "captureScreen": "" } }"#,
    )
    .expect("the preferences are written");
    temp
}

/// Hello is wanted unless the preferences the core read say otherwise.
#[test]
fn hello_wanted() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert!(core.threads.handle().block_on(flashrail_core::ai::tools::hello_wanted(core)));

    let off = without_hello();
    let core = core_in(off.path()).core;
    assert!(!core.threads.handle().block_on(flashrail_core::ai::tools::hello_wanted(core)));
}

/// What reads or copies runs straight away; what opens something waits on a card, and a no does nothing.
#[test]
fn run_action() {
    use flashrail_core::ai::tools::run_action;

    let temp = without_hello();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(run_action(core, "", "x", "text", "")),
        json!({ "error": "Name an action. what_can_be_done lists them." })
    );
    let missing = runtime.block_on(run_action(core, "flashrail.nothing", "x", "text", ""));
    assert_eq!(
        missing["error"],
        json!("Flashrail has no action called flashrail.nothing.")
    );
    let available = missing["available"].as_array().expect("available actions list");
    assert!(
        available
            .iter()
            .any(|one| one["action"] == json!("flashrail.clipboard.copy")
                && one.get("name").is_some()
                && one.get("asks_first").is_some()),
        "unknown action should list available actions: {missing}"
    );

    let wrong_kind = runtime.block_on(run_action(core, "flashrail.file.recycle", "x", "text", ""));
    assert!(
        wrong_kind["error"]
            .as_str()
            .unwrap_or_default()
            .contains("cannot be done to that"),
        "{wrong_kind}"
    );
    assert!(
        wrong_kind["available"]
            .as_array()
            .is_some_and(|list| list.iter().any(|one| one["action"] == json!("flashrail.clipboard.copy"))),
        "incompatible action should list available actions: {wrong_kind}"
    );

    let unknown_on_file = runtime.block_on(run_action(core, "delete_file", r"C:\tmp\a.txt", "file", ""));
    assert!(
        unknown_on_file["available"]
            .as_array()
            .is_some_and(|list| list.iter().any(|one| one["action"] == json!("flashrail.file.recycle"))),
        "unknown file action should surface flashrail.file.recycle: {unknown_on_file}"
    );

    let copied = runtime.block_on(run_action(core, "flashrail.clipboard.copy", "hello there", "text", ""));
    assert_eq!(copied["done"], json!(true), "{copied}");
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("hello there"));
    assert_eq!(core.approval.outstanding(), None, "a copy raises no card");

    let url = "https://example.com/quillwort";
    let refused = answered(core, false, run_action(core, "flashrail.openUrl", url, "url", ""));
    assert_eq!(refused["refused"], json!(true), "{refused}");
    assert!(
        !built.platform.calls().iter().any(|call| matches!(call, PlatformCall::Open { .. })),
        "a no opened something"
    );
    let opened = answered(core, true, run_action(core, "flashrail.openUrl", url, "url", ""));
    assert_eq!(opened["done"], json!(true), "{opened}");
    assert!(built.platform.calls().contains(&PlatformCall::Open {
        target: url.to_string(),
        with: None
    }));
}

/// One tool, run the way the model runs it.
fn tool(core: &'static flashrail_core::core::Core, name: &'static str, args: Value) -> impl std::future::Future<Output = Value> + Send + 'static {
    async move { flashrail_core::ai::tools::run(core, name, &args).await }
}

/// Nothing to look for says so; a row the index holds is found by its name.
#[test]
fn search_flashrail() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let runtime = core.threads.handle();
    assert_eq!(
        runtime.block_on(tool(core, "search_flashrail", json!({ "query": "" }))),
        json!({ "error": "Give it something to search for." })
    );

    let row: flashrail_core::registry::CommandRecord = serde_json::from_value(json!({
        "id": "test:quillwort",
        "extension": "test",
        "extensionTitle": "Test",
        "command": "quillwort",
        "title": "Quillwort Notes",
        "mode": "view",
        "entrypoint": "quillwort.js",
    }))
    .expect("a command record");
    runtime.block_on(flashrail_core::adopt_commands(core, vec![row], None));

    let found = runtime.block_on(tool(core, "search_flashrail", json!({ "query": "quillwort" })));
    assert_eq!(found["results"][0]["name"], json!("Quillwort Notes"), "{found}");
}

/// The history is read only after a yes on the card, and only what matches.
#[test]
fn read_clipboard() {
    use flashrail_core::clipboard::kind::Kind;
    use flashrail_core::clipboard::store::Recording;

    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let store = core.clipboard_history.as_ref().expect("the history opens").store();
    for (hash, text) in [("one", "quillwort and moss"), ("two", "something else")] {
        store
            .record(Recording {
                hash,
                kind: Kind::Text,
                text,
                html: None,
                app: None,
                app_path: None,
                bytes: 0,
                now: 1_700_000_000,
            })
            .expect("a row");
    }
    drop(store);
    let asking = || tool(core, "read_clipboard", json!({ "query": "quillwort" }));

    assert_eq!(
        answered(core, false, asking()),
        json!({
            "refused": true,
            "note": "They said no to Read the clipboard history. Do not ask for it again.",
        })
    );
    let read = answered(core, true, asking());
    assert_eq!(read["found"], json!(1), "{read}");
    assert_eq!(read["entries"][0]["text"], json!("quillwort and moss"));
}

/// The actions a kind accepts, and which of them ask first.
#[test]
fn what_can_be_done() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let done = core.threads.handle().block_on(tool(
        core,
        "what_can_be_done",
        json!({ "target": "hello", "kind": "text" }),
    ));
    assert_eq!(done["kind"], json!("text"), "{done}");
    let copy = done["actions"]
        .as_array()
        .expect("a list")
        .iter()
        .find(|one| one["action"] == json!("flashrail.clipboard.copy"))
        .expect("copying is one");
    assert_eq!(copy["asks_first"], json!(false));
}

/// Running processes are listed without errors and respect the requested cap.
#[test]
fn list_processes() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let out = core.threads.handle().block_on(tool(
        core,
        "list_processes",
        json!({ "limit": 5, "sort": "memory" }),
    ));
    assert!(out.get("error").is_none(), "{out}");
    let list = out["processes"].as_array().expect("processes list");
    assert!(list.len() <= 5, "{out}");
    #[cfg(windows)]
    assert!(!list.is_empty(), "expected at least one running process: {out}");
}
