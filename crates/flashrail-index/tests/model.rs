//! The fakes, the one memory state and the generator, each against what the design says it
//! must do (card F1.1).

use std::collections::{BTreeMap, BTreeSet};

use flashrail_index::engine::memory::{linux_reading, MemoryState, Rules, State};
use flashrail_index::platform::fake::journal::{Journal, Reason};
use flashrail_index::platform::fake::memory::{windows_reading, FakeProbe};
use flashrail_index::platform::fake::points::Point;
use flashrail_index::platform::fake::store::FakeStore;
use flashrail_index::platform::fake::volume::{FakeNode, FsOp};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{
    Change, Cursor, Gap, Lister, SourceKind, Storage, StoreError, Target,
};
use flashrail_match::reference::generator::{world, Platform};
use flashrail_match::reference::generator::{Generator, OpKind, PointKind, WriteKind};
use flashrail_match::reference::names::NameClass;

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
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

/// An operation inside listing 0 between entry 3 and 4: the entries before show the old
/// state and the ones after the new; a renamed entry is seen 0, 1 or 2 times, each at least
/// 100 times in 1,000 runs.
#[test]
fn fake_lister_mid_listing() {
    let mut seen = [0u32; 3];
    for run in 0..1_000u64 {
        let mut fake = eight_files(run + 1);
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
        let pending = Box::new(
            move |disk: &mut flashrail_index::platform::fake::volume::Disk| {
                assert!(disk.apply(&rename, 10));
                assert!(disk.apply(&edit, 10));
            },
        );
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
                assert_eq!(
                    child.kib,
                    if at <= 3 { 1 } else { 99 },
                    "run {run}: f5 at {at}"
                );
            }
        }
        let moved = listing
            .children
            .iter()
            .filter(|child| child.name == units("f2") || child.name == units("g2"))
            .count();
        assert!(moved <= 2, "run {run}: the moved entry seen {moved} times");
        seen[moved] += 1;
    }
    for (times, count) in seen.iter().enumerate() {
        assert!(
            *count >= 100,
            "the moved entry was seen {times} times in only {count} of 1,000 runs ({seen:?})"
        );
    }
}

/// A write torn at each 512-byte boundary reads back torn; a held file refuses a rename over
/// it and a delete as probed; a full disk fails every write and growth; delete-on-close files
/// vanish at a stop; a second process cannot take `LOCK`.
#[test]
fn fake_store_tears_holds_and_fills() {
    // Torn at every boundary of a 4 KB write, 0 to 8 sectors kept.
    let mut kept = BTreeSet::new();
    for seed in 0..400u64 {
        let mut store = FakeStore::new(seed + 1);
        store.create("list", false).expect("create");
        store.write("list", 0, &[0u8; 4096]).expect("write");
        store.flush("list").expect("flush");
        store.write("list", 0, &[7u8; 4096]).expect("write");
        store.stop();
        store.reopen();
        let bytes = store.read("list").expect("read");
        let sevens = bytes.iter().take_while(|&&b| b == 7).count();
        assert_eq!(sevens % 512, 0, "torn inside a sector");
        assert!(bytes[sevens..].iter().all(|&b| b == 0));
        kept.insert(sevens / 512);
    }
    assert_eq!(kept.len(), 9, "not torn at every boundary: {kept:?}");

    // A holder without delete sharing refuses the handle rename (32), the move (5) and the
    // delete (32); one with delete sharing passes the handle rename and the delete.
    for delete_sharing in [false, true] {
        let mut store = FakeStore::new(9);
        for file in ["CURRENT", "CURRENT.tmp", "base"] {
            store.create(file, false).expect("create");
        }
        store.hold("CURRENT", delete_sharing);
        store.hold("base", delete_sharing);
        assert_eq!(
            store.replace_by_move("CURRENT.tmp", "CURRENT"),
            Err(StoreError::Refused)
        );
        let renamed = store.replace("CURRENT.tmp", "CURRENT");
        let deleted = store.delete("base");
        if delete_sharing {
            assert_eq!(renamed, Ok(()));
            assert_eq!(deleted, Ok(()));
        } else {
            assert_eq!(renamed, Err(StoreError::Sharing));
            assert_eq!(deleted, Err(StoreError::Sharing));
        }
    }

    // A full disk fails every write and growth.
    let mut store = FakeStore::new(3);
    store.create("list", false).expect("create");
    store.full = true;
    assert_eq!(store.write("list", 0, b"x"), Err(StoreError::Full));
    assert_eq!(store.create("other", false), Err(StoreError::Full));
    assert_eq!(store.free_space(), 0);
    store.full = false;
    assert_eq!(store.write("list", 0, b"x"), Ok(()));

    // Delete-on-close files vanish at a stop; the lock goes with its process.
    let mut store = FakeStore::new(4);
    store.create("scratch", true).expect("create");
    store.create("kept", false).expect("create");
    store.flush("kept").expect("flush");
    assert_eq!(store.lock(1), Ok(()));
    assert_eq!(store.lock(2), Err(StoreError::Locked));
    store.stop();
    store.reopen();
    assert!(!store.exists("scratch"));
    assert!(store.exists("kept"));
    assert_eq!(store.lock(2), Ok(()));
}

/// A journal whose capacity overflows drops its oldest records, and the cursor below them
/// reads as a gap; a recreated journal and a cursor past its end are gaps of their own.
#[test]
fn fake_journal_gaps() {
    let mut journal = Journal::new(7, 4);
    let mut cursor = Cursor { journal: 7, usn: 1 };
    for at in 0..10 {
        journal.push(at, 0, false, Reason::Data, Vec::new());
    }
    assert_eq!(journal.step(&mut cursor, 1), Change::Gap(Gap::Lost));
    let mut caught = Cursor {
        journal: 7,
        usn: journal.first,
    };
    assert!(
        matches!(journal.step(&mut caught, 100), Change::Folders(folders) if folders.len() == 4)
    );
    assert!(matches!(journal.step(&mut caught, 100), Change::Caught(_)));
    let mut ahead = Cursor {
        journal: 7,
        usn: journal.next + 5,
    };
    assert_eq!(journal.step(&mut ahead, 1), Change::Gap(Gap::Reused));
    journal.recreate();
    assert_eq!(journal.step(&mut caught, 1), Change::Gap(Gap::Recreated));
    journal.truncate();
    let mut fresh = Cursor {
        journal: journal.id,
        usn: 1,
    };
    assert_eq!(journal.step(&mut fresh, 1), Change::Gap(Gap::Lost));
}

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

/// In 50 seeds of 200 steps every operation kind, in-step point kind, write point kind and
/// name class occurs at least 100 times, and bursts with a name reused at least 1,000 times.
#[test]
fn generator_covers_every_op() {
    let mut kinds: BTreeMap<OpKind, u32> = BTreeMap::new();
    let mut points: BTreeMap<PointKind, u32> = BTreeMap::new();
    let mut writes: BTreeMap<WriteKind, u32> = BTreeMap::new();
    let mut classes: BTreeMap<NameClass, u32> = BTreeMap::new();
    let mut reused_bursts = 0u32;
    for seed in 0..50 {
        let mut generator = Generator::new(seed);
        let mut model = world(generator.wide);
        for _ in 0..200 {
            let step = generator.step(&model);
            let mut reused = false;
            for op in &step.ops {
                *kinds.entry(op.kind).or_default() += 1;
                if let Some(point) = op.point {
                    *points.entry(point.kind()).or_default() += 1;
                }
                for platform in &op.platform {
                    if let Platform::Crash { kind, .. } = platform {
                        *writes.entry(*kind).or_default() += 1;
                    }
                }
                for class in &op.classes {
                    *classes.entry(*class).or_default() += 1;
                }
                reused |= op.reused;
                for action in &op.actions {
                    let _ = model.apply(action, step.now);
                }
            }
            if reused {
                reused_bursts += 1;
            }
        }
    }
    let short: Vec<String> = OpKind::ALL
        .iter()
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
