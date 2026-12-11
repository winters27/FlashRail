/// Canonical user-facing product name across launcher, Settings, tray, and menus.
pub const PRODUCT_NAME: &str = "FlashRail";

pub mod action;
pub mod action_keys;
pub mod actions;
pub mod activity;
pub mod ai;
pub mod app_volume;
pub mod apps;
pub mod apps_watch;
pub mod atomic_file;
pub mod audio;
pub mod automation;
pub mod autostart;
pub mod bindings;
pub mod bounded;
pub mod browsers;
pub mod bundle;
pub mod bus;
pub mod calculator;
pub mod capture;
pub mod catalog;
pub mod clipboard;
pub mod colour;
pub mod com;
pub mod commands;
pub mod complete;
pub mod content;
pub mod controls;
pub mod convert;
pub mod copy;
pub mod core;
pub mod crash;
pub mod cursor;
pub mod dates;
pub mod desktops;
pub mod dialog;
pub mod dictation;
pub mod display_map;
pub mod displays;
pub mod emoji;
pub mod explorer;
pub mod extension_install;
pub mod exthost;
pub mod file_index;
pub mod ffmpeg;
pub mod file_name;
pub mod files;
pub mod files_ops;
pub mod folder_browse;
pub mod fonts;
pub mod frame;
pub mod games;
pub mod gecko_sessions;
pub mod hello;
pub mod helper;
pub mod hooks;
pub mod host;
pub mod host_bridge;
pub mod hotkey_host;
pub mod hotkeys;
pub mod hyper;
pub mod icons;
pub mod images;
pub mod input;
pub mod job;
pub mod json_store;
pub mod jumplists;
pub mod keysheet;
pub mod launcher;
pub mod layouts;
pub mod leavings;
pub mod lnk;
pub mod log;
pub mod main_thread;
pub mod markup;
pub mod media;
pub mod navigation;
pub mod notes;
pub mod object;
pub mod ocr;
pub mod opener;
pub mod outside;
pub mod paths;
pub mod pickers;
pub mod placement;
pub mod platform;
pub mod preferences;
pub mod preferences_transfer;
pub mod presenter;
pub mod previews;
pub mod privacy;
pub mod processes;
pub mod profiles;
pub mod profiles_store;
pub mod qr;
pub mod questions;
pub mod read;
pub mod quicklinks;
pub mod radios;
pub mod reach;
pub mod reads;
pub mod real_platform;
pub mod recent;
pub mod record;
pub mod recycle_bin;
pub mod registry;
pub mod resources;
pub mod root_match;
pub mod save;
pub mod scripts;
pub mod scroll;
pub mod secrets;
pub mod selection;
pub mod session;
pub mod settings_catalog;
pub mod settings_index;
pub mod settings_rows;
pub mod shell;
pub mod sleep;
pub mod snippets;
pub mod startup;
pub mod state;
pub mod state_cloud;
pub mod status;
pub mod store;
/// Behaviour tests that used to be a Cargo binary each. See `suite/mod.rs`.
#[cfg(test)]
mod suite;
pub mod summon;
pub mod sums;
pub mod synthetic;
pub mod system;
pub mod system_menu;
pub mod system_shortcuts;
pub mod taps;
pub mod terminals;
pub mod text;
pub mod threads;
pub mod timers;
pub mod timing;
pub mod tray;
pub mod tts;
pub mod uia;
pub mod update;
pub mod upload;
pub mod utilities;
pub mod weather;
pub mod websearch;
pub mod welcome;
pub mod widgets;
pub mod win_tap;
pub mod windowing;
pub mod windows_list;
pub mod workers;
pub mod zones;

use std::path::PathBuf;

use registry::{CommandRecord, Frecency};

use host::index_paths;
use state::now_seconds;

/// What the setting means, in one place both callers use.
///
/// A switch rather than a list of levels, because there are two and one of
/// them is the floor. `log.rs` explains why there is nothing below it.
pub(crate) fn log_level(detailed: bool) -> log::Level {
    if detailed {
        log::Level::Detailed
    } else {
        log::Level::Normal
    }
}

/// The index was replaced: by the cached one at start (0), or by a scan (its entry count).
pub struct RegistryUpdated;

impl bus::Event for RegistryUpdated {
    const NAME: &'static str = "flashrail://registry-updated";
    type Payload = usize;
}

/// Reads the installed command index and the saved ranking history.
///
/// A missing index is normal on a fresh checkout: nothing has been built yet,
/// so the root list is simply empty rather than an error.
///
/// Starts the work and returns: the preferences are read on the runtime, so
/// the caller never waits for their lock, and may be the UI thread.
pub fn load_registry(core: &'static core::Core) {
    let data_dir = core.paths.data_dir().to_path_buf();
    let frecency_path = registry::frecency_path(&data_dir);
    let cache_path = registry::cache_path(&data_dir);

    let state = &core.registry;
    let index_paths = index_paths(core);
    let workspaces = profiles_store::path(core);

    core.threads.handle().spawn(async move {
        let (sources, aliases, stated) = {
            let prefs = core.prefs.inner.lock().await;
            (
                prefs.sources.clone(),
                registry::Aliases::new(&prefs.aliases),
                // What the settings rows' ids carry over to (SECTION-CS2 5.4).
                (
                    prefs.aliases.clone(),
                    prefs.bindings.clone(),
                    prefs.sources.hidden.clone(),
                    prefs.sources.pinned.clone(),
                ),
            )
        };

        /*
         * Held for the whole of the first build, and put down however it ends.
         *
         * What the launcher draws over an empty list depends on it: "still
         * reading what is installed" while this is up, "no results for that
         * word" once it is down. Two of the paths below give up early, so it
         * is a guard rather than a store at the end.
         */
        let building = state::FirstScan::hold(state.first_scan.clone());

        /*
         * Both files are read here rather than before the spawn.
         *
         * They were read on the main thread, which put them in front of the
         * "ready" stamp and therefore in front of the hotkey working. Neither
         * is needed for that: the index cache is what the first search reads
         * and the ranking is what a launch records into, and both of those
         * happen after somebody has already pressed the key.
         *
         * On a blocking thread, because they are disk reads and the async
         * runtime is not the place for those.
         */
        let read = {
            let frecency_path = frecency_path.clone();
            let cache_path = cache_path.clone();

            tokio::task::spawn_blocking(move || {
                (
                    Frecency::load(&frecency_path),
                    registry::load_cache(&cache_path),
                )
            })
            .await
        };

        let Ok((frecency, cached)) = read else {
            crate::say!("could not read last run's index");
            return;
        };

        /*
         * The ranking, before anything can be launched.
         *
         * Set outside the cache check on purpose. It used to be inside it, so
         * on a first run, or any run where the cache was missing, the ranking
         * history and the path to save it stayed empty until the scan
         * finished, and anything launched in that window was recorded into a
         * copy that the scan then replaced.
         */
        state.ranking.store(std::sync::Arc::new(state::Ranking {
            frecency,
            path: frecency_path,
        }));

        // Last run's index, shown immediately. Discovery costs a PowerShell
        // round trip and thousands of filesystem calls, and this is what keeps
        // a cold start from spending a second half-populated.
        if !cached.is_empty() {
            println!("[flashrail] {} entries from cache", cached.len());

            adopt_commands(core, cached, Some(aliases.clone())).await;

            core.bus.publish::<RegistryUpdated>(0);
        }

        // The scan then rebuilds the index from scratch and replaces it
        // wholesale. Merging into the cache instead would mean an uninstalled
        // application never disappeared.
        let ranking = state.ranking.load_full();
        let fresh = tokio::task::spawn_blocking(move || {
            let start =
                |spec: &helper::Spec, tree: Option<&job::Job>| core.spawn_helper(spec, tree);
            let settings = settings_records(core, &sources, &stated, &ranking.frecency);
            scan_everything(&start, &sources, &index_paths, &workspaces, settings)
        })
        .await
        .unwrap_or_default();

        if fresh.is_empty() {
            return;
        }

        let total = fresh.len();
        let text = registry::cache_text(&fresh);

        // Only what the scan produced. Snippets, quicklinks and scripts are
        // somebody else's to maintain and are left exactly as they are.
        adopt_commands(core, fresh, Some(aliases)).await;

        if let Some(text) = text {
            tokio::task::spawn_blocking(move || {
                if let Err(err) = registry::write_cache(&cache_path, &text) {
                    // A missing cache only costs a slower next start.
                    crate::say!("could not write the index cache: {err}");
                }
            });
        }

        println!("[flashrail] indexed {total} entries");

        // Before the announcement, not after it. The window asks again when
        // it hears this, and an answer of "still reading" to a question asked
        // because the reading finished would be the wrong one by a frame.
        drop(building);

        /*
         * The window has already drawn its list by now.
         *
         * Discovery finishes a second or so after the UI first asked for
         * results and nothing re-asks on its own, so without this the user
         * keeps looking at the older list until they happen to type.
         */
        core.bus.publish::<RegistryUpdated>(total);
    });
}

/// The person's state the settings rows' ids carry over to: aliases, bindings, hidden and
/// pinned ids, read with the sources they came with.
type Stated = (
    Vec<registry::Alias>,
    Vec<bindings::Binding>,
    Vec<String>,
    Vec<String>,
);

/// The settings rows of this index build: none with the switch off, when the platform is not
/// even asked (SECTION-CS2 5.7); else the platform's list, each row under the id the person's
/// state names.
fn settings_records(
    core: &'static core::Core,
    sources: &preferences::Sources,
    stated: &Stated,
    frecency: &Frecency,
) -> Vec<CommandRecord> {
    if !sources.windows_settings {
        return Vec::new();
    }
    let started = std::time::Instant::now();
    let ids = settings_rows::state_ids(&stated.0, &stated.1, &stated.2, &stated.3, frecency);
    let records = settings_rows::records(core.platform.settings_list(), &ids);
    crate::detail!(
        "settings: {} rows in {:.1} ms",
        records.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    records
}

/// Builds the whole index: extensions, settings, applications, executables.
///
/// The double-tap gesture as the hook wants it, or nothing when it is off.
///
/// One translation, used by startup and by the settings window, so the two
/// cannot disagree about what is bound.
///
/// A double tap of Win is set aside while a Windows-key tap opens Flashrail (`windows_key`): its
/// first tap would already open Flashrail and its second put it away. Other modifiers' double
/// taps are untouched.
pub(crate) fn tap_binding(
    taps: &preferences::Taps,
    windows_key: bool,
) -> Option<snippets::expander::TapBinding> {
    taps.modifier
        .filter(|modifier| !(windows_key && *modifier == taps::Modifier::Win))
        .map(|modifier| snippets::expander::TapBinding {
            modifier,
            // A window of nothing would mean the second tap has to arrive in the
            // same instant, which is a gesture nobody can make.
            window_ms: taps.window_ms.max(1),
        })
}

/// Blocking on purpose. It is a PowerShell round trip plus a few thousand
/// filesystem calls, so it runs on a blocking task rather than holding an
/// async worker.
pub(crate) fn scan_everything(
    start: bounded::Start<'_>,
    sources: &preferences::Sources,
    index_paths: &[PathBuf],
    workspaces: &PathBuf,
    settings: Vec<CommandRecord>,
) -> Vec<registry::CommandRecord> {
    // Flashrail's own commands are never optional; they are how the launcher is
    // configured and repaired.
    let mut out = registry::builtins();
    // Every index that exists, deduplicated by id: an extension installed
    // under the data directory and the same one built from the repository are
    // the same command, and the installed copy is the one that wins.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for path in index_paths {
        for command in registry::load_index(path) {
            if seen.insert(command.id.clone()) {
                out.push(command);
            }
        }
    }

    // Saved window arrangements, which are rows like anything else so they can
    // be searched, aliased and given a key of their own.
    out.extend(profiles_store::records(workspaces));

    let shortcuts = if sources.shortcuts {
        apps::scan_shortcuts()
    } else {
        Vec::new()
    };

    // One PowerShell round trip covers three registry sources, so it is only
    // skipped when the user has turned all of them off.
    let registry_sources = sources.packaged_apps || sources.app_paths || sources.installed_programs;
    let packaged = if registry_sources {
        apps::scan_apps_folder(start)
    } else {
        Vec::new()
    };

    let on_path = if sources.path_executables {
        apps::scan_path_executables()
    } else {
        Vec::new()
    };

    // Folders somebody named themselves, walked exactly as the Start Menu is.
    let mine = apps::scan_folders(&sources.folders);

    // What WinGet installed: its links, and the Path folders of its packages.
    let winget = if sources.winget_links {
        apps::scan_winget()
    } else {
        Vec::new()
    };

    // Games, which no other source above can see: Steam writes a Start Menu
    // entry for almost nothing, so a machine full of them looks empty.
    let games = if sources.games {
        games::scan()
    } else {
        Vec::new()
    };

    // **Not from a Windows setting.** Settings rows are added after the applications below, so
    // an application called "Display" or "Sound" is not deleted by a page of the same title:
    // the name a setting holds is not a name an application has to give up.
    // Matched on the launch as well as the name ([`apps::Taken::keep`]): the Start Menu says
    // "Google Chrome" and App Paths says "chrome", and both run the same binary.
    let mut taken = apps::Taken::seeded(
        out.iter()
            .filter(|c| c.mode != "setting")
            .map(|c| c.title.clone()),
    );

    for app in &shortcuts {
        if taken.keep(app) {
            out.push(registry::app_record(
                &app.name,
                &app.path,
                app.icon_source.clone(),
                apps::categorize(app),
            ));
        }
    }

    // Before the registry sources: somebody who named a folder meant the copy
    // in it, and a name collision should not hand the row to a guess made from
    // an uninstall entry.
    for app in &mine {
        if taken.keep(app) {
            out.push(registry::app_record(
                &app.name,
                &app.path,
                app.icon_source.clone(),
                apps::categorize(app),
            ));
        }
    }

    for app in &games {
        if taken.keep(app) {
            out.push(registry::app_record(
                &app.name,
                &app.path,
                app.icon_source.clone(),
                apps::categorize(app),
            ));
        }
    }

    /*
     * WinGet's programs, after the shortcuts and before everything the registry or the Path
     * adds, sharing the names and launches those are judged by.
     *
     * Judged by what a link points at, not by the link: two names for one executable, or a
     * Path folder the PATH scan also reads, are one row. A console program is `cli`, which
     * Enter opens in a terminal that stays; one with a window is an ordinary application.
     */
    for app in &winget {
        if taken.keep(app) {
            out.push(registry::winget_record(app));
        }
    }

    for app in &packaged {
        if taken.keep(app) {
            out.push(registry::app_record(
                &app.name,
                &app.path,
                app.icon_source.clone(),
                apps::categorize(app),
            ));
        }
    }

    for app in &on_path {
        if taken.keep(app) {
            /*
             * A program on PATH is a command-line program, wherever it lives.
             *
             * This used to ask `categorize`, which answers by where a thing
             * resolves, and then rename only its "Application" answer. Every
             * other answer passed through, so **656 of the 1,142 entries on
             * this machine said "System"** because `reg`, `runonce` and
             * `openfiles` sit under the Windows directory. They then drew
             * under the heading "Command Line" while saying "System" on the
             * right: two different answers to "what is this" on one row.
             *
             * It also made "System" mean three unrelated things in one list,
             * since an application in the Windows folder and a Windows toggle
             * both say it too, and a toggle is a thing you flip.
             *
             * Where it lives is not what kind of thing it is, and where it
             * lives is already on the row: `executable_record` puts the full
             * path in the subtitle, which is the only thing telling three
             * Pythons apart.
             */
            out.push(registry::executable_record(
                &app.name,
                &app.path,
                "Command Line",
            ));
        }
    }

    println!(
        "[flashrail] {} shortcuts, {} packaged, {} from WinGet, {} on PATH, {} in named folders, \
         {} games",
        shortcuts.len(),
        packaged.len(),
        winget.len(),
        on_path.len(),
        mine.len(),
        games.len()
    );

    // Settings pages are not files, so no scan finds them. After the applications, and never
    // judged against their names (see `taken` above).
    index_with_settings(out, settings)
}

/// The scan's rows with the settings rows after them, one per id. A settings row never
/// deletes an application of its title; a Control Panel row whose title and program are an
/// application's gives way to that application (SECTION-CS2 3.1, m8: the task "Task Manager"
/// beside the Task Manager app). An application found by its shortcut is compared by the
/// shortcut's target, read only for the few applications titled like such a row.
pub fn index_with_settings(
    mut out: Vec<CommandRecord>,
    settings: Vec<CommandRecord>,
) -> Vec<CommandRecord> {
    use settings_catalog::live::fold;
    let file = |path: &str| {
        path.rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    // A Control Panel row's program, the only kind of row that gives way.
    let program_of = |setting: &CommandRecord| {
        if setting.extension_title != "Control Panel" {
            return None;
        }
        match settings_rows::OpenCommand::parse(&setting.entrypoint) {
            Some(settings_rows::OpenCommand::Program { program, .. }) => Some(file(&program)),
            _ => None,
        }
    };
    let titled: std::collections::HashSet<String> = settings
        .iter()
        .filter(|setting| program_of(setting).is_some())
        .map(|setting| fold(&setting.title))
        .collect();
    // Fold duplicate UWP Settings (`SystemSettings` / `windows.immersivecontrolpanel_`)
    // against the canonical `ms-settings:` Windows Setting row so "Settings [Win + I]"
    // appears once instead of twice (R1 dedup).
    let has_ms_settings = settings
        .iter()
        .any(|s| s.entrypoint.eq_ignore_ascii_case("ms-settings:"));
    if has_ms_settings {
        out.retain(|c| {
            if c.mode != "app" {
                return true;
            }
            let lower = c.entrypoint.to_ascii_lowercase();
            let app_id = lower.strip_prefix("shell:appsfolder\\").unwrap_or("");
            !(app_id.starts_with("windows.immersivecontrolpanel_")
                || file(&lower) == "systemsettings.exe")
        });
    }
    let apps: std::collections::HashSet<(String, String)> = out
        .iter()
        .filter(|c| c.mode == "app")
        .flat_map(|c| {
            let title = fold(&c.title);
            let target = (titled.contains(&title)
                && c.entrypoint.to_ascii_lowercase().ends_with(".lnk"))
            .then(|| {
                let link = std::path::Path::new(&c.entrypoint);
                lnk::target_of(link).or_else(|| lnk::environment_target_of(link))
            })
            .flatten()
            .map(|target| file(&target));
            [
                Some(file(&c.entrypoint)),
                c.icon.as_deref().map(file),
                target,
            ]
            .into_iter()
            .flatten()
            .map(move |f| (title.clone(), f))
        })
        .collect();
    out.extend(
        settings
            .into_iter()
            .filter(|setting| match program_of(setting) {
                Some(program) => !apps.contains(&(fold(&setting.title), program)),
                None => true,
            }),
    );
    registry::one_per_id(out)
}

/// Registers or removes Flashrail from the user's startup entries.
///
/// Safe to call on every launch to reconcile the preference with what is in
/// the registry: what it may write, and when, is `autostart::apply`'s. A
/// program other than the installed one writes nothing and reports nothing.
pub fn apply_autostart(core: &'static core::Core, enabled: bool, asked: autostart::Asked) {
    let result = autostart::apply(core, enabled, asked);

    /*
     * Reported, because the toggle now says something untrue.
     *
     * Writing the `Run` entry is a registry write and it can be refused: by
     * policy on a managed machine, by security software, or by the key being
     * owned by another user. The switch stays where it was put, the settings
     * row reads "on", and the next time the machine starts Flashrail does not.
     * Nothing about that morning suggests a setting is the reason.
     */
    match result {
        Ok(_) => status::resolved(core, AUTOSTART_TROUBLE),
        Err(err) => status::report(
            core,
            AUTOSTART_TROUBLE,
            format!(
                "Flashrail could not change whether it opens at login, so it will not \
                 start with Windows: {err}"
            ),
            Some("general"),
        ),
    }
}

/// The one startup-entry trouble, named once so the row and the report agree.
const AUTOSTART_TROUBLE: &str = "autostart";

/// Sizes the launcher from the appearance preference.
///
/// Re-centres afterwards. Growing a centred window from its top left corner
/// walks it down and right across the screen every time the row count changes.
///
/// The presenter re-centres by the same rule a summon uses (the core's
/// `placement`), rather than on the primary screen: changing the row count
/// while the launcher is up on the second monitor used to throw it back to
/// the first.
pub fn apply_window_size(core: &'static core::Core, appearance: &preferences::Appearance) {
    core.shell.resize_launcher(launcher_size(appearance));
}

/// The launcher's size the appearance preference asks for, in logical pixels.
///
/// Also what the presenter opens the launcher at, so the first summon and a
/// resize after a save agree.
pub fn launcher_size(appearance: &preferences::Appearance) -> presenter::LauncherSize {
    presenter::LauncherSize {
        width: f64::from(appearance.window_width.clamp(560, 1100)),
        height: appearance.window_height(),
        compact: (appearance.window_mode == preferences::WindowMode::Compact).then_some(
            presenter::Compact {
                favorites: appearance.compact_favorites,
            },
        ),
    }
}

/// Whether two dictation settings differ in a way the hook cares about.
///
/// Compared by serialisation rather than field by field: every field reaches
/// the service, so any change at all has to be pushed down, and a hand-written
/// comparison is one more place to forget a new field.
pub(crate) fn same_dictation(
    a: &dictation::models::DictationSettings,
    b: &dictation::models::DictationSettings,
) -> bool {
    serde_json::to_string(a).ok() == serde_json::to_string(b).ok()
}

/// Pushes dictation settings into the service and arms or removes the hook.
///
/// The hook fires on a thread with no route back to the frontend, so the
/// service has to hold its own copy of everything the trigger needs.
///
/// `paused` is private mode, and it is a parameter rather than something read
/// here so that every caller has to answer it. The two that apply preferences
/// pass what the preferences say; the hook's own health check passes what the
/// service already holds, because re-arming a hook is not the moment to change
/// what private mode is set to.
pub fn apply_dictation(
    core: &'static core::Core,
    settings: &dictation::models::DictationSettings,
    paused: bool,
) {
    let service = &core.dictation;
    service.set_settings(settings.clone());
    // Before the arming below, so there is no instant in which the hook is
    // armed and the refusal is not in place.
    service.set_paused(paused);

    if !settings.enabled {
        service.disable_hotkey();

        // And the local model goes with it. Switched off, dictation left the
        // speech server holding the model in memory until its own half-hour
        // idle limit ran out, which is the cost of a feature that is off.
        core.whisper.stop();
        core.local_model.unload();
        return;
    }

    let mut chord = match dictation::hotkey::chord_from_shortcut(
        &settings.shortcut_modifier,
        &settings.shortcut_key,
    ) {
        Ok(chord) => chord,
        Err(err) => {
            crate::say!("dictation shortcut is unusable: {err}");
            return;
        }
    };

    let (finish, cancel) = dictation::hotkey::end_keys(&settings.finish_key, &settings.cancel_key);
    chord.finish = finish;
    chord.cancel = cancel;

    match service.enable_hotkey(core, chord) {
        // Logged on success as well as failure. Only logging failures meant
        // silence could mean either "armed fine" or "never ran", which is
        // the one thing a log has to be able to tell apart.
        Ok(()) => crate::say!(
            "dictation hook armed for {}+{} (finish {}, cancel {})",
            settings.shortcut_modifier,
            settings.shortcut_key,
            settings.finish_key,
            settings.cancel_key
        ),
        Err(err) => crate::say!("could not arm the dictation hook: {err}"),
    }
}

/// Puts the notification-area menu at the pointer, a point on the screen in
/// physical pixels.
///
/// The presenter draws it, anchored so it opens up and away from the tray and
/// inside the work area of the screen the pointer is on.
pub fn show_tray_menu(core: &'static core::Core, at: (i32, i32)) {
    core.shell.tray_menu(at);
}

/// Reloads snippets into both the search index and the keyboard hook.
///
/// One function because they must never disagree: a snippet the launcher can
/// find but the hook cannot expand, or the reverse, is worse than neither.
pub fn reload_snippets(core: &'static core::Core) {
    let loaded = snippets::store::load(&snippets::store::path(core));

    core.expander.set_snippets(loaded.clone());

    let records: Vec<CommandRecord> = loaded
        .iter()
        .map(|snippet| registry::snippet_record(snippet))
        .collect();

    core.registry
        .update_index(move |index| index.snippets = records);
}

/// Reloads quicklinks into the search index.
pub fn reload_quicklinks(core: &'static core::Core) {
    let dir = quicklinks::store::data_dir(core);
    let loaded = quicklinks::store::load(&quicklinks::store::path(&dir));

    let records: Vec<CommandRecord> = loaded
        .iter()
        .map(|link| {
            registry::quicklink_record(
                &link.id,
                &link.name,
                &link.keyword,
                &link.link,
                link.needs_argument(),
                &link.tags,
            )
        })
        .collect();

    core.registry
        .update_index(move |index| index.quicklinks = records);
}

/// Rescans the script folders into the search index.
///
/// Scanning is a directory listing and a few kilobytes read per candidate, so
/// it happens when something changes rather than per keystroke, exactly as
/// snippets and quicklinks do. Off means no folders are touched at all, not
/// that the results are hidden afterwards.
pub fn reload_scripts(core: &'static core::Core) {
    let (prefs, registry) = (&core.prefs.inner, &core.registry);

    core.threads.handle().spawn(async move {
        let (enabled, folders) = {
            let held = prefs.lock().await;
            (held.scripts.enabled, held.scripts.folders.clone())
        };

        let records: Vec<CommandRecord> = if enabled {
            let folders: Vec<std::path::PathBuf> =
                folders.iter().map(std::path::PathBuf::from).collect();

            // On a blocking thread: this is a directory listing plus the first
            // few kilobytes of every candidate, and doing that on the runtime
            // would stall every other task for the length of a cold folder.
            tokio::task::spawn_blocking(move || {
                scripts::scan(&folders)
                    .iter()
                    .map(registry::script_record)
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        } else {
            Vec::new()
        };

        registry.update_index(move |index| index.scripts = records);
    });
}

/**
Puts a freshly scanned set of commands in the index, and rebuilds what the
installed extensions contribute to the action panel.

**The only place `index.commands` is replaced**, and `verify:source` holds that.
The two things here are one fact read twice: the index says which extension
commands exist, and the action registry says which of them can be run on a
file. A second place that set one without the other is the shape this codebase
already knows by heart, and here it would be an action panel offering to run a
command out of an extension that has just been uninstalled.

The contribution is built from the list about to land rather than read back
afterwards, so there is no window in which the two disagree and no second
lookup to get wrong.

`aliases` only when the caller has some; the scan carries them and a reindex
does not.

**Both kinds of contributed action are built here**, and that is the same rule
arriving a second time. An extension declares its actions in a manifest the
index carries; a configured MCP server declares its own in the preferences.
`ActionRegistry::contribute` replaces the whole list, so anything rebuilding one
half without the other would silently drop the other half: installing an
extension would take away every MCP action until the next settings save, and
saving a setting would take away every extension action until the next scan.
One funnel, both halves, every time. `verify:source` holds all of it.

Reading the MCP declarations here rather than taking them as a parameter is
what keeps the preferences the one source of truth for them. Nothing is started
and nothing is asked of any server: see [`actions::mcp::contributed`].
*/
pub async fn adopt_commands(
    core: &'static core::Core,
    commands: Vec<registry::CommandRecord>,
    aliases: Option<registry::Aliases>,
) {
    let mut contributed = actions::extension::contributed(&commands);

    // Held for one clone and let go, before anything else here runs. The
    // settings lock is taken by every save and by the AI gate, and this is on
    // the path a rescan takes.
    let servers = core.prefs.inner.lock().await.mcp.servers.clone();

    contributed.extend(actions::mcp::contributed(&servers));

    core.registry.update_index(move |index| {
        index.commands = commands;
        if let Some(aliases) = aliases {
            index.aliases = aliases;
        }
    });

    core.actions.contribute(contributed);
}

/// Rebuilds what is contributed, without rescanning anything.
///
/// For a settings save that changed the MCP servers. The index's commands have
/// not moved, so they are read back out and handed straight to the funnel
/// rather than a second route being opened to the action registry: the whole
/// point of `adopt_commands` being the only caller of `contribute` is that
/// there is nowhere else for the two halves to come apart.
pub async fn readopt_commands(core: &'static core::Core) {
    let commands = core.registry.index().commands.clone();

    adopt_commands(core, commands, None).await;
}

/// Rebuilds the index in the background, on the core's runtime.
pub fn reload_index(core: &'static core::Core) {
    use std::sync::atomic::Ordering;

    let state = &core.registry;

    // One scan at a time. Six source switches pressed in a row are six saves,
    // and each scan is a PowerShell round trip plus every Start Menu shortcut
    // on the machine. The request that arrives during one is remembered rather
    // than dropped, so the last switch pressed is in the index that ends up
    // being kept: dropping it would leave the list disagreeing with the screen
    // until something else asked for a scan.
    if state
        .scanning
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        state.rescan.store(true, Ordering::Release);
        return;
    }

    let prefs = &core.prefs.inner;
    let index_paths = index_paths(core);
    let workspaces = profiles_store::path(core);

    core.threads.handle().spawn(async move {
        loop {
            // Read per pass rather than once, because the pass exists to pick
            // up whatever changed while the previous one was running.
            let (sources, stated) = {
                let held = prefs.lock().await;
                (
                    held.sources.clone(),
                    (
                        held.aliases.clone(),
                        held.bindings.clone(),
                        held.sources.hidden.clone(),
                        held.sources.pinned.clone(),
                    ),
                )
            };
            let (paths, places) = (index_paths.clone(), workspaces.clone());
            let ranking = state.ranking.load_full();

            let fresh = tokio::task::spawn_blocking(move || {
                let start =
                    |spec: &helper::Spec, tree: Option<&job::Job>| core.spawn_helper(spec, tree);
                let settings = settings_records(core, &sources, &stated, &ranking.frecency);
                scan_everything(&start, &sources, &paths, &places, settings)
            })
            .await
            .unwrap_or_default();

            if !fresh.is_empty() {
                let total = fresh.len();
                adopt_commands(core, fresh, None).await;
                println!("[flashrail] reindexed {total} entries");
                core.bus.publish::<RegistryUpdated>(total);
            }

            state.scanning.store(false, Ordering::Release);

            if !state::take_repeat(&state.rescan, &state.scanning) {
                return;
            }
        }
    });
}

/// Binds the summon key.
///
/// A failure here is reported rather than fatal: another app may already hold
/// the combination, and a launcher that refuses to start because its hotkey is
/// taken is worse than one you have to click into.
/// Accelerators Flashrail asked for and did not get.
///
/// Registration fails when another application already owns the combination,
/// and Windows gives no way to find out which. **Until this existed the
/// failure was silent**: the settings window showed the key the user had
/// chosen, the key did nothing, and only a log line said why. A shortcut that
/// looks bound and is not is worse than one that is obviously off.
#[derive(Default)]
pub struct HotkeyConflicts {
    taken: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl HotkeyConflicts {
    fn note(&self, accelerator: &str, ok: bool) {
        let Ok(mut taken) = self.taken.lock() else {
            return;
        };

        if ok {
            taken.remove(accelerator);
        } else {
            taken.insert(accelerator.to_string());
        }
    }

    pub fn all(&self) -> Vec<String> {
        self.taken
            .lock()
            .map(|taken| taken.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// Whether Flashrail has ever run here, and whether that can be answered yet.
///
/// ## The fact, and where it comes from
///
/// A first run is a start with no settings file. That is the fact itself
/// rather than a flag about it: nothing has to be written to make it true, it
/// stops being true the moment anything saves, and it is right on a machine
/// Flashrail has been uninstalled from and put back on. A `welcomed: true` field
/// would be a second thing that could be wrong on its own.
///
/// ## Why the answer is withheld for a moment
///
/// Tauri creates the launcher's window **before** `setup` runs, so the page is
/// already loading while the summon key is still being registered. The one
/// sentence the welcome exists to get right is what that registration
/// answered, and answering the window early would mean answering it "the key
/// is fine" because nothing had asked for it yet. So `asked` is set once the
/// key has been offered to Windows, and until then this says nothing at all.
/// The window asks on mount and again when Rust tells it the launcher was
/// opened for this, and exactly one of those two lands after the key.
pub struct FirstRun {
    /// The welcome is owed and has not been handed over.
    ///
    /// Taken rather than read, so a summon after the welcome has been shown
    /// does not put it back on screen over whatever somebody is doing.
    owed: std::sync::atomic::AtomicBool,
    /// The summon key has been registered and the outcome recorded.
    asked: std::sync::atomic::AtomicBool,
    /// There was no settings file, so writing one is what records that Flashrail
    /// has now been set up here.
    unwritten: bool,
}

impl FirstRun {
    /// `unwritten` is deliberately not `owed`.
    ///
    /// Forcing the welcome with `FLASHRAIL_FIRST_RUN` on a machine that already has
    /// settings must not write over them, and a settings file that is already
    /// there is already the record that Flashrail has been set up here.
    fn new(owed: bool, unwritten: bool) -> Self {
        Self {
            owed: std::sync::atomic::AtomicBool::new(owed),
            asked: std::sync::atomic::AtomicBool::new(false),
            unwritten,
        }
    }

    /// The answer for a data folder: first when it holds no settings file.
    ///
    /// `FLASHRAIL_FIRST_RUN` forces it, which is how the welcome is looked at again
    /// without throwing away somebody's settings to do it. It does not make the
    /// file absent, so nothing is written and nothing is lost. Said out loud,
    /// because a welcome on a machine set up for months is alarming without a
    /// line saying it was asked for.
    pub(crate) fn of(data_dir: &std::path::Path) -> Self {
        let fresh = !preferences::path(data_dir).exists();
        let forced = std::env::var_os("FLASHRAIL_FIRST_RUN").is_some();
        if forced && !fresh {
            println!(
                "[flashrail] FLASHRAIL_FIRST_RUN set: showing the welcome without writing anything"
            );
        }
        Self::new(fresh || forced, fresh)
    }

    /// Whether there was no settings file, so the start writes the first one.
    pub(crate) fn unwritten(&self) -> bool {
        self.unwritten
    }

    /// A first run as given, for the cases of what the start does with one.
    #[cfg(test)]
    pub(crate) fn for_test(owed: bool, unwritten: bool) -> Self {
        Self::new(owed, unwritten)
    }

    /// Says the summon key has been offered to Windows and answered.
    pub(crate) fn key_was_asked_for(&self) {
        self.asked.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether a welcome is owed, without taking it.
    ///
    /// For the startup path, which decides what else to do about a refused key
    /// but is not the thing that hands the welcome over.
    pub fn owed(&self) -> bool {
        self.owed.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether a welcome is owed, and takes it if one is.
    ///
    /// False while the summon key has not been asked for: not "no welcome",
    /// but "not yet", and the window asks again when Rust says the launcher
    /// was opened for this.
    ///
    /// Taken rather than read, so the welcome is handed over once. The window
    /// asks on mount and on the event, and only one of those two should put a
    /// welcome on screen.
    pub fn take(&self) -> bool {
        use std::sync::atomic::Ordering;

        self.asked.load(Ordering::Acquire) && self.owed.swap(false, Ordering::AcqRel)
    }

    /// Whether the registration outcome is known, which is what makes the
    /// welcome answerable at all.
    pub fn answerable(&self) -> bool {
        self.asked.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// The settings panel holding the row that sets the summon key.
///
/// It has moved twice. `P1-11` wrote `general`; `P5-06` moved every hotkey
/// under Shortcuts and this followed; on 2026-09-05 a key went back to the
/// panel of the thing it does, so the summon key is under General again. Each
/// time, the window went on opening a panel that no longer had the row until
/// this caught up, which is why `verify-source` reads the settings catalogue
/// and refuses a section here that does not hold that row.
const SUMMON_SECTION: &str = "general";

/// Says out loud that the summon key never took.
///
/// Everything else about a refused key is visible in the settings window, in
/// the row that set it. The summon key is the exception that needed more,
/// because it is the key that opens the window where the message is: with it
/// taken there is no launcher, no taskbar button, and nothing on screen that
/// differs from Flashrail not running at all. On this machine that had already
/// happened, and the only record was one line in a log.
///
/// So the settings window is opened, once, at the section holding that row.
/// Heavy-handed for an ordinary setting, and right for this one: the
/// alternative is an application that starts and then cannot be reached.
///
/// **Except on a first run**, where the welcome is about to say the same thing
/// with more room and the fix on it. `welcome::also_open_settings` holds that
/// rule and a test says so.
///
/// What Windows answered is recorded when the registration job runs on the UI
/// thread, so the start calls this as a job queued behind it. Whether this is
/// a first run is the core's own `first_run`.
///
/// While a tap of the Windows key opens Flashrail too (`windows_key`), a refused chord leaves a
/// way in: it is said, and no window opens over it.
pub fn report_summon_trouble(core: &'static core::Core, summon: &str, windows_key: bool) {
    let first_run = core.first_run.owed();
    let taken = core.hotkeys.conflicts.all().iter().any(|key| key == summon);

    if !taken {
        return;
    }

    if windows_key {
        status::report(
            core,
            "summon-hotkey",
            format!(
                "{summon} is taken by another application, so it does not open Flashrail. The \
                 Windows key still does."
            ),
            Some(SUMMON_SECTION),
        );
        return;
    }

    /*
     * Through the status surface rather than straight at the tray.
     *
     * This used to write the tooltip itself, which was right when it was the
     * only thing that ever did. It is not any more: the tray icon, the startup
     * entry, the clipboard and two saved files all report now, and two writers
     * of one label means whichever ran last is the whole truth. Everything
     * goes through the one set, and the tray shows a count when there is more
     * than one thing wrong.
     */
    status::report(
        core,
        "summon-hotkey",
        format!(
            "{summon} is taken by another application, so there is no way to summon Flashrail. \
             Choose a different combination."
        ),
        Some(SUMMON_SECTION),
    );

    if !welcome::also_open_settings(true, first_run) {
        return;
    }

    if let Err(err) = commands::settings::settings_window(core, Some(SUMMON_SECTION)) {
        crate::say!("could not open settings at the summon key: {err}");
    }
}

/// Puts the OS material behind every window that floats over the desktop.
///
/// Both of them, and it has to be both. The launcher and the tray menu are the
/// two windows with nothing of Flashrail's behind them, so both need the compositor
/// to blur the desktop rather than an in-page `backdrop-filter`, which can only
/// reach content the page can see. A menu given the popover recipe instead
/// blurs nothing at all and shows the desktop straight through its own alpha.
///
/// One request to the presenter, which applies the look to every window it
/// owns, on its own thread.
pub fn apply_backdrops(core: &'static core::Core, appearance: &preferences::Appearance) {
    core.shell.restyle(presenter::Look::of(appearance));
}

/// Hides the launcher, so whatever was in front of it comes back.
///
/// Used by the built-ins that act on another application: a dictation started
/// from the launcher would otherwise be pasted into the launcher.
pub fn dismiss_main(core: &'static core::Core) {
    drop(summon::dismiss(core, presenter::Dismiss::Restore));
}

/// Keeps the launcher on screen while a capture surface has the keyboard.
///
/// Called just before the overlay is shown. See `summon::DismissOnBlur` for
/// why the launcher stays in the picture rather than getting out of it. A
/// second call before the overlay comes down replaces the first hold, so one
/// [`capture_over`] always lets go.
pub fn keep_main_through_capture(core: &'static core::Core) {
    core.launcher.hold_for_capture(&core.dismiss_on_blur);
}

/// The capture surface has gone: if the launcher stayed on screen it gets
/// the keyboard back, so the next keystroke goes where the eye is, and then
/// clicking away dismisses it again.
pub fn capture_over(core: &'static core::Core) {
    core.shell.refocus_launcher();
    // Let go only once the launcher has the keyboard back: a job queued
    // behind the refocus runs after it on the UI thread. Let go at once, the
    // focus still on its way back would read as clicking away.
    core.shell
        .run_on_main(Box::new(move || core.launcher.release_capture()));
}

#[cfg(test)]
mod tests {
    use super::{FirstRun, HotkeyConflicts};

    /// A Windows setting never deletes an application of the same title: both are in the index.
    /// Seven titles the shipped list holds (SECTION-CS2 5.8), each as a program in a folder
    /// somebody named.
    #[test]
    #[cfg(windows)]
    fn an_application_named_like_a_setting_is_kept() {
        const TITLES: [&str; 7] = [
            "Task Manager",
            "Windows Tools",
            "Control Panel",
            "On-screen keyboard",
            "Live captions",
            "Voice access",
            "Windows Security",
        ];
        let folder = tempfile::tempdir().expect("a folder");
        for title in TITLES {
            std::fs::write(folder.path().join(format!("{title}.exe")), b"x").expect("a program");
        }
        let sources = crate::preferences::Sources {
            shortcuts: false,
            packaged_apps: false,
            app_paths: false,
            installed_programs: false,
            path_executables: false,
            winget_links: false,
            windows_settings: true,
            games: false,
            folders: vec![folder.path().to_string_lossy().into_owned()],
            ..crate::preferences::Sources::default()
        };
        // The registry sources are all off, so nothing is asked of PowerShell.
        let start = |_: &crate::helper::Spec, _: Option<&crate::job::Job>| {
            Err(crate::helper::SpawnError {
                jobs: false,
                error: std::io::Error::other("nothing starts here"),
            })
        };
        let index = super::scan_everything(
            &start,
            &sources,
            &[],
            &folder.path().join("no arrangements"),
            crate::settings_catalog::records_here(),
        );

        for title in TITLES {
            let of = |mode: &str| index.iter().any(|c| c.title == title && c.mode == mode);
            assert!(of("setting"), "the catalog has no {title} setting");
            assert!(
                of("app"),
                "the {title} application was deleted by the setting"
            );
        }
    }

    /**
    The welcome is not answered before the summon key has been asked for.

    This is the ordering the whole first run turns on. Tauri creates the
    launcher's window **before** the `setup` hook that registers the key, so
    the page can ask what to show while nothing has yet asked Windows for
    anything. Answering then would answer "the key is fine", which on this
    machine is false and has been at every start for weeks.

    So the page asks twice, on mount and again when Rust says the launcher was
    opened for this, and this is the flag that decides which of the two gets an
    answer.
    */
    #[test]
    fn nothing_is_owed_until_the_summon_key_has_been_asked_for() {
        let first = FirstRun::new(true, true);

        assert!(
            !first.answerable(),
            "answerable before the key was asked for"
        );
        assert!(!first.take(), "the welcome was handed over before the key");

        first.key_was_asked_for();

        assert!(first.answerable());
        assert!(first.take(), "the welcome was lost by asking too early");
    }

    /// And it is handed over once.
    ///
    /// Both the mount question and the event ask, and a welcome that came back
    /// on the second would appear over whatever somebody had started doing.
    #[test]
    fn the_welcome_is_handed_over_exactly_once() {
        let first = FirstRun::new(true, true);
        first.key_was_asked_for();

        assert!(first.take());
        assert!(!first.take(), "the welcome came back a second time");
    }

    /// A start that is not a first run owes nothing, whenever it is asked.
    #[test]
    fn a_start_that_is_not_a_first_run_owes_nothing() {
        let first = FirstRun::new(false, false);
        first.key_was_asked_for();

        assert!(first.answerable());
        assert!(!first.take());
    }

    /// A key that binds after being refused stops being reported.
    ///
    /// The refusal is what the settings window reads, so a stale entry would
    /// paint a working shortcut red forever. This is not hypothetical: a
    /// combination is often taken because the previous owner is still closing,
    /// and Flashrail rebinds every time that row is edited.
    #[test]
    fn a_key_that_binds_the_second_time_stops_being_reported() {
        let conflicts = HotkeyConflicts::default();

        conflicts.note("Alt+Space", false);
        assert_eq!(conflicts.all(), vec!["Alt+Space".to_string()]);

        conflicts.note("Alt+Space", true);
        assert!(
            conflicts.all().is_empty(),
            "a key that bound is still reported as taken"
        );
    }

    #[test]
    fn index_with_settings_folds_duplicate_uwp_settings_app() {
        use crate::{index_with_settings, CommandRecord};

        let uwp_settings = CommandRecord {
            id: "app:settings".into(),
            extension: "app".into(),
            extension_title: "Application".into(),
            command: "settings".into(),
            title: "Settings".into(),
            subtitle: String::new(),
            description: String::new(),
            mode: "app".into(),
            entrypoint:
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"
                    .into(),
            icon: None,
            keywords: Vec::new(),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            tuning: String::new().into(),
        };
        let ms_settings = CommandRecord {
            id: "setting:ms-settings".into(),
            extension: "setting".into(),
            extension_title: "Windows Settings".into(),
            command: "ms-settings".into(),
            title: "Settings".into(),
            subtitle: "System".into(),
            description: String::new(),
            mode: "setting".into(),
            entrypoint: "ms-settings:".into(),
            icon: None,
            keywords: Vec::new(),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            tuning: String::new().into(),
        };
        let combined = index_with_settings(vec![uwp_settings], vec![ms_settings]);
        let settings_rows: Vec<&str> = combined
            .iter()
            .filter(|c| c.title == "Settings")
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(settings_rows, vec!["setting:ms-settings"]);
    }

    /// One refused key does not hide another.
    ///
    /// Per-command shortcuts arrive here now as well as the four named ones,
    /// so there can be several at once and each has its own row to mark.
    #[test]
    fn every_refused_key_is_reported_not_just_the_last() {
        let conflicts = HotkeyConflicts::default();

        conflicts.note("Alt+Space", false);
        conflicts.note("Ctrl+Alt+W", false);

        let mut taken = conflicts.all();
        taken.sort();
        assert_eq!(
            taken,
            vec!["Alt+Space".to_string(), "Ctrl+Alt+W".to_string()]
        );
    }
}
