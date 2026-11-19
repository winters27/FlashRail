//! `ai::tools`: what the model is allowed to read, asked through the approval card.

use serde_json::{json, Value};
use sill_core::platform::{FakeScreen, PlatformCall};

use crate::support::core_in;

/// Runs `asking` on the core's runtime and answers the card it raises with `allowed`.
fn answered<F>(core: &'static sill_core::core::Core, allowed: bool, asking: F) -> F::Output
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let running = core.threads.handle().spawn(asking);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let card = loop {
        if let Some(card) = core.approval.outstanding() {
            break card;
        }
        assert!(std::time::Instant::now() < deadline, "no card was raised");
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    core.approval.decide(&card.id, allowed);
    core.threads.handle().block_on(running).expect("the asking ran")
}

/// A yes lets the reading go ahead; a no answers with the refusal the model is shown.
#[test]
fn ask() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let yes = answered(
        core,
        true,
        sill_core::ai::tools::ask(core, "Read a file", r"C:\outside\a.txt", "your files"),
    );
    assert_eq!(yes, None);

    let no = answered(
        core,
        false,
        sill_core::ai::tools::ask(core, "Read a file", r"C:\outside\a.txt", "your files"),
    );
    assert_eq!(
        no,
        Some(json!({
            "refused": true,
            "note": "They said no to Read a file. Do not ask for it again.",
        }))
    );
}

/// With no screen there is nothing to ask about; a refused card reads
/// nothing; private mode refuses after a yes, before the screen is read.
#[test]
fn read_screen() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let none = core
        .threads
        .handle()
        .block_on(sill_core::ai::tools::read_screen(core, &json!({})));
    assert_eq!(none, json!({ "error": "No screens were found." }));
    assert!(core.approval.outstanding().is_none(), "nothing was asked");

    built.platform.set_screen(FakeScreen {
        area: (0, 0, 4, 2),
        bgra: [0, 0, 0, 255],
    });
    let refused: Value = answered(core, false, async move {
        sill_core::ai::tools::read_screen(core, &json!({})).await
    });
    assert_eq!(
        refused,
        json!({
            "refused": true,
            "note": "They said no to Read the screen. Do not ask for it again.",
        })
    );

    core.privacy.set(true);
    let private: Value = answered(core, true, async move {
        sill_core::ai::tools::read_screen(core, &json!({})).await
    });
    assert_eq!(
        private,
        json!({ "error": "Private mode is on, so Sill is not capturing the screen." })
    );
    assert!(
        !built
            .platform
            .calls()
            .iter()
            .any(|call| matches!(call, PlatformCall::CaptureRegion(_))),
        "the screen was never read"
    );
}

/// The radios come from the core's reading of the switches, not a second one.
#[test]
fn system_state() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    // The reading the core holds for its second; the tool must answer from it.
    built.core.fresh_live.get(|| sill_core::system::Live {
        muted: false,
        dark: false,
        wifi: Some(true),
        bluetooth: Some(false),
        output: String::new(),
    });

    let state = sill_core::ai::tools::system_state(built.core);

    assert_eq!(state["wifi_on"], json!(true));
    assert_eq!(state["bluetooth_on"], json!(false));
    for key in ["volume_percent", "muted", "dark_mode"] {
        assert!(state.get(key).is_some(), "{key} is said");
    }
}
