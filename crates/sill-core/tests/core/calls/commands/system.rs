//! `commands::system`: the capture overlay's frozen screen and the rectangle it hands back.

use sill_core::commands::system::{Purpose, Region};
use sill_core::platform::FakeScreen;
use sill_core::presenter::{Call, Window};

use crate::support::{core_in, Built};

/// A core whose presenter draws the overlay, over a 4 by 2 screen starting left of the primary.
fn drawn() -> (tempfile::TempDir, Built) {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.shell.draws(Window::Capture);
    built.platform.set_screen(FakeScreen {
        area: (-4, 0, 4, 2),
        bgra: [1, 2, 3, 255],
    });
    (temp, built)
}

fn up(built: &Built) {
    built
        .core
        .threads
        .handle()
        .block_on(sill_core::commands::system::put_overlay_up(built.core))
        .expect("the overlay is up");
}

/// The screen frozen at the press is handed back once, with where it starts.
#[test]
fn forget_frozen() {
    let (_temp, built) = drawn();
    up(&built);

    let frozen = sill_core::commands::system::forget_frozen(built.core).expect("frozen");
    assert_eq!((frozen.left, frozen.top), (-4, 0));
    assert_eq!((frozen.shot.width, frozen.shot.height), (4, 2));
    assert_eq!(frozen.shot.pixels, [1, 2, 3, 255].repeat(8));
    assert!(sill_core::commands::system::forget_frozen(built.core).is_none());
}

/// Only the overlay is served the frozen screen, and only while one is held.
#[test]
fn serve_frozen() {
    let (_temp, built) = drawn();
    let core = built.core;
    assert_eq!(sill_core::commands::system::serve_frozen(core, Window::Capture), Err(404));

    up(&built);
    assert_eq!(sill_core::commands::system::serve_frozen(core, Window::Launcher), Err(403));
    assert_eq!(sill_core::commands::system::serve_frozen(core, Window::Markup), Err(403));
    let png = sill_core::commands::system::serve_frozen(core, Window::Capture).expect("served");
    let (_, width, height) = sill_core::ocr::bgra_from_png(&png).expect("a PNG");
    assert_eq!((width, height), (4, 2));
}

/// Whoever waits for a choice hears at once that there will be none.
#[test]
fn forget_choice() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (sender, mut hears) = tokio::sync::oneshot::channel::<Region>();
    *core.choosing.0.lock().unwrap() = Some((Purpose::Qr, sender));
    assert_eq!(sill_core::commands::system::overlay_purpose(core), Purpose::Qr);

    sill_core::commands::system::forget_choice(core);
    assert!(matches!(
        hears.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert_eq!(sill_core::commands::system::overlay_purpose(core), Purpose::Copy);
}

/// The overlay goes up for the purpose and the rectangle handed back is the
/// answer; a presenter that cannot draw it leaves nobody waiting.
#[test]
fn choose_region() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    built.platform.set_screen(FakeScreen {
        area: (0, 0, 4, 2),
        bgra: [0, 0, 0, 255],
    });

    let refused = core
        .threads
        .handle()
        .block_on(sill_core::commands::system::choose_region(core, Purpose::Colour));
    assert_eq!(refused, Err("the Capture window is not drawn natively yet".to_string()));
    assert!(core.choosing.0.lock().unwrap().is_none(), "nobody is left waiting");

    built.shell.draws(Window::Capture);
    let choosing = core
        .threads
        .handle()
        .spawn(sill_core::commands::system::choose_region(core, Purpose::Colour));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !built.shell.calls().contains(&Call::Open(Window::Capture, "capture".to_string())) {
        assert!(std::time::Instant::now() < deadline, "the overlay was never asked for");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(sill_core::commands::system::overlay_purpose(core), Purpose::Colour);

    let region = Region { left: 1, top: 1, width: 1, height: 1 };
    core.threads
        .handle()
        .block_on(sill_core::commands::system::hand_back(core, region))
        .expect("somebody was waiting");
    let chosen = core.threads.handle().block_on(choosing).expect("the choice ran");
    assert_eq!(chosen, Ok(Region { left: 1, top: 1, width: 1, height: 1 }));
    assert!(core.dismiss_on_blur.dismisses(), "the overlay's hold went with it");
}
