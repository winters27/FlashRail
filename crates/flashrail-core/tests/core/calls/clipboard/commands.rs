//! `clipboard::commands`: what the clipboard history's window asks of the history.
//!
//! The history is the core's own, in the case's data folder, and the
//! clipboard written and pasted into is the fake platform's.

use flashrail_core::clipboard::commands as clipboard;
use flashrail_core::clipboard::kind::Kind;
use flashrail_core::clipboard::store::Recording;
use flashrail_core::core::Core;
use flashrail_core::platform::PlatformCall;
use flashrail_core::presenter::{Call, Dismiss};

use crate::support::core_in;

/// A row of the history holding `text`, and its id.
fn copied(core: &'static Core, text: &str, kind: Kind) -> i64 {
    let store = core.clipboard_history.as_ref().expect("the history opens").store();
    store
        .record(Recording {
            hash: text,
            kind,
            text,
            html: None,
            app: None,
            app_path: None,
            bytes: 0,
            now: 1_700_000_000,
        })
        .expect("a row")
}

fn texts(entries: Vec<flashrail_core::clipboard::store::Entry>) -> Vec<String> {
    entries.into_iter().map(|entry| entry.text).collect()
}

/// Words narrow the list, a kind narrows it further, and `tag:` reads a collection.
#[test]
fn clipboard_search() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let moss = copied(core, "quillwort and moss", Kind::Text);
    copied(core, "something else", Kind::Text);

    assert_eq!(
        clipboard::clipboard_search(core, "quillwort".into(), Some("all".into())).map(texts),
        Ok(vec!["quillwort and moss".to_string()])
    );
    assert_eq!(
        clipboard::clipboard_search(core, "quillwort".into(), Some("image".into())).map(texts),
        Ok(Vec::new())
    );

    let work = clipboard::clipboard_create_collection(core, "work".into()).expect("made");
    clipboard::clipboard_add_to_collection(core, work, vec![moss]).expect("added");
    assert_eq!(
        clipboard::clipboard_search(core, "tag:work".into(), None).map(texts),
        Ok(vec!["quillwort and moss".to_string()])
    );
    assert_eq!(
        clipboard::clipboard_search(core, "tag:nowhere".into(), None).map(texts),
        Ok(Vec::new())
    );
}

/// A row in full, its picture with it when it is one; a row that is not there is none.
#[test]
fn clipboard_entry() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let text = copied(core, "quillwort", Kind::Text);
    let picture = copied(core, "Image 1x1", Kind::Image);
    let png = flashrail_core::capture::Shot {
        pixels: vec![1, 2, 3, 255],
        width: 1,
        height: 1,
    }
    .to_png()
    .expect("a PNG");
    core.clipboard_history
        .as_ref()
        .expect("the history")
        .store()
        .put_blob(picture, &png)
        .expect("its picture");

    let shown = clipboard::clipboard_entry(core, text).expect("read").expect("the row");
    assert_eq!((shown.entry.text.as_str(), shown.image), ("quillwort", None));
    let shown = clipboard::clipboard_entry(core, picture).expect("read").expect("the row");
    assert!(
        shown.image.is_some_and(|uri| uri.starts_with("data:image/png;base64,")),
        "the picture as a data URI"
    );
    assert!(clipboard::clipboard_entry(core, picture + 100).expect("read").is_none());
}

/// A row goes back on the clipboard; pasting puts the launcher away and
/// presses Ctrl+V; a row that has gone says so.
#[test]
fn clipboard_paste() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let id = copied(core, "quillwort", Kind::Text);

    assert_eq!(runtime.block_on(clipboard::clipboard_paste(core, id, false, None)), Ok(()));
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::SetClipboardText("quillwort".to_string())]
    );
    assert!(built.shell.calls().is_empty(), "nothing was pasted");

    let presenter = crate::support::presenting(&built.shell);
    assert_eq!(runtime.block_on(clipboard::clipboard_paste(core, id, true, Some(true))), Ok(()));
    drop(presenter);
    assert_eq!(built.platform.calls().last(), Some(&PlatformCall::Paste));
    assert!(built.shell.calls().contains(&Call::Dismiss(Dismiss::Restore)));

    assert_eq!(
        runtime.block_on(clipboard::clipboard_paste(core, id + 100, false, None)),
        Err("That entry is no longer in the history".to_string())
    );
}

/// A row is pinned and unpinned.
#[test]
fn clipboard_pin() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let id = copied(core, "quillwort", Kind::Text);
    let pinned = || clipboard::clipboard_entry(core, id).expect("read").expect("the row").entry.pinned;

    assert_eq!(clipboard::clipboard_pin(core, id, true), Ok(()));
    assert!(pinned());
    assert_eq!(clipboard::clipboard_pin(core, id, false), Ok(()));
    assert!(!pinned());
}

/// A row goes.
#[test]
fn clipboard_delete() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let id = copied(core, "quillwort", Kind::Text);

    assert_eq!(clipboard::clipboard_delete(core, id), Ok(()));
    assert!(clipboard::clipboard_entry(core, id).expect("read").is_none());
}

/// A pinned row stays unless everything is asked for.
#[test]
fn clipboard_clear() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let kept = copied(core, "quillwort", Kind::Text);
    copied(core, "something else", Kind::Text);
    clipboard::clipboard_pin(core, kept, true).expect("pinned");

    assert_eq!(clipboard::clipboard_clear(core, false), Ok(1));
    assert_eq!(clipboard::clipboard_count(core), Ok(1));
    assert_eq!(clipboard::clipboard_clear(core, true), Ok(1));
    assert_eq!(clipboard::clipboard_count(core), Ok(0));
}

/// How many rows there are.
#[test]
fn clipboard_count() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(clipboard::clipboard_count(core), Ok(0));

    copied(core, "quillwort", Kind::Text);
    copied(core, "something else", Kind::Text);
    assert_eq!(clipboard::clipboard_count(core), Ok(2));
}

/// Nothing has been declined yet.
#[test]
fn clipboard_last_skipped() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert!(clipboard::clipboard_last_skipped(core).is_none());
}

/// What is on the clipboard now is recorded.
#[test]
fn clipboard_keep_current() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    built.platform.copy_elsewhere(Some("kept on purpose"));

    assert_eq!(clipboard::clipboard_keep_current(core), Ok(()));
    assert_eq!(
        clipboard::clipboard_search(core, "on purpose".into(), None).map(texts),
        Ok(vec!["kept on purpose".to_string()])
    );
}

/// The rows chosen, joined by the separator; none of them left is refused.
#[test]
fn clipboard_merge() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let first = copied(core, "first", Kind::Text);
    let second = copied(core, "second", Kind::Text);

    let merged = clipboard::clipboard_merge(core, vec![first, second], " + ".into()).expect("merged");
    assert!(merged == "first + second" || merged == "second + first", "{merged}");
    assert_eq!(
        clipboard::clipboard_merge(core, vec![second + 100], " + ".into()),
        Err("nothing left to merge".to_string())
    );
}

fn names(core: &'static Core) -> Vec<(String, i64)> {
    clipboard::clipboard_collections(core)
        .expect("listed")
        .into_iter()
        .map(|one| (one.name, one.count))
        .collect()
}

/// Every collection, with how many rows each holds.
#[test]
fn clipboard_collections() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert!(names(core).is_empty());

    let work = clipboard::clipboard_create_collection(core, "Work".into()).expect("made");
    let id = copied(core, "quillwort", Kind::Text);
    clipboard::clipboard_add_to_collection(core, work, vec![id]).expect("added");
    assert_eq!(names(core), vec![("Work".to_string(), 1)]);
}

/// A name makes one, and the same name finds it again; no name is refused.
#[test]
fn clipboard_create_collection() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let work = clipboard::clipboard_create_collection(core, "Work".into()).expect("made");
    assert_eq!(clipboard::clipboard_create_collection(core, "Work".into()), Ok(work));
    assert_eq!(
        clipboard::clipboard_create_collection(core, "  ".into()),
        Err("a collection needs a name".to_string())
    );
    assert_eq!(names(core), vec![("Work".to_string(), 0)]);
}

/// A collection takes a new name; no name is refused.
#[test]
fn clipboard_rename_collection() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let work = clipboard::clipboard_create_collection(core, "Work".into()).expect("made");

    assert_eq!(clipboard::clipboard_rename_collection(core, work, "Play".into()), Ok(()));
    assert_eq!(
        clipboard::clipboard_rename_collection(core, work, "".into()),
        Err("a collection needs a name".to_string())
    );
    assert_eq!(names(core), vec![("Play".to_string(), 0)]);
}

/// The collection goes and its rows stay.
#[test]
fn clipboard_delete_collection() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let work = clipboard::clipboard_create_collection(core, "Work".into()).expect("made");
    let id = copied(core, "quillwort", Kind::Text);
    clipboard::clipboard_add_to_collection(core, work, vec![id]).expect("added");

    assert_eq!(clipboard::clipboard_delete_collection(core, work), Ok(()));
    assert!(names(core).is_empty());
    assert_eq!(clipboard::clipboard_count(core), Ok(1));
}

/// Rows go in, in the order given, and how many is said.
#[test]
fn clipboard_add_to_collection() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let work = clipboard::clipboard_create_collection(core, "Work".into()).expect("made");
    let first = copied(core, "first", Kind::Text);
    let second = copied(core, "second", Kind::Text);

    assert_eq!(clipboard::clipboard_add_to_collection(core, work, vec![second, first]), Ok(2));
    assert_eq!(
        clipboard::clipboard_collection_entries(core, work).map(texts),
        Ok(vec!["second".to_string(), "first".to_string()])
    );
}

/// One row leaves the collection and stays in the history.
#[test]
fn clipboard_remove_from_collection() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let work = clipboard::clipboard_create_collection(core, "Work".into()).expect("made");
    let first = copied(core, "first", Kind::Text);
    let second = copied(core, "second", Kind::Text);
    clipboard::clipboard_add_to_collection(core, work, vec![first, second]).expect("added");

    assert_eq!(clipboard::clipboard_remove_from_collection(core, work, first), Ok(()));
    assert_eq!(
        clipboard::clipboard_collection_entries(core, work).map(texts),
        Ok(vec!["second".to_string()])
    );
    assert_eq!(clipboard::clipboard_count(core), Ok(2));
}

/// What a collection holds, in its order; an empty one holds nothing.
#[test]
fn clipboard_collection_entries() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let work = clipboard::clipboard_create_collection(core, "Work".into()).expect("made");
    assert_eq!(clipboard::clipboard_collection_entries(core, work).map(texts), Ok(Vec::new()));

    let id = copied(core, "quillwort", Kind::Text);
    clipboard::clipboard_add_to_collection(core, work, vec![id]).expect("added");
    assert_eq!(
        clipboard::clipboard_collection_entries(core, work).map(texts),
        Ok(vec!["quillwort".to_string()])
    );
}
