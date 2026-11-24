//! The shipped actions that read or write the clipboard do it on the core's platform.

use flashrail_core::action::{ActionCtx, Outcome, Undo};
use flashrail_core::clipboard::kind::Kind;
use flashrail_core::clipboard::store::Recording;
use flashrail_core::clipboard::write::{put, Payload, PlatformBoard};
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::platform::{ClipboardImage, PlatformCall};

use crate::support::{core_in, Built};

fn object(kind: ObjectKind, id: &str, target: &str, title: &str) -> Object {
    Object {
        kind,
        id: id.into(),
        target: target.into(),
        title: title.into(),
        mode: "test".into(),
        address: None,
        program: None,
    }
}

/// Runs the shipped action `id` on `object`, on the core's own runtime.
fn run(built: &Built, id: &str, object: &Object) -> Result<Outcome, String> {
    let registry = flashrail_core::actions::builtins();
    let action = registry.get(id).expect("the action is shipped");
    let ctx = ActionCtx::new(built.core);
    built
        .core
        .threads
        .handle()
        .block_on(registry.perform(&ctx, action.as_ref(), object))
}

/// A copy puts the text on the platform's clipboard and offers to put back what was there.
#[test]
fn copy_with_undo() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.copy_elsewhere(Some("what was there"));

    let outcome = run(
        &built,
        "flashrail.clipboard.copy",
        &object(ObjectKind::Text, "words", "the words", "the words"),
    )
    .expect("the copy runs");

    assert_eq!(outcome.message, "Copied");
    assert_eq!(
        outcome.undo,
        Some(Undo::RestoreClipboard {
            text: "what was there".into()
        })
    );
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::SetClipboardText("the words".into())]
    );
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("the words"));
}

/// A history row kept with its formatting goes back formatted, the plain text beside it.
#[test]
fn stored_payload() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let id = built
        .core
        .clipboard_history
        .as_ref()
        .expect("the history opened")
        .store()
        .record(Recording {
            hash: "bold",
            kind: Kind::Text,
            text: "bold words",
            html: Some("<b>bold</b> words"),
            app: None,
            app_path: None,
            bytes: 10,
            now: 1_700_000_000,
        })
        .expect("a row is recorded");

    let outcome = run(
        &built,
        "flashrail.clipboard.copy",
        &object(
            ObjectKind::ClipboardEntry,
            &id.to_string(),
            "bold words",
            "bold words",
        ),
    )
    .expect("the copy runs");

    assert_eq!(outcome.message, "Copied");
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::SetClipboardHtml {
            html: "<b>bold</b> words".into(),
            plain: "bold words".into()
        }]
    );
}

/// One plain text row in the core's history.
fn recorded(built: &Built, text: &str) -> i64 {
    built
        .core
        .clipboard_history
        .as_ref()
        .expect("the history opened")
        .store()
        .record(Recording {
            hash: text,
            kind: Kind::Text,
            text,
            html: None,
            app: None,
            app_path: None,
            bytes: text.len() as i64,
            now: 1_700_000_000,
        })
        .expect("a row is recorded")
}

fn stored(built: &Built, id: i64) -> flashrail_core::clipboard::store::Entry {
    built
        .core
        .clipboard_history
        .as_ref()
        .expect("the history opened")
        .store()
        .get(id)
        .expect("the row reads")
        .expect("the row is there")
}

/// Answering the rename names the core's history row, and the old name can be put back.
#[test]
fn rename() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let id = recorded(&built, "the address");
    let registry = flashrail_core::actions::builtins();
    let action = registry.get("flashrail.clipboard.rename").expect("the action is shipped");
    let row = object(ObjectKind::ClipboardEntry, &id.to_string(), "the address", "the address");

    let outcome = built
        .core
        .threads
        .handle()
        .block_on(registry.perform(
            &ActionCtx::answering(built.core, Some("  Home  ".into())),
            action.as_ref(),
            &row,
        ))
        .expect("the rename runs");

    assert_eq!(outcome.message, "Named it Home");
    assert_eq!(
        outcome.undo,
        Some(Undo::RestoreClipboardEntry {
            id,
            title: None,
            text: "the address".into()
        })
    );
    assert_eq!(stored(&built, id).title.as_deref(), Some("Home"));
}

/// Answering the edit rewrites the row's text; an empty answer is refused and changes nothing.
#[test]
fn edit() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let id = recorded(&built, "teh words");
    let registry = flashrail_core::actions::builtins();
    let action = registry.get("flashrail.clipboard.edit").expect("the action is shipped");
    let row = object(ObjectKind::ClipboardEntry, &id.to_string(), "teh words", "teh words");
    let answered = |answer: &str| {
        built.core.threads.handle().block_on(registry.perform(
            &ActionCtx::answering(built.core, Some(answer.into())),
            action.as_ref(),
            &row,
        ))
    };

    assert_eq!(answered("the words").map(|done| done.message), Ok("Text edited".to_string()));
    assert_eq!(stored(&built, id).text, "the words");
    assert!(answered(" ").is_err(), "a blank answer is no answer");
    assert_eq!(stored(&built, id).text, "the words");
}

/// An answer copied with the sum that made it is remembered in the core's history of sums.
#[test]
fn copy_answer() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let registry = flashrail_core::actions::builtins();
    let action = registry.get("flashrail.copyAnswer").expect("the action is shipped");

    let outcome = built
        .core
        .threads
        .handle()
        .block_on(registry.perform(
            &ActionCtx::answering(built.core, Some("2+2".into())),
            action.as_ref(),
            &object(ObjectKind::Answer, "answer", "4", "4"),
        ))
        .expect("the copy runs");

    assert_eq!(outcome.message, "Copied the answer");
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("4"));
    let file = flashrail_core::sums::path(temp.path());
    let past = flashrail_core::sums::Sums::default().recall(&file);
    assert_eq!(
        past.iter().map(|one| (one.input.as_str(), one.text.as_str())).collect::<Vec<_>>(),
        vec![("2+2", "4")],
        "the file in the data folder holds the sum"
    );
}

/// A stored picture reaches the platform as its pixels, four bytes each.
#[test]
fn platform_board() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let png = flashrail_core::clipboard::write::encode_png(&arboard::ImageData {
        width: 2,
        height: 1,
        bytes: vec![255, 0, 0, 255, 0, 0, 255, 128].into(),
    })
    .expect("the picture encodes");

    put(&mut PlatformBoard(&*built.platform), &Payload::Image(png)).expect("the picture is put");

    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::SetClipboardImage(ClipboardImage {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 128],
        })]
    );
}

/// An address is copied as it is, with nothing to take back.
#[test]
fn copy_url() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let outcome = run(
        &built,
        "flashrail.copyUrl",
        &object(ObjectKind::Url, "a", "https://example.com/a", "Example"),
    )
    .expect("the copy runs");

    assert_eq!(outcome.message, "Copied the address");
    assert_eq!(outcome.undo, None);
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::SetClipboardText("https://example.com/a".into())]
    );
}

/// An emoji is copied, then pasted into whatever had the keyboard.
#[test]
fn paste_emoji() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let _presenter = crate::support::presenting(&built.shell);

    run(
        &built,
        "flashrail.emoji.paste",
        &object(ObjectKind::Emoji, "smile", "\u{1F642}", "slightly smiling face"),
    )
    .expect("the paste runs");

    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::SetClipboardText("\u{1F642}".into()),
            PlatformCall::Paste
        ]
    );
}

/// A file is checked against the checksum on the platform's clipboard.
#[test]
fn verify_file() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let file = temp.path().join("hello.txt");
    std::fs::write(&file, b"hello").expect("the file is written");
    let checked = object(
        ObjectKind::File,
        "hello",
        &file.to_string_lossy(),
        "hello.txt",
    );

    built.platform.copy_elsewhere(Some("not a checksum"));
    assert_eq!(
        run(&built, "flashrail.file.verify", &checked).err().as_deref(),
        Some("copy the checksum you want to check against first, then run this")
    );

    built.platform.copy_elsewhere(Some(
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
    ));
    assert_eq!(
        run(&built, "flashrail.file.verify", &checked)
            .expect("the check runs")
            .message,
        "hello.txt matches the copied checksum"
    );
}

/// A snippet is expanded from the data folder's store, put on the clipboard and
/// pasted, and its use is counted.
#[test]
fn paste_snippet() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let snippet: flashrail_core::snippets::store::Snippet = serde_json::from_value(serde_json::json!({
        "id": "sig",
        "name": "Signature",
        "keyword": ";sig",
        "content": "Best wishes, Flashrail",
    }))
    .expect("a snippet");
    let file = temp.path().join("snippets.json");
    flashrail_core::snippets::store::save(&file, &[snippet]).expect("the snippets are saved");

    let _presenter = crate::support::presenting(&built.shell);
    let outcome = run(
        &built,
        "flashrail.pasteSnippet",
        &object(ObjectKind::Snippet, "sig", "sig", "Signature"),
    )
    .expect("the snippet is pasted");

    assert_eq!(outcome.message, "Pasted Signature");
    let platform: Vec<PlatformCall> = built.platform.calls();
    assert_eq!(
        platform,
        vec![
            PlatformCall::SetClipboardText("Best wishes, Flashrail".to_string()),
            PlatformCall::Paste
        ]
    );
    assert_eq!(flashrail_core::snippets::store::load(&file)[0].uses, 1);
}
