//! `ai::chat`: one turn of a conversation, over HTTP or through Claude Code.
//!
//! The model is a one-request server on 127.0.0.1 or a stand-in CLI in the
//! case's own folder, so nothing leaves this machine.

use std::io::{Read, Write};

use flashrail_core::ai::chat;
use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::core::Core;

use crate::support::core_in;

fn block<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

/// Answers one request on 127.0.0.1 with a streamed "bonjour", handing back the request.
fn bonjour() -> (u16, std::thread::JoinHandle<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its port").port();
    let serving = std::thread::spawn(move || {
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
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
                  data: {\"choices\":[{\"delta\":{\"content\":\"bon\"}}]}\n\n\
                  data: {\"choices\":[{\"delta\":{\"content\":\"jour\"}}]}\n\n\
                  data: [DONE]\n\n",
            )
            .expect("the answer is written");
        String::from_utf8_lossy(&seen).into_owned()
    });
    (port, serving)
}

fn local(port: u16) -> Provider {
    Provider {
        id: "local".to_string(),
        name: "Local".to_string(),
        wire: Wire::OpenAi,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        model: "a-model".to_string(),
        ..Provider::default()
    }
}

fn said(core: &'static Core) -> Vec<(String, String)> {
    core.chat
        .transcript()
        .into_iter()
        .map(|turn| (turn.role, turn.text))
        .collect()
}

fn turn(role: &str, text: &str) -> (String, String) {
    (role.to_string(), text.to_string())
}

/// Nothing to ask is refused before anything is said; a provider whose shape
/// is not written yet says so; an answer is said, counted and announced.
#[test]
fn ask() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        block(core, chat::ask(core, &local(1), None, "   ", Vec::new())),
        Err("there is nothing to ask".to_string())
    );
    assert!(said(core).is_empty());

    let anthropic = Provider {
        wire: Wire::Anthropic,
        ..local(1)
    };
    let refused = block(core, chat::ask(core, &anthropic, None, "hello", Vec::new())).expect_err("refused");
    assert!(refused.starts_with("Flashrail cannot speak to that one yet."), "{refused}");

    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<chat::AiDone>(move |finished| {
        let _ = tx.lock().unwrap().send(finished.clone());
    });
    let (port, serving) = bonjour();
    assert_eq!(
        block(core, chat::ask(core, &local(port), None, "hello", Vec::new())),
        Ok("bonjour".to_string())
    );
    serving.join().expect("served");
    rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the turn was announced");
    assert_eq!(core.ledger.report(flashrail_core::dates::today())[0].provider, "local");
}

/// Over HTTP the conversation so far goes out with Flashrail's tools offered.
#[test]
fn over_http() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (port, serving) = bonjour();

    assert_eq!(
        block(core, chat::ask(core, &local(port), None, "hello", Vec::new())),
        Ok("bonjour".to_string())
    );
    let asked = serving.join().expect("served");
    assert!(asked.starts_with("POST /v1/chat/completions "), "{asked}");
    let body: serde_json::Value =
        serde_json::from_str(&asked[asked.find("\r\n\r\n").expect("a body") + 4..]).expect("JSON");
    assert_eq!(body["messages"][0]["role"], "user", "no instructions, no system message");
    assert!(body.get("reasoning_effort").is_none(), "{body}");
    let names: Vec<&str> = body["tools"]
        .as_array()
        .expect("tools are offered")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert!(names.contains(&"search_flashrail") && names.contains(&"run_action"), "{names:?}");
    assert_eq!(said(core), vec![turn("user", "hello"), turn("assistant", "bonjour")]);
}

/// Flashrail's own MCP server is started once and named in a config the CLI can
/// be pointed at, which goes when it is dropped.
#[test]
fn the_toolset() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let config = block(core, chat::the_toolset(core, temp.path())).expect("a config");
    assert_eq!(config.path(), temp.path().join("mcp.json"));
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(config.path()).expect("written")).expect("JSON");
    let reachable = block(core, core.mcp_link.reachable(core)).expect("started");
    let bridge = flashrail_core::ai::mcp::link::this_program().expect("this program");
    assert_eq!(
        written,
        flashrail_core::ai::mcp::config(&bridge, reachable.port, &reachable.token)
    );
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", reachable.port)).is_ok(),
        "the server is listening"
    );

    let again = block(core, chat::the_toolset(core, temp.path())).expect("a config");
    let rewritten: serde_json::Value =
        serde_json::from_slice(&std::fs::read(again.path()).expect("written")).expect("JSON");
    assert_eq!(rewritten, written, "the same server, not a second one");
    drop(again);
    drop(config);
    assert!(!temp.path().join("mcp.json").exists(), "the secret does not stay on disk");
}

/// A CLI that is not found says so; a stand-in is handed the question on its
/// input and its text is the answer.
#[test]
fn through_the_cli() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let core = core_keeping_in_mind(&temp, "Answer like a pirate.");
    let provider = Provider {
        id: "claudeCode".to_string(),
        name: "Claude Code".to_string(),
        wire: Wire::ClaudeCode,
        ..Provider::default()
    };

    let missing =
        block(core, chat::ask_finding_cli(core, &|| None, &provider, None, "hello", Vec::new()))
            .expect_err("not found");
    assert!(missing.starts_with("Claude Code is not installed"), "{missing}");

    let heard = temp.path().join("heard.txt");
    let binary = temp.path().join("claude.cmd");
    std::fs::write(
        &binary,
        format!(
            "@findstr \"^\" > \"{}\"\r\n\
             @echo {{\"type\":\"stream_event\",\"event\":{{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"bonjour\"}}}}}}\r\n\
             @echo {{\"type\":\"result\",\"is_error\":false,\"result\":\"bonjour\"}}\r\n",
            heard.display()
        ),
    )
    .expect("a stand-in CLI");
    let found = binary.clone();
    let locate = move || Some(found.clone());

    assert_eq!(
        block(core, chat::ask_finding_cli(core, &locate, &provider, None, "hello", Vec::new())),
        Ok("bonjour".to_string())
    );
    assert_eq!(
        std::fs::read_to_string(&heard).expect("the CLI read its input").trim(),
        "hello",
        "Claude Code is not handed the instructions"
    );
    assert_eq!(said(core).last(), Some(&turn("assistant", "bonjour")));
}

/// A core whose preferences are the quiet ones, keeping `instructions` in mind.
fn core_keeping_in_mind(temp: &crate::support::DataDir, instructions: &str) -> &'static Core {
    let mut prefs: serde_json::Value =
        serde_json::from_str(crate::support::QUIET_PREFS_JSON).expect("the quiet preferences");
    prefs["ai"] = serde_json::json!({ "instructions": instructions });
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("the preferences");
    core_in(temp.path()).core
}

fn gemini(port: u16, model: &str) -> Provider {
    Provider {
        id: "google".to_string(),
        name: "Google Gemini".to_string(),
        wire: Wire::OpenAi,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        model: model.to_string(),
        ..Provider::default()
    }
}

/// What one answer recorded, and every `AiThought` it published, after its first words came
/// `delay` after the request.
fn answered_after(model: &str, delay: std::time::Duration) -> (Vec<flashrail_core::ai::openai::Part>, Vec<u64>) {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<chat::AiThought>(move |thought| {
        let _ = tx.lock().unwrap().send(thought.ms);
    });
    let (port, served) = crate::support::recorded(1, delay, |_, _| crate::support::streamed("bonjour"));
    assert_eq!(
        block(core, chat::ask(core, &gemini(port, model), None, "hello", Vec::new())),
        Ok("bonjour".to_string())
    );
    served.join().expect("served");
    let parts = core.chat.transcript().last().expect("the answer").parts.clone();
    (parts, rx.try_iter().collect())
}

/// A model that thinks without streaming it is shown as having thought, timed from the request
/// to its first words, once that wait reaches a second at a level other than Off.
#[test]
fn silent_thinking_is_timed_from_the_request() {
    use flashrail_core::ai::openai::Part;

    let (parts, thoughts) = answered_after("gemini-3.8-flash", std::time::Duration::from_millis(1_200));
    assert_eq!(parts.len(), 2, "{parts:?}");
    match &parts[0] {
        Part::Thinking { text, ms } => {
            assert!(text.is_empty(), "{text}");
            assert!(ms.is_some_and(|ms| ms >= 1_000), "{ms:?}");
        }
        other => panic!("the thinking comes first, not {other:?}"),
    }
    assert_eq!(parts[1], Part::Text { text: "bonjour".to_string() });
    assert_eq!(thoughts.len(), 1, "{thoughts:?}");
    assert!(thoughts[0] >= 1_000, "{thoughts:?}");

    let (parts, thoughts) = answered_after("gemini-3.8-flash", std::time::Duration::from_millis(50));
    assert_eq!(parts, vec![Part::Text { text: "bonjour".to_string() }], "a quick answer did not think");
    assert!(thoughts.is_empty(), "{thoughts:?}");

    let (parts, thoughts) = answered_after("gemini-2.5-flash-lite", std::time::Duration::from_millis(1_200));
    assert_eq!(parts, vec![Part::Text { text: "bonjour".to_string() }], "a model thinking Off did not think");
    assert!(thoughts.is_empty(), "{thoughts:?}");
}

/// Standing instructions go first in every request as a system message, and are not stored.
#[test]
fn instructions_go_first_and_are_not_kept() {
    let temp = crate::support::data_dir();
    let core = core_keeping_in_mind(&temp, "Keep it short.");
    let (port, served) = crate::support::recorded(2, std::time::Duration::ZERO, |_, _| crate::support::streamed("bonjour"));

    for question in ["hello", "again"] {
        assert_eq!(
            block(core, chat::ask(core, &local(port), None, question, Vec::new())),
            Ok("bonjour".to_string())
        );
    }
    let bodies = served.join().expect("served");
    for body in &bodies {
        let body: serde_json::Value = serde_json::from_str(body).expect("JSON");
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(
            messages[0]["content"],
            "The person you're helping asked you to keep this in mind:\n\nKeep it short."
        );
        assert_eq!(messages[1]["content"], "hello");
        let systems = messages.iter().filter(|message| message["role"] == "system").count();
        assert_eq!(systems, 1, "the instructions were stored and sent twice: {body}");
    }
    assert_eq!(bodies.len(), 2);
}
