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
    /// ([`crate::file_index::FileIndex::apply_scope`]).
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

/// The share of the machine a rebuild may take, over the long run.
const ONE_IN: u32 = 20;

/// The least time between two rebuilds, whatever the arithmetic says.
const FLOOR: std::time::Duration = std::time::Duration::from_secs(20);

/// How long to leave the index alone after a rebuild that took this long.
///
/// Pure arithmetic, so it can be checked without waiting for any of it.
pub fn quiet_after(build: std::time::Duration) -> std::time::Duration {
    (build * ONE_IN).max(FLOOR)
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
browser path that is a copy of a history database that can be thirty megabytes.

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

    /// The latest search token without cancelling any search in flight.
    pub fn current(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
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
