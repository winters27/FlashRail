//! FlashRail's native file index service (card F1.6: "Into the core").
//!
//! Owns the lifecycle, mailboxes, and search bridge around `flashrail-index` (`Engine` +
//! `WinPlatform`), replacing both the legacy `CatalogState`/`CatalogWatcher`/`file-index.bin`
//! and the external Everything IPC integration (`PLAN.md` D308).
//!
//! Architecture (`F16-PLAN.md` Rev 3, Engineering Constitution):
//! - Zero singletons: owned explicitly by [`crate::core::Core`]. `FileIndex::new` starts zero
//!   threads, opens zero files, takes zero locks, and crawls nothing (`Core::build` purity).
//! - Two dedicated OS threads off Tokio workers:
//!   1. `flashrail-index` (`Writes::Yes`): owns `Engine` + `WinPlatform`, IOCP alertable wait
//!      (`port.wait(u32::MAX, 64, true)` driven solely by `WinClock` APC + IOCP packets -> 0
//!      wakes at rest), volume watcher, power notifications, and clean quit flush inside
//!      `SHUTDOWN_BOUND`.
//!   2. `flashrail-index-search` (`Writes::No`): runs queries off Tokio workers with zero
//!      blocking during crawls/rebuilds/journal drains, enforcing strict lock order
//!      `shared.read() -> map_reader.snapshot()` and cooperative cancellation via `stop()`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use arc_swap::ArcSwap;
use flashrail_index::engine::crawl::Filters;
use flashrail_index::engine::follow::{Engine, Inputs, Woke};
use flashrail_index::engine::index::{Bounds, Scope};
use flashrail_index::engine::memory::MemoryState;
use flashrail_index::engine::publish::{Candidate, Row, Search};
use flashrail_index::platform::windows::port::{CompletionPort, WaitResult};
use flashrail_index::platform::windows::runtime::{
    WinPlatform, WAKE_JOURNAL_BASE, WAKE_MAILBOX, WAKE_MEMORY_LOW, WAKE_POWER_CHANGED,
    WAKE_PROBE_DONE, WAKE_STOP, WAKE_VOLUME_EVENT, WAKE_WATCH_BASE,
};
use flashrail_index::platform::windows::spellings::{resolve_windows_scope, DEFAULTS_VERSION};
use flashrail_index::platform::windows::store::WinMapReader;
use flashrail_index::platform::{StoreError, UnitInfo};
use flashrail_match::filters::local_offset_secs;
use flashrail_match::matcher::MatchClass;
use flashrail_match::rules::Env;
use flashrail_match::scope::junk_names;

use crate::bus::Event;
use crate::catalog::MatchOptions;
use crate::core::Core;
use crate::files::FileHit;
use crate::preferences::FileSearch;
use crate::resources::Trim;

/// Published on `Core.bus` when `flashrail-index` advances to a new generation while the launcher
/// is shown (or finishes its initial settle), prompting the launcher to refresh shown file rows
/// and clear the "Reading your files" banner (F1.6 M2).
pub struct FileIndexChanged;

impl Event for FileIndexChanged {
    const NAME: &'static str = "flashrail://file-index-changed";
    type Payload = u64;
}

/// Noise list version handed to `flashrail-index` (C5b3 P19: starts at 1 for `junk_names()`).
pub const NOISE_VERSION: u32 = 1;

/// Status trouble id raised when another FlashRail instance holds the file index `LOCK`.
const FILE_INDEX_BUSY_TROUBLE: &str = "file-index-busy";
const FILE_INDEX_ERROR_TROUBLE: &str = "file-index-error";

enum Mail {
    Summon,
    Hide,
    ApplyScope,
    Trim(Trim),
    Stop,
}

enum SearchMail {
    Attach(Search, WinMapReader),
    Query(SearchReq),
    Stop,
}

struct SearchReq {
    query: String,
    only_in: Vec<String>,
    limit: usize,
    options: MatchOptions,
    dirs_only: bool,
    stop: Arc<dyn Fn() -> bool + Send + Sync>,
    reply: tokio::sync::oneshot::Sender<Vec<FileHit>>,
}

struct ControlHandle {
    tx: mpsc::Sender<Mail>,
    port: CompletionPort,
}

struct ScopeGate {
    applied_change: u64,
    settings: FileSearch,
}

/// Core-owned native file index service.
pub struct FileIndex {
    data_dir: PathBuf,
    legacy_dir: PathBuf,
    memory: Arc<MemoryState>,
    stop_flag: Arc<AtomicBool>,
    entries: AtomicU64,
    private_bytes: AtomicU64,
    mapped_bytes: AtomicU64,
    generation: AtomicU64,
    settled: AtomicBool,
    busy_locked: AtomicBool,
    started: AtomicBool,
    shown: AtomicBool,
    indexing_enabled: AtomicBool,
    gate: Mutex<ScopeGate>,
    scope_snapshot: ArcSwap<crate::catalog::Scope>,
    /// Optional in-memory rows for deterministic unit/integration tests that must never crawl
    /// the host machine (`test_cores_never_crawl_the_machine`).
    test_rows: ArcSwap<Option<Arc<Vec<FileHit>>>>,
    control: Mutex<Option<ControlHandle>>,
    searcher: Mutex<Option<mpsc::Sender<SearchMail>>>,
    /// Optional test hook: pauses the thread applying a scope before updating `gate` so
    /// monotonic `change: u64` ordering tests can prove an older slow save never overwrites
    /// a newer save (F1.6 M4).
    hold_hook: Mutex<Option<Arc<dyn Fn(&crate::catalog::Scope) + Send + Sync>>>,
}

impl FileIndex {
    /// Creates pure state for `Core::build`. Starts zero threads, opens zero files, takes zero
    /// locks, and crawls nothing.
    pub fn new(legacy_dir: PathBuf, memory: Arc<MemoryState>, indexing_enabled: bool) -> Self {
        let data_dir = legacy_dir.join("file-index");
        Self {
            data_dir,
            legacy_dir,
            memory,
            stop_flag: Arc::new(AtomicBool::new(false)),
            entries: AtomicU64::new(0),
            private_bytes: AtomicU64::new(0),
            mapped_bytes: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            settled: AtomicBool::new(false),
            busy_locked: AtomicBool::new(false),
            started: AtomicBool::new(false),
            shown: AtomicBool::new(false),
            indexing_enabled: AtomicBool::new(indexing_enabled),
            gate: Mutex::new(ScopeGate {
                applied_change: 0,
                settings: FileSearch::default(),
            }),
            scope_snapshot: ArcSwap::from_pointee(crate::catalog::Scope::default()),
            test_rows: ArcSwap::from_pointee(None),
            control: Mutex::new(None),
            searcher: Mutex::new(None),
            hold_hook: Mutex::new(None),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn entry_count(&self) -> u64 {
        if let Some(rows) = self.test_rows.load().as_ref() {
            return rows.len() as u64;
        }
        self.entries.load(Ordering::Acquire)
    }

    pub fn private_bytes(&self) -> usize {
        usize::try_from(self.private_bytes.load(Ordering::Acquire)).unwrap_or(usize::MAX)
    }

    pub fn mapped_bytes(&self) -> usize {
        usize::try_from(self.mapped_bytes.load(Ordering::Acquire)).unwrap_or(usize::MAX)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn is_settled(&self) -> bool {
        self.settled.load(Ordering::Acquire)
    }

    /// True while the native index has been started with indexing enabled and has not yet
    /// settled its initial crawl/publish (or is actively building with 0 entries).
    pub fn is_building(&self) -> bool {
        self.started.load(Ordering::Acquire)
            && self.indexing_enabled.load(Ordering::Acquire)
            && !self.busy_locked.load(Ordering::Acquire)
            && !self.settled.load(Ordering::Acquire)
    }

    pub fn is_busy_locked(&self) -> bool {
        self.busy_locked.load(Ordering::Acquire)
    }

    pub fn is_started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    pub fn is_indexing_enabled(&self) -> bool {
        self.indexing_enabled.load(Ordering::Acquire)
    }

    /// The current user scope snapshot (for filtering `Recent` and reporting Settings state).
    pub fn wanted_scope(&self) -> Arc<crate::catalog::Scope> {
        self.scope_snapshot.load_full()
    }

    /// Seeds deterministic in-memory rows for tests without starting background threads.
    #[doc(hidden)]
    pub fn set_test_rows(&self, rows: Vec<FileHit>) {
        let len = rows.len() as u64;
        self.test_rows.store(Arc::new(Some(Arc::new(rows))));
        self.entries.store(len, Ordering::Release);
        self.settled.store(true, Ordering::Release);
    }

    /// Marks the index busy-locked in unit tests (without holding an OS lock).
    #[doc(hidden)]
    pub fn set_test_busy_locked(&self, busy: bool) {
        self.busy_locked.store(busy, Ordering::Release);
    }

    /// Sets the `scope_snapshot` directly in tests (mirrors legacy `CatalogState::want`).
    #[doc(hidden)]
    pub fn set_wanted_scope(&self, scope: crate::catalog::Scope) {
        self.scope_snapshot.store(Arc::new(scope));
    }

    /// Installs a test hook run during `apply_scope` after resolving the scope and before
    /// committing `gate.applied_change`, used by monotonic ordering tests (F1.6 M4).
    #[doc(hidden)]
    pub fn hold_resolved(&self, hook: Option<Arc<dyn Fn(&crate::catalog::Scope) + Send + Sync>>) {
        *self.hold_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    /// Spawns the real `flashrail-index-search` OS thread and attaches a caller-owned
    /// `(Search, WinMapReader)` without starting a whole-machine crawl, so integration tests can
    /// prove queries genuinely execute off Tokio workers against a real pinned NTFS store (F1.6 M9).
    #[doc(hidden)]
    pub fn attach_searcher_for_test(
        &'static self,
        core: &'static Core,
        search: Search,
        reader: WinMapReader,
    ) {
        let (search_tx, search_rx) = mpsc::channel::<SearchMail>();
        *self.searcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(search_tx.clone());
        let search_stop_tx = search_tx.clone();
        core.threads
            .spawn(
                "flashrail-index-search",
                crate::threads::Writes::No,
                move |stop| {
                    stop.on_raise(move || {
                        let _ = search_stop_tx.send(SearchMail::Stop);
                    });
                    search_thread_loop(search_rx, || stop.requested());
                },
            )
            .expect("spawn flashrail-index-search for test");
        let _ = search_tx.send(SearchMail::Attach(search, reader));
        self.settled.store(true, Ordering::Release);
    }

    /// Removes legacy `file-index.bin` and `file-index.writing` before the first native open
    /// (`migration_deletes_both_old_files`).
    pub fn remove_legacy_files(legacy_dir: &Path) {
        for name in ["file-index.bin", "file-index.writing"] {
            let path = legacy_dir.join(name);
            let _ = std::fs::remove_file(path);
        }
    }

    /// Starts the dedicated `flashrail-index` and `flashrail-index-search` OS threads.
    /// Called from [`crate::startup::RealStartup::index_files`] (never from `Core::build` or
    /// `FakeStartup`, preserving `test_cores_never_crawl_the_machine`).
    pub fn start(&'static self, core: &'static Core, change: u64, settings: FileSearch) {
        let resolved = settings.indexed_scope();
        {
            let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            if change < gate.applied_change {
                return;
            }
            gate.applied_change = change;
            gate.settings = settings.clone();
            self.indexing_enabled
                .store(settings.index, Ordering::Release);
            self.scope_snapshot.store(Arc::new(resolved));
        }
        if self.started.swap(true, Ordering::AcqRel) {
            self.send_mail(Mail::ApplyScope);
            return;
        }

        Self::remove_legacy_files(&self.legacy_dir);

        let (search_tx, search_rx) = mpsc::channel::<SearchMail>();
        *self.searcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(search_tx.clone());

        // Spawn `flashrail-index-search` first so queries arriving during startup answer cleanly
        // (returning `[]` until `Attach` arrives, F1.6 m2) and never block Tokio workers.
        let search_stop_tx = search_tx.clone();
        if let Err(err) = core.threads.spawn(
            "flashrail-index-search",
            crate::threads::Writes::No,
            move |stop| {
                stop.on_raise(move || {
                    let _ = search_stop_tx.send(SearchMail::Stop);
                });
                search_thread_loop(search_rx, || stop.requested());
            },
        ) {
            crate::say!("file index: could not start search thread: {err}");
        }

        let initial_settings = settings;
        let attach_tx = search_tx;
        if let Err(err) = core.threads.spawn(
            "flashrail-index",
            crate::threads::Writes::Yes,
            move |stop| {
                self.index_thread_main(core, initial_settings, attach_tx, stop);
            },
        ) {
            crate::say!("file index: could not start index thread: {err}");
        }
    }

    /// Applies updated file-search settings with monotonic `change: u64` ordering (F1.6 M4).
    /// If the index has not been started yet and `settings.index` is true, routes startup through
    /// `core.startup.index_files` so test cores with `FakeStartup` never crawl the machine
    /// (Round 2 M3).
    pub fn apply_scope(&'static self, core: &'static Core, change: u64, settings: FileSearch) {
        let resolved = settings.indexed_scope();
        let hook = self
            .hold_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(&resolved);
        }
        let should_apply = {
            let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            if change < gate.applied_change {
                false
            } else {
                gate.applied_change = change;
                gate.settings = settings.clone();
                self.indexing_enabled
                    .store(settings.index, Ordering::Release);
                self.scope_snapshot.store(Arc::new(resolved));
                true
            }
        };
        if !should_apply {
            return;
        }
        if self.started.load(Ordering::Acquire) {
            self.send_mail(Mail::ApplyScope);
        } else if settings.index {
            core.startup.index_files(core, change, settings);
        }
    }

    /// The launcher is up with the keyboard: changes are read as they come. Told once a showing,
    /// however often it is said.
    pub fn summon(&self) {
        if !self.shown.swap(true, Ordering::AcqRel) {
            self.send_mail(Mail::Summon);
        }
    }

    /// The launcher is hidden, or up without the keyboard: changes are read in batches.
    pub fn hide(&self) {
        if self.shown.swap(false, Ordering::AcqRel) {
            self.send_mail(Mail::Hide);
        }
    }

    /// Whether the index reads changes as they come, for a launcher up with the keyboard.
    pub fn is_shown(&self) -> bool {
        self.shown.load(Ordering::Acquire)
    }

    pub fn trim(&self, level: Trim) {
        if matches!(level, Trim::Critical) {
            self.send_wake(WAKE_MEMORY_LOW);
        }
        self.send_mail(Mail::Trim(level));
    }

    /// Queries the native file index off Tokio workers (`flashrail-index-search`), honoring
    /// `only_in`, `options` (`match_path`, `match_case`, `regex`), and cooperative `stop()`.
    pub async fn search(
        &self,
        query: String,
        only_in: Vec<String>,
        limit: usize,
        options: MatchOptions,
        stop: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Vec<FileHit> {
        self.query_inner(query, only_in, limit, options, false, stop)
            .await
    }

    /// Queries indexed folders only (used by move-destination search).
    pub async fn search_dirs(
        &self,
        query: String,
        only_in: Vec<String>,
        limit: usize,
    ) -> Vec<FileHit> {
        self.query_inner(
            query,
            only_in,
            limit,
            MatchOptions::default(),
            true,
            Arc::new(|| false),
        )
        .await
    }

    async fn query_inner(
        &self,
        query: String,
        only_in: Vec<String>,
        limit: usize,
        options: MatchOptions,
        dirs_only: bool,
        stop: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Vec<FileHit> {
        if limit == 0 || !self.indexing_enabled.load(Ordering::Acquire) {
            return Vec::new();
        }
        if let Some(rows) = self.test_rows.load().as_ref() {
            return query_test_rows(rows, &query, &only_in, limit, options, dirs_only);
        }
        let tx = self
            .searcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(tx) = tx else {
            return Vec::new();
        };
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if tx
            .send(SearchMail::Query(SearchReq {
                query,
                only_in,
                limit,
                options,
                dirs_only,
                stop,
                reply: reply_tx,
            }))
            .is_err()
        {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    fn send_mail(&self, mail: Mail) {
        let guard = self.control.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref ctrl) = *guard {
            let _ = ctrl.tx.send(mail);
            let _ = ctrl.port.post(WAKE_MAILBOX, 0, 0);
        }
    }

    fn send_wake(&self, key: usize) {
        let guard = self.control.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref ctrl) = *guard {
            let _ = ctrl.port.post(key, 0, 0);
        }
    }

    fn index_thread_main(
        &'static self,
        core: &'static Core,
        initial_settings: FileSearch,
        search_tx: mpsc::Sender<SearchMail>,
        stop: crate::threads::Stop,
    ) {
        let mut platform = match WinPlatform::open(&self.data_dir) {
            Ok(p) => p,
            Err(err) => {
                crate::say!("file index: could not open storage: {err:?}");
                self.settled.store(true, Ordering::Release);
                crate::status::report(
                    core,
                    FILE_INDEX_ERROR_TROUBLE,
                    "FlashRail could not open its file index folder.",
                    Some("files"),
                );
                core.bus.publish::<FileIndexChanged>(0);
                return;
            }
        };
        platform.set_stop_flag(Arc::clone(&self.stop_flag));
        platform.start_volume_watcher();

        let (mail_tx, mail_rx) = mpsc::channel::<Mail>();
        let wake_port = platform.port.clone();
        *self.control.lock().unwrap_or_else(|e| e.into_inner()) = Some(ControlHandle {
            tx: mail_tx.clone(),
            port: wake_port.clone(),
        });
        struct ControlGuard<'a>(&'a Mutex<Option<ControlHandle>>);
        impl Drop for ControlGuard<'_> {
            fn drop(&mut self) {
                *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        let _control_guard = ControlGuard(&self.control);

        let stop_flag = Arc::clone(&self.stop_flag);
        let stop_tx = mail_tx;
        let stop_port = wake_port;
        stop.on_raise(move || {
            stop_flag.store(true, Ordering::Release);
            let _ = stop_tx.send(Mail::Stop);
            let _ = stop_port.post(WAKE_STOP, 0, 0);
        });

        if stop.requested() {
            return;
        }

        // Re-read the desired settings strictly after installing `self.control` so any
        // `apply_scope` arriving between `self.started = true` and here is never lost (F1.6 M2).
        let _ = initial_settings;
        let mut active_settings = self
            .gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
            .clone();
        apply_scope_hints(&mut platform, &active_settings);
        platform.set_memory_state(Arc::clone(&self.memory));
        let initial_units = platform.sync_derived_units();
        let mut last_fixed = fixed_roots_of(&initial_units);
        let (scope, filters) = build_engine_scope(&active_settings, &last_fixed);
        let inputs = Inputs {
            filters,
            env: current_env(),
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(r"C:\")),
        };

        let mut engine = match Engine::open_with_memory(
            &mut platform,
            std::process::id(),
            scope,
            inputs,
            Bounds::FULL,
            Arc::clone(&self.memory),
        ) {
            Ok(e) => {
                crate::status::resolved(core, FILE_INDEX_BUSY_TROUBLE);
                crate::status::resolved(core, FILE_INDEX_ERROR_TROUBLE);
                e
            }
            Err(StoreError::Locked) => {
                self.busy_locked.store(true, Ordering::Release);
                crate::status::report(
                    core,
                    FILE_INDEX_BUSY_TROUBLE,
                    "The file index is busy in another FlashRail window.",
                    Some("files"),
                );
                // Notify an already-open launcher so its gap row flips from Indexing to Busy.
                core.bus.publish::<FileIndexChanged>(0);
                return;
            }
            Err(StoreError::Stopped) => return,
            Err(err) => {
                crate::say!("file index: open failed: {err:?}");
                self.settled.store(true, Ordering::Release);
                crate::status::report(
                    core,
                    FILE_INDEX_ERROR_TROUBLE,
                    "FlashRail could not open its file index.",
                    Some("files"),
                );
                core.bus.publish::<FileIndexChanged>(0);
                return;
            }
        };

        let _ = search_tx.send(SearchMail::Attach(
            engine.search(),
            platform.storage.map_reader(),
        ));

        if self.shown.load(Ordering::Acquire) {
            let _ = engine.summon(&mut platform);
        }

        // Seed diff state from externally visible pre-open defaults (`0`, `false`) so opening a
        // warm/settled store emits `FileIndexChanged` immediately and clears any "Reading your
        // files" banner on an already-open launcher (F1.6 M1).
        let mut prev_gen = 0u64;
        let mut prev_settled = false;
        self.publish_stats(core, &engine, &platform, &mut prev_gen, &mut prev_settled);

        let mut quit = false;
        while !quit && !stop.requested() {
            // Interleave mailbox checks with multi-chunk `engine.wake` steps (F1.6 C1).
            loop {
                if drain_mail(
                    &mail_rx,
                    &self.gate,
                    &mut engine,
                    &mut platform,
                    &mut active_settings,
                    &mut last_fixed,
                ) {
                    quit = true;
                    break;
                }
                if stop.requested() {
                    quit = true;
                    break;
                }
                let woke = engine.wake(&mut platform);
                self.publish_stats(core, &engine, &platform, &mut prev_gen, &mut prev_settled);
                if woke == Woke::Died {
                    quit = true;
                    break;
                }
                if woke != Woke::Worked && !engine.index.wants_a_step() {
                    break;
                }
            }
            if quit || stop.requested() {
                break;
            }

            // Sleep indefinitely in alertable IOCP wait: `WinClock`'s single coalesced APC timer
            // and IOCP packets are the only wake sources (0 timer wakes at rest, F1.6 C1).
            match platform.port.wait(u32::MAX, 64, true) {
                WaitResult::Packets(packets) => {
                    let mut saw_volume = false;
                    let mut saw_device_event = false;
                    let mut saw_power = false;
                    let mut saw_mem_low = false;
                    for pkt in packets {
                        if pkt.key == WAKE_STOP {
                            quit = true;
                        } else if pkt.key == WAKE_MAILBOX {
                            // Drained at top of loop.
                        } else if pkt.key == WAKE_POWER_CHANGED {
                            saw_power = true;
                        } else if pkt.key == WAKE_VOLUME_EVENT {
                            saw_device_event = true;
                            saw_volume = true;
                        } else if pkt.key == WAKE_PROBE_DONE {
                            saw_volume = true;
                        } else if pkt.key == WAKE_MEMORY_LOW {
                            saw_mem_low = true;
                        } else if (pkt.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                            let unit = (pkt.key & 0xFFFF) as u32;
                            platform.on_journal_completion(unit, pkt.overlapped);
                        } else if (pkt.key & !0xFFFF) == WAKE_WATCH_BASE {
                            // `WinRootWatch` already queued the change batch; `engine.wake` steps it.
                        }
                    }
                    if quit || stop.requested() {
                        break;
                    }
                    if saw_mem_low {
                        let _ = engine.abandon(&mut platform);
                    }
                    if saw_power {
                        let _ = engine.power_changed(&mut platform);
                    }
                    if saw_volume {
                        if saw_device_event {
                            platform.volumes.mark_network_reprobe();
                        }
                        let _ = engine.volumes_changed(&mut platform);
                        let next_fixed = fixed_roots_of(platform.current_units());
                        if next_fixed != last_fixed {
                            last_fixed = next_fixed;
                            if active_settings.index {
                                let (scope, filters) =
                                    build_engine_scope(&active_settings, &last_fixed);
                                let _ = engine.apply_scope(&mut platform, scope, filters);
                            }
                        }
                    }
                }
                WaitResult::Apc | WaitResult::Timeout => {}
                WaitResult::Error(_) => {
                    if stop.requested() {
                        break;
                    }
                }
            }
        }

        // Clean shutdown flush inside `SHUTDOWN_BOUND` (F1.6 M6): allow one final COMMIT+flush
        // for units with no owed/unfinished crawl work, then abandon any in-flight Rebuild/Rewrite.
        platform.storage.set_stop_bypass(true);
        engine.flush_for_quit(&mut platform);
    }

    fn publish_stats(
        &self,
        core: &'static Core,
        engine: &Engine,
        platform: &WinPlatform,
        prev_gen: &mut u64,
        prev_settled: &mut bool,
    ) {
        let tally = engine.index.tally();
        self.entries.store(tally.entries, Ordering::Release);
        self.private_bytes.store(tally.private, Ordering::Release);
        self.mapped_bytes
            .store(platform.storage.mapped_bytes(), Ordering::Release);
        let gen = engine.index.published_generation();
        let settled = engine.settled();
        self.generation.store(gen, Ordering::Release);
        self.settled.store(settled, Ordering::Release);

        let gen_moved = gen != *prev_gen;
        let newly_settled = settled && !*prev_settled;
        *prev_gen = gen;
        *prev_settled = settled;

        if (gen_moved && self.shown.load(Ordering::Acquire)) || newly_settled {
            core.bus.publish::<FileIndexChanged>(gen);
        }
    }
}

fn drain_mail(
    rx: &mpsc::Receiver<Mail>,
    gate: &Mutex<ScopeGate>,
    engine: &mut Engine,
    platform: &mut WinPlatform,
    active_settings: &mut FileSearch,
    last_fixed: &mut Vec<String>,
) -> bool {
    let mut scope_dirty = false;
    while let Ok(mail) = rx.try_recv() {
        match mail {
            Mail::Summon => {
                let _ = engine.summon(platform);
            }
            Mail::Hide => {
                engine.hide(platform);
            }
            Mail::ApplyScope => {
                scope_dirty = true;
            }
            Mail::Trim(level) => match level {
                Trim::Pressure => {
                    engine.index.clear_search_cache();
                    let _ = engine.index.shrink_scan(platform);
                }
                Trim::Critical => {
                    engine.index.clear_search_cache();
                    let _ = engine.abandon(platform);
                    let _ = engine.index.shrink_scan(platform);
                }
                Trim::Hidden | Trim::Background => {
                    engine.index.clear_search_cache();
                }
            },
            Mail::Stop => return true,
        }
    }
    // Read the monotonically latest desired settings from `gate` once after draining the batch so
    // concurrent `apply_scope` callers can never invert channel order (F1.6 Round 2 M2).
    if scope_dirty {
        *active_settings = gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
            .clone();
        apply_scope_hints(platform, active_settings);
        let _ = engine.volumes_changed(platform);
        *last_fixed = fixed_roots_of(platform.current_units());
        let (scope, filters) = build_engine_scope(active_settings, last_fixed);
        let _ = engine.apply_scope(platform, scope, filters);
    }
    false
}

fn apply_scope_hints(platform: &mut WinPlatform, settings: &FileSearch) {
    if settings.index {
        platform.set_scope_hints(&settings.roots, &settings.excluded_folders);
    } else {
        platform.set_scope_hints(&[], &[]);
    }
}

fn fixed_roots_of(units: &[UnitInfo]) -> Vec<String> {
    let mut fixed: Vec<String> = units
        .iter()
        .filter(|u| u.present && u.fixed)
        .map(|u| {
            if u.display.len() == 2 && u.display.ends_with(':') {
                format!(r"{}\", u.display)
            } else {
                u.display.clone()
            }
        })
        .collect();
    fixed.sort_by_key(|s| s.to_lowercase());
    fixed.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    fixed
}

/// Resolves `FileSearch` into `flashrail-index`'s `(Scope, Filters)` (F1.6 C4 + Round 2 M1).
/// - When `!settings.index`, produces an empty `Scope` so nothing crawls.
/// - When `settings.index`, uses `resolve_windows_scope` with `drop_system = false` (D313:
///   system folders indexed and demoted, never dropped) and `fixed_roots` as `implicit`.
pub fn build_engine_scope(settings: &FileSearch, fixed_roots: &[String]) -> (Scope, Filters) {
    let filters = Filters {
        noise: junk_names(),
        skips: settings.skips(),
    };
    if !settings.index {
        return (
            Scope {
                roots: Vec::new(),
                implicit: Vec::new(),
                excluded: Vec::new(),
                drop_system: false,
                noise_version: NOISE_VERSION,
                defaults_version: DEFAULTS_VERSION,
            },
            filters,
        );
    }
    let home = std::env::var("USERPROFILE").ok();
    let resolved = resolve_windows_scope(
        &settings.roots,
        home.as_deref(),
        fixed_roots,
        &settings.excluded_folders,
        false,
        NOISE_VERSION,
        DEFAULTS_VERSION,
    );
    (resolved.scope, filters)
}

fn current_env() -> Env {
    Env::of_process()
}

fn search_thread_loop(rx: mpsc::Receiver<SearchMail>, stopped: impl Fn() -> bool) {
    let mut attached: Option<(Search, WinMapReader)> = None;
    while !stopped() {
        let Ok(mail) = rx.recv() else {
            break;
        };
        match mail {
            SearchMail::Stop => break,
            SearchMail::Attach(search, reader) => {
                attached = Some((search, reader));
            }
            SearchMail::Query(req) => {
                if (req.stop)() || stopped() {
                    let _ = req.reply.send(Vec::new());
                    continue;
                }
                let Some((ref search, ref reader)) = attached else {
                    // Before the writer hands over `(Search, WinMapReader)`, answer empty
                    // immediately rather than blocking the first keystroke (F1.6 m2).
                    let _ = req.reply.send(Vec::new());
                    continue;
                };
                let hits = execute_search(search, reader, &req, &stopped);
                let _ = req.reply.send(hits);
            }
        }
    }
}

fn execute_search(
    search: &Search,
    reader: &WinMapReader,
    req: &SearchReq,
    stopped: &impl Fn() -> bool,
) -> Vec<FileHit> {
    let now = flashrail_match::filters::now();
    let offset = local_offset_secs();
    let mut should_stop = || (req.stop)() || stopped();

    let rows = if !req.dirs_only && req.options == MatchOptions::default() {
        search
            .query_with_snapshot(
                || reader.snapshot(),
                req.query.trim(),
                &req.only_in,
                req.limit,
                now,
                offset,
                false,
                &mut should_stop,
            )
            .unwrap_or_default()
    } else {
        let (asked_pre, _) =
            flashrail_match::filters::operators_zoned(req.query.trim(), now, offset);
        let asked_trimmed = asked_pre.trim();
        let compiled_regex = if req.options.regex {
            if asked_trimmed.is_empty() {
                None
            } else {
                match crate::catalog::SimpleRegex::compile(asked_trimmed, req.options.match_case) {
                    Some(re) => Some(re),
                    None => return Vec::new(),
                }
            }
        } else {
            None
        };
        let needle_low = asked_trimmed.to_lowercase();
        let needle_chars: Vec<char> = needle_low.chars().collect();
        let mut path_buf = String::new();
        let mut hay_low_buf = String::new();
        search
            .query_filtered_with_snapshot(
                || reader.snapshot(),
                req.query.trim(),
                &req.only_in,
                req.limit,
                now,
                offset,
                req.dirs_only,
                req.options.match_path,
                &mut should_stop,
                |asked, cand| {
                    match_filtered_candidate(
                        asked,
                        &needle_low,
                        &needle_chars,
                        cand,
                        req.options,
                        compiled_regex.as_ref(),
                        &mut path_buf,
                        &mut hay_low_buf,
                    )
                },
            )
            .unwrap_or_default()
    };

    rows.into_iter().map(row_to_hit).collect()
}

#[allow(clippy::too_many_arguments)]
fn match_filtered_candidate(
    asked: &str,
    needle_low: &str,
    needle_chars: &[char],
    cand: &Candidate<'_>,
    options: MatchOptions,
    compiled_regex: Option<&crate::catalog::SimpleRegex>,
    path_buf: &mut String,
    hay_low_buf: &mut String,
) -> Option<(MatchClass, usize)> {
    let name = cand.name;
    let name_len = name.chars().count();
    if asked.is_empty() {
        return Some((MatchClass::ExactTitle, name_len));
    }
    let haystack: &str = if options.match_path {
        path_buf.clear();
        if !cand.folder.is_empty() {
            path_buf.push_str(cand.folder);
            path_buf.push('\\');
        }
        path_buf.push_str(name);
        path_buf.as_str()
    } else {
        name
    };
    if let Some(re) = compiled_regex {
        return re
            .is_match(haystack)
            .then_some((MatchClass::TitleSubstring, name_len));
    }
    if options.match_case {
        if haystack == asked {
            return Some((MatchClass::ExactTitle, name_len));
        }
        if haystack.starts_with(asked) {
            return Some((MatchClass::TitleWord, name_len));
        }
        if haystack.contains(asked) {
            return Some((MatchClass::TitleSubstring, name_len));
        }
        return None;
    }
    if options.match_path {
        hay_low_buf.clear();
        for ch in haystack.chars() {
            for lc in ch.to_lowercase() {
                hay_low_buf.push(lc);
            }
        }
        if hay_low_buf.as_str() == needle_low {
            return Some((MatchClass::ExactTitle, name_len));
        }
        if hay_low_buf.starts_with(needle_low) {
            return Some((MatchClass::TitleWord, name_len));
        }
        if hay_low_buf.contains(needle_low) {
            return Some((MatchClass::TitleSubstring, name_len));
        }
        return None;
    }
    crate::registry::match_name(needle_chars, name).map(|(class, _)| (class, name_len))
}

fn row_to_hit(row: Row) -> FileHit {
    let name = row.name().to_string();
    FileHit {
        name,
        path: row.path,
        is_dir: row.is_dir,
        snippet: None,
        demoted: row.demoted,
    }
}

fn query_test_rows(
    rows: &[FileHit],
    query: &str,
    only_in: &[String],
    limit: usize,
    options: MatchOptions,
    dirs_only: bool,
) -> Vec<FileHit> {
    let now = flashrail_match::filters::now();
    let (asked_cow, filters) = flashrail_match::filters::operators_at(query.trim(), now);
    let asked = asked_cow.trim();
    let filtering = !filters.asked_for_nothing();
    if asked.is_empty() && !filtering && !dirs_only {
        return Vec::new();
    }
    let compiled_regex = if options.regex && !asked.is_empty() {
        match crate::catalog::SimpleRegex::compile(asked, options.match_case) {
            Some(re) => Some(re),
            None => return Vec::new(),
        }
    } else {
        None
    };
    let needle_low = asked.to_lowercase();
    let needle_chars: Vec<char> = needle_low.chars().collect();
    let mut path_buf = String::new();
    let mut hay_low_buf = String::new();
    let mut scored: Vec<(MatchClass, bool, usize, FileHit)> = Vec::new();
    for hit in rows {
        if dirs_only && !hit.is_dir {
            continue;
        }
        if !only_in.is_empty() && !crate::catalog::inside_any(&hit.path, only_in) {
            continue;
        }
        let settled_path = hit.path.replace('/', "\\").to_lowercase();
        if filtering && !filters.allows_file(hit.is_dir, 0, 0, &hit.name, &settled_path) {
            continue;
        }
        let (folder, name) = match hit.path.rsplit_once(['\\', '/']) {
            Some((f, n)) => (f, n),
            None => ("", hit.path.as_str()),
        };
        let cand = Candidate {
            unit: 0,
            folder,
            name,
            is_dir: hit.is_dir,
            kib: 0,
            time: 0,
            demoted: hit.demoted,
        };
        if let Some((class, len)) = match_filtered_candidate(
            asked,
            &needle_low,
            &needle_chars,
            &cand,
            options,
            compiled_regex.as_ref(),
            &mut path_buf,
            &mut hay_low_buf,
        ) {
            scored.push((class, hit.demoted, len, hit.clone()));
        }
    }
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.path.cmp(&b.3.path))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, hit)| hit)
        .collect()
}
