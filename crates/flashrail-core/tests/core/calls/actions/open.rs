//! The shipped actions that open an address hand it to the core's platform, then step aside.

use flashrail_core::action::ActionCtx;
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::platform::PlatformCall;
use flashrail_core::presenter::{Call, Dismiss};

use crate::support::core_in;

fn run(built: &crate::support::Built, id: &str, object: &Object) -> Result<String, String> {
    let registry = flashrail_core::actions::builtins();
    let action = registry.get(id).expect("the action is shipped");
    let ctx = ActionCtx::new(built.core);
    built
        .core
        .threads
        .handle()
        .block_on(registry.perform(&ctx, action.as_ref(), object))
        .map(|outcome| outcome.message)
}

/// A web search opens the engine the core's preferences name, with the words in it.
#[test]
fn search_web() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "webSearch": { "customUrl": "https://search.example.org/?q={query}" } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let words = Object {
        kind: ObjectKind::Search,
        id: "search".into(),
        target: "flashrail".into(),
        title: "Search for flashrail".into(),
        mode: "test".into(),
    };

    assert_eq!(run(&built, "flashrail.searchWeb", &words), Ok("Searched for flashrail".to_string()));
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: "https://search.example.org/?q=flashrail".into(),
            with: None
        }]
    );
    assert!(built.shell.calls().contains(&Call::Dismiss(Dismiss::Restore)));
}

/// An address is opened as it is, and the launcher goes away.
#[test]
fn open_url() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let page = Object {
        kind: ObjectKind::Url,
        id: "page".into(),
        target: "https://example.com/page".into(),
        title: "Example".into(),
        mode: "test".into(),
    };

    assert!(run(&built, "flashrail.openUrl", &page).is_ok());
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: "https://example.com/page".into(),
            with: None
        }]
    );
    assert!(built.shell.calls().contains(&Call::Dismiss(Dismiss::Restore)));

    let refused = Object {
        target: "file:///C:/Windows/System32/calc.exe".into(),
        ..page
    };
    assert!(run(&built, "flashrail.openUrl", &refused).is_err());
    assert_eq!(built.platform.calls().len(), 1, "a refused address is never handed over");
}

/// A file is opened through the platform, as the shell would open it.
#[test]
fn launch() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let file = temp.path().join("notes.txt");
    std::fs::write(&file, b"x").expect("the file is written");
    let file = file.to_string_lossy().into_owned();

    assert_eq!(
        run(
            &built,
            "flashrail.launch",
            &Object {
                kind: ObjectKind::File,
                id: file.clone(),
                target: file.clone(),
                title: "notes.txt".into(),
                mode: "test".into(),
            },
        ),
        Ok("Opened notes.txt".to_string())
    );
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: file,
            with: None
        }]
    );
}

/// A file is looked up by its SHA-256 alone.
#[test]
fn look_up_file() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let file = temp.path().join("hello.txt");
    std::fs::write(&file, b"hello").expect("the file is written");

    run(
        &built,
        "flashrail.file.lookUp",
        &Object {
            kind: ObjectKind::File,
            id: "hello".into(),
            target: file.to_string_lossy().into_owned(),
            title: "hello.txt".into(),
            mode: "test".into(),
        },
    )
    .expect("the look-up opens");

    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: "https://www.virustotal.com/gui/file/2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824".into(),
            with: None
        }]
    );
}
