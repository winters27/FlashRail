//! Counted operator sides (`ext:`/`kind:`, `dm:`/`date:`, `size:`, `files.onlyIn`) and FAT time
//! conversion (SECTION-F13B 2.3, 6.7, 7).

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use flashrail_match::filters::{has_extension, Between, FileKind, Filters};

use super::super::base::{BaseView, SUB};
use super::super::publish::{settled, settled_folder};
use super::super::records::text;
use super::super::terms::{Cursor, Dict, TermsError};
use super::super::tree::{Tree, ANSWERS, HERE};
use super::{QueryErr, SearchWork};

/// Computes the exact same FNV-1a extension hash as `base::ext_hash` for a bare lowercase extension
/// (without leading dot).
#[inline]
pub fn ext_hash_of(ext: &str) -> u32 {
    if ext.is_empty() {
        return 0;
    }
    let mut hash = 0x811C_9DC5u32;
    for byte in ext.bytes() {
        hash ^= u32::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash | 1
}

/// Precomputed non-path fact checks for one strict unit (`size:`, `date:`/`dm:`, `ext:`, `kind:`).
/// Intentionally ignores `filters.paths()`, which callers evaluate via `PathMarks` or
/// `LazyPathPred`.
#[derive(Clone, Debug)]
pub struct FastFacts {
    pub has_any: bool,
    pub impossible: bool,
    pub size: Option<Between>,
    pub raw_modified: Option<Between>,
    pub ext_hashes: Vec<u32>,
    pub kind_hashes: Vec<u32>,
    pub allow_folder: bool,
    pub has_ext: bool,
    pub has_kind: bool,
}

impl FastFacts {
    pub fn new(filters: &Filters, time_bias: i32) -> Self {
        let size = filters.size();
        let mut impossible = false;
        let raw_modified = match filters.modified() {
            Some(win) => match utc_window_to_raw(win, time_bias) {
                Some(raw) => Some(raw),
                None => {
                    impossible = true;
                    None
                }
            },
            None => None,
        };
        let has_ext = !filters.ext().is_empty();
        let mut ext_hashes = Vec::new();
        if has_ext {
            ext_hashes.reserve(filters.ext().len());
            for ext in filters.ext() {
                ext_hashes.push(ext_hash_of(ext));
            }
            ext_hashes.sort_unstable();
            ext_hashes.dedup();
        }
        let has_kind = !filters.kinds().is_empty();
        let mut kind_hashes = Vec::new();
        let mut allow_folder = false;
        if has_kind {
            for &k in filters.kinds() {
                if k == FileKind::Folder {
                    allow_folder = true;
                } else {
                    for ext in k.extensions() {
                        kind_hashes.push(ext_hash_of(ext));
                    }
                }
            }
            kind_hashes.sort_unstable();
            kind_hashes.dedup();
        }
        if (has_ext || size.is_some()) && has_kind && kind_hashes.is_empty() {
            impossible = true;
        }
        let has_any = size.is_some() || filters.modified().is_some() || has_ext || has_kind;
        FastFacts {
            has_any,
            impossible,
            size,
            raw_modified,
            ext_hashes,
            kind_hashes,
            allow_folder,
            has_ext,
            has_kind,
        }
    }

    /// Sound slot-level pre-check using only the 68-byte scan slot's `(kib, raw_time, xh)`.
    #[inline]
    pub fn slot_allows(&self, kib: u32, raw_time: u32, xh: u32) -> bool {
        if !self.has_any {
            return true;
        }
        if self.impossible {
            return false;
        }
        if let Some(w) = self.raw_modified {
            if !w.holds(raw_time) {
                return false;
            }
        }
        if let Some(s) = self.size {
            if !s.holds(kib) {
                return false;
            }
        }
        if self.has_ext && self.ext_hashes.binary_search(&xh).is_err() {
            return false;
        }
        if self.has_kind && !self.allow_folder && self.kind_hashes.binary_search(&xh).is_err() {
            return false;
        }
        true
    }

    /// Exact non-path fact check using precomputed extension hashes and raw volume timestamp.
    #[inline]
    pub fn allows(
        &self,
        filters: &Filters,
        is_dir: bool,
        kib: u32,
        raw_time: u32,
        xh: u32,
        name: &str,
    ) -> bool {
        if !self.has_any {
            return true;
        }
        if self.impossible {
            return false;
        }
        if let Some(s) = self.size {
            if is_dir || !s.holds(kib) {
                return false;
            }
        }
        if let Some(w) = self.raw_modified {
            if !w.holds(raw_time) {
                return false;
            }
        }
        if self.has_ext {
            if is_dir
                || self.ext_hashes.binary_search(&xh).is_err()
                || !filters.ext().iter().any(|want| has_extension(name, want))
            {
                return false;
            }
        }
        if self.has_kind {
            if is_dir {
                if !self.allow_folder {
                    return false;
                }
            } else if self.kind_hashes.binary_search(&xh).is_err()
                || !filters.kinds().iter().any(|k| k.matches(false, name))
            {
                return false;
            }
        }
        true
    }
}

/// Converts a volume-raw timestamp to UTC using the unit's FAT `time_bias` (0 for NTFS/exFAT).
#[inline]
pub fn to_utc(raw: u32, time_bias: i32) -> u32 {
    if time_bias == 0 {
        return raw;
    }
    (i64::from(raw) + i64::from(time_bias)).clamp(0, i64::from(u32::MAX)) as u32
}

/// Converts a UTC `Between` window once per unit into the unit's raw timestamp window.
/// Returns `None` if the converted window is completely outside `0..=u32::MAX`.
pub fn utc_window_to_raw(win: Between, time_bias: i32) -> Option<Between> {
    if time_bias == 0 {
        return Some(win);
    }
    let lo = i64::from(win.low) - i64::from(time_bias);
    let hi = i64::from(win.high) - i64::from(time_bias);
    if hi < 0 || lo > i64::from(u32::MAX) {
        return None;
    }
    Some(Between {
        low: lo.max(0) as u32,
        high: hi.min(i64::from(u32::MAX)) as u32,
    })
}

/// Resolved `files.onlyIn` folders for one strict unit (SECTION-F13B 7):
/// - `intervals`: merged base `prank` intervals `[lo, hi)` of matching base folders that are still
///   `HERE` (with all ancestors `HERE`; moved folders are excluded so their stale base intervals
///   never answer!).
/// - `ordinals`: matching base folder ordinals for walking `Side::Sub`.
/// - `settled_prefixes`: lowercased `\`-terminated prefixes for checking change entries.
#[derive(Clone, Debug, Default)]
pub struct OnlyIn {
    pub active: bool,
    pub intervals: Vec<(u32, u32)>,
    pub ordinals: Vec<u32>,
    pub settled_prefixes: Vec<String>,
}

impl OnlyIn {
    pub fn resolve(
        only_in: &[String],
        mount: &str,
        base: &BaseView<'_>,
        tree: &Tree,
    ) -> Self {
        let settled_prefixes: Vec<String> = only_in
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut p = settled(s);
                p.push('\\');
                p
            })
            .collect();
        if settled_prefixes.is_empty() {
            return OnlyIn::default();
        }
        let mount_settled = settled_folder(mount);
        let mount_prefix = format!("{mount_settled}\\");
        let mut ordinals: Vec<u32> = Vec::new();
        for pfx in &settled_prefixes {
            let trimmed = pfx.trim_end_matches('\\');
            if trimmed == mount_settled || mount_settled.starts_with(pfx.as_str()) {
                if base.folders() > 0 && tree.state_of(0) & HERE != 0 {
                    ordinals.push(0);
                }
                continue;
            }
            let Some(rel) = trimmed.strip_prefix(&mount_prefix) else {
                continue;
            };
            let parts: Vec<&str> = rel.split('\\').filter(|s| !s.is_empty()).collect();
            if parts.is_empty() {
                if base.folders() > 0 && tree.state_of(0) & HERE != 0 {
                    ordinals.push(0);
                }
                continue;
            }
            // Case-insensitive descent through `kids.bin` subtree items, keeping ALL case-pair
            // matches whose folders (and every ancestor on the way) are still `HERE`.
            let mut cur: Vec<u32> = if tree.state_of(0) & HERE != 0 {
                vec![0]
            } else {
                Vec::new()
            };
            for want in &parts {
                let mut next = Vec::new();
                for ord in cur {
                    let items = base.items(ord);
                    for at in 0..items.len() / 4 {
                        let item = BaseView::item(items, at);
                        if item & SUB == 0 {
                            continue;
                        }
                        let child_ord = item & !SUB;
                        if tree.state_of(child_ord) & HERE == 0 {
                            continue;
                        }
                        let Some(rank) = base.folder_entry(child_ord) else {
                            continue;
                        };
                        if let Some(nm) = text(base.entry(rank).name) {
                            if nm.to_lowercase() == *want {
                                next.push(child_ord);
                            }
                        }
                    }
                }
                cur = next;
                if cur.is_empty() {
                    break;
                }
            }
            ordinals.extend(cur);
        }
        ordinals.sort_unstable();
        ordinals.dedup();
        // Drop nested ordinals whose prank range is already covered by an ancestor ordinal, and
        // build merged non-overlapping prank intervals.
        let mut raw: Vec<(u32, u32, u32)> = ordinals
            .into_iter()
            .filter_map(|ord| {
                let (lo, hi) = base.sub(ord);
                (lo < hi).then_some((lo, hi, ord))
            })
            .collect();
        raw.sort_unstable_by_key(|&(lo, hi, _)| (lo, Reverse(hi)));
        let mut kept_ords = Vec::new();
        let mut intervals: Vec<(u32, u32)> = Vec::new();
        for (lo, hi, ord) in raw {
            if let Some(last) = intervals.last_mut() {
                if hi <= last.1 {
                    continue;
                }
                if lo <= last.1 {
                    last.1 = hi;
                    kept_ords.push(ord);
                    continue;
                }
            }
            intervals.push((lo, hi));
            kept_ords.push(ord);
        }
        OnlyIn {
            active: true,
            intervals,
            ordinals: kept_ords,
            settled_prefixes,
        }
    }

    /// Whether a base entry with `prank` lies inside one of the resolved base intervals.
    #[inline]
    pub fn contains_prank(&self, prank: u32) -> bool {
        if !self.active {
            return true;
        }
        self.intervals
            .iter()
            .any(|&(lo, hi)| prank >= lo && prank < hi)
    }

    /// Superset entry count of the resolved base intervals, subtracting hidden/non-answering
    /// subtrees when `tree.hidden > 0` (SECTION-F13B 5.1).
    pub fn base_count(&self, base: &BaseView<'_>, tree: &Tree) -> u64 {
        if self.intervals.is_empty() {
            return 0;
        }
        if tree.hidden == 0 {
            return self
                .intervals
                .iter()
                .map(|&(lo, hi)| u64::from(hi - lo))
                .sum();
        }
        // Telescoping sum over folders inside the resolved intervals: exact live subtree count
        // including nested roots inside excluded folders.
        let mut total = 0i64;
        for ord in 0..base.folders() {
            let (lo, hi) = base.sub(ord);
            if lo >= hi {
                continue;
            }
            let in_iv = self
                .intervals
                .iter()
                .any(|&(ilo, ihi)| lo >= ilo && hi <= ihi);
            let cur_ans = in_iv && (tree.state_of(ord) & ANSWERS != 0);
            let par_ans = if let Some((par, _)) = base.folder_parent(ord) {
                let (plo, phi) = base.sub(par);
                let par_in = self
                    .intervals
                    .iter()
                    .any(|&(ilo, ihi)| plo >= ilo && phi <= ihi);
                par_in && (tree.state_of(par) & ANSWERS != 0)
            } else {
                false
            };
            if cur_ans && !par_ans {
                total += i64::from(hi - lo);
            } else if !cur_ans && par_ans {
                total -= i64::from(hi - lo);
            }
        }
        total.max(0) as u64
    }

    /// Whether a change entry's settled folder path (lowercased, no trailing `\`) is inside
    /// `only_in` (so any child `folder\name` starts with one of `settled_prefixes`).
    pub fn contains_folder_path(&self, folder_settled: &str) -> bool {
        if !self.active {
            return true;
        }
        self.settled_prefixes.iter().any(|pfx| {
            let trimmed = pfx.trim_end_matches('\\');
            folder_settled == trimmed || folder_settled.starts_with(pfx.as_str())
        })
    }
}

/// Which operator side drives a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideKind {
    Ext,
    Time,
    Size,
    Sub,
}

/// All counted sides for one strict unit on one query.
pub struct Sides {
    /// Available sides sorted ascending by estimated candidate count.
    pub list: Vec<(u64, SideKind)>,
    /// Postings offsets for `SideKind::Ext` (in `tpos` order).
    pub ext_offs: Vec<u64>,
    /// Two ranges in `time.bin` (non-demoted `[0..tdemoted]` and demoted `[tdemoted..entries]`).
    pub time_ranges: Option<[(u32, u32); 2]>,
    /// Range in `size.bin`.
    pub size_range: Option<(u32, u32)>,
}

/// Binary searches `time.bin` inside `[start..end)` (descending by `entry.time`) for entries
/// with `raw_low <= entry.time <= raw_high`.
fn time_part_range(base: &BaseView<'_>, start: u32, end: u32, win: Between) -> (u32, u32) {
    // First index with time <= win.high (since time is descending, skip time > win.high).
    let (mut lo, mut hi) = (start, end);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let t = base.entry(base.time_rank(mid)).time;
        if t > win.high {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let from = lo;
    // First index with time < win.low (skip time >= win.low).
    let (mut lo, mut hi) = (from, end);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let t = base.entry(base.time_rank(mid)).time;
        if t >= win.low {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (from, lo)
}

/// Binary searches `size.bin` (ascending by `kib`) for entries with `win.low <= kib <= win.high`.
fn size_bin_range(base: &BaseView<'_>, win: Between) -> (u32, u32) {
    let n = base.size_count();
    let (mut lo, mut hi) = (0u32, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let e = base.entry(base.size_rank(mid));
        let k = if e.kind == super::super::records::Kind::File {
            e.kib
        } else {
            0
        };
        if k < win.low {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let from = lo;
    let (mut lo, mut hi) = (from, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let e = base.entry(base.size_rank(mid));
        let k = if e.kind == super::super::records::Kind::File {
            e.kib
        } else {
            0
        };
        if k <= win.high {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (from, lo)
}

/// Counts every applicable operator side for one strict unit (SECTION-F13B 2.3, 7).
pub fn count_sides(
    base: &BaseView<'_>,
    tree: &Tree,
    dict: &Dict<'_>,
    filters: &Filters,
    time_bias: i32,
    only_in: &OnlyIn,
) -> Result<Sides, TermsError> {
    let post = base.post_bytes();
    let mut list: Vec<(u64, SideKind)> = Vec::new();
    let mut ext_offs: Vec<u64> = Vec::new();

    // `ext:` and `kind:` sides: when BOTH are present, pick the smaller posting set as the side
    // and keep the other as a predicate (SECTION-F13B 7).
    let mut best_ext: Option<(u64, Vec<u64>)> = None;
    if !filters.ext().is_empty() {
        let mut offs = Vec::new();
        let mut total = 0u64;
        let mut key = Vec::with_capacity(32);
        let mut seen: Vec<&str> = filters.ext().iter().map(String::as_str).collect();
        seen.sort_unstable();
        seen.dedup();
        for ext in seen {
            key.clear();
            key.push(b'x');
            key.extend(ext.bytes().map(|b| b.to_ascii_lowercase()));
            if let Some(off) = dict.get(&key) {
                total += u64::from(Cursor::count(post, off)?);
                offs.push(off);
            }
        }
        best_ext = Some((total, offs));
    }
    if !filters.kinds().is_empty() {
        let mut offs = Vec::new();
        let mut total = 0u64;
        let mut key = Vec::with_capacity(16);
        let mut exts: Vec<&str> = Vec::new();
        let mut want_dir = false;
        for &k in filters.kinds() {
            if k == FileKind::Folder {
                want_dir = true;
            } else {
                exts.extend_from_slice(k.extensions());
            }
        }
        exts.sort_unstable();
        exts.dedup();
        for ext in exts {
            key.clear();
            key.push(b'x');
            key.extend_from_slice(ext.as_bytes());
            if let Some(off) = dict.get(&key) {
                total += u64::from(Cursor::count(post, off)?);
                offs.push(off);
            }
        }
        if want_dir {
            if let Some(off) = dict.get(b"d") {
                total += u64::from(Cursor::count(post, off)?);
                offs.push(off);
            }
        }
        match &best_ext {
            Some((prev, _)) if *prev <= total => {}
            _ => best_ext = Some((total, offs)),
        }
    }
    if let Some((cnt, offs)) = best_ext {
        ext_offs = offs;
        list.push((cnt, SideKind::Ext));
    }

    let time_ranges = if let Some(win) = filters.modified() {
        let ranges = match utc_window_to_raw(win, time_bias) {
            Some(raw) => [
                time_part_range(base, 0, base.header.tdemoted, raw),
                time_part_range(base, base.header.tdemoted, base.entries(), raw),
            ],
            None => [(0, 0), (0, 0)],
        };
        let cnt = u64::from(ranges[0].1 - ranges[0].0) + u64::from(ranges[1].1 - ranges[1].0);
        list.push((cnt, SideKind::Time));
        Some(ranges)
    } else {
        None
    };

    let size_range = if let Some(win) = filters.size() {
        let range = size_bin_range(base, win);
        let cnt = u64::from(range.1 - range.0);
        list.push((cnt, SideKind::Size));
        Some(range)
    } else {
        None
    };

    if only_in.active {
        list.push((only_in.base_count(base, tree), SideKind::Sub));
    }

    list.sort_by_key(|&(cnt, _)| cnt);
    Ok(Sides {
        list,
        ext_offs,
        time_ranges,
        size_range,
    })
}

/// Streams base entry ranks from `side` until `f(rank, tpos_opt)` returns `Ok(false)` or `Err`.
/// For `SideKind::Ext` and `SideKind::Time`, yields entries in exact `tpos` (time) order with
/// `Some(tpos)`.
pub(super) fn stream_side(
    base: &BaseView<'_>,
    tree: &Tree,
    sides: &Sides,
    only_in: &OnlyIn,
    side: SideKind,
    work: &mut SearchWork,
    mut f: impl FnMut(u32, Option<u32>, &mut SearchWork) -> Result<bool, QueryErr>,
) -> Result<bool, QueryErr> {
    match side {
        SideKind::Ext => {
            let post = base.post_bytes();
            let mut cursors: Vec<Cursor> = Vec::with_capacity(sides.ext_offs.len());
            let mut heap: BinaryHeap<Reverse<(u32, usize)>> =
                BinaryHeap::with_capacity(sides.ext_offs.len());
            for (idx, &off) in sides.ext_offs.iter().enumerate() {
                let mut cur = Cursor::open(post, off)?;
                if let Some(tpos) = cur.try_next(post)? {
                    work.postings += 1;
                    heap.push(Reverse((tpos, idx)));
                }
                cursors.push(cur);
            }
            let mut last_tpos: Option<u32> = None;
            while let Some(Reverse((tpos, idx))) = heap.pop() {
                if let Some(next) = cursors[idx].try_next(post)? {
                    work.postings += 1;
                    heap.push(Reverse((next, idx)));
                }
                if last_tpos == Some(tpos) {
                    continue;
                }
                last_tpos = Some(tpos);
                let rank = base.time_rank(tpos);
                work.side_read += 1;
                if !f(rank, Some(tpos), work)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        SideKind::Time => {
            if let Some(ranges) = sides.time_ranges {
                for (a, z) in ranges {
                    for tpos in a..z {
                        let rank = base.time_rank(tpos);
                        work.side_read += 1;
                        if !f(rank, Some(tpos), work)? {
                            return Ok(false);
                        }
                    }
                }
            }
            Ok(true)
        }
        SideKind::Size => {
            if let Some((a, z)) = sides.size_range {
                for at in a..z {
                    let rank = base.size_rank(at);
                    work.side_read += 1;
                    if !f(rank, None, work)? {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        }
        SideKind::Sub => {
            let mut stack: Vec<u32> = Vec::new();
            for &root_ord in &only_in.ordinals {
                stack.clear();
                stack.push(root_ord);
                while let Some(ord) = stack.pop() {
                    let answers = tree.state_of(ord) & ANSWERS != 0;
                    let items = base.items(ord);
                    for at in 0..items.len() / 4 {
                        let item = BaseView::item(items, at);
                        if item & SUB != 0 {
                            let child_ord = item & !SUB;
                            if tree.state_of(child_ord) & HERE != 0 {
                                stack.push(child_ord);
                            }
                        } else if answers {
                            work.side_read += 1;
                            if !f(item, None, work)? {
                                return Ok(false);
                            }
                        }
                    }
                }
            }
            Ok(true)
        }
    }
}
