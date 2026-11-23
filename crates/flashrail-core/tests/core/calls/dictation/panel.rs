//! `dictation::panel`: what the dictation panel is told.

use flashrail_core::dictation::panel::DictationBands;

/// A frame of the waveform goes out on the core's bus as it was measured.
#[test]
fn publish_bands() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = seen.clone();
    let _listening = core
        .bus
        .subscribe::<DictationBands>(move |bands| into.lock().unwrap().push(bands.clone()));

    flashrail_core::dictation::panel::publish_bands(core, &[0.1, 0.9]);

    assert_eq!(*seen.lock().unwrap(), vec![vec![0.1f32, 0.9]]);
}

/// The panel is asked for, then its status recorded and told; a presenter that
/// cannot draw it fails the show before anything is recorded.
#[test]
fn show() {
    use flashrail_core::dictation::panel::{DictationStatus, PanelStatus};
    use flashrail_core::presenter::{Call, Window};

    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = seen.clone();
    let _listening = core
        .bus
        .subscribe::<DictationStatus>(move |status| into.lock().unwrap().push(*status));

    let refused = flashrail_core::dictation::panel::show(core, PanelStatus::Listening);
    assert!(matches!(
        refused,
        Err(flashrail_core::dictation::error::DictationError::NotFound(_))
    ));
    assert_eq!(*core.dictation_panel.0.lock().unwrap(), None);
    assert!(seen.lock().unwrap().is_empty(), "nothing was told about a panel that is not up");

    built.shell.draws(Window::Dictation);
    flashrail_core::dictation::panel::show(core, PanelStatus::Transcribing).expect("drawn");
    assert_eq!(*core.dictation_panel.0.lock().unwrap(), Some(PanelStatus::Transcribing));
    assert_eq!(*seen.lock().unwrap(), vec![PanelStatus::Transcribing]);
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::Open(Window::Dictation, "dictation".to_string()),
            Call::Open(Window::Dictation, "dictation".to_string()),
        ]
    );
}

/// The panel is told to go, its status cleared, and the release armed behind a
/// panel that was up; a hide with nothing up arms nothing.
#[test]
fn hide() {
    use flashrail_core::dictation::panel::{DictationHidden, PanelStatus};
    use flashrail_core::presenter::Window;

    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;
    let hidden = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hidden.clone();
    let _listening = core.bus.subscribe::<DictationHidden>(move |_| {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let wait = |release: tokio::task::JoinHandle<bool>| {
        core.threads.handle().block_on(release).expect("the timer ran")
    };

    // The earlier release's moment comes after the hide, not after a time the hide might miss.
    let (go, earlier) = crate::support::release_when_told(core);
    flashrail_core::dictation::panel::hide(core).expect("a hide with nothing up");
    drop(go);
    assert!(wait(earlier), "nothing was up, so nothing was armed over the earlier release");

    built.shell.draws(Window::Dictation);
    flashrail_core::dictation::panel::show(core, PanelStatus::Listening).expect("drawn");
    let (go, earlier) = crate::support::release_when_told(core);
    flashrail_core::dictation::panel::hide(core).expect("hidden");
    drop(go);
    assert!(!wait(earlier), "the panel going away armed a release of its own");
    assert_eq!(*core.dictation_panel.0.lock().unwrap(), None);
    assert_eq!(hidden.load(std::sync::atomic::Ordering::SeqCst), 2, "each hide tells the panel");
}
