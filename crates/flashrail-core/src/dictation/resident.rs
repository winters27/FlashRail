//! The one speech model loaded into Flashrail itself, whichever engine runs it.
//!
//! Parakeet and Cohere Nano run on ONNX Runtime inside the exe, so a
//! transcription is a function call on the samples already in hand. One slot
//! holds whichever is in use: switching models lets the old one go before the
//! new one loads, so the two are never resident together.
//!
//! ## What it costs
//!
//! Nothing until the first dictation that uses one. Then it stays loaded (Parakeet
//! about 720 MB private, Nano less, both growing with the length of the clip being
//! transcribed) until it has been idle for `IDLE_TIMEOUT`, the same half hour the
//! whisper server keeps, so a working session pays the load once and a machine
//! left alone gets the memory back. The idle check is one sleeping task per
//! dictation, not a timer.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::dictation::assets::{self, Engine};
use crate::dictation::error::{DictationError, Result};

/// How long a loaded model may sit unused before it is let go. Matches the
/// whisper server's.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// A speech model loaded in this process.
pub trait LocalModel: Send {
    /// Transcribes 16 kHz mono `samples`. `language` is the dictation setting's
    /// ISO code, `None` for auto-detect; an engine that cannot use it ignores it.
    fn transcribe(&mut self, samples: &[f32], language: Option<&str>) -> Result<String>;
}

struct Loaded {
    id: String,
    model: Box<dyn LocalModel>,
    last_used: Instant,
}

/// The loaded model, when there is one. Managed state.
#[derive(Default)]
pub struct Resident {
    held: Arc<Mutex<Option<Loaded>>>,
}

impl Resident {
    /// Transcribes 16 kHz mono samples with model `id`, loading it first if it
    /// is not the one held.
    pub async fn transcribe(
        &self,
        core: &'static crate::core::Core,
        id: &str,
        samples: Vec<f32>,
        language: Option<String>,
    ) -> Result<String> {
        let dir = installed(core, id)?;
        let held = Arc::clone(&self.held);
        let id = id.to_string();
        let name = name_of(&id);

        let text = tokio::task::spawn_blocking(move || -> Result<String> {
            let mut held = lock(&held);
            let loaded = load_into(&mut held, &id, &dir, load)?;
            let text = loaded.model.transcribe(&samples, language.as_deref())?;
            loaded.last_used = Instant::now();
            Ok(text.trim().to_string())
        })
        .await
        .map_err(|err| DictationError::Other(format!("{name} stopped: {err}")))??;

        self.release_when_idle(core);
        Ok(text)
    }

    /// Loads model `id` now, so the first dictation does not wait for it.
    pub async fn preload(&self, core: &'static crate::core::Core, id: &str) -> Result<()> {
        let dir = installed(core, id)?;
        let held = Arc::clone(&self.held);
        let id = id.to_string();
        let name = name_of(&id);

        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut held = lock(&held);
            load_into(&mut held, &id, &dir, load)?.last_used = Instant::now();
            Ok(())
        })
        .await
        .map_err(|err| DictationError::Other(format!("{name} stopped: {err}")))??;

        self.release_when_idle(core);
        Ok(())
    }

    /// Lets the model go. Before deleting its files, which Windows refuses
    /// while they are open.
    pub fn unload(&self) {
        if let Some(gone) = lock(&self.held).take() {
            crate::say!("{}: unloaded", gone.id);
        }
    }

    /// Which model is loaded, if any.
    pub fn loaded(&self) -> Option<String> {
        lock(&self.held).as_ref().map(|loaded| loaded.id.clone())
    }

    fn release_when_idle(&self, core: &'static crate::core::Core) {
        let held = Arc::clone(&self.held);
        core.threads.handle().spawn(async move {
            tokio::time::sleep(IDLE_TIMEOUT).await;
            let mut held = lock(&held);
            let idle = held
                .as_ref()
                .is_some_and(|loaded| loaded.last_used.elapsed() >= IDLE_TIMEOUT);
            if idle {
                if let Some(gone) = held.take() {
                    crate::say!(
                        "{}: unloaded after {} idle minutes",
                        gone.id,
                        IDLE_TIMEOUT.as_secs() / 60
                    );
                }
            }
        });
    }
}

fn name_of(id: &str) -> &'static str {
    assets::engine_of(id).name()
}

/// The model's directory, or why there is none to load.
fn installed(core: &'static crate::core::Core, id: &str) -> Result<std::path::PathBuf> {
    if !assets::is_installed(core, id) {
        return Err(DictationError::NotFound(format!(
            "The {} model is not downloaded. Install it in Settings, under Dictation.",
            name_of(id)
        )));
    }
    assets::model_path(core, id)
}

/// The slot, taken back from a transcription that panicked holding it: the model
/// it held may be half way through a call, so it is let go rather than reused.
fn lock(held: &Mutex<Option<Loaded>>) -> MutexGuard<'_, Option<Loaded>> {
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

/// Loads `id` from `dir` with the engine [`assets::engine_of`] names.
fn load(id: &str, dir: &Path) -> Result<Box<dyn LocalModel>> {
    let started = Instant::now();
    let model = match assets::engine_of(id) {
        Engine::Parakeet => crate::dictation::parakeet::load(dir)?,
        Engine::Cohere => Box::new(crate::dictation::cohere::CohereNano::load(dir)?),
        Engine::Whisper => {
            return Err(DictationError::Validation(format!(
                "{id} runs on the whisper.cpp server, not inside Flashrail"
            )));
        }
    };
    crate::say!("{id}: loaded in {} ms", started.elapsed().as_millis());
    Ok(model)
}

/// The loaded model for `id`, loading it with `loader` (and dropping any other first).
fn load_into<'a>(
    held: &'a mut Option<Loaded>,
    id: &str,
    dir: &Path,
    loader: impl FnOnce(&str, &Path) -> Result<Box<dyn LocalModel>>,
) -> Result<&'a mut Loaded> {
    if held.as_ref().is_some_and(|loaded| loaded.id == id) {
        return Ok(held.as_mut().expect("checked above"));
    }
    *held = None;
    let model = loader(id, dir)?;
    Ok(held.insert(Loaded {
        id: id.to_string(),
        model,
        last_used: Instant::now(),
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct StandIn {
        alive: Arc<AtomicUsize>,
    }

    impl LocalModel for StandIn {
        fn transcribe(&mut self, _samples: &[f32], _language: Option<&str>) -> Result<String> {
            Ok("stand-in".to_string())
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            self.alive.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_second_model_loads_only_after_the_first_is_gone() {
        let alive = Arc::new(AtomicUsize::new(0));
        let loader = |alive: Arc<AtomicUsize>| {
            move |_: &str, _: &Path| -> Result<Box<dyn LocalModel>> {
                assert_eq!(
                    alive.load(Ordering::SeqCst),
                    0,
                    "the old model is still resident while the new one loads"
                );
                alive.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(StandIn {
                    alive: Arc::clone(&alive),
                }))
            }
        };
        let mut held = None;
        load_into(
            &mut held,
            "parakeet-v3",
            Path::new("p"),
            loader(Arc::clone(&alive)),
        )
        .expect("first");
        load_into(
            &mut held,
            "parakeet-v3",
            Path::new("p"),
            |_: &str, _: &Path| panic!("the model held is reused"),
        )
        .expect("same model");
        load_into(
            &mut held,
            "cohere-transcribe-2-nano",
            Path::new("c"),
            loader(Arc::clone(&alive)),
        )
        .expect("second");
        assert_eq!(alive.load(Ordering::SeqCst), 1);
        assert_eq!(
            held.as_ref().map(|l| l.id.as_str()),
            Some("cohere-transcribe-2-nano")
        );
    }

    #[test]
    fn a_panic_holding_the_model_lets_it_go_and_frees_the_slot() {
        let alive = Arc::new(AtomicUsize::new(1));
        let held = Arc::new(Mutex::new(Some(Loaded {
            id: "cohere-transcribe-2-nano".to_string(),
            model: Box::new(StandIn {
                alive: Arc::clone(&alive),
            }),
            last_used: Instant::now(),
        })));
        let poisoner = Arc::clone(&held);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().expect("lock");
            panic!("a transcription panicked");
        })
        .join();
        assert!(held.is_poisoned());

        assert!(lock(&held).is_none(), "the half-used model is not reused");
        assert_eq!(alive.load(Ordering::SeqCst), 0);
        assert!(!held.is_poisoned(), "later dictations get the slot back");
    }
}
