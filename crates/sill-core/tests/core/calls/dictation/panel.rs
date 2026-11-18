//! `dictation::panel`: what the dictation panel is told.

use sill_core::dictation::panel::DictationBands;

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

    sill_core::dictation::panel::publish_bands(core, &[0.1, 0.9]);

    assert_eq!(*seen.lock().unwrap(), vec![vec![0.1f32, 0.9]]);
}
