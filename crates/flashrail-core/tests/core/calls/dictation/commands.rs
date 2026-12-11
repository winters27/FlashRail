//! `dictation::commands`: what the settings panel, the panel and the launcher ask of dictation.
//!
//! The microphone is the fake platform's, no sound is played and nothing is
//! muted (both off in the settings each case sets), no keyboard hook is
//! armed (every case that saves settings leaves dictation off), and nothing
//! is downloaded: each case stops at a refusal before the network, over a
//! stand-in engine file in its own data folder where one is needed.

use flashrail_core::core::Core;
use flashrail_core::dictation::commands as dictation;
use flashrail_core::dictation::history::{Entry, Range};
use flashrail_core::dictation::models::{AudioInputDevice, DictationSettings};
use flashrail_core::platform::{FakeMicrophone, PlatformCall};
use flashrail_core::presenter::Window;

use crate::support::{core_in, Built};

fn block<T>(core: &'static Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

/// Settings that start a recording without a sound, a mute or a look at what is in front.
fn quiet() -> DictationSettings {
    DictationSettings {
        sound_enabled: false,
        mute_while_recording: false,
        app_context: false,
        confirm_cancel: false,
        ..DictationSettings::default()
    }
}

/// A core whose presenter draws the panel, set quiet.
fn quietly() -> (crate::support::DataDir, Built) {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.shell.draws(Window::Dictation);
    built.core.dictation.set_settings(quiet());
    (temp, built)
}

/// The engine build Flashrail measured, as an empty stand-in in `data`, and the version it is.
fn stand_in_engine(data: &std::path::Path) -> String {
    let version = flashrail_core::dictation::engine::baseline().version;
    let exe = data
        .join("whisper-engine")
        .join(&version)
        .join(flashrail_core::dictation::engine::ENTRY);
    std::fs::create_dir_all(exe.parent().expect("its folder")).expect("its folder");
    std::fs::write(&exe, b"").expect("a stand-in engine");
    version
}

fn small_en(data: &std::path::Path) -> std::path::PathBuf {
    data.join("whisper-models").join("ggml-small.en.bin")
}

fn entry(text: &str, at: i64) -> Entry {
    Entry {
        at,
        text: text.into(),
        words: flashrail_core::dictation::history::count_words(text),
        spoken_ms: 60_000,
        transcribe_ms: 200,
        provider: "local".into(),
        model: "base".into(),
        app: None,
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64
}

/// Two dictations in the history, the newer an hour ago.
fn two_said(core: &'static Core) -> (i64, i64) {
    let (older, newer) = (now() - 86_400 * 3, now() - 3_600);
    flashrail_core::dictation::history::record(core, &entry("the older one", older)).expect("recorded");
    flashrail_core::dictation::history::record(core, &entry("the newer one here", newer)).expect("recorded");
    (older, newer)
}

/// The fake platform's microphones, as the settings list them.
#[test]
fn list_audio_input_devices() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let device = AudioInputDevice {
        id: "mic-1".into(),
        name: "Desk Microphone".into(),
        is_default: true,
    };
    built.platform.set_microphone(FakeMicrophone {
        devices: vec![device.clone()],
        ..FakeMicrophone::default()
    });

    assert_eq!(dictation::list_audio_input_devices(built.core), Ok(vec![device]));
}

/// Off is stored and arms nothing; a shortcut that cannot be one is refused and nothing is stored.
#[test]
fn set_dictation_settings() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let off = DictationSettings {
        enabled: false,
        model_id: "base".into(),
        ..quiet()
    };

    assert_eq!(dictation::set_dictation_settings(core, off), Ok(()));
    assert_eq!(dictation::get_dictation_settings(core).model_id, "base");
    assert!(!dictation::dictation_hook_state(core).armed);

    let unusable = DictationSettings {
        enabled: true,
        shortcut_key: "   ".into(),
        model_id: "tiny".into(),
        ..quiet()
    };
    assert_eq!(
        dictation::set_dictation_settings(core, unusable),
        Err("Pick a key for the dictation shortcut".to_string())
    );
    assert_eq!(dictation::get_dictation_settings(core).model_id, "base", "not stored");
}

/// The settings the service holds.
#[test]
fn get_dictation_settings() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        dictation::get_dictation_settings(core).model_id,
        "cohere-transcribe-2-nano"
    );

    core.dictation.set_settings(DictationSettings {
        model_id: "base".into(),
        ..quiet()
    });
    assert_eq!(dictation::get_dictation_settings(core).model_id, "base");
}

/// Nothing while the panel is down, its status while it is up.
#[test]
fn get_dictation_panel_status() {
    use flashrail_core::dictation::panel::PanelStatus;

    let (_temp, built) = quietly();
    let core = built.core;
    assert_eq!(dictation::get_dictation_panel_status(core), None);

    flashrail_core::dictation::panel::show(core, PanelStatus::Transcribing).expect("shown");
    assert_eq!(dictation::get_dictation_panel_status(core), Some("transcribing".to_string()));
}

/// Listening from a start until a cancel.
#[test]
fn is_dictation_listening() {
    let (_temp, built) = quietly();
    let core = built.core;
    assert!(!dictation::is_dictation_listening(core));

    dictation::start_dictation(core).expect("started");
    assert!(dictation::is_dictation_listening(core));
    dictation::cancel_dictation(core);
    assert!(!dictation::is_dictation_listening(core));
}

/// The default microphone is recorded and the panel says listening; private
/// mode refuses before the microphone is asked.
#[test]
fn start_dictation() {
    let (_temp, built) = quietly();
    let core = built.core;
    core.dictation.set_paused(true);
    assert_eq!(
        dictation::start_dictation(core),
        Err("Private mode is on, so Flashrail is not listening.".to_string())
    );
    assert!(built.platform.calls().is_empty());

    core.dictation.set_paused(false);
    assert_eq!(dictation::start_dictation(core), Ok(()));
    assert_eq!(built.platform.calls(), vec![PlatformCall::RecordMicrophone(None)]);
    assert_eq!(dictation::get_dictation_panel_status(core), Some("listening".to_string()));
    dictation::cancel_dictation(core);
}

/// Nothing recording is nothing to confirm; a silent recording is dropped
/// and the panel goes, with nothing sent anywhere.
#[test]
fn confirm_dictation() {
    let (_temp, built) = quietly();
    let core = built.core;
    assert_eq!(dictation::confirm_dictation(core), Ok(()));

    dictation::start_dictation(core).expect("started");
    assert_eq!(dictation::confirm_dictation(core), Ok(()));
    assert!(!dictation::is_dictation_listening(core));
    assert_eq!(dictation::get_dictation_panel_status(core), None);
    assert_eq!(built.platform.calls(), vec![PlatformCall::RecordMicrophone(None)]);
    assert!(dictation::dictation_history(core).is_empty(), "nothing was transcribed");
}

/// With the confirmation on, the first cancel asks and the second stops.
#[test]
fn cancel_dictation() {
    let (_temp, built) = quietly();
    let core = built.core;
    core.dictation.set_settings(DictationSettings {
        confirm_cancel: true,
        ..quiet()
    });
    dictation::start_dictation(core).expect("started");

    dictation::cancel_dictation(core);
    assert!(dictation::is_dictation_listening(core), "only asked");
    assert_eq!(dictation::get_dictation_panel_status(core), Some("confirming".to_string()));
    dictation::cancel_dictation(core);
    assert!(!dictation::is_dictation_listening(core));
    assert_eq!(dictation::get_dictation_panel_status(core), None);
}

/// Every model offered, none downloaded; a model's file makes it downloaded.
#[test]
fn list_whisper_models() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let models = dictation::list_whisper_models(core);
    let small = models.iter().find(|one| one.id == "small.en").expect("small.en is offered");
    assert_eq!(small.size_bytes, 487_614_201);
    assert!(models.iter().all(|one| !one.installed));

    std::fs::create_dir_all(temp.path().join("whisper-models")).expect("the folder");
    std::fs::write(small_en(temp.path()), b"").expect("a stand-in model");
    let installed: Vec<String> = dictation::list_whisper_models(core)
        .into_iter()
        .filter(|one| one.installed)
        .map(|one| one.id)
        .collect();
    assert_eq!(installed, vec!["small.en".to_string()]);
}

/// The default, Cohere Nano, needs only its model: no whisper.cpp to fetch. A
/// whisper model with nothing here needs the model and the engine. Both here:
/// nothing to download, the engine named, no server running.
#[test]
fn get_local_dictation_status() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let fresh = dictation::get_local_dictation_status(core);
    assert_eq!(fresh.model_id, "cohere-transcribe-2-nano");
    assert!(fresh.engine_installed && !fresh.model_installed && !fresh.server_running);
    assert_eq!(fresh.download_bytes, 545_625_179);
    assert_eq!(fresh.engine_version, None);

    let small = || DictationSettings {
        model_id: "small.en".into(),
        ..quiet()
    };
    core.dictation.set_settings(small());
    let empty = dictation::get_local_dictation_status(core);
    assert!(!empty.engine_installed && !empty.model_installed && !empty.server_running);
    assert_eq!(empty.model_id, "small.en");
    assert_eq!(
        empty.download_bytes,
        487_614_201 + flashrail_core::dictation::engine::baseline().bytes
    );

    let ready = crate::support::data_dir();
    let version = stand_in_engine(ready.path());
    std::fs::create_dir_all(ready.path().join("whisper-models")).expect("the folder");
    std::fs::write(small_en(ready.path()), b"").expect("a stand-in model");
    let core = core_in(ready.path()).core;
    core.dictation.set_settings(small());
    let status = dictation::get_local_dictation_status(core);
    assert!(status.engine_installed && status.model_installed && !status.server_running);
    assert_eq!(status.download_bytes, 0);
    assert_eq!(status.engine_version, Some(version));
}

/// With an engine here, a model Flashrail does not offer is refused before anything is fetched.
#[test]
fn install_local_dictation() {
    let temp = crate::support::data_dir();
    stand_in_engine(temp.path());
    let core = core_in(temp.path()).core;

    assert_eq!(
        block(core, dictation::install_local_dictation(core, "nope".into())),
        Err("Unknown dictation model 'nope'".to_string())
    );
    assert!(!temp.path().join("whisper-models").exists());
}

/// One install runs at a time: the status names it so a panel opened part way can draw it,
/// a second is refused, and a stop reaches only a running one.
#[test]
fn stop_local_dictation_install() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert!(!dictation::stop_local_dictation_install(core), "nothing to stop");

    let claim = core
        .model_installs
        .begin("parakeet-v3")
        .expect("the slot is free");
    assert_eq!(
        dictation::get_local_dictation_status(core).installing.as_deref(),
        Some("parakeet-v3")
    );
    assert_eq!(
        block(core, dictation::install_local_dictation(core, "small.en".into())),
        Err("Another speech model is already downloading.".to_string())
    );
    assert!(dictation::stop_local_dictation_install(core));

    drop(claim);
    assert_eq!(dictation::get_local_dictation_status(core).installing, None);
}

/// Dictation that does not run on Flashrail's own server asks upstream nothing and
/// answers with what is installed.
#[test]
fn check_whisper_engine() {
    let temp = crate::support::data_dir();
    let version = stand_in_engine(temp.path());
    let core = core_in(temp.path()).core;
    core.dictation.set_settings(DictationSettings {
        provider_id: "groq".into(),
        ..quiet()
    });
    assert!(!flashrail_core::dictation::engine_update::runs_locally(core), "a service answers");

    let standing = block(core, dictation::check_whisper_engine(core, true));
    assert_eq!(standing.active, Some(version));
    assert!(standing.update.is_none() && standing.error.is_none());
}

/// No engine is nothing to update; the only one known is already the newest.
#[test]
fn update_whisper_engine() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        block(core, dictation::update_whisper_engine(core, false)),
        Err("whisper.cpp is not installed yet".to_string())
    );

    let installed = crate::support::data_dir();
    let version = stand_in_engine(installed.path());
    let core = core_in(installed.path()).core;
    assert_eq!(
        block(core, dictation::update_whisper_engine(core, false)),
        Err(format!("whisper.cpp {version} is already the newest"))
    );
}

/// A model Flashrail does not offer is refused, one not here was not removed, one here goes.
#[test]
fn remove_whisper_model() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        dictation::remove_whisper_model(core, "nope".into()),
        Err("Unknown dictation model 'nope'".to_string())
    );
    assert_eq!(dictation::remove_whisper_model(core, "small.en".into()), Ok(false));

    std::fs::create_dir_all(temp.path().join("whisper-models")).expect("the folder");
    std::fs::write(small_en(temp.path()), b"").expect("a stand-in model");
    assert_eq!(dictation::remove_whisper_model(core, "small.en".into()), Ok(true));
    assert!(!small_en(temp.path()).exists());
}

/// No hook armed and nothing recording, then the service's recording seen.
#[test]
fn dictation_hook_state() {
    let (_temp, built) = quietly();
    let core = built.core;
    let idle = dictation::dictation_hook_state(core);
    assert!(!idle.armed && !idle.recording, "{idle:?}");

    dictation::start_dictation(core).expect("started");
    assert!(dictation::dictation_hook_state(core).recording);
    dictation::cancel_dictation(core);
}

/// A stuck recording is let go and the panel goes.
#[test]
fn reset_dictation_hook() {
    let (_temp, built) = quietly();
    let core = built.core;
    dictation::start_dictation(core).expect("started");

    dictation::reset_dictation_hook(core);
    assert!(!dictation::is_dictation_listening(core));
    assert_eq!(dictation::get_dictation_panel_status(core), None);
    let state = dictation::dictation_hook_state(core);
    assert!(!state.listening && !state.trigger_held, "{state:?}");
}

/// Every dictation, newest first.
#[test]
fn dictation_history() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert!(dictation::dictation_history(core).is_empty());

    let (older, newer) = two_said(core);
    let ats: Vec<i64> = dictation::dictation_history(core).into_iter().map(|one| one.at).collect();
    assert_eq!(ats, vec![newer, older]);
}

/// Today counts the newer one; all time counts both.
#[test]
fn dictation_stats() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    two_said(core);

    let today = dictation::dictation_stats(core, Range::Today);
    assert_eq!((today.dictations, today.total_words), (1, 4));
    let all = dictation::dictation_stats(core, Range::AllTime);
    assert_eq!((all.dictations, all.total_words, all.spoken_seconds), (2, 7, 120));
}

/// The newest one.
#[test]
fn last_transcription() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert!(dictation::last_transcription(core).is_none());

    two_said(core);
    assert_eq!(
        dictation::last_transcription(core).map(|one| one.text),
        Some("the newer one here".to_string())
    );
}

/// One goes by when it was said; a time nothing was said matches nothing.
#[test]
fn forget_transcription() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (older, newer) = two_said(core);

    assert_eq!(dictation::forget_transcription(core, 1), Ok(false));
    assert_eq!(dictation::forget_transcription(core, newer), Ok(true));
    let ats: Vec<i64> = dictation::dictation_history(core).into_iter().map(|one| one.at).collect();
    assert_eq!(ats, vec![older]);
}

/// Everything goes, and how many is said.
#[test]
fn clear_dictation_history() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    two_said(core);

    assert_eq!(dictation::clear_dictation_history(core), Ok(2));
    assert!(dictation::dictation_history(core).is_empty());
}

/// Stopping a server that is not running leaves none running.
#[test]
fn stop_whisper_server() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    dictation::stop_whisper_server(core);
    assert!(!core.whisper.is_running());
}
