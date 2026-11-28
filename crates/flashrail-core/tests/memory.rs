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

/// The app's counting allocator, noting each allocation's stack while armed and keeping the cycle
/// gate's own readings out of the bytes it compares: the real-window suite's, one file.
#[global_allocator]
static COUNTING: notes::Noting = notes::Noting;

/// Kernel handles by type, threads by where they began: the census the real-window suite's
/// cycle gates read too.
#[path = "census/handles.rs"]
mod census;
use census as handles;
/// Who made each kernel handle, and the kernel rule both cycle gates judge by.
#[path = "census/made.rs"]
mod made;
#[path = "census/notes.rs"]
mod notes;
/// The long run's rule, its levels and arc-swap's saturation: the real-window suite's too.
#[path = "census/long.rs"]
mod long;
#[path = "census/symbols.rs"]
mod symbols;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Every core a case of this binary built: each is `'static`, and its threads run on after its
/// case unless it is shut down.
static CORES: Mutex<Vec<&'static flashrail_core::core::Core>> = Mutex::new(Vec::new());

/// Shuts down every core an earlier case left running (a case that failed before its own
/// shutdown, or one that never shuts down), so its threads neither allocate nor make handles while
/// a case reads the whole process.
fn shut_every_core_down() {
    let cores: Vec<&'static flashrail_core::core::Core> =
        CORES.lock().unwrap_or_else(|p| p.into_inner()).clone();
    for core in cores {
        core.shutdown();
    }
}

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    let one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    hooked();
    one
}

/// The handle hooks, put in by the first case that takes its turn and left in for the rest of
/// the binary's run, so every handle the cases' cores and COM make is seen made, whichever case
/// made it first ([`made`]); a handle made before is unseen.
fn hooked() {
    static IN: std::sync::Once = std::sync::Once::new();
    IN.call_once(|| {
        // The census's type names, learned before anything is judged.
        drop(census::by_type());
        if let Err(why) = made::install() {
            panic!("the handle hooks would not go in: {why}");
        }
    });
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
/// runs one at a time, and every core an earlier case built is shut down first, so what moves
/// between the two moments is this case's own (L1PASSB M12, CHECK-DELTA-DIFF-CD m5).
#[test]
fn the_private_pages_split_by_holder_add_up() {
    let _one = one_at_a_time();
    shut_every_core_down();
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
    CORES.lock().unwrap_or_else(|p| p.into_inner()).push(core);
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
#[derive(Clone, Debug, Default)]
struct Reading {
    /// The summon it was read after.
    cycle: u32,
    /// Rust's live bytes, the gate's own blocks left out ([`notes::live_not_own`]).
    bytes: usize,
    /// Kernel handles by type, thread handles by where their threads began: for the report.
    by_type: std::collections::BTreeMap<String, usize>,
    /// The kernel handles, each with who made it ([`made`]).
    made: made::Census,
    /// The process's threads, each as [`census::Thread::said`] says it, and by id, with those
    /// that are GUI threads.
    threads: Vec<String>,
    tids: Vec<u32>,
    gui: Vec<u32>,
}

impl Reading {
    /// A reading now, as the gate's own: its blocks kept out of the bytes it compares and the
    /// handles its censuses open made on its thread as the gate's, so neither this reading nor a
    /// later one counts what the readings keep, and nothing another thread does meanwhile is left
    /// out.
    fn now(cycle: u32, bytes: usize) -> Reading {
        let bytes = notes::live_not_own(bytes);
        made::reading(|| {
            notes::own(|| {
                let by_type = census::by_type();
                let listed = census::listed();
                // Last: the censuses above open thread handles of their own and close them, and
                // the type names come from `by_type`.
                let made = made::census();
                Reading {
                    cycle,
                    bytes,
                    by_type,
                    made,
                    threads: listed.iter().map(census::Thread::said).collect(),
                    tids: listed.iter().map(|one| one.tid).collect(),
                    gui: listed.iter().filter(|one| one.gui).map(|one| one.tid).collect(),
                }
            })
        })
    }

    fn kernel(&self) -> made::Kernel<'_> {
        made::Kernel {
            round: self.cycle,
            census: &self.made,
            tids: &self.tids,
            gui: &self.gui,
        }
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
/// what moved, then each check that failed, every reading held to the first. Live bytes are the
/// same; kernel handles are judged by who made them, by the rule the real-window suite's gates
/// judge by ([`made::judged`]: Flashrail's by type and call site, Windows' own by the thread that
/// made each, those no hook saw made by type); and the threads are the same threads, by id and
/// by where each began, but for the Windows thread pool's workers, which begin at `pool`
/// ([`census::pool_worker_place`]) and come and go on the pool's clock.
fn judged(readings: &[Reading], pool: &str) -> (String, Vec<String>) {
    let mut report = String::new();
    let mut failed = Vec::new();
    let Some(first) = readings.first() else {
        return ("no readings".to_string(), vec!["no readings".to_string()]);
    };
    for one in readings {
        report.push_str(&format!(
            "after summon {}: {} live bytes, kernel handles {:?}\n",
            one.cycle, one.bytes, one.by_type
        ));
    }
    let series: Vec<usize> = readings.iter().map(|one| one.bytes).collect();
    if series.iter().any(|bytes| *bytes != first.bytes) {
        failed.push(format!("live bytes moved: {series:?}"));
    }
    let kernels: Vec<made::Kernel> = readings.iter().map(Reading::kernel).collect();
    let (kernel_report, kernel_failed) = made::judged(&kernels);
    report.push_str(&kernel_report);
    failed.extend(kernel_failed);
    let not_pool = |threads: &[String]| -> Vec<String> {
        threads
            .iter()
            .filter(|said| !said.contains(&format!("(outside, {pool}")))
            .cloned()
            .collect()
    };
    for one in &readings[1..] {
        let (came, went) = came_and_went(&first.threads, &one.threads);
        report.push_str(&format!(
            "threads after summon {} and summon {} came: {came:?}; went: {went:?} (the pool's begin at {pool})\n",
            first.cycle, one.cycle
        ));
        let (came, went) = (not_pool(&came), not_pool(&went));
        if !came.is_empty() || !went.is_empty() {
            failed.push(format!(
                "threads other than the pool's after summon {} and summon {} came: {came:?}; went: {went:?}",
                first.cycle, one.cycle
            ));
        }
    }
    (report, failed)
}

/// The gate's judgement on readings made up for it: clean ones pass, a pool worker that came or
/// went passes, and each other thing that moved is named at the reading it moved at, a fall
/// included: a byte, a handle of Flashrail's, a thread of another's or Flashrail's. The kernel
/// rule's own cases are [`made::judged_check`]'s, run here too.
#[test]
fn the_core_cycle_gates_judgement_names_every_type_that_moved() {
    made::judged_check();
    const POOL: &str = "ntdll.dll+0x2c1e0";
    let event = |handle: usize| made::Held {
        kind: "Event".to_string(),
        maker: made::Maker::Flashrail,
        caller: 0x1000,
        frames: vec![0x1000, 0x1040],
        handle,
        seq: handle as u64,
        tid: 1,
        start: 0,
        hook: "",
    };
    let reading = |cycle, bytes, events: &[usize], threads: &[(u32, &str)]| Reading {
        cycle,
        bytes,
        made: made::Census {
            held: events.iter().map(|handle| event(*handle)).collect(),
            ..made::Census::default()
        },
        threads: threads.iter().map(|(_, said)| said.to_string()).collect(),
        tids: threads.iter().map(|(tid, _)| *tid).collect(),
        ..Reading::default()
    };
    let ours = (1, "flashrail-worker (Flashrail's)");
    let worker = (77, "77, unnamed (outside, ntdll.dll+0x2c1e0)");
    let other_worker = (78, "78, unnamed (outside, ntdll.dll+0x2c1e0)");
    let driver = (79, "79, unnamed (outside, nvwgf2umx.dll+0x10)");
    let base = [ours, worker, driver];
    let clean = [
        reading(2, 1000, &[4, 8], &base),
        reading(8, 1000, &[4, 8], &base),
        reading(20, 1000, &[4, 8], &base),
    ];
    let judge = |last: Reading| judged(&[clean[0].clone(), last], POOL).1;
    assert_eq!(judged(&clean, POOL).1, Vec::<String>::new(), "clean readings failed");
    // The pool's own: a worker gone, another in its place.
    assert_eq!(judge(reading(20, 1000, &[4, 8], &[ours, driver])), Vec::<String>::new());
    assert_eq!(
        judge(reading(20, 1000, &[4, 8], &[ours, other_worker, driver])),
        Vec::<String>::new()
    );
    // Live bytes, exactly: 32 bytes more, or one fewer.
    let failed = judge(reading(20, 1032, &[4, 8], &base));
    assert!(failed.len() == 1 && failed[0].contains("[1000, 1032]"), "{failed:?}");
    let failed = judge(reading(20, 999, &[4, 8], &base));
    assert!(failed.len() == 1 && failed[0].contains("[1000, 999]"), "{failed:?}");
    // An Event of Flashrail's kept, or let go.
    let failed = judge(reading(20, 1000, &[4, 8, 12], &base));
    assert!(failed.len() == 1 && failed[0].contains("made by Flashrail"), "{failed:?}");
    let failed = judge(reading(20, 1000, &[4], &base));
    assert!(failed.len() == 1 && failed[0].contains("went: [\"Event"), "{failed:?}");
    // A thread of another's or Flashrail's gone.
    let failed = judge(reading(20, 1000, &[4, 8], &[ours, worker]));
    assert!(failed.len() == 1 && failed[0].contains("nvwgf2umx"), "{failed:?}");
    let failed = judge(reading(20, 1000, &[4, 8], &[worker, driver]));
    assert!(failed.len() == 1 && failed[0].contains("flashrail-worker"), "{failed:?}");
    // Held at the middle reading alone: named at it (m6).
    let failed = judged(
        &[
            clean[0].clone(),
            reading(8, 1000, &[4, 8, 12], &base),
            reading(14, 1032, &[4, 8], &base),
            clean[2].clone(),
        ],
        POOL,
    )
    .1;
    assert!(
        failed.len() == 2
            && failed.iter().any(|one| one.contains("summon 8") && one.contains("made by Flashrail"))
            && failed.iter().any(|one| one.contains("live bytes moved")),
        "a reading in the middle was not judged: {failed:?}"
    );
}

/// The cycle gate's tools in this binary: the allocation notes name a known allocation by its
/// maker and miss one freed, the gate's own blocks are kept out wherever they are freed, and who
/// made a handle is read from its stack as the hooks read it.
#[test]
fn the_cycle_gates_tools_hold_in_this_binary() {
    let _one = one_at_a_time();
    notes::self_check();
    notes::own_self_check();
    made::rules_check();
    long::self_check();
    // arc-swap's list, once filled, takes a second filling without a byte: the list is reused,
    // so a cycle gate that fills it first cannot meet a new node inside its readings.
    shut_every_core_down();
    let swap = arc_swap::ArcSwap::from_pointee(0u8);
    long::saturate(&|| drop(swap.load()));
    let filled = live();
    long::saturate(&|| drop(swap.load()));
    assert_eq!(
        live(),
        filled,
        "a second filling of arc-swap's list left bytes behind"
    );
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

/// A reading at rest ([`Reading::now`]): the blocking pool's threads gone (its ten-second
/// keep-alive waited out), then the process's threads held still, the same ids for two seconds,
/// so the threads an earlier case or the start left have ended before anything is read.
fn at_rest(core: &'static flashrail_core::core::Core, cycle: u32) -> Reading {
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
    Reading::now(cycle, live())
}

/// The open windows the summon cycle's fake platform answers with.
fn the_open_windows() -> Vec<flashrail_core::windowing::Window> {
    use flashrail_core::platform::FakePlatform;
    vec![
        FakePlatform::window(101, "Kitchen plan.md - Notepad", "Notepad"),
        FakePlatform::window(102, "Downloads", "File Explorer"),
        FakePlatform::window(103, "Calculator", "Calculator"),
    ]
}

/// Twenty summons and hides, each hide's work run to its end (its views' release included), end
/// where the second began: read after the second, eighth, fourteenth and twentieth, every reading
/// holds the same live bytes as the first, the kernel handles each was given by who made them
/// (the hooks in before the first summon, [`made`]), and the same threads ([`judged`]). What the
/// allocation notes armed at the first reading still hold is said by stack. An owner acting at
/// `Hidden` makes each hide schedule a rest, and each summon ends it.
#[test]
fn twenty_summons_and_hides_come_back_to_where_they_began() {
    let _one = one_at_a_time();
    shut_every_core_down();
    // Each allocation's stack is noted while it lives, from before the core is built, and what
    // the notes hold is kept at each reading (the gate's own, like the reading), so any byte
    // that moved between two readings is named by its stack.
    notes::arm();
    let dir = tempfile::tempdir().expect("a temp folder");
    let (core, shell, platform) = core_with(dir.path());
    // The fakes keep every call they are asked, about 200 bytes each: a record of the case's,
    // not the core's.
    shell.keep_no_calls();
    platform.keep_no_calls();
    // The same open windows at every summon, so each summon's reading of them makes and replaces
    // the core's cache of their rows and nothing another program opens or closes moves its bytes.
    platform.set_open_windows(the_open_windows());
    core.resources.register(Arc::new(Counted::default()));
    // The views' release, a deadline each hide arms, runs here 200 ms after the hide.
    core.launcher.set_release_after(Duration::from_millis(200));
    // arc-swap's list of per-thread nodes filled before the first summon (`long::saturate`).
    long::saturate(&|| drop(core.registry.ranking()));
    let cycle = || {
        flashrail_core::summon::show(core);
        assert!(!core.rest.waiting(), "a summon left the last hide's rest waiting");
        flashrail_core::summon::put_away(core);
        assert!(core.rest.waiting(), "a hide scheduled no rest for an owner acting at Hidden");
        settle(core);
    };
    // The readings' room, made before the first is read, and the census's names of the types
    // learned once, so nothing a reading keeps is new at a later one.
    let mut readings: Vec<Reading> = Vec::with_capacity(4);
    let mut snapshots: Vec<(u32, notes::Snapshot)> = Vec::with_capacity(4);
    let pool = census::pool_worker_place();
    drop(census::by_type());
    cycle();
    cycle();
    readings.push(at_rest(core, 2));
    snapshots.push((2, notes::own(notes::snapshot)));
    for round in 3..=20 {
        cycle();
        if round % 6 == 2 {
            readings.push(at_rest(core, round));
            snapshots.push((round, notes::own(notes::snapshot)));
        }
    }
    let (_, dropped) = notes::live();
    let mut moved = String::new();
    for pair in snapshots.windows(2) {
        let changes = notes::changes(&pair[0].1, &pair[1].1);
        moved.push_str(&format!(
            "between the readings after summon {} and {} ({dropped} allocations not noted), {} stacks hold other bytes:\n",
            pair[0].0,
            pair[1].0,
            changes.len()
        ));
        for (bytes, count, frames) in changes.iter().take(10) {
            moved.push_str(&format!(
                "  {bytes:+} B ({count:+} allocations) from {}\n",
                frames.iter().take(10).cloned().collect::<Vec<_>>().join(" < ")
            ));
        }
    }
    let (report, failed) = judged(&readings, &pool);
    println!("{report}{moved}");
    assert!(
        failed.is_empty(),
        "twenty summons came back changed: {}\n{report}{moved}",
        failed.join("; ")
    );
    core.shutdown();
}

/// A long run of summons and hides stops climbing ([`long`]): after a warm-up, a level of every
/// total of the process is read at rest, then one more after each of ten stretches of forty
/// summons, and no total may be higher after nearly every stretch than before it. Every kernel
/// handle is counted whoever made it, with the process heap's blocks and bytes that are not
/// Rust's, private bytes, GDI and USER objects, threads and Rust's live bytes. A failure names
/// each climbing total with its eleven values and who made the handles that came.
#[test]
fn a_long_run_of_summons_stops_climbing() {
    let _one = one_at_a_time();
    shut_every_core_down();
    let dir = tempfile::tempdir().expect("a temp folder");
    let (core, shell, platform) = core_with(dir.path());
    shell.keep_no_calls();
    platform.keep_no_calls();
    platform.set_open_windows(the_open_windows());
    core.resources.register(Arc::new(Counted::default()));
    core.launcher.set_release_after(Duration::from_millis(200));
    long::saturate(&|| drop(core.registry.ranking()));
    let cycle = || {
        flashrail_core::summon::show(core);
        flashrail_core::summon::put_away(core);
        settle(core);
    };
    // Asked before any level: the ask runs a callback on the thread pool; and the census's names
    // of the types learned once.
    let _ = census::pool_worker_place();
    drop(census::by_type());
    let level = |round: u32| {
        let rust_bytes = at_rest(core, round).bytes;
        made::reading(|| notes::own(|| long::level(round, rust_bytes, &resources::process())))
    };
    let mut round = 0u32;
    for _ in 0..long::WARM_UP {
        round += 1;
        cycle();
    }
    // Made whole before the first level, as the gate's own, so no level grows it.
    let mut levels: Vec<long::Level> = notes::own(|| Vec::with_capacity(long::SPANS + 1));
    levels.push(level(round));
    let first = made::reading(|| notes::own(made::census));
    for _ in 0..long::SPANS {
        for _ in 0..long::SPAN {
            round += 1;
            cycle();
        }
        levels.push(level(round));
    }
    let (report, climbing) = long::climbs(&levels);
    println!("{report}");
    if !climbing.is_empty() {
        let last = made::reading(|| notes::own(made::census));
        panic!(
            "the long run is still climbing: {}\n{report}handles made since the first level and \
             still open, by who made them:\n  {}",
            climbing.join("; "),
            long::newcomers(&first, &last).join("\n  ")
        );
    }
    core.shutdown();
}

/// After a trim, a save with nothing new to write reads nothing back: the cache is checked for
/// changes before the file is read, so ten hides that extracted nothing allocate almost nothing
/// each, where reading the file back and parsing it takes the file's size twice over.
#[test]
fn a_save_with_nothing_to_write_reads_nothing_back() {
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().expect("a temp folder");
    let file = dir.path().join("icons.json");
    // Three hundred icons of about 5 KB, as an earlier run leaves them: what a trim's save
    // would read back. Written as kept, since no extraction makes an icon this large any more.
    let kept: Vec<serde_json::Value> = (0..300)
        .map(|n| {
            serde_json::json!({
                "path": format!("C:\\icons\\icon-{n}.exe"),
                "icon": format!("data:image/png;base64,{}", "A".repeat(5_400)),
                "stamped": 1,
                "used": n,
            })
        })
        .collect();
    std::fs::write(&file, serde_json::to_string(&kept).expect("the icons")).expect("written");
    let icons = flashrail_core::icons::Icons::new(Some(file.clone()));
    icons.warm();
    icons.save();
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

/// A PC where every row's checks hold: the list at its largest.
struct EveryCheckHolds;

impl flashrail_core::settings_catalog::Checks for EveryCheckHolds {
    fn key(&self, _: &str, _: u32) -> bool {
        true
    }
    fn value(&self, _: &str, _: &str, _: u32) -> Option<String> {
        Some("1".into())
    }
    fn edition(&self) -> String {
        "Professional".into()
    }
    fn is(&self, _: &str) -> bool {
        true
    }
    fn file(&self, _: &str) -> bool {
        true
    }
    fn policy(&self) -> flashrail_core::settings_catalog::RawPolicy {
        Default::default()
    }
}

/// The index's records of the whole embedded list, every check holding.
fn settings_records() -> Vec<flashrail_core::registry::CommandRecord> {
    let list = flashrail_core::settings_catalog::rows_of(
        flashrail_core::settings_catalog::embedded(),
        &EveryCheckHolds,
    );
    flashrail_core::settings_rows::records(list, &Default::default())
}

/// M1: the settings rows the index holds fit their ceiling, measured on the real list
/// (SECTION-CS2 9).
#[test]
fn the_settings_rows_fit_their_ceiling() {
    let _one = one_at_a_time();
    drop(settings_records());
    let before = live();
    let held = settings_records();
    let bytes = live().saturating_sub(before);
    println!("settings rows: {} records hold {bytes} bytes", held.len());
    assert!(
        bytes <= flashrail_core::settings_rows::SETTINGS_ROWS_CEILING,
        "{} settings records hold {bytes} bytes, over {}",
        held.len(),
        flashrail_core::settings_rows::SETTINGS_ROWS_CEILING
    );
}

/// M2: a second index build's settings rows hold no more than the first's once the first are
/// let go: nothing of a build is kept by the next.
#[test]
fn a_second_index_build_holds_no_more_than_the_first() {
    let _one = one_at_a_time();
    drop(settings_records());
    let before = live();
    let first = settings_records();
    let one = live().saturating_sub(before);
    drop(first);
    let second = settings_records();
    let two = live().saturating_sub(before);
    assert!(two <= one, "the second build holds {two} bytes, the first {one}");
    drop(second);
}

/// m5 (CHECK-DELTA-DIFF-CS2): reading the embedded settings list and a search cache allocates
/// for what each keeps, not for every value they hold: the list's texts are borrowed from the
/// embedded bytes, and a cache's values the reader does not keep are read past with no tree.
/// Every allocation of an index build's settings step is a block the heap keeps after it is
/// freed.
#[test]
fn the_settings_reads_allocate_for_what_they_keep() {
    let _one = one_at_a_time();
    let made = || resources::live().expect("counted").made;
    let before = made();
    let list = flashrail_core::settings_catalog::embedded();
    let list_made = made() - before;
    let rows = list.rows.len() + list.retired.len();
    drop(list);
    // A cache shaped like the newer one on this PC: each entry with the fields Windows writes.
    let entries: Vec<String> = (0..1000)
        .map(|k| {
            format!(
                r#"{{"System.ParsingName":"AAA_Entry{k}","System.Setting.FontFamily":"Settings Fluent Icons","System.Setting.Glyph":"","SettingPaths":[{{"System.Setting.PageID":"SettingsPage{k}","System.Setting.GroupID":"SettingsGroup{k}"}}],"System.Comment":"Entry {k}","System.HighKeywords":"one;two;three"}}"#
            )
        })
        .collect();
    let cache = format!("[{}]", entries.join(",")).into_bytes();
    let before = made();
    let read = flashrail_core::settings_catalog::cache::entries(&cache).expect("the cache parses");
    let cache_made = made() - before;
    println!(
        "settings reads: the list {list_made} allocations for {rows} rows, a cache {cache_made} for {} entries",
        read.len()
    );
    // Measured 2026-11-26: the list 7,079 for 1,259 rows (21,099 with every text copied), the
    // cache 7,009 for 1,000 entries (28,018 through a tree of every value).
    assert!(
        list_made <= rows * 7,
        "the list's read made {list_made} allocations for {rows} rows"
    );
    assert!(
        cache_made <= read.len() * 8,
        "a cache's read made {cache_made} allocations for {} entries",
        read.len()
    );
}
