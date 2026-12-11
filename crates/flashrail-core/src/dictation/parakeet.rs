//! Parakeet, run inside Flashrail rather than beside it.
//!
//! The whisper models are served by a whisper.cpp process over HTTP. Parakeet
//! needs none of that: `transcribe-rs` runs it on ONNX Runtime, linked into
//! the exe, so a transcription is a function call on the samples already in
//! hand. [`crate::dictation::resident`] holds it while it is in use.

use std::path::Path;

use transcribe_rs::onnx::parakeet::{ParakeetModel, ParakeetParams};
use transcribe_rs::onnx::Quantization;

use crate::dictation::error::{DictationError, Result};
use crate::dictation::resident::LocalModel;

struct Parakeet(ParakeetModel);

impl LocalModel for Parakeet {
    fn transcribe(&mut self, samples: &[f32], _language: Option<&str>) -> Result<String> {
        self.0
            .transcribe_with(samples, &ParakeetParams::default())
            .map(|result| result.text)
            .map_err(|err| DictationError::Other(format!("Parakeet could not transcribe: {err}")))
    }
}

/// Loads the int8 export from `dir`, which holds its four files.
pub fn load(dir: &Path) -> Result<Box<dyn LocalModel>> {
    let model = ParakeetModel::load(dir, &Quantization::Int8)
        .map_err(|err| DictationError::Other(format!("Parakeet would not load: {err}")))?;
    Ok(Box::new(Parakeet(model)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loads the real model and transcribes a real clip, in this crate's own
    /// build. `FLASHRAIL_PARAKEET_DIR` is a directory holding the four files and
    /// `FLASHRAIL_PARAKEET_WAV` a 16 kHz mono 16-bit clip.
    #[test]
    #[ignore = "needs the 670 MB model on disk"]
    fn probe_transcribes_a_real_clip() {
        let dir = std::env::var("FLASHRAIL_PARAKEET_DIR").expect("FLASHRAIL_PARAKEET_DIR");
        let wav = std::env::var("FLASHRAIL_PARAKEET_WAV").expect("FLASHRAIL_PARAKEET_WAV");
        let samples = transcribe_rs::audio::read_wav_samples(Path::new(&wav)).unwrap();

        let mut model = load(Path::new(&dir)).unwrap();
        let started = std::time::Instant::now();
        let text = model.transcribe(&samples, None).unwrap();
        println!(
            "{:.1} s of audio in {:?}: {text}",
            samples.len() as f64 / 16_000.0,
            started.elapsed()
        );
        assert!(text.split_whitespace().count() > 10, "{text}");
    }
}
