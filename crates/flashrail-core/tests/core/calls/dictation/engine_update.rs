//! `dictation::engine_update`: whether the engine is Flashrail's to keep current, and how it asks.

use flashrail_core::dictation::models::DictationSettings;

/// Only the bundled whisper.cpp server is Flashrail's engine: a cloud provider, a
/// whisper server somebody named and a Parakeet model are not.
#[test]
fn runs_locally() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let with = |settings: DictationSettings| {
        core.dictation.set_settings(settings);
        flashrail_core::dictation::engine_update::runs_locally(core)
    };
    let local = || DictationSettings {
        provider_id: "local".to_string(),
        model_id: "small.en".to_string(),
        ..DictationSettings::default()
    };

    assert!(with(local()), "the bundled server on a whisper model");
    assert!(!with(DictationSettings {
        provider_id: "groq".to_string(),
        ..local()
    }));
    let mut named = local();
    named.provider.base_url = Some("http://192.0.2.7:8080".to_string());
    assert!(!with(named), "a server somebody named");
    assert!(!with(DictationSettings {
        model_id: "parakeet-v3".to_string(),
        ..local()
    }));
}

/// The store's token from the preferences the core was built on, and none when it is blank.
#[test]
fn github_token() {
    let token = |written: Option<&str>| {
        let temp = crate::support::data_dir();
        if let Some(token) = written {
            std::fs::write(
                temp.path().join("preferences.json"),
                format!(r#"{{ "store": {{ "githubToken": "{token}" }} }}"#),
            )
            .expect("the preferences are written");
        }
        let core = crate::support::core_in(temp.path()).core;
        core.threads
            .handle()
            .block_on(flashrail_core::dictation::engine_update::github_token(core))
    };

    assert_eq!(token(None), None);
    assert_eq!(token(Some("   ")), None, "a blank token is no token");
    assert_eq!(token(Some("ghp_example")).as_deref(), Some("ghp_example"));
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

/// Nothing is asked upstream for an engine that is not here, nor for
/// dictation a service answers; the standing names what is installed.
#[test]
fn check() {
    use flashrail_core::dictation::engine_update::check;

    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let none = core.threads.handle().block_on(check(core, true));
    assert_eq!(none.active, None, "the bundled server, with no engine yet");
    assert!(none.update.is_none() && none.error.is_none());

    let installed = crate::support::data_dir();
    let version = stand_in_engine(installed.path());
    let core = crate::support::core_in(installed.path()).core;
    core.dictation.set_settings(DictationSettings {
        provider_id: "groq".to_string(),
        ..DictationSettings::default()
    });
    let standing = core.threads.handle().block_on(check(core, true));
    assert_eq!(standing.active, Some(version));
    assert!(standing.update.is_none() && standing.error.is_none());
}

/// No engine is nothing to update; with no newer build known, the one here is the newest.
#[test]
fn apply() {
    use flashrail_core::dictation::engine_update::apply;

    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    assert_eq!(
        core.threads.handle().block_on(apply(core, false)).map_err(|err| err.to_string()),
        Err("whisper.cpp is not installed yet".to_string())
    );

    let installed = crate::support::data_dir();
    let version = stand_in_engine(installed.path());
    let core = crate::support::core_in(installed.path()).core;
    assert_eq!(
        core.threads.handle().block_on(apply(core, true)).map_err(|err| err.to_string()),
        Err(format!("whisper.cpp {version} is already the newest"))
    );
}

/// With no model downloaded there is nothing to load, so the build is not started.
#[test]
fn prove() {
    let temp = crate::support::data_dir();
    let version = stand_in_engine(temp.path());
    let core = crate::support::core_in(temp.path()).core;
    let engine = flashrail_core::dictation::engine::Engine {
        exe: temp
            .path()
            .join("whisper-engine")
            .join(&version)
            .join(flashrail_core::dictation::engine::ENTRY),
        version,
    };

    let proved = core
        .threads
        .handle()
        .block_on(flashrail_core::dictation::engine_update::prove(core, &engine));
    assert!(proved.is_ok(), "{proved:?}");
    assert!(!core.whisper.is_running());
}

/// With an engine here, a model Flashrail does not offer is refused before anything is fetched.
#[test]
fn setup() {
    let temp = crate::support::data_dir();
    stand_in_engine(temp.path());
    let core = crate::support::core_in(temp.path()).core;

    assert_eq!(
        core.threads
            .handle()
            .block_on(flashrail_core::dictation::engine_update::setup(core, "nope"))
            .map_err(|err| err.to_string()),
        Err("Unknown dictation model 'nope'".to_string())
    );
    assert!(!temp.path().join("whisper-models").exists());
}
