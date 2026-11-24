//! `action`: an action runs on the core its context carries, and its entry lands in that core's log.

use flashrail_core::action::{Action, ActionCtx, ActionRegistry, Capability, Outcome, Undo};
use flashrail_core::object::{Object, ObjectKind};

use crate::support::core_in;

/// Copies whatever it was answered, saying how many actions the core had done before it.
struct Answers;

#[async_trait::async_trait]
impl Action for Answers {
    fn id(&self) -> &str {
        "test.answers"
    }

    fn title(&self) -> &str {
        "Answer"
    }

    fn icon(&self) -> &'static str {
        "Circle"
    }

    fn accepts(&self, kind: ObjectKind) -> bool {
        kind == ObjectKind::File
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[]
    }

    async fn run(&self, ctx: &ActionCtx, object: &Object) -> Result<Outcome, String> {
        let before = ctx.core.activity.recent().len();
        Ok(Outcome::undoable(
            format!(
                "{} on {} after {before}",
                ctx.argument().unwrap_or("nothing"),
                object.title
            ),
            Undo::RestoreClipboard {
                text: "before".into(),
            },
        ))
    }
}

/// What an outcome said it could take back is taken back, on the core's own clipboard and history.
#[test]
fn undo() {
    use flashrail_core::clipboard::kind::Kind;
    use flashrail_core::clipboard::store::Recording;
    use flashrail_core::platform::{FakeClipboard, PlatformCall};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // A copy is taken back by putting the text from before it on the clipboard.
    built.platform.copy_elsewhere(Some("what the action copied"));
    assert_eq!(
        flashrail_core::action::undo(core, &Undo::RestoreClipboard { text: "before".into() }),
        Ok("Clipboard restored".to_string())
    );
    assert_eq!(
        built.platform.clipboard(),
        FakeClipboard {
            text: Some("before".into()),
            html: None,
            files: None,
            image: None,
            confidential: false,
            sequence: 2
        },
        "the text from before is on the platform's clipboard, and nothing else is"
    );
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::SetClipboardText("before".into())]
    );

    // A file the action made is removed, and one already gone is not a failure.
    let made = temp.path().join("made.txt");
    std::fs::write(&made, "made").expect("a file the action made");
    let delete = Undo::DeleteFile {
        path: made.to_string_lossy().to_string(),
        name: "made.txt".into(),
    };
    assert_eq!(flashrail_core::action::undo(core, &delete), Ok("made.txt removed".to_string()));
    assert!(!made.exists(), "the file is gone");
    assert_eq!(flashrail_core::action::undo(core, &delete), Ok("made.txt was already gone".to_string()));

    // A history row renamed and edited goes back to its old name and text.
    let history = core.clipboard_history.as_ref().expect("the history opens in the data folder");
    let id = history
        .store()
        .record(Recording {
            hash: "h1",
            kind: Kind::Text,
            text: "edited text",
            html: None,
            app: None,
            app_path: None,
            bytes: 11,
            now: 1_700_000_000,
        })
        .expect("a row is recorded");
    history.store().set_title(id, Some("a new name")).expect("the row is renamed");
    assert_eq!(
        flashrail_core::action::undo(
            core,
            &Undo::RestoreClipboardEntry {
                id,
                title: None,
                text: "original text".into(),
            },
        ),
        Ok("Clipboard entry put back".to_string())
    );
    let row = history.store().get(id).expect("the row reads").expect("the row is there");
    assert_eq!(
        (row.title, row.text.as_str()),
        (None, "original text"),
        "the row has its old name and text"
    );
}

#[test]
fn perform() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let registry = ActionRegistry::new(vec![Box::new(Answers)]);
    let object = Object {
        kind: ObjectKind::File,
        id: r"C:\notes.txt".into(),
        target: r"C:\notes.txt".into(),
        title: "notes.txt".into(),
        mode: "file".into(),
        address: None,
        program: None,
    };

    let ctx = ActionCtx::answering(built.core, Some("  yes  ".into()));
    let found = registry.get("test.answers").expect("the action is registered");
    let outcome = built
        .core
        .threads
        .handle()
        .block_on(registry.perform(&ctx, found.as_ref(), &object))
        .expect("the action runs");

    assert_eq!(outcome.message, "yes on notes.txt after 0", "it ran on this core, with the answer trimmed");
    assert_eq!(outcome.undone_by, Some(1), "the undo names the entry it became");
    let recent = built.core.activity.recent();
    assert_eq!(
        recent
            .iter()
            .map(|d| (d.id, d.action.as_str(), d.target.as_str(), d.undoable))
            .collect::<Vec<_>>(),
        vec![(1, "Answer", "notes.txt", true)],
        "the run is in the log of the core the context carries"
    );
}
