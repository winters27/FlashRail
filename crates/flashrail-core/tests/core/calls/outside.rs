//! `outside`: a `flashrail://` link or `flashrail run`, run on the core's actions behind its approval card.

use std::time::{Duration, Instant};

use flashrail_core::platform::PlatformCall;
use flashrail_core::reach::{Ask, Trust};

use crate::support::core_in;

fn ask(trust: Trust, action: &str, target: &str) -> Ask {
    Ask {
        trust,
        action: action.into(),
        target: target.into(),
        kind: None,
        argument: None,
    }
}

fn refused(core: &'static flashrail_core::core::Core) -> Option<String> {
    core.status
        .all()
        .into_iter()
        .find(|one| one.id == "outside:refused")
        .map(|one| one.message)
}

/// A link asks first: yes opens the file through the platform, no does nothing and files nothing.
#[test]
fn run() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let file = temp.path().join("notes.txt");
    std::fs::write(&file, b"x").expect("a file to open");
    let file = file.to_string_lossy().into_owned();

    for allowed in [false, true] {
        let running = core
            .threads
            .handle()
            .spawn(flashrail_core::outside::run(core, ask(Trust::Link, "flashrail.launch", &file)));
        let deadline = Instant::now() + Duration::from_secs(10);
        let card = loop {
            if let Some(card) = core.approval.outstanding() {
                break card;
            }
            assert!(Instant::now() < deadline, "no card was raised");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(card.touches.contains("flashrail:// link"), "{}", card.touches);
        core.approval.decide(&card.id, allowed);
        core.threads.handle().block_on(running).expect("the link ran");
    }

    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: file.clone(),
            with: None
        }],
        "only the yes opened it"
    );
    assert_eq!(refused(core), None, "a no is the person's answer, not a fault");

    core.threads
        .handle()
        .block_on(flashrail_core::outside::run(core, ask(Trust::Shell, "test.nothing", &file)));
    assert_eq!(refused(core).as_deref(), Some("Flashrail has no action called test.nothing."));

    core.threads
        .handle()
        .block_on(flashrail_core::outside::run(core, ask(Trust::Link, "flashrail.file.rename", &file)));
    assert!(
        refused(core).is_some_and(|said| said != "Flashrail has no action called test.nothing."),
        "a link may not name an action outside its list"
    );
}
