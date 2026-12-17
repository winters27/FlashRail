//! `commands::ai`'s effort levels: which level each turn sends, where a choice is stored, what a
//! refused level teaches, and the level carried when the model changes.
//!
//! Every service is a stand-in on 127.0.0.1 that records each request's body; fake keys are built
//! from repeated characters.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::recognize::fingerprint;
use flashrail_core::ai::catalog::{words, Plan, PlanSource, Service, Surface};
use flashrail_core::ai::chat::{AiNoted, Chat};
use flashrail_core::commands::ai;
use flashrail_core::core::Core;
use serde_json::{json, Value};

use crate::support::{
    core_in, data_dir, json_ok, open_chat, recorded, recorded_in_pieces, refused, streamed, DataDir, QUIET_PREFS_JSON,
};

fn block<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

fn ran<T>(core: &'static Core, running: tokio::task::JoinHandle<Option<T>>) -> T {
    block(core, running).expect("the work ran").expect("the core was not stopping")
}

fn google_key() -> String {
    format!("AIza{}", "e".repeat(35))
}

fn google_at(port: u16, model: &str, effort: Option<&str>) -> Value {
    let mut google = json!({
        "id": "google",
        "name": "Google Gemini",
        "wire": "openAi",
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "apiKey": google_key(),
        "model": model,
    });
    if let Some(effort) = effort {
        google["effort"] = json!(effort);
    }
    json!({ "provider": "google", "providers": [google] })
}

/// A core whose preferences are the quiet ones, with `ai` as their AI section.
fn quiet_core(ai: Value) -> (DataDir, &'static Core) {
    let temp = data_dir();
    let mut prefs: Value = serde_json::from_str(QUIET_PREFS_JSON).expect("the quiet preferences");
    prefs["ai"] = ai;
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("the preferences");
    let core = core_in(temp.path()).core;
    (temp, core)
}

fn default_effort(core: &'static Core) -> Option<Effort> {
    block(core, async { core.prefs.inner.lock().await.ai.providers[0].effort })
}

fn sent(body: &str) -> Option<String> {
    let body: Value = serde_json::from_str(body).expect("a JSON body");
    body.get("reasoning_effort").and_then(Value::as_str).map(str::to_string)
}

fn open_id(core: &'static Core) -> String {
    block(core, ai::ai_conversations(core))
        .into_iter()
        .find(|summary| summary.open)
        .expect("an open conversation")
        .id
}

fn notes(core: &'static Core) -> (flashrail_core::bus::Subscription, std::sync::mpsc::Receiver<String>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let subscription = core.bus.subscribe::<AiNoted>(move |noted| {
        let _ = tx.lock().unwrap().send(noted.words.clone());
    });
    (subscription, rx)
}

const LEVEL_REFUSED: &str =
    r#"{"error":{"code":400,"message":"Unsupported value: 'reasoning_effort' does not support 'high' with this model.","status":"INVALID_ARGUMENT"}}"#;

const BAD_KEY: &str =
    r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT","details":[{"reason":"API_KEY_INVALID"}]}}"#;

/// S1: Gemini 3.8 Flash reads Medium with nothing chosen and offers Low, Medium and High; choosing
/// High sends `"reasoning_effort": "high"` and every surface then reads High (R-B9).
#[test]
fn gemini_flash_reads_its_usual_level_and_sends_the_one_chosen() {
    let (port, served) = recorded(1, Duration::ZERO, |_, _| streamed("bonjour"));
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", None));

    assert_eq!(block(core, ai::ai_ready(core)).expect("ready").effort, "Medium");
    let band = block(core, ai::ai_choices(core, None)).effort.expect("a band");
    let words: Vec<&str> = band.levels.iter().map(|level| level.word.as_str()).collect();
    assert_eq!(words, ["Low", "Medium", "High"]);
    assert_eq!((band.shown, band.usual), (Some(Effort::Medium), Some(Effort::Medium)));
    assert_eq!(band.levels[1].meaning, "Usual for this model. Thinks some. Fits most questions.");
    assert_eq!(band.none_chosen, "Google decides until you choose.");

    assert_eq!(
        block(core, ai::ai_set_effort(core, None, Some(Effort::Max))).expect_err("refused"),
        "That level isn't offered for this model."
    );
    assert_eq!(default_effort(core), None);
    block(core, ai::ai_set_effort(core, None, Some(Effort::High))).expect("chosen");
    assert_eq!(default_effort(core), Some(Effort::High));

    assert_eq!(block(core, ai::ai_ready(core)).expect("ready").effort, "High");
    assert_eq!(block(core, ai::ai_choices(core, None)).effort.expect("a band").shown, Some(Effort::High));
    let cards = block(core, ai::ai_keys(core));
    assert_eq!(cards[0].effort.as_ref().expect("the default's card has a band").shown, Some(Effort::High));

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    let bodies = served.join().expect("served");
    assert_eq!(sent(&bodies[0]).as_deref(), Some("high"));

    let summaries = block(core, ai::ai_conversations(core));
    let who = summaries[0].who.as_ref().expect("who answers");
    assert_eq!(who.effort, "High");
    assert_eq!(who.band.as_ref().expect("a band").shown, Some(Effort::High));
}

/// A level stored for a model that does not offer it is neither shown nor sent (R-B6, R-B9).
#[test]
fn a_stored_level_the_model_does_not_offer_is_neither_shown_nor_sent() {
    let (port, served) = recorded(1, Duration::ZERO, |_, _| streamed("bonjour"));
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("max")));

    assert_eq!(default_effort(core), Some(Effort::Max));
    assert_eq!(block(core, ai::ai_ready(core)).expect("ready").effort, "Medium");
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    let bodies = served.join().expect("served");
    assert_eq!(sent(&bodies[0]), None);
}

/// R-B1: with High chosen for new chats, a new chat's first and second requests both carry it.
#[test]
fn a_new_chat_sends_the_default_level_on_every_turn() {
    let (port, served) = recorded(2, Duration::ZERO, |_, _| streamed("bonjour"));
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("high")));

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    assert_eq!(block(core, ai::ai_follow_up(core, ai::ai_turn_token(), open_chat(core), "again".into(), None)), Ok("bonjour".to_string()));
    let bodies = served.join().expect("served");
    assert_eq!(bodies.len(), 2);
    assert_eq!(sent(&bodies[0]).as_deref(), Some("high"));
    assert_eq!(sent(&bodies[1]).as_deref(), Some("high"));
    let id = open_id(core);
    assert_eq!(core.chat.answerer_of(&id).expect("an answerer").effort, Some(Effort::High));
}

/// R-B4: a 400 to a request carrying a level is asked again once without it; the answer arrives
/// once, the level is learned, the choices still set to it are cleared, the note says so once, and
/// the rest of the conversation sends no level.
#[test]
fn a_refused_level_is_retried_without_it_and_learned() {
    let (port, served) = recorded(3, Duration::ZERO, |index, _| match index {
        0 => refused(400, LEVEL_REFUSED),
        _ => streamed("bonjour"),
    });
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("high")));
    let (_heard, said) = notes(core);

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    let id = open_id(core);
    let transcript = core.chat.transcript();
    assert_eq!(transcript.iter().filter(|turn| turn.role == "assistant").count(), 1);
    let noted: Vec<String> = said.try_iter().collect();
    assert_eq!(
        noted,
        vec!["Gemini 3.8 Flash doesn't take High effort, so it answered at its usual effort. New chats now use its usual effort too."
            .to_string()]
    );
    let facts = core.keys.get("google").expect("facts");
    assert_eq!(facts.effort_refused.get("gemini-3.8-flash"), Some(&vec![Effort::High]));
    assert_eq!(default_effort(core), None);
    assert_eq!(core.chat.answerer_of(&id).expect("an answerer").effort, None);
    let band = block(core, ai::ai_choices(core, Some(id))).effort.expect("a band");
    assert_eq!(band.levels.iter().map(|level| level.effort).collect::<Vec<_>>(), [Effort::Low, Effort::Medium]);

    assert_eq!(block(core, ai::ai_follow_up(core, ai::ai_turn_token(), open_chat(core), "again".into(), None)), Ok("bonjour".to_string()));
    let bodies = served.join().expect("served");
    assert_eq!(bodies.len(), 3);
    assert_eq!(sent(&bodies[0]).as_deref(), Some("high"));
    assert_eq!(sent(&bodies[1]), None);
    assert_eq!(sent(&bodies[2]), None);
    assert!(said.try_iter().next().is_none(), "the note is said once");
}

/// R-B4: Google's bad-key 400, twice, is learned as the key not being accepted, and its sentence
/// is the turn's error; no level is learned.
#[test]
fn a_bad_key_refused_twice_is_still_learned() {
    let (port, served) = recorded(2, Duration::ZERO, |_, _| refused(400, BAD_KEY));
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("high")));

    let failed = block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)).expect_err("refused");
    assert_eq!(failed, "API key not valid. Please pass a valid API key. (400)");
    let bodies = served.join().expect("served");
    assert_eq!(bodies.len(), 2);
    assert_eq!(sent(&bodies[0]).as_deref(), Some("high"));
    assert_eq!(sent(&bodies[1]), None);
    let facts = core.keys.get("google").expect("facts");
    assert_eq!(facts.verdict, Some(flashrail_core::ai::catalog::Verdict::NotAccepted));
    assert!(facts.effort_refused.is_empty(), "{:?}", facts.effort_refused);
    assert_eq!(default_effort(core), Some(Effort::High));
}

/// R-B19: a retry refused with anything but a 400 is learned and reported as its own refusal.
#[test]
fn a_retry_rate_limited_reports_its_own_refusal() {
    let free_tier = json!({
        "error": {
            "code": 429,
            "message": "You exceeded your current quota. Quota exceeded for metric: generate_content_free_tier_requests, limit: 0, model: gemini-3.8-flash",
            "status": "RESOURCE_EXHAUSTED"
        }
    })
    .to_string();
    let (port, served) = recorded(2, Duration::ZERO, move |index, _| match index {
        0 => refused(400, LEVEL_REFUSED),
        _ => refused(429, &free_tier),
    });
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("high")));

    let failed = block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)).expect_err("refused");
    assert_eq!(failed, "That provider is rate limiting the request. Try again shortly.");
    served.join().expect("served");
    let facts = core.keys.get("google").expect("facts");
    assert!(matches!(facts.plan, Plan::Free { source: PlanSource::Seen, .. }), "{:?}", facts.plan);
    assert!(facts.effort_refused.is_empty(), "{:?}", facts.effort_refused);
}

/// R-B20: the background listing refresh keeps what was refused; checking the key again clears it.
#[test]
fn only_checking_the_key_again_clears_refused_levels() {
    let models = json!({
        "object": "list",
        "data": [{ "id": "models/gemini-3.8-flash", "display_name": "Gemini 3.8 Flash" }]
    })
    .to_string();
    let (port, served) = recorded(2, Duration::ZERO, move |_, _| json_ok(&models));
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", None));
    core.catalogs.set_base_url(Service::Google, &format!("http://127.0.0.1:{port}/v1"));
    assert!(core.keys.apply("google", &fingerprint(&google_key()), |facts| {
        facts.effort_refused.insert("gemini-3.8-flash".into(), vec![Effort::High]);
        true
    }));

    ai::ai_surface_opened(core, Surface::Picker);
    let deadline = Instant::now() + Duration::from_secs(10);
    while core.keys.get("google").and_then(|facts| facts.listing).is_none() {
        assert!(Instant::now() < deadline, "the listing was not refreshed");
        std::thread::sleep(Duration::from_millis(10));
    }
    let kept = core.keys.get("google").expect("facts").effort_refused;
    assert_eq!(kept.get("gemini-3.8-flash"), Some(&vec![Effort::High]), "a refresh keeps refusals");

    block(core, ai::ai_check_again(core, "google".into()));
    assert!(core.keys.get("google").expect("facts").effort_refused.is_empty(), "a re-check clears them");
    assert_eq!(served.join().expect("served").len(), 2);
}

/// D-B5: from a conversation with answers a choice changes only it; from one with none, or none
/// at all, it changes the default and that conversation.
#[test]
fn a_choice_lands_where_the_picker_says() {
    let (port, served) = recorded(2, Duration::ZERO, |index, _| match index {
        0 => refused(500, r#"{"error":{"message":"down"}}"#),
        _ => streamed("bonjour"),
    });
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", None));

    block(core, ai::ai_set_effort(core, None, Some(Effort::High))).expect("no chat");
    assert_eq!(default_effort(core), Some(Effort::High));

    block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)).expect_err("no answer");
    let unanswered = open_id(core);
    block(core, ai::ai_set_effort(core, Some(unanswered.clone()), Some(Effort::Low))).expect("no answers");
    assert_eq!(default_effort(core), Some(Effort::Low));
    assert_eq!(core.chat.answerer_of(&unanswered).expect("an answerer").effort, Some(Effort::Low));

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    let answered = open_id(core);
    let summaries = block(core, ai::ai_set_effort(core, Some(answered.clone()), Some(Effort::Medium))).expect("answered");
    assert_eq!(core.chat.answerer_of(&answered).expect("an answerer").effort, Some(Effort::Medium));
    assert_eq!(default_effort(core), Some(Effort::Low), "the default is untouched");
    let who = summaries.iter().find(|summary| summary.id == answered).and_then(|summary| summary.who.clone());
    assert_eq!(who.expect("who").effort, "Medium");
    served.join().expect("served");
}

/// R-B6: every model writer keeps the level when the new model offers it and drops it otherwise.
#[test]
fn a_level_is_carried_only_to_a_model_that_offers_it() {
    let (port, served) = recorded(1, Duration::ZERO, |_, _| streamed("bonjour"));
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("medium")));
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    served.join().expect("served");
    let id = open_id(core);
    let effort_of = |id: &str| core.chat.answerer_of(id).expect("an answerer").effort;

    block(core, ai::ai_switch(core, Some(id.clone()), "google".into(), "gemini-4-neon".into())).expect("switched");
    assert_eq!(effort_of(&id), Some(Effort::Medium));
    block(core, ai::ai_fix(core, id.clone(), "google".into(), "gemini-3-pro-preview".into())).expect("fixed");
    assert_eq!(effort_of(&id), None, "Gemini 3 Pro Preview offers only Low and High");

    block(core, ai::ai_set_default(core, "google".into(), "gemini-4-carbon".into())).expect("default");
    assert_eq!(default_effort(core), Some(Effort::Medium));
    block(core, ai::ai_set_model_id(core, "google".into(), "gemini-3-pro-preview".into())).expect("model id");
    assert_eq!(default_effort(core), None);
}

/// A level a later build writes reads as no level, and the rest of each file still loads.
#[test]
fn an_unknown_stored_level_reads_as_none() {
    let (port, served) = recorded(1, Duration::ZERO, |_, _| streamed("bonjour"));
    let (temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("ultra")));
    let settings = block(core, async { core.prefs.inner.lock().await.ai.clone() });
    let read: Vec<(&str, &str, Option<Effort>)> =
        settings.providers.iter().map(|held| (held.id.as_str(), held.model.as_str(), held.effort)).collect();
    assert_eq!(read, [("google", "gemini-3.8-flash", None)], "the rest of the preferences load");

    block(core, ai::ai_set_effort(core, None, Some(Effort::High))).expect("chosen");
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    served.join().expect("served");
    let id = open_id(core);
    let file = temp.path().join("conversations.json");
    let written = std::fs::read_to_string(&file).expect("saved");
    assert!(written.contains(r#""effort":"high""#), "{written}");
    std::fs::write(&file, written.replace(r#""effort":"high""#, r#""effort":"ultra""#)).expect("rewritten");

    let reread = Chat::new();
    reread.load(temp.path());
    let answerer = reread.answerer_of(&id).expect("the conversation loads");
    assert_eq!((answerer.provider.as_str(), answerer.effort), ("google", None));
    assert_eq!(reread.summaries(0).len(), 1);
}

/// R-B34: instructions holding a key are refused and nothing is stored; a long paste is cut.
#[test]
fn instructions_are_screened_and_cut() {
    let (_temp, core) = quiet_core(json!({}));
    let pasted = format!("GEMINI_API_KEY={}\nOPENAI_API_KEY=sk-proj-{}", google_key(), "o".repeat(40));
    let refused = block(core, ai::ai_set_instructions(core, pasted)).expect_err("a key is held back");
    assert!(!refused.contains(&google_key()), "the key is not repeated");
    let instructions = || block(core, async { core.prefs.inner.lock().await.ai.instructions.clone() });
    assert_eq!(instructions(), "");

    let long = "é".repeat(2_100);
    let stored = block(core, ai::ai_set_instructions(core, long)).expect("stored");
    assert_eq!(stored.chars().count(), 2_000);
    assert_eq!(instructions(), stored);
}

/// Stopping while the effort-refusal retry is still waiting for a 2xx response never learns the
/// level as refused, never clears the stored choice, and publishes no refusal note.
#[test]
fn stopping_during_effort_refusal_retry_does_not_learn_refusal() {
    let retried = Arc::new(AtomicBool::new(false));
    let on_retry = retried.clone();
    let (port, _served) = recorded_in_pieces(2, move |index, _| match index {
        0 => vec![(Duration::ZERO, refused(400, LEVEL_REFUSED))],
        _ => {
            on_retry.store(true, Ordering::SeqCst);
            vec![(Duration::from_secs(3), streamed("late"))]
        }
    });
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", Some("high")));
    let (_heard, said) = notes(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_ask(core, token, "hello".into(), None));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !retried.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the retry request never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(200));
    ai::ai_stop_turn(core, token);

    assert_eq!(ran(core, asking), Ok(String::new()));
    let refused_levels = core.keys.get("google").map(|facts| facts.effort_refused).unwrap_or_default();
    assert!(refused_levels.is_empty(), "{refused_levels:?}");
    assert_eq!(default_effort(core), Some(Effort::High));
    assert!(said.try_iter().next().is_none(), "no refusal note should be emitted");
}

/// Whitespace-only instructions store empty and send no system message, even if whitespace was
/// already present in preferences.
#[test]
fn whitespace_only_instructions_are_cleared_and_not_sent() {
    let (port, served) = recorded(2, Duration::ZERO, |_, _| streamed("bonjour"));
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", None));

    let stored = block(core, ai::ai_set_instructions(core, "  \n\t ".into())).expect("cleared");
    assert_eq!(stored, "");
    assert_eq!(block(core, async { core.prefs.inner.lock().await.ai.instructions.clone() }), "");

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    block(core, async { core.prefs.inner.lock().await.ai.instructions = " \t\n ".to_string() });
    assert_eq!(
        block(core, ai::ai_follow_up(core, ai::ai_turn_token(), open_chat(core), "again".into(), None)),
        Ok("bonjour".to_string())
    );

    let bodies = served.join().expect("served");
    assert_eq!(bodies.len(), 2);
    for body in &bodies {
        let parsed: Value = serde_json::from_str(body).expect("a JSON body");
        let roles: Vec<&str> = parsed["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .filter_map(|message| message["role"].as_str())
            .collect();
        assert!(!roles.contains(&"system"), "{roles:?}");
    }
}

/// Opening the model picker while a turn is in flight keeps the scope footer; only attempting to
/// switch is refused with the wait message.
#[test]
fn choices_footer_keeps_scope_while_turn_is_in_flight() {
    let (port, _served) = recorded_in_pieces(2, |index, _| match index {
        0 => vec![(Duration::ZERO, streamed("bonjour"))],
        _ => vec![(Duration::from_secs(3), streamed("encore"))],
    });
    let (_temp, core) = quiet_core(google_at(port, "gemini-3.8-flash", None));

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    let id = open_id(core);

    let token = ai::ai_turn_token();
    let asking = core.run(ai::ai_follow_up(core, token, id.clone(), "again".into(), None));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !core.chat.in_flight(&id) {
        assert!(Instant::now() < deadline, "the turn never became in flight");
        std::thread::sleep(Duration::from_millis(5));
    }

    let choices = block(core, ai::ai_choices(core, Some(id.clone())));
    assert_eq!(choices.footer, words::footer_this_chat());
    assert_ne!(choices.footer, words::wait_to_switch());
    assert_eq!(
        block(core, ai::ai_switch(core, Some(id), "google".into(), "gemini-4-neon".into())).err(),
        Some(words::wait_to_switch())
    );

    ai::ai_stop_turn(core, token);
    assert_eq!(ran(core, asking), Ok(String::new()));
}

/// A legacy chat with no recorded answerer never writes back an effort level refused during its
/// turn.
#[test]
fn legacy_chat_does_not_write_back_refused_effort() {
    let (port, served) = recorded(2, Duration::ZERO, |index, _| match index {
        0 => refused(400, LEVEL_REFUSED),
        _ => streamed("bonjour"),
    });
    let temp = data_dir();
    let mut prefs: Value = serde_json::from_str(QUIET_PREFS_JSON).expect("the quiet preferences");
    prefs["ai"] = google_at(port, "gemini-3.8-flash", Some("high"));
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("the preferences");
    let legacy = json!([{
        "id": "chat:1",
        "title": "hello",
        "last": 1_788_201_736,
        "messages": [
            { "role": "user", "content": "hello" },
            { "role": "assistant", "content": "hi" }
        ]
    }]);
    std::fs::write(temp.path().join("conversations.json"), legacy.to_string()).expect("the chats");
    let core = core_in(temp.path()).core;

    assert_eq!(core.chat.answerer_of("chat:1"), None);
    assert_eq!(
        block(core, ai::ai_follow_up(core, ai::ai_turn_token(), "chat:1".into(), "again".into(), None)),
        Ok("bonjour".to_string())
    );
    assert_eq!(core.chat.answerer_of("chat:1").expect("an answerer").effort, None);
    served.join().expect("served");
}

/// An unanswered chat whose answerer differs from the default validates and writes effort against
/// its own model without altering the default.
#[test]
fn unanswered_chat_with_different_answerer_validates_its_own_model() {
    let temp = data_dir();
    let mut prefs: Value = serde_json::from_str(QUIET_PREFS_JSON).expect("the quiet preferences");
    prefs["ai"] = google_at(1, "gemini-3.8-flash", Some("low"));
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("the preferences");
    let unanswered = json!([{
        "id": "chat:1",
        "title": "hello",
        "last": 1_788_201_736,
        "messages": [{ "role": "user", "content": "hello" }],
        "answerer": { "provider": "google", "model": "gemini-3-pro-preview" }
    }]);
    std::fs::write(temp.path().join("conversations.json"), unanswered.to_string()).expect("the chats");
    let core = core_in(temp.path()).core;

    assert_eq!(
        block(core, ai::ai_set_effort(core, Some("chat:1".into()), Some(Effort::Medium))).expect_err("refused"),
        words::effort_not_offered()
    );
    assert_eq!(default_effort(core), Some(Effort::Low));
    assert_eq!(core.chat.answerer_of("chat:1").expect("an answerer").effort, None);

    block(core, ai::ai_set_effort(core, Some("chat:1".into()), Some(Effort::High))).expect("chosen");
    assert_eq!(core.chat.answerer_of("chat:1").expect("an answerer").effort, Some(Effort::High));
    assert_eq!(default_effort(core), Some(Effort::Low), "the default is untouched");
}
