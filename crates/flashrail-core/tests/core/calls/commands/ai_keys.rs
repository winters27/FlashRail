//! `commands::ai`'s keys: checking and saving a pasted key, replacing and removing one, who
//! answers each conversation, what a refusal or an answer teaches, and the key held back from a
//! question.
//!
//! Every service is a stand-in on 127.0.0.1 (R22); fake keys are built from repeated characters.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::ai::catalog::facts::{learn_answer, learn_refusal};
use flashrail_core::ai::catalog::listing::{refusal_of, verdict_of};
use flashrail_core::ai::catalog::recognize::fingerprint;
use flashrail_core::ai::chat::{Billed, Finished};
use flashrail_core::ai::catalog::{
    words, AiCatalogChanged, Health, KeyButton, KeyCheck, KeyFacts, ListedModel, Listing, Plan, PlanChoice, PlanSource,
    Refused, Service, Surface, Verdict,
};
use flashrail_core::ai::provider::Provider;
use flashrail_core::commands::ai;
use flashrail_core::core::Core;
use serde_json::json;

use crate::support::{
    answering, answering_each, answering_held, core_in, data_dir, json_ok, open_chat, stand_in, DataDir,
    QUIET_PREFS_JSON,
};

const BONJOUR: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
    data: {\"choices\":[{\"delta\":{\"content\":\"bon\"}}]}\n\n\
    data: {\"choices\":[{\"delta\":{\"content\":\"jour\"}}]}\n\n\
    data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n\
    data: [DONE]\n\n";

const NOW: i64 = 1_797_400_000;

fn block<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

fn ran<T>(core: &'static Core, running: tokio::task::JoinHandle<Option<T>>) -> T {
    block(core, running).expect("the work ran").expect("the core was not stopping")
}

fn reply(status: u16, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Refused\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn google_key(fill: char) -> String {
    format!("AIza{}", fill.to_string().repeat(35))
}

fn openai_key(fill: char) -> String {
    format!("sk-proj-{}", fill.to_string().repeat(40))
}

fn anthropic_key(fill: char) -> String {
    format!("sk-ant-{}", fill.to_string().repeat(40))
}

fn google_models() -> String {
    json!({
        "object": "list",
        "data": [
            { "id": "models/gemini-3.8-flash", "display_name": "Gemini 3.8 Flash" },
            { "id": "models/gemini-3.6-flash", "display_name": "Gemini 3.6 Flash" },
            { "id": "models/gemini-4-neon", "display_name": "Gemini 4 Neon" },
        ]
    })
    .to_string()
}

fn google_not_on_yet() -> String {
    reply(401, r#"{"error":{"code":401,"message":"API keys are not supported by this API.","status":"UNAUTHENTICATED"}}"#)
}

fn free_tier_429() -> String {
    reply(
        429,
        &json!({
            "error": {
                "code": 429,
                "message": "You exceeded your current quota. Quota exceeded for metric: generate_content_free_tier_requests, limit: 0, model: gemini-3.8-flash",
                "status": "RESOURCE_EXHAUSTED",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.QuotaFailure",
                    "violations": [{
                        "quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier",
                        "quotaDimensions": { "location": "global", "model": "gemini-3.8-flash" }
                    }]
                }]
            }
        })
        .to_string(),
    )
}

fn ai_settings(core: &'static Core) -> flashrail_core::preferences::Ai {
    block(core, async { core.prefs.inner.lock().await.ai.clone() })
}

fn add(core: &'static Core, text: &str) -> KeyCheck {
    block(core, ai::ai_add_key(core, text.to_string(), None))
}

/// A core whose preferences are the quiet ones, with `ai` as their AI section when given.
fn quiet_core(ai: Option<serde_json::Value>) -> (DataDir, &'static Core) {
    let temp = data_dir();
    let mut prefs: serde_json::Value = serde_json::from_str(QUIET_PREFS_JSON).expect("the quiet preferences");
    if let Some(ai) = ai {
        prefs["ai"] = ai;
    }
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("the preferences");
    let core = core_in(temp.path()).core;
    (temp, core)
}

fn fresh() -> (DataDir, &'static Core) {
    quiet_core(None)
}

/// A data folder whose preferences hold a Google key at `google_port` (the default) and a model
/// on this machine at `local_port`.
fn two_answerers(google_port: u16, local_port: u16, model: &str) -> (DataDir, &'static Core) {
    quiet_core(Some(json!({
        "provider": "google",
        "providers": [
            {
                "id": "google",
                "name": "Google Gemini",
                "wire": "openAi",
                "baseUrl": format!("http://127.0.0.1:{google_port}/v1"),
                "apiKey": google_key('c'),
                "model": model,
            },
            {
                "id": "local",
                "name": "Local",
                "wire": "openAi",
                "baseUrl": format!("http://127.0.0.1:{local_port}/v1"),
                "model": "a-model",
            },
        ]
    })))
}

fn only_local(port: u16) -> (DataDir, &'static Core) {
    quiet_core(Some(json!({
        "provider": "local",
        "providers": [{
            "id": "local",
            "name": "Local",
            "wire": "openAi",
            "baseUrl": format!("http://127.0.0.1:{port}/v1"),
            "model": "a-model",
        }]
    })))
}

fn open_id(core: &'static Core) -> String {
    block(core, ai::ai_conversations(core))
        .into_iter()
        .find(|summary| summary.open)
        .expect("an open conversation")
        .id
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_good_key_is_saved_sealed_and_a_bad_one_is_not() {
    let (temp, core) = fresh();
    let good = google_key('g');
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);

    let check = add(core, &format!("GEMINI_API_KEY=\"{good}\""));
    assert_eq!(check.verdict, Verdict::Accepted);
    assert!(check.saved);
    assert_eq!(check.provider_id.as_deref(), Some("google"));
    assert_eq!(check.tail, "gggg");
    assert_eq!(check.words, "Google accepted this key. New chats use Gemini 3.8 Flash.");
    assert_eq!(check.buttons, vec![KeyButton::OpenChat]);
    let asked = served.join().expect("served");
    assert!(asked[0].starts_with("GET /v1/models "), "{}", asked[0]);

    let settings = ai_settings(core);
    assert_eq!(settings.provider, "google");
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(settings.providers[0].api_key, good);
    assert_eq!(settings.providers[0].model, "gemini-3.8-flash");

    let preferences = std::fs::read_to_string(temp.path().join("preferences.json")).expect("saved");
    assert!(!preferences.contains(&good), "the key is in the preferences file in the clear");
    assert!(preferences.contains("dpapi:v1:"), "the key was not sealed");
    let learned = std::fs::read_to_string(temp.path().join("ai-keys.json")).expect("facts saved");
    assert!(!learned.contains(&good), "the key is in ai-keys.json");
    assert!(learned.contains(&fingerprint(&good)));

    let bad = openai_key('b');
    let (_, served) = stand_in(
        core,
        Service::OpenAi,
        vec![reply(401, r#"{"error":{"message":"Incorrect API key provided.","type":"invalid_request_error","code":"invalid_api_key"}}"#)],
    );
    let check = add(core, &bad);
    served.join().expect("served");
    assert_eq!(check.verdict, Verdict::NotAccepted);
    assert!(!check.saved);
    assert_eq!(check.words, "OpenAI didn't accept this key. Check that you copied all of it, or make a new one.");
    assert_eq!(check.buttons, vec![KeyButton::CheckAgain, KeyButton::ChooseService]);
    assert!(!format!("{check:?}").contains(&bad));
    assert_eq!(ai_settings(core).providers.len(), 1);
}

#[test]
fn a_new_google_key_is_waited_for_then_saved() {
    let (_temp, core) = fresh();
    core.catalogs.set_retry_offsets(vec![Duration::from_millis(20), Duration::from_millis(40), Duration::from_millis(60)]);

    let (_, served) = stand_in(
        core,
        Service::Google,
        vec![google_not_on_yet(), google_not_on_yet(), json_ok(&google_models())],
    );
    let check = add(core, &google_key('w'));
    assert_eq!(served.join().expect("served").len(), 3);
    assert_eq!(check.verdict, Verdict::Accepted);
    assert!(check.saved);

    let (_, served) = stand_in(core, Service::Google, vec![google_not_on_yet(); 4]);
    let check = add(core, &google_key('n'));
    assert_eq!(served.join().expect("served").len(), 4);
    assert_eq!(check.verdict, Verdict::NotAccepted);
    assert!(!check.saved);
    assert_eq!(check.words, "Google didn't accept this key. If you just made it, wait a minute and paste it again.");
}

#[test]
fn a_newer_paste_supersedes_the_wait() {
    let (_temp, core) = fresh();
    core.catalogs.set_retry_offsets(vec![Duration::from_secs(5); 3]);
    let (_, served) = stand_in(core, Service::Google, vec![google_not_on_yet(), json_ok(&google_models())]);

    let first = core.run(ai::ai_add_key(core, google_key('a'), None));
    std::thread::sleep(Duration::from_millis(500));
    let second = add(core, &google_key('b'));
    let first = ran(core, first);
    served.join().expect("served");
    assert_eq!((first.verdict, first.saved), (Verdict::Superseded, false));
    assert_eq!((second.verdict, second.saved), (Verdict::Accepted, true));
    assert_eq!(ai_settings(core).providers[0].api_key, google_key('b'));

    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models()), json_ok(&google_models())]);
    let held = block(core, core.prefs.inner.lock());
    let first = core.run(ai::ai_add_key(core, google_key('c'), None));
    std::thread::sleep(Duration::from_millis(300));
    let second = core.run(ai::ai_add_key(core, google_key('d'), None));
    std::thread::sleep(Duration::from_millis(300));
    drop(held);
    let (first, second) = (ran(core, first), ran(core, second));
    served.join().expect("served");
    assert_eq!((first.verdict, first.saved), (Verdict::Superseded, false), "an older check saved over a newer one");
    assert_eq!((second.verdict, second.saved), (Verdict::Accepted, true));
    let settings = ai_settings(core);
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(settings.providers[0].api_key, google_key('d'));
}

#[test]
fn the_same_key_twice_is_already_added() {
    let (_temp, core) = fresh();
    let key = google_key('s');
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    assert!(add(core, &key).saved);
    served.join().expect("served");

    let again = add(core, &format!("export GOOGLE_API_KEY={key}"));
    assert_eq!(again.verdict, Verdict::AlreadyAdded);
    assert_eq!(again.words, "This key is already added.");
    assert_eq!(again.provider_id.as_deref(), Some("google"));
    assert!(!again.saved);
}

fn bad_google_key() -> String {
    reply(400, include_str!("../../../fixtures/catalog/google-bad-key.json"))
}

fn no_credit() -> String {
    reply(402, r#"{"error":{"code":402,"message":"prepay credits used up","status":"RESOURCE_EXHAUSTED"}}"#)
}

#[test]
fn a_second_key_of_a_service_is_kept_beside_the_first() {
    let (_temp, core) = fresh();
    let models = || json_ok(&google_models());
    let (_, served) = stand_in(
        core,
        Service::Google,
        vec![models(), bad_google_key(), models(), models(), no_credit(), models(), models()],
    );
    assert!(add(core, &google_key('a')).saved);

    let refused = add(core, &google_key('b'));
    assert_eq!(refused.verdict, Verdict::NotAccepted, "a refused key is not saved beside anything");
    assert!(!refused.saved);
    assert!(refused.buttons.contains(&KeyButton::CheckAgain));

    let beside = add(core, &google_key('c'));
    assert_eq!((beside.verdict, beside.saved), (Verdict::Accepted, true));
    let id = beside.provider_id.clone().expect("saved");
    assert_ne!(id, "google", "the first key was overwritten");
    assert_eq!(Service::of_id(&id), Some(Service::Google), "{id}");
    assert_eq!(
        beside.words,
        "Google accepted this key. It sits beside your key ending aaaa, and each chat keeps the key it started with."
    );
    assert_eq!(
        beside.buttons,
        vec![
            KeyButton::NameKey { provider_id: id.clone() },
            KeyButton::UseForNewChats {
                provider_id: id.clone(),
                model: "gemini-3.8-flash".into(),
                name: "this key".into(),
                model_name: "Gemini 3.8 Flash".into(),
            },
            KeyButton::ReplaceInstead { provider_id: id.clone(), old_id: "google".into(), old: "key ending aaaa".into() },
        ]
    );
    assert_eq!(words::key_button(&beside.buttons[1]), "Use this key for new chats");
    assert_eq!(words::key_button(&beside.buttons[2]), "Replace key ending aaaa instead");
    let settings = ai_settings(core);
    assert_eq!(settings.provider, "google", "a working default is kept");
    assert_eq!(settings.providers.len(), 2);
    assert_eq!(settings.providers[0].api_key, google_key('a'));
    assert_eq!(settings.providers[1].api_key, google_key('c'));

    let third = add(core, &google_key('d'));
    let asked = served.join().expect("served");
    assert_eq!(asked.len(), 7);
    assert!(asked[3].contains(&format!("Bearer {}", google_key('a'))), "the first key is checked again: {}", asked[3]);
    assert!(asked[6].contains(&format!("Bearer {}", google_key('c'))), "{}", asked[6]);
    assert_eq!((third.verdict, third.saved), (Verdict::NoCredit, true));
    let third_id = third.provider_id.clone().expect("saved");
    assert!(third_id != id && third_id != "google", "{third_id}");
    assert_eq!(
        third.words,
        "Google says this account has no API credit. Add credit on Google's billing page. It sits beside your other Google keys, and each chat keeps the key it started with."
    );
    assert_eq!(third.buttons, vec![KeyButton::NameKey { provider_id: third_id }]);
}

#[test]
fn the_only_key_refused_now_is_refilled() {
    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models()), json_ok(&google_models()), bad_google_key()]);
    assert!(add(core, &google_key('a')).saved);

    let refilled = add(core, &google_key('b'));
    let asked = served.join().expect("served");
    assert_eq!(asked.len(), 3, "the held key was not checked again");
    assert!(asked[2].contains(&format!("Bearer {}", google_key('a'))), "{}", asked[2]);
    assert_eq!((refilled.verdict, refilled.saved), (Verdict::Accepted, true));
    assert_eq!(refilled.provider_id.as_deref(), Some("google"));
    assert_eq!(
        refilled.words,
        "Google accepted this key. It replaces your key ending aaaa, which Google no longer accepts, and that key's chats carry on with this one."
    );
    assert_eq!(refilled.buttons, vec![KeyButton::OpenChat]);
    let settings = ai_settings(core);
    assert_eq!(settings.providers.len(), 1);
    assert_eq!((settings.provider.as_str(), settings.providers[0].api_key.as_str()), ("google", google_key('b').as_str()));
    let facts = core.keys.get("google").expect("facts");
    assert_eq!((facts.fingerprint, facts.verdict), (fingerprint(&google_key('b')), Some(Verdict::Accepted)));
}

#[test]
fn a_named_key_is_never_refilled() {
    let (_temp, core) = fresh();
    let models = || json_ok(&google_models());
    let (_, served) = stand_in(core, Service::Google, vec![models(), models(), bad_google_key()]);
    assert!(add(core, &google_key('a')).saved);
    assert_eq!(block(core, ai::ai_rename_key(core, "google".into(), "Personal".into())), Ok("This key is called Personal now.".to_string()));

    let beside = add(core, &google_key('b'));
    served.join().expect("served");
    let id = beside.provider_id.clone().expect("saved");
    assert_ne!(id, "google", "a named key was refilled");
    assert_eq!(
        beside.words,
        "Google accepted this key. Google no longer accepts Personal; replacing it moves its chats to this key. New chats now use Gemini 3.8 Flash on your key ending bbbb."
    );
    assert_eq!(
        beside.buttons,
        vec![
            KeyButton::NameKey { provider_id: id.clone() },
            KeyButton::ReplaceInstead { provider_id: id.clone(), old_id: "google".into(), old: "Personal".into() },
        ]
    );
    assert_eq!(ai_settings(core).provider, id, "a working key takes over from a refused default");

    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![models(), models(), models(), models(), bad_google_key(), models()]);
    assert!(add(core, &google_key('a')).saved);
    let second = add(core, &google_key('b')).provider_id.expect("saved");
    let third = add(core, &google_key('c'));
    served.join().expect("served");
    let third_id = third.provider_id.clone().expect("saved");
    assert_eq!(ai_settings(core).providers.len(), 3, "one refused key among two is never refilled");
    assert!(third_id != "google" && third_id != second);
    assert!(
        third.words.starts_with("Google accepted this key. Google no longer accepts your key ending aaaa; replacing it moves its chats to this key."),
        "{}",
        third.words
    );
    assert_eq!(
        third.buttons.last(),
        Some(&KeyButton::ReplaceInstead { provider_id: third_id, old_id: "google".into(), old: "key ending aaaa".into() })
    );
}

#[test]
fn removing_the_default_picks_the_suggestion() {
    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    assert!(add(core, &google_key('g')).saved);
    served.join().expect("served");
    let openai_models = r#"{"data":[{"id":"gpt-6-luna","created":2},{"id":"gpt-5.4-mini","created":1}]}"#;
    let (_, served) = stand_in(core, Service::OpenAi, vec![json_ok(openai_models)]);
    let check = add(core, &openai_key('o'));
    served.join().expect("served");
    assert!(check.saved);
    assert!(check.words.starts_with("OpenAI accepted this key."), "{}", check.words);
    assert_eq!(ai_settings(core).provider, "google", "a second key does not take over new chats");

    let said = block(core, ai::ai_remove_key(core, "google".into())).expect("removed");
    assert!(said.starts_with("New chats now use "), "{said}");
    let settings = ai_settings(core);
    assert_eq!(settings.provider, "openai");
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(settings.providers[0].model, "gpt-6-luna");
    assert!(core.keys.get("google").is_none());

    assert_eq!(block(core, ai::ai_remove_key(core, "openai".into())), Ok(String::new()));
    assert!(block(core, ai::ai_remove_key(core, "openai".into())).is_err());
}

#[test]
fn an_anthropic_key_becomes_the_default_like_any_other() {
    let anthropic_models = r#"{"data":[{"id":"claude-sonnet-5-5","display_name":"Claude Sonnet 5.5"},{"id":"claude-haiku-5-5","display_name":"Claude Haiku 5.5"}],"has_more":false}"#;

    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Anthropic, vec![json_ok(anthropic_models)]);
    let check = add(core, &anthropic_key('b'));
    served.join().expect("served");
    assert!(check.saved);
    assert!(check.words.ends_with("Max, Ultra and Team plans include monthly API credits to claim."), "{}", check.words);
    assert!(check.buttons.contains(&KeyButton::OpenChat));
    assert_eq!(ai_settings(core).provider, "anthropic");
    let offers = &check.offers;
    assert!(offers.iter().all(|offer| offer.pickable), "{offers:?}");
    assert_eq!(ai_settings(core).providers[0].model, "claude-sonnet-5-5");

    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    assert!(add(core, &google_key('g')).saved);
    served.join().expect("served");
    let (_, served) = stand_in(core, Service::Anthropic, vec![json_ok(anthropic_models)]);
    assert!(add(core, &anthropic_key('a')).saved);
    served.join().expect("served");
    assert_eq!(ai_settings(core).provider, "google", "a second key does not take over new chats");
    assert_eq!(
        block(core, ai::ai_set_default(core, "anthropic".into(), "claude-haiku-5-5".into())),
        Ok("New chats now use Claude Haiku 5.5.".to_string())
    );
    assert_eq!(ai_settings(core).provider, "anthropic");
}

#[test]
fn a_new_question_uses_the_default_while_another_chat_is_open() {
    let (google_port, google) = answering(2, BONJOUR.to_string());
    let (local_port, local) = answering(0, BONJOUR.to_string());
    let (_temp, core) = two_answerers(google_port, local_port, "gemini-3.8-flash");

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    let id = open_id(core);
    let switched = block(core, ai::ai_switch(core, Some(id.clone()), "local".into(), "a-model".into())).expect("switched");
    let row = switched.iter().find(|summary| summary.id == id).expect("the row");
    assert_eq!(row.who.as_ref().map(|who| who.provider_id.as_str()), Some("local"));
    assert_eq!(ai_settings(core).provider, "google", "a chat with answers changes only itself");

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "something new".into(), None)), Ok("bonjour".to_string()));
    assert_eq!(google.join().expect("served").len(), 2);
    assert!(local.join().expect("served").is_empty());
}

#[test]
fn a_follow_up_uses_its_own_conversation() {
    let (google_port, google) = answering(1, BONJOUR.to_string());
    let (local_port, local) = answering(1, BONJOUR.to_string());
    let (_temp, core) = two_answerers(google_port, local_port, "gemini-3.8-flash");

    block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)).expect("answered");
    let id = open_id(core);
    block(core, ai::ai_switch(core, Some(id), "local".into(), "a-model".into())).expect("switched");
    assert_eq!(block(core, ai::ai_follow_up(core, ai::ai_turn_token(), open_chat(core), "again".into(), None)), Ok("bonjour".to_string()));

    assert_eq!(google.join().expect("served").len(), 1);
    let asked = local.join().expect("served");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("POST /v1/chat/completions "), "{}", asked[0]);
    assert!(asked[0].contains("\"a-model\""), "{}", asked[0]);
}

#[test]
fn fix_on_a_past_row_changes_only_that_row() {
    let (google_port, google) = answering(2, BONJOUR.to_string());
    let (_temp, core) = two_answerers(google_port, 1, "gemini-3.8-flash");

    block(core, ai::ai_ask(core, ai::ai_turn_token(), "one".into(), None)).expect("answered");
    block(core, ai::ai_new(core));
    block(core, ai::ai_ask(core, ai::ai_turn_token(), "two".into(), None)).expect("answered");
    google.join().expect("served");

    let rows = block(core, ai::ai_conversations(core));
    let one = rows.iter().find(|summary| summary.title == "one").expect("one").id.clone();
    let rows = block(core, ai::ai_switch(core, Some(one.clone()), "local".into(), "a-model".into())).expect("switched");
    let who = |title: &str| {
        rows.iter()
            .find(|summary| summary.title == title)
            .and_then(|summary| summary.who.as_ref())
            .map(|who| who.provider_id.clone())
    };
    assert_eq!(who("one").as_deref(), Some("local"));
    assert_eq!(who("two").as_deref(), Some("google"));
    let settings = ai_settings(core);
    assert_eq!(settings.provider, "google");
    assert_eq!(settings.providers[0].model, "gemini-3.8-flash");
}

#[test]
fn a_fix_in_a_chat_whose_first_question_failed_keeps_the_default() {
    let refused = "{\"error\":{\"code\":429,\"message\":\"Resource has been exhausted.\",\"status\":\"RESOURCE_EXHAUSTED\"}}";
    let reply = format!(
        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{refused}",
        refused.len()
    );
    let (google_port, google) = answering_each(vec![reply]);
    let (_temp, core) = two_answerers(google_port, 1, "gemini-3.8-flash");

    assert!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "one".into(), None)).is_err(), "the first question fails");
    google.join().expect("served");
    let rows = block(core, ai::ai_conversations(core));
    let one = rows.iter().find(|summary| summary.title == "one").expect("one").id.clone();

    let rows = block(core, ai::ai_fix(core, one.clone(), "local".into(), "a-model".into())).expect("fixed");
    let who = rows
        .iter()
        .find(|summary| summary.id == one)
        .and_then(|summary| summary.who.as_ref())
        .map(|who| who.provider_id.clone());
    assert_eq!(who.as_deref(), Some("local"));
    let settings = ai_settings(core);
    assert_eq!(settings.provider, "google", "a Fix never moves the default");
    assert_eq!(settings.providers[0].model, "gemini-3.8-flash");
}

#[test]
fn switching_is_refused_mid_turn() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its port").port();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holding = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the request");
        let mut seen = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let read = stream.read(&mut buffer).expect("the request reads");
            seen.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&seen).to_ascii_lowercase();
            let whole = text.find("\r\n\r\n").is_some_and(|end| {
                let length = text[..end]
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:").and_then(|value| value.trim().parse::<usize>().ok()))
                    .unwrap_or(0);
                seen.len() >= end + 4 + length
            });
            if whole || read == 0 {
                break;
            }
        }
        let _ = released.recv();
        stream.write_all(BONJOUR.as_bytes()).expect("the answer is written");
    });
    let (_temp, core) = only_local(port);

    let asking = core.run(ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None));
    wait_for("the question to be in flight", || {
        block(core, ai::ai_conversations(core))
            .first()
            .is_some_and(|summary| core.chat.in_flight(&summary.id))
    });
    let id = open_id(core);
    assert_eq!(
        block(core, ai::ai_switch(core, Some(id.clone()), "local".into(), "a-model".into())).err(),
        Some("Wait for the answer, then switch.".to_string())
    );

    release.send(()).expect("released");
    assert_eq!(ran(core, asking), Ok("bonjour".to_string()));
    holding.join().expect("held");
    assert!(block(core, ai::ai_switch(core, Some(id), "local".into(), "a-model".into())).is_ok());
}

#[test]
fn a_key_typed_as_a_question_is_not_sent_or_stored() {
    let (_temp, core) = only_local(1);
    let key = google_key('q');

    let refused = block(core, ai::ai_ask(core, ai::ai_turn_token(), format!("my key is {key}, is it valid?"), None));
    assert_eq!(
        refused,
        Err("That message holds what looks like a Google Gemini API key, so FlashRail didn't send it.".to_string())
    );
    assert!(block(core, ai::ai_conversations(core)).is_empty(), "a conversation was begun");
    assert!(ai::ai_transcript(core).is_empty());

    let refused = block(core, ai::ai_follow_up(core, ai::ai_turn_token(), "chat:1".into(), key.clone(), None));
    assert!(refused.is_err());
    assert!(block(core, ai::ai_conversations(core)).is_empty(), "the follow-up was stored");
    assert!(!format!("{refused:?}").contains(&key));
}

#[test]
fn a_providers_change_publishes_catalog_changed_and_others_do_not() {
    let (_temp, core) = fresh();
    let seen = Arc::new(AtomicUsize::new(0));
    let counted = seen.clone();
    let _subscription = core.bus.subscribe::<AiCatalogChanged>(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
    });

    let mut prefs = crate::support::quiet_prefs(core);
    block(core, flashrail_core::commands::settings::set_preferences(core, prefs.clone())).expect("saved");
    prefs.general.detailed_log = !prefs.general.detailed_log;
    block(core, flashrail_core::commands::settings::set_preferences(core, prefs.clone())).expect("saved");
    assert_eq!(seen.load(Ordering::SeqCst), 0);

    prefs.ai.providers.push(Provider {
        id: "local".into(),
        name: "Local".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "a-model".into(),
        ..Provider::default()
    });
    block(core, flashrail_core::commands::settings::set_preferences(core, prefs.clone())).expect("saved");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    prefs.ai.provider = "local".into();
    block(core, flashrail_core::commands::settings::set_preferences(core, prefs)).expect("saved");
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[test]
fn a_free_tier_429_teaches_the_plan_and_a_2xx_clears_it() {
    let (port, served) = answering_each(vec![free_tier_429(), BONJOUR.to_string()]);
    let (_temp, core) = two_answerers(port, 1, "gemini-3.8-flash");

    assert!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)).is_err());
    let facts = core.keys.get("google").expect("learned");
    assert_eq!(facts.fingerprint, fingerprint(&google_key('c')));
    assert!(matches!(facts.plan, Plan::Free { source: PlanSource::Seen, .. }), "{:?}", facts.plan);
    assert_eq!(facts.refused.get("gemini-3.8-flash").map(|(kind, _)| *kind), Some(Refused::NotOnPlan));
    let who = block(core, ai::ai_conversations(core))[0].who.clone().expect("who");
    assert_eq!(who.standing.health, Health::NotOnPlan);

    assert_eq!(block(core, ai::ai_follow_up(core, ai::ai_turn_token(), open_chat(core), "again".into(), None)), Ok("bonjour".to_string()));
    served.join().expect("served");
    let facts = core.keys.get("google").expect("learned");
    assert!(facts.refused.is_empty(), "{:?}", facts.refused);
    assert!(matches!(facts.plan, Plan::Free { source: PlanSource::Seen, .. }));
    assert_eq!(facts.verdict, Some(Verdict::Accepted));
}

#[test]
fn a_paid_answer_beats_free_evidence() {
    let (port, served) = answering_each(vec![free_tier_429(), BONJOUR.to_string()]);
    let (_temp, core) = two_answerers(port, 1, "gemini-3.8-flash");

    assert!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)).is_err());
    assert!(matches!(core.keys.get("google").expect("learned").plan, Plan::Free { .. }));

    block(core, ai::ai_switch(core, None, "google".into(), "gemini-4-neon".into())).expect("switched");
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "paid".into(), None)), Ok("bonjour".to_string()));
    let asked = served.join().expect("served");
    assert!(asked[1].contains("gemini-4-neon"), "{}", asked[1]);

    let facts = core.keys.get("google").expect("learned");
    assert!(matches!(facts.plan, Plan::Paid { source: PlanSource::Seen, .. }), "{:?}", facts.plan);
    assert!(facts.refused.is_empty(), "{:?}", facts.refused);
}

#[test]
fn facts_for_a_replaced_key_are_dropped() {
    let (_temp, core) = fresh();
    let bad = reply(400, include_str!("../../../fixtures/catalog/google-bad-key.json"));
    let (_, served) =
        stand_in(core, Service::Google, vec![json_ok(&google_models()), json_ok(&google_models()), bad]);
    assert!(add(core, &google_key('a')).saved);
    block(core, ai::ai_set_plan(core, "google".into(), PlanChoice::Free));
    assert!(matches!(core.keys.get("google").expect("facts").plan, Plan::Free { source: PlanSource::Said, .. }));

    let replaced = add(core, &google_key('b'));
    served.join().expect("served");
    assert_eq!(replaced.provider_id.as_deref(), Some("google"), "the refused only key was refilled in place");
    assert!(replaced.saved);
    let facts = core.keys.get("google").expect("facts");
    assert_eq!(facts.fingerprint, fingerprint(&google_key('b')));
    assert_eq!(facts.tail, "bbbb");
    assert_eq!(facts.plan, Plan::Unknown);
}

#[test]
fn the_listing_refresh_starts_only_from_a_surface_opening() {
    let (_temp, core) = fresh();
    let newer = json!({
        "data": [
            { "id": "models/gemini-3.8-flash", "display_name": "Gemini 3.8 Flash" },
            { "id": "models/gemini-3.5-flash-lite", "display_name": "Gemini 3.5 Flash-Lite" },
        ]
    })
    .to_string();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models()), json_ok(&newer)]);
    assert!(add(core, &google_key('r')).saved);

    let listed = || -> Vec<String> {
        core.keys
            .get("google")
            .and_then(|facts| facts.listing)
            .map(|listing| listing.models.into_iter().map(|model| model.id).collect())
            .unwrap_or_default()
    };
    block(core, ai::ai_keys(core));
    block(core, ai::ai_choices(core, None));
    block(core, ai::ai_conversations(core));
    block(core, ai::ai_ready(core)).expect("ready");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!listed().contains(&"gemini-3.5-flash-lite".to_string()), "a read started a refresh");

    ai::ai_surface_opened(core, Surface::Settings);
    wait_for("the refresh", || listed().contains(&"gemini-3.5-flash-lite".to_string()));
    assert_eq!(served.join().expect("served").len(), 2);
}

/// Blocks until the stand-in has answered, so the check under test is inside its wait.
fn until_served<T>(served: &std::thread::JoinHandle<T>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !served.is_finished() {
        assert!(Instant::now() < deadline, "the stand-in was never asked");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_cancelled_wait_returns_at_once() {
    let (_temp, core) = fresh();
    core.catalogs.set_retry_offsets(vec![Duration::from_secs(10); 3]);
    let (_, served) = stand_in(core, Service::Google, vec![google_not_on_yet()]);

    let waiting = core.run(ai::ai_add_key(core, google_key('x'), None));
    until_served(&served);
    let cancelled = Instant::now();
    ai::ai_cancel_key_check(core);
    let check = ran(core, waiting);
    assert!(cancelled.elapsed() < Duration::from_secs(5), "{:?}", cancelled.elapsed());
    assert_eq!((check.verdict, check.saved), (Verdict::Superseded, false));
    served.join().expect("served");
    assert!(ai_settings(core).providers.is_empty());
}

#[test]
fn not_a_key_cancels_a_wait() {
    let (_temp, core) = fresh();
    core.catalogs.set_retry_offsets(vec![Duration::from_secs(10); 3]);
    let (_, served) = stand_in(core, Service::Google, vec![google_not_on_yet()]);

    let waiting = core.run(ai::ai_add_key(core, google_key('y'), None));
    until_served(&served);
    let started = Instant::now();
    let not_a_key = add(core, "hello there");
    assert_eq!(not_a_key.verdict, Verdict::NotAKey);
    assert_eq!(not_a_key.words, "That doesn't look like an API key.");
    let check = ran(core, waiting);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(check.verdict, Verdict::Superseded);
    served.join().expect("served");
}

#[test]
fn no_provider_reads_no_key() {
    let (_temp, core) = fresh();
    let ready = block(core, ai::ai_ready(core)).expect("ready");
    assert!(!ready.ready);
    let standing = ready.standing.expect("a standing");
    assert_eq!(standing.health, Health::NoKey);
    assert!(standing.blocks_send);
    assert_eq!(standing.word, "No AI key yet");
    assert!(block(core, ai::ai_keys(core)).is_empty());
    let choices = block(core, ai::ai_choices(core, None));
    assert_eq!(choices.empty.as_deref(), Some("Add an API key to start chatting."));
}

#[test]
fn a_daily_limit_needs_a_value() {
    let body = include_str!("../../../fixtures/catalog/google-429-free-tier-no-quota-value.json");
    let refusal = refusal_of(429, body, "");
    let mut facts = KeyFacts::default();
    let model = "gemini-2.5-flash-preview-image";
    assert!(learn_refusal(&mut facts, Service::Google, model, &refusal, verdict_of(Service::Google, "", &refusal), NOW));
    assert_eq!(facts.refused.get(model).map(|(kind, _)| *kind), Some(Refused::NotOnPlan));
    assert!(facts.limited_until.is_empty(), "{:?}", facts.limited_until);
    assert!(facts.daily.is_empty());
    assert!(matches!(facts.plan, Plan::Free { source: PlanSource::Seen, .. }));

    let valued = json!({
        "error": {
            "code": 429,
            "message": "Quota exceeded for metric: generate_content_free_tier_requests",
            "status": "RESOURCE_EXHAUSTED",
            "details": [{ "violations": [{
                "quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier",
                "quotaValue": "250",
                "quotaDimensions": { "model": "gemini-3.8-flash" }
            }] }]
        }
    })
    .to_string();
    let refusal = refusal_of(429, &valued, "");
    let mut facts = KeyFacts::default();
    assert!(learn_refusal(&mut facts, Service::Google, "gemini-3.8-flash", &refusal, Verdict::Unexpected, NOW));
    assert!(facts.limited_until.get("gemini-3.8-flash").is_some_and(|until| *until > NOW));
    assert_eq!(facts.limited_at.get("gemini-3.8-flash"), Some(&NOW));
    assert_eq!(facts.daily.get("gemini-3.8-flash"), Some(&250));
    assert!(!facts.refused.contains_key("gemini-3.8-flash"), "a limit with a value is not a model off the plan");

    assert!(learn_answer(&mut facts, Service::Google, "gemini-3.8-flash", NOW + 60));
    assert!(facts.limited_until.is_empty() && facts.limited_at.is_empty());
}

#[test]
fn a_429_without_details_still_teaches_from_the_message() {
    let bare = r#"{"error":{"code":429,"message":"You exceeded your current quota. Quota exceeded for metric: generativelanguage.googleapis.com/generate_content_free_tier_requests, limit: 0","status":"RESOURCE_EXHAUSTED"}}"#;
    for body in [bare.to_string(), format!("[{bare}]")] {
        let refusal = refusal_of(429, &body, "");
        assert!(refusal.quotas.is_empty());
        let mut facts = KeyFacts::default();
        assert!(learn_refusal(&mut facts, Service::Google, "gemini-3.8-flash", &refusal, Verdict::Unexpected, NOW));
        assert!(matches!(facts.plan, Plan::Free { source: PlanSource::Seen, since: NOW }), "{:?}", facts.plan);
        assert_eq!(facts.refused.get("gemini-3.8-flash"), Some(&(Refused::NotOnPlan, NOW)));
    }

    let quiet = refusal_of(429, r#"{"error":{"code":429,"message":"Resource has been exhausted.","status":"RESOURCE_EXHAUSTED"}}"#, "");
    let mut facts = KeyFacts::default();
    assert!(!learn_refusal(&mut facts, Service::Google, "gemini-3.8-flash", &quiet, Verdict::Unexpected, NOW));
}

#[test]
fn removing_the_default_without_listings_keeps_one() {
    let (_temp, core) = two_answerers(1, 1, "gemini-3.8-flash");
    assert!(core.keys.get("local").is_none());

    let said = block(core, ai::ai_remove_key(core, "google".into())).expect("removed");
    let settings = ai_settings(core);
    assert_eq!(settings.provider, "local");
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(settings.providers[0].model, "a-model");
    assert_eq!(said, "New chats now use a-model.");
}

#[test]
fn an_unlisted_openai_key_offers_the_priced_chat_models() {
    let (_temp, core) = fresh();
    let (_, served) = stand_in(
        core,
        Service::OpenAi,
        vec![reply(403, r#"{"error":{"message":"Missing scopes: api.model.read","code":null}}"#)],
    );
    let check = add(core, &openai_key('u'));
    served.join().expect("served");
    assert_eq!(check.verdict, Verdict::AcceptedUnlisted);
    assert!(check.saved);

    let ids: Vec<&str> = check.offers.iter().map(|offer| offer.id.as_str()).collect();
    for id in ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6.1-terra", "gpt-6-luna", "gpt-5.4-nano", "gpt-4.1", "gpt-4o-mini"] {
        assert!(ids.contains(&id), "{id} is not offered: {ids:?}");
    }
    for id in ["gpt-5.5-pro", "gpt-5.2-pro", "gpt-5", "o3"] {
        assert!(!ids.contains(&id), "{id} is offered: {ids:?}");
    }
    assert!(check.offers.iter().all(|offer| offer.rate.is_some() && offer.pickable));
}

#[test]
fn a_key_copied_with_a_period_is_checked_without_it() {
    let (_temp, core) = fresh();
    let key = google_key('p');
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    let check = add(core, &format!("My key is {key}."));
    served.join().expect("served");
    assert_eq!(check.verdict, Verdict::Accepted);
    assert!(check.saved);
    assert_eq!(check.tail, "pppp");
    assert_eq!(ai_settings(core).providers[0].api_key, key);

    let (_temp, core) = fresh();
    let short = format!("AIza{}", "s".repeat(30));
    let (_, served) = stand_in(core, Service::Google, vec![reply(400, include_str!("../../../fixtures/catalog/google-bad-key.json"))]);
    let check = add(core, &short);
    served.join().expect("served");
    assert_eq!(check.verdict, Verdict::NotAccepted);
    assert!(
        check.words.ends_with(". This looks shorter than a Google key usually is. If it's refused, copy it again."),
        "{}",
        check.words
    );
}

#[test]
fn spending_names_a_custom_service_by_its_name() {
    let (port, served) = answering(1, BONJOUR.to_string());
    let (_temp, core) = quiet_core(Some(json!({
        "provider": "custom-1",
        "providers": [{
            "id": "custom-1",
            "name": "Home server",
            "wire": "openAi",
            "baseUrl": format!("http://127.0.0.1:{port}/v1"),
            "model": "a-model",
        }]
    })));
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    served.join().expect("served");

    let spending = block(core, ai::ai_spending(core));
    let named: Vec<(&str, &str)> =
        spending.by_service.iter().map(|spend| (spend.provider_id.as_str(), spend.name.as_str())).collect();
    assert_eq!(named, vec![("custom-1", "Home server")]);
}

#[test]
fn a_free_model_answered_under_its_paid_id_is_priced_free() {
    let answer = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
        data: {\"model\":\"google/gemma-4-31b-it\",\"choices\":[]}\n\n\
        data: {\"choices\":[{\"delta\":{\"content\":\"bonjour\"}}]}\n\n\
        data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n\
        data: [DONE]\n\n";
    let key = format!("sk-or-v1-{}", "f".repeat(40));
    let (port, served) = answering_each(vec![answer.to_string()]);
    let (_temp, core) = quiet_core(Some(json!({
        "provider": "openrouter",
        "providers": [{
            "id": "openrouter",
            "name": "OpenRouter",
            "wire": "openAi",
            "baseUrl": format!("http://127.0.0.1:{port}/v1"),
            "apiKey": key.as_str(),
            "model": "google/gemma-4-31b-it:free",
        }]
    })));
    let listing = Listing {
        at: NOW,
        models: vec![
            ListedModel {
                id: "google/gemma-4-31b-it:free".into(),
                name: "Gemma 4 31B (free)".into(),
                chat: true,
                input: Some(0.0),
                output: Some(0.0),
                created: None,
                reasoning: None,
            },
            ListedModel {
                id: "google/gemma-4-31b-it".into(),
                name: "Gemma 4 31B".into(),
                chat: true,
                input: Some(0.1),
                output: Some(0.3),
                created: None,
                reasoning: None,
            },
        ],
        ..Listing::default()
    };
    core.keys.reset("openrouter", &fingerprint(&key), "ffff", Verdict::Accepted, Some(listing), NOW);

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    let asked = served.join().expect("served");
    assert!(asked[0].contains("google/gemma-4-31b-it:free"), "{}", asked[0]);
    let spent = ai::ai_spent(core);
    assert_eq!((spent.free, spent.unpriced), (1, 0), "{spent:?}");
}

#[test]
fn a_new_key_never_waits_past_the_last_offset() {
    let (_temp, core) = fresh();
    core.catalogs.set_retry_offsets(vec![Duration::from_millis(200), Duration::from_millis(400), Duration::from_millis(600)]);
    let (_, served) = stand_in(core, Service::Google, vec![google_not_on_yet(); 4]);

    let started = Instant::now();
    let check = add(core, &google_key('t'));
    let took = started.elapsed();
    assert_eq!(served.join().expect("served").len(), 4);
    assert_eq!(check.verdict, Verdict::NotAccepted);
    assert!(took < Duration::from_millis(900), "the re-checks waited {took:?} (offsets add up to 1.2 s when each counts from the last try)");
}

fn openai_default(key: &str) -> (DataDir, &'static Core) {
    quiet_core(Some(json!({
        "provider": "openai",
        "providers": [{
            "id": "openai",
            "name": "OpenAI",
            "wire": "openAi",
            "baseUrl": "http://127.0.0.1:1/v1",
            "apiKey": key,
            "model": "gpt-6-luna",
        }]
    })))
}

#[test]
fn a_working_key_replaces_a_failing_default() {
    let failing = openai_key('d');
    let (_temp, core) = openai_default(&failing);
    core.keys.reset("openai", &fingerprint(&failing), "dddd", Verdict::NoCredit, None, NOW);
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);

    let check = add(core, &google_key('n'));
    served.join().expect("served");
    assert!(check.saved);
    assert_eq!(check.words, "Google accepted this key. New chats now use Gemini 3.8 Flash.");
    assert_eq!(check.buttons, vec![KeyButton::OpenChat]);
    let settings = ai_settings(core);
    assert_eq!(settings.provider, "google");
    let google = settings.providers.iter().find(|provider| provider.id == "google").expect("google");
    assert_eq!(google.model, "gemini-3.8-flash");
}

#[test]
fn a_working_default_is_kept_and_offered() {
    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    assert!(add(core, &google_key('k')).saved);
    served.join().expect("served");
    assert_eq!(
        block(core, ai::ai_ready(core)).expect("ready").model,
        "Gemini 3.8 Flash",
        "the default is named as the key's listing names it"
    );
    let (_, served) = stand_in(core, Service::OpenAi, vec![json_ok(r#"{"data":[{"id":"gpt-6-luna","created":2},{"id":"gpt-5.4-mini","created":1}]}"#)]);

    let check = add(core, &openai_key('k'));
    served.join().expect("served");
    assert!(check.saved);
    assert!(check.words.starts_with("OpenAI accepted this key."), "{}", check.words);
    assert_eq!(ai_settings(core).provider, "google", "a working default is kept");
    assert_eq!(check.buttons.len(), 2, "{:?}", check.buttons);
    assert_eq!(check.buttons[0], KeyButton::OpenChat);
    let KeyButton::UseForNewChats { provider_id, model, name, .. } = &check.buttons[1] else {
        panic!("not offered for new chats: {:?}", check.buttons);
    };
    assert_eq!((provider_id.as_str(), model.as_str()), ("openai", "gpt-6-luna"));
    assert_eq!(words::key_button(&check.buttons[1]), format!("Use {name} for new chats"));
    let marked = || -> Vec<(String, String)> {
        block(core, ai::ai_choices(core, None))
            .groups
            .iter()
            .flat_map(|group| group.offers.iter().filter(|offer| offer.default).map(|offer| (group.provider_id.clone(), offer.id.clone())))
            .collect()
    };
    assert_eq!(marked().len(), 1, "only the model new chats use is marked: {:?}", marked());
    assert_eq!(marked()[0].0, "google");

    block(core, ai::ai_set_default(core, provider_id.clone(), model.clone())).expect("set");
    assert_eq!(ai_settings(core).provider, "openai");
    assert_eq!(marked(), vec![("openai".to_string(), "gpt-6-luna".to_string())]);
}

#[test]
fn an_env_paste_adds_each_key() {
    let (_temp, core) = fresh();
    let (_, google) = stand_in(
        core,
        Service::Google,
        vec![json_ok(&google_models()), json_ok(&google_models()), json_ok(&google_models())],
    );
    let (_, openai) = stand_in(core, Service::OpenAi, vec![json_ok(r#"{"data":[{"id":"gpt-6-luna","created":2}]}"#)]);
    let paste = format!(
        "GEMINI_API_KEY={}\nOPENAI_API_KEY=\"{}\"\nGOOGLE_API_KEY={}\n",
        google_key('e'),
        openai_key('e'),
        google_key('f')
    );

    let checks = block(core, ai::ai_add_keys(core, paste));
    let asked = google.join().expect("served");
    openai.join().expect("served");
    assert_eq!(asked.len(), 3, "both keys listed and the first re-checked");
    assert!(asked[2].contains(&format!("Bearer {}", google_key('e'))), "{}", asked[2]);
    let said: Vec<(Option<Service>, Verdict, bool)> = checks.iter().map(|check| (check.service, check.verdict, check.saved)).collect();
    assert_eq!(
        said,
        vec![
            (Some(Service::Google), Verdict::Accepted, true),
            (Some(Service::OpenAi), Verdict::Accepted, true),
            (Some(Service::Google), Verdict::Accepted, true),
        ]
    );
    assert_eq!(checks[0].words, "Key ending eeee: Google accepted this key. New chats use Gemini 3.8 Flash.");
    assert!(checks[1].words.starts_with("OpenAI accepted this key."), "{}", checks[1].words);
    assert_eq!(
        checks[2].words,
        "Key ending ffff: Google accepted this key. It sits beside your key ending eeee, and each chat keeps the key it started with."
    );
    let beside = checks[2].provider_id.clone().expect("saved");
    assert!(matches!(checks[2].buttons.first(), Some(KeyButton::NameKey { provider_id }) if *provider_id == beside), "{:?}", checks[2].buttons);
    assert!(checks[2].buttons.contains(&KeyButton::ReplaceInstead {
        provider_id: beside.clone(),
        old_id: "google".into(),
        old: "key ending eeee".into(),
    }));
    assert!(!format!("{checks:?}").contains(&google_key('f')));

    let settings = ai_settings(core);
    assert_eq!(settings.providers.len(), 3);
    let google = settings.providers.iter().find(|provider| provider.id == "google").expect("google");
    assert_eq!(google.api_key, google_key('e'));
    let second = settings.providers.iter().find(|provider| provider.id == beside).expect("the second Google key");
    assert_eq!(second.api_key, google_key('f'));
}

#[test]
fn a_plan_answer_settles_the_maybe_words() {
    let (_temp, core) = two_answerers(1, 1, "gemini-3.8-flash");
    let maybe = Finished { cost: Some(0.002), billed: Billed::Maybe, ..Finished::default() };
    let today = flashrail_core::ai::ledger::day_key(flashrail_core::dates::today());
    core.ledger.record("google", "gemini-3.8-flash", &maybe, NOW, &today);
    let words_of = |core: &'static Core| {
        let spending = block(core, ai::ai_spending(core));
        (spending.this_month.short, spending.this_month.long, spending.by_service[0].this_month.long.clone(), spending.rail_foot)
    };

    let (short, _, _, _) = words_of(core);
    assert_eq!(short, "Free plan or under 1¢");

    block(core, ai::ai_set_plan(core, "google".into(), PlanChoice::Free));
    let (short, long, row, foot) = words_of(core);
    assert_eq!((short.as_str(), long.as_str()), ("Free", "Free so far on Google's free plan"));
    assert_eq!(row, "Free so far on Google's free plan");
    assert_eq!(foot, "This month: free");

    block(core, ai::ai_set_plan(core, "google".into(), PlanChoice::Billed));
    let (short, long, row, _) = words_of(core);
    assert_eq!((short.as_str(), long.as_str(), row.as_str()), ("Under 1¢", "Under 1¢ so far", "Under 1¢ so far"));
}

#[test]
fn a_daily_limit_is_learned_from_the_message_alone() {
    let model = "gemini-3.8-flash";
    let learned = |body: String| {
        let refusal = refusal_of(429, &body, "");
        let mut facts = KeyFacts::default();
        learn_refusal(&mut facts, Service::Google, model, &refusal, verdict_of(Service::Google, "", &refusal), NOW);
        facts
    };
    let refused = |message: &str, details: serde_json::Value| {
        json!({ "error": { "code": 429, "message": message, "status": "RESOURCE_EXHAUSTED", "details": details } }).to_string()
    };

    let facts = learned(refused(
        "Quota exceeded for metric: generativelanguage.googleapis.com/generate_content_free_tier_requests, limit: 250, model: gemini-3.8-flash. Please retry in 5h2m3.1s.",
        json!([]),
    ));
    assert!(facts.limited_until.get(model).is_some_and(|until| *until > NOW), "{:?}", facts.limited_until);
    assert_eq!(facts.limited_at.get(model), Some(&NOW));
    assert_eq!(facts.daily.get(model), Some(&250));
    assert!(facts.refused.is_empty(), "{:?}", facts.refused);

    let facts = learned(refused(
        "Quota exceeded for metric: generate_content_FREE_TIER_requests",
        json!([{ "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "7200s" }]),
    ));
    assert!(facts.limited_until.contains_key(model), "a retry of two hours is a daily limit");
    assert!(facts.daily.is_empty());

    let facts = learned(refused(
        "Quota exceeded for quota metric 'GenerateRequestsPerDayPerProjectPerModel-FreeTier' of generate_content_free_tier_requests",
        json!([]),
    ));
    assert!(facts.limited_until.contains_key(model), "a per-day quota named in the message is a daily limit");

    let facts = learned(refused(
        "Quota exceeded for metric: generate_content_free_tier_requests, limit: 15. Please retry in 41.5s.",
        json!([{ "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "41s" }]),
    ));
    assert!(facts.limited_until.is_empty(), "a per-minute limit is not a daily one: {:?}", facts.limited_until);
    assert!(facts.daily.is_empty());
}

const WORK: &str = "google-1797400000";

/// A data folder holding two Google keys answering at `port`: "google" (key a, the default) and
/// `WORK` (key w) named `work_name`.
fn two_google_keys(port: u16, work_name: &str) -> (DataDir, &'static Core) {
    let address = format!("http://127.0.0.1:{port}/v1");
    quiet_core(Some(json!({
        "provider": "google",
        "providers": [
            { "id": "google", "name": "Google Gemini", "wire": "openAi", "baseUrl": address, "apiKey": google_key('a'), "model": "gemini-3.8-flash" },
            { "id": WORK, "name": work_name, "wire": "openAi", "baseUrl": address, "apiKey": google_key('w'), "model": "gemini-3.8-flash" },
        ]
    })))
}

/// Gives `id` the facts of an accepted key that lists Gemini 3.8 Flash and 3.6 Flash.
fn listed_google(core: &'static Core, id: &str, key: &str) {
    let listed = |id: &str, name: &str| ListedModel { id: id.into(), name: name.into(), chat: true, ..ListedModel::default() };
    let listing = Listing {
        at: seconds_now(),
        models: vec![listed("gemini-3.8-flash", "Gemini 3.8 Flash"), listed("gemini-3.6-flash", "Gemini 3.6 Flash")],
        ..Listing::default()
    };
    core.keys.reset(id, &fingerprint(key), &key[key.len() - 4..], Verdict::Accepted, Some(listing), NOW);
}

fn seconds_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn spent_once() -> Finished {
    Finished { cost: Some(0.002), billed: Billed::Maybe, ..Finished::default() }
}

fn record(core: &'static Core, id: &str) {
    let today = flashrail_core::ai::ledger::day_key(flashrail_core::dates::today());
    core.ledger.record(id, "gemini-3.8-flash", &spent_once(), NOW, &today);
}

#[test]
fn a_removed_keys_id_is_not_handed_on() {
    let (port, served) = answering(1, BONJOUR.to_string());
    let (_temp, core) = two_answerers(port, 1, "gemini-3.8-flash");
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    served.join().expect("served");
    block(core, ai::ai_remove_key(core, "google".into())).expect("removed");

    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    let check = add(core, &google_key('n'));
    served.join().expect("served");
    let id = check.provider_id.expect("saved");
    assert_ne!(id, "google", "a new key inherited a removed key's chats");
    let who = block(core, ai::ai_conversations(core))[0].who.clone().expect("who");
    assert_eq!(who.standing.health, Health::KeyRemoved);

    let (_temp, core) = fresh();
    record(core, "google");
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    let check = add(core, &google_key('m'));
    served.join().expect("served");
    assert!(check.saved);
    assert_ne!(check.provider_id.as_deref(), Some("google"), "a new key inherited a removed key's spending");
}

#[test]
fn each_chat_keeps_the_key_it_started_with() {
    let (port, served) = answering(3, BONJOUR.to_string());
    let (_temp, core) = two_google_keys(port, "Work");
    listed_google(core, "google", &google_key('a'));
    listed_google(core, WORK, &google_key('w'));

    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "one".into(), None)), Ok("bonjour".to_string()));
    let first = open_id(core);
    block(core, ai::ai_set_default(core, WORK.into(), "gemini-3.8-flash".into())).expect("set");
    ai::ai_new(core);
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "two".into(), None)), Ok("bonjour".to_string()));
    let second = open_id(core);
    block(core, ai::ai_resume(core, first.clone())).expect("resumed");
    assert_eq!(block(core, ai::ai_follow_up(core, ai::ai_turn_token(), first.clone(), "three".into(), None)), Ok("bonjour".to_string()));

    let asked = served.join().expect("served");
    assert!(asked[0].contains(&format!("Bearer {}", google_key('a'))), "{}", asked[0]);
    assert!(asked[1].contains(&format!("Bearer {}", google_key('w'))), "{}", asked[1]);
    assert!(asked[2].contains(&format!("Bearer {}", google_key('a'))), "a chat's follow-up went out on another key: {}", asked[2]);

    let summaries = block(core, ai::ai_conversations(core));
    let key_of = |id: &str| summaries.iter().find(|summary| summary.id == id).and_then(|summary| summary.who.clone()).map(|who| who.key);
    assert_eq!(key_of(&first).as_deref(), Some("key ending aaaa"));
    assert_eq!(key_of(&second).as_deref(), Some("Work"));
}

#[test]
fn keys_are_named_and_told_apart() {
    let (_temp, core) = two_google_keys(1, "Google Gemini");
    let name_of = |id: &str| ai_settings(core).providers.into_iter().find(|provider| provider.id == id).map(|provider| provider.name);

    assert_eq!(block(core, ai::ai_rename_key(core, WORK.into(), "  Work  ".into())), Ok("This key is called Work now.".to_string()));
    assert_eq!(name_of(WORK).as_deref(), Some("Work"));

    let looks_like_a_key = block(core, ai::ai_rename_key(core, "google".into(), openai_key('k')));
    assert_eq!(looks_like_a_key, Err("That looks like an API key. Give the key a name like Work instead.".to_string()));
    assert_eq!(name_of("google").as_deref(), Some("Google Gemini"), "a key was saved as a name");
    assert_eq!(
        block(core, ai::ai_rename_key(core, "google".into(), "x".repeat(41))),
        Err("Keep the name to 40 characters or fewer.".to_string())
    );
    let long = "é".repeat(40);
    assert_eq!(block(core, ai::ai_rename_key(core, "google".into(), long.clone())), Ok(format!("This key is called {long} now.")));
    assert_eq!(
        block(core, ai::ai_rename_key(core, "google".into(), "work".into())),
        Err("You already have a key called work.".to_string())
    );

    let cards = block(core, ai::ai_keys(core));
    let card = |id: &str| cards.iter().find(|card| card.provider_id == id).expect("a card").clone();
    let work = card(WORK);
    assert_eq!(
        (work.name.as_str(), work.label.as_str(), work.place.as_str(), work.nameable),
        ("Work", "Work", "Google Gemini · key ending wwww", true)
    );
    assert_eq!(card("google").label, long);

    assert_eq!(block(core, ai::ai_rename_key(core, WORK.into(), String::new())), Ok("This key goes by key ending wwww again.".to_string()));
    let cards = block(core, ai::ai_keys(core));
    let work = cards.iter().find(|card| card.provider_id == WORK).expect("a card");
    assert_eq!(
        (work.name.as_str(), work.label.as_str(), work.place.as_str(), work.nameable),
        ("Google Gemini", "", "key ending wwww", true)
    );
}

#[test]
fn replace_instead_takes_the_old_keys_place() {
    let (temp, core) = fresh();
    let models = || json_ok(&google_models());
    let failing = reply(500, r#"{"error":{"code":500,"message":"busy"}}"#);
    let (_, served) = stand_in(core, Service::Google, vec![models(), models(), models(), failing]);
    assert!(add(core, &google_key('a')).saved);
    block(core, ai::ai_set_default(core, "google".into(), "gemini-3.6-flash".into())).expect("set");
    let new_id = add(core, &google_key('b')).provider_id.expect("saved");
    block(core, ai::ai_set_default(core, new_id.clone(), "gemini-3.8-flash".into())).expect("set");
    assert!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)).is_err());
    served.join().expect("served");
    let chat = open_id(core);
    assert_eq!(core.chat.answerer_of(&chat).map(|answerer| answerer.provider), Some(new_id.clone()));

    let said = block(core, ai::ai_replace_key(core, new_id.clone(), "google".into()));
    assert_eq!(said, Ok("This key takes the place of your key ending aaaa, and its chats carry on with it.".to_string()));
    let settings = ai_settings(core);
    assert_eq!(settings.providers.len(), 1);
    let old = &settings.providers[0];
    assert_eq!(
        (old.id.as_str(), old.api_key.as_str(), old.model.as_str()),
        ("google", google_key('b').as_str(), "gemini-3.8-flash"),
        "the new key's model came with it, since it answered new chats"
    );
    assert_eq!(settings.provider, "google", "new chats moved with the key");
    assert_eq!(
        core.chat.answerer_of(&chat).map(|answerer| answerer.provider).as_deref(),
        Some("google"),
        "an unanswered chat follows its key"
    );
    let facts = core.keys.get("google").expect("facts");
    assert_eq!(facts.fingerprint, fingerprint(&google_key('b')), "the old id kept the facts of a key it no longer holds");
    assert!(core.keys.get(&new_id).is_none());
    let learned = std::fs::read_to_string(temp.path().join("ai-keys.json")).expect("facts saved");
    assert!(!learned.contains(&new_id), "{learned}");

    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![models(), models(), models(), models(), models()]);
    assert!(add(core, &google_key('a')).saved);
    block(core, ai::ai_set_default(core, "google".into(), "gemini-3.6-flash".into())).expect("set");
    let kept = add(core, &google_key('b')).provider_id.expect("saved");
    block(core, ai::ai_replace_key(core, kept, "google".into())).expect("replaced");
    assert_eq!(ai_settings(core).providers[0].model, "gemini-3.6-flash", "the old key's model stays while the new key offers it");

    block(core, ai::ai_set_model_id(core, "google".into(), "gemini-0-gone".into())).expect("set");
    let gone = add(core, &google_key('c')).provider_id.expect("saved");
    block(core, ai::ai_replace_key(core, gone, "google".into())).expect("replaced");
    served.join().expect("served");
    assert_eq!(ai_settings(core).providers[0].model, "gemini-3.8-flash", "a model the new key can't ask is not kept");
}

#[test]
fn replace_instead_is_refused_once_the_key_has_answered() {
    let (port, served) = answering(1, BONJOUR.to_string());
    let (_temp, core) = two_google_keys(port, "Work");
    listed_google(core, "google", &google_key('a'));
    listed_google(core, WORK, &google_key('w'));
    block(core, ai::ai_set_default(core, WORK.into(), "gemini-3.8-flash".into())).expect("set");
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    served.join().expect("served");
    let chat = open_id(core);
    let answered = Err(words::cant_replace_answered());

    core.ledger.forget(WORK);
    assert_eq!(block(core, ai::ai_replace_key(core, WORK.into(), "google".into())), answered, "a key with answered chats");

    block(core, ai::ai_forget(core, chat));
    record(core, WORK);
    assert_eq!(block(core, ai::ai_replace_key(core, WORK.into(), "google".into())), answered, "a key with spending of its own");

    core.ledger.forget(WORK);
    assert!(block(core, ai::ai_replace_key(core, WORK.into(), "google".into())).is_ok());

    let (_temp, core) = quiet_core(Some(json!({
        "provider": "google",
        "providers": [
            { "id": "google", "name": "Google Gemini", "wire": "openAi", "baseUrl": "http://127.0.0.1:1/v1", "apiKey": google_key('a'), "model": "gemini-3.8-flash" },
            { "id": "openai", "name": "OpenAI", "wire": "openAi", "baseUrl": "http://127.0.0.1:1/v1", "apiKey": openai_key('o'), "model": "gpt-6-luna" },
        ]
    })));
    assert_eq!(
        block(core, ai::ai_replace_key(core, "openai".into(), "google".into())),
        Err("Only a key of the same service can take its place.".to_string())
    );
    assert_eq!(ai_settings(core).providers.len(), 2);
}

#[test]
fn spending_splits_by_key_on_each_keys_plan() {
    let (_temp, core) = two_google_keys(1, "Work");
    block(core, ai::ai_set_plan(core, "google".into(), PlanChoice::Free));
    block(core, ai::ai_set_plan(core, WORK.into(), PlanChoice::Billed));
    for id in ["google", WORK, "google-1797300000", "google-1797200000"] {
        record(core, id);
    }

    let spending = block(core, ai::ai_spending(core));
    let row = |name: &str| spending.by_service.iter().find(|row| row.name == name).unwrap_or_else(|| panic!("no {name} row: {:?}", spending.by_service));
    let personal = row("Google Gemini (key ending aaaa)");
    assert_eq!((personal.provider_id.as_str(), personal.this_month.long.as_str()), ("google", "Free so far on Google's free plan"));
    let work = row("Work (Google Gemini)");
    assert_eq!((work.provider_id.as_str(), work.this_month.long.as_str()), (WORK, "Under 1¢ so far"), "a billed key is priced on its own plan");
    let removed = row("Google Gemini (removed keys)");
    assert_eq!(removed.answers_this_month, 2);
    let mut ids = vec![removed.provider_id.clone()];
    ids.extend(removed.also.iter().cloned());
    ids.sort();
    assert_eq!(ids, vec!["google-1797200000".to_string(), "google-1797300000".to_string()]);
    assert_eq!(spending.by_service.len(), 3);
}

#[test]
fn the_picker_names_each_key() {
    let (port, served) = answering(1, BONJOUR.to_string());
    let (_temp, core) = two_google_keys(port, "Work");
    listed_google(core, "google", &google_key('a'));
    listed_google(core, WORK, &google_key('w'));
    block(core, ai::ai_set_default(core, WORK.into(), "gemini-3.8-flash".into())).expect("set");
    assert_eq!(block(core, ai::ai_ask(core, ai::ai_turn_token(), "hello".into(), None)), Ok("bonjour".to_string()));
    served.join().expect("served");

    let choices = block(core, ai::ai_choices(core, None));
    let groups: Vec<(&str, &str, &str, &str)> = choices
        .groups
        .iter()
        .map(|group| (group.provider_id.as_str(), group.name.as_str(), group.label.as_str(), group.key.as_str()))
        .collect();
    assert_eq!(groups, vec![("google", "Google Gemini", "", "key ending aaaa"), (WORK, "Work", "Work", "Work")]);
    assert_eq!(choices.recent.len(), 1);
    assert_eq!((choices.recent[0].provider_id.as_str(), choices.recent[0].key.as_str()), (WORK, "Work"));
}

#[test]
fn two_keys_keep_the_provider_shape() {
    let (temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models()), json_ok(&google_models()), json_ok(&google_models())]);
    assert!(add(core, &google_key('a')).saved);
    assert!(add(core, &google_key('b')).saved);
    served.join().expect("served");

    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(temp.path().join("preferences.json")).expect("saved")).expect("json");
    let providers = saved["ai"]["providers"].as_array().expect("providers");
    assert_eq!(providers.len(), 2);
    for provider in providers {
        let mut fields: Vec<&str> = provider.as_object().expect("an object").keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(fields, vec!["apiKey", "baseUrl", "id", "model", "name", "wire"], "{provider}");
        assert!(provider["apiKey"].as_str().is_some_and(|key| key.starts_with("dpapi:v1:")), "a key is not sealed: {provider}");
    }
}

#[test]
fn save_anyway_puts_a_second_key_beside() {
    let (_temp, core) = fresh();
    let (_, served) = stand_in(core, Service::Google, vec![json_ok(&google_models())]);
    assert!(add(core, &google_key('a')).saved);
    served.join().expect("served");

    let saved = block(core, ai::ai_add_key_unchecked(core, google_key('u'), Some(Service::Google)));
    assert_eq!((saved.verdict, saved.saved), (Verdict::NotCheckedYet, true));
    assert_ne!(saved.provider_id.as_deref(), Some("google"));
    let settings = ai_settings(core);
    assert_eq!(settings.providers.len(), 2);
    assert_eq!(settings.providers[0].api_key, google_key('a'), "the first key was overwritten");
    assert_eq!(settings.provider, "google");
}

#[test]
fn set_default_says_which_key() {
    let (_temp, core) = two_google_keys(1, "Work");
    listed_google(core, "google", &google_key('a'));
    listed_google(core, WORK, &google_key('w'));
    assert_eq!(
        block(core, ai::ai_set_default(core, WORK.into(), "gemini-3.6-flash".into())),
        Ok("New chats now use Gemini 3.6 Flash on Work.".to_string())
    );
    assert_eq!(
        block(core, ai::ai_set_default(core, "google".into(), "gemini-3.8-flash".into())),
        Ok("New chats now use Gemini 3.8 Flash on your key ending aaaa.".to_string())
    );
}

#[test]
fn a_sibling_removed_during_the_check_is_left_alone() {
    let (port, served, arrived, release) = answering_held(vec![json_ok(&google_models()), json_ok(&google_models())], 1);
    let old = "google-1797300000";
    let (_temp, core) = quiet_core(Some(json!({
        "provider": old,
        "providers": [{ "id": old, "name": "Google Gemini", "wire": "openAi", "baseUrl": format!("http://127.0.0.1:{port}/v1"), "apiKey": google_key('a'), "model": "gemini-3.8-flash" }]
    })));
    core.catalogs.set_base_url(Service::Google, &format!("http://127.0.0.1:{port}/v1"));

    let adding = core.run(ai::ai_add_key(core, google_key('b'), None));
    arrived.recv_timeout(Duration::from_secs(20)).expect("the first key is checked again");
    block(core, ai::ai_remove_key(core, old.into())).expect("removed");
    release.send(()).expect("released");
    let check = ran(core, adding);
    served.join().expect("served");
    assert!(check.saved);
    assert!(core.keys.get(old).is_none(), "the re-check wrote facts for a key removed meanwhile");
    assert_eq!(ai_settings(core).providers.len(), 1);
}

#[test]
fn a_custom_name_that_is_a_key_is_refused() {
    let (temp, core) = fresh();
    let key = openai_key('n');
    let check = block(core, ai::ai_add_custom(core, key.clone(), "http://127.0.0.1:1/v1".into(), None));
    assert_eq!(check.verdict, Verdict::NotAKey);
    assert_eq!(check.words, "That looks like an API key. Give the key a name like Work instead.");
    assert!(ai_settings(core).providers.is_empty());
    let preferences = std::fs::read_to_string(temp.path().join("preferences.json")).unwrap_or_default();
    assert!(!preferences.contains(&key), "a key typed as a name was saved");

    let now = seconds_now();
    let named: Vec<String> = (now..now + 5).map(|n| format!("custom-{n}")).collect();
    for id in &named {
        record(core, id);
    }
    let (port, served) = answering_each(vec![json_ok(r#"{"data":[{"id":"a-model"}]}"#)]);
    let check = block(core, ai::ai_add_custom(core, "Home server".into(), format!("http://127.0.0.1:{port}/v1"), None));
    served.join().expect("served");
    let id = check.provider_id.expect("saved");
    assert!(!named.contains(&id), "{id} was handed a spending account's id");
}
