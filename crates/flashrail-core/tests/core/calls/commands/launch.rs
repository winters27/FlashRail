//! `commands::launch`: what Enter, the action panel and the query history ask the core.

use flashrail_core::action::{ActionCtx, Capability, Undo};
use flashrail_core::commands::launch::{self, ObjectRef};
use flashrail_core::platform::PlatformCall;

use crate::support::{core_in, EndsHost};

/// A launcher row as the index holds one.
fn row(id: &str, title: &str, mode: &str, entrypoint: &str) -> flashrail_core::registry::CommandRecord {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "extension": "test",
        "extensionTitle": "Test",
        "command": id,
        "title": title,
        "mode": mode,
        "entrypoint": entrypoint,
    }))
    .expect("a command record")
}

/// A piece of loose text, as the window sends a selected row back.
fn text(words: &str) -> ObjectRef {
    ObjectRef {
        id: "words".into(),
        mode: "text".into(),
        target: words.into(),
        title: words.into(),
        address: None,
        program: None,
    }
}

/// Enter runs the row's primary action through the core, counts the choice and learns the query.
#[test]
fn launch_command() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime.block_on(flashrail_core::adopt_commands(
        core,
        vec![row("link:docs", "Quillwort Docs", "url", "https://example.com/quillwort")],
        None,
    ));

    let launched = runtime
        .block_on(launch::launch_command(core, "link:docs".into(), Some("qd".into())))
        .expect("launched");
    assert_eq!(
        (launched.title.as_str(), launched.mode.as_str(), launched.session.as_str()),
        ("Quillwort Docs", "url", "")
    );
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: "https://example.com/quillwort".into(),
            with: None
        }]
    );
    assert_eq!(core.registry.ranking().frecency.recent(1), vec!["link:docs"]);
    assert_eq!(
        runtime.block_on(launch::query_history(core)),
        Ok(vec!["qd".to_string()])
    );
    assert_eq!(
        runtime
            .block_on(launch::launch_command(core, "gone".into(), None))
            .err()
            .as_deref(),
        Some("no such command: gone")
    );
}

/// A use the window opened by itself is counted; a query outside the root list is not recalled.
#[test]
fn record_use() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(launch::record_use(core, "flashrail:clipboard".into(), Some("clip".into()), None)),
        Ok(())
    );
    assert_eq!(
        runtime.block_on(launch::record_use(core, "emoji:tada".into(), Some("tada".into()), Some(false))),
        Ok(())
    );
    let ranking = core.registry.ranking();
    let mut counted = ranking.frecency.recent(2);
    counted.sort_unstable();
    assert_eq!(counted, vec!["emoji:tada", "flashrail:clipboard"]);
    assert_eq!(
        runtime.block_on(launch::query_history(core)),
        Ok(vec!["clip".to_string()])
    );
}

#[test]
fn query_history() {
    record_use();
}

/// The folders beside the thing being moved, never its own; typing narrows them.
#[test]
fn search_destinations() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let work = temp.path().join("work");
    for folder in ["Quillwort", "Bramble"] {
        std::fs::create_dir_all(work.join(folder)).expect("a folder");
    }
    let source = work.join("today.txt");
    std::fs::write(&source, b"x").expect("the file being moved");
    let source = source.to_string_lossy().into_owned();
    let quillwort = work.join("Quillwort").to_string_lossy().into_owned();
    let bramble = work.join("Bramble").to_string_lossy().into_owned();

    let all = runtime
        .block_on(launch::search_destinations(core, String::new(), source.clone()))
        .expect("listed");
    let offered: Vec<&str> = all.iter().map(|one| one.entrypoint.as_str()).collect();
    assert!(offered.contains(&quillwort.as_str()) && offered.contains(&bramble.as_str()), "{offered:?}");
    assert!(!offered.contains(&work.to_string_lossy().as_ref()), "its own folder is offered");

    let typed = runtime
        .block_on(launch::search_destinations(core, "quill".into(), source))
        .expect("listed");
    assert_eq!(
        typed.iter().map(|one| one.entrypoint.as_str()).collect::<Vec<_>>(),
        vec![quillwort.as_str()]
    );
}

/// Nothing to read without a picture in the history; a picture with no words says so.
#[test]
fn extract_text_from_last_image() {
    use flashrail_core::clipboard::kind::Kind;
    use flashrail_core::clipboard::store::Recording;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(launch::extract_text_from_last_image(core)),
        Err("nothing has been copied as a picture yet".to_string())
    );

    let store = core.clipboard_history.as_ref().expect("the history opens").store();
    let id = store
        .record(Recording {
            hash: "picture",
            kind: Kind::Image,
            text: "",
            html: None,
            app: None,
            app_path: None,
            bytes: 0,
            now: 1_700_000_000,
        })
        .expect("a row");
    let png = flashrail_core::capture::Shot {
        pixels: [255, 255, 255, 255].repeat(64 * 32),
        width: 64,
        height: 32,
    }
    .to_png()
    .expect("a PNG");
    store.put_blob(id, &png).expect("its picture");
    drop(store);

    assert_eq!(
        runtime.block_on(launch::extract_text_from_last_image(core)),
        Ok("No text in that picture".to_string())
    );
    assert!(built.platform.calls().is_empty(), "nothing was copied");
}

/// The panel for a row lists what its kind accepts with the keys bound; a mode alone lists the same.
#[test]
fn actions_for() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    let for_row = runtime
        .block_on(launch::actions_for(core, "text".into(), Some(text("hello"))))
        .expect("described");
    let for_kind = runtime
        .block_on(launch::actions_for(core, "text".into(), None))
        .expect("described");
    let ids = |found: &[flashrail_core::action::ActionInfo]| -> Vec<String> {
        found.iter().map(|one| one.id.clone()).collect()
    };
    assert!(ids(&for_row).iter().any(|id| id == "flashrail.clipboard.copy"), "{:?}", ids(&for_row));
    assert_eq!(ids(&for_row), ids(&for_kind));
    assert_eq!(
        runtime.block_on(launch::actions_for(core, "no such mode".into(), None)).map(|found| found.len()),
        Ok(0)
    );
}

/// The footer's words for a row whose Enter runs its kind's bound action name that action: for
/// every such mode, the words start with the title of the action bound to Enter for it
/// (CHECK-DELTA-DIFF-CE M2).
#[test]
fn the_footer_names_the_action_bound_to_enter_for_each_kind() {
    use flashrail_core::launcher::footer::kind_primary_words;
    use flashrail_core::launcher::rows::{enter, Enter, Row};
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    for mode in ["note", "reminder", "font", "display-mode"] {
        let row = Row {
            id: format!("{mode}:x"),
            mode: mode.to_string(),
            ..Row::default()
        };
        assert_eq!(enter(&row), Enter::KindPrimary, "{mode}");
        let primary = runtime
            .block_on(launch::actions_for(core, mode.into(), None))
            .expect("described")
            .into_iter()
            .find(|one| one.primary)
            .unwrap_or_else(|| panic!("nothing is bound to Enter for {mode}"));
        let words = kind_primary_words(mode).unwrap_or_else(|| panic!("no words for {mode}"));
        assert!(
            words.starts_with(&primary.title),
            "{mode}: the footer says {words:?}, Enter runs {:?}",
            primary.title
        );
    }
}

/// An action runs on the object the window sent; its undo puts the clipboard back.
#[test]
fn run_action() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    built.platform.copy_elsewhere(Some("what was there"));

    let outcome = runtime
        .block_on(launch::run_action(core, "flashrail.clipboard.copy".into(), text("the words"), None))
        .expect("copied");
    assert_eq!(outcome.message, "Copied");
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("the words"));
    assert_eq!(
        outcome.undo,
        Some(Undo::RestoreClipboard {
            text: "what was there".into()
        })
    );

    assert_eq!(
        runtime
            .block_on(launch::run_action(core, "flashrail.nothing".into(), text("x"), None))
            .err()
            .as_deref(),
        Some("no such action: flashrail.nothing")
    );
    let app = ObjectRef {
        id: "app:quill".into(),
        mode: "app".into(),
        target: r"C:\Quill\quill.exe".into(),
        title: "Quill".into(),
        address: None,
        program: None,
    };
    assert_eq!(
        runtime
            .block_on(launch::run_action(core, "flashrail.clipboard.copy".into(), app, None))
            .err()
            .as_deref(),
        Some("Copy cannot be done to Quill")
    );
}

/// Undoing a copy puts back what the clipboard held before it.
#[test]
fn undo_action() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    built.platform.copy_elsewhere(Some("the words"));

    runtime
        .block_on(launch::undo_action(
            core,
            Undo::RestoreClipboard {
                text: "what was there".into(),
            },
        ))
        .expect("undone");
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("what was there"));
}

/// A built-in is done for a running extension that holds what it needs, and for nothing else.
#[test]
fn perform_builtin() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let props = |content: serde_json::Value| content;

    assert_eq!(
        core.threads.handle().block_on(launch::perform_builtin(
            core,
            "no session".into(),
            "Action.CopyToClipboard".into(),
            props(serde_json::json!({ "content": "hello" })),
        )),
        Err("that action does not belong to a running extension".to_string())
    );

    core.grants.grant(
        core,
        "launch-builtins",
        &[Capability::ClipboardWrite, Capability::ProcessLaunch, Capability::InputInjection],
    );
    let opened = crate::support::within(
        core,
        "the command to open",
        flashrail_core::actions::open_extension_command(
            &ActionCtx::new(core),
            &crate::support::fixture_command("list-command.js", "launch-builtins"),
            "Launch Builtins",
            None,
        ),
    )
    .expect("the command opens");
    let _ends = EndsHost(core);
    let session = opened.session.expect("a running command");
    let perform = |tag: &str, props: serde_json::Value| {
        crate::support::within(
            core,
            tag,
            launch::perform_builtin(core, session.clone(), tag.into(), props),
        )
    };

    assert_eq!(
        perform("Action.CopyToClipboard", serde_json::json!({ "content": { "text": "hello" } })),
        Ok("Copied".to_string())
    );
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("hello"));
    assert_eq!(
        perform("Action.OpenInBrowser", serde_json::json!({ "url": "https://example.com/quillwort" })),
        Ok("Opened".to_string())
    );
    assert_eq!(
        perform("Action.Nope", serde_json::json!({})),
        Err("Action.Nope is not a built-in Flashrail can perform".to_string())
    );
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::SetClipboardText("hello".into()),
            PlatformCall::Open {
                target: "https://example.com/quillwort".into(),
                with: None
            },
        ]
    );
}
