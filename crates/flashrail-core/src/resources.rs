//! What Flashrail holds in memory, who holds it, and how each holder lets go.
//!
//! Every cache and pool implements [`Resource`] and is registered with the brain's one
//! [`Registry`], which a trim walks and the readout lists. The readout also reads the process
//! itself, because most of a native app's memory is not in any cache: [`resident`] splits the
//! private working set by what holds each page (the heaps, thread stacks, each module's own
//! pages, mapped files, everything else privately allocated), and [`Counting`], the app's
//! allocator, says how much of the heap Rust holds live.
//!
//! `flashrail.exe --memory` asks a running Flashrail to write the readout to its log; the lines
//! start `memory:`, and the last says `memory: end`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// How hard a trim asks an owner to let go, lightest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Trim {
    /// The launcher has been hidden a while: what only a shown window draws may go.
    Hidden,
    /// Flashrail has been in the tray a long while: what is quick to make again may go.
    Background,
    /// Memory is tight at a hide ([`memory_tight`]): everything that can be made again goes.
    Pressure,
    /// Windows says memory is low, which it says only near exhaustion: everything an owner can
    /// give up goes, whatever it costs later.
    Critical,
}

impl Trim {
    pub fn name(self) -> &'static str {
        match self {
            Trim::Hidden => "hidden",
            Trim::Background => "background",
            Trim::Pressure => "pressure",
            Trim::Critical => "critical",
        }
    }
}

/// What a trim did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trimmed {
    /// Let go of this many bytes (zero when there was nothing to let go at that level).
    Freed(usize),
    /// The owner was busy (its lock held by work in flight); the registry asks again.
    Busy,
}

/// A cache or pool the registry can read and trim.
///
/// `bytes` must not wait: it is read by the readout and by tests on any thread, so an owner
/// whose lock is held answers what it last knew, or zero. `trim` must not wait either: a held
/// lock is [`Trimmed::Busy`], and the registry asks again at its next retry.
pub trait Resource: Send + Sync {
    fn name(&self) -> &'static str;
    fn bytes(&self) -> usize;
    fn trim(&self, level: Trim) -> Trimmed;
    /// Whether a trim at `level` lets anything go: a rest schedules only the levels some owner
    /// acts on, so a level nobody acts on costs no wake.
    fn acts_at(&self, level: Trim) -> bool {
        let _ = level;
        true
    }
    /// Memory is no longer low: a trim this owner kept for later (the launcher's images, kept
    /// while it is up) is not wanted any more, since the reason for it has passed. Must not
    /// wait. Also called after a retry that was in flight when memory recovered, whose own ask
    /// may have reached the owner after the first call.
    fn pressure_over(&self) {}
}

struct Held {
    resource: Arc<dyn Resource>,
    /// The highest trim this owner was busy for, asked again by [`Registry::retry`].
    pending: Option<Trim>,
}

/// Every owner, in the order registered.
///
/// No owner is ever called under the registry's lock: the owners are taken under it, the lock
/// is let go, each is called, and what each answered is written back under it again. An owner's
/// slowest call (a file write) then never holds a thread that registers or reads the registry,
/// the UI thread among them, and an owner may itself read or register.
#[derive(Default)]
pub struct Registry {
    held: Mutex<Vec<Held>>,
    /// Whether a retry of busy owners is waiting, so a second trim does not start another.
    retrying: AtomicBool,
    /// How many times a trim has found an owner busy: moved by trims asked fresh, never by a
    /// retry's own asks, so a round of retries can tell that a trim came while it ran.
    busy_marks: AtomicU64,
    /// How many times memory has recovered ([`Registry::forget_pending`]), so a retry in flight
    /// at the recovery can tell and tell its owner again.
    recoveries: AtomicU64,
    /// Highest trim level already fired in the current tight period (`0` = Calm, `1` = Pressure,
    /// `2` = Critical): a tight period trims once at Pressure and escalates once to Critical
    /// without repeating on every hide. Cleared on return to Calm and in `forget_pending`.
    last_trim: AtomicU8,
}

impl Registry {
    /// Registers an owner, in place of one registered before under the same name (a window
    /// made again registers its owners again).
    pub fn register(&self, resource: Arc<dyn Resource>) {
        let mut held = self.lock();
        held.retain(|h| h.resource.name() != resource.name());
        held.push(Held {
            resource,
            pending: None,
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Held>> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every owner now, taken under the lock and handed back after it is let go.
    fn every(&self) -> Vec<Arc<dyn Resource>> {
        self.lock()
            .iter()
            .map(|held| held.resource.clone())
            .collect()
    }

    /// Writes back what `resource` answered to a trim at `level`, if it is still the owner
    /// registered under its name, and gives what it freed.
    fn note(
        &self,
        level: Trim,
        resource: &Arc<dyn Resource>,
        answer: Trimmed,
        fresh: bool,
    ) -> Option<(&'static str, usize)> {
        let mut held = self.lock();
        let now = held
            .iter_mut()
            .find(|held| Arc::ptr_eq(&held.resource, resource));
        match answer {
            Trimmed::Freed(bytes) => {
                if let Some(now) = now {
                    if now.pending.is_some_and(|missed| missed <= level) {
                        now.pending = None;
                    }
                }
                Some((resource.name(), bytes))
            }
            Trimmed::Busy => {
                if let Some(now) = now {
                    now.pending = now.pending.max(Some(level));
                }
                if fresh {
                    self.busy_marks.fetch_add(1, Ordering::SeqCst);
                }
                None
            }
        }
    }

    /// Trims every owner at `level`. Gives what each freed; an owner that was busy is remembered
    /// at the highest level it missed and left out.
    pub fn trim(&self, level: Trim) -> Vec<(&'static str, usize)> {
        self.every()
            .into_iter()
            .filter_map(|resource| {
                let answer = resource.trim(level);
                self.note(level, &resource, answer, true)
            })
            .collect()
    }

    /// Asks every owner that was busy again, at the level it missed.
    pub fn retry(&self) -> Vec<(&'static str, usize)> {
        let recovered = self.recoveries.load(Ordering::SeqCst);
        let waiting: Vec<(Arc<dyn Resource>, Trim)> = self
            .lock()
            .iter()
            .filter_map(|held| held.pending.map(|level| (held.resource.clone(), level)))
            .collect();
        waiting
            .into_iter()
            .filter_map(|(resource, level)| {
                let answer = resource.trim(level);
                // Memory recovered while this ask was on its way: the owner may have kept it
                // after being told the reason is over, so it is told once more, and a busy
                // answer is not remembered to ask again for.
                if self.recoveries.load(Ordering::SeqCst) != recovered {
                    resource.pressure_over();
                    if answer == Trimmed::Busy {
                        return None;
                    }
                }
                self.note(level, &resource, answer, false)
            })
            .collect()
    }

    /// How many owners still wait for a trim they were busy for.
    pub fn pending(&self) -> usize {
        self.lock()
            .iter()
            .filter(|held| held.pending.is_some())
            .count()
    }

    /// Forgets every trim below `level` an owner was busy for: the launcher came up, so what a
    /// rest asked for is not wanted now, while a trim for low memory still is.
    pub fn forget_pending_below(&self, level: Trim) {
        for held in self.lock().iter_mut() {
            if held.pending.is_some_and(|missed| missed < level) {
                held.pending = None;
            }
        }
    }

    /// Forgets every trim an owner was busy for, and tells every owner so: memory is no longer
    /// low. The next tight hide is a new tight period.
    pub fn forget_pending(&self) {
        for held in self.lock().iter_mut() {
            held.pending = None;
        }
        self.last_trim.store(0, Ordering::SeqCst);
        self.recoveries.fetch_add(1, Ordering::SeqCst);
        // Told with the lock let go, like every other call to an owner.
        for resource in self.every() {
            resource.pressure_over();
        }
    }

    /// Every owner and what it holds, the largest first.
    pub fn owners(&self) -> Vec<(&'static str, usize)> {
        let mut owners: Vec<_> = self
            .every()
            .iter()
            .map(|resource| (resource.name(), resource.bytes()))
            .collect();
        owners.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        owners
    }

    /// What every owner holds together.
    pub fn total(&self) -> usize {
        self.every().iter().map(|resource| resource.bytes()).sum()
    }

    /// Whether any owner lets something go at `level`.
    pub fn acts_at(&self, level: Trim) -> bool {
        self.every().iter().any(|resource| resource.acts_at(level))
    }

    /// One line naming the largest owners, for the log.
    pub fn line(&self, top: usize) -> String {
        let owners = self.owners();
        let named: Vec<String> = owners
            .iter()
            .take(top)
            .map(|(name, bytes)| format!("{name} {}", mb(*bytes)))
            .collect();
        format!(
            "owners {} in {} ({})",
            mb(owners.iter().map(|o| o.1).sum()),
            owners.len(),
            named.join(", ")
        )
    }
}

/// The native file index (`flashrail-index`): what every file search answers from, at the first
/// key typed. Reports private heap bytes; mapped index files live in OS page cache separately.
struct FileIndex(&'static crate::file_index::FileIndex);

impl Resource for FileIndex {
    fn name(&self) -> &'static str {
        "file index"
    }
    fn bytes(&self) -> usize {
        self.0.private_bytes()
    }
    fn trim(&self, level: Trim) -> Trimmed {
        if matches!(level, Trim::Pressure | Trim::Critical) {
            self.0.trim(level);
        }
        Trimmed::Freed(0)
    }
    /// Only acts on `Pressure` and `Critical`, never on `Hidden`/`Background`, so hiding the
    /// launcher never arms a 30-second rest timer for the file index alone (F1.6 M3).
    fn acts_at(&self, level: Trim) -> bool {
        matches!(level, Trim::Pressure | Trim::Critical)
    }
}

/// The icons extracted for rows, also kept in the data folder.
struct RowIcons(&'static crate::icons::Icons);

impl Resource for RowIcons {
    fn name(&self) -> &'static str {
        "row icons"
    }
    fn bytes(&self) -> usize {
        self.0.bytes()
    }
    /// Kept at every level, Critical too: a summon after a trim draws from them in its first
    /// frame whatever row it meets (`Icons::peek`), where an icon let go would be extracted
    /// again, one at a time, though the file holds it. What they hold is bounded by the cache's
    /// own cap instead (`icons::HELD_MOST`, 3 MiB), so a trim would free little.
    fn trim(&self, _level: Trim) -> Trimmed {
        // Never let go by a trim: the cache bounds itself (icons::HELD_MOST).
        Trimmed::Freed(0)
    }
    fn acts_at(&self, _level: Trim) -> bool {
        false
    }
}

struct RemoteImages(&'static crate::commands::extensions::RemoteImageCache);

impl Resource for RemoteImages {
    fn name(&self) -> &'static str {
        "remote images"
    }

    fn bytes(&self) -> usize {
        self.0.bytes()
    }

    fn acts_at(&self, level: Trim) -> bool {
        matches!(level, Trim::Background | Trim::Pressure | Trim::Critical)
    }

    fn trim(&self, level: Trim) -> Trimmed {
        if !self.acts_at(level) {
            return Trimmed::Freed(0);
        }
        match self.0.try_clear() {
            Some(freed) => Trimmed::Freed(freed),
            None => Trimmed::Busy,
        }
    }
}

/// Registers the brain's own owners with its registry.
pub(crate) fn register_core(core: &'static crate::core::Core) {
    core.resources
        .register(Arc::new(FileIndex(&core.file_index)));
    core.resources
        .register(Arc::new(RowIcons(core.icons.as_ref())));
    core.resources
        .register(Arc::new(RemoteImages(&core.remote_image_cache)));
}

// ---- the triggers --------------------------------------------------------------------------------

/// How long the launcher stays hidden before what only a shown window draws is let go.
pub const HIDDEN_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
/// How long the launcher stays hidden before Flashrail counts as living in the tray.
pub const BACKGROUND_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// How long a busy owner is left before each ask again: five asks over about a minute.
pub const RETRIES: [std::time::Duration; 5] = [
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
    std::time::Duration::from_secs(8),
    std::time::Duration::from_secs(16),
    std::time::Duration::from_secs(32),
];

/// Asks the owners that were busy again, after each wait of [`RETRIES`]: each ask on the
/// blocking pool, since an owner's trim may write a file. Ends early when nothing is pending any
/// more (an owner answered, or the reason passed: [`Registry::forget_pending`]), and after the
/// fifth ask whatever is still pending: an owner busy for the whole minute (the launcher up
/// that long keeps its images) is not asked again here, and is asked when its use ends. Gives
/// how many asks it made.
pub async fn retry_busy(registry: &'static Registry) -> usize {
    let mut asks = 0;
    for wait in RETRIES {
        if registry.pending() == 0 {
            break;
        }
        tokio::time::sleep(wait).await;
        if registry.pending() == 0 {
            break;
        }
        asks += 1;
        let freed = tokio::task::spawn_blocking(move || registry.retry())
            .await
            .unwrap_or_default();
        crate::say!(
            "memory: busy owners asked again ({asks} of {}): {} let go, {} still busy",
            RETRIES.len(),
            mb(freed.iter().map(|f| f.1).sum()),
            registry.pending()
        );
    }
    asks
}

/// Rounds of [`retry_busy`], for as long as a trim finds an owner busy while one runs: a trim
/// that did so asked [`retry_soon`] while this round was marked running, and started nothing,
/// so the round looks again after it has cleared its mark and goes on when one came. `between`
/// runs after a round and before the mark is cleared.
pub async fn keep_retrying(registry: &'static Registry, mut between: impl FnMut()) {
    loop {
        let marks = registry.busy_marks.load(Ordering::SeqCst);
        retry_busy(registry).await;
        between();
        registry.retrying.store(false, Ordering::SeqCst);
        if registry.pending() == 0
            || registry.busy_marks.load(Ordering::SeqCst) == marks
            || registry.retrying.swap(true, Ordering::SeqCst)
        {
            break;
        }
    }
}

/// Starts [`keep_retrying`] when an owner is busy and no retry waits already.
fn retry_soon(core: &'static crate::core::Core) {
    let registry = &core.resources;
    if registry.pending() == 0 || registry.retrying.swap(true, Ordering::SeqCst) {
        return;
    }
    core.threads.handle().spawn(async move {
        keep_retrying(registry, || {}).await;
    });
}

/// The trims a hide may schedule, each at its time after the hide.
pub fn rest_schedule() -> [(std::time::Duration, Trim); 2] {
    [
        (HIDDEN_AFTER, Trim::Hidden),
        (BACKGROUND_AFTER, Trim::Background),
    ]
}

/// The rest a hide begins: each trim of `schedule` once, at its time after the start, unless
/// `visible` says a view of Flashrail's is on screen then; it ends after the last, so a launcher
/// left hidden has nothing waiting.
pub async fn rest(
    schedule: Vec<(std::time::Duration, Trim)>,
    visible: impl Fn() -> bool,
    mut trim: impl FnMut(Trim),
) {
    let began = tokio::time::Instant::now();
    for (at, level) in schedule {
        tokio::time::sleep_until(began + at).await;
        if !visible() {
            trim(level);
        }
    }
}

/// The rest in progress: the task waiting for the next deadline, ended by a summon.
#[derive(Default)]
pub struct Rest {
    waiting: Mutex<Option<tokio::task::AbortHandle>>,
}

impl Rest {
    fn replace(&self, next: Option<tokio::task::AbortHandle>) {
        let mut waiting = self.waiting.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(old) = std::mem::replace(&mut *waiting, next) {
            old.abort();
        }
    }

    /// Whether a deadline is waiting.
    pub fn waiting(&self) -> bool {
        self.waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|task| !task.is_finished())
    }
}

/// The launcher was hidden: the rest's trims some owner acts on are scheduled, each a deadline
/// that wakes once, and none at all when no owner acts at either level. Each trim runs on the
/// blocking pool, since an owner's trim may write a file.
pub fn hidden(core: &'static crate::core::Core) {
    after_a_hide(core);
    let schedule: Vec<_> = rest_schedule()
        .into_iter()
        .filter(|(_, level)| core.resources.acts_at(*level))
        .collect();
    if schedule.is_empty() {
        core.rest.replace(None);
        return;
    }
    let task = core.threads.handle().spawn(rest(
        schedule,
        // A view of Flashrail's drawn in another window is still being looked at.
        || core.shell.anything_visible(),
        move |level| {
            core.threads
                .handle()
                .spawn_blocking(move || trim(core, level));
        },
    ));
    core.rest.replace(Some(task.abort_handle()));
}

/// The launcher is coming up: the rest ends, nothing it scheduled runs, and a rest's trim an
/// owner was busy for is not asked again.
pub fn shown(core: &'static crate::core::Core) {
    core.rest.replace(None);
    core.resources.forget_pending_below(Trim::Pressure);
}

/// Trims every owner at `level`, asks a busy one again shortly, and logs what went: a line only
/// when something was let go or an owner was busy.
pub fn trim(core: &'static crate::core::Core, level: Trim) {
    let before = process().private_working_set;
    let mut freed = core.resources.retry();
    freed.extend(core.resources.trim(level));
    let total: usize = freed.iter().map(|f| f.1).sum();
    let busy = core.resources.pending();
    if total > 0 || busy > 0 {
        let named: Vec<String> = freed
            .iter()
            .filter(|f| f.1 > 0)
            .map(|(name, bytes)| format!("{name} {}", mb(*bytes)))
            .collect();
        crate::say!(
            "memory: trimmed {}: {} let go ({}), {busy} owner(s) busy; private working set {} \
             before; {}",
            level.name(),
            mb(total),
            if named.is_empty() {
                "nothing".to_string()
            } else {
                named.join(", ")
            },
            mb(before),
            core.resources.line(5)
        );
    }
    retry_soon(core);
}

/// A kernel handle this owns, closed when it goes.
struct Owned(windows::Win32::Foundation::HANDLE);
// SAFETY: a kernel handle may be waited on, signaled and closed from any thread.
unsafe impl Send for Owned {}
// SAFETY: as above; nothing about the handle is mutated through a shared reference.
unsafe impl Sync for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a handle this owns, closed once.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Waits on Windows' two memory notifications in turn until `stopped` says so after `wake` is
/// signaled: `on_low` once when Low is signaled, then `on_high` once when High is, then Low
/// again. Both are level-triggered, so waiting on Low while it is still signaled would spin.
fn watch_memory(
    low: &Owned,
    high: &Owned,
    wake: &Owned,
    stopped: impl Fn() -> bool,
    mut on_low: impl FnMut(),
    mut on_high: impl FnMut(),
) {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};
    let mut low_now = false;
    while !stopped() {
        let watched = if low_now { high.0 } else { low.0 };
        // SAFETY: live handles the caller holds for the whole wait.
        let woke = unsafe { WaitForMultipleObjects(&[watched, wake.0], false, INFINITE) };
        if woke != WAIT_OBJECT_0 || stopped() {
            break;
        }
        low_now = !low_now;
        if low_now {
            on_low();
        } else {
            on_high();
        }
    }
}

/// Watches Windows' memory notifications on a thread of its own. Low, which Windows signals only
/// near exhaustion, trims at Critical; High again forgets what a busy owner missed. The earlier
/// level, Pressure, comes from [`memory_tight`] at each hide. The thread runs each owner's
/// trim, so a quit waits for it.
pub fn watch_pressure(core: &'static crate::core::Core) -> std::io::Result<()> {
    use windows::Win32::System::Memory::{
        CreateMemoryResourceNotification, HighMemoryResourceNotification,
        LowMemoryResourceNotification,
    };
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    // SAFETY: plain creations; each handle is owned by an `Owned` from here.
    let (low, high, wake) = unsafe {
        (
            Owned(CreateMemoryResourceNotification(
                LowMemoryResourceNotification,
            )?),
            Owned(CreateMemoryResourceNotification(
                HighMemoryResourceNotification,
            )?),
            Arc::new(Owned(CreateEventW(None, true, false, None)?)),
        )
    };
    core.threads.spawn(
        "flashrail-memory-pressure",
        crate::threads::Writes::Yes,
        move |stop| {
            let raised = wake.clone();
            stop.on_raise(move || {
                // SAFETY: the event is kept alive by this closure's own reference.
                let _ = unsafe { SetEvent(raised.0) };
            });
            watch_memory(
                &low,
                &high,
                &wake,
                || stop.requested(),
                || {
                    core.memory.set_low(true);
                    core.resources.last_trim.fetch_max(2, Ordering::SeqCst);
                    trim(core, Trim::Critical);
                },
                || {
                    core.memory.set_low(false);
                    core.resources.forget_pending();
                },
            );
        },
    )
}

/// Whether memory is tight enough for a Pressure trim: nine tenths of physical memory in use,
/// or under a tenth of the commit limit left.
pub fn memory_tight(load_percent: u32, commit_left: u64, commit_limit: u64) -> bool {
    load_percent >= 90 || commit_left.saturating_mul(10) < commit_limit
}

/// The launcher was put away: when memory is tight, a Pressure trim runs behind the hide, on
/// the blocking pool, held as the hide's work so the hide is done only once it has run. One
/// memory reading (the platform's, `GlobalMemoryStatusEx`) a hide; nothing at rest.
///
/// Once for each tight period: the hides after the first, while memory stays tight, trim
/// nothing (each summon would extract and decode every icon again for the next hide to drop
/// them). A hide that reads memory not tight, or Windows' High notification
/// ([`Registry::forget_pending`]), ends the period.
pub fn after_a_hide(core: &'static crate::core::Core) {
    let Some(status) = core.platform.memory_status() else {
        return;
    };
    struct CoreMemoryProbe(flashrail_index::platform::Reading);
    impl flashrail_index::platform::MemoryProbe for CoreMemoryProbe {
        fn read(&self) -> flashrail_index::platform::Reading {
            self.0
        }
    }
    let reading = flashrail_index::platform::Reading {
        total: status.total_bytes,
        available: status.available_bytes,
        load: Some(status.load_percent),
        commit: Some(flashrail_index::platform::Commit {
            limit: status.commit_limit,
            available: status.commit_left,
        }),
        level: None,
    };
    use flashrail_index::engine::memory::State;
    match core.memory.read(&CoreMemoryProbe(reading)) {
        State::Calm => {
            core.resources.last_trim.store(0, Ordering::SeqCst);
        }
        State::Pressure => {
            let prev = core.resources.last_trim.fetch_max(1, Ordering::SeqCst);
            if prev == 0 {
                let task = core
                    .threads
                    .handle()
                    .spawn_blocking(move || trim(core, Trim::Pressure));
                core.launcher.trimming(task.abort_handle());
            }
        }
        State::Critical => {
            let prev = core.resources.last_trim.fetch_max(2, Ordering::SeqCst);
            if prev < 2 {
                let task = core
                    .threads
                    .handle()
                    .spawn_blocking(move || trim(core, Trim::Critical));
                core.launcher.trimming(task.abort_handle());
            }
        }
    }
}

/// Bytes as megabytes with one decimal, the unit every readout line uses.
pub fn mb(bytes: usize) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

// ---- the allocator ------------------------------------------------------------------------------

static LIVE: AtomicUsize = AtomicUsize::new(0);
static BLOCKS: AtomicUsize = AtomicUsize::new(0);
static MADE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// The system allocator, counting what is live. The app and the memory tests install it with
/// `#[global_allocator]`. Each allocation costs three relaxed read-modify-writes and a load on
/// four statics every thread shares, and a `fetch_max` when it sets a new peak.
pub struct Counting;

// SAFETY: every call is passed to `System` unchanged; the counters only observe it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            grew(layout.size());
            BLOCKS.fetch_add(1, Ordering::Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            grew(layout.size());
            BLOCKS.fetch_add(1, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        BLOCKS.fetch_sub(1, Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            // Only the difference: the old block is gone once this returns, so the peak never
            // counts both.
            let old = layout.size();
            if new_size >= old {
                grew(new_size - old);
            } else {
                LIVE.fetch_sub(old - new_size, Ordering::Relaxed);
                MADE.fetch_add(1, Ordering::Relaxed);
            }
        }
        p
    }
}

/// An allocation of `size` bytes was made: counted, and the peak moved past it if it passes.
fn grew(size: usize) {
    let now = LIVE.fetch_add(size, Ordering::Relaxed) + size;
    MADE.fetch_add(1, Ordering::Relaxed);
    if now > PEAK.load(Ordering::Relaxed) {
        PEAK.fetch_max(now, Ordering::Relaxed);
    }
}

/// The most Rust has held live at once since the last [`reset_peak`].
pub fn peak() -> usize {
    PEAK.load(Ordering::Relaxed)
}

/// Starts the peak again from what is live now, for a test measuring one step's peak.
pub fn reset_peak() {
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
}

/// What Rust holds on the heap now, by [`Counting`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Live {
    pub bytes: usize,
    pub blocks: usize,
    /// Allocations made since the start, reallocations included: what a test counts to say
    /// nothing was allocated.
    pub made: usize,
}

/// What Rust holds live, or `None` where [`Counting`] is not the allocator: a counter that
/// reads zero would pass every budget, so a process that never counted says so.
pub fn live() -> Option<Live> {
    let made = MADE.load(Ordering::Relaxed);
    (made > 0).then(|| Live {
        bytes: LIVE.load(Ordering::Relaxed),
        blocks: BLOCKS.load(Ordering::Relaxed),
        made,
    })
}

// ---- the process ---------------------------------------------------------------------------------

/// The process's own figures, as Task Manager reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Process {
    /// Task Manager's "Memory": the pages only this process uses, in RAM now.
    pub private_working_set: usize,
    /// Committed private memory, resident or not: the leak signal.
    pub commit: usize,
    pub working_set: usize,
    pub kernel_handles: u32,
    pub gdi_objects: u32,
    pub user_objects: u32,
}

pub fn process() -> Process {
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetGuiResources, GetProcessHandleCount, GR_GDIOBJECTS, GR_USEROBJECTS,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
        ..Default::default()
    };
    let mut handles = 0u32;
    // SAFETY: the pseudo-handle needs no closing; both out-parameters are owned and sized.
    unsafe {
        let me = GetCurrentProcess();
        let _ = GetProcessMemoryInfo(
            me,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2 as *mut PROCESS_MEMORY_COUNTERS,
            counters.cb,
        );
        let _ = GetProcessHandleCount(me, &mut handles);
        Process {
            private_working_set: counters.PrivateWorkingSetSize,
            commit: counters.PrivateUsage,
            working_set: counters.WorkingSetSize,
            kernel_handles: handles,
            gdi_objects: GetGuiResources(me, GR_GDIOBJECTS),
            user_objects: GetGuiResources(me, GR_USEROBJECTS),
        }
    }
}

/// The private working set, split by what holds each page.
#[derive(Clone, Debug, Default)]
pub struct Resident {
    /// Pages of the heaps' own regions and of their large blocks.
    pub heap: usize,
    /// Pages of thread stacks (an allocation with a guard page in it), and how many stacks.
    pub stacks: usize,
    pub stack_count: usize,
    /// Each module's private pages (data it wrote, relocations), the largest first.
    pub images: Vec<(String, usize)>,
    pub mapped: usize,
    /// Every other private allocation: graphics drivers, DirectWrite, and anything that asks
    /// Windows for memory directly. The largest few by address.
    pub other: usize,
    pub others: Vec<(usize, usize)>,
    /// The process heap, the one every Rust allocation and `System` use: committed bytes and the
    /// bytes its busy blocks hold.
    pub process_heap: (usize, usize),
    /// The other heaps (the graphics driver's, DirectWrite's, COM's): how many, never walked.
    /// Their first segment's pages are counted as heap; any further segment's fall in `other`.
    pub other_heaps: usize,
    /// How many heaps were locked and walked: one.
    pub walked: usize,
    /// Every private page, by `QueryWorkingSet`: equal to the sum above.
    pub total: usize,
}

const PAGE: usize = 4096;

/// Walks the working set and the address space, and the process heap's blocks.
///
/// Only the process heap is locked and walked: `HeapLock` is undefined on a heap made with
/// `HEAP_NO_SERIALIZE`, and the other heaps are other libraries', whose flags cannot be asked.
/// Each of those is found by its handle (its first segment's base) and counted by its pages
/// alone, unlocked. While the process heap is locked every thread's next allocation waits, so
/// this runs off the UI thread, and only when asked.
pub fn resident() -> Resident {
    use std::collections::{BTreeMap, HashSet};
    use windows::Win32::System::Memory::{
        GetProcessHeap, GetProcessHeaps, HeapLock, HeapUnlock, HeapWalk, VirtualQuery,
        MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE, PAGE_GUARD,
        PROCESS_HEAP_ENTRY,
    };
    use windows::Win32::System::ProcessStatus::QueryWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;

    const HEAP_REGION: u16 = 0x1;
    const HEAP_BUSY: u16 = 0x4;
    let query = |at: usize| -> Option<MEMORY_BASIC_INFORMATION> {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: an owned out-parameter of the size given.
        let n = unsafe {
            VirtualQuery(
                Some(at as *const _),
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        (n != 0).then_some(info)
    };

    // The private pages, sorted: `QueryWorkingSet` lists every page, its low bits flags (bit 8
    // shared) and the rest its address.
    let mut words: Vec<usize> = vec![0; 1 << 16];
    loop {
        // SAFETY: the buffer is owned and its size in bytes is passed with it.
        let ok = unsafe {
            QueryWorkingSet(
                GetCurrentProcess(),
                words.as_mut_ptr() as *mut _,
                (words.len() * std::mem::size_of::<usize>()) as u32,
            )
        };
        let count = words[0];
        if ok.is_ok() && count < words.len() {
            words.truncate(count + 1);
            break;
        }
        words = vec![0; (count.max(words.len()) + 4096) * 2];
    }
    let mut pages: Vec<usize> = words[1..]
        .iter()
        .filter(|w| (*w >> 8) & 1 == 0)
        .map(|w| w & !(PAGE - 1))
        .collect();
    pages.sort_unstable();
    let resident_in = |from: usize, to: usize| -> usize {
        let a = pages.partition_point(|p| *p < from);
        let b = pages.partition_point(|p| *p < to);
        (b - a) * PAGE
    };

    // The process heap's allocations: its regions, and the separate allocation a large block
    // gets. The other heaps: the allocation each handle lies in.
    let mut heap_bases: HashSet<usize> = HashSet::new();
    let mut handles = vec![windows::Win32::Foundation::HANDLE::default(); 64];
    // SAFETY: the slice is owned; the count says how many it filled.
    let n = unsafe { GetProcessHeaps(&mut handles) } as usize;
    handles.truncate(n.min(64));
    // SAFETY: no arguments; the process's own heap, never closed.
    let process_heap = unsafe { GetProcessHeap() }.unwrap_or_default();
    let mut other_heaps = 0usize;
    for heap in handles.iter().filter(|heap| **heap != process_heap) {
        other_heaps += 1;
        if let Some(info) = query(heap.0 as usize) {
            heap_bases.insert(info.AllocationBase as usize);
        }
    }
    let (mut walked, mut walked_heap) = (0usize, (0usize, 0usize));
    // Nothing is allocated while the heap's lock is held: another thread holding it while it
    // waits on this one would never be answered. So the list of region starts has its room
    // made first, and a walk that fills it stops listing.
    let mut big: Vec<usize> = Vec::with_capacity(1 << 16);
    for heap in [process_heap].into_iter().filter(|heap| !heap.is_invalid()) {
        let (mut committed, mut busy) = (0usize, 0usize);
        // SAFETY: a heap this process owns; the walk's entry is owned and zeroed to start, and
        // the lock is released on every path below.
        unsafe {
            if HeapLock(heap).is_err() {
                continue;
            }
            let mut entry = PROCESS_HEAP_ENTRY::default();
            while HeapWalk(heap, &mut entry).is_ok() {
                let room = big.len() < big.capacity();
                if entry.wFlags & HEAP_REGION != 0 {
                    committed += entry.Anonymous.Region.dwCommittedSize as usize;
                    if room {
                        big.push(entry.lpData as usize);
                    }
                } else if entry.wFlags & HEAP_BUSY != 0 {
                    busy += entry.cbData as usize;
                    if entry.cbData as usize >= 64 * 1024 {
                        committed += entry.cbData as usize;
                        if room {
                            big.push(entry.lpData as usize);
                        }
                    }
                }
            }
            let _ = HeapUnlock(heap);
        }
        walked += 1;
        walked_heap = (committed, busy);
    }
    for at in big {
        if let Some(info) = query(at) {
            heap_bases.insert(info.AllocationBase as usize);
        }
    }

    // Every committed region, by the allocation it belongs to.
    struct Allocation {
        kind: u32,
        guard: bool,
        resident: usize,
    }
    let mut allocations: BTreeMap<usize, Allocation> = BTreeMap::new();
    let mut at = 0usize;
    while let Some(info) = query(at) {
        let base = info.BaseAddress as usize;
        let end = base + info.RegionSize;
        if info.State == MEM_COMMIT {
            let entry = allocations
                .entry(info.AllocationBase as usize)
                .or_insert(Allocation {
                    kind: info.Type.0,
                    guard: false,
                    resident: 0,
                });
            entry.guard |= info.Protect.0 & PAGE_GUARD.0 != 0;
            entry.resident += resident_in(base, end);
        }
        if end <= at {
            break;
        }
        at = end;
    }

    let mut out = Resident {
        process_heap: walked_heap,
        other_heaps,
        walked,
        total: pages.len() * PAGE,
        ..Default::default()
    };
    let mut images: BTreeMap<String, usize> = BTreeMap::new();
    for (base, allocation) in allocations {
        if allocation.resident == 0 {
            continue;
        }
        if allocation.kind == MEM_IMAGE.0 {
            *images.entry(module_name(base)).or_default() += allocation.resident;
        } else if allocation.kind == MEM_MAPPED.0 {
            out.mapped += allocation.resident;
        } else if allocation.kind == MEM_PRIVATE.0 && heap_bases.contains(&base) {
            out.heap += allocation.resident;
        } else if allocation.kind == MEM_PRIVATE.0 && allocation.guard {
            out.stacks += allocation.resident;
            out.stack_count += 1;
        } else {
            out.other += allocation.resident;
            out.others.push((base, allocation.resident));
        }
    }
    out.images = images.into_iter().collect();
    out.images.sort_by(|a, b| b.1.cmp(&a.1));
    out.others.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

/// The file name of the module loaded at `base`.
fn module_name(base: usize) -> String {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut name = [0u16; 260];
    // SAFETY: `base` is the allocation base of an image region, which is its module handle.
    let n = unsafe { GetModuleFileNameW(Some(HMODULE(base as *mut _)), &mut name) } as usize;
    let path = String::from_utf16_lossy(&name[..n]);
    match path.rsplit(['\\', '/']).next() {
        Some(file) if !file.is_empty() => file.to_string(),
        _ => format!("image at {base:#x}"),
    }
}

/// The readout's lines: the process, what Rust holds, the private pages by holder, and every
/// registered owner. The last line is `end`.
pub fn readout(registry: &Registry) -> Vec<String> {
    let p = process();
    let r = resident();
    let mut lines = vec![format!(
        "private working set {}, commit {}, working set {}; handles {} kernel, {} GDI, {} USER",
        mb(p.private_working_set),
        mb(p.commit),
        mb(p.working_set),
        p.kernel_handles,
        p.gdi_objects,
        p.user_objects
    )];
    lines.push(match live() {
        Some(live) => format!(
            "rust heap {} live in {} blocks ({} made since the start)",
            mb(live.bytes),
            live.blocks,
            live.made
        ),
        None => "rust heap not counted (the counting allocator is not installed)".to_string(),
    });
    lines.push(format!(
        "process heap {} committed, {} busy; {} other heaps, not walked, their first segments \
         counted as heap",
        mb(r.process_heap.0),
        mb(r.process_heap.1),
        r.other_heaps
    ));
    lines.push(format!(
        "private pages {}: heap {}, stacks {} ({}), modules {}, mapped {}, other {}",
        mb(r.total),
        mb(r.heap),
        mb(r.stacks),
        r.stack_count,
        mb(r.images.iter().map(|i| i.1).sum()),
        mb(r.mapped),
        mb(r.other)
    ));
    let modules: Vec<String> = r
        .images
        .iter()
        .take(12)
        .map(|(name, bytes)| format!("{name} {}", mb(*bytes)))
        .collect();
    lines.push(format!("modules' own pages: {}", modules.join(", ")));
    let others: Vec<String> = r
        .others
        .iter()
        .take(12)
        .map(|(base, bytes)| format!("{base:#x} {}", mb(*bytes)))
        .collect();
    lines.push(format!(
        "other private allocations, largest: {}",
        others.join(", ")
    ));
    for (name, bytes) in registry.owners() {
        lines.push(format!("owner {name} {}", mb(bytes)));
    }
    lines.push("end".to_string());
    lines
}

/// Writes the readout to the log, each line starting `memory:`.
pub fn say_readout(registry: &Registry) {
    for line in readout(registry) {
        crate::say!("memory: {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    struct Owner {
        name: &'static str,
        bytes: AtomicUsize,
        busy: AtomicBool,
        asked: Mutex<Vec<Trim>>,
    }

    impl Owner {
        fn new(name: &'static str, bytes: usize) -> Arc<Owner> {
            Arc::new(Owner {
                name,
                bytes: AtomicUsize::new(bytes),
                busy: AtomicBool::new(false),
                asked: Mutex::new(Vec::new()),
            })
        }
    }

    impl Resource for Owner {
        fn name(&self) -> &'static str {
            self.name
        }
        fn bytes(&self) -> usize {
            self.bytes.load(Ordering::SeqCst)
        }
        fn trim(&self, level: Trim) -> Trimmed {
            self.asked.lock().unwrap().push(level);
            if self.busy.load(Ordering::SeqCst) {
                return Trimmed::Busy;
            }
            Trimmed::Freed(self.bytes.swap(0, Ordering::SeqCst))
        }
    }

    /// The owners are listed largest first, and a trim reaches each one.
    #[test]
    fn owners_are_listed_largest_first_and_each_is_trimmed() {
        let registry = Registry::default();
        let (small, large) = (Owner::new("small", 10), Owner::new("large", 1000));
        registry.register(small.clone());
        registry.register(large.clone());
        assert_eq!(registry.owners(), vec![("large", 1000), ("small", 10)]);
        assert_eq!(registry.total(), 1010);
        assert_eq!(
            registry.trim(Trim::Hidden),
            vec![("small", 10), ("large", 1000)]
        );
        assert_eq!(registry.total(), 0);
    }

    /// A busy owner is asked again at the highest level it missed, and only until it answers.
    #[test]
    fn a_busy_owner_is_asked_again_at_the_highest_level_it_missed() {
        let registry = Registry::default();
        let owner = Owner::new("busy", 50);
        registry.register(owner.clone());
        owner.busy.store(true, Ordering::SeqCst);
        assert!(registry.trim(Trim::Pressure).is_empty());
        assert!(registry.trim(Trim::Hidden).is_empty());
        assert_eq!(registry.pending(), 1);
        owner.busy.store(false, Ordering::SeqCst);
        assert_eq!(registry.retry(), vec![("busy", 50)]);
        assert_eq!(registry.pending(), 0);
        assert!(registry.retry().is_empty());
        assert_eq!(
            *owner.asked.lock().unwrap(),
            vec![Trim::Pressure, Trim::Hidden, Trim::Pressure]
        );
    }

    /// An owner busy for its first three asks is asked again after 2, 4 and 8 s of a paused
    /// clock and lets go at the fourth ask, and the retry then ends.
    #[test]
    fn a_busy_owner_is_asked_again_until_it_answers() {
        struct Stubborn {
            asked: AtomicUsize,
        }
        impl Resource for Stubborn {
            fn name(&self) -> &'static str {
                "stubborn"
            }
            fn bytes(&self) -> usize {
                0
            }
            fn trim(&self, _level: Trim) -> Trimmed {
                if self.asked.fetch_add(1, Ordering::SeqCst) < 3 {
                    Trimmed::Busy
                } else {
                    Trimmed::Freed(70)
                }
            }
        }
        let registry: &'static Registry = Box::leak(Box::default());
        let owner = Arc::new(Stubborn {
            asked: AtomicUsize::new(0),
        });
        registry.register(owner.clone());
        assert!(registry.trim(Trim::Pressure).is_empty());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("a runtime");
        let (asks, took) = runtime.block_on(async {
            let began = tokio::time::Instant::now();
            let asks = retry_busy(registry).await;
            (asks, began.elapsed())
        });
        assert_eq!(owner.asked.load(Ordering::SeqCst), 4, "asked in all");
        assert_eq!(asks, 3, "asks again before it answered");
        assert_eq!(registry.pending(), 0);
        assert_eq!(took, std::time::Duration::from_secs(2 + 4 + 8));
    }

    /// A trim that finds an owner busy while a round of retries is ending, after its last look
    /// and before it clears its mark, is still retried: the round looks again once the mark is
    /// clear, and asks the owner at its next wait.
    #[test]
    fn a_busy_owner_found_as_a_round_ends_is_still_retried() {
        struct Once {
            asked: AtomicUsize,
        }
        impl Resource for Once {
            fn name(&self) -> &'static str {
                "once"
            }
            fn bytes(&self) -> usize {
                0
            }
            fn trim(&self, _level: Trim) -> Trimmed {
                if self.asked.fetch_add(1, Ordering::SeqCst) == 0 {
                    Trimmed::Busy
                } else {
                    Trimmed::Freed(5)
                }
            }
        }
        let registry: &'static Registry = Box::leak(Box::default());
        let late = Arc::new(Once {
            asked: AtomicUsize::new(0),
        });
        // A round is running: the mark is up, so a trim's `retry_soon` would start nothing.
        registry.retrying.store(true, Ordering::SeqCst);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("a runtime");
        let mut between = 0;
        runtime.block_on(keep_retrying(registry, || {
            between += 1;
            // The round has nothing pending and is about to clear its mark: an owner that
            // registered now is asked, busy, by a trim on another thread.
            if between == 1 {
                registry.register(late.clone());
                assert!(registry.trim(Trim::Pressure).is_empty());
            }
        }));
        assert_eq!(
            between, 2,
            "the round did not look again after clearing its mark"
        );
        assert_eq!(
            late.asked.load(Ordering::SeqCst),
            2,
            "the owner was never asked again"
        );
        assert_eq!(registry.pending(), 0);
        assert!(
            !registry.retrying.load(Ordering::SeqCst),
            "the round left its mark up"
        );
    }

    /// Memory recovering tells every owner so, and an ask of a retry that was on its way at the
    /// recovery, which may reach the owner after it was told, is followed by the word again.
    #[test]
    fn memory_recovering_tells_every_owner_and_a_retry_in_flight_tells_its_owner_again() {
        struct Told {
            over: AtomicUsize,
            registry: std::sync::OnceLock<&'static Registry>,
            recovers: AtomicBool,
        }
        impl Resource for Told {
            fn name(&self) -> &'static str {
                "told"
            }
            fn bytes(&self) -> usize {
                0
            }
            fn trim(&self, _level: Trim) -> Trimmed {
                // High arrives while this ask is on its way.
                if self.recovers.swap(false, Ordering::SeqCst) {
                    self.registry.get().expect("the registry").forget_pending();
                }
                Trimmed::Busy
            }
            fn pressure_over(&self) {
                self.over.fetch_add(1, Ordering::SeqCst);
            }
        }
        let registry: &'static Registry = Box::leak(Box::default());
        let owner = Arc::new(Told {
            over: AtomicUsize::new(0),
            registry: std::sync::OnceLock::new(),
            recovers: AtomicBool::new(false),
        });
        let _ = owner.registry.set(registry);
        registry.register(owner.clone());
        registry.forget_pending();
        assert_eq!(
            owner.over.load(Ordering::SeqCst),
            1,
            "memory recovering told nobody"
        );
        assert!(registry.trim(Trim::Pressure).is_empty());
        assert_eq!(registry.pending(), 1);
        owner.recovers.store(true, Ordering::SeqCst);
        registry.retry();
        assert_eq!(
            owner.over.load(Ordering::SeqCst),
            3,
            "an ask that reached the owner after the recovery was not followed by the word"
        );
        assert_eq!(
            registry.pending(),
            0,
            "a busy answer after the recovery is asked for again"
        );
    }

    /// A summon forgets the rest's trims a busy owner missed and keeps one for low memory; memory
    /// high again forgets that one too.
    #[test]
    fn a_summon_and_the_end_of_low_memory_forget_what_a_busy_owner_missed() {
        let registry = Registry::default();
        let owner = Owner::new("busy", 50);
        registry.register(owner.clone());
        owner.busy.store(true, Ordering::SeqCst);
        registry.trim(Trim::Background);
        registry.forget_pending_below(Trim::Pressure);
        assert_eq!(registry.pending(), 0, "a summon kept a rest's trim");
        registry.trim(Trim::Pressure);
        registry.forget_pending_below(Trim::Pressure);
        assert_eq!(
            registry.pending(),
            1,
            "a summon forgot a trim for low memory"
        );
        registry.forget_pending();
        assert_eq!(registry.pending(), 0);
    }

    /// An owner's trim runs with the registry's lock let go: while one is held inside it, another
    /// thread registers and reads the owners at once.
    #[test]
    fn no_owner_is_trimmed_under_the_registrys_lock() {
        struct Held {
            inside: std::sync::mpsc::Sender<()>,
            go: Mutex<std::sync::mpsc::Receiver<()>>,
        }
        impl Resource for Held {
            fn name(&self) -> &'static str {
                "held"
            }
            fn bytes(&self) -> usize {
                1
            }
            fn trim(&self, _level: Trim) -> Trimmed {
                let _ = self.inside.send(());
                // Held until the case lets it go, after the other thread's answer; the 60 s,
                // past that answer's 20 s, only turns a registration that waits on this trim
                // into a failure rather than a hang.
                let _ = self
                    .go
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(60));
                Trimmed::Freed(1)
            }
        }
        let registry: &'static Registry = Box::leak(Box::default());
        let (inside, entered) = std::sync::mpsc::channel();
        let (release, go) = std::sync::mpsc::channel();
        registry.register(Arc::new(Held {
            inside,
            go: Mutex::new(go),
        }));
        let trimming = std::thread::spawn(move || registry.trim(Trim::Pressure));
        entered
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the trim reached the owner");
        let (done, answered) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            registry.register(Owner::new("another", 5));
            let _ = done.send(registry.owners().len());
        });
        let owners = answered.recv_timeout(std::time::Duration::from_secs(20));
        let _ = release.send(());
        assert_eq!(
            owners,
            Ok(2),
            "registering waited on an owner's trim: the lock is held across it"
        );
        assert_eq!(trimming.join().expect("the trim"), vec![("held", 1)]);
    }

    /// The brain's row icons are kept at every level, Critical too, and a row's icon still
    /// answers the next summon's peek after it; the file index keeps everything at every level.
    #[test]
    fn the_row_icons_and_the_file_index_are_kept_at_every_level() {
        let icons: &'static crate::icons::Icons =
            Box::leak(Box::new(crate::icons::Icons::new(None)));
        for n in 0..20 {
            icons.remember(&format!(r"C:\apps\app-{n}.exe"), &"A".repeat(4000));
        }
        let owner = RowIcons(icons);
        let held = owner.bytes();
        assert!(held >= 20 * 4000, "{held}");
        let memory = Arc::new(flashrail_index::engine::memory::MemoryState::new(
            flashrail_index::engine::memory::Rules::Windows,
        ));
        let index: &'static crate::file_index::FileIndex = Box::leak(Box::new(
            crate::file_index::FileIndex::new(std::env::temp_dir(), memory, true),
        ));
        let file_index = FileIndex(index);
        for level in [
            Trim::Hidden,
            Trim::Background,
            Trim::Pressure,
            Trim::Critical,
        ] {
            assert!(!owner.acts_at(level), "the row icons act at {level:?}");
            let trimmed = owner.trim(level);
            assert_eq!(
                owner.bytes(),
                held,
                "the brain's row icons were let go at {level:?}"
            );
            assert_eq!(trimmed, Trimmed::Freed(0));
            assert_eq!(
                file_index.acts_at(level),
                matches!(level, Trim::Pressure | Trim::Critical)
            );
            assert_eq!(file_index.trim(level), Trimmed::Freed(0));
        }
        assert!(
            icons.peek(r"C:\apps\app-7.exe").is_some(),
            "a row's icon kept through Critical did not answer the next summon's peek"
        );
    }

    /// Low trims once and not again until High has come and gone; each High forgets once; the
    /// stop ends the watch. Driven through real events of the case's own, set and reset as
    /// Windows sets and resets its two notifications.
    #[test]
    fn the_memory_watch_trims_once_a_low_and_ends_on_its_stop() {
        use std::sync::atomic::AtomicBool;
        use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};
        // SAFETY: plain creations, each owned from here.
        let event = || {
            Arc::new(Owned(
                unsafe { CreateEventW(None, true, false, None) }.expect("an event"),
            ))
        };
        let (low, high, wake) = (event(), event(), event());
        let (lows, highs) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let stop = Arc::new(AtomicBool::new(false));
        let watching = {
            let (low, high, wake) = (low.clone(), high.clone(), wake.clone());
            let (lows, highs, stop) = (lows.clone(), highs.clone(), stop.clone());
            std::thread::spawn(move || {
                watch_memory(
                    &low,
                    &high,
                    &wake,
                    || stop.load(Ordering::SeqCst),
                    || {
                        lows.fetch_add(1, Ordering::SeqCst);
                    },
                    || {
                        highs.fetch_add(1, Ordering::SeqCst);
                    },
                )
            })
        };
        let until = |count: &AtomicUsize, n: usize, what: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while count.load(Ordering::SeqCst) != n {
                assert!(std::time::Instant::now() < deadline, "never: {what}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let settle = || std::thread::sleep(std::time::Duration::from_millis(200));
        // SAFETY: live events this case owns.
        unsafe {
            SetEvent(low.0).expect("set");
            until(&lows, 1, "the first Low trims");
            settle();
            assert_eq!(
                lows.load(Ordering::SeqCst),
                1,
                "a Low still signaled trimmed again"
            );
            ResetEvent(low.0).expect("reset");
            SetEvent(high.0).expect("set");
            until(&highs, 1, "High forgets what was missed");
            settle();
            assert_eq!(
                highs.load(Ordering::SeqCst),
                1,
                "a High still signaled forgot again"
            );
            ResetEvent(high.0).expect("reset");
            SetEvent(low.0).expect("set");
            until(&lows, 2, "a second Low after a High trims again");
            stop.store(true, Ordering::SeqCst);
            SetEvent(wake.0).expect("set");
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !watching.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "the stop did not end the watch"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Pressure is asked for at nine tenths of physical memory or under a tenth of the commit
    /// limit left, and not short of either.
    #[test]
    fn memory_is_tight_at_nine_tenths_or_a_tenth_of_commit_left() {
        assert!(memory_tight(90, 50, 100));
        assert!(memory_tight(10, 9, 100));
        assert!(!memory_tight(89, 10, 100));
    }

    /// The readout locks and walks the process heap alone: a heap made with
    /// `HEAP_NO_SERIALIZE`, which `HeapLock` is undefined on, is counted, never walked.
    #[test]
    fn the_readout_walks_only_the_process_heap() {
        use windows::Win32::System::Memory::{HeapCreate, HeapDestroy, HEAP_NO_SERIALIZE};
        // SAFETY: a heap of this case's own, destroyed below and used by nothing else.
        let unserialized = unsafe { HeapCreate(HEAP_NO_SERIALIZE, 0, 0) }.expect("a heap");
        let r = resident();
        // SAFETY: the heap made above, destroyed once.
        let _ = unsafe { HeapDestroy(unserialized) };
        assert_eq!(r.walked, 1, "walked heaps: {r:?}");
        assert!(
            r.other_heaps >= 1,
            "the case's own heap was not counted: {r:?}"
        );
    }

    /// The process's own figures read something, so a budget over them cannot pass on zero.
    #[test]
    fn the_process_figures_are_read() {
        let p = process();
        assert!(
            p.private_working_set > 0 && p.commit >= p.private_working_set / 2,
            "{p:?}"
        );
        assert!(p.kernel_handles > 0, "{p:?}");
    }
}
