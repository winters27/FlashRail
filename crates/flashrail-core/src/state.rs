//! What the application holds while it runs.
//!
//! Gathered here rather than left at the top of `lib.rs` because every command
//! module needs them, and a state type defined next to the code that starts
//! the app reads as if only that code owns it.

use std::path::PathBuf;
use std::sync::Arc;

use crate::core::Core;
use crate::exthost::ExtHost;
use crate::preferences;
use crate::registry::{CommandRecord, Frecency};
use crate::threads::{Stop, Threads, Writes};

/// Holds the extension host, if one is running.
///
/// It is a Node process, and starting it with the app cost 38 MB of resident
/// memory on every machine, including the overwhelming majority of sessions
/// where no extension is ever opened. So it starts on the first extension
/// launch and shuts itself down again once nothing has used it, which is the
/// same lifecycle `dictation::server` gives the whisper process.
///
/// Built by `Core::build`, which opens `LocalStorage` and finds the host
/// bundle; nothing is started until an extension is.
pub struct HostState {
    pub(crate) inner: Arc<tokio::sync::Mutex<Option<Arc<ExtHost>>>>,
    /// `LocalStorage`, a file in the data folder, open for as long as Flashrail runs.
    ///
    /// It outlives every host process, so an extension that saved a token
    /// before an idle shutdown still has it afterwards. Each host's API layer
    /// is handed this one.
    pub(crate) storage: Arc<crate::exthost::Storage>,
    /// Where each host's API layer sends what an extension asks the window to show.
    pub(crate) events: tokio::sync::mpsc::UnboundedSender<crate::exthost::UiEvent>,
    /// The other end, until `Core::start` hands it to the forwarder.
    pub(crate) unforwarded:
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<crate::exthost::UiEvent>>>,
    pub(crate) host_js: Arc<PathBuf>,
    /// When the host was last asked for, which is what the watchdog measures.
    pub(crate) last_used: Arc<std::sync::Mutex<std::time::Instant>>,
    /// Where Node was found, once it has been.
    ///
    /// Looking costs a process, because `which` runs `node --version` and
    /// waits: about forty milliseconds, and it was paid on every cold
    /// activation *under the lock above*. Held here rather than in a `static`,
    /// which is what rule 2 refuses, and this is the state that already owns
    /// everything about running extensions.
    ///
    /// Only a positive answer is kept. Somebody can install Node while Flashrail is
    /// open and the store is where they would try again.
    pub(crate) node: Arc<std::sync::Mutex<Option<PathBuf>>>,
}

impl HostState {
    /// Opens `LocalStorage` in the data folder and finds the host bundle. Starts nothing.
    pub fn new(paths: &crate::paths::Paths) -> HostState {
        let storage =
            match crate::exthost::Storage::open(&crate::exthost::storage::path(paths.data_dir())) {
                Ok(storage) => storage,
                Err(err) => {
                    // Not fatal. An extension that cannot save is worse than one
                    // that can, and far better than a launcher that refuses to
                    // start because of it.
                    crate::say!("extension storage unavailable, falling back to memory: {err}");
                    crate::exthost::Storage::memory().expect("an in-memory store always opens")
                }
            };
        let (events, unforwarded) = tokio::sync::mpsc::unbounded_channel();

        HostState {
            inner: Arc::new(tokio::sync::Mutex::new(None)),
            storage: Arc::new(storage),
            events,
            unforwarded: std::sync::Mutex::new(Some(unforwarded)),
            host_js: Arc::new(crate::host::host_js(paths)),
            last_used: Arc::new(std::sync::Mutex::new(std::time::Instant::now())),
            node: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Takes the running host out of its slot, so dropping it ends the process.
    pub async fn take_running(&self) -> Option<Arc<ExtHost>> {
        self.inner.lock().await.take()
    }
}

/// A reading of the machine, reused for a moment.
///
/// ## Why this exists
///
/// Three things Flashrail asks Windows about are expensive enough to matter on a
/// keystroke and stable enough that asking again immediately is waste: the
/// state of the switches (a WinRT call per radio), the programs currently
/// playing sound, and the open windows. Typing "bluetooth" is eight
/// keystrokes and was eight enumerations.
///
/// Each had its own `static Mutex<Option<(Instant, T)>>` with its own copy of
/// the same six lines. Rule 2 refuses the statics, and three copies of one
/// idea is its own reason: the staleness rule is now in one place with tests,
/// and each reading is a managed service that a test can hand a fresh one of.
///
/// ## Why the reading is taken under the lock
///
/// Two callers arriving together would otherwise both find nothing and both
/// enumerate. Holding it means the second waits for the first and then reads
/// what it produced, which is the answer it wanted anyway.
pub struct Fresh<T> {
    held: std::sync::Mutex<Option<(std::time::Instant, T)>>,
    good_for: std::time::Duration,
    /// Whether a reading is already being taken somewhere off this thread.
    taking: Arc<std::sync::atomic::AtomicBool>,
}

impl<T: Clone> Fresh<T> {
    pub fn new(good_for: std::time::Duration) -> Self {
        Self {
            held: std::sync::Mutex::new(None),
            good_for,
            taking: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// The last reading if it is recent enough, or a new one.
    ///
    /// Poisoning is recovered from rather than propagated: the lock is held
    /// across whatever `take` does, which is COM and registry calls, and a
    /// poisoned cache must not panic every later search. The worst a recovered
    /// lock holds is a stale reading, which the next call past the window
    /// replaces.
    pub fn get(&self, take: impl FnOnce() -> T) -> T {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());

        if let Some((taken, reading)) = held.as_ref() {
            if taken.elapsed() < self.good_for {
                return reading.clone();
            }
        }

        let reading = take();
        *held = Some((std::time::Instant::now(), reading.clone()));
        reading
    }

    /**
    What is held, without ever taking a reading, and whether it has aged out.

    [`get`](Self::get) is for a caller that can afford to wait for the answer
    it asked for. This is for one that cannot: the search path runs on every
    keystroke and must never do this work itself. See
    `windowing::recent_records`, where waiting for one of these was measured at
    400 ms a keystroke.

    `None` only before the first reading of the run. After that the last one is
    kept whatever its age, because a caller that cannot wait is drawing
    something, and a list a moment out of date beats an empty one.
    */
    pub fn held(&self) -> (Option<T>, bool) {
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());

        match held.as_ref() {
            Some((taken, reading)) => (Some(reading.clone()), taken.elapsed() >= self.good_for),
            None => (None, true),
        }
    }

    /// Keeps a reading taken somewhere else.
    ///
    /// The other half of [`held`](Self::held): whoever took the slow path off
    /// the hot thread puts the answer here for the next reader.
    pub fn renew(&self, reading: T) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        *held = Some((std::time::Instant::now(), reading));
    }

    /**
    Claims the right to take a reading, if nobody else holds it.

    A compare-exchange rather than a store, for the reason
    [`take_repeat`](crate::state::take_repeat) uses one: **every keystroke
    asks**. Two threads enumerating the desktop at once is the cost this type
    exists to avoid, paid twice and on two cores.

    The guard owns a handle on the flag rather than borrowing the cache, so it
    can be carried onto the thread doing the work and still lower the flag if
    that thread panics.
    */
    pub fn claim(&self) -> Option<Taking> {
        use std::sync::atomic::Ordering;

        self.taking
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Taking(self.taking.clone()))
    }

    /// Throws the last reading away.
    ///
    /// For the moment something is known to have changed: pressing a switch
    /// changes what the switches say, and waiting out the window would show
    /// the old answer on the row that was just pressed.
    pub fn forget(&self) {
        if let Ok(mut held) = self.held.lock() {
            *held = None;
        }
    }
}

/// The right to take one reading, held for as long as the taking lasts.
///
/// A guard rather than a pair of calls, for the reason [`FirstScan`] is one:
/// the work happens on another thread and can end by panicking, and a flag
/// left raised by that would mean no reading is ever taken again for the life
/// of the run. There is no way to forget to lower it.
pub struct Taking(Arc<std::sync::atomic::AtomicBool>);

impl Drop for Taking {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// The user's own preferences.
#[derive(Clone)]
pub struct PrefsState {
    pub inner: Arc<tokio::sync::Mutex<preferences::Preferences>>,
    /// The file, written only by [`PrefsState::save`].
    path: Arc<PathBuf>,
    /// How far the file is migrated, which every save writes.
    migrated: u32,
    /// Why nothing is saved this session, when the file is from a Flashrail this one cannot
    /// read. It was left where it is, and the session runs on the defaults.
    refused: Option<Arc<str>>,
    /// The number of the last change made under `inner`'s lock ([`PrefsState::stamp`]).
    changes: Arc<std::sync::atomic::AtomicU64>,
    /// The number of the change the file holds. Held across each write, so the file always
    /// ends at the latest change written, whatever order the writers reach it in.
    written: Arc<std::sync::Mutex<u64>>,
}

/// The number of the preferences a core was built with, before any change: below every
/// change's, so what the start writes or applies never lands over a change made since.
pub(crate) const AS_BUILT: u64 = 0;

impl PrefsState {
    /// The preferences in a data folder, or the defaults where there are none.
    ///
    /// A file that cannot be read is put aside and the defaults used, as
    /// [`preferences::Preferences::load`] says. A file from a newer Flashrail is left where it
    /// is, the defaults used, and every save refused ([`PrefsState::refused`]).
    pub(crate) fn read(data_dir: &std::path::Path) -> Self {
        let path = preferences::path(data_dir);
        let read = preferences::Preferences::read(&path);
        let refused = read.refused.map(|why| {
            Arc::from(format!(
                "Your settings file is from a newer Flashrail than this one ({why}), so it was \
                 left as it is and nothing changed in settings is saved until that Flashrail \
                 runs again."
            ))
        });
        Self {
            inner: Arc::new(tokio::sync::Mutex::new(read.value)),
            path: Arc::new(path),
            migrated: read.migrated,
            refused,
            changes: Arc::default(),
            written: Arc::default(),
        }
    }

    /// Numbers a change about to be made to `held`, the preferences under this state's lock,
    /// or refuses it when nothing may be saved this session.
    ///
    /// Taken under the lock, so the numbers run in the order the changes are made: the file
    /// is written by them ([`PrefsState::save`]) and the file index's scope applied by them
    /// ([`CatalogState::settle`]).
    pub(crate) fn stamp(
        &self,
        _held: &tokio::sync::MutexGuard<'_, preferences::Preferences>,
    ) -> Result<u64, String> {
        if let Some(why) = &self.refused {
            return Err(why.to_string());
        }
        Ok(self
            .changes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1)
    }

    /// Writes `prefs`, the preferences as change `change` ([`PrefsState::stamp`], or
    /// [`AS_BUILT`]) left them, unless a later change is already written: that one is then what
    /// the file must hold, and this write is skipped.
    ///
    /// Refused when the file is from a newer Flashrail.
    pub(crate) fn save(&self, prefs: &preferences::Preferences, change: u64) -> Result<(), String> {
        if let Some(why) = &self.refused {
            return Err(why.to_string());
        }
        let mut written = self.written.lock().unwrap_or_else(|p| p.into_inner());
        if change < *written {
            crate::detail!(
                "preferences: change {change} was not written, change {} already is",
                *written
            );
            return Ok(());
        }
        prefs
            .save_migrated(&self.path, self.migrated)
            .map_err(|err| err.to_string())?;
        *written = change;
        Ok(())
    }

    /// Why nothing in settings is saved this session, in words for the person: the file is
    /// from a newer Flashrail. `None` almost always.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }
}

/// Flashrail's own index of the files under the folders it was told to watch.
///
/// An `ArcSwap` rather than a lock because the two things done to it are very
/// different: searching happens while somebody is typing and must never wait,
/// and rebuilding happens on a background thread and takes over a second. A
/// rebuild produces a whole new catalog and swaps it in, so a search either
/// sees the old one or the new one and never blocks on either.
#[derive(Clone, Default)]
pub struct CatalogState {
    pub(crate) inner: Arc<arc_swap::ArcSwap<crate::catalog::Catalog>>,
    /// How long the last walk took, which is what paces the next one.
    ///
    /// Milliseconds, because an atomic is what a watcher thread can read
    /// without waiting on whatever the rebuild thread is doing.
    pub(crate) cost: Arc<std::sync::atomic::AtomicU64>,
    /// Set while a rebuild is running, so two do not overlap.
    ///
    /// A walk is over a second of work and megabytes of allocation. Two at
    /// once would cost twice that to produce the same answer.
    pub(crate) building: Arc<std::sync::atomic::AtomicBool>,
    /// Set when something changed while a rebuild was running.
    ///
    /// The walk may already have gone past whatever changed, so the index it
    /// produces cannot be trusted to hold it. Remembered rather than acted on
    /// at once, because two walks at the same time cost twice as much to
    /// produce one answer.
    pub(crate) again: Arc<std::sync::atomic::AtomicBool>,
    /// Where the index is kept between runs.
    pub(crate) cache: Arc<Option<PathBuf>>,
    /// The roots and excluded folders the index is wanted for now, stored by whoever changes
    /// them before anything is walked or watched: every walk, the one a change during a walk
    /// asks for included, and every patch read it, so none uses a request's old copy.
    pub(crate) wanted: Arc<arc_swap::ArcSwap<crate::catalog::Scope>>,
    /// The number of the preferences change whose scope was applied last
    /// ([`CatalogState::settle`]), held across each apply.
    pub(crate) settled: Arc<std::sync::Mutex<u64>>,
    /// What runs between a scope being resolved off the preferences' lock and being settled:
    /// nothing, except in a case that holds one resolution while a later one overtakes it.
    pub(crate) held_resolved: Arc<std::sync::Mutex<Option<ScopeHold>>>,
    /// What a case runs between a patch reading the index and storing the patched one.
    #[cfg(test)]
    pub(crate) between_load_and_store: Arc<std::sync::Mutex<Option<Box<dyn Fn() + Send>>>>,
    /// How many walks were started, for a case that says a change costs none.
    #[cfg(test)]
    pub(crate) walks: Arc<std::sync::atomic::AtomicUsize>,
    /// Every path a patch was handed, for a case that says a change asks for none.
    #[cfg(test)]
    pub(crate) patched: Arc<std::sync::Mutex<Vec<PathBuf>>>,
}

/// A case's hold on a resolved scope ([`CatalogState::hold_resolved`]).
type ScopeHold = Arc<dyn Fn(&crate::catalog::Scope) + Send + Sync>;

impl CatalogState {
    /// Records the roots and excluded folders the index is wanted for from now on.
    pub(crate) fn want(&self, scope: crate::catalog::Scope) {
        self.wanted.store(Arc::new(scope));
    }

    /// The roots and excluded folders the index is wanted for now, for a case that says which
    /// settings change's folders it stayed on.
    #[doc(hidden)]
    pub fn wanted(&self) -> crate::catalog::Scope {
        (*self.wanted.load_full()).clone()
    }

    /// Runs `hold` with every scope resolved off the preferences' lock, before it is settled:
    /// a case's seam for holding one resolution while a later change overtakes it.
    #[doc(hidden)]
    pub fn hold_resolved(&self, hold: impl Fn(&crate::catalog::Scope) + Send + Sync + 'static) {
        *self.held_resolved.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(hold));
    }

    /// Applies `scope`, resolved off the preferences' lock for change `change`
    /// ([`PrefsState::stamp`], or [`AS_BUILT`]), through `apply`, unless a later change's scope
    /// was applied already: that one is what the index must stay on, and this one is dropped.
    /// Answers whether it was applied.
    ///
    /// Resolving a scope asks the disk (a root on a disk that has spun down takes seconds), so
    /// an older change's resolution can finish after a newer one's. Held across the apply, so
    /// nothing lands between a newer change's check and its walk. Called on the blocking pool:
    /// the start's apply reads last run's index inside it.
    pub(crate) fn settle(
        &self,
        change: u64,
        scope: &crate::catalog::Scope,
        apply: impl FnOnce(),
    ) -> bool {
        let hold = self
            .held_resolved
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(hold) = hold {
            hold(scope);
        }
        let mut settled = self.settled.lock().unwrap_or_else(|p| p.into_inner());
        if change < *settled {
            crate::say!(
                "file index: the folders resolved for settings change {change} were dropped; \
                 change {} is applied",
                *settled
            );
            return false;
        }
        *settled = change;
        apply();
        true
    }

    /// [`CatalogState::settle`] for a settings change: the watcher moves to `scope` and then
    /// the walk, which is the order a drive switch and a typed root both want.
    pub(crate) fn re_scope(
        &self,
        threads: &'static Threads,
        watching: &Watching,
        change: u64,
        scope: crate::catalog::Scope,
    ) -> bool {
        self.settle(change, &scope, || {
            // The watcher first and then the walk. Moving the watcher matters as much as the
            // rebuild: left where it was it would go on waking the index for a folder nobody
            // asked about, and say nothing about the folder somebody just named.
            watching.re_root(threads, self.clone(), scope.clone());
            self.rebuild(threads, scope.clone());
        })
    }

    /// Applies a set of changed paths without walking anything, judged by the scope wanted now
    /// (a watcher's batch can arrive after the list it was started with changed).
    ///
    /// The watcher says what changed but not reliably whether each path was
    /// created or removed: a rename arrives as one kind on one filesystem and
    /// another elsewhere, and `Any` means the platform would not say. So each
    /// path is asked of the disk instead. It is one `exists` per changed path,
    /// against a walk of the whole root.
    ///
    /// Falls back to a walk of what is wanted when the catalog says a patch is not the right
    /// answer, which is when enough of it is dead to be worth reclaiming or an arrived folder
    /// is too big; never stores a scope of its own (the wanted one may have changed since it
    /// was read).
    ///
    /// **A patch and a walk never overwrite each other.** While a walk runs, a patch only asks
    /// it to go again (the repeat reads the disk, the change included); otherwise the patched
    /// index is swapped in only if the index it was made from is still the one held. When it is
    /// not, a walk running then is asked to go again, and with none running the patch is made
    /// once more on the index stored ([`CatalogState::patch_once`]); a walk is asked for only
    /// when that one is overtaken too. A quit raised during an arrived folder's walk (`stop`)
    /// patches nothing.
    pub(crate) fn patch(&self, threads: &'static Threads, changed: Vec<PathBuf>, stop: &Stop) {
        use std::sync::atomic::Ordering;
        #[cfg(test)]
        self.patched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extend(changed.iter().cloned());

        let scope = (*self.wanted.load_full()).clone();
        let mut added = Vec::new();
        let mut removed = Vec::new();
        // Set when something gone was reported by an 8.3 alias: the long name the index holds it
        // by cannot be asked any more, so only a walk can tell what went.
        let mut alias_gone = false;

        for path in changed {
            // Spelled as the walk spells it before anything judges it: a watch may report a part
            // by its 8.3 alias, and the walk and the index hold long names.
            let path = match crate::catalog::as_walked(path, &scope.roots) {
                crate::catalog::Reported::Path(path) => path,
                crate::catalog::Reported::GoneAlias => {
                    alias_gone = true;
                    continue;
                }
            };
            match path.try_exists() {
                Ok(true) => {
                    // Checked per path rather than per event. An event can name
                    // one path the index wants and one it does not, and the second
                    // has no business being indexed because the first arrived
                    // beside it.
                    if crate::catalog::worth_indexing_in(&path, &scope) {
                        added.push(path);
                    }
                }
                // Not filtered: something the index should not have held is
                // not in it, so removing it is a no-op, and a path that is
                // gone cannot be asked whether it was a directory.
                Ok(false) => removed.push(path),
                // The disk would not say (a share blinking, an access rule changed): what the
                // index holds for it stays, with whatever is under it.
                Err(err) => crate::say!(
                    "file index: cannot tell whether {} is there ({err}); left as it was",
                    path.display()
                ),
            }
        }

        if alias_gone {
            if !stop.requested() {
                crate::say!("file index: a short name was reported gone; walking again");
                self.walk(threads);
            }
            return;
        }

        if self.building.load(Ordering::Acquire) {
            if !added.is_empty() || !removed.is_empty() {
                self.again.store(true, Ordering::Release);
            }
            return;
        }

        // Twice at most: an index stored while the first patch was made is patched in turn.
        for attempt in 0..2 {
            if self.patch_once(threads, &added, &removed, &scope, stop, attempt == 0) {
                return;
            }
        }
        crate::say!("file index: it changed while each patch was made; walking again");
        self.walk(threads);
    }

    /// One patch of the index held now; answers whether it is done, and no when another index
    /// was stored while it was made. Then, when a walk is running, it only asks that walk to
    /// go again; otherwise the patch is made again on the index stored (`patch` does), since a
    /// patch of the paths is right whatever stored it: a walk that began after the change
    /// already holds what it adds and lacks what it removes, and an index read from the last
    /// run is brought up to date.
    ///
    /// Only while the folders wanted are still `scope`, the ones the batch was judged by. Once
    /// they are not, the index held may have been walked with the new ones (a folder excluded
    /// meanwhile), so it walks what is wanted now instead, which holds the batch's changes too.
    fn patch_once(
        &self,
        threads: &'static Threads,
        added: &[PathBuf],
        removed: &[PathBuf],
        scope: &crate::catalog::Scope,
        stop: &Stop,
        first: bool,
    ) -> bool {
        use std::sync::atomic::Ordering;

        let holding = self.inner.load_full();
        #[cfg(test)]
        if first {
            if let Some(seam) = self
                .between_load_and_store
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
            {
                seam();
            }
        }
        #[cfg(not(test))]
        let _ = first;

        // After `holding` is loaded: a walk that stores an index after this point began after
        // its folders were wanted, so either this sees them or the swap below fails and the next
        // attempt does.
        if *self.wanted.load_full() != *scope {
            if !stop.requested() {
                crate::say!("file index: the folders changed while a patch was made; walking again");
                self.walk(threads);
            }
            return true;
        }

        match holding.apply_within(added, removed, scope, stop) {
            Some(patched) => {
                let saved = Arc::new(patched);
                let before = self.inner.compare_and_swap(&holding, Arc::clone(&saved));
                if !Arc::ptr_eq(&before, &holding) {
                    if self.building.load(Ordering::Acquire) {
                        crate::say!(
                            "file index: a walk stored its index while a patch was made; it goes again"
                        );
                        self.again.store(true, Ordering::Release);
                        return true;
                    }
                    return false;
                }
                crate::say!(
                    "file index: {} added, {} gone, {} entries",
                    added.len(),
                    removed.len(),
                    saved.len()
                );

                // Written out so the next start reads the patched index rather
                // than one that predates the change. This is also where the
                // dead slots are dropped, since saving compacts.
                if let Some(path) = self.cache.as_ref() {
                    if let Err(err) = saved.save(path) {
                        crate::say!("file index: cannot save: {err}");
                    }
                }
            }
            None => {
                // Either nothing to do, or the index has enough dead slots
                // that a walk should reclaim them, or the quit is up.
                if (!added.is_empty() || !removed.is_empty()) && !stop.requested() {
                    self.walk(threads);
                }
            }
        }
        true
    }

    /// Rebuilds in the background, unless a rebuild is already running.
    ///
    /// Returns immediately. Nothing waits for the index: file search answers
    /// from whatever is currently swapped in, which on a first run is empty
    /// and a second later is not.
    ///
    /// A request that arrives while one is running is **remembered rather than
    /// dropped**. It used to return here and the change went with it: a file
    /// created while the walk was in progress, in a directory the walk had
    /// already passed, was missing from the index that walk produced and
    /// nothing would ask again until something else changed. Twenty seconds
    /// of a rebuild is a long window to be invisible in on a machine where a
    /// build is writing files.
    ///
    /// `scope` becomes the wanted one, and every pass of the walk, a repeat included, walks
    /// whatever is wanted when it begins.
    pub(crate) fn rebuild(&self, threads: &'static Threads, scope: crate::catalog::Scope) {
        self.want(scope);
        self.walk(threads);
    }

    /// [`CatalogState::rebuild`] of whatever is wanted now, storing no scope: what a patch's
    /// fallback and a lost watch ask for, since the copy they read may be older than the one
    /// stored since.
    pub(crate) fn walk(&self, threads: &'static Threads) {
        use std::sync::atomic::Ordering;

        if self
            .building
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            // Something changed during a walk. The walk in progress may have
            // already gone past it, so the answer it produces is not to be
            // trusted, and the thread below will go round again.
            self.again.store(true, Ordering::Release);
            return;
        }
        #[cfg(test)]
        self.walks.fetch_add(1, Ordering::AcqRel);

        let inner = self.inner.clone();
        let building = self.building.clone();
        let again = self.again.clone();
        let cache = self.cache.clone();
        let cost = self.cost.clone();
        let wanted = self.wanted.clone();

        let started = threads.spawn("flashrail-file-index", Writes::Yes, move |stop| loop {
            let started = std::time::Instant::now();
            let scope = wanted.load_full();
            let catalog = crate::catalog::Catalog::build_within(&scope, &stop);
            // A walk a quit cut short is not the index: nothing is swapped in
            // or saved, and the next start walks again from what it reads.
            if stop.requested() {
                building.store(false, Ordering::Release);
                crate::say!("file index: the walk stopped for the quit, so nothing was saved");
                return;
            }
            cost.store(started.elapsed().as_millis() as u64, Ordering::Release);

            crate::say!(
                "file index: {} entries in {} ms",
                catalog.len(),
                started.elapsed().as_millis()
            );

            // Saved after it is swapped in, not before. Searching gets the new
            // index a moment sooner, and writing a file is not something to
            // make anybody wait behind.
            let saved = Arc::new(catalog);
            inner.store(saved.clone());
            building.store(false, Ordering::Release);

            if let Some(path) = cache.as_ref() {
                if let Err(err) = saved.save(path) {
                    crate::say!("file index: could not save: {err}");
                }
            }

            // A quit is not a reason to walk again: what changed is read at
            // the next start, from the disk.
            if stop.requested() || !take_repeat(&again, &building) {
                return;
            }

            crate::say!("file index: something changed while walking, going again");
        });

        if let Err(err) = started {
            self.building.store(false, Ordering::Release);
            crate::say!("file index: not rebuilt: {err}");
        }
    }
}

/// Whether the thread that just finished a walk should do another.
///
/// Its own function because it is three atomics in an order that has to be
/// right, and because the interleavings can be written down as a test rather
/// than reasoned about in a comment.
///
/// Two things have to be true: something asked while the walk was running, and
/// nobody else has since claimed the right to walk. The second is what stops
/// two threads walking at once when a request arrives in the moment between
/// the flag being cleared and this being asked, and it is why the claim is a
/// compare-exchange rather than a store.
pub(crate) fn take_repeat(
    again: &std::sync::atomic::AtomicBool,
    building: &std::sync::atomic::AtomicBool,
) -> bool {
    use std::sync::atomic::Ordering;

    if !again.swap(false, Ordering::AcqRel) {
        return false;
    }

    building
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

impl CatalogState {
    /// How many entries the index holds now.
    pub fn indexed(&self) -> usize {
        self.inner.load().len()
    }

    /// Reads last run's index, so searching works before the walk finishes.
    ///
    /// Walking a whole drive takes nine seconds and a home folder over one.
    /// Nobody should wait either of those out to search for a file they know
    /// is there, and it was there last time too.
    ///
    /// The index is used exactly as saved and then replaced by a fresh walk a
    /// second or so later. In between it is as right as it was when the
    /// application last closed, which is a far better answer than nothing.
    pub(crate) fn warm(&self, roots: &[PathBuf]) {
        let Some(path) = self.cache.as_ref() else {
            return;
        };

        let started = std::time::Instant::now();

        if let Some(catalog) = crate::catalog::Catalog::load(path, roots) {
            crate::say!(
                "file index: {} entries read from last run in {} ms",
                catalog.len(),
                started.elapsed().as_millis()
            );
            self.inner.store(Arc::new(catalog));
        }
    }
}

/// Notices files appearing and disappearing, and rebuilds when they do.
///
/// **Coalesced hard, on purpose.** Saving a file in an editor produces several
/// events, a `git checkout` produces thousands, and a rebuild is over a second
/// of work. So changes are collected and one rebuild runs after things have
/// been quiet for a while, rather than one rebuild per event.
///
/// The quiet period is deliberately long. A file that appeared four seconds
/// ago and cannot be found yet is a much smaller problem than a launcher that
/// walks a home folder every time a build writes to disk, which is exactly the
/// kind of idle cost rule 23 exists to prevent.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(4);

/// The share of the machine a rebuild may take, over the long run.
///
/// The wait between two rebuilds is the last one's wall-clock cost multiplied
/// by this, so a walk that takes a second earns a twenty second wait and one
/// that takes six earns two minutes. It self-tunes: a small folder and a whole
/// drive both settle at the same share without a number to guess per machine.
///
/// **The machine, not one core.** The walk is parallel, so a rebuild taking
/// 1.3 seconds of wall time on six threads spends up to 7.8 seconds of
/// processor time, and pacing on the wall clock accounts for the first number
/// rather than the second. Measured on a sixteen core machine with a home
/// folder indexed and files changing: **3.4 seconds of processor over thirty,
/// about a tenth of one core**, against the twentieth an earlier version of
/// this comment claimed.
///
/// It is left as it is deliberately. Charging the full processor cost would
/// mean two and a half minutes before a new file could be found, and the real
/// answer is not a longer wait but a smaller unit of work: patching the index
/// for the file that changed instead of walking everything again. That is
/// worth doing and is not done yet.
const ONE_IN: u32 = 20;

/// The least time between two rebuilds, whatever the arithmetic says.
///
/// Stops a very fast walk from rebuilding on every keystroke of somebody's
/// editor, and covers the first rebuild, which has no previous cost to go on.
const FLOOR: std::time::Duration = std::time::Duration::from_secs(20);

/// How long to leave the index alone after a rebuild that took this long.
///
/// Pure arithmetic, so it can be checked without waiting for any of it.
pub fn quiet_after(build: std::time::Duration) -> std::time::Duration {
    (build * ONE_IN).max(FLOOR)
}

/// Watches the indexed folders and keeps the index roughly current.
///
/// Held so the watcher lives as long as the app does. Dropping it stops the
/// watching, which is what should happen when the folders change: the old
/// watcher goes and a new one takes its place.
/// The watcher, which there may not be one of yet.
///
/// ## Why it is a container rather than the watcher itself
///
/// Tauri's managed state is set once and handed out by type, so a watcher
/// managed directly could never be replaced. That had two consequences. A
/// machine that started with no indexed folders never got a watcher at all,
/// because the call was inside an `if roots.is_empty()`, so adding a first
/// folder in Settings indexed it once and then never noticed it again. And
/// changing the folders re-walked the index but left the watcher watching the
/// old ones.
///
/// This is managed unconditionally, before any window exists, and filled and
/// refilled as the folders change.
#[derive(Default)]
pub struct Watching {
    // Nothing reads this; holding the watcher is what keeps it running, and
    // dropping it is what stops it.
    held: std::sync::Mutex<Option<CatalogWatcher>>,
}

impl Watching {
    /// Whether a watcher is held, for a case that says a change left the index watched.
    #[doc(hidden)]
    pub fn watches(&self) -> bool {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Watches these folders instead of whatever it was watching.
    ///
    /// The old watcher is dropped before the new one starts, so the two never
    /// both report the same change.
    pub(crate) fn re_root(
        &self,
        threads: &'static Threads,
        state: CatalogState,
        scope: crate::catalog::Scope,
    ) {
        // Recovered rather than propagated: a poisoned lock here would mean
        // never watching anything again for the life of the process, and the
        // worst it can hold is a watcher that is about to be replaced.
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());

        // Dropped first, and explicitly, because the next line may take a
        // moment and two watchers on overlapping folders would each report
        // every change.
        *held = None;

        if scope.roots.is_empty() {
            crate::say!("file index: nothing to watch");
            return;
        }

        *held = CatalogWatcher::start(threads, state, scope);
    }
}

pub(crate) struct CatalogWatcher {
    // Behind a mutex because Tauri's managed state is shared across threads
    // and a watcher is only `Send`. Nothing ever locks it: the field exists to
    // keep the watcher alive, and dropping it is what stops the watching.
    _watcher: Arc<std::sync::Mutex<Box<dyn notify::Watcher + Send>>>,
    /// The sender a stop wakes the watching thread through.
    wake: Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<Vec<PathBuf>>>>>,
}

impl CatalogWatcher {
    /// Starts watching, and rebuilds after things settle.
    ///
    /// Failing to watch is not fatal and is not worth stopping over. The index
    /// is still built once at startup and can still be rebuilt by hand; all
    /// that is lost is noticing changes on its own.
    pub(crate) fn start(
        threads: &'static Threads,
        state: CatalogState,
        scope: crate::catalog::Scope,
    ) -> Option<Self> {
        Self::start_holding(threads, state, scope, || {})
    }

    /// [`CatalogWatcher::start`], with `hold` called before each event the watch reports is
    /// read: a case holds the first to make the watch's buffer overflow behind it.
    pub(crate) fn start_holding(
        threads: &'static Threads,
        state: CatalogState,
        scope: crate::catalog::Scope,
        hold: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        // What the patches judge by: the scope wanted now, not this watcher's copy.
        state.want(scope.clone());
        if scope.roots.is_empty() {
            return None;
        }

        // Cloned for the callback, which outlives this function.
        let watched = scope.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let cost = state.cost.clone();

        // The stop's way in. An empty change list wakes the thread, which then
        // finds its stop raised; the slot is emptied when the watcher goes, so
        // this sender never keeps the channel open past it.
        let wake = Arc::new(std::sync::Mutex::new(Some(tx.clone())));
        let waker = wake.clone();
        // Set when the watch lost changes (a directory's buffer overflowed in a burst): the
        // batch it ends walks what is wanted again instead of patching what was reported.
        let lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let losing = lost.clone();

        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                hold();
                let Ok(event) = event else { return };

                if event.need_rescan() {
                    // The rescan names the watch that lost changes, which is a root (the only
                    // watches there are): what it lost may be anything the walk meets.
                    losing.store(true, std::sync::atomic::Ordering::Release);
                    let _ = tx.send(event.paths);
                    return;
                }

                // Saving a file cannot change a list of file names, and saving
                // files is most of what a watcher ever reports.
                if !crate::catalog::changes_the_index(&event.kind) {
                    return;
                }

                // Each root is watched whole, so most of what arrives here is from folders the
                // index deliberately skips, judged by the path alone. Left unfiltered this
                // rebuilt eight times in seven minutes on an idle machine, because `AppData`
                // never stops changing.
                if !event
                    .paths
                    .iter()
                    .any(|path| crate::catalog::worth_watching_in(path, &watched))
                {
                    return;
                }

                // The paths travel with the message now. Sending only "something
                // happened" is what forced a walk to find out what: the walk was
                // the only thing that knew.
                let _ = tx.send(event.paths);
            })
            .ok()?;

        // Each root whole, and nothing below it: a watch inside a root would keep the root
        // from being renamed ([`crate::catalog::RootWatches`]).
        let cannot = |path: &std::path::Path, err: &notify::Error| {
            crate::say!("file index: cannot watch {}: {err}", path.display())
        };
        let (mut folders, _) =
            crate::catalog::RootWatches::start(&mut watcher, &scope.roots, cannot);
        let watcher: Arc<std::sync::Mutex<Box<dyn notify::Watcher + Send>>> =
            Arc::new(std::sync::Mutex::new(Box::new(watcher)));
        // The thread watches the roots again once the watch lost changes; it holds the
        // watcher weakly, so the watcher (and its sender) still go with this value.
        let adding = Arc::downgrade(&watcher);

        let started = threads.spawn("flashrail-file-watch", Writes::Yes, move |stop| {
            use std::sync::atomic::Ordering;

            stop.on_raise(move || {
                if let Some(tx) = waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(Vec::new());
                }
            });

            // Starts as if a rebuild just happened, because one did: the
            // caller walks once at startup. Starting the wait in the past
            // meant the first event to arrive rebuilt immediately, so an
            // ordinary launch walked the whole drive twice, seven seconds
            // apart.
            let mut last = std::time::Instant::now();

            while let Ok(first) = rx.recv() {
                if stop.requested() {
                    return;
                }

                // Drain whatever else arrived while things settle. Checking
                // out a branch writes a thousand files and should cost one
                // patch, not a thousand.
                //
                // Collected rather than counted: a set, because a file written
                // and then written again is one change, and the same path
                // arriving twice would otherwise be looked at twice.
                let mut changed: std::collections::HashSet<PathBuf> = first.into_iter().collect();

                while let Ok(more) = rx.recv_timeout(SETTLE) {
                    if stop.requested() {
                        return;
                    }
                    changed.extend(more);
                }

                // Waited out rather than dropped. Skipping the rebuild while
                // inside the quiet period threw the change away with it, so a
                // file created in the first two minutes after a launch stayed
                // unfindable until something else happened to change.
                let quiet = quiet_after(std::time::Duration::from_millis(
                    cost.load(Ordering::Acquire),
                ));

                if let Some(wait) = quiet.checked_sub(last.elapsed()) {
                    if stop.wait_until(std::time::Instant::now() + wait) {
                        return;
                    }

                    // Taken rather than dropped. These used to be thrown away
                    // because the rebuild about to happen would have seen them
                    // anyway; a patch only knows what it is handed.
                    while let Ok(more) = rx.try_recv() {
                        changed.extend(more);
                    }
                }

                // Lost changes: each root is watched again (one removed and made again lost its
                // watch), and everything wanted is walked, since a patch knows only what was
                // reported.
                if lost.swap(false, Ordering::AcqRel) {
                    crate::say!("file index: the watch lost changes; walking again");
                    if let Some(watcher) = adding.upgrade() {
                        let mut watcher = watcher.lock().unwrap_or_else(|e| e.into_inner());
                        folders.rescan(&mut **watcher, cannot);
                    }
                    last = std::time::Instant::now();
                    state.walk(threads);
                    continue;
                }

                last = std::time::Instant::now();
                state.patch(threads, changed.into_iter().collect(), &stop);
            }
        });

        if let Err(err) = started {
            crate::say!("file index: not watching: {err}");
            return None;
        }

        Some(Self {
            _watcher: watcher,
            wake,
        })
    }
}

impl Drop for CatalogWatcher {
    /// Gives up the stop's sender before the watcher's own goes with the
    /// field, so the channel closes and the thread ends with the watcher.
    fn drop(&mut self) {
        self.wake.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/**
The installed command registry and its ranking state.

## Why nothing here is a lock

Both halves are read on **every keystroke** and written rarely, which is the
shape `arc_swap` exists for and the shape the file catalog beside it already
uses. This was one `tokio::Mutex` around everything, held for the whole of
ranking and, until recently, across writing files. A search, a launch and a
rescan all queued behind each other for no reason: they mostly want to read.

Readers take a snapshot and never wait. A writer builds the replacement and
swaps it in, so a search in flight finishes against the version it started
with rather than seeing half an update.

## Why the two halves are separate

They change at completely different rates. The index changes when something is
installed or a snippet is edited; the ranking changes on **every launch**. One
`ArcSwap` over both would mean copying the whole index, thousands of records,
to record that somebody opened a calculator.
*/
#[derive(Clone)]
pub struct RegistryState {
    /// Everything a search can find. Replaced wholesale by a scan.
    pub(crate) index: Arc<arc_swap::ArcSwap<Index>>,
    /// What ranking weights by, and where it is kept.
    pub(crate) ranking: Arc<arc_swap::ArcSwap<Ranking>>,
    /**
    Held by whoever is about to change the ranking, and by nobody else.

    `ArcSwap` makes reads free; it does not make read-modify-write safe. Two
    launches landing together would both copy the same starting point and the
    second swap would throw the first away. Launches are human-paced so this is
    vanishingly rare, and a lost launch is a silently wrong ranking rather than
    an error, which is exactly the kind of bug that is never found.

    A plain `std::sync::Mutex`, deliberately: nothing is awaited while it is
    held, so an async one would only add a scheduling point.
    */
    pub(crate) recording: Arc<std::sync::Mutex<()>>,
    /// Set while a scan of the sources is running, so two do not overlap.
    ///
    /// A scan asks PowerShell about the registry hives, walks every Start Menu
    /// folder and reads every shortcut on the machine. Turning six sources on
    /// one after another is six saves, and without this it was six scans, five
    /// of which produce an answer that is thrown away before anybody sees it.
    pub(crate) scanning: Arc<std::sync::atomic::AtomicBool>,
    /// Set when the sources changed while a scan was running.
    ///
    /// The scan already read the old preferences, so the index it produces
    /// does not hold the change. Remembered rather than started at once, for
    /// the same reason the flag above exists.
    pub(crate) rescan: Arc<std::sync::atomic::AtomicBool>,
    /**
    Set until the first index has landed, however that turns out.

    Not the same question as `scanning`, which is "is a scan running". This is
    "has there ever been an index", and it is asked by the launcher's empty
    state. An empty root list on a first run and an empty root list because a
    word matched nothing look identical and are not: one is worth waiting a
    second for and the other is worth retyping. Without this the launcher told
    somebody on their first minute with Flashrail that there were no results for
    what they typed, while it was still reading what was installed.

    True from construction rather than set when the scan starts. Tauri creates
    the window before the `setup` hook that starts it, so a page asking early
    has to be told the truthful "not yet" rather than "there is nothing".
    */
    pub(crate) first_scan: Arc<std::sync::atomic::AtomicBool>,
}

/**
Holds `first_scan` up while the first index is read, and puts it down however
that ends.

A guard rather than a store at each exit. The startup scan gives up in three
places, one of which is a `spawn_blocking` that can fail, and a flag left
standing by any of them leaves the launcher saying it is still reading files
forever. Drop runs on every one of those paths and on a panic.
*/
pub(crate) struct FirstScan(Arc<std::sync::atomic::AtomicBool>);

impl FirstScan {
    pub(crate) fn hold(flag: Arc<std::sync::atomic::AtomicBool>) -> Self {
        flag.store(true, std::sync::atomic::Ordering::Release);
        Self(flag)
    }
}

impl Drop for FirstScan {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl RegistryState {
    /// Empty but for Flashrail's own settings, and still waiting for its first scan.
    ///
    /// The settings are a `const` table and cannot change while Flashrail runs, so
    /// they are here rather than filled in later. `first_scan` is true from
    /// the start: something can ask before the scan begins, and the honest
    /// answer then is "still reading" rather than "nothing here".
    pub(crate) fn new() -> Self {
        Self {
            index: Arc::new(arc_swap::ArcSwap::from_pointee(Index {
                own_settings: crate::settings_index::records(),
                ..Default::default()
            })),
            ranking: Arc::new(arc_swap::ArcSwap::default()),
            recording: Arc::new(std::sync::Mutex::new(())),
            scanning: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rescan: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            first_scan: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        }
    }

    /// A snapshot of everything searchable. Cheap, and never blocks.
    pub fn index(&self) -> arc_swap::Guard<Arc<Index>> {
        self.index.load()
    }

    /// A snapshot of the ranking state. Cheap, and never blocks.
    pub fn ranking(&self) -> arc_swap::Guard<Arc<Ranking>> {
        self.ranking.load()
    }

    /**
    Changes the ranking, under the writer lock.

    Copy, modify, swap. The copy is of the ranking alone, which is a map of
    counts and timestamps, not of the index beside it.

    Hands back the serialised form so the caller can put it on disk **after**
    this returns: the write is the slow part and nothing is holding it up by
    then.
    */
    pub(crate) fn record<R>(&self, change: impl FnOnce(&mut Ranking) -> R) -> (R, Option<String>) {
        let _writing = self
            .recording
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut next = Ranking::clone(&self.ranking.load());
        let answer = change(&mut next);
        // Through `Frecency` rather than serde directly, so what is written
        // from here carries the schema version that `Frecency::save` writes.
        // Two ways to produce the same file is how one of them ends up
        // missing whatever the other learned.
        let text = next.frecency.text();

        self.ranking.store(Arc::new(next));
        (answer, text)
    }

    /**
    Changes what a search can find, under the same writer lock.

    Copy, modify, swap, exactly as `record` does, and for the same reason: an
    `ArcSwap` makes reads free and does nothing for read-modify-write. Five
    different things update this (the cache, the scan, snippets, quicklinks,
    scripts) and two of them landing together would lose one.

    A closure rather than a whole `Index` on purpose. Handing in a replacement
    means naming every field, so the caller that only meant to change snippets
    has to remember to carry the other four across, and forgetting one empties
    it with nothing failing. That is the same shape as every other list in this
    codebase that had to be kept in step by hand.
    */
    pub fn update_index(&self, change: impl FnOnce(&mut Index)) {
        let _writing = self
            .recording
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut next = Index::clone(&self.index.load());
        change(&mut next);
        self.index.store(Arc::new(next));
    }
}

/**
Which search is the current one.

The window already throws away a stale answer: every result carries the
`searchId` it belongs to and anything older is dropped. What it cannot do is
stop the work, so typing eight characters started eight file searches and eight
browser reads, seven of which produced answers nobody would ever see. On the
Everything path that is up to a second and a half each, and on the browser path
it is a copy of a history database that can be thirty megabytes.

This is the same idea on the other side of the wire: a search takes a token
before it starts and checks it before each expensive step, and a search that
has been overtaken stops there. Nothing is cancelled mid-flight; work simply
does not begin once it is known to be pointless, which is where nearly all of
the cost is.

One counter rather than one per source, because they are all driven by the same
keystroke: when a newer one starts, everything the older one was going to do is
equally stale.
*/
#[derive(Default)]
pub struct Searching(Arc<std::sync::atomic::AtomicU64>);

impl Searching {
    /// Claims the newest search, and hands back the token to check against.
    pub fn begin(&self) -> u64 {
        self.0
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1)
    }

    /// Whether this is still the search anybody is waiting for.
    pub fn is_current(&self, token: u64) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed) == token
    }

    /// The same question, in a form a blocking task can keep asking.
    ///
    /// The state itself is borrowed from the application for the length of a
    /// command, so it cannot go to a worker thread. Work that runs long
    /// enough to be worth abandoning half way is exactly the work that has to
    /// happen off the async runtime, so it carries one of these instead.
    pub(crate) fn claim(&self, token: u64) -> Claim {
        Claim {
            at: Arc::clone(&self.0),
            token,
        }
    }
}

/// A search's own claim to still being the one anybody wants.
///
/// Named apart from `Watching`, which watches the filesystem: this watches
/// nothing and only answers one question about a search already under way.
#[derive(Clone)]
pub(crate) struct Claim {
    at: Arc<std::sync::atomic::AtomicU64>,
    token: u64,
}

impl Claim {
    pub(crate) fn still_wanted(&self) -> bool {
        self.at.load(std::sync::atomic::Ordering::Relaxed) == self.token
    }
}

/// What ranking weights by.
#[derive(Clone, Default)]
pub struct Ranking {
    pub frecency: Frecency,
    /// Where it is written. Set once, at startup, and carried here so a
    /// caller holding a snapshot needs nothing else to save it.
    pub path: PathBuf,
}

/// Everything a search can find.
#[derive(Clone, Default)]
pub struct Index {
    pub commands: Vec<CommandRecord>,
    /// Flashrail's own settings, shaped as commands.
    ///
    /// Built once at startup: the catalogue is a `const` and cannot change
    /// while the app runs, so rebuilding it per keystroke would be pure cost.
    pub(crate) own_settings: Vec<CommandRecord>,
    /// Snippets, shaped as commands.
    ///
    /// Held here rather than read per query: the previous version parsed
    /// `snippets.json` off disk on every keystroke, which is a filesystem
    /// round trip per character typed. Refreshed whenever a snippet changes.
    pub snippets: Vec<CommandRecord>,
    /// Quicklinks, shaped as commands. Held for the same reason as snippets.
    pub quicklinks: Vec<CommandRecord>,
    /// Script commands found in the folders somebody chose to scan.
    pub scripts: Vec<CommandRecord>,
    /// The names the user has chosen for things.
    ///
    /// Here rather than beside frecency because it changes when a preference
    /// changes, not when something is launched, which is the line these two
    /// halves are split along.
    pub aliases: crate::registry::Aliases,
}

impl Index {
    /// Everything a search can return.
    ///
    /// **One definition, used by both ends**, and that is the whole reason it
    /// exists. Searching chained four lists and launching looked a chosen row
    /// up in one of them, so a snippet, a quicklink and every one of Flashrail's
    /// own settings could be found and then not run: pressing Enter answered
    /// "no such command" with the id it had just been given.
    ///
    /// Nothing about either side said they had to agree. Now the only way to
    /// add a list is here, where both of them read it.
    pub(crate) fn everything(&self) -> impl Iterator<Item = &crate::registry::CommandRecord> {
        self.lists().into_iter().flatten()
    }

    /// Every list of records, named once.
    ///
    /// **Destructured on purpose, with no `..`.** A list added to the struct
    /// stops this compiling until it is named here, which is the only version
    /// of this guarantee that does not rely on somebody remembering. The test
    /// below used to be that guarantee and could not be: it counted the same
    /// lists it was checking, so a sixth added to neither side passed happily.
    fn lists(&self) -> Vec<&Vec<crate::registry::CommandRecord>> {
        let Index {
            commands,
            own_settings,
            snippets,
            quicklinks,
            scripts,
            aliases: _,
        } = self;

        vec![commands, own_settings, snippets, quicklinks, scripts]
    }
}

pub(crate) fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// What a folder chosen as a destination is remembered under.
///
/// Its own prefix so these never collide with a command id, and so the ones
/// worth offering again can be found without walking everything ever launched.
pub const MOVED_TO: &str = "moved-to:";

/**
Writes the ranking history without holding anything up.

[`RegistryState::record`] hands back the serialised form, made while the writer
lock was held and the data was therefore consistent. Putting it on disk is a
different matter: it happens on the blocking pool, where a slow disk is
nobody's problem. It used to happen on the lock a search takes.

Losing a launch's ranking is not worth failing the launch over, which is why
this reports and returns rather than propagating.
*/
pub(crate) fn save_ranking_soon(core: &Core, path: &std::path::Path, text: Option<String>) {
    let Some(text) = text else {
        crate::say!("could not serialise the ranking history");
        return;
    };

    let path = path.to_path_buf();

    core.threads.handle().spawn_blocking(move || {
        if let Err(err) = Frecency::write(&path, &text) {
            crate::say!("could not save frecency: {err}");
        }
    });
}

/**
Remembers a folder something was moved into, so the next move offers it first.

Here rather than beside the command that used to do the moving, because the
moving is an action now and an action reaches state through the app handle.
Kept in the same store that ranks everything else, under a prefix of its own: a
folder somebody moves things to is exactly the kind of thing frecency is for,
and a second store would be a second answer to "what do you reach for" that
could disagree with the first.

Call it **after** the move rather than before, so a destination that turned out
to be refused is not learned as one somebody uses.
*/
pub fn remember_destination(core: &Core, folder: &str) {
    let now = now_seconds();
    let key = format!("{MOVED_TO}{folder}");

    let (path, text) = core.registry.record(move |ranking| {
        ranking.frecency.record(&key, now);
        ranking.path.clone()
    });

    save_ranking_soon(core, &path, text);
}

pub(crate) fn data_dir(core: &crate::core::Core) -> PathBuf {
    core.paths.data_dir().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::CommandRecord;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Two settings saves race to the disk: the later change reaches it first, the earlier one
    /// after. The file holds the later change; the start's write, numbered as built, never lands
    /// over either.
    #[test]
    fn a_save_overtaken_on_the_way_to_the_disk_is_not_written() {
        let dir = tempfile::tempdir().expect("a folder");
        let state = PrefsState::read(dir.path());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let (first, second) = runtime.block_on(async {
            let mut held = state.inner.lock().await;
            let first = state.stamp(&held).expect("numbered");
            held.appearance.visible_rows = 5;
            let first = (held.clone(), first);
            let second = state.stamp(&held).expect("numbered");
            held.appearance.visible_rows = 7;
            (first, (held.clone(), second))
        });

        state
            .save(&second.0, second.1)
            .expect("the later change is written");
        state
            .save(&first.0, first.1)
            .expect("the earlier change is skipped");
        state
            .save(&preferences::Preferences::default(), AS_BUILT)
            .expect("the start's write is skipped");

        let on_disk = preferences::Preferences::load(&preferences::path(dir.path()));
        assert_eq!(
            on_disk.appearance.visible_rows, 7,
            "the earlier save landed last"
        );
    }

    /// A file from a newer Flashrail refuses every change and every save, and is left as it was.
    #[test]
    fn a_file_from_a_newer_flashrail_refuses_every_save() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = preferences::path(dir.path());
        let text = r#"{"version":4,"appearance":{"visibleRows":6}}"#;
        std::fs::write(&file, text).expect("writes");

        let state = PrefsState::read(dir.path());
        let why = state.refused().expect("refused").to_string();
        assert!(
            why.contains("newer Flashrail") && why.contains("version 4"),
            "{why}"
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let numbered = runtime.block_on(async { state.stamp(&state.inner.lock().await) });
        assert_eq!(numbered, Err(why.clone()));
        assert_eq!(
            state.save(&preferences::Preferences::default(), AS_BUILT),
            Err(why)
        );
        assert_eq!(std::fs::read_to_string(&file).expect("still there"), text);
    }

    /// A scope resolved for an older settings change lands after a newer one's: it is dropped
    /// and the newer one stays; one in order is applied.
    #[test]
    fn an_older_changes_scope_never_lands_after_a_newer_ones() {
        let catalog = CatalogState::default();
        let scope = |root: &str| crate::catalog::Scope::roots(vec![PathBuf::from(root)]);
        let want = |change: u64, root: &str| {
            let wanted = scope(root);
            catalog.settle(change, &wanted, || catalog.want(wanted.clone()))
        };

        assert!(want(AS_BUILT, r"C:\start"));
        assert!(want(2, r"C:\second"));
        assert!(!want(1, r"C:\first"), "the older change was applied");
        assert!(
            !want(AS_BUILT, r"C:\start"),
            "the start was applied after a change"
        );
        assert_eq!(catalog.wanted(), scope(r"C:\second"));
        assert!(want(3, r"C:\third"));
        assert_eq!(catalog.wanted(), scope(r"C:\third"));
    }

    /// A rebuild asked for while a walk runs walks the scope wanted then, not the first asker's:
    /// the index ends up holding the second scope's roots. And a patch judges by the scope wanted
    /// now, so a file in a folder excluded since is not added.
    #[test]
    fn a_rebuild_asked_during_a_walk_walks_the_scope_wanted_last() {
        use crate::catalog::Scope;
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).expect("a");
        std::fs::create_dir_all(&b).expect("b");
        for n in 0..3000 {
            std::fs::write(a.join(format!("in-a-{n}.txt")), "").expect("a file");
        }
        std::fs::write(b.join("only-in-b.txt"), "").expect("a file");
        let state = CatalogState::default();
        state.rebuild(threads, Scope::roots(vec![a.clone()]));
        state.rebuild(threads, Scope::roots(vec![b.clone()]));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while state.building.load(Ordering::Acquire) || state.inner.load().len() != 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "the index holds {} entries, not the second scope's one",
                state.inner.load().len()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(state.inner.load().search("only-in-b", 5, &[]).len(), 1);

        let excluded = b.join("left-out");
        std::fs::create_dir_all(&excluded).expect("a folder");
        let inside = excluded.join("note.txt");
        std::fs::write(&inside, "").expect("a file");
        state.want(Scope {
            roots: vec![b.clone()],
            excluded: vec![excluded.clone()],
            ..Default::default()
        });
        state.patch(threads, vec![inside], &Stop::default());
        assert!(
            state.inner.load().search("note", 5, &[]).is_empty(),
            "a patch added a file in a folder excluded since its watcher began"
        );
    }

    /// A patch whose batch asks for a walk walks what is wanted then and stores no scope of its
    /// own: a newer scope stored between its read and its fallback stays wanted.
    #[test]
    fn a_patch_that_falls_back_to_a_walk_keeps_the_newer_scope() {
        use crate::catalog::Scope;
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let root = dir.path().join("root");
        let big = root.join("big");
        std::fs::create_dir_all(&big).expect("a folder");
        // More than a patch walks, so the patch asks for the walk.
        for n in 0..4100 {
            std::fs::write(big.join(format!("{n}.txt")), "").expect("a file");
        }
        let state = CatalogState::default();
        let first = Scope::roots(vec![root.clone()]);
        let newer = Scope {
            roots: vec![root.clone()],
            excluded: vec![big.clone()],
            ..Default::default()
        };
        state.want(first);
        {
            let (wanted, newer) = (Arc::clone(&state.wanted), newer.clone());
            *state.between_load_and_store.lock().unwrap() = Some(Box::new(move || {
                wanted.store(Arc::new(newer.clone()));
            }));
        }
        state.patch(threads, vec![big], &Stop::default());
        assert_eq!(*state.wanted.load_full(), newer, "the patch stored the scope it read");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while state.building.load(Ordering::Acquire) {
            assert!(std::time::Instant::now() < deadline, "the walk never ended");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A patch never overwrites an index stored while it was made: the walk's store stays and
    /// the walk is asked to go again; and while a walk runs, a patch only asks it to.
    #[test]
    fn a_patch_and_a_walk_never_overwrite_each_other() {
        use crate::catalog::Scope;
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("arrived.txt");
        std::fs::write(&file, "").expect("a file");
        let state = CatalogState::default();
        state.want(Scope::roots(vec![dir.path().to_path_buf()]));
        let walked = Arc::new(crate::catalog::Catalog::default());
        {
            let (inner, building, walked) = (
                Arc::clone(&state.inner),
                Arc::clone(&state.building),
                Arc::clone(&walked),
            );
            // A walk that began after the patch looked, and stored its index meanwhile.
            *state.between_load_and_store.lock().unwrap() = Some(Box::new(move || {
                building.store(true, Ordering::Release);
                inner.store(Arc::clone(&walked));
            }));
        }
        state.patch(threads, vec![file.clone()], &Stop::default());
        assert!(
            Arc::ptr_eq(&state.inner.load_full(), &walked),
            "the patch overwrote the walk's index"
        );
        assert!(state.again.load(Ordering::Acquire), "the walk was not asked to go again");

        *state.between_load_and_store.lock().unwrap() = None;
        state.again.store(false, Ordering::Release);
        state.patch(threads, vec![file], &Stop::default());
        assert!(Arc::ptr_eq(&state.inner.load_full(), &walked), "a patch stored during a walk");
        assert!(state.again.load(Ordering::Acquire));
    }

    /// A patch overtaken by an index stored while no walk runs (a walk that ended in between)
    /// is made again on that index: the change is in it, and no walk is started for it.
    #[test]
    fn a_patch_overtaken_by_a_finished_walk_is_made_on_its_index() {
        use crate::catalog::Scope;
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("arrived.txt");
        std::fs::write(&file, "").expect("a file");
        let state = CatalogState::default();
        state.want(Scope::roots(vec![dir.path().to_path_buf()]));
        let walked = Arc::new(crate::catalog::Catalog::default());
        {
            let (inner, walked) = (Arc::clone(&state.inner), Arc::clone(&walked));
            *state.between_load_and_store.lock().unwrap() = Some(Box::new(move || {
                inner.store(Arc::clone(&walked));
            }));
        }
        state.patch(threads, vec![file], &Stop::default());
        assert_eq!(
            state.walks.load(Ordering::Acquire),
            0,
            "a walk was started for a change the stored index could take"
        );
        assert!(!state.again.load(Ordering::Acquire));
        let held = state.inner.load_full();
        assert!(!Arc::ptr_eq(&held, &walked), "the patch was dropped");
        assert_eq!(held.search("arrived", 5, &[]).len(), 1, "the change is not held");
    }

    /// A patch overtaken by an index walked with newer folders (a folder excluded while it was
    /// made) is not made again by the folders its batch was judged by: the folders wanted now
    /// are walked, and a file in the folder excluded since is not added.
    #[test]
    fn a_patch_overtaken_by_a_walk_of_newer_folders_walks_them() {
        use crate::catalog::Scope;
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let private = dir.path().join("Private");
        std::fs::create_dir_all(&private).expect("a folder");
        let file = private.join("taxes 2026.pdf");
        std::fs::write(&file, "").expect("a file");
        let state = CatalogState::default();
        state.want(Scope::roots(vec![dir.path().to_path_buf()]));
        let newer = Scope {
            roots: vec![dir.path().to_path_buf()],
            excluded: vec![private.clone()],
            ..Default::default()
        };
        {
            let (inner, wanted, newer) = (
                Arc::clone(&state.inner),
                Arc::clone(&state.wanted),
                newer.clone(),
            );
            // The folder excluded, and its walk ended, while the patch was made.
            *state.between_load_and_store.lock().unwrap() = Some(Box::new(move || {
                wanted.store(Arc::new(newer.clone()));
                inner.store(Arc::new(crate::catalog::Catalog::build_within(
                    &newer,
                    &Stop::default(),
                )));
            }));
        }
        state.patch(threads, vec![file], &Stop::default());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while state.building.load(Ordering::Acquire) {
            assert!(std::time::Instant::now() < deadline, "the walk never ended");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            state.inner.load().search("taxes 2026", 5, &[]).is_empty(),
            "a patch made again by the old folders added a file in a folder excluded since"
        );
        assert_eq!(
            state.walks.load(Ordering::Acquire),
            1,
            "the folders wanted now were not walked"
        );
    }

    /// A change reported through 8.3 aliases is judged and held by its long names, the ones the
    /// walk lists: a file made in a folder reported by its alias is added by its long name; one
    /// gone and reported through the folder's alias is let go without a walk; one gone and
    /// reported by its own alias, whose long name can no longer be asked, walks what is wanted,
    /// which lets it go. NOT RUN on a volume that keeps no 8.3 names;
    /// `FLASHRAIL_SHORT_NAMES=required` fails it.
    #[test]
    #[cfg(windows)]
    fn a_change_reported_by_short_names_is_held_by_its_long_names() {
        use crate::catalog::Scope;
        let case = "a_change_reported_by_short_names_is_held_by_its_long_names";
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let root = dir.path().join("root");
        let folder = root.join("A folder with a long name");
        std::fs::create_dir_all(&folder).expect("a folder");
        let Some(folder_alias) = crate::catalog::short_spelling(&folder, case) else {
            return;
        };
        // As the root's watch reports it: the root as watched, the folder by its alias.
        let through_alias = |name: &str| {
            root.join(folder_alias.file_name().expect("a name"))
                .join(name)
        };
        let state = CatalogState::default();
        let settled = |what: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while state.building.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < deadline, "{what} never ended");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        state.rebuild(threads, Scope::roots(vec![root.clone()]));
        settled("the first walk");

        let report = folder.join("Quarterly report 2026.xlsx");
        std::fs::write(&report, "").expect("a file");
        state.patch(threads, vec![through_alias("Quarterly report 2026.xlsx")], &Stop::default());
        let held: Vec<PathBuf> = state
            .inner
            .load()
            .search("quarterly report", 5, &[])
            .iter()
            .map(|hit| PathBuf::from(&hit.path))
            .collect();
        assert_eq!(
            held,
            vec![report.clone()],
            "a file reported through its folder's 8.3 name is not held by its long name"
        );

        let walks = state.walks.load(Ordering::Acquire);
        std::fs::remove_file(&report).expect("deleted");
        state.patch(threads, vec![through_alias("Quarterly report 2026.xlsx")], &Stop::default());
        assert!(
            state.inner.load().search("quarterly report", 5, &[]).is_empty(),
            "a file gone, reported through its folder's 8.3 name, is still held"
        );
        assert_eq!(
            state.walks.load(Ordering::Acquire),
            walks,
            "a file gone under its own long name walked"
        );

        let summary = folder.join("Annual summary 2026.docx");
        std::fs::write(&summary, "").expect("a file");
        state.patch(threads, vec![summary.clone()], &Stop::default());
        assert_eq!(
            state.inner.load().search("annual summary", 5, &[]).len(),
            1,
            "a file reported by its long name is not held"
        );
        let Some(own_alias) = crate::catalog::short_spelling(&summary, case) else {
            return;
        };
        std::fs::remove_file(&summary).expect("deleted");
        // As the root's watch reports it: the root and the folder as watched, the file by its
        // own alias.
        state.patch(
            threads,
            vec![folder.join(own_alias.file_name().expect("a name"))],
            &Stop::default(),
        );
        assert_eq!(
            state.walks.load(Ordering::Acquire),
            walks + 1,
            "a file gone and reported by its own 8.3 name walked nothing"
        );
        settled("the walk for the gone alias");
        assert!(
            state.inner.load().search("annual summary", 5, &[]).is_empty(),
            "the index still holds a file reported gone by its 8.3 name"
        );
    }

    /// The root is watched whole, so files made in the folders its walk skips (`AppData`, a
    /// hidden folder, `node_modules`, a system folder name below a plain root is not one) reach
    /// the handler, which drops them by their path: the only path a patch is handed is the file
    /// written in the root after them, and no walk starts.
    #[test]
    fn changes_in_folders_the_walk_skips_are_handed_to_no_patch() {
        use crate::catalog::Scope;
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let root = dir.path().join("root");
        let skipped = [
            root.join(r"AppData\Local\cache"),
            root.join(r".hidden stuff\deeper"),
            root.join(r"code\node_modules\pkg"),
        ];
        for folder in &skipped {
            std::fs::create_dir_all(folder).expect("a skipped folder");
        }
        let state = CatalogState::default();
        state.rebuild(threads, Scope::roots(vec![root.clone()]));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while state.building.load(Ordering::Acquire) {
            assert!(std::time::Instant::now() < deadline, "the first walk never ended");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let walks = state.walks.load(Ordering::Acquire);
        let watcher =
            CatalogWatcher::start_holding(threads, state.clone(), Scope::roots(vec![root.clone()]), || {})
                .expect("the root is watched");
        // Few enough that the whole burst fits one of the watch's 16 KB buffers (notify's
        // `BUF_SIZE`): 36 files, under 100 bytes an event, so even four events a file (the file
        // made, written and closed, its folder touched) is under 15 KB. A burst past one buffer
        // is held only while the watcher keeps draining it; a loaded machine starves the
        // watcher, which loses the changes and walks again: the recovery, not this case.
        for folder in &skipped {
            for n in 0..12 {
                std::fs::write(folder.join(format!("churn {n:02}.tmp")), "").expect("a file");
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        let needle = root.join("the needle written after.txt");
        std::fs::write(&needle, "").expect("the needle");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while state
            .inner
            .load()
            .search("needle written after", 5, &[])
            .is_empty()
        {
            assert!(std::time::Instant::now() < deadline, "the change after was lost");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(
            *state.patched.lock().unwrap_or_else(|p| p.into_inner()),
            vec![needle],
            "a change in a folder the walk skips was handed to a patch"
        );
        assert_eq!(
            state.walks.load(Ordering::Acquire),
            walks,
            "a change walked the index"
        );
        drop(watcher);
    }

    /// A burst that overflows the watch's buffer (the watch's thread held while 3,000 files are
    /// written and the files already indexed are deleted) loses its events: the watcher walks
    /// what is wanted again, so the file written last is found and the deleted ones are gone,
    /// though no event for either ever came.
    #[test]
    fn a_watch_that_lost_changes_walks_again() {
        use crate::catalog::Scope;
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("threads")));
        let dir = tempfile::tempdir().expect("a temp folder");
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).expect("a root");
        let state = CatalogState::default();
        for n in 0..20 {
            std::fs::write(root.join(format!("doomed {n:02}.txt")), "").expect("a file");
        }
        state.rebuild(threads, Scope::roots(vec![root.clone()]));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while state.building.load(Ordering::Acquire)
            || state.inner.load().search("doomed", 50, &[]).len() != 20
        {
            assert!(std::time::Instant::now() < deadline, "the first walk never ended");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let first = AtomicBool::new(true);
        let watcher = CatalogWatcher::start_holding(
            threads,
            state.clone(),
            Scope::roots(vec![root.clone()]),
            move || {
                if first.swap(false, Ordering::SeqCst) {
                    let _ = held
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .recv_timeout(std::time::Duration::from_secs(20));
                }
            },
        )
        .expect("the root is watched");
        std::fs::write(root.join("first.txt"), "").expect("a file");
        std::thread::sleep(std::time::Duration::from_millis(300));
        for n in 0..20 {
            std::fs::remove_file(root.join(format!("doomed {n:02}.txt"))).expect("deleted");
        }
        for n in 0..3000 {
            std::fs::write(root.join(format!("a file with a long name {n:05}.txt")), "")
                .expect("a file");
        }
        std::fs::write(root.join("the needle written last.txt"), "").expect("the needle");
        let _ = release.send(());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let index = state.inner.load();
            let found = !index.search("needle written last", 5, &[]).is_empty();
            let doomed = index.search("doomed", 50, &[]).len();
            if found && doomed == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "after the lost burst: the file written last found {found}, {doomed} deleted \
                 files still held, {} entries",
                index.len()
            );
            drop(index);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(watcher);
    }

    /// A change during a walk is remembered, not dropped.
    ///
    /// `rebuild` used to return when one was already running, and the change
    /// went with it: a file created in a directory the walk had already passed
    /// was missing from the index that walk produced, and nothing asked again
    /// until something else happened to change. Twenty seconds of a rebuild is
    /// a long window to be invisible in while a build is writing files.
    #[test]
    fn a_change_during_a_walk_makes_the_walker_go_again() {
        let again = AtomicBool::new(true);
        let building = AtomicBool::new(false);

        assert!(
            take_repeat(&again, &building),
            "a change that arrived during the walk was dropped"
        );
        assert!(
            building.load(Ordering::Acquire),
            "going again did not claim the right to walk, so a third rebuild \
             could start at the same time"
        );
        assert!(
            !again.load(Ordering::Acquire),
            "the flag was not taken, so the walk after this one would repeat \
             forever"
        );
    }

    /**
    The launcher stops saying it is still reading, however the read ended.

    What hangs on it is one sentence over an empty root list: "still reading
    what is installed" while the first scan runs, "no results for that word"
    once it has landed. The startup scan gives up in three places, and a flag
    left standing by any of them would leave the launcher claiming forever that
    it had not finished looking, on every search that found nothing.

    A guard rather than a store at each exit, so a path added later cannot
    forget. `?` on a failed disk read is exactly such a path and already exists.
    */
    #[test]
    fn the_first_scan_flag_comes_down_however_the_scan_ends() {
        let flag = Arc::new(AtomicBool::new(false));

        {
            let _held = FirstScan::hold(flag.clone());
            assert!(flag.load(Ordering::Acquire), "the scan did not raise it");
        }

        assert!(
            !flag.load(Ordering::Acquire),
            "an ordinary end left it raised"
        );

        // And the one the guard exists for: an early return, which here is
        // whatever leaves the scope without reaching the bottom of it.
        fn gives_up(flag: Arc<AtomicBool>) {
            let _held = FirstScan::hold(flag);
            #[allow(clippy::needless_return)]
            return;
        }

        gives_up(flag.clone());
        assert!(
            !flag.load(Ordering::Acquire),
            "a scan that gave up early left the launcher saying it was still reading"
        );
    }

    /// Nothing changed, so nothing more to do.
    #[test]
    fn a_walk_that_nothing_interrupted_stops() {
        let again = AtomicBool::new(false);
        let building = AtomicBool::new(false);

        assert!(!take_repeat(&again, &building));
        assert!(
            !building.load(Ordering::Acquire),
            "a walk that had nothing to do still claimed the right to walk"
        );
    }

    /// Somebody else got there first, so this thread stands down.
    ///
    /// The gap between clearing the flag and asking this question is real: a
    /// request arriving in it starts its own walk, and this thread starting
    /// another would be two walks producing one answer, which is the thing the
    /// flag exists to avoid.
    #[test]
    fn a_walk_someone_else_already_claimed_is_left_to_them() {
        let again = AtomicBool::new(true);
        let building = AtomicBool::new(true);

        assert!(
            !take_repeat(&again, &building),
            "two threads would have walked at once"
        );
    }

    fn row(id: &str, mode: &str) -> CommandRecord {
        CommandRecord {
            tuning: Default::default(),
            id: id.to_string(),
            extension: "x".into(),
            extension_title: "X".into(),
            command: id.to_string(),
            title: id.to_string(),
            subtitle: String::new(),
            description: String::new(),
            mode: mode.to_string(),
            entrypoint: id.to_string(),
            keywords: Vec::new(),
            icon: None,
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        }
    }

    fn registry() -> Index {
        Index {
            commands: vec![row("app:one", "app")],
            own_settings: vec![row("flashrail-setting:general:One", "flashrail-setting")],
            snippets: vec![row("snippet:one", "snippet")],
            quicklinks: vec![row("quicklink:one", "quicklink")],
            scripts: vec![row("script:one", "script")],
            aliases: Default::default(),
        }
    }

    fn state() -> RegistryState {
        RegistryState {
            index: Arc::new(arc_swap::ArcSwap::from_pointee(registry())),
            ranking: Arc::new(arc_swap::ArcSwap::default()),
            recording: Arc::new(std::sync::Mutex::new(())),
            scanning: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rescan: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            first_scan: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /**
    Two things recording at once must not lose one of them.

    This is the whole reason there is still a lock in here. `ArcSwap` makes a
    read free and does nothing at all for read-modify-write: without the writer
    lock, two launches landing together both copy the same starting point and
    whichever swaps second throws the first away. A lost launch is not an
    error, it is a ranking that is quietly wrong, which is the kind of bug
    nobody ever reports because nobody can see it.

    Threads rather than tasks, because the writer lock is a plain
    `std::sync::Mutex` and this is exactly the contention it exists for.
    */
    #[test]
    fn recording_from_several_places_at_once_loses_nothing() {
        let state = state();
        let hands = 8;
        let each = 50;

        std::thread::scope(|scope| {
            for hand in 0..hands {
                let state = &state;

                scope.spawn(move || {
                    for turn in 0..each {
                        state.record(|ranking| {
                            ranking
                                .frecency
                                .record(&format!("app:{hand}"), 1_000 + turn);
                        });
                    }
                });
            }
        });

        let ranking = state.ranking();

        assert_eq!(
            ranking.frecency.len(),
            hands,
            "every writer's entry survived"
        );

        for hand in 0..hands {
            assert_eq!(
                ranking.frecency.count(&format!("app:{hand}")),
                each as u32,
                "app:{hand} lost some of its launches to another thread's swap"
            );
        }
    }

    /// A reader holding a snapshot is unaffected by a writer replacing it.
    ///
    /// What the swap buys: a search that started against one index finishes
    /// against that index rather than seeing a scan land underneath it.
    #[test]
    fn a_snapshot_does_not_change_under_the_reader() {
        let state = state();

        let held = state.index();
        assert!(held.everything().any(|row| row.id == "app:one"));

        state.update_index(|index| index.commands = vec![row("app:two", "app")]);

        assert!(
            held.everything().any(|row| row.id == "app:one"),
            "the snapshot changed under the reader"
        );
        assert!(
            state.index().everything().any(|row| row.id == "app:two"),
            "and the next reader sees the new one"
        );
    }

    /// What can be found must be able to be run.
    ///
    /// Searching chained four lists and launching looked in one, so a snippet,
    /// a quicklink and every one of Flashrail's own settings were shown and then
    /// refused: pressing Enter answered "no such command" with the id it had
    /// just been handed. Nothing failed to compile and no test noticed.
    #[test]
    fn everything_holds_every_list_a_search_can_return() {
        let registry = registry();

        for id in [
            "app:one",
            "flashrail-setting:general:One",
            "snippet:one",
            "quicklink:one",
            "script:one",
        ] {
            assert!(
                registry.everything().any(|row| row.id == id),
                "{id} can be searched for and not run",
            );
        }
    }

    /// Every record in the fixture comes back out.
    ///
    /// This used to be the guard against a list being added to the struct and
    /// not to `everything`, and it could not be: it added up the same lists it
    /// was checking, so one added to neither side balanced. `lists` is
    /// destructured without a `..` instead, so that is now the compiler's
    /// problem. What is left here is worth keeping anyway: it catches a list
    /// named in `lists` and then filtered, skipped or deduplicated away.
    #[test]
    fn nothing_is_left_out_of_everything() {
        let registry = registry();
        let counted: usize = registry.lists().iter().map(|list| list.len()).sum();

        assert_eq!(
            registry.everything().count(),
            counted,
            "a list of records is not in `everything`",
        );
    }

    /// Naming a different folder changes what the file index holds, now.
    ///
    /// The typed folder list used to be read once at startup and never again,
    /// so a folder added in settings was not searched until the next start and
    /// nothing said so. `set_preferences` calls `rebuild` when the list
    /// changes, and this is that call: a real walk on a real folder, and the
    /// index it produces read back out of the same live state a search reads
    /// from. Waiting for the walk rather than sleeping through it, because a
    /// sleep long enough to be safe is a slow test and a sleep short enough to
    /// be quick is a flaky one.
    #[test]
    fn rebuilding_on_new_roots_swaps_the_index_without_a_restart() {
        let dir = std::env::temp_dir().join(format!("flashrail-roots-{}", std::process::id()));
        let (one, two) = (dir.join("one"), dir.join("two"));

        std::fs::create_dir_all(&one).expect("a folder");
        std::fs::create_dir_all(&two).expect("a folder");
        std::fs::write(one.join("alpha-note.txt"), "one").expect("a file");
        std::fs::write(two.join("bravo-note.txt"), "two").expect("a file");

        let state = CatalogState::default();
        let threads: &'static Threads = Box::leak(Box::new(Threads::new().expect("a runtime")));

        let settle = |state: &CatalogState| {
            // Bounded, so a walk that never finishes fails the test rather
            // than hanging the suite.
            for _ in 0..600 {
                if !state.building.load(std::sync::atomic::Ordering::Acquire)
                    && !state.inner.load().is_empty()
                {
                    return;
                }

                std::thread::sleep(std::time::Duration::from_millis(10));
            }

            panic!("the walk never finished");
        };

        state.rebuild(threads, crate::catalog::Scope::roots(vec![one.clone()]));
        settle(&state);

        let found = state.inner.load().search("alpha-note", 10, &[]);
        assert_eq!(found.len(), 1, "the first folder is what is searched");
        assert!(state.inner.load().search("bravo-note", 10, &[]).is_empty());

        // The same state, no restart, a different list of folders.
        state.rebuild(threads, crate::catalog::Scope::roots(vec![two.clone()]));
        settle(&state);

        let found = state.inner.load().search("bravo-note", 10, &[]);
        assert_eq!(found.len(), 1, "the new folder is searched straight away");
        assert!(
            state.inner.load().search("alpha-note", 10, &[]).is_empty(),
            "and the folder that was taken out is not"
        );

        // An excluded folder changed: the next rebuild leaves it out, and the one after it was
        // taken off the list again holds it.
        std::fs::create_dir_all(two.join("kept apart")).expect("a folder");
        std::fs::write(two.join("kept apart").join("charlie-note.txt"), "3").expect("a file");
        let leaving = crate::catalog::Scope {
            roots: vec![two.clone()],
            excluded: vec![two.join("KEPT APART")],
            ..Default::default()
        };
        state.rebuild(threads, leaving);
        settle(&state);
        assert!(state
            .inner
            .load()
            .search("charlie-note", 10, &[])
            .is_empty());
        assert_eq!(state.inner.load().search("bravo-note", 10, &[]).len(), 1);
        state.rebuild(threads, crate::catalog::Scope::roots(vec![two.clone()]));
        settle(&state);
        assert_eq!(state.inner.load().search("charlie-note", 10, &[]).len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /**
    An aged reading is handed back, not thrown away.

    This is the promise that lets the search path stop waiting. A keystroke
    asks for the open windows, and if the answer is old it still wants it:
    the alternative is searching an empty window list for the 400 ms it takes
    to walk a busy desktop, which is the whole defect this replaced.

    Returning `None` when stale would compile, pass any test about staleness,
    and silently drop every window row out of the launcher for the first
    keystroke of every session.
    */
    #[test]
    fn a_reading_past_its_window_is_still_handed_back() {
        let fresh: Fresh<Vec<String>> = Fresh::new(std::time::Duration::from_millis(1));
        fresh.renew(vec!["a window".to_string()]);

        std::thread::sleep(std::time::Duration::from_millis(5));

        let (held, stale) = fresh.held();

        assert!(
            stale,
            "a reading past its window did not ask to be replaced"
        );
        assert_eq!(
            held.unwrap_or_default(),
            vec!["a window".to_string()],
            "an aged reading was dropped rather than handed back, so a \
             keystroke would search an empty list while the next one is taken"
        );
    }

    /**
    One reading at a time, and the right to take one always comes back.

    Every keystroke asks, so without the claim a burst of typing would start a
    walk of the desktop per character: the cost this exists to avoid, paid
    several times over and on several cores at once.

    The second half is the one that fails quietly. A flag raised and never
    lowered means no reading is ever taken again for the life of the run, and
    nothing about that looks like an error: the launcher goes on answering
    from a window list that stopped changing.
    */
    #[test]
    fn only_one_reading_is_taken_at_a_time() {
        let fresh: Fresh<Vec<String>> = Fresh::new(std::time::Duration::from_millis(0));

        let first = fresh.claim();
        assert!(
            first.is_some(),
            "nobody held it and the first caller was refused"
        );
        assert!(
            fresh.claim().is_none(),
            "a second caller was let in, so two threads would walk the desktop \
             at the same time"
        );

        drop(first);

        assert!(
            fresh.claim().is_some(),
            "the right to take a reading did not come back when the last one \
             ended, so the window list is frozen for the rest of the run"
        );
    }
}

#[cfg(test)]
mod searching {
    use super::*;

    /// The newest search is the only current one.
    #[test]
    fn starting_another_search_supersedes_the_one_before_it() {
        let searching = Searching::default();

        let first = searching.begin();
        assert!(
            searching.is_current(first),
            "the only search is the current one"
        );

        let second = searching.begin();
        assert!(
            !searching.is_current(first),
            "the first must know it has been overtaken, or it goes on to copy a \
             thirty megabyte history for a keystroke nobody is waiting on"
        );
        assert!(searching.is_current(second));
    }

    /// Two tokens are never the same, even from two threads.
    ///
    /// If they were, an overtaken search would believe it was still current
    /// and the check would be worse than nothing: it would look like a
    /// safeguard and never fire.
    #[test]
    fn no_two_searches_share_a_token() {
        let searching = Searching::default();
        let hands = 8;
        let each = 200;

        let tokens = std::sync::Mutex::new(Vec::new());

        std::thread::scope(|scope| {
            for _ in 0..hands {
                let searching = &searching;
                let tokens = &tokens;

                scope.spawn(move || {
                    let mine: Vec<u64> = (0..each).map(|_| searching.begin()).collect();
                    tokens.lock().unwrap().extend(mine);
                });
            }
        });

        let mut all = tokens.into_inner().unwrap();
        let total = all.len();
        all.sort_unstable();
        all.dedup();

        assert_eq!(all.len(), total, "two searches were handed the same token");
    }
}
