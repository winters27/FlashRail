//! The scan array (design 4.2): where each entry that answers from the list is, what the search
//! side judges it by, and its two anchors, in mapped temporary files of its own.
//!
//! | File | Holds |
//! | --- | --- |
//! | `scan-slots-<n>.tmp` | 68 bytes an entry, in no order; a slot never moves |
//! | `scan-index-<n>.tmp` | 4 bytes a place of a hash table of the slots, at most three quarters full |
//! | `scan-rank-<n>.tmp` | 4 bytes a live slot, sorted by `(unit, sort_word(rank_anchor), slot)` |
//! | `scan-time-<n>.tmp` | 4 bytes a live slot, sorted by `(unit, sort_word(time_anchor), slot)` |
//!
//! A publish reads every change entry of the trees and writes those that came, those that left
//! and those whose anchor moved (SECTION-F13B 6.3, 6.5).

use std::collections::{BTreeMap, HashMap};

use super::base::{ext_hash, signature, BaseView};
use super::publish::{anchor, root_entered, Anchoring, FolderAnchor};
use super::records::{repl_entry_in, EntryIn};
use super::scope::{Dates, UnitScope};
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
const RANK_WORD: usize = 60;
const TIME_WORD: usize = 64;
/// Unanchored marker word: sorts as 0 in both orders (SECTION-F13B 6.4).
pub const UNANCHORED: u32 = u32::MAX;
/// An entry of the base: its item is its rank.
const IN_BASE: u64 = u64::MAX;
/// A place of the index whose entry left.
const LEFT: u32 = u32::MAX;

/// Sort value of an anchor word in the order tables: `UNANCHORED` sorts as 0 (SECTION-F13B 6.4).
#[inline]
pub fn sort_word(word: u32) -> u32 {
    if word == UNANCHORED {
        0
    } else {
        word
    }
}

/// Reads `(rank_anchor, time_anchor)` from a 68-byte scan slot.
#[inline]
pub fn slot_words(slot: &[u8]) -> (u32, u32) {
    (
        u32_at(slot, RANK_WORD).unwrap_or(0),
        u32_at(slot, TIME_WORD).unwrap_or(0),
    )
}

/// Reads the unit id from a 68-byte scan slot, or `None` if free.
#[inline]
pub fn slot_unit(slot: &[u8]) -> Option<u32> {
    Id::read(slot).map(|id| id.unit)
}

/// Coalesces sorted `(byte_offset, bytes)` puts whose ranges abut.
fn coalesce_puts(mut items: Vec<(usize, Vec<u8>)>) -> Vec<(usize, Vec<u8>)> {
    items.sort_by_key(|(at, _)| *at);
    let mut out: Vec<(usize, Vec<u8>)> = Vec::with_capacity(items.len());
    for (at, bytes) in items {
        match out.last_mut() {
            Some((from, held)) if *from + held.len() == at => held.extend_from_slice(&bytes),
            _ => out.push((at, bytes)),
        }
    }
    out
}

fn merge_order(
    old_order: &[u8],
    old_live: usize,
    old_slots: &[u8],
    dropped: &[u64],
    added: &[(u32, u32, u32)],
    word_off: usize,
) -> Vec<u32> {
    let mut out = Vec::with_capacity(old_live + added.len());
    let mut ai = 0usize;
    for i in 0..old_live {
        let s = u32_at(old_order, i * 4).unwrap_or(0);
        if dropped
            .get(s as usize / 64)
            .is_some_and(|w| w & (1 << (s % 64)) != 0)
        {
            continue;
        }
        let sl = slot(old_slots, s);
        let u = u32_at(sl, UNIT).unwrap_or(0);
        let w = sort_word(u32_at(sl, word_off).unwrap_or(0));
        let cur = (u, w, s);
        while ai < added.len() && added[ai] < cur {
            out.push(added[ai].2);
            ai += 1;
        }
        out.push(s);
    }
    while ai < added.len() {
        out.push(added[ai].2);
        ai += 1;
    }
    out
}

fn first_diff(old_order: &[u8], old_live: usize, new_order: &[u32]) -> usize {
    let common = old_live.min(new_order.len());
    for i in 0..common {
        if u32_at(old_order, i * 4).unwrap_or(u32::MAX) != new_order[i] {
            return i;
        }
    }
    common
}

fn build_order(slots: &[u8], word_off: usize) -> Vec<u8> {
    let mut keys: Vec<(u32, u32, u32)> = slots
        .chunks_exact(SLOT)
        .enumerate()
        .filter_map(|(at, sl)| {
            Id::read(sl)?;
            let u = u32_at(sl, UNIT).unwrap_or(0);
            let w = sort_word(u32_at(sl, word_off).unwrap_or(0));
            Some((u, w, at as u32))
        })
        .collect();
    keys.sort_unstable();
    let mut out = Vec::with_capacity(keys.len() * 4);
    for (_, _, s) in keys {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Previous publish's state of a unit, used by 6.3 to decide whether kept slots keep their words.
#[derive(Clone, Copy)]
pub struct OldUnit<'a> {
    pub pair: (u64, u64),
    pub tree: &'a Tree,
    pub scope: &'a UnitScope,
    pub dates: &'a Dates,
    pub drop_system: bool,
}

/// 6.3 part 3: whether every folder from `folder` up to `new_tree.root` has the same key, name
/// and kind in both trees, memoized up the tree.
fn same_chain(
    folder: u64,
    base: &BaseView<'_>,
    old_tree: &Tree,
    new_tree: &Tree,
    memo: &mut HashMap<u64, bool>,
) -> bool {
    if folder == new_tree.root {
        return true;
    }
    if let Some(&ok) = memo.get(&folder) {
        return ok;
    }
    let ok = match (
        old_tree.place_and_kind(base, folder),
        new_tree.place_and_kind(base, folder),
    ) {
        (Some((op, on, ok)), Some((np, nn, nk))) if op == np && on == nn && ok == nk => {
            same_chain(np, base, old_tree, new_tree, memo)
        }
        _ => false,
    };
    memo.insert(folder, ok);
    ok
}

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
    /// Kept slots whose 6.3 anchor key changed: `(slot, new_rank_word, new_time_word)`.
    reanchored: Vec<(u32, u32, u32)>,
    pairs: BTreeMap<u32, (u64, u64)>,
    pub work: Anchoring,
}

impl Next {
    fn keeps(&self, at: u32) -> bool {
        self.kept
            .get(at as usize / 64)
            .is_some_and(|word| word & (1 << (at % 64)) != 0)
    }

    /// Number of kept slots re-anchored in this publish.
    pub fn reanchored_count(&self) -> usize {
        self.reanchored.len()
    }
}

/// The scan array.
#[derive(Debug)]
pub struct Scan {
    slots: Table,
    index: Table,
    rank_order: Table,
    time_order: Table,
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
            rank_order: Table::new("scan-rank".into(), 4, false),
            time_order: Table::new("scan-time".into(), 4, false),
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

    /// Live slot indices in `(unit, sort_word(rank_anchor), slot)` order.
    pub fn rank_order<'a>(&'a self, io: &'a dyn Storage) -> Result<&'a [u8], StoreError> {
        let bytes = self.rank_order.view(io)?;
        Ok(&bytes[..self.live * 4])
    }

    /// Live slot indices in `(unit, sort_word(time_anchor), slot)` order.
    pub fn time_order<'a>(&'a self, io: &'a dyn Storage) -> Result<&'a [u8], StoreError> {
        let bytes = self.time_order.view(io)?;
        Ok(&bytes[..self.live * 4])
    }

    /// Number of live slots currently held.
    pub fn live(&self) -> usize {
        self.live
    }

    /// The bytes its files take (all four tables).
    pub fn bytes(&self, io: &dyn Storage) -> u64 {
        self.slots.allocated(io)
            + self.index.allocated(io)
            + self.rank_order.allocated(io)
            + self.time_order.allocated(io)
    }

    /// How many of its files are mapped (at most four).
    pub fn maps_held(&self) -> usize {
        usize::from(self.slots.mapped())
            + usize::from(self.index.mapped())
            + usize::from(self.rank_order.mapped())
            + usize::from(self.time_order.mapped())
    }

    /// The bytes ever written to its slots and index files (C4a3b counter).
    pub fn written(&self) -> u64 {
        self.slots.written() + self.index.written()
    }

    /// The bytes ever written to its two order tables (`scan-rank` and `scan-time`, SECTION-F13B 6.5).
    pub fn order_written(&self) -> u64 {
        self.rank_order.written() + self.time_order.written()
    }

    pub fn begin(&self) -> Next {
        Next {
            kept: vec![0; self.slots.used.div_ceil(64)],
            ..Next::default()
        }
    }

    /// Adds a unit's change entries to a publish: each one it holds is kept (re-anchored when its
    /// 6.3 key moved), each other anchored.
    #[allow(clippy::too_many_arguments)]
    pub fn unit(
        &self,
        io: &dyn Storage,
        next: &mut Next,
        unit: u32,
        pair: (u64, u64),
        read: &Read<'_>,
        tree: &Tree,
        scope: &UnitScope,
        dates: &Dates,
        drop_system: bool,
        old: Option<OldUnit<'_>>,
        changes: &[Changed],
    ) -> Result<(), StoreError> {
        let slots = self.slots.view(io)?;
        let index = self.index.view(io)?;
        let known = self.pairs.get(&unit) == Some(&pair)
            && old.map_or(true, |o| o.pair == pair);
        let roots_same = match old {
            Some(o) if known => {
                o.drop_system == drop_system
                    && o.tree.roots.len() == tree.roots.len()
                    && o.tree.roots.iter().zip(&tree.roots).all(|(&(_, ok), &(_, nk))| {
                        ok == nk
                            && root_entered(&read.base, o.tree, o.scope, o.dates, ok)
                                == root_entered(&read.base, tree, scope, dates, nk)
                    })
            }
            Some(_) => false,
            None => true,
        };
        let mut descended: HashMap<u64, FolderAnchor> = HashMap::new();
        let mut chain_memo: HashMap<u64, bool> = HashMap::new();
        for change in changes {
            let id = Id::of(unit, change);
            if let Some(at) = find(index, slots, &id).filter(|_| known) {
                next.kept[at as usize / 64] |= 1 << (at % 64);
                let (old_rank, old_time) = slot_words(slot(slots, at));
                let keep_words = old_rank != UNANCHORED
                    && old_time != UNANCHORED
                    && roots_same
                    && match old {
                        Some(o) => {
                            same_chain(change.folder, &read.base, o.tree, tree, &mut chain_memo)
                        }
                        None => true,
                    };
                if !keep_words {
                    let entry = entry_at(read.list, &read.base, id.record, id.item);
                    let entry = sound(entry, "a change entry");
                    let (new_rank, new_time) = anchor(
                        &read.base,
                        tree,
                        scope,
                        dates,
                        drop_system,
                        change.folder,
                        &entry,
                        &mut descended,
                        &mut next.work,
                    );
                    next.work.anchored += 1;
                    if (new_rank, new_time) != (old_rank, old_time) {
                        next.reanchored.push((at, new_rank, new_time));
                    }
                }
                continue;
            }
            let entry = entry_at(read.list, &read.base, id.record, id.item);
            let entry = sound(entry, "a change entry");
            let (rank, time) = anchor(
                &read.base,
                tree,
                scope,
                dates,
                drop_system,
                change.folder,
                &entry,
                &mut descended,
                &mut next.work,
            );
            next.work.anchored += 1;
            let mut slot = columns(&id, &entry);
            slot[RANK_WORD..TIME_WORD].copy_from_slice(&rank.to_le_bytes());
            slot[TIME_WORD..].copy_from_slice(&time.to_le_bytes());
            next.came.push(slot);
        }
        next.pairs.insert(unit, pair);
        Ok(())
    }

    /// Takes a publish: what left goes, what came is put, what re-anchored updates its 8 anchor
    /// bytes, and both order tables are merged before any slot is written (SECTION-F13B 6.5).
    /// Fails only by a stop. Answers how many left.
    pub fn take(&mut self, io: &mut dyn Storage, next: Next) -> Result<usize, StoreError> {
        let gone: Vec<u32> = {
            let slots = self.slots.view(&*io)?;
            (0..self.slots.used as u32)
                .filter(|at| Id::read(slot(slots, *at)).is_some() && !next.keeps(*at))
                .collect()
        };
        if gone.is_empty() && next.came.is_empty() && next.reanchored.is_empty() {
            self.pairs = next.pairs;
            return Ok(0);
        }
        let live = self.live + next.came.len() - gone.len();
        // Mass-eviction fast path (e.g. rebuild switch clearing hundreds of thousands of scan
        // slots at once): compact the surviving slots + incoming slots directly into one flat
        // buffer and reset instead of populating a huge `BTreeMap<usize, [u8; 56]>` of dead slots
        // and millions of tiny `Vec<u8>` puts (F1.7 S5a).
        if live == 0 || (gone.len() >= 1024 && gone.len() > live.saturating_mul(2)) {
            let mut held = Vec::with_capacity(live * SLOT);
            if live > next.came.len() {
                let slots = self.slots.view(&*io)?;
                let mut reanchor: HashMap<u32, (u32, u32)> =
                    HashMap::with_capacity(next.reanchored.len());
                for &(at, rw, tw) in &next.reanchored {
                    reanchor.insert(at, (rw, tw));
                }
                for at in 0..self.slots.used as u32 {
                    if !next.keeps(at) {
                        continue;
                    }
                    let raw = slot(slots, at);
                    if Id::read(raw).is_none() {
                        continue;
                    }
                    if let Some(&(rw, tw)) = reanchor.get(&at) {
                        let mut copy = [0u8; SLOT];
                        copy.copy_from_slice(raw);
                        copy[RANK_WORD..TIME_WORD].copy_from_slice(&rw.to_le_bytes());
                        copy[TIME_WORD..].copy_from_slice(&tw.to_le_bytes());
                        held.extend_from_slice(&copy);
                    } else {
                        held.extend_from_slice(raw);
                    }
                }
            }
            for came in &next.came {
                held.extend_from_slice(came);
            }
            let actual_live = held.len() / SLOT;
            let again = indexed(&held, actual_live);
            let rank_bytes = build_order(&held, RANK_WORD);
            let time_bytes = build_order(&held, TIME_WORD);
            self.slots.used = actual_live;
            self.live = actual_live;
            self.free = 0;
            self.left = 0;
            self.pairs = next.pairs;
            self.slots.reset(io, held)?;
            self.index.reset(io, again)?;
            self.rank_order.used = actual_live;
            self.time_order.used = actual_live;
            self.rank_order.reset(io, rank_bytes)?;
            self.time_order.reset(io, time_bytes)?;
            return Ok(gone.len());
        }
        let spare = self.slots.used - self.live + gone.len();
        let more = next.came.len().saturating_sub(spare);
        self.slots.reserve_or_hold(io, more)?;
        // Its file, when it had to do without.
        self.index.reserve_or_hold(io, 0)?;
        let touched_index = !gone.is_empty() || !next.came.is_empty();
        // The index is built again when it would be too full, else its places are put.
        let full = touched_index
            && (self.live + self.left + next.came.len()) * 4 > self.index.cap * 3;
        let mut free = self.free;
        let mut used = self.slots.used;
        let mut left = self.left;
        let mut into_slots: BTreeMap<usize, [u8; SLOT]> = BTreeMap::new();
        let mut into_index: BTreeMap<usize, [u8; 4]> = BTreeMap::new();
        let (new_rank, rank_diff, new_time, time_diff) = {
            let slots = self.slots.view(&*io)?;
            let index = self.index.view(&*io)?;
            let old_rank_bytes = self.rank_order.view(&*io)?;
            let old_time_bytes = self.time_order.view(&*io)?;
            let count = index.len() / 4;
            let word = |draft: &BTreeMap<usize, [u8; 4]>, at: usize| match draft.get(&at) {
                Some(bytes) => u32::from_le_bytes(*bytes),
                None => u32_at(index, at * 4).unwrap_or(0),
            };
            if touched_index && !full {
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
            let mut rank_add: Vec<(u32, u32, u32)> =
                Vec::with_capacity(next.came.len() + next.reanchored.len());
            let mut time_add: Vec<(u32, u32, u32)> =
                Vec::with_capacity(next.came.len() + next.reanchored.len());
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
                let u = u32_at(came, UNIT).unwrap_or(0);
                let (rw, tw) = slot_words(came);
                rank_add.push((u, sort_word(rw), at));
                time_add.push((u, sort_word(tw), at));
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
            // Drop what left or was anchored again by slot number, reading old words from old
            // slots BEFORE any slot is written (SECTION-F13B 6.5).
            let mut dropped = vec![0u64; self.slots.used.div_ceil(64)];
            for &at in &gone {
                dropped[at as usize / 64] |= 1 << (at % 64);
            }
            for &(at, new_rw, new_tw) in &next.reanchored {
                dropped[at as usize / 64] |= 1 << (at % 64);
                let u = u32_at(slot(slots, at), UNIT).unwrap_or(0);
                rank_add.push((u, sort_word(new_rw), at));
                time_add.push((u, sort_word(new_tw), at));
            }
            rank_add.sort_unstable();
            time_add.sort_unstable();
            let new_rank =
                merge_order(old_rank_bytes, self.live, slots, &dropped, &rank_add, RANK_WORD);
            let new_time =
                merge_order(old_time_bytes, self.live, slots, &dropped, &time_add, TIME_WORD);
            let rank_diff = first_diff(old_rank_bytes, self.live, &new_rank);
            let time_diff = first_diff(old_time_bytes, self.live, &new_time);
            (new_rank, rank_diff, new_time, time_diff)
        };
        let mut slot_puts: Vec<(usize, Vec<u8>)> = into_slots
            .into_iter()
            .map(|(at, bytes)| (at * SLOT, bytes.to_vec()))
            .collect();
        for &(at, new_rw, new_tw) in &next.reanchored {
            let mut words = [0u8; 8];
            words[..4].copy_from_slice(&new_rw.to_le_bytes());
            words[4..].copy_from_slice(&new_tw.to_le_bytes());
            slot_puts.push((at as usize * SLOT + RANK_WORD, words.to_vec()));
        }
        let slot_puts = coalesce_puts(slot_puts);
        self.slots.put_or_hold(io, &slot_puts)?;
        self.slots.used = used;
        self.live = live;
        self.free = free;
        self.pairs = next.pairs;
        if touched_index {
            if full {
                let again = indexed(self.slots.view(&*io)?, live);
                self.index.reset(io, again)?;
                self.left = 0;
            } else {
                self.index.put_or_hold(io, &puts(&into_index))?;
                self.left = left;
            }
        }
        // Update both order tables from the first changed position to the end.
        let more_rank = live.saturating_sub(self.rank_order.used);
        let more_time = live.saturating_sub(self.time_order.used);
        self.rank_order.reserve_or_hold(io, more_rank)?;
        self.time_order.reserve_or_hold(io, more_time)?;
        if rank_diff < live {
            let mut bytes = Vec::with_capacity((live - rank_diff) * 4);
            for &s in &new_rank[rank_diff..] {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            self.rank_order.put_or_hold(io, &[(rank_diff * 4, bytes)])?;
        }
        self.rank_order.used = live;
        if time_diff < live {
            let mut bytes = Vec::with_capacity((live - time_diff) * 4);
            for &s in &new_time[time_diff..] {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            self.time_order.put_or_hold(io, &[(time_diff * 4, bytes)])?;
        }
        self.time_order.used = live;
        Ok(gone.len())
    }

    /// Its files made again at the size of what it holds (design 6.3, SECTION-F13B 6.5).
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
        let rank_bytes = build_order(&held, RANK_WORD);
        let time_bytes = build_order(&held, TIME_WORD);
        self.slots.used = held.len() / SLOT;
        self.free = 0;
        self.left = 0;
        self.slots.reset(io, held)?;
        self.index.reset(io, again)?;
        self.rank_order.used = self.live;
        self.time_order.used = self.live;
        self.rank_order.reset(io, rank_bytes)?;
        self.time_order.reset(io, time_bytes)
    }
}
