//! Persistent parked screenshot/recording worker lanes hosted on `Core` via
//! [`crate::threads::Threads`].
//!
//! No threads are started during `Core::build`; each lane lazily registers its
//! dedicated OS thread on first dispatch and stops immediately when
//! `Core::shutdown` raises `Threads::stop_all`.
//!
//! Every job executes inside `catch_unwind` paired with [`SettleGuard`] /
//! [`AnswerGuard`] so a worker panic never drops flight locks or hangs callers.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use crate::threads::{Threads, Writes};

/// Named worker lanes ported from Snapflare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkerKind {
    Capture,
    SaveCopy,
    Read,
    Convert,
    Record,
    VideoSeek,
    /// The scrolling editor's page drawn small for its page map.
    Thumb,
    /// Which part of a window scrolls, for the capture screen's highlight.
    ScrollProbe,
    /// Annotations burned into a recording.
    Burn,
    /// "Annotate last recording" finding its clip, first frame and length.
    VideoOpen,
    /// Recent captures store: PNG + thumbnail writes, loads, clears and eviction.
    Recent,
}

impl WorkerKind {
    pub const ALL: [WorkerKind; 11] = [
        WorkerKind::Capture,
        WorkerKind::SaveCopy,
        WorkerKind::Read,
        WorkerKind::Convert,
        WorkerKind::Record,
        WorkerKind::VideoSeek,
        WorkerKind::Thumb,
        WorkerKind::ScrollProbe,
        WorkerKind::Burn,
        WorkerKind::VideoOpen,
        WorkerKind::Recent,
    ];

    /// Thread name exposed in diagnostics and `Threads::live()`.
    pub fn thread_name(self) -> &'static str {
        match self {
            WorkerKind::Capture => "flashrail-shot-capture",
            WorkerKind::SaveCopy => "flashrail-shot-save",
            WorkerKind::Read => "flashrail-shot-read",
            WorkerKind::Convert => "flashrail-shot-convert",
            WorkerKind::Record => "flashrail-shot-record",
            WorkerKind::VideoSeek => "flashrail-video-seek",
            WorkerKind::Thumb => "flashrail-shot-thumb",
            WorkerKind::ScrollProbe => "flashrail-scroll-probe",
            WorkerKind::Burn => "flashrail-shot-burn",
            WorkerKind::VideoOpen => "flashrail-video-open",
            WorkerKind::Recent => "flashrail-shot-recent",
        }
    }

    /// Whether an active job on this lane writes files that shutdown should wait for.
    pub fn writes(self) -> Writes {
        match self {
            WorkerKind::SaveCopy
            | WorkerKind::Record
            | WorkerKind::Burn
            | WorkerKind::Recent => Writes::Yes,
            WorkerKind::Capture
            | WorkerKind::Read
            | WorkerKind::Convert
            | WorkerKind::VideoSeek
            | WorkerKind::Thumb
            | WorkerKind::ScrollProbe
            | WorkerKind::VideoOpen => Writes::No,
        }
    }
}

type BoxJob = Box<dyn FnOnce() + Send + 'static>;

enum LaneMsg {
    Run(BoxJob),
    Stop,
}

struct QueuedLane {
    sender: Mutex<Option<mpsc::Sender<LaneMsg>>>,
}

impl QueuedLane {
    fn new() -> Self {
        Self {
            sender: Mutex::new(None),
        }
    }

    fn ensure_started(
        &self,
        threads: &Threads,
        kind: WorkerKind,
    ) -> Result<mpsc::Sender<LaneMsg>, String> {
        let mut guard = self.sender.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = guard.as_ref() {
            return Ok(tx.clone());
        }
        let (tx, rx) = mpsc::channel::<LaneMsg>();
        let wake_tx = tx.clone();
        threads
            .spawn(kind.thread_name(), kind.writes(), move |stop| {
                stop.on_raise(move || {
                    let _ = wake_tx.send(LaneMsg::Stop);
                });
                loop {
                    if stop.requested() {
                        break;
                    }
                    match rx.recv() {
                        Ok(LaneMsg::Run(job)) => run_guarded(kind.thread_name(), job),
                        Ok(LaneMsg::Stop) | Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("could not start worker {}: {e}", kind.thread_name()))?;
        *guard = Some(tx.clone());
        Ok(tx)
    }

    fn close(&self) {
        if let Some(tx) = self.sender.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = tx.send(LaneMsg::Stop);
        }
    }
}

/// Single-slot coalescing lane for timeline scrubs: rapid requests overwrite
/// the pending slot so the worker only ever runs the latest target.
struct SeekLane {
    state: Mutex<Option<SeekState>>,
}

struct SeekState {
    pending: Arc<Mutex<Option<BoxJob>>>,
    wake: mpsc::Sender<()>,
}

impl SeekLane {
    fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }

    fn dispatch<F>(&self, threads: &Threads, job: F) -> Result<(), String>
    where
        F: FnOnce() + Send + 'static,
    {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(state) = guard.as_ref() {
            let mut slot = state.pending.lock().unwrap_or_else(|p| p.into_inner());
            let was_empty = slot.is_none();
            *slot = Some(Box::new(job));
            if was_empty {
                let _ = state.wake.send(());
            }
            return Ok(());
        }

        let pending: Arc<Mutex<Option<BoxJob>>> = Arc::new(Mutex::new(Some(Box::new(job))));
        let (tx, rx) = mpsc::channel::<()>();
        let worker_pending = pending.clone();
        let wake_on_stop = tx.clone();
        threads
            .spawn(
                WorkerKind::VideoSeek.thread_name(),
                Writes::No,
                move |stop| {
                    stop.on_raise(move || {
                        let _ = wake_on_stop.send(());
                    });
                    loop {
                        if stop.requested() {
                            break;
                        }
                        let next = worker_pending
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .take();
                        if let Some(work) = next {
                            run_guarded(WorkerKind::VideoSeek.thread_name(), work);
                            continue;
                        }
                        if rx.recv().is_err() {
                            break;
                        }
                    }
                },
            )
            .map_err(|e| format!("could not start video seek worker: {e}"))?;

        let _ = tx.send(());
        *guard = Some(SeekState { pending, wake: tx });
        Ok(())
    }

    fn close(&self) {
        if let Some(state) = self.state.lock().unwrap_or_else(|p| p.into_inner()).take() {
            *state.pending.lock().unwrap_or_else(|p| p.into_inner()) = None;
            let _ = state.wake.send(());
        }
    }
}

fn run_guarded(lane: &str, job: BoxJob) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(job)) {
        let msg = panic_message(&*payload);
        crate::say!("worker {lane} panicked: {msg}");
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "unknown panic"
    }
}

/// Persistent worker pool owned by `Core`. Starts zero threads until first dispatch.
pub struct Workers {
    capture: QueuedLane,
    save_copy: QueuedLane,
    read: QueuedLane,
    convert: QueuedLane,
    record: QueuedLane,
    video_seek: SeekLane,
    thumb: QueuedLane,
    scroll_probe: QueuedLane,
    burn: QueuedLane,
    video_open: QueuedLane,
    recent: QueuedLane,
}

impl Default for Workers {
    fn default() -> Self {
        Self::new()
    }
}

impl Workers {
    /// Constructs the worker pool without spawning any threads yet.
    pub fn new() -> Self {
        Self {
            capture: QueuedLane::new(),
            save_copy: QueuedLane::new(),
            read: QueuedLane::new(),
            convert: QueuedLane::new(),
            record: QueuedLane::new(),
            video_seek: SeekLane::new(),
            thumb: QueuedLane::new(),
            scroll_probe: QueuedLane::new(),
            burn: QueuedLane::new(),
            video_open: QueuedLane::new(),
            recent: QueuedLane::new(),
        }
    }

    fn queued_lane(&self, kind: WorkerKind) -> Option<&QueuedLane> {
        match kind {
            WorkerKind::Capture => Some(&self.capture),
            WorkerKind::SaveCopy => Some(&self.save_copy),
            WorkerKind::Read => Some(&self.read),
            WorkerKind::Convert => Some(&self.convert),
            WorkerKind::Record => Some(&self.record),
            WorkerKind::Thumb => Some(&self.thumb),
            WorkerKind::ScrollProbe => Some(&self.scroll_probe),
            WorkerKind::Burn => Some(&self.burn),
            WorkerKind::VideoOpen => Some(&self.video_open),
            WorkerKind::Recent => Some(&self.recent),
            WorkerKind::VideoSeek => None,
        }
    }

    /// Dispatches `job` asynchronously onto `kind`, lazily spawning its registered
    /// worker thread on first use. Returns an error if Flashrail is shutting down.
    pub fn dispatch<F>(&self, threads: &Threads, kind: WorkerKind, job: F) -> Result<(), String>
    where
        F: FnOnce() + Send + 'static,
    {
        if threads.stopping() {
            return Err(format!(
                "worker {} refused: Flashrail is stopping",
                kind.thread_name()
            ));
        }
        let Some(lane) = self.queued_lane(kind) else {
            return self.video_seek.dispatch(threads, job);
        };
        let tx = lane.ensure_started(threads, kind)?;
        let boxed: BoxJob = Box::new(job);
        let retry_job = match tx.send(LaneMsg::Run(boxed)) {
            Ok(()) => return Ok(()),
            Err(mpsc::SendError(LaneMsg::Run(j))) => j,
            Err(mpsc::SendError(LaneMsg::Stop)) => unreachable!(),
        };
        // Worker exited (for example if its stop ran): clear cached sender and retry once
        // unless shutdown is already underway.
        lane.close();
        if threads.stopping() {
            return Err(format!(
                "worker {} refused: Flashrail is stopping",
                kind.thread_name()
            ));
        }
        let tx = lane.ensure_started(threads, kind)?;
        tx.send(LaneMsg::Run(retry_job))
            .map_err(|_| format!("worker {} unavailable", kind.thread_name()))
    }

    /// Dispatches `work` on `kind` and waits synchronously for its answer.
    ///
    /// Uses [`AnswerGuard`] so even a panic inside `work` answers `Err(...)` immediately
    /// instead of hanging the caller.
    pub fn call<T, F>(&self, threads: &Threads, kind: WorkerKind, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let label = kind.thread_name();
        self.dispatch(threads, kind, move || {
            let guard = AnswerGuard::new(tx, move || {
                Err(format!("worker {label} aborted before answering"))
            });
            let out = work();
            guard.answer(out);
        })?;
        rx.recv()
            .map_err(|_| format!("worker {label} ended before answering"))?
    }

    /// Closes all active worker channels ahead of [`Threads::stop_all`].
    pub fn close_all(&self) {
        self.capture.close();
        self.save_copy.close();
        self.read.close();
        self.convert.close();
        self.record.close();
        self.video_seek.close();
        self.thumb.close();
        self.scroll_probe.close();
        self.burn.close();
        self.video_open.close();
        self.recent.close();
    }
}

/// Drops-safe cleanup hook: runs `settle` on drop unless [`SettleGuard::complete`]
/// disarm is called cleanly.
pub struct SettleGuard<F: FnOnce()> {
    settle: Option<F>,
}

impl<F: FnOnce()> SettleGuard<F> {
    pub fn new(settle: F) -> Self {
        Self {
            settle: Some(settle),
        }
    }

    /// Marks the guarded section as completed cleanly so `settle` will not run.
    pub fn complete(mut self) {
        let _ = self.settle.take();
    }
}

impl<F: FnOnce()> Drop for SettleGuard<F> {
    fn drop(&mut self) {
        if let Some(f) = self.settle.take() {
            f();
        }
    }
}

/// Guarantees a worker delivers an answer on `tx` even when the task panics or
/// exits early before calling [`AnswerGuard::answer`].
pub struct AnswerGuard<T, F: FnOnce() -> T> {
    tx: Option<mpsc::Sender<T>>,
    fallback: Option<F>,
}

impl<T, F: FnOnce() -> T> AnswerGuard<T, F> {
    pub fn new(tx: mpsc::Sender<T>, fallback: F) -> Self {
        Self {
            tx: Some(tx),
            fallback: Some(fallback),
        }
    }

    /// Sends the real result and suppresses the fallback.
    pub fn answer(mut self, value: T) {
        let _ = self.fallback.take();
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(value);
        }
    }
}

impl<T, F: FnOnce() -> T> Drop for AnswerGuard<T, F> {
    fn drop(&mut self) {
        if let (Some(tx), Some(fallback)) = (self.tx.take(), self.fallback.take()) {
            let _ = tx.send(fallback());
        }
    }
}

/// Re-entrancy guard for screenshot captures stored directly on `Core`.
#[derive(Debug, Default)]
pub struct CapturingFlag {
    in_flight: AtomicBool,
}

impl CapturingFlag {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires exclusive capture flight ownership, returning `None` if a capture is already running.
    pub fn try_acquire(&self) -> Option<CaptureFlightGuard<'_>> {
        self.in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| CaptureFlightGuard {
                flag: &self.in_flight,
            })
    }

    pub fn is_capturing(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    pub fn clear(&self) {
        self.in_flight.store(false, Ordering::Release);
    }
}

/// RAII release token for [`CapturingFlag`]. Clears the flag even across unwinding panics.
pub struct CaptureFlightGuard<'a> {
    flag: &'a AtomicBool,
}

impl Drop for CaptureFlightGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    #[test]
    fn workers_new_starts_no_threads_and_shuts_down_promptly() {
        let threads = Threads::new().expect("runtime");
        let workers = Workers::new();
        assert!(
            threads.live().is_empty(),
            "new Workers must spawn no threads"
        );

        let out = workers
            .call(&threads, WorkerKind::Capture, || Ok(42usize))
            .expect("call succeeds");
        assert_eq!(out, 42);
        assert!(
            threads
                .live()
                .iter()
                .any(|(name, _)| name == WorkerKind::Capture.thread_name()),
            "live threads after dispatch: {:?}",
            threads.live()
        );

        let started = Instant::now();
        workers.close_all();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn panic_in_worker_runs_settle_guard_and_delivers_error_answer() {
        let threads = Threads::new().expect("runtime");
        let workers = Workers::new();
        let settled = Arc::new(AtomicBool::new(false));
        let capture_flag = Arc::new(CapturingFlag::new());

        let settled_clone = settled.clone();
        let flag_clone = capture_flag.clone();
        let err = workers.call(
            &threads,
            WorkerKind::Read,
            move || -> Result<u32, String> {
                let _flight = flag_clone.try_acquire().expect("flag free");
                let _guard = SettleGuard::new(move || {
                    settled_clone.store(true, Ordering::SeqCst);
                });
                panic!("boom inside worker");
            },
        );

        assert!(
            err.is_err(),
            "panic must answer with Err rather than hanging"
        );
        assert!(
            settled.load(Ordering::SeqCst),
            "SettleGuard must run on panic unwind"
        );
        assert!(
            !capture_flag.is_capturing(),
            "CaptureFlightGuard must reset on panic unwind"
        );

        // Lane remains healthy for the next job after catching the panic.
        let recovered = workers
            .call(&threads, WorkerKind::Read, || Ok(99u32))
            .expect("lane recovers");
        assert_eq!(recovered, 99);

        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
    }

    #[test]
    fn the_editor_lanes_start_only_when_used_and_each_has_its_own_thread() {
        let threads = Threads::new().expect("runtime");
        let workers = Workers::new();
        assert!(threads.live().is_empty(), "a new pool starts no lane");

        let mut names = std::collections::HashSet::new();
        for kind in WorkerKind::ALL {
            assert!(names.insert(kind.thread_name()), "{kind:?} reuses a name");
        }
        assert_eq!(WorkerKind::Burn.writes(), Writes::Yes);
        assert_eq!(WorkerKind::Recent.writes(), Writes::Yes);
        for kind in [
            WorkerKind::Thumb,
            WorkerKind::ScrollProbe,
            WorkerKind::VideoOpen,
        ] {
            assert_eq!(kind.writes(), Writes::No, "{kind:?}");
        }

        for kind in [
            WorkerKind::Thumb,
            WorkerKind::ScrollProbe,
            WorkerKind::Burn,
            WorkerKind::VideoOpen,
            WorkerKind::Recent,
        ] {
            let out = workers
                .call(&threads, kind, || Ok(7usize))
                .expect("the lane answers");
            assert_eq!(out, 7);
            assert!(
                threads
                    .live()
                    .iter()
                    .any(|(name, _)| name == kind.thread_name()),
                "{kind:?} is live after its first job"
            );
        }

        workers.close_all();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
    }

    #[test]
    fn a_stopping_pool_refuses_the_editor_lanes() {
        let threads = Threads::new().expect("runtime");
        let workers = Workers::new();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
        for kind in [WorkerKind::Thumb, WorkerKind::ScrollProbe, WorkerKind::Burn, WorkerKind::VideoOpen] {
            assert!(workers.dispatch(&threads, kind, || {}).is_err(), "{kind:?}");
        }
    }

    #[test]
    fn video_seek_coalesces_burst_to_latest_request() {
        let threads = Threads::new().expect("runtime");
        let workers = Workers::new();

        // Hold the seek thread briefly so subsequent pushes queue up into the single slot.
        let (hold_tx, hold_rx) = mpsc::channel();
        let (entered_tx, entered_rx) = mpsc::channel();
        let executed = Arc::new(Mutex::new(Vec::<usize>::new()));
        let exec_first = executed.clone();
        workers
            .dispatch(&threads, WorkerKind::VideoSeek, move || {
                let _ = entered_tx.send(());
                let _ = hold_rx.recv_timeout(Duration::from_secs(2));
                exec_first.lock().unwrap().push(0);
            })
            .expect("first seek");
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker entered");

        let last_done = Arc::new(AtomicUsize::new(0));
        let (done_tx, done_rx) = mpsc::channel();
        for i in 1..=20 {
            let exec = executed.clone();
            let last = last_done.clone();
            let done_tx = done_tx.clone();
            workers
                .dispatch(&threads, WorkerKind::VideoSeek, move || {
                    exec.lock().unwrap().push(i);
                    last.store(i, Ordering::SeqCst);
                    if i == 20 {
                        let _ = done_tx.send(());
                    }
                })
                .expect("queued seek");
        }
        let _ = hold_tx.send(());
        done_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("latest seek ran");

        let seen = executed.lock().unwrap().clone();
        assert_eq!(last_done.load(Ordering::SeqCst), 20);
        assert!(seen.len() < 21, "burst was not coalesced: {seen:?}");
        assert_eq!(seen.last().copied(), Some(20));

        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
    }
}
