//! `dictation::engine_update`: whether the engine is Sill's to keep current, and how it asks.

use sill_core::dictation::models::DictationSettings;

/// Only the bundled whisper.cpp server is Sill's engine: a cloud provider, a
/// whisper server somebody named and a Parakeet model are not.
#[test]
fn runs_locally() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let with = |settings: DictationSettings| {
        core.dictation.set_settings(settings);
        sill_core::dictation::engine_update::runs_locally(core)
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
            .block_on(sill_core::dictation::engine_update::github_token(core))
    };

    assert_eq!(token(None), None);
    assert_eq!(token(Some("   ")), None, "a blank token is no token");
    assert_eq!(token(Some("ghp_example")).as_deref(), Some("ghp_example"));
}
