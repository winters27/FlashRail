//! The command layer for dictation.
//!
//! Thin wrappers over `dictation::service`. Everything with logic worth
//! testing lives behind these, not in them, and every one flattens the
//! module's error to the string the frontend shows.

use crate::dictation::assets::{self, WhisperModel};
use crate::dictation::capture::microphones;
use crate::dictation::engine_update::{self, EngineStanding};
use crate::dictation::history;
use crate::dictation::models::{
    AudioInputDevice, DictationSettings, LocalSetupStatus, SetupProgress,
};
use crate::core::Core;

/// Every microphone the user could choose in settings.
pub fn list_audio_input_devices(core: &'static Core) -> Result<Vec<AudioInputDevice>, String> {
    Ok(microphones(core)?)
}

/// Pushes the settings tab's state down to Rust and re-arms the trigger.
///
/// Called on startup and on every change, because the hook fires on a thread
/// with no route back to the frontend's store.
pub fn set_dictation_settings(core: &'static Core, settings: DictationSettings) -> Result<(), String> {
    let state = &core.dictation;
    let enabled = settings.enabled;
    crate::say!(
        "settings: enabled={} shortcut={:?}+{:?} provider={} device={:?}",
        enabled,
        settings.shortcut_modifier,
        settings.shortcut_key,
        settings.provider_id,
        settings.device_id,
    );

    // Validate before storing: a shortcut that cannot be parsed should be
    // reported to the settings tab, not silently accepted and then ignored.
    #[cfg(windows)]
    let chord = if enabled {
        {
            let mut chord = crate::dictation::hotkey::chord_from_shortcut(
                &settings.shortcut_modifier,
                &settings.shortcut_key,
            )
            .map_err(String::from)?;
            let (finish, cancel) =
                crate::dictation::hotkey::end_keys(&settings.finish_key, &settings.cancel_key);
            chord.finish = finish;
            chord.cancel = cancel;
            Some(chord)
        }
    } else {
        None
    };

    let keep_warm = settings.keep_warm_seconds;
    state.set_settings(settings);
    core.local_model.set_keep_warm(core, keep_warm);
    core.whisper.set_keep_warm(keep_warm);

    // Rebinding is a teardown plus a fresh install, so this is also what
    // applies a changed chord.
    #[cfg(windows)]
    match chord {
        Some(chord) => {
            crate::say!("arming hook for {chord:?}");
            state
                .enable_hotkey(core, chord)
                .map_err(String::from)?;
            crate::say!("hook installed");
        }
        None => {
            crate::say!("disabled; hook removed");
            state.disable_hotkey();
        }
    }

    #[cfg(not(windows))]
    {
        // The low-level hook is Windows-only for now; elsewhere the commands
        // below still drive dictation from the launcher.
        let _ = (core, enabled);
    }

    Ok(())
}

pub fn get_dictation_settings(core: &'static Core) -> DictationSettings {
    core.dictation.settings()
}

/// Current panel status, for the panel route to recover on mount.
///
/// See `PanelState`: without this the first dictation after launch shows an
/// empty pill, because the status event outran the route's listener.
pub fn get_dictation_panel_status(core: &'static Core) -> Option<String> {
    core.dictation_panel
        .0
        .lock()
        .ok()
        .and_then(|status| *status)
        .map(|status| match status {
            crate::dictation::panel::PanelStatus::Listening => "listening".to_string(),
            crate::dictation::panel::PanelStatus::Transcribing => "transcribing".to_string(),
            crate::dictation::panel::PanelStatus::Copied => "copied".to_string(),
            crate::dictation::panel::PanelStatus::Saved => "saved".to_string(),
            crate::dictation::panel::PanelStatus::Confirming => "confirming".to_string(),
        })
}

pub fn is_dictation_listening(core: &'static Core) -> bool {
    core.dictation.is_listening()
}

/// Starts a dictation without the hotkey, for the launcher command and for
/// platforms with no hook yet.
pub fn start_dictation(core: &'static Core) -> Result<(), String> {
    core.dictation.start(core).map_err(String::from)
}

pub fn confirm_dictation(core: &'static Core) -> Result<(), String> {
    core.dictation.confirm(core).map_err(String::from)
}

pub fn cancel_dictation(core: &'static Core) {
    core.dictation.cancel(core);
}

/// Every whisper model offered, with whether it is already downloaded.
pub fn list_whisper_models(core: &'static Core) -> Vec<WhisperModel> {
    assets::list(core)
}

/// What local dictation still needs before it can run.
///
/// Polled every two seconds while the panel is open, so the engine half is
/// read from `EngineUpdates`' cache rather than from the disk each time.
pub fn get_local_dictation_status(core: &'static Core) -> LocalSetupStatus {
    let (whisper, engines) = (&core.whisper, &core.engine_updates);
    let model_id = core.dictation.settings().model_id;
    let runs_on = assets::engine_of(&model_id);
    let in_process = runs_on.in_process();
    let engine = engines.standing(core);
    // Parakeet runs inside Flashrail, so there is no whisper.cpp for it to need.
    let engine_installed = in_process || engine.active.is_some();
    // Asked once and reused: `snapshot` reaps a dead child, so calling it
    // twice could report a server that the first call just cleared.
    let snapshot = if in_process { None } else { whisper.snapshot() };
    let model_installed = assets::is_installed(core, &model_id);

    LocalSetupStatus {
        engine_installed,
        model_installed,
        download_bytes: (if model_installed {
            0
        } else {
            assets::size_of(&model_id).unwrap_or(0)
        }) + if engine_installed {
            0
        } else {
            engines.first_download_bytes(core)
        },
        // Not offered for Parakeet: the update card is about whisper.cpp.
        engine_version: if in_process { None } else { engine.active.clone() },
        engine,
        runs_on,
        loaded: in_process && core.local_model.loaded().as_deref() == Some(model_id.as_str()),
        model_label: assets::label_of(&model_id).unwrap_or(&model_id).to_string(),
        model_memory_bytes: assets::memory_of(&model_id).unwrap_or(0),
        model_id,
        server: snapshot.clone(),
        server_running: snapshot.is_some(),
        installing: core.model_installs.running(),
    }
}

/// Downloads whisper.cpp and the selected model, then starts the server.
///
/// Split into visible stages because the model download is hundreds of
/// megabytes and the first model load takes seconds: without progress this
/// looks like a button that does nothing.
///
/// One at a time: a second install while one runs is refused without a
/// `dictation:setup` stage, so the running one's progress is left alone.
pub async fn install_local_dictation(core: &'static Core, model_id: String) -> Result<(), String> {
    let Some(_claim) = core.model_installs.begin(&model_id) else {
        return Err("Another speech model is already downloading.".to_string());
    };
    let outcome = engine_update::setup(core, &model_id).await;
    report(core, &outcome);
    outcome.map_err(String::from)
}

/// Stops the running install's download and deletes what it had fetched.
/// Returns whether an install was running.
pub fn stop_local_dictation_install(core: &'static Core) -> bool {
    core.model_installs.stop()
}

/// Asks whether upstream has a newer whisper.cpp, unless it was asked lately.
///
/// Called when the local server's settings come on screen. `force` asks again
/// regardless.
pub async fn check_whisper_engine(core: &'static Core, force: bool) -> EngineStanding {
    engine_update::check(core, force).await
}

/// Installs the newer whisper.cpp the last check found, and switches to it.
///
/// `retry` tries a build that already failed here once more.
pub async fn update_whisper_engine(core: &'static Core, retry: bool) -> Result<(), String> {
    let outcome = engine_update::apply(core, retry).await;
    report(core, &outcome);
    outcome.map_err(String::from)
}

/// Ends a run of `dictation:setup` stages, one way or the other.
fn report(core: &'static Core, outcome: &crate::dictation::error::Result<()>) {
    match outcome {
        Ok(()) => SetupProgress::Ready.publish(core),
        Err(e) => SetupProgress::Failed {
            error: e.to_string(),
        }
        .publish(core),
    }
}

/// Deletes a downloaded model. Stops the server first when it is the one
/// being served, since the file is open and Windows will not delete it.
pub fn remove_whisper_model(core: &'static Core, model_id: String) -> Result<bool, String> {
    let local = &core.local_model;
    if core.dictation.settings().model_id == model_id {
        core.whisper.stop();
    }
    // Its files are open while it is loaded, and Windows will not delete them.
    if local.loaded().as_deref() == Some(model_id.as_str()) {
        local.unload();
    }
    assets::remove(core, &model_id).map_err(String::from)
}

/// What the keyboard hook currently believes.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookState {
    /// `SetWindowsHookExW` returned a handle and it has not been released.
    ///
    /// Not "a chord was stored", which happens before the hook thread even
    /// spawns and so proves nothing about whether the hook exists.
    pub armed: bool,
    /// The hook thinks a dictation is running. Stuck true, the trigger is
    /// swallowed and does nothing.
    pub listening: bool,
    /// The hook thinks the trigger key is still down. Stuck true, every press
    /// reads as an auto-repeat and is ignored.
    pub trigger_held: bool,
    /// Whether the service agrees a recording is in progress.
    ///
    /// Disagreeing with `listening` is the signature of the stuck state.
    pub recording: bool,
    /// Key events the hook has been handed since it was installed.
    ///
    /// The unambiguous liveness signal. Climbing while you type means the
    /// hook is alive and the question is what it decides; stuck at zero means
    /// it is receiving no input at all.
    pub keys_seen: u64,
    /// Key events that arrived synthesised rather than typed. Acted on.
    pub injected_seen: u64,
    /// Key events ignored for being Flashrail's own.
    pub own_seen: u64,
    /// Presses of the trigger key, whatever else was held.
    ///
    /// Zero while `keys_seen` climbs means the key never reaches the hook at
    /// all, which is something outside this process rather than a bug in the
    /// matching.
    pub chord_key_seen: u64,
    /// Times the trigger was seen with the right modifiers held.
    ///
    /// Climbing while the trigger does nothing narrows the fault to what
    /// happens after the match, rather than to the match itself.
    pub triggers_seen: u64,
    /// Modifiers held at the last trigger-key press, which is what says why
    /// a press that arrived did not match.
    pub last_modifiers: Option<String>,
}

pub fn dictation_hook_state(core: &'static Core) -> HookState {
    #[cfg(windows)]
    let facts = crate::dictation::hotkey::HotkeyListener::state();
    #[cfg(not(windows))]
    let facts = crate::dictation::hotkey::HookFacts {
        installed: false,
        listening: false,
        trigger_held: false,
        keys_seen: 0,
        injected_seen: 0,
        own_seen: 0,
        chord_key_seen: 0,
        triggers_seen: 0,
        last_modifiers: None,
    };

    HookState {
        armed: facts.installed,
        listening: facts.listening,
        trigger_held: facts.trigger_held,
        recording: core.dictation.is_listening(),
        keys_seen: facts.keys_seen,
        injected_seen: facts.injected_seen,
        own_seen: facts.own_seen,
        chord_key_seen: facts.chord_key_seen,
        triggers_seen: facts.triggers_seen,
        last_modifiers: facts.last_modifiers,
    }
}

/// Puts the hook back to idle, for when it has got stuck.
pub fn reset_dictation_hook(core: &'static Core) {
    #[cfg(windows)]
    crate::dictation::hotkey::HotkeyListener::reset_state();

    core.dictation.cancel(core);
    crate::say!("dictation hook reset by hand");
}

/// Every finished dictation, newest first.
pub fn dictation_history(core: &'static Core) -> Vec<history::Entry> {
    history::load(core)
}

/// Counted totals for one window of history.
pub fn dictation_stats(core: &'static Core, range: history::Range) -> history::Stats {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    history::stats(&history::load(core), range, now)
}

/// The most recent transcript, for the launcher command of the same name.
pub fn last_transcription(core: &'static Core) -> Option<history::Entry> {
    history::last(core)
}

/// Deletes one entry. Returns whether anything matched.
pub fn forget_transcription(core: &'static Core, at: i64) -> Result<bool, String> {
    history::remove(core, at).map_err(String::from)
}

/// Deletes the whole history. Returns how many entries went.
pub fn clear_dictation_history(core: &'static Core) -> Result<usize, String> {
    history::clear(core).map_err(String::from)
}

/// Stops the local server, releasing the model's memory.
pub fn stop_whisper_server(core: &'static Core) {
    core.whisper.stop();
}

/// Unloads the local dictation worker process, releasing the model's memory.
pub fn unload_local_dictation(core: &'static Core) {
    core.local_model.unload();
}
