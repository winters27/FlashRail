//! Bounded multi-unit result heap for F1.3b search (SECTION-F13B 1, 6.2, 6.6).
//!
//! Keeps at most `limit` best rows across strict, loose and walked units without building path
//! strings for non-tied strict rows (respecting S19's 256 KB query memory ceiling at limit 200).

use std::cell::Cell;
use std::cmp::Ordering;

use flashrail_match::matcher::MatchClass;

use super::super::base::BaseView;
use super::super::publish::{Published, Row};
use super::super::records::{text, Kind};
use super::super::scan::{self, UNANCHORED};
use crate::platform::Storage;

/// Primary ranking key (SECTION-F13B 1):
/// - named query: `(Some(class), demoted, ext_miss, name_char_len)`
/// - operator-only length order: `(None, demoted, false, name_char_len)`
/// - operator-only newest-first (`content:`, `ext:`, `kind:`): `(None, demoted, false, u32::MAX - utc_time)`
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RankKey {
    pub class: Option<MatchClass>,
    pub demoted: bool,
    pub ext_miss: bool,
    pub metric: u32,
}

/// Identifies a row inside [`Top`] without allocating its path string.
#[derive(Clone, Debug)]
pub enum TopItem {
    Base { unit: u32, rank: u32 },
    Change { unit: u32, slot: u32 },
    Loose { id: u64, root: u16, row: Row },
}

impl TopItem {
    fn same_id(&self, other: &Self) -> bool {
        match (self, other) {
            (TopItem::Base { unit: u1, rank: r1 }, TopItem::Base { unit: u2, rank: r2 }) => {
                u1 == u2 && r1 == r2
            }
            (TopItem::Change { unit: u1, slot: s1 }, TopItem::Change { unit: u2, slot: s2 }) => {
                u1 == u2 && s1 == s2
            }
            (
                TopItem::Loose {
                    id: id1,
                    root: rt1,
                    row: r1,
                },
                TopItem::Loose {
                    id: id2,
                    root: rt2,
                    row: r2,
                },
            ) => r1.unit == r2.unit && id1 == id2 && rt1 == rt2,
            _ => false,
        }
    }
}

/// One candidate held in [`Top`].
#[derive(Clone, Debug)]
pub struct TopEntry {
    pub key: RankKey,
    pub unit: u32,
    /// Strict-unit anchor word `(d << 31 | pos)` when anchored in a strict unit; `None` for
    /// unanchored change entries, loose units or walked rows.
    pub strict_word: Option<u32>,
    /// `true` for a strict base entry (disambiguates equal `strict_word` against a change entry:
    /// change entry `x` is strictly before base entry `b` iff `word(x) <= word(b)`, SECTION-F13B 6.2).
    pub is_base: bool,
    pub item: TopItem,
    /// Displayed path, populated lazily only when a tie requires path comparison (or for `Walked`).
    pub path: Option<String>,
}

/// Resolves a displayed path for a `TopItem` on demand (used on ties and final materialization).
pub trait PathSource {
    fn display_path(&self, item: &TopItem) -> String;
    fn materialize(&self, item: &TopItem, demoted: bool) -> Row;
}

/// Concrete [`PathSource`] backed by a [`Published`] value, scan slots, and storage.
pub struct PublishedPaths<'a> {
    pub value: &'a Published,
    pub store: &'a dyn Storage,
    pub slots: &'a [u8],
    pub under: Option<&'a Cell<Option<(u32, u64, u64)>>>,
}

impl<'a> PublishedPaths<'a> {
    pub fn new(
        value: &'a Published,
        store: &'a dyn Storage,
        slots: &'a [u8],
        under: Option<&'a Cell<Option<(u32, u64, u64)>>>,
    ) -> Self {
        PublishedPaths {
            value,
            store,
            slots,
            under,
        }
    }

    #[inline]
    fn mount_of(&self, unit: u32) -> &str {
        self.value
            .units
            .iter()
            .find(|u| u.unit == unit)
            .map_or("", |u| u.mount.as_str())
    }

    fn set_under_unit(&self, unit: u32) -> Option<(u32, u64, u64)> {
        let cell = self.under?;
        let was = cell.get();
        if let Some(u) = self.value.units.iter().find(|u| u.unit == unit) {
            cell.set(Some((u.unit, u.n, u.k)));
        }
        was
    }

    fn restore_under(&self, was: Option<(u32, u64, u64)>) {
        if let Some(cell) = self.under {
            cell.set(was);
        }
    }

    pub fn base_path(&self, unit: u32, base: &BaseView<'_>, rank: u32) -> String {
        let e = base.entry(rank);
        let mut comps: Vec<&[u8]> = vec![e.name];
        let mut ord = e.folder;
        while ord != 0 {
            if let Some((par, nm)) = base.folder_parent(ord) {
                comps.push(nm);
                ord = par;
            } else {
                break;
            }
        }
        let mount = self.mount_of(unit);
        let mut out = String::with_capacity(mount.len() + comps.iter().map(|c| c.len() + 1).sum::<usize>());
        out.push_str(mount);
        for c in comps.into_iter().rev() {
            out.push('\\');
            out.push_str(&String::from_utf8_lossy(c));
        }
        out
    }

    pub fn change_path(&self, unit: u32, slot_idx: u32) -> Option<(String, bool, u32, u32)> {
        let u = self.value.units.iter().find(|u| u.unit == unit)?;
        let base = u.base.view(self.store).ok()?;
        let list = match u.list {
            Some(m) => self.store.mapped(m).ok()?,
            None => &[],
        };
        let off = slot_idx as usize * 68;
        let sl = self.slots.get(off..off + 68)?;
        let folder = u64::from_le_bytes(sl[28..36].try_into().ok()?);
        let record = u64::from_le_bytes(sl[36..44].try_into().ok()?);
        let item = u32::from_le_bytes(sl[44..48].try_into().ok()?);
        let entry = scan::entry_at(list, &base, record, item)?;
        let mount = self.mount_of(unit);
        let parts = u.tree.path(&base, folder).unwrap_or_default();
        let mut out = String::with_capacity(
            mount.len() + parts.iter().map(|p| p.len() + 1).sum::<usize>() + entry.name.len() + 1,
        );
        out.push_str(mount);
        for p in &parts {
            out.push('\\');
            out.push_str(&String::from_utf8_lossy(p));
        }
        out.push('\\');
        out.push_str(text(entry.name).unwrap_or(""));
        let is_dir = matches!(entry.kind, Kind::Folder | Kind::Partial);
        let kib = if entry.kind == Kind::File { entry.kib } else { 0 };
        let time = super::sides::to_utc(entry.time, u.time_bias);
        Some((out, is_dir, kib, time))
    }
}

impl PathSource for PublishedPaths<'_> {
    fn display_path(&self, item: &TopItem) -> String {
        match item {
            TopItem::Loose { row, .. } => row.path.clone(),
            TopItem::Base { unit, rank } => {
                let was = self.set_under_unit(*unit);
                let out = if let Some(u) = self.value.units.iter().find(|u| u.unit == *unit) {
                    if let Ok(base) = u.base.view(self.store) {
                        self.base_path(*unit, &base, *rank)
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                self.restore_under(was);
                out
            }
            TopItem::Change { unit, slot } => {
                let was = self.set_under_unit(*unit);
                let out = self
                    .change_path(*unit, *slot)
                    .map(|(p, _, _, _)| p)
                    .unwrap_or_default();
                self.restore_under(was);
                out
            }
        }
    }

    fn materialize(&self, item: &TopItem, demoted: bool) -> Row {
        match item {
            TopItem::Loose { row, .. } => row.clone(),
            TopItem::Base { unit, rank } => {
                let was = self.set_under_unit(*unit);
                let u = self
                    .value
                    .units
                    .iter()
                    .find(|u| u.unit == *unit)
                    .expect("unit present");
                let base = u.base.view(self.store).expect("base mapped");
                let e = base.entry(*rank);
                let path = self.base_path(*unit, &base, *rank);
                let is_dir = matches!(e.kind, Kind::Folder | Kind::Partial);
                let kib = if e.kind == Kind::File { e.kib } else { 0 };
                let time = super::sides::to_utc(e.time, u.time_bias);
                self.restore_under(was);
                Row {
                    unit: *unit,
                    path,
                    is_dir,
                    kib,
                    time,
                    demoted,
                }
            }
            TopItem::Change { unit, slot } => {
                let was = self.set_under_unit(*unit);
                let (path, is_dir, kib, time) =
                    self.change_path(*unit, *slot).expect("change slot valid");
                self.restore_under(was);
                Row {
                    unit: *unit,
                    path,
                    is_dir,
                    kib,
                    time,
                    demoted,
                }
            }
        }
    }
}

/// Compares two entries `a` and `b` according to SECTION-F13B 6.2 & 6.6.
/// Returns `Less` when `a` ranks better (comes earlier) than `b`.
pub fn cmp_entries(a: &mut TopEntry, b: &mut TopEntry, paths: &dyn PathSource) -> Ordering {
    match a.key.cmp(&b.key) {
        Ordering::Equal => {}
        ord => return ord,
    }
    if a.unit == b.unit {
        if let (Some(wa), Some(wb)) = (a.strict_word, b.strict_word) {
            match wa.cmp(&wb) {
                Ordering::Equal => {
                    // Base vs change at equal word: change entry `x` is strictly before base `b`
                    // because `word(x) = count(base < x)`, so base entry `b` at `word(x)` is >= `x`.
                    if a.is_base != b.is_base {
                        return if a.is_base {
                            Ordering::Greater
                        } else {
                            Ordering::Less
                        };
                    }
                    // Base vs base at equal word: identical entry (handled by dedup);
                    // Change vs change at equal word: fall through to displayed path comparison.
                }
                ord => return ord,
            }
        }
    }
    let pa = a
        .path
        .get_or_insert_with(|| paths.display_path(&a.item))
        .as_str();
    let pb = b
        .path
        .get_or_insert_with(|| paths.display_path(&b.item))
        .as_str();
    pa.cmp(pb)
}

/// Bounded best-`limit` collection backed by a small vector + worst index (`limit <= 200`).
/// Keeping a max-heap over `entries` makes worst lookup O(1) and insert O(log limit).
pub struct Top {
    limit: usize,
    /// Binary max-heap: `heap[0]` is always the WORST (largest) entry currently kept.
    heap: Vec<TopEntry>,
}

impl Top {
    pub fn new(limit: usize) -> Self {
        Top {
            limit,
            heap: Vec::with_capacity(limit.min(256)),
        }
    }

    #[inline]
    pub fn limit(&self) -> usize {
        self.limit
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    #[inline]
    pub fn is_full(&self) -> bool {
        self.limit == 0 || self.heap.len() >= self.limit
    }

    /// Returns the worst entry's primary key when the heap is full.
    #[inline]
    pub fn worst_key(&self) -> Option<RankKey> {
        self.is_full()
            .then(|| self.heap.first().map(|e| e.key))
            .flatten()
    }

    /// Whether a candidate with primary key `key` is strictly beaten by the current worst entry
    /// (independent of unit or anchor word).
    #[inline]
    pub fn beaten_by_key(&self, key: RankKey) -> bool {
        if self.limit == 0 {
            return true;
        }
        let Some(worst) = self.heap.first() else {
            return false;
        };
        self.heap.len() >= self.limit && key > worst.key
    }

    /// Whether a candidate in strict unit `unit` with key `key` and anchor word `word`
    /// (`is_base = true` for a base entry, `false` for a change entry) is beaten by the current
    /// worst entry (SECTION-F13B 6.2):
    /// - `key > worst.key`: beaten regardless of unit;
    /// - `key < worst.key`: not beaten;
    /// - `key == worst.key`: beaten ONLY when `worst` is an anchored entry of the SAME strict
    ///   unit and strictly precedes this candidate (`w_worst <= word` for base vs change,
    ///   `w_worst < word` for base vs base or change vs anything).
    #[inline]
    pub fn beaten_in_strict_unit(
        &self,
        unit: u32,
        key: RankKey,
        is_base: bool,
        word: u32,
    ) -> bool {
        if self.limit == 0 {
            return true;
        }
        if self.heap.len() < self.limit {
            return false;
        }
        let worst = &self.heap[0];
        match key.cmp(&worst.key) {
            Ordering::Less => false,
            Ordering::Greater => true,
            Ordering::Equal => {
                if word == UNANCHORED || worst.unit != unit {
                    return false;
                }
                let Some(w_worst) = worst.strict_word else {
                    return false;
                };
                if is_base && !worst.is_base {
                    w_worst <= word
                } else {
                    w_worst < word
                }
            }
        }
    }

    /// Offers a candidate entry into the bounded heap, deduplicating by `(unit, item)`.
    pub fn offer(&mut self, mut cand: TopEntry, paths: &dyn PathSource) {
        if self.limit == 0 {
            return;
        }
        // Quick reject before dedup or path work when full and strictly worse.
        if self.heap.len() >= self.limit && cand.key > self.heap[0].key {
            return;
        }
        if self.heap.iter().any(|e| e.item.same_id(&cand.item)) {
            return;
        }
        if self.heap.len() < self.limit {
            self.heap.push(cand);
            let idx = self.heap.len() - 1;
            self.sift_up(idx, paths);
            return;
        }
        if cmp_entries(&mut cand, &mut self.heap[0], paths) == Ordering::Less {
            self.heap[0] = cand;
            self.sift_down(0, paths);
        }
    }

    fn sift_up(&mut self, mut idx: usize, paths: &dyn PathSource) {
        while idx > 0 {
            let par = (idx - 1) / 2;
            let swap = {
                let (left, right) = self.heap.split_at_mut(idx);
                cmp_entries(&mut right[0], &mut left[par], paths) == Ordering::Greater
            };
            if swap {
                self.heap.swap(idx, par);
                idx = par;
            } else {
                break;
            }
        }
    }

    fn sift_down(&mut self, mut idx: usize, paths: &dyn PathSource) {
        let n = self.heap.len();
        loop {
            let l = idx * 2 + 1;
            if l >= n {
                break;
            }
            let r = l + 1;
            let best = if r < n {
                let (a, b) = self.heap.split_at_mut(r);
                if cmp_entries(&mut b[0], &mut a[l], paths) == Ordering::Greater {
                    r
                } else {
                    l
                }
            } else {
                l
            };
            let swap = {
                let (a, b) = self.heap.split_at_mut(best);
                cmp_entries(&mut b[0], &mut a[idx], paths) == Ordering::Greater
            };
            if swap {
                self.heap.swap(idx, best);
                idx = best;
            } else {
                break;
            }
        }
    }

    /// Consumes the heap and returns materialized rows in exact best-first order.
    pub fn finish(mut self, paths: &dyn PathSource) -> Vec<Row> {
        // Pre-populate paths for any entries that might tie or need materialization, then sort.
        // Popping from max-heap in reverse order already yields exact sorted order in O(k log k)!
        let mut out = Vec::with_capacity(self.heap.len());
        while !self.heap.is_empty() {
            let last = self.heap.len() - 1;
            self.heap.swap(0, last);
            let entry = self.heap.pop().expect("non-empty");
            if !self.heap.is_empty() {
                self.sift_down(0, paths);
            }
            out.push(paths.materialize(&entry.item, entry.key.demoted));
        }
        out.reverse();
        out
    }
}
