//! `commands::ai`'s turns: one at a time behind the core's gate, each opened by `AiTurn` and
//! closed by `AiDone` or `AiFailed`; Stop is prompt and never cuts an allowed action in half; Again
//! and Edit replace only a finished answer; a chat can be renamed, pinned and copied.
//!
//! Every model is a stand-in on 127.0.0.1 that records each request's body; saved chats are
//! written as the conversations file before the core is built.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_core::action::{Action, ActionCtx, Capability, Outcome, Undo};
use flashrail_core::ai::approval::AiAsking;
use flashrail_core::ai::chat::{self, AiDone, AiFailed, AiNoted, AiSaid, AiThought, AiTurn};
use flashrail_core::commands::ai;
use flashrail_core::core::Core;
use flashrail_core::object::{Object, ObjectKind};
use serde_json::{json, Value};

use crate::support::{core_in, data_dir, recorded, recorded_in_pieces, refused, streamed, DataDir, QUIET_PREFS_JSON};

fn block<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

fn ran<T>(core: &'static Core, running: tokio::task::JoinHandle<Option<T>>) -> T {
    block(core, running).expect("the work ran").expect("the core was not stopping")
}

const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

const STOP_AT: Duration = Duration::from_millis(200);
const PROMPTLY: Duration = Duration::from_millis(500);
const LONG: Duration = Duration::from_secs(3);

fn said_line(words: &str) -> String {
    format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": words } }] }))
}

fn thought_line(words: &str) -> String {
    format!("data: {}\n\n", json!({ "choices": [{ "delta": { "reasoning_content": words } }] }))
}

/// A stream that sends `first`, then waits `pause` before ending with `rest`.
fn pausing(first: String, pause: Duration, rest: &str) -> Vec<(Duration, String)> {
    vec![
        (Duration::ZERO, format!("{HEAD}{first}")),
        (pause, format!("{}data: [DONE]\n\n", said_line(rest))),
    ]
}

/// A stream asking for `run_action` on the text "hello" once per action named, in order.
fn acting(actions: &[&str]) -> String {
    let mut out = HEAD.to_string();
    for (index, action) in actions.iter().enumerate() {
        let arguments = json!({ "action": action, "target": "hello", "kind": "text" }).to_string();
        let piece = json!({ "choices": [{ "delta": { "tool_calls": [{
            "index": index,
            "id": format!("call_{index}"),
            "type": "function",
            "function": { "name": "run_action", "arguments": arguments },
        }] } }] });
        out.push_str(&format!("data: {piece}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out
}

fn local_at(port: u16) -> Value {
    json!({
        "provider": "local",
        "providers": [{
            "id": "local",
            "name": "Local",
            "wire": "openAi",
            "baseUrl": format!("http://127.0.0.1:{port}/v1"),
            "model": "a-model",
        }],
    })
}

/// A saved chat named by its first question, each pair a question and its answer; an empty answer
/// leaves the question unanswered.
fn saved(id: &str, pairs: &[(&str, &str)]) -> Value {
    let mut messages = Vec::new();
    for (question, answer) in pairs {
        messages.push(json!({ "role": "user", "content": question }));
        if !answer.is_empty() {
            messages.push(json!({ "role": "assistant", "content": answer }));
        }
    }
    json!({
        "id": id,
        "title": pairs.first().map(|(question, _)| *question).unwrap_or_default(),
        "last": 1_788_201_736,
        "messages": messages,
        "answerer": { "provider": "local", "model": "a-model" },
    })
}

/// A core whose preferences are the quiet ones with `ai` as their AI section, and whose saved
/// chats are `chats`.
fn quiet_core(ai: Value, chats: Vec<Value>) -> (DataDir, &'static Core) {
    let temp = data_dir();
    let mut prefs: Value = serde_json::from_str(QUIET_PREFS_JSON).expect("the quiet preferences");
    prefs["ai"] = ai;
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("the preferences");
    if !chats.is_empty() {
        std::fs::write(temp.path().join("conversations.json"), Value::Array(chats).to_string()).expect("the chats");
    }
    let core = core_in(temp.path()).core;
    (temp, core)
}

fn said_in(core: &'static Core, id: &str) -> Vec<(String, String)> {
    ai::ai_transcript_of(core, id.to_string())
        .expect("the chat is here")
        .0
        .into_iter()
        .map(|turn| (turn.role, turn.text))
        .collect()
}

fn turns(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(role, text)| (role.to_string(), text.to_string())).collect()
}

fn asked_in(body: &str) -> Vec<String> {
    let body: Value = serde_json::from_str(body).expect("a JSON body");
    body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|message| format!("{}: {}", message["role"].as_str().unwrap_or(""), message["content"].as_str().unwrap_or("")))
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Ev {
    Turn(u64, String),
    Said(String),
    Thought,
    Noted(String),
    Done,
    Failed(String),
}

/// Every turn event published from now on, in order.
struct Heard {
    log: Arc<Mutex<Vec<Ev>>>,
    _subscriptions: Vec<flashrail_core::bus::Subscription>,
}

fn into(log: &Arc<Mutex<Vec<Ev>>>) -> impl Fn(Ev) + Send + Sync + 'static {
    let log = log.clone();
    move |event| log.lock().unwrap().push(event)
}

fn hear(core: &'static Core) -> Heard {
    let log = Arc::new(Mutex::new(Vec::new()));
    let (turn, said, thought, noted, done, failed) = (into(&log), into(&log), into(&log), into(&log), into(&log), into(&log));
    let subscriptions = vec![
        core.bus.subscribe::<AiTurn>(move |begun| turn(Ev::Turn(begun.token, begun.conversation.clone()))),
        core.bus.subscribe::<AiSaid>(move |piece| said(Ev::Said(piece.clone()))),
        core.bus.subscribe::<AiThought>(move |_| thought(Ev::Thought)),
        core.bus.subscribe::<AiNoted>(move |note| noted(Ev::Noted(note.words.clone()))),
        core.bus.subscribe::<AiDone>(move |_| done(Ev::Done)),
        core.bus.subscribe::<AiFailed>(move |why| failed(Ev::Failed(why.clone()))),
    ];
    Heard { log, _subscriptions: subscriptions }
}

impl Heard {
    fn events(&self) -> Vec<Ev> {
        self.log.lock().unwrap().clone()
    }

    /// When `seen` first holds of what was heard, failing the case after ten seconds.
    fn until(&self, what: &str, seen: impl Fn(&[Ev]) -> bool) -> Instant {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if seen(&self.events()) {
                return Instant::now();
            }
            assert!(Instant::now() < deadline, "waited for {what}: {:?}", self.events());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn ended(&self, turns: usize) -> Instant {
        self.until("the turn to end", |events| {
            events.iter().filter(|event| matches!(event, Ev::Done | Ev::Failed(_))).count() >= turns
        })
    }

    fn notes(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Ev::Noted(words) => Some(words),
                _ => None,
            })
            .collect()
    }
}

/// Stops the turn of `token` and answers how long its block took to end after that.
fn stop_and_time(heard: &Heard, core: &'static Core, token: u64, turns: usize) -> Duration {
    let stopped = Instant::now();
    ai::ai_stop_turn(core, token);
    heard.ended(turns) - stopped
}

/// An action that changes something only after a card is allowed, taking `TAKES` to do it.
struct Changes;

const TAKES: Duration = Duration::from_secs(1);

#[async_trait::async_trait]
impl Action for Changes {
    fn id(&self) -> &str {
        "test.changes"
    }

    fn title(&self) -> &str {
        "Change it"
    }

    fn icon(&self) -> &'static str {
        "Circle"
    }

    fn accepts(&self, kind: ObjectKind) -> bool {
        kind == ObjectKind::Text
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[Capability::SystemControl]
    }

    async fn run(&self, _ctx: &ActionCtx, _object: &Object) -> Result<Outcome, String> {
        tokio::time::sleep(TAKES).await;
        Ok(Outcome::undoable("Changed it".to_string(), Undo::RestoreClipboard { text: "before".into() }))
    }
}

fn card_up(core: &'static Core) -> flashrail_core::ai::approval::Asking {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(card) = core.approval.outstanding() {
            return card;
        }
        assert!(Instant::now() < deadline, "no card was raised");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// R-B38: two questions at once run one after the other; every event of the second follows the
/// first's `AiDone`, and each block opens with its own `AiTurn`. The first is stopped and says why
/// (R-B46 Asked).
#[test]
fn two_questions_at_once_each_have_their_own_block() {
    let (port, _served) = recorded_in_pieces(2, |index, _| match index {
        0 => pausing(said_line("one"), LONG, " more"),
        _ => vec![(Duration::ZERO, streamed("two"))],
    });
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    let heard = hear(core);

    let (first, second) = (ai::ai_turn_token(), ai::ai_turn_token());
    let asking = core.run(ai::ai_ask(core, first, "first".into(), None));
    heard.until("the first words", |events| events.contains(&Ev::Said("one".into())));
    assert_eq!(block(core, ai::ai_ask(core, second, "second".into(), None)), Ok("two".to_string()));
    assert_eq!(ran(core, asking), Ok("one".to_string()));

    let events = heard.events();
    let opened: Vec<(u64, String)> = events
        .iter()
        .filter_map(|event| match event {
            Ev::Turn(token, id) => Some((*token, id.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(opened.len(), 2, "{events:?}");
    assert_ne!(opened[0].1, opened[1].1);
    assert_eq!(
        events,
        vec![
            Ev::Turn(first, opened[0].1.clone()),
            Ev::Said("one".into()),
            Ev::Noted("Stopped because another question was asked.".into()),
            Ev::Done,
            Ev::Turn(second, opened[1].1.clone()),
            Ev::Said("two".into()),
            Ev::Done,
        ]
    );
    assert_eq!(said_in(core, &opened[0].1), turns(&[("user", "first"), ("assistant", "one")]));
}

/// R-B38, R-B26: a turn whose setup fails once it has the gate still ends its block with
/// `AiFailed`, and the gate is let go after it.
#[test]
fn a_turn_whose_setup_fails_after_it_began_ends_its_block() {
    let (_temp, core) = quiet_core(local_at(1), vec![saved("chat:1", &[("hello", "bonjour")])]);
    let heard = hear(core);

    let gate = block(core, core.chat.gate.lock());
    let before = core.halt.mark();
    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_follow_up(core, token, "chat:1".into(), "again".into(), None));
    let deadline = Instant::now() + Duration::from_secs(10);
    while core.halt.mark() == before {
        assert!(Instant::now() < deadline, "the follow-up never reached the gate");
        std::thread::sleep(Duration::from_millis(2));
    }
    block(core, ai::ai_remove_key(core, "local".into())).ok();
    drop(gate);

    let failed = ran(core, asking).expect_err("nobody is left to answer");
    assert_eq!(heard.events(), vec![Ev::Turn(token, "chat:1".into()), Ev::Failed(failed)]);
    assert!(core.chat.gate.try_lock().is_ok(), "the gate was kept");
    assert!(!core.chat.in_flight("chat:1"));
}

/// A command waiting for the gate whose token is stopped answers "Stopped." without running.
#[test]
fn a_waiting_turn_stopped_by_its_token_never_runs() {
    let (_temp, core) = quiet_core(local_at(1), Vec::new());
    let heard = hear(core);

    let gate = block(core, core.chat.gate.lock());
    let before = core.halt.mark();
    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "hello".into(), None));
    let deadline = Instant::now() + Duration::from_secs(10);
    while core.halt.mark() == before {
        assert!(Instant::now() < deadline, "the question never reached the gate");
        std::thread::sleep(Duration::from_millis(2));
    }
    ai::ai_stop_turn(core, token);
    drop(gate);

    assert_eq!(ran(core, asking), Err("Stopped.".to_string()));
    assert!(heard.events().is_empty(), "{:?}", heard.events());
    assert!(block(core, ai::ai_conversations(core)).is_empty());
}

/// R-B41: a send refused before the gate, here a key typed as a question, stops nothing.
#[test]
fn a_refused_send_leaves_the_running_turn_alone() {
    let (port, _served) = recorded_in_pieces(1, |_, _| pausing(said_line("bon"), Duration::from_millis(600), "jour"));
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "hello".into(), None));
    heard.until("the first words", |events| events.contains(&Ev::Said("bon".into())));
    let mark = core.halt.mark();
    let key = format!("AIza{}", "q".repeat(35));
    assert!(block(core, ai::ai_ask(core, ai::ai_turn_token(), format!("my key is {key}"), None)).is_err());
    assert_eq!(core.halt.mark(), mark, "the refused send stopped the turn");

    assert_eq!(ran(core, asking), Ok("bonjour".to_string()));
    assert!(heard.notes().is_empty(), "{:?}", heard.notes());
}

/// R-B26: a follow-up naming a chat lands in that chat, whichever one was open.
#[test]
fn a_follow_up_lands_in_the_chat_it_names() {
    let (port, served) = recorded(1, Duration::ZERO, |_, _| streamed("encore"));
    let chats = vec![saved("chat:1", &[("hello", "bonjour")]), saved("chat:2", &[("hi", "hey")])];
    let (_temp, core) = quiet_core(local_at(port), chats);
    block(core, ai::ai_resume(core, "chat:2".into())).expect("opened");

    let token = ai::ai_turn_token();
    assert_eq!(
        block(core, ai::ai_follow_up(core, token, "chat:1".into(), "again".into(), None)),
        Ok("encore".to_string())
    );
    assert_eq!(
        said_in(core, "chat:1"),
        turns(&[("user", "hello"), ("assistant", "bonjour"), ("user", "again"), ("assistant", "encore")])
    );
    assert_eq!(said_in(core, "chat:2"), turns(&[("user", "hi"), ("assistant", "hey")]));
    assert_eq!(ai::ai_opened(core).0.as_deref(), Some("chat:1"));
    let bodies = served.join().expect("served");
    assert_eq!(asked_in(&bodies[0]), ["user: hello", "assistant: bonjour", "user: again"]);
}

/// R-B26, R-B46 Opened: opening another chat during a turn stops it, waits for it to end, and its
/// answer lands in its own chat.
#[test]
fn opening_another_chat_waits_for_the_turn_to_end_in_its_own() {
    let (port, _served) = recorded_in_pieces(1, |_, _| pausing(said_line("par"), LONG, "tial"));
    let chats = vec![saved("chat:1", &[("hello", "bonjour")]), saved("chat:2", &[("hi", "hey")])];
    let (_temp, core) = quiet_core(local_at(port), chats);
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_follow_up(core, token, "chat:1".into(), "again".into(), None));
    heard.until("the first words", |events| events.contains(&Ev::Said("par".into())));

    let opening = Instant::now();
    let opened = block(core, ai::ai_resume(core, "chat:2".into())).expect("opened");
    assert!(opening.elapsed() <= PROMPTLY, "{:?}", opening.elapsed());
    assert_eq!(opened.len(), 2);
    assert!(heard.events().contains(&Ev::Done), "the turn ended after the chat changed: {:?}", heard.events());
    assert_eq!(ran(core, asking), Ok("par".to_string()));

    assert_eq!(heard.notes(), ["Stopped because another chat was opened."]);
    assert_eq!(
        said_in(core, "chat:1"),
        turns(&[("user", "hello"), ("assistant", "bonjour"), ("user", "again"), ("assistant", "par")])
    );
    assert_eq!(ai::ai_opened(core).0.as_deref(), Some("chat:2"));
}

/// R-B40, R-B46 Person: a first byte three seconds away is not waited for; the person's own stop
/// says nothing.
#[test]
fn stop_does_not_wait_for_a_slow_first_byte() {
    let (port, _served) = recorded(1, LONG, |_, _| streamed("late"));
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "hello".into(), None));
    heard.until("the turn to begin", |events| !events.is_empty());
    std::thread::sleep(STOP_AT);
    let took = stop_and_time(&heard, core, token, 1);
    assert!(took <= PROMPTLY, "{took:?}");
    assert_eq!(heard.events().last(), Some(&Ev::Done));
    assert!(heard.notes().is_empty(), "{:?}", heard.notes());
    assert_eq!(ran(core, asking), Ok(String::new()));
}

/// R-B40: a stream that pauses after its first piece is not waited for, and what arrived is kept.
#[test]
fn stop_does_not_wait_for_a_paused_stream() {
    let (port, _served) = recorded_in_pieces(1, |_, _| pausing(said_line("bon"), LONG, "jour"));
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "hello".into(), None));
    heard.until("the first words", |events| events.contains(&Ev::Said("bon".into())));
    std::thread::sleep(STOP_AT);
    let took = stop_and_time(&heard, core, token, 1);
    assert!(took <= PROMPTLY, "{took:?}");
    assert_eq!(ran(core, asking), Ok("bon".to_string()));
    let id = ai::ai_opened(core).0.expect("open");
    assert_eq!(said_in(core, &id), turns(&[("user", "hello"), ("assistant", "bon")]));
}

/// R-B40: a refusal whose body is slow to arrive is not waited for.
#[test]
fn stop_does_not_wait_for_a_slow_refusal() {
    let body = r#"{"error":{"message":"slow down"}}"#;
    let (port, _served) = recorded_in_pieces(1, move |_, _| {
        vec![
            (
                Duration::ZERO,
                format!(
                    "HTTP/1.1 400 Refused\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                ),
            ),
            (LONG, body.to_string()),
        ]
    });
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "hello".into(), None));
    heard.until("the turn to begin", |events| !events.is_empty());
    std::thread::sleep(STOP_AT);
    let took = stop_and_time(&heard, core, token, 1);
    assert!(took <= PROMPTLY, "{took:?}");
    assert_eq!(ran(core, asking), Ok(String::new()));
}

/// R-B40: Claude Code silent after its first line is killed at a stop rather than waited for, and
/// it is gone afterwards.
#[test]
fn stop_kills_a_silent_claude_code() {
    let _alone = crate::support::SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let (_temp, core) = quiet_core(local_at(1), Vec::new());
    let temp = data_dir();
    let binary = temp.path().join("claude.cmd");
    std::fs::write(
        &binary,
        "@echo {\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"bon\"}}}\r\n\
         @ping -n 4 127.0.0.1 >nul\r\n\
         @echo {\"type\":\"result\",\"is_error\":false,\"result\":\"bonjour\"}\r\n",
    )
    .expect("a stand-in CLI");
    let provider = flashrail_core::ai::provider::Provider {
        id: "claudeCode".to_string(),
        name: "Claude Code".to_string(),
        wire: flashrail_core::ai::provider::Wire::ClaudeCode,
        ..Default::default()
    };
    let heard = hear(core);
    let before = crate::support::children();

    let asking = core.run(async move {
        let locate = move || Some(binary.clone());
        chat::ask_finding_cli(core, &locate, &provider, None, "hello", Vec::new()).await
    });
    heard.until("the first words", |events| events.contains(&Ev::Said("bon".into())));
    std::thread::sleep(STOP_AT);
    let stopped = Instant::now();
    ai::ai_stop(core);
    let took = heard.ended(1) - stopped;
    assert!(took <= PROMPTLY, "{took:?}");
    assert_eq!(heard.events().last(), Some(&Ev::Done));
    assert_eq!(ran(core, asking), Ok("bon".to_string()));

    let deadline = Instant::now() + Duration::from_secs(5);
    while crate::support::children() != before {
        assert!(Instant::now() < deadline, "Claude Code outlived the stop");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// R-B40, R-B48: a card left unanswered does not hold a stop, and no request follows it.
#[test]
fn stop_does_not_wait_for_an_unanswered_card() {
    let served = Arc::new(AtomicUsize::new(0));
    let counting = served.clone();
    let (port, _serving) = recorded(2, Duration::ZERO, move |_, _| {
        counting.fetch_add(1, Ordering::SeqCst);
        acting(&["test.changes"])
    });
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    core.actions.contribute(vec![Arc::new(Changes)]);
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "change it".into(), None));
    card_up(core);
    std::thread::sleep(STOP_AT);
    let took = stop_and_time(&heard, core, token, 1);
    assert!(took <= PROMPTLY, "{took:?}");
    assert_eq!(heard.events().last(), Some(&Ev::Done));
    ran(core, asking).expect("what arrived is the answer");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(served.load(Ordering::SeqCst), 1, "a request followed the stop");
}

/// R-B40: an allowed action is never cut off; stopped while it runs, it finishes and lands in
/// Activity with its undo, and nothing is asked after it.
#[test]
fn an_allowed_action_finishes_when_stopped() {
    let served = Arc::new(AtomicUsize::new(0));
    let counting = served.clone();
    let (port, _serving) = recorded(2, Duration::ZERO, move |_, _| {
        counting.fetch_add(1, Ordering::SeqCst);
        acting(&["test.changes"])
    });
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    core.actions.contribute(vec![Arc::new(Changes)]);
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "change it".into(), None));
    let card = card_up(core);
    let allowed = Instant::now();
    ai::ai_decide(core, card.id, true);
    std::thread::sleep(STOP_AT);
    ai::ai_stop_turn(core, token);
    let ended = heard.ended(1);
    assert!(ended - allowed >= TAKES, "the action was cut off: {:?}", ended - allowed);
    assert_eq!(heard.events().last(), Some(&Ev::Done));
    ran(core, asking).expect("what arrived is the answer");

    let done = core.activity.recent();
    assert!(done.iter().any(|entry| entry.message == "Changed it" && entry.undoable), "{done:?}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(served.load(Ordering::SeqCst), 1, "a request followed the stop");
}

/// R-B40, R-B48: two actions asked for at once, stopped during the first card: the second card is
/// never raised and nothing is left waiting.
#[test]
fn a_stop_during_the_first_card_raises_no_second() {
    let (port, _serving) = recorded(1, Duration::ZERO, |_, _| acting(&["test.changes", "test.changes"]));
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    core.actions.contribute(vec![Arc::new(Changes)]);
    let raised = Arc::new(AtomicUsize::new(0));
    let counting = raised.clone();
    let _cards = core.bus.subscribe::<AiAsking>(move |card| {
        if card.is_some() {
            counting.fetch_add(1, Ordering::SeqCst);
        }
    });
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "change it twice".into(), None));
    card_up(core);
    std::thread::sleep(STOP_AT);
    let took = stop_and_time(&heard, core, token, 1);
    assert!(took <= PROMPTLY, "{took:?}");
    ran(core, asking).expect("what arrived is the answer");
    assert_eq!(raised.load(Ordering::SeqCst), 1, "a second card was raised");
    assert_eq!(core.approval.outstanding(), None);
}

/// Shutting down with a turn running ends it through its stop, promptly.
#[test]
fn shutdown_ends_a_running_turn() {
    let (port, _served) = recorded_in_pieces(1, |_, _| pausing(said_line("bon"), LONG, "jour"));
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    let heard = hear(core);

    let _asking = core.run(ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None));
    heard.until("the first words", |events| events.contains(&Ev::Said("bon".into())));
    let shutting = Instant::now();
    core.shutdown();
    let took = heard.ended(1) - shutting;
    assert!(took <= PROMPTLY, "{took:?}");
    assert_eq!(heard.events().last(), Some(&Ev::Done));
}

/// A model that thinks without streaming it is shown thinking before its first words, not after.
#[test]
fn silent_thinking_is_told_before_the_first_words() {
    let (port, _served) = recorded(1, Duration::from_millis(1_200), |_, _| streamed("bonjour"));
    let ai_section = json!({
        "provider": "google",
        "providers": [{
            "id": "google",
            "name": "Google Gemini",
            "wire": "openAi",
            "baseUrl": format!("http://127.0.0.1:{port}/v1"),
            "apiKey": format!("AIza{}", "e".repeat(35)),
            "model": "gemini-3.8-flash",
        }],
    });
    let (_temp, core) = quiet_core(ai_section, Vec::new());
    let heard = hear(core);

    let token = ai::ai_turn_token();
    assert_eq!(block(core, ai::ai_ask(core, token, "hello".into(), None)), Ok("bonjour".to_string()));
    let events = heard.events();
    let id = ai::ai_opened(core).0.expect("open");
    assert_eq!(events, vec![Ev::Turn(token, id), Ev::Thought, Ev::Said("bonjour".into()), Ev::Done]);
}

/// R-B15: Again answers the last question again, sends nothing after it, and replaces only the
/// last answer.
#[test]
fn again_replaces_the_last_answer() {
    let (port, served) = recorded(1, Duration::ZERO, |_, _| streamed("salut"));
    let chats = vec![saved("chat:1", &[("hello", "bonjour"), ("again", "encore")])];
    let (_temp, core) = quiet_core(local_at(port), chats);
    let heard = hear(core);

    let token = ai::ai_turn_token();
    assert_eq!(block(core, ai::ai_again(core, token, "chat:1".into())), Ok("salut".to_string()));
    assert_eq!(
        said_in(core, "chat:1"),
        turns(&[("user", "hello"), ("assistant", "bonjour"), ("user", "again"), ("assistant", "salut")])
    );
    assert_eq!(heard.events(), vec![Ev::Turn(token, "chat:1".into()), Ev::Said("salut".into()), Ev::Done]);
    let bodies = served.join().expect("served");
    assert_eq!(asked_in(&bodies[0]), ["user: hello", "assistant: bonjour", "user: again"]);
}

/// R-B15: a 429 on Again leaves the old answer stored and the chat settled.
#[test]
fn a_failed_again_keeps_the_old_answer() {
    let (port, _served) = recorded(1, Duration::ZERO, |_, _| refused(429, r#"{"error":{"message":"busy"}}"#));
    let (_temp, core) = quiet_core(local_at(port), vec![saved("chat:1", &[("hello", "bonjour")])]);
    let heard = hear(core);

    let failed = block(core, ai::ai_again(core, ai::ai_turn_token(), "chat:1".into())).expect_err("refused");
    assert_eq!(heard.events().last(), Some(&Ev::Failed(failed)));
    assert_eq!(said_in(core, "chat:1"), turns(&[("user", "hello"), ("assistant", "bonjour")]));
    assert!(!core.chat.in_flight("chat:1"), "the chat still reads as asking");
}

/// R-B15, R-B46 Again: Again stopped after streamed thinking, or after words, keeps the old answer
/// and says so once.
#[test]
fn a_stopped_again_keeps_the_old_answer() {
    let (port, _served) = recorded_in_pieces(2, |index, _| match index {
        0 => pausing(thought_line("hmm"), LONG, "late"),
        _ => pausing(said_line("sal"), LONG, "ut"),
    });
    let (_temp, core) = quiet_core(local_at(port), vec![saved("chat:1", &[("hello", "bonjour")])]);
    let heard = hear(core);

    for turn in 1..=2 {
        let token = ai::ai_turn_token();
        let asking = core.run(ai::ai_again(core, token, "chat:1".into()));
        heard.until("something streamed", |events| events.iter().filter(|event| matches!(event, Ev::Turn(..))).count() == turn);
        std::thread::sleep(STOP_AT);
        let took = stop_and_time(&heard, core, token, turn);
        assert!(took <= PROMPTLY, "{took:?}");
        ran(core, asking).expect("what arrived");
        assert_eq!(said_in(core, "chat:1"), turns(&[("user", "hello"), ("assistant", "bonjour")]));
    }
    assert_eq!(
        heard.notes(),
        ["Stopped, so the earlier answer was kept.", "Stopped, so the earlier answer was kept."]
    );
}

/// R-B15, R-B26: a question from the launcher during an Again stops it; the Again's chat keeps its
/// old answer and the new chat is the new question's alone.
#[test]
fn a_new_question_during_again_leaves_both_chats_whole() {
    let (port, _served) = recorded_in_pieces(2, |index, _| match index {
        0 => pausing(said_line("sal"), LONG, "ut"),
        _ => vec![(Duration::ZERO, streamed("new answer"))],
    });
    let (_temp, core) = quiet_core(local_at(port), vec![saved("chat:1", &[("hello", "bonjour")])]);
    let heard = hear(core);

    let again = core.run(ai::ai_again(core, ai::ai_turn_token(), "chat:1".into()));
    heard.until("the first words", |events| events.contains(&Ev::Said("sal".into())));
    assert_eq!(
        block(core, ai::ai_ask(core, ai::ai_turn_token(), "something else".into(), None)),
        Ok("new answer".to_string())
    );
    ran(core, again).expect("what arrived");

    assert_eq!(said_in(core, "chat:1"), turns(&[("user", "hello"), ("assistant", "bonjour")]));
    let id = ai::ai_opened(core).0.expect("open");
    assert_ne!(id, "chat:1");
    assert_eq!(said_in(core, &id), turns(&[("user", "something else"), ("assistant", "new answer")]));
    assert_eq!(heard.notes(), ["Stopped, so the earlier answer was kept."]);
}

/// R-B50: an Again with no answer to replace keeps what arrived before a stop, as a question does,
/// and says nothing about keeping an earlier answer.
#[test]
fn again_with_nothing_to_replace_keeps_what_arrived() {
    let (port, _served) = recorded_in_pieces(1, |_, _| pausing(said_line("par"), LONG, "tial"));
    let chats = vec![saved("chat:1", &[("hello", "bonjour"), ("again", "")])];
    let (_temp, core) = quiet_core(local_at(port), chats);
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_again(core, token, "chat:1".into()));
    heard.until("the first words", |events| events.contains(&Ev::Said("par".into())));
    std::thread::sleep(STOP_AT);
    stop_and_time(&heard, core, token, 1);
    assert_eq!(ran(core, asking), Ok("par".to_string()));
    assert_eq!(
        said_in(core, "chat:1"),
        turns(&[("user", "hello"), ("assistant", "bonjour"), ("user", "again"), ("assistant", "par")])
    );
    assert!(heard.notes().is_empty(), "{:?}", heard.notes());
}

/// R-B45: a follow-up refused before it is stored leaves nothing to retry but itself; one that
/// failed after it was stored is retried with Again, which stores no second question.
#[test]
fn retry_stores_the_question_once() {
    let (port, _served) = recorded(3, Duration::ZERO, |index, _| match index {
        0 => refused(429, r#"{"error":{"message":"busy"}}"#),
        _ => streamed("encore"),
    });
    let (_temp, core) = quiet_core(local_at(port), vec![saved("chat:1", &[("hello", "bonjour")])]);
    let key = format!("AIza{}", "q".repeat(35));

    let refused = block(core, ai::ai_follow_up(core, ai::ai_turn_token(), "chat:1".into(), format!("use {key}"), None));
    assert!(refused.is_err());
    assert_eq!(said_in(core, "chat:1").last().map(|turn| turn.0.as_str()), Some("assistant"), "the refused question was stored");

    assert!(block(core, ai::ai_follow_up(core, ai::ai_turn_token(), "chat:1".into(), "again".into(), None)).is_err());
    assert_eq!(said_in(core, "chat:1").last(), Some(&("user".to_string(), "again".to_string())));
    assert_eq!(block(core, ai::ai_again(core, ai::ai_turn_token(), "chat:1".into())), Ok("encore".to_string()));
    assert_eq!(
        said_in(core, "chat:1"),
        turns(&[("user", "hello"), ("assistant", "bonjour"), ("user", "again"), ("assistant", "encore")])
    );
}

/// Edit replaces its question and everything after it once the new answer arrives, sending only
/// what came before it; the first question's edit renames an unnamed chat.
#[test]
fn edit_replaces_from_its_question() {
    let (port, served) = recorded(2, Duration::ZERO, |index, _| streamed(if index == 0 { "two again" } else { "one again" }));
    let chats = vec![saved("chat:1", &[("one", "1"), ("two", "2"), ("three", "3")])];
    let (_temp, core) = quiet_core(local_at(port), chats);

    let edited = block(core, ai::ai_edit(core, ai::ai_turn_token(), "chat:1".into(), 1, "two".into(), "two, edited".into()));
    assert_eq!(edited, Ok("two again".to_string()));
    assert_eq!(
        said_in(core, "chat:1"),
        turns(&[("user", "one"), ("assistant", "1"), ("user", "two, edited"), ("assistant", "two again")])
    );

    let edited = block(core, ai::ai_edit(core, ai::ai_turn_token(), "chat:1".into(), 1, "one".into(), "one, edited".into()));
    assert_eq!(edited, Ok("one again".to_string()));
    assert_eq!(said_in(core, "chat:1"), turns(&[("user", "one, edited"), ("assistant", "one again")]));
    assert_eq!(block(core, ai::ai_conversations(core))[0].title, "one, edited");

    let bodies = served.join().expect("served");
    assert_eq!(asked_in(&bodies[0]), ["user: one", "assistant: 1", "user: two, edited"]);
    assert_eq!(asked_in(&bodies[1]), ["user: one, edited"]);
}

/// Edit is refused with nothing changed when its question moved, when the text holds a key, and
/// when the answer fails; attachments whose content was dropped are left out.
#[test]
fn edit_changes_nothing_it_should_not() {
    let (port, served) = recorded(2, Duration::ZERO, |index, _| match index {
        0 => refused(429, r#"{"error":{"message":"busy"}}"#),
        _ => streamed("a cat"),
    });
    let mut chat = saved("chat:1", &[("what is this", "a dog")]);
    chat["messages"][0]["attachments"] = json!([
        { "name": "big.png", "kind": "image", "body": "", "bytes": 5_000_000 },
        { "name": "note.txt", "kind": "text", "body": "whiskers", "bytes": 8 },
    ]);
    let (_temp, core) = quiet_core(local_at(port), vec![chat]);
    let before = said_in(core, "chat:1");
    let heard = hear(core);

    let moved = block(core, ai::ai_edit(core, ai::ai_turn_token(), "chat:1".into(), 0, "what was this".into(), "and this?".into()));
    assert_eq!(moved, Err("This chat changed. Open it again and retry.".to_string()));
    assert_eq!(said_in(core, "chat:1"), before);
    assert!(matches!(heard.events().last(), Some(Ev::Failed(_))), "{:?}", heard.events());

    let key = format!("AIza{}", "q".repeat(35));
    assert!(block(core, ai::ai_edit(core, ai::ai_turn_token(), "chat:1".into(), 0, "what is this".into(), key)).is_err());
    assert_eq!(said_in(core, "chat:1"), before);

    assert!(block(core, ai::ai_edit(core, ai::ai_turn_token(), "chat:1".into(), 0, "what is this".into(), "and this?".into())).is_err());
    assert_eq!(said_in(core, "chat:1"), before);

    assert_eq!(
        block(core, ai::ai_edit(core, ai::ai_turn_token(), "chat:1".into(), 0, "what is this".into(), "and this?".into())),
        Ok("a cat".to_string())
    );
    let (kept, _) = ai::ai_transcript_of(core, "chat:1".into()).expect("here");
    let names: Vec<&str> = kept[0].attachments.iter().map(|attached| attached.name.as_str()).collect();
    assert_eq!(names, ["note.txt"]);
    let bodies = served.join().expect("served");
    assert!(!bodies[1].contains("big.png"), "{}", bodies[1]);
}

/// R-B3: a pinned chat outlives sixty newer ones and a restart, and is listed first.
#[test]
fn a_pinned_chat_outlives_the_cap() {
    let (temp, core) = quiet_core(local_at(1), vec![saved("chat:1", &[("keep me", "kept")])]);
    assert!(block(core, ai::ai_pin(core, "chat:1".into(), true))[0].pinned);
    for n in 0..60 {
        core.chat.begin(&format!("newer {n}"), 1_788_300_000 + n);
    }
    core.chat.save(core);

    let again = core_in(temp.path()).core;
    let all = block(again, ai::ai_conversations(again));
    assert_eq!((all[0].id.as_str(), all[0].pinned), ("chat:1", true));
    assert_eq!(all.len(), 51, "every pinned one and the newest fifty of the rest");
}

/// R-B16: ids stay unique across a restart, minted past the largest saved one.
#[test]
fn a_new_chat_after_a_restart_takes_an_unused_id() {
    let chats: Vec<Value> = ["chat:1", "chat:3", "chat:4", "chat:5"].iter().map(|id| saved(id, &[("q", "a")])).collect();
    let (_temp, core) = quiet_core(local_at(1), chats);

    core.chat.begin("new", 1_788_300_000);
    let id = ai::ai_opened(core).0.expect("open");
    assert!(!["chat:1", "chat:3", "chat:4", "chat:5"].contains(&id.as_str()), "{id}");
}

/// D-B12: a chat copies as Markdown, its attachments named under the question they came with.
#[test]
fn a_chat_exports_as_markdown() {
    let mut chat = saved("chat:1", &[("what is this", "a cat"), ("and now?", "still a cat")]);
    chat["messages"][0]["attachments"] = json!([
        { "name": "a.png", "kind": "image", "body": "", "bytes": 10 },
        { "name": "b.txt", "kind": "text", "body": "x", "bytes": 1 },
    ]);
    let (_temp, core) = quiet_core(local_at(1), vec![chat]);

    assert_eq!(
        ai::ai_export(core, "chat:1".into()).as_deref(),
        Some(
            "# what is this\n\n**You:** what is this\n_Attached: a.png, b.txt_\n\n**AI:** a cat\n\n**You:** and now?\n\n**AI:** still a cat"
        )
    );
    assert_eq!(ai::ai_export(core, "chat:9".into()), None);
}

/// A name is trimmed, its spaces folded, cut at 80 characters; an empty one is refused.
#[test]
fn a_chat_is_renamed_tidily() {
    let (temp, core) = quiet_core(local_at(1), vec![saved("chat:1", &[("hello", "bonjour")])]);

    let all = block(core, ai::ai_rename(core, "chat:1".into(), "  Trip \t to   the\ncoast  ".into())).expect("renamed");
    assert_eq!(all[0].title, "Trip to the coast");

    let long = "é".repeat(100);
    let all = block(core, ai::ai_rename(core, "chat:1".into(), long)).expect("renamed");
    assert_eq!(all[0].title, "é".repeat(80));

    assert_eq!(block(core, ai::ai_rename(core, "chat:1".into(), " \t ".into())).err().as_deref(), Some("A chat needs a name."));
    assert_eq!(block(core, ai::ai_rename(core, "chat:9".into(), "x".into())).err().as_deref(), Some("That chat was deleted."));

    let again = core_in(temp.path()).core;
    assert_eq!(block(again, ai::ai_conversations(again))[0].title, "é".repeat(80));
}

/// A stop that arrives before the turn reaches the gate still cancels it, with no request sent.
#[test]
fn stop_before_takes_turn_cancels_the_turn() {
    let served = Arc::new(AtomicUsize::new(0));
    let counting = served.clone();
    let (port, _serving) = recorded(1, Duration::ZERO, move |_, _| {
        counting.fetch_add(1, Ordering::SeqCst);
        streamed("never")
    });
    let (_temp, core) = quiet_core(local_at(port), Vec::new());
    let heard = hear(core);

    let token = ai::ai_turn_token();
    ai::ai_stop_turn(core, token);
    assert_eq!(block(core, ai::ai_ask(core, token, "hello".into(), None)), Err("Stopped.".to_string()));
    assert_eq!(served.load(Ordering::SeqCst), 0, "no request was sent");
    assert!(heard.events().is_empty(), "{:?}", heard.events());
    assert!(block(core, ai::ai_conversations(core)).is_empty());
}

/// An edit on a question with no answer yet keeps what arrived before a stop and says nothing
/// about keeping an earlier answer.
#[test]
fn stopped_edit_on_unanswered_question_keeps_what_arrived() {
    let (port, _served) = recorded_in_pieces(1, |_, _| pausing(said_line("par"), LONG, "tial"));
    let (_temp, core) = quiet_core(local_at(port), vec![saved("chat:1", &[("hello", "")])]);
    let heard = hear(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_edit(core, token, "chat:1".into(), 0, "hello".into(), "edited".into()));
    heard.until("the first words", |events| events.contains(&Ev::Said("par".into())));
    std::thread::sleep(STOP_AT);
    stop_and_time(&heard, core, token, 1);
    assert_eq!(ran(core, asking), Ok("par".to_string()));
    assert_eq!(said_in(core, "chat:1"), turns(&[("user", "edited"), ("assistant", "par")]));
    assert!(heard.notes().is_empty(), "{:?}", heard.notes());
}
