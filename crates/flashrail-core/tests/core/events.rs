//! Change events keep their names and the JSON their payloads had, and no intent is an event.
//!
//! Every event the brain declares is sampled here once, and the samples are
//! held to `scripts/events.json`, which `scripts/core-rules.mjs` holds to
//! every `impl Event` in the source. A new event therefore needs a line in
//! both, and a golden: run this case once with `FLASHRAIL_EVENT_GOLDENS=write` to
//! write a missing one, and read it before committing it.

use std::collections::BTreeSet;
use std::path::PathBuf;

use flashrail_core::bus::Event;

/// One event: its name, its type as the list names it, and a payload as JSON.
struct Sample {
    name: &'static str,
    ty: &'static str,
    json: serde_json::Value,
}

fn sample<E: Event>(ty: &'static str, payload: E::Payload) -> Sample {
    Sample {
        name: E::NAME,
        ty,
        json: serde_json::to_value(&payload).expect("a payload serialises"),
    }
}

/// Every event, with a payload shaped as its publisher sends it.
fn every_event() -> Vec<Sample> {
    use flashrail_core::ai::approval::{AiAsking, Asking};
    use flashrail_core::clipboard::monitor::{ClipboardChanged, ClipboardSkipped, Skipped};
    use flashrail_core::exthost::UiEvent;
    use flashrail_core::host::ExtensionUi;
    use flashrail_core::status::{StatusChanged, Trouble};

    vec![
        sample::<AiAsking>(
            "AiAsking",
            Some(Asking {
                id: "card-1".to_string(),
                title: "Delete the file".to_string(),
                subject: "notes.txt".to_string(),
                touches: "A file on this PC".to_string(),
                instead: None,
                lasting: Some("Always allow Files".to_string()),
            }),
        ),
        sample::<flashrail_core::ai::chat::AiSaid>("AiSaid", "Hello".to_string()),
        sample::<flashrail_core::ai::chat::AiThinking>(
            "AiThinking",
            "Reading the question".to_string(),
        ),
        sample::<flashrail_core::ai::chat::AiUsing>(
            "AiUsing",
            flashrail_core::ai::chat::Step {
                id: "call-1".to_string(),
                tool: "read_screen".to_string(),
                subject: String::new(),
            },
        ),
        sample::<flashrail_core::ai::chat::AiUsed>(
            "AiUsed",
            flashrail_core::ai::chat::Used {
                id: "call-1".to_string(),
                ok: true,
            },
        ),
        sample::<flashrail_core::ai::chat::AiDone>(
            "AiDone",
            flashrail_core::ai::chat::Finished {
                model: "claude-sonnet".to_string(),
                duration_ms: 1_200,
                generating_ms: 900,
                ..Default::default()
            },
        ),
        sample::<flashrail_core::ai::chat::AiFailed>(
            "AiFailed",
            "The service did not answer.".to_string(),
        ),
        sample::<flashrail_core::ai::chat::AiTurn>(
            "AiTurn",
            flashrail_core::ai::chat::TurnBegun { token: 7, conversation: "chat:3".to_string() },
        ),
        sample::<flashrail_core::ai::chat::AiThought>(
            "AiThought",
            flashrail_core::ai::chat::Thought { ms: 3_400 },
        ),
        sample::<flashrail_core::ai::chat::AiNoted>(
            "AiNoted",
            flashrail_core::ai::chat::Noted {
                words: "Gemini 3.8 Flash doesn't take High effort, so it answered at its usual effort."
                    .to_string(),
            },
        ),
        sample::<ClipboardChanged>("ClipboardChanged", ()),
        sample::<ClipboardSkipped>(
            "ClipboardSkipped",
            Skipped {
                what: "a password".to_string(),
                length: 16,
            },
        ),
        sample::<flashrail_core::commands::extension_updates::ExtensionUpdatesChanged>(
            "ExtensionUpdatesChanged",
            flashrail_core::store::updates::Standing {
                failed: vec![flashrail_core::store::updates::Failure {
                    title: "Hacker News".to_string(),
                    why: "npm could not be found beside Node.".to_string(),
                }],
                checked_at: 1_700_000_000,
                ..Default::default()
            },
        ),
        sample::<flashrail_core::file_index::FileIndexChanged>("FileIndexChanged", 1),
        sample::<flashrail_core::ai::catalog::AiCatalogChanged>("AiCatalogChanged", 1),
        sample::<flashrail_core::commands::settings::PreferencesChanged>(
            "PreferencesChanged",
            flashrail_core::preferences::Preferences::default(),
        ),
        sample::<flashrail_core::commands::scripts::ScriptDone>(
            "ScriptDone",
            flashrail_core::commands::scripts::Finished {
                job: "job-1".to_string(),
                title: "Backup".to_string(),
                stdout: "copied 3 files".to_string(),
                stderr: String::new(),
                code: Some(0),
                ended: flashrail_core::shell::Ended::Finished,
                truncated: false,
                took_ms: 120,
            },
        ),
        sample::<flashrail_core::commands::system::VoiceDownload>(
            "VoiceDownload",
            flashrail_core::commands::system::VoiceDownloading {
                fraction: 0.5,
                stage: "voice".to_string(),
            },
        ),
        sample::<flashrail_core::commands::store::StoreInstall>(
            "StoreInstall",
            flashrail_core::extension_install::Progress::Building {
                command: "index".to_string(),
                done: 1,
                total: 3,
            },
        ),
        sample::<flashrail_core::dictation::panel::DictationStatus>(
            "DictationStatus",
            flashrail_core::dictation::panel::PanelStatus::Transcribing,
        ),
        sample::<flashrail_core::dictation::panel::DictationBands>(
            "DictationBands",
            vec![0.0, 0.25, 0.5, 1.0],
        ),
        sample::<flashrail_core::dictation::panel::DictationHidden>("DictationHidden", ()),
        sample::<flashrail_core::dictation::service::DictationMessage>(
            "DictationMessage",
            "Dictation failed: the microphone is in use".to_string(),
        ),
        sample::<flashrail_core::dictation::service::DictationRecorded>(
            "DictationRecorded",
            flashrail_core::dictation::history::Entry {
                at: 1_700_000_000,
                text: "hello there".to_string(),
                words: 2,
                spoken_ms: 1_500,
                transcribe_ms: 300,
                provider: "local".to_string(),
                model: "small.en".to_string(),
                app: Some("Notepad".to_string()),
            },
        ),
        sample::<flashrail_core::dictation::models::DictationSetup>(
            "DictationSetup",
            flashrail_core::dictation::models::SetupProgress::EngineDownload {
                bytes_downloaded: 1_048_576,
                total_bytes: 4_194_304,
            },
        ),
        sample::<ExtensionUi>(
            "ExtensionUi",
            UiEvent::HideToast {
                session: "session-1".to_string(),
                id: "toast-1".to_string(),
            },
        ),
        sample::<flashrail_core::questions::QuestionChanged>(
            "QuestionChanged",
            Some(flashrail_core::questions::FrontQuestion {
                generation: 3,
                id: 2,
                title: "Quit All Applications".to_string(),
                text: "Ask 7 programs to close? Any with unsaved work will ask you first."
                    .to_string(),
                confirm: "Close Them".to_string(),
                cancel: "Cancel".to_string(),
                destructive: true,
                behind: 1,
                deadline: None,
            }),
        ),
        sample::<flashrail_core::RegistryUpdated>("RegistryUpdated", 1234),
        sample::<flashrail_core::session::SystemSettingChanged>(
            "SystemSettingChanged",
            flashrail_core::session::SystemSettings {
                reduce_motion: true,
                caret_blink_ms: Some(530),
                caret_timeout_ms: None,
            },
        ),
        sample::<StatusChanged>(
            "StatusChanged",
            vec![Trouble {
                id: "helper-job".to_string(),
                message: "Flashrail could not start a helper.".to_string(),
                section: Some("general".to_string()),
            }],
        ),
        sample::<flashrail_core::update::UpdateChanged>(
            "UpdateChanged",
            flashrail_core::update::Progress::Downloading {
                version: "0.4.9".to_string(),
                percent: Some(42),
            },
        ),
    ]
}

fn workspace(path: &str) -> PathBuf {
    flashrail_core::paths::workspace_root().join(path)
}

fn list() -> serde_json::Value {
    let path = workspace("scripts/events.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("{} cannot be read: {err}", path.display()));
    serde_json::from_str(&text).expect("events.json is JSON")
}

fn names(list: &serde_json::Value, key: &str, field: &str) -> BTreeSet<String> {
    list[key]
        .as_array()
        .unwrap_or_else(|| panic!("events.json has no {key} list"))
        .iter()
        .map(|one| one[field].as_str().expect("a string").to_string())
        .collect()
}

/// The sampled events are the listed ones, each name used once, none an intent's.
#[test]
fn every_event_is_listed_and_none_is_an_intent() {
    let list = list();
    let samples = every_event();

    let sampled: BTreeSet<(String, String)> = samples
        .iter()
        .map(|one| (one.name.to_string(), one.ty.to_string()))
        .collect();
    let listed: BTreeSet<(String, String)> = list["events"]
        .as_array()
        .expect("events.json has an events list")
        .iter()
        .map(|one| {
            assert_eq!(
                one["class"], "change",
                "{one} is listed as something other than a change"
            );
            (
                one["name"].as_str().expect("a name").to_string(),
                one["type"].as_str().expect("a type").to_string(),
            )
        })
        .collect();
    assert_eq!(
        sampled, listed,
        "every listed event is sampled here, and only those"
    );

    let unique: BTreeSet<&str> = samples.iter().map(|one| one.name).collect();
    assert_eq!(unique.len(), samples.len(), "two events share a name");

    let intents = names(&list, "intents", "name");
    for one in &samples {
        assert!(
            !intents.contains(one.name),
            "{} is an intent's name, and an intent is never an event",
            one.name
        );
    }
}

/// Each payload serialises to the JSON the window has always been sent.
#[test]
fn every_payload_keeps_its_json() {
    let folder = workspace("crates/flashrail-core/tests/core/fixtures/events");
    let write = std::env::var("FLASHRAIL_EVENT_GOLDENS").as_deref() == Ok("write");
    let mut wrong = Vec::new();
    for one in every_event() {
        let path = folder.join(format!("{}.json", one.ty));
        if write && !path.exists() {
            std::fs::create_dir_all(&folder).expect("the goldens' folder");
            let text = serde_json::to_string_pretty(&one.json).expect("JSON") + "\n";
            std::fs::write(&path, text).expect("a golden written");
        }
        let golden: serde_json::Value = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).expect("a golden is JSON"),
            Err(_) => {
                wrong.push(format!("{} has no golden at {}", one.name, path.display()));
                continue;
            }
        };
        if golden != one.json {
            wrong.push(format!(
                "{} sends {} where its golden is {golden}",
                one.name, one.json
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Each golden has the shape v0.4.8 sent: its kind, and for an object its
/// keys, read from v0.4.8's own source into `fixtures/v048_event_keys.json`
/// rather than from the code that wrote the goldens.
#[test]
fn every_golden_has_the_shape_v048_sent() {
    use serde_json::Value;

    let goldens = workspace("crates/flashrail-core/tests/core/fixtures/events");
    let shapes: Value = serde_json::from_str(
        &std::fs::read_to_string(workspace(
            "crates/flashrail-core/tests/core/fixtures/v048_event_keys.json",
        ))
        .expect("v0.4.8's shapes"),
    )
    .expect("v0.4.8's shapes are JSON");
    let keys = |value: &Value| -> BTreeSet<String> {
        value
            .as_object()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    };
    let strings = |value: &Value| -> BTreeSet<String> {
        value
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut wrong = Vec::new();
    for one in every_event() {
        let Some(shape) = shapes["events"].get(one.ty) else {
            wrong.push(format!("{} has no v0.4.8 shape recorded", one.ty));
            continue;
        };
        let text =
            std::fs::read_to_string(goldens.join(format!("{}.json", one.ty))).expect("its golden");
        let golden: Value = serde_json::from_str(&text).expect("a golden is JSON");
        let kind = shape["kind"].as_str().unwrap_or_default();
        let fits = match kind {
            "null" => golden.is_null(),
            "string" => golden.is_string(),
            "number" => golden.is_number(),
            "array" => golden.as_array().is_some_and(|items| {
                let want = strings(&shape["items"]);
                want.is_empty() || items.iter().all(|item| keys(item) == want)
            }),
            "object" => {
                let (all, optional) = (strings(&shape["keys"]), strings(&shape["optional"]));
                let have = keys(&golden);
                have.is_subset(&all) && all.difference(&optional).all(|key| have.contains(key))
            }
            "tagged" => {
                let tag = shape["tag"].as_str().unwrap_or_default();
                golden[tag].as_str().is_some_and(|variant| {
                    let mut want = strings(&shape["variants"][variant]);
                    want.insert(tag.to_string());
                    shape["variants"].get(variant).is_some() && keys(&golden) == want
                })
            }
            _ => false,
        };
        if !fits {
            wrong.push(format!(
                "{}'s golden {golden} is not the {kind} v0.4.8 sent ({shape})",
                one.ty
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
