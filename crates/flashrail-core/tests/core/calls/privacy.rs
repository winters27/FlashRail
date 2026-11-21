//! `privacy`: private mode, read from the preferences when the core is built,
//! and the standing report that says it is on.

use crate::support::core_in;

/// A core built over preferences with private mode on refuses a picture from
/// the start, and the report is raised while it is on and withdrawn when it goes off.
#[test]
fn report() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "privacy": { "paused": true } }"#,
    )
    .expect("the preferences");
    let core = core_in(temp.path()).core;

    assert_eq!(
        flashrail_core::privacy::allow(&core.privacy).err().as_deref(),
        Some("Private mode is on, so Flashrail is not capturing the screen.")
    );

    flashrail_core::privacy::report(core, true);
    let raised: Vec<_> = core
        .status
        .all()
        .into_iter()
        .filter(|trouble| trouble.id == "privacy")
        .map(|trouble| (trouble.message, trouble.section))
        .collect();
    assert_eq!(
        raised,
        vec![(
            "Private mode is on. The clipboard history, dictation and screen capture are all \
             paused until it is switched off."
                .to_string(),
            Some("general".to_string())
        )]
    );

    flashrail_core::privacy::report(core, false);
    assert!(core.status.all().iter().all(|trouble| trouble.id != "privacy"));

    let off = crate::support::data_dir();
    let open = core_in(off.path()).core;
    assert!(
        flashrail_core::privacy::allow(&open.privacy).is_ok(),
        "with no preferences private mode is off"
    );
}
