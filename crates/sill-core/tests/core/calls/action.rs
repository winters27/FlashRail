//! `action`: an action runs on the core its context carries, and its entry lands in that core's log.

use sill_core::action::{Action, ActionCtx, ActionRegistry, Capability, Outcome, Undo};
use sill_core::object::{Object, ObjectKind};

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

#[test]
fn perform() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    let registry = ActionRegistry::new(vec![Box::new(Answers)]);
    let object = Object {
        kind: ObjectKind::File,
        id: r"C:\notes.txt".into(),
        target: r"C:\notes.txt".into(),
        title: "notes.txt".into(),
        mode: "file".into(),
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
