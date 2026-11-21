//! `dictation::models`: what dictation tells the windows.

use flashrail_core::dictation::models::{DictationSetup, SetupProgress};

/// Each setup stage goes out on the core's bus as `dictation:setup`, in order and as it is.
#[test]
fn publish() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = seen.clone();
    let _listening = core.bus.subscribe::<DictationSetup>(move |stage| {
        into.lock()
            .unwrap()
            .push(serde_json::to_value(stage).expect("a stage serialises"));
    });

    SetupProgress::Model {
        bytes_downloaded: 5,
        total_bytes: 10,
    }
    .publish(core);
    SetupProgress::Ready.publish(core);

    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            serde_json::json!({ "stage": "model", "bytesDownloaded": 5, "totalBytes": 10 }),
            serde_json::json!({ "stage": "ready" }),
        ]
    );
}
