//! The cycle gates' allocator: the app's counting allocator, which while armed also notes each
//! allocation's size and the stack that made it, so live bytes a cycle case cannot account for
//! are named by their owner ("attribute before acting", Native_Resource_Standard), and which keeps
//! a gate's own readings out of the bytes it compares ([`own`]). The real-window suite and the
//! core's `tests/memory.rs` both install it as their `#[global_allocator]`, including this file
//! by `#[path]`.
//!
//! Armed with [`arm`], read with [`live`]: every allocation made since the arming and still
//! live, grouped by its stack, largest first, each stack symbolized with dbghelp from this
//! executable's PDB. The notes live in a fixed table outside the heap (65,536 slots), so noting
//! moves no live byte the counting allocator reads; an allocation that finds no slot is counted
//! as dropped, and a report says how many. [`self_check`] runs on every run of this binary.
//!
//! Inside the allocator nothing allocates: the stack is taken with `RtlCaptureStackBackTrace`,
//! and a thread already inside a note (a nested allocation) is not noted again.

#![allow(dead_code)]

use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use flashrail_core::resources::Counting;
use windows::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;

/// The return addresses kept per allocation, after the allocator's own frames.
const FRAMES: usize = 20;
const SLOTS: usize = 1 << 16;
/// How far a note looks for a slot before it is dropped.
const PROBES: usize = 128;
const EMPTY: usize = 0;
const GONE: usize = 1;

#[derive(Clone, Copy)]
struct Slot {
    at: usize,
    size: usize,
    frames: [usize; FRAMES],
}

struct Table(UnsafeCell<[Slot; SLOTS]>);
// SAFETY: every access holds `LOCK`.
unsafe impl Sync for Table {}

static TABLE: Table = Table(UnsafeCell::new(
    [Slot {
        at: EMPTY,
        size: 0,
        frames: [0; FRAMES],
    }; SLOTS],
));
static LOCK: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);
/// Whether the table may hold a note, so a free looks for one only then.
static HOLDING: AtomicBool = AtomicBool::new(false);
static DROPPED: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// Set while this thread is inside a note, so an allocation inside it is not noted.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
    /// Set while this thread builds a cycle gate's reading ([`own`]).
    static GATES_OWN: Cell<bool> = const { Cell::new(false) };
}

/// The blocks a cycle gate's own readings hold, wherever they are freed: their address and
/// size, in a fixed table outside the heap like the notes', so keeping them moves nothing.
const OWN_SLOTS: usize = 1 << 14;

#[derive(Clone, Copy)]
struct OwnSlot {
    at: usize,
    size: usize,
}

struct OwnTable(UnsafeCell<[OwnSlot; OWN_SLOTS]>);
// SAFETY: every access holds `OWN_LOCK`.
unsafe impl Sync for OwnTable {}

static OWN_TABLE: OwnTable = OwnTable(UnsafeCell::new(
    [OwnSlot {
        at: EMPTY,
        size: 0,
    }; OWN_SLOTS],
));
static OWN_LOCK: AtomicBool = AtomicBool::new(false);
/// Whether the own table may hold a block, so a free looks for one only then.
static OWN_HOLDING: AtomicBool = AtomicBool::new(false);
/// The bytes the own table's blocks hold.
static OWN_LIVE: AtomicUsize = AtomicUsize::new(0);
/// Blocks made under [`own`] that found no slot: a reading taken with any is not exact.
static OWN_DROPPED: AtomicUsize = AtomicUsize::new(0);

fn own_locked<T>(work: impl FnOnce(&mut [OwnSlot; OWN_SLOTS]) -> T) -> T {
    while OWN_LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        std::hint::spin_loop();
    }
    // SAFETY: the lock is held.
    let out = work(unsafe { &mut *OWN_TABLE.0.get() });
    OWN_LOCK.store(false, Ordering::Release);
    out
}

fn own_home(at: usize) -> usize {
    (at >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) % OWN_SLOTS
}

/// Notes `at` as one of the gate's own blocks.
fn keep_own(at: usize, size: usize) {
    OWN_HOLDING.store(true, Ordering::SeqCst);
    let kept = own_locked(|table| {
        let start = own_home(at);
        for probe in 0..PROBES {
            let slot = &mut table[(start + probe) % OWN_SLOTS];
            if slot.at == EMPTY || slot.at == GONE {
                *slot = OwnSlot { at, size };
                return true;
            }
        }
        false
    });
    if kept {
        OWN_LIVE.fetch_add(size, Ordering::SeqCst);
    } else {
        OWN_DROPPED.fetch_add(1, Ordering::SeqCst);
    }
}

/// Lets `at` go from the gate's own blocks, if it is one, and says whether it was.
fn let_go_own(at: usize) -> bool {
    if !OWN_HOLDING.load(Ordering::Relaxed) {
        return false;
    }
    let size = own_locked(|table| {
        let start = own_home(at);
        for probe in 0..PROBES {
            let slot = &mut table[(start + probe) % OWN_SLOTS];
            if slot.at == at {
                slot.at = GONE;
                return Some(slot.size);
            }
            if slot.at == EMPTY {
                return None;
            }
        }
        None
    });
    if let Some(size) = size {
        OWN_LIVE.fetch_sub(size, Ordering::SeqCst);
    }
    size.is_some()
}

/// Runs `work` as the cycle gate's own: every block this thread makes meanwhile, and every block
/// one of those grows into, is kept out of the live bytes a reading compares ([`own_live`]),
/// until it is freed, by whichever thread frees it. Another thread's allocations meanwhile are
/// counted as ever, so nothing the app does while a reading is built is left out (L1FIX7 M14:
/// a before-and-after of the process-wide count took those out too).
pub fn own<T>(work: impl FnOnce() -> T) -> T {
    let was = GATES_OWN.with(|own| own.replace(true));
    let out = work();
    GATES_OWN.with(|own| own.set(was));
    out
}

/// The bytes the gate's own blocks hold now, and how many found no slot (a reading is exact only
/// while that is 0).
pub fn own_live() -> (usize, usize) {
    (
        OWN_LIVE.load(Ordering::SeqCst),
        OWN_DROPPED.load(Ordering::SeqCst),
    )
}

/// Live bytes as a cycle gate compares them: Rust's, less the gate's own blocks. Fails when a
/// block made under [`own`] found no slot, since the figure would then be off by it.
pub fn live_not_own(bytes: usize) -> usize {
    let (own, dropped) = own_live();
    assert_eq!(dropped, 0, "{dropped} of the cycle gate's own blocks found no slot");
    bytes.saturating_sub(own)
}

fn locked<T>(work: impl FnOnce(&mut [Slot; SLOTS]) -> T) -> T {
    while LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        std::hint::spin_loop();
    }
    // SAFETY: the lock is held.
    let out = work(unsafe { &mut *TABLE.0.get() });
    LOCK.store(false, Ordering::Release);
    out
}

fn home(at: usize) -> usize {
    (at >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) % SLOTS
}

fn note(at: usize, size: usize) {
    if GATES_OWN.with(Cell::get) {
        keep_own(at, size);
        return;
    }
    if !ARMED.load(Ordering::Relaxed) || INSIDE.with(Cell::get) {
        return;
    }
    INSIDE.with(|inside| inside.set(true));
    let mut taken = [std::ptr::null_mut::<core::ffi::c_void>(); FRAMES];
    // SAFETY: a buffer of FRAMES pointers.
    unsafe {
        RtlCaptureStackBackTrace(2, &mut taken, None);
    }
    let frames = taken.map(|frame| frame as usize);
    let kept = locked(|table| {
        let start = home(at);
        for probe in 0..PROBES {
            let slot = &mut table[(start + probe) % SLOTS];
            if slot.at == EMPTY || slot.at == GONE {
                *slot = Slot { at, size, frames };
                return true;
            }
        }
        false
    });
    if !kept {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
    INSIDE.with(|inside| inside.set(false));
}

fn unnote(at: usize) {
    if !HOLDING.load(Ordering::Relaxed) {
        return;
    }
    locked(|table| {
        let start = home(at);
        for probe in 0..PROBES {
            let slot = &mut table[(start + probe) % SLOTS];
            if slot.at == at {
                slot.at = GONE;
                return;
            }
            if slot.at == EMPTY {
                return;
            }
        }
    });
}

/// The counting allocator, noting while armed.
pub struct Noting;

// SAFETY: every call is passed to the counting allocator unchanged; the notes only observe it.
unsafe impl GlobalAlloc for Noting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { Counting.alloc(layout) };
        if !p.is_null() {
            note(p as usize, layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { Counting.alloc_zeroed(layout) };
        if !p.is_null() {
            note(p as usize, layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if !let_go_own(ptr as usize) {
            unnote(ptr as usize);
        }
        // SAFETY: the caller's contract, passed on.
        unsafe { Counting.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { Counting.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            // A block of the gate's grows into one of the gate's, on any thread.
            if let_go_own(ptr as usize) {
                keep_own(p as usize, new_size);
            } else {
                unnote(ptr as usize);
                note(p as usize, new_size);
            }
        }
        p
    }
}

/// Starts noting, from an empty table.
pub fn arm() {
    ARMED.store(false, Ordering::SeqCst);
    locked(|table| {
        for slot in table.iter_mut() {
            slot.at = EMPTY;
        }
    });
    DROPPED.store(0, Ordering::SeqCst);
    HOLDING.store(true, Ordering::SeqCst);
    ARMED.store(true, Ordering::SeqCst);
}

/// One group of live allocations with one stack.
#[derive(Debug, Clone)]
pub struct Group {
    pub bytes: usize,
    pub count: usize,
    /// The stack, innermost first, past the allocator's and the standard library's own frames.
    pub frames: Vec<String>,
}

/// What is live of what was noted since [`arm`], grouped by stack, largest first, and how many
/// allocations found no slot; noting stops.
pub fn live() -> (Vec<Group>, usize) {
    ARMED.store(false, Ordering::SeqCst);
    let mut held: Vec<Slot> = Vec::with_capacity(SLOTS);
    locked(|table| {
        held.extend(table.iter().filter(|slot| slot.at > GONE).copied());
        for slot in table.iter_mut() {
            slot.at = EMPTY;
        }
    });
    HOLDING.store(false, Ordering::SeqCst);
    let mut groups: std::collections::HashMap<[usize; FRAMES], (usize, usize)> =
        std::collections::HashMap::new();
    for slot in &held {
        let entry = groups.entry(slot.frames).or_insert((0, 0));
        entry.0 += slot.size;
        entry.1 += 1;
    }
    let mut out: Vec<Group> = groups
        .into_iter()
        .map(|(frames, (bytes, count))| Group {
            bytes,
            count,
            frames: crate::symbols::named(&frames),
        })
        .collect();
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.frames.cmp(&b.frames)));
    (out, DROPPED.load(Ordering::SeqCst))
}

/// What is live of what was noted, by stack: bytes and count.
pub type Snapshot = std::collections::HashMap<[usize; FRAMES], (usize, usize)>;

/// [`live`] without stopping: what is held now of what was noted since [`arm`], by stack. Its
/// own allocations are not noted (noting is paused while it reads), but they are counted, so a
/// caller that keeps the snapshot accounts for them as it does any other reading's.
pub fn snapshot() -> Snapshot {
    const CHUNK: usize = 4096;
    let was = ARMED.swap(false, Ordering::SeqCst);
    let mut out = Snapshot::with_capacity(1 << 12);
    let mut held: Vec<Slot> = Vec::with_capacity(CHUNK);
    for from in (0..SLOTS).step_by(CHUNK) {
        held.clear();
        locked(|table| {
            held.extend(table[from..from + CHUNK].iter().filter(|slot| slot.at > GONE).copied());
        });
        for slot in &held {
            let entry = out.entry(slot.frames).or_insert((0, 0));
            entry.0 += slot.size;
            entry.1 += 1;
        }
    }
    ARMED.store(was, Ordering::SeqCst);
    out
}

/// The stacks whose live bytes differ between two snapshots, each as (change in bytes, change in
/// count, frames), the smallest change first: what a reading that fell by a few bytes lost, and
/// whose it was.
pub fn changes(before: &Snapshot, after: &Snapshot) -> Vec<(i64, i64, Vec<String>)> {
    let mut out: Vec<(i64, i64, Vec<String>)> = before
        .keys()
        .chain(after.keys())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .filter_map(|frames| {
            let (b, n) = before.get(frames).copied().unwrap_or((0, 0));
            let (b2, n2) = after.get(frames).copied().unwrap_or((0, 0));
            (b != b2).then(|| {
                (
                    b2 as i64 - b as i64,
                    n2 as i64 - n as i64,
                    crate::symbols::named(frames),
                )
            })
        })
        .collect();
    out.sort_by(|a, b| a.0.abs().cmp(&b.0.abs()).then_with(|| a.2.cmp(&b.2)));
    out
}

/// The groups as lines for a case's message: `bytes in count from frame < frame < ..`.
pub fn lines(groups: &[Group], most: usize) -> Vec<String> {
    groups
        .iter()
        .take(most)
        .map(|group| {
            format!(
                "{} B in {} from {}",
                group.bytes,
                group.count,
                group
                    .frames
                    .iter()
                    .take(6)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" < ")
            )
        })
        .collect()
}

/// The gate's own blocks: a block made under [`own`] is counted as its own until freed, by
/// whichever thread frees it, a block it grows into stays its own, and a block another thread
/// makes meanwhile is not.
pub fn own_self_check() {
    let (before, dropped) = own_live();
    assert_eq!(dropped, 0, "the own blocks' self-check began with dropped blocks");
    let (start, finish) = (
        std::sync::Arc::new(std::sync::Barrier::new(2)),
        std::sync::Arc::new(std::sync::Barrier::new(2)),
    );
    let (s, f) = (start.clone(), finish.clone());
    let other = std::thread::spawn(move || {
        s.wait();
        let made = std::hint::black_box(vec![3u8; 5_000]);
        f.wait();
        made
    });
    let mut kept = own(|| {
        start.wait();
        finish.wait();
        std::hint::black_box(Vec::<u8>::with_capacity(777))
    });
    let theirs = other.join().expect("the other thread");
    assert_eq!(
        own_live().0,
        before + 777,
        "a block made under own is not counted as the gate's alone"
    );
    kept.reserve_exact(2_000);
    assert_eq!(
        own_live().0,
        before + kept.capacity(),
        "a block of the gate's grown outside own is not still the gate's"
    );
    std::thread::spawn(move || drop(kept)).join().expect("a thread that frees");
    assert_eq!(
        own_live().0,
        before,
        "a block of the gate's freed on another thread is still counted"
    );
    drop(theirs);
}

/// A leak this check makes on purpose, from a function of its own, must be named by it.
#[inline(never)]
fn the_notes_self_check_keeps_this(kept: &mut Vec<Box<[u8; 728]>>) {
    kept.push(Box::new([7u8; 728]));
}

/// The notes see a known allocation, by its size and its maker, and miss one freed.
pub fn self_check() {
    let mut kept = Vec::with_capacity(1);
    arm();
    the_notes_self_check_keeps_this(&mut kept);
    drop(std::hint::black_box(Box::new([1u8; 999])));
    let (groups, dropped) = live();
    assert_eq!(dropped, 0, "the notes' self-check dropped notes");
    let found = groups
        .iter()
        .find(|group| group.bytes == 728)
        .unwrap_or_else(|| {
            panic!(
                "the notes' self-check: no 728-byte group in {:?}",
                lines(&groups, 10)
            )
        });
    assert!(
        found
            .frames
            .iter()
            .any(|frame| frame.contains("the_notes_self_check_keeps_this")),
        "the notes' self-check: the 728 bytes were not named by their maker: {:?} ({})",
        found.frames,
        crate::symbols::loaded_for(
            the_notes_self_check_keeps_this as fn(&mut Vec<Box<[u8; 728]>>) as usize
        )
    );
    assert!(
        !groups.iter().any(|group| group.bytes == 999),
        "the notes' self-check: a freed allocation was still noted"
    );
    drop(kept);
}
