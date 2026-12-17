//! The brain as one value: every service a named field, built once, started once, stopped once.
//!
//! A field per service rather than a map from type to value, so the compiler
//! knows the list: no lookup can name a service that was never built. Three
//! lifetimes exist. Most services are built in [`Core::build`]. A few can only
//! exist later and are a `OnceLock` whose getter answers `None` until then.
//! A few come and go while Flashrail runs, as a setting turns them on and off, and
//! are created and destroyed on the UI thread through the presenter.
//!
//! `build` constructs and starts nothing: no thread of the brain's own, no
//! timer, no child process, no hook, no socket, and it sets no process-wide
//! value, so two cores can be built side by side in one test binary.
//! [`Core::start`] is what starts the background work, once, after the
//! presenter is ready: every duty `crate::startup` lists, in order.
//! [`Core::shutdown`] stops it, once, within a bound.
//!
//! The core is leaked into a `&'static`: it lives as long as the process,
//! and a task or a callback can hold it without counting references.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::bus::Bus;
pub use crate::commands::system::HotkeyCaptureMode;
use crate::com::ON_UI_THREAD;
use crate::helper::{AsyncHelper, Helper, SpawnError, Spec};
use crate::job::{Job, SessionJob};
use crate::paths::Paths;
use crate::platform::Platform;
use crate::presenter::Shell;
use crate::startup::Startup;
use crate::threads::{StopReport, Threads};

/// How long a shutdown may take in all: threads, runtime, flushes.
pub const SHUTDOWN_BOUND: Duration = Duration::from_secs(2);

/// What [`Core::build`] needs that only the running program knows.
#[derive(Clone)]
pub struct Config {
    pub paths: Paths,
    /// What the start does that reaches the machine itself: the app's is a
    /// [`RealStartup`](crate::startup::RealStartup), a case's a
    /// [`FakeStartup`](crate::startup::FakeStartup).
    pub startup: Arc<dyn Startup>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

/// The brain.
pub struct Core {
    pub paths: Paths,
    pub bus: Bus,
    pub shell: Arc<dyn Shell>,
    pub platform: Arc<dyn Platform>,
    pub threads: Threads,
    /// The person's preferences, read from the data folder.
    pub prefs: crate::state::PrefsState,
    /// The open windows as launcher rows, from the last reading.
    pub fresh_records: crate::windowing::Windows,
    /// The thread a summon's reading of the open windows runs on.
    pub window_reader: crate::windowing::Reader,
    /// The programs playing sound, each with its own volume, from the last reading.
    pub fresh_volume: crate::state::Fresh<Vec<crate::app_volume::Session>>,
    /// What is playing, from the last reading.
    pub fresh_media: crate::state::Fresh<Option<crate::media::NowPlaying>>,
    /// What the Now Playing widget keeps between its readings.
    pub media_widget: crate::media::Widget,
    /// The terminal profiles this machine offers, from the last reading.
    pub fresh_terminals: crate::state::Fresh<Vec<crate::terminals::Profile>>,
    /// The switches Windows has (mute, dark mode, the radios), from the last reading.
    pub fresh_live: crate::state::Fresh<crate::system::Live>,
    /// The running programs, from the last reading.
    pub fresh_processes: crate::state::Fresh<Vec<crate::processes::Process>>,
    /// The sums somebody asked for before, read from the data folder when first asked.
    pub sums: crate::sums::Sums,
    /// The AI conversations, read from the data folder by `build`.
    pub chat: crate::ai::chat::Chat,
    /// What every AI provider has cost, read from the data folder by `build`.
    pub ledger: crate::ai::ledger::Ledger,
    /// Each AI service's check generations, listing refreshes and addresses, in memory.
    pub catalogs: crate::ai::catalog::Catalogs,
    /// What FlashRail learned about each AI key, read from the data folder by `build`.
    pub keys: crate::ai::catalog::facts::Facts,
    /// Flashrail's own MCP server for Claude Code, started the first time a turn needs it.
    pub mcp_link: crate::ai::mcp::link::Link,
    /// The extension store's catalogue while the store is open.
    pub store: crate::store::StoreState,
    /// The notes, read from the data folder when first asked.
    pub notes: crate::notes::Notes,
    /// The window pictures and file looks the switcher and the launcher have shown.
    pub previews: crate::previews::Previews,
    /// The folder reads Tab's completion has in flight, one per folder.
    pub folder_reads: crate::reads::Reads<String, Vec<String>>,
    /// The file reads the preview strip has in flight, one per file.
    pub file_reads: crate::reads::Reads<String, Option<crate::previews::Look>>,
    /// The icon reads the rows have in flight, one per file.
    pub icon_reads: crate::reads::Reads<String, Option<String>>,
    /// The icon reads of picture files the rows have in flight, one per file, chosen by name
    /// alone (`icons::thumbnailed_name`): a table of their own, since a thumbnail can take half a
    /// second or more to make (a process's first), and a read waiting for one in `icon_reads`
    /// would hold one of the two places its volume gives a program's icon. A share that has
    /// stopped answering can hold two reads of each table.
    pub thumbnail_reads: crate::reads::Reads<String, Option<String>>,
    /// The reads of a window's controls the controls search has in flight, one per window: a
    /// window that has stopped answering holds one thread for its bounded walk however many
    /// keystrokes ask.
    pub control_reads: crate::reads::Reads<
        crate::reads::Job<Result<crate::platform::WindowControls, String>>,
        Result<crate::platform::WindowControls, String>,
    >,
    /// The browser tabs this summon has read, one read in flight per window.
    pub open_tabs: crate::uia::OpenTabs,
    /// Which browser history copies this summon has made fresh, when each profile's copy was
    /// last made again for a tab's address, and the makings running behind answers given.
    pub history_copies: crate::browsers::Copies,
    /// The emoji corpus, built the first time a search reaches for it.
    pub emoji: crate::emoji::Emoji,
    /// Which search is the newest, so an overtaken one stops before its slow sources.
    pub searching: crate::state::Searching,
    /// The Recent folder's shortcuts, read at most once every few seconds.
    pub fresh_traces: crate::state::Fresh<Arc<Vec<crate::files::Trace>>>,
    /// Mounted fixed and removable drives (HDD, SSD, USB), read at most once every few seconds.
    pub fresh_drives: crate::state::Fresh<Arc<Vec<crate::registry::CommandRecord>>>,
    /// Windows' time zone table, read the first time a city is asked about.
    pub fresh_zones: crate::state::Fresh<Arc<Vec<crate::zones::Zone>>>,
    /// The installed fonts, read the first time `font` is typed.
    pub fresh_fonts: crate::state::Fresh<Arc<Vec<String>>>,
    /// The last weather reading, handed back while it is recent.
    pub forecast: crate::weather::Forecast,
    /// Which installed extensions the store has newer versions of, and what is being done about it.
    pub extension_updates: crate::store::updates::ExtensionUpdates,
    /// Whether this is the first run here, and whether the summon key has been asked for yet.
    pub first_run: crate::FirstRun,
    /// The shared memory hysteresis state read by `resources` and `flashrail-index` (F1.6).
    pub memory: Arc<flashrail_index::engine::memory::MemoryState>,
    /// FlashRail's native file index service (`flashrail-index`, F1.6).
    pub file_index: crate::file_index::FileIndex,
    /// The AI's approval cards waiting on somebody.
    pub approval: crate::ai::approval::Pending,
    /// Whether the AI turn in flight has been told to stop.
    pub halt: crate::ai::approval::Halt,
    /// What this run has done, and what of it can be taken back.
    pub activity: crate::activity::Activity,
    /// Everything a search can find, and how often each thing was chosen.
    pub registry: crate::state::RegistryState,
    /// How long opening things took, for the panel that shows it.
    pub timings: crate::timing::Timings,
    /// Everything that is quietly not working, for whoever can show it.
    pub status: crate::status::Status,
    /// What each extension has been allowed, read from the data folder.
    pub grants: crate::exthost::grants::Grants,
    /// The extension host: started on the first extension opened, let go when idle.
    pub host: crate::state::HostState,
    /// What the keyboard hook answers to: snippets, double taps, the hyper key
    /// and the hook's hotkeys, as the preferences set them.
    pub expander: crate::snippets::expander::Expander,
    /// What each keyboard hook looked like the last time anybody asked whether it is alive.
    pub hook_watch: crate::hooks::Watch,
    /// The system settings a launcher draws with, as last read.
    pub system_settings: crate::session::Seen,
    /// The voice Windows has, started by the first thing it reads aloud.
    pub sapi: crate::tts::sapi::Sapi,
    /// Dictation's settings and the recording in progress.
    pub dictation: crate::dictation::service::DictationService,
    /// Where the check for a newer Flashrail has got to.
    pub updates: crate::update::Updates,
    /// The local whisper.cpp server, started by the first dictation that needs it.
    pub whisper: crate::dictation::server::WhisperServer,
    /// Which whisper.cpp builds are installed and what upstream last said, cached.
    pub engine_updates: crate::dictation::engine_update::EngineUpdates,
    /// The clipboard history, with the recording rules the preferences set.
    ///
    /// `None` when its store in the data folder could not be opened, which
    /// is logged; everything that reads the history then says it is not
    /// running.
    pub clipboard_history: Option<crate::clipboard::monitor::Clipboard>,
    /// The icons extracted for rows, kept in the data folder between runs.
    pub icons: Arc<crate::icons::Icons>,
    /// The questions waiting on a person, drawn as a card in the launcher.
    pub questions: crate::questions::Questions,
    /// How many of Windows' pickers are open.
    pub pickers: crate::pickers::Open,
    /// What sets a display's mode: Windows, or a case's recording stand-in.
    pub displays: crate::displays::Displays,
    /// The documents every application remembers opening, from the last reading.
    pub fresh_jumplists: crate::state::Fresh<Vec<crate::jumplists::Recent>>,
    /// Whether clicking away dismisses the launcher, and what holds it on screen.
    pub dismiss_on_blur: crate::summon::DismissOnBlur,
    /// Whether the launcher stays up when a program takes the keyboard by itself.
    pub stay_open: crate::summon::StayOpen,
    /// The launcher's dismissals, its pending release, and its icon writes.
    pub launcher: crate::summon::Launcher,
    /// Which screen the launcher appears on, readable without waiting.
    pub placement: crate::placement::Placement,
    /// What the dictation panel shows, for a panel drawn after it was told.
    pub dictation_panel: crate::dictation::panel::PanelState,
    /// Whether private mode is on, asked in front of every picture of the screen.
    pub privacy: crate::privacy::Privacy,
    /// The screen as it was when a capture began, held while the overlay is up.
    pub frozen: crate::commands::system::Frozen,
    /// Whoever is waiting for the capture overlay to hand a rectangle back.
    pub choosing: crate::commands::system::Choosing,
    /// The picture the markup window is working on.
    pub marking: crate::commands::system::Marking,
    /// Optional live annotation state attached to the markup window.
    pub editable_markup: crate::commands::system::EditableMarking,
    /// Video clip queued for the video annotation editor.
    pub video_annotating: crate::commands::system::VideoAnnotating,
    /// Passive capture toast notices queued by core capture commands for the presenter.
    pub capture_notices: crate::commands::system::CaptureNotices,
    /// Pending capture overlay mode queued by a global hotkey (`Scroll`, `Text`, `Qr`, `Record`).
    pub pending_hotkey_mode: std::sync::Mutex<Option<HotkeyCaptureMode>>,
    /// Pending pictures queued for floating pin windows.
    pub pinning: crate::commands::system::Pinning,
    /// Persistent recent captures store (`<data_dir>/recent`), lazily dispatched on `WorkerKind::Recent`.
    pub recent: crate::recent::Recent,
    /// Screen video & GIF recording service.
    pub recording: crate::record::RecordingService,
    /// The speech model loaded into Flashrail itself (Parakeet or Cohere Nano), loaded by
    /// the first dictation that uses it and let go when idle.
    pub local_model: crate::dictation::resident::Resident,
    /// The local dictation install running from Settings, one at a time.
    pub model_installs: crate::dictation::assets::Installs,
    /// Every action Flashrail ships, and those extensions and MCP servers add.
    pub actions: crate::action::ActionRegistry,
    /// The hotkeys registered with Windows, what each does, and which were refused.
    pub hotkeys: crate::hotkey_host::Host,
    /// The scripts started from the launcher that have not ended, by job.
    pub running_scripts: crate::commands::scripts::Running,
    /// What the start does that reaches the machine itself.
    pub startup: Arc<dyn Startup>,
    /// Every cache and pool, by name, with what each holds and how each lets go.
    pub resources: crate::resources::Registry,
    /// The trims a hide scheduled, ended by the next summon.
    pub rest: crate::resources::Rest,
    /// The watch on the folders applications install into, once the start has begun it.
    pub installs: OnceLock<crate::apps_watch::AppWatcher>,
    /// Persistent worker lanes for screenshot capture, save/copy, convert, record, and video seek.
    pub workers: crate::workers::Workers,
    /// Re-entrancy flag for screenshot/region capture flights.
    pub capturing: crate::workers::CapturingFlag,
    /// Delayed-capture countdown holding `capturing` until the countdown fires or is cancelled.
    pub countdown: std::sync::Mutex<Option<crate::commands::system::PendingCountdown>>,
    /// Held while an editor exists, inline or detached; a capture, recording or mark-up start
    /// checks it together with `capturing`.
    pub editor_open: crate::workers::CapturingFlag,
    /// Step badge / font glyph cache kept off module-global statics.
    pub glyph_cache: std::sync::Mutex<crate::markup::text::GlyphCache>,
    /// Per-core counter for unique atomic staging temp files.
    pub atomic_files: crate::atomic_file::AtomicFiles,
    /// Shared SSRF-safe HTTP client and concurrency cap for remote extension images.
    pub remote_image_client: OnceLock<Result<reqwest::Client, String>>,
    pub remote_image_semaphore: tokio::sync::Semaphore,
    pub remote_image_decode_semaphore: tokio::sync::Semaphore,
    pub remote_image_cache: crate::commands::extensions::RemoteImageCache,
    /// Cached Windows Print Screen settings index facts (`AllSystemSettings_*.xml`), read once per core.
    pub system_shortcut_facts: OnceLock<crate::system_shortcuts::SystemShortcutFacts>,
    /// The preferences as `build` read them, for a start that finds them busy; taken by the start.
    started_with: std::sync::Mutex<Option<crate::preferences::Preferences>>,
    /// Set once by the app at start; absent where no supervisor runs.
    session_job: OnceLock<SessionJob>,
    started: AtomicBool,
    stopping: AtomicBool,
    stopped: OnceLock<StopReport>,
}

/// A task on the core's runtime that is aborted when this is dropped before it ends, as
/// [`Core::run_cancelling`] gives. Awaited, it answers as the task's `JoinHandle` does.
pub struct Cancelling<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for Cancelling<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T> std::future::Future for Cancelling<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.0).poll(cx)
    }
}

impl Core {
    /// Builds every service. Starts no work of its own.
    ///
    /// Reads what the services are built from: the preferences file in the
    /// data folder, the extension grants, the AI conversations, and the clipboard history's and the
    /// extensions' stores there, which are created on the first run. The log
    /// level they name is the app's to apply, with the
    /// log it opens, since a level is process-wide and building sets nothing
    /// process-wide.
    ///
    /// The runtime is built here, as the startup order has it, and its
    /// workers are created parked: they run nothing until something is
    /// spawned on it, which only `start` and the services do.
    pub fn build(
        config: Config,
        shell: Arc<dyn Shell>,
        platform: Arc<dyn Platform>,
    ) -> std::io::Result<&'static Core> {
        // Asked before the file is read: reading puts an unreadable file aside
        // and can leave one behind it, so this is the last clean answer.
        let first_run = crate::FirstRun::of(config.paths.data_dir());
        let prefs = crate::state::PrefsState::read(config.paths.data_dir());
        // Nothing else can hold the lock yet: the core that would share it
        // does not exist until this returns.
        let read = prefs
            .inner
            .try_lock()
            .map(|read| read.clone())
            .unwrap_or_default();
        let clipboard_history = crate::clipboard::monitor::Clipboard::open(config.paths.data_dir());
        if let Some(history) = &clipboard_history {
            history.set_rules(crate::privacy::clipboard_rules(&read));
        }
        let grants = crate::exthost::grants::Grants::open(config.paths.data_dir());
        let host = crate::state::HostState::new(&config.paths);
        let expander = crate::snippets::expander::Expander::new();
        expander.set_enabled(read.snippets.expand_keywords);
        expander.set_tap_binding(crate::tap_binding(&read.taps, read.hotkey.windows_key()));
        expander.set_hyper(read.hyper.key);
        expander.set_hotkeys(crate::hotkeys::from_prefs(&read));
        expander.set_windows_key(read.hotkey.windows_key());
        let dismiss_on_blur = {
            let wanted = read.hotkey.dismiss_on_blur;
            // Opening devtools takes focus, which would dismiss the launcher
            // the instant somebody tried to inspect it. Read from the
            // environment once, for the whole run.
            let forced_off = std::env::var_os("FLASHRAIL_NO_AUTOHIDE").is_some();
            if forced_off {
                println!("[flashrail] FLASHRAIL_NO_AUTOHIDE set: the launcher will not dismiss on focus loss");
            }
            crate::summon::DismissOnBlur::new(wanted, forced_off)
        };
        let stay_open = crate::summon::StayOpen::new(read.hotkey.stay_open);
        // Read on every summon, from a path that may not wait, so it is kept
        // as an atomic rather than behind the preferences lock.
        let placement = crate::placement::Placement::default();
        placement.set(read.appearance.summon_on);
        // Before anything can take a picture, so a run that starts in private
        // mode never photographs the screen while the setting is on its way.
        let privacy = crate::privacy::Privacy::default();
        privacy.set(read.privacy.paused);
        // And before anything can listen: private mode's other half is the
        // service's own refusal to open the microphone, and its settings say
        // whether a transcript is kept. Memory only; the hook is the start's.
        let dictation = crate::dictation::service::DictationService::new();
        dictation.set_settings(crate::privacy::dictation_settings(&read));
        dictation.set_paused(read.privacy.paused);
        let icons = Arc::new(crate::icons::Icons::new(Some(
            config.paths.data_dir().join("icons.json"),
        )));
        // What was said before Flashrail was last closed, so the list of past
        // conversations is not empty every morning. Nothing is opened.
        let chat = crate::ai::chat::Chat::new();
        chat.load(config.paths.data_dir());
        let ledger = crate::ai::ledger::Ledger::new();
        ledger.load(config.paths.data_dir());
        let keys = crate::ai::catalog::facts::Facts::new();
        keys.load(config.paths.data_dir());
        let memory = Arc::new(flashrail_index::engine::memory::MemoryState::new(
            #[cfg(windows)]
            flashrail_index::engine::memory::Rules::Windows,
            #[cfg(target_os = "macos")]
            flashrail_index::engine::memory::Rules::Darwin,
            #[cfg(not(any(windows, target_os = "macos")))]
            flashrail_index::engine::memory::Rules::Linux,
        ));
        let file_index = crate::file_index::FileIndex::new(
            config.paths.data_dir().to_path_buf(),
            Arc::clone(&memory),
            read.files.index,
        );
        let recent = crate::recent::Recent::new(
            config.paths.recent_dir(),
            read.screenshot.capture.keep_recent,
        );
        let threads = Threads::new()?;
        // Each table of reads of somebody's paths reads through the platform, so an entry point
        // that asks a table cannot read inline without going round it.
        let (folders, files, pictures) = (platform.clone(), platform.clone(), platform.clone());
        let extractor = icons.clone();
        let (thumbnails, thumbnailer) = (platform.clone(), icons.clone());
        let core = Core {
            paths: config.paths,
            bus: Bus::new(),
            shell,
            platform,
            folder_reads: crate::reads::Reads::new(threads.quitting(), move |folder: String| {
                folders.read_folder(&folder)
            }),
            file_reads: crate::reads::Reads::new(threads.quitting(), move |path: String| {
                files.look_into(&path)
            }),
            icon_reads: crate::reads::Reads::new(threads.quitting(), move |path: String| {
                pictures.extract_icon(&extractor, &path)
            }),
            thumbnail_reads: crate::reads::Reads::new(threads.quitting(), move |path: String| {
                thumbnails.extract_icon(&thumbnailer, &path)
            }),
            control_reads: crate::reads::Reads::jobs(threads.quitting()),
            open_tabs: crate::uia::OpenTabs::new(threads.quitting()),
            history_copies: crate::browsers::Copies::default(),
            threads,
            prefs,
            fresh_records: crate::state::Fresh::new(crate::windowing::FRESH_FOR),
            window_reader: crate::windowing::Reader::default(),
            fresh_volume: crate::state::Fresh::new(crate::app_volume::FRESH_FOR),
            fresh_media: crate::state::Fresh::new(crate::media::FRESH_FOR),
            media_widget: crate::media::Widget::default(),
            fresh_terminals: crate::state::Fresh::new(crate::terminals::FRESH_FOR),
            fresh_live: crate::state::Fresh::new(crate::system::FRESH_FOR),
            fresh_processes: crate::state::Fresh::new(crate::processes::FRESH_FOR),
            sums: crate::sums::Sums::default(),
            chat,
            ledger,
            catalogs: crate::ai::catalog::Catalogs::new(),
            keys,
            mcp_link: crate::ai::mcp::link::Link::new(),
            store: crate::store::StoreState::default(),
            notes: crate::notes::Notes::default(),
            previews: crate::previews::Previews::new(),
            emoji: crate::emoji::Emoji::default(),
            searching: crate::state::Searching::default(),
            fresh_traces: crate::state::Fresh::new(crate::files::RECENT_FRESH_FOR),
            fresh_drives: crate::state::Fresh::new(crate::files::RECENT_FRESH_FOR),
            fresh_zones: crate::state::Fresh::new(crate::zones::FRESH_FOR),
            fresh_fonts: crate::state::Fresh::new(crate::fonts::FRESH_FOR),
            forecast: crate::weather::Forecast::default(),
            extension_updates: crate::store::updates::ExtensionUpdates::default(),
            first_run,
            memory,
            file_index,
            approval: crate::ai::approval::Pending::new(),
            halt: crate::ai::approval::Halt::new(),
            activity: crate::activity::Activity::default(),
            registry: crate::state::RegistryState::new(),
            timings: crate::timing::Timings::new(),
            status: crate::status::Status::default(),
            grants,
            host,
            expander,
            hook_watch: crate::hooks::Watch::default(),
            system_settings: crate::session::Seen::default(),
            sapi: crate::tts::sapi::Sapi::default(),
            dictation,
            updates: crate::update::Updates::default(),
            whisper: crate::dictation::server::WhisperServer::with_keep_warm(
                read.dictation.keep_warm_seconds,
            ),
            engine_updates: crate::dictation::engine_update::EngineUpdates::default(),
            clipboard_history,
            icons,
            questions: crate::questions::Questions::default(),
            pickers: crate::pickers::Open::default(),
            displays: crate::displays::Displays::windows(),
            fresh_jumplists: crate::state::Fresh::new(crate::jumplists::FRESH_FOR),
            dismiss_on_blur,
            stay_open,
            launcher: crate::summon::Launcher::new(),
            placement,
            dictation_panel: crate::dictation::panel::PanelState::default(),
            privacy,
            frozen: crate::commands::system::Frozen::default(),
            choosing: crate::commands::system::Choosing::default(),
            marking: crate::commands::system::Marking::default(),
            editable_markup: crate::commands::system::EditableMarking::default(),
            video_annotating: crate::commands::system::VideoAnnotating::default(),
            capture_notices: crate::commands::system::CaptureNotices::default(),
            pending_hotkey_mode: std::sync::Mutex::new(None),
            pinning: crate::commands::system::Pinning::default(),
            recent,
            recording: crate::record::RecordingService::new(),
            local_model: crate::dictation::resident::Resident::with_keep_warm(
                read.dictation.keep_warm_seconds,
            ),
            model_installs: crate::dictation::assets::Installs::default(),
            actions: crate::actions::builtins(),
            hotkeys: crate::hotkey_host::Host::default(),
            running_scripts: crate::commands::scripts::Running::new(),
            startup: config.startup,
            resources: crate::resources::Registry::default(),
            rest: crate::resources::Rest::default(),
            installs: OnceLock::new(),
            workers: crate::workers::Workers::new(),
            capturing: crate::workers::CapturingFlag::new(),
            countdown: std::sync::Mutex::new(None),
            editor_open: crate::workers::CapturingFlag::new(),
            glyph_cache: std::sync::Mutex::new(crate::markup::text::GlyphCache::new()),
            atomic_files: crate::atomic_file::AtomicFiles::new(),
            remote_image_client: OnceLock::new(),
            remote_image_semaphore: tokio::sync::Semaphore::new(8),
            remote_image_decode_semaphore: tokio::sync::Semaphore::new(2),
            remote_image_cache: crate::commands::extensions::RemoteImageCache::new(),
            system_shortcut_facts: OnceLock::new(),
            started_with: std::sync::Mutex::new(Some(read)),
            session_job: OnceLock::new(),
            started: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            stopped: OnceLock::new(),
        };
        let core: &'static Core = Box::leak(Box::new(core));
        crate::resources::register_core(core);
        Ok(core)
    }

    /// Starts the background work. Runs once; a second call does nothing.
    ///
    /// Returns whether this call was the one that started it.
    ///
    /// Called on the presenter's UI thread once the launcher window exists.
    /// Runs every duty in [`crate::startup::DUTIES`], in order, the summon key
    /// first; each starts its work and returns, so nothing here waits on the
    /// disk.
    pub fn start(&'static self) -> bool {
        if self.stopping.load(Ordering::SeqCst) || self.started.swap(true, Ordering::SeqCst) {
            return false;
        }
        // A refusal on the UI thread describes the run it happened in; a start begins anew.
        crate::status::resolved(self, ON_UI_THREAD);
        crate::startup::run(self);
        crate::record::close::recover::run(self);
        crate::say!("the start duties ran");
        true
    }

    /// The preferences the start works from: as they are now, or as `build`
    /// read them when somebody holds the lock, so a busy lock never leaves a
    /// key unregistered for the run. The kept reading is let go either way.
    pub(crate) fn preferences_to_start_with(&self) -> crate::preferences::Preferences {
        let kept = self
            .started_with
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        match self.prefs.inner.try_lock() {
            Ok(now) => now.clone(),
            Err(_) => kept.unwrap_or_default(),
        }
    }

    /// Whether [`Core::start`] has run.
    pub fn started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    /// Stops everything, within [`SHUTDOWN_BOUND`]. Runs once; later calls get the same report.
    ///
    /// Called on the UI thread or a plain thread, never on a runtime worker
    /// (the runtime's own bounded stop cannot run inside the runtime) and
    /// never from a registered thread, which the stop would wait for.
    /// `stopping` is set before the stop begins, so a `start` racing it starts nothing.
    pub fn shutdown(&self) -> &StopReport {
        self.stopping.store(true, Ordering::SeqCst);
        self.halt.stop();
        self.approval.refuse_everything();
        self.recording.shutdown();
        self.stopped.get_or_init(|| {
            let deadline = Instant::now() + SHUTDOWN_BOUND;
            // Every question first: each asker hears Quit, and what each owes at a quit (a
            // display mode set back) runs on a thread of its own beside the threads' stop,
            // joined against the same deadline, so a slow one never holds the quit past it.
            // Abandonable: a display mode set back cannot be cancelled, so the quit waits for it
            // only within the bound, on a stop of its own that the threads' stop does not raise.
            let owed = self.questions.end_all();
            // Let a turn that was just stopped finish saving what arrived and publish `AiDone`
            // before the runtime cancels every task; bounded by the shutdown deadline.
            if self.chat.gate.try_lock().is_err() {
                let left = deadline.saturating_duration_since(Instant::now());
                let _ = self
                    .threads
                    .handle()
                    .block_on(async { tokio::time::timeout(left, self.chat.gate.lock()).await });
            }
            let never = crate::threads::Stop::default();
            let paying = (!owed.is_empty())
                .then(|| {
                    crate::threads::abandonable(&never, "flashrail-question-quit", move || {
                        for work in owed {
                            work();
                        }
                    })
                    .map_err(|why| {
                        crate::say!("what the questions owed at the quit could not run: {why}")
                    })
                    .ok()
                })
                .flatten();
            self.whisper.stop();
            self.local_model.unload();
            self.workers.close_all();
            let report = self.threads.stop_all(deadline);
            if let Some(paying) = paying {
                let left = deadline.saturating_duration_since(Instant::now());
                if paying.wait(&never, Some(left)).is_none() {
                    crate::say!("what a question owed at the quit had not finished by the shutdown's bound");
                }
            }
            if !report.not_stopped.is_empty() || report.workers_left > 0 {
                crate::say!(
                    "shutdown left {} thread(s) running ({}), {} of them writing, and {} runtime worker(s)",
                    report.not_stopped.len(),
                    report.not_stopped.join(", "),
                    report.writers_not_stopped.len(),
                    report.workers_left
                );
            }
            // The databases' files are let go last, once nothing that writes them runs, so the
            // data folder holds nothing open after a shutdown.
            if let Some(history) = &self.clipboard_history {
                history.close();
            }
            self.host.storage.close();
            report
        })
    }

    /// Whether [`Core::shutdown`] has begun.
    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Drives `work` on the core's runtime: the one way a presenter runs a brain future.
    ///
    /// The brain's async functions use the runtime's timers, its blocking
    /// pool and its process pipes, which exist only on its own threads, so
    /// one awaited on another executor panics or is refused there. The
    /// handle may be awaited on any executor. Its answer is `None` when the
    /// shutdown had begun before the work was reached, which then never runs.
    pub fn run<F>(&'static self, work: F) -> tokio::task::JoinHandle<Option<F::Output>>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.threads.handle().spawn(async move {
            if self.stopping() {
                return None;
            }
            Some(work.await)
        })
    }

    /// [`Core::run`], aborted if what it returns is dropped before it ends: for an ask whose
    /// asker may move on (a keystroke, a selection), so its wait, and a read still queued for
    /// it, go with it instead of waiting on for nobody.
    pub fn run_cancelling<F>(&'static self, work: F) -> Cancelling<Option<F::Output>>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        Cancelling(self.run(work))
    }

    /// Runs `work` on the core's runtime and waits for its answer on this thread.
    ///
    /// For code that is not async, on a thread that may wait (the blocking
    /// pool, a thread of the brain's own). Refused on the UI thread, whose
    /// own jobs the work may be waiting for: `None` and a log line, with
    /// nothing started. `None` too once the shutdown has begun.
    pub fn wait<F>(&'static self, work: F) -> Option<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if crate::main_thread::is_marked() {
            crate::say!("brain work was to be waited for on the UI thread, which it may need, so it did not run");
            return None;
        }
        let (send, answer) = std::sync::mpsc::channel();
        drop(self.run(async move {
            let _ = send.send(work.await);
        }));
        // On a worker of a multi-threaded runtime, the task just spawned sits
        // in this worker's own slot, which no other worker takes: the worker
        // hands its tasks on before it waits, or the wait never ends.
        let on_a_worker = tokio::runtime::Handle::try_current().is_ok_and(|runtime| {
            runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
                && tokio::task::try_id().is_some()
        });
        if on_a_worker {
            tokio::task::block_in_place(|| answer.recv().ok())
        } else {
            answer.recv().ok()
        }
    }

    /// Hands over the session job. Once; a second job is refused and handed back.
    pub fn set_session_job(&self, job: SessionJob) -> Result<(), SessionJob> {
        self.session_job.set(job)
    }

    pub fn session_job(&self) -> Option<&SessionJob> {
        self.session_job.get()
    }

    /// Starts a helper inside the session job and, when given, its own tree job.
    ///
    /// Refused once the shutdown has begun, so no helper starts after a quit
    /// and outlives it or holds up the wait for the job to empty.
    pub fn spawn_helper(
        &'static self,
        spec: &Spec,
        tree: Option<&Job>,
    ) -> Result<Helper, SpawnError> {
        self.refuse_when_stopping(spec)?;
        let spawned = crate::helper::spawn_helper(self.session_job(), tree, spec);
        self.helper_started(spec, spawned.as_ref().err());
        spawned
    }

    /// The same, for a helper whose pipes and exit are awaited on the runtime.
    pub fn spawn_helper_async(
        &'static self,
        spec: &Spec,
        tree: Option<&Job>,
    ) -> Result<AsyncHelper, SpawnError> {
        self.refuse_when_stopping(spec)?;
        let spawned = crate::helper::spawn_helper_async(self.session_job(), tree, spec);
        self.helper_started(spec, spawned.as_ref().err());
        spawned
    }

    /// Nothing is started once the shutdown has begun.
    fn refuse_when_stopping(&self, spec: &Spec) -> Result<(), SpawnError> {
        if !self.stopping() {
            return Ok(());
        }
        Err(SpawnError {
            jobs: false,
            error: std::io::Error::other(format!(
                "{} was not started: Flashrail is stopping",
                std::path::Path::new(spec.program()).display()
            )),
        })
    }

    /// Reports a helper its jobs refused, and withdraws the report once one starts.
    ///
    /// A refused job list means nothing ran, and every later helper will be
    /// refused the same way, so it is a trouble a person can read rather than
    /// a log line; any other failure is the program's own, and is the caller's
    /// to report.
    fn helper_started(&'static self, spec: &Spec, err: Option<&SpawnError>) {
        match err {
            None => crate::status::resolved(self, HELPER_JOB_TROUBLE),
            Some(err) if err.jobs => crate::status::report(
                self,
                HELPER_JOB_TROUBLE,
                format!(
                    "Flashrail could not start {} inside the job that ends it with Flashrail, so it \
                     did not run: {}",
                    std::path::Path::new(spec.program()).display(),
                    err.error
                ),
                None,
            ),
            Some(err) => crate::say!(
                "could not start {}: {err}",
                std::path::Path::new(spec.program()).display()
            ),
        }
    }
}

/// The trouble a refused job list raises.
const HELPER_JOB_TROUBLE: &str = "helper-job";
