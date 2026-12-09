//! SCROLL mode's helper: starts the session's `ScrollProbe` job, which asks which part of a window
//! scrolls (`scroll::parts`) so the capture screen can light up the page instead of the whole
//! window. One job serves the whole capture session and ends when its question channel closes.
//! One question is asked at a time; the host keeps the newest one asked meanwhile and sends it
//! once the last answers.

use std::sync::mpsc;

use crate::core::Core;
use crate::job::SessionJob;
use crate::scroll::parts::{self, Rect, ScrollAsk};
use crate::threads::Threads;
use crate::workers::{WorkerKind, Workers};

/// Close enough to an earlier question that its answer stands.
pub fn near(a: (i32, i32), b: (i32, i32)) -> bool {
    (a.0 - b.0).abs() <= 24 && (a.1 - b.1).abs() <= 24
}

/// Starts a session's probe on the `ScrollProbe` lane: each question on `asks` is answered through
/// `answer` with the question and the part that scrolls, if any. `answer` returns whether the
/// session still listens; the job also ends when `asks` closes or Flashrail quits.
///
/// A refused start (Flashrail is stopping) is an `Err`, which the host answers as a window with
/// no part that scrolls.
pub fn probe_job(
    core: &'static Core,
    asks: mpsc::Receiver<ScrollAsk>,
    answer: impl Fn(ScrollAsk, Option<Rect>) -> bool + Send + 'static,
) -> Result<(), String> {
    probe_on(
        &core.workers,
        &core.threads,
        core.session_job(),
        asks,
        answer,
    )
}

fn probe_on(
    workers: &Workers,
    threads: &'static Threads,
    session: Option<&'static SessionJob>,
    asks: mpsc::Receiver<ScrollAsk>,
    answer: impl Fn(ScrollAsk, Option<Rect>) -> bool + Send + 'static,
) -> Result<(), String> {
    workers.dispatch(threads, WorkerKind::ScrollProbe, move || {
        let stop = threads.quitting();
        parts::probe(threads, &stop, session, None, asks, &answer);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn leaked_threads() -> &'static Threads {
        Box::leak(Box::new(Threads::new().expect("runtime")))
    }

    #[test]
    fn a_question_near_an_earlier_one_keeps_its_answer() {
        assert!(near((100, 100), (120, 80)));
        assert!(!near((100, 100), (130, 100)));
        assert!(!near((100, 100), (100, 75)));
        assert!(near((100, 100), (124, 124)));
    }

    #[test]
    fn a_probe_ends_when_its_questions_end_and_frees_the_lane() {
        let threads = leaked_threads();
        let workers = Workers::new();
        let (asks, asked) = mpsc::channel();
        probe_on(&workers, threads, None, asked, |_, _| true).expect("probe starts");
        drop(asks);

        let next = workers
            .call(threads, WorkerKind::ScrollProbe, || Ok(5usize))
            .expect("the lane is free again");
        assert_eq!(next, 5);

        workers.close_all();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
    }

    #[test]
    fn a_probe_with_an_open_question_channel_ends_on_quit() {
        let threads = leaked_threads();
        let workers = Workers::new();
        let (asks, asked) = mpsc::channel::<ScrollAsk>();
        probe_on(&workers, threads, None, asked, |_, _| true).expect("probe starts");

        let started = Instant::now();
        workers.close_all();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(asks);
    }

    #[test]
    fn a_probe_is_refused_while_flashrail_is_stopping() {
        let threads = leaked_threads();
        let workers = Workers::new();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
        let (_asks, asked) = mpsc::channel::<ScrollAsk>();
        let refused = probe_on(&workers, threads, None, asked, |_, _| true);
        assert!(refused.is_err());
    }
}
