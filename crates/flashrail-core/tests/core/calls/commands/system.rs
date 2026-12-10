//! `commands::system`: the capture overlay's frozen screen and the rectangle it hands back.

use flashrail_core::commands::system::{Purpose, Region};
use flashrail_core::platform::FakeScreen;
use flashrail_core::presenter::{Call, Window};

use std::time::Duration;

use crate::support::{core_in, Built};

/// A core whose presenter draws the overlay, over a 4 by 2 screen starting left of the primary.
fn drawn() -> (crate::support::DataDir, Built) {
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
        .block_on(flashrail_core::commands::system::put_overlay_up(built.core))
        .expect("the overlay is up");
}

/// The screen frozen at the press is handed back once, with where it starts.
#[test]
fn forget_frozen() {
    let (_temp, built) = drawn();
    up(&built);

    let frozen = flashrail_core::commands::system::forget_frozen(built.core).expect("frozen");
    assert_eq!((frozen.left, frozen.top), (-4, 0));
    assert_eq!((frozen.shot.width, frozen.shot.height), (4, 2));
    assert_eq!(frozen.shot.pixels, [1, 2, 3, 255].repeat(8));
    assert!(flashrail_core::commands::system::forget_frozen(built.core).is_none());
}

/// Only the overlay is served the frozen screen, and only while one is held.
#[test]
fn serve_frozen() {
    let (_temp, built) = drawn();
    let core = built.core;
    assert_eq!(flashrail_core::commands::system::serve_frozen(core, Window::Capture), Err(404));

    up(&built);
    assert_eq!(flashrail_core::commands::system::serve_frozen(core, Window::Launcher), Err(403));
    assert_eq!(flashrail_core::commands::system::serve_frozen(core, Window::Markup), Err(403));
    let png = flashrail_core::commands::system::serve_frozen(core, Window::Capture).expect("served");
    let (_, width, height) = flashrail_core::ocr::bgra_from_png(&png).expect("a PNG");
    assert_eq!((width, height), (4, 2));
}

/// Whoever waits for a choice hears at once that there will be none.
#[test]
fn forget_choice() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (sender, mut hears) = tokio::sync::oneshot::channel::<Region>();
    *core.choosing.0.lock().unwrap() = Some((Purpose::Qr, sender));
    assert_eq!(flashrail_core::commands::system::overlay_purpose(core), Purpose::Qr);

    flashrail_core::commands::system::forget_choice(core);
    assert!(matches!(
        hears.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert_eq!(flashrail_core::commands::system::overlay_purpose(core), Purpose::Copy);
}

/// Two pixels of blue 10, green 20, red 30, with no alpha.
fn two_pixels() -> flashrail_core::capture::Shot {
    flashrail_core::capture::Shot {
        pixels: [10, 20, 30, 0].repeat(2),
        width: 2,
        height: 1,
    }
}

/// A picture always reaches the clipboard, opaque and red first; the editor
/// opens on it when the setting says so and a presenter can draw it, and
/// otherwise nothing of it is kept.
#[test]
fn after_capture() {
    use flashrail_core::platform::{ClipboardImage, PlatformCall};

    let copied = PlatformCall::SetClipboardImage(ClipboardImage {
        width: 2,
        height: 1,
        rgba: [30, 20, 10, 255].repeat(2),
    });

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let after = |shot| {
        core.threads
            .handle()
            .block_on(flashrail_core::commands::system::after_capture(core, shot))
    };

    after(two_pixels()).expect("copied, with nothing to edit it in");
    assert_eq!(built.platform.calls(), vec![copied.clone()]);
    assert_eq!(built.shell.calls(), vec![Call::Open(Window::Markup, "markup".to_string())]);
    assert!(core.marking.0.lock().unwrap().is_none(), "no editor, so nothing is held for one");

    built.shell.draws(Window::Markup);
    after(two_pixels()).expect("copied and opened");
    let held = core.marking.0.lock().unwrap().clone().expect("held for the editor");
    let (_, width, height) = flashrail_core::ocr::bgra_from_png(&held).expect("a PNG");
    assert_eq!((width, height), (2, 1));

    let copying = crate::support::data_dir();
    std::fs::write(
        copying.path().join("preferences.json"),
        r#"{ "screenshot": { "after": "copy" } }"#,
    )
    .expect("the preferences");
    let only = core_in(copying.path());
    only.shell.draws(Window::Markup);
    only.core
        .threads
        .handle()
        .block_on(flashrail_core::commands::system::after_capture(only.core, two_pixels()))
        .expect("copied");
    assert_eq!(only.platform.calls(), vec![copied]);
    assert!(only.shell.calls().is_empty(), "the editor is not asked for");
    assert!(only.core.marking.0.lock().unwrap().is_none());
}

/// The picture held for the editor is dropped.
#[test]
fn forget_marking() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    *core.marking.0.lock().unwrap() = Some(vec![1, 2, 3]);

    flashrail_core::commands::system::forget_marking(core);
    assert!(core.marking.0.lock().unwrap().is_none());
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
        .block_on(flashrail_core::commands::system::choose_region(core, Purpose::Colour));
    assert_eq!(refused, Err("the Capture window is not drawn natively yet".to_string()));
    assert!(core.choosing.0.lock().unwrap().is_none(), "nobody is left waiting");

    built.shell.draws(Window::Capture);
    let choosing = core
        .threads
        .handle()
        .spawn(flashrail_core::commands::system::choose_region(core, Purpose::Colour));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !built.shell.calls().contains(&Call::Open(Window::Capture, "capture".to_string())) {
        assert!(std::time::Instant::now() < deadline, "the overlay was never asked for");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(flashrail_core::commands::system::overlay_purpose(core), Purpose::Colour);

    let region = Region { left: 1, top: 1, width: 1, height: 1 };
    core.threads
        .handle()
        .block_on(flashrail_core::commands::system::hand_back(core, region))
        .expect("somebody was waiting");
    let chosen = core.threads.handle().block_on(choosing).expect("the choice ran");
    assert_eq!(chosen, Ok(Region { left: 1, top: 1, width: 1, height: 1 }));
    built.shell.run_pending();
    assert!(core.dismiss_on_blur.dismisses(), "the overlay's hold went with it");
}

/// An arrangement of one window, from a program no window on this machine belongs to.
fn one_window(name: &str, path: &str) -> flashrail_core::profiles::Profile {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "windows": [{
            "app": "flashrail-test-nothing-runs-this.exe",
            "title": "Gone",
            "rect": { "x": 0, "y": 0, "width": 800, "height": 600 },
            "work": { "x": 0, "y": 0, "width": 1600, "height": 900 },
            "maximized": false,
            "path": path,
        }],
    }))
    .expect("a profile")
}

fn saved(built: &Built) -> Vec<String> {
    flashrail_core::profiles_store::load(&flashrail_core::profiles_store::path(built.core))
        .into_iter()
        .map(|one| one.name)
        .collect()
}

/// A closed program is started through the platform, nothing on screen matches, nothing moves.
#[test]
fn restore_workspace() {
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let program = temp.path().join("flashrail-test-nothing-runs-this.exe");
    std::fs::write(&program, b"").expect("a stand-in program file");
    let program = program.to_string_lossy().into_owned();
    flashrail_core::profiles_store::save(
        &flashrail_core::profiles_store::path(core),
        &[one_window("Desk", &program)],
    )
    .expect("the arrangement is saved");
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(flashrail_core::commands::system::restore_workspace(core, "desk".into())),
        Ok(0),
        "its window never appeared, so there was nothing to place"
    );
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: program,
            with: None
        }]
    );
    assert_eq!(
        runtime.block_on(flashrail_core::commands::system::restore_workspace(core, "Other".into())),
        Err("There is no workspace called \"Other\".".to_string())
    );
}

/// An arrangement with nothing in a named position names nothing, and is saved again whole.
#[test]
fn make_workspace_portable() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let empty: flashrail_core::profiles::Profile =
        serde_json::from_value(serde_json::json!({ "name": "Bare", "windows": [] })).expect("a profile");
    flashrail_core::profiles_store::save(&flashrail_core::profiles_store::path(core), &[empty])
        .expect("the arrangement is saved");

    assert_eq!(
        flashrail_core::commands::system::make_workspace_portable(core, "Bare".into()),
        Ok(0)
    );
    assert_eq!(saved(&built), vec!["Bare".to_string()]);
    assert_eq!(
        flashrail_core::commands::system::make_workspace_portable(core, "Other".into()),
        Err("There is no workspace called \"Other\".".to_string())
    );
}

/// One arrangement goes from the file, the other stays, and the index is rebuilt without it.
///
/// The rebuild is a real scan of this machine, waited for, as `reload_index`'s case says.
#[test]
fn forget_workspace() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    flashrail_core::profiles_store::save(
        &flashrail_core::profiles_store::path(core),
        &[one_window("Desk", ""), one_window("Sofa", "")],
    )
    .expect("the arrangements are saved");
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<flashrail_core::RegistryUpdated>(move |total| {
        let _ = tx.lock().unwrap().send(*total);
    });

    assert_eq!(flashrail_core::commands::system::forget_workspace(core, " desk ".into()), Ok(()));
    assert_eq!(saved(&built), vec!["Sofa".to_string()]);

    rx.recv_timeout(std::time::Duration::from_secs(120))
        .expect("the index was rebuilt");
    let ids: Vec<String> = core.registry.index().commands.iter().map(|one| one.id.clone()).collect();
    assert!(ids.contains(&"workspace:Sofa".to_string()), "the arrangement left is a row");
    assert!(!ids.contains(&"workspace:Desk".to_string()), "the one forgotten is not");
}

fn block<T>(core: &'static flashrail_core::core::Core, work: impl std::future::Future<Output = T>) -> T {
    core.threads.handle().block_on(work)
}

/// A picture's PNG bytes, and the data URI a window hands them over as.
fn png_uri(shot: flashrail_core::capture::Shot) -> (Vec<u8>, String) {
    use base64::Engine;

    let png = shot.to_png().expect("a PNG");
    let uri = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png)
    );
    (png, uri)
}

/// Waits for the index to be rebuilt after `work`.
fn rebuilt_after(core: &'static flashrail_core::core::Core, work: impl FnOnce()) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<flashrail_core::RegistryUpdated>(move |total| {
        let _ = tx.lock().unwrap().send(*total);
    });
    work();
    rx.recv_timeout(std::time::Duration::from_secs(120))
        .expect("the index was rebuilt");
}

/// The rescan is queued and the index is rebuilt behind it: a real scan of this machine, waited for.
#[test]
fn rebuild_index() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    rebuilt_after(core, || flashrail_core::commands::system::rebuild_index(core));
    let ids: Vec<String> = core.registry.index().commands.iter().map(|one| one.id.clone()).collect();
    assert!(ids.contains(&"flashrail:clipboard".to_string()), "Flashrail's own rows are in it");
}

/// The launcher is asked for with the command to run, or plainly.
#[test]
fn summon_with() {
    use flashrail_core::presenter::Summon;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    flashrail_core::commands::system::summon_with(built.core, Some("clipboard".into()));
    flashrail_core::commands::system::summon_with(built.core, None);
    let calls = built.shell.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], Call::Summon(Summon::Run("clipboard".to_string())));
    assert!(matches!(calls[1], Call::Summon(Summon::Show { .. })));
}

/// No log is opened in this process, so there is nothing to open and the platform is not asked.
#[test]
fn open_log() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert_eq!(
        flashrail_core::commands::system::open_log(built.core),
        Err("The log has not been opened".to_string())
    );
    assert!(built.platform.calls().is_empty());
}

/// The data folder is opened through the platform.
#[test]
fn open_data_folder() {
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert_eq!(flashrail_core::commands::system::open_data_folder(built.core), Ok(()));
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: temp.path().to_string_lossy().into_owned(),
            with: None
        }]
    );
}

/// A use is forgotten, in memory and in the file.
///
/// The ranking's file is named by the start's read of last run's index, so
/// that runs first: a real scan of this machine, waited for.
#[test]
fn clear_usage_history() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    rebuilt_after(core, || flashrail_core::load_registry(core));
    let file = flashrail_core::registry::frecency_path(temp.path());
    let counted = || flashrail_core::registry::Frecency::load(&file).count("flashrail:clipboard");

    block(
        core,
        flashrail_core::commands::launch::record_use(core, "flashrail:clipboard".into(), None, None),
    )
    .expect("used");
    // The use is written on the blocking pool, so it is waited for, or it could land after the clearing.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while counted() != 1 {
        assert!(std::time::Instant::now() < deadline, "the use was never written");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert_eq!(block(core, flashrail_core::commands::system::clear_usage_history(core)), Ok(()));
    assert_eq!(core.registry.ranking().frecency.count("flashrail:clipboard"), 0);
    assert_eq!(counted(), 0, "and in the file");
}

/// A picture is its own icon; a file that is not there has none.
#[test]
fn app_icon() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let picture = temp.path().join("icon.png");
    std::fs::write(&picture, two_pixels().to_png().expect("a PNG")).expect("the picture");

    let shown = block(
        core,
        flashrail_core::commands::system::app_icon(core, picture.to_string_lossy().into_owned()),
    )
    .expect("answered");
    assert!(
        shown.is_some_and(|uri| uri.starts_with("data:image/png;base64,")),
        "the picture as a data URI"
    );
    let missing = temp.path().join("not-here.exe").to_string_lossy().into_owned();
    assert_eq!(block(core, flashrail_core::commands::system::app_icon(core, missing)), Ok(None));
}

/// Quitting asks the presenter to exit with 0.
#[test]
fn quit_app() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    flashrail_core::commands::system::quit_app(built.core);
    assert_eq!(built.shell.calls(), vec![Call::Exit(0)]);
}

/// The launcher goes away and hands the focus back.
#[test]
fn dismiss() {
    use flashrail_core::presenter::Dismiss;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let before = core.launcher.went_away_count();

    flashrail_core::commands::system::dismiss(core);
    assert_eq!(core.launcher.went_away_count(), before + 1);
    assert!(built.shell.calls().contains(&Call::Dismiss(Dismiss::Restore)));
}

/// Refused before anything is read when the overlay cannot appear or private
/// mode is on; otherwise the screen is frozen and the overlay asked for.
#[test]
fn begin_capture() {
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    built.platform.set_screen(FakeScreen {
        area: (0, 0, 4, 2),
        bgra: [0, 0, 0, 255],
    });

    assert_eq!(
        block(core, flashrail_core::commands::system::begin_capture(core)),
        Err("the Capture window is not drawn natively yet".to_string())
    );
    built.shell.draws(Window::Capture);
    core.privacy.set(true);
    assert_eq!(
        block(core, flashrail_core::commands::system::begin_capture(core)),
        Err("Private mode is on, so Flashrail is not capturing the screen.".to_string())
    );
    assert!(built.platform.calls().is_empty(), "nothing was read");

    core.privacy.set(false);
    assert_eq!(block(core, flashrail_core::commands::system::begin_capture(core)), Ok(()));
    assert_eq!(built.platform.calls(), vec![PlatformCall::CaptureRegion((0, 0, 4, 2))]);
    assert!(built.shell.calls().contains(&Call::Open(Window::Capture, "capture".to_string())));
    assert!(flashrail_core::commands::system::forget_frozen(core).is_some(), "the screen was held");
}

/// A capture started while another capture window or editor is open is refused in words, and the
/// first one keeps its screen and its flag.
#[test]
fn a_second_capture_start_is_refused_while_the_first_is_open() {
    let (_temp, built) = drawn();
    let core = built.core;
    up(&built);

    assert_eq!(
        block(core, flashrail_core::commands::system::begin_capture(core)),
        Err("Finish what is open first, then try again.".to_string())
    );
    assert!(core.editor_open.is_capturing(), "the first one still holds its flag");
    assert!(
        flashrail_core::commands::system::forget_frozen(core).is_some(),
        "the first one still holds its screen"
    );
}

/// Starting a recording over a region or over what a pick covers refuses by the same words, so the
/// pick that names no region is held to what a region is.
#[test]
fn start_recording_covering_refuses_as_start_recording_region_does() {
    use flashrail_core::record::{RecordArea, RecordFormat};

    let (_temp, built) = drawn();
    let core = built.core;
    let region = Region { left: 0, top: 0, width: 640, height: 480 };
    let by_region = |core| {
        block(
            core,
            flashrail_core::commands::system::start_recording_region(core, region, RecordFormat::Mp4),
        )
    };
    let covering = |core, region, area| {
        block(
            core,
            flashrail_core::commands::system::start_recording_covering(
                core,
                region,
                area,
                RecordFormat::Mp4,
            ),
        )
    };

    core.privacy.set(true);
    let private = by_region(core);
    assert!(private.is_err());
    assert_eq!(covering(core, Some(region), RecordArea::Monitor), private);
    assert_eq!(covering(core, None, RecordArea::All), private);
    core.privacy.set(false);

    up(&built);
    let busy = by_region(core);
    assert_eq!(busy, Err("Finish what is open first, then try again.".to_string()));
    assert_eq!(covering(core, Some(region), RecordArea::Monitor), busy);
    assert_eq!(covering(core, None, RecordArea::All), busy);
}

/// This desktop's windows, read only; one of Flashrail's own is never offered, nor a minimised one.
#[test]
fn capture_targets() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let ours = flashrail_core::windowing::list()
        .into_iter()
        .find(|window| !window.minimized)
        .expect("a window on this desktop")
        .id;
    built.shell.own(None, vec![ours]);

    let offered = block(core, flashrail_core::commands::system::capture_targets(core)).expect("listed");
    assert!(!offered.iter().any(|target| target.id == ours), "Flashrail's own is left out");
    let minimised: Vec<isize> = flashrail_core::windowing::list()
        .into_iter()
        .filter(|window| window.minimized)
        .map(|window| window.id)
        .collect();
    assert!(offered.iter().all(|target| !minimised.contains(&target.id)));
    assert!(built.shell.calls().contains(&Call::OwnWindows));
}

/// A window that has gone is named so after the overlay comes down; a real
/// one is read through the platform at its rectangle and its size is said.
#[test]
fn capture_window() {
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(
        block(core, flashrail_core::commands::system::capture_window(core, isize::MAX - 7)),
        Err("that window has gone".to_string())
    );
    assert!(built.shell.calls().contains(&Call::PutAway(Window::Capture)));
    assert!(built.platform.calls().is_empty());

    let smallest = flashrail_core::windowing::list()
        .into_iter()
        .filter(|window| !window.minimized && window.rect.width > 0 && window.rect.height > 0)
        .min_by_key(|window| window.rect.width as i64 * window.rect.height as i64)
        .expect("a window on this desktop");
    core.privacy.set(true);
    assert_eq!(
        block(core, flashrail_core::commands::system::capture_window(core, smallest.id)),
        Err("Private mode is on, so Flashrail is not capturing the screen.".to_string())
    );
    assert!(built.platform.calls().is_empty(), "nothing was read");

    core.privacy.set(false);
    let copied = block(core, flashrail_core::commands::system::capture_window(core, smallest.id))
        .expect("copied");
    let calls = built.platform.calls();
    let PlatformCall::CaptureWindow(read, (_, _, width, height)) = calls[0] else {
        panic!("the window was read first: {calls:?}");
    };
    assert_eq!(read, smallest.id);
    assert!(copied.starts_with("Copied "), "{copied}");
    assert!(copied.ends_with(&format!(", {width}x{height}")), "{copied}");
    assert!(matches!(calls[1], PlatformCall::SetClipboardImage(_)));
}

/// A display that is not there is named; the first is read whole.
#[test]
fn capture_display() {
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(
        block(core, flashrail_core::commands::system::capture_display(core, 99)),
        Err("there is no display with that number".to_string())
    );
    assert!(built.platform.calls().is_empty());

    let full = flashrail_core::windowing::monitors()
        .into_iter()
        .find(|monitor| monitor.index == 0)
        .expect("a display")
        .full;
    assert_eq!(
        block(core, flashrail_core::commands::system::capture_display(core, 0)),
        Ok(format!("Copied display 1, {}x{}", full.width, full.height))
    );
    assert_eq!(
        built.platform.calls()[0],
        PlatformCall::CaptureRegion((full.x, full.y, full.width, full.height))
    );
}

/// Cancelling drops the frozen screen and lets go of whoever was waiting.
#[test]
fn cancel_capture() {
    let (_temp, built) = drawn();
    let core = built.core;
    up(&built);
    let (sender, mut hears) = tokio::sync::oneshot::channel::<Region>();
    *core.choosing.0.lock().unwrap() = Some((Purpose::Qr, sender));

    assert_eq!(block(core, flashrail_core::commands::system::cancel_capture(core)), Ok(()));
    assert!(matches!(
        hears.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert!(flashrail_core::commands::system::forget_frozen(core).is_none());
    assert!(built.shell.calls().contains(&Call::PutAway(Window::Capture)));
}

/// Copying unless somebody waits for a choice, then their purpose.
#[test]
fn capture_purpose() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(flashrail_core::commands::system::capture_purpose(core), Purpose::Copy);

    let (sender, _hears) = tokio::sync::oneshot::channel::<Region>();
    *core.choosing.0.lock().unwrap() = Some((Purpose::Colour, sender));
    assert_eq!(flashrail_core::commands::system::capture_purpose(core), Purpose::Colour);
}

/// The rectangle reaches whoever waited for it, once the overlay is down.
#[test]
fn chose_area() {
    let (_temp, built) = drawn();
    let core = built.core;

    assert_eq!(
        block(core, flashrail_core::commands::system::chose_area(core, 1, 2, 3, 4)),
        Err("nobody was waiting for a choice".to_string())
    );
    assert!(built.shell.calls().contains(&Call::PutAway(Window::Capture)));

    let (sender, mut hears) = tokio::sync::oneshot::channel::<Region>();
    *core.choosing.0.lock().unwrap() = Some((Purpose::Choose, sender));
    assert_eq!(block(core, flashrail_core::commands::system::chose_area(core, 1, 2, 3, 4)), Ok(()));
    assert_eq!(
        hears.try_recv().expect("handed back"),
        Region { left: 1, top: 2, width: 3, height: 4 }
    );
    assert!(core.choosing.0.lock().unwrap().is_none());
}

/// Cut from the frozen screen when one is held, read from the screen when not.
#[test]
fn capture_area() {
    use flashrail_core::platform::{ClipboardImage, PlatformCall};

    let (_temp, built) = drawn();
    let core = built.core;
    up(&built);

    assert_eq!(
        block(core, flashrail_core::commands::system::capture_area(core, -3, 0, 2, 1)),
        Ok("Copied a 2x1 picture".to_string())
    );
    assert_eq!(
        block(core, flashrail_core::commands::system::capture_area(core, 0, 0, 1, 1)),
        Ok("Copied a 1x1 picture".to_string())
    );
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::CaptureRegion((-4, 0, 4, 2)),
            PlatformCall::SetClipboardImage(ClipboardImage {
                width: 2,
                height: 1,
                rgba: [3, 2, 1, 255].repeat(2),
            }),
            PlatformCall::CaptureRegion((0, 0, 1, 1)),
            PlatformCall::SetClipboardImage(ClipboardImage {
                width: 1,
                height: 1,
                rgba: vec![3, 2, 1, 255],
            }),
        ]
    );
}

/// Every screen at once, unless private mode is on.
#[test]
fn capture_screen() {
    use flashrail_core::platform::{ClipboardImage, PlatformCall};

    let (_temp, built) = drawn();
    let core = built.core;
    core.privacy.set(true);
    assert_eq!(
        block(core, flashrail_core::commands::system::capture_screen(core)),
        Err("Private mode is on, so Flashrail is not capturing the screen.".to_string())
    );
    assert!(built.platform.calls().is_empty());

    core.privacy.set(false);
    assert_eq!(
        block(core, flashrail_core::commands::system::capture_screen(core)),
        Ok("Copied a 4x2 picture".to_string())
    );
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::CaptureRegion((-4, 0, 4, 2)),
            PlatformCall::SetClipboardImage(ClipboardImage {
                width: 4,
                height: 2,
                rgba: [3, 2, 1, 255].repeat(8),
            }),
        ]
    );
}

/// Enqueues pinned pictures onto the pin inbox in FIFO order, preserving each
/// pin's own editable annotations across back-to-back calls, and drops on refusal.
#[test]
fn pin_shot() {
    use flashrail_core::markup::{Annotation, EditableMarkup, OutputFrame, Point2, Rgba, Stroke};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (png, uri) = png_uri(two_pixels());

    assert_eq!(
        block(core, flashrail_core::commands::system::pin_shot(core, uri.clone())),
        Err("could not show the pin: the Pin window is not drawn natively yet".to_string())
    );
    assert!(core.pinning.0.lock().unwrap().is_empty(), "nothing is held for no window");
    assert_eq!(
        block(core, flashrail_core::commands::system::pin_shot(core, "plain words".into())),
        Err("that is not a picture".to_string())
    );

    built.shell.draws(Window::Pin);
    assert_eq!(block(core, flashrail_core::commands::system::pin_shot(core, uri)), Ok(()));
    {
        let held = core.pinning.0.lock().unwrap();
        assert_eq!(held.len(), 1);
        let pinned = held.front().expect("held for the pin");
        assert_eq!((pinned.width, pinned.height), (2, 1));
        assert_eq!(pinned.png, png);
        assert!(pinned.editable.is_none());
    }
    assert_eq!(built.shell.calls().last(), Some(&Call::Open(Window::Pin, "pin".to_string())));

    // Drain first pin, then verify back-to-back pins keep distinct editable ink.
    let drained = flashrail_core::commands::system::take_pending_pins(core);
    assert_eq!(drained.len(), 1);
    assert!(core.pinning.0.lock().unwrap().is_empty());

    let mut arrow = Annotation::arrow(
        Stroke {
            color: Rgba::RED,
            thickness: 3.0,
        },
        Point2::new(1.0, 1.0),
    );
    arrow.extend(Point2::new(10.0, 10.0));
    let ed_one = EditableMarkup {
        base_png: png.clone(),
        annotations: vec![arrow],
        frame: OutputFrame::None,
        crop: None,
    };
    let ed_two = EditableMarkup {
        base_png: png.clone(),
        annotations: vec![
            Annotation::text(Rgba::WHITE, Point2::new(2.0, 2.0), "first"),
            Annotation::text(Rgba::WHITE, Point2::new(4.0, 4.0), "second"),
        ],
        frame: OutputFrame::None,
        crop: None,
    };
    flashrail_core::commands::system::pin_bytes(core, png.clone(), Some(ed_one))
        .expect("first editable pin queued");
    flashrail_core::commands::system::pin_bytes(core, png, Some(ed_two))
        .expect("second editable pin queued");
    assert_eq!(core.pinning.0.lock().unwrap().len(), 2);

    let pending = flashrail_core::commands::system::take_pending_pins(core);
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].editable.as_ref().map(|e| e.annotations.len()), Some(1));
    assert_eq!(pending[1].editable.as_ref().map(|e| e.annotations.len()), Some(2));
    assert!(core.pinning.0.lock().unwrap().is_empty());
}

/// A picture row in the clipboard history, holding `png`.
fn a_picture_copied(core: &'static flashrail_core::core::Core, png: &[u8]) -> i64 {
    use flashrail_core::clipboard::kind::Kind;
    use flashrail_core::clipboard::store::Recording;

    let store = core.clipboard_history.as_ref().expect("the history opens").store();
    let id = store
        .record(Recording {
            hash: "picture",
            kind: Kind::Image,
            text: "",
            html: None,
            app: None,
            app_path: None,
            bytes: 0,
            now: 1_700_000_000,
        })
        .expect("a row");
    store.put_blob(id, png).expect("its picture");
    id
}

/// No row before a picture is copied, its row after.
#[test]
fn last_image_entry() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(block(core, flashrail_core::commands::system::last_image_entry(core)), Ok(None));

    let id = a_picture_copied(core, &png_uri(two_pixels()).0);
    assert_eq!(block(core, flashrail_core::commands::system::last_image_entry(core)), Ok(Some(id)));
}

/// The row's picture is held for the editor, the launcher put away, and the editor asked for.
#[test]
fn open_markup() {
    use flashrail_core::presenter::Dismiss;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (png, _) = png_uri(two_pixels());
    let id = a_picture_copied(core, &png);

    assert_eq!(
        block(core, flashrail_core::commands::system::open_markup(core, id)),
        Err("the Markup window is not drawn natively yet".to_string())
    );
    built.shell.draws(Window::Markup);
    assert_eq!(
        block(core, flashrail_core::commands::system::open_markup(core, id + 100)),
        Err("there is no picture on that row".to_string())
    );
    assert!(core.marking.0.lock().unwrap().is_none());

    built.shell.clear();
    assert_eq!(block(core, flashrail_core::commands::system::open_markup(core, id)), Ok(()));
    assert_eq!(core.marking.0.lock().unwrap().clone(), Some(png));
    let calls = built.shell.calls();
    let dismissed = calls.iter().position(|call| *call == Call::Dismiss(Dismiss::Restore));
    let opened = calls
        .iter()
        .position(|call| *call == Call::Open(Window::Markup, "markup".to_string()));
    assert!(dismissed.is_some() && dismissed < opened, "put away, then the editor: {calls:?}");
}

/// Nothing before a picture is held for the editor, that picture after.
#[test]
fn markup_image() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(block(core, flashrail_core::commands::system::markup_image(core)), Ok(None));

    let (png, uri) = png_uri(two_pixels());
    *core.marking.0.lock().unwrap() = Some(png);
    assert_eq!(block(core, flashrail_core::commands::system::markup_image(core)), Ok(Some(uri)));
}

/// A picture that cannot be read asks nothing; an unanswered dialog writes
/// nothing; a chosen file gets the picture.
#[test]
fn save_markup() {
    use flashrail_core::presenter::DialogAnswer;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (png, uri) = png_uri(two_pixels());

    assert_eq!(
        block(core, flashrail_core::commands::system::save_markup(core, "plain words".into())),
        Err("that is not a picture".to_string())
    );
    assert!(built.shell.calls().is_empty(), "no dialog");
    assert_eq!(block(core, flashrail_core::commands::system::save_markup(core, uri.clone())), Ok(None));
    // The launcher put away first, then the picker, unowned (SECTION-CS3 6).
    assert!(matches!(built.shell.calls().as_slice(), [Call::Dismiss(_), Call::Dialog(_)]));

    let chosen = temp.path().join("shot.png");
    built.shell.answer(DialogAnswer::Paths(vec![chosen.clone()]));
    assert_eq!(
        block(core, flashrail_core::commands::system::save_markup(core, uri)),
        Ok(Some(chosen.to_string_lossy().into_owned()))
    );
    assert_eq!(std::fs::read(&chosen).expect("written"), png);
}

/// Answers one request on 127.0.0.1 with `body`, and hands back what was asked.
fn one_answer(body: &'static str) -> (u16, std::thread::JoinHandle<String>) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its port").port();
    let serving = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the request");
        let mut seen = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let read = stream.read(&mut buffer).expect("the request reads");
            seen.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&seen);
            if let Some(end) = text.find("\r\n\r\n") {
                let head = text[..end].to_ascii_lowercase();
                let whole = if head.contains("transfer-encoding: chunked") {
                    text[end..].contains("\r\n0\r\n\r\n")
                } else {
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    seen.len() >= end + 4 + length
                };
                if whole {
                    break;
                }
            }
            if read == 0 {
                break;
            }
        }
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(answer.as_bytes()).expect("the answer is written");
        String::from_utf8_lossy(&seen).into_owned()
    });
    (port, serving)
}

/// Refused with nothing set up and in private mode; sent to the service that
/// is set up, whose link is copied.
#[test]
fn upload_markup() {
    use flashrail_core::platform::PlatformCall;

    let (_, uri) = png_uri(two_pixels());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    assert_eq!(
        block(core, flashrail_core::commands::system::upload_markup(core, uri.clone())),
        Err("No upload service is set up. Settings, Screenshots, Sharing names where a picture goes."
            .to_string())
    );
    core.privacy.set(true);
    assert_eq!(
        block(core, flashrail_core::commands::system::upload_markup(core, uri.clone())),
        Err("Private mode is on, so Flashrail is not capturing the screen.".to_string())
    );
    assert!(built.platform.calls().is_empty());

    let (port, serving) = one_answer(r#"{"data":{"link":"https://pictures.test/a.png"}}"#);
    let set_up = crate::support::data_dir();
    std::fs::write(
        set_up.path().join("preferences.json"),
        format!(
            r#"{{ "screenshot": {{ "upload": {{ "provider": "custom", "customUrl": "http://127.0.0.1:{port}/up", "customJsonPath": "data.link" }} }} }}"#
        ),
    )
    .expect("the preferences");
    let sending = core_in(set_up.path());
    let core = sending.core;
    assert_eq!(
        block(core, flashrail_core::commands::system::upload_markup(core, "plain words".into())),
        Err("that is not a picture".to_string())
    );
    assert_eq!(
        block(core, flashrail_core::commands::system::upload_markup(core, uri)),
        Ok("https://pictures.test/a.png".to_string())
    );
    let request = serving.join().expect("served");
    assert!(request.starts_with("POST /up HTTP/1.1"), "{request}");
    assert!(request.contains("name=\"file\""), "the field");
    assert!(request.contains("filename=\"flashrail-"), "the file name");
    assert_eq!(
        sending.platform.calls(),
        vec![PlatformCall::SetClipboardText("https://pictures.test/a.png".to_string())]
    );
}

/// The marked-up picture reaches the clipboard, the editor goes and its picture with it.
#[test]
fn finish_markup() {
    use flashrail_core::platform::{ClipboardImage, PlatformCall};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (png, uri) = png_uri(two_pixels());
    *core.marking.0.lock().unwrap() = Some(png);

    assert_eq!(
        block(core, flashrail_core::commands::system::finish_markup(core, uri)),
        Ok("Copied a marked-up 2x1 picture".to_string())
    );
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::SetClipboardImage(ClipboardImage {
            width: 2,
            height: 1,
            rgba: [30, 20, 10, 255].repeat(2),
        })]
    );
    assert!(built.shell.calls().contains(&Call::PutAway(Window::Markup)));
    assert!(core.marking.0.lock().unwrap().is_none());
}

/// The editor goes and keeps nothing.
#[test]
fn cancel_markup() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    *core.marking.0.lock().unwrap() = Some(vec![1, 2, 3]);

    assert_eq!(block(core, flashrail_core::commands::system::cancel_markup(core)), Ok(()));
    assert!(core.marking.0.lock().unwrap().is_none());
    assert!(built.platform.calls().is_empty());
    assert!(built.shell.calls().contains(&Call::PutAway(Window::Markup)));
}

/// Writes an empty file at `path`, with its folder.
fn stand_in(path: &std::path::Path) {
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
    std::fs::write(path, b"").expect("a stand-in file");
}

/// Every voice, none present and each priced with the engine; once the engine
/// and Amy are here, Amy is installed and nobody is charged for the engine.
#[test]
fn piper_voices() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let voices = flashrail_core::commands::system::piper_voices(core);
    let ids: Vec<&str> = voices.iter().map(|voice| voice.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["en_US-amy-medium", "en_US-ryan-medium", "en_GB-alba-medium", "en_US-lessac-medium"]
    );
    assert_eq!(voices[0].label, "Amy");
    assert!(voices.iter().all(|voice| !voice.installed && voice.bytes == 85_678_530));

    let piper = temp.path().join("piper");
    stand_in(&piper.join("piper").join("piper.exe"));
    stand_in(&piper.join("voices").join("en_US-amy-medium.onnx"));
    stand_in(&piper.join("voices").join("en_US-amy-medium.onnx.json"));
    let voices = flashrail_core::commands::system::piper_voices(core);
    let installed: Vec<bool> = voices.iter().map(|voice| voice.installed).collect();
    assert_eq!(installed, vec![true, false, false, false]);
    assert!(voices.iter().all(|voice| voice.bytes == 63_201_294));
}

/// A voice that is not one of Flashrail's is refused before anything is fetched or made.
#[test]
fn install_piper_voice() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert_eq!(
        block(core, flashrail_core::commands::system::install_piper_voice(core, "nope".into())),
        Err("no such voice: nope".to_string())
    );
    assert!(!temp.path().join("piper").exists());
}

/// A voice that is not here was not removed; one that is goes, both files.
#[test]
fn remove_piper_voice() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        flashrail_core::commands::system::remove_piper_voice(core, "en_US-ryan-medium".into()),
        Ok(false)
    );

    let voices = temp.path().join("piper").join("voices");
    stand_in(&voices.join("en_US-ryan-medium.onnx"));
    stand_in(&voices.join("en_US-ryan-medium.onnx.json"));
    assert_eq!(
        flashrail_core::commands::system::remove_piper_voice(core, "en_US-ryan-medium".into()),
        Ok(true)
    );
    assert!(!voices.join("en_US-ryan-medium.onnx").exists());
    assert!(!voices.join("en_US-ryan-medium.onnx.json").exists());
}

/// Nothing to say is refused; the downloaded voice that is chosen and not here says so.
///
/// Neither reaches a voice, so nothing is heard on this machine.
#[test]
fn speak_sample() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(
        block(core, flashrail_core::commands::system::speak_sample(core, "   ".into())),
        Err("There is nothing to read".to_string())
    );

    let piper = crate::support::data_dir();
    std::fs::write(
        piper.path().join("preferences.json"),
        r#"{ "tts": { "engine": "piper", "piperVoice": "en_GB-alba-medium" } }"#,
    )
    .expect("the preferences");
    let core = core_in(piper.path()).core;
    assert_eq!(
        block(core, flashrail_core::commands::system::speak_sample(core, "hello".into())),
        Err("The en_GB-alba-medium voice is not downloaded yet. Get it in Settings under Speech."
            .to_string())
    );
}

/// A voice that is not downloaded says so, and nothing is heard.
#[test]
fn speak_piper_sample() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert_eq!(
        block(
            core,
            flashrail_core::commands::system::speak_piper_sample(core, "en_US-amy-medium".into(), "hello".into())
        ),
        Err("The en_US-amy-medium voice is not downloaded yet. Get it in Settings under Speech."
            .to_string())
    );
}

/// What was done, newest first.
#[test]
fn activity() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let first = core.activity.record("Copy", "hello", "Copied", None, 1_700_000_000);
    let second = core.activity.record("Open", "notes.txt", "Opened", None, 1_700_000_060);
    assert_eq!((first, second), (1, 2));

    let done: Vec<(u64, String, String)> = flashrail_core::commands::system::activity(core)
        .into_iter()
        .map(|one| (one.id, one.action, one.target))
        .collect();
    assert_eq!(
        done,
        vec![
            (2, "Open".to_string(), "notes.txt".to_string()),
            (1, "Copy".to_string(), "hello".to_string()),
        ]
    );
}

/// An entry is taken back once, by its id.
#[test]
fn undo_activity() {
    use flashrail_core::action::Undo;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    built.platform.copy_elsewhere(Some("the words"));
    let id = core.activity.record(
        "Copy",
        "the words",
        "Copied",
        Some(Undo::RestoreClipboard {
            text: "what was there".into(),
        }),
        1_700_000_000,
    );

    assert_eq!(
        block(core, flashrail_core::commands::system::undo_activity(core, id)),
        Ok("Clipboard restored".to_string())
    );
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("what was there"));
    assert_eq!(
        block(core, flashrail_core::commands::system::undo_activity(core, id)),
        Err("That cannot be taken back any more.".to_string())
    );
    assert!(!flashrail_core::commands::system::activity(core)[0].undoable);
}

/// Everything is forgotten.
#[test]
fn clear_activity() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    core.activity.record("Copy", "hello", "Copied", None, 1_700_000_000);

    flashrail_core::commands::system::clear_activity(core);
    assert!(flashrail_core::commands::system::activity(core).is_empty());
}

/// A blank name is refused before anything is asked of the network.
#[test]
fn find_place() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert_eq!(
        block(core, flashrail_core::commands::system::find_place("   ".into())).err(),
        Some("Type somewhere to get the weather for.".to_string())
    );
}

/// Refused when the confetti cannot be drawn; asked for when it can.
#[test]
fn throw_confetti() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(
        block(core, flashrail_core::commands::system::throw_confetti(core)),
        Err("could not show the confetti: the Confetti window is not drawn natively yet".to_string())
    );
    built.shell.draws(Window::Confetti);
    assert_eq!(block(core, flashrail_core::commands::system::throw_confetti(core)), Ok(()));
    assert_eq!(
        built.shell.calls().last(),
        Some(&Call::Open(Window::Confetti, "confetti".to_string()))
    );
}

/// The confetti window is put away.
#[test]
fn finish_confetti() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(block(core, flashrail_core::commands::system::finish_confetti(core)), Ok(()));
    assert_eq!(built.shell.calls(), vec![Call::PutAway(Window::Confetti)]);
}

/// No cities, no clocks; a city Windows knows gets its zone, one it does not gets none.
#[test]
fn world_clocks() {
    use flashrail_core::zones::Shown;

    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    assert_eq!(block(core, flashrail_core::commands::system::world_clocks(core)), Ok(Vec::new()));

    let clocks = crate::support::data_dir();
    std::fs::write(
        clocks.path().join("preferences.json"),
        r#"{ "widgets": { "clocks": ["Tokyo", "Qqqzx"] } }"#,
    )
    .expect("the preferences");
    let core = core_in(clocks.path()).core;
    assert_eq!(
        block(core, flashrail_core::commands::system::world_clocks(core)),
        Ok(vec![
            Shown {
                city: "Tokyo".to_string(),
                iana: Some("Asia/Tokyo".to_string()),
            },
            Shown {
                city: "Qqqzx".to_string(),
                iana: None,
            },
        ])
    );
}

/// Refused with nothing on screen, then with no place set: neither reaches the network.
#[test]
fn weather_now() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(
        block(core, flashrail_core::commands::system::weather_now(core)).err(),
        Some("Nothing is on screen to show the weather in.".to_string())
    );
    built.shell.show(Window::Launcher);
    assert_eq!(
        block(core, flashrail_core::commands::system::weather_now(core)).err(),
        Some("No place is set. Choose one in Settings under Widgets.".to_string())
    );
}

/// A blank name is refused; this desktop's windows, read only, are saved under
/// the name and the index rebuilt with it (a real scan, waited for).
#[test]
fn save_workspace() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(
        flashrail_core::commands::system::save_workspace(core, "  ".into()),
        Err("Give the workspace a name.".to_string())
    );
    assert!(saved(&built).is_empty());

    let mut answer = None;
    rebuilt_after(core, || {
        answer = Some(flashrail_core::commands::system::save_workspace(core, " Desk ".into()));
    });
    let count = answer.expect("asked").expect("this desktop has windows to arrange");
    let all = flashrail_core::profiles_store::load(&flashrail_core::profiles_store::path(core));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "Desk");
    assert_eq!(all[0].windows.len(), count);
    let ids: Vec<String> = core.registry.index().commands.iter().map(|one| one.id.clone()).collect();
    assert!(ids.contains(&"workspace:Desk".to_string()), "the arrangement is a row");
}

/// A program's icon comes back as PNG bytes, and a path with no file behind it as none.
#[test]
fn app_icon_png() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let run = |path: &str| {
        built
            .core
            .threads
            .handle()
            .block_on(flashrail_core::commands::system::app_icon_png(
                built.core,
                path.to_string(),
            ))
            .expect("the icon is read")
    };
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    let png = run(&format!("{windir}\\System32\\notepad.exe")).expect("notepad has an icon");
    assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']);
    assert_eq!(run("C:\\no\\such\\program.exe"), None);
}

/// Row icons on a share that has stopped answering never reach the blocking pool: sixty-four
/// asked for, two reads begin (one volume's places), a file search's lane and a blocking job
/// still answer while those reads are held, a dropped ask's read is never started, and every
/// ask that stayed answers once the reads end.
#[test]
fn app_icon_png_leaves_the_blocking_pool_to_search() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let gate = flashrail_core::platform::ReadGate::shares();
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let asks: Vec<_> = (0..64)
        .map(|n| {
            let path = format!(r"\\nas\tools\{n}.exe");
            runtime.spawn(flashrail_core::commands::system::app_icon_png(core, path))
        })
        .collect();
    // The 20 s only turns reads that never begin into a failure.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while gate.begun().len() < flashrail_core::reads::PER_VOLUME && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    // Time for a read that should not begin to begin: it cannot fail a build that is right.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(gate.begun().len(), flashrail_core::reads::PER_VOLUME, "icon reads of one share");
    // The rows scrolled past: their asks are given up, and nothing more is read for them. The
    // two asks whose reads began stay.
    let begun = gate.begun();
    let asks: Vec<_> = asks
        .into_iter()
        .enumerate()
        .filter_map(|(n, ask)| {
            if begun.contains(&format!(r"\\nas\tools\{n}.exe")) {
                Some(ask)
            } else {
                ask.abort();
                None
            }
        })
        .collect();
    assert_eq!(asks.len(), flashrail_core::reads::PER_VOLUME);
    // A given-up ask's queued read leaves the table when the runtime next runs it, not when the
    // ask is aborted.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while core.icon_reads.in_flight() > flashrail_core::reads::PER_VOLUME {
        assert!(
            std::time::Instant::now() < deadline,
            "a given-up ask's read stayed queued: {} in flight",
            core.icon_reads.in_flight()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let asked = std::time::Instant::now();
    // The bound turns a hang into a failure: with the icon reads held, work queued behind them
    // never answers at all.
    let searched = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), async {
            let lane = core.threads.lanes.files.run(|| "the file search's answer").await;
            let blocking = runtime.spawn_blocking(|| "a blocking job").await;
            (lane.ok(), blocking.ok())
        })
        .await
    });
    let took = asked.elapsed();
    assert_eq!(
        searched,
        Ok((Some("the file search's answer"), Some("a blocking job"))),
        "blocking work waited behind the icon asks ({took:?})"
    );
    assert_eq!(
        core.icon_reads.in_flight(),
        flashrail_core::reads::PER_VOLUME,
        "the reads were still held when the search answered"
    );
    gate.release();
    for ask in asks {
        assert_eq!(runtime.block_on(ask).expect("joined"), Ok(None), "a share that is not there");
    }
    // Time for a read that should not begin to begin: it cannot fail a build that is right.
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(gate.begun().len(), flashrail_core::reads::PER_VOLUME, "a dropped ask was read");
}

/// A program's icon is read while picture files of the same share hold every place a volume
/// has: their thumbnails are read in a table of their own (`Core::thumbnail_reads`), so a slow
/// one never keeps a program's icon waiting.
#[test]
fn app_icon_png_reads_a_program_while_pictures_hold_the_share() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let gate = flashrail_core::platform::ReadGate::shares();
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let mut asks: Vec<_> = (0..flashrail_core::reads::PER_VOLUME)
        .map(|n| {
            let path = format!(r"\\nas\photos\{n}.png");
            runtime.spawn(flashrail_core::commands::system::app_icon_png(core, path))
        })
        .collect();
    // The 20 s only turns reads that never begin into a failure.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while gate.begun().len() < flashrail_core::reads::PER_VOLUME && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(gate.begun().len(), flashrail_core::reads::PER_VOLUME, "picture reads of one share");
    // A program on the same share (one volume): `\\nas\photos`.
    let program = r"\\nas\photos\viewer.exe".to_string();
    asks.push(runtime.spawn(flashrail_core::commands::system::app_icon_png(core, program.clone())));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !gate.begun().contains(&program) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        gate.begun().contains(&program),
        "a program's icon waited behind picture files' reads of its share: {:?} begun",
        gate.begun()
    );
    assert_eq!(
        (core.thumbnail_reads.in_flight(), core.icon_reads.in_flight()),
        (flashrail_core::reads::PER_VOLUME, 1),
        "the picture files' reads and the program's each in their own table"
    );
    gate.release();
    for ask in asks {
        assert_eq!(runtime.block_on(ask).expect("joined"), Ok(None), "a share that is not there");
    }
}

#[test]
fn capture_after_parks_countdown_refuses_duplicates_and_clears_on_cancel_or_error() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // Shell cannot draw Capture yet -> open fails, guard must roll back cleanly.
    let err = flashrail_core::commands::system::capture_after(core, 3)
        .expect_err("refused when Capture is not native");
    assert!(err.contains("Capture"), "{err}");
    assert!(!core.capturing.is_capturing(), "guard rolled back on open error");
    assert!(core.countdown.lock().unwrap().is_none());

    // Now Capture is native -> countdown parks guard and opens countdown:3.
    built.shell.draws(Window::Capture);
    flashrail_core::commands::system::capture_after(core, 3).expect("countdown starts");
    assert!(core.capturing.is_capturing());
    assert_eq!(
        built.shell.calls().last(),
        Some(&Call::Open(Window::Capture, "countdown:3".to_string()))
    );

    // A second delayed capture is refused with Snapflare's words.
    let dup = flashrail_core::commands::system::capture_after(core, 5)
        .expect_err("second countdown refused");
    assert_eq!(dup, flashrail_core::commands::system::COUNTDOWN_RUNNING);

    // Other busy-checked starts are refused while the countdown holds capturing.
    assert_eq!(
        flashrail_core::commands::system::refuse_when_busy(core),
        Err(flashrail_core::commands::system::BUSY.to_string())
    );

    // Cancelling releases the countdown and capturing flag.
    assert!(flashrail_core::commands::system::cancel_countdown(core));
    assert!(!flashrail_core::commands::system::cancel_countdown(core));
    assert!(!core.capturing.is_capturing());

    // Private Mode refuses a new countdown, and cancel_overlay clears a running one.
    flashrail_core::commands::system::capture_after(core, 5).expect("second countdown after cancel");
    flashrail_core::commands::system::cancel_overlay(core);
    assert!(!core.capturing.is_capturing());
    assert!(core.countdown.lock().unwrap().is_none());

    core.privacy.set(true);
    assert!(flashrail_core::commands::system::capture_after(core, 3).is_err());
    assert!(!core.capturing.is_capturing());
}

#[test]
fn run_last_region_applies_after_plan_records_recent_and_emits_toast() {
    use flashrail_core::commands::system::{
        remember_region, run_last_region, take_capture_notices, CaptureNotice,
        LAST_REGION_OFF_SCREEN, NO_LAST_REGION,
    };
    use flashrail_core::platform::PlatformCall;
    use flashrail_core::workers::WorkerKind;

    // CopyOnly mode: copies to clipboard, writes Recent, queues CaptureNotice, does not open Markup.
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "screenshot": { "after": "copy" } }"#,
    )
    .expect("prefs");
    let built = core_in(temp.path());
    let core = built.core;
    built.shell.draws(Window::Markup);
    built.platform.set_screen(FakeScreen {
        area: (0, 0, 10, 8),
        bgra: [4, 8, 12, 255],
    });

    assert_eq!(
        block(core, run_last_region(core)),
        Err(NO_LAST_REGION.to_string())
    );

    remember_region(core, (100, 100, 4, 4)).expect("remember off-screen");
    core.workers
        .call(&core.threads, WorkerKind::SaveCopy, || Ok(()))
        .expect("flushed");
    assert_eq!(
        block(core, run_last_region(core)),
        Err(LAST_REGION_OFF_SCREEN.to_string())
    );

    remember_region(core, (2, 2, 4, 3)).expect("remember on-screen");
    core.workers
        .call(&core.threads, WorkerKind::SaveCopy, || Ok(()))
        .expect("flushed");
    let copied = block(core, run_last_region(core)).expect("copy-only succeeds");
    assert_eq!(copied, "Copied a 4x3 picture");
    assert!(
        built
            .platform
            .calls()
            .iter()
            .any(|c| matches!(c, PlatformCall::SetClipboardImage(img) if img.width == 4 && img.height == 3))
    );
    assert!(built.shell.calls().is_empty(), "CopyOnly must not open Markup");
    assert_eq!(
        take_capture_notices(core),
        vec![CaptureNotice {
            title: "Copied to clipboard".to_string(),
            detail: Some("4 \u{00D7} 3 PNG".to_string()),
            warn: false,
        }]
    );
    let recent = core.recent.load_entries(core).expect("recent entries");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].size, (4, 3));

    // Edit mode (default): opens Markup without copying first.
    let edit_dir = crate::support::data_dir();
    let edit_built = core_in(edit_dir.path());
    let edit_core = edit_built.core;
    edit_built.shell.draws(Window::Markup);
    edit_built.platform.set_screen(FakeScreen {
        area: (0, 0, 10, 8),
        bgra: [4, 8, 12, 255],
    });
    remember_region(edit_core, (1, 1, 5, 4)).expect("remember edit region");
    edit_core
        .workers
        .call(&edit_core.threads, WorkerKind::SaveCopy, || Ok(()))
        .expect("flushed");
    let opened = block(edit_core, run_last_region(edit_core)).expect("edit opens");
    assert_eq!(opened, "Opened a 5x4 picture");
    assert!(
        edit_built
            .shell
            .calls()
            .contains(&Call::Open(Window::Markup, "markup".to_string()))
    );
    assert!(
        !edit_built
            .platform
            .calls()
            .iter()
            .any(|c| matches!(c, PlatformCall::SetClipboardImage(_))),
        "Edit mode must not copy before opening editor"
    );
    assert!(edit_core.marking.0.lock().unwrap().is_some());
}

#[test]
fn open_annotate_last_recording_checks_native_busy_and_empty_folder() {
    use flashrail_core::commands::system::{
        hold_editor, open_annotate_last_recording, BUSY, NO_RECORDING_FOUND,
    };

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert!(block(core, open_annotate_last_recording(core)).is_err());

    built.shell.draws(Window::Markup);
    let _held = hold_editor(core).expect("hold editor");
    assert_eq!(
        block(core, open_annotate_last_recording(core)),
        Err(BUSY.to_string())
    );
    drop(_held);

    assert_eq!(
        block(core, open_annotate_last_recording(core)),
        Err(NO_RECORDING_FOUND.to_string())
    );
}

#[test]
fn core_recent_store_spawns_zero_threads_on_build_persists_and_wipes_on_disable() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    assert!(core.threads.live().is_empty(), "Core::build must spawn zero threads");
    assert_eq!(core.recent.dir(), temp.path().join("recent"));

    let session = core.recent.new_session();
    let img = image::RgbaImage::from_pixel(32, 24, image::Rgba([10, 20, 30, 255]));
    core.recent.write(core, session, img).expect("write recent");
    let entries = core.recent.load_entries(core).expect("load entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].size, (32, 24));
    assert_eq!(core.recent.snapshot().len(), 1);

    let full = core
        .recent
        .read_entry(core, &entries[0].id)
        .expect("read entry")
        .expect("image exists");
    assert_eq!(full.dimensions(), (32, 24));

    core.recent.set_enabled(core, false).expect("disable wipes");
    let after = core.recent.load_entries(core).expect("after disable");
    assert!(after.is_empty());
    assert!(core.recent.snapshot().is_empty());
    assert_eq!(
        std::fs::read_dir(core.recent.dir())
            .map(|i| i.count())
            .unwrap_or(0),
        0
    );
}

#[test]
fn start_recording_covering_honors_record_prefs_and_preserves_explicit_area() {
    use flashrail_core::commands::system::start_recording_covering;
    use flashrail_core::record::{
        EncoderKind, RecordArea, RecordEncoder, RecordFormat, RecordQuality, RecordSize, Sound,
    };

    let temp = crate::support::data_dir();
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("ffmpeg.exe"), b"stub").unwrap();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{
            "screenshot": {
                "record": {
                    "area": "Monitor",
                    "countdownSeconds": 0,
                    "sound": "Both",
                    "micId": "mic-42",
                    "separateTracks": true,
                    "audioKbps": 256,
                    "showCursor": false,
                    "fps": 30,
                    "size": "1080",
                    "quality": "High",
                    "gifFps": 20,
                    "gifWidth": 960,
                    "encoder": "Cpu"
                }
            }
        }"#,
    )
    .expect("prefs");
    let built = core_in(temp.path());
    let core = built.core;

    let started = block(
        core,
        start_recording_covering(core, None, RecordArea::All, RecordFormat::Gif),
    )
    .expect("start_recording_covering succeeds");
    assert_eq!(started, "Recording GIF started");

    let snap = core.recording.snapshot(core.paths.data_dir());
    assert_eq!(snap.config.countdown_seconds, 0);
    assert_eq!(snap.config.sound, Sound::Both);
    assert_eq!(snap.config.mic_id.as_deref(), Some("mic-42"));
    assert!(snap.config.separate_tracks);
    assert_eq!(snap.config.audio_kbps, 256);
    assert!(!snap.config.include_cursor);
    assert_eq!(snap.config.fps, 30);
    assert_eq!(snap.config.size, RecordSize::P1080);
    assert_eq!(snap.config.quality, RecordQuality::High);
    assert_eq!(snap.config.gif_fps, 20);
    assert_eq!(snap.config.gif_width, 960);
    assert_eq!(snap.config.encoder, EncoderKind::Libx264);
    assert_eq!(snap.encoder_badge, "CPU");
    assert_eq!(core.recording.encoder_pref(), RecordEncoder::Cpu);
    assert_eq!(
        snap.config.area,
        RecordArea::All,
        "explicit caller RecordArea::All must not be overwritten by Monitor pref"
    );
    assert_eq!(snap.config.format, RecordFormat::Gif);
    core.recording.discard();
}

#[test]
fn private_mode_enabled_mid_countdown_blocks_begin_capture() {
    use flashrail_core::record::{RecordConfig, RecordPhase};

    let temp = crate::support::data_dir();
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("ffmpeg.exe"), b"stub").unwrap();
    let built = core_in(temp.path());
    let core = built.core;

    let (gen, secs) = core
        .recording
        .prepare_countdown(core.paths.data_dir(), RecordConfig::default())
        .expect("prepare countdown");
    assert_eq!(secs, 3);

    core.privacy.set(true);
    let err = core
        .recording
        .begin_capture(core, gen)
        .expect_err("private mode must refuse begin_capture");
    assert!(
        err.contains("Private mode"),
        "expected private mode refusal, got: {err}"
    );
    assert_eq!(
        core.recording.snapshot(core.paths.data_dir()).phase,
        RecordPhase::Idle
    );
}

#[test]
fn copy_every_screen_honors_after_plan_output_frame_recent_and_toast() {
    use flashrail_core::commands::system::{
        copy_every_screen, take_capture_notices, CaptureNotice,
    };
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{
            "screenshot": {
                "after": "copy",
                "capture": {
                    "outputFrame": "Border",
                    "keepRecent": true
                }
            }
        }"#,
    )
    .expect("prefs");
    let built = core_in(temp.path());
    let core = built.core;
    built.shell.draws(Window::Markup);
    built.platform.set_screen(FakeScreen {
        area: (0, 0, 10, 6),
        bgra: [5, 10, 15, 255],
    });

    let msg = block(core, copy_every_screen(core)).expect("copy_every_screen succeeds");
    assert_eq!(msg, "Copied a 14x10 picture");
    assert!(
        built
            .platform
            .calls()
            .iter()
            .any(|c| matches!(c, PlatformCall::SetClipboardImage(img) if img.width == 14 && img.height == 10)),
        "Border output frame must expand 10x6 to 14x10 on clipboard"
    );
    assert!(built.shell.calls().is_empty(), "CopyOnly must not open Markup");
    assert_eq!(
        take_capture_notices(core),
        vec![CaptureNotice {
            title: "Copied to clipboard".to_string(),
            detail: Some("14 \u{00D7} 10 PNG".to_string()),
            warn: false,
        }]
    );
    let recent = core.recent.load_entries(core).expect("recent entries");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].size, (10, 6));
}

#[test]
fn hotkey_capture_modes_route_through_overlay_and_push_notices_on_error() {
    use flashrail_core::commands::system::{
        forget_frozen, open_overlay_for_hotkey, take_capture_notices, take_pending_hotkey_mode,
        HotkeyCaptureMode,
    };
    use flashrail_core::hotkeys::{dispatch, Heard, Target};

    let (_temp, built) = drawn();
    let core = built.core;

    block(core, open_overlay_for_hotkey(core, HotkeyCaptureMode::Scroll))
        .expect("scroll overlay opens");
    assert_eq!(
        take_pending_hotkey_mode(core),
        Some(HotkeyCaptureMode::Scroll)
    );
    assert_eq!(take_pending_hotkey_mode(core), None);
    let _ = forget_frozen(core);

    core.privacy.set(true);
    let refused = block(core, open_overlay_for_hotkey(core, HotkeyCaptureMode::Text));
    assert!(refused.is_err());
    assert_eq!(
        take_pending_hotkey_mode(core),
        None,
        "refused open must clear pending_hotkey_mode"
    );

    dispatch(core, Target::ReadQr, Heard::ByRegistration, std::time::Instant::now());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut notices = Vec::new();
    while std::time::Instant::now() < deadline {
        notices = take_capture_notices(core);
        if !notices.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(notices.len(), 1);
    assert!(notices[0].warn);
    assert!(notices[0].title.contains("Private mode"));
}
