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
        block(core, chat::ask(core, &local(1), "   ", Vec::new())),
        Err("there is nothing to ask".to_string())
    );
    assert!(said(core).is_empty());

    let anthropic = Provider {
        wire: Wire::Anthropic,
        ..local(1)
    };
    let refused = block(core, chat::ask(core, &anthropic, "hello", Vec::new())).expect_err("refused");
    assert!(refused.starts_with("Flashrail cannot speak to that one yet."), "{refused}");

    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<chat::AiDone>(move |finished| {
        let _ = tx.lock().unwrap().send(finished.clone());
    });
    let (port, serving) = bonjour();
    assert_eq!(
        block(core, chat::ask(core, &local(port), "hello", Vec::new())),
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
        block(core, chat::ask(core, &local(port), "hello", Vec::new())),
        Ok("bonjour".to_string())
    );
    let asked = serving.join().expect("served");
    assert!(asked.starts_with("POST /v1/chat/completions "), "{asked}");
    let body: serde_json::Value =
        serde_json::from_str(&asked[asked.find("\r\n\r\n").expect("a body") + 4..]).expect("JSON");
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
    let core = core_in(temp.path()).core;
    let provider = Provider {
        id: "claudeCode".to_string(),
        name: "Claude Code".to_string(),
        wire: Wire::ClaudeCode,
        ..Provider::default()
    };

    let missing =
        block(core, chat::ask_finding_cli(core, &|| None, &provider, "hello", Vec::new()))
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
        block(core, chat::ask_finding_cli(core, &locate, &provider, "hello", Vec::new())),
        Ok("bonjour".to_string())
    );
    assert_eq!(
        std::fs::read_to_string(&heard).expect("the CLI read its input").trim(),
        "hello"
    );
    assert_eq!(said(core).last(), Some(&turn("assistant", "bonjour")));
}
