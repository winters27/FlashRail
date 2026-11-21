//! `tts`: reading text aloud.
//!
//! Nothing here speaks: a case reads the settings and asks for silence, and
//! the voices are stand-ins.

pub mod piper;

use flashrail_core::tts::Engine;

use crate::support::core_in;

/// The settings are the ones the core's preferences hold.
#[test]
fn settings_of() {
    let read = |built: &crate::support::Built| {
        built
            .core
            .threads
            .handle()
            .block_on(flashrail_core::tts::settings_of(built.core))
    };

    let empty = crate::support::data_dir();
    assert_eq!(
        read(&core_in(empty.path())).engine,
        Engine::System,
        "nothing set up uses the system voice"
    );

    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "tts": { "engine": "piper", "piperVoice": "en_GB-alba-medium" } }"#,
    )
    .expect("the preferences");
    let settings = read(&core_in(temp.path()));
    assert_eq!(settings.engine, Engine::Piper);
    assert_eq!(settings.piper_voice, "en_GB-alba-medium");
}

/// Reading goes to the engine the core's preferences name, and each says why
/// it cannot read before anything is heard: blank text, a downloaded voice
/// that is not there, a voice service with no address.
#[test]
fn aloud() {
    let say = |preferences: Option<&str>, text: &str| {
        let temp = crate::support::data_dir();
        if let Some(preferences) = preferences {
            std::fs::write(temp.path().join("preferences.json"), preferences)
                .expect("the preferences");
        }
        let built = core_in(temp.path());
        built
            .core
            .threads
            .handle()
            .block_on(flashrail_core::tts::aloud(built.core, text))
    };

    assert_eq!(say(None, "  \n"), Err("There is nothing to read".to_string()));
    assert_eq!(
        say(
            Some(r#"{ "tts": { "engine": "piper", "piperVoice": "en_GB-alba-medium" } }"#),
            "read this"
        ),
        Err(
            "The en_GB-alba-medium voice is not downloaded yet. Get it in Settings under Speech."
                .to_string()
        )
    );
    assert_eq!(
        say(Some(r#"{ "tts": { "engine": "http" } }"#), "read this"),
        Err("No address is set for the voice. Put one in Settings.".to_string())
    );
}

/// Asking for silence when nothing ever spoke is not an error, and it starts
/// no voice.
#[test]
fn stop() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert_eq!(flashrail_core::tts::stop(built.core), Ok(()));
    assert!(
        !built
            .core
            .threads
            .live()
            .iter()
            .any(|(name, _)| name == "flashrail-speech"),
        "no voice was started to be quiet"
    );
}
