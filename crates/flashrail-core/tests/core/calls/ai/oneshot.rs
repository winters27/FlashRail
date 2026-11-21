//! `ai::oneshot`: one instruction, one answer, no tools.
//!
//! Neither case reaches a real AI service: the HTTP one is answered by a
//! listener on this machine, the CLI one by a stand-in batch file.

use std::io::{Read, Write};

use flashrail_core::ai::provider::{Provider, Wire};

use crate::support::core_in;

/// Over HTTP: the instruction and the text go to the provider's endpoint with
/// no tools, and the streamed answer comes back whole.
#[test]
fn over_http() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local listener");
    let port = listener.local_addr().expect("its port").port();
    let serving = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the request");
        let mut seen = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = stream.read(&mut buffer).expect("the request reads");
            seen.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&seen);
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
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

    let provider = Provider {
        id: "local".to_string(),
        name: "Local".to_string(),
        wire: Wire::OpenAi,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        model: "a-model".to_string(),
        ..Provider::default()
    };
    let answer = built.core.threads.handle().block_on(flashrail_core::ai::oneshot::over_http(
        built.core,
        &provider,
        "Translate into French.",
        "hello",
    ));

    let asked = serving.join().expect("the listener answered");
    assert_eq!(answer, Ok("bonjour".to_string()));
    assert!(asked.starts_with("POST /v1/chat/completions "), "{asked}");
    let body: serde_json::Value =
        serde_json::from_str(&asked[asked.find("\r\n\r\n").unwrap() + 4..]).expect("a JSON body");
    assert_eq!(body["messages"][0]["content"], "Translate into French.");
    assert_eq!(body["messages"][1]["content"], "hello");
    assert!(body.get("tools").is_none(), "a one-shot offers no tools: {body}");
}

/// Through the Claude Code binary: the text goes in on its standard input,
/// it runs in a folder of its own under the data folder, and the text events
/// it prints are the answer.
#[test]
fn through_the_cli() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let said = temp.path().join("said.txt");
    let binary = temp.path().join("claude.cmd");
    std::fs::write(
        &binary,
        format!(
            "@findstr \"^\" > \"{}\"\r\n\
             @echo {{\"type\":\"stream_event\",\"event\":{{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"bonjour\"}}}}}}\r\n\
             @echo {{\"type\":\"result\",\"is_error\":false,\"result\":\"bonjour\"}}\r\n",
            said.display()
        ),
    )
    .expect("a stand-in CLI");

    let provider = Provider {
        id: "claudeCode".to_string(),
        name: "Claude Code".to_string(),
        wire: Wire::ClaudeCode,
        ..Provider::default()
    };
    let answer = built.core.threads.handle().block_on(flashrail_core::ai::oneshot::through_the_cli(
        built.core,
        &binary,
        &provider,
        "Translate into French.",
        "hello",
    ));

    assert_eq!(answer, Ok("bonjour".to_string()));
    assert_eq!(
        std::fs::read_to_string(&said).expect("the CLI read its input").trim(),
        "hello",
        "the text arrives on standard input"
    );
}
