//! `ai::anthropic`: an Anthropic key in a chat, in Quick AI and in a one-shot, end to end.
//!
//! The Messages API is a stand-in on 127.0.0.1 answering with the event streams and error bodies
//! platform.claude.com documents; the key is built from repeated characters. Sentences are
//! written out in full, so each case reads the words a person sees.

use flashrail_core::ai::catalog::{words, Service, Verdict};
use flashrail_core::ai::chat::{self, AiDone, Finished};
use flashrail_core::ai::openai::Part;
use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::ai::{oneshot, tools};
use flashrail_core::commands::ai;
use flashrail_core::core::Core;
use serde_json::{json, Value};

use crate::support::{answering_each, core_in, data_dir, DataDir, QUIET_PREFS_JSON};

const OVERLOADED: &str = "Anthropic is busy right now. Try again in a minute.";

fn block<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

fn key() -> String {
    format!("sk-ant-api03-{}", "k".repeat(93))
}

fn claude(port: u16) -> Provider {
    Provider {
        id: "anthropic".into(),
        name: "Anthropic".into(),
        wire: Wire::Anthropic,
        base_url: format!("http://127.0.0.1:{port}"),
        api_key: key(),
        model: "claude-opus-5-5".into(),
        effort: None,
    }
}

fn fresh() -> (DataDir, &'static Core) {
    let temp = data_dir();
    let core = core_in(temp.path()).core;
    (temp, core)
}

/// A stream of `events`, each as its `event:` and `data:` lines.
fn stream(events: &[Value]) -> String {
    let mut out = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
    for event in events {
        out.push_str(&format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap_or_default()));
    }
    out
}

/// A refusal with `status`, `body` and any extra header lines.
fn refused(status: u16, body: &str, extra: &str) -> String {
    format!(
        "HTTP/1.1 {status} Refused\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn error(kind: &str, message: &str) -> String {
    json!({ "type": "error", "error": { "type": kind, "message": message }, "request_id": "req_stand_in" }).to_string()
}

fn began(input: u64) -> Value {
    json!({ "type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "content": [], "model": "claude-opus-5-5",
        "stop_reason": null, "usage": { "input_tokens": input, "cache_read_input_tokens": 0, "output_tokens": 1 },
    } })
}

fn opened(at: u64, block: Value) -> Value {
    json!({ "type": "content_block_start", "index": at, "content_block": block })
}

fn delta(at: u64, delta: Value) -> Value {
    json!({ "type": "content_block_delta", "index": at, "delta": delta })
}

fn closed(at: u64) -> Value {
    json!({ "type": "content_block_stop", "index": at })
}

fn ending(stop: &str, output: u64) -> Value {
    json!({ "type": "message_delta", "delta": { "stop_reason": stop, "stop_sequence": null }, "usage": { "output_tokens": output } })
}

fn stop() -> Value {
    json!({ "type": "message_stop" })
}

/// Thinking `thought` signed `signature`, then `text` when there is any, then one call per
/// `(id, tool, arguments)`, each streamed as the API streams it: an empty first piece, then the
/// arguments when there are any. Numbered as the API numbers blocks.
fn answer(thought: &str, signature: &str, text: &str, calls: &[(&str, &str, &str)]) -> String {
    let mut events = vec![
        began(900),
        opened(0, json!({ "type": "thinking", "thinking": "", "signature": "" })),
        delta(0, json!({ "type": "thinking_delta", "thinking": thought })),
        delta(0, json!({ "type": "signature_delta", "signature": signature })),
        closed(0),
    ];
    let mut at = 1;
    if !text.is_empty() {
        events.push(opened(at, json!({ "type": "text", "text": "" })));
        events.push(delta(at, json!({ "type": "text_delta", "text": text })));
        events.push(closed(at));
        at += 1;
    }
    for (id, tool, arguments) in calls {
        events.push(opened(at, json!({ "type": "tool_use", "id": id, "name": tool, "input": {} })));
        events.push(delta(at, json!({ "type": "input_json_delta", "partial_json": "" })));
        if !arguments.is_empty() {
            events.push(delta(at, json!({ "type": "input_json_delta", "partial_json": arguments })));
        }
        events.push(closed(at));
        at += 1;
    }
    events.push(ending(if calls.is_empty() { "end_turn" } else { "tool_use" }, 50));
    events.push(stop());
    stream(&events)
}

fn body_of(request: &str) -> Value {
    let at = request.find("\r\n\r\n").expect("a request with a body");
    serde_json::from_str(&request[at + 4..]).expect("a JSON body")
}

fn header_of(request: &str, name: &str) -> Option<String> {
    request.split("\r\n\r\n").next()?.lines().find_map(|line| {
        let (field, value) = line.split_once(':')?;
        field.trim().eq_ignore_ascii_case(name).then(|| value.trim().to_string())
    })
}

fn verdict(core: &'static Core) -> Option<Verdict> {
    core.keys.get("anthropic").and_then(|facts| facts.verdict)
}

fn kinds(message: &Value) -> Vec<String> {
    message["content"].as_array().map_or_else(Vec::new, |blocks| {
        blocks.iter().map(|block| block["type"].as_str().unwrap_or_default().to_string()).collect()
    })
}

#[test]
fn an_anthropic_key_chats() {
    let (_temp, core) = fresh();
    let (tx, rx) = std::sync::mpsc::channel::<Finished>();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<AiDone>(move |finished| {
        let _ = tx.lock().unwrap().send(finished.clone());
    });
    let (port, served) = answering_each(vec![answer("They said hello.", "sig-1", "Bonjour!", &[])]);

    assert_eq!(block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())), Ok("Bonjour!".to_string()));

    let asked = served.join().expect("served");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("POST /v1/messages "), "{}", asked[0]);
    assert_eq!(header_of(&asked[0], "x-api-key"), Some(key()));
    assert_eq!(header_of(&asked[0], "anthropic-version").as_deref(), Some("2026-10-21"));
    assert_eq!(header_of(&asked[0], "authorization"), None);
    let sent = body_of(&asked[0]);
    let mut fields: Vec<&str> = sent.as_object().expect("an object").keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(fields, ["max_tokens", "messages", "model", "output_config", "stream", "thinking", "tools"]);
    assert_eq!(sent["model"], "claude-opus-5-5");
    assert_eq!(sent["max_tokens"], 64_000);
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["thinking"], json!({ "type": "adaptive", "display": "summarized" }));
    assert_eq!(sent["output_config"], json!({ "effort": "medium" }));
    assert_eq!(sent["messages"], json!([{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]));
    let common = tools::as_request();
    let common = common.as_array().expect("the tools");
    let offered = sent["tools"].as_array().expect("the tools");
    assert_eq!(offered.len(), common.len());
    for (claude_shape, common_shape) in offered.iter().zip(common) {
        assert_eq!(claude_shape["name"], common_shape["function"]["name"]);
        assert_eq!(claude_shape["description"], common_shape["function"]["description"]);
        assert_eq!(claude_shape["input_schema"], common_shape["function"]["parameters"]);
        assert!(claude_shape.get("function").is_none() && claude_shape.get("type").is_none());
    }

    let turns = core.chat.transcript();
    assert_eq!(turns.len(), 2);
    assert_eq!((turns[1].role.as_str(), turns[1].text.as_str()), ("assistant", "Bonjour!"));
    assert!(turns[1].parts.iter().any(|part| matches!(part, Part::Thinking { text, .. } if text == "They said hello.")));

    let finished = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the turn was announced");
    assert_eq!(finished.model, "claude-opus-5-5");
    assert_eq!(finished.usage.map(|usage| (usage.input, usage.output)), Some((900, 50)));
    let cost = finished.cost.expect("priced at the published rate, wherever the service is reached");
    assert!((cost - (900.0 * 4.0 + 50.0 * 20.0) / 1_000_000.0).abs() < 1e-12, "{cost}");
    let rows = core.ledger.report(flashrail_core::dates::today());
    assert_eq!(rows[0].provider, "anthropic");
    assert_eq!(rows[0].models[0].model, "claude-opus-5-5");
    assert_eq!(verdict(core), Some(Verdict::Accepted));
}

#[test]
fn a_tool_round_goes_back_unchanged() {
    let (_temp, core) = fresh();
    let (port, served) = answering_each(vec![
        answer("Look around.", "sig-round-1", "Let me look. ", &[("toolu_1", "list_windows", ""), ("toolu_2", "no_such_tool", r#"{"query":"x"}"#)]),
        answer("Nothing there.", "sig-round-2", "Nothing matched.", &[]),
    ]);

    let answered = block(core, chat::ask(core, &claude(port), None, "what is open", Vec::new()));
    assert_eq!(answered, Ok("Let me look. Nothing matched.".to_string()));

    let asked = served.join().expect("served");
    assert_eq!(asked.len(), 2);
    let (first, second) = (body_of(&asked[0]), body_of(&asked[1]));
    assert_eq!(first["tools"], second["tools"], "the tools never change inside a turn");
    assert_eq!(first["thinking"], second["thinking"]);
    assert!(second.get("tool_choice").is_none());
    let messages = second["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0], first["messages"][0], "the history before the round is untouched");
    assert_eq!(
        messages[1],
        json!({ "role": "assistant", "content": [
            { "type": "thinking", "thinking": "Look around.", "signature": "sig-round-1" },
            { "type": "text", "text": "Let me look. " },
            { "type": "tool_use", "id": "toolu_1", "name": "list_windows", "input": {} },
            { "type": "tool_use", "id": "toolu_2", "name": "no_such_tool", "input": { "query": "x" } },
        ] })
    );
    assert_eq!(messages[2]["role"], "user");
    let results = messages[2]["content"].as_array().expect("the results");
    assert_eq!(results.len(), 2, "every result of a round goes back in one message");
    assert_eq!((results[0]["type"].as_str(), results[0]["tool_use_id"].as_str()), (Some("tool_result"), Some("toolu_1")));
    assert!(results[0].get("is_error").is_none(), "{}", results[0]);
    assert_eq!(results[1]["tool_use_id"], "toolu_2");
    assert_eq!(results[1]["is_error"], true);
    assert!(results[1]["content"].as_str().is_some_and(|said| said.contains("no tool called no_such_tool")), "{}", results[1]);

    let turns = core.chat.transcript();
    let steps: Vec<(String, String, Option<bool>)> = turns[1]
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Step { id, tool, ok, .. } => Some((id.clone(), tool.clone(), *ok)),
            _ => None,
        })
        .collect();
    assert_eq!(
        steps,
        vec![("toolu_1".into(), "list_windows".into(), Some(true)), ("toolu_2".into(), "no_such_tool".into(), Some(false))]
    );
}

#[test]
fn a_follow_up_after_a_tool_turn_sends_only_words() {
    let (_temp, core) = fresh();
    let (port, served) = answering_each(vec![
        answer("Look around.", "sig-1", "", &[("toolu_1", "list_windows", "")]),
        answer("Done.", "sig-2", "Two windows.", &[]),
        answer("Easy.", "sig-3", "The first one.", &[]),
    ]);

    assert_eq!(block(core, chat::ask(core, &claude(port), None, "what is open", Vec::new())), Ok("Two windows.".to_string()));
    assert_eq!(block(core, chat::ask(core, &claude(port), None, "which is newest", Vec::new())), Ok("The first one.".to_string()));

    let asked = served.join().expect("served");
    assert_eq!(asked.len(), 3);
    let follow_up = body_of(&asked[2]);
    let messages = follow_up["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 3);
    for message in messages {
        assert_eq!(kinds(message), ["text"], "a later turn carries no thinking, calls or results: {message}");
    }
    assert_eq!(messages[1], json!({ "role": "assistant", "content": [{ "type": "text", "text": "Two windows." }] }));
}

#[test]
fn the_last_round_keeps_the_tools_and_asks_for_words() {
    let (_temp, core) = fresh();
    let mut answers: Vec<String> = (1..=6)
        .map(|round| {
            let id = format!("toolu_{round}");
            answer("Again.", &format!("sig-{round}"), "", &[(id.as_str(), "no_such_tool", "")])
        })
        .collect();
    answers.push(answer("Enough.", "sig-last", "Here is what I found.", &[]));
    let (port, served) = answering_each(answers);

    let answered = block(core, chat::ask(core, &claude(port), None, "keep looking", Vec::new()));
    assert_eq!(answered, Ok("Here is what I found.".to_string()));

    let asked: Vec<Value> = served.join().expect("served").iter().map(|request| body_of(request)).collect();
    assert_eq!(asked.len(), 7);
    for pair in asked.windows(2) {
        let (before, after) = (pair[0]["messages"].as_array().expect("a"), pair[1]["messages"].as_array().expect("b"));
        assert_eq!(&after[..before.len()], &before[..], "a later request rewrote the history");
        assert_eq!(pair[0]["tools"], pair[1]["tools"]);
        assert_eq!(pair[0]["thinking"], pair[1]["thinking"]);
    }
    let last = &asked[6];
    assert_eq!(last["tool_choice"], json!({ "type": "none" }));
    let content = last["messages"].as_array().and_then(|messages| messages.last()).expect("the last message")["content"].clone();
    let content = content.as_array().expect("blocks");
    assert_eq!(content[0]["type"], "tool_result");
    let said = content.last().expect("a block");
    assert_eq!(said["type"], "text");
    assert!(said["text"].as_str().unwrap_or_default().starts_with("You have used every step available."), "{said}");
}

#[test]
fn refusals_teach_the_key_and_read_plainly() {
    let cap = json!({ "type": "error", "error": { "type": "rate_limit_error",
        "message": "You have reached your API usage limits", "details": { "error_code": "enforced_spend_limit_reached" } } })
    .to_string();
    let low = "Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits.";
    let cases = [
        (401, error("authentication_error", "invalid x-api-key"), words::not_accepted(Service::Anthropic), Some(Verdict::NotAccepted)),
        (402, error("billing_error", "Your credit balance is too low"), words::no_credit(Service::Anthropic), Some(Verdict::NoCredit)),
        (400, error("invalid_request_error", low), words::no_credit(Service::Anthropic), Some(Verdict::NoCredit)),
        (429, cap, words::spend_limit(), Some(Verdict::SpendLimit)),
    ];
    for (status, body, sentence, learned) in cases {
        let (_temp, core) = fresh();
        let (port, served) = answering_each(vec![refused(status, &body, "")]);
        assert_eq!(block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())), Err(sentence), "{status}");
        assert_eq!(served.join().expect("served").len(), 1, "{status} was sent again");
        assert_eq!(verdict(core), learned, "{status}");
        assert_eq!(core.chat.transcript().len(), 1, "the question stays and no answer is kept");
    }
}

#[test]
fn an_overloaded_api_is_tried_three_times() {
    let busy = refused(529, &error("overloaded_error", "Overloaded"), "retry-after: 0\r\n");

    let (_temp, core) = fresh();
    let (port, served) = answering_each(vec![busy.clone(), busy.clone(), busy.clone()]);
    assert_eq!(block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())), Err(OVERLOADED.to_string()));
    assert_eq!(served.join().expect("served").len(), 3);
    assert_eq!(verdict(core), None, "a busy service says nothing about the key");

    let (_temp, core) = fresh();
    let (port, served) = answering_each(vec![busy, answer("Hi.", "sig", "Hello again.", &[])]);
    assert_eq!(block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())), Ok("Hello again.".to_string()));
    assert_eq!(served.join().expect("served").len(), 2);

    let (_temp, core) = fresh();
    let early = stream(&[began(10), json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } })]);
    let (port, served) = answering_each(vec![early, answer("Hi.", "sig", "Hello late.", &[])]);
    assert_eq!(block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())), Ok("Hello late.".to_string()));
    assert_eq!(served.join().expect("served").len(), 2, "an error before any word is tried again");

    let (_temp, core) = fresh();
    let midway = stream(&[
        began(10),
        opened(0, json!({ "type": "text", "text": "" })),
        delta(0, json!({ "type": "text_delta", "text": "Part" })),
        json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } }),
    ]);
    let (port, served) = answering_each(vec![midway]);
    assert_eq!(block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())), Err(OVERLOADED.to_string()));
    assert_eq!(served.join().expect("served").len(), 1, "an answer already begun is not asked again");

    let (_temp, core) = fresh();
    let (port, served) = answering_each(vec![refused(429, &error("rate_limit_error", "Too many"), "retry-after: 30\r\n")]);
    assert_eq!(
        block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())),
        Err("Anthropic is limiting how often this key can ask. Wait a moment, then try again.".to_string())
    );
    assert_eq!(served.join().expect("served").len(), 1, "a long asked-for wait is said, not sat through");
}

#[test]
fn a_stop_during_a_wait_ends_the_question_at_once() {
    let (_temp, core) = fresh();
    let busy = refused(529, &error("overloaded_error", "Overloaded"), "retry-after: 5\r\n");
    let (port, served) = answering_each(vec![busy]);
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        ai::ai_stop(core);
    });
    let began = std::time::Instant::now();
    assert_eq!(block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())), Ok(String::new()));
    let took = began.elapsed();
    stopper.join().expect("stopped");
    assert!(took < std::time::Duration::from_secs(4), "the five-second wait ends with the stop, took {took:?}");
    assert_eq!(served.join().expect("served").len(), 1, "nothing is asked once stopped");
}

#[test]
fn a_declined_question_says_so() {
    let (_temp, core) = fresh();
    let declined = stream(&[
        began(10),
        opened(0, json!({ "type": "text", "text": "" })),
        delta(0, json!({ "type": "text_delta", "text": "Sure, here" })),
        json!({ "type": "message_delta",
            "delta": { "stop_reason": "refusal", "stop_details": { "type": "refusal", "category": "cyber", "explanation": null } },
            "usage": { "output_tokens": 3 } }),
        stop(),
    ]);
    let (port, served) = answering_each(vec![declined, answer("Fine.", "sig-2", "Here is a safer way.", &[])]);
    let said = block(core, chat::ask(core, &claude(port), None, "the declined question", Vec::new())).expect_err("declined");
    assert!(said.starts_with("Claude declined to answer this."), "{said}");
    let turns = core.chat.transcript();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].role, "user");
    assert_eq!(verdict(core), None);

    assert_eq!(
        block(core, chat::ask(core, &claude(port), None, "a reworded one", Vec::new())),
        Ok("Here is a safer way.".to_string())
    );
    let asked = served.join().expect("served");
    assert_eq!(asked.len(), 2);
    let sent = body_of(&asked[1])["messages"].to_string();
    assert!(sent.contains("a reworded one"), "{sent}");
    assert!(!sent.contains("the declined question"), "a declined question is never sent again: {sent}");
    let texts: Vec<String> = core.chat.transcript().into_iter().map(|turn| turn.text).collect();
    assert_eq!(texts, ["the declined question", "a reworded one", "Here is a safer way."], "the conversation still shows it");
}

#[test]
fn an_answer_that_stops_arriving_says_so() {
    let (_temp, core) = fresh();
    let cut = stream(&[
        began(10),
        opened(0, json!({ "type": "text", "text": "" })),
        delta(0, json!({ "type": "text_delta", "text": "The first half" })),
    ]);
    let (port, served) = answering_each(vec![cut]);
    let said = block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())).expect("what arrived is kept");
    served.join().expect("served");
    assert_eq!(said, "The first half\n\nThe answer stopped arriving part way, so it may be incomplete.");

    let (_temp, core) = fresh();
    let (port, served) = answering_each(vec![stream(&[began(10)])]);
    assert_eq!(
        block(core, chat::ask(core, &claude(port), None, "hello", Vec::new())),
        Err("Anthropic stopped answering before it said anything. Try again.".to_string())
    );
    served.join().expect("served");
}

#[test]
fn a_one_shot_asks_without_tools() {
    let (_temp, core) = fresh();
    let (port, served) = answering_each(vec![answer("Fix the verb.", "sig", "  They're going home.  ", &[])]);
    assert_eq!(
        block(core, oneshot::complete(core, &claude(port), "Fix the grammar.", "their going home")),
        Ok("They're going home.".to_string())
    );
    let sent = body_of(&served.join().expect("served")[0]);
    assert_eq!(sent["system"], "Fix the grammar.");
    for absent in ["tools", "tool_choice", "thinking", "output_config"] {
        assert!(sent.get(absent).is_none(), "{absent}");
    }
    assert_eq!(sent["messages"], json!([{ "role": "user", "content": [{ "type": "text", "text": "their going home" }] }]));
}

#[test]
fn quick_ai_answers_with_an_anthropic_default() {
    let (port, served) = answering_each(vec![answer("Greet them.", "sig", "Hello!", &[])]);
    let temp = data_dir();
    let mut prefs: Value = serde_json::from_str(QUIET_PREFS_JSON).expect("the quiet preferences");
    prefs["ai"] = json!({
        "provider": "anthropic",
        "providers": [{
            "id": "anthropic",
            "name": "Anthropic",
            "wire": "anthropic",
            "baseUrl": format!("http://127.0.0.1:{port}"),
            "apiKey": key(),
            "model": "claude-opus-5-5",
        }],
    });
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("the preferences");
    let core = core_in(temp.path()).core;

    let ready = block(core, ai::ai_ready(core)).expect("ready");
    assert_eq!(ready.kind, "key", "a keyed service reached through a local address still reads as a key");
    assert!(ready.price.is_some());
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("Hello!".to_string()));
    assert!(served.join().expect("served")[0].starts_with("POST /v1/messages "));
}
