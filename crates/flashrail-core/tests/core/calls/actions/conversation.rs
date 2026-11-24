//! The shipped actions on a past conversation work on the core's conversations, read from its data folder.

use flashrail_core::action::{ActionCtx, Outcome};
use flashrail_core::object::{Object, ObjectKind};

use crate::support::{core_in, Built};

/// A data folder holding one conversation of one question and one answer.
fn with_one_conversation() -> crate::support::DataDir {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("conversations.json"),
        r#"{"version":1,"items":[{"id":"c1","title":"Plans","last":1000,"messages":[
            {"role":"user","content":"What is on today?"},
            {"role":"assistant","content":"Nothing at all."}]}]}"#,
    )
    .expect("the conversation is written");
    temp
}

fn conversation() -> Object {
    Object {
        kind: ObjectKind::Conversation,
        id: "c1".into(),
        target: "c1".into(),
        title: "Plans".into(),
        mode: "test".into(),
        address: None,
        program: None,
    }
}

fn run(built: &Built, id: &str, object: &Object) -> Result<Outcome, String> {
    let registry = flashrail_core::actions::builtins();
    let action = registry.get(id).expect("the action is shipped");
    built
        .core
        .threads
        .handle()
        .block_on(registry.perform(&ActionCtx::new(built.core), action.as_ref(), object))
}

/// What was said is copied, each line under who said it.
#[test]
fn copy() {
    let temp = with_one_conversation();
    let built = core_in(temp.path());

    let outcome = run(&built, "flashrail.conversation.copy", &conversation()).expect("the copy runs");

    assert_eq!(
        built.platform.clipboard().text.as_deref(),
        Some("You: What is on today?\n\nFlashrail: Nothing at all.")
    );
    assert_eq!(outcome.message, "Copy Transcript");
}

/// A forgotten conversation leaves the core and the file, and a second forget says it is gone.
#[test]
fn forget() {
    let temp = with_one_conversation();
    let built = core_in(temp.path());
    assert_eq!(built.core.chat.summaries(1000).len(), 1, "the build read the file");

    assert_eq!(
        run(&built, "flashrail.conversation.forget", &conversation()).map(|done| done.message),
        Ok("Forgot Plans".to_string())
    );
    assert!(built.core.chat.summaries(1000).is_empty());
    let saved: serde_json::Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("conversations.json")).expect("the file is there"),
    )
    .expect("the file is JSON");
    assert_eq!(saved, serde_json::json!({ "version": 1, "items": [] }));

    assert_eq!(
        run(&built, "flashrail.conversation.forget", &conversation()).map(|done| done.message),
        Err("That conversation is already gone.".to_string())
    );
}
