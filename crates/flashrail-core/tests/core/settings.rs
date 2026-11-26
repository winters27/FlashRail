//! The operating system's settings rows in the core (SECTION-CS2 11.2): the switch, the shared
//! shape's independence of Windows, the carry-over of user state through both scan routes, the
//! application give-way, and the opens.

use std::time::Duration;

use flashrail_core::platform::PlatformCall;
use flashrail_core::settings_rows::{OpenCommand, SettingsList, SettingsRow};

use crate::support::core_in;

fn row(id: &str, title: &str, open: OpenCommand) -> SettingsRow {
    SettingsRow {
        id: id.into(),
        source: "Control Panel".into(),
        title: title.into(),
        area: "".into(),
        tuning: "".into(),
        open,
        scopes: vec!["control-panel".into()],
        formerly: Vec::new(),
        icon: None,
    }
}

/// Every source but the settings rows off, so a scan reads nothing of the machine.
fn quiet_sources(core: &'static flashrail_core::core::Core, settings: bool) {
    core.threads.handle().block_on(async {
        let mut prefs = core.prefs.inner.lock().await;
        let sources = &mut prefs.sources;
        sources.shortcuts = false;
        sources.packaged_apps = false;
        sources.app_paths = false;
        sources.installed_programs = false;
        sources.path_executables = false;
        sources.winget_links = false;
        sources.games = false;
        sources.windows_settings = settings;
    });
}

/// One scan through `reload_index`, waited for.
fn rescan(core: &'static flashrail_core::core::Core) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core
        .bus
        .subscribe::<flashrail_core::RegistryUpdated>(move |total| {
            let _ = tx.lock().unwrap().send(*total);
        });
    flashrail_core::reload_index(core);
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the scan finished");
}

/// K1: with Windows settings off, the platform's settings list is never asked for, and no
/// setting row is indexed.
#[test]
fn the_switch_off_reads_nothing() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.refuse_settings_list();
    quiet_sources(built.core, false);
    rescan(built.core);
    assert!(
        !built
            .core
            .registry
            .index()
            .commands
            .iter()
            .any(|one| one.mode == "setting"),
        "a setting row with the switch off"
    );
}

/// X1: the shared shape names no Windows type, scheme, path or registry; and (R8, M5) the Windows
/// loader neither loads a module nor maps a file. The needles are built here so this file holds
/// none of them.
#[test]
fn the_shared_settings_shape_names_no_windows_type() {
    let root = flashrail_core::paths::workspace_root();
    let shared = std::fs::read_to_string(root.join("crates/flashrail-core/src/settings_rows.rs"))
        .expect("settings_rows.rs");
    for needle in [
        concat!("windows", "::"),
        concat!("Win", "32"),
        concat!("HK", "EY"),
        concat!("win", "reg"),
        concat!("System", "Root"),
        concat!("ms-", "settings"),
        concat!("control", ".exe"),
        concat!("cfg(", "windows)"),
    ] {
        assert!(!shared.contains(needle), "settings_rows.rs names {needle}");
    }
    let folder = root.join("crates/flashrail-core/src/settings_catalog");
    for entry in std::fs::read_dir(&folder).expect("settings_catalog/") {
        let path = entry.expect("an entry").path();
        let text = std::fs::read_to_string(&path).expect("a source file");
        for needle in [
            concat!("Load", "Library"),
            concat!("CreateFile", "Mapping"),
            concat!("MapView", "OfFile"),
            concat!("SHLoad", "IndirectString"),
            concat!("CoCreate", "Instance"),
        ] {
            assert!(!text.contains(needle), "{} calls {needle}", path.display());
        }
    }
}

/// U1: a row takes the first of its former ids that holds the person's state, through a fresh
/// core's first index build and through `reload_index`, for each store on its own (every arm of
/// `state_ids`): an alias, a binding, a pin, a hidden row and frecency.
#[test]
fn a_row_takes_its_former_id_when_that_id_has_user_state() {
    for store in ["alias", "binding", "pin", "hidden", "frecency"] {
        takes_its_former_id(store);
    }
}

/// U1 for one store: only `store` names `setting:old`.
fn takes_its_former_id(store: &str) {
    let temp = crate::support::data_dir();
    if store == "frecency" {
        let mut frecency = flashrail_core::registry::Frecency::default();
        frecency.record("setting:old", 1_700_000_000);
        frecency
            .save(&flashrail_core::registry::frecency_path(temp.path()))
            .expect("the ranking history is saved");
    }
    let built = core_in(temp.path());
    let core = built.core;
    let mut kept = row(
        "setting:task:{NEW}",
        "View advanced system settings",
        OpenCommand::Program {
            program: r"C:\Windows\System32\SystemPropertiesAdvanced.exe".into(),
            parameters: "".into(),
        },
    );
    kept.formerly = vec!["setting:old-unused".into(), "setting:old".into()];
    built.platform.set_settings_list(SettingsList {
        rows: vec![kept],
        ..SettingsList::default()
    });
    quiet_sources(core, true);
    core.threads.handle().block_on(async {
        let mut prefs = core.prefs.inner.lock().await;
        match store {
            "alias" => prefs.aliases.push(flashrail_core::registry::Alias {
                alias: "adv".into(),
                command: "setting:old".into(),
            }),
            "binding" => prefs.bindings.push(flashrail_core::bindings::Binding {
                accelerator: "Ctrl+Alt+F9".into(),
                action: flashrail_core::bindings::PRIMARY.to_string(),
                source: flashrail_core::bindings::Source::Command {
                    id: "setting:old".into(),
                },
                replace: false,
                argument: None,
            }),
            "pin" => prefs.sources.pinned.push("setting:old".into()),
            "hidden" => prefs.sources.hidden.push("setting:old".into()),
            _ => {}
        }
    });
    for route in ["the first build", "reload_index"] {
        if route == "the first build" {
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = std::sync::Mutex::new(tx);
            let _heard = core
                .bus
                .subscribe::<flashrail_core::RegistryUpdated>(move |total| {
                    if *total > 0 {
                        let _ = tx.lock().unwrap().send(*total);
                    }
                });
            flashrail_core::load_registry(core);
            rx.recv_timeout(Duration::from_secs(60))
                .expect("the first build finished");
        } else {
            rescan(core);
        }
        let index = core.registry.index();
        let found = index
            .commands
            .iter()
            .find(|one| one.title == "View advanced system settings")
            .unwrap_or_else(|| panic!("{store}, {route}: the row is missing"));
        assert_eq!(
            found.id, "setting:old",
            "{store}, {route}: the row did not take its former id"
        );
        if store == "alias" {
            assert_eq!(
                index.aliases.for_command("setting:old"),
                Some("adv"),
                "{route}: the alias does not find the row"
            );
        }
    }
}

/// D6: a setting never deletes an application of its title; a Control Panel row whose title and
/// program are an application's gives way to it (m8).
#[test]
fn an_application_named_like_a_setting_is_kept() {
    let titles = [
        "Task Manager",
        "Windows Tools",
        "Control Panel",
        "On-screen keyboard",
        "Live captions",
        "Voice access",
        "Windows Security",
    ];
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let mut rows: Vec<SettingsRow> = titles
        .iter()
        .enumerate()
        .map(|(at, title)| {
            row(
                &format!("setting:t{at}"),
                title,
                OpenCommand::Url(format!("ms-settings:t{at}").into()),
            )
        })
        .collect();
    rows.push(row(
        "setting:task:{TASKMGR}",
        "Task Manager",
        OpenCommand::Program {
            program: r"C:\Windows\System32\taskmgr.exe".into(),
            parameters: "/6".into(),
        },
    ));
    let apps: Vec<flashrail_core::registry::CommandRecord> = titles
        .iter()
        .map(|title| {
            // Task Manager's program is the task's.
            let program = match *title {
                "Task Manager" => "taskmgr".to_string(),
                other => other.replace(' ', "").to_lowercase(),
            };
            flashrail_core::registry::app_record(
                title,
                &format!(r"C:\Windows\System32\{program}.exe"),
                None,
                "Application",
            )
        })
        .collect();
    let settings = flashrail_core::settings_rows::records(
        SettingsList {
            rows,
            ..SettingsList::default()
        },
        &Default::default(),
    );
    let index = flashrail_core::index_with_settings(apps.clone(), settings);
    for app in &apps {
        assert!(
            index.iter().any(|one| one.id == app.id),
            "{} was deleted",
            app.title
        );
    }
    assert!(
        !index.iter().any(|one| one.id == "setting:task:{TASKMGR}"),
        "the Task Manager task stands beside the Task Manager application"
    );
    assert!(
        index.iter().any(|one| one.id == "setting:t0"),
        "the page titled Task Manager went"
    );
    drop(built);
}

/// O1: a program row opens through the platform's `start` (the shell), never `spawn_person`, with
/// its program and parameters as the list has them.
#[test]
fn a_program_row_opens_through_the_shell() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let program =
        flashrail_core::icons::expand_env(r"%SystemRoot%\System32\SystemPropertiesAdvanced.exe");
    let entrypoint = OpenCommand::Program {
        program: program.clone().into(),
        parameters: "".into(),
    }
    .entrypoint();
    built
        .core
        .threads
        .handle()
        .block_on(flashrail_core::settings_rows::open(built.core, &entrypoint))
        .expect("opened");
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Start {
            program,
            parameters: String::new()
        }]
    );
}

/// O2: an address row opens by its address; a Windows Security address too; one whose shape is
/// not a settings page's is refused with no call.
#[test]
fn an_address_row_opens_by_its_address() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.set_settings_schemes(&[
        "ms-settings",
        "windowsdefender",
        "ms-availablenetworks",
    ]);
    let open = |target: &str| {
        built
            .core
            .threads
            .handle()
            .block_on(flashrail_core::settings_rows::open(built.core, target))
    };
    open("ms-settings:display").expect("the display page");
    open("windowsdefender://Threat").expect("the threat page");
    assert!(
        open("windowsdefender://x y").is_err(),
        "a malformed address opened"
    );
    assert!(
        open("javascript:alert(1)").is_err(),
        "another scheme opened"
    );
    let opened: Vec<String> = built
        .platform
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            PlatformCall::Open { target, .. } => Some(target),
            _ => None,
        })
        .collect();
    assert_eq!(opened, ["ms-settings:display", "windowsdefender://Threat"]);
}

/// O4: a `start` that waits (the shell holding it while an administrator prompt is up) never holds
/// a runtime worker: another task on the runtime completes meanwhile.
#[test]
fn start_never_holds_a_runtime_worker() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let release = built.platform.hold_start();
    let entrypoint = OpenCommand::Program {
        program: r"C:\Windows\System32\a.exe".into(),
        parameters: "".into(),
    }
    .entrypoint();
    // As many held starts as the runtime has workers: run on a worker, they would take them all.
    let opening: Vec<_> = (0..flashrail_core::threads::RUNTIME_WORKERS)
        .map(|_| {
            let entrypoint = entrypoint.clone();
            core.threads
                .handle()
                .spawn(async move { flashrail_core::settings_rows::open(core, &entrypoint).await })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(200));
    let (tx, rx) = std::sync::mpsc::channel();
    core.threads.handle().spawn(async move {
        let _ = tx.send(());
    });
    let ran = rx.recv_timeout(Duration::from_secs(2));
    drop(release);
    assert!(
        ran.is_ok(),
        "a task waited behind the held starts: start held a worker"
    );
    for one in opening {
        core.threads
            .handle()
            .block_on(one)
            .expect("joined")
            .expect("opened");
    }
}
