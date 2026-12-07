//! A fake of every platform trait (design 11.2), driven by the reference harness.
//!
//! - [`volume`]: the disk, its units and their NTFS habits; `Volumes`.
//! - [`lister`]: listings in a shuffled order, with operations landing between two entries.
//! - [`journal`] and [`watch`]: the two change sources.
//! - [`points`]: the queue of operations waiting for a named point.
//! - [`store`]: storage that tears, holds, fills, and stops as a kill or a power loss.
//! - [`clock`], [`memory`], [`power`], [`faults`].
//!
//! [`Fake`] holds them together and implements `Lister`, `ChangeSource` and `Volumes`, so an
//! index under test takes it where the Windows platform would go.
//!
//! Each behaviour a check stands on has a flag that turns it off (`Disk::holds_busy`,
//! `per_entry`, `per_folder_aliases`, `Journal::drops`, `FakeStore::tears`, `holds`, `fills`,
//! `stops`, `Fake::rereads`, `Points::ignoring`): the fake's sabotages are runtime flags, each
//! flipped by a test that asserts the check it feeds then fails.

pub mod clock;
pub mod faults;
pub mod journal;
pub mod lister;
pub mod memory;
pub mod points;
pub mod power;
pub mod store;
pub mod volume;
pub mod watch;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::platform::{
    Arm, Change, ChangeSource, Clock, Cursor, EngineIo, FolderKey, MappingFaults, MemoryProbe,
    Point, Points as PlatformPoints, PowerSource, Reading, SourceKind, Storage, UnitId, UnitInfo,
    Volumes,
};
use points::Points;
use volume::Disk;

/// The fake platform.
pub struct Fake {
    pub disk: Disk,
    pub points: Points,
    pub store: store::FakeStore,
    pub clock: clock::FakeClock,
    pub probe: memory::FakeProbe,
    pub power: power::FakePower,
    pub person: power::FakePerson,
    pub faults: faults::FakeFaults,
    cursors: HashMap<UnitId, Cursor>,
    /// Where each journal unit's reads have reached in this process, and the unit's generation
    /// then: the read a real index keeps waiting there wakes it, not the older cursor it resumes
    /// to retry a refused commit, and it dies with the unit's root handle when the unit goes.
    reached: HashMap<UnitId, (Cursor, u32)>,
    /// The units whose reads went back to an older cursor (a refused commit's retry): parked, so
    /// nothing in their source wakes the index until it reads them again at a wake that happens
    /// anyway (design 4.1). F1.4's sources keep the same rule.
    parked: HashSet<UnitId>,
    /// Listings and record reads since the index began its batch.
    pub listings: u32,
    pub records: u32,
    /// Every `list`, `read`, `probe` and `links` since a test set this to an empty log, oldest
    /// first; nothing is logged while it is `None`, and no batch clears it.
    pub calls: Option<Vec<lister::Called>>,
    /// The path an opened probe of a folder reports in place of its own, by unit and key: what a
    /// link's target reports.
    pub elsewhere: HashMap<(UnitId, FolderKey), Vec<Vec<u16>>>,
    /// Folders whose attribute probe returns `Probed::Refused`, by unit and key (default empty;
    /// never drawn by the generator, set by tests exercising D329 item 1).
    pub probe_refused: HashSet<(UnitId, FolderKey)>,
    /// The most entries one listing returned since the harness last set it to 0.
    pub widest: u32,
    /// Called before every read of the disk, and after every operation a point applied, so
    /// the harness can record each version a read can return.
    pub observer: Option<Box<dyn FnMut(&Disk)>>,
    /// When false a listing never reads its folder again after an operation lands inside it
    /// (the sabotage `fake_lister_mid_listing` turns red on).
    pub rereads: bool,
    /// Where each folder key is, as of the disk's change count: a listing by key finds its
    /// folder without walking the tree.
    keys: KeyPaths,
}

/// Each folder's path by unit and key, and the change count it was read at.
type KeyPaths = std::cell::RefCell<Option<(u64, HashMap<(UnitId, FolderKey), Vec<Vec<u16>>>)>>;

impl Fake {
    pub fn new(seed: u64) -> Self {
        Self {
            disk: Disk::new(seed),
            points: Points::default(),
            store: store::FakeStore::new(seed),
            clock: clock::FakeClock::default(),
            probe: memory::FakeProbe::new(vec![memory::windows_reading(50, 50)]),
            power: power::FakePower::default(),
            person: power::FakePerson::default(),
            faults: faults::FakeFaults::default(),
            cursors: HashMap::new(),
            reached: HashMap::new(),
            parked: HashSet::new(),
            listings: 0,
            records: 0,
            calls: None,
            elsewhere: HashMap::new(),
            probe_refused: HashSet::new(),
            widest: 0,
            observer: None,
            rereads: true,
            keys: std::cell::RefCell::new(None),
        }
    }

    /// The path of the folder with `key` in `unit`, now.
    pub fn path_of_key(&self, unit: UnitId, key: FolderKey) -> Option<Vec<Vec<u16>>> {
        let mut keys = self.keys.borrow_mut();
        let fresh = keys
            .as_ref()
            .is_some_and(|(at, _)| *at == self.disk.changes);
        if !fresh {
            fn visit(
                node: &volume::FakeNode,
                unit: UnitId,
                path: &mut Vec<Vec<u16>>,
                out: &mut HashMap<(UnitId, FolderKey), Vec<Vec<u16>>>,
            ) {
                if node.folder {
                    out.entry((unit, node.key)).or_insert_with(|| path.clone());
                }
                for child in &node.children {
                    if child.folder {
                        path.push(child.name.clone());
                        visit(child, unit, path, out);
                        path.pop();
                    }
                }
            }
            let mut out = HashMap::new();
            for fake in &self.disk.units {
                visit(&fake.root, fake.id, &mut Vec::new(), &mut out);
            }
            *keys = Some((self.disk.changes, out));
        }
        keys.as_ref()
            .and_then(|(_, out)| out.get(&(unit, key)).cloned())
    }

    /// The volume restored under the same journal id, as far as the fake can make it: a restore
    /// rolls the disk back with its journal, and the fake's disk stays, so only records the
    /// index has already read AND committed durably while the unit is present are rolled back
    /// (their USNs then go to new records). With records it has not read or committed durably,
    /// the journal is truncated instead: a gap the index can see, never a change on disk with
    /// no record (V5 seed 798).
    pub fn roll_back_journal(
        &mut self,
        unit: UnitId,
        records: usize,
        durable: Option<Cursor>,
    ) {
        let cursor = self.cursors.get(&unit).copied();
        let Some(fake) = self.disk.unit_mut(unit) else {
            return;
        };
        let read_all = fake.present
            && cursor.is_some_and(|cursor| {
                cursor.journal == fake.journal.id && cursor.usn >= fake.journal.next
            })
            && durable.is_some_and(|cursor| {
                cursor.journal == fake.journal.id && cursor.usn >= fake.journal.next
            });
        if read_all {
            fake.journal.roll_back(records);
            // The reads waiting past the journal's new end wait at that end: the next record
            // wakes the index, which then reads the reuse from its own cursor.
            let next = fake.journal.next;
            if let Some((reached, _)) = self.reached.get_mut(&unit) {
                if reached.usn > next {
                    reached.usn = next;
                    reached.fingerprint = None;
                }
            }
        } else {
            fake.journal.truncate();
        }
    }

    /// The index's process ended: its watches end with it (a watch is a handle the process
    /// held), so nothing is recorded until the next process arms them again, and so do the ranges
    /// its fault handler knew and its in-memory journal read cursors.
    pub fn process_ended(&mut self) {
        for fake in &mut self.disk.units {
            fake.watch.disarm();
        }
        self.cursors.clear();
        self.reached.clear();
        self.parked.clear();
        self.faults.process_ended();
    }

    /// A read reached `cursor`: the furthest of the process's reads of the unit, or the start of
    /// another journal or of the unit's new generation.
    fn reach_read(&mut self, unit: UnitId, cursor: Cursor) {
        let generation = self.disk.unit(unit).map_or(0, |fake| fake.generation);
        let further = self.reached.get(&unit).is_none_or(|(was, at)| {
            *at != generation || was.journal != cursor.journal || cursor.usn > was.usn
        });
        if further {
            self.reached.insert(unit, (cursor, generation));
        }
    }

    /// Whether the unit's change source has something for the index now: a record past where
    /// its reads reached, a gap a read from there would meet, or a watch's records or overflow.
    /// This is what wakes an index on a real machine (card F1.1c, C1). An index that resumed an
    /// older cursor to retry a refused commit is not woken by its source at all, not even by the
    /// records past the ones it read: it retries at a wake that happens anyway, and its next read
    /// unparks it. A unit the index has not read since it last came back wakes nothing: its read
    /// went with the old root handle.
    pub fn has_news(&self, unit: UnitId) -> bool {
        let Some(fake) = self.disk.unit(unit) else {
            return false;
        };
        if !fake.present || self.parked.contains(&unit) {
            return false;
        }
        match fake.source {
            SourceKind::Journal => self.reached.get(&unit).is_some_and(|(cursor, at)| {
                let mut cursor = *cursor;
                *at == fake.generation
                    && !matches!(fake.journal.step(&mut cursor, 1), Change::Caught(_))
            }),
            SourceKind::Watch => fake.watch.overflowed || !fake.watch.records.is_empty(),
        }
    }

    /// How many records the change sources have lost so far: journal records past its
    /// capacity, and watch buffers overflowed. A step that loses any is followed by a quiet one
    /// (card F1.1c, M13).
    pub fn lost(&self) -> u64 {
        self.disk
            .units
            .iter()
            .map(|unit| unit.journal.dropped + unit.watch.overflows)
            .sum()
    }

    pub(crate) fn observe(&mut self) {
        if let Some(observer) = self.observer.as_mut() {
            observer(&self.disk);
        }
    }
}

impl PlatformPoints for Fake {
    /// The index reached `point`: every operation waiting there applies now, and the version
    /// each leaves is observed, since a read already under way can return it.
    fn reach(&mut self, point: Point) {
        for pending in self.points.take(point) {
            pending(&mut self.disk, &mut self.faults, &self.store);
            self.observe();
        }
    }

    /// The index began a batch: listings and record reads count from 0 again.
    fn begin_batch(&mut self) {
        self.listings = 0;
        self.records = 0;
    }
}

/// The engine takes the whole fake where the Windows platform would go: its store for storage,
/// itself for the points, faults, clock, memory probe, power source and the person.
impl EngineIo for Fake {
    fn storage(&mut self) -> &mut dyn Storage {
        &mut self.store
    }
    fn stored(&self) -> &dyn Storage {
        &self.store
    }
    fn storage_and_faults(&mut self) -> (&mut dyn Storage, Option<&mut dyn MappingFaults>) {
        (&mut self.store, Some(&mut self.faults))
    }
    fn storage_and_memory(&mut self) -> (&mut dyn Storage, &dyn MemoryProbe) {
        (&mut self.store, &self.probe)
    }
    fn clock_now_ms(&self) -> u64 {
        self.clock.now_ms()
    }
    fn set_retry_timer(&mut self, at_ms: Option<u64>) {
        self.clock.set_timer(at_ms);
    }
    fn memory_reading(&self) -> Reading {
        self.probe.read()
    }
    fn power_saver(&self) -> bool {
        self.power.saver()
    }
    fn idle_for(&mut self) -> Duration {
        self.person.idle_for(self.clock.millis)
    }
    fn full_screen(&mut self) -> bool {
        self.person.full_screen()
    }
}

impl Volumes for Fake {
    fn derive(&mut self) -> Vec<UnitInfo> {
        self.observe();
        self.disk.derive()
    }

    fn root_alive(&mut self, unit: UnitId) -> bool {
        self.disk.root_alive(unit)
    }
}

impl ChangeSource for Fake {
    fn resume(&mut self, unit: UnitId, cursor: Option<Cursor>) {
        let Some(fake) = self.disk.unit(unit) else {
            return;
        };
        // A resume at the end stands after the journal's newest record, as a real platform's
        // does: its fingerprint lets a later roll back read as a gap rather than skip the
        // records that take the old numbers.
        let start = cursor.unwrap_or(Cursor {
            journal: fake.journal.id,
            usn: fake.journal.next,
            fingerprint: fake
                .journal
                .records
                .back()
                .map(|record| record.fingerprint()),
        });
        let generation = fake.generation;
        self.cursors.insert(unit, start);
        // Resuming at the journal's end, or a process's first resume, starts the reads there;
        // an older cursor resumed to retry a refused commit leaves them where they reached. Records
        // past that reach mean the reads stopped short of the source's end, with no read waiting
        // there: the unit is parked until its next read.
        if cursor.is_none() || !self.reached.contains_key(&unit) {
            self.reached.insert(unit, (start, generation));
        } else if self.has_news(unit) {
            self.parked.insert(unit);
        }
    }

    fn step(&mut self, unit: UnitId, budget: usize) -> Change {
        self.parked.remove(&unit);
        self.observe();
        let Some(fake) = self.disk.unit_mut(unit) else {
            return Change::Unavailable(2);
        };
        if !fake.present {
            return Change::Unavailable(21);
        }
        let mut reached = None;
        let change = match fake.source {
            SourceKind::Journal => {
                let journal_id = fake.journal.id;
                let journal_next = fake.journal.next;
                let cursor = self.cursors.entry(unit).or_insert(Cursor {
                    journal: journal_id,
                    usn: journal_next,
                    fingerprint: None,
                });
                let before = cursor.usn;
                let change = fake.journal.step(cursor, budget);
                let read = if matches!(change, Change::Records { .. }) {
                    (cursor.usn - before) as u32
                } else {
                    0
                };
                reached = Some(*cursor);
                (change, read)
            }
            SourceKind::Watch => {
                let before = fake.watch.records.len();
                let change = fake.watch.step(budget);
                let read = match &change {
                    Change::Records { .. } => (before - fake.watch.records.len()) as u32,
                    _ => 0,
                };
                (change, read)
            }
        };
        let (change, read) = change;
        if let Some(cursor) = reached {
            self.reach_read(unit, cursor);
        }
        for _ in 0..read {
            let at = self.records;
            self.records += 1;
            self.reach(Point::AfterRecordRead(at));
        }
        change
    }

    fn arm(&mut self, unit: UnitId, _mode: Arm) {
        if let Some(fake) = self.disk.unit_mut(unit) {
            if fake.present && fake.source == SourceKind::Watch {
                fake.watch.arm();
            }
        }
    }
}
