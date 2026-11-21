//! `commands::ai`: what the AI window and the settings panel ask the core.
//!
//! A model is a one-request server on 127.0.0.1 named in a preferences file
//! written before the core is built, so nothing leaves this machine.

use std::io::{Read, Write};

use serde_json::json;
use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::commands::ai;
use flashrail_core::core::Core;
use flashrail_core::presenter::{Call, Window};

use crate::support::core_in;

fn block<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

/// A streamed answer of "bonjour", 12 tokens in and 3 out.
const BONJOUR: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
    data: {\"choices\":[{\"delta\":{\"content\":\"bon\"}}]}\n\n\
    data: {\"choices\":[{\"delta\":{\"content\":\"jour\"}}]}\n\n\
    data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n\
    data: [DONE]\n\n";

/// Answers `times` requests on 127.0.0.1 with `answer`, handing back each request.
fn answering(times: usize, answer: String) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its port").port();
    let serving = std::thread::spawn(move || {
        let mut asked = Vec::new();
        for _ in 0..times {
            let (mut stream, _) = listener.accept().expect("the request");
            let mut seen = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                let read = stream.read(&mut buffer).expect("the request reads");
                seen.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&seen);
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if seen.len() >= end + 4 + length {
                        break;
                    }
                }
                if read == 0 {
                    break;
                }
            }
            stream.write_all(answer.as_bytes()).expect("the answer is written");
            asked.push(String::from_utf8_lossy(&seen).into_owned());
        }
        asked
    });
    (port, serving)
}

/// A data folder whose preferences choose the model served at `port`.
fn set_up(port: u16) -> crate::support::DataDir {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        format!(
            r#"{{ "ai": {{ "provider": "local", "providers": [{{ "id": "local", "name": "Local", "wire": "openAi", "baseUrl": "http://127.0.0.1:{port}/v1", "model": "a-model" }}] }} }}"#
        ),
    )
    .expect("the preferences");
    temp
}

/// A core that has asked "hello" once and been answered "bonjour".
fn talked() -> (crate::support::DataDir, &'static Core) {
    let (port, serving) = answering(1, BONJOUR.to_string());
    let temp = set_up(port);
    let core = core_in(temp.path()).core;
    assert_eq!(block(core, ai::ai_ask(core, "hello".into(), None)), Ok("bonjour".to_string()));
    serving.join().expect("served");
    (temp, core)
}

fn said(core: &'static Core) -> Vec<(String, String)> {
    ai::ai_transcript(core)
        .into_iter()
        .map(|turn| (turn.role, turn.text))
        .collect()
}

fn turn(role: &str, text: &str) -> (String, String) {
    (role.to_string(), text.to_string())
}

/// A card raised by the model's reading of a file outside the home folder, and its answer.
fn raised(
    core: &'static Core,
) -> (
    flashrail_core::ai::approval::Asking,
    tokio::task::JoinHandle<Option<serde_json::Value>>,
) {
    let running = core.threads.handle().spawn(flashrail_core::ai::tools::ask(
        core,
        "Read a file",
        r"C:\outside\a.txt",
        "your files",
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(card) = core.approval.outstanding() {
            return (card, running);
        }
        assert!(std::time::Instant::now() < deadline, "no card was raised");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn refused() -> Option<serde_json::Value> {
    Some(json!({
        "refused": true,
        "note": "They said no to Read a file. Do not ask for it again.",
    }))
}

/// Windows is asked whether Hello can run, and a reason comes only with a no.
#[test]
fn ai_hello() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let here = block(core, ai::ai_hello()).expect("Windows answered");
    assert_eq!(here.ready, here.why.is_none(), "{here:?}");
}

/// Nothing set up says so; a model on this machine is ready, unpriced and local.
#[test]
fn ai_ready() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        block(core, ai::ai_ready(core)),
        Ok(ai::Ready {
            ready: false,
            id: String::new(),
            name: String::new(),
            model: String::new(),
            kind: String::new(),
            price: None,
            why_not: "Nothing is set up to answer yet.".to_string(),
        })
    );

    let local = set_up(1);
    let core = core_in(local.path()).core;
    assert_eq!(
        block(core, ai::ai_ready(core)),
        Ok(ai::Ready {
            ready: true,
            id: "local".to_string(),
            name: "Local".to_string(),
            model: "a-model".to_string(),
            kind: "local".to_string(),
            price: None,
            why_not: String::new(),
        })
    );
}

/// Nothing before a question; the question and its answer after.
#[test]
fn ai_transcript() {
    let temp = crate::support::data_dir();
    assert!(ai::ai_transcript(core_in(temp.path()).core).is_empty());

    let (_temp, core) = talked();
    assert_eq!(said(core), vec![turn("user", "hello"), turn("assistant", "bonjour")]);
}

/// The tokens the open conversation has spent.
#[test]
fn ai_spent() {
    let temp = crate::support::data_dir();
    assert_eq!(
        ai::ai_spent(core_in(temp.path()).core),
        flashrail_core::ai::chat::Spent::default()
    );

    let (_temp, core) = talked();
    let spent = ai::ai_spent(core);
    assert_eq!((spent.input, spent.output), (12, 3));
}

/// The provider's lifetime totals.
#[test]
fn ai_usage() {
    let temp = crate::support::data_dir();
    assert!(ai::ai_usage(core_in(temp.path()).core).is_empty());

    let (_temp, core) = talked();
    let usage = ai::ai_usage(core);
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].provider, "local");
    assert_eq!((usage[0].all.spent.input, usage[0].all.spent.output), (12, 3));
}

/// One provider's totals are forgotten, in memory and in the file the next core reads.
#[test]
fn ai_usage_reset() {
    let (temp, core) = talked();
    assert_eq!(ai::ai_usage(core_in(temp.path()).core).len(), 1, "the turn was written");
    assert_eq!(ai::ai_usage_reset(core, "elsewhere".into()).len(), 1, "another's stay");

    assert!(ai::ai_usage_reset(core, "local".into()).is_empty());
    assert!(ai::ai_usage(core_in(temp.path()).core).is_empty(), "the file says so too");
}

/// The conversation goes, and so does the list of them.
#[test]
fn ai_clear() {
    let (_temp, core) = talked();

    ai::ai_clear(core);
    assert!(ai::ai_transcript(core).is_empty());
    assert!(ai::ai_conversations(core).is_empty());
}

/// The first question begins a conversation named by it, answered by the chosen
/// model over HTTP; with nobody set up it is refused.
#[test]
fn ai_ask() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        block(core, ai::ai_ask(core, "hello".into(), None)),
        Err("Nothing is set up to answer. Choose a provider in Settings.".to_string())
    );

    let (port, serving) = answering(1, BONJOUR.to_string());
    let local = set_up(port);
    let core = core_in(local.path()).core;
    assert_eq!(block(core, ai::ai_ask(core, "hello".into(), None)), Ok("bonjour".to_string()));
    let asked = serving.join().expect("served");
    assert!(asked[0].starts_with("POST /v1/chat/completions "), "{}", asked[0]);
    let conversations = ai::ai_conversations(core);
    assert_eq!(conversations.len(), 1);
    assert_eq!(conversations[0].title, "hello");
}

/// The next question joins the open conversation.
#[test]
fn ai_follow_up() {
    let (port, serving) = answering(2, BONJOUR.to_string());
    let temp = set_up(port);
    let core = core_in(temp.path()).core;
    block(core, ai::ai_ask(core, "hello".into(), None)).expect("answered");

    assert_eq!(
        block(core, ai::ai_follow_up(core, "again".into(), None)),
        Ok("bonjour".to_string())
    );
    serving.join().expect("served");
    assert_eq!(
        said(core),
        vec![
            turn("user", "hello"),
            turn("assistant", "bonjour"),
            turn("user", "again"),
            turn("assistant", "bonjour"),
        ]
    );
    assert_eq!(ai::ai_conversations(core).len(), 1);
}

/// Four megabytes of picture and a hundred thousand characters of text.
#[test]
fn ai_limits() {
    let limits = ai::ai_limits();
    assert_eq!((limits.image, limits.text), (4 * 1024 * 1024, 100_000));
}

/// The turn is told to stop and the card it was waiting on is refused.
#[test]
fn ai_stop() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let since = core.halt.mark();
    let (_, running) = raised(core);

    ai::ai_stop(core);
    assert!(core.halt.stopped(since));
    assert_eq!(block(core, running).expect("the asking ran"), refused());
}

/// A text file becomes an attachment; one that is not there says so.
#[test]
fn ai_attach() {
    let temp = crate::support::data_dir();
    let note = temp.path().join("note.txt");
    std::fs::write(&note, "hello").expect("the note");

    let attached = ai::ai_attach(note.to_string_lossy().into_owned()).expect("attached");
    assert_eq!(attached.name, "note.txt");
    assert!(attached.body.contains("hello"), "{}", attached.body);

    let missing = temp.path().join("not-here.txt").to_string_lossy().into_owned();
    let refusal = ai::ai_attach(missing).expect_err("refused");
    assert!(refusal.starts_with("Could not read not-here.txt"), "{refusal}");
}

/// Refused when the window cannot be drawn; asked for when it can.
#[test]
fn open_ask() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(
        block(core, ai::open_ask(core)),
        Err("the Ask window is not drawn natively yet".to_string())
    );
    built.shell.draws(Window::Ask);
    assert_eq!(block(core, ai::open_ask(core)), Ok(()));
    assert_eq!(built.shell.calls().last(), Some(&Call::Open(Window::Ask, "ask".to_string())));
}

/// A yes on the card lets the reading go ahead.
#[test]
fn ai_decide() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (card, running) = raised(core);

    ai::ai_decide(core, card.id, true);
    assert_eq!(block(core, running).expect("the asking ran"), None);
    assert_eq!(core.approval.outstanding(), None);
}

/// The card waiting, for a window that opened after it was raised.
#[test]
fn ai_outstanding() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(ai::ai_outstanding(core), None);

    let (card, running) = raised(core);
    let shown = ai::ai_outstanding(core).expect("the card");
    assert_eq!(shown.id, card.id);
    assert_eq!(
        (shown.title.as_str(), shown.subject.as_str(), shown.touches.as_str()),
        ("Read a file", r"C:\outside\a.txt", "your files")
    );
    ai::ai_refuse_pending(core);
    block(core, running).expect("the asking ran");
}

/// Everything waiting is refused.
#[test]
fn ai_refuse_pending() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (_, running) = raised(core);

    ai::ai_refuse_pending(core);
    assert_eq!(block(core, running).expect("the asking ran"), refused());
}

/// None before a question; the open one after.
#[test]
fn ai_conversations() {
    let temp = crate::support::data_dir();
    assert!(ai::ai_conversations(core_in(temp.path()).core).is_empty());

    let (_temp, core) = talked();
    let all = ai::ai_conversations(core);
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].title.as_str(), all[0].replies, all[0].open), ("hello", 1, true));
}

/// One goes by its id and the rest is answered; a name that is not one leaves them.
#[test]
fn ai_forget() {
    let (_temp, core) = talked();
    let id = ai::ai_conversations(core)[0].id.clone();

    assert_eq!(ai::ai_forget(core, "nobody".into()).len(), 1);
    assert!(ai::ai_forget(core, id).is_empty());
    assert!(ai::ai_transcript(core).is_empty());
}

/// Every conversation goes.
#[test]
fn ai_forget_all() {
    let (temp, core) = talked();

    ai::ai_forget_all(core);
    assert!(ai::ai_conversations(core).is_empty());
    assert!(
        ai::ai_conversations(core_in(temp.path()).core).is_empty(),
        "the file says so too"
    );
}

/// The open conversation is set aside, still listed and no longer open.
#[test]
fn ai_new() {
    let (_temp, core) = talked();

    ai::ai_new(core);
    assert!(ai::ai_transcript(core).is_empty());
    let all = ai::ai_conversations(core);
    assert_eq!(all.len(), 1);
    assert!(!all[0].open);
}

/// One set aside comes back whole; one that is not here says so.
#[test]
fn ai_resume() {
    let (_temp, core) = talked();
    let id = ai::ai_conversations(core)[0].id.clone();
    ai::ai_new(core);

    let back: Vec<(String, String)> = ai::ai_resume(core, id)
        .expect("resumed")
        .into_iter()
        .map(|turn| (turn.role, turn.text))
        .collect();
    assert_eq!(back, vec![turn("user", "hello"), turn("assistant", "bonjour")]);
    assert_eq!(
        ai::ai_resume(core, "nobody".into()).err(),
        Some("That conversation is no longer here.".to_string())
    );
}

fn provider(wire: Wire, base_url: &str, model: &str) -> Provider {
    Provider {
        id: "p".to_string(),
        name: "P".to_string(),
        wire,
        base_url: base_url.to_string(),
        model: model.to_string(),
        ..Provider::default()
    }
}

/// Claude Code's own aliases; nothing to ask with says what is missing; a
/// model on this machine is asked for its list.
#[test]
fn ai_models() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let ids = |models: Vec<ai::Model>| -> Vec<String> { models.into_iter().map(|one| one.id).collect() };

    assert_eq!(
        block(core, ai::ai_models(provider(Wire::ClaudeCode, "", ""))).map(ids),
        Ok(vec!["", "fable", "opus", "sonnet", "haiku"].into_iter().map(String::from).collect())
    );
    assert_eq!(
        block(core, ai::ai_models(provider(Wire::OpenAi, "", ""))).err(),
        Some("Give it an address and the models will list themselves.".to_string())
    );
    assert_eq!(
        block(core, ai::ai_models(provider(Wire::OpenAi, "https://api.x.ai/v1", ""))).err(),
        Some("Paste a key and the models will list themselves.".to_string())
    );

    let body = r#"{"data":[{"id":"m1"},{"id":"m2"}]}"#;
    let (port, serving) = answering(
        1,
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    let listed = block(
        core,
        ai::ai_models(provider(Wire::OpenAi, &format!("http://127.0.0.1:{port}/v1"), "")),
    );
    let asked = serving.join().expect("served");
    assert!(asked[0].starts_with("GET /v1/models "), "{}", asked[0]);
    assert_eq!(
        listed,
        Ok(vec![
            ai::Model {
                id: "m1".to_string(),
                label: "m1".to_string()
            },
            ai::Model {
                id: "m2".to_string(),
                label: "m2".to_string()
            },
        ])
    );
}

/// Each model as the chip reads it, in order.
#[test]
fn ai_named() {
    assert_eq!(
        ai::ai_named(vec![
            provider(Wire::OpenAi, "http://127.0.0.1:1/v1", "a-model"),
            provider(Wire::ClaudeCode, "", "opus"),
        ]),
        vec!["a-model".to_string(), "Opus".to_string()]
    );
}

/// The services on offer, each with a note, Claude Code and OpenAI among them.
#[test]
fn ai_known() {
    let known = ai::ai_known();
    let ids: Vec<&str> = known.iter().map(|one| one.provider.id.as_str()).collect();
    assert!(ids.contains(&"claudeCode") && ids.contains(&"openai"), "{ids:?}");
    assert!(known.iter().all(|one| !one.note.is_empty()));
}
