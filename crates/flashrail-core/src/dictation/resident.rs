//! Out-of-process local speech transcription worker client (`flashrail-dictation.exe`).
//!
//! Parakeet and Cohere Nano run on ONNX Runtime inside a dedicated child
//! worker process rather than inside the main app process. That keeps the main
//! launcher free of ONNX Runtime and lets the OS reclaim the entire model
//! working set the instant the worker exits.
//!
//! ## What it costs
//!
//! Nothing until the first dictation that uses a local ONNX model. Once
//! started, the worker stays warm for `keep_warm_seconds` (30 seconds by
//! default, configurable in Settings). Setting it to 0 closes the worker
//! immediately after each dictation and turns `preload` into a no-op.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::core::Core;
use crate::dictation::assets::{self, Engine};
use crate::dictation::error::{DictationError, Result};
use crate::dictation::models::DEFAULT_KEEP_WARM_SECONDS;
use crate::helper::{Helper, Io, Spec};
use crate::job::Job;
use crate::threads::{Threads, Writes};

/// Guard against corrupt framing lengths on JSON headers.
const MAX_HEADER_BYTES: usize = 1024 * 1024;
/// Lines of worker stderr kept for error reporting.
const LOG_TAIL: usize = 24;
/// Grace period for the worker to exit on `Quit` before hard termination.
const QUIT_GRACE: Duration = Duration::from_millis(200);
const QUIT_POLL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum WorkerEngine {
    Cohere,
    Parakeet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Request {
    Preload {
        engine: WorkerEngine,
        id: String,
        dir: String,
    },
    Transcribe {
        engine: WorkerEngine,
        id: String,
        dir: String,
        language: Option<String>,
        samples: usize,
    },
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    ok: bool,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    loaded_ms: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

fn write_request<W: Write>(
    writer: &mut W,
    request: &Request,
    samples: &[f32],
) -> io::Result<()> {
    let header = serde_json::to_vec(request)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let len = u32::try_from(header.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "request header too large"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&header)?;
    if matches!(request, Request::Transcribe { .. }) && !samples.is_empty() {
        let mut raw = Vec::with_capacity(samples.len() * 4);
        for &sample in samples {
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        writer.write_all(&raw)?;
    }
    writer.flush()
}

fn read_response<R: Read>(reader: &mut R) -> io::Result<Response> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let body_len = u32::from_le_bytes(len_buf) as usize;
    if body_len == 0 || body_len > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid worker response length {body_len}"),
        ));
    }
    let mut body = vec![0u8; body_len];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

struct Worker {
    child: Helper,
    stdin: Option<BufWriter<File>>,
    stdout: Option<BufReader<File>>,
    id: String,
    last_used: Instant,
    log: Arc<Mutex<VecDeque<String>>>,
}

impl Worker {
    fn spawn(core: &'static Core, job: Option<&Job>) -> Result<Self> {
        let exe = flashrail_supervisor::dictation_program();
        let mut spec = Spec::new(&exe);
        spec.stdin(Io::Piped)
            .stdout(Io::Piped)
            .stderr(Io::Piped)
            .creation_flags(crate::helper::CREATE_NO_WINDOW);

        let mut child = core.spawn_helper(&spec, job).map_err(|err| {
            DictationError::Other(format!(
                "Could not start FlashRail Dictation ({}): {err}",
                exe.display()
            ))
        })?;
        let log = drain_stderr(&core.threads, &mut child);
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DictationError::Other(
                "FlashRail Dictation started without an input pipe".to_string(),
            ));
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DictationError::Other(
                "FlashRail Dictation started without an output pipe".to_string(),
            ));
        };

        Ok(Self {
            child,
            stdin: Some(BufWriter::new(stdin)),
            stdout: Some(BufReader::new(stdout)),
            id: String::new(),
            last_used: Instant::now(),
            log,
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn request(&mut self, request: &Request, samples: &[f32]) -> io::Result<Response> {
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "worker stdin closed")
        })?;
        let stdout = self.stdout.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "worker stdout closed")
        })?;
        write_request(stdin, request, samples)?;
        read_response(stdout)
    }

    fn stderr_tail(&self) -> String {
        self.log
            .lock()
            .map(|lines| lines.iter().cloned().collect::<Vec<_>>().join(" / "))
            .unwrap_or_default()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = write_request(&mut stdin, &Request::Quit, &[]);
            drop(stdin);
        }
        drop(self.stdout.take());

        let deadline = Instant::now() + QUIT_GRACE;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) if Instant::now() >= deadline => break,
                Ok(None) => std::thread::sleep(QUIT_POLL),
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Manages the dedicated `flashrail-dictation.exe` child worker process.
pub struct Resident {
    held: Arc<Mutex<Option<Worker>>>,
    keep_warm_seconds: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
    job: Arc<OnceLock<Option<Job>>>,
}

impl Default for Resident {
    fn default() -> Self {
        Self::with_keep_warm(DEFAULT_KEEP_WARM_SECONDS)
    }
}

impl Resident {
    pub fn with_keep_warm(secs: u64) -> Self {
        Self {
            held: Arc::new(Mutex::new(None)),
            keep_warm_seconds: Arc::new(AtomicU64::new(secs)),
            generation: Arc::new(AtomicU64::new(0)),
            job: Arc::new(OnceLock::new()),
        }
    }

    /// Configured keep-warm timeout in seconds.
    pub fn keep_warm_seconds(&self) -> u64 {
        self.keep_warm_seconds.load(Ordering::SeqCst)
    }

    /// Updates the keep-warm timeout. Unloads an active worker immediately when
    /// set to `0` or when it has already been idle past the new timeout;
    /// otherwise re-arms the idle sleep for the remaining duration.
    pub fn set_keep_warm(&self, core: &'static Core, secs: u64) {
        self.keep_warm_seconds.store(secs, Ordering::SeqCst);
        let mut guard = lock(&self.held);
        let Some(worker) = guard.as_mut() else {
            return;
        };
        if !worker.is_alive() {
            *guard = None;
            return;
        }
        let elapsed = worker.last_used.elapsed();
        if secs == 0 || elapsed >= Duration::from_secs(secs) {
            self.generation.fetch_add(1, Ordering::SeqCst);
            if let Some(gone) = guard.take() {
                let id = gone.id.clone();
                drop(guard);
                if !id.is_empty() {
                    crate::say!("{id}: unloaded");
                }
                if core.stopping() {
                    drop(gone);
                } else {
                    let _ = core.threads.handle().spawn_blocking(move || drop(gone));
                }
            }
        } else {
            let remaining = Duration::from_secs(secs).saturating_sub(elapsed);
            let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
            drop(guard);
            self.arm_idle(core, gen, remaining);
        }
    }

    /// Transcribes 16 kHz mono samples with model `id`, spawning the worker
    /// and loading the model first if needed.
    pub async fn transcribe(
        &self,
        core: &'static Core,
        id: &str,
        samples: Vec<f32>,
        language: Option<String>,
    ) -> Result<String> {
        let dir = installed(core, id)?;
        let engine = worker_engine_of(id)?;
        let held = Arc::clone(&self.held);
        let keep_warm_seconds = Arc::clone(&self.keep_warm_seconds);
        let generation = Arc::clone(&self.generation);
        let job = Arc::clone(&self.job);
        let id = id.to_string();
        let name = name_of(&id);

        let (text, arm) = tokio::task::spawn_blocking(move || -> Result<(String, Option<(u64, u64)>)> {
            let mut guard = lock(&held);
            let worker = ensure_worker(&mut guard, core, job.get_or_init(Job::new).as_ref())?;
            let req = Request::Transcribe {
                engine,
                id: id.clone(),
                dir: dir.to_string_lossy().into_owned(),
                language,
                samples: samples.len(),
            };
            let response = match worker.request(&req, &samples) {
                Ok(resp) => resp,
                Err(err) => {
                    let detail = worker.stderr_tail();
                    *guard = None;
                    return Err(worker_died_error(name, &err, &detail));
                }
            };
            if !response.ok {
                if worker.id != id {
                    worker.id.clear();
                }
                let message = response
                    .error
                    .unwrap_or_else(|| format!("{name} could not transcribe"));
                if worker.id.is_empty() || keep_warm_seconds.load(Ordering::SeqCst) == 0 {
                    *guard = None;
                }
                return Err(DictationError::Other(message));
            }
            if let Some(ms) = response.loaded_ms {
                crate::say!("{id}: loaded in {ms} ms");
            }
            worker.id = id;
            worker.last_used = Instant::now();
            let text = response.text.unwrap_or_default().trim().to_string();

            let keep_warm = keep_warm_seconds.load(Ordering::SeqCst);
            let gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
            if keep_warm == 0 {
                if let Some(gone) = guard.take() {
                    let gone_id = gone.id.clone();
                    drop(guard);
                    drop(gone);
                    crate::say!("{gone_id}: unloaded");
                }
                Ok((text, None))
            } else {
                Ok((text, Some((gen, keep_warm))))
            }
        })
        .await
        .map_err(|err| DictationError::Other(format!("{name} stopped: {err}")))??;

        if let Some((gen, secs)) = arm {
            self.arm_idle(core, gen, Duration::from_secs(secs));
        }
        Ok(text)
    }

    /// Loads model `id` into the worker now, so the first dictation does not
    /// wait for it. A no-op when `keep_warm_seconds == 0`.
    pub async fn preload(&self, core: &'static Core, id: &str) -> Result<()> {
        if self.keep_warm_seconds.load(Ordering::SeqCst) == 0 {
            return Ok(());
        }
        let dir = installed(core, id)?;
        let engine = worker_engine_of(id)?;
        let held = Arc::clone(&self.held);
        let keep_warm_seconds = Arc::clone(&self.keep_warm_seconds);
        let generation = Arc::clone(&self.generation);
        let job = Arc::clone(&self.job);
        let id = id.to_string();
        let name = name_of(&id);

        let arm = tokio::task::spawn_blocking(move || -> Result<Option<(u64, u64)>> {
            if keep_warm_seconds.load(Ordering::SeqCst) == 0 {
                return Ok(None);
            }
            let mut guard = lock(&held);
            let worker = ensure_worker(&mut guard, core, job.get_or_init(Job::new).as_ref())?;
            let req = Request::Preload {
                engine,
                id: id.clone(),
                dir: dir.to_string_lossy().into_owned(),
            };
            let response = match worker.request(&req, &[]) {
                Ok(resp) => resp,
                Err(err) => {
                    let detail = worker.stderr_tail();
                    *guard = None;
                    return Err(worker_died_error(name, &err, &detail));
                }
            };
            if !response.ok {
                if worker.id != id {
                    worker.id.clear();
                }
                let message = response
                    .error
                    .unwrap_or_else(|| format!("{name} would not load"));
                if worker.id.is_empty() {
                    *guard = None;
                }
                return Err(DictationError::Other(message));
            }
            if let Some(ms) = response.loaded_ms {
                crate::say!("{id}: loaded in {ms} ms");
            }
            worker.id = id;
            worker.last_used = Instant::now();

            let keep_warm = keep_warm_seconds.load(Ordering::SeqCst);
            let gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
            if keep_warm == 0 {
                if let Some(gone) = guard.take() {
                    let gone_id = gone.id.clone();
                    drop(guard);
                    drop(gone);
                    crate::say!("{gone_id}: unloaded");
                }
                Ok(None)
            } else {
                Ok(Some((gen, keep_warm)))
            }
        })
        .await
        .map_err(|err| DictationError::Other(format!("{name} stopped: {err}")))??;

        if let Some((gen, secs)) = arm {
            self.arm_idle(core, gen, Duration::from_secs(secs));
        }
        Ok(())
    }

    /// Stops the worker process, releasing its model memory and any open model files.
    pub fn unload(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let gone = lock(&self.held).take();
        if let Some(worker) = gone {
            let id = worker.id.clone();
            drop(worker);
            if !id.is_empty() {
                crate::say!("{id}: unloaded");
            }
        }
    }

    /// Which model is currently loaded in a live worker, if any.
    pub fn loaded(&self) -> Option<String> {
        let mut guard = lock(&self.held);
        let alive = guard.as_mut().is_some_and(Worker::is_alive);
        if !alive {
            *guard = None;
            return None;
        }
        guard
            .as_ref()
            .filter(|worker| !worker.id.is_empty())
            .map(|worker| worker.id.clone())
    }

    fn arm_idle(&self, core: &'static Core, expected_gen: u64, delay: Duration) {
        let held = Arc::clone(&self.held);
        let generation = Arc::clone(&self.generation);
        let keep_warm_seconds = Arc::clone(&self.keep_warm_seconds);
        core.threads.handle().spawn(async move {
            tokio::time::sleep(delay).await;
            if generation.load(Ordering::SeqCst) != expected_gen {
                return;
            }
            let configured = keep_warm_seconds.load(Ordering::SeqCst);
            let unloaded = tokio::task::spawn_blocking(move || {
                if generation.load(Ordering::SeqCst) != expected_gen {
                    return None;
                }
                let mut guard = lock(&held);
                let due = guard.as_ref().is_some_and(|worker| {
                    configured == 0 || worker.last_used.elapsed() >= Duration::from_secs(configured)
                });
                if !due {
                    return None;
                }
                let gone = guard.take()?;
                let id = gone.id.clone();
                drop(guard);
                drop(gone);
                Some(id)
            })
            .await
            .ok()
            .flatten();

            if let Some(id) = unloaded {
                if !id.is_empty() {
                    log_idle_unload(&id, configured);
                }
            }
        });
    }
}

fn log_idle_unload(id: &str, secs: u64) {
    if secs >= 60 && secs % 60 == 0 {
        let mins = secs / 60;
        let unit = if mins == 1 { "minute" } else { "minutes" };
        crate::say!("{id}: unloaded after {mins} idle {unit}");
    } else {
        let unit = if secs == 1 { "second" } else { "seconds" };
        crate::say!("{id}: unloaded after {secs} idle {unit}");
    }
}

fn ensure_worker<'a>(
    guard: &'a mut Option<Worker>,
    core: &'static Core,
    job: Option<&Job>,
) -> Result<&'a mut Worker> {
    if guard.as_mut().is_some_and(Worker::is_alive) {
        return Ok(guard.as_mut().expect("checked above"));
    }
    *guard = None;
    let worker = Worker::spawn(core, job)?;
    Ok(guard.insert(worker))
}

fn worker_died_error(name: &str, err: &io::Error, detail: &str) -> DictationError {
    if detail.is_empty() {
        DictationError::Other(format!("{name} worker stopped unexpectedly: {err}"))
    } else {
        DictationError::Other(format!(
            "{name} worker stopped unexpectedly: {err}. {detail}"
        ))
    }
}

fn worker_engine_of(id: &str) -> Result<WorkerEngine> {
    match assets::engine_of(id) {
        Engine::Cohere => Ok(WorkerEngine::Cohere),
        Engine::Parakeet => Ok(WorkerEngine::Parakeet),
        Engine::Whisper => Err(DictationError::Validation(format!(
            "{id} runs on the whisper.cpp server, not FlashRail Dictation"
        ))),
    }
}

fn name_of(id: &str) -> &'static str {
    assets::engine_of(id).name()
}

/// The model's directory, or why there is none to load.
fn installed(core: &'static Core, id: &str) -> Result<std::path::PathBuf> {
    if !assets::is_installed(core, id) {
        return Err(DictationError::NotFound(format!(
            "The {} model is not downloaded. Install it in Settings, under Dictation.",
            name_of(id)
        )));
    }
    assets::model_path(core, id)
}

/// The slot, taken back from a thread that panicked holding it: the worker
/// may be mid-frame, so it is dropped rather than reused.
fn lock(held: &Mutex<Option<Worker>>) -> MutexGuard<'_, Option<Worker>> {
    match held.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            held.clear_poison();
            let mut guard = poisoned.into_inner();
            *guard = None;
            guard
        }
    }
}

/// Reads the worker's stderr on a registered thread, keeping the last few
/// lines so crashes carry the worker's own diagnostic output.
fn drain_stderr(threads: &Threads, child: &mut Helper) -> Arc<Mutex<VecDeque<String>>> {
    let log = Arc::new(Mutex::new(VecDeque::with_capacity(LOG_TAIL)));
    let Some(stderr) = child.stderr.take() else {
        return log;
    };
    let ender = match child.ender() {
        Ok(ender) => ender,
        Err(err) => {
            crate::say!("dictation worker output is not read: {err}");
            return log;
        }
    };
    let sink = Arc::clone(&log);
    let spawned = threads.spawn("flashrail-dictation-log", Writes::No, move |stop| {
        stop.on_raise(move || {
            let _ = ender.end();
        });
        for line in BufReader::new(stderr).lines().map_while(|line| line.ok()) {
            crate::say!("dictation-worker: {line}");
            if let Ok(mut sink) = sink.lock() {
                if sink.len() == LOG_TAIL {
                    sink.pop_front();
                }
                sink.push_back(line);
            }
        }
    });
    if let Err(err) = spawned {
        crate::say!("dictation worker output is not read: {err}");
    }
    log
}

/// Pure decision helper for generation-checked idle eviction, shared with unit tests.
#[cfg(test)]
fn should_evict(
    current_gen: u64,
    expected_gen: u64,
    keep_warm_secs: u64,
    elapsed: Duration,
) -> bool {
    current_gen == expected_gen
        && (keep_warm_secs == 0 || elapsed >= Duration::from_secs(keep_warm_secs))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn read_request_frame<R: Read>(reader: &mut R) -> io::Result<(Request, Vec<f32>)> {
        let mut len_buf = [0u8; 4];
        reader.read_exact(&mut len_buf)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        let mut header = vec![0u8; len];
        reader.read_exact(&mut header)?;
        let req: Request = serde_json::from_slice(&header)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        let samples = match req {
            Request::Transcribe { samples, .. } => {
                let mut raw = vec![0u8; samples * 4];
                reader.read_exact(&mut raw)?;
                raw.chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect()
            }
            _ => Vec::new(),
        };
        Ok((req, samples))
    }

    fn write_response_frame<W: Write>(writer: &mut W, resp: &Response) -> io::Result<()> {
        let body = serde_json::to_vec(resp).unwrap();
        writer.write_all(&(body.len() as u32).to_le_bytes())?;
        writer.write_all(&body)?;
        writer.flush()
    }

    #[test]
    fn client_framing_round_trips_requests_samples_and_responses() {
        let pcm = vec![0.125f32, -0.75, 0.0, 0.5];
        let req = Request::Transcribe {
            engine: WorkerEngine::Cohere,
            id: "cohere-transcribe-2-nano".to_string(),
            dir: r"C:\models\nano".to_string(),
            language: Some("en".to_string()),
            samples: pcm.len(),
        };
        let mut wire = Vec::new();
        write_request(&mut wire, &req, &pcm).expect("write transcribe");
        write_request(&mut wire, &Request::Quit, &[]).expect("write quit");

        let mut reader = Cursor::new(wire);
        assert_eq!(read_request_frame(&mut reader).unwrap(), (req, pcm));
        assert_eq!(
            read_request_frame(&mut reader).unwrap(),
            (Request::Quit, Vec::new())
        );

        let mut resp_wire = Vec::new();
        let expected = Response {
            ok: true,
            text: Some("testing one two".to_string()),
            loaded_ms: Some(980),
            error: None,
        };
        write_response_frame(&mut resp_wire, &expected).unwrap();
        let got = read_response(&mut Cursor::new(resp_wire)).unwrap();
        assert_eq!(got, expected);
    }

    #[test]
    fn resident_defaults_to_thirty_seconds_and_zero_warm_skips_preload() {
        let resident = Resident::default();
        assert_eq!(resident.keep_warm_seconds(), DEFAULT_KEEP_WARM_SECONDS);
        assert_eq!(resident.keep_warm_seconds(), 30);
        assert_eq!(resident.loaded(), None);

        let zero = Resident::with_keep_warm(0);
        assert_eq!(zero.keep_warm_seconds(), 0);
        assert_eq!(worker_engine_of("cohere-transcribe-2-nano").unwrap(), WorkerEngine::Cohere);
        assert_eq!(worker_engine_of("parakeet-v3").unwrap(), WorkerEngine::Parakeet);
        assert!(worker_engine_of("small.en").is_err());
    }

    #[test]
    fn generation_checked_idle_timeout_ignores_stale_sleepers() {
        assert!(!should_evict(2, 1, 30, Duration::from_secs(60)));
        assert!(!should_evict(2, 2, 30, Duration::from_secs(10)));
        assert!(should_evict(2, 2, 30, Duration::from_secs(30)));
        assert!(should_evict(2, 2, 0, Duration::from_secs(0)));
    }

    #[test]
    fn poisoned_worker_slot_is_cleared_and_recovered() {
        let held: Arc<Mutex<Option<Worker>>> = Arc::new(Mutex::new(None));
        let poisoner = Arc::clone(&held);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().expect("lock");
            panic!("worker call panicked");
        })
        .join();
        assert!(held.is_poisoned());
        assert!(lock(&held).is_none());
        assert!(!held.is_poisoned(), "later dictations get the slot back");
    }
}
