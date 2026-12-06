//! `path:` strict-unit search routes and lazy predicate (SECTION-F13B 3.1, 3.2, 3.3, 3.4, 6.2).
//!
//! - No-name `path:` (3.1, 3.2): parent-first folder pass from `mount` (1 bit set without `\`,
//!   2 with `\`, counted inside `bounds.bit_sets`), exact `S1` and `heads` with hidden-subtree
//!   subtraction, 3.2 side/gather/`S2`/pass routing, and 6.2 slot-order change-list scan with
//!   slot facts first and a 64-folder 1 KB cache.
//! - Words + `path:` (3.3): [`LazyPathPred`] allocates `known` + `marked` (+ `headend` with `\`)
//!   inside `bounds.bit_sets`, climbs to the nearest known ancestor and fills downward, switching
//!   to the sequential pass once known folders pass 25% of all folders. Fragments beyond
//!   `bounds.bit_sets` are checked on the built settled path of surviving rows.

use std::cell::Cell;

use flashrail_match::derive::{pair_bit, sig_bit};
use flashrail_match::filters::Filters;

use super::super::base::{BaseView, SUB};
use super::super::index::{ForceRoute, SearchBounds};
use super::super::order;
use super::super::publish::{demoted_of, first_root, settled, settled_folder, Published, UnitView};
use super::super::records::{text, Kind};
use super::super::scan::{self, UNANCHORED};
use super::super::terms::Dict;
use super::super::tree::{ANSWERS, HERE};
use super::one::judging;
use super::sides::{count_sides, stream_side, to_utc, FastFacts, OnlyIn, SideKind};
use super::top::{PublishedPaths, RankKey, Top, TopEntry, TopItem};
use super::{QueryErr, SearchWork, UnitWork};
use crate::platform::Storage;

#[inline]
fn get_bit(words: &[u64], ord: u32) -> bool {
    let i = ord as usize;
    let w = i >> 6;
    w < words.len() && (words[w] & (1u64 << (i & 63))) != 0
}

#[inline]
fn set_bit(words: &mut [u64], ord: u32) {
    let i = ord as usize;
    let w = i >> 6;
    if w < words.len() {
        words[w] |= 1u64 << (i & 63);
    }
}

/// Signature of a separator-free lowercase `path:` fragment against `base.sig(rank)` (`(all, _, near)`).
#[derive(Clone, Copy, Debug)]
pub(super) struct FragSig {
    pub(super) chars: u64,
    pub(super) pairs: u64,
}

impl FragSig {
    pub(super) fn new(frag_lower: &str) -> Self {
        let mut chars = 0u64;
        let mut pairs = 0u64;
        let mut prev: Option<char> = None;
        for c in frag_lower.chars() {
            chars |= sig_bit(c);
            if let Some(p) = prev {
                pairs |= pair_bit(p, c);
            }
            prev = Some(c);
        }
        FragSig { chars, pairs }
    }

    #[inline]
    pub(super) fn passes(self, (all, _, near): (u64, u64, u64)) -> bool {
        (all & self.chars) == self.chars && (near & self.pairs) == self.pairs
    }
}

/// Allocation-free on ASCII, Unicode-exact on non-ASCII: whether `own.to_lowercase()` contains
/// already-lowercased `needle`.
#[inline]
pub(super) fn contains_lower(own: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if own.is_ascii() {
        if !needle.is_ascii() {
            return false;
        }
        let ob = own.as_bytes();
        let nb = needle.as_bytes();
        if nb.len() > ob.len() {
            return false;
        }
        if nb.len() == 1 {
            let want = nb[0];
            return ob.iter().any(|&b| b.to_ascii_lowercase() == want);
        }
        return ob.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb));
    }
    own.to_lowercase().contains(needle)
}

/// Allocation-free on ASCII, Unicode-exact on non-ASCII: whether `own.to_lowercase()` starts with
/// already-lowercased `needle`.
#[inline]
pub(super) fn starts_with_lower(own: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if own.is_ascii() {
        if !needle.is_ascii() {
            return false;
        }
        let ob = own.as_bytes();
        let nb = needle.as_bytes();
        return ob.len() >= nb.len() && ob[..nb.len()].eq_ignore_ascii_case(nb);
    }
    own.to_lowercase().starts_with(needle)
}

/// Allocation-free on ASCII, Unicode-exact on non-ASCII: whether `own.to_lowercase()` ends with
/// already-lowercased `needle`.
#[inline]
pub(super) fn ends_with_lower(own: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if own.is_ascii() {
        if !needle.is_ascii() {
            return false;
        }
        let ob = own.as_bytes();
        let nb = needle.as_bytes();
        return ob.len() >= nb.len() && ob[ob.len() - nb.len()..].eq_ignore_ascii_case(nb);
    }
    own.to_lowercase().ends_with(needle)
}

/// Allocation-free on ASCII, Unicode-exact on non-ASCII: whether `own.to_lowercase() == needle`.
#[inline]
pub(super) fn eq_lower(own: &str, needle: &str) -> bool {
    if own.is_ascii() {
        if !needle.is_ascii() {
            return false;
        }
        return own.as_bytes().eq_ignore_ascii_case(needle.as_bytes());
    }
    own.to_lowercase() == needle
}

/// Returns the folder's own name for `ord > 0` (empty string if missing/non-UTF-8).
#[inline]
fn folder_name<'a>(base: &'a BaseView<'a>, ord: u32) -> &'a str {
    base.folder_entry(ord)
        .and_then(|rank| text(base.entry(rank).name))
        .unwrap_or("")
}

/// Whether the settled path of base folder `ord` ends with `head` (already lowercased).
fn path_ends_with(base: &BaseView<'_>, mount_lower: &str, mut ord: u32, mut head: &str) -> bool {
    loop {
        if ord == 0 {
            return mount_lower.ends_with(head);
        }
        let own = folder_name(base, ord);
        let own_cow = if own.contains('/') {
            std::borrow::Cow::Owned(own.replace('/', "\\"))
        } else {
            std::borrow::Cow::Borrowed(own)
        };
        let own_s = own_cow.as_ref();
        match head.rsplit_once('\\') {
            Some((h, l)) => {
                if !eq_lower(own_s, l) {
                    return false;
                }
                let Some((par, _)) = base.folder_parent(ord) else {
                    return false;
                };
                ord = par;
                head = h;
            }
            None => return ends_with_lower(own_s, head),
        }
    }
}

/// Evaluates one folder `ord` for `(frag, head, head_tail, last, sig)` assuming its parent
/// (when `ord > 0`) is already marked in `marked` and `headend`.
#[allow(clippy::too_many_arguments)]
fn mark_one_folder(
    base: &BaseView<'_>,
    mount_lower: &str,
    ord: u32,
    par_ord: Option<u32>,
    own_rank: Option<u32>,
    frag: &str,
    head: Option<&str>,
    head_tail: &str,
    last: &str,
    sig: FragSig,
    marked: &mut [u64],
    headend: &mut [u64],
) {
    if ord == 0 {
        if mount_lower.contains(frag) {
            set_bit(marked, 0);
        }
        if let Some(h) = head {
            if mount_lower.ends_with(h) {
                set_bit(headend, 0);
            }
        }
        return;
    }
    let par_marked = par_ord.is_some_and(|p| get_bit(marked, p));
    if head.is_none() {
        if par_marked {
            set_bit(marked, ord);
            return;
        }
        let Some(rank) = own_rank else {
            return;
        };
        if !sig.passes(base.sig(rank)) {
            return;
        }
        let own = text(base.entry(rank).name).unwrap_or("");
        if contains_lower(own, frag) {
            set_bit(marked, ord);
        }
        return;
    }
    let own = own_rank
        .and_then(|rank| text(base.entry(rank).name))
        .unwrap_or("");
    let own_cow = if own.contains('/') {
        std::borrow::Cow::Owned(own.replace('/', "\\"))
    } else {
        std::borrow::Cow::Borrowed(own)
    };
    let own_s = own_cow.as_ref();
    if let Some(h) = head {
        if ends_with_lower(own_s, head_tail) && path_ends_with(base, mount_lower, ord, h) {
            set_bit(headend, ord);
        }
    }
    let yes = par_marked
        || (par_ord.is_some_and(|p| get_bit(headend, p)) && starts_with_lower(own_s, last));
    if yes {
        set_bit(marked, ord);
    }
}

/// Splits a normalized lowercase fragment into `(head, head_tail, last)`.
pub(super) fn split_frag(frag: &str) -> (Option<String>, String, String) {
    match frag.rsplit_once('\\') {
        Some((h, l)) => {
            let tail = h.rsplit_once('\\').map_or(h, |(_, t)| t).to_string();
            (Some(h.to_string()), tail, l.to_string())
        }
        None => (None, String::new(), String::new()),
    }
}

/// Checks whether a leaf entry's own `name` inside base folder `ord` satisfies one marked fragment,
/// falling back to the settled full path only for unusual whitespace-only or `/` names.
#[inline]
fn entry_matches_mark(
    marked: &[u64],
    headend: &[u64],
    has_head: bool,
    frag: &str,
    last: &str,
    ord: u32,
    name: &str,
    full_path_fn: impl FnOnce() -> String,
) -> bool {
    let trimmed = name.trim_end().trim_end_matches('\\');
    if trimmed.is_empty() || name.contains('/') {
        return settled(&full_path_fn()).contains(frag);
    }
    if get_bit(marked, ord) {
        return true;
    }
    if has_head {
        get_bit(headend, ord) && starts_with_lower(trimmed, last)
    } else {
        contains_lower(trimmed, frag)
    }
}

// -----------------------------------------------------------------------------
// SECTION-F13B 3.3: Lazy `path:` predicate for words + `path:` queries
// -----------------------------------------------------------------------------

struct LazyMark {
    frag: String,
    head: Option<String>,
    head_tail: String,
    last: String,
    sig: FragSig,
    known: Vec<u64>,
    marked: Vec<u64>,
    headend: Vec<u64>,
    known_count: u32,
    finished: bool,
    climb: Vec<u32>,
}

impl LazyMark {
    fn new(frag: &str, folders: u32) -> Self {
        let (head, head_tail, last) = split_frag(frag);
        let word_len = (folders as usize).div_ceil(64).max(1);
        let headend = if head.is_some() {
            vec![0u64; word_len]
        } else {
            Vec::new()
        };
        LazyMark {
            frag: frag.to_string(),
            head,
            head_tail,
            last,
            sig: FragSig::new(frag),
            known: vec![0u64; word_len],
            marked: vec![0u64; word_len],
            headend,
            known_count: 0,
            finished: folders == 0,
            climb: Vec::new(),
        }
    }

    /// Ensures folder `ord` is known (climbing to the nearest known ancestor and filling downward;
    /// switching to the sequential pass once known folders pass 25% of all folders).
    fn ensure_known(&mut self, base: &BaseView<'_>, mount_lower: &str, ord: u32, work: &mut SearchWork) {
        if self.finished || get_bit(&self.known, ord) {
            return;
        }
        self.climb.clear();
        let mut cur = ord;
        while !get_bit(&self.known, cur) {
            self.climb.push(cur);
            if cur == 0 {
                break;
            }
            let Some(rank) = base.folder_entry(cur) else {
                break;
            };
            cur = base.entry_folder(rank);
        }
        for i in (0..self.climb.len()).rev() {
            let o = self.climb[i];
            let own_rank = if o == 0 { None } else { base.folder_entry(o) };
            let par = own_rank.map(|r| base.entry_folder(r));
            work.folders += 1;
            set_bit(&mut self.known, o);
            self.known_count += 1;
            mark_one_folder(
                base,
                mount_lower,
                o,
                par,
                own_rank,
                &self.frag,
                self.head.as_deref(),
                &self.head_tail,
                &self.last,
                self.sig,
                &mut self.marked,
                &mut self.headend,
            );
        }
        let folders = base.folders();
        if !self.finished && self.known_count > folders / 4 {
            for o in 0..folders {
                if get_bit(&self.known, o) {
                    continue;
                }
                let own_rank = if o == 0 { None } else { base.folder_entry(o) };
                let par = own_rank.map(|r| base.entry_folder(r));
                work.folders += 1;
                set_bit(&mut self.known, o);
                self.known_count += 1;
                mark_one_folder(
                    base,
                    mount_lower,
                    o,
                    par,
                    own_rank,
                    &self.frag,
                    self.head.as_deref(),
                    &self.head_tail,
                    &self.last,
                    self.sig,
                    &mut self.marked,
                    &mut self.headend,
                );
            }
            self.finished = true;
        }
    }

    fn allows_base(
        &mut self,
        base: &BaseView<'_>,
        mount_lower: &str,
        ord: u32,
        sig: (u64, u64, u64),
        name: &str,
        work: &mut SearchWork,
        full_path_fn: impl FnOnce() -> String,
    ) -> bool {
        self.ensure_known(base, mount_lower, ord, work);
        if get_bit(&self.marked, ord) {
            let trimmed = name.trim_end().trim_end_matches('\\');
            if !trimmed.is_empty() && !name.contains('/') {
                return true;
            }
            return settled(&full_path_fn()).contains(self.frag.as_str());
        }
        if self.head.is_none() && !self.sig.passes(sig) {
            return false;
        }
        entry_matches_mark(
            &self.marked,
            &self.headend,
            self.head.is_some(),
            &self.frag,
            &self.last,
            ord,
            name,
            full_path_fn,
        )
    }
}

/// Lazy `path:` predicate shared by `one.rs` and `several.rs` for words + `path:` queries
/// (SECTION-F13B 3.3). Allocates zero memory when `filters.paths().is_empty()`.
pub struct LazyPathPred {
    mount_lower: String,
    marks: Vec<LazyMark>,
    extra: Vec<String>,
    all_frags: Vec<String>,
    sets_used: usize,
}

impl LazyPathPred {
    pub fn new(paths: &[String], mount: &str, folders: u32, max_bit_sets: usize) -> Self {
        if paths.is_empty() {
            return LazyPathPred {
                mount_lower: String::new(),
                marks: Vec::new(),
                extra: Vec::new(),
                all_frags: Vec::new(),
                sets_used: 0,
            };
        }
        let mount_lower = settled_folder(mount);
        let mut marks = Vec::new();
        let mut extra = Vec::new();
        let mut sets_used = 0usize;
        for frag in paths {
            let needed = if frag.contains('\\') { 3 } else { 2 };
            if sets_used + needed <= max_bit_sets {
                marks.push(LazyMark::new(frag, folders));
                sets_used += needed;
            } else {
                extra.push(frag.clone());
            }
        }
        LazyPathPred {
            mount_lower,
            marks,
            extra,
            all_frags: paths.to_vec(),
            sets_used,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.all_frags.is_empty()
    }

    #[inline]
    pub fn bit_sets_used(&self) -> usize {
        self.sets_used
    }

    #[inline]
    pub fn has_extra(&self) -> bool {
        !self.extra.is_empty()
    }

    /// Evaluates all bit-set-backed `path:` fragments lazily on a base candidate.
    pub fn allows_base_marked(
        &mut self,
        base: &BaseView<'_>,
        ord: u32,
        sig: (u64, u64, u64),
        name: &str,
        work: &mut SearchWork,
        mut full_path_fn: impl FnMut() -> String,
    ) -> bool {
        for m in &mut self.marks {
            if !m.allows_base(base, &self.mount_lower, ord, sig, name, work, || full_path_fn()) {
                return false;
            }
        }
        true
    }

    /// Checks any overflow fragments (past `bounds.bit_sets`) on the built displayed path.
    pub fn allows_extra_display(&self, display_path: &str) -> bool {
        if self.extra.is_empty() {
            return true;
        }
        let s = settled(display_path);
        self.extra.iter().all(|f| s.contains(f.as_str()))
    }

    /// Checks ALL fragments on a built displayed path (used for surviving change entries in
    /// words + `path:` queries).
    pub fn allows_all_display(&self, display_path: &str) -> bool {
        if self.all_frags.is_empty() {
            return true;
        }
        let s = settled(display_path);
        self.all_frags.iter().all(|f| s.contains(f.as_str()))
    }
}

// -----------------------------------------------------------------------------
// SECTION-F13B 3.1 & 3.2: No-name `path:` routes
// -----------------------------------------------------------------------------

struct PathMark {
    frag: String,
    head: Option<String>,
    last: String,
    sig: FragSig,
    marked: Vec<u64>,
    headend: Vec<u64>,
    s1: u64,
    heads: u64,
}

/// Runs the parent-first folder pass for one fragment, computing exact live `s1` and disjoint
/// live `heads` counts (subtracting hidden/non-answering subtrees via telescoping sum; § 3.1, 5.1).
#[allow(clippy::too_many_arguments)]
fn build_path_mark(
    base: &BaseView<'_>,
    unit: &UnitView,
    mount_lower: &str,
    frag: &str,
    bounds: SearchBounds,
    under: &Cell<Option<(u32, u64, u64)>>,
    stop: &mut dyn FnMut() -> bool,
    work: &mut SearchWork,
) -> Result<PathMark, QueryErr> {
    let folders = base.folders();
    let word_len = (folders as usize).div_ceil(64).max(1);
    let (head, head_tail, last) = split_frag(frag);
    let mut marked = vec![0u64; word_len];
    let mut headend = if head.is_some() {
        vec![0u64; word_len]
    } else {
        Vec::new()
    };
    let every = bounds.every.max(1);
    let mut tick = 0u32;
    let mut s1_acc = 0i64;
    let mut heads_acc = 0i64;

    let sig = FragSig::new(frag);
    for ord in 0..folders {
        tick = tick.wrapping_add(1);
        if tick >= every {
            tick = 0;
            if judging(under, || stop()) {
                return Err(QueryErr::Stopped);
            }
        }
        work.folders += 1;
        let own_rank = if ord == 0 {
            None
        } else {
            base.folder_entry(ord)
        };
        let par = own_rank.map(|r| base.entry_folder(r));
        mark_one_folder(
            base,
            mount_lower,
            ord,
            par,
            own_rank,
            frag,
            head.as_deref(),
            &head_tail,
            &last,
            sig,
            &mut marked,
            &mut headend,
        );
        let ans = unit.tree.state_of(ord) & ANSWERS != 0;
        let cur_m = get_bit(&marked, ord);
        let cur_a = cur_m && ans;
        let par_a = par.is_some_and(|p| get_bit(&marked, p) && (unit.tree.state_of(p) & ANSWERS != 0));
        if cur_a && !par_a {
            let (lo, hi) = base.sub(ord);
            s1_acc += i64::from(hi - lo);
        } else if !cur_a && par_a {
            let (lo, hi) = base.sub(ord);
            s1_acc -= i64::from(hi - lo);
        }
        if head.is_some() {
            if get_bit(&headend, ord) && !cur_m && ans {
                heads_acc += (base.items(ord).len() / 4) as i64;
            }
            if let Some(p) = par {
                if get_bit(&headend, p)
                    && !get_bit(&marked, p)
                    && (unit.tree.state_of(p) & ANSWERS != 0)
                {
                    // Subtract `ord`'s own `SUB` item in `items(p)`.
                    heads_acc -= 1;
                }
            }
        }
    }

    Ok(PathMark {
        frag: frag.to_string(),
        head,
        last,
        sig: FragSig::new(frag),
        marked,
        headend,
        s1: s1_acc.max(0) as u64,
        heads: heads_acc.max(0) as u64,
    })
}

/// 64-entry, 16-byte/slot (1 KB) change-folder cache for slot-order `path:` scans (§ 6.1, 6.2).
/// Stores NO path strings: caches `marked_mask` (up to 16 fragments), `headend_mask` (up to 16
/// fragments), `only_in`, `demoted`, and `root_at_folder`.
#[derive(Clone, Copy)]
struct PathSlotFolder {
    key: u64,
    marked: u16,
    headend: u16,
    /// bit 0: only_in_ok
    flags: u8,
    _pad: [u8; 3],
}

impl PathSlotFolder {
    const EMPTY: Self = PathSlotFolder {
        key: u64::MAX,
        marked: 0,
        headend: 0,
        flags: 0,
        _pad: [0; 3],
    };
}

const FLAG_ONLY_IN: u8 = 1;

struct PathFolderCache {
    entries: [PathSlotFolder; 64],
    last: PathSlotFolder,
    buf: String,
}

impl PathFolderCache {
    fn new() -> Self {
        PathFolderCache {
            entries: [PathSlotFolder::EMPTY; 64],
            last: PathSlotFolder::EMPTY,
            buf: String::with_capacity(256),
        }
    }

    #[inline]
    fn slot_idx(folder: u64) -> usize {
        ((folder.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 58) as usize
    }

    #[allow(clippy::too_many_arguments)]
    fn lookup(
        &mut self,
        folder: u64,
        unit: &UnitView,
        base: &BaseView<'_>,
        only_in: &OnlyIn,
        marks: &[PathMark],
        frags: &[(String, Option<String>, String, FragSig)],
    ) -> PathSlotFolder {
        if self.last.key == folder {
            return self.last;
        }
        let idx = Self::slot_idx(folder);
        if self.entries[idx].key == folder {
            self.last = self.entries[idx];
            return self.last;
        }

        // Fast path for strict `HERE` base folders when every cached fragment (< 16) is already in
        // `marks` and `only_in` is inactive: zero tree climbs, zero String builds!
        let cached_n = frags.len().min(16);
        if !only_in.active && marks.len() >= cached_n {
            if let Some(ord) = base.ordinal(folder) {
                if unit.tree.state_of(ord) & HERE != 0 {
                    let mut marked = 0u16;
                    let mut headend = 0u16;
                    for (i, m) in marks.iter().take(cached_n).enumerate() {
                        if get_bit(&m.marked, ord) {
                            marked |= 1u16 << i;
                        }
                        if m.head.is_some() && get_bit(&m.headend, ord) {
                            headend |= 1u16 << i;
                        }
                    }
                    let entry = PathSlotFolder {
                        key: folder,
                        marked,
                        headend,
                        flags: FLAG_ONLY_IN,
                        _pad: [0; 3],
                    };
                    self.entries[idx] = entry;
                    self.last = entry;
                    return entry;
                }
            }
        }

        // Slow path: new/moved folder, `only_in` active, or > bit_sets fragments.
        self.buf.clear();
        let mut parts: Vec<Vec<u8>> = Vec::new();
        let mut cur = folder;
        while cur != unit.tree.root && cur != 0 {
            let Some((parent, name)) = unit.tree.place_of(base, cur) else {
                break;
            };
            parts.push(name);
            cur = parent;
        }
        self.buf.push_str(&unit.mount);
        for part in parts.iter().rev() {
            self.buf.push('\\');
            self.buf.push_str(&String::from_utf8_lossy(part));
        }
        let s = settled_folder(&self.buf);
        let only_in_ok = !only_in.active || only_in.contains_folder_path(&s);
        let flags = if only_in_ok { FLAG_ONLY_IN } else { 0 };

        let mut marked = 0u16;
        let mut headend = 0u16;
        for (i, (frag, head, _, _)) in frags.iter().take(16).enumerate() {
            if s.contains(frag.as_str()) {
                marked |= 1u16 << i;
            }
            if head.as_deref().is_some_and(|h| s.ends_with(h)) {
                headend |= 1u16 << i;
            }
        }
        let entry = PathSlotFolder {
            key: folder,
            marked,
            headend,
            flags,
            _pad: [0; 3],
        };
        self.entries[idx] = entry;
        self.last = entry;
        entry
    }
}

struct PathRun<'a> {
    value: &'a Published,
    unit: &'a UnitView,
    base: BaseView<'a>,
    list_bytes: &'a [u8],
    slots: &'a [u8],
    paths: &'a PublishedPaths<'a>,
    filters: &'a Filters,
    fast_facts: FastFacts,
    only_in: &'a OnlyIn,
    newest: bool,
    bounds: SearchBounds,
    under: &'a Cell<Option<(u32, u64, u64)>>,
    stop: &'a mut dyn FnMut() -> bool,
    work: &'a mut SearchWork,
    unit_work: UnitWork,
    stop_tick: u32,
    marks: Vec<PathMark>,
    extra_frags: Vec<String>,
    drive: usize,
}

impl<'a> PathRun<'a> {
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

    #[inline]
    fn offer_base(
        &mut self,
        rank: u32,
        skip_mark: Option<usize>,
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
        let ord = e.folder;
        let paths = self.paths;
        let unit_id = self.unit.unit;
        let base = self.base;
        for (i, m) in self.marks.iter().enumerate() {
            if skip_mark == Some(i) {
                continue;
            }
            if !entry_matches_mark(
                &m.marked,
                &m.headend,
                m.head.is_some(),
                &m.frag,
                &m.last,
                ord,
                name,
                || paths.base_path(unit_id, &base, rank),
            ) {
                return;
            }
        }
        let demoted = e.demoted();
        let utc_time = to_utc(e.time, self.unit.time_bias);
        let (metric, word) = if self.newest {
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
        if top.beaten_in_strict_unit(self.unit.unit, key, true, word) {
            return;
        }
        if !self.extra_frags.is_empty() {
            let full = settled(&self.paths.base_path(self.unit.unit, &self.base, rank));
            if !self.extra_frags.iter().all(|f| full.contains(f.as_str())) {
                return;
            }
        }
        self.work.filter_passes += 1;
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

    /// Gathers `S1`: direct children of answering `marked` folders of the driver fragment.
    fn run_gather(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let base = self.base;
        let folders = base.folders();
        let word_len = self.marks[self.drive].marked.len();
        for wi in 0..word_len {
            let mut bits = self.marks[self.drive].marked[wi];
            while bits != 0 {
                let ord = (wi as u32) * 64 + bits.trailing_zeros();
                bits &= bits - 1;
                if ord >= folders {
                    return Ok(());
                }
                if self.unit.tree.state_of(ord) & ANSWERS == 0 {
                    continue;
                }
                let items = base.items(ord);
                for at in 0..items.len() / 4 {
                    let item = BaseView::item(items, at);
                    if item & SUB != 0 {
                        continue;
                    }
                    self.check_stop()?;
                    self.work.base_read += 1;
                    self.unit_work.base_read += 1;
                    self.offer_base(item, Some(self.drive), None, top);
                }
            }
        }
        Ok(())
    }

    /// Scans `headend` folders that are NOT already `marked` (disjoint from `S1`), linearly checking
    /// `starts_with_lower(name, last)`.
    fn run_heads(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let base = self.base;
        let folders = base.folders();
        let word_len = self.marks[self.drive].headend.len();
        for wi in 0..word_len {
            let mut bits =
                self.marks[self.drive].headend[wi] & !self.marks[self.drive].marked[wi];
            while bits != 0 {
                let ord = (wi as u32) * 64 + bits.trailing_zeros();
                bits &= bits - 1;
                if ord >= folders {
                    return Ok(());
                }
                if self.unit.tree.state_of(ord) & ANSWERS == 0 {
                    continue;
                }
                let items = base.items(ord);
                for at in 0..items.len() / 4 {
                    let item = BaseView::item(items, at);
                    if item & SUB != 0 {
                        continue;
                    }
                    self.check_stop()?;
                    self.work.base_read += 1;
                    self.unit_work.base_read += 1;
                    let e = base.entry(item);
                    let Some(name) = text(e.name) else {
                        continue;
                    };
                    let trimmed = name.trim_end().trim_end_matches('\\');
                    let ok = if trimmed.is_empty() || name.contains('/') {
                        let full = self.paths.base_path(self.unit.unit, &base, item);
                        settled(&full).contains(self.marks[self.drive].frag.as_str())
                    } else {
                        starts_with_lower(trimmed, &self.marks[self.drive].last)
                    };
                    if ok {
                        self.offer_base(item, Some(self.drive), None, top);
                    }
                }
            }
        }
        Ok(())
    }

    /// Runs `S2` (entries outside `marked` whose own name completes the driver fragment).
    fn run_s2(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let sep = self.marks[self.drive].head.is_some();
        let sig = self.marks[self.drive].sig;
        let entries = self.base.entries();
        let every = self.bounds.every.max(1);

        if !self.newest {
            // Length order: iterate 512 buckets so early stop needs zero `nodes.bin` reads!
            for bucket in 0..512usize {
                let b_demoted = bucket >= 256;
                let b_len = (bucket & 255) as u32;
                let b_key = RankKey {
                    class: None,
                    demoted: b_demoted,
                    ext_miss: false,
                    metric: b_len,
                };
                if top.beaten_by_key(b_key) {
                    break;
                }
                let from = self.base.bucket_start(bucket);
                let to = self.base.bucket_start(bucket + 1);
                let mut rank = from;
                while rank < to {
                    let chunk_end = rank.saturating_add(every).min(to);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while rank < chunk_end {
                        if b_len < 255 {
                            let word = (u32::from(b_demoted) << 31) | rank;
                            if top.beaten_in_strict_unit(self.unit.unit, b_key, true, word) {
                                return Ok(());
                            }
                        }
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        if !sep {
                            self.work.sig_tests += 1;
                            if sig.passes(self.base.sig(rank)) {
                                self.work.s2_sig_passes += 1;
                                let fo = self.base.entry_folder(rank);
                                if !get_bit(&self.marks[self.drive].marked, fo) {
                                    let e = self.base.entry(rank);
                                    if let Some(name) = text(e.name) {
                                        let trimmed = name.trim_end().trim_end_matches('\\');
                                        let ok = if trimmed.is_empty() || name.contains('/') {
                                            let full = self.paths.base_path(
                                                self.unit.unit,
                                                &self.base,
                                                rank,
                                            );
                                            settled(&full)
                                                .contains(self.marks[self.drive].frag.as_str())
                                        } else {
                                            contains_lower(trimmed, &self.marks[self.drive].frag)
                                        };
                                        if ok {
                                            self.offer_base(rank, Some(self.drive), None, top);
                                        }
                                    }
                                }
                            }
                        } else {
                            let fo = self.base.entry_folder(rank);
                            if !get_bit(&self.marks[self.drive].marked, fo)
                                && get_bit(&self.marks[self.drive].headend, fo)
                            {
                                self.work.s2_sig_passes += 1;
                                let e = self.base.entry(rank);
                                if let Some(name) = text(e.name) {
                                    let trimmed = name.trim_end().trim_end_matches('\\');
                                    let ok = if trimmed.is_empty() || name.contains('/') {
                                        let full = self.paths.base_path(
                                            self.unit.unit,
                                            &self.base,
                                            rank,
                                        );
                                        settled(&full)
                                            .contains(self.marks[self.drive].frag.as_str())
                                    } else {
                                        starts_with_lower(trimmed, &self.marks[self.drive].last)
                                    };
                                    if ok {
                                        self.offer_base(rank, Some(self.drive), None, top);
                                    }
                                }
                            }
                        }
                        rank += 1;
                    }
                }
            }
            return Ok(());
        }

        // Newest-first `S2` (§ 3.2 row 2):
        // Without separator, scan rank order sequentially (sig.bin sequential prefetch!).
        // With separator (heads > eighth), scan time order so we can stop early on worst time!
        if !sep {
            let mut rank = 0u32;
            while rank < entries {
                let chunk_end = rank.saturating_add(every).min(entries);
                if judging(self.under, || (self.stop)()) {
                    return Err(QueryErr::Stopped);
                }
                while rank < chunk_end {
                    self.work.base_read += 1;
                    self.work.pass_entries += 1;
                    self.unit_work.base_read += 1;
                    self.work.sig_tests += 1;
                    if sig.passes(self.base.sig(rank)) {
                        self.work.s2_sig_passes += 1;
                        let fo = self.base.entry_folder(rank);
                        if !get_bit(&self.marks[self.drive].marked, fo) {
                            let e = self.base.entry(rank);
                            if let Some(name) = text(e.name) {
                                let trimmed = name.trim_end().trim_end_matches('\\');
                                let ok = if trimmed.is_empty() || name.contains('/') {
                                    let full =
                                        self.paths.base_path(self.unit.unit, &self.base, rank);
                                    settled(&full).contains(self.marks[self.drive].frag.as_str())
                                } else {
                                    contains_lower(trimmed, &self.marks[self.drive].frag)
                                };
                                if ok {
                                    self.offer_base(rank, Some(self.drive), None, top);
                                }
                            }
                        }
                    }
                    rank += 1;
                }
            }
        } else {
            let tdem = self.base.header.tdemoted;
            for (part_demoted, start, end) in [(false, 0u32, tdem), (true, tdem, entries)] {
                if part_demoted
                    && top.beaten_by_key(RankKey {
                        class: None,
                        demoted: true,
                        ext_miss: false,
                        metric: 0,
                    })
                {
                    break;
                }
                let mut tpos = start;
                while tpos < end {
                    let chunk_end = tpos.saturating_add(every).min(end);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while tpos < chunk_end {
                        let rank = self.base.time_rank(tpos);
                        if top.is_full() {
                            let utc_time = to_utc(self.base.entry(rank).time, self.unit.time_bias);
                            let key = RankKey {
                                class: None,
                                demoted: part_demoted,
                                ext_miss: false,
                                metric: u32::MAX - utc_time,
                            };
                            let word = (u32::from(part_demoted) << 31) | tpos;
                            if top.beaten_in_strict_unit(self.unit.unit, key, true, word) {
                                return Ok(());
                            }
                        }
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        let fo = self.base.entry_folder(rank);
                        if !get_bit(&self.marks[self.drive].marked, fo)
                            && get_bit(&self.marks[self.drive].headend, fo)
                        {
                            self.work.s2_sig_passes += 1;
                            let e = self.base.entry(rank);
                            if let Some(name) = text(e.name) {
                                let trimmed = name.trim_end().trim_end_matches('\\');
                                let ok = if trimmed.is_empty() || name.contains('/') {
                                    let full =
                                        self.paths.base_path(self.unit.unit, &self.base, rank);
                                    settled(&full).contains(self.marks[self.drive].frag.as_str())
                                } else {
                                    starts_with_lower(trimmed, &self.marks[self.drive].last)
                                };
                                if ok {
                                    self.offer_base(rank, Some(self.drive), Some(tpos), top);
                                }
                            }
                        }
                        tpos += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// Runs the full pass with both tests (marked folder bit OR name match) in query order.
    fn run_both(&mut self, skip_headend: bool, top: &mut Top) -> Result<(), QueryErr> {
        let has_marks = !self.marks.is_empty();
        let sep = has_marks && self.marks[self.drive].head.is_some();
        let sig = if has_marks {
            self.marks[self.drive].sig
        } else {
            FragSig { chars: 0, pairs: 0 }
        };
        let entries = self.base.entries();
        let every = self.bounds.every.max(1);

        if !self.newest {
            for bucket in 0..512usize {
                let b_demoted = bucket >= 256;
                let b_len = (bucket & 255) as u32;
                let b_key = RankKey {
                    class: None,
                    demoted: b_demoted,
                    ext_miss: false,
                    metric: b_len,
                };
                if top.beaten_by_key(b_key) {
                    break;
                }
                let from = self.base.bucket_start(bucket);
                let to = self.base.bucket_start(bucket + 1);
                let mut rank = from;
                while rank < to {
                    let chunk_end = rank.saturating_add(every).min(to);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while rank < chunk_end {
                        if b_len < 255 {
                            let word = (u32::from(b_demoted) << 31) | rank;
                            if top.beaten_in_strict_unit(self.unit.unit, b_key, true, word) {
                                return Ok(());
                            }
                        }
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        if !has_marks {
                            self.offer_base(rank, None, None, top);
                        } else {
                            let fo = self.base.entry_folder(rank);
                            let in_m = get_bit(&self.marks[self.drive].marked, fo);
                            if in_m {
                                self.offer_base(rank, Some(self.drive), None, top);
                            } else if !sep {
                                self.work.sig_tests += 1;
                                if sig.passes(self.base.sig(rank)) {
                                    let e = self.base.entry(rank);
                                    if let Some(name) = text(e.name) {
                                        let trimmed = name.trim_end().trim_end_matches('\\');
                                        let ok = if trimmed.is_empty() || name.contains('/') {
                                            let full = self.paths.base_path(
                                                self.unit.unit,
                                                &self.base,
                                                rank,
                                            );
                                            settled(&full)
                                                .contains(self.marks[self.drive].frag.as_str())
                                        } else {
                                            contains_lower(trimmed, &self.marks[self.drive].frag)
                                        };
                                        if ok {
                                            self.offer_base(rank, Some(self.drive), None, top);
                                        }
                                    }
                                }
                            } else if !skip_headend && get_bit(&self.marks[self.drive].headend, fo)
                            {
                                let e = self.base.entry(rank);
                                if let Some(name) = text(e.name) {
                                    let trimmed = name.trim_end().trim_end_matches('\\');
                                    let ok = if trimmed.is_empty() || name.contains('/') {
                                        let full = self.paths.base_path(
                                            self.unit.unit,
                                            &self.base,
                                            rank,
                                        );
                                        settled(&full)
                                            .contains(self.marks[self.drive].frag.as_str())
                                    } else {
                                        starts_with_lower(trimmed, &self.marks[self.drive].last)
                                    };
                                    if ok {
                                        self.offer_base(rank, Some(self.drive), None, top);
                                    }
                                }
                            }
                        }
                        rank += 1;
                    }
                }
            }
            return Ok(());
        }

        // Newest-first pass in `time.bin` order with early stop on worst time.
        let tdem = self.base.header.tdemoted;
        for (part_demoted, start, end) in [(false, 0u32, tdem), (true, tdem, entries)] {
            if part_demoted
                && top.beaten_by_key(RankKey {
                    class: None,
                    demoted: true,
                    ext_miss: false,
                    metric: 0,
                })
            {
                break;
            }
            let mut tpos = start;
            while tpos < end {
                let chunk_end = tpos.saturating_add(every).min(end);
                if judging(self.under, || (self.stop)()) {
                    return Err(QueryErr::Stopped);
                }
                while tpos < chunk_end {
                    let rank = self.base.time_rank(tpos);
                    if top.is_full() {
                        let utc_time = to_utc(self.base.entry(rank).time, self.unit.time_bias);
                        let key = RankKey {
                            class: None,
                            demoted: part_demoted,
                            ext_miss: false,
                            metric: u32::MAX - utc_time,
                        };
                        let word = (u32::from(part_demoted) << 31) | tpos;
                        if top.beaten_in_strict_unit(self.unit.unit, key, true, word) {
                            return Ok(());
                        }
                    }
                    self.work.base_read += 1;
                    self.work.pass_entries += 1;
                    self.unit_work.base_read += 1;
                    if !has_marks {
                        self.offer_base(rank, None, Some(tpos), top);
                    } else {
                        let fo = self.base.entry_folder(rank);
                        let in_m = get_bit(&self.marks[self.drive].marked, fo);
                        if in_m {
                            self.offer_base(rank, Some(self.drive), Some(tpos), top);
                        } else if !sep {
                            self.work.sig_tests += 1;
                            if sig.passes(self.base.sig(rank)) {
                                let e = self.base.entry(rank);
                                if let Some(name) = text(e.name) {
                                    let trimmed = name.trim_end().trim_end_matches('\\');
                                    let ok = if trimmed.is_empty() || name.contains('/') {
                                        let full = self.paths.base_path(
                                            self.unit.unit,
                                            &self.base,
                                            rank,
                                        );
                                        settled(&full)
                                            .contains(self.marks[self.drive].frag.as_str())
                                    } else {
                                        contains_lower(trimmed, &self.marks[self.drive].frag)
                                    };
                                    if ok {
                                        self.offer_base(rank, Some(self.drive), Some(tpos), top);
                                    }
                                }
                            }
                        } else if !skip_headend && get_bit(&self.marks[self.drive].headend, fo) {
                            let e = self.base.entry(rank);
                            if let Some(name) = text(e.name) {
                                let trimmed = name.trim_end().trim_end_matches('\\');
                                let ok = if trimmed.is_empty() || name.contains('/') {
                                    let full =
                                        self.paths.base_path(self.unit.unit, &self.base, rank);
                                    settled(&full).contains(self.marks[self.drive].frag.as_str())
                                } else {
                                    starts_with_lower(trimmed, &self.marks[self.drive].last)
                                };
                                if ok {
                                    self.offer_base(rank, Some(self.drive), Some(tpos), top);
                                }
                            }
                        }
                    }
                    tpos += 1;
                }
            }
        }
        Ok(())
    }

    /// Reads the unit's change list whole in **slot order** with slot facts first and a 64-folder
    /// 1 KB cache (SECTION-F13B 6.1, 6.2).
    fn scan_changes_slot_order(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let total_slots = self.slots.len() / 68;
        if total_slots == 0 {
            return Ok(());
        }
        let frags: Vec<(String, Option<String>, String, FragSig)> = self
            .filters
            .paths()
            .iter()
            .map(|f| {
                let (h, _, l) = split_frag(f);
                let sig = FragSig::new(f);
                (f.clone(), h, l, sig)
            })
            .collect();
        let cached_count = frags.len().min(16);
        let all_cached_mask: u16 = if cached_count == 16 {
            u16::MAX
        } else {
            (1u16 << cached_count) - 1
        };
        let mut fcache = PathFolderCache::new();
        let mut unit_changes = 0u64;
        let every = self.bounds.every.max(1);
        let mut tick = 0u32;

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

            // 6.2: slot's own facts FIRST (kib, time, xh)!
            let kib_slot = u32::from_le_bytes(sl[48..52].try_into().expect("four"));
            let raw_time = u32::from_le_bytes(sl[52..56].try_into().expect("four"));
            let xh = u32::from_le_bytes(sl[56..60].try_into().expect("four"));
            if self.fast_facts.has_any && !self.fast_facts.slot_allows(kib_slot, raw_time, xh) {
                continue;
            }

            let utc_time = to_utc(raw_time, self.unit.time_bias);
            // Quick newest-first bound before touching folder cache or decoding entry.
            if self.newest
                && top.beaten_by_key(RankKey {
                    class: None,
                    demoted: false,
                    ext_miss: false,
                    metric: u32::MAX - utc_time,
                })
            {
                continue;
            }

            let folder = u64::from_le_bytes(sl[28..36].try_into().expect("eight"));
            let fc = fcache.lookup(folder, self.unit, &self.base, self.only_in, &self.marks, &frags);
            if fc.flags & FLAG_ONLY_IN == 0 {
                continue;
            }

            // If any cached fragment did not match the folder path, pre-filter using `headend`
            // (for separator fragments) and the slot's 24-byte signature `sl[0..24]` (for
            // separator-free fragments) BEFORE decoding `list.bin`!
            let missing = all_cached_mask & !fc.marked;
            if missing != 0 {
                let mut rejected = false;
                let mut slot_sig: Option<(u64, u64, u64)> = None;
                let mut m = missing;
                while m != 0 {
                    let i = m.trailing_zeros() as usize;
                    m &= m - 1;
                    if frags[i].1.is_some() {
                        if (fc.headend >> i) & 1 == 0 {
                            rejected = true;
                            break;
                        }
                    } else {
                        let sig = *slot_sig.get_or_insert_with(|| {
                            (
                                u64::from_le_bytes(sl[0..8].try_into().expect("eight")),
                                u64::from_le_bytes(sl[8..16].try_into().expect("eight")),
                                u64::from_le_bytes(sl[16..24].try_into().expect("eight")),
                            )
                        });
                        if !frags[i].3.passes(sig) {
                            rejected = true;
                            break;
                        }
                    }
                }
                if rejected {
                    continue;
                }
            }

            let item = u32::from_le_bytes(sl[44..48].try_into().expect("four"));
            let Some(entry) = scan::entry_at(self.list_bytes, &self.base, record, item) else {
                return Err(QueryErr::Corrupt);
            };
            let Some(name) = text(entry.name) else {
                continue;
            };
            let is_dir = matches!(entry.kind, Kind::Folder | Kind::Partial);
            let kib = if entry.kind == Kind::File { entry.kib } else { 0 };
            if self.fast_facts.has_any {
                let ok = judging(self.under, || {
                    self.fast_facts
                        .allows(self.filters, is_dir, kib, entry.time, xh, name)
                });
                if !ok {
                    continue;
                }
            }

            // Check remaining cached fragments on the entry's own name.
            if missing != 0 {
                let trimmed = name.trim_end().trim_end_matches('\\');
                if trimmed.is_empty() || name.contains('/') {
                    let Some((full, _, _, _)) = self.paths.change_path(self.unit.unit, s) else {
                        return Err(QueryErr::Corrupt);
                    };
                    let sp = settled(&full);
                    if !frags.iter().all(|(f, _, _, _)| sp.contains(f.as_str())) {
                        continue;
                    }
                } else {
                    let mut m = missing;
                    let mut ok = true;
                    while m != 0 {
                        let i = m.trailing_zeros() as usize;
                        m &= m - 1;
                        let (ref frag, ref head, ref last, _) = frags[i];
                        let hit = if head.is_some() {
                            starts_with_lower(trimmed, last)
                        } else {
                            contains_lower(trimmed, frag)
                        };
                        if !hit {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        continue;
                    }
                }
            }

            // Check any fragments past 16 on the full settled path.
            if frags.len() > 16 {
                let Some((full, _, _, _)) = self.paths.change_path(self.unit.unit, s) else {
                    return Err(QueryErr::Corrupt);
                };
                let sp = settled(&full);
                if !frags[16..].iter().all(|(f, _, _, _)| sp.contains(f.as_str())) {
                    continue;
                }
            }

            let (rank_word, time_word) = scan::slot_words(sl);
            let active_word = if self.newest { time_word } else { rank_word };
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
            let metric = if self.newest {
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
            self.work.filter_passes += 1;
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
}

/// Runs a strict-unit no-name `path:` search (SECTION-F13B 3.1, 3.2, 6.2).
#[allow(clippy::too_many_arguments)]
pub(super) fn search_strict_path(
    value: &Published,
    unit: &UnitView,
    store: &dyn Storage,
    slots: &[u8],
    paths: &PublishedPaths<'_>,
    filters: &Filters,
    only_in_raw: &[String],
    bounds: SearchBounds,
    under: &Cell<Option<(u32, u64, u64)>>,
    stop: &mut dyn FnMut() -> bool,
    top: &mut Top,
    work: &mut SearchWork,
) -> Result<(), QueryErr> {
    let base = unit.base.view(store)?;
    let list_bytes = match unit.list {
        Some(map) => store.mapped(map)?,
        None => &[],
    };
    let fast_facts = FastFacts::new(filters, unit.time_bias);
    if fast_facts.impossible {
        return Ok(());
    }
    let newest = filters.sorts_newest_first();
    let only_in = OnlyIn::resolve(only_in_raw, &unit.mount, &base, &unit.tree);
    let mount_lower = settled_folder(&unit.mount);

    let skip_base =
        base.entries() == 0 || (only_in.active && only_in.intervals.is_empty());

    // Allocate folder bit sets up to `bounds.bit_sets` (8 in FULL); overflow fragments are tested
    // on the built path of accepted rows (§ 3.2).
    let mut marks: Vec<PathMark> = Vec::new();
    let mut extra_frags: Vec<String> = Vec::new();
    if !skip_base {
        let mut used_sets = 0usize;
        let max_sets = bounds.bit_sets as usize;
        for frag in filters.paths() {
            let needed = if frag.contains('\\') { 2 } else { 1 };
            if used_sets + needed <= max_sets {
                let m = build_path_mark(
                    &base,
                    unit,
                    &mount_lower,
                    frag,
                    bounds,
                    under,
                    stop,
                    work,
                )?;
                used_sets += needed;
                marks.push(m);
            } else {
                extra_frags.push(frag.clone());
            }
        }
    }

    let drive = marks
        .iter()
        .enumerate()
        .min_by_key(|(_, m)| m.s1)
        .map_or(0, |(i, _)| i);

    let mut run = PathRun {
        value,
        unit,
        base,
        list_bytes,
        slots,
        paths,
        filters,
        fast_facts,
        only_in: &only_in,
        newest,
        bounds,
        under,
        stop,
        work,
        unit_work: UnitWork::default(),
        stop_tick: 0,
        marks,
        extra_frags,
        drive,
    };

    // Always read change list in slot order (fast, populates heap before base pass!).
    run.scan_changes_slot_order(top)?;

    if !skip_base {
        let n = u64::from(base.entries());
        let share = u64::from(bounds.route_share.max(1));
        let eighth = n / share;

        if bounds.force == ForceRoute::Pass || run.marks.is_empty() {
            run.unit_work.ran_pass_or_side = true;
            run.run_both(false, top)?;
        } else {
            let dict = Dict::open(base.terms_bytes(), base.header.terms)?;
            let sides = count_sides(&base, &unit.tree, &dict, filters, unit.time_bias, &only_in)?;
            let s1 = run.marks[run.drive].s1;
            let heads = run.marks[run.drive].heads;
            let sep = run.marks[run.drive].head.is_some();
            let small = sides.list.first().copied();
            let ordered = |s: SideKind| newest && matches!(s, SideKind::Ext | SideKind::Time);

            let force_routes = bounds.force == ForceRoute::Routes;

            // § 3.2 row 1: smallest other side c * share <= entries (or forced routes when c <= s1)
            let take_small_side = match small {
                Some((c, _)) if c.saturating_mul(share) <= n => true,
                Some((c, _)) if force_routes && c <= s1 => true,
                _ => false,
            };

            if take_small_side {
                let (_, s) = small.expect("some");
                run.unit_work.ran_pass_or_side = true;
                let is_ordered = ordered(s);
                let mut dummy_work = SearchWork::default();
                let tree = &unit.tree;
                stream_side(&base, tree, &sides, &only_in, s, &mut dummy_work, |rank, tpos_opt, _| {
                    run.check_stop()?;
                    run.work.base_read += 1;
                    run.unit_work.base_read += 1;
                    if is_ordered && top.is_full() {
                        if let Some(tpos) = tpos_opt {
                            let e = base.entry(rank);
                            let utc_time = to_utc(e.time, unit.time_bias);
                            let demoted = e.demoted();
                            let key = RankKey {
                                class: None,
                                demoted,
                                ext_miss: false,
                                metric: u32::MAX - utc_time,
                            };
                            let word = (u32::from(demoted) << 31) | tpos;
                            if top.beaten_in_strict_unit(unit.unit, key, true, word) {
                                return Ok(false);
                            }
                        }
                    }
                    run.offer_base(rank, None, tpos_opt, top);
                    Ok(true)
                })?;
                run.work.postings += dummy_work.postings;
                run.work.side_read += dummy_work.side_read;
            } else if s1 <= eighth || force_routes {
                // § 3.1 / § 3.2 row 2: gather S1, then heads (if sep & heads <= eighth) else S2.
                if sep && heads <= eighth {
                    // Disjoint S1 + heads: total <= entries!
                    run.unit_work.ran_pass_or_side = true;
                    run.run_gather(top)?;
                    run.run_heads(top)?;
                } else {
                    run.unit_work.ran_stage_before_pass = true;
                    run.unit_work.ran_pass_or_side = true;
                    run.run_gather(top)?;
                    run.run_s2(top)?;
                }
            } else if let Some(&(_, ord_side)) = sides.list.iter().find(|&&(_, s)| ordered(s)) {
                // § 3.2 row 3: ordered side with budget `eighth`, then `both` pass if unfinished.
                let mut read_budget = 0u64;
                let mut hit_budget = false;
                let mut dummy_work = SearchWork::default();
                let tree = &unit.tree;
                stream_side(
                    &base,
                    tree,
                    &sides,
                    &only_in,
                    ord_side,
                    &mut dummy_work,
                    |rank, tpos_opt, _| {
                        if read_budget >= eighth {
                            hit_budget = true;
                            return Ok(false);
                        }
                        run.check_stop()?;
                        read_budget += 1;
                        run.work.base_read += 1;
                        run.unit_work.base_read += 1;
                        if top.is_full() {
                            if let Some(tpos) = tpos_opt {
                                let e = base.entry(rank);
                                let utc_time = to_utc(e.time, unit.time_bias);
                                let demoted = e.demoted();
                                let key = RankKey {
                                    class: None,
                                    demoted,
                                    ext_miss: false,
                                    metric: u32::MAX - utc_time,
                                };
                                let word = (u32::from(demoted) << 31) | tpos;
                                if top.beaten_in_strict_unit(unit.unit, key, true, word) {
                                    return Ok(false);
                                }
                            }
                        }
                        run.offer_base(rank, None, tpos_opt, top);
                        Ok(true)
                    },
                )?;
                run.work.postings += dummy_work.postings;
                run.work.side_read += dummy_work.side_read;
                run.unit_work.ran_pass_or_side = true;
                if hit_budget {
                    run.unit_work.ran_stage_before_pass = true;
                    run.run_both(false, top)?;
                }
            } else {
                // § 3.1 / § 3.2 row 3 (no ordered side): heads if sep & heads <= eighth, then both.
                run.unit_work.ran_pass_or_side = true;
                let ran_heads = sep && heads <= eighth;
                if ran_heads {
                    run.unit_work.ran_stage_before_pass = true;
                    run.run_heads(top)?;
                }
                run.run_both(ran_heads, top)?;
            }
        }
    }

    if bounds.force == ForceRoute::None {
        run.unit_work.assert_bound(base.entries(), bounds);
    }
    Ok(())
}
