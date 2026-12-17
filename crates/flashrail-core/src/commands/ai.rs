//! What the window can ask of the AI side.

use crate::ai::catalog::effort::{self, Effort};
use crate::ai::catalog::health::{self, HealthInputs};
use crate::ai::catalog::{
    keys, naming, plans, recognize, words, Choices, KeyCard, KeyCheck, KeyFacts, PlanChoice, Service, ServiceSpend, Spending,
    Standing, Surface,
};
use crate::ai::approval::StopReason;
use crate::ai::chat::{AiTurn, Answerer, Answering, Redo, Spent, Summary, Turn, TurnBegun, TurnGuard};
use crate::ai::openai::Attached;
use crate::ai::provider::{self, chosen, what_is_missing, Provider};
use crate::core::Core;

/// What Windows Hello can do on this machine.
///
/// For the settings row that offers the gate. A switch shown as on while the
/// thing it switches on cannot run is worse than no switch: somebody reads it
/// and believes a model cannot touch their machine without their fingerprint,
/// which on a machine with nothing enrolled is not true. The row says which it
/// is, and the approval card says it again at the moment it matters.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloHere {
    /// Whether a person can actually be asked for.
    pub ready: bool,
    /// Why not, when not. Absent when they can.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// Asks Windows, on a thread that is allowed to wait for it.
///
/// Only ever called by the settings panel opening, so the WinRT round trip is
/// bought once by somebody looking at the row rather than on any hot path.
pub async fn ai_hello() -> Result<HelloHere, String> {
    let had = tokio::task::spawn_blocking(crate::hello::available)
        .await
        .map_err(|err| format!("could not ask Windows about Windows Hello: {err}"))?;

    Ok(HelloHere {
        ready: had.ready(),
        why: had.why().map(str::to_string),
    })
}

/// Who is set up to answer, and who is chosen.
///
/// Read by the chip at the end of the search field, which is the only place
/// anybody ever discovers that Tab does anything. So it carries enough to draw
/// that chip without a second call: the name, the model, and which of the
/// three kinds of provider it is.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ready {
    /// Whether anything is set up at all.
    pub ready: bool,
    /// Which provider, so the window can draw its mark.
    pub id: String,
    /// What the chosen one is called, for a line saying who answered.
    pub name: String,
    /// The model as it is read, which is not the id it is asked for.
    ///
    /// Short on purpose: the mark beside it already says which service, so
    /// repeating that here would spend the width twice.
    pub model: String,
    /// `local`, `cli` or `key`. What the mark on the chip is drawn from.
    ///
    /// Three kinds rather than seven names, because the useful distinction is
    /// where the answer comes from and who pays for it: this machine, a
    /// subscription through a tool already signed in, or a key.
    pub kind: String,
    /// What the chosen model costs, in dollars per million tokens, when the
    /// answer is paid for by the token and the rate is known. Absent for a
    /// model on this machine, for Claude Code (a subscription, which names
    /// its own cost per turn) and for a model nobody has priced.
    ///
    /// Carried here so the pill counting a conversation can say what the
    /// answer arriving will come to before the service has said.
    pub price: Option<crate::ai::pricing::Rate>,
    /// Why not, when not. Empty when it is ready.
    pub why_not: String,
    /// How the default for new chats stands; `NoKey` when nothing is set up.
    pub standing: Option<Standing>,
    /// The word for the level new chats send, "" when the model has no known levels.
    pub effort: String,
    /// Which key answers new chats when another key of its service is configured: "Work",
    /// "key ending x7Qa"; "" otherwise.
    pub key: String,
}

/// The rate a provider is billed at, when it is billed by the token.
fn price_of(provider: &Provider) -> Option<crate::ai::pricing::Rate> {
    if kind_of(provider) != "key" {
        return None;
    }

    crate::ai::pricing::rate_for(&provider.model)
}

/// Which of the three kinds of provider this is.
fn kind_of(provider: &Provider) -> String {
    if provider.wire == provider::Wire::ClaudeCode {
        return "cli".to_string();
    }

    if crate::ai::catalog::Service::of(provider) == crate::ai::catalog::Service::Local {
        return "local".to_string();
    }

    "key".to_string()
}

/// Whether asking would work, and who would answer.
///
/// Asked before offering the question rather than after: a launcher that
/// invites you to press Tab and then says "no provider" has wasted the
/// keystroke and the sentence you typed.
pub async fn ai_ready(core: &'static Core) -> Result<Ready, String> {
    let settings = core.prefs.inner.lock().await.ai.clone();

    let Some(chosen) = chosen(&settings) else {
        let nobody = settings.providers.is_empty();
        let standing = nobody.then(|| standing_in(&settings, &Default::default(), None));
        return Ok(Ready {
            ready: false,
            why_not: match &standing {
                Some(_) => words::no_key_in_settings(),
                None => "No provider is chosen.".to_string(),
            },
            standing,
            ..Ready::default()
        });
    };

    let facts = core.keys.all();
    let standing = standing_in(&settings, &facts, None);
    let model = model_shown(&settings, &facts, &chosen);
    let levels = effort::levels_here(&chosen, &chosen.model, facts.get(&chosen.id));
    let effort = effort::shown(levels.as_ref(), chosen.effort).map(words::effort_word).unwrap_or_default();
    let key = naming::key_name(&chosen, &settings.providers).key;

    // A provider missing the one thing it needs is not ready, and saying which
    // thing beats a request that fails with somebody else's error message.
    if let Some(missing) = what_is_missing(&chosen) {
        return Ok(Ready {
            ready: false,
            id: chosen.id.clone(),
            name: chosen.name.clone(),
            model: model.clone(),
            kind: kind_of(&chosen),
            price: None,
            why_not: missing,
            standing: Some(standing),
            effort,
            key,
        });
    }

    if standing.blocks_send {
        return Ok(Ready {
            ready: false,
            id: chosen.id.clone(),
            name: chosen.name.clone(),
            model: model.clone(),
            kind: kind_of(&chosen),
            price: None,
            why_not: standing.sentence.clone(),
            standing: Some(standing),
            effort,
            key,
        });
    }

    Ok(Ready {
        ready: true,
        id: chosen.id.clone(),
        name: chosen.name.clone(),
        model,
        kind: kind_of(&chosen),
        price: price_of(&chosen),
        why_not: String::new(),
        standing: Some(standing),
        effort,
        key,
    })
}

fn standing_in(
    settings: &crate::preferences::Ai,
    facts: &std::collections::BTreeMap<String, crate::ai::catalog::KeyFacts>,
    answerer: Option<&Answerer>,
) -> Standing {
    let default = chosen(settings);
    health::standing(&HealthInputs {
        answerer,
        default: default.as_ref(),
        providers: &settings.providers,
        facts,
        today: crate::dates::today(),
        now: crate::state::now_seconds(),
        scoped_to_default: answerer.is_none(),
        offers: None,
    })
}

fn model_shown(
    settings: &crate::preferences::Ai,
    facts: &std::collections::BTreeMap<String, crate::ai::catalog::KeyFacts>,
    chosen: &Provider,
) -> String {
    let short = provider::short_model(chosen.wire, &chosen.model);
    if short.is_empty() {
        return short;
    }
    health::model_name_of(&HealthInputs {
        answerer: None,
        default: Some(chosen),
        providers: &settings.providers,
        facts,
        today: crate::dates::today(),
        now: crate::state::now_seconds(),
        scoped_to_default: true,
        offers: None,
    })
    .unwrap_or(short)
}

/// The conversation so far, for a window that has just opened.
pub fn ai_transcript(core: &'static Core) -> Vec<Turn> {
    core.chat.transcript()
}

/// What the open conversation has cost so far.
///
/// Asked alongside the transcript when a window opens or a conversation is
/// resumed. Every turn after that arrives with the new total on its done
/// event, so this is read once per opening rather than polled.
pub fn ai_spent(core: &'static Core) -> crate::ai::chat::Spent {
    core.chat.spent()
}

/// What every provider has cost over its lifetime, for the settings panel.
///
/// Read once when the panel opens. Nothing here changes while somebody is
/// looking at Settings unless they are also asking a question, and a total
/// that is a turn behind for the length of a visit is not worth a stream.
pub fn ai_usage(core: &'static Core) -> Vec<crate::ai::ledger::Usage> {
    core.ledger.report(crate::dates::today())
}

/// Forgets one provider's totals, and answers with what is left.
pub fn ai_usage_reset(core: &'static Core, provider: String) -> Vec<crate::ai::ledger::Usage> {
    core.ledger.forget(&provider);
    core.ledger.save(core);
    core.catalogs.publish(core);
    core.ledger.report(crate::dates::today())
}

/// Forgets the conversation.
pub fn ai_clear(core: &'static Core) {
    core.chat.clear();
    core.chat.save(core);
}

/// Asks the first question of a new conversation.
///
/// What Tab does, and the reason it is a separate command from the follow-up
/// below rather than a flag on one: appending to whatever came before, forever,
/// is exactly the behaviour this replaces, and a boolean argument is a thing
/// somebody can get wrong at a call site. Two names cannot be.
///
/// Returns the whole answer as well, so a caller that only wants the text does
/// not have to reassemble it from the events.
pub async fn ai_ask(
    core: &'static Core,
    token: u64,
    question: String,
    attachments: Option<Vec<Attached>>,
) -> Result<String, String> {
    let attachments = attachments.unwrap_or_default();

    // Before the request, not after: the conversation is named by its first
    // question whether or not the answer ever arrives. A question that is only
    // a picture is named by the picture, because "" is not a name.
    let naming = if question.trim().is_empty() {
        attachments
            .first()
            .map(|one| one.name.clone())
            .unwrap_or_default()
    } else {
        question.clone()
    };

    turn(core, token, Target::New(naming), Kind::Ask(question, attachments)).await
}

/// Asks the next question of `conversation`, opening it first when another is open.
pub async fn ai_follow_up(
    core: &'static Core,
    token: u64,
    conversation: String,
    question: String,
    attachments: Option<Vec<Attached>>,
) -> Result<String, String> {
    turn(core, token, Target::Named(conversation), Kind::Ask(question, attachments.unwrap_or_default())).await
}

/// Answers the last question of `conversation` again; the new answer replaces the old one only
/// once it has arrived whole.
pub async fn ai_again(core: &'static Core, token: u64, conversation: String) -> Result<String, String> {
    turn(core, token, Target::Named(conversation), Kind::Again).await
}

/// Replaces the `from_last`-th question of `conversation` counted back from the last (0 is the
/// last) with `text` and answers it, when that question still reads `expected`; what followed it is
/// replaced only once the new answer has arrived whole.
pub async fn ai_edit(
    core: &'static Core,
    token: u64,
    conversation: String,
    from_last: usize,
    expected: String,
    text: String,
) -> Result<String, String> {
    turn(core, token, Target::Named(conversation), Kind::Edit { from_last, expected, text }).await
}

/// A token for the next turn a window starts, so it can tell that turn's events and stop it.
pub fn ai_turn_token() -> u64 {
    crate::ai::chat::turn_token()
}

/// Stops the turn started with `token`: the one running, or one still waiting, which then answers
/// "Stopped." without running.
pub fn ai_stop_turn(core: &'static Core, token: u64) {
    if core.chat.stop_turn(token, || core.halt.stop_for(StopReason::Person)) {
        refuse_what_the_turn_asked(core);
    }
}

/// The open conversation's id, what was said in it and what it has cost, read together.
pub fn ai_opened(core: &'static Core) -> (Option<String>, Vec<Turn>, Spent) {
    core.chat.opened()
}

/// Everything said in one conversation, open or filed, with what it has cost; it is not opened.
pub fn ai_transcript_of(core: &'static Core, id: String) -> Option<(Vec<Turn>, Spent)> {
    core.chat.transcript_of(&id)
}

/// The longest a chat's name may be, in characters.
const NAME_MOST: usize = 80;

/// Names a conversation: trimmed, each run of spaces folded to one, cut at 80 characters; an
/// empty name is refused.
pub async fn ai_rename(core: &'static Core, id: String, title: String) -> Result<Vec<Summary>, String> {
    let folded: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_MOST).collect();
    let name = folded.trim_end();
    if name.is_empty() {
        return Err(words::name_needed());
    }
    if !core.chat.rename(&id, name) {
        return Err(words::chat_deleted());
    }
    core.chat.save(core);
    Ok(summaries_with_who(core).await)
}

/// Pins or unpins a conversation, and answers with the list.
pub async fn ai_pin(core: &'static Core, id: String, pinned: bool) -> Vec<Summary> {
    if core.chat.pin(&id, pinned) {
        core.chat.save(core);
    }
    summaries_with_who(core).await
}

/// A conversation as Markdown, for the clipboard.
pub fn ai_export(core: &'static Core, id: String) -> Option<String> {
    core.chat.export(&id)
}

/// Where a turn lands: a new conversation named by its first question, or one already here.
enum Target {
    New(String),
    Named(String),
}

/// What a turn does.
enum Kind {
    Ask(String, Vec<Attached>),
    Again,
    Edit { from_last: usize, expected: String, text: String },
}

/// One turn, in R-B41's order: screen it and check it can be sent; stop a turn running; wait for
/// the gate; open its conversation and publish `AiTurn`; check what it replaces is still there and
/// resolve who answers from the settings as they are now; run it; and end it with `AiDone` or
/// `AiFailed` before the gate is let go.
async fn turn(core: &'static Core, token: u64, target: Target, kind: Kind) -> Result<String, String> {
    match &kind {
        Kind::Ask(question, attachments) => {
            if let Some(screened) = recognize::screen(question) {
                return Err(screened.words);
            }
            if question.trim().is_empty() && attachments.is_empty() {
                return Err("there is nothing to ask".to_string());
            }
        }
        Kind::Edit { text, .. } => {
            if let Some(screened) = recognize::screen(text) {
                return Err(screened.words);
            }
        }
        Kind::Again => {}
    }
    {
        let recorded = match &target {
            Target::Named(id) => core.chat.answerer_of(id),
            Target::New(_) => None,
        };
        let settings = core.prefs.inner.lock().await.ai.clone();
        let facts = core.keys.all();
        turn_setup(chosen(&settings).as_ref(), &settings.providers, &facts, recorded.as_ref())?;
        let standing = standing_in(&settings, &facts, recorded.as_ref());
        if standing.blocks_send {
            return Err(standing.sentence);
        }
    }

    let held = hold(core, Some(token), StopReason::Asked).await?;

    let now = crate::state::now_seconds();
    let id = match &target {
        Target::New(naming) => {
            core.chat.begin(naming, now);
            core.chat.open_id().unwrap_or_default()
        }
        Target::Named(id) => {
            if !core.chat.resume(id, now) {
                return Err(words::chat_deleted());
            }
            id.clone()
        }
    };
    core.bus.publish::<AiTurn>(TurnBegun { token, conversation: id.clone() });
    let mut guard = TurnGuard::new(core);

    let changed = match &kind {
        Kind::Ask(..) => false,
        Kind::Again => core.chat.asked_from_last(&id, 0).is_none(),
        Kind::Edit { from_last, expected, .. } => core.chat.asked_from_last(&id, *from_last).as_deref() != Some(expected.as_str()),
    };
    if changed {
        let why = words::chat_changed();
        guard.failed(&why);
        return Err(why);
    }
    let recorded = core.chat.answerer_of(&id);
    let settings = core.prefs.inner.lock().await.ai.clone();
    let facts = core.keys.all();
    let (answering, effort) = match turn_setup(chosen(&settings).as_ref(), &settings.providers, &facts, recorded.as_ref()) {
        Ok(setup) => setup,
        Err(why) => {
            guard.failed(&why);
            return Err(why);
        }
    };
    let answerer = Answerer { provider: answering.id.clone(), model: answering.model.clone(), effort };
    if matches!(target, Target::New(_)) {
        core.chat.set_open_answerer(answerer.clone());
    }
    core.chat.save(core);

    let locate = crate::ai::claude_code::locate;
    let how = Answering { provider: &answering, effort, locate: &locate, since: held.since };
    let answer = match kind {
        Kind::Ask(question, attachments) => crate::ai::chat::asked(core, how, &question, attachments, &mut guard).await,
        Kind::Again => crate::ai::chat::redo(core, how, Redo::Again, &mut guard).await,
        Kind::Edit { from_last, text, .. } => crate::ai::chat::redo(core, how, Redo::Edit { from_last, text }, &mut guard).await,
    };
    if answer.is_ok() && core.chat.answerer_of(&id).is_none() {
        let current_facts = core.keys.get(&answering.id);
        let current_levels = effort::levels_here(&answering, &answering.model, current_facts.as_ref());
        let answerer = Answerer { effort: effort::carry(answerer.effort, current_levels.as_ref()), ..answerer };
        core.chat.set_answerer(&id, answerer, false);
    }
    core.chat.save(core);
    drop(guard);
    drop(held);
    answer
}

/// The gate, held for one turn or one change of which conversation is open.
struct Held {
    _gate: tokio::sync::MutexGuard<'static, ()>,
    core: &'static Core,
    token: Option<u64>,
    since: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(token) = self.token {
            self.core.chat.turn_over(token);
        }
    }
}

/// Takes the gate, first stopping the turn that holds it for `reason`; "Stopped." when the turn of
/// `token` was stopped while it waited.
async fn hold(core: &'static Core, token: Option<u64>, reason: StopReason) -> Result<Held, String> {
    let gate = match core.chat.gate.try_lock() {
        Ok(gate) => gate,
        Err(_) => {
            if let Some(token) = token {
                core.chat.waits(token);
            }
            core.halt.stop_for(reason);
            refuse_what_the_turn_asked(core);
            core.chat.gate.lock().await
        }
    };
    let since = match token {
        Some(token) => core.chat.takes_turn(token, || core.halt.mark()).ok_or_else(|| "Stopped.".to_string())?,
        None => core.halt.mark(),
    };
    Ok(Held { _gate: gate, core, token, since })
}

/// A card still waiting is part of the turn being stopped, and so is a question one of its actions
/// asked in the launcher.
fn refuse_what_the_turn_asked(core: &'static Core) {
    core.approval.refuse_everything();
    core.questions.withdraw_model(core);
}

/// Who answers a turn and the level it sends (R-B21): the recorded answerer's provider with its
/// model and effort, else the default's; the level only when that model offers it.
pub fn turn_setup(
    default: Option<&Provider>,
    providers: &[Provider],
    facts: &std::collections::BTreeMap<String, KeyFacts>,
    answerer: Option<&Answerer>,
) -> Result<(Provider, Option<Effort>), String> {
    let (provider, picked) = match answerer {
        Some(answerer) => {
            let Some(held) = providers.iter().find(|held| held.id == answerer.provider) else {
                return Err(health::standing(&HealthInputs {
                    answerer: Some(answerer),
                    default,
                    providers,
                    facts,
                    today: crate::dates::today(),
                    now: crate::state::now_seconds(),
                    scoped_to_default: false,
                    offers: None,
                })
                .sentence);
            };
            let mut provider = held.clone();
            if !answerer.model.trim().is_empty() {
                provider.model = answerer.model.clone();
            }
            (provider, answerer.effort)
        }
        None => {
            let default = default
                .cloned()
                .ok_or_else(|| "Nothing is set up to answer. Choose a provider in Settings.".to_string())?;
            let picked = default.effort;
            (default, picked)
        }
    };
    if let Some(missing) = what_is_missing(&provider) {
        return Err(missing);
    }
    let levels = effort::levels_here(&provider, &provider.model, facts.get(&provider.id));
    let sent = effort::sent(levels.as_ref(), picked);
    Ok((provider, sent))
}

/// Chooses how long a model thinks (D-B5): from a conversation with answers, that conversation's;
/// otherwise the default's for new chats, and that conversation's too when it has an answerer.
/// A level the model does not offer is refused. Never refused during a turn: it applies from the next.
pub async fn ai_set_effort(
    core: &'static Core,
    conversation: Option<String>,
    effort: Option<Effort>,
) -> Result<Vec<Summary>, String> {
    let settings = core.prefs.inner.lock().await.ai.clone();
    let facts = core.keys.all();
    let default = chosen(&settings);
    let offered = |provider: Option<&Provider>, model: &str| {
        effort.is_none_or(|level| {
            provider
                .and_then(|provider| effort::levels_here(provider, model, facts.get(&provider.id)))
                .is_some_and(|levels| levels.offered.contains(&level))
        })
    };

    match conversation.as_deref().filter(|id| core.chat.has_answers(id)) {
        Some(id) => {
            let answerer = match core.chat.answerer_of(id) {
                Some(answerer) => answerer,
                None => {
                    let default = default.as_ref().ok_or_else(words::effort_not_offered)?;
                    Answerer { provider: default.id.clone(), model: default.model.clone(), effort: None }
                }
            };
            let provider = settings.providers.iter().find(|held| held.id == answerer.provider);
            let model = if answerer.model.trim().is_empty() {
                provider.map(|provider| provider.model.clone()).unwrap_or_default()
            } else {
                answerer.model.clone()
            };
            if !offered(provider, &model) {
                return Err(words::effort_not_offered());
            }
            if !core.chat.set_answerer(id, Answerer { effort, ..answerer }, false) {
                return Err("That conversation is no longer here.".to_string());
            }
            core.chat.save(core);
        }
        None => {
            let unanswered = conversation
                .as_deref()
                .and_then(|id| core.chat.answerer_of(id).map(|answerer| (id, answerer)));
            match unanswered {
                Some((id, answerer)) => {
                    let provider = settings.providers.iter().find(|held| held.id == answerer.provider);
                    let model = if answerer.model.trim().is_empty() {
                        provider.map(|provider| provider.model.clone()).unwrap_or_default()
                    } else {
                        answerer.model.clone()
                    };
                    if !offered(provider, &model) {
                        return Err(words::effort_not_offered());
                    }
                    let same_as_default = default.as_ref().is_some_and(|default| {
                        default.id == answerer.provider
                            && crate::ai::catalog::model_key(&default.model) == crate::ai::catalog::model_key(&model)
                    });
                    if same_as_default {
                        if let Some(default) = default.as_ref() {
                            crate::commands::settings::change_preferences(core, |prefs| {
                                if let Some(held) = prefs.ai.providers.iter_mut().find(|held| held.id == default.id) {
                                    held.effort = effort;
                                }
                            })
                            .await?;
                        }
                    }
                    if !core.chat.set_answerer(id, Answerer { effort, ..answerer }, false) {
                        return Err("That conversation is no longer here.".to_string());
                    }
                    core.chat.save(core);
                }
                None => {
                    let default = default.ok_or_else(words::effort_not_offered)?;
                    if !offered(Some(&default), &default.model) {
                        return Err(words::effort_not_offered());
                    }
                    crate::commands::settings::change_preferences(core, |prefs| {
                        if let Some(held) = prefs.ai.providers.iter_mut().find(|held| held.id == default.id) {
                            held.effort = effort;
                        }
                    })
                    .await?;
                }
            }
        }
    }
    Ok(summaries_with_who(core).await)
}

/// The most characters standing instructions keep.
pub const INSTRUCTIONS_MOST: usize = 2_000;

/// Stores what every answer should keep in mind, refused with the screen's words when it holds a
/// key (R-B34) and cut at 2,000 characters; answers with what was stored.
pub async fn ai_set_instructions(core: &'static Core, text: String) -> Result<String, String> {
    if let Some(screened) = recognize::screen(&text) {
        return Err(screened.words);
    }
    let kept: String = if text.trim().is_empty() {
        String::new()
    } else {
        text.chars().take(INSTRUCTIONS_MOST).collect()
    };
    let stored = kept.clone();
    crate::commands::settings::change_preferences(core, move |prefs| prefs.ai.instructions = stored).await?;
    Ok(kept)
}

/// How big anything handed over may be.
///
/// Asked for rather than repeated, because a picture pasted from the clipboard
/// never touches the disk and so cannot be measured by the reader that knows
/// these numbers.
pub fn ai_limits() -> crate::ai::files::Limits {
    crate::ai::files::limits()
}

/// Stops whatever is being written.
///
/// Not a cancel: what has already arrived is kept and becomes the answer.
/// Somebody who stops a reply has usually read enough of it, and throwing that
/// away would make the button one nobody dares press.
pub fn ai_stop(core: &'static Core) {
    core.halt.stop();
    refuse_what_the_turn_asked(core);
}

/// Reads a file into something that can be handed to a model.
///
/// One at a time, and each answers for itself. A person choosing five files
/// where one is a zip should get four attached and one explained, rather than
/// nothing and a message about the zip.
pub fn ai_attach(path: String) -> Result<Attached, String> {
    crate::ai::files::read(&path)
}

/// Opens the window where a conversation has room.
///
/// Built when it is first asked for rather than declared, like the settings
/// window and for the same reason: a window that exists from startup costs a
/// renderer whether or not anybody opens it, and most sessions never do.
///
/// Shown and focused when it is already there, because asking for a window
/// you already have open means bring it to me.
pub async fn open_ask(core: &'static Core) -> Result<(), String> {
    ask_window(core)
}

/// What the AI Chat window should do when opened or refocused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskOpen {
    /// Open or focus the current conversation (or empty hero).
    Default,
    /// Open with the conversations sidebar visible and focused.
    Conversations,
    /// Resume the saved conversation with this id.
    Resume(String),
    /// Start a new conversation and immediately ask this question.
    Ask(String),
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(*byte as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Serializes an [`AskOpen`] intent into a `Window::Ask` route string.
pub fn encode_ask_route(intent: &AskOpen) -> String {
    match intent {
        AskOpen::Default => "ask".to_string(),
        AskOpen::Conversations => "ask?view=conversations".to_string(),
        AskOpen::Resume(id) => format!("ask?resume={}", percent_encode(id)),
        AskOpen::Ask(question) => {
            let trimmed = question.trim();
            if trimmed.is_empty() {
                "ask".to_string()
            } else {
                format!("ask?q={}", percent_encode(trimmed))
            }
        }
    }
}

/// Parses a `Window::Ask` route string into an [`AskOpen`] intent.
pub fn parse_ask_route(route: &str) -> AskOpen {
    let Some((_, query)) = route.split_once('?') else {
        return AskOpen::Default;
    };
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("q=") {
            let decoded = percent_decode(value);
            if !decoded.trim().is_empty() {
                return AskOpen::Ask(decoded);
            }
        } else if let Some(value) = pair.strip_prefix("resume=") {
            let decoded = percent_decode(value);
            if !decoded.trim().is_empty() {
                return AskOpen::Resume(decoded);
            }
        } else if pair == "view=conversations" {
            return AskOpen::Conversations;
        }
    }
    AskOpen::Default
}

/// Opens the AI window with an explicit route, or brings it forward when already open.
pub fn ask_window_route(core: &'static crate::core::Core, route: &str) -> Result<(), String> {
    core.shell
        .open(crate::presenter::Window::Ask, route)
        .map_err(|err| err.to_string())?;

    /*
     * The launcher must not hand the screen back.
     *
     * Dismissing restores whatever was in front before the launcher appeared,
     * which is right for every command that does something in place and wrong
     * for one that opens a window: the window arrives and is immediately put
     * behind the thing it was opened from.
     *
     * Said here rather than in the action, because `hands_over_the_screen` is
     * decided from the object's kind and every one of these is a `Builtin`.
     * Reloading the index is a Builtin too and must not forget anything, so
     * the kind cannot tell them apart. The code that put a window in front is
     * the code that knows it did.
     */
    crate::summon::forget_foreground();

    Ok(())
}

/// Opens the AI window, or brings it forward when it is already open.
pub fn ask_window(core: &'static crate::core::Core) -> Result<(), String> {
    ask_window_route(core, "ask")
}

/// Answers a card that asked before changing something.
///
/// Its own command rather than a field on the next question, because the turn
/// it answers is sitting waiting for it: the model asked, the loop paused, and
/// nothing else will happen until this arrives or the wait runs out.
pub fn ai_decide(core: &'static Core, id: String, allowed: bool) {
    core.approval.decide(&id, allowed);
}

/// The card that is up and unanswered, for a window that has just opened.
///
/// A window built to hold a card did not exist when the card was emitted, so
/// the event went nowhere and the question that caused the window to open is
/// the one it cannot hear. This is how it hears it. At most one, because the
/// thing that raised it is paused until it is answered.
pub fn ai_outstanding(core: &'static Core) -> Option<crate::ai::approval::Asking> {
    core.approval.outstanding()
}

/// Refuses everything still waiting.
///
/// What leaving a conversation means. Without it a card nobody answered holds
/// its turn open for a minute and a half, and the action lands long after
/// somebody moved on to something else.
pub fn ai_refuse_pending(core: &'static Core) {
    core.approval.refuse_everything();
}

/// Every conversation, newest first.
pub async fn ai_conversations(core: &'static Core) -> Vec<Summary> {
    summaries_with_who(core).await
}

/// Forgets one.
///
/// Answers with what is left, so the list that asked can redraw without a
/// second call and without working out for itself what removing one did.
///
/// Forgetting the open one first stops a turn running in it and waits for that turn to end.
pub async fn ai_forget(core: &'static Core, id: String) -> Vec<Summary> {
    let held = match core.chat.open_id() {
        Some(open) if open == id => hold(core, None, StopReason::Opened).await.ok(),
        _ => None,
    };
    core.chat.forget(&id);
    core.chat.save(core);
    drop(held);
    summaries_with_who(core).await
}

async fn summaries_with_who(core: &'static Core) -> Vec<Summary> {
    let settings = core.prefs.inner.lock().await.ai.clone();
    let facts = core.keys.all();
    let default = chosen(&settings);
    let (today, now) = (crate::dates::today(), crate::state::now_seconds());
    let shared = HealthInputs {
        answerer: None,
        default: default.as_ref(),
        providers: &settings.providers,
        facts: &facts,
        today,
        now,
        scoped_to_default: false,
        offers: None,
    };
    let offers = health::all_offers(&shared);
    let mut all = core.chat.summaries(now);
    for summary in &mut all {
        let answerer = core.chat.answerer_of(&summary.id);
        summary.who = health::who(&HealthInputs { answerer: answerer.as_ref(), offers: Some(&offers), ..shared });
    }
    all
}

/// Forgets all of them.
pub fn ai_forget_all(core: &'static Core) {
    core.chat.clear();
    core.chat.save(core);
}

/// Sets the open conversation aside so the next question begins its own.
///
/// Not `ai_clear`, which forgets everything. The one set aside is still
/// offered back from the root list until it goes stale.
///
/// A turn running in the open one is stopped first, and ends before it is set aside.
pub async fn ai_new(core: &'static Core) {
    if core.chat.open_id().is_none() {
        return;
    }
    let held = hold(core, None, StopReason::Opened).await;
    core.chat.set_aside();
    core.chat.save(core);
    drop(held);
}

/// Reopens a conversation, and answers with everything said in it.
///
/// Opening another than the open one first stops a turn running and waits for it to end, so its
/// answer lands in its own conversation.
pub async fn ai_resume(core: &'static Core, id: String) -> Result<Vec<Turn>, String> {
    let chat = &core.chat;
    if !chat.holds(&id) {
        return Err("That conversation is no longer here.".to_string());
    }
    let held = match chat.open_id() {
        Some(open) if open == id => None,
        _ => Some(hold(core, None, StopReason::Opened).await),
    };
    if !chat.resume(&id, crate::state::now_seconds()) {
        return Err("That conversation is no longer here.".to_string());
    }
    let turns = chat.transcript();
    drop(held);

    Ok(turns)
}

/// Checks a pasted key and saves it when its service accepts it: as the service's first key, in
/// place of its only key when that key is refused now, else beside the keys already held.
pub async fn ai_add_key(core: &'static Core, text: String, service: Option<Service>) -> KeyCheck {
    keys::add_key(core, text, service).await
}

/// Names a key, or with an empty name gives it back its service's name; answers what to say.
pub async fn ai_rename_key(core: &'static Core, provider_id: String, name: String) -> Result<String, String> {
    keys::rename(core, &provider_id, &name).await
}

/// Moves a key just added into another key's place; answers what to say.
pub async fn ai_replace_key(core: &'static Core, new_id: String, old_id: String) -> Result<String, String> {
    keys::replace_with(core, &new_id, &old_id).await
}

/// Checks and saves each key in a paste of several, each placed as `ai_add_key` places it.
pub async fn ai_add_keys(core: &'static Core, text: String) -> Vec<KeyCheck> {
    keys::add_keys(core, text).await
}

/// Saves a pasted key without checking it.
pub async fn ai_add_key_unchecked(core: &'static Core, text: String, service: Option<Service>) -> KeyCheck {
    keys::add_key_unchecked(core, text, service).await
}

/// Checks and saves a service at the person's own address.
pub async fn ai_add_custom(core: &'static Core, name: String, address: String, key: Option<String>) -> KeyCheck {
    keys::add_custom(core, name, address, key).await
}

/// Adds Ollama or Claude Code on this PC.
pub async fn ai_add_local(core: &'static Core, service: Service) -> KeyCheck {
    keys::add_local(core, service).await
}

/// Supersedes a key check still waiting.
pub fn ai_cancel_key_check(core: &'static Core) {
    keys::cancel(core);
}

/// Removes a key; answers "New chats now use <model>." when the default moved.
pub async fn ai_remove_key(core: &'static Core, provider_id: String) -> Result<String, String> {
    keys::remove_key(core, &provider_id).await
}

/// The model new chats and Quick AI use; answers "New chats now use <model>."
pub async fn ai_set_default(core: &'static Core, provider_id: String, model: String) -> Result<String, String> {
    keys::set_default(core, &provider_id, &model).await
}

/// The Google plan the person said.
pub async fn ai_set_plan(core: &'static Core, provider_id: String, plan: PlanChoice) {
    keys::set_plan(core, &provider_id, plan).await;
}

/// Where a key's requests go.
pub async fn ai_set_address(core: &'static Core, provider_id: String, url: String) -> Result<(), String> {
    keys::set_address(core, &provider_id, &url).await
}

/// The model id a key asks for, as typed.
pub async fn ai_set_model_id(core: &'static Core, provider_id: String, id: String) -> Result<(), String> {
    keys::set_model_id(core, &provider_id, &id).await
}

/// Lists a key's models again now.
pub async fn ai_check_again(core: &'static Core, provider_id: String) -> KeyCard {
    keys::check_again(core, &provider_id).await
}

/// Every key's card.
pub async fn ai_keys(core: &'static Core) -> Vec<KeyCard> {
    keys::cards(core).await
}

/// What the model picker offers for a conversation, or for new chats.
pub async fn ai_choices(core: &'static Core, conversation: Option<String>) -> Choices {
    keys::choices(core, conversation).await
}

/// A surface that shows models opened.
pub fn ai_surface_opened(core: &'static Core, surface: Surface) {
    keys::surface_opened(core, surface);
}

/// Changes who answers a conversation; with none, or one with no answers yet, also the default.
/// Refused while that conversation waits for an answer.
pub async fn ai_switch(
    core: &'static Core,
    conversation: Option<String>,
    provider_id: String,
    model: String,
) -> Result<Vec<Summary>, String> {
    switch_answerer(core, conversation, provider_id, model, Picked::FromPicker).await
}

/// A Fix's "Continue with": changes only that conversation's answerer, never the default.
pub async fn ai_fix(
    core: &'static Core,
    conversation: String,
    provider_id: String,
    model: String,
) -> Result<Vec<Summary>, String> {
    switch_answerer(core, Some(conversation), provider_id, model, Picked::FromFix).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Picked {
    FromPicker,
    FromFix,
}

async fn switch_answerer(
    core: &'static Core,
    conversation: Option<String>,
    provider_id: String,
    model: String,
    picked: Picked,
) -> Result<Vec<Summary>, String> {
    if let Some(id) = conversation.as_deref() {
        if core.chat.in_flight(id) {
            return Err(words::wait_to_switch());
        }
        let settings = core.prefs.inner.lock().await.ai.clone();
        let recorded = core.chat.answerer_of(id);
        let current = recorded
            .as_ref()
            .map(|answerer| answerer.provider.clone())
            .or_else(|| chosen(&settings).map(|default| default.id));
        let clear_session = current.as_deref() != Some(provider_id.as_str());
        let answered = core.chat.has_answers(id);
        let old = match &recorded {
            Some(answerer) => answerer.effort,
            None => chosen(&settings).and_then(|default| default.effort),
        };
        let facts = core.keys.all();
        let levels = settings
            .providers
            .iter()
            .find(|held| held.id == provider_id)
            .and_then(|held| effort::levels_here(held, &model, facts.get(&held.id)));
        let answerer = Answerer { provider: provider_id.clone(), model: model.clone(), effort: effort::carry(old, levels.as_ref()) };
        if !core.chat.set_answerer(id, answerer, clear_session) {
            return Err("That conversation is no longer here.".to_string());
        }
        core.chat.save(core);
        if !answered && picked == Picked::FromPicker {
            keys::set_default(core, &provider_id, &model).await?;
        }
    } else {
        keys::set_default(core, &provider_id, &model).await?;
    }
    Ok(summaries_with_who(core).await)
}

/// What AI Chat has cost this calendar month and in all, by key, each key's answers priced on
/// that key's own plan. The accounts of keys no longer configured share one row per service.
pub async fn ai_spending(core: &'static Core) -> Spending {
    let today = crate::dates::today();
    let report = core.ledger.report(today);
    let providers = core.prefs.inner.lock().await.ai.providers.clone();
    let facts = core.keys.all();
    let names = naming::key_names(&providers);
    let mut this_month = Spent::default();
    let mut all_time = Spent::default();
    let mut by_service: Vec<ServiceSpend> = Vec::new();
    let mut removed: Vec<(String, usize, Spent)> = Vec::new();
    for usage in &report {
        let plan = keys::plan_of(&providers, &facts, &usage.provider);
        let month = words::settled(&usage.month_to_date.spent, plan);
        this_month.merge(&month);
        all_time.merge(&words::settled(&usage.all.spent, plan));
        if let Some(name) = names.get(&usage.provider) {
            by_service.push(ServiceSpend {
                provider_id: usage.provider.clone(),
                name: name.full.clone(),
                this_month: words::spent_on(&month, PlanChoice::Unknown),
                answers_this_month: month.answers,
                also: Vec::new(),
            });
            continue;
        }
        let service = naming::name_of_id(&usage.provider);
        match removed.iter_mut().find(|(held, _, _)| *held == service) {
            Some((_, row, spent)) => {
                spent.merge(&month);
                by_service[*row].also.push(usage.provider.clone());
            }
            None => {
                removed.push((service, by_service.len(), month));
                by_service.push(ServiceSpend {
                    provider_id: usage.provider.clone(),
                    name: String::new(),
                    this_month: Default::default(),
                    answers_this_month: 0,
                    also: Vec::new(),
                });
            }
        }
    }
    for (service, row, month) in &removed {
        let row = &mut by_service[*row];
        row.name = words::removed_keys(service, 1 + row.also.len());
        row.this_month = words::spent_on(month, PlanChoice::Unknown);
        row.answers_this_month = month.answers;
    }
    Spending {
        this_month: words::spent_on(&this_month, PlanChoice::Unknown),
        all_time: words::spent_on(&all_time, PlanChoice::Unknown),
        rail_foot: words::this_month_on(&this_month, PlanChoice::Unknown),
        by_service,
        checked: words::checked(plans::oldest_checked(), today),
    }
}

/// One model somebody can choose.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    /// What goes into the request.
    pub id: String,
    /// What the settings window shows.
    pub label: String,
}

/// Which models a provider offers.
///
/// Asked rather than typed. A model id is a string, and one character wrong is
/// a request that fails with a message about a model nobody meant to ask for.
///
/// An empty list is not a failure: the settings window offers a text field
/// instead of a picker, which still works. A service that will not say what it
/// has should not stop somebody naming a model themselves.
pub async fn ai_models(provider: Provider) -> Result<Vec<Model>, String> {
    if provider.wire == provider::Wire::ClaudeCode {
        // Its own aliases rather than an endpoint. Claude Code resolves
        // `sonnet` to whichever model that currently means.
        return Ok(crate::ai::claude_code::MODELS
            .iter()
            .map(|(id, label)| Model {
                id: (*id).to_string(),
                label: (*label).to_string(),
            })
            .collect());
    }

    if let Some(waiting_on) = nothing_to_ask_with(&provider) {
        return Err(waiting_on);
    }

    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|err| format!("could not prepare the request: {err}"))?;

    let ids = crate::ai::openai::models(&client, &provider).await?;

    Ok(ids
        .into_iter()
        .map(|id| Model {
            label: id.clone(),
            id,
        })
        .collect())
}

/// What is still missing before a provider can be asked for its models.
///
/// A remote service with no key yet is not a failure to report. It is the
/// ordinary first second of setting one up: the address arrives from the table
/// and the key arrives when somebody pastes it. Asking anyway earns a 401 and
/// puts the provider's own refusal on screen, which reads as something being
/// broken rather than as one field being empty.
///
/// Decided in Rust because "local" is defined in Rust. A model on this machine
/// needs no key, and its list is there to be had from the first moment.
fn nothing_to_ask_with(provider: &Provider) -> Option<String> {
    if provider.base_url.trim().is_empty() {
        return Some("Give it an address and the models will list themselves.".to_string());
    }

    if provider.api_key.trim().is_empty() && !provider::is_on_this_network(&provider.base_url) {
        return Some("Paste a key and the models will list themselves.".to_string());
    }

    None
}

/// What each of these models is called, in order.
///
/// One call for a whole list rather than one per row. The alternative is the
/// window working the names out for itself, and then the rule for what a model
/// is called lives in two places: the launcher's chip would shorten one way
/// and the settings window another, and nothing would make them agree.
pub fn ai_named(providers: Vec<Provider>) -> Vec<String> {
    providers
        .iter()
        .map(|one| provider::short_model(one.wire, &one.model))
        .collect()
}

/// The services Flashrail knows how to reach, for the settings window.
pub fn ai_known() -> Vec<Offer> {
    provider::KNOWN
        .iter()
        .map(|known| Offer {
            provider: known.provider(),
            note: known.note.to_string(),
        })
        .collect()
}

/// A service on offer, with the line explaining what setting it up involves.
///
/// The note matters more here than anywhere: three of these have a
/// subscription with the same name that does not pay for the thing being set
/// up, and somebody about to paste a key should be told which.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    #[serde(flatten)]
    pub provider: Provider,
    pub note: String,
}

// `chosen` and `what_is_missing` live in `ai::provider` now. A key bound to a
// text action and a dictation style ask the same question the chat asks, and
// neither of them arrives through a command.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::Ai;

    fn provider(id: &str, base: &str, model: &str) -> Provider {
        Provider {
            id: id.into(),
            name: id.into(),
            base_url: base.into(),
            model: model.into(),
            ..Provider::default()
        }
    }

    mod before_it_is_worth_asking {
        use super::*;

        /// The moment after adding one from the table: an address, no key.
        /// Asking earns a 401, and the provider's own refusal on screen reads
        /// as something being broken.
        #[test]
        fn a_remote_one_with_no_key_says_what_it_is_waiting_for() {
            let waiting = nothing_to_ask_with(&provider("xai", "https://api.x.ai/v1", "grok-4"));
            assert!(waiting.unwrap_or_default().contains("Paste a key"));
        }

        /// A model on this machine needs no key, and its list is there from
        /// the first moment. Demanding one would put a text box in front of
        /// the one provider that can always answer.
        #[test]
        fn a_local_one_needs_no_key() {
            assert_eq!(
                nothing_to_ask_with(&provider("ollama", "http://localhost:11434/v1", "")),
                None,
            );
        }

        #[test]
        fn one_on_this_network_needs_no_key_either() {
            assert_eq!(
                nothing_to_ask_with(&provider("lan", "http://192.168.1.9:1234/v1", "")),
                None,
            );
        }

        #[test]
        fn no_address_says_so_rather_than_asking_nowhere() {
            let waiting = nothing_to_ask_with(&provider("blank", "", ""));
            assert!(waiting.unwrap_or_default().contains("address"));
        }

        #[test]
        fn a_remote_one_with_a_key_is_worth_asking() {
            let mut one = provider("xai", "https://api.x.ai/v1", "grok-4");
            one.api_key = "xai-something".into();
            assert_eq!(nothing_to_ask_with(&one), None);
        }
    }

    mod who_answers {
        use super::*;

        #[test]
        fn the_chosen_one_answers() {
            let settings = Ai {
                provider: "b".into(),
                providers: vec![
                    provider("a", "https://a.example/v1", "m"),
                    provider("b", "https://b.example/v1", "m"),
                ],
                ..Ai::default()
            };

            assert_eq!(chosen(&settings).map(|p| p.id), Some("b".to_string()));
        }

        /// Somebody who has set up exactly one and never opened the chooser
        /// means that one. This is not a guess.
        #[test]
        fn the_only_one_answers_when_nothing_is_chosen() {
            let settings = Ai {
                provider: String::new(),
                providers: vec![provider("a", "https://a.example/v1", "m")],
                ..Ai::default()
            };

            assert_eq!(chosen(&settings).map(|p| p.id), Some("a".to_string()));
        }

        /// Two set up and none chosen is a question for the person, not a coin
        /// toss: one of them may cost money and the other may not.
        #[test]
        fn two_set_up_and_none_chosen_is_nobody() {
            let settings = Ai {
                provider: String::new(),
                providers: vec![
                    provider("a", "https://a.example/v1", "m"),
                    provider("b", "https://b.example/v1", "m"),
                ],
                ..Ai::default()
            };

            assert!(chosen(&settings).is_none());
        }

        /// A choice pointing at something deleted falls back rather than
        /// answering with nothing.
        #[test]
        fn a_choice_that_no_longer_exists_falls_back_to_the_only_one() {
            let settings = Ai {
                provider: "deleted".into(),
                providers: vec![provider("a", "https://a.example/v1", "m")],
                ..Ai::default()
            };

            assert_eq!(chosen(&settings).map(|p| p.id), Some("a".to_string()));
        }

        #[test]
        fn nothing_set_up_is_nobody() {
            assert!(chosen(&Ai::default()).is_none());
        }
    }

    mod what_is_still_needed {
        use super::*;

        #[test]
        fn a_complete_one_needs_nothing() {
            assert_eq!(
                what_is_missing(&provider("a", "https://a.example/v1", "gpt-5.2")),
                None,
            );
        }

        /// Saying which thing is missing beats a request that fails with
        /// somebody else's error message.
        #[test]
        fn a_missing_model_says_so_rather_than_asking_anyway() {
            let missing = what_is_missing(&provider("a", "https://a.example/v1", ""));
            assert!(missing.unwrap_or_default().contains("No model"));
        }

        #[test]
        fn a_missing_address_says_so() {
            let missing = what_is_missing(&provider("a", "", "m"));
            assert!(missing.unwrap_or_default().contains("no address"));
        }

        /// The address rule is enforced here as well as at the request, so
        /// somebody is told before they type a question rather than after.
        #[test]
        fn an_address_a_key_may_not_be_sent_to_says_so() {
            let missing = what_is_missing(&provider("a", "http://example.com/v1", "m"));
            assert!(missing.unwrap_or_default().contains("https"));
        }
    }

    mod ask_route {
        use super::*;

        #[test]
        fn round_trips_all_intents_including_unicode_and_symbols() {
            let cases = [
                AskOpen::Default,
                AskOpen::Conversations,
                AskOpen::Resume("conv-42/a&b=c".into()),
                AskOpen::Ask("what is 2+2 & why? 🚀".into()),
            ];
            for case in cases {
                let encoded = encode_ask_route(&case);
                assert_eq!(parse_ask_route(&encoded), case);
            }
            assert_eq!(encode_ask_route(&AskOpen::Ask("   ".into())), "ask");
        }
    }
}
