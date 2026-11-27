//! The questions Flashrail asks a person, drawn as a card inside the launcher.
//!
//! A question is state with a lifetime, a queue and a quit rule, so it lives here and the
//! launcher only draws the front one (SECTION-CS3 2). One question is in front at a time and the
//! rest wait their turn, except that one with a deadline goes to the front: it is counting down,
//! and a person who cannot see it cannot answer it before it runs out.
//!
//! Every way out that is not a deliberate press of the confirm button is a no: Cancel, Escape, a
//! withdrawal by the asker, the asker going away, the launcher hiding for a question that lapses
//! with it, and the quit.
//!
//! Nothing here runs at rest: an empty queue behind a mutex, and one bus event published on each
//! change. A question asked while the launcher is hidden summons it, since the person who asked is
//! waiting on the answer (SECTION-CS3 5).

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Instant;

use crate::core::Core;

/// Who is asking, which says who may take the question back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asker {
    /// Flashrail itself, by the name of what asks: `"quit-all"`, `"display-mode"`, `"power"`.
    Flashrail(&'static str),
    /// An extension's command, by its session: the session ending withdraws it.
    Extension { session: String },
    /// The model, through an action it ran: stopping the turn withdraws it.
    Model,
}

/// One question as its asker puts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub asker: Asker,
    pub title: String,
    pub text: String,
    /// The confirm button's word, and Cancel's.
    pub confirm: String,
    pub cancel: String,
    /// The confirm button takes something away: drawn in the danger ink.
    pub destructive: bool,
    /// When the asker gives up and answers for itself; drawn as a countdown.
    pub deadline: Option<Instant>,
    /// Withdrawn when the launcher hides: a question about the row somebody was looking at.
    pub lapses: bool,
}

impl Question {
    /// A question with Cancel for its cancel button, no deadline, that stays through a hide.
    pub fn new(asker: Asker, title: &str, text: &str, confirm: &str) -> Question {
        Question {
            asker,
            title: title.to_string(),
            text: text.to_string(),
            confirm: confirm.to_string(),
            cancel: "Cancel".to_string(),
            destructive: false,
            deadline: None,
            lapses: false,
        }
    }
}

/// How a question ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The confirm button, pressed on purpose.
    Confirmed,
    /// Cancel or Escape.
    Cancelled,
    /// Taken back by its asker, its session, its turn or a hide.
    Withdrawn,
    /// Flashrail is quitting.
    Quit,
}

impl Answer {
    /// Whether this is a yes: only a deliberate press of the confirm button is.
    pub fn confirmed(self) -> bool {
        self == Answer::Confirmed
    }
}

/// What runs if Flashrail quits with the question still up, taken by whichever comes first: the
/// asker's own follow-up or the quit, so it runs exactly once.
pub type AtQuit = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// An [`AtQuit`] holding `work`.
pub fn at_quit(work: impl FnOnce() + Send + 'static) -> AtQuit {
    Arc::new(Mutex::new(Some(Box::new(work))))
}

/// Takes the work out of `at_quit`: `Some` for the one caller that gets it.
pub fn take(at_quit: &AtQuit) -> Option<Box<dyn FnOnce() + Send>> {
    at_quit.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// The front question as the launcher draws it, with how many wait behind it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontQuestion {
    /// Counts every change of the queue: a window ignores a front older than one it has drawn.
    pub generation: u64,
    pub id: u64,
    pub title: String,
    pub text: String,
    pub confirm: String,
    pub cancel: String,
    pub destructive: bool,
    /// How many questions wait behind this one.
    pub behind: usize,
    /// When the asker answers for itself, for the countdown the card draws.
    #[serde(skip)]
    pub deadline: Option<Instant>,
}

/// The front question changed: `None` once nothing is waiting.
pub struct QuestionChanged;

impl crate::bus::Event for QuestionChanged {
    const NAME: &'static str = "flashrail://question-changed";
    type Payload = Option<FrontQuestion>;
}

struct Pending {
    id: u64,
    question: Question,
    answer: Option<tokio::sync::oneshot::Sender<Answer>>,
    at_quit: Option<AtQuit>,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Pending>,
    generation: u64,
}

/// The questions waiting on a person, front first.
#[derive(Default)]
pub struct Questions {
    queue: Mutex<Queue>,
    next_id: AtomicU64,
}

/// A question asked: its id, and its answer arriving later. Dropped before it is answered, it
/// withdraws its question, so an asker that gave up never leaves a card nobody waits on.
pub struct Asked {
    pub id: u64,
    core: &'static Core,
    answer: tokio::sync::oneshot::Receiver<Answer>,
    done: bool,
}

impl Future for Asked {
    type Output = Answer;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Answer> {
        match Pin::new(&mut self.answer).poll(cx) {
            Poll::Ready(answer) => {
                self.done = true;
                // A sender dropped unanswered is a question that went without one.
                Poll::Ready(answer.unwrap_or(Answer::Withdrawn))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if !self.done {
            self.core.questions.withdraw(self.core, self.id);
        }
    }
}

impl Questions {
    /// Asks `question`; its answer arrives on what this returns. Summons the launcher when it is
    /// hidden, since the person who asked is waiting on the answer.
    pub fn ask(&self, core: &'static Core, question: Question, at_quit: Option<AtQuit>) -> Asked {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (send, answer) = tokio::sync::oneshot::channel();
        {
            let mut queue = self.lock();
            // A question with a deadline goes ahead of every question without one, behind those
            // with one already: the countdown must be on screen to be answered in time (m14).
            let at = if question.deadline.is_some() {
                queue
                    .waiting
                    .iter()
                    .take_while(|one| one.question.deadline.is_some())
                    .count()
            } else {
                queue.waiting.len()
            };
            queue.waiting.insert(
                at,
                Pending {
                    id,
                    question,
                    answer: Some(send),
                    at_quit,
                },
            );
            queue.generation += 1;
        }
        // Published once the lock is let go (m8): a subscriber that reads the front again
        // never waits on the queue's own lock.
        self.publish(core);
        // A shown launcher can be behind another window (dismissal on focus loss off): the
        // presenter brings it in front unless it is the active window already.
        if core.shell.visible(crate::presenter::Window::Launcher) {
            core.shell.forward_launcher();
        } else {
            crate::summon::show_with(core, None);
        }
        Asked {
            id,
            core,
            answer,
            done: false,
        }
    }

    /// Asks, and waits for the answer on the calling thread: for the extension bridge's blocking
    /// lane. Asked from the UI thread, which draws the card and so could never be answered, it is
    /// cancelled at once without asking and said in the log.
    pub fn ask_and_wait(&self, core: &'static Core, question: Question) -> Answer {
        if crate::main_thread::is_marked() {
            crate::say!("a question was asked and waited on from the UI thread, which draws it, so it was cancelled without asking");
            return Answer::Cancelled;
        }
        let asked = self.ask(core, question, None);
        core.wait(asked).unwrap_or(Answer::Quit)
    }

    /// Answers question `id`. Returns whether it was waiting.
    pub fn answer(&self, core: &'static Core, id: u64, answer: Answer) -> bool {
        let taken = {
            let mut queue = self.lock();
            let Some(at) = queue.waiting.iter().position(|one| one.id == id) else {
                return false;
            };
            queue.generation += 1;
            queue.waiting.remove(at)
        };
        self.ended(core, taken.into_iter().collect(), answer);
        true
    }

    /// Takes question `id` back: it answers [`Answer::Withdrawn`].
    pub fn withdraw(&self, core: &'static Core, id: u64) -> bool {
        self.answer(core, id, Answer::Withdrawn)
    }

    /// Takes back every question the extension session `session` asked.
    pub fn withdraw_session(&self, core: &'static Core, session: &str) {
        self.withdraw_where(
            core,
            |asker| matches!(asker, Asker::Extension { session: of } if of == session),
        );
    }

    /// Takes back every question an extension asked: the host stopped.
    pub fn withdraw_extensions(&self, core: &'static Core) {
        self.withdraw_where(core, |asker| matches!(asker, Asker::Extension { .. }));
    }

    /// Takes back every question the model's turn asked: the turn was stopped.
    pub fn withdraw_model(&self, core: &'static Core) {
        self.withdraw_where(core, |asker| *asker == Asker::Model);
    }

    /// Takes back every question that lapses with the launcher: it was put away.
    pub fn withdraw_lapsing(&self, core: &'static Core) {
        let lapsing = {
            let mut queue = self.lock();
            let (gone, kept): (Vec<Pending>, Vec<Pending>) =
                queue.waiting.drain(..).partition(|one| one.question.lapses);
            queue.waiting = kept.into();
            if !gone.is_empty() {
                queue.generation += 1;
            }
            gone
        };
        self.ended(core, lapsing, Answer::Withdrawn);
    }

    fn withdraw_where(&self, core: &'static Core, whose: impl Fn(&Asker) -> bool) {
        let gone = {
            let mut queue = self.lock();
            let (gone, kept): (Vec<Pending>, Vec<Pending>) = queue
                .waiting
                .drain(..)
                .partition(|one| whose(&one.question.asker));
            queue.waiting = kept.into();
            if !gone.is_empty() {
                queue.generation += 1;
            }
            gone
        };
        self.ended(core, gone, Answer::Withdrawn);
    }

    /// Answers every question [`Answer::Quit`] and hands back each one's at-quit work, taken, for
    /// the shutdown to run. Called first by [`Core::shutdown`].
    pub fn end_all(&self) -> Vec<Box<dyn FnOnce() + Send>> {
        let all: Vec<Pending> = {
            let mut queue = self.lock();
            if !queue.waiting.is_empty() {
                queue.generation += 1;
            }
            queue.waiting.drain(..).collect()
        };
        let mut work = Vec::new();
        for mut one in all {
            if let Some(at_quit) = one.at_quit.take() {
                work.extend(take(&at_quit));
            }
            if let Some(answer) = one.answer.take() {
                let _ = answer.send(Answer::Quit);
            }
        }
        work
    }

    /// The front question and how many wait behind it.
    pub fn front(&self) -> Option<FrontQuestion> {
        let queue = self.lock();
        let first = queue.waiting.front()?;
        Some(FrontQuestion {
            generation: queue.generation,
            id: first.id,
            title: first.question.title.clone(),
            text: first.question.text.clone(),
            confirm: first.question.confirm.clone(),
            cancel: first.question.cancel.clone(),
            destructive: first.question.destructive,
            behind: queue.waiting.len() - 1,
            deadline: first.question.deadline,
        })
    }

    /// How many questions are waiting.
    pub fn waiting(&self) -> usize {
        self.lock().waiting.len()
    }

    /// Whether an extension's question waits on a person: its view must not be let go meanwhile.
    pub fn an_extension_waits(&self) -> bool {
        self.lock()
            .waiting
            .iter()
            .any(|one| matches!(one.question.asker, Asker::Extension { .. }))
    }

    /// What every ending does after the lock is let go: the answers sent, the front published,
    /// and a release armed again when the last extension question went with the launcher hidden.
    fn ended(&self, core: &'static Core, gone: Vec<Pending>, answer: Answer) {
        if gone.is_empty() {
            return;
        }
        let an_extension = gone
            .iter()
            .any(|one| matches!(one.question.asker, Asker::Extension { .. }));
        for mut one in gone {
            if let Some(send) = one.answer.take() {
                let _ = send.send(answer);
            }
        }
        self.publish(core);
        if an_extension {
            crate::sleep::waited_on(core);
        }
    }

    fn publish(&self, core: &'static Core) {
        core.bus.publish::<QuestionChanged>(self.front());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|p| p.into_inner())
    }
}
