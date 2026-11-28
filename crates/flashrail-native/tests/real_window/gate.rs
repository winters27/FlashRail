//! The cycle gate's judgement, kept apart from the reading so a case can feed it readings of its
//! own: every reading is printed, every check is made, and only then is one verdict given that
//! names each check that failed. A gate that asserts its cheapest number first throws away the
//! evidence a rare failure needs.
//!
//! **Nothing is allowed for; what moved is attributed.** Each check is held exactly at every
//! reading as at the first (D220 e, D245, D246):
//!
//! - **Rust's live bytes**, less GPUI's per-thread task timings (the bytes a thread's first GPUI
//!   task makes and its end frees), read from GPUI's own registry of them at each reading
//!   ([`timings_bytes`]).
//! - **GDI objects.**
//! - **USER objects**, which move by exactly as many as the process's GUI threads do: a thread
//!   that has made a call into `user32` holds one (read 2026-11-24 in the fold case, the core's
//!   cycle case and an attribution run). The thread pool's workers, which begin at
//!   [`crate::handles::pool_worker_place`], come and go on the pool's own clock, and a thread of
//!   Flashrail's turns GUI the first time a task on it calls into `user32`.
//! - **Kernel handles by who made them**, by the rule the core's cycle gate judges by too
//!   ([`crate::made::judged`]): Flashrail's (made by its code, or by a module of Windows' on its
//!   call) by type and call site; Windows' own by the thread that made each; those no hook saw
//!   made by type, less what each GUI thread holds; notes that lost track fail.
//! - **Flashrail's threads**: none comes or goes, a thread whose start could not be read
//!   included.
//!
//! Anything else that moved, a fall included, fails and is named.
//!
//! Handles made by Windows' modules on Flashrail's call and by Windows' own threads move on
//! clocks of their own, so this exact rule says them and does not judge them. They are judged,
//! with every other total of the process (the process heap's blocks that are not Rust's and
//! private bytes among them), by the long runs ([`crate::long`]): a total that is higher after
//! nearly every stretch of forty cycles fails.

use std::collections::BTreeMap;

use crate::made::{Held, Maker};

/// What one reading at rest holds.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// The summon it was read after.
    pub round: u32,
    /// Rust's live bytes, the gate's own blocks left out ([`crate::notes::live_not_own`]).
    pub bytes: usize,
    /// The bytes GPUI's per-thread task timings hold ([`timings_bytes`]).
    pub timings: usize,
    /// The bytes the core's icon cache holds ([`flashrail_core::icons::Icons::bytes`]).
    pub icon_cache: usize,
    pub kernel: u32,
    pub gdi: u32,
    pub user: u32,
    /// Kernel handles by type, thread handles by where their threads began: for the report.
    pub by_type: BTreeMap<String, usize>,
    /// The kernel handles, each with who made it.
    pub made: crate::made::Census,
    /// The process's threads, each as [`crate::handles::Thread::said`] says it.
    pub threads: Vec<String>,
    /// Those of them that are GUI threads, Flashrail's included.
    pub gui: Vec<String>,
    /// The process's threads by id, and those of them that are GUI threads.
    pub tids: Vec<u32>,
    pub gui_tids: Vec<u32>,
    /// The process's windows, each `class (thread)`.
    pub windows: Vec<String>,
    /// The row icons: answered, asking, failed.
    pub icons: (usize, usize, usize),
}

impl Reading {
    fn kernel(&self) -> crate::made::Kernel<'_> {
        crate::made::Kernel {
            round: self.round,
            census: &self.made,
            tids: &self.tids,
            gui: &self.gui_tids,
        }
    }
}

/// What is in `after` and not in `before`, and the reverse, counted as multisets.
fn moved<T: Ord + Clone>(before: &[T], after: &[T]) -> (Vec<T>, Vec<T>) {
    let count = |list: &[T]| {
        let mut counts: BTreeMap<T, isize> = BTreeMap::new();
        for one in list {
            *counts.entry(one.clone()).or_default() += 1;
        }
        counts
    };
    let (was, now) = (count(before), count(after));
    let mut came = Vec::new();
    let mut went = Vec::new();
    for key in was
        .keys()
        .chain(now.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let change = now.get(key).copied().unwrap_or(0) - was.get(key).copied().unwrap_or(0);
        for _ in 0..change.max(0) {
            came.push(key.clone());
        }
        for _ in 0..(-change).max(0) {
            went.push(key.clone());
        }
    }
    (came, went)
}

/// Where a thread said as [`crate::handles::Thread::said`] says it began, when it began outside
/// Flashrail, and whether it is a GUI thread. A thread whose start could not be read is not
/// known to be outside: it is judged as Flashrail's.
fn place_of(said: &str) -> Option<(&str, bool)> {
    let inside = said.rsplit_once(" (outside, ")?.1.strip_suffix(')')?;
    let (place, gui) = match inside.strip_suffix(", a GUI thread") {
        Some(place) => (place, true),
        None => (inside, false),
    };
    (place != "start unknown").then_some((place, gui))
}

/// The bytes GPUI's registry of per-thread task timings holds now: each registered thread's
/// timings (the allocation an `Arc` of them is, and its thread's name) and the registry's own
/// buffer. Read without holding the registry's lock while a timing is let go, as GPUI's own
/// reader does: letting the last one go takes that lock again.
pub fn timings_bytes() -> usize {
    use gpui::profiler::{GlobalThreadTimings, GuardedTaskTimings, GLOBAL_THREAD_TIMINGS};
    let (upgraded, buffer) = {
        let registry = GLOBAL_THREAD_TIMINGS.lock();
        let upgraded: Vec<Option<std::sync::Arc<GuardedTaskTimings>>> =
            registry.iter().map(|one| one.timings.upgrade()).collect();
        (
            upgraded,
            registry.capacity() * std::mem::size_of::<GlobalThreadTimings>(),
        )
    };
    let align = std::mem::align_of::<GuardedTaskTimings>().max(std::mem::align_of::<usize>());
    let each = (2 * std::mem::size_of::<usize>() + std::mem::size_of::<GuardedTaskTimings>())
        .div_ceil(align)
        * align;
    let named: usize = upgraded
        .iter()
        .flatten()
        .map(|timings| {
            timings
                .lock()
                .thread_name
                .as_ref()
                .map_or(0, |name| name.capacity())
        })
        .sum();
    buffer + upgraded.len() * each + named
}

/// What a span may change and still pass: the named moves of the summon cycle's warm-up
/// (L1FIX7 M13). `bytes`: live bytes may rise by at most this much; `unseen`: handles no hook
/// saw made of a type may rise by at most so many.
#[derive(Debug, Clone, Default)]
pub struct Allowed {
    pub bytes: usize,
    pub unseen: Vec<(&'static str, i64)>,
}

/// The gate's report over `readings` (the first is the baseline, after the warm-up) and every
/// check that failed, with the thread pool's workers named by `pool`, the place they begin at.
pub fn judged(readings: &[Reading], pool: &str) -> (String, Vec<String>) {
    judged_allowing(readings, pool, &Allowed::default())
}

/// [`judged`], letting what `allowed` names move by at most as much.
pub fn judged_allowing(
    readings: &[Reading],
    pool: &str,
    allowed: &Allowed,
) -> (String, Vec<String>) {
    let mut report = String::new();
    let mut failed = Vec::new();
    let (Some(first), Some(last)) = (readings.first(), readings.last()) else {
        return ("no readings".to_string(), vec!["no readings".to_string()]);
    };
    for one in readings {
        let total = |maker| one.made.tally(maker).values().sum::<usize>();
        report.push_str(&format!(
            "after summon {}: {} live bytes ({} of them GPUI's task timings; the icon cache holds {}), kernel {} GDI {} USER {}, icons answered {} asking {} failed {}; kernel handles made by Flashrail {}, by Windows for Flashrail {}, by Windows {}, by the gate {}, by no hook seen {}\n",
            one.round,
            one.bytes,
            one.timings,
            one.icon_cache,
            one.kernel,
            one.gdi,
            one.user,
            one.icons.0,
            one.icons.1,
            one.icons.2,
            total(Maker::Flashrail),
            total(Maker::ForFlashrail),
            total(Maker::Windows),
            total(Maker::Gate),
            total(Maker::Unseen),
        ));
    }
    let series: Vec<usize> = readings.iter().map(|one| one.bytes).collect();
    let less_timings: Vec<usize> = readings
        .iter()
        .map(|one| one.bytes.saturating_sub(one.timings))
        .collect();
    if less_timings
        .iter()
        .any(|bytes| *bytes < less_timings[0] || *bytes > less_timings[0] + allowed.bytes)
    {
        failed.push(format!(
            "live bytes moved: {series:?}, {less_timings:?} less GPUI's task timings{}",
            if allowed.bytes > 0 {
                format!(", where at most {} more were named", allowed.bytes)
            } else {
                String::new()
            }
        ));
    }
    for one in &readings[1..] {
        if one.gdi != first.gdi {
            failed.push(format!(
                "GDI handles after summon {} and summon {}: {} then {}",
                first.round, one.round, first.gdi, one.gdi
            ));
        }
        let user_moved = i64::from(one.user) - i64::from(first.user);
        let gui_moved = one.gui.len() as i64 - first.gui.len() as i64;
        if user_moved != gui_moved {
            let (came, went) = moved(&first.gui, &one.gui);
            failed.push(format!(
                "USER handles after summon {} and summon {}: {} then {}, where the GUI threads went {} -> {} (came: {came:?}; went: {went:?})",
                first.round,
                one.round,
                first.user,
                one.user,
                first.gui.len(),
                one.gui.len()
            ));
        }
    }
    // Kernel handles: by the rule both cycle gates share.
    let kernels: Vec<crate::made::Kernel> = readings.iter().map(Reading::kernel).collect();
    let (kernel_report, kernel_failed) = crate::made::judged_allowing(&kernels, &allowed.unseen);
    report.push_str(&kernel_report);
    failed.extend(kernel_failed);
    let (came, went) = moved(&first.threads, &last.threads);
    let ours = |list: &[String]| -> Vec<String> {
        list.iter()
            .filter(|said| place_of(said).is_none())
            .cloned()
            .collect()
    };
    let (ours_came, ours_went) = (ours(&came), ours(&went));
    if !ours_came.is_empty() || !ours_went.is_empty() {
        failed.push(format!(
            "Flashrail's threads came: {ours_came:?}; went: {ours_went:?}"
        ));
    }
    report.push_str(&format!(
        "kernel handles by type after summon {}: {:?}\nafter summon {}: {:?}\n",
        first.round, first.by_type, last.round, last.by_type
    ));
    report.push_str(&format!(
        "threads came: {came:?}; went: {went:?} (the pool's workers begin at {pool})\n"
    ));
    let (came, went) = moved(&first.gui, &last.gui);
    report.push_str(&format!(
        "GUI threads, {} then {}: came {came:?}; went {went:?}\n",
        first.gui.len(),
        last.gui.len()
    ));
    let (came, went) = moved(&first.windows, &last.windows);
    report.push_str(&format!("windows came: {came:?}; went: {went:?}\n"));
    (report, failed)
}

/// The judgement on readings made up for it: clean ones pass; the pool's own (a worker come
/// with the handles Windows' code made on it and what `user32` made for it turning GUI, its USER
/// object and its task timings) pass; and each other thing that moved fails, named: a byte, a
/// GDI or USER object with no GUI thread, an Event or a Timer Flashrail made more, a File it
/// made fewer, an Event it made kept while one of Windows' went (where a total would have held),
/// one it made at one reading and not the next, a handle no hook saw made, a note that lost
/// track, a thread of Flashrail's, a thread whose start could not be read. The kernel rule's own
/// cases are [`crate::made::judged_check`]'s.
pub fn self_check() {
    crate::made::judged_check();
    const POOL: &str = "ntdll.dll+0x2c1e0";
    let worker = |tid: u32, gui: bool| {
        format!(
            "{tid}, unnamed (outside, {POOL}{})",
            if gui { ", a GUI thread" } else { "" }
        )
    };
    let crypt = "51, unnamed (outside, crypt32.dll+0x9b320)".to_string();
    let next = std::cell::Cell::new(4usize);
    let held = |kind: &str, maker: Maker, at: usize, tid: u32| {
        let handle = next.get();
        next.set(handle + 4);
        Held {
            kind: kind.to_string(),
            maker,
            caller: at,
            frames: if at == 0 {
                Vec::new()
            } else {
                vec![at, at + 0x40]
            },
            handle,
            seq: handle as u64,
            tid,
            start: 0,
            hook: "",
        }
    };
    // Flashrail's own on the UI thread (1): two Events, a Timer, two Files; what the kernel
    // holds for the UI thread as a GUI thread; a GUI pool worker (77) with its own; crypt32's
    // worker (51) with its own; unseen: the loader's Directory and two Keys.
    let ours = vec![
        held("Event", Maker::Flashrail, 0x1000, 1),
        held("Event", Maker::Flashrail, 0x1100, 1),
        held("Timer", Maker::Flashrail, 0x1200, 1),
        held("File", Maker::Flashrail, 0x1300, 1),
        held("File", Maker::Flashrail, 0x1300, 1),
    ];
    let as_gui = |tid: u32| -> Vec<Held> {
        let mut made: Vec<Held> = crate::made::EACH_GUI_THREAD
            .iter()
            .map(|kind| held(kind, Maker::Unseen, 0, 0))
            .collect();
        made.extend(
            crate::made::GUI_THREAD_MAKES
                .iter()
                .map(|kind| held(kind, Maker::ForFlashrail, 0x7ffa_0000, tid)),
        );
        made
    };
    let pool_worker = |tid: u32| -> Vec<Held> {
        let mut made = vec![
            held("Thread", Maker::Windows, 0x7ff9_0000, tid),
            held("Event", Maker::Windows, 0x7ff9_0100, tid),
        ];
        made.extend(as_gui(tid));
        made
    };
    let crypt_worker = vec![
        held("Timer", Maker::Windows, 0x7ffc_0100, 51),
        held("Semaphore", Maker::Windows, 0x7ffc_0200, 51),
        held("Event", Maker::Windows, 0x7ffc_0300, 51),
    ];
    let unseen = vec![
        held("Directory", Maker::Unseen, 0, 0),
        held("Key", Maker::Unseen, 0, 0),
        held("Key", Maker::Unseen, 0, 0),
    ];
    let census = |parts: Vec<Vec<Held>>| crate::made::Census {
        held: parts.into_iter().flatten().collect(),
        ..Default::default()
    };
    let ui_gui = as_gui(1);
    let worker_77 = pool_worker(77);
    let base_made = || {
        census(vec![
            ours.clone(),
            ui_gui.clone(),
            worker_77.clone(),
            crypt_worker.clone(),
            unseen.clone(),
        ])
    };
    let flashrail = "flashrail-ui (Flashrail's)".to_string();
    let reading = |round, bytes, timings, user, threads: Vec<(u32, String)>, made| {
        let gui: Vec<&(u32, String)> = threads
            .iter()
            .filter(|(_, said)| said.contains(", a GUI thread") || said.starts_with("flashrail-ui"))
            .collect();
        Reading {
            round,
            bytes,
            timings,
            icon_cache: 0,
            kernel: 600,
            gdi: 40,
            user,
            by_type: BTreeMap::new(),
            made,
            gui: gui.iter().map(|(_, said)| said.clone()).collect(),
            gui_tids: gui.iter().map(|(tid, _)| *tid).collect(),
            tids: threads.iter().map(|(tid, _)| *tid).collect(),
            threads: threads.into_iter().map(|(_, said)| said).collect(),
            windows: vec!["GPUI (ui)".to_string()],
            icons: (2, 0, 0),
        }
    };
    let base_threads = || {
        vec![
            (1, flashrail.clone()),
            (77, worker(77, true)),
            (51, crypt.clone()),
        ]
    };
    let first = reading(18, 1000, 728, 30, base_threads(), base_made());
    let judge = |last: Reading| judged(&[first.clone(), last], POOL);
    let clean = [
        first.clone(),
        reading(24, 1000, 728, 30, base_threads(), base_made()),
        reading(30, 1000, 728, 30, base_threads(), base_made()),
    ];
    let (report, failed) = judged(&clean, POOL);
    assert!(
        failed.is_empty(),
        "the gate's self-check failed clean readings: {failed:?}\n{report}"
    );
    // The pool's own: a GUI worker came with its handles, its USER object and its task timings.
    let mut threads = base_threads();
    threads.push((78, worker(78, true)));
    let mut made = base_made();
    made.held.extend(pool_worker(78));
    let (report, failed) = judge(reading(36, 1728, 1456, 31, threads, made));
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a pool worker's own was judged a leak:\n{report}"
    );
    assert!(report.contains("threads came: [\"78, unnamed"), "{report}");
    // Each of these fails, alone and named.
    let one = |last: Reading, needle: &str| {
        let (report, failed) = judge(last);
        assert!(
            failed.len() == 1 && failed[0].contains(needle),
            "the gate's self-check wanted one failure naming {needle:?}: {failed:?}\n{report}"
        );
    };
    let with = |extra: Vec<Held>| {
        let mut made = base_made();
        made.held.extend(extra);
        made
    };
    one(
        reading(36, 1001, 728, 30, base_threads(), base_made()),
        "live bytes moved",
    );
    one(
        reading(36, 999, 728, 30, base_threads(), base_made()),
        "live bytes moved",
    );
    one(
        reading(36, 1000, 728, 31, base_threads(), base_made()),
        "USER handles",
    );
    let mut gdi = reading(36, 1000, 728, 30, base_threads(), base_made());
    gdi.gdi = 41;
    one(gdi, "GDI handles");
    one(
        reading(
            36,
            1000,
            728,
            30,
            base_threads(),
            with(vec![held("Event", Maker::Flashrail, 0x1400, 1)]),
        ),
        "made by Flashrail after summon 18 and summon 36",
    );
    // A pool worker of the first reading turned GUI later, its USER object with it: passes.
    let mut was_plain = first.clone();
    was_plain.threads[1] = worker(77, false);
    was_plain.gui = vec![flashrail.clone()];
    was_plain.gui_tids = vec![1];
    was_plain.user = 29;
    was_plain.made = census(vec![
        ours.clone(),
        ui_gui.clone(),
        vec![worker_77[0].clone(), worker_77[1].clone()],
        crypt_worker.clone(),
        unseen.clone(),
    ]);
    let (_, failed) = judged(
        &[
            was_plain,
            reading(36, 1000, 728, 30, base_threads(), base_made()),
        ],
        POOL,
    );
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a worker turned GUI with its USER object was judged a leak"
    );
    // A thread of Flashrail's gone, and one whose start could not be read come: each named.
    one(
        reading(
            36,
            1000,
            728,
            29,
            vec![(77, worker(77, true)), (51, crypt.clone())],
            census(vec![
                ours.clone(),
                worker_77.clone(),
                crypt_worker.clone(),
                unseen.clone(),
            ]),
        ),
        "Flashrail's threads came: []; went: [\"flashrail-ui",
    );
    let mut threads = base_threads();
    threads.push((90, "90, unnamed (outside, start unknown)".to_string()));
    one(
        reading(36, 1000, 728, 30, threads, base_made()),
        "Flashrail's threads came: [\"90, unnamed (outside, start unknown)\"]",
    );
    // A span's named moves: bytes within the named amount and one EtwRegistration pass; a byte
    // past it, or a second, fails.
    let allowed = Allowed {
        bytes: 630,
        unseen: vec![("EtwRegistration", 1)],
    };
    let warm = |bytes: usize, registrations: usize| {
        let mut made = base_made();
        for _ in 0..registrations {
            made.held.push(held("EtwRegistration", Maker::Unseen, 0, 0));
        }
        judged_allowing(
            &[
                first.clone(),
                reading(19, bytes, 728, 30, base_threads(), made),
            ],
            POOL,
            &allowed,
        )
        .1
    };
    assert_eq!(
        warm(1630, 1),
        Vec::<String>::new(),
        "the named warm-up moves"
    );
    assert!(
        warm(1631, 1).iter().any(|one| one.contains("live bytes")),
        "a byte past the named warm-up"
    );
    assert!(
        warm(1000, 2)
            .iter()
            .any(|one| one.contains("EtwRegistration")),
        "a second registration in the warm-up"
    );
    assert!(
        warm(999, 0).iter().any(|one| one.contains("live bytes")),
        "a fall in the warm-up"
    );
}

/// GPUI's task timings, as [`timings_bytes`] counts them: a thread's first timing raises the
/// count by exactly the bytes the counting allocator sees it make, and they are let go with the
/// thread.
pub fn timings_check() {
    let live = || {
        flashrail_core::resources::live()
            .expect("the real-window suite counts its allocations")
            .bytes
    };
    let registered = || gpui::profiler::GLOBAL_THREAD_TIMINGS.lock().len();
    let before = registered();
    let (made, counted) = std::thread::spawn(move || {
        let (bytes, counted) = (live(), timings_bytes());
        gpui::profiler::THREAD_TIMINGS
            .with(|timings| drop(std::hint::black_box(std::cell::LazyCell::force(timings))));
        (live() - bytes, timings_bytes() - counted)
    })
    .join()
    .expect("a thread with task timings");
    assert!(made > 0, "a thread's first task timing made nothing");
    assert_eq!(
        counted, made,
        "GPUI's task timings counted {counted} bytes for a thread whose timing made {made}"
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while registered() != before {
        assert!(
            std::time::Instant::now() < until,
            "a thread's task timings were not let go with it: {before} registered, then {}",
            registered()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
