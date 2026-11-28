//! Everything [`Core::start`](crate::core::Core::start) does, in order, and the seam for the parts of it that reach the machine.
//!
//! The start runs on the presenter's UI thread, once the launcher window
//! exists. It starts work and does none: each duty queues a job on the UI
//! thread, starts a registered thread, or spawns onto the core's runtime, and
//! the reads of the disk go to one task on the blocking pool, in an order that
//! matters there. So the summon key is offered to Windows before anything is
//! read, and the first frame waits for none of it.
//!
//! The duties that reach the machine itself, rather than the data folder and
//! the platform, go through [`Startup`]: the keyboard hook snippets, taps and
//! the hyper key answer through, dictation's hook, the watch on the folders
//! applications install into, the scan of what is installed, the walk of the
//! folders file search indexes, and the command line the process was started
//! with. The app hands the core a [`RealStartup`]; the cases hand it a
//! [`FakeStartup`], which records what it was asked and does none of it.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::core::Core;
use crate::dictation::models::DictationSettings;
use crate::preferences::Preferences;

/// The parts of the start that reach the machine itself.
pub trait Startup: Send + Sync {
    /// The start reached the duty `name`, before running it.
    fn reached(&self, name: &'static str);
    /// Installs the keyboard hook snippets, double taps and the hyper key answer through.
    fn arm_keyboard_hook(&self, core: &'static Core);
    /// Gives dictation its settings and arms or removes its hook as they say.
    fn apply_dictation(&self, core: &'static Core, settings: &DictationSettings, paused: bool);
    /// Watches the folders applications install shortcuts into, and reindexes when one changes;
    /// and the `tools` folders (WinGet's Links and package folders), each by its own entries
    /// and waited for where it does not exist yet.
    fn watch_installs(&self, core: &'static Core, roots: Vec<PathBuf>, tools: Vec<PathBuf>);
    /// The Path or another environment variable changed (`WM_SETTINGCHANGE` "Environment"):
    /// the index is built again when what the Path reaches is indexed.
    fn environment_changed(&self, core: &'static Core);
    /// Reads last run's index and ranking, then scans what is installed.
    fn load_index(&self, core: &'static Core);
    /// Reads last run's file index of `scope`'s roots, walks them again and watches them, less
    /// its excluded folders.
    ///
    /// Called on the blocking pool.
    fn index_files(&self, core: &'static Core, scope: crate::catalog::Scope);
    /// The command line this process was started with.
    fn args(&self) -> Vec<String>;
}

/// The start as the app runs it: every duty does what it says.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealStartup;

impl Startup for RealStartup {
    fn reached(&self, name: &'static str) {
        crate::detail!("start: {name}");
    }

    fn arm_keyboard_hook(&self, core: &'static Core) {
        crate::snippets::expander::arm(core);
    }

    fn apply_dictation(&self, core: &'static Core, settings: &DictationSettings, paused: bool) {
        crate::apply_dictation(core, settings, paused);
    }

    fn watch_installs(&self, core: &'static Core, roots: Vec<PathBuf>, tools: Vec<PathBuf>) {
        let watcher = crate::apps_watch::AppWatcher::start_tools(
            core,
            roots,
            tools,
            crate::apps_watch::Pace::USUAL,
            move || crate::reload_index(core),
            || {},
        );
        if let Some(watcher) = watcher {
            // Held for the life of the core: dropping it ends the watch.
            if core.installs.set(watcher).is_err() {
                crate::say!("the install watch was started twice; the second is let go");
            }
        }
    }

    fn environment_changed(&self, core: &'static Core) {
        // On the runtime, not on the window's thread the broadcast arrived on: the setting is
        // behind an async lock, and the scan it may start is not that thread's to wait for.
        // Through the install watcher, which paces a burst of broadcasts into one scan.
        core.threads.handle().spawn(async move {
            if core.prefs.inner.lock().await.sources.winget_links {
                crate::apps_watch::environment_changed(core.installs.get(), || {
                    crate::reload_index(core)
                });
            }
        });
    }

    fn load_index(&self, core: &'static Core) {
        crate::load_registry(core);
    }

    fn index_files(&self, core: &'static Core, scope: crate::catalog::Scope) {
        // In this order: `warm` puts last run's index up and `rebuild`
        // replaces it, and the other way round would show the stale one after
        // the fresh one had already arrived. The index read back was walked with the
        // exclusions of its own run; the rebuild after it walks with these.
        core.catalog.warm(&scope.roots);
        core.catalog.rebuild(&core.threads, scope.clone());
        core.watching
            .re_root(&core.threads, core.catalog.clone(), scope);
    }

    fn args(&self) -> Vec<String> {
        std::env::args().collect()
    }
}

/// One thing [`FakeStartup`] was asked.
#[derive(Clone, Debug, PartialEq)]
pub enum StartupCall {
    Reached(&'static str),
    ArmKeyboardHook,
    ApplyDictation { enabled: bool, paused: bool },
    WatchInstalls(Vec<PathBuf>),
    /// The folders watched for what WinGet installs, beside the install roots.
    WatchTools(Vec<PathBuf>),
    /// The environment changed.
    EnvironmentChanged,
    LoadIndex,
    IndexFiles(Vec<PathBuf>),
    Args,
}

/// A [`Startup`] that records what it was asked, does nothing, and hands back the command line it was given.
#[derive(Default)]
pub struct FakeStartup {
    calls: Mutex<Vec<StartupCall>>,
    args: Vec<String>,
}

impl FakeStartup {
    /// Started with no command line beyond the program.
    pub fn new() -> FakeStartup {
        FakeStartup::with_args(vec!["flashrail.exe".to_string()])
    }

    /// Started with `args`, the program first.
    pub fn with_args(args: Vec<String>) -> FakeStartup {
        FakeStartup {
            calls: Mutex::new(Vec::new()),
            args,
        }
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<StartupCall> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The duties the start reached, in order.
    pub fn reached(&self) -> Vec<&'static str> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                StartupCall::Reached(name) => Some(name),
                _ => None,
            })
            .collect()
    }

    fn record(&self, call: StartupCall) {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(call);
    }
}

impl Startup for FakeStartup {
    fn reached(&self, name: &'static str) {
        self.record(StartupCall::Reached(name));
    }

    fn arm_keyboard_hook(&self, _core: &'static Core) {
        self.record(StartupCall::ArmKeyboardHook);
    }

    fn apply_dictation(&self, _core: &'static Core, settings: &DictationSettings, paused: bool) {
        self.record(StartupCall::ApplyDictation {
            enabled: settings.enabled,
            paused,
        });
    }

    fn watch_installs(&self, _core: &'static Core, roots: Vec<PathBuf>, tools: Vec<PathBuf>) {
        self.record(StartupCall::WatchInstalls(roots));
        self.record(StartupCall::WatchTools(tools));
    }

    fn environment_changed(&self, _core: &'static Core) {
        self.record(StartupCall::EnvironmentChanged);
    }

    fn load_index(&self, _core: &'static Core) {
        self.record(StartupCall::LoadIndex);
    }

    fn index_files(&self, _core: &'static Core, scope: crate::catalog::Scope) {
        self.record(StartupCall::IndexFiles(scope.roots));
    }

    fn args(&self) -> Vec<String> {
        self.record(StartupCall::Args);
        self.args.clone()
    }
}

/// One duty of the start: its name, and what it does with the preferences it started with.
type Duty = (&'static str, fn(&'static Core, &Preferences));

/// The start, in order. The summon key is first: everything after it can wait
/// for a person to press it, and nothing before it reads the disk.
pub const DUTIES: &[Duty] = &[
    ("hotkeys", hotkeys),
    ("look", look),
    ("tray", tray),
    ("extension events", extension_events),
    ("summon answer", summon_answer),
    ("keyboard hook", keyboard_hook),
    ("clipboard", clipboard),
    ("dictation", dictation),
    ("private mode", private_mode),
    ("settings file", settings_file),
    ("index", index),
    ("reads", reads),
    ("memory", memory),
    ("link", link),
];

/// The watch on Windows' memory notifications, which trims the caches when memory runs low.
fn memory(core: &'static Core, _prefs: &Preferences) {
    if let Err(e) = crate::resources::watch_pressure(core) {
        crate::say!("the memory-pressure watch was not started: {e}");
    }
}

/// Runs every duty, in order, with the preferences as they are now.
pub(crate) fn run(core: &'static Core) {
    let prefs = core.preferences_to_start_with();
    for (name, duty) in DUTIES {
        core.startup.reached(name);
        duty(core, &prefs);
    }
}

/// Reads the platform's events and registers every key the preferences name.
fn hotkeys(core: &'static Core, prefs: &Preferences) {
    crate::hotkey_host::start(core, prefs);
}

/// The windows' backdrop, tint and theme, and the launcher's size.
fn look(core: &'static Core, prefs: &Preferences) {
    crate::apply_backdrops(core, &prefs.appearance);
    crate::apply_window_size(core, &prefs.appearance);
}

/// The notification area icon, when the preferences want it.
fn tray(core: &'static Core, prefs: &Preferences) {
    crate::tray::start(core, prefs.general.show_in_tray);
}

/// What extensions ask the window for, published on the bus.
fn extension_events(core: &'static Core, _prefs: &Preferences) {
    crate::host::forward_events(core);
}

/// Once Windows has answered for the summon key: a refusal is said, and a first run is welcomed.
///
/// A job queued behind the registration, so it runs once the answer is in.
fn summon_answer(core: &'static Core, prefs: &Preferences) {
    let summon = prefs.hotkey.open_chords().next().unwrap_or_default().to_string();
    let windows_key = prefs.hotkey.windows_key();
    core.shell.run_on_main(Box::new(move || {
        crate::report_summon_trouble(core, &summon, windows_key);
        if core.first_run.owed() {
            crate::summon::show_welcome(core);
        }
    }));
}

/// The keyboard hook, when snippets, a double tap, the hyper key or a hook hotkey wants it.
///
/// Asked of the expander, which `Core::build` set from the preferences, since
/// only it knows whether any of the four does.
fn keyboard_hook(core: &'static Core, _prefs: &Preferences) {
    if core.expander.wanted() {
        core.startup.arm_keyboard_hook(core);
    }
}

/// The clipboard history's prune and count cap, then its watcher, on a thread of their own.
fn clipboard(core: &'static Core, _prefs: &Preferences) {
    crate::clipboard::monitor::start(core);
}

/// Dictation's hook, armed or removed as the preferences say.
fn dictation(core: &'static Core, prefs: &Preferences) {
    core.startup.apply_dictation(
        core,
        &crate::privacy::dictation_settings(prefs),
        prefs.privacy.paused,
    );
}

/// The standing sign that private mode is on, put up at start as well as when it is switched on.
fn private_mode(core: &'static Core, prefs: &Preferences) {
    crate::privacy::report(core, prefs.privacy.paused);
}

/// The trouble standing for the whole session when the settings file is from a newer Flashrail.
pub const SETTINGS_REFUSED: &str = "settings-refused";

/// Says, for the session, that nothing changed in settings is saved, when the settings file is
/// from a Flashrail this one cannot read; a file this one reads withdraws it.
fn settings_file(core: &'static Core, _prefs: &Preferences) {
    match core.prefs.refused() {
        Some(why) => crate::status::report(core, SETTINGS_REFUSED, why.to_string(), None),
        None => crate::status::resolved(core, SETTINGS_REFUSED),
    }
}

/// Last run's index and ranking, then the scan of what is installed.
fn index(core: &'static Core, _prefs: &Preferences) {
    core.startup.load_index(core);
}

/// Everything else the start reads or writes, in one task on the blocking pool, in this order.
///
/// Last run's icons; the first run's settings file; the login entry, reconciled
/// with the preference; the watch on the folders applications install into;
/// last run's file index, the walk that replaces it and its watch; the
/// snippets, the quicklinks and the scripts; then what the browser history
/// copies' folder holds that no copy needs (the byte budget's files the builds
/// before D247 kept, a whole making a quit stopped).
fn reads(core: &'static Core, prefs: &Preferences) {
    let prefs = prefs.clone();
    core.threads.handle().spawn_blocking(move || {
        // First: a summon soon after the start draws its rows' icons from these, and the file
        // index's read and walk below are the start's longest.
        core.icons.warm();
        first_settings(&core.first_run, &prefs, &core.prefs);
        crate::apply_autostart(
            core,
            prefs.general.open_at_login,
            crate::autostart::Asked::AtStart,
        );
        core.startup
            .watch_installs(core, install_roots(&prefs), tool_folders(&prefs));
        let scope = prefs.files.indexed_scope();
        // As the preferences were built, so a settings change that applied its own folders
        // while this one resolved is not walked over with the start's.
        core.catalog.settle(crate::state::AS_BUILT, &scope, || {
            // Wanted whether or not there is an index to build: every file source leaves out
            // what it leaves out.
            core.catalog.want(scope.clone());
            if !scope.roots.is_empty() {
                core.startup.index_files(core, scope.clone());
            }
        });
        crate::reload_snippets(core);
        crate::reload_quicklinks(core);
        crate::reload_scripts(core);
        crate::browsers::tidy_at_start(&crate::state::data_dir(core).join("browser-copies"));
        crate::say!("the start's reads are done");
    });
}

/// The command line this process was started with, when it asks for something.
///
/// Clicking a `flashrail://` link while Flashrail is not running starts it, so the
/// address arrives here rather than as a forward from a second launch.
fn link(core: &'static Core, _prefs: &Preferences) {
    let args = core.startup.args();
    crate::outside::arrived(core, &args);
}

/// The settings file, written once, on a first run that found none.
///
/// Its absence is what says this is a first run, so writing it is what stops
/// the welcome being every run. Only when there was not one: `FLASHRAIL_FIRST_RUN`
/// shows the welcome again on a machine that already has settings, and that
/// must not put them through a save.
///
/// Written as the preferences were built ([`crate::state::AS_BUILT`]), so a settings change
/// saved while the start was reading is never written over.
pub(crate) fn first_settings(
    first: &crate::FirstRun,
    prefs: &Preferences,
    state: &crate::state::PrefsState,
) {
    if !first.owed() || !first.unwritten() {
        return;
    }
    if let Err(err) = state.save(prefs, crate::state::AS_BUILT) {
        crate::say!("could not write the first settings file: {err}");
    }
}

/// The folders an installed application shows up in: the shortcut roots the
/// scan reads, and every folder the person named, watched on the same terms.
pub(crate) fn install_roots(prefs: &Preferences) -> Vec<PathBuf> {
    let mut roots = crate::apps::shortcut_roots();
    roots.extend(
        prefs
            .sources
            .folders
            .iter()
            .map(|one| PathBuf::from(crate::icons::expand_env(one))),
    );
    roots
}

/// The folders WinGet's programs show up in, when they are listed: its Links folders, and the
/// Path folders of its packages (the ones that are on the Path now: a package added to it later
/// is found by the environment's change, and watched from the next start).
pub(crate) fn tool_folders(prefs: &Preferences) -> Vec<PathBuf> {
    if !prefs.sources.winget_links {
        return Vec::new();
    }
    let mut folders = crate::apps::winget_link_folders();
    folders.extend(crate::apps::winget_path_folders());
    folders
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WinGet's folders are watched when its programs are listed, and not otherwise.
    #[test]
    fn winget_folders_are_watched_only_while_its_programs_are_listed() {
        let mut prefs = Preferences::default();
        prefs.sources.winget_links = false;
        assert!(tool_folders(&prefs).is_empty());

        prefs.sources.winget_links = true;
        let folders = tool_folders(&prefs);
        let links = crate::apps::winget_link_folders();
        assert!(!links.is_empty(), "no Links folder is named");
        for link in links {
            assert!(folders.contains(&link), "{link:?} is not watched: {folders:?}");
        }
    }

    /// A forced welcome on a machine that has settings writes nothing; a real first run writes them.
    #[test]
    fn the_first_settings_are_written_only_where_there_were_none() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("preferences.json");
        let state = crate::state::PrefsState::read(dir.path());
        let prefs = Preferences::default();

        first_settings(&crate::FirstRun::for_test(true, false), &prefs, &state);
        assert!(!path.exists(), "a forced welcome wrote over the settings");

        first_settings(&crate::FirstRun::for_test(false, false), &prefs, &state);
        assert!(!path.exists(), "a later run wrote settings");

        first_settings(&crate::FirstRun::for_test(true, true), &prefs, &state);
        assert!(path.exists(), "a first run left no settings file");
    }
}
