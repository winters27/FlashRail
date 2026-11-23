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

/// The rest a hide begins, run under a paused clock for a day: each trim once, at its time, and
/// the task over after the last, so a launcher left hidden for a day wakes for these twice. With
/// a view of Flashrail's on screen, nothing is trimmed.
#[test]
fn a_rest_schedules_nothing_after_its_last_trim() {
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

/// Twenty summons and hides, each hide's work run to its end (its views' release included), end
/// where the second began: live bytes read after the second, eighth, fourteenth and twentieth
/// rise by no more than 512 bytes in all, and the kernel handles are no more. An owner acting
/// at `Hidden` makes each hide schedule a rest, and each summon ends it.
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
    // Each reading waits out the blocking pool's ten-second keep-alive, so the threads (and
    // their handles) a hide's work used are gone and what is compared is what stays: the
    // runtime's own workers are the threads that are left. The 60 s only turns a thread that
    // stays into a failure.
    let reading = || {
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
        (live(), resources::process().kernel_handles)
    };
    cycle();
    cycle();
    let (first, handles) = reading();
    let mut series = vec![first];
    let mut handles_after = handles;
    for round in 3..=20 {
        cycle();
        if round % 6 == 2 {
            let (bytes, now) = reading();
            series.push(bytes);
            handles_after = now;
        }
    }
    let highest = series.iter().copied().max().unwrap_or(first);
    assert!(
        highest <= first + 512,
        "live bytes after the second, eighth, fourteenth and twentieth summons: {series:?}"
    );
    // No more than at the second: the total is the process's, and Windows' own thread pool ends
    // its threads, each with its handles, on a clock of its own (a fall of 2 seen in one verify
    // of three), so equality cannot hold (D204); a handle the cycle keeps raises it every cycle.
    assert!(
        handles_after <= handles,
        "kernel handles after the second and the twentieth cycle: {handles} then {handles_after}"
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
