//! Waking the window that shows the editor from the threads that work for
//! it, and starting that work.
//!
//! The editor polls the answers of its jobs once a frame (`try_recv`,
//! `try_iter`), which only sees them if something draws a frame after they
//! come. Every channel it reads is made by `waking_channel`, whose sender
//! wakes the host after each send through the `Waker` the host gave; a burst
//! of sends is one wake. The host then calls `Overlay::tick`, which takes
//! the answers. The editor reaches the worker lanes through `Jobs`, which
//! `CoreJobs` answers with `core.workers`; a headless run stands in its own.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use flashrail_core::core::Core;
use flashrail_core::ffmpeg::VerifiedFfmpeg;
use flashrail_core::read::WordBox;
use flashrail_core::record::video::{seek_frame, Seeked};
use flashrail_core::scroll::parts::{Rect, ScrollAsk};
use flashrail_core::workers::WorkerKind;
use image::{ImageBuffer, Rgba};

type Image = ImageBuffer<Rgba<u8>, Vec<u8>>;

/// Wakes the host. Cheap to clone; any thread may call `wake`.
#[derive(Clone)]
pub struct Waker {
    wake: Arc<dyn Fn() + Send + Sync>,
    woken: Arc<AtomicBool>,
}

impl Waker {
    /// A waker that calls `wake` (the host's own: a channel send for the
    /// GPUI window, a posted message for the detached one).
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Waker {
        Waker {
            wake,
            woken: Arc::new(AtomicBool::new(false)),
        }
    }

    /// A waker that wakes nothing, for a host that polls.
    pub fn none() -> Waker {
        Waker::new(Arc::new(|| {}))
    }

    /// Wakes the host, unless a wake is already on its way.
    pub fn wake(&self) {
        if self.woken.swap(true, Ordering::AcqRel) {
            return;
        }
        (self.wake)();
    }

    /// Called by the host as it starts reading what woke it, before it reads
    /// anything, so a send during the read wakes it again. True when a wake
    /// was pending.
    pub fn begin_drain(&self) -> bool {
        self.woken.swap(false, Ordering::AcqRel)
    }
}

/// A channel sender that wakes the host after each send.
pub struct WakingSender<T> {
    tx: mpsc::Sender<T>,
    waker: Waker,
}

impl<T> Clone for WakingSender<T> {
    fn clone(&self) -> Self {
        WakingSender {
            tx: self.tx.clone(),
            waker: self.waker.clone(),
        }
    }
}

impl<T> WakingSender<T> {
    /// Sends, then wakes the host. Fails only when the receiving end is gone.
    pub fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        self.tx.send(value)?;
        self.waker.wake();
        Ok(())
    }
}

/// The editor's end of a waking channel. It has no blocking receive: it reads
/// what is there each frame.
pub struct WakingReceiver<T> {
    rx: mpsc::Receiver<T>,
}

impl<T> WakingReceiver<T> {
    pub fn try_recv(&self) -> Result<T, mpsc::TryRecvError> {
        self.rx.try_recv()
    }

    pub fn try_iter(&self) -> mpsc::TryIter<'_, T> {
        self.rx.try_iter()
    }
}

/// A channel whose sends wake the host through `waker`.
pub fn waking_channel<T>(waker: &Waker) -> (WakingSender<T>, WakingReceiver<T>) {
    let (tx, rx) = mpsc::channel();
    (
        WakingSender {
            tx,
            waker: waker.clone(),
        },
        WakingReceiver { rx },
    )
}

/// The words a Highlight reading found, or why it failed.
pub type WordsGot = Result<Vec<WordBox>, String>;

/// The worker lanes the editor starts its jobs on. Each start answers on the
/// channel it is given; an `Err` is a start that was refused (Flashrail is
/// stopping), which the caller answers on that channel itself.
pub trait Jobs {
    /// The waker the channels the editor makes for these jobs wake.
    fn waker(&self) -> &Waker;

    /// Highlight's words in `img`, on the `Read` lane.
    fn read_words(&self, img: Image, answer: WakingSender<WordsGot>) -> Result<(), String>;

    /// `img` shrunk to exactly `size`, on the `Thumb` lane.
    fn thumb(
        &self,
        img: Image,
        size: (u32, u32),
        answer: WakingSender<Result<Image, String>>,
    ) -> Result<(), String>;

    /// The video's frame at `at` seconds, on the `VideoSeek` lane (a newer
    /// ask replaces one still waiting).
    fn seek(&self, video: PathBuf, at: f32, answer: WakingSender<Seeked>) -> Result<(), String>;

    /// A scroll-part probe session on the `ScrollProbe` lane: each question
    /// on `asks` is answered through `answer`, which says whether anyone still
    /// listens.
    fn probe(
        &self,
        asks: mpsc::Receiver<ScrollAsk>,
        answer: Box<dyn Fn(ScrollAsk, Option<Rect>) -> bool + Send>,
    ) -> Result<(), String>;
}

/// The value `work` made, or `fallback()` when it panicked: a job always
/// answers.
fn answered<T>(work: impl FnOnce() -> T, fallback: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| fallback())
}

/// The lanes of `core`.
pub struct CoreJobs {
    core: &'static Core,
    waker: Waker,
    ffmpeg: Option<VerifiedFfmpeg>,
}

impl CoreJobs {
    /// `ffmpeg` reads the frames a video session seeks to; without one a seek
    /// answers that it could not.
    pub fn new(core: &'static Core, waker: Waker, ffmpeg: Option<VerifiedFfmpeg>) -> CoreJobs {
        CoreJobs {
            core,
            waker,
            ffmpeg,
        }
    }
}

impl Jobs for CoreJobs {
    fn waker(&self) -> &Waker {
        &self.waker
    }

    fn read_words(&self, img: Image, answer: WakingSender<WordsGot>) -> Result<(), String> {
        let core = self.core;
        core.workers
            .dispatch(&core.threads, WorkerKind::Read, move || {
                let got = answered(
                    || flashrail_core::commands::system::read_words_rgba(&img),
                    || Err("reading the words stopped".to_owned()),
                );
                let _ = answer.send(got);
            })
    }

    fn thumb(
        &self,
        img: Image,
        size: (u32, u32),
        answer: WakingSender<Result<Image, String>>,
    ) -> Result<(), String> {
        let core = self.core;
        core.workers
            .dispatch(&core.threads, WorkerKind::Thumb, move || {
                let got = answered(
                    || {
                        Ok(flashrail_core::commands::system::thumb_rgba(
                            &img, size.0, size.1,
                        ))
                    },
                    || Err("drawing the page map stopped".to_owned()),
                );
                let _ = answer.send(got);
            })
    }

    fn seek(&self, video: PathBuf, at: f32, answer: WakingSender<Seeked>) -> Result<(), String> {
        let core = self.core;
        let Some(ffmpeg) = self.ffmpeg.clone() else {
            return Err("no ffmpeg to read the clip's frame".to_owned());
        };
        core.workers
            .dispatch(&core.threads, WorkerKind::VideoSeek, move || {
                let got = answered(
                    || seek_frame(&ffmpeg, &video, at, core.recording.tickets().as_atomic()),
                    || Seeked {
                        at,
                        frame: Err("the frame read stopped".to_owned()),
                    },
                );
                let _ = answer.send(got);
            })
    }

    fn probe(
        &self,
        asks: mpsc::Receiver<ScrollAsk>,
        answer: Box<dyn Fn(ScrollAsk, Option<Rect>) -> bool + Send>,
    ) -> Result<(), String> {
        flashrail_core::scroll::probe::probe_job(self.core, asks, answer)
    }
}

/// Jobs for a headless run: each start is kept for the test to answer by
/// hand, or refused.
#[cfg(test)]
pub(super) struct StubJobs {
    waker: Waker,
    pub refuse: std::cell::Cell<bool>,
    pub words: std::cell::RefCell<Vec<WakingSender<WordsGot>>>,
    pub thumbs: std::cell::RefCell<Vec<((u32, u32), WakingSender<Result<Image, String>>)>>,
    pub seeks: std::cell::RefCell<Vec<(PathBuf, f32, WakingSender<Seeked>)>>,
    pub probes: std::cell::RefCell<Vec<(mpsc::Receiver<ScrollAsk>, ProbeAnswer)>>,
}

#[cfg(test)]
pub(super) type ProbeAnswer = Box<dyn Fn(ScrollAsk, Option<Rect>) -> bool + Send>;

#[cfg(test)]
impl StubJobs {
    pub(super) fn new(waker: Waker) -> StubJobs {
        StubJobs {
            waker,
            refuse: std::cell::Cell::new(false),
            words: Default::default(),
            thumbs: Default::default(),
            seeks: Default::default(),
            probes: Default::default(),
        }
    }

    fn start(&self) -> Result<(), String> {
        if self.refuse.get() {
            Err("refused: Flashrail is stopping".to_owned())
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
impl Jobs for StubJobs {
    fn waker(&self) -> &Waker {
        &self.waker
    }

    fn read_words(&self, _img: Image, answer: WakingSender<WordsGot>) -> Result<(), String> {
        self.start()?;
        self.words.borrow_mut().push(answer);
        Ok(())
    }

    fn thumb(
        &self,
        _img: Image,
        size: (u32, u32),
        answer: WakingSender<Result<Image, String>>,
    ) -> Result<(), String> {
        self.start()?;
        self.thumbs.borrow_mut().push((size, answer));
        Ok(())
    }

    fn seek(&self, video: PathBuf, at: f32, answer: WakingSender<Seeked>) -> Result<(), String> {
        self.start()?;
        self.seeks.borrow_mut().push((video, at, answer));
        Ok(())
    }

    fn probe(&self, asks: mpsc::Receiver<ScrollAsk>, answer: ProbeAnswer) -> Result<(), String> {
        self.start()?;
        self.probes.borrow_mut().push((asks, answer));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn counting() -> (Waker, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let waker = Waker::new(Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        (waker, count)
    }

    #[test]
    fn a_burst_of_sends_is_one_wake_until_the_host_starts_reading() {
        let (waker, count) = counting();
        let (tx, rx) = waking_channel::<u32>(&waker);
        for i in 0..5 {
            tx.send(i).unwrap();
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(waker.begin_drain());
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
        tx.send(5).unwrap();
        assert_eq!(
            count.load(Ordering::SeqCst),
            2,
            "a send after the drain began wakes again"
        );
        assert!(waker.begin_drain());
    }

    #[test]
    fn a_sender_whose_receiver_is_gone_fails_and_wakes_nothing() {
        let (waker, count) = counting();
        let (tx, rx) = waking_channel::<u32>(&waker);
        drop(rx);
        assert!(tx.send(1).is_err());
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_job_that_panics_still_answers() {
        assert_eq!(answered(|| 3, || 9), 3);
        let got = answered(|| -> u32 { panic!("a job's body failed") }, || 9);
        assert_eq!(got, 9);
    }

    #[test]
    fn a_waker_that_wakes_nothing_is_harmless() {
        let waker = Waker::none();
        waker.wake();
        assert!(waker.begin_drain());
        assert!(!waker.begin_drain());
    }
}
