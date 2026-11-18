//! `dictation::service`: one dictation, from the recording to the text.

use sill_core::dictation::models::DictationSettings;

/// A cloud provider and a whisper server somebody named are used as
/// configured, with no server started; the bundled server is asked for only
/// when "local" names no address, and its absence is the error.
#[test]
fn local_provider_config() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let config = |settings: &DictationSettings| {
        core.threads
            .handle()
            .block_on(sill_core::dictation::service::local_provider_config(core, settings))
    };

    let cloud = DictationSettings {
        provider_id: "groq".to_string(),
        ..DictationSettings::default()
    };
    let (provider, lease) = config(&cloud).expect("a cloud provider needs no server");
    assert!(lease.is_none());
    assert_eq!(provider.base_url, cloud.provider.base_url);

    let mut elsewhere = DictationSettings {
        provider_id: "local".to_string(),
        ..DictationSettings::default()
    };
    elsewhere.provider.base_url = Some(" http://192.0.2.7:8080 ".to_string());
    let (provider, lease) = config(&elsewhere).expect("a named server is used as named");
    assert!(lease.is_none());
    assert_eq!(provider.base_url.as_deref(), Some(" http://192.0.2.7:8080 "));

    let bundled = DictationSettings {
        provider_id: "local".to_string(),
        ..DictationSettings::default()
    };
    let Err(missing) = config(&bundled) else {
        panic!("the bundled server is not installed");
    };
    assert!(missing.to_string().contains("not installed"), "{missing}");
    assert!(!core.whisper.is_running());
}
