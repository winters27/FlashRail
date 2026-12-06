//! One-word, operator-only and `files.onlyIn` strict-unit search routes (SECTION-F13B 1, 2.3,
//! 3.4, 6.1, 6.2, 6.7, 6.8, 6.9, 7).

use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use flashrail_match::derive::MARKER;
use flashrail_match::filters::{has_extension, Between, Filters};
use flashrail_match::matcher::{key as bucket_key, word_starts, MatchClass};
use flashrail_match::prepared::{FileQuery, Word};

use super::super::base::BaseView;
use super::super::index::{ForceRoute, SearchBounds};
use super::super::order;
use super::super::publish::{demoted_of, first_root, settled, Published, UnitView};
use super::super::records::{text, Kind};
use super::super::scan::{self, sort_word, UNANCHORED};
use super::super::terms::{Cursor, Dict};
use super::path::LazyPathPred;
use super::sides::{count_sides, stream_side, to_utc, utc_window_to_raw, FastFacts, OnlyIn, SideKind};
use super::top::{PublishedPaths, RankKey, Top, TopEntry, TopItem};
use super::{QueryErr, SearchWork, UnitWork};
use crate::platform::Storage;

/// Zero-allocation ASCII fast path for `word_starts(name).contains(&letter)` (SECTION-F13B 1).
#[inline]
pub fn has_word_start(name: &str, letter: char) -> bool {
    if name.is_ascii() && letter.is_ascii() {
        let want = letter as u8;
        let bytes = name.as_bytes();
        let mut prev_alnum = false;
        let mut prev_lower = false;
        for &b in bytes {
            let alnum = b.is_ascii_alphanumeric();
            if alnum {
                let starts = !prev_alnum || (b.is_ascii_uppercase() && prev_lower);
                if starts && b.to_ascii_lowercase() == want {
                    return true;
                }
            }
            prev_alnum = alnum;
            prev_lower = b.is_ascii_lowercase();
        }
        return false;
    }
    word_starts(name).contains(&letter)
}

/// Clears `under` around any `flashrail-match` call so a panic in the judge never blames a unit
/// (SECTION-F13B 6.9).
#[inline]
pub(super) fn judging<T>(under: &Cell<Option<(u32, u64, u64)>>, f: impl FnOnce() -> T) -> T {
    let was = under.get();
    under.set(None);
    let out = f();
    under.set(was);
    out
}

/// 64-entry, 16-byte-per-slot change-entry folder cache (1 KB total, no path strings;
/// SECTION-F13B 6.1).
#[derive(Clone, Copy)]
#[repr(C)]
struct FolderCacheSlot {
    key: u64,
    /// 0 = empty, 1 = outside `only_in`, 2 = inside `only_in`.
    state: u8,
    _pad: [u8; 7],
}

const _: () = assert!(std::mem::size_of::<FolderCacheSlot>() == 16);

struct FolderCache {
    slots: [FolderCacheSlot; 64],
    buf: String,
}

impl FolderCache {
    fn new() -> Self {
        FolderCache {
            slots: [FolderCacheSlot {
                key: 0,
                state: 0,
                _pad: [0; 7],
            }; 64],
            buf: String::new(),
        }
    }

    #[inline]
    fn inside(
        &mut self,
        folder: u64,
        only_in: &OnlyIn,
        unit: &UnitView,
        base: &BaseView<'_>,
    ) -> bool {
        if !only_in.active {
            return true;
        }
        let idx = (folder.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize;
        let slot = &self.slots[idx];
        if slot.state != 0 && slot.key == folder {
            return slot.state == 2;
        }
        self.buf.clear();
        self.buf.push_str(&unit.mount);
        if let Some(parts) = unit.tree.path(base, folder) {
            for p in parts {
                self.buf.push('\\');
                self.buf.push_str(&String::from_utf8_lossy(&p));
            }
        }
        let s = settled(&self.buf);
        let ok = only_in.contains_folder_path(&s);
        self.slots[idx] = FolderCacheSlot {
            key: folder,
            state: if ok { 2 } else { 1 },
            _pad: [0; 7],
        };
        ok
    }
}

/// Binary searches a sorted order table (`(unit, sort_word, slot)`) for unit `unit`'s contiguous
/// index range `[start..end)`.
pub(super) fn unit_order_range(order_bytes: &[u8], slots: &[u8], unit: u32) -> (usize, usize) {
    let n = order_bytes.len() / 4;
    let unit_at = |i: usize| -> u32 {
        let s = u32::from_le_bytes(order_bytes[i * 4..i * 4 + 4].try_into().expect("four"));
        let off = s as usize * 68;
        u32::from_le_bytes(slots[off + 24..off + 28].try_into().expect("four"))
    };
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if unit_at(mid) < unit {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let start = lo;
    let (mut lo, mut hi) = (start, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if unit_at(mid) <= unit {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (start, lo)
}

/// Shared context for searching one strict unit.
pub(super) struct StrictCtx<'a, F> {
    pub value: &'a Published,
    pub unit: &'a UnitView,
    pub base: BaseView<'a>,
    pub list: &'a [u8],
    pub slots: &'a [u8],
    pub order_bytes: &'a [u8],
    pub paths: &'a PublishedPaths<'a>,
    pub fq: &'a FileQuery,
    pub filters: &'a Filters,
    pub fast_facts: FastFacts,
    pub path_pred: LazyPathPred,
    pub only_in: &'a OnlyIn,
    pub raw_time_win: Option<Between>,
    pub has_time_filter: bool,
    pub bucket_letter: Option<char>,
    pub bounds: SearchBounds,
    pub under: &'a Cell<Option<(u32, u64, u64)>>,
    pub stop: &'a mut dyn FnMut() -> bool,
    pub judge_word: &'a mut F,
    pub work: &'a mut SearchWork,
    pub unit_work: &'a mut UnitWork,
    pub stop_tick: u32,
}

impl<F> StrictCtx<'_, F>
where
    F: FnMut(&Word, &str) -> Option<MatchClass>,
{
    #[inline]
    fn check_stop(&mut self) -> Result<(), QueryErr> {
        self.stop_tick = self.stop_tick.wrapping_add(1);
        let every = self.bounds.every.max(1);
        if self.stop_tick >= every {
            self.stop_tick = 0;
            if judging(self.under, || (self.stop)()) {
                return Err(QueryErr::Stopped);
            }
        }
        Ok(())
    }

    /// Evaluates one live base entry for a one-word query and offers it to `top`.
    #[inline]
    fn eval_base_word(
        &mut self,
        rank: u32,
        w: &Word,
        word_str: &str,
        check_sig: bool,
        top: &mut Top,
    ) {
        let sig = if check_sig {
            self.work.sig_tests += 1;
            let s = self.base.sig(rank);
            if !w.sig.passes(s) {
                return;
            }
            Some(s)
        } else {
            None
        };
        if !self.unit.tree.answers(&self.base, rank) {
            return;
        }
        if self.only_in.active && !self.only_in.contains_prank(self.base.prank(rank)) {
            return;
        }
        let e = self.base.entry(rank);
        let Some(name) = text(e.name) else {
            return;
        };
        let is_dir = matches!(e.kind, Kind::Folder | Kind::Partial);
        let kib = if e.kind == Kind::File { e.kib } else { 0 };
        if self.fast_facts.has_any {
            let xh = self.base.xh(rank);
            let ok = judging(self.under, || {
                self.fast_facts
                    .allows(self.filters, is_dir, kib, e.time, xh, name)
            });
            if !ok {
                return;
            }
        }
        if !self.path_pred.is_empty() {
            let sig = sig.unwrap_or_else(|| self.base.sig(rank));
            let paths = self.paths;
            let unit_id = self.unit.unit;
            let base = self.base;
            if !self
                .path_pred
                .allows_base_marked(&base, e.folder, sig, name, self.work, || {
                    paths.base_path(unit_id, &base, rank)
                })
            {
                return;
            }
        }
        if let Some(letter) = self.bucket_letter {
            let ok = judging(self.under, || has_word_start(name, letter));
            if !ok {
                return;
            }
        }
        self.work.filter_passes += 1;
        self.work.class_tests += 1;
        let class = judging(self.under, || (self.judge_word)(w, name));
        let Some(class) = class else {
            return;
        };
        let ext_miss = !(class == MatchClass::TitleWord
            && !is_dir
            && judging(self.under, || has_extension(name, word_str)));
        let demoted = e.demoted();
        let metric = order::chars(e.name) as u32;
        let word = (u32::from(demoted) << 31) | rank;
        let key = RankKey {
            class: Some(class),
            demoted,
            ext_miss,
            metric,
        };
        if self.path_pred.has_extra() {
            if top.beaten_in_strict_unit(self.unit.unit, key, true, word) {
                return;
            }
            let full = self.paths.base_path(self.unit.unit, &self.base, rank);
            if !self.path_pred.allows_extra_display(&full) {
                return;
            }
        }
        top.offer(
            TopEntry {
                key,
                unit: self.unit.unit,
                strict_word: Some(word),
                is_base: true,
                item: TopItem::Base {
                    unit: self.unit.unit,
                    rank,
                },
                path: None,
            },
            self.paths,
        );
    }

    /// Evaluates one live base entry for an operator-only query and offers it to `top`.
    #[inline]
    fn eval_base_op(
        &mut self,
        rank: u32,
        newest: bool,
        tpos_hint: Option<u32>,
        top: &mut Top,
    ) {
        if !self.unit.tree.answers(&self.base, rank) {
            return;
        }
        if self.only_in.active && !self.only_in.contains_prank(self.base.prank(rank)) {
            return;
        }
        let e = self.base.entry(rank);
        let Some(name) = text(e.name) else {
            return;
        };
        let is_dir = matches!(e.kind, Kind::Folder | Kind::Partial);
        let kib = if e.kind == Kind::File { e.kib } else { 0 };
        let utc_time = to_utc(e.time, self.unit.time_bias);
        if !self.filters.asked_for_nothing() {
            let ok = judging(self.under, || {
                self.filters.allows(is_dir, kib, utc_time, name)
            });
            if !ok {
                return;
            }
        }
        let demoted = e.demoted();
        let (metric, word) = if newest {
            let tpos = tpos_hint.unwrap_or_else(|| self.base.tpos(rank));
            (u32::MAX - utc_time, (u32::from(demoted) << 31) | tpos)
        } else {
            (order::chars(e.name) as u32, (u32::from(demoted) << 31) | rank)
        };
        let key = RankKey {
            class: None,
            demoted,
            ext_miss: false,
            metric,
        };
        top.offer(
            TopEntry {
                key,
                unit: self.unit.unit,
                strict_word: Some(word),
                is_base: true,
                item: TopItem::Base {
                    unit: self.unit.unit,
                    rank,
                },
                path: None,
            },
            self.paths,
        );
    }

    /// Scans the unit's change entries: sequential slot order for named one-word queries (zero
    /// random indirection, hardware-prefetched), or `order_bytes` with 6.2 key stop for no-name
    /// operator-only queries.
    fn scan_changes(&mut self, newest: bool, top: &mut Top) -> Result<(), QueryErr> {
        let is_named = !self.fq.words.is_empty();
        if is_named {
            return self.scan_changes_named(top);
        }
        let (start, end) = unit_order_range(self.order_bytes, self.slots, self.unit.unit);
        self.unit_work.unit_changes = (end - start) as u64;
        if start == end {
            return Ok(());
        }
        let mut fcache = FolderCache::new();
        let word_str = self.fq.text.as_str();
        let mut stop_at_word: Option<u32> = None;

        for idx in start..end {
            self.check_stop()?;
            let s = u32::from_le_bytes(
                self.order_bytes[idx * 4..idx * 4 + 4]
                    .try_into()
                    .expect("four"),
            );
            let off = s as usize * 68;
            let sl = self.slots.get(off..off + 68).ok_or(QueryErr::Corrupt)?;
            let (rank_word, time_word) = scan::slot_words(sl);
            let active_word = if newest { time_word } else { rank_word };
            let sw = sort_word(active_word);

            // 6.2 stop: once an anchored entry's key is beaten, read the rest of its equal-word
            // group and stop at the first strictly greater word.
            if !is_named {
                if let Some(stop_w) = stop_at_word {
                    if sw > stop_w {
                        break;
                    }
                }
            }

            self.work.change_read += 1;
            self.unit_work.change_read += 1;

            // Fast slot-level signature precheck for one-word queries.
            if is_named {
                let s0 = u64::from_le_bytes(sl[0..8].try_into().expect("eight"));
                let s1 = u64::from_le_bytes(sl[8..16].try_into().expect("eight"));
                let s2 = u64::from_le_bytes(sl[16..24].try_into().expect("eight"));
                self.work.sig_tests += 1;
                if !self.fq.words[0].sig.passes((s0, s1, s2)) {
                    continue;
                }
            }

            // Fast time-order key check for no-name newest queries BEFORE reading the list.
            if !is_named && newest && active_word != UNANCHORED && stop_at_word.is_none() {
                let raw_t = u32::from_le_bytes(sl[52..56].try_into().expect("four"));
                let dem = (active_word >> 31) != 0;
                let own_key = RankKey {
                    class: None,
                    demoted: dem,
                    ext_miss: false,
                    metric: u32::MAX - to_utc(raw_t, self.unit.time_bias),
                };
                if top.beaten_in_strict_unit(self.unit.unit, own_key, false, active_word) {
                    stop_at_word = Some(sw);
                    continue;
                }
            }

            // Fast slot-level time and size filters before decoding the list record.
            if self.has_time_filter {
                let Some(raw_win) = self.raw_time_win else {
                    if !is_named && !newest && active_word != UNANCHORED && stop_at_word.is_none() {
                        // Still check length stop? No entry passes empty time window anyway.
                    }
                    continue;
                };
                let raw_t = u32::from_le_bytes(sl[52..56].try_into().expect("four"));
                if !raw_win.holds(raw_t) {
                    // For no-name length order, we might still start a stop if we check length,
                    // but skipping directly is sound (only potentially reads a few extra slots).
                    if is_named || newest {
                        continue;
                    }
                }
            }
            if let Some(size_win) = self.filters.size() {
                let slot_kib = u32::from_le_bytes(sl[48..52].try_into().expect("four"));
                if !size_win.holds(slot_kib) && (is_named || newest) {
                    continue;
                }
            }

            let folder = u64::from_le_bytes(sl[28..36].try_into().expect("eight"));
            let record = u64::from_le_bytes(sl[36..44].try_into().expect("eight"));
            let item = u32::from_le_bytes(sl[44..48].try_into().expect("four"));
            let entry = scan::entry_at(self.list, &self.base, record, item).ok_or(QueryErr::Corrupt)?;
            if !entry.kind.answers() {
                continue;
            }
            let Some(name) = text(entry.name) else {
                continue;
            };
            let is_dir = matches!(entry.kind, Kind::Folder | Kind::Partial);
            let kib = if entry.kind == Kind::File {
                entry.kib
            } else {
                0
            };
            let utc_time = to_utc(entry.time, self.unit.time_bias);
            let demoted = if active_word != UNANCHORED {
                (active_word >> 31) != 0
            } else {
                let fr = first_root(
                    &self.base,
                    &self.unit.tree,
                    &self.unit.scope,
                    &self.unit.dates,
                    folder,
                );
                demoted_of(fr, self.value.drop_system, entry.name)
            };
            let strict_word = (active_word != UNANCHORED).then_some(active_word);

            // Length-order no-name 6.2 stop check on the entry's own key.
            if !is_named && !newest && active_word != UNANCHORED && stop_at_word.is_none() {
                let own_key = RankKey {
                    class: None,
                    demoted,
                    ext_miss: false,
                    metric: order::chars(entry.name) as u32,
                };
                if top.beaten_in_strict_unit(self.unit.unit, own_key, false, active_word) {
                    stop_at_word = Some(sw);
                    continue;
                }
            }

            if self.fast_facts.has_any {
                let xh = u32::from_le_bytes(sl[56..60].try_into().expect("four"));
                let ok = judging(self.under, || {
                    self.fast_facts
                        .allows(self.filters, is_dir, kib, entry.time, xh, name)
                });
                if !ok {
                    continue;
                }
            }
            if self.only_in.active && !fcache.inside(folder, self.only_in, self.unit, &self.base) {
                continue;
            }

            if !is_named {
                let metric = if newest {
                    u32::MAX - utc_time
                } else {
                    order::chars(entry.name) as u32
                };
                let key = RankKey {
                    class: None,
                    demoted,
                    ext_miss: false,
                    metric,
                };
                top.offer(
                    TopEntry {
                        key,
                        unit: self.unit.unit,
                        strict_word,
                        is_base: false,
                        item: TopItem::Change {
                            unit: self.unit.unit,
                            slot: s,
                        },
                        path: None,
                    },
                    self.paths,
                );
                continue;
            }

            if let Some(letter) = self.bucket_letter {
                let ok = judging(self.under, || has_word_start(name, letter));
                if !ok {
                    continue;
                }
            }
            self.work.filter_passes += 1;
            self.work.class_tests += 1;
            let class = judging(self.under, || (self.judge_word)(&self.fq.words[0], name));
            let Some(class) = class else {
                continue;
            };
            let ext_miss = !(class == MatchClass::TitleWord
                && !is_dir
                && judging(self.under, || has_extension(name, word_str)));
            let key = RankKey {
                class: Some(class),
                demoted,
                ext_miss,
                metric: order::chars(entry.name) as u32,
            };
            if !self.path_pred.is_empty() {
                if top.beaten_in_strict_unit(self.unit.unit, key, false, active_word) {
                    continue;
                }
                let Some((full, _, _, _)) = self.paths.change_path(self.unit.unit, s) else {
                    return Err(QueryErr::Corrupt);
                };
                if !self.path_pred.allows_all_display(&full) {
                    continue;
                }
            }
            top.offer(
                TopEntry {
                    key,
                    unit: self.unit.unit,
                    strict_word,
                    is_base: false,
                    item: TopItem::Change {
                        unit: self.unit.unit,
                        slot: s,
                    },
                    path: None,
                },
                self.paths,
            );
        }
        Ok(())
    }

    /// Sequential slot-order change scan for one-word queries (hardware-prefetched, keeping
    /// sibling folders adjacent for 64-folder cache and last-folder path cache).
    fn scan_changes_named(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let total_slots = self.slots.len() / 68;
        if total_slots == 0 {
            return Ok(());
        }
        let mut fcache = FolderCache::new();
        let word_str = self.fq.text.as_str();
        let w = &self.fq.words[0];
        let every = self.bounds.every.max(1);
        let mut tick = 0u32;
        let mut unit_changes = 0u64;
        let has_path = !self.path_pred.is_empty();
        let mut last_path_folder: u64 = u64::MAX;
        let mut last_folder_settled = String::new();

        for s in 0..total_slots as u32 {
            let off = s as usize * 68;
            let sl = &self.slots[off..off + 68];
            let record = u64::from_le_bytes(sl[36..44].try_into().expect("eight"));
            if record == 0 {
                continue;
            }
            let u = u32::from_le_bytes(sl[24..28].try_into().expect("four"));
            if u != self.unit.unit {
                continue;
            }
            tick = tick.wrapping_add(1);
            if tick >= every {
                tick = 0;
                if judging(self.under, || (self.stop)()) {
                    return Err(QueryErr::Stopped);
                }
            }
            unit_changes += 1;
            self.work.change_read += 1;
            self.unit_work.change_read += 1;

            let s0 = u64::from_le_bytes(sl[0..8].try_into().expect("eight"));
            let s1 = u64::from_le_bytes(sl[8..16].try_into().expect("eight"));
            let s2 = u64::from_le_bytes(sl[16..24].try_into().expect("eight"));
            self.work.sig_tests += 1;
            if !w.sig.passes((s0, s1, s2)) {
                continue;
            }
            let xh = u32::from_le_bytes(sl[56..60].try_into().expect("four"));
            if self.fast_facts.has_any {
                let kib_s = u32::from_le_bytes(sl[48..52].try_into().expect("four"));
                let raw_t = u32::from_le_bytes(sl[52..56].try_into().expect("four"));
                if !self.fast_facts.slot_allows(kib_s, raw_t, xh) {
                    continue;
                }
            }

            let folder = u64::from_le_bytes(sl[28..36].try_into().expect("eight"));
            if self.only_in.active && !fcache.inside(folder, self.only_in, self.unit, &self.base) {
                continue;
            }
            let item = u32::from_le_bytes(sl[44..48].try_into().expect("four"));
            let entry =
                scan::entry_at(self.list, &self.base, record, item).ok_or(QueryErr::Corrupt)?;
            if !entry.kind.answers() {
                continue;
            }
            let Some(name) = text(entry.name) else {
                continue;
            };
            let is_dir = matches!(entry.kind, Kind::Folder | Kind::Partial);
            let kib = if entry.kind == Kind::File {
                entry.kib
            } else {
                0
            };
            if self.fast_facts.has_any {
                let ok = judging(self.under, || {
                    self.fast_facts
                        .allows(self.filters, is_dir, kib, entry.time, xh, name)
                });
                if !ok {
                    continue;
                }
            }
            if let Some(letter) = self.bucket_letter {
                let ok = judging(self.under, || has_word_start(name, letter));
                if !ok {
                    continue;
                }
            }
            self.work.filter_passes += 1;
            self.work.class_tests += 1;
            let class = judging(self.under, || (self.judge_word)(w, name));
            let Some(class) = class else {
                continue;
            };
            let (rank_word, _) = scan::slot_words(sl);
            let demoted = if rank_word != UNANCHORED {
                (rank_word >> 31) != 0
            } else {
                let fr = first_root(
                    &self.base,
                    &self.unit.tree,
                    &self.unit.scope,
                    &self.unit.dates,
                    folder,
                );
                demoted_of(fr, self.value.drop_system, entry.name)
            };
            let strict_word = (rank_word != UNANCHORED).then_some(rank_word);
            let ext_miss = !(class == MatchClass::TitleWord
                && !is_dir
                && judging(self.under, || has_extension(name, word_str)));
            let key = RankKey {
                class: Some(class),
                demoted,
                ext_miss,
                metric: order::chars(entry.name) as u32,
            };
            if top.beaten_in_strict_unit(self.unit.unit, key, false, rank_word) {
                continue;
            }
            if has_path {
                if folder != last_path_folder {
                    last_path_folder = folder;
                    let mut parts: Vec<Vec<u8>> = Vec::new();
                    let mut cur = folder;
                    while cur != self.unit.tree.root && cur != 0 {
                        let Some((parent, nm)) = self.unit.tree.place_of(&self.base, cur) else {
                            break;
                        };
                        parts.push(nm);
                        cur = parent;
                    }
                    let mut fp = String::from(&self.unit.mount);
                    for p in parts.iter().rev() {
                        fp.push('\\');
                        fp.push_str(&String::from_utf8_lossy(p));
                    }
                    last_folder_settled = super::super::publish::settled(&fp);
                }
                let full_settled = if name.is_ascii()
                    && !name.contains('/')
                    && !name.ends_with(|c: char| c.is_whitespace() || c == '\\')
                {
                    let mut s = String::with_capacity(last_folder_settled.len() + 1 + name.len());
                    s.push_str(&last_folder_settled);
                    s.push('\\');
                    s.push_str(&name.to_ascii_lowercase());
                    s
                } else {
                    let Some((full, _, _, _)) = self.paths.change_path(self.unit.unit, s) else {
                        return Err(QueryErr::Corrupt);
                    };
                    super::super::publish::settled(&full)
                };
                if !self
                    .filters
                    .paths()
                    .iter()
                    .all(|f| full_settled.contains(f.as_str()))
                {
                    continue;
                }
            }
            top.offer(
                TopEntry {
                    key,
                    unit: self.unit.unit,
                    strict_word,
                    is_base: false,
                    item: TopItem::Change {
                        unit: self.unit.unit,
                        slot: s,
                    },
                    path: None,
                },
                self.paths,
            );
        }
        self.unit_work.unit_changes = unit_changes;
        Ok(())
    }

    /// Runs the operator-only strict route (SECTION-F13B 2.3, 6.2, 7).
    fn run_operator_only(&mut self, dict: &Dict<'_>, top: &mut Top) -> Result<(), QueryErr> {
        let newest = self.filters.sorts_newest_first();
        self.scan_changes(newest, top)?;
        if self.base.entries() == 0 {
            return Ok(());
        }
        let sides = count_sides(
            &self.base,
            &self.unit.tree,
            dict,
            self.filters,
            self.unit.time_bias,
            self.only_in,
        )?;
        let smallest = sides.list.first().copied();

        if newest {
            // Check if a small non-time-ordered side (`Size` or `Sub`) is tiny enough to stream.
            if self.bounds.force != ForceRoute::Pass {
                if let Some((cnt, kind)) = smallest {
                    if matches!(kind, SideKind::Size | SideKind::Sub)
                        && (cnt <= u64::from(self.bounds.side_cap)
                            || self.bounds.force == ForceRoute::Routes)
                    {
                        self.unit_work.ran_pass_or_side = true;
                        let base = self.base;
                        let tree = &self.unit.tree;
                        let only_in = self.only_in;
                        // Stream side whole (not in time order).
                        let mut dummy_work = SearchWork::default();
                        stream_side(&base, tree, &sides, only_in, kind, &mut dummy_work, |rank, _, _| {
                            self.check_stop()?;
                            self.work.side_read += 1;
                            self.work.base_read += 1;
                            self.unit_work.base_read += 1;
                            self.eval_base_op(rank, true, None, top);
                            Ok(true)
                        })?;
                        self.work.postings += dummy_work.postings;
                        return Ok(());
                    }
                }
                // Pick the smallest time-ordered side (`Ext` or `Time`), which yields in exact
                // `tpos` order and stops immediately when the heap's worst beats the next entry.
                if let Some((_, kind)) = sides
                    .list
                    .iter()
                    .copied()
                    .find(|&(_, k)| matches!(k, SideKind::Ext | SideKind::Time))
                {
                    self.unit_work.ran_pass_or_side = true;
                    let base = self.base;
                    let tree = &self.unit.tree;
                    let only_in = self.only_in;
                    let unit_id = self.unit.unit;
                    let bias = self.unit.time_bias;
                    let mut dummy_work = SearchWork::default();
                    stream_side(
                        &base,
                        tree,
                        &sides,
                        only_in,
                        kind,
                        &mut dummy_work,
                        |rank, tpos_opt, _| {
                            self.check_stop()?;
                            let tpos = tpos_opt.unwrap_or_else(|| base.tpos(rank));
                            let e = base.entry(rank);
                            let dem = e.demoted();
                            let key = RankKey {
                                class: None,
                                demoted: dem,
                                ext_miss: false,
                                metric: u32::MAX - to_utc(e.time, bias),
                            };
                            if top.beaten_in_strict_unit(
                                unit_id,
                                key,
                                true,
                                (u32::from(dem) << 31) | tpos,
                            ) {
                                return Ok(false);
                            }
                            self.work.side_read += 1;
                            self.work.base_read += 1;
                            self.unit_work.base_read += 1;
                            self.eval_base_op(rank, true, Some(tpos), top);
                            Ok(true)
                        },
                    )?;
                    self.work.postings += dummy_work.postings;
                    return Ok(());
                }
            }
            // Fallback (e.g. `content:` alone, large `Size`/`Sub`, or `ForceRoute::Pass`): scan
            // `time.bin` in order with early stop.
            self.unit_work.ran_pass_or_side = true;
            let entries = self.base.entries();
            for tpos in 0..entries {
                self.check_stop()?;
                let rank = self.base.time_rank(tpos);
                let e = self.base.entry(rank);
                let dem = e.demoted();
                let key = RankKey {
                    class: None,
                    demoted: dem,
                    ext_miss: false,
                    metric: u32::MAX - to_utc(e.time, self.unit.time_bias),
                };
                if top.beaten_in_strict_unit(
                    self.unit.unit,
                    key,
                    true,
                    (u32::from(dem) << 31) | tpos,
                ) {
                    break;
                }
                self.work.pass_entries += 1;
                self.work.base_read += 1;
                self.unit_work.base_read += 1;
                self.eval_base_op(rank, true, Some(tpos), top);
            }
            return Ok(());
        }

        // Length-ordered operator-only query (`dm:`, `size:`, `only_in`).
        if self.bounds.force != ForceRoute::Pass {
            if let Some((cnt, kind)) = smallest {
                if cnt <= u64::from(self.bounds.side_cap)
                    || self.bounds.force == ForceRoute::Routes
                {
                    self.unit_work.ran_pass_or_side = true;
                    let base = self.base;
                    let tree = &self.unit.tree;
                    let only_in = self.only_in;
                    let mut dummy_work = SearchWork::default();
                    stream_side(&base, tree, &sides, only_in, kind, &mut dummy_work, |rank, _, _| {
                        self.check_stop()?;
                        self.work.side_read += 1;
                        self.work.base_read += 1;
                        self.unit_work.base_read += 1;
                        self.eval_base_op(rank, false, None, top);
                        Ok(true)
                    })?;
                    self.work.postings += dummy_work.postings;
                    return Ok(());
                }
            }
        }

        // Rank-order scan bucket by bucket with early stop.
        self.unit_work.ran_pass_or_side = true;
        for b in 0..512usize {
            let lo = self.base.bucket_start(b);
            let hi = self.base.bucket_start(b + 1);
            if lo == hi {
                continue;
            }
            let demoted = b >= 256;
            let len = (b % 256) as u32;
            let bucket_key = RankKey {
                class: None,
                demoted,
                ext_miss: false,
                metric: len,
            };
            if top.beaten_by_key(bucket_key) {
                break;
            }
            for rank in lo..hi {
                self.check_stop()?;
                if len < 255
                    && top.beaten_in_strict_unit(
                        self.unit.unit,
                        bucket_key,
                        true,
                        (u32::from(demoted) << 31) | rank,
                    )
                {
                    break;
                }
                self.work.pass_entries += 1;
                self.work.base_read += 1;
                self.unit_work.base_read += 1;
                self.eval_base_op(rank, false, None, top);
            }
        }
        Ok(())
    }

    /// Runs the one-word strict route (SECTION-F13B 2.3, 3.4, 6.2, 7).
    fn run_one_word(&mut self, dict: &Dict<'_>, top: &mut Top) -> Result<(), QueryErr> {
        self.scan_changes(false, top)?;
        if self.base.entries() == 0 {
            return Ok(());
        }
        let w = &self.fq.words[0];
        let word_str = self.fq.text.as_str();
        let has_side_inputs = !self.filters.asked_for_nothing() || self.only_in.active;

        let sides = if has_side_inputs {
            Some(count_sides(
                &self.base,
                &self.unit.tree,
                dict,
                self.filters,
                self.unit.time_bias,
                self.only_in,
            )?)
        } else {
            None
        };
        let smallest_side = sides.as_ref().and_then(|s| s.list.first().copied());

        // Case A: Small counted side (<= side_cap) drives directly unless ForceRoute::Pass.
        if self.bounds.force != ForceRoute::Pass {
            if let Some((cnt, kind)) = smallest_side {
                if cnt <= u64::from(self.bounds.side_cap) {
                    self.unit_work.ran_pass_or_side = true;
                    let base = self.base;
                    let tree = &self.unit.tree;
                    let only_in = self.only_in;
                    let sides_ref = sides.as_ref().expect("some");
                    let mut dummy_work = SearchWork::default();
                    stream_side(
                        &base,
                        tree,
                        sides_ref,
                        only_in,
                        kind,
                        &mut dummy_work,
                        |rank, _, _| {
                            self.check_stop()?;
                            self.work.side_read += 1;
                            self.work.base_read += 1;
                            self.unit_work.base_read += 1;
                            self.eval_base_word(rank, w, word_str, true, top);
                            Ok(true)
                        },
                    )?;
                    self.work.postings += dummy_work.postings;
                    return Ok(());
                }
            }
        }

        // Case B: Large side sets M11 budget (`side * bounds.budget`), falling back to the side if
        // word routes exceed it.
        let m11_budget: Option<(u64, SideKind, u64)> = if self.bounds.force == ForceRoute::None {
            smallest_side.map(|(cnt, kind)| {
                let lim = cnt.saturating_mul(u64::from(self.bounds.budget));
                (cnt, kind, lim)
            })
        } else {
            None
        };

        let post = self.base.post_bytes();

        // Step 1: Exact (`w` term + `b"n"` for non-ASCII `!aligned` / final-sigma names).
        let mut w_key = Vec::with_capacity(1 + w.joined.len() * 4);
        w_key.push(b'w');
        for &c in &w.joined {
            let mut b = [0u8; 4];
            w_key.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
        }
        if let Some(off) = dict.get(&w_key) {
            let mut cur = Cursor::open(post, off)?;
            while let Some(rank) = cur.try_next(post)? {
                self.check_stop()?;
                self.work.postings += 1;
                let e = self.base.entry(rank);
                let dem = e.demoted();
                let len = (order::chars(e.name) as u32).min(255);
                let floor = RankKey {
                    class: Some(MatchClass::ExactTitle),
                    demoted: dem,
                    ext_miss: true,
                    metric: len,
                };
                if top.beaten_in_strict_unit(
                    self.unit.unit,
                    floor,
                    true,
                    (u32::from(dem) << 31) | rank,
                ) {
                    break;
                }
                self.work.exact += 1;
                self.work.base_read += 1;
                self.unit_work.exact += 1;
                self.unit_work.base_read += 1;
                self.eval_base_word(rank, w, word_str, false, top);
            }
        }
        if let Some(off) = dict.get(b"n") {
            let mut cur = Cursor::open(post, off)?;
            while let Some(rank) = cur.try_next(post)? {
                self.check_stop()?;
                self.work.postings += 1;
                self.work.exact += 1;
                self.work.base_read += 1;
                self.unit_work.exact += 1;
                self.unit_work.base_read += 1;
                self.eval_base_word(rank, w, word_str, true, top);
            }
        }

        // Step 2: Extension seeds (`x` term, D314).
        let mut x_key = Vec::with_capacity(1 + word_str.len());
        x_key.push(b'x');
        x_key.extend(word_str.bytes().map(|b| b.to_ascii_lowercase()));
        let ext_open = if let Some(off) = dict.get(&x_key) {
            let cnt = Cursor::count(post, off)?;
            if u64::from(cnt) <= u64::from(self.bounds.seed_cap)
                || self.bounds.force == ForceRoute::Routes
            {
                let mut cur = Cursor::open(post, off)?;
                while let Some(tpos) = cur.try_next(post)? {
                    self.check_stop()?;
                    self.work.postings += 1;
                    self.work.seeds += 1;
                    self.work.base_read += 1;
                    self.unit_work.seeds += 1;
                    self.unit_work.base_read += 1;
                    let rank = self.base.time_rank(tpos);
                    self.eval_base_word(rank, w, word_str, true, top);
                }
                false
            } else {
                true
            }
        } else {
            false
        };

        // Early exit if Step 1 + Step 2 already beat every remaining unseen entry.
        if top.beaten_by_key(RankKey {
            class: Some(MatchClass::TitleWord),
            demoted: false,
            ext_miss: !ext_open,
            metric: 0,
        }) {
            return Ok(());
        }

        // Step 3: Decide between `s`/`i`/`p` routes and The Pass.
        let mut route_read = 0u64;
        let mut m11_tripped = false;

        let mut dense = self.bounds.force == ForceRoute::Pass;
        let mut s_offs: Vec<u64> = Vec::new();
        let mut total_s_postings = 0u64;

        if !dense {
            let raw_str: String = w.lower.iter().collect();
            let joined_str: String = w.joined.iter().collect();
            let has_distinct_joined = !w.joined.is_empty() && w.joined != w.lower;

            // Ask `pfx.bin` per form for 1- and 2-byte forms before any dictionary walk.
            if self.bounds.force != ForceRoute::Routes {
                let pfx = self.base.pfx().ok_or(QueryErr::Corrupt)?;
                for form_bytes in [
                    raw_str.as_bytes(),
                    if has_distinct_joined {
                        joined_str.as_bytes()
                    } else {
                        &[]
                    },
                ] {
                    if !form_bytes.is_empty() && form_bytes.len() <= 2 {
                        if let Some(entry) = pfx.get(form_bytes) {
                            if entry.s_postings > u64::from(self.bounds.dense) {
                                dense = true;
                                break;
                            }
                        }
                    }
                }
            }

            if !dense {
                let forms: [Option<(&str, &[char])>; 2] = [
                    (!raw_str.is_empty()).then_some((raw_str.as_str(), w.lower.as_slice())),
                    has_distinct_joined.then_some((joined_str.as_str(), w.joined.as_slice())),
                ];
                let mut key_buf = Vec::with_capacity(64);
                'forms: for form in forms.into_iter().flatten() {
                    let (form_s, form_chars) = form;
                    key_buf.clear();
                    key_buf.push(b's');
                    key_buf.extend_from_slice(form_s.as_bytes());
                    let force_routes = self.bounds.force == ForceRoute::Routes;
                    let dense_cap = u64::from(self.bounds.dense);
                    let cursor_cap = self.bounds.cursors as usize;
                    dict.for_each_prefix(&key_buf, |_, off| {
                        let c = Cursor::count(post, off)?;
                        total_s_postings += u64::from(c);
                        s_offs.push(off);
                        if !force_routes
                            && (total_s_postings > dense_cap || s_offs.len() > cursor_cap)
                        {
                            dense = true;
                            return Ok(false);
                        }
                        Ok(true)
                    })?;
                    if dense {
                        break 'forms;
                    }
                    // Proper prefixes of `form`: a name whose segment is a shorter prefix of the
                    // word (e.g. camelCase or joined segments).
                    key_buf.clear();
                    key_buf.push(b's');
                    for &c in form_chars.iter().take(form_chars.len().saturating_sub(1)) {
                        let mut b = [0u8; 4];
                        key_buf.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                        if let Some(off) = dict.get(&key_buf) {
                            let cnt = Cursor::count(post, off)?;
                            total_s_postings += u64::from(cnt);
                            s_offs.push(off);
                            if !force_routes
                                && (total_s_postings > dense_cap || s_offs.len() > cursor_cap)
                            {
                                dense = true;
                                break 'forms;
                            }
                        }
                    }
                }
                // Empty joined form (`.`, `-`, `'`): union the marker term `s\0` (SECTION-F13B 2.2).
                if !dense && w.joined.is_empty() {
                    let mut mk = Vec::with_capacity(1 + MARKER.len());
                    mk.push(b's');
                    mk.extend_from_slice(MARKER.as_bytes());
                    if let Some(off) = dict.get(&mk) {
                        let cnt = Cursor::count(post, off)?;
                        total_s_postings += u64::from(cnt);
                        s_offs.push(off);
                        if self.bounds.force != ForceRoute::Routes
                            && (total_s_postings > u64::from(self.bounds.dense)
                                || s_offs.len() > self.bounds.cursors as usize)
                        {
                            dense = true;
                        }
                    }
                }
                if !dense {
                    s_offs.sort_unstable();
                    s_offs.dedup();
                }
            }
        }

        if !dense {
            // Lazy k-way cursor merge over `s_offs` in ascending rank order (SECTION-F13B 6.1).
            self.unit_work.one_word_counted += total_s_postings;
            let mut cursors: Vec<Cursor> = Vec::with_capacity(s_offs.len());
            let mut heap: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::with_capacity(s_offs.len());
            for (idx, &off) in s_offs.iter().enumerate() {
                let mut cur = Cursor::open(post, off)?;
                if let Some(rank) = cur.try_next(post)? {
                    self.work.postings += 1;
                    heap.push(Reverse((rank, idx)));
                }
                cursors.push(cur);
            }
            let mut last_rank: Option<u32> = None;
            while let Some(Reverse((rank, idx))) = heap.pop() {
                if let Some(next) = cursors[idx].try_next(post)? {
                    self.work.postings += 1;
                    heap.push(Reverse((next, idx)));
                }
                if last_rank == Some(rank) {
                    continue;
                }
                last_rank = Some(rank);
                self.check_stop()?;
                if let Some((_, _, lim)) = m11_budget {
                    if route_read >= lim {
                        m11_tripped = true;
                        break;
                    }
                }
                let e = self.base.entry(rank);
                let dem = e.demoted();
                let len = (order::chars(e.name) as u32).min(255);
                let floor = RankKey {
                    class: Some(MatchClass::TitleWord),
                    demoted: dem,
                    ext_miss: !ext_open,
                    metric: len,
                };
                if top.beaten_in_strict_unit(
                    self.unit.unit,
                    floor,
                    true,
                    (u32::from(dem) << 31) | rank,
                ) {
                    break;
                }
                route_read += 1;
                self.work.base_read += 1;
                self.unit_work.base_read += 1;
                self.eval_base_word(rank, w, word_str, true, top);
            }

            // Step 4: Lower classes `i` (`TitleWordStarts`) and `p` (`TitleSubsequence`).
            if !m11_tripped && w.lower.len() >= 2 {
                let mut two = [0u8; 9];
                let mut b0 = [0u8; 4];
                let mut b1 = [0u8; 4];
                let s0 = w.lower[0].encode_utf8(&mut b0).as_bytes();
                let s1 = w.lower[1].encode_utf8(&mut b1).as_bytes();
                let klen = 1 + s0.len() + s1.len();
                two[1..1 + s0.len()].copy_from_slice(s0);
                two[1 + s0.len()..klen].copy_from_slice(s1);

                for (tag, floor_class) in [
                    (b'i', MatchClass::TitleWordStarts),
                    (b'p', MatchClass::TitleSubsequence),
                ] {
                    if m11_tripped {
                        break;
                    }
                    if top.beaten_by_key(RankKey {
                        class: Some(floor_class),
                        demoted: false,
                        ext_miss: true,
                        metric: 0,
                    }) {
                        continue;
                    }
                    two[0] = tag;
                    if let Some(off) = dict.get(&two[..klen]) {
                        let cnt = Cursor::count(post, off)?;
                        self.unit_work.one_word_counted += u64::from(cnt);
                        let mut cur = Cursor::open(post, off)?;
                        while let Some(rank) = cur.try_next(post)? {
                            self.check_stop()?;
                            self.work.postings += 1;
                            if let Some((_, _, lim)) = m11_budget {
                                if route_read >= lim {
                                    m11_tripped = true;
                                    break;
                                }
                            }
                            let e = self.base.entry(rank);
                            let dem = e.demoted();
                            let len = (order::chars(e.name) as u32).min(255);
                            let floor = RankKey {
                                class: Some(floor_class),
                                demoted: dem,
                                ext_miss: true,
                                metric: len,
                            };
                            if top.beaten_in_strict_unit(
                                self.unit.unit,
                                floor,
                                true,
                                (u32::from(dem) << 31) | rank,
                            ) {
                                break;
                            }
                            route_read += 1;
                            self.work.base_read += 1;
                            self.unit_work.base_read += 1;
                            self.eval_base_word(rank, w, word_str, true, top);
                        }
                    }
                }
            }
        } else {
            // The Pass: bucket by bucket, M6 cut using `!ext_open`, signature first.
            let mut ran_full_pass = true;
            'buckets: for b in 0..512usize {
                let lo = self.base.bucket_start(b);
                let hi = self.base.bucket_start(b + 1);
                if lo == hi {
                    continue;
                }
                let demoted = b >= 256;
                let len = (b % 256) as u32;
                let bucket_floor = RankKey {
                    class: Some(MatchClass::TitleWord),
                    demoted,
                    ext_miss: !ext_open,
                    metric: len,
                };
                if top.beaten_by_key(bucket_floor) {
                    break 'buckets;
                }
                for rank in lo..hi {
                    self.check_stop()?;
                    if let Some((_, _, lim)) = m11_budget {
                        if route_read >= lim {
                            m11_tripped = true;
                            ran_full_pass = false;
                            break 'buckets;
                        }
                    }
                    if len < 255
                        && top.beaten_in_strict_unit(
                            self.unit.unit,
                            bucket_floor,
                            true,
                            (u32::from(demoted) << 31) | rank,
                        )
                    {
                        break;
                    }
                    route_read += 1;
                    self.work.pass_entries += 1;
                    self.work.base_read += 1;
                    self.unit_work.base_read += 1;
                    self.eval_base_word(rank, w, word_str, true, top);
                }
            }
            if ran_full_pass {
                self.unit_work.ran_pass_or_side = true;
            }
        }

        // M11 fallback: routes exceeded `side * budget`, so stream the smallest side to finish.
        if m11_tripped {
            if let Some((cnt, kind, _)) = m11_budget {
                self.unit_work.m11_fallback_allowance =
                    cnt.saturating_mul(u64::from(self.bounds.budget) + 1);
                let base = self.base;
                let tree = &self.unit.tree;
                let only_in = self.only_in;
                let sides_ref = sides.as_ref().expect("some");
                let mut dummy_work = SearchWork::default();
                stream_side(
                    &base,
                    tree,
                    sides_ref,
                    only_in,
                    kind,
                    &mut dummy_work,
                    |rank, _, _| {
                        self.check_stop()?;
                        self.work.side_read += 1;
                        self.work.base_read += 1;
                        self.unit_work.base_read += 1;
                        self.eval_base_word(rank, w, word_str, true, top);
                        Ok(true)
                    },
                )?;
                self.work.postings += dummy_work.postings;
            }
        }

        Ok(())
    }
}

/// Searches one strict unit for a no-name or one-word query with no `path:` operator.
#[allow(clippy::too_many_arguments)]
pub(super) fn search_strict_one<F>(
    value: &Published,
    unit: &UnitView,
    store: &dyn Storage,
    slots: &[u8],
    rank_order: &[u8],
    time_order: &[u8],
    paths: &PublishedPaths<'_>,
    fq: &FileQuery,
    filters: &Filters,
    only_in_raw: &[String],
    bucket: bool,
    bounds: SearchBounds,
    under: &Cell<Option<(u32, u64, u64)>>,
    stop: &mut dyn FnMut() -> bool,
    judge_word: &mut F,
    top: &mut Top,
    work: &mut SearchWork,
) -> Result<(), QueryErr>
where
    F: FnMut(&Word, &str) -> Option<MatchClass>,
{
    let base = unit.base.view(store)?;
    let list = match unit.list {
        Some(map) => store.mapped(map)?,
        None => &[],
    };
    let dict = Dict::open(base.terms_bytes(), base.header.terms)?;
    let only_in = OnlyIn::resolve(only_in_raw, &unit.mount, &base, &unit.tree);
    let newest = fq.words.is_empty() && filters.sorts_newest_first();
    let order_bytes = if newest { time_order } else { rank_order };
    let raw_time_win = filters
        .modified()
        .and_then(|win| utc_window_to_raw(win, unit.time_bias));
    let bucket_letter = if bucket && fq.words.len() == 1 {
        judging(under, || bucket_key(&fq.text))
    } else {
        None
    };

    let fast_facts = FastFacts::new(filters, unit.time_bias);
    if fast_facts.impossible {
        return Ok(());
    }
    let path_pred = LazyPathPred::new(
        filters.paths(),
        &unit.mount,
        base.folders(),
        bounds.bit_sets as usize,
    );

    let mut unit_work = UnitWork::default();
    let mut ctx = StrictCtx {
        value,
        unit,
        base,
        list,
        slots,
        order_bytes,
        paths,
        fq,
        filters,
        fast_facts,
        path_pred,
        only_in: &only_in,
        raw_time_win,
        has_time_filter: filters.modified().is_some(),
        bucket_letter,
        bounds,
        under,
        stop,
        judge_word,
        work,
        unit_work: &mut unit_work,
        stop_tick: 0,
    };

    if fq.words.is_empty() {
        ctx.run_operator_only(&dict, top)?;
    } else {
        ctx.run_one_word(&dict, top)?;
    }

    // 3.4 read-bound assertion when running with unforced bounds.
    if bounds.force == ForceRoute::None {
        unit_work.assert_bound(base.entries(), bounds);
    }
    Ok(())
}
