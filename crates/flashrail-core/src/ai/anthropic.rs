//! Anthropic's Messages API, the one service whose conversation has a shape of its own.
//!
//! What is sent, how a line of the answer is read, when a refused request is tried again and how
//! a refusal reads are pure functions here; `ask_heard` only moves bytes between them. The shapes
//! are the ones platform.claude.com documents (read 2026-12-16), replayed by the stand-in cases in
//! `tests/core/calls/ai/anthropic.rs`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::approval::Halt;
use super::asking::{Lines, Offer};
use super::catalog::effort::Effort;
use super::catalog::listing::{refusal_of, verdict_of};
use super::catalog::{words, Service, Verdict};
use super::openai::{folded, AskFailure, Attached, Called, First, Heard, Message, Piece, Refused, Said, ToolCall, Usage};
use super::provider::Provider;

/// The API version every request names.
pub const VERSION: &str = "2026-10-21";

/// Room for the thinking and the answer together. Every model Anthropic still serves takes at
/// least this many output tokens, and a streamed request is not held to a short timeout.
pub const MOST_TOKENS: u64 = 64_000;

/// Tries after the first, as Anthropic's own SDKs make by default.
pub const MOST_RETRIES: u32 = 2;

/// How hard a model thinks before a chat answer: the level Anthropic recommends starting
/// multistep tool use at, and the default of Opus 5.5 and Haiku 5.5.
pub const EFFORT: &str = "medium";

const LONGEST_ASKED_WAIT: Duration = Duration::from_secs(10);
const FIRST_WAIT: Duration = Duration::from_millis(500);
const LONGEST_WAIT: Duration = Duration::from_secs(8);
const WAIT_SLICE: Duration = Duration::from_millis(100);
const PICTURE_KINDS: [&str; 4] = ["image/jpeg", "image/png", "image/gif", "image/webp"];
const SPEND_CAP: &str = "enforced_spend_limit_reached";
const CUT_SHORT: [&str; 2] = ["max_tokens", "model_context_window_exceeded"];

/// `<base>/v1/<path>`, whether the address was given with its `/v1` or without.
pub fn endpoint(base_url: &str, path: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    format!("{base}/v1/{path}")
}

/// The API version, and the key in its own header when there is one.
pub fn headers(provider: &Provider) -> Vec<(String, String)> {
    let mut headers = vec![("anthropic-version".to_string(), VERSION.to_string())];
    let key = provider.api_key.trim();
    if !key.is_empty() {
        headers.push(("x-api-key".to_string(), key.to_string()));
    }
    headers
}

/// Whether `model` takes adaptive thinking: every Fable and Mythos, Opus and Sonnet from 4.6,
/// Haiku from 5, and any Claude family newer than this rule. Older Claude models answer adaptive
/// thinking with a 400, and an id that is not Claude's is left to the service's own default.
pub fn thinks(model: &str) -> bool {
    let id = model.trim().to_ascii_lowercase();
    let mut parts = id.split('-');
    if parts.next() != Some("claude") {
        return false;
    }
    let family = parts.next().unwrap_or_default();
    if family.is_empty() || !family.chars().all(|letter| letter.is_ascii_alphabetic()) {
        return false;
    }
    let number = |part: Option<&str>| {
        part.filter(|part| (1..=2).contains(&part.len()))
            .and_then(|part| part.parse::<u32>().ok())
    };
    let major = number(parts.next());
    let minor = number(parts.next()).unwrap_or(0);
    match family {
        "opus" | "sonnet" => major.is_some_and(|major| (major, minor) >= (4, 6)),
        "haiku" => major.is_some_and(|major| major >= 5),
        _ => true,
    }
}

/// What gets posted: the conversation, and, when the tools are on the table, thinking at
/// [`EFFORT`] for a model that takes it, the tools, and whether this answer must be words.
pub fn body(provider: &Provider, messages: &[Message], offer: Offer) -> Value {
    body_with(provider, messages, offer, None)
}

/// [`body`], with an explicit thinking effort chosen for this turn.
pub fn body_with(provider: &Provider, messages: &[Message], offer: Offer, effort: Option<Effort>) -> Value {
    let (system, messages) = conversation(messages);
    let mut body = json!({
        "model": provider.model,
        "max_tokens": MOST_TOKENS,
        "stream": true,
        "messages": messages,
    });
    if !system.is_empty() {
        body["system"] = Value::String(system);
    }
    if offer != Offer::Nothing && thinks(&provider.model) {
        match effort {
            Some(Effort::Off) => {}
            Some(level) => {
                body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
                body["output_config"] = json!({ "effort": level.wire() });
            }
            None => {
                body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
                body["output_config"] = json!({ "effort": EFFORT });
            }
        }
    }
    match offer {
        Offer::Tools => body["tools"] = super::tools::as_messages(),
        Offer::Withheld => {
            body["tools"] = super::tools::as_messages();
            body["tool_choice"] = json!({ "type": "none" });
        }
        Offer::Nothing => {}
    }
    body
}

/// The stored conversation as Anthropic takes it: the leading instructions as the `system` text,
/// then turns of `user` and `assistant` blocks that begin with the person and never repeat a role.
pub fn conversation(messages: &[Message]) -> (String, Vec<Value>) {
    let leading = messages.iter().take_while(|message| message.role == "system").count();
    let system = messages[..leading]
        .iter()
        .map(|message| message.content.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut turns: Vec<(&str, Vec<Value>)> = Vec::new();
    for message in &messages[leading..] {
        let (role, blocks) = match message.role.as_str() {
            "assistant" => ("assistant", said_blocks(message)),
            "tool" => ("user", vec![result_block(message)]),
            "user" => ("user", asked_blocks(message)),
            _ => ("user", text_block(&message.content).into_iter().collect()),
        };
        if blocks.is_empty() {
            continue;
        }
        match turns.last_mut() {
            Some((last, held)) if *last == role => held.extend(blocks),
            _ => turns.push((role, blocks)),
        }
    }

    let first_asked = turns.iter().position(|(role, _)| *role == "user").unwrap_or(turns.len());
    let turns = turns
        .into_iter()
        .skip(first_asked)
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect();
    (system, turns)
}

fn text_block(text: &str) -> Option<Value> {
    (!text.trim().is_empty()).then(|| json!({ "type": "text", "text": text }))
}

fn asked_blocks(message: &Message) -> Vec<Value> {
    let mut blocks: Vec<Value> = message.attachments.iter().filter(|attached| attached.is_image()).map(picture_block).collect();
    blocks.extend(text_block(&folded(message)));
    blocks
}

/// A picture as an image block; one whose body is no longer kept, or is of a kind Claude cannot
/// read, as a line saying it was there, so the question still reads as it was asked.
fn picture_block(picture: &Attached) -> Value {
    let source = picture.body.trim().strip_prefix("data:").and_then(|rest| rest.split_once(',')).and_then(|(head, data)| {
        let kind = head.strip_suffix(";base64")?.trim().to_ascii_lowercase();
        PICTURE_KINDS.contains(&kind.as_str()).then_some((kind, data))
    });
    match source {
        Some((kind, data)) => json!({
            "type": "image",
            "source": { "type": "base64", "media_type": kind, "data": data },
        }),
        None => json!({ "type": "text", "text": format!("[The picture {} was attached here and is no longer included.]", picture.name) }),
    }
}

fn said_blocks(message: &Message) -> Vec<Value> {
    if !message.replay.is_empty() {
        return message.replay.clone();
    }
    let mut blocks: Vec<Value> = text_block(&message.content).into_iter().collect();
    for call in &message.tool_calls {
        let input = serde_json::from_str::<Value>(&call.function.arguments)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        blocks.push(json!({ "type": "tool_use", "id": call.id, "name": call.function.name, "input": input }));
    }
    blocks
}

fn result_block(message: &Message) -> Value {
    let mut block = json!({
        "type": "tool_result",
        "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
        "content": message.content,
    });
    let found = serde_json::from_str::<Value>(&message.content).unwrap_or(Value::Null);
    if super::tools::failed(&found) {
        block["is_error"] = Value::Bool(true);
    }
    block
}

/// Token counts as one line names them; any of them may be missing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub input: Option<u64>,
    pub written: Option<u64>,
    pub read: Option<u64>,
    pub output: Option<u64>,
}

impl Counts {
    fn of(usage: Option<&Value>) -> Self {
        let count = |key: &str| usage.and_then(|usage| usage.get(key)).and_then(Value::as_u64);
        Self {
            input: count("input_tokens"),
            written: count("cache_creation_input_tokens"),
            read: count("cache_read_input_tokens"),
            output: count("output_tokens"),
        }
    }

    fn update(&mut self, newer: Counts) {
        self.input = newer.input.or(self.input);
        self.written = newer.written.or(self.written);
        self.read = newer.read.or(self.read);
        self.output = newer.output.or(self.output);
    }

    /// Every input token, cached or not, and the output; nothing when no count arrived.
    pub fn usage(self) -> Option<Usage> {
        if self == Counts::default() {
            return None;
        }
        Some(Usage {
            input: self.input.unwrap_or(0) + self.written.unwrap_or(0) + self.read.unwrap_or(0),
            output: self.output.unwrap_or(0),
        })
    }
}

/// What one line of the answer said.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `message_start`: the model that answers and the first counts.
    Began { model: String, counts: Counts },
    /// `content_block_start`: a block, kept whole, at its place in the answer.
    Opened { at: usize, block: Value },
    Text { at: usize, text: String },
    Thinking { at: usize, text: String },
    Signed { at: usize, signature: String },
    /// A piece of a tool call's arguments, as JSON text.
    Input { at: usize, json: String },
    /// `message_delta`: why it stopped, the reason a refusal gave, and the latest counts.
    Ending { stop: Option<String>, category: Option<String>, counts: Counts },
    /// `message_stop`.
    Done,
    /// An `error` event: its type and the whole line, which reads like a refused request's body.
    Failed { kind: String, body: String },
    Ignored,
}

/// Reads one line of the event stream. Only `data:` lines are read, by the `type` they carry;
/// event names, pings, blank lines and anything unknown are ignored.
pub fn parse_line(line: &str) -> Event {
    let Some(payload) = line.trim().strip_prefix("data:") else {
        return Event::Ignored;
    };
    let payload = payload.trim();
    let Ok(value) = serde_json::from_str::<Value>(payload) else {
        return Event::Ignored;
    };
    let at = value.get("index").and_then(Value::as_u64).map(|at| at as usize);
    let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str).map(str::to_string);

    match value.get("type").and_then(Value::as_str).unwrap_or_default() {
        "message_start" => Event::Began {
            model: text("/message/model").unwrap_or_default(),
            counts: Counts::of(value.pointer("/message/usage")),
        },
        "content_block_start" => match (at, value.get("content_block")) {
            (Some(at), Some(block)) if block.is_object() => Event::Opened { at, block: block.clone() },
            _ => Event::Ignored,
        },
        "content_block_delta" => {
            let Some(at) = at else {
                return Event::Ignored;
            };
            let piece = |field: &str| text(&format!("/delta/{field}")).filter(|piece| !piece.is_empty());
            match text("/delta/type").as_deref() {
                Some("text_delta") => piece("text").map_or(Event::Ignored, |text| Event::Text { at, text }),
                Some("thinking_delta") => piece("thinking").map_or(Event::Ignored, |text| Event::Thinking { at, text }),
                Some("signature_delta") => {
                    piece("signature").map_or(Event::Ignored, |signature| Event::Signed { at, signature })
                }
                Some("input_json_delta") => piece("partial_json").map_or(Event::Ignored, |json| Event::Input { at, json }),
                _ => Event::Ignored,
            }
        }
        "message_delta" => Event::Ending {
            stop: text("/delta/stop_reason"),
            category: text("/delta/stop_details/category"),
            counts: Counts::of(value.get("usage")),
        },
        "message_stop" => Event::Done,
        "error" => Event::Failed { kind: text("/error/type").unwrap_or_default(), body: payload.to_string() },
        _ => Event::Ignored,
    }
}

#[derive(Debug, Default)]
struct Block {
    start: Value,
    text: String,
    thinking: String,
    signature: String,
    input: String,
}

impl Block {
    fn finished(self) -> Value {
        let mut block = self.start;
        grow(&mut block, "text", &self.text);
        grow(&mut block, "thinking", &self.thinking);
        grow(&mut block, "signature", &self.signature);
        if block.get("type").and_then(Value::as_str) == Some("tool_use") && !self.input.trim().is_empty() {
            block["input"] = serde_json::from_str::<Value>(&self.input)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
        }
        block
    }
}

fn grow(block: &mut Value, field: &str, more: &str) {
    if more.is_empty() {
        return;
    }
    let held = block.get(field).and_then(Value::as_str).unwrap_or_default();
    block[field] = Value::String(format!("{held}{more}"));
}

/// One answer, assembled from its lines.
#[derive(Debug, Default)]
pub struct Reply {
    blocks: BTreeMap<usize, Block>,
    text: String,
    thinking: String,
    model: String,
    counts: Counts,
    stop: Option<String>,
    category: Option<String>,
    cut: bool,
}

impl Reply {
    /// Takes one event, and answers with the piece to show now when it carried one.
    pub fn take(&mut self, event: Event) -> Option<Piece> {
        match event {
            Event::Began { model, counts } => {
                if !model.is_empty() {
                    self.model = model;
                }
                self.counts.update(counts);
                None
            }
            Event::Opened { at, block } => {
                self.blocks.insert(at, Block { start: block, ..Block::default() });
                None
            }
            Event::Text { at, text } => {
                if let Some(block) = self.blocks.get_mut(&at) {
                    block.text.push_str(&text);
                }
                self.text.push_str(&text);
                Some(Piece::Text(text))
            }
            Event::Thinking { at, text } => {
                if let Some(block) = self.blocks.get_mut(&at) {
                    block.thinking.push_str(&text);
                }
                self.thinking.push_str(&text);
                Some(Piece::Thinking(text))
            }
            Event::Signed { at, signature } => {
                if let Some(block) = self.blocks.get_mut(&at) {
                    block.signature.push_str(&signature);
                }
                None
            }
            Event::Input { at, json } => {
                if let Some(block) = self.blocks.get_mut(&at) {
                    block.input.push_str(&json);
                }
                None
            }
            Event::Ending { stop, category, counts } => {
                self.category = category.or(self.category.take());
                self.counts.update(counts);
                let cut = stop.as_deref().filter(|stop| CUT_SHORT.contains(stop)).map(|stop| words::cut_short(Some(stop)));
                self.stop = stop.or(self.stop.take());
                cut.map(|note| self.cut_with(note))
            }
            Event::Done | Event::Failed { .. } | Event::Ignored => None,
        }
    }

    /// An answer that stopped arriving before its end: the note saying so when something was
    /// said, and nothing when nothing was.
    pub fn dropped(&mut self) -> Option<Piece> {
        if self.text.trim().is_empty() {
            return None;
        }
        Some(self.cut_with(words::cut_short(None)))
    }

    fn cut_with(&mut self, note: String) -> Piece {
        self.cut = true;
        let note = if self.text.is_empty() { note } else { format!("\n\n{note}") };
        self.text.push_str(&note);
        Piece::Text(note)
    }

    /// The whole answer: its words and thinking, the calls it asks for, and every block as it
    /// arrived, for the next request of this turn. A declined answer is the sentence saying so;
    /// an answer cut short asks for nothing to be run.
    pub fn finish(self) -> Result<Said, AskFailure> {
        if self.stop.as_deref() == Some("refusal") {
            return Err(AskFailure::Declined(words::declined(self.category.as_deref())));
        }
        let cut = self.cut;
        let replay: Vec<Value> = self.blocks.into_values().map(Block::finished).collect();
        let calls = replay
            .iter()
            .filter(|_| !cut)
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
            .map(|block| ToolCall {
                id: block.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
                kind: "function".to_string(),
                function: Called {
                    name: block.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                    arguments: block.get("input").cloned().unwrap_or_else(|| json!({})).to_string(),
                },
                extra_content: None,
            })
            .filter(|call| !call.function.name.is_empty())
            .collect();
        Ok(Said {
            text: self.text,
            thinking: self.thinking,
            calls,
            model: self.model,
            usage: self.counts.usage(),
            replay,
            ..Said::default()
        })
    }
}

fn error_kind(body: &str) -> String {
    serde_json::from_str::<Value>(body.trim())
        .ok()
        .and_then(|value| value.pointer("/error/type").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

fn error_code(body: &str) -> String {
    serde_json::from_str::<Value>(body.trim())
        .ok()
        .and_then(|value| value.pointer("/error/details/error_code").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

/// The HTTP status an `error` event's type stands for, so a refusal mid-answer reads and teaches
/// the same as one before it.
pub fn status_of(kind: &str) -> u16 {
    match kind {
        "invalid_request_error" => 400,
        "authentication_error" => 401,
        "billing_error" => 402,
        "permission_error" => 403,
        "not_found_error" => 404,
        "request_too_large" => 413,
        "rate_limit_error" => 429,
        "timeout_error" => 504,
        "overloaded_error" => 529,
        _ => 500,
    }
}

/// What to tell somebody about a refused request, in FlashRail's words. The key never appears.
pub fn sentence(status: u16, body: &str, key: &str) -> String {
    let service = Service::Anthropic;
    let refusal = refusal_of(status, body, key);
    match verdict_of(service, key, &refusal) {
        Verdict::NotAccepted => words::not_accepted(service),
        Verdict::NoCredit => words::no_credit(service),
        Verdict::SpendLimit => words::spend_limit(),
        _ if status == 529 || error_kind(body) == "overloaded_error" => words::overloaded(service),
        _ if status == 429 => words::rate_limited(service),
        Verdict::Blocked => words::blocked(service, &refusal.message),
        _ => words::unexpected(service, status, &refusal.message),
    }
}

/// Whether a refused request is worth sending again: the service's own `x-should-retry` decides
/// when it is there; otherwise 408, 409, 429 other than the monthly spend cap, and every 5xx.
pub fn retries(status: u16, should_retry: Option<&str>, body: &str) -> bool {
    match should_retry.map(|value| value.trim().to_ascii_lowercase()).as_deref() {
        Some("true") => return true,
        Some("false") => return false,
        _ => {}
    }
    match status {
        408 | 409 | 500..=599 => true,
        429 => error_code(body) != SPEND_CAP,
        _ => false,
    }
}

/// Half a second before the first retry, doubling up to eight.
pub fn backoff(attempt: u32) -> Duration {
    FIRST_WAIT.saturating_mul(1 << attempt.min(4)).min(LONGEST_WAIT)
}

/// How long to wait before retry number `attempt` (0 for the first): the service's own
/// `retry-after-ms` or `retry-after` when it names one, otherwise [`backoff`]. Nothing when the
/// service asks for longer than somebody should sit watching a question with no answer.
pub fn wait_before(attempt: u32, retry_after_ms: Option<&str>, retry_after: Option<&str>) -> Option<Duration> {
    let asked = retry_after_ms
        .and_then(|ms| ms.trim().parse::<f64>().ok())
        .map(|ms| ms / 1000.0)
        .or_else(|| retry_after.and_then(|seconds| seconds.trim().parse::<f64>().ok()))
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0);
    match asked {
        Some(seconds) if seconds > LONGEST_ASKED_WAIT.as_secs_f64() => None,
        Some(seconds) => Some(Duration::from_secs_f64(seconds)),
        None => Some(backoff(attempt)),
    }
}

/// Sleeps `wait` in short slices; true as soon as `give_up` is.
pub async fn waited_out(wait: Duration, give_up: &(dyn Fn() -> bool + Sync)) -> bool {
    let until = tokio::time::Instant::now() + wait;
    loop {
        if give_up() {
            return true;
        }
        let now = tokio::time::Instant::now();
        if now >= until {
            return false;
        }
        tokio::time::sleep((until - now).min(WAIT_SLICE)).await;
    }
}

fn since(first: Option<Instant>) -> u64 {
    first.map_or(0, |at| at.elapsed().as_millis() as u64)
}

fn stopped(reply: Reply, asked: Instant, first: Option<(Instant, First)>, accepted: bool) -> Said {
    let mut said = reply.finish().unwrap_or_default();
    said.accepted = accepted;
    said.stopped = true;
    said.generating_ms = since(first.map(|(at, _)| at));
    said.first_after_ms = first.map(|(at, _)| at.saturating_duration_since(asked).as_millis() as u64);
    said.first = first.map_or(First::Nothing, |(_, kind)| kind);
    said
}

fn finished(reply: Reply, asked: Instant, first: Option<(Instant, First)>) -> Result<Said, AskFailure> {
    let mut said = reply.finish()?;
    said.accepted = true;
    said.generating_ms = since(first.map(|(at, _)| at));
    said.first_after_ms = first.map(|(at, _)| at.saturating_duration_since(asked).as_millis() as u64);
    said.first = first.map_or(First::Nothing, |(_, kind)| kind);
    Ok(said)
}

fn refused(status: u16, body: String, key: &str) -> AskFailure {
    AskFailure::Refused(Refused { status, sentence: sentence(status, &body, key), body })
}

enum Tried {
    Answered(Result<Said, AskFailure>),
    Again(Duration),
}

/// Asks, hands each piece of the answer to `on_heard` as it arrives, and keeps a refusal's status
/// and body for whoever learns from them. A refusal, or an error event, is tried again as
/// `retries` says while nothing of the answer has been shown, and never after.
pub async fn ask_heard(
    client: &reqwest::Client,
    provider: &Provider,
    messages: &[Message],
    offer: Offer,
    effort: Option<Effort>,
    stop: (&Halt, u64),
    mut on_heard: impl FnMut(Heard),
) -> Result<Said, AskFailure> {
    super::provider::check(&provider.base_url).map_err(|why| AskFailure::Other(why.message().to_string()))?;
    let body = body_with(provider, messages, offer, effort);
    let mut attempt = 0;
    loop {
        if stop.0.stopped(stop.1) {
            return Ok(Said { stopped: true, ..Said::default() });
        }
        match try_once(client, provider, &body, attempt, stop, &mut on_heard).await {
            Tried::Answered(answer) => return answer,
            Tried::Again(wait) => {
                tokio::select! {
                    biased;
                    _ = stop.0.stopping(stop.1) => return Ok(Said { stopped: true, ..Said::default() }),
                    _ = tokio::time::sleep(wait) => {}
                }
                attempt += 1;
            }
        }
    }
}

async fn try_once(
    client: &reqwest::Client,
    provider: &Provider,
    body: &Value,
    attempt: u32,
    stop: (&Halt, u64),
    on_heard: &mut impl FnMut(Heard),
) -> Tried {
    use futures_util::StreamExt;

    let key = provider.api_key.trim();
    let last = attempt >= MOST_RETRIES;
    let asked = Instant::now();
    let mut request = client.post(endpoint(&provider.base_url, "messages")).json(body);
    for (name, value) in headers(provider) {
        request = request.header(name, value);
    }
    let response = tokio::select! {
        biased;
        _ = stop.0.stopping(stop.1) => return Tried::Answered(Ok(Said { stopped: true, ..Said::default() })),
        sent = request.send() => match sent {
            Ok(response) => response,
            Err(err) if last || err.is_timeout() => {
                return Tried::Answered(Err(AskFailure::Other(words::unreachable(Service::Anthropic))));
            }
            Err(_) => return Tried::Again(backoff(attempt)),
        },
    };

    if !response.status().is_success() {
        let status = response.status().as_u16();
        let (should_retry, after_ms, after) = {
            let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
            (header("x-should-retry"), header("retry-after-ms"), header("retry-after"))
        };
        let said = tokio::select! {
            biased;
            _ = stop.0.stopping(stop.1) => return Tried::Answered(Ok(Said { stopped: true, ..Said::default() })),
            text = response.text() => text.unwrap_or_default(),
        };
        return match wait_before(attempt, after_ms.as_deref(), after.as_deref()) {
            Some(wait) if !last && retries(status, should_retry.as_deref(), &said) => Tried::Again(wait),
            _ => Tried::Answered(Err(refused(status, said, key))),
        };
    }

    let mut stream = response.bytes_stream();
    let mut lines = Lines::default();
    let mut reply = Reply::default();
    let mut first: Option<(Instant, First)> = None;
    let mut shown = false;
    let mut ended = false;
    while !ended {
        let next = tokio::select! {
            biased;
            _ = stop.0.stopping(stop.1) => return Tried::Answered(Ok(stopped(reply, asked, first, true))),
            chunk = stream.next() => chunk,
        };
        if stop.0.stopped(stop.1) {
            return Tried::Answered(Ok(stopped(reply, asked, first, true)));
        }
        let read = match next {
            Some(Ok(chunk)) => lines.push(&chunk),
            _ => {
                ended = true;
                lines.rest()
            }
        };
        for line in read {
            match parse_line(&line) {
                Event::Done => return Tried::Answered(finished(reply, asked, first)),
                Event::Failed { kind, body } => {
                    let status = status_of(&kind);
                    if !shown && !last && retries(status, None, &body) {
                        return Tried::Again(backoff(attempt));
                    }
                    return Tried::Answered(Err(refused(status, body, key)));
                }
                event => {
                    let kind = match &event {
                        Event::Text { .. } => Some(First::Text),
                        Event::Thinking { .. } => Some(First::Thinking),
                        Event::Input { .. } => Some(First::Call),
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        if first.is_none() {
                            first = Some((Instant::now(), kind));
                            on_heard(Heard::Began(kind));
                        }
                    }
                    if let Some(piece) = reply.take(event) {
                        shown = true;
                        on_heard(Heard::Piece(piece));
                    }
                }
            }
        }
    }

    Tried::Answered(match reply.dropped() {
        Some(note) => {
            on_heard(Heard::Piece(note));
            finished(reply, asked, first)
        }
        None => Err(AskFailure::Other(words::stopped_answering(Service::Anthropic))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::openai::Message;
    use crate::ai::provider::Wire;

    const KEY: &str = "sk-ant-api03-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";

    fn claude(model: &str) -> Provider {
        Provider {
            id: "anthropic".into(),
            name: "Anthropic".into(),
            wire: Wire::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            api_key: KEY.into(),
            model: model.into(),
            effort: None,
        }
    }

    fn picture(name: &str, body: &str) -> Attached {
        Attached { name: name.into(), kind: "image".into(), body: body.into(), bytes: body.len() }
    }

    fn sent(messages: &[Message]) -> Value {
        Value::Array(conversation(messages).1)
    }

    fn line(value: Value) -> String {
        format!("data: {value}")
    }

    #[test]
    fn the_address_gains_v1_messages_once() {
        for base in [
            "https://api.anthropic.com",
            "https://api.anthropic.com/",
            "https://api.anthropic.com/v1",
            "https://api.anthropic.com/v1/",
            "  https://api.anthropic.com  ",
        ] {
            assert_eq!(endpoint(base, "messages"), "https://api.anthropic.com/v1/messages", "{base:?}");
        }
        assert_eq!(endpoint("http://127.0.0.1:9/v1", "messages"), "http://127.0.0.1:9/v1/messages");
        assert_eq!(endpoint("https://api.anthropic.com/v1", "models?limit=1000"), "https://api.anthropic.com/v1/models?limit=1000");
    }

    #[test]
    fn the_key_goes_in_its_own_header_and_nowhere_else() {
        let headers = headers(&claude("claude-opus-5-5"));
        assert!(headers.contains(&("x-api-key".to_string(), KEY.to_string())));
        assert!(headers.contains(&("anthropic-version".to_string(), "2026-10-21".to_string())));
        assert!(!headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("authorization")));

        let keyless = Provider { api_key: "  ".into(), ..claude("claude-opus-5-5") };
        assert_eq!(super::headers(&keyless), vec![("anthropic-version".to_string(), VERSION.to_string())]);

        let posted = body(&claude("claude-opus-5-5"), &[Message::user("hello")], Offer::Tools);
        assert!(!posted.to_string().contains(KEY), "the key is in the body");
    }

    #[test]
    fn thinking_is_asked_only_of_models_that_take_it() {
        for model in [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
            "claude-mythos-5-2",
            "claude-mythos-preview",
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-opus-4-8",
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "Claude-Opus-5-5",
            "claude-nimbus-7",
        ] {
            assert!(thinks(model), "{model} should think");
        }
        for model in [
            "claude-opus-4-5-20251101",
            "claude-opus-4-5",
            "claude-haiku-4-5",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-5",
            "claude-opus-4-20250514",
            "claude-opus-4-1-20250805",
            "claude-3-7-sonnet-20250219",
            "gpt-6-luna",
            "",
        ] {
            assert!(!thinks(model), "{model} should not be asked to think");
        }

        let ask = [Message::user("hi")];
        for offer in [Offer::Tools, Offer::Withheld] {
            let thinking = body(&claude("claude-opus-5-5"), &ask, offer);
            assert_eq!(thinking["thinking"], json!({ "type": "adaptive", "display": "summarized" }), "{offer:?}");
            assert_eq!(thinking["output_config"], json!({ "effort": "medium" }), "{offer:?}");
        }
        let one_shot = body(&claude("claude-opus-5-5"), &ask, Offer::Nothing);
        assert!(one_shot.get("thinking").is_none() && one_shot.get("output_config").is_none());

        let plain = body(&claude("claude-haiku-4-5"), &ask, Offer::Tools);
        assert!(plain.get("thinking").is_none() && plain.get("output_config").is_none());
        let mut keys: Vec<&str> = plain.as_object().expect("an object").keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["max_tokens", "messages", "model", "stream", "tools"]);
        assert_eq!(plain["max_tokens"], 64_000);
        assert_eq!(plain["stream"], true);
        assert_eq!(plain["model"], "claude-haiku-4-5");
    }

    #[test]
    fn the_offer_decides_tools_and_tool_choice() {
        let ask = [Message::user("hi")];
        let offered = body(&claude("claude-opus-5-5"), &ask, Offer::Tools);
        assert_eq!(offered["tools"], crate::ai::tools::as_messages());
        assert!(offered.get("tool_choice").is_none());

        let withheld = body(&claude("claude-opus-5-5"), &ask, Offer::Withheld);
        assert_eq!(withheld["tools"], offered["tools"], "the last round keeps the very same tools");
        assert_eq!(withheld["thinking"], offered["thinking"], "and the very same thinking");
        assert_eq!(withheld["tool_choice"], json!({ "type": "none" }));

        let none = body(&claude("claude-opus-5-5"), &ask, Offer::Nothing);
        assert!(none.get("tools").is_none() && none.get("tool_choice").is_none());
    }

    #[test]
    fn leading_system_messages_become_the_system_field() {
        let messages = [
            Message::system("Fix the grammar."),
            Message::system("  Keep it short.  "),
            Message::user("their going home"),
        ];
        let posted = body(&claude("claude-opus-5-5"), &messages, Offer::Nothing);
        assert_eq!(posted["system"], "Fix the grammar.\n\nKeep it short.");
        assert_eq!(posted["messages"], json!([{ "role": "user", "content": [{ "type": "text", "text": "their going home" }] }]));

        let unsaid = body(&claude("claude-opus-5-5"), &[Message::user("hi")], Offer::Nothing);
        assert!(unsaid.get("system").is_none());

        let call = ToolCall {
            id: "toolu_1".into(),
            kind: "function".into(),
            function: Called { name: "search_flashrail".into(), arguments: r#"{"query":"notes"}"#.into() },
            extra_content: None,
        };
        let late = sent(&[
            Message::user("find my notes"),
            Message::calling("", vec![call]),
            Message::answered("toolu_1", r#"{"found":0,"results":[]}"#),
            Message::system("Answer now."),
        ]);
        assert_eq!(
            late[2]["content"],
            json!([
                { "type": "tool_result", "tool_use_id": "toolu_1", "content": r#"{"found":0,"results":[]}"# },
                { "type": "text", "text": "Answer now." },
            ])
        );
    }

    #[test]
    fn a_round_goes_back_as_it_arrived() {
        let replay = vec![
            json!({ "type": "thinking", "thinking": "Look it up.", "signature": "sig-1" }),
            json!({ "type": "text", "text": "Checking." }),
            json!({ "type": "tool_use", "id": "toolu_a", "name": "search_flashrail", "input": { "query": "notes" } }),
            json!({ "type": "tool_use", "id": "toolu_b", "name": "search_flashrail", "input": { "query": "" } }),
        ];
        let calls = vec![
            ToolCall {
                id: "toolu_a".into(),
                kind: "function".into(),
                function: Called { name: "search_flashrail".into(), arguments: r#"{"query":"notes"}"#.into() },
                extra_content: None,
            },
            ToolCall {
                id: "toolu_b".into(),
                kind: "function".into(),
                function: Called { name: "search_flashrail".into(), arguments: r#"{"query":""}"#.into() },
                extra_content: None,
            },
        ];
        let shaped = sent(&[
            Message::user("find my notes"),
            Message::calling("Checking.", calls).replaying(replay.clone()),
            Message::answered("toolu_a", r#"{"found":1,"results":[]}"#),
            Message::answered("toolu_b", r#"{"error":"Give it something to search for."}"#),
        ]);
        assert_eq!(shaped.as_array().map(Vec::len), Some(3));
        assert_eq!(shaped[1], json!({ "role": "assistant", "content": replay }));
        assert_eq!(
            shaped[2],
            json!({ "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "toolu_a", "content": r#"{"found":1,"results":[]}"# },
                { "type": "tool_result", "tool_use_id": "toolu_b", "content": r#"{"error":"Give it something to search for."}"#, "is_error": true },
            ] })
        );

        let rebuilt = sent(&[
            Message::user("find my notes"),
            Message::calling(
                "",
                vec![ToolCall {
                    id: "toolu_c".into(),
                    kind: "function".into(),
                    function: Called { name: "list_windows".into(), arguments: "not json".into() },
                    extra_content: None,
                }],
            ),
            Message::answered("toolu_c", "[]"),
        ]);
        assert_eq!(
            rebuilt[1]["content"],
            json!([{ "type": "tool_use", "id": "toolu_c", "name": "list_windows", "input": {} }])
        );
    }

    #[test]
    fn a_conversation_never_starts_with_the_assistant() {
        let shaped = sent(&[
            Message::assistant("an answer whose question was trimmed"),
            Message::user("first"),
            Message::assistant("   "),
            Message::user("second"),
        ]);
        assert_eq!(
            shaped,
            json!([{ "role": "user", "content": [
                { "type": "text", "text": "first" },
                { "type": "text", "text": "second" },
            ] }])
        );
    }

    #[test]
    fn pictures_and_text_files_are_shaped_for_claude() {
        let file = Attached { name: "notes.txt".into(), kind: "text".into(), body: "milk".into(), bytes: 4 };
        let shaped = sent(&[Message::with(
            "what is this",
            vec![
                picture("shot.png", "data:image/png;base64,AAAA"),
                picture("gone.png", ""),
                picture("photo.jpg", "data:IMAGE/JPEG;base64,BBBB"),
                file,
            ],
        )]);
        assert_eq!(
            shaped[0]["content"],
            json!([
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } },
                { "type": "text", "text": "[The picture gone.png was attached here and is no longer included.]" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/jpeg", "data": "BBBB" } },
                { "type": "text", "text": "what is this\n\n--- notes.txt ---\nmilk\n--- end of notes.txt ---" },
            ])
        );

        let only_a_picture = sent(&[Message::with("", vec![picture("shot.webp", "data:image/webp;base64,CCCC")])]);
        assert_eq!(only_a_picture[0]["content"].as_array().map(Vec::len), Some(1));

        let older = sent(&[Message::with("", vec![picture("scan.bmp", "data:image/bmp;base64,DDDD")])]);
        assert_eq!(
            older[0]["content"],
            json!([{ "type": "text", "text": "[The picture scan.bmp was attached here and is no longer included.]" }])
        );
    }

    #[test]
    fn each_event_line_is_read() {
        assert_eq!(
            parse_line(&line(json!({ "type": "message_start", "message": {
                "model": "claude-opus-5-5",
                "usage": { "input_tokens": 12, "cache_read_input_tokens": 3, "output_tokens": 1 },
            } }))),
            Event::Began {
                model: "claude-opus-5-5".into(),
                counts: Counts { input: Some(12), written: None, read: Some(3), output: Some(1) },
            }
        );
        let started = json!({ "type": "thinking", "thinking": "", "signature": "" });
        assert_eq!(
            parse_line(&line(json!({ "type": "content_block_start", "index": 0, "content_block": started.clone() }))),
            Event::Opened { at: 0, block: started }
        );
        let delta = |at: u64, delta: Value| line(json!({ "type": "content_block_delta", "index": at, "delta": delta }));
        assert_eq!(
            parse_line(&delta(1, json!({ "type": "text_delta", "text": "Hel" }))),
            Event::Text { at: 1, text: "Hel".into() }
        );
        assert_eq!(
            parse_line(&delta(0, json!({ "type": "thinking_delta", "thinking": "Hmm" }))),
            Event::Thinking { at: 0, text: "Hmm".into() }
        );
        assert_eq!(
            parse_line(&delta(0, json!({ "type": "signature_delta", "signature": "EqQB" }))),
            Event::Signed { at: 0, signature: "EqQB".into() }
        );
        assert_eq!(
            parse_line(&delta(2, json!({ "type": "input_json_delta", "partial_json": "{\"qu" }))),
            Event::Input { at: 2, json: "{\"qu".into() }
        );
        assert_eq!(
            parse_line(&format!("{}\r", delta(1, json!({ "type": "text_delta", "text": "lo" })))),
            Event::Text { at: 1, text: "lo".into() }
        );
        assert_eq!(parse_line(&delta(1, json!({ "type": "text_delta", "text": "" }))), Event::Ignored);
        assert_eq!(parse_line(&delta(2, json!({ "type": "input_json_delta", "partial_json": "" }))), Event::Ignored);
        assert_eq!(parse_line(&delta(1, json!({ "type": "citations_delta", "citation": {} }))), Event::Ignored);
        assert_eq!(
            parse_line(&line(json!({ "type": "message_delta",
                "delta": { "stop_reason": "refusal", "stop_details": { "type": "refusal", "category": "cyber" } },
                "usage": { "output_tokens": 40 } }))),
            Event::Ending {
                stop: Some("refusal".into()),
                category: Some("cyber".into()),
                counts: Counts { output: Some(40), ..Counts::default() },
            }
        );
        assert_eq!(parse_line(&line(json!({ "type": "message_stop" }))), Event::Done);
        let failed = json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } });
        assert_eq!(
            parse_line(&line(failed.clone())),
            Event::Failed { kind: "overloaded_error".into(), body: failed.to_string() }
        );
        for ignored in ["event: content_block_delta", "", ": a comment", "data: not json", "data: {\"type\":\"ping\"}"] {
            assert_eq!(parse_line(ignored), Event::Ignored, "{ignored:?}");
        }
    }

    #[test]
    fn a_reply_is_assembled_from_its_pieces() {
        let mut reply = Reply::default();
        let mut shown = Vec::new();
        let events = [
            Event::Began {
                model: "claude-opus-5-5".into(),
                counts: Counts { input: Some(100), written: Some(10), read: Some(5), output: Some(1) },
            },
            Event::Opened { at: 0, block: json!({ "type": "thinking", "thinking": "", "signature": "" }) },
            Event::Thinking { at: 0, text: "Look ".into() },
            Event::Thinking { at: 0, text: "it up.".into() },
            Event::Signed { at: 0, signature: "sig".into() },
            Event::Opened { at: 1, block: json!({ "type": "redacted_thinking", "data": "opaque" }) },
            Event::Opened { at: 2, block: json!({ "type": "text", "text": "" }) },
            Event::Text { at: 2, text: "Checking ".into() },
            Event::Text { at: 2, text: "now.".into() },
            Event::Opened { at: 3, block: json!({ "type": "tool_use", "id": "toolu_1", "name": "search_flashrail", "input": {} }) },
            Event::Input { at: 3, json: "{\"query\":".into() },
            Event::Input { at: 3, json: " \"notes\"}".into() },
            Event::Opened { at: 4, block: json!({ "type": "something_new", "x": 1 }) },
            Event::Ending { stop: Some("tool_use".into()), category: None, counts: Counts { output: Some(42), ..Counts::default() } },
            Event::Done,
        ];
        for event in events {
            if let Some(piece) = reply.take(event) {
                shown.push(piece);
            }
        }
        assert_eq!(
            shown,
            vec![
                Piece::Thinking("Look ".into()),
                Piece::Thinking("it up.".into()),
                Piece::Text("Checking ".into()),
                Piece::Text("now.".into()),
            ]
        );
        let said = reply.finish().expect("an answer");
        assert_eq!(said.text, "Checking now.");
        assert_eq!(said.thinking, "Look it up.");
        assert_eq!(said.model, "claude-opus-5-5");
        assert_eq!(said.usage, Some(Usage { input: 115, output: 42 }));
        assert_eq!(said.calls.len(), 1);
        assert_eq!(said.calls[0].id, "toolu_1");
        assert_eq!(said.calls[0].function.name, "search_flashrail");
        assert_eq!(serde_json::from_str::<Value>(&said.calls[0].function.arguments).ok(), Some(json!({ "query": "notes" })));
        assert_eq!(
            said.replay,
            vec![
                json!({ "type": "thinking", "thinking": "Look it up.", "signature": "sig" }),
                json!({ "type": "redacted_thinking", "data": "opaque" }),
                json!({ "type": "text", "text": "Checking now." }),
                json!({ "type": "tool_use", "id": "toolu_1", "name": "search_flashrail", "input": { "query": "notes" } }),
                json!({ "type": "something_new", "x": 1 }),
            ]
        );

        let mut quiet = Reply::default();
        quiet.take(Event::Ending { stop: Some("end_turn".into()), category: None, counts: Counts::default() });
        assert_eq!(quiet.finish().expect("an answer").usage, None);

        let mut bare = Reply::default();
        bare.take(Event::Opened { at: 0, block: json!({ "type": "tool_use", "id": "toolu_w", "name": "list_windows", "input": {} }) });
        bare.take(Event::Ending { stop: Some("tool_use".into()), category: None, counts: Counts::default() });
        let bare = bare.finish().expect("an answer");
        assert_eq!(bare.calls[0].function.arguments, "{}");
        assert_eq!(bare.replay, vec![json!({ "type": "tool_use", "id": "toolu_w", "name": "list_windows", "input": {} })]);

        let mut long = Reply::default();
        long.take(Event::Opened { at: 0, block: json!({ "type": "text", "text": "" }) });
        long.take(Event::Text { at: 0, text: "Step one".into() });
        long.take(Event::Opened { at: 1, block: json!({ "type": "tool_use", "id": "toolu_x", "name": "run_action", "input": {} }) });
        long.take(Event::Input { at: 1, json: "{\"act".into() });
        let note = long.take(Event::Ending { stop: Some("max_tokens".into()), category: None, counts: Counts::default() });
        assert_eq!(note, Some(Piece::Text(format!("\n\n{}", words::cut_short(Some("max_tokens"))))));
        let long = long.finish().expect("an answer");
        assert!(long.calls.is_empty(), "a call cut off part way is never run");
        assert_eq!(long.text, format!("Step one\n\n{}", words::cut_short(Some("max_tokens"))));

        let mut dropped = Reply::default();
        dropped.take(Event::Opened { at: 0, block: json!({ "type": "text", "text": "" }) });
        dropped.take(Event::Text { at: 0, text: "Half".into() });
        assert_eq!(dropped.dropped(), Some(Piece::Text(format!("\n\n{}", words::cut_short(None)))));
        assert!(Reply::default().dropped().is_none(), "nothing said is a failure, not an answer");

        let mut declined = Reply::default();
        declined.take(Event::Opened { at: 0, block: json!({ "type": "text", "text": "" }) });
        declined.take(Event::Text { at: 0, text: "Sure, here".into() });
        declined.take(Event::Ending { stop: Some("refusal".into()), category: Some("cyber".into()), counts: Counts::default() });
        assert_eq!(declined.finish().expect_err("declined"), AskFailure::Declined(words::declined(Some("cyber"))));
    }

    #[test]
    fn refusals_read_in_flashrail_words() {
        let service = Service::Anthropic;
        let body = |kind: &str, message: &str| {
            json!({ "type": "error", "error": { "type": kind, "message": message }, "request_id": "req_1" }).to_string()
        };
        let cap = json!({ "type": "error", "error": { "type": "rate_limit_error",
            "message": "You have reached your API usage limits", "details": { "error_code": SPEND_CAP } } })
        .to_string();
        let cases = [
            (401, body("authentication_error", &format!("invalid x-api-key {KEY}")), words::not_accepted(service)),
            (402, body("billing_error", "Your credit balance is too low"), words::no_credit(service)),
            (429, cap, words::spend_limit()),
            (529, body("overloaded_error", "Overloaded"), words::overloaded(service)),
            (500, body("overloaded_error", "Overloaded"), words::overloaded(service)),
            (429, body("rate_limit_error", "Too many requests"), words::rate_limited(service)),
            (403, body("permission_error", "Not allowed"), words::blocked(service, "Not allowed")),
            (404, body("not_found_error", "model: claude-opus-9"), words::unexpected(service, 404, "model: claude-opus-9")),
            (
                400,
                body("invalid_request_error", "Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."),
                words::no_credit(service),
            ),
            (400, body("invalid_request_error", &format!("bad {KEY}")), words::unexpected(service, 400, &format!("bad ···{}", &KEY[KEY.len() - 4..]))),
        ];
        for (status, said, expected) in cases {
            let read = sentence(status, &said, KEY);
            assert_eq!(read, expected, "{status} {said}");
            assert!(!read.contains(KEY), "the key was repeated: {read}");
        }
        assert_eq!(status_of("overloaded_error"), 529);
        assert_eq!(status_of("billing_error"), 402);
        assert_eq!(status_of("something_new"), 500);
    }

    #[test]
    fn retrying_follows_the_header_then_the_status() {
        let cap = json!({ "type": "error", "error": { "type": "rate_limit_error", "message": "limit",
            "details": { "error_code": SPEND_CAP } } })
        .to_string();
        for status in [408, 409, 429, 500, 502, 503, 504, 529] {
            assert!(retries(status, None, "{}"), "{status} is worth another try");
        }
        for status in [400, 401, 402, 403, 404, 413] {
            assert!(!retries(status, None, "{}"), "{status} is not");
        }
        assert!(!retries(429, None, &cap), "the monthly spend cap does not lift in seconds");
        assert!(retries(400, Some("true"), "{}"));
        assert!(!retries(529, Some(" False "), "{}"));
        assert!(retries(529, Some("maybe"), "{}"));

        assert_eq!(wait_before(0, Some("250"), Some("9")), Some(Duration::from_millis(250)));
        assert_eq!(wait_before(0, None, Some("2")), Some(Duration::from_secs(2)));
        assert_eq!(wait_before(0, None, Some("0")), Some(Duration::ZERO));
        assert_eq!(wait_before(0, None, Some("10")), Some(Duration::from_secs(10)));
        assert_eq!(wait_before(0, None, Some("11")), None, "a long wait is not sat through");
        assert_eq!(wait_before(0, Some("60000"), None), None);
        assert_eq!(wait_before(0, Some("1e300"), None), None, "a wait no clock can hold is too long, not a crash");
        assert_eq!(wait_before(0, None, Some("soon")), Some(Duration::from_millis(500)));
        assert_eq!(wait_before(1, None, None), Some(Duration::from_secs(1)));
        assert_eq!(backoff(2), Duration::from_secs(2));
        assert_eq!(backoff(9), Duration::from_secs(8));
    }

    #[test]
    fn a_wait_ends_when_the_question_is_stopped() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("a runtime");
        let began = Instant::now();
        assert!(runtime.block_on(waited_out(Duration::from_secs(30), &|| true)));
        assert!(began.elapsed() < Duration::from_secs(1));

        let asked = std::sync::atomic::AtomicU32::new(0);
        let give_up = || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 2;
        assert!(runtime.block_on(waited_out(Duration::from_secs(30), &give_up)));
        assert!(began.elapsed() < Duration::from_secs(2));

        assert!(!runtime.block_on(waited_out(Duration::from_millis(20), &|| false)));
    }
}
