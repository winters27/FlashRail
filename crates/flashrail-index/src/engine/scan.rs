//! The scan array (design 4.2): where each entry that answers from the list is, what the search
//! side judges it by, and its two anchors, in mapped temporary files of its own.
//!
//! | File | Holds |
//! | --- | --- |
//! | `scan-slots-<n>.tmp` | 68 bytes an entry, in no order; a slot never moves |
//! | `scan-index-<n>.tmp` | 4 bytes a place of a hash table of the slots, at most three quarters full |
//!
//! A publish reads every change entry of the trees and writes those that came and those that
//! left. An entry is the same while its unit's pair is and its bytes lie where they did.

use std::collections::{BTreeMap, HashMap};

use super::base::{ext_hash, signature, BaseView};
use super::publish::{anchor, Anchoring};
use super::records::{repl_entry_in, EntryIn};
use super::tables::{mixed, sound, u32_at, u64_at, Read, Table};
use super::tree::Tree;
use crate::platform::{Storage, StoreError};

/// Where a change entry's bytes lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// In the list: a record's offset, and its entry's in it.
    Record { at: u64, item: u32 },
    /// In the base, at this rank.
    Base(u32),
}

/// An entry that answers from the list: its folder's key, and where it is. 24 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changed {
    pub folder: u64,
    pub source: Source,
}

/// The scan array's entry: the signature column (24 bytes), its unit and folder, its place in a
/// record or in the base, its facts, its extension hash and two anchors.
pub const SCAN_ENTRY: u64 = 68;

const SLOT: usize = SCAN_ENTRY as usize;
/// Where an entry's unit, its folder, its record, its item, and the rest of it are in a slot. A
/// free slot's record is 0, and its item the next free one's index and one.
const UNIT: usize = 24;
const FOLDER: usize = 28;
const RECORD: usize = 36;
const ITEM: usize = 44;
/// An entry of the base: its item is its rank.
const IN_BASE: u64 = u64::MAX;
/// A place of the index whose entry left.
const LEFT: u32 = u32::MAX;

/// Which entry a slot is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Id {
    unit: u32,
    folder: u64,
    record: u64,
    item: u32,
}

impl Id {
    fn of(unit: u32, change: &Changed) -> Self {
        let (record, item) = match change.source {
            Source::Record { at, item } => (at, item),
            Source::Base(rank) => (IN_BASE, rank),
        };
        Id {
            unit,
            folder: change.folder,
            record,
            item,
        }
    }

    /// A slot's, none for a free one.
    fn read(slot: &[u8]) -> Option<Self> {
        let record = u64_at(slot, RECORD).filter(|record| *record != 0)?;
        Some(Id {
            unit: u32_at(slot, UNIT)?,
            folder: u64_at(slot, FOLDER)?,
            record,
            item: u32_at(slot, ITEM)?,
        })
    }

    fn hash(&self) -> usize {
        let place = mixed(self.record ^ (u64::from(self.item) << 40));
        mixed(place ^ self.folder ^ (u64::from(self.unit) << 56)) as usize
    }
}

fn slot(slots: &[u8], at: u32) -> &[u8] {
    let at = at as usize * SLOT;
    slots.get(at..at + SLOT).unwrap_or(&[])
}

/// Where in an index of `count` places (a power of two, or none) the slot `same` knows is, and
/// the first place free on the way; `word` answers a place's word.
fn probe(
    count: usize,
    hash: usize,
    word: impl Fn(usize) -> u32,
    same: impl Fn(u32) -> bool,
) -> (Option<usize>, Option<usize>) {
    let mut free = None;
    let mut at = hash;
    for _ in 0..count {
        at &= count - 1;
        match word(at) {
            0 => return (None, free.or(Some(at))),
            LEFT => free = free.or(Some(at)),
            held if same(held - 1) => return (Some(at), free),
            _ => {}
        }
        at += 1;
    }
    (None, free)
}

/// The slot that holds an entry.
fn find(index: &[u8], slots: &[u8], id: &Id) -> Option<u32> {
    let word = |at: usize| u32_at(index, at * 4).unwrap_or(0);
    let same = |held: u32| Id::read(slot(slots, held)).as_ref() == Some(id);
    let (found, _) = probe(index.len() / 4, id.hash(), word, same);
    Some(word(found?) - 1)
}

/// The index of `slots`, with room for `live` at most three quarters of it.
fn indexed(slots: &[u8], live: usize) -> Vec<u8> {
    if live == 0 {
        return Vec::new();
    }
    let count = (live * 4 / 3 + 1).next_power_of_two().max(64);
    let mut out = vec![0u8; count * 4];
    for (at, slot) in slots.chunks_exact(SLOT).enumerate() {
        let Some(id) = Id::read(slot) else {
            continue;
        };
        let word = |at: usize| u32_at(&out, at * 4).unwrap_or(0);
        if let (_, Some(free)) = probe(count, id.hash(), word, |_| false) {
            out[free * 4..free * 4 + 4].copy_from_slice(&(at as u32 + 1).to_le_bytes());
        }
    }
    out
}

/// Slots as puts, neighbors in one.
fn puts<const N: usize>(slots: &BTreeMap<usize, [u8; N]>) -> Vec<(usize, Vec<u8>)> {
    let mut out: Vec<(usize, Vec<u8>)> = Vec::new();
    for (at, bytes) in slots {
        match out.last_mut() {
            Some((from, held)) if *from + held.len() == at * N => held.extend(bytes),
            _ => out.push((at * N, bytes.to_vec())),
        }
    }
    out
}

/// The entry a change names.
pub fn entry_at<'a>(
    list: &'a [u8],
    base: &BaseView<'a>,
    record: u64,
    item: u32,
) -> Option<EntryIn<'a>> {
    if record != IN_BASE {
        return repl_entry_in(list, record, item);
    }
    if item >= base.entries() {
        return None;
    }
    let entry = base.entry(item);
    Some(EntryIn {
        name: entry.name,
        kind: entry.kind,
        hidden: entry.hidden(),
        kib: entry.kib,
        time: entry.time,
        key: 0,
    })
}

/// A unit's entries in the scan array `slots`: each one's folder, and the entry where it lies.
pub fn entries<'a>(
    slots: &'a [u8],
    unit: u32,
    list: &'a [u8],
    base: BaseView<'a>,
) -> impl Iterator<Item = (u64, EntryIn<'a>)> + 'a {
    slots.chunks_exact(SLOT).filter_map(move |slot| {
        let id = Id::read(slot).filter(|id| id.unit == unit)?;
        let entry = entry_at(list, &base, id.record, id.item);
        Some((id.folder, sound(entry, "a slot's entry")))
    })
}

/// An entry's slot, its anchors aside.
fn columns(id: &Id, entry: &EntryIn<'_>) -> [u8; SLOT] {
    let shown = String::from_utf8_lossy(entry.name);
    let (all, words, near) = signature(&shown);
    let mut slot = [0u8; SLOT];
    slot[..8].copy_from_slice(&all.to_le_bytes());
    slot[8..16].copy_from_slice(&words.to_le_bytes());
    slot[16..UNIT].copy_from_slice(&near.to_le_bytes());
    slot[UNIT..FOLDER].copy_from_slice(&id.unit.to_le_bytes());
    slot[FOLDER..RECORD].copy_from_slice(&id.folder.to_le_bytes());
    slot[RECORD..ITEM].copy_from_slice(&id.record.to_le_bytes());
    slot[ITEM..48].copy_from_slice(&id.item.to_le_bytes());
    slot[48..52].copy_from_slice(&entry.kib.to_le_bytes());
    slot[52..56].copy_from_slice(&entry.time.to_le_bytes());
    slot[56..60].copy_from_slice(&ext_hash(&shown).to_le_bytes());
    slot
}

/// How many of a unit's slots do not say what their entries are.
pub fn stale(slots: &[u8], unit: u32, list: &[u8], base: BaseView<'_>) -> usize {
    slots
        .chunks_exact(SLOT)
        .filter(|slot| {
            let Some(id) = Id::read(slot).filter(|id| id.unit == unit) else {
                return false;
            };
            match entry_at(list, &base, id.record, id.item) {
                Some(entry) => slot[..60] != columns(&id, &entry)[..60],
                None => true,
            }
        })
        .count()
}

/// What a publish changes of the scan array, worked out with nothing written.
#[derive(Debug, Default)]
pub struct Next {
    /// The slots whose entries answer still.
    kept: Vec<u64>,
    came: Vec<[u8; SLOT]>,
    pairs: BTreeMap<u32, (u64, u64)>,
    pub work: Anchoring,
}

impl Next {
    fn keeps(&self, at: u32) -> bool {
        self.kept
            .get(at as usize / 64)
            .is_some_and(|word| word & (1 << (at % 64)) != 0)
    }
}

/// The scan array.
#[derive(Debug)]
pub struct Scan {
    slots: Table,
    index: Table,
    /// The entries it holds.
    live: usize,
    /// The first free slot's index and one, 0 for none.
    free: u32,
    /// The places of the index whose entries left.
    left: usize,
    /// The pair each unit's entries are of.
    pairs: BTreeMap<u32, (u64, u64)>,
}

impl Default for Scan {
    fn default() -> Self {
        Scan {
            slots: Table::new("scan-slots".into(), SLOT, false),
            index: Table::new("scan-index".into(), 4, false),
            live: 0,
            free: 0,
            left: 0,
            pairs: BTreeMap::new(),
        }
    }
}

impl Scan {
    pub fn view<'a>(&'a self, io: &'a dyn Storage) -> Result<&'a [u8], StoreError> {
        self.slots.view(io)
    }

    /// The bytes its files take.
    pub fn bytes(&self, io: &dyn Storage) -> u64 {
        self.slots.allocated(io) + self.index.allocated(io)
    }

    /// How many of its files are mapped.
    pub fn maps_held(&self) -> usize {
        usize::from(self.slots.mapped()) + usize::from(self.index.mapped())
    }

    /// The bytes ever written to its files.
    pub fn written(&self) -> u64 {
        self.slots.written() + self.index.written()
    }

    pub fn begin(&self) -> Next {
        Next {
            kept: vec![0; self.slots.used.div_ceil(64)],
            ..Next::default()
        }
    }

    /// Adds a unit's change entries to a publish: each one it holds is kept, each other anchored.
    #[allow(clippy::too_many_arguments)]
    pub fn unit(
        &self,
        io: &dyn Storage,
        next: &mut Next,
        unit: u32,
        pair: (u64, u64),
        read: &Read<'_>,
        tree: &Tree,
        changes: &[Changed],
    ) -> Result<(), StoreError> {
        let slots = self.slots.view(io)?;
        let index = self.index.view(io)?;
        let known = self.pairs.get(&unit) == Some(&pair);
        let mut descended: HashMap<u64, Option<(u32, usize)>> = HashMap::new();
        for change in changes {
            let id = Id::of(unit, change);
            if let Some(at) = find(index, slots, &id).filter(|_| known) {
                next.kept[at as usize / 64] |= 1 << (at % 64);
                continue;
            }
            let entry = entry_at(read.list, &read.base, id.record, id.item);
            let entry = sound(entry, "a change entry");
            let (rank, time) = anchor(
                &read.base,
                tree,
                change.folder,
                &entry,
                &mut descended,
                &mut next.work,
            );
            next.work.anchored += 1;
            let mut slot = columns(&id, &entry);
            slot[60..64].copy_from_slice(&rank.to_le_bytes());
            slot[64..].copy_from_slice(&time.to_le_bytes());
            next.came.push(slot);
        }
        next.pairs.insert(unit, pair);
        Ok(())
    }

    /// Takes a publish: what left goes and what came is put. Fails only by a stop. Answers how
    /// many left.
    pub fn take(&mut self, io: &mut dyn Storage, next: Next) -> Result<usize, StoreError> {
        let gone: Vec<u32> = {
            let slots = self.slots.view(&*io)?;
            (0..self.slots.used as u32)
                .filter(|at| Id::read(slot(slots, *at)).is_some() && !next.keeps(*at))
                .collect()
        };
        if gone.is_empty() && next.came.is_empty() {
            self.pairs = next.pairs;
            return Ok(0);
        }
        let spare = self.slots.used - self.live + gone.len();
        let more = next.came.len().saturating_sub(spare);
        self.slots.reserve_or_hold(io, more)?;
        // Its file, when it had to do without.
        self.index.reserve_or_hold(io, 0)?;
        let live = self.live + next.came.len() - gone.len();
        // The index is built again when it would be too full, else its places are put.
        let full = (self.live + self.left + next.came.len()) * 4 > self.index.cap * 3;
        let mut free = self.free;
        let mut used = self.slots.used;
        let mut left = self.left;
        let mut into_slots: BTreeMap<usize, [u8; SLOT]> = BTreeMap::new();
        let mut into_index: BTreeMap<usize, [u8; 4]> = BTreeMap::new();
        {
            let slots = self.slots.view(&*io)?;
            let index = self.index.view(&*io)?;
            let count = index.len() / 4;
            let word = |draft: &BTreeMap<usize, [u8; 4]>, at: usize| match draft.get(&at) {
                Some(bytes) => u32::from_le_bytes(*bytes),
                None => u32_at(index, at * 4).unwrap_or(0),
            };
            if !full {
                for at in &gone {
                    let Some(id) = Id::read(slot(slots, *at)) else {
                        continue;
                    };
                    let (found, _) =
                        probe(count, id.hash(), |p| word(&into_index, p), |held| held == *at);
                    if let Some(found) = found {
                        into_index.insert(found, LEFT.to_le_bytes());
                        left += 1;
                    }
                }
            }
            let mut spots = gone.iter().copied();
            for came in &next.came {
                let at = match spots.next() {
                    Some(at) => at,
                    None if free != 0 => {
                        let at = free - 1;
                        free = u32_at(slot(slots, at), ITEM).unwrap_or(0);
                        at
                    }
                    None => {
                        used += 1;
                        used as u32 - 1
                    }
                };
                into_slots.insert(at as usize, *came);
                let Some(id) = Id::read(came).filter(|_| !full) else {
                    continue;
                };
                let (_, place) = probe(count, id.hash(), |p| word(&into_index, p), |_| false);
                if let Some(place) = place {
                    left -= usize::from(word(&into_index, place) == LEFT);
                    into_index.insert(place, (at + 1).to_le_bytes());
                }
            }
            for at in spots {
                let mut empty = [0u8; SLOT];
                empty[ITEM..48].copy_from_slice(&free.to_le_bytes());
                free = at + 1;
                into_slots.insert(at as usize, empty);
            }
        }
        self.slots.put_or_hold(io, &puts(&into_slots))?;
        self.slots.used = used;
        self.live = live;
        self.free = free;
        self.pairs = next.pairs;
        if full {
            let again = indexed(self.slots.view(&*io)?, live);
            self.index.reset(io, again)?;
            self.left = 0;
        } else {
            self.index.put_or_hold(io, &puts(&into_index))?;
            self.left = left;
        }
        Ok(gone.len())
    }

    /// Its files made again at the size of what it holds (design 6.3).
    pub fn shrink(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        let held: Vec<u8> = {
            let slots = self.slots.view(&*io)?;
            slots
                .chunks_exact(SLOT)
                .filter(|slot| Id::read(slot).is_some())
                .flatten()
                .copied()
                .collect()
        };
        let again = indexed(&held, self.live);
        self.slots.used = held.len() / SLOT;
        self.free = 0;
        self.left = 0;
        self.slots.reset(io, held)?;
        self.index.reset(io, again)
    }
}
