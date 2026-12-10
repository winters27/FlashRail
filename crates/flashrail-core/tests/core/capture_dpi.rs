//! Card 1 (`7.1`) integration tests: mixed-DPI `DisplayMap`, `MONITOR_DEFAULTTONULL`
//! dead zones, GDI `AreaReader`, > 64 MiB multi-4K stitching, `Workers` panic settle guard,
//! `Helper::bind_stop` shutdown under blocking pipe reads, lazy `WriteFolder`, atomic AV retry,
//! and v0.4.8-compatible `Screenshot` preferences & export/import round-trips.

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::atomic_file::{rename_with_retries_by, AtomicFiles, RENAME_BACKOFF};
use flashrail_core::capture::{stitch_bgra_panels, AreaReader};
use flashrail_core::commands::settings::set_preferences;
use flashrail_core::display_map::{
    is_dead_zone, is_dead_zone_in, DisplayMap, LogicalRect, MonitorGeometry, MonitorRect,
};
use flashrail_core::frame::{OutputFrame, RgbaImage};
use flashrail_core::helper::{bind_stop, spawn_helper, Io, Spec, CREATE_NO_WINDOW};
use flashrail_core::preferences::{AfterCapture3, Preferences};
use flashrail_core::preferences_transfer;
use flashrail_core::privacy;
use flashrail_core::save::{at_write, save_sync, SaveTo, WriteFolder};
use flashrail_core::workers::{SettleGuard, WorkerKind};

use crate::support::{core_in, data_dir, quiet_prefs, SPAWNING};

#[test]
fn mixed_dpi_display_map_aligns_seams_and_reports_l_shaped_dead_zones() {
    let map = DisplayMap::from_monitors(&[
        MonitorGeometry::new(0, 0, 1440, 900, 2.0),
        MonitorGeometry::new(1440, 0, 1920, 1080, 1.5),
    ]);
    assert_eq!(map.scale(), 2.0);
    let left_phys = map.monitors()[0].physical;
    let right_phys = map.monitors()[1].physical;
    assert_eq!(left_phys.right(), right_phys.x);

    let logical = LogicalRect::new(100.0, 200.0, 500.0, 300.0);
    let back = map.physical_rect_to_logical(map.logical_rect_to_physical(logical));
    assert!((back.x - logical.x).abs() < 1.0);
    assert!((back.y - logical.y).abs() < 1.0);
    assert!((back.w - logical.w).abs() < 1.0);
    assert!((back.h - logical.h).abs() < 1.0);

    let rects = [
        MonitorRect::new(0, 0, 1920, 1080),
        MonitorRect::new(1920, 0, 3840, 2160),
    ];
    assert!(is_dead_zone_in(&rects, (100, 1500)));
    assert!(!is_dead_zone_in(&rects, (2500, 1500)));
    assert!(is_dead_zone((i32::MIN / 2, i32::MIN / 2)));
}

#[test]
fn area_reader_grabs_and_multi_4k_over_64_mib_stitches_cleanly() {
    let allowed = privacy::allowed_regardless();
    let reader = AreaReader::open(&allowed, (0, 0, 24, 16)).expect("AreaReader opens");
    assert_eq!(reader.dimensions(), (24, 16));
    let mut rgba = Vec::new();
    let live_desktop = !flashrail_core::windows_list::on_screen_windows(&allowed).is_empty();
    match reader.grab_into(&mut rgba) {
        Ok(()) => {
            assert_eq!(rgba.len(), 24 * 16 * 4);
            assert!(rgba.chunks_exact(4).all(|px| px[3] == 255));
        }
        Err(err) if !live_desktop => {
            // Isolated non-interactive desktops (0 EnumWindows) fail desktop BitBlt with
            // ERROR_INVALID_HANDLE; Screen/AreaReader GDI memory BitBlt is verified directly
            // by unit test `capture::tests::screen_and_area_reader_open_and_grab_under_privacy_permission`.
            assert!(err.contains("could not be copied"), "{err}");
        }
        Err(err) => panic!("grabs live desktop pixels: {err:?}"),
    }

    // Dual 4K virtual capture: 7680x2160x4 = 66,355,200 bytes (> 64 MiB).
    let left = vec![0x11u8; 3840 * 2160 * 4];
    let right = vec![0x22u8; 3840 * 2160 * 4];
    let shot = stitch_bgra_panels(
        (0, 0, 7680, 2160),
        &[((0, 0, 3840, 2160), &left), ((3840, 0, 3840, 2160), &right)],
    )
    .expect("over-64 MiB multi-4K stitch succeeds");
    assert_eq!((shot.width, shot.height), (7680, 2160));
    assert_eq!(shot.pixels.len(), 7680 * 2160 * 4);
    assert_eq!(&shot.pixels[0..4], &[0x11, 0x11, 0x11, 0x11]);
    assert_eq!(
        &shot.pixels[3840 * 4..3840 * 4 + 4],
        &[0x22, 0x22, 0x22, 0x22]
    );
}

#[test]
fn core_workers_recover_from_panic_via_settle_guard_and_stop_promptly() {
    let dir = data_dir();
    let built = core_in(dir.path());
    assert!(built.core.threads.live().is_empty());

    let settled = Arc::new(AtomicBool::new(false));
    let settled_flag = settled.clone();
    let core = built.core;
    let err = core.workers.call(
        &core.threads,
        WorkerKind::Capture,
        move || -> Result<(), String> {
            let _flight = core.capturing.try_acquire().expect("capture flag free");
            let _guard = SettleGuard::new(move || {
                settled_flag.store(true, Ordering::SeqCst);
            });
            panic!("simulated capture worker panic");
        },
    );

    assert!(err.is_err());
    assert!(
        settled.load(Ordering::SeqCst),
        "SettleGuard must run on panic"
    );
    assert!(
        !core.capturing.is_capturing(),
        "CaptureFlightGuard must release flag"
    );

    let ok = core
        .workers
        .call(&core.threads, WorkerKind::Capture, || {
            Ok("healthy".to_owned())
        })
        .expect("worker lane stays responsive");
    assert_eq!(ok, "healthy");

    let report = core.shutdown();
    assert!(report.not_stopped.is_empty(), "{report:?}");
}

#[test]
fn helper_bind_stop_unblocks_synchronous_pipe_read_within_500ms() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let dir = data_dir();
    let built = core_in(dir.path());

    let mut spec = Spec::new("ping.exe");
    spec.args(["-n", "30", "127.0.0.1"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Io::Piped);
    let helper = spawn_helper(None, None, &spec).expect("spawn supervisorless child");
    let mut handles = helper.into_pipe_handles();
    let ender = handles.ender().expect("ender");
    let mut stdout = handles.stdout.take().expect("stdout");

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    built
        .core
        .threads
        .spawn(
            "flashrail-test-bind-stop",
            flashrail_core::threads::Writes::No,
            move |stop| {
                bind_stop(&stop, ender);
                let _ = started_tx.send(());
                let mut buf = [0u8; 32];
                let _ = stdout.read(&mut buf);
            },
        )
        .expect("spawn pipe reader");
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("pipe reader running");
    std::thread::sleep(Duration::from_millis(40));

    let t0 = Instant::now();
    let report = built.core.shutdown();
    let took = t0.elapsed();
    let _ = handles.wait();

    assert!(report.not_stopped.is_empty(), "{report:?}");
    assert!(took < Duration::from_millis(500), "bind_stop took {took:?}");
}

#[test]
fn save_folder_is_resolved_lazily_at_write_time_and_atomic_retries_5_32_33() {
    let dir = data_dir();
    let configured = dir.path().join("later-share");
    let fallback = dir.path().join("pictures");
    let wf = WriteFolder {
        setting: configured.to_string_lossy().into_owned(),
        fallback: fallback.clone(),
    };
    assert_eq!(at_write(&wf), fallback);
    assert!(!configured.exists());

    let files = AtomicFiles::new();
    let pic = RgbaImage::from_pixel(4, 4, [10, 20, 30, 255]);
    let first = save_sync(
        &files,
        &pic,
        OutputFrame::None,
        SaveTo::Folder {
            folder: wf.clone(),
            pattern: "shot".into(),
            facts: flashrail_core::file_name::NameFacts::at(chrono::Local::now(), 4, 4),
            first_folder: true,
        },
    )
    .expect("first save falls back");
    assert_eq!(first.folder.as_deref(), Some(fallback.as_path()));
    assert!(!configured.exists());

    std::fs::create_dir_all(&configured).expect("mount late folder");
    assert_eq!(at_write(&wf), configured);
    let next = save_sync(
        &files,
        &pic,
        OutputFrame::Border,
        SaveTo::Folder {
            folder: wf,
            pattern: "shot".into(),
            facts: flashrail_core::file_name::NameFacts::at(chrono::Local::now(), 4, 4),
            first_folder: false,
        },
    )
    .expect("second save notices mounted folder");
    assert_eq!(next.folder.as_deref(), Some(configured.as_path()));

    // Win32 transient error 5/32/33 retry loop succeeds cleanly after backoff.
    let mut tries = 0u32;
    rename_with_retries_by(5, RENAME_BACKOFF, || {
        tries += 1;
        match tries {
            1 => Err(io::Error::from_raw_os_error(5)),
            2 => Err(io::Error::from_raw_os_error(32)),
            3 => Err(io::Error::from_raw_os_error(33)),
            _ => Ok(()),
        }
    })
    .expect("transient AV codes 5/32/33 recover");
    assert_eq!(tries, 4);
}

#[test]
fn screenshot_preferences_keep_v048_wire_shape_and_round_trip_via_transfer() {
    let dir = data_dir();
    let built = core_in(dir.path());
    let mut prefs = quiet_prefs(built.core);
    assert!(prefs.screenshot.hotkeys.is_default());

    let default_json = serde_json::to_string(&Preferences::default()).expect("serialize default");
    let baseline: serde_json::Value = serde_json::from_str(&default_json).expect("value");
    let shot_obj = baseline
        .get("screenshot")
        .and_then(|v| v.as_object())
        .expect("screenshot object");
    assert!(!shot_obj.contains_key("capture"));
    assert!(!shot_obj.contains_key("record"));
    assert!(!shot_obj.contains_key("hotkeys"));
    assert!(!shot_obj.contains_key("folders"));

    let prefs_file = flashrail_core::preferences::path(dir.path());
    Preferences::default()
        .save(&prefs_file)
        .expect("save default preferences");
    let written_prefs = std::fs::read_to_string(&prefs_file)
        .expect("read saved default")
        .replace("\r\n", "\n");
    let golden_prefs =
        include_str!("../fixtures/persisted_shapes/preferences.json").replace("\r\n", "\n");
    assert_eq!(
        written_prefs, golden_prefs,
        "Preferences::default() drifted from v0.4.8 golden"
    );

    let default_export = preferences_transfer::to_json(&Preferences::default())
        .expect("export default")
        .replace("\r\n", "\n");
    let golden_export = include_str!("../fixtures/persisted_shapes/export.flashrail-settings.json")
        .replace("\r\n", "\n");
    assert_eq!(
        default_export, golden_export,
        "settings export drifted from v0.4.8 golden"
    );

    prefs.screenshot.capture.output_frame = "Shadow".into();
    prefs.screenshot.capture.capture_cursor = true;
    prefs.screenshot.record.fps = 30;
    prefs.screenshot.folders.save_directory = r"D:\Captures".into();
    prefs.screenshot.step_start = 5;

    let core = built.core;
    core.threads
        .handle()
        .block_on(set_preferences(core, prefs.clone()))
        .expect("save quiet screenshot prefs");

    prefs.screenshot.hotkeys.scroll = "Ctrl+Shift+S".into();
    assert!(
        !flashrail_core::hotkeys::from_prefs(&prefs).is_empty(),
        "shot hotkey must register in hotkeys::from_prefs"
    );

    let exported = preferences_transfer::to_json(&prefs).expect("export json");
    let exported_doc: serde_json::Value = serde_json::from_str(&exported).expect("export doc");
    assert_eq!(exported_doc["schema"], 8);
    let parsed_doc = preferences_transfer::from_json(&exported).expect("parse export");
    let (applied, _summary) =
        preferences_transfer::apply(&Preferences::default(), &parsed_doc).expect("apply export");

    assert_eq!(applied.screenshot.output_frame(), OutputFrame::Shadow);
    assert!(applied.screenshot.capture.capture_cursor);
    assert_eq!(applied.screenshot.record.fps, 30);
    assert_eq!(applied.screenshot.hotkeys.scroll, "Ctrl+Shift+S");
    assert_eq!(applied.screenshot.folders.save_directory, r"D:\Captures");
    assert_eq!(applied.screenshot.effective_step_start(), 5);
    assert_eq!(applied.screenshot.after_mode(), AfterCapture3::Edit);
}
