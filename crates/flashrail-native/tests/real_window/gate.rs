//! The cycle gate's judgement, kept apart from the reading so a case can feed it readings of its
//! own: every reading is printed, every check is made, and only then is one verdict given that
//! names each check that failed. A gate that asserts its cheapest number first throws away the
//! evidence a rare failure needs.
//!
//! **Nothing is allowed for; what moved is attributed.** Each check is held exactly at every
//! reading as at the first (D220 e, D245):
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
//! - **Kernel handles by who made them** ([`crate::made`]): the handles Flashrail's own code made,
//!   by type; and the handles no hook saw made, by type, less the Event and the IoCompletion the
//!   kernel puts in for each GUI thread ([`EACH_GUI_THREAD`]). The handles Windows' own code made
//!   (COM's RPC workers, the TLS stack's worker, the thread pool's workers, each with ports,
//!   timers, semaphores and events it makes and closes on its own clock, D245) are printed and
//!   not judged.
//! - **Flashrail's threads**: none comes or goes.
//!
//! Anything else that moved, a fall included, fails and is named.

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
    /// The process's windows, each `class (thread)`.
    pub windows: Vec<String>,
    /// The row icons: answered, asking, failed.
    pub icons: (usize, usize, usize),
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

/// A handle as two readings are compared by: its type and the frames of who made it.
fn identity(one: &Held) -> (String, Maker, Vec<usize>) {
    (one.kind.clone(), one.maker, one.frames.clone())
}

/// `handles` of `maker` that moved between `first` and `now`, each said with its maker's frames
/// named.
fn handles_moved(first: &Reading, now: &Reading, maker: Maker) -> (Vec<String>, Vec<String>) {
    let of = |reading: &Reading| -> Vec<(String, Maker, Vec<usize>)> {
        reading
            .made
            .held
            .iter()
            .filter(|one| one.maker == maker)
            .map(identity)
            .collect()
    };
    let (came, went) = moved(&of(first), &of(now));
    let say = |list: Vec<(String, Maker, Vec<usize>)>| -> Vec<String> {
        list.into_iter()
            .map(|(kind, maker, frames)| {
                let one = Held {
                    kind: kind.clone(),
                    maker,
                    caller: frames.first().copied().unwrap_or(0),
                    frames,
                    handle: 0,
                    tid: 0,
                    start: 0,
                    hook: "",
                };
                format!("{kind} made by {}", crate::made::said(&one))
            })
            .collect()
    };
    (say(came), say(went))
}

/// What the kernel puts in the handle table for each GUI thread, with no call returning it (so no
/// hook sees it made) and takes out when the thread ends: measured by [`crate::made::self_check`].
pub const EACH_GUI_THREAD: &[&str] = &["Event", "IoCompletion"];

/// The handles no hook saw made, by type, less what [`EACH_GUI_THREAD`] says the reading's GUI
/// threads hold.
fn unseen_less_gui(reading: &Reading) -> BTreeMap<String, i64> {
    let mut counts: BTreeMap<String, i64> = reading
        .made
        .tally(Maker::Unseen)
        .into_iter()
        .map(|(kind, count)| (kind, count as i64))
        .collect();
    for kind in EACH_GUI_THREAD {
        *counts.entry(kind.to_string()).or_insert(0) -= reading.gui.len() as i64;
    }
    counts
}

/// `was -> now` for each type whose count differs.
fn kinds_moved<T: Copy + Default + PartialEq + std::fmt::Display>(
    was: &BTreeMap<String, T>,
    now: &BTreeMap<String, T>,
) -> Vec<String> {
    was.keys()
        .chain(now.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|kind| {
            let (a, b) = (
                was.get(kind).copied().unwrap_or_default(),
                now.get(kind).copied().unwrap_or_default(),
            );
            (a != b).then(|| format!("{kind} {a} -> {b}"))
        })
        .collect()
}

/// The gate's report over `readings` (the first is the baseline, after the warm-up) and every
/// check that failed, with the thread pool's workers named by `pool`, the place they begin at.
pub fn judged(readings: &[Reading], pool: &str) -> (String, Vec<String>) {
    let mut report = String::new();
    let mut failed = Vec::new();
    let (Some(first), Some(last)) = (readings.first(), readings.last()) else {
        return ("no readings".to_string(), vec!["no readings".to_string()]);
    };
    for one in readings {
        let total = |maker| one.made.tally(maker).values().sum::<usize>();
        report.push_str(&format!(
            "after summon {}: {} live bytes ({} of them GPUI's task timings), kernel {} GDI {} USER {}, icons answered {} asking {} failed {}; kernel handles made by Flashrail {}, by Windows for Flashrail {}, by Windows {}, by no hook seen {}\n",
            one.round,
            one.bytes,
            one.timings,
            one.kernel,
            one.gdi,
            one.user,
            one.icons.0,
            one.icons.1,
            one.icons.2,
            total(Maker::Flashrail),
            total(Maker::ForFlashrail),
            total(Maker::Windows),
            total(Maker::Unseen),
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
    let user_moved = i64::from(last.user) - i64::from(first.user);
    let gui_moved = last.gui.len() as i64 - first.gui.len() as i64;
    if user_moved != gui_moved {
        let (came, went) = moved(&first.gui, &last.gui);
        failed.push(format!(
            "USER handles after summon {} and summon {}: {} then {}, where the GUI threads went {} -> {} (came: {came:?}; went: {went:?})",
            first.round,
            last.round,
            first.user,
            last.user,
            first.gui.len(),
            last.gui.len()
        ));
    }
    // Kernel handles: Flashrail's own and the unseen, by type, at every reading as at the first.
    for one in readings {
        if !one.made.mismatched.is_empty() || one.made.overflow != 0 {
            failed.push(format!(
                "the handle notes lost track after summon {}: {} past their table, notes naming another type {:?}",
                one.round, one.made.overflow, one.made.mismatched
            ));
        }
    }
    for one in &readings[1..] {
        let (was, now) = (
            first.made.tally(Maker::Flashrail),
            one.made.tally(Maker::Flashrail),
        );
        if was != now {
            let (came, went) = handles_moved(first, one, Maker::Flashrail);
            failed.push(format!(
                "kernel handles made by Flashrail after summon {} and summon {}: {}; came: {came:?}; went: {went:?}",
                first.round,
                one.round,
                kinds_moved(&was, &now).join(", ")
            ));
        }
        let (was, now) = (unseen_less_gui(first), unseen_less_gui(one));
        if was != now {
            let paths: Vec<&str> = crate::made::UNHOOKED
                .iter()
                .map(|(path, _)| *path)
                .collect();
            failed.push(format!(
                "kernel handles no hook saw made after summon {} and summon {}, less an {} for each GUI thread ({} then {}): {} (the paths no hook covers: {})",
                first.round,
                one.round,
                EACH_GUI_THREAD.join(" and an "),
                first.gui.len(),
                one.gui.len(),
                kinds_moved(&was, &now).join(", "),
                paths.join("; ")
            ));
        }
    }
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
    for (maker, who) in [
        (Maker::Flashrail, "Flashrail"),
        (Maker::ForFlashrail, "Windows for Flashrail"),
        (Maker::Windows, "Windows"),
        (Maker::Unseen, "no hook seen"),
    ] {
        report.push_str(&format!(
            "kernel handles made by {who} after summon {}: {:?}\nafter summon {}: {:?}\n",
            first.round,
            first.made.tally(maker),
            last.round,
            last.made.tally(maker)
        ));
    }
    for (maker, who) in [
        (Maker::ForFlashrail, "Windows for Flashrail"),
        (Maker::Windows, "Windows"),
    ] {
        let (came, went) = handles_moved(first, last, maker);
        if !came.is_empty() || !went.is_empty() {
            report.push_str(&format!(
                "kernel handles made by {who} (not judged) came: {came:?}; went: {went:?}\n"
            ));
        }
    }
    report.push_str(&format!(
        "notes of handles closed where no hook saw: {} then {}; notes written over: {} then {} (the last: {:?})\n",
        first.made.stale,
        last.made.stale,
        first.made.overwritten,
        last.made.overwritten,
        last.made.written_over
    ));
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

/// The judgement on readings made up for it: clean ones pass; the pool's own (a worker come or
/// gone with the handles Windows' code made for it, a GUI worker with its USER object, a thread's
/// task timings) and COM's and the TLS stack's workers gone with theirs pass; and each other thing
/// that moved fails, named: a byte, a USER object with no GUI worker, an Event or a Timer
/// Flashrail made more, a File it made fewer, an Event it made kept while one of Windows' went
/// (where a total would have held), one it made at one reading and not the next, a handle no hook
/// saw made, a note that lost track, a thread of Flashrail's.
pub fn self_check() {
    const POOL: &str = "ntdll.dll+0x2c1e0";
    let worker = |tid: u32, gui: bool| {
        format!(
            "{tid}, unnamed (outside, {POOL}{})",
            if gui { ", a GUI thread" } else { "" }
        )
    };
    let crypt = "51, unnamed (outside, crypt32.dll+0x9b320)".to_string();
    let com = "52, unnamed (outside, combase.dll+0x134ff0)".to_string();
    let held = |kind: &str, maker: Maker, at: usize| Held {
        kind: kind.to_string(),
        maker,
        caller: at,
        frames: if at == 0 {
            Vec::new()
        } else {
            vec![at, at + 0x40]
        },
        handle: 0,
        tid: 0,
        start: 0,
        hook: "",
    };
    // Flashrail's own: two Events, a Timer, two Files; Windows': a pool worker's thread handle
    // and its Event, COM's ports, timer, semaphore and event, crypt32's timer, semaphore and
    // event; unseen: the loader's Directory and two Keys.
    let ours = || {
        vec![
            held("Event", Maker::Flashrail, 0x1000),
            held("Event", Maker::Flashrail, 0x1100),
            held("Timer", Maker::Flashrail, 0x1200),
            held("File", Maker::Flashrail, 0x1300),
            held("File", Maker::Flashrail, 0x1300),
        ]
    };
    // What the kernel puts in for each GUI thread, seen by no hook.
    let as_gui = || {
        vec![
            held("Event", Maker::Unseen, 0),
            held("IoCompletion", Maker::Unseen, 0),
        ]
    };
    // A GUI pool worker's: its thread handle and Event, a completion port user32 made for it,
    // and what it holds as a GUI thread.
    let pool_worker = || {
        let mut made = vec![
            held("Thread", Maker::Windows, 0),
            held("Event", Maker::Windows, 0),
            held("IoCompletion", Maker::ForFlashrail, 0x7ffa_0000),
        ];
        made.extend(as_gui());
        made
    };
    let com_worker = || {
        vec![
            held("ALPC Port", Maker::Windows, 0x7ffb_0000),
            held("ALPC Port", Maker::Windows, 0x7ffb_0000),
            held("ALPC Port", Maker::Windows, 0x7ffb_0010),
            held("Timer", Maker::Windows, 0x7ffb_0100),
            held("Semaphore", Maker::Windows, 0x7ffb_0200),
            held("Event", Maker::Windows, 0x7ffb_0300),
        ]
    };
    let crypt_worker = || {
        vec![
            held("Timer", Maker::Windows, 0x7ffc_0100),
            held("Semaphore", Maker::Windows, 0x7ffc_0200),
            held("Event", Maker::Windows, 0x7ffc_0300),
        ]
    };
    let unseen = || {
        vec![
            held("Directory", Maker::Unseen, 0),
            held("Key", Maker::Unseen, 0),
            held("Key", Maker::Unseen, 0),
        ]
    };
    let census = |parts: Vec<Vec<Held>>| crate::made::Census {
        held: parts.into_iter().flatten().collect(),
        ..Default::default()
    };
    // The GUI threads of a list: the pool's GUI workers, and Flashrail's UI thread.
    let gui_of = |threads: &[String]| -> Vec<String> {
        threads
            .iter()
            .filter(|said| said.contains(", a GUI thread") || said.starts_with("flashrail-ui"))
            .cloned()
            .collect()
    };
    let reading = |round, bytes, timings, user, threads: Vec<String>, made| Reading {
        round,
        bytes,
        timings,
        kernel: 600,
        gdi: 40,
        user,
        by_type: BTreeMap::new(),
        made,
        gui: gui_of(&threads),
        threads,
        windows: vec!["GPUI (ui)".to_string()],
        icons: (2, 0, 0),
    };
    let flashrail = "flashrail-ui (Flashrail's)".to_string();
    let base_threads = || {
        vec![
            flashrail.clone(),
            worker(77, true),
            crypt.clone(),
            com.clone(),
        ]
    };
    // The UI thread is a GUI thread too.
    let base_made = || {
        census(vec![
            ours(),
            as_gui(),
            pool_worker(),
            com_worker(),
            crypt_worker(),
            unseen(),
        ])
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
    // The pool's own: a GUI worker came with its handles, its USER object and its task timings;
    // then the first went with all of its; then COM's and crypt32's workers went with theirs.
    let mut threads = base_threads();
    threads.push(worker(78, true));
    let (report, failed) = judge(reading(
        36,
        1728,
        1456,
        31,
        threads,
        census(vec![
            ours(),
            as_gui(),
            pool_worker(),
            pool_worker(),
            com_worker(),
            crypt_worker(),
            unseen(),
        ]),
    ));
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a pool worker's own was judged a leak:\n{report}"
    );
    assert!(report.contains("threads came: [\"78, unnamed"), "{report}");
    let (report, failed) = judge(reading(
        36,
        272,
        0,
        29,
        vec![flashrail.clone(), crypt.clone(), com.clone()],
        census(vec![
            ours(),
            as_gui(),
            com_worker(),
            crypt_worker(),
            unseen(),
        ]),
    ));
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a pool worker gone with its own was judged a leak:\n{report}"
    );
    let (report, failed) = judge(reading(
        36,
        1000,
        728,
        30,
        vec![flashrail.clone(), worker(77, true)],
        census(vec![ours(), as_gui(), pool_worker(), unseen()]),
    ));
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "COM's and crypt32's workers gone with what they made were judged a leak:\n{report}"
    );
    assert!(
        report.contains("ALPC Port made by"),
        "the ports COM's worker took are not named in the report:\n{report}"
    );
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
    let without = |kind: &str, maker: Maker| {
        let mut made = base_made();
        let at = made
            .held
            .iter()
            .position(|one| one.kind == kind && one.maker == maker)
            .expect("a handle to take out");
        made.held.remove(at);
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
    one(
        reading(
            36,
            1000,
            728,
            30,
            base_threads(),
            with(vec![held("Event", Maker::Flashrail, 0x1400)]),
        ),
        "made by Flashrail after summon 18 and summon 36: Event 2 -> 3",
    );
    one(
        reading(
            36,
            1000,
            728,
            30,
            base_threads(),
            with(vec![held("Timer", Maker::Flashrail, 0x1500)]),
        ),
        "Timer 1 -> 2",
    );
    // An Event Flashrail kept while one of a pool worker's went: the total is level.
    let mut kept = without("Event", Maker::Windows);
    kept.held.push(held("Event", Maker::Flashrail, 0x1400));
    one(
        reading(36, 1000, 728, 30, base_threads(), kept),
        "Event 2 -> 3",
    );
    one(
        reading(
            36,
            1000,
            728,
            30,
            base_threads(),
            without("File", Maker::Flashrail),
        ),
        "File 2 -> 1",
    );
    one(
        reading(
            36,
            1000,
            728,
            30,
            base_threads(),
            with(vec![held("Event", Maker::Unseen, 0)]),
        ),
        "for each GUI thread (2 then 2): Event 0 -> 1",
    );
    let mut lost = base_made();
    lost.mismatched
        .push("0x44: a Key noted as made by NtCreateEvent".to_string());
    one(
        reading(36, 1000, 728, 30, base_threads(), lost),
        "the handle notes lost track",
    );
    // (The UI thread was a GUI thread, so its USER object went with it.)
    one(
        reading(
            36,
            1000,
            728,
            29,
            vec![worker(77, true), crypt.clone(), com.clone()],
            census(vec![
                ours(),
                pool_worker(),
                com_worker(),
                crypt_worker(),
                unseen(),
            ]),
        ),
        "Flashrail's threads came: []; went: [\"flashrail-ui",
    );
    // An Event no hook saw made, kept as a GUI pool worker ends (the total is level): named.
    let mut kept = census(vec![
        ours(),
        as_gui(),
        com_worker(),
        crypt_worker(),
        unseen(),
    ]);
    kept.held.push(held("Event", Maker::Unseen, 0));
    one(
        reading(
            36,
            272,
            0,
            29,
            vec![flashrail.clone(), crypt.clone(), com.clone()],
            kept,
        ),
        "no hook saw made after summon 18 and summon 36, less an Event and an IoCompletion for each GUI thread (2 then 1): Event 0 -> 1",
    );
    // An Event Flashrail made at the middle reading and closed by the last fails: every reading
    // is held to the first.
    let (_, failed) = judged(
        &[
            first.clone(),
            reading(
                24,
                1000,
                728,
                30,
                base_threads(),
                with(vec![held("Event", Maker::Flashrail, 0x1400)]),
            ),
            reading(30, 1000, 728, 30, base_threads(), base_made()),
        ],
        POOL,
    );
    assert!(
        failed.len() == 1 && failed[0].contains("summon 24: Event 2 -> 3"),
        "an Event held at the middle reading alone was not named: {failed:?}"
    );
    // A worker that became a GUI thread between the readings brings its USER object.
    let (_, failed) = judge(reading(36, 1000, 728, 31, base_threads(), base_made()));
    assert!(failed.iter().any(|one| one.contains("USER")), "{failed:?}");
    let mut was_plain = first.clone();
    was_plain.threads[1] = worker(77, false);
    was_plain.gui = gui_of(&was_plain.threads);
    was_plain.user = 29;
    for kind in EACH_GUI_THREAD {
        let at = was_plain
            .made
            .held
            .iter()
            .position(|one| one.kind == *kind && one.maker == Maker::Unseen)
            .expect("a GUI thread's own");
        was_plain.made.held.remove(at);
    }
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
    // So does a thread of Flashrail's that became a GUI thread.
    let mut turned = reading(36, 1000, 728, 31, base_threads(), base_made());
    turned
        .gui
        .push("4242, flashrail-runtime (Flashrail's)".to_string());
    turned.made.held.extend(as_gui());
    let (_, failed) = judge(turned);
    assert_eq!(
        failed,
        Vec::<String>::new(),
        "a thread of Flashrail's turned GUI with its USER object was judged a leak"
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
