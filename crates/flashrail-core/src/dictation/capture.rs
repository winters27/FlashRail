//! Microphone capture: device discovery, format negotiation, and the pure
//! signal steps that turn whatever the device hands back into the mono clip
//! the rest of the pipeline expects.
//!
//! The device itself is the platform's ([`crate::platform::Platform`]), so
//! no test ever records the room; [`system`] is the half the real platform
//! answers with. An open input stream cannot move between threads, so a
//! recording owns a thread of the register: it opens the device, holds it
//! for the whole recording, and lets go on stop. Everything crossing the
//! thread boundary is the shared sample buffer and the end of the wait.

use crate::core::Core;
use crate::dictation::error::DictationError;
use crate::dictation::models::{AudioInputDevice, CaptureFormat, SupportedRange};
use crate::dictation::resample::TARGET_RATE;
use crate::platform::MicrophoneEnd;
use crate::threads::Writes;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

/// Peak amplitude at or below which a clip counts as silence.
///
/// A blocked microphone on Windows does not fail to open: it opens and
/// delivers frames that are all exactly zero. This threshold sits well above
/// digital silence and dither but far below any real speech.
const SILENCE_PEAK: f32 = 1e-3;

/// Picks the input format to open, given what the device advertises.
///
/// Exact 16 kHz wins outright because it skips resampling entirely. Failing
/// that, the lowest rate above the target beats anything below it, and
/// fewer channels break ties since every extra channel is one more to
/// average away.
pub fn choose_capture_format(
    supported: &[SupportedRange],
    default: CaptureFormat,
) -> CaptureFormat {
    supported
        .iter()
        .map(|range| CaptureFormat {
            sample_rate: range.best_rate_for(TARGET_RATE),
            channels: range.channels,
        })
        .min_by_key(|format| (rate_rank(format.sample_rate), format.channels))
        .unwrap_or(default)
}

/// Sort key placing the target rate first, then rates above it ascending,
/// then rates below it by how far short they fall.
fn rate_rank(rate: u32) -> (u8, u32) {
    match rate.cmp(&TARGET_RATE) {
        std::cmp::Ordering::Equal => (0, 0),
        std::cmp::Ordering::Greater => (1, rate),
        std::cmp::Ordering::Less => (2, TARGET_RATE - rate),
    }
}

/// Averages an interleaved buffer down to one channel.
///
/// A trailing partial frame is dropped rather than averaged: a stream cut
/// mid-frame would otherwise divide a real sample by the full channel count
/// and quietly attenuate it.
pub fn downmix_to_mono(interleaved: &[f32], channels: u16) -> Vec<f32> {
    match channels {
        0 => Vec::new(),
        1 => interleaved.to_vec(),
        channels => {
            let channels = channels as usize;
            interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32)
                .collect()
        }
    }
}

/// Whether a clip carries no audible signal. See [`SILENCE_PEAK`].
pub fn is_silent(samples: &[f32]) -> bool {
    peak_amplitude(samples) <= SILENCE_PEAK
}

fn peak_amplitude(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()))
}

/// How fast the meter rises to a louder sound.
const LEVEL_ATTACK: f32 = 0.6;
/// How fast it falls when the room goes quiet. Deliberately slower than the
/// attack: speech is transient, and a meter that fell as fast as it rose would
/// flicker on every syllable gap instead of reading as a voice.
const LEVEL_RELEASE: f32 = 0.12;

/// Advances the input-level meter by one buffer.
///
/// Exponential attack/release rather than the raw peak, because the raw peak
/// per audio buffer is far too jumpy to look at. Non-finite input is treated
/// as silence: a single NaN would otherwise propagate into every later frame
/// and freeze the meter for the rest of the session.
pub fn smooth_level(previous: f32, peak: f32) -> f32 {
    let peak = if peak.is_finite() {
        peak.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let previous = if previous.is_finite() { previous } else { 0.0 };
    let rate = if peak > previous {
        LEVEL_ATTACK
    } else {
        LEVEL_RELEASE
    };
    (previous + (peak - previous) * rate).clamp(0.0, 1.0)
}

/// Every microphone the platform can record from.
pub fn microphones(core: &Core) -> Result<Vec<AudioInputDevice>, DictationError> {
    core.platform
        .microphones()
        .map_err(|e| DictationError::Other(e.to_string()))
}

/// Where a recording's samples go, from whatever thread the device delivers them on.
#[derive(Clone, Default)]
pub struct Sink {
    buffer: Arc<Mutex<Vec<f32>>>,
    /// Smoothed input level, written here and read by the panel. An atomic
    /// rather than a lock because the device's callback must never wait on
    /// anything but the buffer.
    level: Arc<AtomicU32>,
}

impl Sink {
    /// Appends one buffer of interleaved samples and moves the level toward its peak.
    ///
    /// One pass: store and track the peak, so the meter costs nothing beyond
    /// what capture already does.
    pub fn push(&self, samples: impl IntoIterator<Item = f32>) {
        let samples = samples.into_iter();
        let mut peak = 0.0f32;
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.reserve(samples.size_hint().0);
            for value in samples {
                peak = peak.max(value.abs());
                buffer.push(value);
            }
        }
        let previous = f32::from_bits(self.level.load(Ordering::Relaxed));
        self.level
            .store(smooth_level(previous, peak).to_bits(), Ordering::Relaxed);
    }
}

/// The end of a recording's wait, called by whichever of the session and a quit comes first.
#[derive(Clone, Default)]
struct Ending(Arc<Mutex<Option<MicrophoneEnd>>>);

impl Ending {
    fn set(&self, end: MicrophoneEnd) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(end);
        }
    }

    fn end(&self) {
        let end = self.0.lock().ok().and_then(|mut slot| slot.take());
        if let Some(end) = end {
            end();
        }
    }
}

/// Audio captured from a single recording, already mixed to mono but still
/// at whatever rate the device negotiated.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedClip {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// A recording in progress. Dropping it without calling [`stop`] ends the
/// recording and discards the audio.
///
/// [`stop`]: CaptureSession::stop
pub struct CaptureSession {
    ending: Ending,
    /// Disconnects when the recording thread has let the device go.
    finished: mpsc::Receiver<()>,
    sink: Sink,
    format: CaptureFormat,
}

/// The recording thread's name.
const RECORDER: &str = "flashrail-microphone";

impl CaptureSession {
    /// Opens `device_id` (or the default microphone) through the core's
    /// platform and starts recording, on a thread of the core's register
    /// that a quit ends.
    pub fn start(core: &Core, device_id: Option<&str>) -> Result<Self, DictationError> {
        let sink = Sink::default();
        let ending = Ending::default();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (finished_tx, finished) = mpsc::channel::<()>();

        let platform = Arc::clone(&core.platform);
        let device = device_id.map(str::to_string);
        let (thread_sink, thread_ending) = (sink.clone(), ending.clone());
        core.threads
            .spawn(RECORDER, Writes::No, move |stop| {
                // Dropped as the thread ends, however it ends.
                let _finished = finished_tx;
                let opened = ready_tx.clone();
                let recorded = platform.record_microphone(
                    device.as_deref(),
                    thread_sink,
                    &mut |format, end| {
                        thread_ending.set(end);
                        let quit = thread_ending.clone();
                        stop.on_raise(move || quit.end());
                        let _ = opened.send(Ok(format));
                    },
                );
                if let Err(err) = recorded {
                    let _ = ready_tx.send(Err(DictationError::Other(err.to_string())));
                }
            })
            .map_err(|e| DictationError::Other(format!("Could not start recording: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok(format)) => {
                crate::say!(
                    "[dictation] capturing at {} Hz / {} ch; resampling {}",
                    format.sample_rate,
                    format.channels,
                    if format.sample_rate == TARGET_RATE {
                        "not needed"
                    } else {
                        "required"
                    }
                );
                Ok(Self {
                    ending,
                    finished,
                    sink,
                    format,
                })
            }
            Ok(Err(e)) => Err(e),
            // The thread ended without reporting, which only happens if it
            // panicked while opening the device.
            Err(_) => Err(DictationError::Other(
                "Microphone capture thread stopped before it started".to_string(),
            )),
        }
    }

    /// Ends the recording and returns the captured mono audio.
    pub fn stop(self) -> CapturedClip {
        self.ending.end();
        // Every buffer is in once the device has been let go.
        let _ = self.finished.recv();

        let interleaved = match self.sink.buffer.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            // A poisoned lock means the audio callback panicked. The
            // recording is lost, but reporting an empty clip degrades to
            // "nothing was said" rather than taking the app down.
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };

        CapturedClip {
            samples: downmix_to_mono(&interleaved, self.format.channels),
            sample_rate: self.format.sample_rate,
        }
    }

    pub fn format(&self) -> CaptureFormat {
        self.format
    }

    /// Current smoothed input level, 0.0 to 1.0, for the panel's meter.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.sink.level.load(Ordering::Relaxed))
    }

    /// A handle to the level alone, so the meter pump can read it without
    /// holding the lock the session itself lives behind.
    pub fn level_handle(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.sink.level)
    }

    /// A closure yielding the most recent window of mono audio, for the
    /// waveform's transform.
    ///
    /// Returned as a closure over the shared buffer rather than a method,
    /// because the meter runs on its own thread and must not borrow the
    /// session (which the service keeps behind a lock for the whole
    /// recording). Reading the tail of what has already been captured avoids
    /// a second copy on the audio callback's path.
    pub fn window_handle(&self, frames: usize) -> impl Fn() -> Vec<f32> + Send + 'static {
        let buffer = Arc::clone(&self.sink.buffer);
        let channels = self.format.channels;
        // Sized by the caller: the transform's window grows with the device
        // rate, and handing over less would silently zero-pad it.
        let wanted = frames * channels.max(1) as usize;
        move || {
            let Ok(samples) = buffer.lock() else {
                return Vec::new();
            };
            let tail = &samples[samples.len().saturating_sub(wanted)..];
            downmix_to_mono(tail, channels)
        }
    }
}

impl Drop for CaptureSession {
    /// Ends the recording; the samples go with the session.
    fn drop(&mut self) {
        self.ending.end();
    }
}

/// The real microphones, through cpal: what the real platform answers with.
pub mod system {
    use super::{choose_capture_format, Sink};
    use crate::dictation::error::DictationError;
    use crate::dictation::models::{AudioInputDevice, CaptureFormat, SupportedRange};
    use crate::platform::MicrophoneEnd;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SampleFormat, SizedSample};

    /// Every microphone the default host can see.
    pub fn list_input_devices() -> Result<Vec<AudioInputDevice>, DictationError> {
        let host = cpal::default_host();
        let default_id = host.default_input_device().and_then(|d| d.id().ok());

        let devices = host
            .input_devices()
            .map_err(|e| DictationError::Other(format!("Could not enumerate microphones: {e}")))?;

        Ok(devices
            .filter_map(|device| {
                // A device that cannot report an id cannot be selected later, so
                // listing it would only offer the user a dead entry.
                let id = device.id().ok()?;
                let name = device
                    .description()
                    .map(|d| d.name().to_string())
                    .unwrap_or_else(|_| id.to_string());
                Some(AudioInputDevice {
                    is_default: default_id.as_ref() == Some(&id),
                    id: id.to_string(),
                    name,
                })
            })
            .collect())
    }

    /// Records from `device_id` (or the default microphone) on the calling
    /// thread, as `Platform::record_microphone` does.
    ///
    /// The stream is built, played and dropped on this thread, because it
    /// cannot move to another.
    pub fn record(
        device_id: Option<&str>,
        sink: Sink,
        ready: &mut dyn FnMut(CaptureFormat, MicrophoneEnd),
    ) -> Result<(), DictationError> {
        let device = resolve_device(device_id)?;

        let supported: Vec<SupportedRange> = device
            .supported_input_configs()
            .map_err(|e| DictationError::Other(format!("Could not read microphone formats: {e}")))?
            .map(|range| SupportedRange {
                channels: range.channels(),
                min_rate: range.min_sample_rate(),
                max_rate: range.max_sample_rate(),
            })
            .collect();

        let default_config = device
            .default_input_config()
            .map_err(|e| DictationError::Other(format!("Microphone has no default format: {e}")))?;
        let default_format = CaptureFormat {
            sample_rate: default_config.sample_rate(),
            channels: default_config.channels(),
        };

        let format = choose_capture_format(&supported, default_format);
        let sample_format = default_config.sample_format();
        crate::say!("[dictation] the microphone's samples are {sample_format:?}");

        let config = cpal::StreamConfig {
            channels: format.channels,
            sample_rate: format.sample_rate,
            buffer_size: cpal::BufferSize::Default,
        };
        let stream = build_input_stream(&device, &config, sample_format, sink)?;
        stream
            .play()
            .map_err(|e| DictationError::Other(format!("Could not start the microphone: {e}")))?;

        // Block until the end is called, then drop the stream to end the
        // recording.
        let (end, ended) = std::sync::mpsc::channel::<()>();
        ready(
            format,
            Box::new(move || {
                let _ = end.send(());
            }),
        );
        let _ = ended.recv();
        drop(stream);
        Ok(())
    }

    fn resolve_device(device_id: Option<&str>) -> Result<cpal::Device, DictationError> {
        let host = cpal::default_host();
        match device_id {
            Some(id) => {
                let parsed = id.parse::<cpal::DeviceId>().map_err(|e| {
                    DictationError::Validation(format!("Invalid microphone id '{id}': {e}"))
                })?;
                host.device_by_id(&parsed).ok_or_else(|| {
                    DictationError::NotFound(format!("Microphone '{id}' is not connected"))
                })
            }
            None => host
                .default_input_device()
                .ok_or_else(|| DictationError::NotFound("No microphone is available".to_string())),
        }
    }

    fn build_input_stream(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        sample_format: SampleFormat,
        sink: Sink,
    ) -> Result<cpal::Stream, DictationError> {
        match sample_format {
            SampleFormat::F32 => typed_input_stream::<f32>(device, config, sink),
            SampleFormat::I16 => typed_input_stream::<i16>(device, config, sink),
            SampleFormat::I32 => typed_input_stream::<i32>(device, config, sink),
            SampleFormat::I8 => typed_input_stream::<i8>(device, config, sink),
            SampleFormat::U8 => typed_input_stream::<u8>(device, config, sink),
            SampleFormat::U16 => typed_input_stream::<u16>(device, config, sink),
            other => Err(DictationError::Other(format!(
                "Microphone reports the unsupported sample format {other:?}"
            ))),
        }
    }

    fn typed_input_stream<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        sink: Sink,
    ) -> Result<cpal::Stream, DictationError>
    where
        T: SizedSample + Send + 'static,
        f32: FromSample<T>,
    {
        device
            .build_input_stream::<T, _, _>(
                *config,
                move |data: &[T], _| sink.push(data.iter().map(|&sample| f32::from_sample(sample))),
                |e| crate::say!("[dictation] microphone stream error: {e}"),
                None,
            )
            .map_err(|e| DictationError::Other(format!("Could not open the microphone: {e}")))
    }
}

/// Records `length` from the default microphone through [`system`], for the probes that mean to.
#[cfg(test)]
pub(crate) fn record_from_the_default_microphone(length: std::time::Duration) -> CapturedClip {
    let sink = Sink::default();
    let (opened, format) = mpsc::channel();
    let recorder = sink.clone();
    let worker = std::thread::spawn(move || {
        system::record(None, recorder, &mut |format, end| {
            let _ = opened.send((format, end));
        })
    });
    let (format, end) = format.recv().expect("the microphone opens");
    std::thread::sleep(length);
    end();
    worker
        .join()
        .expect("the recording thread")
        .expect("the recording");
    let interleaved = std::mem::take(&mut *sink.buffer.lock().unwrap());
    CapturedClip {
        samples: downmix_to_mono(&interleaved, format.channels),
        sample_rate: format.sample_rate,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::models::{CaptureFormat, SupportedRange};

    fn range(channels: u16, min_rate: u32, max_rate: u32) -> SupportedRange {
        SupportedRange {
            channels,
            min_rate,
            max_rate,
        }
    }

    fn default_format() -> CaptureFormat {
        CaptureFormat {
            sample_rate: 48_000,
            channels: 2,
        }
    }

    // ── format selection ────────────────────────────────────────────────────

    #[test]
    fn prefers_mono_at_the_target_rate_when_the_device_offers_it() {
        // The ideal case: no resampling and no downmixing.
        let supported = [range(2, 44_100, 48_000), range(1, 8_000, 48_000)];

        let chosen = choose_capture_format(&supported, default_format());

        assert_eq!(
            chosen,
            CaptureFormat {
                sample_rate: 16_000,
                channels: 1
            }
        );
    }

    #[test]
    fn prefers_the_fewest_channels_at_the_target_rate() {
        let supported = [range(4, 16_000, 16_000), range(2, 16_000, 16_000)];

        let chosen = choose_capture_format(&supported, default_format());

        assert_eq!(chosen.sample_rate, 16_000);
        assert_eq!(chosen.channels, 2, "downmixing 2 is cheaper than 4");
    }

    #[test]
    fn picks_the_lowest_rate_above_the_target_when_16k_is_unavailable() {
        // Windows shared-mode WASAPI usually pins the device to its mix
        // format, so this is the common real path, not an edge case.
        let supported = [range(1, 48_000, 48_000), range(1, 44_100, 44_100)];

        let chosen = choose_capture_format(&supported, default_format());

        assert_eq!(chosen.sample_rate, 44_100, "less to throw away than 48k");
    }

    #[test]
    fn falls_back_below_the_target_only_when_nothing_higher_exists() {
        // An 8 kHz-only telephony device: upsampling invents nothing, but
        // whisper still needs 16 kHz, so this is the honest best effort.
        let supported = [range(1, 8_000, 8_000)];

        let chosen = choose_capture_format(&supported, default_format());

        assert_eq!(chosen.sample_rate, 8_000);
    }

    #[test]
    fn prefers_a_rate_above_the_target_over_one_below_it() {
        let supported = [range(1, 8_000, 8_000), range(1, 22_050, 22_050)];

        let chosen = choose_capture_format(&supported, default_format());

        assert_eq!(chosen.sample_rate, 22_050);
    }

    #[test]
    fn falls_back_to_the_device_default_when_nothing_is_advertised() {
        let chosen = choose_capture_format(&[], default_format());

        assert_eq!(chosen, default_format());
    }

    // ── downmixing ──────────────────────────────────────────────────────────

    #[test]
    fn downmix_passes_mono_through_untouched() {
        let frames = [0.1, -0.2, 0.3];

        assert_eq!(downmix_to_mono(&frames, 1), frames);
    }

    #[test]
    fn downmix_averages_stereo_pairs() {
        let interleaved = [1.0, 0.0, -1.0, 1.0];

        assert_eq!(downmix_to_mono(&interleaved, 2), vec![0.5, 0.0]);
    }

    #[test]
    fn downmix_averages_every_channel_of_a_wider_stream() {
        let interleaved = [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 2.0];

        assert_eq!(downmix_to_mono(&interleaved, 4), vec![1.0, 0.5]);
    }

    #[test]
    fn downmix_drops_a_trailing_partial_frame() {
        // A stream can be cut mid-frame when the device stops; half a frame
        // is not a sample, and averaging it against missing channels would
        // quietly halve that sample's amplitude.
        let interleaved = [1.0, 1.0, 0.5];

        assert_eq!(downmix_to_mono(&interleaved, 2), vec![1.0]);
    }

    #[test]
    fn downmix_handles_an_empty_buffer() {
        assert!(downmix_to_mono(&[], 2).is_empty());
    }

    #[test]
    fn downmix_treats_a_zero_channel_count_as_empty_rather_than_dividing_by_zero() {
        assert!(downmix_to_mono(&[1.0, 2.0], 0).is_empty());
    }

    // ── silence detection ───────────────────────────────────────────────────

    #[test]
    fn a_digitally_silent_clip_is_silent() {
        // The symptom of a mic blocked by Windows privacy settings: the
        // stream opens and delivers frames, every one of them zero.
        assert!(is_silent(&[0.0; 16_000]));
    }

    #[test]
    fn an_empty_clip_is_silent() {
        assert!(is_silent(&[]));
    }

    #[test]
    fn dither_and_noise_floor_still_count_as_silent() {
        let noise: Vec<f32> = (0..1_000)
            .map(|i| if i % 2 == 0 { 1e-5 } else { -1e-5 })
            .collect();

        assert!(is_silent(&noise));
    }

    #[test]
    fn speech_level_audio_is_not_silent() {
        let speech: Vec<f32> = (0..1_000).map(|i| 0.2 * (i as f32).sin()).collect();

        assert!(!is_silent(&speech));
    }

    // ââ level meter ââ

    #[test]
    fn the_meter_rises_toward_a_louder_sound_without_snapping_to_it() {
        let next = smooth_level(0.0, 1.0);

        assert!(next > 0.0, "it has to move");
        assert!(
            next < 1.0,
            "snapping instantly reads as a strobe, not a level"
        );
    }

    #[test]
    fn the_meter_rises_faster_than_it_falls() {
        // Speech is transient. A meter that fell as fast as it rose would
        // flicker on every syllable gap instead of reading as a voice.
        let rise = smooth_level(0.0, 0.8) - 0.0;
        let fall = 0.8 - smooth_level(0.8, 0.0);

        assert!(rise > fall, "rise {rise} should outpace fall {fall}");
    }

    #[test]
    fn the_meter_decays_to_silence_when_the_room_goes_quiet() {
        let mut level = 1.0;
        for _ in 0..200 {
            level = smooth_level(level, 0.0);
        }

        assert!(level < 0.01, "still at {level} after 200 silent buffers");
    }

    #[test]
    fn the_meter_settles_at_a_sustained_level() {
        let mut level = 0.0;
        for _ in 0..200 {
            level = smooth_level(level, 0.5);
        }

        assert!((level - 0.5).abs() < 0.01, "settled at {level}, wanted 0.5");
    }

    #[test]
    fn the_meter_never_leaves_the_zero_to_one_range() {
        // Clipped input must not drive the bars off the end of the panel.
        assert!(smooth_level(0.9, 5.0) <= 1.0);
        assert!(smooth_level(0.0, -3.0) >= 0.0);
    }

    #[test]
    fn a_non_finite_peak_is_treated_as_silence_rather_than_poisoning_the_meter() {
        // One NaN would otherwise make every later frame NaN, freezing the
        // panel for the rest of the session.
        let next = smooth_level(0.5, f32::NAN);

        assert!(next.is_finite(), "got {next}");
    }

    #[test]
    fn a_single_loud_sample_is_enough_to_count_as_audio() {
        let mut clip = vec![0.0; 1_000];
        clip[500] = 0.9;

        assert!(!is_silent(&clip));
    }

    // ── hardware probes ─────────────────────────────────────────────────────
    //
    // Ignored because they need a real sound card, so CI and the normal
    // `cargo test` run skip them. Run one deliberately with:
    //   cargo test --lib dictation::capture::tests::probe -- --ignored --nocapture

    /// Reports what this machine's microphones advertise and which format
    /// the selection logic settles on. Reads metadata only: no stream is
    /// opened and no audio is recorded.
    #[test]
    #[ignore = "requires a sound card"]
    fn probe_reports_device_formats() {
        use cpal::traits::{DeviceTrait, HostTrait};

        let devices = system::list_input_devices().expect("enumerate microphones");
        println!("\n{} input device(s):", devices.len());
        for device in &devices {
            println!(
                "  {} {}\n    id: {}",
                if device.is_default { "*" } else { "-" },
                device.name,
                device.id
            );
        }

        let host = cpal::default_host();
        let Some(default_device) = host.default_input_device() else {
            println!("\nno default input device");
            return;
        };

        let supported: Vec<SupportedRange> = default_device
            .supported_input_configs()
            .expect("read formats")
            .map(|r| SupportedRange {
                channels: r.channels(),
                min_rate: r.min_sample_rate(),
                max_rate: r.max_sample_rate(),
            })
            .collect();

        println!("\ndefault device advertises {} range(s):", supported.len());
        for range in &supported {
            println!(
                "  {} ch, {} Hz to {} Hz",
                range.channels, range.min_rate, range.max_rate
            );
        }

        let default_config = default_device.default_input_config().expect("default");
        let default_format = CaptureFormat {
            sample_rate: default_config.sample_rate(),
            channels: default_config.channels(),
        };
        let chosen = choose_capture_format(&supported, default_format);

        println!(
            "\ndevice default : {} Hz / {} ch ({:?})",
            default_format.sample_rate,
            default_format.channels,
            default_config.sample_format()
        );
        println!(
            "chosen         : {} Hz / {} ch",
            chosen.sample_rate, chosen.channels
        );
        println!(
            "resampling     : {}\n",
            if chosen.sample_rate == crate::dictation::resample::TARGET_RATE {
                "NOT needed"
            } else {
                "REQUIRED on every dictation"
            }
        );
    }

    /// Records two seconds from the default microphone and reports what came
    /// back. This one really does open the mic, so it stays opt-in.
    #[test]
    #[ignore = "opens the microphone and records audio"]
    fn probe_records_two_seconds() {
        let clip = record_from_the_default_microphone(std::time::Duration::from_secs(2));

        let seconds = clip.samples.len() as f32 / clip.sample_rate as f32;
        println!(
            "\ncaptured {} mono samples at {} Hz ({:.2}s)",
            clip.samples.len(),
            clip.sample_rate,
            seconds
        );
        println!("peak amplitude : {:.4}", peak_amplitude(&clip.samples));
        println!(
            "silent         : {}\n",
            if is_silent(&clip.samples) {
                "YES - check the OS microphone privacy setting"
            } else {
                "no"
            }
        );

        assert!(
            (1.5..2.6).contains(&seconds),
            "expected roughly 2s of audio, got {seconds:.2}s"
        );
    }
}
