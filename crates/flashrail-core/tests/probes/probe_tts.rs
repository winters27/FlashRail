//! Does this machine actually speak?
//!
//! Ignored by default: it makes a noise. Run it deliberately.
//!
//!     cargo test --test probe_tts -- --ignored --nocapture
use flashrail_core::tts::sapi::Sapi;

#[test]
#[ignore]
fn it_says_something_out_loud() {
    // The voice's thread is in a core's register: one built on the fakes.
    let data = tempfile::tempdir().expect("a data folder");
    let paths = flashrail_core::paths::Paths::new(
        data.path().to_path_buf(),
        flashrail_core::paths::Install::Development,
        data.path(),
        &flashrail_core::paths::workspace_root(),
    );
    let core = flashrail_core::core::Core::build(
        flashrail_core::core::Config {
            paths,
            startup: std::sync::Arc::new(flashrail_core::startup::FakeStartup::new()),
        },
        std::sync::Arc::new(flashrail_core::presenter::FakeShell::new()),
        std::sync::Arc::new(flashrail_core::platform::FakePlatform::new()),
    )
    .expect("a core");

    let voice = Sapi::default();
    let start = std::time::Instant::now();
    voice.aloud(core, "Flashrail can read this out loud.").expect("spoke");
    println!(
        "  Speak returned in {} ms (async, so it is still talking)",
        start.elapsed().as_millis()
    );
    std::thread::sleep(std::time::Duration::from_millis(2500));
    voice.stop().expect("stopped");
    println!("  stopped cleanly");
}
