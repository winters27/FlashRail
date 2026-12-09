//! Every thread the brain starts, and the runtime its tasks run on, in one register.
//!
//! Quitting has to know what is still running. A thread started with
//! `std::thread::spawn` and forgotten is a thread that may be halfway through
//! writing a file when the process ends, and nothing could say so. So every
//! thread the brain starts goes through [`Threads::spawn`], which records it,
//! says whether it writes, and hands it a [`Stop`] to watch; and the runtime
//! counts its own workers as they start and stop. [`Threads::stop_all`] then
//! signals all of them, waits for each until one shared deadline, and reports
//! who did not stop, which is the fact a shutdown log needs.
//!
//! A source rule keeps `std::thread::spawn` and `thread::Builder` out of the
//! rest of the crate, so this register cannot be walked around.
//!
//! One kind of thread is outside the register on purpose: a call nothing can
//! interrupt, started by [`abandonable`]. Its answer is waited for on a
//! registered thread, whose wait ends when its stop is raised.
//!
//! # The blocking pool and who uses it
//!
//! The runtime has [`RUNTIME_WORKERS`] workers and at most [`BLOCKING_THREADS`]
//! blocking threads, and a `block_in_place` takes its replacement worker from
//! that same pool. So no one kind of work may hold more than its share of it:
//! anything that can wait without bound, or runs on every keystroke, goes
//! through a [`Lane`] of its own, and the lanes together hold at most 15
//! threads.
//!
//! | User | Worst wait | Bound |
//! | --- | --- | --- |
//! | Extension confirmations (`exthost::api`: `confirmAlert`) | unbounded: a person | its lane, 1: one dialog is all a person can answer |
//! | Extension clipboard and selection calls (`exthost::api`) | unbounded: another program's clipboard lock | its lane, 4 |
//! | Extension `open`, default application and application list (`exthost::api`) | unbounded: a program's start | its lane, 3 |
//! | Everything's answers (`commands::search`) | 2 s (Everything's own timeout), ended at once when the keystroke is overtaken | `Lanes::files`, 1, an overtaken search skipped |
//! | File contents (`commands::search`) | a slow disk | `Lanes::contents`, 1, an overtaken search skipped |
//! | Browser history and bookmarks (`commands::search`) | a copy of a history file | `Lanes::browsers`, 1, an overtaken search skipped |
//! | A summon's history copies made fresh before its page search reads them (`commands::search`, D250, D255) | every copy the search would read behind, made again | `Lanes::history`, 1, stopped when the summon ends |
//! | The window list, processes, audio sessions (`commands::search`) | an enumeration, milliseconds | `Lanes::windows`, `processes`, `audio`, 1 each |
//! | The window list a summon reads ahead (`windowing::Reader`) | an enumeration, milliseconds | off the pool: one parked thread, a reading at a time by its claim |
//! | `Core::wait` on a worker, the selection's capture and paste, Explorer's folder (`core`, `bindings`: `block_in_place`) | `explorer::PATIENCE` | one replacement worker each, while the lanes leave 49 free |
//! | Captures, file actions, saves (`commands::system`, `actions`, `summon`, `state`, `startup`, `sleep`, `lib`) | a millisecond to a file's length; each asked by a person's action, not per keystroke | the pool's cap |
//! | Row icons, file previews, Tab's folder reads: per keystroke or per row, and a share's file can hold them for SMB's whole timeout | a share's timeout, or never | off the pool: [`abandonable`] threads through `reads`, two to a volume, a dropped ask never started |
//! | Reads of a browser window that can hang | a browser's timeout, or never | off the pool: [`abandonable`] threads through `reads`, one per window |

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tokio::runtime::{Handle, Runtime};

/// The runtime's workers, whatever the machine's core count.
pub const RUNTIME_WORKERS: usize = 4;
/// The most threads blocking work runs on at once.
pub const BLOCKING_THREADS: usize = 64;

/// A bounded share of the blocking pool for one kind of work: at most `width` of its jobs run at
/// once, and the rest wait for a place without holding a thread. A place is held until its job
/// ends, even when whoever asked stopped waiting.
#[derive(Clone)]
pub struct Lane {
    name: &'static str,
    places: Arc<tokio::sync::Semaphore>,
}

impl Lane {
    pub fn new(name: &'static str, width: usize) -> Lane {
        Lane {
            name,
            places: Arc::new(tokio::sync::Semaphore::new(width)),
        }
    }

    /// Runs `work` on the blocking pool once a place is free.
    pub async fn run<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        self.run_if(|| true, work)
            .await
            .unwrap_or_else(|| Err(format!("the {} work was not wanted", self.name)))
    }

    /// Runs `work` as [`Lane::run`] does, unless `wanted` says, once a place is free, that its
    /// answer is no longer wanted (a keystroke that was overtaken while it waited): then `None`.
    pub async fn run_if<T, F>(
        &self,
        wanted: impl Fn() -> bool,
        work: F,
    ) -> Option<Result<T, String>>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let place = match self.places.clone().acquire_owned().await {
            Ok(place) => place,
            Err(_) => return Some(Err(format!("the {} lane is closed", self.name))),
        };
        if !wanted() {
            return None;
        }
        let name = self.name;
        Some(
            tokio::task::spawn_blocking(move || {
                let _place = place;
                work()
            })
            .await
            .map_err(|err| format!("the {name} work did not finish: {err}")),
        )
    }
}

/// The lanes of the work a search asks for on every keystroke, one per kind, so whatever one of
/// them waits on, the others and the rest of the pool go on.
pub struct Lanes {
    /// Everything's answers.
    pub files: Lane,
    /// What is inside files, for a `content:` search.
    pub contents: Lane,
    /// Browser history and bookmarks: the page searches and a tab's address check.
    pub browsers: Lane,
    /// A summon's history copies made fresh before its page search reads them (D250, D255): off
    /// the page searches' lane, so a tab's address check is never queued behind an update.
    pub history: Lane,
    pub windows: Lane,
    pub processes: Lane,
    /// The audio engine's sessions.
    pub audio: Lane,
}

impl Lanes {
    fn new() -> Lanes {
        Lanes {
            files: Lane::new("file search", 1),
            contents: Lane::new("file contents", 1),
            browsers: Lane::new("browser search", 1),
            history: Lane::new("history update", 1),
            windows: Lane::new("window list", 1),
            processes: Lane::new("process list", 1),
            audio: Lane::new("audio sessions", 1),
        }
    }
}

/// The name every runtime worker carries, so a thread list says whose it is.
pub const WORKER_NAME: &str = "flashrail-core-worker";

/// Whether a thread writes anything a quit must not cut off halfway.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writes {
    Yes,
    No,
}

/// A flag a thread watches to know it is being asked to stop.
#[derive(Clone, Default)]
pub struct Stop(Arc<Flag>);

/// What [`Stop::on_raise`] runs once.
type Wake = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Flag {
    set: Mutex<bool>,
    changed: Condvar,
    wakes: Mutex<Vec<Wake>>,
}

impl Flag {
    fn raise(&self) {
        *self.set.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.changed.notify_all();
        // Taken after the flag is up: a wake added from here on runs at once
        // in `on_raise`, so each runs exactly once whichever side is first.
        let wakes = std::mem::take(&mut *self.wakes.lock().unwrap_or_else(|p| p.into_inner()));
        for wake in wakes {
            wake();
        }
    }

    fn is_set(&self) -> bool {
        *self.set.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Waits until the flag is up or `deadline` passes. Returns whether it is up.
    fn wait_until(&self, deadline: Instant) -> bool {
        let mut set = self.set.lock().unwrap_or_else(|p| p.into_inner());
        while !*set {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            set = self
                .changed
                .wait_timeout(set, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        true
    }
}

impl Stop {
    /// Whether the thread has been asked to stop.
    pub fn requested(&self) -> bool {
        self.0.is_set()
    }

    /// Sleeps until asked to stop or until `deadline`. Returns whether it was asked.
    pub fn wait_until(&self, deadline: Instant) -> bool {
        self.0.wait_until(deadline)
    }

    /// Runs `wake` when the stop is raised, or at once if it already was.
    ///
    /// For a thread that waits on something other than this flag: a channel,
    /// a message loop, a pipe. `wake` makes that wait return (sends on the
    /// channel, posts `WM_QUIT`, closes the pipe) so the thread sees
    /// [`Stop::requested`] and ends within the shutdown bound, instead of
    /// holding the quit until the deadline and being reported. It runs on the
    /// thread that raised the stop, once.
    pub fn on_raise(&self, wake: impl FnOnce() + Send + 'static) {
        let mut wakes = self.0.wakes.lock().unwrap_or_else(|p| p.into_inner());
        if self.0.is_set() {
            drop(wakes);
            wake();
        } else {
            wakes.push(Box::new(wake));
        }
    }
}

struct Entry {
    name: String,
    writes: Writes,
    stop: Stop,
    /// Raised by the thread itself as its body returns or unwinds.
    done: Stop,
}

/// What a stop left behind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopReport {
    /// Threads that had not finished at the deadline, by name.
    pub not_stopped: Vec<String>,
    /// The writers among them: a quit that leaves one may leave a file half written.
    pub writers_not_stopped: Vec<String>,
    /// Runtime workers still alive after the runtime's own bounded stop.
    pub workers_left: usize,
}

/// The register, and the runtime.
pub struct Threads {
    entries: Mutex<Vec<Entry>>,
    stopping: AtomicBool,
    /// Raised when the stop begins, for work outside the register to refuse on.
    quitting: Stop,
    runtime: Mutex<Option<Runtime>>,
    handle: Handle,
    workers: Arc<AtomicUsize>,
    /// The per-keystroke search work's shares of the blocking pool.
    pub lanes: Lanes,
}

impl Threads {
    /// Builds the runtime. Its workers park at once and cost no cycles at rest.
    ///
    /// Multi-threaded with every driver, and sized to the work rather than the
    /// machine: tokio's default is a worker per core (sixteen here), each a
    /// thread with its stack for the life of the process, for a launcher whose
    /// heaviest moment is one search and a few icon reads at once. Blocking
    /// work has a pool of its own, capped below tokio's 512, whose threads end
    /// ten seconds after their last job.
    pub fn new() -> std::io::Result<Threads> {
        let workers = Arc::new(AtomicUsize::new(0));
        let started = workers.clone();
        let stopped = workers.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(RUNTIME_WORKERS)
            .max_blocking_threads(BLOCKING_THREADS)
            .thread_name(WORKER_NAME)
            .on_thread_start(move || {
                started.fetch_add(1, Ordering::SeqCst);
            })
            .on_thread_stop(move || {
                stopped.fetch_sub(1, Ordering::SeqCst);
            })
            .build()?;
        let handle = runtime.handle().clone();
        Ok(Threads {
            entries: Mutex::new(Vec::new()),
            stopping: AtomicBool::new(false),
            quitting: Stop::default(),
            runtime: Mutex::new(Some(runtime)),
            handle,
            workers,
            lanes: Lanes::new(),
        })
    }

    /// The runtime's handle. After a stop, what is spawned on it never runs.
    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// Whether the stop has begun.
    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// A stop raised when [`Threads::stop_all`] begins, for work started
    /// outside the register (an [`abandonable`] call) to refuse on.
    pub fn quitting(&self) -> Stop {
        self.quitting.clone()
    }

    /// Runtime workers alive now.
    pub fn workers(&self) -> usize {
        self.workers.load(Ordering::SeqCst)
    }

    /// Starts a named thread and records it.
    ///
    /// The body is given the thread's [`Stop`]. A panic in it is caught and
    /// logged and ends only that thread. Refused once a stop has begun, so
    /// nothing starts while the process is quitting.
    pub fn spawn<F>(&self, name: &str, writes: Writes, body: F) -> std::io::Result<()>
    where
        F: FnOnce(Stop) + Send + 'static,
    {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        // Finished threads leave the register here, so one started per event
        // does not grow it for the life of the process.
        entries.retain(|e| !e.done.requested());
        if self.stopping.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(format!(
                "the {name} thread was not started: Flashrail is stopping"
            )));
        }
        let stop = Stop::default();
        let done = Stop::default();
        let (thread_stop, thread_done) = (stop.clone(), done.clone());
        let thread_name = name.to_string();
        std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let ran =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(thread_stop)));
                if ran.is_err() {
                    crate::say!("the {thread_name} thread panicked and has stopped");
                }
                thread_done.0.raise();
            })?;
        entries.push(Entry {
            name: name.to_string(),
            writes,
            stop,
            done,
        });
        Ok(())
    }

    /// The recorded threads that have not finished, with whether each writes.
    pub fn live(&self) -> Vec<(String, Writes)> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|e| !e.done.requested())
            .map(|e| (e.name.clone(), e.writes))
            .collect()
    }

    /// Asks every thread to stop, waits for each until `deadline`, then stops the runtime.
    ///
    /// The runtime gets whatever time is left of the same deadline. Its
    /// `shutdown_timeout` says nothing about what it left running, so the
    /// worker count is read afterwards and reported.
    pub fn stop_all(&self, deadline: Instant) -> StopReport {
        let entries = {
            let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            self.stopping.store(true, Ordering::SeqCst);
            std::mem::take(&mut *entries)
        };
        self.quitting.0.raise();
        for entry in &entries {
            entry.stop.0.raise();
        }
        let mut report = StopReport::default();
        for entry in &entries {
            if !entry.done.wait_until(deadline) {
                report.not_stopped.push(entry.name.clone());
                if entry.writes == Writes::Yes {
                    report.writers_not_stopped.push(entry.name.clone());
                }
            }
        }
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(runtime) = runtime {
            runtime.shutdown_timeout(deadline.saturating_duration_since(Instant::now()));
        }
        report.workers_left = self.workers();
        report
    }
}

/// How often a wait on an abandonable call looks at its stop.
///
/// The longest a quit waits on a thread waiting for one. The wait polls
/// rather than registering a wake with the stop, because a thread that lives
/// as long as Flashrail asks many such calls, and each wake would stay in the
/// stop's list until the quit.
pub const ABANDONED_POLL: Duration = Duration::from_millis(20);

/// The answer of a call running on a thread a quit does not wait for.
pub struct Abandoned<T> {
    answer: Receiver<T>,
}

/// Runs a call that nothing can interrupt on a thread a quit does not wait for.
///
/// For a Windows call that blocks in the kernel with no way to wake it:
/// asking whether a network share is there waits for SMB to give up, and
/// `SetSuspendState` returns when the machine wakes. A stop cannot end such a
/// thread, so it is not in the register, and the process exiting ends the
/// call. Whoever wants the answer waits for it with [`Abandoned::wait`] on a
/// registered thread, and that wait ends when its stop is raised, so a quit
/// never waits on the call. `scripts/core-rules.mjs` names every place
/// allowed one. A panic in the call is caught and logged, and the wait then
/// answers `None`.
///
/// Refused once `stop` is raised, so nothing starts after the work asking
/// for it has been told to stop: a core's callers pass their own thread's
/// stop or [`Threads::quitting`].
pub fn abandonable<T, F>(stop: &Stop, name: &str, call: F) -> std::io::Result<Abandoned<T>>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    if stop.requested() {
        return Err(std::io::Error::other(format!(
            "the {name} call was not started: the work asking for it is stopping"
        )));
    }
    let (send, answer) = std::sync::mpsc::channel();
    let thread_name = name.to_string();
    std::thread::Builder::new().name(name.to_string()).spawn(
        move || match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
            Ok(result) => {
                let _ = send.send(result);
            }
            Err(_) => crate::say!("the {thread_name} call panicked"),
        },
    )?;
    Ok(Abandoned { answer })
}

impl<T> Abandoned<T> {
    /// The answer, or `None` once `stop` is raised, `within` has passed, or the call panicked.
    ///
    /// `within` of `None` waits for as long as the call takes.
    pub fn wait(self, stop: &Stop, within: Option<Duration>) -> Option<T> {
        let deadline = within.map(|within| Instant::now() + within);
        loop {
            if stop.requested() {
                return None;
            }
            let slice = match deadline {
                Some(deadline) => deadline
                    .checked_duration_since(Instant::now())?
                    .min(ABANDONED_POLL),
                None => ABANDONED_POLL,
            };
            match self.answer.recv_timeout(slice) {
                Ok(answer) => return Some(answer),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

/// Spawns a plain named OS thread for a standalone child mode (such as `--audio-pump`) that
/// runs without a [`Core`] or [`Threads`] register. Kept inside `threads` so thread creation stays
/// in one place across `flashrail-core`.
pub fn child_spawn(
    name: &str,
    f: impl FnOnce() + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name(name.to_string()).spawn(f)
}
