//! The local whisper.cpp server, kept resident between dictations.
//!
//! Transcription goes over HTTP to a long-lived `whisper-server` rather than
//! spawning `whisper-cli` per utterance, because the model would otherwise be
//! reloaded every single time: 148 MB for `base.en`, 1.5 GB for `medium.en`.
//! For a feature used dozens of times an hour that is the whole difference
//! between usable and not.
//!
//! The server binds an ephemeral loopback port and is addressed through the
//! ordinary `local` transcription provider, so a remote whisper server on
//! another machine goes down the same code path.
//!
//! It starts inside Flashrail's session job and a job of its own (see `job`), so a
//! crash takes the server down with it rather than stranding the model in
//! memory.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::bounded::Start;
use crate::core::Core;
use crate::dictation::assets;
use crate::dictation::engine;
use crate::dictation::error::{DictationError, Result};
use crate::dictation::models::DEFAULT_KEEP_WARM_SECONDS;
use crate::helper::{Helper, Io, Spec};
use crate::job::Job;
use crate::threads::{Threads, Writes};

/// The runtime catalog name for whisper.cpp.
pub const RUNTIME: &str = "whisper";

/// How long to wait for a freshly spawned server to answer. Generous because
/// this covers loading the model: `medium.en` is 1.5 GB off a cold disk.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const READY_POLL: Duration = Duration::from_millis(100);

/// Maximum sleep slice for the idle watchdog so shorter timeouts (e.g. 30 s)
/// and live `keep_warm_seconds` reductions fire promptly without busy-waiting.
const IDLE_CHECK_CAP: Duration = Duration::from_secs(10);

/// Lines of server output kept for error reporting.
const LOG_TAIL: usize = 24;

/// Longest a switch to a new engine waits for transcriptions already under
/// way. A minute of `medium.en` on a slow machine is well inside it.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(180);
const DRAIN_POLL: Duration = Duration::from_millis(100);

/// Never take the whole machine: dictation runs *while* the user is working,
/// and whisper's gains flatten out well before the core count does.
const MAX_THREADS: usize = 8;
/// Cores left for everything else.
const RESERVED_CORES: usize = 2;

/// Arguments for `whisper-server`.
pub fn server_args(model: &Path, port: u16, threads: usize) -> Vec<String> {
    vec![
        "-m".to_string(),
        model.to_string_lossy().into_owned(),
        // Loopback only. whisper-server has no authentication whatsoever, so
        // any other bind address would transcribe for the whole network.
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        "-t".to_string(),
        threads.to_string(),
        // The transcript is pasted as text; timestamps in it would be noise.
        "-nt".to_string(),
    ]
}

/// Base URL the transcription provider posts to.
pub fn base_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// Worker threads to run the model with, given the machine's parallelism.
pub fn thread_count(available: usize) -> usize {
    available
        .saturating_sub(RESERVED_CORES)
        .clamp(1, MAX_THREADS)
}

/// Whether a server already running `running` has to be restarted to serve
/// `wanted`.
///
/// whisper-server does expose `POST /load` to swap models in place, but it
/// takes a server-side path rather than an upload, and a failed load leaves
/// the server with no model at all. Respawning costs a few seconds once per
/// model change and cannot half-succeed.
pub fn needs_restart(running: &str, wanted: &str) -> bool {
    running != wanted
}

struct Running {
    child: Helper,
    port: u16,
    model_id: String,
    /// When the server first answered, not when it was spawned: the gap is
    /// the model load, which is the part worth excluding from "up for".
    started: Instant,
    last_used: Instant,
    log: Arc<Mutex<VecDeque<String>>>,
}

/// What a running server is doing right now.
///
/// Read by the settings panel, which polls it: a status surface that says
/// "running" and nothing else is only marginally better than saying nothing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSnapshot {
    pub port: u16,
    pub model_id: String,
    pub pid: u32,
    /// Seconds since it answered its first readiness probe.
    pub uptime_seconds: u64,
    /// Seconds since the last dictation used it.
    pub idle_seconds: u64,
    /// How long it sits idle before shutting itself down.
    pub idle_timeout_seconds: u64,
    /// Working set in bytes, which is what Task Manager's Memory column
    /// shows. Private committed bytes run far higher because whisper commits
    /// compute buffers it never touches, so the working set is the honest
    /// number to put in front of someone.
    pub memory_bytes: u64,
}

struct Inner {
    running: Mutex<Option<Running>>,
    /// Serialises starts so two dictations racing on a cold server do not
    /// spawn two of them.
    starting: tokio::sync::Mutex<()>,
    watchdog: Mutex<bool>,
    /// Created on first use and held for as long as this server exists.
    /// Dropping it is what kills the members, so it must outlive them.
    job: OnceLock<Option<Job>>,
    /// Transcriptions holding a [`Lease`] on the running server.
    leases: AtomicUsize,
    /// Set while the server is being replaced, so no new lease is handed out
    /// on the one about to go. Read and written under `running`, which is
    /// what makes "no lease was taken after this was set" true.
    retiring: AtomicBool,
    /// Configured keep-warm timeout in seconds. `0` stops as soon as the last
    /// active lease drops.
    keep_warm: AtomicU64,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            running: Mutex::new(None),
            starting: tokio::sync::Mutex::new(()),
            watchdog: Mutex::new(false),
            job: OnceLock::new(),
            leases: AtomicUsize::new(0),
            retiring: AtomicBool::new(false),
            keep_warm: AtomicU64::new(DEFAULT_KEEP_WARM_SECONDS),
        }
    }
}

/// A running server, held for the length of one transcription.
///
/// Swapping the engine stops the server, and a transcription whose request is
/// in flight at that moment would lose the whole dictation. So `ensure` hands
/// out one of these, and [`WhisperServer::switch`] waits until none are held.
pub struct Lease {
    url: String,
    _held: Held,
}

impl Lease {
    /// The base URL to hand to the `local` provider.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Why a switch to another engine did not happen.
///
/// The two are handled oppositely, which is why they are told apart: one says
/// nothing about the new engine and leaves the old server untouched, the other
/// is the new engine failing to start and means it must not be used.
#[derive(Debug)]
pub enum SwitchFailed {
    /// Never attempted: a transcription would not finish, or there is no
    /// model to load. The old server is still running.
    NotTried(DictationError),
    /// The new engine did not come up. The old server has been stopped.
    Failed(DictationError),
}

struct Held(Arc<Inner>);

impl Held {
    /// Counts one more lease.
    ///
    /// Called under `running` from `reuse`, and under the start lock from
    /// `adopt`, which a switch holds for its whole length. Either way no lease
    /// can appear between a switch draining them and stopping the server.
    fn take(inner: &Arc<Inner>) -> Self {
        inner.leases.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(inner))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let prev = self.0.leases.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            if self.0.keep_warm.load(Ordering::SeqCst) == 0 {
                WhisperServer {
                    inner: Arc::clone(&self.0),
                }
                .stop();
            } else if let Ok(mut state) = self.0.running.lock() {
                if let Some(running) = state.as_mut() {
                    running.last_used = Instant::now();
                }
            }
        }
    }
}

/// Owns the `whisper-server` process. The core's `whisper` field.
#[derive(Clone, Default)]
pub struct WhisperServer {
    inner: Arc<Inner>,
}

impl WhisperServer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_keep_warm(secs: u64) -> Self {
        let server = Self::default();
        server.inner.keep_warm.store(secs, Ordering::SeqCst);
        server
    }

    /// Updates the keep-warm timeout in seconds. Stops an idle server right
    /// away when set to `0` or when it has already been idle past `secs`.
    pub fn set_keep_warm(&self, secs: u64) {
        self.inner.keep_warm.store(secs, Ordering::SeqCst);
        let should_stop = {
            let Ok(state) = self.inner.running.lock() else {
                return;
            };
            match state.as_ref() {
                Some(running) => {
                    self.inner.leases.load(Ordering::SeqCst) == 0
                        && (secs == 0 || running.last_used.elapsed() >= Duration::from_secs(secs))
                }
                None => false,
            }
        };
        if should_stop {
            self.stop();
        }
    }

    /// The job of its own every spawned server starts in, or `None` where it
    /// could not be created.
    fn job(&self) -> Option<&Job> {
        self.inner.job.get_or_init(Job::new).as_ref()
    }

    /// Live details of the running server, or `None` when there is none.
    pub fn snapshot(&self) -> Option<ServerSnapshot> {
        let mut state = self.inner.running.lock().ok()?;
        let running = state.as_mut()?;

        // `try_wait` is the only honest liveness check: the process may have
        // been killed from Task Manager, and then everything below would be
        // reporting a server that is not there.
        if !matches!(running.child.try_wait(), Ok(None)) {
            return None;
        }

        let pid = running.child.id();
        Some(ServerSnapshot {
            port: running.port,
            model_id: running.model_id.clone(),
            pid,
            uptime_seconds: running.started.elapsed().as_secs(),
            idle_seconds: running.last_used.elapsed().as_secs(),
            idle_timeout_seconds: self.inner.keep_warm.load(Ordering::SeqCst),
            memory_bytes: working_set(pid),
        })
    }

    /// Whether a server is up right now.
    pub fn is_running(&self) -> bool {
        self.inner
            .running
            .lock()
            .map(|state| state.is_some())
            .unwrap_or(false)
    }

    /// A server serving `model_id` on the active engine, starting or
    /// restarting one as needed.
    ///
    /// Hold the lease for as long as the server is being talked to: an engine
    /// switch waits for it rather than cutting the request off.
    ///
    /// The engine and the model are the ones installed in the core's data
    /// folder, and the server starts through the core, inside its session job.
    pub async fn ensure(&self, core: &'static Core, model_id: &str) -> Result<Lease> {
        if let Some(lease) = self.reuse(model_id) {
            return Ok(lease);
        }

        let _guard = self.inner.starting.lock().await;
        // Another caller may have started it while we waited for the lock.
        if let Some(lease) = self.reuse(model_id) {
            return Ok(lease);
        }
        self.stop();

        let Some(engine) = engine::active(core) else {
            return Err(DictationError::NotFound(
                "whisper.cpp is not installed yet".to_string(),
            ));
        };
        let model = assets::model_path(core, model_id)?;
        if !model.is_file() {
            return Err(DictationError::NotFound(format!(
                "The {model_id} model has not been downloaded yet"
            )));
        }

        let start = |spec: &Spec, tree: Option<&Job>| core.spawn_helper(spec, tree);
        let running = spawn(&start, &core.threads, &engine.exe, &model, model_id, self.job()).await?;
        Ok(self.adopt(&core.threads, running))
    }

    /// Replaces whatever is running with a server on `exe`, loading `model_id`.
    ///
    /// This is the proof that a new engine works on this machine: it has to
    /// load a real model and answer before anything else changes. So an
    /// `Err` means the new engine is not to be used, and nothing is left
    /// running on it.
    ///
    /// Stops the old server first rather than running both: two resident
    /// copies of `medium.en` is nearly four gigabytes to save a few seconds.
    /// Transcriptions already holding a lease finish first; ones that arrive
    /// meanwhile wait on the start lock and are served by the new server.
    pub async fn switch(
        &self,
        core: &'static Core,
        exe: &Path,
        model_id: &str,
    ) -> std::result::Result<(), SwitchFailed> {
        let model = assets::model_path(core, model_id).map_err(SwitchFailed::NotTried)?;
        if !model.is_file() {
            return Err(SwitchFailed::NotTried(DictationError::NotFound(format!(
                "The {model_id} model has not been downloaded yet"
            ))));
        }

        let _guard = self.inner.starting.lock().await;
        self.set_retiring(true);

        let outcome = match self.drain().await {
            Ok(()) => {
                self.stop();
                let start = |spec: &Spec, tree: Option<&Job>| core.spawn_helper(spec, tree);
                spawn(&start, &core.threads, exe, &model, model_id, self.job())
                    .await
                    .map(|running| drop(self.adopt(&core.threads, running)))
                    .map_err(SwitchFailed::Failed)
            }
            Err(err) => Err(SwitchFailed::NotTried(err)),
        };

        self.set_retiring(false);
        outcome
    }

    /// Stores a freshly started server and hands out its first lease.
    fn adopt(&self, threads: &Threads, running: Running) -> Lease {
        let url = base_url(running.port);
        if let Ok(mut state) = self.inner.running.lock() {
            *state = Some(running);
        }
        self.start_watchdog(threads);
        Lease {
            url,
            _held: Held::take(&self.inner),
        }
    }

    fn set_retiring(&self, retiring: bool) {
        if let Ok(_state) = self.inner.running.lock() {
            self.inner.retiring.store(retiring, Ordering::SeqCst);
        }
    }

    /// Waits until no transcription holds a lease.
    ///
    /// Polls, but only for the length of a switch somebody pressed a button
    /// for, and never at rest.
    async fn drain(&self) -> Result<()> {
        let deadline = Instant::now() + DRAIN_TIMEOUT;
        while self.inner.leases.load(Ordering::SeqCst) > 0 {
            if Instant::now() >= deadline {
                return Err(DictationError::Other(
                    "A dictation is still being transcribed. Try again once it has finished."
                        .to_string(),
                ));
            }
            tokio::time::sleep(DRAIN_POLL).await;
        }
        Ok(())
    }

    /// A lease on the running server when it already serves `model_id`, has
    /// not died and is not being replaced, marking it used so the idle
    /// watchdog backs off.
    fn reuse(&self, model_id: &str) -> Option<Lease> {
        let mut state = self.inner.running.lock().ok()?;
        if self.inner.retiring.load(Ordering::SeqCst) {
            return None;
        }
        let running = state.as_mut()?;
        if needs_restart(&running.model_id, model_id) {
            return None;
        }
        // `try_wait` is the only honest liveness check: the process may have
        // been killed from Task Manager, in which case the port is gone and
        // the next POST would fail with a connection error instead.
        match running.child.try_wait() {
            Ok(None) => {
                running.last_used = Instant::now();
                Some(Lease {
                    url: base_url(running.port),
                    _held: Held::take(&self.inner),
                })
            }
            // It died on us. `ensure` will start a replacement, but this is
            // the only moment the dead server's own account of why it stopped
            // is still in hand.
            Ok(Some(status)) => {
                crate::say!(
                    "the whisper server exited on its own (exit code {}). {}",
                    status.code(),
                    tail(&running.log)
                );
                None
            }
            Err(_) => None,
        }
    }

    /// Stops the server if one is running.
    pub fn stop(&self) {
        let Ok(mut state) = self.inner.running.lock() else {
            return;
        };
        if let Some(mut running) = state.take() {
            crate::say!("stopping the whisper server");
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }

    /// One thread, started with the first server, that reclaims the model's
    /// memory when dictation goes unused for a while. It ends at a quit.
    fn start_watchdog(&self, threads: &Threads) {
        {
            let Ok(mut started) = self.inner.watchdog.lock() else {
                return;
            };
            if *started {
                return;
            }
            *started = true;
        }

        let inner = Arc::clone(&self.inner);
        let spawned = threads.spawn("flashrail-whisper-idle", Writes::No, move |stop| {
                loop {
                    let wait = {
                        let timeout = Duration::from_secs(inner.keep_warm.load(Ordering::SeqCst));
                        let Ok(state) = inner.running.lock() else {
                            break;
                        };
                        match state.as_ref() {
                            Some(_) if inner.leases.load(Ordering::SeqCst) > 0 => IDLE_CHECK_CAP,
                            Some(running) => {
                                let remaining = timeout.saturating_sub(running.last_used.elapsed());
                                remaining.min(IDLE_CHECK_CAP)
                            }
                            None => Duration::ZERO,
                        }
                    };
                    if !wait.is_zero() && stop.wait_until(Instant::now() + wait) {
                        return;
                    }

                    let idle = {
                        let timeout = Duration::from_secs(inner.keep_warm.load(Ordering::SeqCst));
                        let Ok(state) = inner.running.lock() else {
                            continue;
                        };
                        match state.as_ref() {
                            Some(running) => {
                                inner.leases.load(Ordering::SeqCst) == 0
                                    && running.last_used.elapsed() >= timeout
                            }
                            None => false,
                        }
                    };

                    if idle {
                        crate::say!("whisper server idle; shutting it down");
                        WhisperServer {
                            inner: Arc::clone(&inner),
                        }
                        .stop();
                    }

                    /*
                     * With nothing running there is nothing to watch.
                     *
                     * The loop had no way out, so once a server had ever been
                     * started this thread woke every minute for the rest of
                     * the run, whether or not anything was there: a day left
                     * alone is fourteen hundred wakeups to find out that the
                     * thing it watches is gone.
                     *
                     * The flag is cleared under its own lock and only while
                     * nothing is running, so the next server starts a fresh
                     * watchdog rather than running without one. `start` puts
                     * the server in `running` *before* it asks for a
                     * watchdog, which is what makes that check enough.
                     */
                    let Ok(mut started) = inner.watchdog.lock() else {
                        continue;
                    };

                    let gone = inner
                        .running
                        .lock()
                        .map(|state| state.is_none())
                        .unwrap_or(false);

                    if gone {
                        *started = false;
                        return;
                    }
                }
            });
        // Refused only while Flashrail is quitting; the next server asks again.
        if spawned.is_err() {
            if let Ok(mut started) = self.inner.watchdog.lock() {
                *started = false;
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(mut state) = self.running.lock() {
            if let Some(mut running) = state.take() {
                let _ = running.child.kill();
                let _ = running.child.wait();
            }
        }
    }
}

/// The process's working set in bytes, or 0 when it cannot be read.
///
/// Zero rather than an error: this is decoration on a status panel, and a
/// dictation that failed because a memory counter was unavailable would be
/// absurd.
#[cfg(windows)]
fn working_set(pid: u32) -> u64 {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    // SAFETY: the handle is closed on every path out, and the counters
    // struct is zeroed with its own size declared, as the API requires.
    unsafe {
        let Ok(handle) = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        ) else {
            return 0;
        };

        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let read = GetProcessMemoryInfo(handle, &mut counters, counters.cb).is_ok();
        let _ = CloseHandle(handle);

        if read {
            counters.WorkingSetSize as u64
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
fn working_set(_pid: u32) -> u64 {
    0
}

/// Spawns the server on a free loopback port and waits for it to answer.
///
/// `start` starts it, inside `job`: created in the job rather than added
/// after, so a crash during the readiness wait, which runs for as long as the
/// model takes to load, cannot strand it. Its error output is read on a
/// thread of `threads`.
async fn spawn(
    start: Start<'_>,
    threads: &Threads,
    exe: &Path,
    model: &Path,
    model_id: &str,
    job: Option<&Job>,
) -> Result<Running> {
    let port = free_port()?;
    let workers = thread_count(
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
    );
    let args = server_args(model, port, workers);
    crate::say!("starting whisper server on port {port} with {workers} threads");

    let mut spec = Spec::new(exe);
    spec.args(&args)
        // Piped, not null: whisper.cpp reports why it could not load a model
        // here, and that message is the only thing worth showing the user
        // when startup fails.
        .stderr(Io::Piped)
        // whisper-server is a console program, and without this every
        // dictation session flashes a console window.
        .creation_flags(crate::helper::CREATE_NO_WINDOW);

    let mut child = start(&spec, job).map_err(|err| DictationError::Io(err.into()))?;
    let (log, mut finished) = drain_stderr(threads, &mut child);

    let deadline = Instant::now() + READY_TIMEOUT;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        // Loopback. A proxy configured for the wider network must not be
        // consulted, and on some setups it would swallow the request.
        .no_proxy()
        .build()
        .map_err(|e| DictationError::Network(format!("readiness client: {e}")))?;
    let url = base_url(port);

    while Instant::now() < deadline {
        // The socket is only bound after the model is fully loaded (a bad
        // model path exits before the port ever opens), so any HTTP answer
        // at all means the server is ready to transcribe.
        if client.get(&url).send().await.is_ok() {
            return Ok(Running {
                child,
                port,
                model_id: model_id.to_string(),
                started: Instant::now(),
                last_used: Instant::now(),
                log,
            });
        }
        if let Ok(Some(status)) = child.try_wait() {
            // Its pipe closed as it ended; the last of what it said is
            // waited for briefly, since why it stopped is in there.
            let _ = tokio::time::timeout(crate::helper::DRAIN, &mut finished).await;
            return Err(DictationError::Other(format!(
                "The whisper server exited immediately (exit code {}). {}",
                status.code(),
                tail(&log)
            )));
        }
        tokio::time::sleep(READY_POLL).await;
    }

    let _ = child.kill();
    let _ = child.wait();
    Err(DictationError::Other(format!(
        "The whisper server did not start within {}s. {}",
        READY_TIMEOUT.as_secs(),
        tail(&log)
    )))
}

/// Asks the OS for an unused loopback port by binding one and letting go.
///
/// Racy in principle, since something else could take the port between the
/// close and the spawn. In practice that window is microseconds, and the
/// alternative (a fixed port) collides with a whisper server the user
/// started themselves, which is far more likely.
fn free_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(DictationError::Io)?;
    let port = listener.local_addr().map_err(DictationError::Io)?.port();
    Ok(port)
}

/// Reads the child's stderr on its own thread, keeping the last few lines.
///
/// Draining is not optional: an unread pipe fills its buffer and then blocks
/// the child mid-write, and whisper.cpp is chatty enough to hit that.
///
/// The thread ends when the pipe does, which is when the server ends. A quit
/// ends the server to end the thread. The receiver answers once it has read
/// the last line.
fn drain_stderr(
    threads: &Threads,
    child: &mut Helper,
) -> (Arc<Mutex<VecDeque<String>>>, tokio::sync::oneshot::Receiver<()>) {
    let log = Arc::new(Mutex::new(VecDeque::with_capacity(LOG_TAIL)));
    let (done, finished) = tokio::sync::oneshot::channel();
    let Some(stderr) = child.stderr.take() else {
        return (log, finished);
    };
    let ender = match child.ender() {
        Ok(ender) => ender,
        Err(err) => {
            crate::say!("the whisper server's output is not read: {err}");
            return (log, finished);
        }
    };
    let sink = Arc::clone(&log);
    let spawned = threads.spawn("flashrail-whisper-log", Writes::No, move |stop| {
        stop.on_raise(move || {
            let _ = ender.end();
        });
        for line in BufReader::new(stderr).lines().map_while(|line| line.ok()) {
            crate::say!("whisper: {line}");
            if let Ok(mut sink) = sink.lock() {
                if sink.len() == LOG_TAIL {
                    sink.pop_front();
                }
                sink.push_back(line);
            }
        }
        let _ = done.send(());
    });
    if let Err(err) = spawned {
        crate::say!("the whisper server's output is not read: {err}");
    }
    (log, finished)
}

fn tail(log: &Arc<Mutex<VecDeque<String>>>) -> String {
    log.lock()
        .map(|lines| lines.iter().cloned().collect::<Vec<_>>().join(" / "))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn args(port: u16, threads: usize) -> Vec<String> {
        server_args(&PathBuf::from("/models/ggml-small.en.bin"), port, threads)
    }

    /// A thread register for the probes that start a real server, kept for
    /// the rest of the run: its runtime cannot be dropped inside a test's own.
    fn probe_threads() -> &'static Threads {
        Box::leak(Box::new(Threads::new().expect("a thread register")))
    }

    fn flag_value(args: &[String], flag: &str) -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    }

    #[test]
    fn the_server_is_told_the_model_port_and_thread_count() {
        let args = args(51234, 8);
        assert_eq!(
            flag_value(&args, "-m").as_deref(),
            Some("/models/ggml-small.en.bin")
        );
        assert_eq!(flag_value(&args, "--port").as_deref(), Some("51234"));
        assert_eq!(flag_value(&args, "-t").as_deref(), Some("8"));
    }

    #[test]
    fn the_server_binds_loopback_only() {
        // Dictation audio is the user's speech. A server bound to 0.0.0.0
        // would transcribe for anyone on the network, and whisper-server has
        // no authentication at all.
        assert_eq!(
            flag_value(&args(51234, 8), "--host").as_deref(),
            Some("127.0.0.1")
        );
    }

    #[test]
    fn timestamps_are_suppressed() {
        // The transcript is pasted straight into whatever has focus, so a
        // leading `[00:00:00.000 --> ...]` would land in the document.
        assert!(args(1, 1).iter().any(|a| a == "-nt"));
    }

    #[test]
    fn the_base_url_is_loopback_at_the_given_port() {
        assert_eq!(base_url(51234), "http://127.0.0.1:51234");
    }

    #[test]
    fn the_base_url_carries_no_trailing_slash() {
        // `providers::local_request` appends `/inference` after trimming one
        // trailing slash, so a URL ending in `//` would still double up.
        let url = base_url(1);
        assert!(!url.ends_with('/'), "{url}");
        assert!(url.ends_with('1'), "{url}");
    }

    #[test]
    fn the_base_url_is_what_the_local_provider_accepts() {
        // The two halves live in different files; a mismatch would only show
        // up as a failed dictation.
        use crate::dictation::providers::{transcription_request, TranscribeOptions};
        let config = crate::dictation::provider::ProviderConfig {
            base_url: Some(base_url(51234)),
            ..crate::dictation::models::DictationSettings::default().provider
        };
        let request =
            transcription_request("local", &config, &TranscribeOptions::default()).unwrap();
        assert_eq!(request.url, "http://127.0.0.1:51234/inference");
    }

    /// Starts a real `whisper-server` and transcribes through it.
    ///
    /// Covers what the unit tests above cannot: that the arguments are ones
    /// the binary accepts, that waiting on an HTTP answer really does mean
    /// the model is loaded, and that the URL handed back transcribes.
    ///
    /// ```text
    /// $env:FLASHRAIL_WHISPER_SERVER = "C:\...\whisper-server.exe"
    /// $env:FLASHRAIL_WHISPER_MODEL  = "C:\...\ggml-base.en.bin"
    /// cargo test --lib dictation::server::tests::spawn -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore = "needs whisper-server and a model on disk"]
    async fn spawn_serves_a_transcription() {
        use crate::dictation::providers::{transcription_request, TranscribeOptions};
        use crate::dictation::transcriber::{build_transcription_client, transcribe};

        let (Ok(exe), Ok(model)) = (
            std::env::var("FLASHRAIL_WHISPER_SERVER"),
            std::env::var("FLASHRAIL_WHISPER_MODEL"),
        ) else {
            panic!("set FLASHRAIL_WHISPER_SERVER and FLASHRAIL_WHISPER_MODEL");
        };

        let server = WhisperServer::new();
        let started = Instant::now();
        let running = spawn(
            &|spec, tree| crate::helper::spawn_helper(None, tree, spec),
            probe_threads(),
            Path::new(&exe),
            Path::new(&model),
            "probe",
            server.job(),
        )
        .await
        .expect("the server should start");
        println!("server ready in {:?}", started.elapsed());

        // Half a second of a 440 Hz tone. The transcript is expected to be
        // empty; what is under test is that the round trip completes rather
        // than what the model hears in a sine wave.
        let samples: Vec<f32> = (0..8000)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.1)
            .collect();
        let clip = crate::dictation::wav::encode_mono_16bit(&samples, 16_000);

        let config = crate::dictation::provider::ProviderConfig {
            base_url: Some(base_url(running.port)),
            ..crate::dictation::models::DictationSettings::default().provider
        };
        let request =
            transcription_request("local", &config, &TranscribeOptions::default()).unwrap();

        let at = Instant::now();
        let transcript = transcribe(&build_transcription_client(), &request, clip)
            .await
            .expect("the server should transcribe");
        println!("transcribed in {:?}: {transcript:?}", at.elapsed());

        // A transcript with a timestamp in it means `-nt` did not take, and
        // that text would be pasted into the user's document verbatim.
        assert!(!transcript.contains("-->"), "{transcript:?}");

        *server.inner.running.lock().unwrap() = Some(running);
        assert!(server.is_running());

        // The status panel reports these, so they have to be real rather
        // than plausible: a zero working set means the memory read failed
        // silently and the panel would show "0 MB" for a loaded model.
        let live = server.snapshot().expect("a running server reports itself");
        println!("{live:?}");
        assert!(live.port > 0);
        assert!(live.pid > 0);
        assert!(
            live.memory_bytes > 50 * 1024 * 1024,
            "a loaded whisper model holds far more than {} bytes",
            live.memory_bytes
        );
        assert_eq!(live.idle_timeout_seconds, DEFAULT_KEEP_WARM_SECONDS);

        server.stop();
        assert!(!server.is_running());
        assert!(
            server.snapshot().is_none(),
            "a stopped server must not still report a port and a pid"
        );
    }

    #[test]
    fn threads_track_the_machine_but_leave_room_for_it() {
        // Dictation runs while the user is working. Taking every core makes
        // the transcription fast and everything else stutter.
        assert!(thread_count(16) < 16);
        assert!(thread_count(16) >= 4);
        assert!(thread_count(32) <= thread_count(64));
    }

    #[test]
    fn at_least_one_thread_is_always_requested() {
        // `available_parallelism` can fail and report 1; `-t 0` makes
        // whisper-server do no work at all.
        assert!(thread_count(1) >= 1);
        assert!(thread_count(0) >= 1);
    }

    #[test]
    fn threads_never_exceed_the_cap_however_big_the_machine_is() {
        assert_eq!(thread_count(1024), MAX_THREADS);
    }

    #[test]
    fn a_different_model_forces_a_restart() {
        assert!(needs_restart("base.en", "small.en"));
    }

    #[test]
    fn the_same_model_is_served_by_the_running_server() {
        assert!(!needs_restart("small.en", "small.en"));
    }

    #[test]
    fn a_free_port_is_a_real_one_we_could_bind() {
        let port = free_port().unwrap();
        assert!(port > 0);
        // Handing the port back means it must be bindable again.
        std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    }

    /// Starts a real server and then parks, so an external force-kill of
    /// this test process stands in for Flashrail crashing.
    ///
    /// The job-object unit tests prove a closed job kills its members, and
    /// this proves the whisper server is actually one of them, using the
    /// production spawn path rather than a stand-in child. Prints the pid so
    /// the killer knows what to look for afterwards.
    #[tokio::test]
    #[ignore = "parks forever; meant to be force-killed from outside"]
    async fn spawn_parks_a_server_for_an_external_kill() {
        let (Ok(exe), Ok(model)) = (
            std::env::var("FLASHRAIL_WHISPER_SERVER"),
            std::env::var("FLASHRAIL_WHISPER_MODEL"),
        ) else {
            panic!("set FLASHRAIL_WHISPER_SERVER and FLASHRAIL_WHISPER_MODEL");
        };

        let server = WhisperServer::new();
        let running = spawn(
            &|spec, tree| crate::helper::spawn_helper(None, tree, spec),
            probe_threads(),
            Path::new(&exe),
            Path::new(&model),
            "probe",
            server.job(),
        )
        .await
        .expect("the server should start");
        println!("WHISPER_PID={}", running.child.id());
        println!("HARNESS_PID={}", std::process::id());
        *server.inner.running.lock().unwrap() = Some(running);

        // Deliberately never returns. Nothing after this line runs, so
        // nothing gets a chance to clean up: exactly the situation a crash
        // leaves behind.
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    #[test]
    fn a_fresh_server_reports_nothing_running() {
        assert!(!WhisperServer::new().is_running());
    }

    /// A server with something alive in `running`, standing in for
    /// whisper-server so leases can be tested without a model.
    #[cfg(windows)]
    fn serving(model_id: &str) -> WhisperServer {
        let mut spec = Spec::new("ping");
        spec.args(["-n", "60", "127.0.0.1"])
            .creation_flags(crate::helper::CREATE_NO_WINDOW);
        let child =
            crate::helper::spawn_helper(None, None, &spec).expect("ping should start");

        let server = WhisperServer::new();
        *server.inner.running.lock().unwrap() = Some(Running {
            child,
            port: 1,
            model_id: model_id.to_string(),
            started: Instant::now(),
            last_used: Instant::now(),
            log: Arc::new(Mutex::new(VecDeque::new())),
        });
        server
    }

    #[cfg(windows)]
    #[test]
    fn a_lease_is_counted_while_held_and_released_when_dropped() {
        let server = serving("small.en");

        let lease = server.reuse("small.en").expect("a live server is reused");
        assert_eq!(lease.url(), "http://127.0.0.1:1");
        assert_eq!(server.inner.leases.load(Ordering::SeqCst), 1);

        drop(lease);
        assert_eq!(server.inner.leases.load(Ordering::SeqCst), 0);
        server.stop();
    }

    #[cfg(windows)]
    #[test]
    fn no_lease_is_handed_out_on_a_server_being_replaced() {
        // Otherwise a dictation could be pointed at the old server in the
        // moment between the switch draining leases and stopping it.
        let server = serving("small.en");
        server.set_retiring(true);

        assert!(server.reuse("small.en").is_none());
        assert_eq!(server.inner.leases.load(Ordering::SeqCst), 0);

        server.set_retiring(false);
        assert!(server.reuse("small.en").is_some());
        server.stop();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_switch_waits_for_a_transcription_to_finish() {
        let server = serving("small.en");
        let lease = server.reuse("small.en").unwrap();

        let released = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&released);
        let holder = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            flag.store(true, Ordering::SeqCst);
            drop(lease);
        });

        server.drain().await.expect("the lease is released in time");
        assert!(
            released.load(Ordering::SeqCst),
            "drain returned while a transcription still held the server"
        );
        holder.await.unwrap();
        server.stop();
    }

    #[cfg(windows)]
    #[test]
    fn a_job_is_available_so_the_orphan_scan_is_never_needed() {
        // `ensure` skips scanning every process on the machine whenever a job
        // exists. If job creation ever started failing here, that scan would
        // silently come back on every cold start.
        assert!(WhisperServer::new().job().is_some());
    }

    #[test]
    fn the_job_is_created_once_and_reused() {
        // A second job would not hold the first one's members, so a server
        // spawned earlier would stop being covered.
        let server = WhisperServer::new();
        let first = server.job().map(std::ptr::from_ref);
        let second = server.job().map(std::ptr::from_ref);
        assert_eq!(first, second);
    }

    #[test]
    fn stopping_a_server_that_never_started_is_harmless() {
        let server = WhisperServer::new();
        server.stop();
        server.stop();
        assert!(!server.is_running());
        assert!(server.snapshot().is_none());
    }

    #[test]
    fn the_binary_this_spawns_is_the_one_the_installer_writes() {
        // These are edited in different files, and a mismatch would only ever
        // surface as "whisper.cpp is not installed yet", forever, on a
        // machine where it plainly is.
        assert!(
            crate::dictation::engine::ENTRY.starts_with(RUNTIME),
            "the installed binary {} should be the {RUNTIME} server",
            crate::dictation::engine::ENTRY
        );
    }
}
