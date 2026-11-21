//! `host_bridge`: an extension reaches the core's clipboard and index through the bridge.

use flashrail_core::exthost::{Bridge, Clip};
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

/// An extension's question is asked through the presenter with its own labels, and its answer comes back.
#[test]
fn confirm() {
    use flashrail_core::exthost::Alert;
    use flashrail_core::presenter::{Call, DialogAnswer, DialogRequest, MessageButtons, MessageKind};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let bridge = FlashrailBridge::new(built.core);
    let alert = Alert {
        title: "Delete the note?".into(),
        message: Some("It cannot be brought back.".into()),
        primary: Some("Delete".into()),
        dismiss: None,
        destructive: true,
    };

    built.shell.answer(DialogAnswer::Pressed(true));
    assert_eq!(bridge.confirm(&alert), Ok(true));
    assert_eq!(bridge.confirm(&alert), Ok(false), "no answer queued is a cancel");

    let asked = DialogRequest::Message {
        title: "Delete the note?".into(),
        text: "It cannot be brought back.".into(),
        kind: MessageKind::Warning,
        buttons: MessageButtons::OkCancelCustom("Delete".into(), "Cancel".into()),
    };
    assert_eq!(
        built.shell.calls(),
        vec![Call::Dialog(asked.clone()), Call::Dialog(asked)]
    );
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
