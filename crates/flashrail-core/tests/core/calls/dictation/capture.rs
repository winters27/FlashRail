//! `dictation::capture`: recording through the platform's microphone.

use flashrail_core::dictation::capture::{microphones, CaptureSession};
use flashrail_core::dictation::models::{AudioInputDevice, CaptureFormat};
use flashrail_core::platform::{FakeMicrophone, PlatformCall};

/// The microphone named is asked of the platform and recorded on a thread of
/// the register; stopping lets it go and hands back what it heard, mixed to
/// mono at the rate it opened with. A device that will not open is the
/// error, and a quit ends a recording in progress.
#[test]
fn start() {
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let (core, platform) = (built.core, built.platform);
    let headset = AudioInputDevice {
        id: "headset".to_string(),
        name: "Headset".to_string(),
        is_default: false,
    };
    platform.set_microphone(FakeMicrophone {
        devices: vec![headset.clone()],
        format: CaptureFormat {
            sample_rate: 48_000,
            channels: 2,
        },
        hears: vec![0.5, 0.1, -0.5, -0.1],
        refuses: None,
    });
    assert_eq!(microphones(core).expect("the microphones"), vec![headset]);

    let session = CaptureSession::start(core, Some("headset")).expect("the headset opens");
    assert_eq!(
        session.format(),
        CaptureFormat {
            sample_rate: 48_000,
            channels: 2
        }
    );
    assert_eq!(platform.recording(), 1);
    assert!(core
        .threads
        .live()
        .iter()
        .any(|(name, _)| name == "flashrail-microphone"));
    let clip = session.stop();
    assert_eq!(platform.recording(), 0, "stopping lets the device go");
    assert_eq!(clip.sample_rate, 48_000);
    assert_eq!(clip.samples.len(), 2);
    assert!((clip.samples[0] - 0.3).abs() < 1e-6 && (clip.samples[1] + 0.3).abs() < 1e-6);
    assert!(platform
        .calls()
        .contains(&PlatformCall::RecordMicrophone(Some("headset".to_string()))));

    platform.set_microphone(FakeMicrophone {
        refuses: Some("The microphone is in use".to_string()),
        ..FakeMicrophone::default()
    });
    let Err(refused) = CaptureSession::start(core, None) else {
        panic!("a microphone that will not open is refused");
    };
    assert!(refused.to_string().contains("in use"), "{refused}");
    assert_eq!(platform.recording(), 0);

    platform.set_microphone(FakeMicrophone::default());
    let _left = CaptureSession::start(core, None).expect("the default opens");
    assert_eq!(platform.recording(), 1);
    let report = core.shutdown();
    assert!(report.not_stopped.is_empty(), "{report:?}");
    assert_eq!(platform.recording(), 0, "a quit ends the recording");
}
