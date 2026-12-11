//! Orchestrates one dictation: hook action in, pasted text out.
//!
//! The pieces either side of this are individually tested; what lives here is
//! sequencing and lifetime. It holds at most one recording at a time and is
//! deliberately idempotent at both ends, because the hook can deliver a
//! second `Start` or a stray `Confirm` faster than a recording can wind down.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::dictation::capture::{is_silent, CaptureSession};
use crate::dictation::error::{DictationError, Result};
use crate::dictation::models::{DictationSettings, OutputMode};
use crate::dictation::panel::{self, PanelStatus};
use crate::dictation::providers::{transcription_request, TranscribeOptions};
use crate::dictation::sound;
use crate::dictation::transcriber::{build_transcription_client, transcribe};
use crate::dictation::{resample, wav};
use crate::threads::Writes;

/// How often the panel's waveform advances. 33 ms is about 30 Hz, which is
/// fast enough that the bar being drawn is the sound currently being made,
/// and matches the CSS transition on the bars.
const METER_INTERVAL: Duration = Duration::from_millis(33);

/// Pause between putting text on the clipboard and synthesising the paste.
///
/// Writing and immediately pasting races the target application's read of the
/// clipboard, which loses the transcript and pastes whatever was there
/// before.
const PASTE_SETTLE: Duration = Duration::from_millis(50);

/// How long the panel says "Copied" before it goes away. Long enough to read,
/// short enough not to sit over the window the text is headed for.
const COPIED_DWELL: Duration = Duration::from_millis(1200);

/// A recording in progress, plus the handle that stops its meter pump.
struct ActiveRecording {
    session: CaptureSession,
    meter_running: Arc<AtomicBool>,
    /// The frontmost application when recording began.
    ///
    /// Captured here rather than at delivery because by then the transcript
    /// may have been pasted, the target may have changed, and the answer
    /// would be about the wrong window.
    context: Option<String>,
    /// The window the transcript is pasted into, read at the same moment.
    target: crate::dictation::paste::Target,
    /// Set when this recording muted the machine, so only a recording that
    /// muted it unmutes it.
    muted: bool,
}

/// Owns the at-most-one in-flight dictation and the settings the hook needs.
///
/// Settings are cached here rather than read from the store per dictation
/// because the trigger arrives on the hook thread, which has no access to the
/// frontend and must not block. The settings tab pushes changes down through
/// `set_dictation_settings`.
#[derive(Default)]
pub struct DictationService {
    active: Mutex<Option<ActiveRecording>>,
    settings: Mutex<DictationSettings>,
    /// Set while a hook listener thread is running. Flipping it stops that
    /// thread, which drops the listener and uninstalls the hook.
    hotkey_stop: Mutex<Option<Arc<AtomicBool>>>,
    /// Set by the first cancel when `confirm_cancel` is on, so the second one
    /// goes through. Cleared whenever a recording starts or ends.
    cancel_armed: AtomicBool,
    /// Whether private mode is on.
    ///
    /// **Separate from `settings.enabled`, and it has to be.** That setting is
    /// about the keyboard trigger, which its own row in Settings says: it
    /// installs a low-level hook, it is off by default, and the "Dictate" row
    /// exists to start a dictation without it. Refusing to listen whenever the
    /// trigger is off would break that row on every machine that has never
    /// turned the hook on.
    ///
    /// Private mode is the other thing: nothing may listen, however it was
    /// asked.
    paused: AtomicBool,
}

impl DictationService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn settings(&self) -> DictationSettings {
        self.settings
            .lock()
            .map(|settings| settings.clone())
            .unwrap_or_default()
    }

    pub fn set_settings(&self, settings: DictationSettings) {
        if let Ok(mut current) = self.settings.lock() {
            *current = settings;
        }
    }

    /// Whether private mode is on.
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Points this at what the preferences say. See `apply_dictation`.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// Whether the microphone may be opened at all.
    ///
    /// Its own function so it can be tested without an application, and so
    /// that what refuses is one sentence rather than a condition written out
    /// again at each of the three places that reach `start`.
    pub fn may_listen(&self) -> Result<()> {
        if !self.paused() {
            return Ok(());
        }

        Err(DictationError::Validation(
            crate::privacy::REFUSED_LISTENING.to_string(),
        ))
    }

    pub fn is_listening(&self) -> bool {
        self.active
            .lock()
            .map(|active| active.is_some())
            .unwrap_or(false)
    }

    /// Opens the microphone and raises the panel.
    ///
    /// A second `Start` while one is already running is ignored rather than
    /// restarting: the hook guards against auto-repeat, but a deep link or a
    /// launcher command could still arrive mid-recording.
    pub fn start(&self, core: &'static crate::core::Core) -> Result<()> {
        /*
         * Before the lock, before the microphone, before anything.
         *
         * Taking the keyboard hook away is not the same as refusing to listen,
         * and the gap was real: three things reach this without passing the
         * hook at all. The "Dictate" row exists for exactly that, the deep
         * link `flashrail://dictate` is a second, and the hook thread itself is the
         * third. Private mode that only disarmed the trigger would have left
         * a row on screen that opens the microphone and says "Listening".
         */
        self.may_listen()?;

        let mut active = self
            .active
            .lock()
            .map_err(|_| DictationError::Other("Dictation state was poisoned".to_string()))?;
        if active.is_some() {
            return Ok(());
        }

        let settings = self.settings();
        // Read before the panel appears, while the window the transcript is
        // headed for is still frontmost.
        let context = settings
            .app_context
            .then(crate::dictation::context::foreground_app)
            .flatten();
        let target = crate::dictation::paste::Target::now();

        let session = CaptureSession::start(core, microphone(core, &settings).as_deref())?;

        // Muted before the start cue, or the cue mutes itself.
        let muted = settings.mute_while_recording && crate::dictation::audio::mute(true);

        let meter_running = Arc::new(AtomicBool::new(true));
        spawn_meter_pump(core, &session, Arc::clone(&meter_running));

        if settings.sound_enabled && !muted {
            crate::dictation::sound::play(core, sound::Cue::Start);
        }
        panel::show(core, PanelStatus::Listening)?;
        self.cancel_armed.store(false, Ordering::SeqCst);
        *active = Some(ActiveRecording {
            session,
            meter_running,
            context,
            target,
            muted,
        });
        Ok(())
    }

    /// Stops recording, transcribes, and pastes.
    ///
    /// Returns as soon as the audio is in hand; transcription continues on a
    /// background task so the hook thread is never waiting on the network.
    pub fn confirm(&self, core: &'static crate::core::Core) -> Result<()> {
        let Some(recording) = self.take_active()? else {
            return Ok(());
        };
        self.cancel_armed.store(false, Ordering::SeqCst);
        let settings = self.settings();

        recording.meter_running.store(false, Ordering::SeqCst);
        if recording.muted {
            crate::dictation::audio::mute(false);
        }
        if settings.sound_enabled {
            crate::dictation::sound::play(core, sound::Cue::Stop);
        }
        let context = recording.context.clone();
        let target = recording.target;
        let clip = recording.session.stop();

        // Nothing was said, or the microphone is blocked. Either way pasting
        // an empty string would look like a bug, and calling a paid API for
        // silence is worse.
        if is_silent(&clip.samples) {
            crate::say!("discarded a silent recording");
            let _ = panel::hide(core);
            return Ok(());
        }

        crate::say!(
            "captured {} samples at {} Hz; transcribing via {}",
            clip.samples.len(),
            clip.sample_rate,
            settings.provider_id
        );
        panel::show(core, PanelStatus::Transcribing)?;

        core.threads.handle().spawn(async move {
            crate::say!("transcription task started");
            let outcome = transcribe_and_deliver(core, clip, settings, context, target).await;
            let _ = panel::hide(core);
            match &outcome {
                Ok(()) => crate::say!("transcription task finished"),
                Err(e) => crate::say!("transcription task failed: {e}"),
            }
            if let Err(e) = outcome {
                report(core, &format!("Dictation failed: {e}"));
            }
        });

        Ok(())
    }

    /// Stops recording and throws the audio away.
    /// Discards the recording, or asks first when the setting says to.
    ///
    /// Two presses rather than a dialog: a dialog would need focus, and
    /// taking focus mid-dictation is exactly what the panel exists to avoid.
    pub fn cancel(&self, core: &'static crate::core::Core) {
        if self.settings().confirm_cancel
            && self.is_listening()
            && !self.cancel_armed.swap(true, Ordering::SeqCst)
        {
            let _ = panel::show(core, PanelStatus::Confirming);
            return;
        }

        self.cancel_armed.store(false, Ordering::SeqCst);
        if let Ok(Some(recording)) = self.take_active() {
            recording.meter_running.store(false, Ordering::SeqCst);
            if recording.muted {
                crate::dictation::audio::mute(false);
            }
            if self.settings().sound_enabled {
                sound::play(core, sound::Cue::Stop);
            }
            // Dropping the session ends the stream; the samples go with it.
            drop(recording.session);
        }
        let _ = panel::hide(core);
    }

    /// Installs the keyboard hook and starts consuming its actions.
    ///
    /// Idempotent: an existing listener is torn down first, which is what
    /// makes this safe to call every time settings change.
    #[cfg(windows)]
    pub fn enable_hotkey(
        &self,
        core: &'static crate::core::Core,
        chord: crate::dictation::hotkey::Chord,
    ) -> Result<()> {
        use crate::dictation::hotkey::{Action, HotkeyListener};

        self.disable_hotkey();

        let listener =
            HotkeyListener::start_with_pause(&core.threads, chord, Some(core.expander.clone()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);

        core.threads
            .spawn("flashrail-dictation-actions", Writes::No, move |quit| {
                // A quit closes the channel, as switching dictation off does.
                quit.on_raise(HotkeyListener::stop_sending);
                // Owned here so that leaving this loop drops it and unhooks.
                let listener = listener;

                loop {
                    /*
                     * Waits rather than polls.
                     *
                     * This used to wake five times a second, forever, to look
                     * at a stop flag: three hundred wakeups a minute on an
                     * idle machine to discover that nothing had happened, for
                     * as long as dictation was switched on.
                     *
                     * Stopping arrives through the channel instead.
                     * `disable_hotkey` drops the only sender, which
                     * disconnects this at once, so the flag below is now a
                     * second opinion rather than the mechanism.
                     */
                    let Ok(action) = listener.actions.recv() else {
                        break;
                    };

                    if thread_stop.load(Ordering::SeqCst) || quit.requested() {
                        break;
                    }

                    crate::say!("action {action:?}");
                    let service = &core.dictation;
                    let outcome = match action {
                        Action::Start => service.start(core),
                        Action::Confirm => service.confirm(core),
                        Action::Cancel => {
                            service.cancel(core);
                            Ok(())
                        }
                    };
                    if let Err(e) = outcome {
                        crate::say!("{action:?} failed: {e}");
                        // The hook believes a dictation is running; without
                        // this it would keep swallowing Enter and Esc.
                        HotkeyListener::clear_listening();
                        let _ = panel::hide(core);
                    }
                }
            })
            .map_err(|e| {
                DictationError::Other(format!("Could not start the action thread: {e}"))
            })?;

        /*
         * No heartbeat thread.
         *
         * There was one, waking every two seconds forever to compare five
         * counters and nearly always find them unchanged. Its job was to make
         * "the hook died and nothing said so" visible in the log, which is a
         * real failure: Windows silently removes a low-level hook that takes
         * too long, and the only sign is that a key stops working.
         *
         * The same facts are now read on demand. `get_diagnostics` reports
         * whether the hook is installed and how many keys it has seen, and
         * Settings shows it; that is a person asking at the moment they
         * suspect something, rather than thirty wakeups a minute for the
         * whole time dictation is switched on, on the chance that somebody
         * later reads the log.
         *
         * The facts are also written once here, so the log says what the hook
         * looked like the moment it was armed.
         */
        {
            let f = HotkeyListener::state();
            crate::say!(
                "hook armed: installed={} listening={} keys={}",
                f.installed,
                f.listening,
                f.keys_seen
            );
        }

        if let Ok(mut slot) = self.hotkey_stop.lock() {
            *slot = Some(stop);
        }
        Ok(())
    }

    /// Stops the hook listener, if one is running.
    pub fn disable_hotkey(&self) {
        if let Ok(mut slot) = self.hotkey_stop.lock() {
            if let Some(stop) = slot.take() {
                stop.store(true, Ordering::SeqCst);
            }
        }

        // And close the channel, which is what actually wakes the action
        // thread now that it waits rather than polling. Setting the flag alone
        // would leave it asleep until the next keystroke, which on a machine
        // where the hook has just been switched off is never.
        crate::dictation::hotkey::HotkeyListener::stop_sending();
    }

    fn take_active(&self) -> Result<Option<ActiveRecording>> {
        self.active
            .lock()
            .map(|mut active| active.take())
            .map_err(|_| DictationError::Other("Dictation state was poisoned".to_string()))
    }
}

/// Puts a message in front of the user.
///
/// Dictation runs while the launcher is hidden, so a failure has nowhere of
/// its own to appear. The event reaches the launcher when it is open, and the
/// log always has it.
fn report(core: &crate::core::Core, message: &str) {
    crate::say!("{message}");
    core.bus.publish::<DictationMessage>(message.to_string());
}

/// Something about a dictation the person should read, such as why it failed.
pub struct DictationMessage;

impl crate::bus::Event for DictationMessage {
    const NAME: &'static str = "dictation:message";
    type Payload = String;
}

/// A transcript was written to the dictation history.
pub struct DictationRecorded;

impl crate::bus::Event for DictationRecorded {
    const NAME: &'static str = "dictation:recorded";
    type Payload = crate::dictation::history::Entry;
}

/// Emits band energies to the panel until the recording ends.
///
/// The transform runs here rather than on the audio callback: the callback
/// must never do work that could outlast a buffer, and the waveform only
/// needs a frame every `METER_INTERVAL` regardless of how often audio
/// arrives.
fn spawn_meter_pump(
    core: &'static crate::core::Core,
    session: &CaptureSession,
    running: Arc<AtomicBool>,
) {
    let sample_rate = session.format().sample_rate;
    let bands = crate::dictation::bands::Bands::new(sample_rate);
    let window = session.window_handle(bands.window_len());
    let spawned = core.threads.spawn(
        "flashrail-dictation-meter",
        Writes::No,
        move |quit| {
            let mut bands = bands;
            let mut out = [0.0f32; crate::dictation::bands::COUNT];
            while running.load(Ordering::SeqCst) {
                let samples = window();
                if samples.is_empty() {
                    out.fill(0.0);
                } else {
                    bands.compute(&samples, &mut out);
                }
                panel::publish_bands(core, &out);
                if quit.wait_until(std::time::Instant::now() + METER_INTERVAL) {
                    break;
                }
            }
        },
    );
    if let Err(err) = spawned {
        crate::say!("the dictation meter did not start: {err}");
    }
}

/// The provider config to transcribe with, starting the bundled whisper
/// server first when that is what is selected.
///
/// The server picks an ephemeral port, so its base URL is only knowable at
/// run time and cannot be stored in settings. A base URL the user typed in
/// themselves still wins: that is how a whisper server on another machine is
/// pointed at, and starting a local one alongside it would be pure waste.
///
/// The lease comes back with it and has to be held until the transcript
/// arrives, so an engine switch waits for this request instead of cutting it
/// off.
pub async fn local_provider_config(
    core: &'static crate::core::Core,
    settings: &DictationSettings,
) -> Result<(
    crate::dictation::provider::ProviderConfig,
    Option<crate::dictation::server::Lease>,
)> {
    let configured = settings
        .provider
        .base_url
        .as_deref()
        .map(str::trim)
        .is_some_and(|base| !base.is_empty());
    if settings.provider_id != "local" || configured {
        return Ok((settings.provider.clone(), None));
    }

    let lease = core.whisper.ensure(core, &settings.model_id).await?;

    Ok((
        crate::dictation::provider::ProviderConfig {
            base_url: Some(lease.url().to_string()),
            ..settings.provider.clone()
        },
        Some(lease),
    ))
}

/// Transcribes a finished recording and puts the text where the settings say.
pub async fn transcribe_and_deliver(
    core: &'static crate::core::Core,
    clip: crate::dictation::capture::CapturedClip,
    settings: DictationSettings,
    context: Option<String>,
    target: crate::dictation::paste::Target,
) -> Result<()> {
    // Measured before resampling, from the sample count rather than a wall
    // clock: the clock would include however long the panel took to appear.
    let spoken_ms = (clip.samples.len() as u64 * 1_000) / clip.sample_rate.max(1) as u64;

    let samples = resample::to_target_rate(&clip.samples, clip.sample_rate)?;

    let started = std::time::Instant::now();
    let transcript = if runs_in_process(&settings) {
        crate::say!("transcribing in-process with {}", settings.model_id);
        core.local_model
            .transcribe(core, &settings.model_id, samples, settings.language.clone())
            .await?
    } else {
        transcribe_remote(core, &settings, context.as_deref(), &samples).await?
    };
    let transcribe_ms = started.elapsed().as_millis() as u64;
    crate::say!(
        "transcript: {} chars in {transcribe_ms} ms",
        transcript.len()
    );

    deliver(core, transcript, &settings, context, target, spoken_ms, transcribe_ms)
}

/// Whether dictation runs inside Flashrail on the samples already in hand, with no
/// WAV, server or request: local, with an in-process model, and no typed base URL,
/// which still means a whisper server elsewhere.
pub fn runs_in_process(settings: &DictationSettings) -> bool {
    settings.provider_id == "local"
        && crate::dictation::assets::engine_of(&settings.model_id).in_process()
        && !has_base_url(settings)
}

/// Whether a base URL was typed in, which points at a whisper server
/// somewhere else.
fn has_base_url(settings: &DictationSettings) -> bool {
    settings
        .provider
        .base_url
        .as_deref()
        .map(str::trim)
        .is_some_and(|base| !base.is_empty())
}

/// Posts the clip to a whisper server, the bundled one or another, or to a
/// cloud provider.
async fn transcribe_remote(
    core: &'static crate::core::Core,
    settings: &DictationSettings,
    context: Option<&str>,
    samples: &[f32],
) -> Result<String> {
    let bytes = wav::encode_mono_16bit(samples, resample::TARGET_RATE);

    let (provider, lease) = local_provider_config(core, settings).await?;
    let request = transcription_request(
        &settings.provider_id,
        &provider,
        &TranscribeOptions {
            language: settings.language.clone(),
            // Whisper biases decoding toward whatever the prompt contains,
            // which is what makes standing instructions, the frontmost
            // application and a vocabulary list all useful here.
            prompt: crate::dictation::context::build_prompt(
                &settings.custom_instructions,
                context,
                &settings.vocabulary,
            ),
            ..Default::default()
        },
    )?;

    crate::say!("POST {}", request.url);
    let transcript = transcribe(&build_transcription_client(), &request, bytes).await?;
    // Finished with the server. Held through the paste, a switch would wait
    // on a clipboard for no reason.
    drop(lease);
    Ok(transcript)
}

/// Records the transcript and puts it where the settings say.
fn deliver(
    core: &'static crate::core::Core,
    transcript: String,
    settings: &DictationSettings,
    context: Option<String>,
    target: crate::dictation::paste::Target,
    spoken_ms: u64,
    transcribe_ms: u64,
) -> Result<()> {
    if transcript.is_empty() {
        return Ok(());
    }

    // Recorded before delivery, not after: the paste is the step most likely
    // to fail (an elevated target refuses synthetic input), and losing the
    // transcript as well as the paste would be the worse of the two.
    if settings.keep_history {
        let entry = crate::dictation::history::Entry {
            at: now_seconds(),
            words: crate::dictation::history::count_words(&transcript),
            text: transcript.clone(),
            spoken_ms,
            transcribe_ms,
            provider: settings.provider_id.clone(),
            model: if settings.provider_id == "local" {
                settings.model_id.clone()
            } else {
                String::new()
            },
            app: context,
        };
        if let Err(err) = crate::dictation::history::record(core, &entry) {
            crate::say!("could not record the transcript: {err}");
        }
        core.bus.publish::<DictationRecorded>(entry);
    }

    match settings.output_mode {
        OutputMode::Paste => {
            if paste(core, &transcript, target)? {
                crate::say!("pasted");
            } else {
                // The transcript is on the clipboard either way. Saying so is
                // the difference between a paste that failed and one that
                // looks like the dictation did.
                crate::say!("the paste was refused; the transcript is on the clipboard");
                let _ = panel::show(core, PanelStatus::Copied);
                std::thread::sleep(COPIED_DWELL);
                let _ = panel::hide(core);
            }
        }
        OutputMode::Clipboard => {
            copy(core, &transcript)?;
            crate::say!("copied to clipboard");
            // Without this nothing visible happens and a dictation that
            // worked looks exactly like one that failed.
            let _ = panel::show(core, PanelStatus::Copied);
            std::thread::sleep(COPIED_DWELL);
            let _ = panel::hide(core);
        }
        OutputMode::None => {
            crate::say!("kept in history only");
            let _ = panel::show(core, PanelStatus::Saved);
            std::thread::sleep(COPIED_DWELL);
            let _ = panel::hide(core);
        }
    }
    Ok(())
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Which microphone to open, given the settings.
///
/// `None` follows the system default. Otherwise the first entry in the
/// priority list that is actually present wins, which is what makes a headset
/// take over the moment it is plugged in and hand back when it is not.
fn microphone(core: &crate::core::Core, settings: &DictationSettings) -> Option<String> {
    if settings.use_system_microphone {
        return None;
    }

    let present = crate::dictation::capture::microphones(core).unwrap_or_default();
    settings
        .device_priority
        .iter()
        .find(|wanted| present.iter().any(|device| &&device.id == wanted))
        .cloned()
        // Every preferred device is unplugged, so the system default is a
        // better answer than refusing to record.
        .or(None)
}

/// Puts `text` on the clipboard.
fn copy(core: &'static crate::core::Core, text: &str) -> Result<()> {
    crate::selection::traced("dictation", || core.platform.set_clipboard_text(text))
        .map_err(|e| DictationError::Other(format!("Could not write the transcript: {e}")))
}

/// Copies `text`, puts the dictation's target back in front, and synthesises
/// the paste chord. Whether Windows took the keystrokes.
///
/// The panel is built `focusable(false)` so showing it should not move focus,
/// and the target is put back in front regardless, because a person can
/// click elsewhere during a long transcription (`paste::Target`).
///
/// The history is told to expect the write. A pasted transcript is Flashrail
/// typing on the person's behalf, not something they copied, and it used to
/// land at the top of the clipboard history as though it had come from the
/// foreground application. A paste that lands in the wrong window is
/// recovered from the dictation history, which is where a transcript
/// belongs. `copy` above deliberately does not reserve: there the person
/// asked for the transcript on the clipboard and may want it from the
/// history later.
pub fn paste(
    core: &'static crate::core::Core,
    text: &str,
    target: crate::dictation::paste::Target,
) -> Result<bool> {
    match &core.clipboard_history {
        Some(history) => history
            .own_write(|| copy(core, text).map_err(|e| e.to_string()))
            .map_err(DictationError::Other)?,
        None => copy(core, text)?,
    }
    std::thread::sleep(PASTE_SETTLE);
    crate::say!("paste: {}", target.bring_back());
    Ok(core.platform.paste())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_service_is_not_listening() {
        assert!(!DictationService::new().is_listening());
    }

    #[test]
    fn settings_round_trip() {
        let service = DictationService::new();
        let settings = DictationSettings {
            provider_id: "groq".to_string(),
            language: Some("en".to_string()),
            ..Default::default()
        };

        service.set_settings(settings);

        assert_eq!(service.settings().provider_id, "groq");
        assert_eq!(service.settings().language.as_deref(), Some("en"));
    }

    #[test]
    fn parakeet_and_nano_run_in_process_and_whisper_cloud_and_a_typed_server_do_not() {
        let local = |model: &str| DictationSettings {
            provider_id: "local".to_string(),
            model_id: model.to_string(),
            ..Default::default()
        };
        assert!(runs_in_process(&local("parakeet-v3")));
        assert!(runs_in_process(&local("cohere-transcribe-2-nano")));
        assert!(!runs_in_process(&local("small.en")));
        assert!(!runs_in_process(&DictationSettings {
            provider_id: "groq".to_string(),
            ..local("cohere-transcribe-2-nano")
        }));
        let mut typed = local("cohere-transcribe-2-nano");
        typed.provider.base_url = Some("http://127.0.0.1:8080".to_string());
        assert!(!runs_in_process(&typed));
    }

    #[test]
    fn confirming_when_nothing_is_recording_is_harmless() {
        // The hook only sends Confirm while it believes a dictation is live,
        // but its view can lag a recording that ended some other way.
        assert!(DictationService::new().take_active().unwrap().is_none());
    }
}
