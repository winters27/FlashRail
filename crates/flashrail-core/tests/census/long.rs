//! The long run: whether the process's totals stop climbing over many cycles (D249 b). Both cycle
//! gates include this file by `#[path]`: the core's (`tests/memory.rs`) and the real-window
//! suite's.
//!
//! **The rule** ([`climbs`]). After a warm-up of [`WARM_UP`] cycles one [`Level`] is read at
//! rest, then one more after each of [`SPANS`] stretches of [`SPAN`] cycles. A total is climbing
//! when it is higher after 9 or 10 of the 10 stretches than before them, or higher after 8 and
//! never lower. A stretch in which a thread ended is judged for the threads total alone (the
//! ending takes the thread's own blocks and handles with it), the rule then counting over the
//! stretches judged; more than [`ENDED_MOST`] such stretches fail the run. Only something kept at
//! every use does that. A step that stays, a fall, and a
//! total that goes up and down all pass, so Windows' own workers, which make and close their
//! state on clocks of their own, cannot fail it; and for them to hide a leak they would have to
//! close as many of the same type as the leak made, inside most of the ten stretches.
//!
//! **Every total is judged**, whoever made what it counts ([`level`]): kernel handles by type,
//! GDI and USER objects, threads, Rust's live bytes, the process heap's busy blocks and bytes that
//! are not Rust's (a kept COM object holds these and nothing else), and private bytes. Nothing is
//! attributed and nothing is allowed for. The hooks' notes only name what climbed
//! ([`newcomers`]).
//!
//! Not read: heaps other than the process heap (locking a heap made without serialization is
//! undefined; their growth shows in private bytes), and what is let go again within a rest.
//! So memory kept outside the process heap (a DLL's own heap, `VirtualAlloc`) fails a summons
//! run only from about 26 KB a summon (one [`PRIVATE_UNIT`] a stretch of [`SPAN`]), and is not
//! bounded in a fold run, whose private bytes wander by megabytes.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

/// Cycles before the first level.
pub const WARM_UP: u32 = 20;
/// Cycles in a stretch: twice the Resource Standard's cycle unit, because the process heap's
/// blocks that are not Rust's moved by up to 23 between two levels with nothing kept (a thread
/// ending takes its blocks with it). One unit kept a cycle is 40 a stretch.
pub const SPAN: u32 = 40;
/// Stretches judged. The rule in [`climbs`] is written for ten.
pub const SPANS: usize = 10;
/// The most stretches with a thread ending a run may have and still be judged: past it, too few
/// are left for the rule to mean anything. Measured 2026-11-27: warm-up threads ended in three or
/// four of ten in the real summons run; four judged stretches still need three rises to fail.
pub const ENDED_MOST: usize = 6;
/// Private bytes are read in units of 1 MB, so a still process reads the same at most levels:
/// the real window's commit wanders between rests, by megabytes while it folds.
pub const PRIVATE_UNIT: usize = 1024 * 1024;
/// The unit the process heap's bytes that are not Rust's are read in: the real window's wander by
/// tens of kilobytes between rests.
pub const HEAP_BYTES_UNIT: usize = 65536;
/// How many threads fill arc-swap's list ([`saturate`]): above the 500 workers Windows' thread
/// pool has by default plus every cap of Flashrail's own.
pub const SATURATION: usize = 1024;

type Raw = *mut core::ffi::c_void;

/// `PROCESS_HEAP_ENTRY` as `HeapWalk` fills it on x64: 40 bytes.
#[repr(C)]
struct Entry {
    data: Raw,
    size: u32,
    overhead: u8,
    region: u8,
    flags: u16,
    rest: [u64; 3],
}

// Called bare, so both test binaries build this file whatever `windows` features each has.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetProcessHeap() -> Raw;
    fn HeapLock(heap: Raw) -> i32;
    fn HeapUnlock(heap: Raw) -> i32;
    fn HeapWalk(heap: Raw, entry: *mut Entry) -> i32;
    fn HeapAlloc(heap: Raw, flags: u32, bytes: usize) -> Raw;
    fn HeapFree(heap: Raw, flags: u32, block: Raw) -> i32;
}

/// The process heap's busy blocks and the bytes they hold: Rust's allocations (`System` asks this
/// heap) and everything Windows' own code asks of it. Nothing is allocated while the heap's lock
/// is held. (0, 0) when the heap would not be locked.
pub fn heap() -> (usize, usize) {
    const BUSY: u16 = 0x4;
    let (mut blocks, mut bytes) = (0usize, 0usize);
    // SAFETY: the process's own heap, which is serialized and never closed; the entry is owned,
    // zeroed to start the walk, and the lock is released before returning.
    unsafe {
        let heap = GetProcessHeap();
        if heap.is_null() || HeapLock(heap) == 0 {
            return (0, 0);
        }
        let mut entry = Entry {
            data: std::ptr::null_mut(),
            size: 0,
            overhead: 0,
            region: 0,
            flags: 0,
            rest: [0; 3],
        };
        while HeapWalk(heap, &mut entry) != 0 {
            if entry.flags & BUSY != 0 {
                blocks += 1;
                bytes += entry.size as usize;
            }
        }
        HeapUnlock(heap);
    }
    (blocks, bytes)
}

/// The process heap's busy blocks and bytes that Rust did not ask for: [`heap`] less what the
/// counting allocator holds live, the gate's own blocks included on both sides.
fn heap_not_rusts() -> (i64, i64) {
    let (blocks, bytes) = heap();
    let live = flashrail_core::resources::live()
        .expect("the counting allocator is installed, so live blocks are counted");
    assert!(blocks > 0, "the process heap could not be walked");
    (
        blocks as i64 - live.blocks as i64,
        bytes as i64 - live.bytes as i64,
    )
}

/// Every total of the process after `round` cycles.
#[derive(Clone, Debug, Default)]
pub struct Level {
    pub round: u32,
    pub totals: BTreeMap<String, i64>,
}

/// The level now, read at rest. `rust_bytes` is Rust's live bytes as a gate compares them (less
/// the gate's own blocks: in the core one reading at a quiet rest, in the real window the least
/// over the rest's steady samples) and `process` the process's figures at the rest, read the same
/// way. Called as the gate's own (`made::reading`, `notes::own`).
pub fn level(round: u32, rust_bytes: usize, process: &flashrail_core::resources::Process) -> Level {
    let mut totals = BTreeMap::new();
    let mut all = 0i64;
    for (kind, count) in crate::handles::by_type() {
        all += count as i64;
        totals.insert(format!("kernel handles, {kind}"), count as i64);
    }
    totals.insert("kernel handles, all types".to_string(), all);
    totals.insert("GDI objects".to_string(), i64::from(process.gdi_objects));
    totals.insert("USER objects".to_string(), i64::from(process.user_objects));
    totals.insert("threads".to_string(), crate::handles::listed().len() as i64);
    totals.insert("Rust's live bytes".to_string(), rust_bytes as i64);
    totals.insert(
        format!("private bytes, in units of {PRIVATE_UNIT}"),
        (process.commit / PRIVATE_UNIT) as i64,
    );
    // Last, with nothing allocated between the walk and the allocator's count.
    let (blocks, bytes) = heap_not_rusts();
    totals.insert("process heap blocks not Rust's".to_string(), blocks);
    totals.insert(
        format!("process heap bytes not Rust's, in units of {HEAP_BYTES_UNIT}"),
        bytes / HEAP_BYTES_UNIT as i64,
    );
    Level { round, totals }
}

/// The long run's report over `levels` and every total that is climbing: of the `n` stretches
/// judged, higher after `n - 1` or all of them, or after `n - 2` and never lower. A stretch in
/// which the threads total fell is judged for the threads total only; with no thread ending, `n`
/// is ten. More than [`ENDED_MOST`] stretches with a thread ending fails the run. A total a level
/// does not hold is 0 there.
pub fn climbs(levels: &[Level]) -> (String, Vec<String>) {
    if levels.len() != SPANS + 1 {
        let why = format!(
            "{} levels were read where {} are judged",
            levels.len(),
            SPANS + 1
        );
        return (format!("{why}\n"), vec![why]);
    }
    let mut report = format!(
        "the long run's levels, read at rest after cycles {:?}:\n",
        levels.iter().map(|one| one.round).collect::<Vec<_>>()
    );
    let mut climbing = Vec::new();
    let mut still = Vec::new();
    // A stretch in which a thread ended is judged for the threads total only: the ending takes
    // that thread's blocks, handles and bytes with it, a fall that says nothing about what the
    // cycles keep. Threads made during the warm-up end on their own clocks, minutes in.
    let threads: Vec<i64> = levels
        .iter()
        .map(|one| one.totals.get("threads").copied().unwrap_or(0))
        .collect();
    let judged: Vec<bool> = threads.windows(2).map(|pair| pair[1] >= pair[0]).collect();
    let ended = judged.iter().filter(|one| !**one).count();
    if ended > ENDED_MOST {
        let why = format!(
            "a thread ended in {ended} of {SPANS} stretches ({threads:?}), more than \
             {ENDED_MOST}, leaving too few to judge"
        );
        report.push_str(&format!("  {why}\n"));
        climbing.push(why);
    }
    let names: BTreeSet<&String> = levels.iter().flat_map(|one| one.totals.keys()).collect();
    for name in names {
        let series: Vec<i64> = levels
            .iter()
            .map(|one| one.totals.get(name).copied().unwrap_or(0))
            .collect();
        if series.windows(2).all(|pair| pair[1] == pair[0]) {
            still.push(format!("{name} {}", series[0]));
            continue;
        }
        let pairs: Vec<&[i64]> = series
            .windows(2)
            .zip(&judged)
            .filter(|(_, judged)| **judged || name == "threads")
            .map(|(pair, _)| pair)
            .collect();
        let n = pairs.len();
        let rises = pairs.iter().filter(|pair| pair[1] > pair[0]).count();
        let falls = pairs.iter().filter(|pair| pair[1] < pair[0]).count();
        let line = format!(
            "{name}: {series:?}, higher after {rises} of the {n} stretches judged and lower \
             after {falls}"
        );
        report.push_str(&format!("  {line}\n"));
        if n >= 2 && (rises + 1 >= n || (rises + 2 == n && falls == 0)) {
            climbing.push(line);
        }
    }
    report.push_str(&format!(
        "  the same at every level: {}\n",
        still.join(", ")
    ));
    (report, climbing)
}

/// Every handle a hook saw made that is open in `last` and was not in `first`, grouped by type
/// and by who made it, the largest groups first: what a climbing handle total is named by. For
/// the failure's text only; nothing is judged by it.
pub fn newcomers(first: &crate::made::Census, last: &crate::made::Census) -> Vec<String> {
    let was: BTreeSet<(usize, u64)> = first
        .held
        .iter()
        .map(|one| (one.handle, one.seq))
        .collect();
    let mut groups: BTreeMap<String, usize> = BTreeMap::new();
    for one in last
        .held
        .iter()
        .filter(|one| one.seq != 0 && !was.contains(&(one.handle, one.seq)))
    {
        *groups
            .entry(format!(
                "{} {:?} by {}",
                one.kind,
                one.maker,
                crate::made::said(one)
            ))
            .or_insert(0) += 1;
    }
    let mut lines: Vec<(usize, String)> = groups.into_iter().map(|(who, count)| (count, who)).collect();
    lines.sort_by(|a, b| b.cmp(a));
    lines
        .into_iter()
        .take(24)
        .map(|(count, who)| format!("{count} x {who}"))
        .collect()
}

/// Starts `threads` threads that each run `touch` and then hold still until every thread that
/// started has, so that many threads hold whatever `touch` gives a thread at the same moment;
/// then lets them go and joins every one before returning.
///
/// Joined, not only ended: `std::thread::scope` returns once each thread has handed back its
/// result, before the thread drops its closure and runs its thread-local destructors (where
/// arc-swap puts its node into cooldown), so a process-wide count read straight after a bare scope
/// is read mid-teardown. Held by a count and a release flag rather than a fixed-size barrier, and
/// nothing panics inside the scope: a thread that would not start, or a `touch` that panicked,
/// fails the call only after every thread that started has been let go and joined, so neither can
/// leave the others waiting forever.
pub fn saturate_with(threads: usize, touch: &(dyn Fn() + Sync)) {
    use std::sync::{Condvar, Mutex};
    // How many threads have run `touch` and hold still, and whether they are let go. The main
    // thread waits on `more_held` for the count; the threads wait on `let_go`.
    let state = Mutex::new((0usize, false));
    let (more_held, let_go) = (Condvar::new(), Condvar::new());
    let (started, refused, panicked) = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        let mut refused = None;
        for _ in 0..threads {
            let spawned = std::thread::Builder::new()
                .stack_size(64 * 1024)
                .spawn_scoped(scope, || {
                    let touched =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(touch)).is_ok();
                    let mut held = state.lock().unwrap_or_else(|p| p.into_inner());
                    held.0 += 1;
                    more_held.notify_one();
                    while !held.1 {
                        held = let_go.wait(held).unwrap_or_else(|p| p.into_inner());
                    }
                    touched
                });
            match spawned {
                Ok(handle) => handles.push(handle),
                Err(why) => {
                    // The first refusal ends the starting. Said after the scope: a panic here
                    // would leave the threads already started waiting to be let go.
                    refused = Some(why);
                    break;
                }
            }
        }
        let started = handles.len();
        let mut held = state.lock().unwrap_or_else(|p| p.into_inner());
        while held.0 < started {
            held = more_held.wait(held).unwrap_or_else(|p| p.into_inner());
        }
        held.1 = true;
        let_go.notify_all();
        drop(held);
        let mut panicked = 0usize;
        for handle in handles {
            if !handle.join().unwrap_or(false) {
                panicked += 1;
            }
        }
        (started, refused, panicked)
    });
    if let Some(why) = refused {
        panic!("only {started} of {threads} saturation threads started: {why}");
    }
    assert_eq!(
        panicked, 0,
        "{panicked} of {threads} saturation threads panicked in what they were given to touch"
    );
}

/// Fills arc-swap's list of per-thread nodes to [`SATURATION`]: arc-swap keeps one 128-byte node
/// for every thread that held one at the same moment and never frees it, so the list grows to the
/// most threads that ever read an `ArcSwap` at once. `touch` reads one of flashrail-core's. Run
/// before a cycle gate's first cycle, the list cannot grow inside its readings unless more than
/// [`SATURATION`] threads hold a node at once, which the exact byte rule then fails.
pub fn saturate(touch: &(dyn Fn() + Sync)) {
    saturate_with(SATURATION, touch);
}

/// The rule on series made up for it, and the heap reading on blocks made for it.
pub fn self_check() {
    let run = |series: &[i64]| -> Vec<String> {
        let levels: Vec<Level> = series
            .iter()
            .enumerate()
            .map(|(at, value)| Level {
                round: WARM_UP + at as u32 * SPAN,
                totals: BTreeMap::from([
                    ("made up".to_string(), *value),
                    ("still".to_string(), 7),
                ]),
            })
            .collect();
        climbs(&levels).1
    };
    for (what, series) in [
        ("level", [5i64; 11]),
        ("one step up that stays", [5, 5, 5, 5, 6, 6, 6, 6, 6, 6, 6]),
        ("one fall that stays", [5, 5, 5, 2, 2, 2, 2, 2, 2, 2, 2]),
        ("up and down by turns", [5, 6, 5, 6, 5, 6, 5, 6, 5, 6, 5]),
        ("higher after seven, level after three", [0, 1, 2, 3, 3, 4, 5, 5, 6, 7, 7]),
        ("higher after eight, lower after two", [0, 1, 2, 3, 4, 0, 1, 2, 3, 0, 1]),
        ("lower after every stretch", [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0]),
    ] {
        assert_eq!(
            run(&series),
            Vec::<String>::new(),
            "the long run's rule failed a total that is {what}"
        );
    }
    for (what, series) in [
        ("higher after every stretch", [0i64, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        ("higher after nine, lower after one", [0, 1, 2, 3, 4, 5, 3, 4, 5, 6, 7]),
        ("higher after eight, level after two, never lower", [0, 1, 2, 3, 4, 4, 5, 6, 7, 7, 8]),
        ("twenty a stretch under a jitter of three", [3, 20, 43, 61, 80, 103, 119, 142, 160, 183, 200]),
    ] {
        let failed = run(&series);
        assert!(
            failed.len() == 1 && failed[0].starts_with("made up:"),
            "the long run's rule passed a total that is {what}: {failed:?}"
        );
    }
    // A total first met at the sixth level and level from there is one rise.
    let mut levels: Vec<Level> = (0..=SPANS as u32)
        .map(|at| Level {
            round: at,
            totals: BTreeMap::from([("still".to_string(), 7)]),
        })
        .collect();
    for one in &mut levels[5..] {
        one.totals.insert("kernel handles, Late".to_string(), 2);
    }
    assert_eq!(climbs(&levels).1, Vec::<String>::new(), "a total first met late");
    assert_eq!(climbs(&levels[1..]).1.len(), 1, "ten levels were judged as eleven");
    // Stretches in which a thread ended are not judged for other totals. From a real summons
    // run (2026-11-27, `sill-cd4-cargo-win-20261127-150555-22544`): the process heap's blocks
    // fell only where warm-up threads ended, and rose in every other stretch, one block a
    // summon. With the thread-ended stretches left out it is climbing; under the plain rule it
    // passed, eight rises and two falls.
    let with_threads = |threads: &[i64], blocks: &[i64]| -> Vec<String> {
        let levels: Vec<Level> = threads
            .iter()
            .zip(blocks)
            .enumerate()
            .map(|(at, (threads, blocks))| Level {
                round: WARM_UP + at as u32 * SPAN,
                totals: BTreeMap::from([
                    ("threads".to_string(), *threads),
                    ("blocks".to_string(), *blocks),
                ]),
            })
            .collect();
        climbs(&levels).1
    };
    let failed = with_threads(
        &[38, 37, 33, 33, 33, 31, 31, 31, 31, 31, 31],
        &[28753, 28771, 28759, 28790, 28831, 28774, 28809, 28846, 28915, 28948, 28984],
    );
    assert!(
        failed.len() == 1 && failed[0].starts_with("blocks:"),
        "the long run's rule passed blocks that rise in every stretch no thread ended in: \
         {failed:?}"
    );
    assert_eq!(
        with_threads(
            &[30; 11],
            &[28358, 28362, 28350, 28371, 28349, 28360, 28344, 28366, 28352, 28361, 28345],
        ),
        Vec::<String>::new(),
        "the long run's rule failed blocks that wander with every thread kept"
    );
    let failed = with_threads(&[10, 9, 8, 7, 6, 5, 4, 3, 3, 3, 3], &[100; 11]);
    assert!(
        failed.len() == 1 && failed[0].starts_with("a thread ended in 7 of"),
        "the long run judged a run with a thread ending in seven stretches: {failed:?}"
    );
    // The sabotage run of the window list's thread per summon (2026-11-27,
    // `sill-cd4fix-cargo-win-20261127-200552-30768`): threads ended in four stretches, and the
    // blocks rose in all six judged.
    let failed = with_threads(
        &[38, 37, 33, 33, 33, 31, 31, 31, 30, 30, 30],
        &[28551, 28566, 28554, 28585, 28635, 28565, 28595, 28635, 28631, 28657, 28694],
    );
    assert!(
        failed.len() == 1 && failed[0].starts_with("blocks:"),
        "the long run's rule passed a run with threads ending in four stretches: {failed:?}"
    );
    // The heap reading: three blocks asked of the process heap are three more busy blocks that
    // are not Rust's, holding at least what was asked, and gone when freed. Another thread's
    // allocation in the same moment spoils a try, so the first clean try of ten counts.
    let mut tries = [((0i64, 0i64), (0i64, 0i64), (0i64, 0i64)); 10];
    let mut clean = false;
    for one in &mut tries {
        let before = heap_not_rusts();
        // SAFETY: three blocks of the process heap, freed below.
        let made: [Raw; 3] = unsafe {
            let heap = GetProcessHeap();
            [
                HeapAlloc(heap, 0, 1000),
                HeapAlloc(heap, 0, 1000),
                HeapAlloc(heap, 0, 1000),
            ]
        };
        let with = heap_not_rusts();
        for block in made {
            // SAFETY: a block made above, freed once.
            unsafe { HeapFree(GetProcessHeap(), 0, block) };
        }
        let after = heap_not_rusts();
        *one = (before, with, after);
        if with.0 - before.0 == 3 && with.1 - before.1 >= 3000 && after == before {
            clean = true;
            break;
        }
    }
    assert!(
        clean,
        "three blocks of the process heap were not read as three busy blocks that are not Rust's \
         in any of ten tries (before, with, after; blocks then bytes): {tries:?}"
    );
}
