//! `snippets::commands`: the snippets file, the index built from it, and expanding one.
//!
//! The file is in the case's data folder, the dialogs are the fake shell's and
//! the clipboard and the paste the fake platform's. Nothing is typed: the one
//! case that reaches typing stops at a snippet that is not there.

use std::collections::BTreeMap;

use flashrail_core::core::Core;
use flashrail_core::platform::PlatformCall;
use flashrail_core::presenter::{Call, DialogAnswer, DialogRequest, Dismiss, Filter};
use flashrail_core::snippets::commands;
use flashrail_core::snippets::store::{self, Snippet};

use crate::support::core_in;

fn snippet(id: &str, keyword: &str, content: &str, uses: u64) -> Snippet {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "name": id,
        "keyword": keyword,
        "content": content,
        "uses": uses,
    }))
    .expect("a snippet")
}

fn saved(core: &'static Core, snippets: &[Snippet]) {
    store::save(&store::path(core), snippets).expect("the snippets are saved");
}

/// Runs a command's future on the core's runtime, as the presenter does.
fn on<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

/// The ids the search index holds as snippets, in its order.
fn indexed(core: &'static Core) -> Vec<String> {
    core.registry.index().snippets.iter().map(|it| it.id.clone()).collect()
}

/// The picker is asked with the export's name and kind, and the file lands where it answered.
#[test]
fn export() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    saved(built.core, &[snippet("sig", ";sig", "Best wishes, Flashrail", 0)]);

    let out = temp.path().join("chosen.json");
    built.shell.answer(DialogAnswer::Paths(vec![out.clone()]));
    assert_eq!(
        on(built.core, commands::export(built.core)),
        Ok(Some(out.to_string_lossy().into_owned()))
    );
    assert!(
        std::fs::read_to_string(&out)
            .expect("the export is written")
            .contains("Best wishes, Flashrail"),
        "the export holds the snippet"
    );

    assert_eq!(
        on(built.core, commands::export(built.core)),
        Ok(None),
        "a cancelled picker writes nothing and is no failure"
    );
    let asked = DialogRequest::SaveFile {
        title: "Export snippets".into(),
        file_name: Some("snippets.json".into()),
        filters: vec![Filter {
            name: "Snippets".into(),
            extensions: vec!["json".into()],
        }],
    };
    // The launcher put away before each picker, which is shown unowned (SECTION-CS3 6).
    let away = Call::Dismiss(Dismiss::Restore);
    assert_eq!(
        built.shell.calls(),
        vec![away.clone(), Call::Dialog(asked.clone()), away, Call::Dialog(asked)]
    );
}

/// The command is the same export, and with nothing to export says so without a dialog.
#[test]
fn export_snippets() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert_eq!(
        on(built.core, commands::export_snippets(built.core)),
        Err("There are no snippets to export.".to_string())
    );
    assert!(built.shell.calls().is_empty(), "no dialog");

    saved(built.core, &[snippet("sig", ";sig", "Best wishes", 0)]);
    let out = temp.path().join("out.json");
    built.shell.answer(DialogAnswer::Paths(vec![out.clone()]));
    assert_eq!(
        on(built.core, commands::export_snippets(built.core)),
        Ok(Some(out.to_string_lossy().into_owned()))
    );
}

/// Most used first, then by name.
#[test]
fn list_snippets() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    saved(
        core,
        &[snippet("b", ";b", "x", 1), snippet("a", ";a", "x", 1), snippet("c", ";c", "x", 5)],
    );

    let names: Vec<String> = commands::list_snippets(core).into_iter().map(|it| it.name).collect();
    assert_eq!(names, vec!["c", "a", "b"]);
}

/// A new one gets an id and a time and reaches the index; a keyword in use is refused.
#[test]
fn save_snippet() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    saved(core, &[snippet("sig", ";sig", "Best wishes", 0)]);

    assert_eq!(commands::save_snippet(core, snippet("", ";addr", "1 Main St", 0)), Ok(()));
    let all = store::load(&store::path(core));
    let added = all.iter().find(|it| it.keyword == ";addr").expect("saved");
    assert!(!added.id.is_empty(), "it was given an id");
    assert!(added.created > 0, "and a time");
    assert_eq!(indexed(core), vec![format!("snippet:{}", "sig"), format!("snippet:{}", added.id)]);

    assert_eq!(
        commands::save_snippet(core, snippet("other", ";sig", "Cheers", 0)),
        Err("Another snippet already expands on “;sig”".to_string())
    );
    assert_eq!(store::load(&store::path(core)).len(), 2, "nothing was saved");
}

/// One goes, from the file and the index.
#[test]
fn delete_snippet() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    saved(core, &[snippet("a", ";a", "x", 0), snippet("b", ";b", "y", 0)]);

    assert_eq!(commands::delete_snippet(core, "a".into()), Ok(()));

    let left: Vec<String> = store::load(&store::path(core)).into_iter().map(|it| it.id).collect();
    assert_eq!(left, vec!["b"]);
    assert_eq!(indexed(core), vec!["snippet:b"]);
}

/// A picked file is folded in, and a cancelled picker changes nothing.
#[test]
fn import_snippets() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    saved(core, &[snippet("sig", ";sig", "Best wishes", 0)]);
    let file = temp.path().join("incoming.json");
    std::fs::write(
        &file,
        r#"[{ "name": "Address", "text": "1 Main St", "keyword": ";addr" }, { "name": "Clash", "text": "Hi", "keyword": ";sig" }]"#,
    )
    .expect("the file to import");

    assert_eq!(on(core, commands::import_snippets(core)), Ok(None), "the picker was cancelled");

    built.shell.answer(DialogAnswer::Paths(vec![file]));
    let summary = on(core, commands::import_snippets(core))
        .expect("imported")
        .expect("a summary");
    assert_eq!((summary.added, summary.keywords_taken), (2, 1));
    assert_eq!(store::load(&store::path(core)).len(), 3);
    assert_eq!(indexed(core).len(), 3, "the index has them");
    assert_eq!(built.shell.calls()[0], Call::Dismiss(Dismiss::Restore));
    assert_eq!(
        built.shell.calls()[1],
        Call::Dialog(DialogRequest::PickFiles {
            title: "Import snippets".into(),
            filters: vec![Filter {
                name: "Snippets".into(),
                extensions: vec!["json".into()]
            }],
            multiple: false,
        })
    );
}

/// The named holes, once each, without the ones the module fills itself.
#[test]
fn snippet_fields() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    saved(core, &[snippet("letter", ";l", "Dear {name}, on {date} {name} said {topic}", 0)]);

    assert_eq!(commands::snippet_fields(core, "letter".into()), Ok(vec!["name".to_string(), "topic".to_string()]));
    assert_eq!(
        commands::snippet_fields(core, "gone".into()),
        Err("That snippet no longer exists".to_string())
    );
}

/// The holes are filled, the clipboard read when asked for, and the use counted.
#[test]
fn expand_snippet() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    saved(core, &[snippet("hi", ";hi", "Hi {who}, {clipboard}", 0)]);
    core.platform.set_clipboard_text("from the clipboard").expect("the fake clipboard");

    let values = BTreeMap::from([("who".to_string(), "Ada".to_string())]);
    let expansion = commands::expand_snippet(core, "hi".into(), Some(values)).expect("expanded");

    assert_eq!(expansion.text, "Hi Ada, from the clipboard");
    assert_eq!(store::load(&store::path(core))[0].uses, 1);
}

/// A snippet that is not there types nothing and gives the clipboard back.
#[test]
fn type_snippet() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert_eq!(
        commands::type_snippet(core, "gone".into(), 3),
        Err("That snippet no longer exists".to_string())
    );
}

/// Filled in, put on the clipboard, the launcher put away and pasted.
#[test]
fn paste_snippet_filled() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    saved(core, &[snippet("hi", ";hi", "Hi {who}", 0)]);

    let values = BTreeMap::from([("who".to_string(), "Ada".to_string())]);
    let _presenter = crate::support::presenting(&built.shell);
    assert_eq!(
        core.threads
            .handle()
            .block_on(commands::paste_snippet_filled(core, "hi".into(), values)),
        Ok("Pasted".to_string())
    );

    let calls = built.platform.calls();
    assert_eq!(calls.first(), Some(&PlatformCall::SetClipboardText("Hi Ada".to_string())));
    assert_eq!(calls.last(), Some(&PlatformCall::Paste));
    assert!(built.shell.calls().contains(&Call::Dismiss(Dismiss::Restore)));
}
