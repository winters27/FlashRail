//! `host_bridge`: an extension reaches the core's clipboard and index through the bridge.

use flashrail_core::exthost::{Bridge, Clip, Ended};
use flashrail_core::host_bridge::FlashrailBridge;
use flashrail_core::platform::PlatformCall;
use flashrail_core::registry::CommandRecord;

use crate::support::core_in;

fn record(title: &str, mode: &str, entrypoint: &str) -> CommandRecord {
    serde_json::from_value(serde_json::json!({
        "id": format!("apps:{title}"),
        "extension": "apps",
        "extensionTitle": "Applications",
        "command": title,
        "title": title,
        "mode": mode,
        "entrypoint": entrypoint,
    }))
    .expect("a command record")
}

/// An extension's `confirmAlert` is a card in the launcher, with its own labels (Raycast's "OK"
/// and "Cancel" where it gives none) and its destructive style; its answer comes back.
#[test]
fn confirm_alert_is_a_card_with_its_labels_and_its_destructive_style() {
    use flashrail_core::exthost::Alert;
    use flashrail_core::questions::Answer;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let bridge = FlashrailBridge::new(core);
    let asked = |alert: Alert, answer: Answer| {
        let waiting = confirming(&bridge, alert);
        let front = crate::support::front(core);
        assert!(core.questions.answer(core, front.id, answer));
        (front, heard(&waiting))
    };

    let (front, said) = asked(
        Alert {
            title: "Delete the note?".into(),
            message: Some("It cannot be brought back.".into()),
            primary: Some("Delete".into()),
            dismiss: Some("Keep It".into()),
            destructive: true,
        },
        Answer::Confirmed,
    );
    assert_eq!(said, Ok(true));
    assert_eq!(
        (front.title.as_str(), front.text.as_str(), front.confirm.as_str(), front.cancel.as_str()),
        ("Delete the note?", "It cannot be brought back.", "Delete", "Keep It")
    );
    assert!(front.destructive);
    assert!(
        built.shell.calls().iter().all(|call| !matches!(call, flashrail_core::presenter::Call::Dialog(_))),
        "a Windows dialog was asked for"
    );

    let (front, said) = asked(
        Alert {
            title: "Close the tabs?".into(),
            message: None,
            primary: None,
            dismiss: None,
            destructive: false,
        },
        Answer::Cancelled,
    );
    assert_eq!(said, Ok(false));
    assert_eq!(
        (front.text.as_str(), front.confirm.as_str(), front.cancel.as_str()),
        ("", "OK", "Cancel")
    );
    assert!(!front.destructive);
}

/// A session that ends takes its question back: the extension hears no, and the card goes.
#[test]
fn an_ended_session_withdraws_its_question() {
    use flashrail_core::exthost::Alert;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let bridge = FlashrailBridge::new(core);
    let waiting = confirming(
        &bridge,
        Alert {
            title: "Delete the note?".into(),
            message: None,
            primary: Some("Delete".into()),
            dismiss: None,
            destructive: true,
        },
    );
    crate::support::front(core);
    bridge.session_ended("session-2");
    assert!(core.questions.front().is_some(), "another session's end took the card");
    bridge.session_ended("session-1");
    assert_eq!(heard(&waiting), Ok(false));
    assert!(core.questions.front().is_none(), "the card outlived its session");
}

/// The bridge asked `alert` for session-1 on a thread of its own, as the confirm lane asks it.
fn confirming(
    bridge: &std::sync::Arc<FlashrailBridge>,
    alert: flashrail_core::exthost::Alert,
) -> std::sync::mpsc::Receiver<Result<bool, String>> {
    let (send, heard) = std::sync::mpsc::channel();
    let bridge = bridge.clone();
    std::thread::spawn(move || {
        let _ = send.send(bridge.confirm("session-1", &alert));
    });
    heard
}

/// What the bridge answered, within the host's wait: a question nothing answers or takes back
/// fails the case rather than holding the run.
fn heard(waiting: &std::sync::mpsc::Receiver<Result<bool, String>>) -> Result<bool, String> {
    waiting
        .recv_timeout(crate::support::HOST_WAIT)
        .expect("the bridge never answered: the question was neither answered nor taken back")
}

/// A copy lands on the platform's clipboard: formatted with its plain text, or plain; an empty one is refused.
#[test]
fn write() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let bridge = FlashrailBridge::new(built.core);

    bridge
        .clipboard_write(&Clip {
            html: Some("<b>bold</b>".into()),
            text: Some("bold".into()),
            ..Clip::default()
        })
        .expect("a formatted copy");
    bridge
        .clipboard_write(&Clip {
            text: Some("a token".into()),
            concealed: true,
            ..Clip::default()
        })
        .expect("a concealed copy");
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::SetClipboardHtml {
                html: "<b>bold</b>".into(),
                plain: "bold".into()
            },
            PlatformCall::SetClipboardText("a token".into()),
        ],
        "one write each, the formatted one with its plain text beside it"
    );
    assert_eq!(
        bridge.clipboard_read().expect("a read").text.as_deref(),
        Some("a token"),
        "the extension reads back what is on the clipboard"
    );
    assert_eq!(
        bridge.clipboard_write(&Clip::default()).err().as_deref(),
        Some("that copy carried nothing to put on the clipboard")
    );
}

/// What is installed is the index's applications, and nothing else in it.
#[test]
fn applications() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.core.registry.update_index(|index| {
        index.commands.push(record("Paint", "app", r"C:\Windows\System32\mspaint.exe"));
        index.commands.push(record("Notes", "file", r"C:\notes.txt"));
    });

    let apps = FlashrailBridge::new(built.core).applications().expect("the index answers");
    assert_eq!(
        apps.iter()
            .map(|app| (app.name.as_str(), app.path.as_str()))
            .collect::<Vec<_>>(),
        vec![("Paint", r"C:\Windows\System32\mspaint.exe")]
    );
}

/// The program the shell would open a file with, named by the index where it holds that program.
#[test]
fn default_application() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let bridge = FlashrailBridge::new(built.core);

    assert_eq!(
        bridge
            .default_application(r"C:\nothing.flashrail-no-such-type")
            .expect("an answer")
            .map(|app| app.path),
        None,
        "a type nothing opens has no default application"
    );

    // Whatever this machine opens a text file with, named as the index names it.
    if let Some(found) = bridge.default_application(r"C:\notes.txt").expect("an answer") {
        built
            .core
            .registry
            .update_index(|index| index.commands.push(record("My Editor", "app", &found.path)));
        let named = bridge
            .default_application(r"C:\notes.txt")
            .expect("an answer")
            .expect("the same program");
        assert_eq!((named.name.as_str(), named.path), ("My Editor", found.path));
    }
}
