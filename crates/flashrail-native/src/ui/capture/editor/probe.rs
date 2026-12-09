//! SCROLL mode's helper: asks a `ScrollProbe` job which part of a window
//! scrolls (`flashrail_core::scroll::parts`), so the capture screen can
//! light up the page instead of the whole window. One `ScrollProbe` job
//! serves the whole capture session and ends when the `Probe` is dropped.
//! One question is asked at a time; the newest one asked meanwhile waits
//! and goes next, older ones are dropped.

use std::rc::Rc;
use std::sync::mpsc;

use flashrail_core::scroll::parts::{Rect, ScrollAsk};

use super::wake::{waking_channel, Jobs, Waker, WakingReceiver, WakingSender};

pub use flashrail_core::scroll::probe::near;

/// A question: window handle and virtual-screen point.
pub type Ask = ScrollAsk;

type Answer = (Ask, Option<Rect>);

pub struct Probe {
    /// The lanes the probe job runs on; none where there are no jobs.
    jobs: Option<Rc<dyn Jobs>>,
    /// The session's job's questions, once it is started.
    asks: Option<mpsc::Sender<Ask>>,
    tx: WakingSender<Answer>,
    rx: WakingReceiver<Answer>,
    /// A question is on its way, and the one to ask once it answers.
    asking: bool,
    pending: Option<Ask>,
}

impl Probe {
    pub fn start(jobs: Option<Rc<dyn Jobs>>) -> Probe {
        let waker = jobs
            .as_ref()
            .map_or_else(Waker::none, |jobs| jobs.waker().clone());
        let (tx, rx) = waking_channel(&waker);
        Probe {
            jobs,
            asks: None,
            tx,
            rx,
            asking: false,
            pending: None,
        }
    }

    pub fn ask(&mut self, ask: Ask) {
        if self.asking {
            self.pending = Some(ask);
        } else {
            self.send(ask);
        }
    }

    /// The question goes to the session's job, which starts at the first
    /// (or again, when the last one ended).
    fn send(&mut self, ask: Ask) {
        let Some(jobs) = self.jobs.clone() else {
            return;
        };
        self.asking = true;
        if self
            .asks
            .as_ref()
            .is_some_and(|asks| asks.send(ask).is_ok())
        {
            return;
        }
        let (asks, asked) = mpsc::channel();
        let _ = asks.send(ask);
        self.asks = Some(asks);
        start_probe_job(jobs.as_ref(), asked, self.tx.clone(), ask);
    }

    /// Answers that came in since the last call; the question waiting is
    /// asked once they have.
    pub fn answers(&mut self) -> Vec<Answer> {
        let got: Vec<Answer> = self.rx.try_iter().collect();
        if !got.is_empty() {
            self.asking = false;
            if let Some(next) = self.pending.take() {
                self.send(next);
            }
        }
        got
    }
}

/// Starts a session's `ScrollProbe` job with `ask` its first question; a
/// start that fails answers on the job's own channel as a window with no
/// part that scrolls, and the next question tries a new job.
fn start_probe_job(
    jobs: &dyn Jobs,
    asks: mpsc::Receiver<Ask>,
    answer: WakingSender<Answer>,
    ask: Ask,
) {
    let failed = answer.clone();
    let listening = Box::new(move |ask: Ask, part: Option<Rect>| answer.send((ask, part)).is_ok());
    if jobs.probe(asks, listening).is_err() {
        let _ = failed.send((ask, None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::capture::editor::wake::StubJobs;

    fn stub() -> Rc<StubJobs> {
        Rc::new(StubJobs::new(Waker::none()))
    }

    #[test]
    fn a_probe_that_cannot_start_answers_no_part() {
        let jobs = stub();
        jobs.refuse.set(true);
        let mut probe = Probe::start(Some(jobs));
        probe.ask((7, (1, 2)));
        assert_eq!(probe.answers(), [((7, (1, 2)), None)]);
    }

    #[test]
    fn a_question_near_an_earlier_one_keeps_its_answer() {
        assert!(near((100, 100), (120, 80)) && !near((100, 100), (130, 100)));
    }

    #[test]
    fn one_question_is_asked_at_a_time_and_the_newest_waits_its_turn() {
        let jobs = stub();
        let mut probe = Probe::start(Some(jobs.clone()));
        probe.ask((1, (10, 10)));
        probe.ask((2, (20, 20)));
        probe.ask((3, (30, 30)));
        let (asked, answer) = jobs
            .probes
            .borrow_mut()
            .pop()
            .expect("the job started once");
        assert_eq!(asked.try_recv().ok(), Some((1, (10, 10))));
        assert!(asked.try_recv().is_err(), "the others wait for the answer");
        assert!(answer((1, (10, 10)), Some((0, 0, 50, 50))));
        assert_eq!(probe.answers(), [((1, (10, 10)), Some((0, 0, 50, 50)))]);
        assert_eq!(
            asked.try_recv().ok(),
            Some((3, (30, 30))),
            "the newest asked meanwhile goes next"
        );
        assert!(asked.try_recv().is_err());
    }

    #[test]
    fn no_jobs_means_no_answers() {
        let mut probe = Probe::start(None);
        probe.ask((1, (0, 0)));
        assert!(probe.answers().is_empty());
    }
}
