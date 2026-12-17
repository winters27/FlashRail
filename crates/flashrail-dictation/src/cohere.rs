//! Cohere Transcribe 2 Nano, run inside `flashrail-dictation.exe` on ONNX Runtime.
//!
//! The ONNX export is the Transformers.js one: an encoder that takes NeMo-style
//! log-mel features and a merged decoder with a per-layer key/value cache, decoded
//! greedily. `transcribe-rs` only drives the v1 export, so the three pieces it
//! would have supplied live here: the features (a port of Transformers.js's
//! `ParakeetFeatureExtractor`, which Cohere's extractor extends, without its 1e-5
//! dither, which stays under the log guard), the split of long audio, and the
//! tokenizer's decode. The prompt follows the processor rather than the chat
//! template: it starts with the decoder start token `▁`, which the template omits.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use ndarray::{Array2, ArrayD, Axis, IxDyn};
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Value};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use transcribe_rs::decode::GreedyDecoder;

use crate::worker::SpeechModel;

type Result<T> = std::result::Result<T, String>;

pub const SAMPLE_RATE: usize = 16_000;
const N_FFT: usize = 512;
const WINDOW: usize = 400;
const HOP: usize = 160;
const MELS: usize = 128;
const BINS: usize = N_FFT / 2 + 1;
const PREEMPHASIS: f64 = 0.97;
/// 2^-24, added before the log so silence reads as a finite floor.
const LOG_GUARD: f64 = 5.960_464_477_539_063e-8;
const NORM_EPSILON: f64 = 1e-5;

/// Longest clip the model takes at once, and the stretch at its end searched for a quiet cut.
const MAX_CLIP: usize = 35 * SAMPLE_RATE;
const CUT_SEARCH: usize = 5 * SAMPLE_RATE;
const QUIET_WINDOW: usize = SAMPLE_RATE / 10;
/// Shorter than this, a clip holds no word worth decoding.
const SHORTEST_CLIP: usize = SAMPLE_RATE / 10;
/// Shorter than this, auto-detect misreads a word or two as another language
/// (Cohere's model card: +2.29 points on clips under 3 s), so the Windows display
/// language stands in for it.
const SHORT_CLIP: usize = 4 * SAMPLE_RATE;

const MAX_NEW_TOKENS: usize = 448;
const HEAD_DIM: usize = 128;

/// The languages Nano has a prompt token for; anything else is left for it to detect.
pub const LANGUAGES: [&str; 14] = [
    "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh",
];

/// The files of the export, flat in the model's directory.
pub const ENCODER: &str = "encoder_model_q4.onnx";
pub const DECODER: &str = "decoder_model_merged_q4.onnx";
pub const TOKENIZER: &str = "tokenizer.json";

/// How the transcript is written: as spoken, or with fillers and false starts left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Verbatim,
    Clean,
}

impl Mode {
    fn token(self) -> &'static str {
        match self {
            Self::Verbatim => "<|verbatim|>",
            Self::Clean => "<|clean|>",
        }
    }
}

/// The mode dictation asks for: clean, which drops "um", "uh" and stutters and,
/// on clips without them, wrote the same words as verbatim.
pub const MODE: Mode = Mode::Clean;

/// The language token for a clip of `samples` samples: the setting when Nano has
/// it; for a short clip with no setting, the Windows display language when Nano
/// has that; otherwise none, so Nano detects it.
pub fn prompt_language<'a>(
    setting: Option<&'a str>,
    samples: usize,
    display: Option<&'a str>,
) -> Option<&'a str> {
    let known = |code: &&str| LANGUAGES.contains(code);
    match setting {
        Some(code) => Some(code).filter(known),
        None if samples < SHORT_CLIP => display.filter(known),
        None => None,
    }
}

/// The Windows display language as an ISO 639-1 code, for the languages Nano knows.
#[cfg(windows)]
pub fn display_language() -> Option<&'static str> {
    // SAFETY: takes no arguments and only reads the user's language setting.
    let primary = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3ff;
    Some(match primary {
        0x01 => "ar",
        0x04 => "zh",
        0x07 => "de",
        0x08 => "el",
        0x09 => "en",
        0x0a => "es",
        0x0c => "fr",
        0x10 => "it",
        0x11 => "ja",
        0x12 => "ko",
        0x13 => "nl",
        0x15 => "pl",
        0x16 => "pt",
        0x2a => "vi",
        _ => return None,
    })
}

#[cfg(not(windows))]
pub fn display_language() -> Option<&'static str> {
    None
}

/// What the features are computed with, built once per load.
pub struct Features {
    window: Vec<f64>,
    filters: Vec<[f64; BINS]>,
    fft: Arc<dyn Fft<f64>>,
}

impl Default for Features {
    fn default() -> Self {
        Self::new()
    }
}

impl Features {
    pub fn new() -> Self {
        Self {
            window: hann_window(),
            filters: mel_filters(),
            fft: FftPlanner::<f64>::new().plan_fft_forward(N_FFT),
        }
    }

    /// Log-mel features of 16 kHz mono `samples`, `[frames, 128]`, normalised per mel
    /// bin over the frames that hold audio. Frames past the audio stay zero.
    pub fn of(&self, samples: &[f32]) -> Array2<f32> {
        let mut wave: Vec<f64> = samples.iter().map(|&s| f64::from(s)).collect();
        for j in (1..wave.len()).rev() {
            wave[j] -= PREEMPHASIS * wave[j - 1];
        }
        let pad = N_FFT / 2;
        let mut padded = vec![0.0f64; wave.len() + 2 * pad];
        padded[pad..pad + wave.len()].copy_from_slice(&wave);

        let frames = 1 + (padded.len() - N_FFT) / HOP;
        let valid = samples.len() / HOP;

        let mut logs = vec![[0.0f64; MELS]; valid];
        let mut buffer = vec![Complex::new(0.0, 0.0); N_FFT];
        let mut power = [0.0f64; BINS];
        for (frame, row) in logs.iter_mut().enumerate() {
            let start = frame * HOP;
            for (j, slot) in buffer.iter_mut().enumerate() {
                *slot = Complex::new(padded[start + j] * self.window[j], 0.0);
            }
            self.fft.process(&mut buffer);
            for (bin, value) in power.iter_mut().enumerate() {
                *value = buffer[bin].norm_sqr();
            }
            for (out, filter) in row.iter_mut().zip(&self.filters) {
                let energy: f64 = filter.iter().zip(&power).map(|(w, p)| w * p).sum();
                *out = (energy + LOG_GUARD).ln();
            }
        }

        let mut out = Array2::<f32>::zeros((frames, MELS));
        let divisor = valid.saturating_sub(1).max(1) as f64;
        for mel in 0..MELS {
            let (sum, sum_sq) = logs.iter().fold((0.0, 0.0), |(s, q), row| {
                (s + row[mel], q + row[mel] * row[mel])
            });
            let mean = sum / valid.max(1) as f64;
            let variance = ((sum_sq - valid as f64 * mean * mean) / divisor).max(0.0);
            let scale = 1.0 / (variance.sqrt() + NORM_EPSILON);
            for (frame, row) in logs.iter().enumerate() {
                out[[frame, mel]] = ((row[mel] - mean) * scale) as f32;
            }
        }
        out
    }
}

/// A symmetric 400-point Hann window centred in the 512-point frame.
fn hann_window() -> Vec<f64> {
    let mut out = vec![0.0; N_FFT];
    let offset = (N_FFT - WINDOW) / 2;
    let step = 2.0 * std::f64::consts::PI / (WINDOW - 1) as f64;
    for i in 0..WINDOW {
        out[offset + i] = 0.5 - 0.5 * (i as f64 * step).cos();
    }
    out
}

/// 128 Slaney-scale triangular filters over 0 to 8 kHz, Slaney-normalised.
fn mel_filters() -> Vec<[f64; BINS]> {
    let top = hz_to_mel(SAMPLE_RATE as f64 / 2.0);
    let edges: Vec<f64> = (0..MELS + 2)
        .map(|i| mel_to_hz(top * i as f64 / (MELS + 1) as f64))
        .collect();
    let bin_width = (SAMPLE_RATE / 2) as f64 / (BINS - 1) as f64;
    (0..MELS)
        .map(|m| {
            let (low, centre, high) = (edges[m], edges[m + 1], edges[m + 2]);
            let norm = 2.0 / (high - low);
            let mut filter = [0.0; BINS];
            for (bin, weight) in filter.iter_mut().enumerate() {
                let hz = bin as f64 * bin_width;
                let down = (hz - low) / (centre - low);
                let up = (high - hz) / (high - centre);
                *weight = down.min(up).max(0.0) * norm;
            }
            filter
        })
        .collect()
}

fn hz_to_mel(hz: f64) -> f64 {
    if hz >= 1000.0 {
        15.0 + (hz / 1000.0).ln() * 27.0 / 6.4f64.ln()
    } else {
        3.0 * hz / 200.0
    }
}

fn mel_to_hz(mel: f64) -> f64 {
    if mel >= 15.0 {
        1000.0 * (6.4f64.ln() / 27.0 * (mel - 15.0)).exp()
    } else {
        200.0 * mel / 3.0
    }
}

/// `samples` cut into clips of at most 35 s, each cut at the quietest tenth of a
/// second in the last 5 s before the limit, so a cut rarely lands inside a word.
pub fn split(samples: &[f32]) -> Vec<&[f32]> {
    let mut clips = Vec::new();
    let mut at = 0;
    while at < samples.len() {
        if samples.len() - at <= MAX_CLIP {
            clips.push(&samples[at..]);
            break;
        }
        let limit = at + MAX_CLIP;
        let cut = quietest(samples, limit - CUT_SEARCH, limit).clamp(at + 1, samples.len());
        clips.push(&samples[at..cut]);
        at = cut;
    }
    clips
}

fn quietest(samples: &[f32], start: usize, end: usize) -> usize {
    if end - start <= QUIET_WINDOW {
        return (start + end) / 2;
    }
    let mut best = (f64::INFINITY, start);
    let mut at = start;
    while at + QUIET_WINDOW <= end {
        let energy = samples[at..at + QUIET_WINDOW]
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>();
        if energy < best.0 {
            best = (energy, at);
        }
        at += QUIET_WINDOW;
    }
    best.1
}

/// The pieces of `tokenizer.json` decoding needs: each id's text, which ids are
/// control tokens, and the decoder start token.
pub struct Tokens {
    pieces: Vec<String>,
    special: Vec<bool>,
    ids: HashMap<String, i64>,
    start: i64,
}

#[derive(serde::Deserialize)]
struct TokenizerFile {
    model: TokenizerModel,
    added_tokens: Vec<AddedToken>,
}

#[derive(serde::Deserialize)]
struct TokenizerModel {
    vocab: HashMap<String, usize>,
}

#[derive(serde::Deserialize)]
struct AddedToken {
    id: usize,
    content: String,
    special: bool,
}

/// The decoder start token, the word-boundary piece the processor puts before every prompt.
const START_PIECE: &str = "\u{2581}";

impl Tokens {
    pub fn parse(json: &str) -> Result<Self> {
        let file: TokenizerFile = serde_json::from_str(json)
            .map_err(|err| format!("Nano's tokenizer would not read: {err}"))?;
        let start = file
            .model
            .vocab
            .get(START_PIECE)
            .copied()
            .ok_or_else(|| "Nano's tokenizer has no decoder start token".to_string())?
            as i64;
        let size = file
            .model
            .vocab
            .values()
            .chain(file.added_tokens.iter().map(|t| &t.id))
            .max()
            .map_or(0, |max| max + 1);
        let mut pieces = vec![String::new(); size];
        let mut special = vec![false; size];
        for (piece, id) in file.model.vocab {
            pieces[id] = piece;
        }
        let mut ids = HashMap::new();
        for token in file.added_tokens {
            special[token.id] = token.special;
            ids.insert(token.content.clone(), token.id as i64);
            pieces[token.id] = token.content;
        }
        Ok(Self {
            pieces,
            special,
            ids,
            start,
        })
    }

    /// The id of control token `token`, such as `<|en|>`.
    pub fn control(&self, token: &str) -> Result<i64> {
        self.ids
            .get(token)
            .copied()
            .ok_or_else(|| format!("Nano's tokenizer has no {token}"))
    }

    /// The decoder's prompt: the start token, then context, transcript, punctuation,
    /// `mode` and `language` (`None` to detect it).
    pub fn prompt(&self, mode: Mode, language: Option<&str>) -> Result<Vec<i64>> {
        let language = language.map_or("<|unklang|>".to_string(), |code| format!("<|{code}|>"));
        Ok(vec![
            self.start,
            self.control("<|startofcontext|>")?,
            self.control("<|startoftranscript|>")?,
            self.control("<|pnc|>")?,
            self.control(mode.token())?,
            self.control(&language)?,
        ])
    }

    /// Text for `ids`: control tokens dropped, `▁` as a space, runs of `<0xNN>`
    /// pieces joined into the UTF-8 they spell.
    pub fn decode(&self, ids: &[i64]) -> String {
        let mut bytes = Vec::new();
        for &id in ids {
            let Some(piece) = usize::try_from(id).ok().and_then(|id| {
                (!self.special.get(id).copied().unwrap_or(true)).then(|| &self.pieces[id])
            }) else {
                continue;
            };
            match byte_of(piece) {
                Some(byte) => bytes.push(byte),
                None => bytes.extend(piece.replace(START_PIECE, " ").as_bytes()),
            }
        }
        String::from_utf8_lossy(&bytes).trim().to_string()
    }
}

fn byte_of(piece: &str) -> Option<u8> {
    let hex = piece.strip_prefix("<0x")?.strip_suffix('>')?;
    (hex.len() == 2).then(|| u8::from_str_radix(hex, 16).ok())?
}

/// Nano loaded: its two sessions, its tokenizer and its feature extractor.
pub struct CohereNano {
    encoder: Session,
    decoder: Session,
    tokens: Tokens,
    features: Features,
    self_caches: Vec<Cache>,
    cross_caches: Vec<Cache>,
}

/// One past key/value input of the decoder and the output that replaces it.
struct Cache {
    input: String,
    output: String,
    heads: usize,
}

impl CohereNano {
    /// Loads the export from `dir`, which holds [`ENCODER`], [`DECODER`] (each with its
    /// `_data` file beside it) and [`TOKENIZER`].
    pub fn load(dir: &Path) -> Result<Self> {
        let session = |file: &str| {
            transcribe_rs::onnx::session::create_session(&dir.join(file))
                .map_err(|err| format!("Nano would not load {file}: {err}"))
        };
        let encoder = session(ENCODER)?;
        let decoder = session(DECODER)?;
        let tokenizer_json = std::fs::read_to_string(dir.join(TOKENIZER))
            .map_err(|err| format!("Nano's tokenizer would not read: {err}"))?;
        let tokens = Tokens::parse(&tokenizer_json)?;

        let mut self_caches = Vec::new();
        let mut cross_caches = Vec::new();
        for input in decoder.inputs() {
            let name = input.name();
            let Some(rest) = name.strip_prefix("past_key_values.") else {
                continue;
            };
            let heads = input
                .dtype()
                .tensor_shape()
                .and_then(|shape| shape.get(1).copied())
                .and_then(|heads| usize::try_from(heads).ok())
                .ok_or_else(|| format!("Nano's {name} has no head count"))?;
            let cache = Cache {
                input: name.to_string(),
                output: format!("present.{rest}"),
                heads,
            };
            if rest.contains(".encoder.") {
                cross_caches.push(cache);
            } else {
                self_caches.push(cache);
            }
        }
        if self_caches.is_empty() || self_caches.len() != cross_caches.len() {
            return Err(
                "Nano's decoder does not take one key/value cache per layer".to_string(),
            );
        }

        Ok(Self {
            encoder,
            decoder,
            tokens,
            features: Features::new(),
            self_caches,
            cross_caches,
        })
    }

    /// Transcribes 16 kHz mono `samples` in `mode`. `language` is the dictation
    /// setting, `None` for auto-detect.
    pub fn transcribe_as(
        &mut self,
        samples: &[f32],
        language: Option<&str>,
        mode: Mode,
    ) -> Result<String> {
        let display = display_language();
        let mut parts = Vec::new();
        let mut joiner = " ";
        for clip in split(samples) {
            let language = prompt_language(language, clip.len(), display);
            if matches!(language, Some("zh" | "ja")) {
                joiner = "";
            }
            let prompt = self.tokens.prompt(mode, language)?;
            let text = self.clip(clip, &prompt)?;
            if !text.is_empty() {
                parts.push(text);
            }
        }
        Ok(parts.join(joiner))
    }

    fn clip(&mut self, samples: &[f32], prompt: &[i64]) -> Result<String> {
        if samples.len() < SHORTEST_CLIP {
            return Ok(String::new());
        }
        let input = self.features.of(samples).insert_axis(Axis(0));
        let hidden = {
            let mut outputs = self
                .encoder
                .run(vec![(
                    Cow::Borrowed("input_features"),
                    SessionInputValue::from(Value::from_array(input).map_err(inference)?),
                )])
                .map_err(inference)?;
            outputs
                .remove("last_hidden_state")
                .ok_or_else(|| inference("no last_hidden_state"))?
        };

        let empty = |heads: usize| -> Result<DynValue> {
            Ok(
                Value::from_array(ArrayD::<f32>::zeros(IxDyn(&[1, heads, 0, HEAD_DIM])))
                    .map_err(inference)?
                    .into_dyn(),
            )
        };
        let mut self_past = self
            .self_caches
            .iter()
            .map(|cache| empty(cache.heads))
            .collect::<Result<Vec<_>>>()?;
        let mut cross_past = self
            .cross_caches
            .iter()
            .map(|cache| empty(cache.heads))
            .collect::<Result<Vec<_>>>()?;

        let eos = self.tokens.control("<|endoftext|>")?;
        let mut greedy = GreedyDecoder::new(eos);
        let mut ids = prompt.to_vec();
        let mut emitted = Vec::new();
        for step in 0..MAX_NEW_TOKENS {
            let tokens = Array2::from_shape_vec((1, ids.len()), ids).map_err(inference)?;
            let mut inputs: Vec<(Cow<str>, SessionInputValue)> = vec![
                (
                    Cow::Borrowed("input_ids"),
                    SessionInputValue::from(Value::from_array(tokens).map_err(inference)?),
                ),
                (
                    Cow::Borrowed("encoder_hidden_states"),
                    SessionInputValue::from(&hidden),
                ),
            ];
            for (cache, value) in self.self_caches.iter().zip(self_past.drain(..)) {
                inputs.push((
                    Cow::Borrowed(cache.input.as_str()),
                    SessionInputValue::from(value),
                ));
            }
            for (cache, value) in self.cross_caches.iter().zip(&cross_past) {
                inputs.push((
                    Cow::Borrowed(cache.input.as_str()),
                    SessionInputValue::from(value),
                ));
            }

            let mut outputs = self.decoder.run(inputs).map_err(inference)?;
            let last_logits = {
                let logits = outputs
                    .get("logits")
                    .ok_or_else(|| inference("no logits"))?
                    .try_extract_array::<f32>()
                    .map_err(inference)?;
                let last = logits.shape()[1].saturating_sub(1);
                logits
                    .index_axis(Axis(0), 0)
                    .index_axis(Axis(0), last)
                    .iter()
                    .copied()
                    .collect::<Vec<f32>>()
            };
            for cache in &self.self_caches {
                self_past.push(
                    outputs
                        .remove(cache.output.as_str())
                        .ok_or_else(|| inference(&cache.output))?,
                );
            }
            if step == 0 {
                let fresh = self
                    .cross_caches
                    .iter()
                    .map(|cache| {
                        outputs
                            .remove(cache.output.as_str())
                            .ok_or_else(|| inference(&cache.output))
                    })
                    .collect::<Result<Vec<_>>>()?;
                drop(outputs);
                cross_past = fresh;
            }

            let Some(next) = greedy.next_token(&last_logits) else {
                break;
            };
            emitted.push(next);
            ids = vec![next];
        }
        Ok(self.tokens.decode(&emitted))
    }
}

impl SpeechModel for CohereNano {
    fn transcribe(&mut self, samples: &[f32], language: Option<&str>) -> Result<String> {
        self.transcribe_as(samples, language, MODE)
    }
}

fn inference(err: impl std::fmt::Display) -> String {
    format!("Nano could not transcribe: {err}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Golden {
        samples: usize,
        frames: usize,
        valid: usize,
        values: Vec<f32>,
    }

    fn golden_signal(len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| {
                if i < 1_000 {
                    return 0.0;
                }
                let t = i as f64 / SAMPLE_RATE as f64;
                let tau = 2.0 * std::f64::consts::PI;
                (0.3 * (tau * 440.0 * t).sin()
                    + 0.2 * (tau * 1234.5 * t).sin()
                    + 0.1 * (tau * (200.0 + 1500.0 * t) * t).sin()) as f32
            })
            .collect()
    }

    /// Every value against Transformers.js's own window, Slaney filter bank and
    /// normalisation over a plain DFT, on the same signal.
    #[test]
    fn features_match_the_transformers_js_extractor() {
        let golden: Golden = serde_json::from_str(include_str!(
            "../../flashrail-core/tests/fixtures/cohere_nano_features.json"
        ))
        .expect("golden");
        let ours = Features::new().of(&golden_signal(golden.samples));
        assert_eq!(ours.dim(), (golden.frames, MELS));
        assert_eq!(golden.valid, golden.samples / HOP);
        assert_eq!(golden.values.len(), golden.frames * MELS);
        let worst = ours
            .iter()
            .zip(&golden.values)
            .map(|(ours, want)| (ours - want).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "features differ by up to {worst}");
    }

    #[test]
    fn short_audio_is_one_clip_and_long_audio_is_cut_in_its_quiet_gap() {
        let short = vec![0.5f32; MAX_CLIP];
        assert_eq!(split(&short).len(), 1);

        let mut long = vec![0.5f32; MAX_CLIP + 20 * SAMPLE_RATE];
        let gap = MAX_CLIP - 2 * SAMPLE_RATE;
        long[gap..gap + QUIET_WINDOW * 3].fill(0.0);
        let clips = split(&long);
        assert_eq!(clips.len(), 2);
        assert!(
            (gap..gap + QUIET_WINDOW * 3).contains(&clips[0].len()),
            "cut at {} rather than in the gap at {gap}",
            clips[0].len()
        );
        assert_eq!(clips.iter().map(|c| c.len()).sum::<usize>(), long.len());
        assert!(clips.iter().all(|c| c.len() <= MAX_CLIP));
    }

    fn tiny_tokenizer() -> Tokens {
        Tokens::parse(
            r#"{"model":{"vocab":{"<|endoftext|>":0,"<|startofcontext|>":1,"<|startoftranscript|>":2,
                "<|pnc|>":3,"<|verbatim|>":4,"<|en|>":5,"<|unklang|>":6,"▁":7,
                "<0xC3>":8,"<0xA9>":9,"▁caf":10,"▁ok":11,".":12}},
               "added_tokens":[
                {"id":0,"content":"<|endoftext|>","special":true},
                {"id":1,"content":"<|startofcontext|>","special":true},
                {"id":2,"content":"<|startoftranscript|>","special":true},
                {"id":3,"content":"<|pnc|>","special":true},
                {"id":4,"content":"<|verbatim|>","special":true},
                {"id":5,"content":"<|en|>","special":true},
                {"id":6,"content":"<|unklang|>","special":true}]}"#,
        )
        .expect("tokenizer")
    }

    #[test]
    fn decoding_drops_control_tokens_and_joins_bytes_and_pieces() {
        let tokens = tiny_tokenizer();
        assert_eq!(tokens.control("<|endoftext|>").expect("control"), 0);
        assert_eq!(tokens.decode(&[7, 10, 8, 9, 11, 12, 0]), "café ok.");
        assert!(tokens.control("<|xx|>").is_err());
    }

    #[test]
    fn the_prompt_starts_with_the_decoder_start_token() {
        let tokens = tiny_tokenizer();
        assert_eq!(
            tokens.prompt(Mode::Verbatim, Some("en")).expect("prompt"),
            vec![7, 1, 2, 3, 4, 5]
        );
        assert_eq!(
            tokens.prompt(Mode::Verbatim, None).expect("prompt").last(),
            Some(&6)
        );
    }

    #[test]
    fn a_short_clip_with_no_language_set_uses_the_display_language() {
        let second = SAMPLE_RATE;
        assert_eq!(prompt_language(Some("de"), second, Some("en")), Some("de"));
        assert_eq!(prompt_language(Some("ru"), second, Some("en")), None);
        assert_eq!(prompt_language(None, 2 * second, Some("en")), Some("en"));
        assert_eq!(prompt_language(None, 2 * second, Some("ru")), None);
        assert_eq!(prompt_language(None, 2 * second, None), None);
        assert_eq!(prompt_language(None, 10 * second, Some("en")), None);
    }

    /// Loads the real export and transcribes a real clip. `FLASHRAIL_NANO_DIR` holds the
    /// five files flat, `FLASHRAIL_NANO_WAV` is a 16 kHz mono 16-bit clip,
    /// `FLASHRAIL_NANO_MODE=clean` asks for the clean transcript and
    /// `FLASHRAIL_NANO_AUTO=1` leaves the language to the model.
    #[test]
    #[ignore = "needs the 520 MB model on disk"]
    fn probe_transcribes_a_real_clip() {
        let dir = std::env::var("FLASHRAIL_NANO_DIR").expect("FLASHRAIL_NANO_DIR");
        let wav = std::env::var("FLASHRAIL_NANO_WAV").expect("FLASHRAIL_NANO_WAV");
        let mode = match std::env::var("FLASHRAIL_NANO_MODE").as_deref() {
            Ok("clean") => Mode::Clean,
            _ => Mode::Verbatim,
        };
        let language = std::env::var("FLASHRAIL_NANO_AUTO")
            .is_err()
            .then_some("en");
        let samples = transcribe_rs::audio::read_wav_samples(Path::new(&wav)).expect("wav");
        let mut model = CohereNano::load(Path::new(&dir)).expect("load");
        let started = std::time::Instant::now();
        let text = model
            .transcribe_as(&samples, language, mode)
            .expect("transcribe");
        println!(
            "{:.1} s of audio in {:?}: {text}",
            samples.len() as f64 / SAMPLE_RATE as f64,
            started.elapsed()
        );
        assert!(!text.is_empty());
    }
}
