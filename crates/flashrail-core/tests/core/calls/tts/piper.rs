//! `tts::piper`: turning text into a clip with the downloaded voice.
//!
//! Stand-in batch files take the voice's place: nothing is spoken, and a
//! clip is only a file in the case's folder.

use crate::support::core_in;

/// The voice is started by the function it is handed, from beside its own
/// program, with the text on its standard input and the clip's path on its
/// command line; a voice that fails says why.
#[test]
fn run() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let started = std::sync::Mutex::new(Vec::new());
    let start = |spec: &flashrail_core::helper::Spec, tree: Option<&flashrail_core::job::Job>| {
        started
            .lock()
            .unwrap()
            .push(spec.dir().map(std::path::Path::to_path_buf));
        built.core.spawn_helper(spec, tree)
    };

    let voice = temp.path().join("voice.cmd");
    std::fs::write(&voice, "@findstr \"^\" > %4\r\n").expect("a stand-in voice");
    let model = temp.path().join("en_US-model.onnx");
    let clip = temp.path().join("out.wav");

    flashrail_core::tts::piper::run(&start, &voice, &model, &clip, "read this aloud")
        .expect("the voice ran");
    assert_eq!(
        std::fs::read_to_string(&clip).expect("the clip").trim(),
        "read this aloud",
        "the text went in on standard input and the clip came out where it was named"
    );
    assert_eq!(
        *started.lock().unwrap(),
        vec![Some(temp.path().to_path_buf())],
        "run from beside its own program"
    );

    let broken = temp.path().join("broken.cmd");
    std::fs::write(&broken, "@echo the model is damaged 1>&2\r\n@exit /b 1\r\n")
        .expect("a stand-in voice that fails");
    assert_eq!(
        flashrail_core::tts::piper::run(&start, &broken, &model, &clip, "anything"),
        Err("the model is damaged".to_string())
    );
}
