//! Single-slot worker loop for `flashrail-dictation.exe`.
//!
//! Holds at most one loaded speech model (`CohereNano` or `Parakeet`), drops
//! any previous model before loading a new one, logs diagnostics only to
//! stderr, and exits cleanly on `Quit` or stdin EOF.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::time::Instant;

use crate::protocol::{read_request, write_response, Request, Response, WorkerEngine};

/// A speech model loaded inside the worker process.
pub trait SpeechModel: Send {
    fn transcribe(&mut self, samples: &[f32], language: Option<&str>) -> Result<String, String>;
}

struct Loaded {
    id: String,
    model: Box<dyn SpeechModel>,
}

/// Runs the worker loop on standard input and output.
pub fn run_stdio() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = BufReader::new(stdin.lock());
    let writer = BufWriter::new(stdout.lock());
    serve(reader, writer, load_real);
}

fn load_real(engine: WorkerEngine, _id: &str, dir: &Path) -> Result<Box<dyn SpeechModel>, String> {
    match engine {
        WorkerEngine::Cohere => Ok(Box::new(crate::cohere::CohereNano::load(dir)?)),
        WorkerEngine::Parakeet => crate::parakeet::load(dir),
    }
}

/// Serves framed requests from `reader` onto `writer` until `Quit` or EOF.
pub fn serve<R, W, F>(mut reader: R, mut writer: W, mut loader: F)
where
    R: Read,
    W: Write,
    F: FnMut(WorkerEngine, &str, &Path) -> Result<Box<dyn SpeechModel>, String>,
{
    let mut slot: Option<Loaded> = None;

    loop {
        let next = match read_request(&mut reader) {
            Ok(Some(item)) => item,
            Ok(None) => break,
            Err(err) => {
                eprintln!("[flashrail-dictation] protocol read failed: {err}");
                break;
            }
        };

        let (request, samples) = next;
        match request {
            Request::Quit => {
                let _ = write_response(&mut writer, &Response::ok(None, None));
                break;
            }
            Request::Preload { engine, id, dir } => {
                let response = match ensure_loaded(&mut slot, engine, &id, Path::new(&dir), &mut loader) {
                    Ok((_, loaded_ms)) => Response::ok(None, loaded_ms),
                    Err(err) => Response::err(err),
                };
                if let Err(err) = write_response(&mut writer, &response) {
                    eprintln!("[flashrail-dictation] protocol write failed: {err}");
                    break;
                }
            }
            Request::Transcribe {
                engine,
                id,
                dir,
                language,
                ..
            } => {
                let response = match ensure_loaded(&mut slot, engine, &id, Path::new(&dir), &mut loader) {
                    Ok((loaded, loaded_ms)) => {
                        match loaded.model.transcribe(&samples, language.as_deref()) {
                            Ok(text) => Response::ok(Some(text.trim().to_string()), loaded_ms),
                            Err(err) => Response::err(err),
                        }
                    }
                    Err(err) => Response::err(err),
                };
                if let Err(err) = write_response(&mut writer, &response) {
                    eprintln!("[flashrail-dictation] protocol write failed: {err}");
                    break;
                }
            }
        }
    }
}

fn ensure_loaded<'a, F>(
    slot: &'a mut Option<Loaded>,
    engine: WorkerEngine,
    id: &str,
    dir: &Path,
    loader: &mut F,
) -> Result<(&'a mut Loaded, Option<u64>), String>
where
    F: FnMut(WorkerEngine, &str, &Path) -> Result<Box<dyn SpeechModel>, String>,
{
    if slot.as_ref().is_some_and(|loaded| loaded.id == id) {
        return Ok((slot.as_mut().expect("checked above"), None));
    }
    // Always release the previous model before loading a new one so two models
    // are never resident simultaneously.
    *slot = None;
    let started = Instant::now();
    let model = loader(engine, id, dir)?;
    let loaded_ms = started.elapsed().as_millis() as u64;
    let loaded = slot.insert(Loaded {
        id: id.to_string(),
        model,
    });
    Ok((loaded, Some(loaded_ms)))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;
    use crate::protocol::{read_response, write_request};

    struct FakeModel {
        id: String,
        alive: Arc<AtomicUsize>,
    }

    impl SpeechModel for FakeModel {
        fn transcribe(&mut self, samples: &[f32], language: Option<&str>) -> Result<String, String> {
            Ok(format!(
                " {}:{}:{} ",
                self.id,
                samples.len(),
                language.unwrap_or("auto")
            ))
        }
    }

    impl Drop for FakeModel {
        fn drop(&mut self) {
            self.alive.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn worker_replaces_slot_drops_previous_first_and_exits_on_quit() {
        let alive = Arc::new(AtomicUsize::new(0));
        let loads = Arc::new(AtomicUsize::new(0));

        let mut input = Vec::new();
        write_request(
            &mut input,
            &Request::Preload {
                engine: WorkerEngine::Cohere,
                id: "cohere-transcribe-2-nano".to_string(),
                dir: "nano".to_string(),
            },
            &[],
        )
        .unwrap();
        write_request(
            &mut input,
            &Request::Transcribe {
                engine: WorkerEngine::Cohere,
                id: "cohere-transcribe-2-nano".to_string(),
                dir: "nano".to_string(),
                language: Some("en".to_string()),
                samples: 3,
            },
            &[0.1, 0.2, 0.3],
        )
        .unwrap();
        write_request(
            &mut input,
            &Request::Transcribe {
                engine: WorkerEngine::Parakeet,
                id: "parakeet-v3".to_string(),
                dir: "parakeet".to_string(),
                language: None,
                samples: 2,
            },
            &[0.5, -0.5],
        )
        .unwrap();
        write_request(&mut input, &Request::Quit, &[]).unwrap();

        let mut output = Vec::new();
        let alive_ref = Arc::clone(&alive);
        let loads_ref = Arc::clone(&loads);
        serve(Cursor::new(input), &mut output, move |_engine, id, _dir| {
            assert_eq!(
                alive_ref.load(Ordering::SeqCst),
                0,
                "previous model must be dropped before loading a replacement"
            );
            alive_ref.fetch_add(1, Ordering::SeqCst);
            loads_ref.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FakeModel {
                id: id.to_string(),
                alive: Arc::clone(&alive_ref),
            }))
        });

        assert_eq!(alive.load(Ordering::SeqCst), 0, "model dropped on exit");
        assert_eq!(loads.load(Ordering::SeqCst), 2, "same model reused without reload");

        let mut reader = Cursor::new(output);
        let r1 = read_response(&mut reader).unwrap();
        assert!(r1.ok && r1.text.is_none() && r1.loaded_ms.is_some());

        let r2 = read_response(&mut reader).unwrap();
        assert!(r2.ok);
        assert_eq!(r2.text.as_deref(), Some("cohere-transcribe-2-nano:3:en"));
        assert!(r2.loaded_ms.is_none(), "reused model does not report reload");

        let r3 = read_response(&mut reader).unwrap();
        assert!(r3.ok);
        assert_eq!(r3.text.as_deref(), Some("parakeet-v3:2:auto"));
        assert!(r3.loaded_ms.is_some(), "replacement model reports load");

        let r4 = read_response(&mut reader).unwrap();
        assert!(r4.ok && r4.text.is_none());
    }

    #[test]
    fn worker_exits_cleanly_on_stdin_eof() {
        let alive = Arc::new(AtomicUsize::new(0));
        let mut input = Vec::new();
        write_request(
            &mut input,
            &Request::Preload {
                engine: WorkerEngine::Parakeet,
                id: "parakeet-v3".to_string(),
                dir: "parakeet".to_string(),
            },
            &[],
        )
        .unwrap();

        let mut output = Vec::new();
        let alive_ref = Arc::clone(&alive);
        serve(Cursor::new(input), &mut output, move |_engine, id, _dir| {
            alive_ref.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FakeModel {
                id: id.to_string(),
                alive: Arc::clone(&alive_ref),
            }))
        });

        assert_eq!(alive.load(Ordering::SeqCst), 0, "model dropped on EOF");
        let mut reader = Cursor::new(output);
        let r1 = read_response(&mut reader).unwrap();
        assert!(r1.ok);
        assert!(read_response(&mut reader).is_err(), "no extra frame after EOF");
    }
}
