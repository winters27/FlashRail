//! Conversations, and asking the next thing in one.
//!
//! Held here rather than in the window. The window is closed most of the time
//! and reloaded whenever the page does; a conversation that lived there would
//! be lost every time somebody pressed Escape, which is the opposite of what a
//! follow-up is for.
//!
//! ## One conversation per question asked from the root list
//!
//! Every press of Tab begins a new one. There used to be exactly one
//! conversation for the life of the process and every question joined it,
//! which is a mode the launcher carried between summons with nothing on screen
//! saying so. The one just left is offered back as a single row that expires,
//! so returning to it is something you choose rather than something that
//! happens to you.
//!
//! ## What goes over the wire
//!
//! The whole conversation, every time, because that is how these services
//! work: they hold no state and the context is the request. The exception is
//! Claude Code, which holds the session itself and is handed only the new
//! question plus the id of the session to continue. That session belongs to
//! the conversation, so a new one cannot continue the old one's.
//!
//! ## Why the answer arrives as events
//!
//! A launcher that shows nothing for four seconds and then a paragraph feels
//! broken even when it is not. Each piece is emitted as it arrives and the
//! window appends it, so the first words are on screen while the rest is still
//! being written.

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::approval::{Halt, StopReason};
use super::catalog::effort::Effort;
use super::openai::{Attached, Message, Part, Usage};
use super::provider::{Provider, Wire};

/// Who answers a conversation: a configured provider and one of its models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answerer {
    pub provider: String,
    pub model: String,
    /// How long this conversation asks its model to think; `None` sends nothing, the model's usual.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::catalog::effort::lenient")]
    pub effort: Option<super::catalog::effort::Effort>,
}

/// One tool being used, as the window draws it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// The call's own id, which its result is labelled with.
    pub id: String,
    pub tool: String,
    /// What it is being used on. Empty when the tool takes no arguments.
    pub subject: String,
}

/// One tool finished, and whether it managed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Used {
    pub id: String,
    pub ok: bool,
}

/// What a turn cost, said once it is over.
///
/// Every field can be missing: a local model names no cost, a service that
/// was not asked names no usage, and the turn is no less finished for it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    /// Which model actually answered. Empty when the service did not say.
    pub model: String,
    pub usage: Option<Usage>,
    pub duration_ms: u64,
    /// From the first piece to the last, over every request in the turn.
    /// Zero when the transport could not say. What a local model's speed is
    /// read from, since the wait before the first piece is the prompt being
    /// read rather than the answer being written.
    pub generating_ms: u64,
    /// In dollars. Named by Claude Code and OpenRouter; worked out from the
    /// published rate for everybody else with a known model, and absent for
    /// a model on this machine or one nobody has priced.
    pub cost: Option<f64>,
    /// The conversation's running total once this turn is counted in.
    pub spent: Spent,
    /// Who pays for this answer. Not sent to the window.
    #[serde(skip)]
    pub billed: Billed,
}

/// Who pays for an answer, decided after it is priced (4.9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Billed {
    #[default]
    Yes,
    Free,
    FreePlan,
    Maybe,
    Included,
}

/// What a conversation has cost so far.
///
/// Kept with the conversation rather than added up by the window, so a
/// reopened conversation still knows and two windows drawing it agree. Every
/// answer is counted; what could not be priced is counted as tokens alone and
/// said so, because a total that quietly left a turn out would read as
/// smaller than the bill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Spent {
    pub input: u64,
    pub output: u64,
    /// Dollars over the answers that could be priced. Absent until one could.
    pub cost: Option<f64>,
    /// Answers whose tokens were counted but which no rate was known for.
    pub unpriced: u32,
    /// Output tokens a second over the last answer, when it could be timed.
    /// The number a model on this machine is judged by.
    pub rate: Option<f64>,
    /// How many answers this counts.
    pub answers: u32,
    /// Every timed millisecond, so a total can also say its mean speed.
    pub generating_ms: u64,
    /// Answers that cost nothing: a local model or a zero-priced one.
    #[serde(skip_serializing_if = "is_zero")]
    pub free: u32,
    /// Answers on Google's free plan.
    #[serde(skip_serializing_if = "is_zero")]
    pub free_plan: u32,
    /// Answers included in a Claude plan.
    #[serde(skip_serializing_if = "is_zero")]
    pub included: u32,
    /// Dollars these answers would cost if the Google account is billed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maybe: Option<f64>,
    /// Dollars the included answers would have cost at API prices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worth: Option<f64>,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl Spent {
    /// Counts one more answer in.
    pub fn add(&mut self, finished: &Finished) {
        self.answers += 1;
        self.generating_ms += finished.generating_ms;

        let unpriced = finished.usage.is_some() && finished.cost.is_none();
        match finished.billed {
            Billed::Yes => {
                if let Some(cost) = finished.cost {
                    self.cost = Some(self.cost.unwrap_or(0.0) + cost);
                }
                if unpriced {
                    self.unpriced += 1;
                }
            }
            Billed::Free => self.free += 1,
            Billed::FreePlan => self.free_plan += 1,
            Billed::Maybe => {
                if let Some(cost) = finished.cost {
                    self.maybe = Some(self.maybe.unwrap_or(0.0) + cost);
                }
                if unpriced {
                    self.unpriced += 1;
                }
            }
            Billed::Included => {
                self.included += 1;
                if let Some(cost) = finished.cost {
                    self.worth = Some(self.worth.unwrap_or(0.0) + cost);
                }
            }
        }

        match finished.usage {
            Some(usage) => {
                self.input += usage.input;
                self.output += usage.output;
                self.rate = (finished.generating_ms > 0 && usage.output > 0)
                    .then(|| usage.output as f64 * 1000.0 / finished.generating_ms as f64);
            }
            // Nothing to time it by, and the last rate is not this one.
            None => self.rate = None,
        }
    }

    /// Adds another total into this one, for summing days into a month.
    ///
    /// The rate is the other's when it has one, so summing in date order
    /// leaves the newest day's speed, which is the one worth showing.
    pub fn merge(&mut self, other: &Spent) {
        self.input += other.input;
        self.output += other.output;
        self.unpriced += other.unpriced;
        self.answers += other.answers;
        self.generating_ms += other.generating_ms;
        if let Some(cost) = other.cost {
            self.cost = Some(self.cost.unwrap_or(0.0) + cost);
        }
        self.free += other.free;
        self.free_plan += other.free_plan;
        self.included += other.included;
        if let Some(maybe) = other.maybe {
            self.maybe = Some(self.maybe.unwrap_or(0.0) + maybe);
        }
        if let Some(worth) = other.worth {
            self.worth = Some(self.worth.unwrap_or(0.0) + worth);
        }
        if other.rate.is_some() {
            self.rate = other.rate;
        }
    }
}

/// Prices a turn the service did not price.
///
/// A model on this machine costs nothing, whatever it is called: somebody
/// running gpt-oss under Ollama is not paying OpenAI for it. Everybody else
/// is priced from the model that answered, or the one asked for when the
/// service did not say which.
pub fn price(finished: &mut Finished, asked_for: &str, local: bool) {
    if local || finished.cost.is_some() {
        return;
    }

    let Some(usage) = finished.usage else {
        return;
    };

    let model = if finished.model.is_empty() {
        asked_for
    } else {
        &finished.model
    };

    finished.cost = price_at(super::pricing::rate_for(model), usage);
}

/// What `usage` costs at `rate`, in dollars; nothing without a rate.
pub fn price_at(rate: Option<super::pricing::Rate>, usage: Usage) -> Option<f64> {
    let rate = rate?;
    Some((usage.input as f64 * rate.input + usage.output as f64 * rate.output) / 1_000_000.0)
}

/// One exchange, as the window draws it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    /// `user` or `assistant`.
    pub role: String,
    pub text: String,
    /// What was handed over with it, so a reopened conversation still shows
    /// the picture that was asked about rather than a question with no
    /// subject.
    pub attachments: Vec<Attached>,
    /// How an answer came about, in order. Empty on a question.
    pub parts: Vec<Part>,
}

/// How much thinking is kept with one answer, in characters.
///
/// Some models think for pages before answering a question about the
/// clipboard. The window shows it folded and the file holds it forever, so
/// the first few thousand characters are the part worth keeping: enough to
/// see what it was weighing, not the whole of it.
const KEEP_THINKING: usize = 4 * 1024;

/// How many parts one answer keeps.
///
/// A loop bounded at six rounds cannot produce this many, so it is a bound on
/// a mistake rather than a target. Steps go first; the words never do.
const KEEP_PARTS: usize = 64;

/// One thing that happened on the way to an answer, as the loop saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    Text(String),
    Thinking(String),
    Using(Step),
    Used(Used),
}

/// What one turn has recorded so far.
///
/// Both transports record through this, so an answer is the same shape
/// whichever way it came and the window learns nothing about which it was.
/// Recording and telling the window are separate so the recording can be
/// proved without a window to tell.
#[derive(Debug, Default)]
pub struct Telling {
    pub parts: Vec<Part>,
    /// Every word, in one string, which is what the conversation keeps as
    /// the message and what a follow-up is answered from.
    pub whole: String,
    /// When the thinking part now being written began, so it can be stamped
    /// with how long it took once something else follows.
    thinking_began: Option<Instant>,
}

impl Telling {
    pub fn record(&mut self, told: Told) {
        match told {
            Told::Text(piece) => {
                self.whole.push_str(&piece);
                self.close_thinking();
                match self.parts.last_mut() {
                    Some(Part::Text { text }) => text.push_str(&piece),
                    // Whitespace on its own starts nothing. A model that
                    // sends a newline between two tool calls would otherwise
                    // leave an empty paragraph between two steps.
                    _ if piece.trim().is_empty() => {}
                    _ => self.parts.push(Part::Text { text: piece }),
                }
            }
            Told::Thinking(piece) => match self.parts.last_mut() {
                Some(Part::Thinking { text, .. }) => {
                    let room = KEEP_THINKING.saturating_sub(text.len());
                    text.push_str(&piece[..cut_at(&piece, room)]);
                }
                _ => {
                    self.thinking_began = Some(Instant::now());
                    let kept = &piece[..cut_at(&piece, KEEP_THINKING)];
                    self.parts.push(Part::Thinking {
                        text: kept.to_string(),
                        ms: None,
                    });
                }
            },
            Told::Using(step) => {
                self.close_thinking();
                self.parts.push(Part::Step {
                    id: step.id,
                    tool: step.tool,
                    subject: step.subject,
                    ok: None,
                });
                self.bound();
            }
            Told::Used(used) => {
                for part in self.parts.iter_mut().rev() {
                    if let Part::Step { id, ok, .. } = part {
                        if *id == used.id {
                            *ok = Some(used.ok);
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Records thinking a service did without streaming it: an empty thinking part of `ms`, before
    /// the words of the request now being answered.
    pub fn thought_silently(&mut self, ms: u64) {
        let after_steps = self
            .parts
            .iter()
            .rposition(|part| matches!(part, Part::Step { .. }))
            .map_or(0, |at| at + 1);
        let at = self.parts[after_steps..]
            .iter()
            .position(|part| matches!(part, Part::Text { .. }))
            .map_or(self.parts.len(), |at| after_steps + at);
        self.parts.insert(at, Part::Thinking { text: String::new(), ms: Some(ms) });
        self.bound();
    }

    /// Stamps the thinking part being written with how long it took.
    fn close_thinking(&mut self) {
        let Some(began) = self.thinking_began.take() else {
            return;
        };
        if let Some(Part::Thinking { ms, .. }) = self.parts.last_mut() {
            *ms = Some(began.elapsed().as_millis() as u64);
        }
    }

    /// Drops the oldest steps once there are too many parts. Words stay.
    fn bound(&mut self) {
        while self.parts.len() > KEEP_PARTS {
            let Some(at) = self
                .parts
                .iter()
                .position(|part| matches!(part, Part::Step { .. }))
            else {
                return;
            };
            self.parts.remove(at);
        }
    }

    pub fn finish(mut self) -> Vec<Part> {
        self.close_thinking();
        self.parts
    }
}

/// The largest byte index at or below `most` that is a character boundary.
fn cut_at(text: &str, most: usize) -> usize {
    let mut at = most.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Records one thing and tells the window about it.
fn tell(core: &'static crate::core::Core, telling: &mut Telling, told: Told) {
    let bus = &core.bus;
    match &told {
        Told::Text(piece) => bus.publish::<AiSaid>(piece.clone()),
        Told::Thinking(piece) => bus.publish::<AiThinking>(piece.clone()),
        Told::Using(step) => bus.publish::<AiUsing>(step.clone()),
        Told::Used(used) => bus.publish::<AiUsed>(used.clone()),
    }
    telling.record(told);
}

/// What one turn produced, whichever way it came.
struct Answer {
    text: String,
    parts: Vec<Part>,
    finished: Finished,
    stopped: bool,
}

/// How long the offer to go back to a conversation lasts, in seconds.
///
/// Long enough that stepping out to check something is not punished, short
/// enough that it is not permanent furniture in the root list. It is the only
/// row there that is about where you were rather than about what exists, and a
/// row like that has to expire by itself or it becomes something to dismiss.
const KEEP_OFFERING: i64 = 10 * 60;

/// How many finished conversations are kept.
///
/// Written to disk now that there is a list somebody can open, resume from and
/// delete out of. Bounded because the file is read whole at startup and because
/// nobody scrolls past fifty of anything.
const KEEP_PAST: usize = 50;

/// How many messages of one conversation are kept.
///
/// Twenty exchanges, which is far more than anybody has with a launcher and
/// still a bound. Without one a conversation somebody keeps returning to grows
/// for as long as Flashrail runs, is held in memory in full, is written to disk in
/// full, and is **cloned in full for every question asked**, because the whole
/// history is what a service is sent.
const KEEP_TURNS: usize = 40;

/// How many bytes of attached pictures are carried forward.
///
/// An attachment is a data URI, so a screenshot handed over is a couple of
/// megabytes of base64 sitting in the message it came with. A few of those and
/// the conversation is larger than everything else Flashrail holds put together.
///
/// The newest are kept, because a follow-up is nearly always about the picture
/// just handed over, and the ones that fall out of the budget keep their name
/// and their size so the chip still reads correctly. What is dropped is the
/// body, which is the part that is large.
const KEEP_ATTACHED_BYTES: usize = 4 * 1024 * 1024;

/// Bounds one conversation, in place.
///
/// Its own function so the rule can be stated in a test rather than reasoned
/// about: this runs after every message, and getting it wrong either loses
/// what somebody said or keeps everything, and both are quiet.
fn trim(messages: &mut Vec<Message>) {
    /*
     * The system message stays wherever it is.
     *
     * It is the instructions, not a turn, and dropping it because it happens
     * to be oldest would change how the model answers halfway through a
     * conversation, which is the sort of thing that reads as the model
     * getting worse the longer you talk to it.
     */
    if messages.len() > KEEP_TURNS {
        let over = messages.len() - KEEP_TURNS;
        let mut dropped = 0;

        messages.retain(|message| {
            if dropped >= over || message.role == "system" {
                return true;
            }

            dropped += 1;
            false
        });
    }

    // Then the attachment bodies, newest first until the budget is spent.
    let asking = messages.last().filter(|message| message.role == "user").map(|_| messages.len() - 1);
    let mut spent = 0usize;

    for (at, message) in messages.iter_mut().enumerate().rev() {
        for attached in message.attachments.iter_mut() {
            if attached.body.is_empty() {
                continue;
            }

            spent += if attached.is_image() { attached.bytes } else { attached.body.len() };

            if spent > KEEP_ATTACHED_BYTES && Some(at) != asking {
                // The name and the size stay, so the chip that names it still
                // reads correctly. The body is what was large.
                attached.body.clear();
            }
        }
    }
}

/// Keeps every pinned conversation and the first [`KEEP_PAST`] of the rest, in order.
fn keep_newest(past: &mut Vec<Conversation>) {
    let mut unpinned = 0;
    past.retain(|one| {
        if one.pinned {
            return true;
        }
        unpinned += 1;
        unpinned <= KEEP_PAST
    });
}

/// Where they are kept.
///
/// Plain JSON beside the rest of Flashrail's own files, which is what the clipboard
/// and the dictation transcripts already are. Anything said to a model on this
/// machine is readable by anything running as this user, and the honest place
/// to say so is the settings window rather than an encryption scheme that only
/// looks like it helps.
const FILE: &str = "conversations.json";

/// Where a file that could not be read is put instead of being lost.
///
/// Loading tolerates a file it cannot parse, which is right: refusing to start
/// because of one bad byte helps nobody. But saving then wrote what was in
/// memory over the top, and for a failed load that is nothing at all, so one
/// unreadable byte silently replaced every conversation with an empty list.
/// Moving it aside means the next save writes a clean file and what could not
/// be read is still on disk to look at.
///
/// Named by `json_store`, which puts every store's aside file beside the
/// original under the same rule, so there is one place to look rather than one
/// convention per store. Only the test that proves it needs the name; nothing
/// in the store writes it any more.
#[cfg(test)]
const BROKEN: &str = "conversations.json.broken";

/// How the file is kept. See `json_store` for what each part buys.
///
/// Compact, because nobody reads a transcript in a text editor and the
/// indentation would be most of the bytes.
///
/// The gain that matters here is `load_list`. `Conversation` has required
/// fields, so a single entry serde could not read failed the whole file and
/// took every other conversation with it; now that one is dropped and named in
/// the log and the rest survive. The staged write is the other: this was
/// written in place, so being killed mid-save left a truncated file that reads
/// as no history at all.
const SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Around,
    layout: crate::json_store::Layout::Compact,
    unreadable: crate::json_store::Unreadable::KeepAside,
    what: "conversations",
};

/// The one report about conversations not being saved, named once so the save
/// that works withdraws the one that did not.
const TROUBLE: &str = "conversations";

/// The longest a question may be before it is shortened into a name.
const TITLE: usize = 80;

/// One conversation, from its first question until another is begun.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    /// Unique across restarts: new ids are minted past the largest saved one.
    pub id: String,
    /// The first question, which is what it is called.
    pub title: String,
    /// When it was last spoken to.
    pub last: i64,
    messages: Vec<Message>,
    /// What it has cost so far. A file from before this was counted reads
    /// as nothing spent, which is the only honest number for it.
    #[serde(default)]
    spent: Spent,
    /// Claude Code's own session, when that is who is answering.
    ///
    /// Not written out. A session id belongs to a running CLI and means
    /// nothing after a restart; keeping one would make the first follow-up
    /// after reopening Flashrail fail with somebody else's error about a session
    /// that is not there.
    #[serde(skip)]
    session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answerer: Option<Answerer>,
    #[serde(skip)]
    session_cost: f64,
    /// Kept at the top of the list and outside the cap on how many are kept.
    #[serde(default, skip_serializing_if = "is_false")]
    pinned: bool,
    /// Named by the person, so editing the first question leaves the title alone.
    #[serde(default, skip_serializing_if = "is_false")]
    named: bool,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

impl Conversation {
    /// How many answers it holds, which is what makes it worth going back to.
    fn replies(&self) -> usize {
        self.messages
            .iter()
            .filter(|message| message.role == "assistant")
            .count()
    }
}

/// One conversation, as the list of them needs to draw it.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub replies: usize,
    /// Seconds since it was last spoken to.
    pub age: i64,
    /// Whether this is the one currently open.
    pub open: bool,
    /// Who answers it and how that stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub who: Option<super::catalog::Who>,
    /// Listed first and never dropped by the cap.
    pub pinned: bool,
}

/// Which day a conversation was last spoken to, as the list of them groups it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Day {
    Today,
    Yesterday,
    Earlier,
}

impl Day {
    /// The calendar day of `at`, against `midnight`, the start of today on this machine's
    /// clock, both in seconds since the Unix epoch. Something asked at 23:50 is yesterday's ten
    /// minutes later, however few hours ago that was.
    pub fn of(at: i64, midnight: i64) -> Day {
        if at >= midnight {
            Day::Today
        } else if at >= midnight - 86_400 {
            Day::Yesterday
        } else {
            Day::Earlier
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Day::Today => "Today",
            Day::Yesterday => "Yesterday",
            Day::Earlier => "Earlier",
        }
    }
}

/// The start of today on this machine's clock, in seconds since the Unix epoch.
pub fn local_midnight() -> i64 {
    use chrono::Timelike;
    let now = chrono::Local::now();
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|start| start.and_local_timezone(chrono::Local).earliest())
        .map(|start| start.timestamp())
        .unwrap_or_else(|| now.timestamp() - i64::from(now.num_seconds_from_midnight()))
}

/// A conversation offered back, as the root list needs to draw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    pub title: String,
    /// So the row can say more than what was asked.
    pub replies: usize,
    /// Seconds since it was last spoken to.
    pub age: i64,
}

/// Every conversation, as managed state rather than a static.
#[derive(Default)]
pub struct Chat {
    held: Mutex<Held>,
    /// Whether what is on disk has been read.
    ///
    /// Nothing is written until it has. Saving is writing what is in memory
    /// over the file, and before a load there is nothing in memory: one save
    /// that got in first would replace every conversation with an empty list,
    /// and nothing about that failure looks like a failure.
    read_the_file: std::sync::atomic::AtomicBool,
    /// Held by the one turn running, and by anything that changes which conversation is open.
    pub gate: tokio::sync::Mutex<()>,
    turns: Mutex<Turns>,
}

const KEEP_CANCELLED: usize = 64;

/// Which turn holds the gate, which wait for it, and which tokens were stopped before taking it.
#[derive(Default)]
struct Turns {
    running: Option<u64>,
    waiting: HashSet<u64>,
    cancelled: BTreeSet<u64>,
}

static NEXT_TURN: AtomicU64 = AtomicU64::new(1);

/// A token no other turn in this process has, for a view to name the turn it starts.
pub fn turn_token() -> u64 {
    NEXT_TURN.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
struct Held {
    /// The one being had. `None` before the first question of the run, and
    /// again after starting a fresh one from inside a conversation.
    open: Option<Conversation>,
    /// Finished ones, newest first.
    past: Vec<Conversation>,
    /// Counts conversations, so two begun in the same second differ.
    begun: u64,
    asking: Option<String>,
}

impl Held {
    fn file_the_open_one(&mut self) {
        if let Some(finished) = self.open.take() {
            self.past.insert(0, finished);
            keep_newest(&mut self.past);
        }
    }

    fn open_a_new_one(&mut self, title: &str, now: i64) {
        self.begun += 1;
        self.open = Some(Conversation {
            id: format!("chat:{}", self.begun),
            title: shorten(title),
            last: now,
            messages: Vec::new(),
            spent: Spent::default(),
            session: None,
            answerer: None,
            session_cost: 0.0,
            pinned: false,
            named: false,
        });
    }

    fn find(&mut self, id: &str) -> Option<&mut Conversation> {
        self.open.iter_mut().chain(self.past.iter_mut()).find(|one| one.id == id)
    }
}

impl Chat {
    pub fn new() -> Self {
        Self::default()
    }

    /// Begins a new conversation, filing whatever was open.
    ///
    /// Every press of Tab lands here.
    pub fn begin(&self, question: &str, now: i64) {
        if let Ok(mut held) = self.held.lock() {
            held.file_the_open_one();
            held.open_a_new_one(question, now);
        }
    }

    /// Files the open one without beginning another.
    ///
    /// What the key for a fresh conversation does from inside one: the next
    /// question begins its own, and the one just left is still offered back.
    pub fn set_aside(&self) {
        if let Ok(mut held) = self.held.lock() {
            held.file_the_open_one();
        }
    }

    /// Reopens one, wherever it currently is.
    ///
    /// Answering `true` for the one already open is not a special case worth
    /// avoiding: the row offering it does not know which it is, and neither
    /// should the window that pressed it.
    pub fn resume(&self, id: &str, now: i64) -> bool {
        let Ok(mut held) = self.held.lock() else {
            return false;
        };

        if held.open.as_ref().is_some_and(|open| open.id == id) {
            return true;
        }

        let Some(at) = held.past.iter().position(|past| past.id == id) else {
            return false;
        };

        // Taken out before the open one is filed, and that order is the whole
        // of it. Filing first pushes a conversation onto the front of the same
        // list, which shifts every index in it, so the position found a moment
        // earlier then names the wrong one. Taking it out first also means the
        // failure above changes nothing.
        let mut found = held.past.remove(at);
        held.file_the_open_one();

        found.last = now;
        held.open = Some(found);
        true
    }

    /// The conversation worth offering to go back to, if there is one.
    ///
    /// The most recently spoken to, open or filed, because the root list is
    /// only ever drawn when nobody is looking at a conversation. One with no
    /// answer in it is not offered: a question that failed is not a place to
    /// return to.
    pub fn offer(&self, now: i64) -> Option<Offer> {
        let held = self.held.lock().ok()?;

        // Ranked by when it was last spoken to, and then by whether it is the
        // open one. The tiebreak is not decoration: two conversations in the
        // same second is ordinary, and without it the older of the two wins,
        // which offers a way back to the one before the one you were just in.
        held.past
            .iter()
            .map(|conversation| (conversation, 0u8))
            .chain(held.open.iter().map(|conversation| (conversation, 1u8)))
            .filter(|(conversation, _)| conversation.replies() > 0)
            .max_by_key(|(conversation, open)| (conversation.last, *open))
            .map(|(conversation, _)| conversation)
            .filter(|conversation| now.saturating_sub(conversation.last) <= KEEP_OFFERING)
            .map(|conversation| Offer {
                id: conversation.id.clone(),
                title: conversation.title.clone(),
                replies: conversation.replies(),
                age: now.saturating_sub(conversation.last).max(0),
            })
    }

    /// Everything said in the open one, for a window that has just opened.
    pub fn transcript(&self) -> Vec<Turn> {
        let Ok(held) = self.held.lock() else {
            return Vec::new();
        };

        held.open.as_ref().map(turns_of).unwrap_or_default()
    }

    /// Every conversation, newest first.
    ///
    /// The open one included, marked as open. A list that hid it would be
    /// missing the one somebody is most likely to be looking for, and the mark
    /// is what stops the row offering to resume something already resumed.
    pub fn summaries(&self, now: i64) -> Vec<Summary> {
        let Ok(held) = self.held.lock() else {
            return Vec::new();
        };

        let mut all: Vec<Summary> = held
            .open
            .iter()
            .map(|one| (one, true))
            .chain(held.past.iter().map(|one| (one, false)))
            .map(|(one, open)| Summary {
                id: one.id.clone(),
                title: one.title.clone(),
                replies: one.replies(),
                age: now.saturating_sub(one.last).max(0),
                open,
                who: None,
                pinned: one.pinned,
            })
            .collect();

        all.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(a.age.cmp(&b.age)));
        all
    }

    /// Everything said in one conversation, open or filed, with what it has cost.
    pub fn transcript_of(&self, id: &str) -> Option<(Vec<Turn>, Spent)> {
        let mut held = self.held.lock().ok()?;
        let found = held.find(id)?;
        Some((turns_of(found), found.spent))
    }

    /// The open conversation's id, what was said in it and what it has cost, read in one lock.
    pub fn opened(&self) -> (Option<String>, Vec<Turn>, Spent) {
        let Ok(held) = self.held.lock() else {
            return (None, Vec::new(), Spent::default());
        };
        match held.open.as_ref() {
            Some(open) => (Some(open.id.clone()), turns_of(open), open.spent),
            None => (None, Vec::new(), Spent::default()),
        }
    }

    /// Names one; false when it is not here.
    pub fn rename(&self, id: &str, title: &str) -> bool {
        let Ok(mut held) = self.held.lock() else {
            return false;
        };
        let Some(found) = held.find(id) else {
            return false;
        };
        found.title = title.to_string();
        found.named = true;
        true
    }

    /// Pins or unpins one; false when it is not here.
    pub fn pin(&self, id: &str, pinned: bool) -> bool {
        let Ok(mut held) = self.held.lock() else {
            return false;
        };
        let Some(found) = held.find(id) else {
            return false;
        };
        found.pinned = pinned;
        true
    }

    /// One conversation as Markdown: its title, then each question and answer (D-B12).
    pub fn export(&self, id: &str) -> Option<String> {
        let mut held = self.held.lock().ok()?;
        let found = held.find(id)?;
        let mut blocks = vec![format!("# {}", found.title)];
        for message in &found.messages {
            match message.role.as_str() {
                "user" => {
                    let mut block = format!("**You:** {}", message.content.trim());
                    if !message.attachments.is_empty() {
                        let names: Vec<&str> = message.attachments.iter().map(|one| one.name.as_str()).collect();
                        block.push_str(&format!("\n_Attached: {}_", names.join(", ")));
                    }
                    blocks.push(block);
                }
                "assistant" => blocks.push(format!("**AI:** {}", message.content.trim())),
                _ => {}
            }
        }
        Some(blocks.join("\n\n"))
    }

    /// The text of the `from_last`-th question counted back from the last one (0 is the last).
    pub fn asked_from_last(&self, id: &str, from_last: usize) -> Option<String> {
        let mut held = self.held.lock().ok()?;
        let found = held.find(id)?;
        let at = question_from_last(&found.messages, from_last)?;
        Some(found.messages[at].content.clone())
    }

    /// Whether a conversation with this id is here, open or filed.
    pub fn holds(&self, id: &str) -> bool {
        self.held.lock().ok().is_some_and(|mut held| held.find(id).is_some())
    }

    /// Notes a command waiting for the gate with `token`.
    pub(crate) fn waits(&self, token: u64) {
        self.turns.lock().unwrap_or_else(|p| p.into_inner()).waiting.insert(token);
    }

    /// Gives the gate's turn to `token`, marking the halt in the same step; `None` when that token
    /// was stopped while it waited.
    pub(crate) fn takes_turn(&self, token: u64, mark: impl FnOnce() -> u64) -> Option<u64> {
        let mut turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
        turns.waiting.remove(&token);
        if turns.cancelled.remove(&token) {
            return None;
        }
        turns.running = Some(token);
        Some(mark())
    }

    /// The turn of `token` is over.
    pub(crate) fn turn_over(&self, token: u64) {
        let mut turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
        turns.cancelled.remove(&token);
        if turns.running == Some(token) {
            turns.running = None;
        }
    }

    /// Stops the turn of `token`: true when it is the one running, which `stop` is then called for
    /// in the same step; otherwise remembered so a command with `token` gives up when it reaches
    /// the gate.
    pub(crate) fn stop_turn(&self, token: u64, stop: impl FnOnce()) -> bool {
        let mut turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
        if turns.running == Some(token) {
            stop();
            return true;
        }
        turns.cancelled.insert(token);
        while turns.cancelled.len() > KEEP_CANCELLED {
            turns.cancelled.pop_first();
        }
        false
    }

    /// What was said in one, whichever one it is, as plain text.
    ///
    /// For the action that copies a conversation. `transcript` reads only the
    /// open one, because that is what the view showing it needs; this one is
    /// asked about a row in the list of past conversations, and that row is
    /// usually not the open one.
    ///
    /// Roles are written out rather than left implicit. A transcript pasted
    /// somewhere else has lost the layout that told the two speakers apart,
    /// and a wall of alternating paragraphs with nothing saying who said what
    /// is not worth pasting.
    pub fn said_in(&self, id: &str) -> Option<String> {
        let held = self.held.lock().ok()?;

        let found = held
            .open
            .iter()
            .chain(held.past.iter())
            .find(|one| one.id == id)?;

        let said = found
            .messages
            .iter()
            .filter(|message| message.role != "system")
            .map(|message| {
                let who = if message.role == "user" {
                    "You"
                } else {
                    "Flashrail"
                };
                format!("{who}: {}", message.content.trim())
            })
            .collect::<Vec<_>>()
            .join(
                "

",
            );

        Some(said)
    }

    /// Forgets one, wherever it is.
    pub fn forget(&self, id: &str) -> bool {
        let Ok(mut held) = self.held.lock() else {
            return false;
        };

        if held.open.as_ref().is_some_and(|open| open.id == id) {
            held.open = None;
            return true;
        }

        let before = held.past.len();
        held.past.retain(|past| past.id != id);
        held.past.len() != before
    }

    /// Forgets all of them.
    pub fn clear(&self) {
        if let Ok(mut held) = self.held.lock() {
            held.open = None;
            held.past.clear();
        }
    }

    /// Reads what was said before Flashrail was last closed.
    ///
    /// Nothing is opened: a conversation from yesterday is somewhere to go
    /// back to, not somewhere to be when the launcher appears.
    pub fn load(&self, dir: &std::path::Path) {
        // Nothing there is a thing that was read: an empty history is the
        // ordinary state of a machine nobody has asked anything on yet, and a
        // file that could not be read has been moved aside by the time this
        // returns, so a fresh file destroys nothing either way.
        let saved: Vec<Conversation> = crate::json_store::load_list(&dir.join(FILE), &SCHEMA);

        if let Ok(mut held) = self.held.lock() {
            let mut past = saved;
            keep_newest(&mut past);
            let mut begun = past
                .iter()
                .filter_map(|one| one.id.strip_prefix("chat:")?.parse::<u64>().ok())
                .max()
                .unwrap_or(0);
            let mut seen = HashSet::new();
            for one in &mut past {
                if !seen.insert(one.id.clone()) {
                    begun += 1;
                    one.id = format!("chat:{begun}");
                    seen.insert(one.id.clone());
                }
            }
            held.past = past;
            held.begun = begun;
        }

        self.read_the_file
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Writes them out.
    ///
    /// Called after anything that changes them rather than on a timer. There
    /// are at most fifty and the whole file is a few kilobytes, so this costs
    /// less than deciding when to do it would.
    /// Writes them out, and says whether it worked.
    ///
    /// Separate from `save` so the behaviour can be tested against a temporary
    /// directory without standing up an application to report to, which is
    /// rule 20: the brain is testable without the frontend.
    pub fn write_to(&self, dir: &std::path::Path) -> Result<(), String> {
        // Never over a file nobody read. See the field this reads. Not a
        // failure to report: refusing to write is the correct outcome here,
        // and the load that did not happen is what would be worth knowing.
        if !self
            .read_the_file
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            crate::say!("not saving conversations: they were never loaded");
            return Ok(());
        }

        let held = self.held.lock().map_err(|_| "the lock was poisoned")?;

        let all: Vec<&Conversation> = held.open.iter().chain(held.past.iter()).collect();

        crate::json_store::save_atomic(&dir.join(FILE), &all, &SCHEMA)
            .map_err(|err| err.to_string())
    }

    /// Writes them out and reports it when that does not work.
    ///
    /// What everything outside this file calls. It takes the core rather
    /// than a directory because the directory is derived from it and every
    /// caller was already deriving it, and because a failure has somewhere to
    /// go.
    ///
    /// Worth reporting because there is no other sign. Every conversation from
    /// this session is on screen and reads as saved; the loss happens at the
    /// next start, when the list of past conversations is simply short, and
    /// nothing connects that to the disk having been full an hour earlier.
    pub fn save(&self, core: &'static crate::core::Core) {
        match self.write_to(&crate::state::data_dir(core)) {
            Ok(()) => crate::status::resolved(core, TROUBLE),
            Err(err) => crate::status::report(
                core,
                TROUBLE,
                format!(
                    "Flashrail could not save your conversations, so anything said since it \
                     started will be gone when it next opens: {err}"
                ),
                Some("ai"),
            ),
        }
    }

    /// Remembers something said, and marks the conversation as spoken to.
    ///
    /// Begins one when nothing is open, so a message can never be said into
    /// nowhere. A fallback rather than the way in: `begin` is what Tab calls,
    /// and it is what decides the name.
    fn said(&self, message: Message, now: i64) {
        let Ok(mut held) = self.held.lock() else {
            return;
        };

        if held.open.is_none() {
            held.open_a_new_one(&message.content, now);
        }

        let asking = message.role == "user";
        let open_id = held.open.as_ref().map(|open| open.id.clone());
        held.asking = if asking { open_id } else { None };

        if let Some(open) = held.open.as_mut() {
            open.messages.push(message);
            open.last = now;

            // Bounded here rather than when it is sent, because the cost is
            // holding it: a conversation is kept in memory in full, written to
            // disk in full, and cloned in full for every question asked.
            trim(&mut open.messages);
        }
    }

    /// What the next request sends: the open conversation, less any question the model declined.
    fn context(&self) -> Vec<Message> {
        self.held
            .lock()
            .ok()
            .and_then(|held| {
                held.open
                    .as_ref()
                    .map(|open| open.messages.iter().filter(|message| !message.declined).cloned().collect())
            })
            .unwrap_or_default()
    }

    /// Marks the question being asked as declined, so no later request sends it. Only while its
    /// conversation is still the one being asked: a chat begun meanwhile is left alone.
    fn declined(&self) {
        let Ok(mut held) = self.held.lock() else {
            return;
        };
        let asking = held.asking.clone();
        let Some(open) = held.open.as_mut().filter(|open| asking.as_deref() == Some(open.id.as_str())) else {
            return;
        };
        if let Some(question) = open.messages.iter_mut().rev().find(|message| message.role == "user") {
            question.declined = true;
        }
    }

    fn session(&self) -> Option<String> {
        self.held
            .lock()
            .ok()
            .and_then(|held| held.open.as_ref().and_then(|open| open.session.clone()))
    }

    fn set_session(&self, session: String) {
        if let Ok(mut held) = self.held.lock() {
            if let Some(open) = held.open.as_mut() {
                open.session = Some(session);
            }
        }
    }

    /// What the open conversation has cost so far. Nothing, when none is.
    pub fn spent(&self) -> Spent {
        self.held
            .lock()
            .ok()
            .and_then(|held| held.open.as_ref().map(|open| open.spent))
            .unwrap_or_default()
    }

    /// Counts a finished turn into the open conversation, and answers with
    /// the total once it is in.
    fn spend(&self, finished: &Finished) -> Spent {
        let Ok(mut held) = self.held.lock() else {
            return Spent::default();
        };

        match held.open.as_mut() {
            Some(open) => {
                open.spent.add(finished);
                open.spent
            }
            None => Spent::default(),
        }
    }

    /// Records who answers the open conversation.
    pub fn set_open_answerer(&self, answerer: Answerer) {
        if let Ok(mut held) = self.held.lock() {
            if let Some(open) = held.open.as_mut() {
                open.answerer = Some(answerer);
            }
        }
    }

    /// Records who answers one conversation, open or past; false when there is none.
    pub fn set_answerer(&self, id: &str, answerer: Answerer, clear_session: bool) -> bool {
        let Ok(mut held) = self.held.lock() else {
            return false;
        };
        let Some(found) = held.find(id) else {
            return false;
        };
        found.answerer = Some(answerer);
        if clear_session {
            found.session = None;
            found.session_cost = 0.0;
        }
        true
    }

    fn clear_effort(&self, id: &str, provider: &str, level: super::catalog::effort::Effort) -> bool {
        let Ok(mut held) = self.held.lock() else {
            return false;
        };
        match held.find(id).and_then(|found| found.answerer.as_mut()) {
            Some(answerer) if answerer.provider == provider && answerer.effort == Some(level) => {
                answerer.effort = None;
                true
            }
            _ => false,
        }
    }

    pub(crate) fn open_id(&self) -> Option<String> {
        self.held.lock().ok()?.open.as_ref().map(|open| open.id.clone())
    }

    /// Who answers the open conversation, when one is recorded.
    pub fn answerer_of_open(&self) -> Option<Answerer> {
        self.held.lock().ok()?.open.as_ref()?.answerer.clone()
    }

    /// Who answers one conversation, when one is recorded.
    pub fn answerer_of(&self, id: &str) -> Option<Answerer> {
        self.held.lock().ok()?.find(id)?.answerer.clone()
    }

    /// Every provider id a conversation records as its answerer.
    pub fn answerer_ids(&self) -> std::collections::BTreeSet<String> {
        let Ok(held) = self.held.lock() else {
            return std::collections::BTreeSet::new();
        };
        held.open
            .iter()
            .chain(held.past.iter())
            .filter_map(|one| one.answerer.as_ref().map(|answerer| answerer.provider.clone()))
            .collect()
    }

    /// Whether a conversation answered by `provider` holds an answer or waits for one.
    pub fn busy_with(&self, provider: &str) -> bool {
        let Ok(held) = self.held.lock() else {
            return true;
        };
        held.open.iter().chain(held.past.iter()).any(|one| {
            one.answerer.as_ref().is_some_and(|answerer| answerer.provider == provider)
                && (one.replies() > 0 || held.asking.as_deref() == Some(one.id.as_str()))
        })
    }

    /// Points every conversation answered by `from` that holds no answer at `to`.
    pub fn repoint(&self, from: &str, to: &str) {
        let Ok(mut held) = self.held.lock() else {
            return;
        };
        let held = &mut *held;
        for one in held.open.iter_mut().chain(held.past.iter_mut()) {
            if one.replies() == 0 {
                if let Some(answerer) = one.answerer.as_mut().filter(|answerer| answerer.provider == from) {
                    answerer.provider = to.to_string();
                }
            }
        }
    }

    /// Whether a conversation holds an answer.
    pub fn has_answers(&self, id: &str) -> bool {
        self.held
            .lock()
            .ok()
            .and_then(|mut held| held.find(id).map(|one| one.replies() > 0))
            .unwrap_or(false)
    }

    /// Whether a conversation's question is still waiting for its answer or failure.
    pub fn in_flight(&self, id: &str) -> bool {
        self.held
            .lock()
            .ok()
            .is_some_and(|held| held.asking.as_deref() == Some(id))
    }

    /// Whether there is no conversation at all.
    pub fn is_empty(&self) -> bool {
        self.held
            .lock()
            .ok()
            .is_none_or(|held| held.open.is_none() && held.past.is_empty())
    }

    fn settle(&self) {
        if let Ok(mut held) = self.held.lock() {
            held.asking = None;
        }
    }

    fn session_cost(&self) -> f64 {
        self.held
            .lock()
            .ok()
            .and_then(|held| held.open.as_ref().map(|open| open.session_cost))
            .unwrap_or(0.0)
    }

    fn set_session_cost(&self, total: f64) {
        if let Ok(mut held) = self.held.lock() {
            if let Some(open) = held.open.as_mut() {
                open.session_cost = total;
            }
        }
    }

    fn mark_asking(&self, id: &str) {
        if let Ok(mut held) = self.held.lock() {
            held.asking = Some(id.to_string());
        }
    }

    /// What a replacing turn sends, whether its question already has an answer, and Edit's new
    /// message; `None` when the open conversation is not `id` or the question is not there.
    fn replacing(&self, id: &str, redo: Redo) -> Option<(Vec<Message>, bool, Replacing)> {
        let held = self.held.lock().ok()?;
        let open = held.open.as_ref().filter(|open| open.id == id)?;
        match redo {
            Redo::Again => {
                let at = question_from_last(&open.messages, 0)?;
                let answered = open.messages[at + 1..].iter().any(|message| message.role == "assistant");
                Some((open.messages[..=at].to_vec(), answered, Replacing::Again))
            }
            Redo::Edit { from_last, text } => {
                let at = question_from_last(&open.messages, from_last)?;
                let answered = open.messages[at + 1..].iter().any(|message| message.role == "assistant");
                let kept: Vec<Attached> = open.messages[at]
                    .attachments
                    .iter()
                    .filter(|attached| !attached.body.is_empty())
                    .cloned()
                    .collect();
                let message = Message::with(text.trim(), kept);
                let mut context = open.messages[..at].to_vec();
                context.push(message.clone());
                Some((context, answered, Replacing::Edit { from_last, message }))
            }
        }
    }

    /// Puts a replacing turn's answer in place, in one step on the open conversation, when that is
    /// still `id`: Again replaces everything after the last question, Edit replaces its question and
    /// everything after it.
    fn commit(&self, id: &str, replacing: &Replacing, answer: Message, session: Option<(Option<String>, f64)>, now: i64) -> bool {
        let Ok(mut held) = self.held.lock() else {
            return false;
        };
        let Some(open) = held.open.as_mut().filter(|open| open.id == id) else {
            return false;
        };
        match replacing {
            Replacing::Again => {
                let Some(at) = question_from_last(&open.messages, 0) else {
                    return false;
                };
                open.messages.truncate(at + 1);
            }
            Replacing::Edit { from_last, message } => {
                let Some(at) = question_from_last(&open.messages, *from_last) else {
                    return false;
                };
                let first = open.messages.iter().position(|one| one.role == "user") == Some(at);
                if first && !open.named {
                    let naming = match message.attachments.first() {
                        Some(attached) if message.content.trim().is_empty() => attached.name.clone(),
                        _ => message.content.clone(),
                    };
                    open.title = shorten(&naming);
                }
                open.messages.truncate(at);
                open.messages.push(message.clone());
            }
        }
        open.messages.push(answer);
        if let Some((session, total)) = session {
            open.session = session;
            open.session_cost = total;
        }
        open.last = now;
        trim(&mut open.messages);
        true
    }
}

/// What a turn that replaces an answer does to its conversation.
pub enum Redo {
    /// Answers the last question again.
    Again,
    /// Replaces the `from_last`-th question counted back from the last (0 is the last) with
    /// `text`, keeping those of its attachments that still hold their content, and answers it.
    Edit { from_last: usize, text: String },
}

enum Replacing {
    Again,
    Edit { from_last: usize, message: Message },
}

/// Opened by `AiTurn` and closed by `AiDone` or `AiFailed`: publishes `AiFailed` when it is
/// dropped before [`TurnGuard::ended`], so every turn's block of events ends.
pub struct TurnGuard {
    core: &'static crate::core::Core,
    ended: bool,
}

impl TurnGuard {
    pub fn new(core: &'static crate::core::Core) -> Self {
        Self { core, ended: false }
    }

    /// The turn published its own `AiDone` or `AiFailed`.
    pub fn ended(&mut self) {
        self.ended = true;
    }

    /// Ends the turn with `why`.
    pub fn failed(&mut self, why: &str) {
        self.core.chat.settle();
        self.core.bus.publish::<AiFailed>(why.to_string());
        self.ended();
    }

    fn done(&mut self, finished: Finished) {
        self.core.chat.settle();
        self.core.bus.publish::<AiDone>(finished);
        self.ended();
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if !self.ended {
            self.failed("Stopped.");
        }
    }
}

fn turns_of(conversation: &Conversation) -> Vec<Turn> {
    conversation
        .messages
        .iter()
        .filter(|message| message.role != "system")
        .map(|message| Turn {
            role: message.role.clone(),
            text: message.content.clone(),
            attachments: message.attachments.clone(),
            parts: message.parts.clone(),
        })
        .collect()
}

/// Where the `from_last`-th question counted back from the last one sits (0 is the last).
fn question_from_last(messages: &[Message], from_last: usize) -> Option<usize> {
    messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, message)| message.role == "user")
        .nth(from_last)
        .map(|(at, _)| at)
}

fn cli_turn_cost(total: Option<f64>, stopped: bool, session_cost: f64) -> (Option<f64>, f64) {
    match total {
        Some(total) if !stopped && total > 0.0 => {
            let turn = if total >= session_cost { total - session_cost } else { total };
            (Some(turn), total)
        }
        other => (other, session_cost),
    }
}

fn carried(messages: &[Message], question: &str) -> String {
    let spoken: Vec<&Message> = messages
        .iter()
        .filter(|message| message.role == "user" || message.role == "assistant")
        .collect();
    let earlier: Vec<&Message> = spoken
        .windows(2)
        .filter(|pair| pair[0].role == "user" && pair[1].role == "assistant" && !pair[1].content.trim().is_empty())
        .flat_map(|pair| [pair[0], pair[1]])
        .collect();
    if earlier.is_empty() {
        return question.to_string();
    }
    let mut text = String::from("Here is our conversation so far.\n\n");
    for message in earlier {
        if message.role == "user" {
            text.push_str("Me: ");
            text.push_str(message.content.trim());
            let names: Vec<&str> = message.attachments.iter().map(|attached| attached.name.as_str()).collect();
            if !names.is_empty() {
                text.push_str(&format!(" (attached: {})", names.join(", ")));
            }
        } else {
            text.push_str("You: ");
            text.push_str(message.content.trim());
        }
        text.push_str("\n\n");
    }
    text.push_str("Now: ");
    text.push_str(question);
    text
}

fn live_rate(core: &'static crate::core::Core, provider: &Provider, answered: &str) -> Option<super::pricing::Rate> {
    use super::catalog::model_key;
    let listing = core.keys.get(&provider.id)?.listing?;
    [provider.model.as_str(), answered]
        .into_iter()
        .filter(|model| !model.trim().is_empty())
        .find_map(|model| {
            let key = model_key(model);
            listing.models.iter().find(|listed| model_key(&listed.id) == key).and_then(|listed| match (listed.input, listed.output) {
                (Some(input), Some(output)) => Some(super::pricing::Rate { input, output }),
                _ => None,
            })
        })
}

fn billed_of(core: &'static crate::core::Core, provider: &Provider, answered: &str) -> Billed {
    use super::catalog::{plans, Plan, Service};
    match Service::of(provider) {
        Service::ClaudeCode => Billed::Included,
        Service::Local => Billed::Free,
        Service::OpenRouter
            if live_rate(core, provider, answered).is_some_and(|rate| rate.input == 0.0 && rate.output == 0.0) =>
        {
            Billed::Free
        }
        Service::Google => match core.keys.get(&provider.id).map(|facts| facts.plan).unwrap_or_default() {
            Plan::Free { .. } => Billed::FreePlan,
            Plan::Paid { .. } | Plan::NotOffered { .. } => Billed::Yes,
            Plan::Unknown => {
                let model = if answered.trim().is_empty() { provider.model.as_str() } else { answered };
                match plans::google_tier(model) {
                    plans::GoogleTier::Free | plans::GoogleTier::Gemma => Billed::Maybe,
                    plans::GoogleTier::PaidOnly | plans::GoogleTier::Unknown => Billed::Yes,
                }
            }
        },
        _ => Billed::Yes,
    }
}

fn learn(
    core: &'static crate::core::Core,
    provider: &Provider,
    change: impl FnOnce(&mut super::catalog::KeyFacts, super::catalog::Service, &str) -> bool,
) {
    let key = provider.api_key.trim();
    let fingerprint = if key.is_empty() { String::new() } else { super::catalog::recognize::fingerprint(key) };
    let service = super::catalog::Service::of(provider);
    if core.keys.apply(&provider.id, &fingerprint, |facts| change(facts, service, key)) {
        core.catalogs.publish(core);
    }
}

/// A question, cut down to something a row can carry.
///
/// Counted and cut in characters rather than bytes: a question can hold
/// anything, and slicing a String in the middle of a character panics.
fn shorten(question: &str) -> String {
    let question = question.trim();

    if question.chars().count() <= TITLE {
        return question.to_string();
    }

    let kept: String = question.chars().take(TITLE - 1).collect();
    let mut out = kept.trim_end().to_string();
    out.push('\u{2026}');
    out
}

/// A piece of the answer being written.
pub struct AiSaid;

impl crate::bus::Event for AiSaid {
    const NAME: &'static str = "flashrail://ai-said";
    type Payload = String;
}

/// A piece of what the model is thinking before it writes, for services that say.
pub struct AiThinking;

impl crate::bus::Event for AiThinking {
    const NAME: &'static str = "flashrail://ai-thinking";
    type Payload = String;
}

/// One tool being reached for, so the window can say what is happening.
pub struct AiUsing;

impl crate::bus::Event for AiUsing {
    const NAME: &'static str = "flashrail://ai-using";
    type Payload = Step;
}

/// That tool finished, and whether it managed.
pub struct AiUsed;

impl crate::bus::Event for AiUsed {
    const NAME: &'static str = "flashrail://ai-used";
    type Payload = Used;
}

/// The turn is over, with what it cost.
pub struct AiDone;

impl crate::bus::Event for AiDone {
    const NAME: &'static str = "flashrail://ai-done";
    type Payload = Finished;
}

/// The turn failed, and why.
pub struct AiFailed;

impl crate::bus::Event for AiFailed {
    const NAME: &'static str = "flashrail://ai-failed";
    type Payload = String;
}

/// Which turn the events that follow belong to, until its `AiDone` or `AiFailed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnBegun {
    pub token: u64,
    pub conversation: String,
}

/// A turn has the gate and knows its conversation; its own events follow.
pub struct AiTurn;

impl crate::bus::Event for AiTurn {
    const NAME: &'static str = "flashrail://ai-turn";
    type Payload = TurnBegun;
}

/// How long a model thought before its first words, for a service that streamed no thinking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thought {
    pub ms: u64,
}

/// A model thought without saying so; drawn as a closed "Thought for" line.
pub struct AiThought;

impl crate::bus::Event for AiThought {
    const NAME: &'static str = "flashrail://ai-thought";
    type Payload = Thought;
}

/// A sentence about the turn that belongs under its answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Noted {
    pub words: String,
}

/// Something worth saying under the answer, such as a level the model would not take.
pub struct AiNoted;

impl crate::bus::Event for AiNoted {
    const NAME: &'static str = "flashrail://ai-noted";
    type Payload = Noted;
}

/// Asks the next thing in the open conversation without taking the turn gate, and streams the
/// answer to the window.
///
/// The question is remembered before the request rather than after, so a
/// conversation that fails half way still shows what was asked. The answer is
/// remembered when it is finished, because half an answer is not a turn.
pub async fn ask(
    core: &'static crate::core::Core,
    provider: &Provider,
    effort: Option<Effort>,
    question: &str,
    attachments: Vec<Attached>,
) -> Result<String, String> {
    ask_finding_cli(core, &super::claude_code::locate, provider, effort, question, attachments).await
}

/// [`ask`], with where Claude Code is found handed in, so a case can name a stand-in.
pub async fn ask_finding_cli(
    core: &'static crate::core::Core,
    locate: &(dyn Fn() -> Option<std::path::PathBuf> + Sync),
    provider: &Provider,
    effort: Option<Effort>,
    question: &str,
    attachments: Vec<Attached>,
) -> Result<String, String> {
    let since = core.halt.mark();
    let mut guard = TurnGuard::new(core);
    let answering = Answering { provider, effort, locate, since };
    asked(core, answering, question, attachments, &mut guard).await
}

/// Who answers one turn, the level it sends, where Claude Code is found, and the halt's mark
/// taken when the turn began.
pub struct Answering<'a> {
    pub provider: &'a Provider,
    pub effort: Option<Effort>,
    pub locate: &'a (dyn Fn() -> Option<std::path::PathBuf> + Sync),
    pub since: u64,
}

/// The turn of a question asked in the open conversation: the question is stored, the answer is
/// stored when it arrives, stopped or not, and the turn ends with `AiDone` or `AiFailed`.
pub async fn asked(
    core: &'static crate::core::Core,
    answering: Answering<'_>,
    question: &str,
    attachments: Vec<Attached>,
    guard: &mut TurnGuard,
) -> Result<String, String> {
    let question = question.trim();

    // Something handed over is a question in itself. "What is this" with a
    // screenshot attached and nothing typed is the most ordinary thing
    // somebody does with a picture.
    if question.is_empty() && attachments.is_empty() {
        let why = "there is nothing to ask".to_string();
        guard.failed(&why);
        return Err(why);
    }

    let chat = &core.chat;
    chat.said(
        Message::with(question, attachments),
        crate::state::now_seconds(),
    );

    let began = Instant::now();
    let provider = answering.provider;
    let turn = TurnOf { conversation: chat.open_id(), effort: answering.effort };

    let answer = match provider.wire {
        Wire::ClaudeCode => {
            let remember = |session: String| core.chat.set_session(session);
            through_the_cli(
                core,
                answering.locate,
                provider,
                &chat.context(),
                chat.session(),
                chat.session_cost(),
                &remember,
                answering.since,
            )
            .await
            .map(|(answer, total)| {
                chat.set_session_cost(total);
                answer
            })
        }
        Wire::OpenAi | Wire::Anthropic => over_http(core, provider, &chat.context(), turn, answering.since, &core.halt).await,
    };

    match answer {
        Ok(mut answer) => {
            settle_the_bill(core, provider, &mut answer, began);
            let text = answer.text.clone();
            chat.said(
                Message::assistant(&answer.text).with_parts(answer.parts),
                crate::state::now_seconds(),
            );
            answer.finished.spent = chat.spend(&answer.finished);
            record(core, provider, &answer.finished);
            if answer.stopped {
                say_why_it_stopped(core);
            }
            guard.done(answer.finished);
            Ok(text)
        }
        Err(why) => {
            guard.failed(&why);
            Err(why)
        }
    }
}

/// The turn of an Again or an Edit in the open conversation. The stored conversation is untouched
/// while it runs; its answer replaces the old one only when it ends unstopped with words, or when
/// there was no answer to replace, and is counted either way.
pub async fn redo(
    core: &'static crate::core::Core,
    answering: Answering<'_>,
    redo: Redo,
    guard: &mut TurnGuard,
) -> Result<String, String> {
    let chat = &core.chat;
    let prepared = chat.open_id().and_then(|id| chat.replacing(&id, redo).map(|prepared| (id, prepared)));
    let Some((id, (context, answered, replacing))) = prepared else {
        let why = super::catalog::words::chat_changed();
        guard.failed(&why);
        return Err(why);
    };
    if let Replacing::Edit { message, .. } = &replacing {
        if message.content.is_empty() && message.attachments.is_empty() {
            let why = "there is nothing to ask".to_string();
            guard.failed(&why);
            return Err(why);
        }
    }
    chat.mark_asking(&id);

    let began = Instant::now();
    let provider = answering.provider;
    let session: Mutex<Option<String>> = Mutex::new(None);
    let answer = match provider.wire {
        Wire::ClaudeCode => {
            let remember = |found: String| *session.lock().unwrap_or_else(|p| p.into_inner()) = Some(found);
            through_the_cli(core, answering.locate, provider, &context, None, 0.0, &remember, answering.since)
                .await
                .map(|(answer, total)| (answer, Some(total)))
        }
        Wire::OpenAi | Wire::Anthropic => {
            let turn = TurnOf { conversation: Some(id.clone()), effort: answering.effort };
            over_http(core, provider, &context, turn, answering.since, &core.halt)
                .await
                .map(|answer| (answer, None))
        }
    };

    match answer {
        Ok((mut answer, total)) => {
            settle_the_bill(core, provider, &mut answer, began);
            let text = answer.text.clone();
            let kept = answered && (answer.stopped || text.trim().is_empty());
            if !kept {
                let session = total.map(|total| (session.lock().unwrap_or_else(|p| p.into_inner()).take(), total));
                let message = Message::assistant(&text).with_parts(std::mem::take(&mut answer.parts));
                chat.commit(&id, &replacing, message, session, crate::state::now_seconds());
            }
            answer.finished.spent = chat.spend(&answer.finished);
            record(core, provider, &answer.finished);
            if kept {
                let words = if answer.stopped {
                    super::catalog::words::stopped_kept()
                } else {
                    super::catalog::words::empty_kept()
                };
                core.bus.publish::<AiNoted>(Noted { words });
            } else if answer.stopped {
                say_why_it_stopped(core);
            }
            guard.done(answer.finished);
            Ok(text)
        }
        Err(why) => {
            guard.failed(&why);
            Err(why)
        }
    }
}

/// Times and prices a turn once, whichever way it came, and decides who pays for it.
fn settle_the_bill(core: &'static crate::core::Core, provider: &Provider, answer: &mut Answer, began: Instant) {
    answer.finished.duration_ms = began.elapsed().as_millis() as u64;
    price(
        &mut answer.finished,
        &provider.model,
        super::catalog::Service::of(provider) == super::catalog::Service::Local,
    );
    answer.finished.billed = billed_of(core, provider, &answer.finished.model);
}

/// Counts a turn against its provider, which outlives the conversation.
fn record(core: &'static crate::core::Core, provider: &Provider, finished: &Finished) {
    let answered_by = if finished.model.is_empty() {
        provider.model.as_str()
    } else {
        finished.model.as_str()
    };
    let ledger = &core.ledger;
    ledger.record(
        &provider.id,
        answered_by,
        finished,
        crate::state::now_seconds(),
        &super::ledger::day_key(crate::dates::today()),
    );
    ledger.save(core);
}

/// The one sentence under an answer stopped from somewhere else; nothing when the person stopped it.
fn say_why_it_stopped(core: &'static crate::core::Core) {
    let words = match core.halt.reason() {
        StopReason::Person => return,
        StopReason::Asked => super::catalog::words::stopped_asked(),
        StopReason::Opened => super::catalog::words::stopped_opened(),
    };
    core.bus.publish::<AiNoted>(Noted { words });
}

/// How many times one question may go round before the answer is written.
///
/// Each round is a request paid for in full, so this is a ceiling on a
/// mistake rather than a target: a model that keeps calling tools without ever
/// answering is the failure this bounds, and six is more steps than any
/// question a launcher is asked has needed.
const MOST_STEPS: usize = 6;

/// Over HTTP, in whichever shape the provider speaks.
///
/// A loop rather than one request, because a tool call is the model asking to
/// be told something before it answers. Each round: ask, run whatever was
/// asked for, put the results in and ask again. It ends the first time a round
/// comes back with words and no calls, which is the ordinary case on the very
/// first round when nothing needed looking up.
async fn over_http(
    core: &'static crate::core::Core,
    provider: &Provider,
    messages: &[Message],
    turn: TurnOf,
    since: u64,
    stop: &Halt,
) -> Result<Answer, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|err| format!("could not prepare the request: {err}"))?;

    let instructions = core.prefs.inner.lock().await.ai.instructions.clone();
    let mut conversation = messages.to_vec();
    if !instructions.trim().is_empty() {
        conversation.insert(0, Message::system(super::catalog::words::instructions_message(&instructions)));
    }
    let mut telling = Telling::default();
    let mut finished = Finished::default();

    // The number this turn started at. Everything below asks whether it has
    // moved, which is the only thing "stop" means.
    let give_up = || stop.stopped(since);

    let mut sending = Sending {
        core,
        client: &client,
        provider,
        service: super::catalog::Service::of(provider),
        stop,
        since,
        conversation: turn.conversation,
        levels: super::catalog::effort::levels_here(provider, &provider.model, core.keys.get(&provider.id).as_ref()),
        effort: turn.effort,
        accepted_with_effort: false,
    };

    // The cost of a turn is the cost of every request in it.
    let add_up = |finished: &mut Finished, said: &super::openai::Said| {
        if !said.model.is_empty() {
            finished.model = said.model.clone();
        }
        if let Some(usage) = said.usage {
            let so_far = finished.usage.unwrap_or(Usage {
                input: 0,
                output: 0,
            });
            finished.usage = Some(Usage {
                input: so_far.input + usage.input,
                output: so_far.output + usage.output,
            });
        }
        if let Some(cost) = said.cost {
            finished.cost = Some(finished.cost.unwrap_or(0.0) + cost);
        }
        finished.generating_ms += said.generating_ms;
    };

    let local = super::catalog::Service::of(provider) == super::catalog::Service::Local;
    let done = |telling: Telling, mut finished: Finished, stopped: bool| {
        if !local && finished.cost.is_none() {
            if let Some(usage) = finished.usage {
                let answered = if finished.model.is_empty() { provider.model.as_str() } else { finished.model.as_str() };
                let rate = live_rate(core, provider, answered).or_else(|| super::pricing::rate_for(answered));
                finished.cost = price_at(rate, usage);
            }
        }
        Answer {
            text: telling.whole.clone(),
            parts: telling.finish(),
            finished,
            stopped,
        }
    };

    let heard_back = |result: Result<super::openai::Said, super::openai::AskFailure>| match result {
        Ok(said) => {
            if said.accepted {
                let now = crate::state::now_seconds();
                learn(core, provider, |facts, service, _| {
                    super::catalog::facts::learn_answer(facts, service, &provider.model, now)
                });
            }
            Ok(said)
        }
        Err(super::openai::AskFailure::Refused(refused)) => {
            let now = crate::state::now_seconds();
            learn(core, provider, |facts, service, key| {
                let refusal = super::catalog::listing::refusal_of(refused.status, &refused.body, key);
                let verdict = super::catalog::listing::verdict_of(service, key, &refusal);
                super::catalog::facts::learn_refusal(facts, service, &provider.model, &refusal, verdict, now)
            });
            Err(refused.sentence)
        }
        Err(super::openai::AskFailure::Declined(why)) => {
            core.chat.declined();
            Err(why)
        }
        Err(super::openai::AskFailure::Other(why)) => Err(why),
    };

    for step in 0..MOST_STEPS {
        let said = heard_back(sending.ask(&conversation, super::asking::Offer::Tools, &mut telling).await)?;

        add_up(&mut finished, &said);

        // What arrived is still an answer. Somebody who stops a reply has
        // usually read enough of it, and throwing it away would be its own
        // small betrayal.
        if said.stopped {
            return Ok(done(telling, finished, true));
        }
        if said.calls.is_empty() {
            return Ok(done(telling, finished, false));
        }

        // The turn back in full: what it said, then the calls it asked for.
        // Sending only the results earns a complaint about a tool message with
        // no call before it.
        conversation.push(Message::calling(said.text.clone(), said.calls.clone()).replaying(said.replay.clone()));

        for call in &said.calls {
            if give_up() {
                return Ok(done(telling, finished, true));
            }

            let name = call.function.name.clone();
            let arguments: serde_json::Value =
                serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::Value::Null);

            // Said before the tool runs rather than after. Reading the screen
            // takes a moment, and a window showing nothing during it looks
            // like a window that has stopped.
            tell(
                core,
                &mut telling,
                Told::Using(Step {
                    id: call.id.clone(),
                    tool: name.clone(),
                    subject: subject_in(&arguments),
                }),
            );

            let found = if super::tools::acts(&name) {
                super::tools::run(core, &name, &arguments).await
            } else {
                tokio::select! {
                    biased;
                    _ = stop.stopping(since) => return Ok(done(telling, finished, true)),
                    found = super::tools::run(core, &name, &arguments) => found,
                }
            };

            // A tool never fails as an `Err`; it answers with an `error`
            // field, which is what a failure looks like from here.
            tell(
                core,
                &mut telling,
                Told::Used(Used {
                    id: call.id.clone(),
                    ok: !super::tools::failed(&found),
                }),
            );

            conversation.push(Message::answered(&call.id, found.to_string()));
        }

        // Checked again after the tools: a stop pressed while one was running
        // should not be followed by another request.
        if give_up() {
            return Ok(done(telling, finished, true));
        }

        // Every round after the first is one the person is waiting through, so
        // the last is spent answering rather than looking something else up.
        if step + 1 == MOST_STEPS {
            conversation.push(Message::system(
                "You have used every step available. Answer now with what you have, \
                 and say plainly what you could not find out.",
            ));
        }
    }

    if give_up() {
        return Ok(done(telling, finished, true));
    }

    // One more, whose answer must be words, so a model that kept calling tools
    // still ends with words rather than with nothing.
    let said = heard_back(sending.ask(&conversation, super::asking::Offer::Withheld, &mut telling).await)?;

    add_up(&mut finished, &said);

    Ok(done(telling, finished, said.stopped))
}

struct TurnOf {
    conversation: Option<String>,
    effort: Option<Effort>,
}

const SILENT_THINKING_MS: u64 = 1_000;

struct Sending<'a> {
    core: &'static crate::core::Core,
    client: &'a reqwest::Client,
    provider: &'a Provider,
    service: super::catalog::Service,
    stop: &'a Halt,
    since: u64,
    conversation: Option<String>,
    levels: Option<super::catalog::effort::Levels>,
    effort: Option<Effort>,
    accepted_with_effort: bool,
}

impl Sending<'_> {
    async fn once(
        &self,
        messages: &[Message],
        offer: super::asking::Offer,
        effort: Option<Effort>,
        telling: &mut Telling,
    ) -> Result<super::openai::Said, super::openai::AskFailure> {
        use super::openai::{First, Heard, Piece};
        let core = self.core;
        let shown = effort.or(self.levels.as_ref().and_then(|levels| levels.usual));
        let may_think = shown.is_some_and(|level| level != Effort::Off);
        let asked = Instant::now();
        super::asking::ask_heard(
            self.client,
            self.provider,
            messages,
            offer,
            effort.map(|level| (self.service, level)),
            (self.stop, self.since),
            |heard| match heard {
                Heard::Began(First::Text) if may_think => {
                    let ms = asked.elapsed().as_millis() as u64;
                    if ms >= SILENT_THINKING_MS {
                        telling.thought_silently(ms);
                        core.bus.publish::<AiThought>(Thought { ms });
                    }
                }
                Heard::Began(_) => {}
                Heard::Piece(Piece::Text(text)) => tell(core, telling, Told::Text(text)),
                Heard::Piece(Piece::Thinking(thought)) => tell(core, telling, Told::Thinking(thought)),
            },
        )
        .await
    }

    async fn ask(
        &mut self,
        messages: &[Message],
        offer: super::asking::Offer,
        telling: &mut Telling,
    ) -> Result<super::openai::Said, super::openai::AskFailure> {
        use super::openai::AskFailure;

        let said = match (self.once(messages, offer, self.effort, telling).await, self.effort) {
            (Err(AskFailure::Refused(refused)), Some(level)) if refused.status == 400 && !self.accepted_with_effort => {
                match self.once(messages, offer, None, telling).await {
                    Ok(said) => {
                        if said.accepted {
                            self.effort = None;
                            self.level_refused(level).await;
                        }
                        said
                    }
                    Err(AskFailure::Refused(again)) if again.status == 400 => return Err(AskFailure::Refused(refused)),
                    Err(other) => return Err(other),
                }
            }
            (Ok(said), sent) => {
                self.accepted_with_effort |= sent.is_some() && said.accepted;
                said
            }
            (failed, _) => return failed,
        };
        Ok(said)
    }

    async fn level_refused(&self, level: Effort) {
        use super::catalog::{health, model_key, words};

        let core = self.core;
        let provider_id = self.provider.id.clone();
        let key = model_key(&self.provider.model);
        if let Some(id) = self.conversation.as_deref() {
            core.chat.clear_effort(id, &provider_id, level);
        }

        let holds = |held: &Provider| held.id == provider_id && held.effort == Some(level) && model_key(&held.model) == key;
        let stored = core.prefs.inner.lock().await.ai.providers.iter().any(|held| holds(held));
        let mut default_cleared = false;
        if stored {
            let changed = crate::commands::settings::change_preferences(core, |prefs| {
                let default = super::provider::chosen(&prefs.ai).map(|default| default.id);
                if let Some(held) = prefs.ai.providers.iter_mut().find(|held| holds(held)) {
                    held.effort = None;
                    default_cleared = default.as_deref() == Some(provider_id.as_str());
                }
            })
            .await;
            if let Err(why) = changed {
                crate::log::write(&format!("[ai] could not clear an effort level the model refused: {why}"));
                default_cleared = false;
            }
        }

        let facts = core.keys.all();
        let name = health::model_name_of(&health::HealthInputs {
            answerer: None,
            default: Some(self.provider),
            providers: &[],
            facts: &facts,
            today: crate::dates::today(),
            now: crate::state::now_seconds(),
            scoped_to_default: true,
            offers: None,
        })
        .unwrap_or_else(|| self.provider.model.clone());
        let said = match level {
            Effort::Off if default_cleared => format!("{} {}", words::effort_off_refused(&name), words::new_chats_usual_effort()),
            Effort::Off => words::effort_off_refused(&name),
            _ => words::effort_refused(&name, &words::effort_word(level), default_cleared),
        };
        core.bus.publish::<AiNoted>(Noted { words: said });

        learn(core, self.provider, |facts, _, _| {
            let refused = facts.effort_refused.entry(key.clone()).or_default();
            if refused.contains(&level) {
                return false;
            }
            refused.push(level);
            refused.sort();
            true
        });
    }
}

/// What a tool is about to be used on, for the line that says so.
///
/// The argument a person would recognise, which is nearly always the first
/// string in it. Nothing at all for the tools that take no arguments, where
/// the name already says everything.
fn subject_in(arguments: &serde_json::Value) -> String {
    // In the order a person would read them. `target` is what an action acts
    // on, and it is the only one of these that is worth saying twice.
    for key in ["query", "path", "target", "url", "folder", "filter"] {
        if let Some(found) = arguments.get(key).and_then(|value| value.as_str()) {
            if !found.trim().is_empty() {
                return found.trim().to_string();
            }
        }
    }

    String::new()
}

/// The MCP config naming Flashrail's own server, when one can be made.
///
/// Everything here can fail without the question failing. A port that would
/// not open or a config that would not write costs the tools, and a Claude
/// Code that answers from what it knows is far better than one that refuses to
/// answer at all. The reason is written to the log rather than dropped,
/// because "it stopped using the tools" is otherwise a silent change in
/// behaviour with nowhere to look.
pub async fn the_toolset(
    core: &'static crate::core::Core,
    data_dir: &std::path::Path,
) -> Option<super::mcp::Config> {
    let reachable = match core.mcp_link.reachable(core).await {
        Ok(reachable) => reachable,
        Err(why) => {
            crate::log::write(&format!("[ai] no tools for Claude Code: {why}"));
            return None;
        }
    };

    let bridge = match super::mcp::link::this_program() {
        Ok(bridge) => bridge,
        Err(why) => {
            crate::log::write(&format!("[ai] no tools for Claude Code: {why}"));
            return None;
        }
    };

    match super::mcp::write_config(data_dir, &bridge, reachable.port, &reachable.token) {
        Ok(path) => Some(path),
        Err(why) => {
            crate::log::write(&format!("[ai] could not write the MCP config: {why}"));
            None
        }
    }
}

/// Through the Claude Code binary, on the subscription.
///
/// Only the new question, the last message of `context`, is sent when there
/// is a session to `resume`: the CLI holds the conversation. Without one the
/// conversation so far is carried in the question. Each session id the CLI
/// reports goes to `on_session`; the answer comes back with the session's new
/// running cost, counted from `baseline`.
async fn through_the_cli(
    core: &'static crate::core::Core,
    locate: &(dyn Fn() -> Option<std::path::PathBuf> + Sync),
    provider: &Provider,
    context: &[Message],
    resume: Option<String>,
    baseline: f64,
    on_session: &(dyn Fn(String) + Sync),
    since: u64,
) -> Result<(Answer, f64), String> {
    use super::claude_code::Event;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let Some((last, before)) = context.split_last() else {
        return Err("there is nothing to ask".to_string());
    };
    let question = last.content.as_str();

    let binary = locate().ok_or_else(|| {
        "Claude Code is not installed, or not somewhere Flashrail can find it. \
         Install it, or choose a provider with a key instead."
            .to_string()
    })?;

    let data_dir = core.paths.data_dir().to_path_buf();

    let working = super::claude_code::neutral_directory(&data_dir);
    std::fs::create_dir_all(&working)
        .map_err(|err| format!("could not make a place to run from: {err}"))?;

    // Flashrail's own tools, over MCP, because this CLI has no other way to be
    // handed any. Awaited before the chat state is borrowed below: the port is
    // opened once and this is where that happens.
    let tools = the_toolset(core, &data_dir).await;

    let session = resume;
    let handed = match session {
        Some(_) => question.to_string(),
        None => carried(before, question),
    };

    // The reason for the folder is in `claude_code.rs`: a session that is not
    // bare runs the hooks and servers of wherever it starts. A per-turn tree
    // job ends everything a `.cmd` wrapper or the CLI itself spawned on a stop.
    let mut tree = crate::job::Job::new();
    let mut child = super::claude_code::start_in(
        core,
        &binary,
        super::claude_code::arguments(
            session.as_deref(),
            Some(&provider.model)
                .filter(|m| !m.is_empty())
                .map(|m| m.as_str()),
            tools.as_ref().map(super::mcp::Config::path),
        ),
        &working,
        provider,
        tree.as_ref(),
    )?;

    // The question goes in on stdin, so a long one cannot run into a
    // command-line length limit and nothing has to be quoted.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(handed.as_bytes()).await;
        // Closed, or it waits for more.
        drop(stdin);
    }

    let mut telling = Telling::default();
    let mut finished = Finished::default();
    let mut failure = None;
    let mut stopped = false;

    // Calls being assembled, by the position the stream numbers them with.
    // A position means something only until its block stops, and positions
    // start again from zero with each message, so a finished block leaves
    // the map at once.
    let mut calls: std::collections::HashMap<usize, (String, String, String)> =
        std::collections::HashMap::new();

    if let Some(stdout) = child.stdout.take() {
        let mut lines = BufReader::new(stdout).lines();

        loop {
            let line = tokio::select! {
                biased;
                _ = core.halt.stopping(since) => {
                    // Killed rather than left to finish. A stopped turn that kept
                    // its process would keep spending on an answer nobody reads.
                    let _ = child.start_kill();
                    drop(tree.take());
                    stopped = true;
                    break;
                }
                line = lines.next_line() => line,
            };
            let Ok(Some(line)) = line else {
                break;
            };

            match super::claude_code::parse_event(&line) {
                Event::Text(piece) => tell(core, &mut telling, Told::Text(piece)),
                Event::Thinking(piece) => tell(core, &mut telling, Told::Thinking(piece)),
                Event::Model(model) => finished.model = model,
                Event::CallBegun { at, id, name } => {
                    calls.insert(at, (id, name, String::new()));
                }
                Event::CallInput { at, json } => {
                    if let Some((_, _, arguments)) = calls.get_mut(&at) {
                        arguments.push_str(&json);
                    }
                }
                Event::BlockDone { at } => {
                    if let Some((id, name, arguments)) = calls.remove(&at) {
                        let arguments: serde_json::Value =
                            serde_json::from_str(&arguments).unwrap_or(serde_json::Value::Null);
                        tell(
                            core,
                            &mut telling,
                            Told::Using(Step {
                                id,
                                tool: super::mcp::short_name(&name).to_string(),
                                subject: subject_in(&arguments),
                            }),
                        );
                    }
                }
                Event::CallAnswered { id, failed } => {
                    tell(core, &mut telling, Told::Used(Used { id, ok: !failed }))
                }
                Event::Session(id) => on_session(id),
                Event::Failed(why) => failure = Some(why),
                Event::Done => {
                    let cost = super::claude_code::outcome(&line);
                    if !cost.model.is_empty() {
                        finished.model = cost.model;
                    }
                    finished.usage = cost.usage;
                    finished.cost = cost.cost;
                }
                Event::Ignored => {}
            }
        }
    }

    let _ = child.wait().await;

    let (turn_cost, session_cost) = cli_turn_cost(finished.cost, stopped, baseline);
    finished.cost = turn_cost;

    let answer = Answer {
        text: telling.whole.clone(),
        parts: telling.finish(),
        finished,
        stopped,
    };

    match failure {
        Some(why) => Err(why),
        // What arrived before the stop is still an answer, however little.
        None if stopped => Ok((answer, session_cost)),
        None if answer.text.trim().is_empty() => Err(
            "Claude Code answered with nothing. It may need signing in: run \
                 `claude` once in a terminal."
                .to_string(),
        ),
        None => Ok((answer, session_cost)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(chat: &Chat, question: &str, answer: &str, at: i64) {
        chat.said(Message::user(question), at);
        chat.said(Message::assistant(answer), at);
    }

    #[test]
    fn a_conversation_belongs_to_the_calendar_day_it_was_spoken_to() {
        let midnight = 1_765_756_800;
        assert_eq!(Day::of(midnight, midnight), Day::Today);
        assert_eq!(Day::of(midnight + 3_600, midnight), Day::Today);
        assert_eq!(Day::of(midnight - 600, midnight), Day::Yesterday);
        assert_eq!(Day::of(midnight - 86_400, midnight), Day::Yesterday);
        assert_eq!(Day::of(midnight - 86_401, midnight), Day::Earlier);
    }

    #[test]
    fn local_midnight_is_today_and_no_more_than_a_day_back() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_secs() as i64)
            .unwrap_or(0);
        let midnight = local_midnight();
        assert!(midnight <= now && now - midnight < 90_000, "{midnight} against {now}");
    }

    mod what_it_costs {
        use super::*;

        fn turn(input: u64, output: u64, cost: Option<f64>, generating_ms: u64) -> Finished {
            Finished {
                usage: Some(Usage { input, output }),
                cost,
                generating_ms,
                ..Finished::default()
            }
        }

        /// Every answer counts, and the ones that could not be priced are
        /// counted as tokens and named, so the total never reads as smaller
        /// than the bill.
        #[test]
        fn answers_add_up_and_the_unpriced_are_named() {
            let mut spent = Spent::default();
            spent.add(&turn(100, 50, Some(0.01), 1000));
            spent.add(&turn(200, 25, None, 500));
            spent.add(&turn(10, 10, Some(0.02), 0));

            assert_eq!((spent.input, spent.output), (310, 85));
            assert_eq!(spent.answers, 3);
            assert_eq!(spent.unpriced, 1);
            assert!((spent.cost.expect("priced") - 0.03).abs() < 1e-12);
        }

        /// The rate is the last answer's, not an average: the number a local
        /// model is judged by is how fast it is writing now.
        #[test]
        fn the_rate_is_the_last_answers() {
            let mut spent = Spent::default();
            spent.add(&turn(0, 100, None, 2000));
            assert_eq!(spent.rate, Some(50.0));

            spent.add(&turn(0, 30, None, 1000));
            assert_eq!(spent.rate, Some(30.0));

            // Untimed, or unanswered, and there is no rate to show.
            spent.add(&turn(0, 30, None, 0));
            assert_eq!(spent.rate, None);
            spent.add(&Finished::default());
            assert_eq!(spent.rate, None);
        }

        /// Days summed into a month keep every count and the newest speed.
        #[test]
        fn totals_merge_and_keep_the_newest_rate() {
            let mut month = Spent::default();
            let mut monday = Spent::default();
            monday.add(&turn(10, 100, Some(0.01), 2000));
            let mut tuesday = Spent::default();
            tuesday.add(&turn(10, 30, None, 1000));

            month.merge(&monday);
            month.merge(&tuesday);

            assert_eq!((month.input, month.output, month.answers), (20, 130, 2));
            assert_eq!(month.unpriced, 1);
            assert_eq!(month.cost, Some(0.01));
            assert_eq!(month.generating_ms, 3000);
            assert_eq!(month.rate, Some(30.0));

            // A day with no rate does not erase the one before it.
            month.merge(&Spent::default());
            assert_eq!(month.rate, Some(30.0));
        }

        /// Nothing counted is still an answer counted.
        #[test]
        fn an_answer_with_no_numbers_still_counts_as_one() {
            let mut spent = Spent::default();
            spent.add(&Finished::default());
            assert_eq!(spent.answers, 1);
            assert_eq!(spent.unpriced, 0);
            assert_eq!(spent.cost, None);
        }

        /// A service that named the dollars is believed over the table.
        #[test]
        fn a_price_the_service_named_is_kept() {
            let mut finished = turn(1_000_000, 0, Some(0.25), 0);
            finished.model = "gpt-5.2".to_string();
            price(&mut finished, "gpt-5.2", false);
            assert_eq!(finished.cost, Some(0.25));
        }

        /// The model that answered is priced, and the one asked for is only
        /// a fallback: a gateway asked for an alias answers with the real
        /// one, and that is what it bills.
        #[test]
        fn the_model_that_answered_is_the_one_priced() {
            let mut finished = turn(1_000_000, 0, None, 0);
            finished.model = "gpt-5-nano".to_string();
            price(&mut finished, "gpt-5.2", false);
            assert_eq!(finished.cost, Some(0.05));

            let mut finished = turn(1_000_000, 0, None, 0);
            price(&mut finished, "gpt-5.2", false);
            assert_eq!(finished.cost, Some(1.75));
        }

        /// A model on this machine costs nothing whatever it is called.
        #[test]
        fn a_local_model_is_never_priced() {
            let mut finished = turn(1_000_000, 1_000_000, None, 0);
            finished.model = "gpt-5.2".to_string();
            price(&mut finished, "gpt-5.2", true);
            assert_eq!(finished.cost, None);
        }

        /// A model nobody has priced is left unpriced rather than guessed.
        #[test]
        fn an_unknown_model_is_left_unpriced() {
            let mut finished = turn(1_000, 1_000, None, 0);
            finished.model = "mystery-9b".to_string();
            price(&mut finished, "mystery-9b", false);
            assert_eq!(finished.cost, None);
        }

        /// Counting goes into the open conversation and nowhere else.
        #[test]
        fn spending_lands_on_the_open_conversation() {
            let chat = Chat::new();
            assert_eq!(chat.spend(&turn(1, 1, None, 0)), Spent::default());

            chat.begin("first", 0);
            let total = chat.spend(&turn(10, 5, Some(0.001), 0));
            assert_eq!((total.input, total.output, total.answers), (10, 5, 1));
            assert_eq!(chat.spent(), total);

            chat.begin("second", 1);
            assert_eq!(chat.spent(), Spent::default());
        }
    }

    mod one_conversation_per_question {
        use super::*;

        /// The whole point of the change. Tab used to join whatever came
        /// before, forever, with nothing on screen saying so.
        #[test]
        fn beginning_one_does_not_carry_the_last_one_into_it() {
            let chat = Chat::new();

            chat.begin("first", 0);
            said(&chat, "first", "an answer", 0);

            chat.begin("second", 10);

            let turns = chat.transcript();
            assert!(
                turns.is_empty(),
                "a new conversation started holding {} turns",
                turns.len(),
            );
        }

        #[test]
        fn a_follow_up_stays_in_the_conversation_it_was_asked_in() {
            let chat = Chat::new();

            chat.begin("first", 0);
            said(&chat, "first", "an answer", 0);
            said(&chat, "and another thing", "a second answer", 5);

            assert_eq!(chat.transcript().len(), 4);
        }

        /// Claude Code holds the conversation itself, so a session carried
        /// into a new one would continue the old conversation on its side
        /// while this side showed an empty transcript.
        #[test]
        fn a_new_conversation_does_not_inherit_the_last_ones_session() {
            let chat = Chat::new();

            chat.begin("first", 0);
            chat.set_session("session-abc".to_string());
            assert_eq!(chat.session().as_deref(), Some("session-abc"));

            chat.begin("second", 10);
            assert_eq!(chat.session(), None);
        }
    }

    mod what_is_offered_back {
        use super::*;

        #[test]
        fn the_one_just_left_is_offered() {
            let chat = Chat::new();
            chat.begin("what is a launcher", 100);
            said(&chat, "what is a launcher", "a thing", 100);

            let offer = chat.offer(160).expect("something to go back to");
            assert_eq!(offer.title, "what is a launcher");
            assert_eq!(offer.replies, 1);
            assert_eq!(offer.age, 60);
        }

        /// A question whose answer never arrived is not a place to return to.
        #[test]
        fn one_that_never_got_an_answer_is_not_offered() {
            let chat = Chat::new();
            chat.begin("this one failed", 100);
            chat.said(Message::user("this one failed"), 100);

            assert_eq!(chat.offer(120), None);
        }

        #[test]
        fn nothing_is_offered_before_anything_is_asked() {
            assert_eq!(Chat::new().offer(0), None);
        }

        /// It has to expire by itself. It is the only row in the root list
        /// that is about the past, and a row like that becomes furniture.
        #[test]
        fn it_stops_being_offered_once_it_is_stale() {
            let chat = Chat::new();
            chat.begin("ages ago", 0);
            said(&chat, "ages ago", "an answer", 0);

            assert!(chat.offer(KEEP_OFFERING).is_some(), "still fresh");
            assert_eq!(chat.offer(KEEP_OFFERING + 1), None, "a second past it");
        }

        /// Set aside is not deleted. The conversation you were just in is
        /// still the one you are most likely to want back.
        #[test]
        fn one_set_aside_is_still_offered() {
            let chat = Chat::new();
            chat.begin("still wanted", 0);
            said(&chat, "still wanted", "an answer", 0);

            chat.set_aside();

            assert_eq!(
                chat.offer(10).map(|offer| offer.title),
                Some("still wanted".to_string()),
            );
            assert!(chat.transcript().is_empty(), "and nothing is open");
        }

        /// The most recently spoken to, which is not the most recently begun:
        /// reopening an old one makes it the recent one again.
        #[test]
        fn the_most_recently_spoken_to_is_the_one_offered() {
            let chat = Chat::new();

            chat.begin("older", 0);
            said(&chat, "older", "an answer", 0);

            chat.begin("newer", 50);
            said(&chat, "newer", "an answer", 50);

            assert_eq!(
                chat.offer(60).map(|offer| offer.title),
                Some("newer".to_string()),
            );
        }
    }

    mod going_back {
        use super::*;

        #[test]
        fn a_filed_conversation_comes_back_whole() {
            let chat = Chat::new();

            chat.begin("the first thing", 0);
            said(&chat, "the first thing", "the first answer", 0);
            let id = chat.offer(1).expect("an offer").id;

            chat.begin("something else", 10);
            said(&chat, "something else", "another answer", 10);

            assert!(chat.resume(&id, 20), "it should still be here");

            let turns = chat.transcript();
            assert_eq!(turns.len(), 2);
            assert_eq!(turns[0].text, "the first thing");
            assert_eq!(turns[1].text, "the first answer");
        }

        /// The row offering one does not know whether it is open or filed, so
        /// resuming the open one has to work rather than fail.
        #[test]
        fn resuming_the_one_already_open_is_not_an_error() {
            let chat = Chat::new();
            chat.begin("open right now", 0);
            said(&chat, "open right now", "an answer", 0);

            let id = chat.offer(1).expect("an offer").id;

            assert!(chat.resume(&id, 2));
            assert_eq!(chat.transcript().len(), 2);
        }

        /// Going back must not throw away what you were in the middle of.
        #[test]
        fn what_was_open_is_filed_rather_than_lost() {
            let chat = Chat::new();

            chat.begin("the old one", 0);
            said(&chat, "the old one", "an answer", 0);
            let old = chat.offer(1).expect("an offer").id;

            chat.begin("the one in progress", 10);
            said(&chat, "the one in progress", "an answer", 10);
            let current = chat.offer(11).expect("an offer").id;

            chat.resume(&old, 20);
            assert!(chat.resume(&current, 30), "the interrupted one survived");
            assert_eq!(chat.transcript()[0].text, "the one in progress");
        }

        #[test]
        fn a_conversation_that_is_not_here_says_so() {
            assert!(!Chat::new().resume("chat:404", 0));
        }

        /// Ids have to be unique or resuming picks the wrong one, and two
        /// conversations begun in the same second is an ordinary thing.
        #[test]
        fn two_begun_in_the_same_second_are_still_told_apart() {
            let chat = Chat::new();

            chat.begin("one", 7);
            said(&chat, "one", "an answer", 7);
            let first = chat.offer(7).expect("an offer").id;

            chat.begin("two", 7);
            said(&chat, "two", "an answer", 7);
            let second = chat.offer(7).expect("an offer").id;

            assert_ne!(first, second);
        }

        /// Bounded, because they are held in memory for as long as Flashrail runs.
        #[test]
        fn only_so_many_are_kept() {
            let chat = Chat::new();

            for n in 0..(KEEP_PAST as i64 + 5) {
                chat.begin(&format!("question {n}"), n);
                said(&chat, "q", "an answer", n);
            }

            let held = chat.held.lock().expect("the lock");
            assert_eq!(held.past.len(), KEEP_PAST);
        }
    }

    mod the_list_of_them {
        use super::*;

        #[test]
        fn the_open_one_is_listed_and_marked() {
            let chat = Chat::new();
            chat.begin("what is open", 0);
            said(&chat, "what is open", "an answer", 0);

            let all = chat.summaries(30);
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].title, "what is open");
            assert_eq!(all[0].age, 30);
            assert!(all[0].open, "the one being had is the one to say so about");
        }

        /// Newest first, which is not the order they were begun in: reopening
        /// an old one makes it the recent one again.
        #[test]
        fn they_are_ordered_by_when_each_was_last_spoken_to() {
            let chat = Chat::new();

            chat.begin("oldest", 0);
            said(&chat, "oldest", "a", 0);
            chat.begin("middle", 10);
            said(&chat, "middle", "a", 10);
            chat.begin("newest", 20);
            said(&chat, "newest", "a", 20);

            let titles: Vec<String> = chat.summaries(30).into_iter().map(|s| s.title).collect();
            assert_eq!(titles, vec!["newest", "middle", "oldest"]);
        }

        /// Unlike the row offering one back, this list holds everything. A
        /// question that failed is still something somebody asked, and hiding
        /// it from the only place it can be deleted would strand it.
        #[test]
        fn one_with_no_answer_is_still_listed() {
            let chat = Chat::new();
            chat.begin("this failed", 0);
            chat.said(Message::user("this failed"), 0);

            assert_eq!(chat.summaries(1).len(), 1);
            assert_eq!(chat.offer(1), None, "but it is not offered back");
        }
    }

    mod forgetting {
        use super::*;

        #[test]
        fn one_that_was_filed_goes() {
            let chat = Chat::new();
            chat.begin("keep me", 0);
            said(&chat, "keep me", "a", 0);
            chat.begin("delete me", 10);
            said(&chat, "delete me", "a", 10);

            let doomed = chat.summaries(11)[0].id.clone();
            assert!(chat.forget(&doomed));

            let titles: Vec<String> = chat.summaries(11).into_iter().map(|s| s.title).collect();
            assert_eq!(titles, vec!["keep me"]);
        }

        /// Deleting the one being had closes it rather than leaving a
        /// conversation on screen that nothing holds any more.
        #[test]
        fn the_open_one_goes_and_leaves_nothing_open() {
            let chat = Chat::new();
            chat.begin("the open one", 0);
            said(&chat, "the open one", "a", 0);

            let open = chat.summaries(1)[0].id.clone();
            assert!(chat.forget(&open));

            assert!(chat.summaries(1).is_empty());
            assert!(chat.transcript().is_empty());
        }

        #[test]
        fn forgetting_one_that_is_not_here_says_so() {
            assert!(!Chat::new().forget("chat:404"));
        }
    }

    mod across_a_restart {
        use super::*;

        fn a_directory(name: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir().join(format!("flashrail-chat-{name}"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a directory");
            dir
        }

        #[test]
        fn what_was_said_survives() {
            let dir = a_directory("survives");

            let before = Chat::new();
            // What the app does before anything else, and what the guard on
            // `save` now requires: never write over a file nobody read.
            before.load(&dir);
            before.begin("asked yesterday", 100);
            said(&before, "asked yesterday", "answered yesterday", 100);
            before.write_to(&dir).expect("written");

            let after = Chat::new();
            after.load(&dir);

            let all = after.summaries(200);
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].title, "asked yesterday");
            assert_eq!(all[0].replies, 1);
        }

        /// Yesterday's conversation is somewhere to go back to, not somewhere
        /// to be when the launcher next appears.
        #[test]
        fn nothing_is_open_after_a_restart() {
            let dir = a_directory("nothing-open");

            let before = Chat::new();
            // What the app does before anything else, and what the guard on
            // `save` now requires: never write over a file nobody read.
            before.load(&dir);
            before.begin("asked yesterday", 100);
            said(&before, "asked yesterday", "an answer", 100);
            before.write_to(&dir).expect("written");

            let after = Chat::new();
            after.load(&dir);

            assert!(after.transcript().is_empty());
            assert!(!after.summaries(200)[0].open);
        }

        /// The whole point of saving them: reopening one from a previous run
        /// has to give back what was said, not an empty conversation.
        #[test]
        fn one_from_before_can_be_reopened_whole() {
            let dir = a_directory("reopened");

            let before = Chat::new();
            // What the app does before anything else, and what the guard on
            // `save` now requires: never write over a file nobody read.
            before.load(&dir);
            before.begin("the question", 100);
            said(&before, "the question", "the answer", 100);
            before.write_to(&dir).expect("written");

            let after = Chat::new();
            after.load(&dir);

            let id = after.summaries(200)[0].id.clone();
            assert!(after.resume(&id, 200));

            let turns = after.transcript();
            assert_eq!(turns.len(), 2);
            assert_eq!(turns[1].text, "the answer");
        }

        /// A session id belongs to a running CLI. Kept across a restart it
        /// would make the first follow-up fail with somebody else's error
        /// about a session that is not there.
        #[test]
        fn a_cli_session_is_not_carried_across() {
            let dir = a_directory("no-session");

            let before = Chat::new();
            // What the app does before anything else, and what the guard on
            // `save` now requires: never write over a file nobody read.
            before.load(&dir);
            before.begin("asked", 0);
            said(&before, "asked", "an answer", 0);
            before.set_session("session-abc".to_string());
            before.write_to(&dir).expect("written");

            let after = Chat::new();
            after.load(&dir);
            let id = after.summaries(1)[0].id.clone();
            after.resume(&id, 1);

            assert_eq!(after.session(), None);
        }

        /// A restart must not mint an id that a saved conversation already
        /// has, or resuming picks whichever the search finds first.
        #[test]
        fn a_new_conversation_after_a_restart_does_not_reuse_an_id() {
            let dir = a_directory("ids");

            let before = Chat::new();
            for n in 0..3 {
                before.begin(&format!("question {n}"), n);
                said(&before, "q", "a", n);
            }
            before.write_to(&dir).expect("written");

            let after = Chat::new();
            after.load(&dir);
            after.begin("brand new", 100);
            said(&after, "brand new", "a", 100);

            let ids: Vec<String> = after.summaries(100).into_iter().map(|s| s.id).collect();
            let mut unique = ids.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(ids.len(), unique.len(), "an id came back twice: {ids:?}");
        }

        /// A file written before attachments existed.
        ///
        /// Exactly the shape that was on disk, keys and all. If this stops
        /// parsing, every conversation somebody has ever had is silently
        /// replaced by an empty list the next time anything is asked.
        #[test]
        fn a_file_from_an_older_build_still_reads() {
            let dir = a_directory("older");
            std::fs::write(
                dir.join(FILE),
                r#"[{"id":"chat:1","title":"what windows are open","last":1788201736,
                     "messages":[{"role":"user","content":"what windows are open"},
                                 {"role":"assistant","content":"eleven"}]}]"#,
            )
            .expect("written");

            let chat = Chat::new();
            chat.load(&dir);

            let all = chat.summaries(1788201800);
            assert_eq!(all.len(), 1, "an older file was thrown away");
            assert_eq!(all[0].title, "what windows are open");
            assert_eq!(all[0].replies, 1);

            // Nothing was counted back then, and nothing is the number.
            assert!(chat.resume("chat:1", 1788201800));
            assert_eq!(chat.spent(), Spent::default());
        }

        /// What a conversation cost goes to disk with it, so reopening one
        /// tomorrow still says what it came to.
        #[test]
        fn what_was_spent_survives_a_restart() {
            let dir = a_directory("spent");
            let chat = Chat::new();
            chat.load(&dir);
            chat.begin("first", 0);
            said(&chat, "first", "an answer", 0);
            chat.spend(&Finished {
                usage: Some(Usage {
                    input: 100,
                    output: 40,
                }),
                cost: Some(0.5),
                generating_ms: 2000,
                ..Finished::default()
            });
            chat.write_to(&dir).expect("written");

            let again = Chat::new();
            again.load(&dir);
            assert!(again.resume("chat:1", 10));

            let spent = again.spent();
            assert_eq!((spent.input, spent.output, spent.answers), (100, 40, 1));
            assert_eq!(spent.cost, Some(0.5));
            assert_eq!(spent.rate, Some(20.0));
        }

        /*
         * The one that turns a bad read into a permanent loss.
         *
         * Loading tolerates a file it cannot parse, which is right. Saving
         * then wrote whatever was in memory over the top, which for a failed
         * load is nothing at all: one unreadable byte and every conversation
         * is gone, with no way back and nothing said about it.
         */
        #[test]
        fn a_file_that_could_not_be_read_is_not_overwritten() {
            let dir = a_directory("kept");
            let nonsense = "{not json at all";
            std::fs::write(dir.join(FILE), nonsense).expect("written");

            let chat = Chat::new();
            chat.load(&dir);
            chat.begin("something new", 0);
            said(&chat, "something new", "an answer", 0);
            chat.write_to(&dir).expect("written");

            let aside = std::fs::read_to_string(dir.join(BROKEN)).expect("kept aside");
            assert_eq!(aside, nonsense, "what could not be read was thrown away");

            // Read back through the store rather than off the bytes, because
            // what the bytes look like is `json_store`'s business and this is
            // asking whether the conversation survived.
            let after = Chat::new();
            after.load(&dir);
            assert_eq!(
                after.summaries(0).len(),
                1,
                "the new conversation was not saved"
            );
        }

        /*
         * The failure that has no symptom.
         *
         * Saving writes what is in memory over the file, and before a load
         * there is nothing in memory. One save that got in first would replace
         * every conversation with an empty list, and nothing about that looks
         * wrong at the time: the window simply says nothing has been asked.
         */
        #[test]
        fn nothing_is_written_over_a_file_that_was_never_read() {
            let dir = a_directory("unread");

            let first = Chat::new();
            first.begin("worth keeping", 0);
            said(&first, "worth keeping", "an answer", 0);
            first.load(&dir);
            first.write_to(&dir).expect("written");

            // A second `Chat` that never loaded, doing what it does.
            let careless = Chat::new();
            careless.begin("brand new", 10);
            said(&careless, "brand new", "an answer", 10);
            let _ = careless.write_to(&dir);

            let after = Chat::new();
            after.load(&dir);

            let titles: Vec<String> = after.summaries(20).into_iter().map(|s| s.title).collect();
            assert_eq!(titles, vec!["worth keeping"], "the file was written over");
        }

        /// Having read an empty machine counts as having read it, or the very
        /// first conversation anybody has could never be saved.
        #[test]
        fn a_machine_with_no_history_can_still_save_its_first_conversation() {
            let dir = a_directory("first-ever");

            let chat = Chat::new();
            chat.load(&dir);
            chat.begin("the first thing", 0);
            said(&chat, "the first thing", "an answer", 0);
            chat.write_to(&dir).expect("written");

            let after = Chat::new();
            after.load(&dir);
            assert_eq!(after.summaries(1).len(), 1);
        }

        /// A save that does not happen says so rather than returning quietly.
        ///
        /// This used to be `let _ = std::fs::write(...)`, so a full disk, a
        /// read-only data directory or a file another process was holding
        /// meant every conversation from that session was gone at the next
        /// start with nothing at any point suggesting it. Nothing on screen
        /// changes when a save fails: the conversation is still there, in
        /// memory, looking saved.
        ///
        /// A directory standing where the file goes is the failure that can be
        /// arranged on any machine. What it stands in for is the ones that
        /// cannot: the disk being full, and the folder being denied.
        #[test]
        fn a_save_that_cannot_be_written_says_so() {
            let dir = a_directory("unwritable");

            // Something that is not a file, exactly where the file belongs.
            std::fs::create_dir_all(dir.join(FILE)).expect("a directory in the way");

            let chat = Chat::new();
            chat.load(&dir);
            chat.begin("worth keeping", 0);
            said(&chat, "worth keeping", "an answer", 0);

            assert!(
                chat.write_to(&dir).is_err(),
                "a save that did not happen reported success, so the loss is silent"
            );
        }

        #[test]
        fn a_missing_file_is_not_a_problem() {
            let chat = Chat::new();
            chat.load(&std::env::temp_dir().join("flashrail-chat-nothing-here"));
            assert!(chat.summaries(0).is_empty());
        }

        /// A file somebody edited, or one written by a version that shaped
        /// them differently. Starting empty beats refusing to start.
        #[test]
        fn a_file_full_of_nonsense_is_not_a_problem() {
            let dir = a_directory("nonsense");
            std::fs::write(dir.join(FILE), "{not json at all").expect("written");

            let chat = Chat::new();
            chat.load(&dir);
            assert!(chat.summaries(0).is_empty());
        }
    }

    mod naming_one {
        use super::*;

        #[test]
        fn a_short_question_is_its_own_name() {
            assert_eq!(shorten("  what time is it  "), "what time is it");
        }

        #[test]
        fn a_long_one_is_cut_and_says_it_was() {
            let name = shorten(&"a".repeat(200));
            assert_eq!(name.chars().count(), TITLE);
            assert!(name.ends_with('\u{2026}'));
        }

        /// A question can hold anything, and cutting a String by bytes in the
        /// middle of a character panics rather than truncating.
        #[test]
        fn cutting_one_full_of_wide_characters_does_not_panic() {
            let name = shorten(&"\u{1f600}".repeat(120));
            assert_eq!(name.chars().count(), TITLE);
        }
    }

    mod what_a_turn_records {
        use super::super::{Step, Telling, Told, Used, KEEP_PARTS, KEEP_THINKING};
        use super::*;
        use crate::ai::openai::Part;

        fn a_step(id: &str) -> Told {
            Told::Using(Step {
                id: id.to_string(),
                tool: "read_file".to_string(),
                subject: "notes.txt".to_string(),
            })
        }

        /// Words arrive a few characters at a time and are one paragraph,
        /// not one part per delta.
        #[test]
        fn text_that_arrives_in_pieces_is_one_part() {
            let mut telling = Telling::default();
            telling.record(Told::Text("Hel".into()));
            telling.record(Told::Text("lo".into()));

            assert_eq!(telling.whole, "Hello");
            assert_eq!(
                telling.finish(),
                vec![Part::Text {
                    text: "Hello".into()
                }]
            );
        }

        /// A newline between two calls is not a paragraph.
        #[test]
        fn whitespace_on_its_own_starts_nothing() {
            let mut telling = Telling::default();
            telling.record(a_step("a"));
            telling.record(Told::Text("\n".into()));
            telling.record(a_step("b"));

            let parts = telling.finish();
            assert_eq!(parts.len(), 2, "{parts:?}");
            assert!(parts.iter().all(|part| matches!(part, Part::Step { .. })));
        }

        /// A step after words starts a new paragraph after it, so the order
        /// on screen is the order it happened.
        #[test]
        fn a_step_between_words_keeps_them_apart() {
            let mut telling = Telling::default();
            telling.record(Told::Text("Looking.".into()));
            telling.record(a_step("a"));
            telling.record(Told::Text("Found it.".into()));

            let parts = telling.finish();
            assert_eq!(parts.len(), 3, "{parts:?}");
            assert!(matches!(&parts[0], Part::Text { text } if text == "Looking."));
            assert!(matches!(&parts[1], Part::Step { .. }));
            assert!(matches!(&parts[2], Part::Text { text } if text == "Found it."));
        }

        #[test]
        fn thinking_is_capped() {
            let mut telling = Telling::default();
            for _ in 0..(KEEP_THINKING / 100 + 2) {
                telling.record(Told::Thinking("x".repeat(100)));
            }

            let parts = telling.finish();
            let Some(Part::Thinking { text, .. }) = parts.first() else {
                panic!("no thinking: {parts:?}");
            };
            assert_eq!(text.len(), KEEP_THINKING);
            assert_eq!(parts.len(), 1);
        }

        /// The cap must not land inside a character.
        #[test]
        fn the_cap_lands_on_a_character_boundary() {
            let mut telling = Telling::default();
            telling.record(Told::Thinking("é".repeat(KEEP_THINKING)));

            let parts = telling.finish();
            let Some(Part::Thinking { text, .. }) = parts.first() else {
                panic!("no thinking: {parts:?}");
            };
            assert!(text.len() <= KEEP_THINKING);
            assert!(text.chars().all(|c| c == 'é'));
        }

        /// Thinking is timed from its first piece to whatever follows it.
        #[test]
        fn thinking_is_timed_once_something_follows() {
            let mut telling = Telling::default();
            telling.record(Told::Thinking("hmm".into()));
            telling.record(Told::Text("eleven".into()));

            let parts = telling.finish();
            assert!(
                matches!(&parts[0], Part::Thinking { ms: Some(_), .. }),
                "{parts:?}"
            );
        }

        #[test]
        fn a_step_is_marked_finished_by_its_id() {
            let mut telling = Telling::default();
            telling.record(a_step("a"));
            telling.record(a_step("b"));
            telling.record(Told::Used(Used {
                id: "a".into(),
                ok: false,
            }));

            let parts = telling.finish();
            assert!(matches!(&parts[0], Part::Step { ok: Some(false), .. }), "{parts:?}");
            assert!(matches!(&parts[1], Part::Step { ok: None, .. }), "{parts:?}");
        }

        /// A result for a call nobody recorded is not a problem.
        #[test]
        fn a_result_for_an_unknown_call_is_ignored() {
            let mut telling = Telling::default();
            telling.record(Told::Used(Used {
                id: "nobody".into(),
                ok: true,
            }));
            assert!(telling.finish().is_empty());
        }

        /// Too many steps drop the oldest steps. The words stay.
        #[test]
        fn too_many_parts_drop_the_oldest_steps_first() {
            let mut telling = Telling::default();
            telling.record(Told::Text("first".into()));
            for n in 0..(KEEP_PARTS + 5) {
                telling.record(a_step(&n.to_string()));
            }

            let parts = telling.finish();
            assert_eq!(parts.len(), KEEP_PARTS);
            assert!(matches!(&parts[0], Part::Text { text } if text == "first"));
            assert!(matches!(&parts[1], Part::Step { id, .. } if id == "6"), "{:?}", parts[1]);
        }

        /// The working comes back with the answer after a restart, which is
        /// the whole reason it is stored rather than held by the window.
        #[test]
        fn parts_survive_a_restart() {
            let dir = std::env::temp_dir().join(format!(
                "flashrail-chat-parts-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a directory");

            let mut telling = Telling::default();
            telling.record(Told::Thinking("hmm".into()));
            telling.record(a_step("a"));
            telling.record(Told::Used(Used {
                id: "a".into(),
                ok: true,
            }));
            telling.record(Told::Text("eleven".into()));

            let chat = Chat::new();
            chat.load(&dir);
            chat.begin("what is in notes", 0);
            chat.said(Message::user("what is in notes"), 0);
            chat.said(Message::assistant("eleven").with_parts(telling.finish()), 0);
            chat.write_to(&dir).expect("written");

            let after = Chat::new();
            after.load(&dir);
            let id = after.summaries(1)[0].id.clone();
            assert!(after.resume(&id, 1));

            let turns = after.transcript();
            assert_eq!(turns.len(), 2);
            assert_eq!(turns[0].parts.len(), 0, "a question has no parts");
            assert_eq!(turns[1].parts.len(), 3, "{:?}", turns[1].parts);
            assert!(matches!(&turns[1].parts[1], Part::Step { ok: Some(true), .. }));

            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    mod bounding_a_conversation {
        use super::super::{trim, KEEP_ATTACHED_BYTES, KEEP_TURNS};
        use crate::ai::openai::{Attached, Message};

        fn said(role: &str, text: &str) -> Message {
            Message {
                role: role.to_string(),
                content: text.to_string(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                attachments: Vec::new(),
                parts: Vec::new(),
                declined: false,
                replay: Vec::new(),
            }
        }

        fn with_picture(bytes: usize) -> Message {
            let mut message = said("user", "what is this");
            message.attachments.push(Attached {
                name: "screenshot.png".to_string(),
                kind: "image".to_string(),
                body: "x".repeat(bytes),
                bytes,
            });
            message
        }

        /// A conversation somebody keeps returning to does not grow forever.
        ///
        /// It is held in memory in full, written to disk in full, and cloned
        /// in full for every question asked, because the whole history is
        /// what a service is sent.
        #[test]
        fn the_oldest_turns_fall_out() {
            let mut messages: Vec<Message> = (0..KEEP_TURNS + 10)
                .map(|n| said("user", &format!("question {n}")))
                .collect();

            trim(&mut messages);

            assert_eq!(messages.len(), KEEP_TURNS);
            assert_eq!(
                messages[0].content, "question 10",
                "the wrong end was dropped"
            );
        }

        /// The instructions are not a turn and do not fall out with them.
        ///
        /// Dropping them because they happen to be oldest would change how the
        /// model answers halfway through a conversation, which reads as it
        /// getting worse the longer you talk to it.
        #[test]
        fn the_system_message_stays_wherever_it_is() {
            let mut messages = vec![said("system", "you are Flashrail")];
            messages.extend((0..KEEP_TURNS + 10).map(|n| said("user", &format!("q{n}"))));

            trim(&mut messages);

            assert_eq!(messages[0].role, "system", "the instructions were dropped");
        }

        /// The newest pictures are kept and the older bodies are let go.
        ///
        /// An attachment is a data URI, so a screenshot handed over is a
        /// couple of megabytes of base64 in the message it came with.
        #[test]
        fn old_picture_bodies_are_dropped_and_the_newest_kept() {
            let big = KEEP_ATTACHED_BYTES / 2 + 1;
            let mut messages = vec![with_picture(big), with_picture(big), with_picture(big)];

            trim(&mut messages);

            assert!(
                messages[2].attachments[0].body.is_empty() == false,
                "the newest picture was dropped"
            );
            assert!(
                messages[0].attachments[0].body.is_empty(),
                "an old picture body was kept and the budget means nothing"
            );
        }

        /// What is dropped still says what it was.
        #[test]
        fn a_dropped_picture_keeps_its_name_and_size() {
            let big = KEEP_ATTACHED_BYTES + 1;
            let mut messages = vec![with_picture(big), with_picture(big)];

            trim(&mut messages);

            let gone = &messages[0].attachments[0];
            assert!(gone.body.is_empty());
            assert_eq!(gone.name, "screenshot.png");
            assert_eq!(gone.bytes, big, "the chip would show the wrong size");
        }

        /// A picture is counted as the file it was, so one at the size a picture
        /// may be attached at stays with its question for the follow-up, though
        /// its data URI is a third larger.
        #[test]
        fn a_picture_at_the_attach_limit_stays_with_its_question() {
            let mut asked = said("user", "what is this");
            asked.attachments.push(Attached {
                name: "screenshot.png".to_string(),
                kind: "image".to_string(),
                body: "x".repeat(KEEP_ATTACHED_BYTES / 3 * 4 + 24),
                bytes: KEEP_ATTACHED_BYTES,
            });
            let mut messages = vec![with_picture(1024), asked.clone(), said("assistant", "a screenshot")];

            trim(&mut messages);

            assert_eq!(messages[1], asked, "the picture asked about was dropped");
            assert!(messages[0].attachments[0].body.is_empty(), "an older picture outlived the budget");
        }

        /// The question being asked keeps everything it was handed, past the
        /// budget, until it is answered; then the budget applies to it too.
        #[test]
        fn the_question_being_asked_keeps_every_picture_until_it_is_answered() {
            let mut asked = said("user", "compare these");
            for name in ["left.png", "right.png"] {
                let bytes = KEEP_ATTACHED_BYTES / 2 + KEEP_ATTACHED_BYTES / 4;
                asked.attachments.push(Attached { name: name.to_string(), kind: "image".to_string(), body: "x".repeat(bytes), bytes });
            }
            let mut messages = vec![with_picture(1024), asked.clone()];

            trim(&mut messages);

            assert_eq!(messages[1], asked, "a picture of the question being asked was dropped");
            assert!(messages[0].attachments[0].body.is_empty(), "an older picture outlived the budget");

            messages.push(said("assistant", "the left one"));
            trim(&mut messages);

            assert!(!messages[1].attachments[0].body.is_empty());
            assert!(messages[1].attachments[1].body.is_empty(), "an answered question kept more than the budget");
        }

        /// A short conversation is left exactly as it is.
        #[test]
        fn an_ordinary_conversation_is_untouched() {
            let mut messages = vec![said("user", "hello"), said("assistant", "hello")];
            let before = messages.clone();

            trim(&mut messages);

            assert_eq!(messages.len(), before.len());
            assert_eq!(messages[0].content, "hello");
        }
    }

    mod who_pays {
        use super::*;

        fn billed(billed: Billed, cost: Option<f64>) -> Finished {
            Finished {
                usage: Some(Usage { input: 10, output: 5 }),
                cost,
                billed,
                ..Finished::default()
            }
        }

        #[test]
        fn claude_code_counts_only_the_new_turn_after_resume() {
            let (first, total) = cli_turn_cost(Some(0.25), false, 0.0);
            assert_eq!((first, total), (Some(0.25), 0.25));
            let (second, total) = cli_turn_cost(Some(0.40), false, total);
            assert!((second.expect("priced") - 0.15).abs() < 1e-12);
            assert_eq!(total, 0.40);
            let (restarted, total) = cli_turn_cost(Some(0.05), false, total);
            assert_eq!((restarted, total), (Some(0.05), 0.05));
        }

        #[test]
        fn a_stopped_turn_keeps_the_session_total() {
            assert_eq!(cli_turn_cost(None, true, 0.40), (None, 0.40));
            assert_eq!(cli_turn_cost(Some(0.55), true, 0.40), (Some(0.55), 0.40));
            assert_eq!(cli_turn_cost(None, false, 0.40), (None, 0.40));
            assert_eq!(cli_turn_cost(Some(0.0), false, 0.40), (Some(0.0), 0.40));
        }

        #[test]
        fn switching_to_claude_code_carries_the_transcript_without_the_new_question() {
            let picture = Message::with(
                "what is this",
                vec![Attached {
                    name: "shot.png".into(),
                    kind: "image".into(),
                    body: "data:image/png;base64,AAAA".into(),
                    bytes: 4,
                }],
            );
            let messages = vec![
                Message::system("be brief"),
                picture,
                Message::assistant("a cat"),
                Message::user("and its name?"),
            ];
            assert_eq!(
                carried(&messages, "and its name?"),
                "Here is our conversation so far.\n\nMe: what is this (attached: shot.png)\n\nYou: a cat\n\nNow: and its name?"
            );
            assert_eq!(carried(&[Message::user("hello")], "hello"), "hello");
            assert_eq!(
                carried(&[Message::user("hello"), Message::user("hello")], "hello"),
                "hello",
                "a question that failed is not carried as history"
            );
        }

        #[test]
        fn spent_add_per_billing() {
            let mut spent = Spent::default();
            spent.add(&billed(Billed::Yes, Some(0.02)));
            spent.add(&billed(Billed::Yes, None));
            spent.add(&billed(Billed::Free, Some(0.0)));
            spent.add(&billed(Billed::FreePlan, Some(0.01)));
            spent.add(&billed(Billed::Maybe, Some(0.03)));
            spent.add(&billed(Billed::Maybe, None));
            spent.add(&billed(Billed::Included, Some(0.5)));

            assert_eq!(spent.answers, 7);
            assert_eq!(spent.cost, Some(0.02));
            assert_eq!(spent.unpriced, 2);
            assert_eq!((spent.free, spent.free_plan, spent.included), (1, 1, 1));
            assert_eq!(spent.maybe, Some(0.03));
            assert_eq!(spent.worth, Some(0.5));
            assert_eq!((spent.input, spent.output), (70, 35));
        }
    }

    #[test]
    fn subject_in_extracts_url_folder_and_filter() {
        assert_eq!(
            subject_in(&serde_json::json!({ "url": "https://example.com/docs" })),
            "https://example.com/docs"
        );
        assert_eq!(
            subject_in(&serde_json::json!({ "filter": "chrome" })),
            "chrome"
        );
        assert_eq!(
            subject_in(&serde_json::json!({ "folder": "downloads" })),
            "downloads"
        );
        assert_eq!(
            subject_in(&serde_json::json!({ "query": "*.msi", "folder": "downloads" })),
            "*.msi"
        );
        assert_eq!(subject_in(&serde_json::json!({})), "");
    }
}
