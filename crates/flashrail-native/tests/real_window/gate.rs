//! The cycle gate's judgement, kept apart from the reading so a case can feed it readings of its
//! own: every reading is printed, every check is made, and only then is one verdict given that
//! names each check that failed. A gate that asserts its cheapest number first throws away the
//! evidence a rare failure needs.
//!
//! **Nothing is allowed for; what moved is attributed.** Everything a reading holds is held
//! exactly as often at the last reading as at the first, except what is attributed by thread,
//! named by where each thread began ([`crate::handles::listed`]) and checked against the count
//! it comes with (D220 e, L1PASSB M7 and m1):
//!
//! - **The Windows thread pool's workers**, which begin at [`crate::handles::pool_worker_place`]
//!   and come and go on the pool's own clock (GPUI runs its background tasks there). The pool
//!   holds a handle to each worker it keeps and one Event with it, so the Events move by exactly
//!   as many as those handles do; a worker that has made a call into `user32` holds one USER
//!   object, so the USER objects move by exactly as many as the pool's GUI workers do (read
//!   2026-11-24 in the fold case, the core's cycle case and an attribution run).
//! - **GPUI's per-thread task timings**, the bytes a thread's first GPUI task makes and its end
//!   frees, read from GPUI's own registry of them at each reading ([`timings_bytes`]): live bytes
//!   less those are equal at every reading.
//! - **A thread of another component's that began or ended** (a crypt32 worker that ends with
//!   its handle): the handles of threads begun at one place may fall by as many of that place's
//!   threads as went, and rise by as many as came, and by no more.
//!
//! Anything else that moved, a fall included, fails and is named.

use std::collections::BTreeMap;

/// What one reading at rest holds.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// The summon it was read after.
    pub round: u32,
    /// Rust's live bytes, the gate's own blocks left out ([`crate::notes::live_not_own`]).
    pub bytes: usize,
    /// The bytes GPUI's per-thread task timings hold ([`timings_bytes`]).
    pub timings: usize,
    pub kernel: u32,
    pub gdi: u32,
    pub user: u32,
    /// Kernel handles by type, thread handles by where their threads began.
    pub by_type: BTreeMap<String, usize>,
    /// The process's threads, each as [`crate::handles::Thread::said`] says it.
    pub threads: Vec<String>,
    /// The process's windows, each `class (thread)`.
    pub windows: Vec<String>,
    /// The row icons: answered, asking, failed.
    pub icons: (usize, usize, usize),
}

/// What is in `after` and not in `before`, and the reverse, counted as multisets.
fn moved(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let count = |list: &[String]| {
        let mut counts: BTreeMap<String, isize> = BTreeMap::new();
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
/// Flashrail, and whether it is a GUI thread.
fn place_of(said: &str) -> Option<(&str, bool)> {
    let inside = said.rsplit_once(" (outside, ")?.1.strip_suffix(')')?;
    Some(match inside.strip_suffix(", a GUI thread") {
        Some(place) => (place, true),
        None => (inside, false),
    })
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

/// A kind of thread of another component's, and what one holds, read in this suite's readings:
/// each such thread that came between the readings may bring at most these, and each that went
/// may take at most these, and nothing else is let move for it.
struct Brings {
    /// Whether a thread begun at `place` (a GUI thread when `gui`) is this kind, the pool's
    /// workers beginning at `pool`.
    is: fn(place: &str, gui: bool, pool: &str) -> bool,
    holds: &'static [(&'static str, i64)],
}

/// Read 2026-11-24 in the real-window cycle case. With a combase and a crypt32 worker gone and a
/// GUI pool worker come between the readings (`..-172535-13228`), ALPC ports fell by 3, a Timer
/// by 1 and an Event by 1 past the pool's own, and a completion port rose by 1; with the same
/// two gone and no pool worker come (`..-173616-43288`), ALPC ports fell by 3, Timers by 2, a
/// Semaphore by 1 and Events by 2 past the pool's own. In the first fold attribution run
/// (`..-162310-5684`) a GUI pool worker beginning brought the completion port within a tick of
/// its start. Each bound is the most one such thread was seen to hold; how many of each a
/// given thread holds is not readable here (the kernel's handle trace carries no frames on
/// this build, D204), so a single handle of these types kept while such a thread ends is not
/// told apart from the thread's own: a decision for Brandon in PROOF.
const BRINGS: &[Brings] = &[
    Brings {
        // COM's RPC worker: its connections' ports, its timer, its semaphore and its event.
        is: |place, _, _| place.starts_with("combase.dll+"),
        holds: &[
            ("ALPC Port", 3),
            ("Timer", 1),
            ("Semaphore", 1),
            ("Event", 1),
        ],
    },
    Brings {
        // The TLS stack's worker, which the start leaves: its timer, its semaphore, its event.
        is: |place, _, _| place.starts_with("crypt32.dll+"),
        holds: &[("Timer", 1), ("Semaphore", 1), ("Event", 1)],
    },
    Brings {
        // A pool worker that has called into `user32`: its input queue's completion port.
        is: |place, gui, pool| gui && place == pool,
        holds: &[("IoCompletion", 1)],
    },
];

/// The gate's report over `readings` (the first is the baseline, after the warm-up) and every
/// check that failed, with the thread pool's workers named by `pool`, the place they begin at.
pub fn judged(readings: &[Reading], pool: &str) -> (String, Vec<String>) {
    let mut report = String::new();
    let mut failed = Vec::new();
    let (Some(first), Some(last)) = (readings.first(), readings.last()) else {
        return ("no readings".to_string(), vec!["no readings".to_string()]);
    };
    for one in readings {
        report.push_str(&format!(
            "after summon {}: {} live bytes ({} of them GPUI's task timings), kernel {} GDI {} USER {}, icons answered {} asking {} failed {}\n",
            one.round, one.bytes, one.timings, one.kernel, one.gdi, one.user, one.icons.0, one.icons.1, one.icons.2
        ));
    }
    let series: Vec<usize> = readings.iter().map(|one| one.bytes).collect();
    let less_timings: Vec<usize> = readings
        .iter()
        .map(|one| one.bytes.saturating_sub(one.timings))
        .collect();
    if less_timings.iter().any(|bytes| *bytes != less_timings[0]) {
        failed.push(format!(
            "live bytes moved: {series:?}, {less_timings:?} less GPUI's task timings"
        ));
    }
    if last.gdi != first.gdi {
        failed.push(format!(
            "GDI handles after summon {} and summon {}: {} then {}",
            first.round, last.round, first.gdi, last.gdi
        ));
    }
    let gui_workers = |reading: &Reading| {
        reading
            .threads
            .iter()
            .filter(|said| place_of(said) == Some((pool, true)))
            .count() as i64
    };
    let user_moved = i64::from(last.user) - i64::from(first.user);
    let gui_moved = gui_workers(last) - gui_workers(first);
    if user_moved != gui_moved {
        failed.push(format!(
            "USER handles after summon {} and summon {}: {} then {}, where the pool's GUI workers went {} -> {}",
            first.round,
            last.round,
            first.user,
            last.user,
            gui_workers(first),
            gui_workers(last)
        ));
    }
    let held =
        |reading: &Reading, kind: &str| reading.by_type.get(kind).copied().unwrap_or(0) as i64;
    let workers = crate::handles::outside_at(pool);
    let (came, went) = moved(&first.threads, &last.threads);
    let at = |list: &[String], place: &str| {
        list.iter()
            .filter(|said| place_of(said).is_some_and(|(at, _)| at == place))
            .count() as i64
    };
    // What the threads that came bring and the threads that went take, by what each is
    // ([`BRINGS`]): the least and the most a type may have moved by.
    let bounds = |kind: &str| -> (i64, i64) {
        let carried = |list: &[String]| -> i64 {
            list.iter()
                .filter_map(|said| place_of(said))
                .map(|(place, gui)| {
                    BRINGS
                        .iter()
                        .filter(|one| (one.is)(place, gui, pool))
                        .flat_map(|one| one.holds.iter())
                        .filter(|(held, _)| *held == kind)
                        .map(|(_, count)| *count)
                        .sum::<i64>()
                })
                .sum()
        };
        (-carried(&went), carried(&came))
    };
    let kinds: std::collections::BTreeSet<&String> =
        first.by_type.keys().chain(last.by_type.keys()).collect();
    let mut wrong = Vec::new();
    for kind in kinds {
        let change = held(last, kind) - held(first, kind);
        if *kind == workers || kind.as_str() == "Event" {
            continue;
        }
        let allowed = match kind.strip_prefix(&format!("{}, at ", crate::handles::OUTSIDE)) {
            Some(place) => -at(&went, place)..=at(&came, place),
            None => {
                let (least, most) = bounds(kind);
                least..=most
            }
        };
        if !allowed.contains(&change) {
            wrong.push(format!(
                "{kind} {} -> {}",
                held(first, kind),
                held(last, kind)
            ));
        }
    }
    if !wrong.is_empty() {
        failed.push(format!(
            "kernel handles by type moved: {}",
            wrong.join(", ")
        ));
    }
    let delta = |kind: &str| held(last, kind) - held(first, kind);
    let (least, most) = bounds("Event");
    if !(least..=most).contains(&(delta("Event") - delta(&workers))) {
        failed.push(format!(
            "Events {} -> {} where the pool's worker handles went {} -> {}: only an Event per worker handle is the pool's, and one a COM worker that came or went",
            held(first, "Event"),
            held(last, "Event"),
            held(first, &workers),
            held(last, &workers)
        ));
    }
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
    let (came, went) = moved(&first.windows, &last.windows);
    report.push_str(&format!("windows came: {came:?}; went: {went:?}\n"));
    (report, failed)
}

/// The judgement on readings made up for it: clean ones pass; the pool's own (a worker gone
/// with its handle and its Event, a GUI worker with its USER object, a thread's task timings)
/// and another component's thread gone with its handle pass; and each other thing that moved
/// fails, named: a byte, a USER object or an Event with no worker to own it, an Event kept while
/// a pool worker ended (where a total would have held), a handle of any other type either way,
/// a thread of Flashrail's.
pub fn self_check() {
    const POOL: &str = "ntdll.dll+0x2c1e0";
    let worker = |tid: u32, gui: bool| {
        format!(
            "{tid}, unnamed (outside, {POOL}{})",
            if gui { ", a GUI thread" } else { "" }
        )
    };
    let crypt = "51, unnamed (outside, crypt32.dll+0x9b320)".to_string();
    let reading = |round,
                   bytes,
                   timings,
                   user,
                   events: usize,
                   workers: usize,
                   crypts: usize,
                   threads: Vec<String>| Reading {
        round,
        bytes,
        timings,
        kernel: 600,
        gdi: 40,
        user,
        by_type: BTreeMap::from([
            ("Event".to_string(), events),
            ("File".to_string(), 30),
            (crate::handles::outside_at(POOL), workers),
            (crate::handles::outside_at("crypt32.dll+0x9b320"), crypts),
        ]),
        threads,
        windows: vec!["GPUI (ui)".to_string()],
        icons: (2, 0, 0),
    };
    let ours = "flashrail-ui (Flashrail's)".to_string();
    let base = || vec![ours.clone(), worker(77, true), crypt.clone()];
    let first = reading(18, 1000, 728, 30, 100, 1, 1, base());
    let judge = |last: Reading| judged(&[first.clone(), last], POOL);
    let clean = [
        first.clone(),
        reading(24, 1000, 728, 30, 100, 1, 1, base()),
        reading(30, 1000, 728, 30, 100, 1, 1, base()),
    ];
    let (_, failed) = judged(&clean, POOL);
    assert!(
        failed.is_empty(),
        "the gate's self-check failed clean readings: {failed:?}"
    );
    // The pool's own: a GUI worker came with its handle, its Event, its USER object and its
    // task timings; the first went with all of its; crypt32's worker ended with its handle.
    let threads = vec![
        ours.clone(),
        worker(77, true),
        worker(78, true),
        crypt.clone(),
    ];
    let (report, failed) = judge(reading(36, 1728, 1456, 31, 101, 2, 1, threads));
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a pool worker's own was judged a leak:\n{report}"
    );
    assert!(report.contains("threads came: [\"78, unnamed"), "{report}");
    let (_, failed) = judge(reading(
        36,
        272,
        0,
        29,
        99,
        0,
        1,
        vec![ours.clone(), crypt.clone()],
    ));
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a pool worker gone with its own was judged a leak"
    );
    let (_, failed) = judge(reading(
        36,
        1000,
        728,
        30,
        100,
        1,
        0,
        vec![ours.clone(), worker(77, true)],
    ));
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a thread gone with its handle was judged a leak"
    );
    // One byte, a USER object, an Event with no worker; an Event kept as a worker ends with
    // its handle; a File either way; a crypt32 handle with no crypt32 thread gone; a thread of
    // Flashrail's gone.
    let one = |last: Reading, needle: &str| {
        let (report, failed) = judge(last);
        assert!(
            failed.len() == 1 && failed[0].contains(needle),
            "the gate's self-check wanted one failure naming {needle:?}: {failed:?}\n{report}"
        );
    };
    one(
        reading(36, 1001, 728, 30, 100, 1, 1, base()),
        "live bytes moved",
    );
    one(
        reading(36, 999, 728, 30, 100, 1, 1, base()),
        "live bytes moved",
    );
    one(
        reading(36, 1000, 728, 31, 100, 1, 1, base()),
        "USER handles",
    );
    one(
        reading(36, 1000, 728, 30, 101, 1, 1, base()),
        "Events 100 -> 101",
    );
    one(
        reading(
            36,
            1000,
            728,
            29,
            100,
            0,
            1,
            vec![ours.clone(), crypt.clone()],
        ),
        "Events 100 -> 100",
    );
    let mut file = reading(36, 1000, 728, 30, 100, 1, 1, base());
    file.by_type.insert("File".to_string(), 31);
    one(file.clone(), "File 30 -> 31");
    file.by_type.insert("File".to_string(), 29);
    one(file, "File 30 -> 29");
    one(
        reading(36, 1000, 728, 30, 100, 1, 0, base()),
        "crypt32.dll+0x9b320 1 -> 0",
    );
    one(
        reading(
            36,
            1000,
            728,
            30,
            100,
            1,
            1,
            vec![worker(77, true), crypt.clone()],
        ),
        "Flashrail's threads came: []; went: [\"flashrail-ui",
    );
    // A COM worker gone with its ports, its timer and its event, and a GUI pool worker come with
    // its completion port, pass; the same moves with neither thread fail, each named.
    let com = "52, unnamed (outside, combase.dll+0x134ff0)".to_string();
    let with = |reading: &mut Reading, kind: &str, count: usize| {
        reading.by_type.insert(kind.to_string(), count);
    };
    let mut before = reading(
        18,
        1000,
        728,
        30,
        100,
        1,
        1,
        vec![ours.clone(), worker(77, true), crypt.clone(), com.clone()],
    );
    with(&mut before, "ALPC Port", 18);
    with(&mut before, "Timer", 29);
    with(&mut before, "IoCompletion", 17);
    let mut after = reading(
        36,
        1728,
        1456,
        31,
        100,
        2,
        1,
        vec![
            ours.clone(),
            worker(77, true),
            worker(78, true),
            crypt.clone(),
        ],
    );
    with(&mut after, "ALPC Port", 15);
    with(&mut after, "Timer", 28);
    with(&mut after, "IoCompletion", 18);
    let (report, failed) = judged(&[before.clone(), after.clone()], POOL);
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a COM worker gone and a GUI worker come were judged a leak:\n{report}"
    );
    let mut no_com = before.clone();
    no_com.threads.retain(|said| *said != com);
    let (_, failed) = judged(&[no_com, after.clone()], POOL);
    assert!(
        failed
            .iter()
            .any(|one| one.contains("ALPC Port 18 -> 15") && one.contains("Timer 29 -> 28"))
            && failed.iter().any(|one| one.contains("Events 100 -> 100")),
        "ports, a timer and an event gone with no COM worker gone were not named: {failed:?}"
    );
    let mut no_worker = after.clone();
    no_worker.threads.retain(|said| !said.starts_with("78,"));
    with(&mut no_worker, &crate::handles::outside_at(POOL), 1);
    no_worker.user = 30;
    no_worker.bytes = 1000;
    no_worker.timings = 728;
    with(&mut no_worker, "Event", 99);
    let (_, failed) = judged(&[before.clone(), no_worker], POOL);
    assert!(
        failed
            .iter()
            .any(|one| one.contains("IoCompletion 17 -> 18")),
        "a completion port with no GUI pool worker come was not named: {failed:?}"
    );
    // A worker that became a GUI thread between the readings brings its USER object.
    let (_, failed) = judge(reading(36, 1000, 728, 31, 100, 1, 1, {
        let mut gui = base();
        gui[1] = worker(77, true);
        gui
    }));
    assert!(failed.iter().any(|one| one.contains("USER")), "{failed:?}");
    let mut was_plain = first.clone();
    was_plain.threads[1] = worker(77, false);
    was_plain.user = 29;
    let (_, failed) = judged(
        &[was_plain, reading(36, 1000, 728, 30, 100, 1, 1, base())],
        POOL,
    );
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a worker turned GUI with its USER object was judged a leak"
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
