//! What the brain may hold, counted by the allocator rather than guessed: the file index's bytes
//! per entry and its load's peak, the registry's word against the allocator's, twenty summons
//! and hides back to where they began, and a rest that schedules nothing after its last trim.
//!
//! Its own binary because it installs a counting `#[global_allocator]`, which is per binary.
//! The cases share one process-wide counter, so they run one at a time behind `ONE_AT_A_TIME`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_core::catalog::Catalog;
use flashrail_core::resources::{self, Trim};
use flashrail_core::threads::Stop;

#[global_allocator]
static COUNTING: resources::Counting = resources::Counting;

/// Kernel handles by type, threads by where they began: the census the real-window suite's
/// cycle gates read too.
#[path = "census/handles.rs"]
mod census;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner())
}

fn live() -> usize {
    resources::live().expect("the counting allocator is installed, so live bytes are counted").bytes
}

/// A tree shaped like the phone backup that was three quarters of a real home folder's index:
/// many folders of hashed, extensionless 40-character names.
fn hashed_tree(root: &Path, folders: usize, each: usize) {
    for f in 0..folders {
        let folder = root
            .join("Phone Backups")
            .join("a backup with a long folder name 2026-08-21")
            .join("00008110-001A2D3E4F567890")
            .join(format!("{f:02x}"));
        std::fs::create_dir_all(&folder).expect("a folder");
        for n in 0..each {
            let name = format!("{f:02x}{:038x}", n as u128 * 0x9e37_79b9_7f4a_7c15);
            std::fs::write(folder.join(name), b"").expect("a file");
        }
    }
}

/// The file index holds a folder's path once, so each entry costs its name, its slot and its
/// letters: under 90 bytes each on the phone backup's shape, by the allocator's count and by the
/// index's own, where whole paths took about 168. And the registry's count of it is the
/// allocator's within 2 %, beside what a walk of an empty folder leaves held, measured first.
#[test]
fn the_file_index_costs_its_names_not_its_paths() {
    let _one = one_at_a_time();
    // What a walk itself leaves behind, whatever it found: the slack the comparison allows.
    let empty = tempfile::tempdir().expect("a temp folder");
    let before = live();
    let nothing = Catalog::build(&[empty.path().to_path_buf()], &Stop::default());
    let residue = live().saturating_sub(before).saturating_sub(nothing.bytes());
    drop(nothing);

    let dir = tempfile::tempdir().expect("a temp folder");
    hashed_tree(dir.path(), 64, 1000);

    let before = live();
    let index = Catalog::build(&[dir.path().to_path_buf()], &Stop::default());
    let grew = live().saturating_sub(before);
    let entries = index.len();
    assert!(entries >= 64 * 1000, "{entries} entries");
    let said = index.bytes();
    assert!(residue * 20 < said, "the walk's own residue {residue} is not small beside {said}");

    assert!(said / entries <= 90, "{} bytes an entry by the index ({said} for {entries})", said / entries);
    assert!(grew / entries <= 90, "{} bytes an entry by the allocator ({grew} for {entries})", grew / entries);
    assert!(
        grew + said / 50 >= said && grew <= said + said / 50 + residue,
        "the index says it holds {said} bytes; the allocator saw {grew} more held after the build \
         (a walk of nothing leaves {residue})"
    );
}

/// Reading the saved index back holds it once: the peak over the read is the index it gives
/// back plus a small margin, never the file and a copy of it beside the index.
#[test]
fn reading_the_saved_index_holds_it_once() {
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().expect("a temp folder");
    hashed_tree(dir.path(), 16, 200);
    let roots = [dir.path().to_path_buf()];
    let file = dir.path().join("file-index.bin");
    Catalog::build(&roots, &Stop::default()).save(&file).expect("saves");

    let before = live();
    resources::reset_peak();
    let back = Catalog::load(&file, &roots).expect("reads back");
    let peak = resources::peak().saturating_sub(before);
    let held = back.bytes();
    assert!(
        peak <= held + held / 4 + 64 * 1024,
        "reading the index peaked {peak} bytes above where it began, for an index of {held}"
    );
}

/// A block grown by `realloc` counts at the peak once, at its new size, not beside its old one.
#[test]
fn a_grown_block_counts_once_at_the_peak() {
    let _one = one_at_a_time();
    const MB4: usize = 4 << 20;
    let mut block: Vec<u8> = Vec::with_capacity(MB4);
    let before = live();
    resources::reset_peak();
    block.reserve_exact(2 * MB4);
    let peak = resources::peak().saturating_sub(before);
    assert!(block.capacity() >= 2 * MB4);
    assert!(
        peak <= MB4 + MB4 / 8,
        "growing 4 MB to 8 MB moved the peak {peak} bytes past where it began"
    );
}

/// A busy owner is never lost, and a trim's freed bytes come off what the registry counts.
#[test]
fn a_trim_comes_off_the_registrys_count() {
    let _one = one_at_a_time();
    struct Pool(Mutex<Vec<u8>>);
    impl resources::Resource for Pool {
        fn name(&self) -> &'static str {
            "a pool"
        }
        fn bytes(&self) -> usize {
            self.0.try_lock().map_or(0, |v| v.capacity())
        }
        fn trim(&self, level: Trim) -> resources::Trimmed {
            if level < Trim::Background {
                return resources::Trimmed::Freed(0);
            }
            match self.0.try_lock() {
                Ok(mut held) => {
                    let freed = held.capacity();
                    *held = Vec::new();
                    resources::Trimmed::Freed(freed)
                }
                Err(_) => resources::Trimmed::Busy,
            }
        }
    }
    let registry = resources::Registry::default();
    // Large beside what an earlier case's brain may still allocate behind it as this one runs.
    const HELD: usize = 16 << 20;
    let pool = Arc::new(Pool(Mutex::new(vec![7u8; HELD])));
    registry.register(pool.clone());
    let before = live();
    assert_eq!(registry.trim(Trim::Hidden), vec![("a pool", 0)]);
    assert_eq!(registry.total(), HELD);
    assert_eq!(registry.trim(Trim::Background), vec![("a pool", HELD)]);
    assert_eq!(registry.total(), 0);
    let freed = before.saturating_sub(live());
    assert!(freed >= HELD - HELD / 16, "the allocator saw {freed} of {HELD} bytes let go");
}

/// The private pages split by holder add up to the private pages Windows lists, and the split
/// finds this thread's stack and the test binary's own module.
///
/// Here rather than beside `resources::resident`, because it reads the whole process: the
/// working set's listing and the address walk are two moments, and in the library's suite
/// another case's thread commits or frees heap between them (204,697,600 of 221,478,912 bytes
/// split, 92 %, in one run of three, where alone it passed 50 of 50). Every case in this binary
/// runs one at a time, so what moves between the two moments is this case's own.
#[test]
fn the_private_pages_split_by_holder_add_up() {
    let _one = one_at_a_time();
    let r = resources::resident();
    let parts =
        r.heap + r.stacks + r.images.iter().map(|i| i.1).sum::<usize>() + r.mapped + r.other;
    assert!(r.total > 0, "QueryWorkingSet listed no private page");
    // The walk's own reading may free a page between the two moments, so the parts may fall a
    // little short; never over, which a page counted twice would be.
    assert!(
        parts <= r.total && parts * 100 >= r.total * 95,
        "{parts} of {r:?}"
    );
    assert!(r.stack_count >= 1 && r.stacks > 0, "{r:?}");
    assert!(r.heap > 0, "no heap page was found: {r:?}");
    assert!(
        r.process_heap.1 > 0,
        "the process heap's busy blocks: {r:?}"
    );
}

/// The rest a hide begins, run under a paused clock for a day: each trim once, at its time, and
/// the task over after the last, so a launcher left hidden for a day wakes for these twice. With
/// a view of Flashrail's on screen, nothing is trimmed.
#[test]
fn a_rest_schedules_nothing_after_its_last_trim() {
    let _one = one_at_a_time();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime");
    let fired: Arc<Mutex<Vec<(Duration, Trim)>>> = Arc::default();
    let seen = fired.clone();
    let (over, on_screen) = runtime.block_on(async move {
        let began = tokio::time::Instant::now();
        let task = tokio::spawn(resources::rest(
            resources::rest_schedule().to_vec(),
            || false,
            move |level| seen.lock().unwrap().push((began.elapsed(), level)),
        ));
        let shown: Arc<Mutex<Vec<Trim>>> = Arc::default();
        let kept = shown.clone();
        let looked_at = tokio::spawn(resources::rest(
            resources::rest_schedule().to_vec(),
            || true,
            move |level| kept.lock().unwrap().push(level),
        ));
        tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        let on_screen = shown.lock().unwrap().clone();
        (task.is_finished() && looked_at.is_finished(), on_screen)
    });
    assert_eq!(
        *fired.lock().unwrap(),
        vec![
            (resources::HIDDEN_AFTER, Trim::Hidden),
            (resources::BACKGROUND_AFTER, Trim::Background)
        ]
    );
    assert!(over, "the rest still waits a day after the hide");
    assert!(on_screen.is_empty(), "trimmed with a view on screen: {on_screen:?}");
}

/// A core on fakes in `data`, with its fake shell and platform.
fn core_with(
    data: &Path,
) -> (
    &'static flashrail_core::core::Core,
    Arc<flashrail_core::presenter::FakeShell>,
    Arc<flashrail_core::platform::FakePlatform>,
) {
    use flashrail_core::core::{Config, Core};
    use flashrail_core::paths::{Install, Paths};
    let paths = Paths::new(
        data.to_path_buf(),
        Install::Development,
        data,
        &flashrail_core::paths::workspace_root(),
    );
    let shell = Arc::new(flashrail_core::presenter::FakeShell::new());
    let platform = Arc::new(flashrail_core::platform::FakePlatform::new());
    let core = Core::build(
        Config { paths, startup: Arc::new(flashrail_core::startup::FakeStartup::new()) },
        shell.clone(),
        platform.clone(),
    )
    .expect("a core builds on the fakes");
    (core, shell, platform)
}

fn core_in(data: &Path) -> &'static flashrail_core::core::Core {
    core_with(data).0
}

/// Waits for everything the last hide started behind it to end: the icon cache's write, the
/// views' release (its timer and the release itself), and a Pressure trim when memory was tight.
fn settle(core: &'static flashrail_core::core::Core) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !core.launcher.behind_the_hide_done() {
        assert!(Instant::now() < deadline, "what a hide started was not done in 10 s");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// An owner that acts at `Hidden` and counts each trim at Pressure it is asked for, once it has
/// taken `slow` over it.
#[derive(Default)]
struct Counted {
    pressed: std::sync::atomic::AtomicUsize,
    slow: Duration,
}

impl resources::Resource for Counted {
    fn name(&self) -> &'static str {
        "counted"
    }
    fn bytes(&self) -> usize {
        0
    }
    fn trim(&self, level: Trim) -> resources::Trimmed {
        if level == Trim::Pressure {
            std::thread::sleep(self.slow);
            self.pressed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        resources::Trimmed::Freed(0)
    }
    fn acts_at(&self, _: Trim) -> bool {
        true
    }
}

/// A hide reads the machine's memory once, through the platform: tight, it runs one trim at
/// Pressure behind it, and the hide's work is done only once that trim has run; not tight, or
/// unread, none.
#[test]
fn a_hide_trims_at_pressure_only_while_memory_is_tight() {
    use flashrail_core::platform::MemoryStatus;
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().expect("a temp folder");
    let (core, _shell, platform) = core_with(dir.path());
    core.launcher.set_release_after(Duration::from_millis(10));
    // A trim that takes longer than the release's timer, so a hide said done before its trim
    // has run is seen.
    let counted = Arc::new(Counted {
        slow: Duration::from_millis(300),
        ..Counted::default()
    });
    core.resources.register(counted.clone());
    let pressed = || counted.pressed.load(std::sync::atomic::Ordering::SeqCst);
    let hide = || {
        flashrail_core::summon::show(core);
        flashrail_core::summon::put_away(core);
        settle(core);
    };
    hide();
    assert_eq!(pressed(), 0, "a hide with memory easy trimmed at Pressure");
    platform.set_memory(Some(MemoryStatus::TIGHT));
    hide();
    assert_eq!(pressed(), 1, "a hide with memory tight did not trim at Pressure once");
    platform.set_memory(None);
    hide();
    assert_eq!(pressed(), 1, "a hide with memory unread trimmed");
    core.shutdown();
}

/// A tight period is trimmed once, at its first hide: the hides after it, while memory stays
/// tight, trim nothing. A hide that reads memory easy ends the period, and so does Windows'
/// High notification; the next tight hide trims again.
#[test]
fn a_tight_period_is_trimmed_once() {
    use flashrail_core::platform::MemoryStatus;
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().expect("a temp folder");
    let (core, _shell, platform) = core_with(dir.path());
    core.launcher.set_release_after(Duration::from_millis(10));
    let counted = Arc::new(Counted::default());
    core.resources.register(counted.clone());
    let pressed = || counted.pressed.load(std::sync::atomic::Ordering::SeqCst);
    let hide = || {
        flashrail_core::summon::show(core);
        flashrail_core::summon::put_away(core);
        settle(core);
    };
    platform.set_memory(Some(MemoryStatus::TIGHT));
    hide();
    assert_eq!(pressed(), 1, "the first hide of a tight period did not trim");
    hide();
    hide();
    assert_eq!(pressed(), 1, "a later hide of the same tight period trimmed again");
    platform.set_memory(Some(MemoryStatus::EASY));
    hide();
    assert_eq!(pressed(), 1, "a hide with memory easy trimmed");
    platform.set_memory(Some(MemoryStatus::TIGHT));
    hide();
    assert_eq!(pressed(), 2, "a tight hide after an easy one did not trim");
    hide();
    assert_eq!(pressed(), 2);
    core.resources.forget_pending();
    hide();
    assert_eq!(pressed(), 3, "a tight hide after Windows' High did not trim");
    core.shutdown();
}

/// One reading of the cycle gate, taken at rest.
#[derive(Clone, Debug)]
struct Reading {
    /// The summon it was read after.
    cycle: u32,
    bytes: usize,
    /// Kernel handles by type, thread handles by where their threads began.
    by_type: std::collections::BTreeMap<String, usize>,
    /// The process's threads, each as [`census::Thread::said`] says it.
    threads: Vec<String>,
}

impl Reading {
    /// The reading written as lines into `into`, a buffer made before the first reading and
    /// large enough that writing never grows it, so what an earlier reading keeps never moves
    /// the live bytes a later one reads: `type <name> <count>` and `thread <said>`.
    fn written(cycle: u32, bytes: usize, mut into: String) -> String {
        use std::fmt::Write;
        let room = into.capacity();
        let _ = writeln!(into, "cycle {cycle} {bytes}");
        for (kind, count) in census::by_type() {
            let _ = writeln!(into, "type {kind}={count}");
        }
        for thread in census::listed() {
            let _ = writeln!(into, "thread {}", thread.said());
        }
        assert_eq!(into.capacity(), room, "a reading outgrew the buffer made for it");
        into
    }

    /// A reading back out of [`Reading::written`]'s lines.
    fn read(text: &str) -> Reading {
        let mut reading = Reading {
            cycle: 0,
            bytes: 0,
            by_type: std::collections::BTreeMap::new(),
            threads: Vec::new(),
        };
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("cycle ") {
                let (cycle, bytes) = rest.split_once(' ').expect("a cycle line");
                reading.cycle = cycle.parse().expect("a cycle");
                reading.bytes = bytes.parse().expect("bytes");
            } else if let Some(rest) = line.strip_prefix("type ") {
                let (kind, count) = rest.rsplit_once('=').expect("a type line");
                reading.by_type.insert(kind.to_string(), count.parse().expect("a count"));
            } else if let Some(said) = line.strip_prefix("thread ") {
                reading.threads.push(said.to_string());
            }
        }
        reading
    }
}

/// What is in `after` and not in `before`, and the reverse, counted as multisets.
fn came_and_went(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let mut left: Vec<&String> = before.iter().collect();
    let mut came = Vec::new();
    for one in after {
        match left.iter().position(|was| *was == one) {
            Some(at) => {
                left.remove(at);
            }
            None => came.push(one.clone()),
        }
    }
    (came, left.into_iter().cloned().collect())
}

/// The core cycle gate's verdict over `readings` (the first is the baseline): every reading and
/// what moved, then each check that failed. Live bytes rise by no more than 512 in all; every
/// type of kernel handle is held exactly as often at the last reading as at the first, the
/// handles of threads Flashrail did not start counted by where each began; and the threads are
/// the same threads, by id and by where each began.
///
/// No type may fall either: a fall beside a rise of another kind's is how a total hid a leak
/// (L1PASSB M7). The one thing attributed is the Windows thread pool, whose workers begin at
/// `pool` ([`census::pool_worker_place`]): they come and go on the pool's clock, and the pool
/// holds a handle to each worker it keeps and one Event with it (read in this binary
/// 2026-11-24: a reading at the fourteenth summon held one handle of a pool worker and one
/// Event fewer, both back by the twentieth, every other type level). So pool workers may come
/// and go, and the Events may move by exactly as many as the handles of pool workers do: an
/// Event kept while a pool worker ends is still one too many.
fn judged(readings: &[Reading], pool: &str) -> (String, Vec<String>) {
    let mut report = String::new();
    let mut failed = Vec::new();
    let (Some(first), Some(last)) = (readings.first(), readings.last()) else {
        return ("no readings".to_string(), vec!["no readings".to_string()]);
    };
    for one in readings {
        report.push_str(&format!(
            "after summon {}: {} live bytes, kernel handles {:?}\n",
            one.cycle, one.bytes, one.by_type
        ));
    }
    let series: Vec<usize> = readings.iter().map(|one| one.bytes).collect();
    if series.iter().any(|bytes| *bytes > first.bytes + 512) {
        failed.push(format!("live bytes rose past 512: {series:?}"));
    }
    let held = |reading: &Reading, kind: &str| reading.by_type.get(kind).copied().unwrap_or(0);
    let workers = census::outside_at(pool);
    let kinds: std::collections::BTreeSet<&String> =
        first.by_type.keys().chain(last.by_type.keys()).collect();
    let moved: Vec<String> = kinds
        .into_iter()
        .filter(|kind| **kind != workers && kind.as_str() != "Event")
        .filter_map(|kind| {
            let (was, is) = (held(first, kind), held(last, kind));
            (was != is).then(|| format!("{kind} {was} -> {is}"))
        })
        .collect();
    if !moved.is_empty() {
        failed.push(format!(
            "kernel handles by type after summon {} and summon {}: {}",
            first.cycle,
            last.cycle,
            moved.join(", ")
        ));
    }
    let delta = |kind: &str| held(last, kind) as i64 - held(first, kind) as i64;
    if delta("Event") != delta(&workers) {
        failed.push(format!(
            "Events {} -> {} where the pool's worker handles moved {} -> {}: only an Event per \
             worker handle is the pool's",
            held(first, "Event"),
            held(last, "Event"),
            held(first, &workers),
            held(last, &workers)
        ));
    }
    let not_pool = |threads: &[String]| -> Vec<String> {
        threads
            .iter()
            .filter(|said| !said.contains(&format!("(outside, {pool}")))
            .cloned()
            .collect()
    };
    let (came, went) = came_and_went(&first.threads, &last.threads);
    report.push_str(&format!(
        "threads came: {came:?}; went: {went:?} (the pool's begin at {pool})\n"
    ));
    let (came, went) = (not_pool(&came), not_pool(&went));
    if !came.is_empty() || !went.is_empty() {
        failed.push(format!(
            "threads other than the pool's came: {came:?}; went: {went:?}"
        ));
    }
    (report, failed)
}

/// The gate's judgement on readings made up for it: clean ones pass, a pool worker that came or
/// went with its handle and its Event passes, and each other thing that moved is named, a fall
/// included; an Event kept while a pool worker ends with its handle fails, where the total held.
#[test]
fn the_core_cycle_gates_judgement_names_every_type_that_moved() {
    const POOL: &str = "ntdll.dll+0x2c1e0";
    let reading = |cycle, bytes, events: usize, files: usize, workers: usize, threads: &[&str]| {
        Reading {
            cycle,
            bytes,
            by_type: std::collections::BTreeMap::from([
                ("Event".to_string(), events),
                ("File".to_string(), files),
                (census::outside_at(POOL), workers),
            ]),
            threads: threads.iter().map(|one| one.to_string()).collect(),
        }
    };
    let ours = "flashrail-worker (Flashrail's)";
    let worker = "77, unnamed (outside, ntdll.dll+0x2c1e0)";
    let other_worker = "78, unnamed (outside, ntdll.dll+0x2c1e0)";
    let driver = "79, unnamed (outside, nvwgf2umx.dll+0x10)";
    let clean = [
        reading(2, 1000, 100, 30, 2, &[ours, worker, driver]),
        reading(8, 1300, 100, 30, 2, &[ours, worker, driver]),
        reading(20, 1512, 100, 30, 2, &[ours, worker, driver]),
    ];
    let judge = |last: Reading| judged(&[clean[0].clone(), last], POOL).1;
    assert_eq!(judged(&clean, POOL).1, Vec::<String>::new(), "clean readings failed");
    // The pool's own: a worker gone with its handle and its Event, another in its place.
    assert_eq!(
        judge(reading(20, 1000, 99, 30, 1, &[ours, driver])),
        Vec::<String>::new()
    );
    assert_eq!(
        judge(reading(20, 1000, 100, 30, 2, &[ours, other_worker, driver])),
        Vec::<String>::new()
    );
    let failed = judge(reading(20, 1513, 100, 30, 2, &[ours, worker, driver]));
    assert!(failed.len() == 1 && failed[0].contains("[1000, 1513]"), "{failed:?}");
    // One Event kept as a pool worker ends with its handle: the total is the same.
    let failed = judge(reading(20, 1000, 100, 30, 1, &[ours, driver]));
    assert!(failed.len() == 1 && failed[0].contains("Events 100 -> 100"), "{failed:?}");
    // An Event kept alone, a File kept, a File let go, a thread of another's or Flashrail's gone.
    let failed = judge(reading(20, 1000, 101, 30, 2, &[ours, worker, driver]));
    assert!(failed.len() == 1 && failed[0].contains("Events 100 -> 101"), "{failed:?}");
    let failed = judge(reading(20, 1000, 100, 31, 2, &[ours, worker, driver]));
    assert!(failed.len() == 1 && failed[0].contains("File 30 -> 31"), "{failed:?}");
    let failed = judge(reading(20, 1000, 100, 29, 2, &[ours, worker, driver]));
    assert!(failed.len() == 1 && failed[0].contains("File 30 -> 29"), "{failed:?}");
    let failed = judge(reading(20, 1000, 100, 30, 2, &[ours, worker]));
    assert!(failed.len() == 1 && failed[0].contains("nvwgf2umx"), "{failed:?}");
    let failed = judge(reading(20, 1000, 100, 30, 2, &[worker, driver]));
    assert!(failed.len() == 1 && failed[0].contains("flashrail-worker"), "{failed:?}");
    // A handle to a pool worker kept without its Event is not the pool's.
    let failed = judge(reading(20, 1000, 100, 30, 3, &[ours, worker, driver]));
    assert!(failed.len() == 1 && failed[0].contains("worker handles moved 2 -> 3"), "{failed:?}");
}

/// The census this gate reads: an Event made is one more Event, and a thread this executable
/// starts is counted as Flashrail's, listed as begun in its image; one begun at a function of
/// another module is counted outside, under the module it began in.
#[test]
fn the_census_counts_an_event_and_tells_whose_a_thread_is() {
    let _one = one_at_a_time();
    use windows::Win32::System::Threading::{
        CreateEventW, CreateThread, WaitForSingleObject, INFINITE,
    };
    let count = |map: &std::collections::BTreeMap<String, usize>, kind: &str| {
        map.get(kind).copied().unwrap_or(0)
    };
    let before = census::by_type();
    // SAFETY: an unnamed event, closed below.
    let event = unsafe { CreateEventW(None, true, false, None) }.expect("an event");
    let after = census::by_type();
    assert_eq!(count(&after, "Event"), count(&before, "Event") + 1, "{before:?} then {after:?}");
    // SAFETY: the event made above.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };

    let (release, wait) = std::sync::mpsc::channel::<()>();
    let ours = std::thread::spawn(move || {
        let _ = wait.recv();
    });
    // A thread begun at kernel32's `SleepEx`, which sleeps for its parameter: one of another
    // module's, as a thread pool's are.
    // SAFETY: `SleepEx` takes a duration in milliseconds and a flag, and returns a u32, the
    // shape of a thread's start; its handle is waited on and closed below.
    let outside = unsafe {
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let kernel32 = GetModuleHandleW(windows::core::w!("kernel32.dll")).expect("kernel32");
        let sleep = GetProcAddress(kernel32, windows::core::s!("SleepEx")).expect("SleepEx");
        CreateThread(
            None,
            0,
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
            >(sleep)),
            Some(2_000usize as *const core::ffi::c_void),
            windows::Win32::System::Threading::THREAD_CREATION_FLAGS(0),
            None,
        )
    }
    .expect("a thread begun outside this executable");
    let held = census::by_type();
    let listed = census::listed();
    assert_eq!(
        census::outside_total(&held),
        census::outside_total(&after) + 1,
        "{after:?} then {held:?}"
    );
    assert!(
        listed.iter().any(|one| one.own && !one.said().contains("outside")),
        "no thread of this executable's: {listed:?}"
    );
    assert!(
        listed.iter().any(|one| {
            let said = one.said().to_lowercase();
            !one.own && (said.contains("kernel32.dll+") || said.contains("kernelbase.dll+"))
        }),
        "the thread begun at SleepEx is not named by its module: {:?}",
        listed.iter().map(census::Thread::said).collect::<Vec<_>>()
    );
    let _ = release.send(());
    let _ = ours.join();
    // SAFETY: the thread made above, waited for and closed once.
    unsafe {
        let _ = WaitForSingleObject(outside, INFINITE);
        let _ = windows::Win32::Foundation::CloseHandle(outside);
    }
}

/// A reading at rest, written into `into` ([`Reading::written`]): the blocking pool's threads
/// gone (its ten-second keep-alive waited out), then the process's threads held still, the same
/// ids for two seconds, so the threads an earlier case or the start left have ended before
/// anything is read.
fn at_rest(core: &'static flashrail_core::core::Core, cycle: u32, into: String) -> String {
    let until = Instant::now() + Duration::from_secs(60);
    while core.threads.workers() != flashrail_core::threads::RUNTIME_WORKERS {
        assert!(
            Instant::now() < until,
            "{} runtime threads after 60 s, against {} workers: the blocking pool's did not end",
            core.threads.workers(),
            flashrail_core::threads::RUNTIME_WORKERS
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let ids = || census::listed().into_iter().map(|one| one.tid).collect::<Vec<_>>();
    let mut seen = ids();
    let mut still = Instant::now();
    while still.elapsed() < Duration::from_secs(2) {
        assert!(
            Instant::now() < until,
            "the process's threads did not hold still for two seconds within a minute: {:?}",
            census::listed().iter().map(census::Thread::said).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(100));
        let now = ids();
        if now != seen {
            seen = now;
            still = Instant::now();
        }
    }
    drop(seen);
    Reading::written(cycle, live(), into)
}

/// Twenty summons and hides, each hide's work run to its end (its views' release included), end
/// where the second began: live bytes read after the second, eighth, fourteenth and twentieth
/// rise by no more than 512 bytes in all, every type of kernel handle is held as often, and the
/// process runs the same threads ([`judged`]). An owner acting at `Hidden` makes each hide
/// schedule a rest, and each summon ends it.
#[test]
fn twenty_summons_and_hides_come_back_to_where_they_began() {
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().expect("a temp folder");
    let (core, shell, platform) = core_with(dir.path());
    // The fakes keep every call they are asked, about 200 bytes each: a record of the case's,
    // not the core's.
    shell.keep_no_calls();
    platform.keep_no_calls();
    core.resources.register(Arc::new(Counted::default()));
    // The views' release, a deadline each hide arms, runs here 200 ms after the hide.
    core.launcher.set_release_after(Duration::from_millis(200));
    let cycle = || {
        flashrail_core::summon::show(core);
        assert!(!core.rest.waiting(), "a summon left the last hide's rest waiting");
        flashrail_core::summon::put_away(core);
        assert!(core.rest.waiting(), "a hide scheduled no rest for an owner acting at Hidden");
        settle(core);
    };
    // The readings' buffers, made before the first is read, and the census's names of the
    // types learned once, so nothing a reading keeps is new at a later one.
    let mut buffers: Vec<String> = (0..4).map(|_| String::with_capacity(64 * 1024)).collect();
    let mut texts: Vec<String> = Vec::with_capacity(4);
    let pool = census::pool_worker_place();
    drop(census::by_type());
    cycle();
    cycle();
    texts.push(at_rest(core, 2, buffers.pop().expect("a buffer")));
    for round in 3..=20 {
        cycle();
        if round % 6 == 2 {
            texts.push(at_rest(core, round, buffers.pop().expect("a buffer")));
        }
    }
    let readings: Vec<Reading> = texts.iter().map(|text| Reading::read(text)).collect();
    let (report, failed) = judged(&readings, &pool);
    println!("{report}");
    assert!(
        failed.is_empty(),
        "twenty summons came back changed: {}\n{report}",
        failed.join("; ")
    );
    core.shutdown();
}

/// After a trim, a save with nothing new to write reads nothing back: the cache is checked for
/// changes before the file is read, so ten hides that extracted nothing allocate almost nothing
/// each, where reading the file back and parsing it takes the file's size twice over.
#[test]
fn a_save_with_nothing_to_write_reads_nothing_back() {
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().expect("a temp folder");
    let icons = flashrail_core::icons::Icons::new(Some(dir.path().join("icons.json")));
    for n in 0..300 {
        let picture = dir.path().join(format!("icon-{n}.png"));
        std::fs::write(&picture, vec![n as u8; 4000]).expect("a picture");
        assert!(icons.data_uri(&picture.to_string_lossy()).is_some());
    }
    icons.save();
    let file = dir.path().join("icons.json");
    let size = std::fs::metadata(&file).expect("the file").len() as usize;
    assert!(size > 1_000_000, "the file is {size} bytes");
    assert!(icons.forget().is_some_and(|freed| freed > 0), "the trim let nothing go");
    for hide in 0..10 {
        let before = live();
        resources::reset_peak();
        icons.save();
        let peak = resources::peak().saturating_sub(before);
        assert!(
            peak < 64 * 1024,
            "hide {hide}: a save with nothing to write peaked {peak} bytes above where it began \
             (the file is {size})"
        );
    }
}
