//! The fakes, the one memory state and the generator, each against what the design says it
//! must do (cards F1.1, F1.1b).
//!
//! Every behaviour of a fake that a check stands on is a runtime flag, and each check is a
//! function of it: the plain test runs the check with the flag as shipped and wants it green,
//! and a `sabotage_*` test runs it with the flag flipped and wants it red, so a change that
//! turns a flag into a no-op, or a check into one that cannot fail, fails a test.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use flashrail_index::engine::memory::{linux_reading, MemoryState, Rules, State};
use flashrail_index::platform::fake::clock::FakeClock;
use flashrail_index::platform::fake::faults::FakeFaults;
use flashrail_index::platform::fake::journal::Journal;
use flashrail_index::platform::fake::lister::Called;
use flashrail_index::platform::fake::memory::{windows_reading, FakeProbe, GB};
use flashrail_index::platform::fake::points::{Point, Points};
use flashrail_index::platform::fake::store::{FakeStore, StopHook, StopKind};
use flashrail_index::platform::fake::volume::{short_name, Disk, FakeNode, FsOp};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{
    Arm, Change, ChangeSource, Clock, Cursor, EngineIo, Gap, Lister, MappingFaults, Outcome,
    Probed, Reading, Reasons, SourceKind, Storage, StoreError, Target, Volumes,
};
use flashrail_match::reference::generator::{world_for, Feedback, Platform};
use flashrail_match::reference::generator::{Generator, OpKind, PointKind, WriteKind};
use flashrail_match::reference::model::{Action, Kind as ModelKind, Node as ModelNode, Skip};
use flashrail_match::reference::names::{lowercase_same, same_name, NameClass};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn text(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// A disk with one folder `F` of eight files `f0` to `f7`.
fn eight_files(seed: u64) -> Fake {
    let mut fake = Fake::new(seed);
    let mut root = FakeNode::new(Vec::new(), true, 1);
    let mut folder = FakeNode::new(units("F"), true, 2);
    for at in 0..8 {
        let mut file = FakeNode::new(units(&format!("f{at}")), false, 0);
        file.kib = 1;
        folder.children.push(file);
    }
    root.children.push(folder);
    fake.disk.add_unit(0, "C:", SourceKind::Journal, root);
    fake
}

fn red(what: &str, result: Result<(), String>) {
    assert!(
        result.is_err(),
        "the sabotage {what} left its check green: the check cannot fail"
    );
}

// ------------------------------------------------------------------ the lister

/// An operation inside listing 0 between entry 3 and 4: the entries before show the old
/// state and the ones after the new; a renamed entry is seen 0, 1 or 2 times, each at least
/// 100 times in 1,000 runs.
fn check_mid_listing(rereads: bool) -> Result<(), String> {
    let mut seen = [0u32; 3];
    for run in 0..1_000u64 {
        let mut fake = eight_files(run + 1);
        fake.rereads = rereads;
        let rename = FsOp::Rename {
            unit: 0,
            from: vec![units("F"), units("f2")],
            parent: vec![units("F")],
            name: units("g2"),
        };
        let edit = FsOp::Write {
            unit: 0,
            path: vec![units("F"), units("f5")],
            kib: 99,
        };
        let pending = Box::new(move |disk: &mut Disk, _: &mut FakeFaults, _: &FakeStore| {
            assert!(disk.apply(&rename, 10));
            assert!(disk.apply(&edit, 10));
        });
        assert!(fake
            .points
            .push(
                Point::InsideListing {
                    listing: 0,
                    entry: 3
                },
                pending
            )
            .is_none());
        let listing = fake.list(0, &Target::Path(vec![units("F")]));
        for (at, child) in listing.children.iter().enumerate() {
            if child.name == units("f5") {
                let want = if at <= 3 { 1 } else { 99 };
                if child.kib != want {
                    return Err(format!("run {run}: f5 at {at} reads {} KiB", child.kib));
                }
            }
        }
        let moved = listing
            .children
            .iter()
            .filter(|child| child.name == units("f2") || child.name == units("g2"))
            .count();
        if moved > 2 {
            return Err(format!("run {run}: the moved entry seen {moved} times"));
        }
        seen[moved] += 1;
    }
    for (times, count) in seen.iter().enumerate() {
        if *count < 100 {
            return Err(format!(
                "the moved entry was seen {times} times in only {count} of 1,000 runs ({seen:?})"
            ));
        }
    }
    Ok(())
}

#[test]
fn fake_lister_mid_listing() {
    check_mid_listing(true).unwrap();
}

#[test]
fn sabotage_lister_never_rereads() {
    red(
        "a listing never reads its folder again",
        check_mid_listing(false),
    );
}

// ------------------------------------------------------------------ the store

/// A write torn at the file's own 512-byte boundaries reads back torn: every sector all old or
/// all new, every count of 0 to 8 sectors kept of a 4 KB write, shapes that are not a prefix,
/// and an unaligned write cut at the absolute boundaries inside it.
fn check_tears(tears: bool) -> Result<(), String> {
    let mut kept = BTreeSet::new();
    let mut not_prefix = false;
    let mut unaligned_split = false;
    for seed in 0..400u64 {
        let mut store = FakeStore::new(seed + 1);
        store.tears = tears;
        store.create("list", false).expect("create");
        store.write("list", 0, &[0u8; 4096]).expect("write");
        store.flush("list").expect("flush");
        store.write("list", 0, &[7u8; 4096]).expect("write");
        // A write at 300 of 1,000 bytes spans the sectors [0, 512), [512, 1024), [1024, 1536).
        store.create("odd", false).expect("create");
        store.write("odd", 0, &[0u8; 2048]).expect("write");
        store.flush("odd").expect("flush");
        store.write("odd", 300, &[9u8; 1000]).expect("write");
        store.stop(StopKind::PowerLoss);
        store.reopen();
        let bytes = store.read("list").expect("read");
        let mut pattern = Vec::new();
        for sector in bytes.chunks(512) {
            match (
                sector.iter().all(|&b| b == 7),
                sector.iter().all(|&b| b == 0),
            ) {
                (true, _) => pattern.push(true),
                (_, true) => pattern.push(false),
                _ => return Err(format!("seed {seed}: torn inside a sector")),
            }
        }
        kept.insert(pattern.iter().filter(|&&new| new).count());
        let first_old = pattern
            .iter()
            .position(|&new| !new)
            .unwrap_or(pattern.len());
        not_prefix |= pattern[first_old..].iter().any(|&new| new);
        let odd = store.read("odd").expect("read");
        let parts = [300..512, 512..1024, 1024..1300];
        let mut new_parts = Vec::new();
        for part in parts {
            let slice = &odd[part.clone()];
            match (slice.iter().all(|&b| b == 9), slice.iter().all(|&b| b == 0)) {
                (true, _) => new_parts.push(true),
                (_, true) => new_parts.push(false),
                _ => {
                    return Err(format!(
                        "seed {seed}: the unaligned write torn inside {part:?}"
                    ))
                }
            }
        }
        if odd[..300].iter().chain(&odd[1300..]).any(|&b| b != 0) {
            return Err(format!("seed {seed}: bytes outside the write changed"));
        }
        unaligned_split |= new_parts.iter().any(|&new| new) && new_parts.iter().any(|&new| !new);
    }
    if kept.len() != 9 {
        return Err(format!("not torn at every boundary: {kept:?}"));
    }
    if !not_prefix {
        return Err("every tear kept a prefix of its sectors".into());
    }
    if !unaligned_split {
        return Err("an unaligned write was never split at the sectors it spans".into());
    }
    Ok(())
}

/// A holder without delete sharing refuses the handle rename (32), the move (5) and the delete
/// (32); one with delete sharing passes the handle rename and the delete.
fn check_holds(holds: bool) -> Result<(), String> {
    for delete_sharing in [false, true] {
        let mut store = FakeStore::new(9);
        store.holds = holds;
        for file in ["CURRENT", "CURRENT.tmp", "base"] {
            store.create(file, false).expect("create");
        }
        store.hold("CURRENT", delete_sharing);
        store.hold("base", delete_sharing);
        let moved = store.replace_by_move("CURRENT.tmp", "CURRENT");
        let renamed = store.replace("CURRENT.tmp", "CURRENT");
        let deleted = store.delete("base");
        let want = if delete_sharing {
            (Err(StoreError::Refused), Ok(()), Ok(()))
        } else {
            (
                Err(StoreError::Refused),
                Err(StoreError::Sharing),
                Err(StoreError::Sharing),
            )
        };
        if (moved, renamed, deleted) != want {
            return Err(format!(
                "delete sharing {delete_sharing}: move {moved:?}, rename {renamed:?}, delete {deleted:?}"
            ));
        }
    }
    Ok(())
}

/// A full disk fails every create and whatever grows a file, by one byte too; a write inside the
/// file's length and a truncation still work, as on NTFS.
fn check_fills(fills: bool) -> Result<(), String> {
    let mut store = FakeStore::new(3);
    store.fills = fills;
    store.create("list", false).expect("create");
    store.write("list", 0, &[1u8; 5000]).expect("write");
    store.full = true;
    let answers = (
        store.write("list", 5000, b"x"),
        store.write("list", 4999, b"xy"),
        store.create("other", false),
        store.set_len("list", 1 << 20),
        store.free_space(),
        store.write("list", 4999, b"x"),
        store.set_len("list", 4096),
    );
    if answers
        != (
            Err(StoreError::Full),
            Err(StoreError::Full),
            Err(StoreError::Full),
            Err(StoreError::Full),
            0,
            Ok(()),
            Ok(()),
        )
    {
        return Err(format!("a full disk answered {answers:?}"));
    }
    store.full = false;
    if store.write("list", 4096, b"x") != Ok(()) {
        return Err("space returned and a write still failed".into());
    }
    Ok(())
}

#[test]
fn fake_store_tears_holds_and_fills() {
    check_tears(true).unwrap();
    check_holds(true).unwrap();
    check_fills(true).unwrap();
}

#[test]
fn sabotage_store_never_tears() {
    red("writes durable at once", check_tears(false));
}

#[test]
fn sabotage_store_never_holds() {
    red("a scanner that holds nothing", check_holds(false));
}

#[test]
fn sabotage_store_never_fills() {
    red("a full disk that takes writes", check_fills(false));
}

/// A process kill keeps every write that reached the store and removes delete-on-close files;
/// a power loss loses or tears unflushed data, keeps delete-on-close files, and makes name
/// changes durable only up to a prefix of their order, everything before the last flush
/// durable.
#[test]
fn fake_store_kill_and_power_loss() {
    // Kill.
    let mut store = FakeStore::new(5);
    store.create("list", false).expect("create");
    store.write("list", 0, b"committed").expect("write");
    store.create("scratch", true).expect("create");
    store.write("scratch", 0, b"temporary").expect("write");
    store.flush("scratch").expect("flush");
    store.create("unflushed", false).expect("create");
    assert_eq!(store.lock(1), Ok(()));
    store.stop(StopKind::Kill);
    store.reopen();
    assert_eq!(store.read("list").as_deref(), Ok(&b"committed"[..]));
    assert!(
        !store.exists("scratch"),
        "a kill closes delete-on-close files"
    );
    assert!(store.exists("unflushed"));
    assert_eq!(store.lock(2), Ok(()), "the lock goes with its process");

    // Power loss: name changes durable up to a prefix of their order.
    let states: [&[&str]; 4] = [
        &["a", "x", "z"],
        &["a", "y", "z"],
        &["a", "y"],
        &["a", "w", "y"],
    ];
    let mut seen = BTreeSet::new();
    for seed in 0..400u64 {
        let mut store = FakeStore::new(seed + 1);
        store.create("x", false).expect("create");
        store.create("z", false).expect("create");
        store.create("a", true).expect("create");
        store.write("a", 0, &[3u8; 600]).expect("write");
        store.flush("a").expect("flush");
        store.write("a", 0, &[4u8; 600]).expect("write");
        store.replace("x", "y").expect("rename");
        store.delete("z").expect("delete");
        store.create("w", false).expect("create");
        store.stop(StopKind::PowerLoss);
        store.reopen();
        let files = store.files();
        let names: Vec<&str> = files.iter().map(String::as_str).collect();
        let state = states
            .iter()
            .position(|state| *state == names.as_slice())
            .unwrap_or_else(|| panic!("seed {seed}: a state no ordered log leaves: {names:?}"));
        seen.insert(state);
        // The delete-on-close file stays, its unflushed write lost or torn by sector.
        let bytes = store
            .read("a")
            .expect("a power loss leaves a delete-on-close file");
        for sector in bytes.chunks(512) {
            assert!(
                sector.iter().all(|&b| b == 3) || sector.iter().all(|&b| b == 4),
                "seed {seed}: torn inside a sector"
            );
        }
    }
    assert_eq!(seen.len(), 4, "not every prefix was left: {seen:?}");

    // Everything before the last flush is durable: a's name, b's data, and not a's data.
    let mut store = FakeStore::new(77);
    store.create("a", false).expect("create");
    store.create("b", false).expect("create");
    store.write("b", 0, b"kept").expect("write");
    store.flush("b").expect("flush");
    store.stop(StopKind::PowerLoss);
    store.reopen();
    assert!(store.exists("a"));
    assert_eq!(store.read("b").as_deref(), Ok(&b"kept"[..]));
}

/// A mapping without delete sharing refuses a delete and a rename over its file; with delete
/// sharing both pass, and the mapping keeps showing the file it was made on. Lengths grow
/// zeroed and truncate, and the allocated size is whole clusters.
#[test]
fn fake_store_maps_and_lengths() {
    let mut store = FakeStore::new(11);
    store.create("list", false).expect("create");
    store.write("list", 0, b"one").expect("write");
    let held = store.map("list", false).expect("map");
    store.create("list.tmp", false).expect("create");
    store.write("list.tmp", 0, b"two").expect("write");
    assert_eq!(store.delete("list"), Err(StoreError::Sharing));
    assert_eq!(store.replace("list.tmp", "list"), Err(StoreError::Sharing));
    assert_eq!(
        store.replace_by_move("list.tmp", "list"),
        Err(StoreError::Refused)
    );
    store.unmap(held);
    let shared = store.map("list", true).expect("map");
    assert_eq!(store.replace("list.tmp", "list"), Ok(()));
    assert_eq!(store.view(shared).as_deref(), Ok(&b"one"[..]));
    assert_eq!(store.read("list").as_deref(), Ok(&b"two"[..]));
    store.set_len("list", 5000).expect("grow");
    let bytes = store.read("list").expect("read");
    assert_eq!(bytes.len(), 5000);
    assert!(bytes[3..].iter().all(|&b| b == 0), "a growth is zeroed");
    assert_eq!(store.allocated("list"), Ok(8192));
    store.set_len("list", 2).expect("truncate");
    assert_eq!(store.read("list").as_deref(), Ok(&b"tw"[..]));
    // Closing a delete-on-close file deletes it; closing another keeps it.
    store.create("scratch", true).expect("create");
    store.close("scratch").expect("close");
    assert!(!store.exists("scratch"));
    store.close("list").expect("close");
    assert!(store.exists("list"));
    check_mapped_refusals(true).expect("a mapped file refuses truncation and a create over it");
}

/// A mapping covers the file's length when it was made and never more, as on Windows (a file
/// mapped at 64 KB and grown to 128 KB keeps a 64 KB view, and a new view past it is refused):
/// what the file gains later is read only through a new mapping; a write inside the old length
/// shows through the old one; and a file of length 0 is not mapped at all.
#[test]
fn fake_store_maps_hold_their_length() {
    let mut store = FakeStore::new(17);
    store.create("list", false).expect("create");
    store.write("list", 0, &[1u8; 100]).expect("write");
    let old = store.map("list", true).expect("map");
    store.set_len("list", 4096).expect("grow");
    store.write("list", 100, &[2u8; 50]).expect("a write past the old length");
    assert_eq!(
        store.view(old).map(|bytes| bytes.len()),
        Ok(100),
        "the old mapping shows past its length"
    );
    assert_eq!(store.view_at(old, 100, 50), Ok(Vec::new()), "the old mapping reads past its length");
    store.write("list", 10, &[3u8; 5]).expect("a write inside the old length");
    assert_eq!(store.view_at(old, 10, 5), Ok(vec![3u8; 5]), "a write inside it does not show");
    let new = store.map("list", true).expect("map again");
    assert_eq!(store.view_at(new, 100, 50), Ok(vec![2u8; 50]));
    assert_eq!(store.view(new).map(|bytes| bytes.len()), Ok(4096));
    // Windows maps no file of length 0 (1006).
    store.create("empty", false).expect("create");
    assert_eq!(store.map("empty", true), Err(StoreError::Empty), "a zero-length file was mapped");
}

/// A mapped file, sharing delete or not, refuses a truncation and a create over its name with
/// 1224, as Windows refuses both on a user-mapped section; a growth passes, and both pass once
/// it is unmapped (card F1.1b's code check, M9).
fn check_mapped_refusals(refuses: bool) -> Result<(), String> {
    for sharing in [false, true] {
        let mut store = FakeStore::new(13);
        store.refuses_mapped = refuses;
        store.create("list", false).expect("create");
        store.write("list", 0, &[7u8; 900]).expect("write");
        let map = store.map("list", sharing).expect("map");
        if store.set_len("list", 600) != Err(StoreError::Mapped) {
            return Err(format!("sharing {sharing}: a mapped file was truncated"));
        }
        if store.create("list", false) != Err(StoreError::Mapped) {
            return Err(format!("sharing {sharing}: a mapped file was created over"));
        }
        if store.set_len("list", 4096) != Ok(()) {
            return Err(format!("sharing {sharing}: a mapped file did not grow"));
        }
        store.unmap(map);
        store.set_len("list", 600).map_err(|error| format!("{error:?}"))?;
        store
            .create("list", false)
            .map_err(|error| format!("{error:?}"))?;
    }
    Ok(())
}

/// `fail_write` fails one coming write with `Full` and no other, where `full` fails every create
/// and growth: a write failing inside a step that makes many.
#[test]
fn fake_store_fails_one_write() {
    let mut store = FakeStore::new(19);
    store.fail_write = Some(2);
    store.create("a", false).expect("write 0, a create");
    store.write("a", 0, b"one").expect("write 1");
    assert_eq!(store.set_len("a", 4096), Err(StoreError::Full), "write 2 did not fail");
    assert_eq!(store.fail_write, None, "the failure is not spent");
    store.set_len("a", 4096).expect("the next write passes");
    store.write("a", 0, b"two").expect("and the one after");
    assert_eq!(store.read("a").map(|bytes| bytes.len()), Ok(4096));
}

#[test]
fn sabotage_store_maps_refuse_nothing() {
    red("refuses_mapped off", check_mapped_refusals(false));
}

/// After a power loss a delete-on-close file it left is an ordinary file: a later kill leaves
/// it, and `scratch_left` names it until it is deleted; after a kill none is left (card F1.1b's
/// code check, M10).
fn check_power_loss_scratch(drops_flags: bool) -> Result<(), String> {
    let mut store = FakeStore::new(21);
    store.power_loss_drops_flags = drops_flags;
    store.create("scan.tmp", true).expect("create");
    store.write("scan.tmp", 0, b"scratch").expect("write");
    store.flush("scan.tmp").expect("flush");
    store.stop(StopKind::PowerLoss);
    store.reopen();
    if store.scratch_left() != vec!["scan.tmp".to_string()] {
        return Err(format!(
            "after a power loss: left {:?}",
            store.scratch_left()
        ));
    }
    store.stop(StopKind::Kill);
    store.reopen();
    if !store.exists("scan.tmp") {
        return Err("a kill after a power loss deleted the scratch file: its flag survived".into());
    }
    store.delete("scan.tmp").map_err(|error| format!("{error:?}"))?;
    if !store.scratch_left().is_empty() {
        return Err("a deleted scratch file is still left".into());
    }
    // A kill closes delete-on-close files at once: nothing is left.
    store.create("tables.tmp", true).expect("create");
    store.stop(StopKind::Kill);
    store.reopen();
    if !store.scratch_left().is_empty() || store.exists("tables.tmp") {
        return Err("a kill left a delete-on-close file".into());
    }
    Ok(())
}

#[test]
fn fake_store_power_loss_leaves_scratch_unflagged() {
    check_power_loss_scratch(true).expect("power loss scratch");
}

#[test]
fn sabotage_power_loss_keeps_flags() {
    red(
        "power_loss_drops_flags off",
        check_power_loss_scratch(false),
    );
}

// ------------------------------------------------------------------ the journal

/// A journal whose capacity overflows drops its oldest records, and the cursor below them reads
/// as a gap; a recreated journal, a cursor past its end and a cursor whose last record now reads
/// differently (a roll back under the same id) are gaps of their own.
fn check_journal_gaps(drops: bool) -> Result<(), String> {
    let mut journal = Journal::new(7, 4);
    journal.drops = drops;
    let mut cursor = Cursor {
        journal: 7,
        usn: 1,
        fingerprint: None,
    };
    for at in 0..10u128 {
        journal.push(at, 0, false, Reasons::DATA, Vec::new(), at, 100);
    }
    if journal.step(&mut cursor, 1) != Change::Gap(Gap::Lost) {
        return Err("a cursor below the first record read no gap".into());
    }
    // The drops are counted, for the quiet step that follows a loss (card F1.1c, M13).
    if journal.dropped != 6 {
        return Err(format!("{} records counted dropped of 6", journal.dropped));
    }
    let mut caught = Cursor {
        journal: 7,
        usn: journal.first,
        fingerprint: None,
    };
    match journal.step(&mut caught, 100) {
        Change::Records { records, through } if records.len() == 4 && through == caught => {}
        other => return Err(format!("four records read as {other:?}")),
    }
    if !matches!(journal.step(&mut caught, 100), Change::Caught(_)) {
        return Err("a caught-up cursor read more".into());
    }
    let mut ahead = Cursor {
        journal: 7,
        usn: journal.next + 5,
        fingerprint: None,
    };
    if journal.step(&mut ahead, 1) != Change::Gap(Gap::Reused) {
        return Err("a cursor past the end read no gap".into());
    }
    // Rolled back two records and written two new ones at the same USNs.
    journal.roll_back(2);
    journal.push(50, 0, false, Reasons::CREATE, Vec::new(), 500, 200);
    journal.push(51, 0, false, Reasons::CREATE, Vec::new(), 501, 200);
    let mut rolled = caught;
    if journal.step(&mut rolled, 1) != Change::Gap(Gap::Reused) {
        return Err("a covered fingerprint that differs read no gap".into());
    }
    journal.recreate();
    if journal.step(&mut caught, 1) != Change::Gap(Gap::Recreated) {
        return Err("a recreated journal read no gap".into());
    }
    journal.truncate();
    let mut fresh = Cursor {
        journal: journal.id,
        usn: 1,
        fingerprint: None,
    };
    if journal.step(&mut fresh, 1) != Change::Gap(Gap::Lost) {
        return Err("a truncated journal read no gap".into());
    }
    Ok(())
}

#[test]
fn fake_journal_gaps() {
    check_journal_gaps(true).unwrap();
}

/// A volume restored under the same journal id, as many new records written as were rolled
/// back, then a truncation, all before the cursor reads: the cursor stands at the first record
/// kept with its own record gone, which no other test sees, and it reads as a gap (design 5.1).
#[test]
fn fake_journal_gap_after_a_roll_back_and_a_truncation() {
    let mut journal = Journal::new(9, 100);
    for at in 0..12u128 {
        journal.push(at, 0, false, Reasons::DATA, Vec::new(), at, 100);
    }
    let mut cursor = Cursor {
        journal: 9,
        usn: journal.first,
        fingerprint: None,
    };
    assert!(
        matches!(journal.step(&mut cursor, 100), Change::Records { .. }),
        "the records did not read"
    );
    assert!(
        matches!(journal.step(&mut cursor, 100), Change::Caught(_)),
        "a caught-up cursor read more"
    );
    journal.roll_back(4);
    for at in 0..4u128 {
        journal.push(100 + at, 0, false, Reasons::CREATE, Vec::new(), 900 + at, 300);
    }
    journal.truncate();
    assert_eq!(
        journal.step(&mut cursor, 100),
        Change::Gap(Gap::Reused),
        "a roll back and a truncation between reads read no gap"
    );
}

/// `Fake::roll_back_journal` must truncate (producing a visible gap) rather than roll back and
/// silently erase records whenever the process ended, the unit is absent, or the durable cursor
/// lags the journal's end (V5 seed 798).
#[test]
fn fake_roll_back_journal_truncates_when_durable_cursor_lags_or_process_ended() {
    let mut fake = Fake::new(798);
    fake.disk
        .add_unit(0, "C:", SourceKind::Journal, FakeNode::new(Vec::new(), true, 1));
    let journal_id = fake.disk.unit(0).unwrap().journal.id;
    let first = fake.disk.unit(0).unwrap().journal.first;
    // Push 3 records and advance in-memory cursor to end, while durable cursor lags behind.
    {
        let u = fake.disk.unit_mut(0).unwrap();
        for at in 0..3u128 {
            u.journal
                .push(at + 10, 1, false, Reasons::CREATE, Vec::new(), at + 10, 100);
        }
    }
    let durable_behind = Cursor {
        journal: journal_id,
        usn: first,
        fingerprint: None,
    };
    fake.resume(0, Some(durable_behind));
    assert!(matches!(fake.step(0, 10), Change::Records { .. }));
    let next_before = fake.disk.unit(0).unwrap().journal.next;

    // 1. Durable cursor lags in-memory cursor -> must truncate (first == next, next unchanged).
    fake.roll_back_journal(0, 2, Some(durable_behind));
    {
        let j = &fake.disk.unit(0).unwrap().journal;
        assert_eq!(
            (j.first, j.next),
            (next_before, next_before),
            "roll_back_journal rolled back past an uncommitted durable cursor instead of truncating"
        );
    }

    // 2. Process ended clears stale in-memory cursor -> even if durable matches end, must truncate.
    {
        let u = fake.disk.unit_mut(0).unwrap();
        for at in 0..2u128 {
            u.journal
                .push(at + 20, 1, false, Reasons::CREATE, Vec::new(), at + 20, 200);
        }
    }
    fake.resume(0, None);
    let next_before_2 = fake.disk.unit(0).unwrap().journal.next;
    let caught = Cursor {
        journal: journal_id,
        usn: next_before_2,
        fingerprint: None,
    };
    fake.process_ended();
    fake.roll_back_journal(0, 1, Some(caught));
    {
        let j = &fake.disk.unit(0).unwrap().journal;
        assert_eq!(
            (j.first, j.next),
            (next_before_2, next_before_2),
            "roll_back_journal used a stale in-memory cursor after process_ended"
        );
    }
}

#[test]
fn sabotage_journal_never_drops() {
    red(
        "a journal that keeps every record",
        check_journal_gaps(false),
    );
}

/// A batch cut by its budget carries the cursor its records cover: the next read starts there,
/// and its fingerprint names the last record taken.
#[test]
fn fake_journal_carries_the_cursor_a_partial_read_covers() {
    let mut journal = Journal::new(3, 100);
    for at in 0..6u128 {
        journal.push(at, 0, false, Reasons::DATA, Vec::new(), 1_000 + at, 300);
    }
    let mut cursor = Cursor {
        journal: 3,
        usn: 1,
        fingerprint: None,
    };
    let Change::Records { records, through } = journal.step(&mut cursor, 4) else {
        panic!("records to read");
    };
    assert_eq!(records.len(), 4);
    assert_eq!(through.usn, 5);
    let fingerprint = through.fingerprint.expect("a fingerprint");
    assert_eq!((fingerprint.usn, fingerprint.file_ref), (4, 1_003));
    let mut resumed = through;
    let Change::Records { records, .. } = journal.step(&mut resumed, 100) else {
        panic!("the rest to read");
    };
    assert_eq!(records.len(), 2);
}

/// Each record is handed on its own: the folder it is in, its own folder when it is one, a
/// file's reference when it is not, and its reasons, which are a set.
#[test]
fn fake_journal_hands_one_change_a_record() {
    let mut fake = two_folders(SourceKind::Journal);
    fake.resume(0, None);
    create(&mut fake, "F", "D", true);
    create(&mut fake, "F", "a.txt", false);
    let inside = [units("F"), units("D")];
    let d = fake.disk.node(0, &inside).expect("D").key;
    for op in [
        FsOp::Hidden {
            unit: 0,
            path: vec![units("F"), units("D")],
            on: true,
        },
        FsOp::Refused {
            unit: 0,
            path: vec![units("G")],
            on: true,
            record: true,
        },
        FsOp::Rename {
            unit: 0,
            from: vec![units("F"), units("D")],
            parent: vec![units("G")],
            name: units("E"),
        },
        FsOp::Delete {
            unit: 0,
            path: vec![units("G"), units("E")],
        },
    ] {
        assert!(fake.disk.apply(&op, 11), "{op:?}");
    }
    let Change::Records { records, through } = fake.step(0, 100) else {
        panic!("records to read");
    };
    let got: Vec<(Target, Option<Target>, bool, Reasons)> = records
        .iter()
        .map(|one| {
            (
                one.parent.clone(),
                one.own.clone(),
                one.file.is_some(),
                one.reasons,
            )
        })
        .collect();
    let key = Target::Key;
    assert_eq!(
        got,
        vec![
            (key(2), Some(key(d)), false, Reasons::CREATE),
            (key(2), None, true, Reasons::CREATE),
            (key(2), Some(key(d)), false, Reasons::BASIC),
            (key(1), Some(key(3)), false, Reasons::SECURITY),
            (key(2), Some(key(d)), false, Reasons::RENAME_OLD),
            (key(3), Some(key(d)), false, Reasons::RENAME_NEW),
            (key(3), Some(key(d)), false, Reasons::DELETE),
        ]
    );
    let deep: Vec<bool> = records.iter().map(|one| one.reasons.deep()).collect();
    assert_eq!(deep, [true, true, false, false, false, true, false]);
    assert_eq!(through.fingerprint.map(|print| print.reason), Some(0x200));
    assert!(matches!(fake.step(0, 100), Change::Caught(_)));

    // A file made and written before its close is one record of both reasons.
    let mut journal = Journal::new(5, 8);
    let made = Reasons::CREATE.with(Reasons::DATA);
    journal.push(2, 0, false, made, Vec::new(), 77, 100);
    let mut cursor = Cursor {
        journal: 5,
        usn: 1,
        fingerprint: None,
    };
    let Change::Records { records, through } = journal.step(&mut cursor, 1) else {
        panic!("a record to read");
    };
    assert_eq!((records[0].reasons, records[0].file), (made, Some(77)));
    assert!(made.deep() && made.any(Reasons::DATA) && !made.any(Reasons::BASIC));
    assert_eq!(through.fingerprint.map(|print| print.reason), Some(0x102));
}

/// A root watch names paths: the folder of the entry, the entry's own path when it is a folder,
/// and no file reference.
#[test]
fn fake_watch_names_paths_and_own_folders() {
    let mut fake = two_folders(SourceKind::Watch);
    fake.arm(0, Arm::Hidden);
    create(&mut fake, "F", "D", true);
    create(&mut fake, "F", "a.txt", false);
    for op in [
        FsOp::Write {
            unit: 0,
            path: vec![units("F"), units("a.txt")],
            kib: 9,
        },
        FsOp::Rename {
            unit: 0,
            from: vec![units("F"), units("D")],
            parent: vec![units("G")],
            name: units("E"),
        },
        FsOp::Delete {
            unit: 0,
            path: vec![units("G"), units("E")],
        },
    ] {
        assert!(fake.disk.apply(&op, 11), "{op:?}");
    }
    let Change::Records { records, through } = fake.step(0, 100) else {
        panic!("records to read");
    };
    assert_eq!(through, Cursor::default());
    let path =
        |names: &[&str]| Target::Path(names.iter().map(|name| units(name)).collect::<Vec<_>>());
    let got: Vec<(Target, Option<Target>, Reasons)> = records
        .iter()
        .map(|one| {
            assert_eq!(one.file, None);
            (one.parent.clone(), one.own.clone(), one.reasons)
        })
        .collect();
    let (f, g) = (path(&["F"]), path(&["G"]));
    let (fd, ge) = (path(&["F", "D"]), path(&["G", "E"]));
    assert_eq!(
        got,
        vec![
            (f.clone(), Some(fd.clone()), Reasons::CREATE),
            (f.clone(), None, Reasons::CREATE),
            (f.clone(), None, Reasons::DATA),
            (f, Some(fd), Reasons::RENAME_OLD),
            (g.clone(), Some(ge.clone()), Reasons::RENAME_NEW),
            (g, Some(ge), Reasons::DELETE),
        ]
    );
}

/// A file's links are every folder its records named, and a rename of the file loses none; a
/// file the journal never named has none, and neither has a unit that is away.
#[test]
fn fake_links_name_every_folder_of_a_file() {
    let mut fake = two_folders(SourceKind::Journal);
    create(&mut fake, "F", "a.txt", false);
    assert!(fake.disk.apply(
        &FsOp::Link {
            unit: 0,
            from: vec![units("F"), units("a.txt")],
            parent: vec![units("G")],
            name: units("b.txt"),
        },
        11,
    ));
    fake.resume(0, None);
    assert!(fake.disk.apply(
        &FsOp::Write {
            unit: 0,
            path: vec![units("F"), units("a.txt")],
            kib: 9,
        },
        12,
    ));
    let Change::Records { records, .. } = fake.step(0, 100) else {
        panic!("a record to read");
    };
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].reasons, Reasons::DATA);
    let file = records[0].file.expect("a file's reference");
    assert_eq!(fake.links(0, file), vec![2, 3]);
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: vec![units("F"), units("a.txt")],
            parent: vec![units("F")],
            name: units("c.txt"),
        },
        13,
    ));
    assert_eq!(fake.links(0, file), vec![2, 3]);
    assert!(fake.links(0, 7).is_empty());
    assert!(fake.disk.apply(&FsOp::Present { unit: 0, on: false }, 14));
    assert!(fake.links(0, file).is_empty());
}

// ------------------------------------------------------------------ the disk

/// A disk with folders `F` and `G` on one unit, of the given source.
fn two_folders(source: SourceKind) -> Fake {
    let mut fake = Fake::new(21);
    let mut root = FakeNode::new(Vec::new(), true, 1);
    root.children.push(FakeNode::new(units("F"), true, 2));
    root.children.push(FakeNode::new(units("G"), true, 3));
    fake.disk.add_unit(0, "E:", source, root);
    fake
}

fn create(fake: &mut Fake, parent: &str, name: &str, folder: bool) {
    let parent: Vec<Vec<u16>> = parent
        .split('\\')
        .filter(|part| !part.is_empty())
        .map(units)
        .collect();
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent,
            name: units(name),
            folder,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        10,
    ));
}

/// Aliases are per folder as NTFS assigns them: `~1` to `~4`, then hashed, every alias in a
/// folder distinct; an 8.3 name has none; a rename takes a new one; a listing reports them and
/// a path is never resolved through one.
fn check_aliases(per_folder: bool) -> Result<(), String> {
    let mut fake = two_folders(SourceKind::Watch);
    fake.disk.per_folder_aliases = per_folder;
    for n in 1..=6 {
        create(&mut fake, "F", &format!("Long Folder Name {n}.txt"), false);
    }
    create(&mut fake, "G", "Long Folder Name 9.txt", false);
    create(&mut fake, "F", "abc.txt", false);
    create(&mut fake, "F", "Program Files X", true);
    let listing = fake.list(0, &Target::Path(vec![units("F")]));
    let mut shorts: BTreeMap<String, String> = BTreeMap::new();
    for child in &listing.children {
        if let Some(short) = &child.short {
            shorts.insert(text(&child.name), text(short));
        }
    }
    if shorts.contains_key("abc.txt") {
        return Err("an 8.3 name took an alias".into());
    }
    let want = [
        "LONGFO~1.TXT",
        "LONGFO~2.TXT",
        "LONGFO~3.TXT",
        "LONGFO~4.TXT",
    ];
    for (n, alias) in want.iter().enumerate() {
        let name = format!("Long Folder Name {}.txt", n + 1);
        if shorts.get(&name).map(String::as_str) != Some(alias) {
            return Err(format!("{name} took {:?}, not {alias}", shorts.get(&name)));
        }
    }
    let distinct: BTreeSet<&String> = shorts.values().collect();
    if distinct.len() != shorts.len() {
        return Err(format!(
            "two entries of one folder share an alias: {shorts:?}"
        ));
    }
    for n in 5..=6 {
        let alias = &shorts[&format!("Long Folder Name {n}.txt")];
        if !(alias.starts_with("LO") && alias.ends_with("~1.TXT") && alias.len() == 12) {
            return Err(format!("the {n}th alias {alias} is not hashed"));
        }
    }
    let other = fake.list(0, &Target::Path(vec![units("G")]));
    if other.children[0].short.as_deref() != Some(&units("LONGFO~1.TXT")[..]) {
        return Err("another folder's first alias is not ~1".into());
    }
    // A path through an alias is the index's to expand: the fake finds nothing there, and
    // finds the folder by its name.
    if shorts.get("Program Files X").map(String::as_str) != Some("PROGRA~1") {
        return Err(format!(
            "the folder took {:?}",
            shorts.get("Program Files X")
        ));
    }
    let through = fake.list(0, &Target::Path(vec![units("F"), units("PROGRA~1")]));
    if through.outcome != Outcome::Gone(2) {
        return Err(format!(
            "a path through an alias resolved: {:?}",
            through.outcome
        ));
    }
    let named = fake.list(0, &Target::Path(vec![units("F"), units("Program Files X")]));
    if named.outcome != Outcome::Listed {
        return Err(format!("the folder by its name listed {:?}", named.outcome));
    }
    Ok(())
}

#[test]
fn fake_aliases_are_per_folder() {
    check_aliases(true).unwrap();
    // A rename frees the old alias and takes one in its new folder.
    let mut fake = two_folders(SourceKind::Watch);
    create(&mut fake, "F", "Long Folder Name 1.txt", false);
    create(&mut fake, "G", "Long Folder Name 2.txt", false);
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: vec![units("F"), units("Long Folder Name 1.txt")],
            parent: vec![units("G")],
            name: units("Long Folder Name 1.txt"),
        },
        11,
    ));
    let node = fake
        .disk
        .node(0, &[units("G"), units("Long Folder Name 1.txt")])
        .expect("moved");
    assert_eq!(node.short.as_deref(), Some(&units("LONGFO~2.TXT")[..]));
    assert_eq!(
        short_name(&units("README.md"), &[]),
        None,
        "an 8.3 name in any case takes no alias"
    );
}

#[test]
fn sabotage_aliases_all_one() {
    red("every alias ~1", check_aliases(false));
}

/// Deleting a subtree writes one record for each entry, deepest first and each before its
/// folder, each naming its own parent, then the folder's own; a root watch reports each too.
fn check_subtree_delete(per_entry: bool) -> Result<(), String> {
    let mut fake = two_folders(SourceKind::Journal);
    create(&mut fake, "F", "a", false);
    create(&mut fake, "F", "D", true);
    create(&mut fake, "F\\D", "b", false);
    create(&mut fake, "F\\D", "E", true);
    create(&mut fake, "F\\D\\E", "c", false);
    fake.disk.per_entry = per_entry;
    let key = |fake: &Fake, path: &[&str]| {
        fake.disk
            .node(0, &path.iter().map(|part| units(part)).collect::<Vec<_>>())
            .expect("there")
            .key
    };
    let (root, f, d, e) = (
        key(&fake, &[]),
        key(&fake, &["F"]),
        key(&fake, &["F", "D"]),
        key(&fake, &["F", "D", "E"]),
    );
    let before = fake.disk.unit(0).expect("unit").journal.next;
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: vec![units("F")],
        },
        12,
    ));
    let records: Vec<(u128, u128, bool)> = fake
        .disk
        .unit(0)
        .expect("unit")
        .journal
        .records
        .iter()
        .filter(|record| record.usn >= before)
        .map(|record| {
            assert_eq!(record.reasons, Reasons::DELETE);
            (record.parent, record.own, record.folder)
        })
        .collect();
    // a, b, c, E, D, then F.
    let want = vec![
        (f, 0, false),
        (d, 0, false),
        (e, 0, false),
        (d, e, true),
        (f, d, true),
        (root, f, true),
    ];
    if records != want {
        return Err(format!("the delete wrote {records:?}, not {want:?}"));
    }
    Ok(())
}

#[test]
fn fake_subtree_delete_writes_every_entry() {
    check_subtree_delete(true).unwrap();
}

#[test]
fn sabotage_subtree_delete_one_record() {
    red(
        "one record for a whole subtree",
        check_subtree_delete(false),
    );
}

/// A busy hold answers the key it held, or nothing when no folder is at the path; the flag
/// that turns holds off holds nothing.
#[test]
fn fake_busy_holds_only_a_folder_that_is_there() {
    let mut fake = two_folders(SourceKind::Journal);
    let held = fake.disk.hold_busy(0, &[units("F")], 5, false);
    assert_eq!(held, Some(fake.disk.node(0, &[units("F")]).expect("F").key));
    assert_eq!(fake.disk.hold_busy(0, &[units("gone")], 5, false), None);
    let listing = fake.list(0, &Target::Path(vec![units("F")]));
    assert_eq!(listing.outcome, Outcome::Busy);
    fake.disk.holds_busy = false;
    assert_eq!(fake.disk.hold_busy(0, &[units("G")], 5, true), None);
    let listing = fake.list(0, &Target::Path(vec![units("G")]));
    assert_eq!(listing.outcome, Outcome::Listed);
}

/// A probe opens a folder by its name in a folder: its key and path, or why not. A hold of the
/// folder itself stands in the way, one of its parent does not; a refused listing of either does
/// not (traverse checking is bypassed).
#[test]
fn fake_probe_answers_as_the_disk_is() {
    let mut fake = two_folders(SourceKind::Journal);
    create(&mut fake, "F", "In", true);
    create(&mut fake, "F", "a.txt", false);
    let inside = [units("F"), units("In")];
    let key = fake.disk.node(0, &inside).expect("In").key;
    let folder = Target::Key(2);
    let opened = Probed::Opened {
        key,
        path: inside.to_vec(),
    };
    assert_eq!(fake.probe(0, &folder, &units("In")), opened);
    // By the folder's own name, as it compares names, and through a path.
    assert_eq!(fake.probe(0, &folder, &units("iN")), opened);
    let by_path = Target::Path(vec![units("F")]);
    assert_eq!(fake.probe(0, &by_path, &units("In")), opened);
    assert_eq!(fake.probe(0, &folder, &units("gone")), Probed::Gone(2));
    assert_eq!(fake.probe(0, &folder, &units("a.txt")), Probed::Gone(2));
    let nowhere = Target::Path(vec![units("nowhere")]);
    assert_eq!(fake.probe(0, &nowhere, &units("In")), Probed::Gone(3));

    fake.disk.hold_busy(0, &inside, 5, false).expect("held");
    assert_eq!(fake.probe(0, &folder, &units("In")), Probed::Busy);
    fake.disk.step = 5;
    fake.disk.hold_busy(0, &inside, 9, true).expect("held");
    assert_eq!(fake.probe(0, &folder, &units("In")), Probed::Failed(1392));
    fake.disk.step = 9;
    fake.disk
        .hold_busy(0, &[units("F")], 12, false)
        .expect("held");
    assert_eq!(fake.probe(0, &folder, &units("In")), opened);

    let refuse = |fake: &mut Fake, path: &[Vec<u16>], on: bool| {
        assert!(fake.disk.apply(
            &FsOp::Refused {
                unit: 0,
                path: path.to_vec(),
                on,
                record: true,
            },
            13,
        ));
    };
    refuse(&mut fake, &inside[..1], true);
    assert_eq!(fake.probe(0, &folder, &units("In")), opened);
    refuse(&mut fake, &inside, true);
    assert_eq!(fake.probe(0, &folder, &units("In")), opened);
    refuse(&mut fake, &inside, false);

    // A link's target reports its own place.
    fake.elsewhere.insert((0, key), vec![units("There")]);
    assert_eq!(
        fake.probe(0, &folder, &units("In")),
        Probed::Opened {
            key,
            path: vec![units("There")],
        }
    );
    assert!(fake.disk.apply(&FsOp::Present { unit: 0, on: false }, 14));
    let away = fake.probe(0, &folder, &units("In"));
    assert!(
        matches!(away, Probed::Gone(2 | 3 | 21 | 1167)),
        "a unit that is away answered {away:?}"
    );
}

/// Every call of the lister is logged with its answer once a test asks for the log, and a
/// batch's start, which zeroes `listings`, clears none of it.
#[test]
fn fake_calls_are_logged_and_no_batch_clears_them() {
    let mut fake = eight_files(6);
    let folder = Target::Path(vec![units("F")]);
    fake.list(0, &folder);
    assert_eq!(fake.calls, None, "a call was logged that no test asked for");
    fake.calls = Some(Vec::new());
    fake.list(0, &folder);
    assert!(fake.read(0, &folder, &units("f1")).is_some());
    engine_side(&mut fake).expect("a batch begun");
    assert_eq!(fake.listings, 0, "the batch did not begin");
    fake.probe(0, &Target::Key(1), &units("F"));
    fake.links(0, 9);
    assert_eq!(
        fake.calls,
        Some(vec![
            Called::List {
                unit: 0,
                target: folder.clone(),
                key: Some(2),
                outcome: Outcome::Listed,
            },
            Called::Read {
                unit: 0,
                folder,
                key: Some(2),
                name: units("f1"),
                found: true,
            },
            Called::Probe {
                unit: 0,
                folder: Target::Key(1),
                key: Some(1),
                name: units("F"),
                answer: Probed::Opened {
                    key: 2,
                    path: vec![units("F")],
                },
            },
            Called::Links {
                unit: 0,
                file: 9,
                folders: Vec::new(),
            },
        ])
    );
}

/// An absent unit's mount is derived as it was, or hidden until it returns when a test asks.
#[test]
fn fake_hides_an_absent_units_mount() {
    let mut fake = two_folders(SourceKind::Journal);
    let shown = |fake: &mut Fake| {
        let unit = fake.derive().remove(0);
        (unit.mounts, unit.display, unit.present)
    };
    let mount = || (vec!["E:".to_string()], "E:".to_string());
    assert!(fake.disk.apply(&FsOp::Present { unit: 0, on: false }, 11));
    assert_eq!(shown(&mut fake), (mount().0, mount().1, false));
    fake.disk.hides_absent = true;
    assert_eq!(shown(&mut fake), (Vec::new(), String::new(), false));
    assert!(fake.disk.apply(&FsOp::Present { unit: 0, on: true }, 12));
    assert_eq!(shown(&mut fake), (mount().0, mount().1, true));
}

// ------------------------------------------------------------------ the store, as the engine maps it

/// A mapping lent in place shows what `view` copies: the file's length when it was made and never
/// more, and what is written inside it since.
#[test]
fn fake_store_lends_a_mapping_in_place() {
    let mut store = FakeStore::new(23);
    store.create("list", false).expect("create");
    store.write("list", 0, &[1u8; 100]).expect("write");
    let map = store.map("list", true).expect("map");
    store.write("list", 100, &[2u8; 50]).expect("a growth");
    assert_eq!(store.mapped(map), Ok(&[1u8; 100][..]));
    store.write("list", 10, &[3u8; 5]).expect("a write inside");
    assert_eq!(
        store.mapped(map).map(|bytes| bytes[10..15].to_vec()),
        Ok(vec![3u8; 5])
    );
    store.unmap(map);
    assert_eq!(store.mapped(map), Err(StoreError::Missing));
    let again = store.map("list", true).expect("map again");
    assert_eq!(store.mapped(again).map(<[u8]>::len), Ok(150));
    store.stop(StopKind::Kill);
    assert_eq!(store.mapped(again), Err(StoreError::Stopped));
}

/// The free space is what a test says, and 0 on a full disk whatever it says.
#[test]
fn fake_store_reads_the_free_space_it_is_given() {
    let mut store = FakeStore::new(24);
    assert_eq!(store.free_space(), 1 << 40);
    store.free_bytes = Some(7);
    assert_eq!(store.free_space(), 7);
    store.full = true;
    assert_eq!(store.free_space(), 0);
}

/// A table temp file has its own failing write; `fail_write` and the stops pass it by.
#[test]
fn fake_store_fails_one_table_write() {
    use flashrail_index::platform::fake::store::WriteKind as StoreWrite;
    let mut store = FakeStore::new(25);
    let table = "0\\t-folders.tmp";
    store.create(table, true).expect("a table");
    store.create("list", false).expect("a list");
    store.fail_table_write = Some(1);
    store.fail_write = Some(0);
    store.stop_at = Some((StoreWrite::Write, 0, StopKind::Kill));
    store.write(table, 0, b"one").expect("write 0");
    assert_eq!(store.write(table, 3, b"two"), Err(StoreError::Full));
    assert_eq!(store.fail_table_write, None, "the failure is not spent");
    store.write(table, 3, b"two").expect("the next one");
    assert_eq!(store.fail_write, Some(0), "a table write spent fail_write");
    assert!(!store.stopped, "a table write was a stop point");
    assert_eq!(store.write("list", 0, b"x"), Err(StoreError::Full));
    assert_eq!(store.write("list", 0, b"x"), Err(StoreError::Stopped));
}

/// The store's own heap counts what a file shows, what a power loss keeps, and the writes not
/// flushed yet.
#[test]
fn fake_store_counts_its_heap() {
    let mut store = FakeStore::new(26);
    store.create("list", false).expect("create");
    let before = store.heap_bytes();
    store.write("list", 0, &[1u8; 10_000]).expect("write");
    assert!(store.heap_bytes() >= before + 20_000, "shown and not flushed");
    store.flush("list").expect("flush");
    let held = store.heap_bytes() - before;
    assert!(held >= 20_000, "shown and durable: {held}");
    assert!(held < 25_000, "a flushed write is still counted: {held}");
}

/// The engine reads the whole platform through one trait object: storage with the fault handler,
/// the clock and its timer, memory and power.
#[test]
fn the_engine_reads_its_platform_through_one_trait() {
    let mut fake = eight_files(7);
    fake.clock.advance_to(600_000);
    fake.power.set(true);
    fake.probe.set(windows_reading(87, 40));
    let io: &mut dyn EngineIo = &mut fake;
    assert_eq!(io.clock_now_ms(), 600_000);
    assert_eq!(io.memory_reading(), windows_reading(87, 40));
    assert!(io.power_saver());
    io.set_retry_timer(Some(605_000));
    let range = {
        let (store, faults) = io.storage_and_faults();
        store.create("list", false).expect("create");
        store.write("list", 0, b"one").expect("write");
        let map = store.map("list", true).expect("map");
        let len = store.mapped(map).expect("a mapping").len();
        let faults = faults.expect("a fault handler");
        faults.register(0x1000, len).expect("a range")
    };
    assert_eq!(io.stored().read("list").as_deref(), Ok(&b"one"[..]));
    assert_eq!(fake.clock.timer, Some(605_000));
    assert!(fake.faults.fault(0x1002, 0xC000_0006));
    assert_eq!(fake.faults.breadcrumb(), Some((range, 0xC000_0006)));
}

/// The person is idle by the fake clock, a last input in the future is no idle time, and each
/// question is counted.
#[test]
fn fake_person_is_idle_by_the_fake_clock() {
    let mut fake = eight_files(8);
    fake.clock.advance_to(600_000);
    fake.person.last_input_ms = 300_000;
    {
        let io: &mut dyn EngineIo = &mut fake;
        assert_eq!(io.idle_for(), Duration::from_secs(300));
        assert!(!io.full_screen());
    }
    fake.person.last_input_ms = 700_000;
    fake.person.full_screen = true;
    let io: &mut dyn EngineIo = &mut fake;
    assert_eq!(io.idle_for(), Duration::ZERO);
    assert!(io.full_screen());
    assert!(io.full_screen());
    let person = fake.person;
    assert_eq!((person.idle_asked, person.full_screen_asked), (2, 3));
}

// ------------------------------------------------------------------ points, time, faults

/// The queue counts what the index reached apart from what was drained at rest, by kind and
/// by exact point; an ignored kind applies at once.
#[test]
fn fake_points_count_what_the_index_reached() {
    let mut points = Points::default();
    for point in [
        Point::AfterRecordRead(0),
        Point::AfterRecordRead(0),
        Point::InsideRebuild(2),
    ] {
        assert!(points
            .push(
                point,
                Box::new(|_: &mut Disk, _: &mut FakeFaults, _: &FakeStore| {})
            )
            .is_none());
    }
    assert_eq!(points.take(Point::AfterRecordRead(1)).len(), 0);
    assert_eq!(points.take(Point::AfterRecordRead(0)).len(), 2);
    assert_eq!(points.applied.get(&Point::AfterRecordRead(0)), Some(&2));
    assert_eq!(points.drain().len(), 1);
    assert_eq!(points.drained, 1);
    assert_eq!(points.applied.get(&Point::InsideRebuild(0)), None);
    points.ignoring = vec![Point::InsideSwitch(0)];
    assert!(points
        .push(
            Point::InsideSwitch(4),
            Box::new(|_: &mut Disk, _: &mut FakeFaults, _: &FakeStore| {}),
        )
        .is_some());
    assert_eq!(points.waiting(), 0);
}

/// What an engine sees of the platform: storage and the points, through the platform's own
/// traits and never the fake's type (card F1.1b's code check, M6).
fn engine_side(io: &mut impl EngineIo) -> Result<(), StoreError> {
    io.begin_batch();
    io.storage().create("list", false)?;
    io.reach(Point::BeforeCommit);
    io.storage().write("list", 0, b"commit")?;
    Ok(())
}

/// An engine written over the traits alone reaches the fake's points and begins its batches:
/// the operation queued for `BeforeCommit` applies there, and the batch's counts start over.
#[test]
fn points_reach_the_fake_through_the_trait() {
    let mut fake = eight_files(3);
    fake.listings = 5;
    fake.records = 7;
    let applied = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = applied.clone();
    assert!(fake
        .points
        .push(
            Point::BeforeCommit,
            Box::new(move |_: &mut Disk, _: &mut FakeFaults, store: &FakeStore| {
                // The store is there for a query at the point, as the search thread reads it.
                seen.set(store.exists("list"));
            }),
        )
        .is_none());
    engine_side(&mut fake).expect("the engine's writes");
    assert!(
        applied.get(),
        "the operation waiting at BeforeCommit never applied, or saw no store"
    );
    assert_eq!(fake.points.applied.get(&Point::BeforeCommit), Some(&1));
    assert_eq!((fake.listings, fake.records), (0, 0), "the batch began");
}

/// A stop calls its hook first, while the index's mappings still read: what the search side
/// showed when its process stopped is read there (card F1.1b's code check, M8).
#[test]
fn fake_store_stop_hook_reads_the_mappings() {
    for how in [StopKind::Kill, StopKind::PowerLoss] {
        let mut store = FakeStore::new(9);
        store.create("list", false).expect("create");
        store.write("list", 0, b"published").expect("write");
        let map = store.map("list", true).expect("map");
        let read = std::rc::Rc::new(std::cell::RefCell::new(None));
        let into = read.clone();
        let hook: std::rc::Rc<std::cell::RefCell<dyn FnMut(&FakeStore)>> =
            std::rc::Rc::new(std::cell::RefCell::new(move |store: &FakeStore| {
                *into.borrow_mut() = Some(store.view(map));
            }));
        store.before_stop = StopHook(Some(hook));
        store.stop(how);
        assert_eq!(
            read.borrow().clone(),
            Some(Ok(b"published".to_vec())),
            "{how:?}: the hook did not read the mapping before it went"
        );
        assert_eq!(store.view(map), Err(StoreError::Stopped));
    }
}

/// The fake clock answers the engine's clock and keeps its one timer, never moving back; the
/// fake fault handler names the range a fault fell in.
#[test]
fn fake_clock_and_faults() {
    let mut clock = FakeClock::default();
    clock.advance_to(5_000);
    clock.advance_to(4_000);
    assert_eq!(clock.now_ms(), 5_000);
    clock.set_timer(Some(6_000));
    assert_eq!(clock.timer, Some(6_000));
    clock.set_timer(None);
    assert_eq!(clock.timer, None);

    let mut faults = FakeFaults::default();
    let base = faults.register(0x1000, 0x100).expect("a range");
    let list = faults.register(0x8000, 0x10).expect("a range");
    assert!(!faults.fault(0x5000, 0xC000_0006), "outside every range");
    assert_eq!(faults.breadcrumb(), None);
    assert!(faults.fault(0x8008, 0xC000_0006));
    assert_eq!(faults.breadcrumb(), Some((list, 0xC000_0006)));
    faults.clear(list);
    assert_eq!(faults.breadcrumb(), None);
    assert!(faults.fault(0x10FF, 0xC000_009C));
    assert_eq!(faults.breadcrumb(), Some((base, 0xC000_009C)));

    // The harness's in-page error lands inside a range the index registered, or raises nothing.
    let mut none = FakeFaults::default();
    assert!(!none.fault_in_a_range(7, 0xC000_0006));
    assert_eq!(none.breadcrumb(), None);
    for pick in 0..64 {
        assert!(faults.fault_in_a_range(pick, 0xC000_0185));
        assert_eq!(faults.breadcrumb(), Some((base, 0xC000_0185)));
    }
    assert_eq!((none.registered(), faults.registered()), (0, 2));
}

// ------------------------------------------------------------------ memory

/// The build thread's boundaries and a hide read one state from one probe: after Pressure at
/// 91 % load, 87 % is still Pressure for both, and 84 % is Calm for both.
#[test]
fn memory_state_is_one_reading() {
    let probe = FakeProbe::new(vec![
        windows_reading(70, 50),
        windows_reading(91, 50),
        windows_reading(87, 50),
        windows_reading(87, 50),
        windows_reading(84, 50),
        windows_reading(99, 3),
        windows_reading(70, 50),
        windows_reading(70, 50),
    ]);
    let state = MemoryState::new(Rules::Windows);
    let build = &state;
    let hide = &state;
    let mut seen = Vec::new();
    // The build thread at its boundaries and a hide, interleaved, one probe.
    seen.push(("build", build.read(&probe)));
    seen.push(("build", build.read(&probe)));
    seen.push(("hide", hide.read(&probe)));
    seen.push(("build", build.read(&probe)));
    seen.push(("hide", hide.read(&probe)));
    seen.push(("build", build.read(&probe)));
    seen.push(("hide", hide.read(&probe)));
    seen.push(("build", build.read(&probe)));
    let states: Vec<State> = seen.iter().map(|(_, state)| *state).collect();
    assert_eq!(
        states,
        [
            State::Calm,
            State::Pressure,
            State::Pressure,
            State::Pressure,
            State::Calm,
            State::Critical,
            State::Pressure,
            State::Calm
        ],
        "{seen:?}"
    );
    // The Low level is one more input to the same state.
    state.set_low(true);
    assert_eq!(state.read(&probe), State::Critical);
    state.set_low(false);
    assert_eq!(state.read(&probe), State::Pressure);
}

/// Windows' own load figure decides at the 90 % edge: bytes that work out to 89 % with the OS
/// reading 90 % are Pressure, as today's `memory_tight` reads them.
#[test]
fn memory_state_prefers_the_os_load() {
    let total = 32 * GB;
    let reading = Reading {
        total,
        // 11.2 % available: 89 % in use worked out from the bytes.
        available: total * 112 / 1000,
        load: Some(90),
        commit: None,
        level: None,
    };
    assert_eq!(
        MemoryState::new(Rules::Windows).read(&FakeProbe::new(vec![reading])),
        State::Pressure
    );
    let without = Reading {
        load: None,
        ..reading
    };
    assert_eq!(
        MemoryState::new(Rules::Windows).read(&FakeProbe::new(vec![without])),
        State::Calm
    );
}

/// Linux in overcommit mode 0: `Committed_AS` at 110 % of `CommitLimit` with 8 GB available
/// reads Calm, since the commit rules apply only in mode 2; in mode 2 the same reading is
/// Critical.
#[test]
fn linux_mode_0_reads_calm() {
    let meminfo = "MemTotal:       16777216 kB\nMemFree:         1000000 kB\nMemAvailable:    8388608 kB\nCommitLimit:     8388608 kB\nCommitted_AS:    9227468 kB\n";
    let pressure = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    let state = MemoryState::new(Rules::Linux);
    let mode0 = linux_reading(meminfo, "0\n", Some(pressure));
    assert_eq!(mode0.commit, None);
    assert_eq!(state.read(&FakeProbe::new(vec![mode0])), State::Calm);
    let strict = MemoryState::new(Rules::Linux);
    let mode2 = linux_reading(meminfo, "2\n", Some(pressure));
    assert_eq!(strict.read(&FakeProbe::new(vec![mode2])), State::Critical);
    // PSI alone moves it.
    let busy = MemoryState::new(Rules::Linux);
    let stalled = linux_reading(
        meminfo,
        "0",
        Some(
            "some avg10=25.00 avg60=0 avg300=0 total=0\nfull avg10=1.00 avg60=0 avg300=0 total=0\n",
        ),
    );
    assert_eq!(busy.read(&FakeProbe::new(vec![stalled])), State::Pressure);
}

// ------------------------------------------------------------------ the generator

/// Whether a folder holds two names NTFS keeps apart that Rust's per-character lowercase merges.
fn has_name_pair(node: &ModelNode) -> bool {
    if node.children.len() > 1 && node.children.len() <= 256 {
        for (at, one) in node.children.iter().enumerate() {
            let Some(a) = one.name.to_str() else {
                continue;
            };
            for two in &node.children[at + 1..] {
                if let Some(b) = two.name.to_str() {
                    if lowercase_same(&a, &b) && !same_name(&one.name, &two.name) {
                        return true;
                    }
                }
            }
        }
    }
    node.children.iter().any(has_name_pair)
}

/// Every folder key a tree holds.
fn folder_keys(node: &ModelNode, out: &mut BTreeSet<u64>) {
    if node.kind == ModelKind::Folder {
        out.insert(node.key);
    }
    for child in &node.children {
        folder_keys(child, out);
    }
}

/// In 50 seeds of 200 steps every operation kind applies whole (every action of it applied, in
/// the harness's order: the burst's own first, then those at points) at least 100 times, every
/// in-step point kind and write point kind is drawn at least 100 times, every name class enters
/// the model at least 100 times, and bursts with a name reused at least 1,000 times (card
/// F1.1b, M9). The name classes form their pairs in a folder (M10), and no folder key is used
/// twice (m1).
#[test]
fn generator_covers_every_op() {
    let mut kinds: BTreeMap<OpKind, u32> = BTreeMap::new();
    let mut points: BTreeMap<PointKind, u32> = BTreeMap::new();
    let mut writes: BTreeMap<WriteKind, u32> = BTreeMap::new();
    let mut classes: BTreeMap<NameClass, u32> = BTreeMap::new();
    let mut reused_bursts = 0u32;
    let (mut pair_steps, mut steps) = (0u32, 0u32);
    let (mut folder_creates, mut reused_keys) = (0u32, 0u32);
    for seed in 0..50 {
        let mut generator = Generator::new(seed);
        let mut model = world_for(&generator);
        let mut keys = BTreeSet::new();
        for unit in &model.units {
            folder_keys(&unit.root, &mut keys);
        }
        for _ in 0..200 {
            let step = generator.step(&model, &Feedback::default());
            let mut reused = false;
            let order: Vec<&_> = step
                .ops
                .iter()
                .filter(|op| op.point.is_none())
                .chain(step.ops.iter().filter(|op| op.point.is_some()))
                .collect();
            for op in order {
                if let Some(point) = op.point {
                    *points.entry(point.kind()).or_default() += 1;
                }
                for platform in &op.platform {
                    if let Platform::Crash { kind, .. } = platform {
                        *writes.entry(*kind).or_default() += 1;
                    }
                }
                reused |= op.reused;
                let mut whole = true;
                for action in &op.actions {
                    let applied = model.apply(action, step.now).is_ok();
                    whole &= applied;
                    if let (
                        true,
                        Action::Create {
                            unit,
                            parent,
                            name,
                            kind: ModelKind::Folder,
                            ..
                        },
                    ) = (applied, action)
                    {
                        let rel: Vec<_> = parent.iter().cloned().chain([name.clone()]).collect();
                        let key = model.node(*unit, &rel).expect("made").key;
                        folder_creates += 1;
                        if !keys.insert(key) {
                            reused_keys += 1;
                        }
                    }
                }
                // A busy hold applies when the folder it names is there.
                let held = op.platform.iter().all(|platform| match platform {
                    Platform::Busy { unit, path, .. } => model
                        .node(*unit, path)
                        .is_some_and(|node| node.kind == ModelKind::Folder),
                    _ => true,
                });
                if whole && held {
                    *kinds.entry(op.kind).or_default() += 1;
                    for class in &op.classes {
                        *classes.entry(*class).or_default() += 1;
                    }
                }
            }
            if reused {
                reused_bursts += 1;
            }
            steps += 1;
            if model.units.iter().any(|unit| has_name_pair(&unit.root)) {
                pair_steps += 1;
            }
        }
    }
    println!("GENERATOR operations applied whole by kind {kinds:?}");
    println!("GENERATOR name classes in the model {classes:?}");
    println!(
        "GENERATOR steps ending with an NTFS-distinct, lowercase-equal pair in a folder: {pair_steps} of {steps}; folder creates {folder_creates}, keys used twice {reused_keys}"
    );
    assert_eq!(reused_keys, 0, "a folder key was used twice");
    assert!(
        pair_steps * 4 >= steps,
        "a name pair stood in a folder at only {pair_steps} of {steps} steps"
    );
    // A switch flips only for a generator that draws the switches (D332), which this one does
    // not: `the_generator_draws_each_switch` holds that kind.
    let short: Vec<String> = OpKind::ALL
        .iter()
        .filter(|kind| **kind != OpKind::SkipFlip)
        .filter(|kind| kinds.get(kind).copied().unwrap_or(0) < 100)
        .map(|kind| format!("{kind:?} {}", kinds.get(kind).copied().unwrap_or(0)))
        .chain(
            PointKind::ALL
                .iter()
                .filter(|kind| points.get(kind).copied().unwrap_or(0) < 100)
                .map(|kind| format!("{kind:?} {}", points.get(kind).copied().unwrap_or(0))),
        )
        .chain(
            WriteKind::ALL
                .iter()
                .filter(|kind| writes.get(kind).copied().unwrap_or(0) < 100)
                .map(|kind| format!("{kind:?} {}", writes.get(kind).copied().unwrap_or(0))),
        )
        .chain(
            NameClass::ALL
                .iter()
                .filter(|class| classes.get(class).copied().unwrap_or(0) < 100)
                .map(|class| format!("{class:?} {}", classes.get(class).copied().unwrap_or(0))),
        )
        .collect();
    assert!(short.is_empty(), "under 100 in 50 seeds: {short:?}");
    assert!(
        reused_bursts >= 1_000,
        "only {reused_bursts} bursts reused a name"
    );
}

/// A generator that draws the switches (D332, `Generator.skips`) sets each of them both ways, in
/// 50 seeds of 200 steps, at least 100 times each, every count of a flip the model applied whole;
/// one that does not draws none, so its seeds draw what they drew before the switches.
#[test]
fn the_generator_draws_each_switch() {
    let mut flips: BTreeMap<(Skip, bool), u32> = BTreeMap::new();
    for seed in 0..50 {
        for draws in [true, false] {
            let mut generator = Generator::new(seed);
            generator.skips = draws;
            let mut model = world_for(&generator);
            for _ in 0..200 {
                let step = generator.step(&model, &Feedback::default());
                for op in &step.ops {
                    for action in &op.actions {
                        let applied = model.apply(action, step.now).is_ok();
                        if let Action::Skip { which, on } = action {
                            assert!(
                                draws,
                                "seed {seed}: a generator that draws no switch flipped {which:?}"
                            );
                            if applied {
                                *flips.entry((*which, *on)).or_default() += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    for which in Skip::ALL {
        for on in [false, true] {
            let count = flips.get(&(which, on)).copied().unwrap_or(0);
            assert!(
                count >= 100,
                "{which:?} set {on} only {count} times in 50 seeds"
            );
        }
    }
}

/// A root is added anywhere (SECTION-SCOPE 9): directly below an exclusion at least 200 times in
/// 50 seeds (measured 288; `random_folder` alone gives 101, so the generator's own draw of such a
/// folder is what passes), and inside admitted content, a folder the model answers, at least 20
/// (measured 719).
#[test]
fn the_generator_adds_roots_anywhere() {
    let folded = flashrail_match::scope::folded;
    let (mut below, mut inside) = (0u32, 0u32);
    for seed in 0..50 {
        let mut generator = Generator::new(seed);
        let mut model = world_for(&generator);
        for _ in 0..200 {
            let step = generator.step(&model, &Feedback::default());
            for op in &step.ops {
                for action in &op.actions {
                    if let Action::AddRoot(root) = action {
                        let parent = root.rsplit_once('\\').map_or("", |(above, _)| above);
                        let excluded = &model.scope.excluded;
                        if excluded.iter().any(|path| folded(path) == folded(parent)) {
                            below += 1;
                        } else if model
                            .entries()
                            .iter()
                            .any(|row| row.is_dir && folded(&row.path) == folded(root))
                        {
                            inside += 1;
                        }
                    }
                    let _ = model.apply(action, step.now);
                }
            }
        }
    }
    println!("ROOTS below an exclusion {below}, inside admitted content {inside}");
    assert!(
        inside >= 20,
        "a root inside admitted content was added {inside} times in 50 seeds"
    );
    assert!(
        below >= 200,
        "a root directly below an exclusion was added {below} times in 50 seeds"
    );
}

/// A resume to an older cursor, a refused commit's retry, parks the unit: nothing in its source
/// wakes the index, not even the records past the ones it read, until it reads again at a wake
/// that happens anyway (design 4.1; C5c1.9 finding 2: under a full disk, the follower read the
/// same 256 records at every wake otherwise). F1.4's sources keep the same rule.
#[test]
fn fake_a_resume_to_an_older_cursor_parks_the_unit() {
    let mut fake = two_folders(SourceKind::Journal);
    fake.resume(0, None);
    let durable = {
        let journal = &fake.disk.unit(0).expect("unit 0").journal;
        Cursor {
            journal: journal.id,
            usn: journal.next,
            fingerprint: journal.records.back().map(|record| record.fingerprint()),
        }
    };
    for at in 0..4 {
        create(&mut fake, "F", &format!("n{at}"), false);
    }
    assert!(
        matches!(fake.step(0, 2), Change::Records { .. }),
        "records to read"
    );
    assert!(fake.has_news(0), "records past the read did not wake the index");
    fake.resume(0, Some(durable));
    assert!(
        !fake.has_news(0),
        "a resume to an older cursor left the unit's records waking the index"
    );
    assert!(
        matches!(fake.step(0, 2), Change::Records { .. }),
        "the records again from the older cursor"
    );
    assert!(
        fake.has_news(0),
        "the unit's next read did not unpark it: the records past it wake nothing"
    );
    // Read to its end, a resume to the older cursor leaves the read waiting at the end: a new
    // record wakes the index as any record does.
    while matches!(fake.step(0, 100), Change::Records { .. }) {}
    fake.resume(0, Some(durable));
    create(&mut fake, "F", "later", false);
    assert!(
        fake.has_news(0),
        "a unit read to its end and resumed at an older cursor was parked: a new record did not wake it"
    );
}
