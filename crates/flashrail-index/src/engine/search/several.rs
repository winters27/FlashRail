//! Several-words strict-unit search route (SECTION-F13B 2.1, 2.2, 2.3, 3.4, 6.1, 6.2, 7).
//!
//! Precomputes up to `bounds.bit_sets` (8) post-spread folder bit sets (using `pfx.bin` stored sets
//! for dense 1- and 2-byte prefixes, capped `b'f'` walks at `folder_terms = 4_096`, and mount/root
//! tail components), filters candidates by the every-word name-or-tail-bit + whole-text signature
//! filter, runs Exact + Extension seeds + Stage 1 (smallest `s + B` <= `entries / route_share`)
//! + Stage 2 (smallest `s + i + p + B`) with Pass and M11 side fallback.

use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use flashrail_match::derive::MARKER;
use flashrail_match::filters::{has_extension, Filters};
use flashrail_match::matcher::{key as bucket_key, MatchClass};
use flashrail_match::prepared::{FileQuery, Word};

use super::super::base::{BaseView, SUB};
use super::super::index::{ForceRoute, SearchBounds};
use super::super::order;
use super::super::publish::{demoted_of, first_root, settled_folder, Published, UnitView};
use super::super::records::{text, Kind};
use super::super::scan::{self, UNANCHORED};
use super::super::terms::{Cursor, Dict};
use super::super::tree::HERE;
use super::one::{has_word_start, judging};
use super::path::LazyPathPred;
use super::sides::{count_sides, stream_side, FastFacts, OnlyIn};
use super::top::{PublishedPaths, RankKey, Top, TopEntry, TopItem};
use super::{QueryErr, SearchWork, UnitWork};
use crate::platform::Storage;

/// Zero-copy or owned post-spread folder bit set for one query word (SECTION-F13B 2.1).
enum FolderBits<'a> {
    Stored(&'a [u8]),
    Owned(Vec<u64>),
}

impl FolderBits<'_> {
    #[inline]
    fn get(&self, ord: u32) -> bool {
        let i = ord as usize;
        match self {
            FolderBits::Stored(bytes) => {
                let b = i >> 3;
                b < bytes.len() && (bytes[b] & (1u8 << (i & 7))) != 0
            }
            FolderBits::Owned(words) => {
                let w = i >> 6;
                w < words.len() && (words[w] & (1u64 << (i & 63))) != 0
            }
        }
    }

    /// Calls `f(ord)` for every set folder ordinal `< folders` in ascending order.
    fn for_each_set<E>(
        &self,
        folders: u32,
        mut f: impl FnMut(u32) -> Result<bool, E>,
    ) -> Result<bool, E> {
        match self {
            FolderBits::Owned(words) => {
                for (wi, &w) in words.iter().enumerate() {
                    let mut bits = w;
                    while bits != 0 {
                        let ord = (wi as u32) * 64 + bits.trailing_zeros();
                        bits &= bits - 1;
                        if ord >= folders {
                            return Ok(true);
                        }
                        if !f(ord)? {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            FolderBits::Stored(bytes) => {
                for (bi, &byte) in bytes.iter().enumerate() {
                    let mut bits = byte;
                    while bits != 0 {
                        let ord = (bi as u32) * 8 + bits.trailing_zeros();
                        bits &= bits - 1;
                        if ord >= folders {
                            return Ok(true);
                        }
                        if !f(ord)? {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
        }
    }
}

#[inline]
fn set_bit(words: &mut [u64], ord: u32) {
    let i = ord as usize;
    let w = i >> 6;
    if w < words.len() {
        words[w] |= 1u64 << (i & 63);
    }
}

#[inline]
fn get_bit(words: &[u64], ord: u32) -> bool {
    let i = ord as usize;
    let w = i >> 6;
    w < words.len() && (words[w] & (1u64 << (i & 63))) != 0
}

/// Spreads own folder bits down exactly one child level by walking `kids.bin` (`SUB | child`) of
/// set folders in descending ordinal order (pre-order guarantees `child > par`, so newly set child
/// bits are never revisited and each own bit reaches exactly two levels; SECTION-F13B 2.1).
pub fn spread_folder_bits(base: &BaseView<'_>, bits: &mut [u64]) {
    let folders = base.folders();
    for wi in (0..bits.len()).rev() {
        let mut w = bits[wi];
        while w != 0 {
            let b = 63 - w.leading_zeros();
            w &= !(1u64 << b);
            let par = (wi as u32) * 64 + b;
            if par >= folders {
                continue;
            }
            let items = base.items(par);
            for chunk in items.chunks_exact(4) {
                let item = u32::from_le_bytes(chunk.try_into().expect("four"));
                if item & SUB != 0 {
                    let child = item & !SUB;
                    set_bit(bits, child);
                }
            }
        }
    }
}

/// Returns the last two non-drive components of `mount` as `path_tail` sees them
/// (e.g. `"C:"` -> `(None, None)`, `"C:\\Work\\Proj"` -> `(Some("Work"), Some("Proj"))`).
pub(super) fn mount_tail(mount: &str) -> (Option<&str>, Option<&str>) {
    let mut parts: Vec<&str> = mount
        .split(['\\', '/'])
        .filter(|s| !s.is_empty())
        .collect();
    if parts
        .first()
        .is_some_and(|first| first.len() == 2 && first.as_bytes()[1] == b':')
    {
        parts.remove(0);
    }
    match parts.len() {
        0 => (None, None),
        1 => (None, Some(parts[0])),
        n => (Some(parts[n - 2]), Some(parts[n - 1])),
    }
}

/// Result of computing one word's folder matches before bit-set allocation.
enum WordFolders<'a> {
    /// Word matches no folder and no mount tail component.
    Empty,
    /// Word exceeded `folder_terms` without a stored set -> passes filter whole, never drives.
    Capped,
    /// Exact post-spread bit set (with estimated named folder count for sorting top-8 words).
    Bits(u64, FolderBits<'a>),
}

/// Finds the child folder ordinal of a placed `!aligned` entry (`b"n"` term) by binary searching
/// its parent folder's `kids.bin` subtree items.
fn child_folder_ordinal(base: &BaseView<'_>, parent_ord: u32, name: &[u8]) -> Option<u32> {
    let items = base.items(parent_ord);
    let count = items.len() / 4;
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let (key, sub) = base.item_key(BaseView::item(items, mid));
        if order::key_cmp(key, sub, name, true) == std::cmp::Ordering::Less {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (lo < count)
        .then(|| BaseView::item(items, lo))
        .filter(|item| item & SUB != 0 && base.item_key(*item).0 == name)
        .map(|item| item & !SUB)
}

/// Computes post-spread folder bits for one word on one strict unit (SECTION-F13B 2.1).
#[allow(clippy::too_many_arguments)]
fn build_word_folders<'a>(
    base: &BaseView<'a>,
    dict: &Dict<'a>,
    word: &Word,
    mount_prev: Option<&str>,
    mount_last: Option<&str>,
    bounds: SearchBounds,
    under: &Cell<Option<(u32, u64, u64)>>,
    work: &mut SearchWork,
    unit_work: &mut UnitWork,
) -> Result<WordFolders<'a>, QueryErr> {
    let folders = base.folders();
    let post = base.post_bytes();
    let pfx = base.pfx().ok_or(QueryErr::Corrupt)?;
    let force_routes = bounds.force == ForceRoute::Routes;
    let term_cap = u64::from(bounds.folder_terms);

    let raw_str: String = word.lower.iter().collect();
    let joined_str: String = word.joined.iter().collect();
    let has_distinct_joined = !word.joined.is_empty() && word.joined != word.lower;

    let mut stored_slices: Vec<&'a [u8]> = Vec::new();
    let mut sure_offs: Vec<u64> = Vec::new();
    let mut maybe_offs: Vec<u64> = Vec::new();
    let mut key_buf = Vec::with_capacity(64);

    let forms: [Option<(&str, &[char])>; 2] = [
        (!raw_str.is_empty()).then_some((raw_str.as_str(), word.lower.as_slice())),
        has_distinct_joined.then_some((joined_str.as_str(), word.joined.as_slice())),
    ];

    for form in forms.into_iter().flatten() {
        let (form_s, form_chars) = form;
        let form_bytes = form_s.as_bytes();
        let mut used_stored = false;
        if !force_routes && form_bytes.len() <= 2 {
            if let Some(pe) = pfx.get(form_bytes) {
                if u64::from(pe.f_terms) > term_cap {
                    if let Some(idx) = pe.set_idx {
                        let (_, bits) = pfx.stored_set(usize::from(idx)).ok_or(QueryErr::Corrupt)?;
                        stored_slices.push(bits);
                        used_stored = true;
                    } else {
                        return Ok(WordFolders::Capped);
                    }
                }
            } else {
                // 0 `f` terms start with this 1- or 2-byte prefix.
                used_stored = true;
            }
        }
        if !used_stored {
            key_buf.clear();
            key_buf.push(b'f');
            key_buf.extend_from_slice(form_bytes);
            let mut form_terms = 0u64;
            let mut capped = false;
            dict.for_each_prefix(&key_buf, |_, off| {
                form_terms += 1;
                work.folder_terms += 1;
                if !force_routes && form_terms > term_cap {
                    capped = true;
                    return Ok(false);
                }
                sure_offs.push(off);
                Ok(true)
            })?;
            unit_work.max_form_terms = unit_work.max_form_terms.max(form_terms);
            if capped {
                return Ok(WordFolders::Capped);
            }
        }
        // Proper prefixes of `form` (class-checked up to `folder_check`).
        key_buf.clear();
        key_buf.push(b'f');
        for &c in form_chars.iter().take(form_chars.len().saturating_sub(1)) {
            let mut b = [0u8; 4];
            key_buf.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            if let Some(off) = dict.get(&key_buf) {
                work.folder_terms += 1;
                maybe_offs.push(off);
            }
        }
    }

    // Word that joins to nothing (`.`, `-`, `'`): union `f\0` marker term (SECTION-F13B 2.1, 2.2).
    if word.joined.is_empty() {
        let mut mk = Vec::with_capacity(1 + MARKER.len());
        mk.push(b'f');
        mk.extend_from_slice(MARKER.as_bytes());
        if let Some(off) = dict.get(&mk) {
            sure_offs.push(off);
        }
    }

    // Check `!aligned` folder names in `b"n"` (0 entries on ASCII bases -> instant `None`).
    let mut non_aligned_ords: Vec<u32> = Vec::new();
    if let Some(off) = dict.get(b"n") {
        let mut cur = Cursor::open(post, off)?;
        while let Some(rank) = cur.try_next(post)? {
            let e = base.entry(rank);
            if e.kind.placed() {
                if let Some(nm) = text(e.name) {
                    if judging(under, || word.begins_in(nm)) {
                        if let Some(ord) = child_folder_ordinal(base, e.folder, e.name) {
                            non_aligned_ords.push(ord);
                        }
                    }
                }
            }
        }
    }

    // Mount tail components (for folder mounts like `C:\Work\Proj`; SECTION-F13B 2.1).
    let hit_last = mount_last.is_some_and(|c| judging(under, || word.begins_in(c)));
    let hit_prev = mount_prev.is_some_and(|c| judging(under, || word.begins_in(c)));

    let mut sure_count = 0u64;
    for &off in &sure_offs {
        sure_count += u64::from(Cursor::count(post, off)?);
    }
    let mut maybe_count = 0u64;
    for &off in &maybe_offs {
        maybe_count += u64::from(Cursor::count(post, off)?);
    }
    let extra_own =
        sure_count + maybe_count + non_aligned_ords.len() as u64 + u64::from(hit_last);

    if stored_slices.is_empty() && extra_own == 0 && !hit_prev {
        return Ok(WordFolders::Empty);
    }

    // Fast zero-allocation path: single stored post-spread set and no extra bits to OR in!
    if stored_slices.len() == 1 && extra_own == 0 && !hit_prev {
        let slice = stored_slices[0];
        let mut approx = 0u64;
        for &b in slice {
            approx += u64::from(b.count_ones());
        }
        return Ok(WordFolders::Bits(approx, FolderBits::Stored(slice)));
    }

    let word_len = (folders as usize).div_ceil(64).max(1);
    let mut own = vec![0u64; word_len];
    if extra_own > 0 {
        for &off in &sure_offs {
            let mut cur = Cursor::open(post, off)?;
            while let Some(ord) = cur.try_next(post)? {
                work.postings += 1;
                work.folders += 1;
                set_bit(&mut own, ord);
            }
        }
        let check_each = maybe_count <= u64::from(bounds.folder_check);
        for &off in &maybe_offs {
            let mut cur = Cursor::open(post, off)?;
            while let Some(ord) = cur.try_next(post)? {
                work.postings += 1;
                work.folders += 1;
                if get_bit(&own, ord) {
                    continue;
                }
                if !check_each {
                    set_bit(&mut own, ord);
                } else if let Some(rank) = base.folder_entry(ord) {
                    if let Some(nm) = text(base.entry(rank).name) {
                        if judging(under, || word.begins_in(nm)) {
                            set_bit(&mut own, ord);
                        }
                    }
                }
            }
        }
        for ord in non_aligned_ords {
            set_bit(&mut own, ord);
        }
        if hit_last {
            set_bit(&mut own, 0);
        }
        // Reverse-ordinal spread reaches exactly two levels (own folder + direct child folders).
        spread_folder_bits(base, &mut own);
    }
    // Second-to-last mount component reaches ONLY entries directly inside ordinal 0 (post-spread).
    if hit_prev {
        set_bit(&mut own, 0);
    }
    // OR in any stored post-spread sets (spread is a bitwise union).
    for slice in stored_slices {
        for (wi, chunk) in slice.chunks(8).enumerate() {
            if wi >= own.len() {
                break;
            }
            let mut buf = [0u8; 8];
            buf[..chunk.len()].copy_from_slice(chunk);
            own[wi] |= u64::from_le_bytes(buf);
        }
    }

    let mut total_set = 0u64;
    for &w in &own {
        total_set += u64::from(w.count_ones());
    }
    if total_set == 0 {
        return Ok(WordFolders::Empty);
    }
    Ok(WordFolders::Bits(total_set, FolderBits::Owned(own)))
}

/// Name postings info for one query word.
struct WordNames {
    offs: Vec<u64>,
    s: u64,
    dense: bool,
    i_off: Option<u64>,
    p_off: Option<u64>,
    ip: u64,
}

fn collect_word_names(
    base: &BaseView<'_>,
    dict: &Dict<'_>,
    word: &Word,
    cap: u64,
    bounds: SearchBounds,
) -> Result<WordNames, QueryErr> {
    let post = base.post_bytes();
    let force_routes = bounds.force == ForceRoute::Routes;
    let mut i_off = None;
    let mut p_off = None;
    let mut ip = 0u64;
    if word.lower.len() >= 2 {
        let mut two = [0u8; 9];
        let mut b0 = [0u8; 4];
        let mut b1 = [0u8; 4];
        let s0 = word.lower[0].encode_utf8(&mut b0).as_bytes();
        let s1 = word.lower[1].encode_utf8(&mut b1).as_bytes();
        let klen = 1 + s0.len() + s1.len();
        two[1..1 + s0.len()].copy_from_slice(s0);
        two[1 + s0.len()..klen].copy_from_slice(s1);
        two[0] = b'i';
        i_off = dict.get(&two[..klen]);
        two[0] = b'p';
        p_off = dict.get(&two[..klen]);
        if let Some(o) = i_off {
            ip += u64::from(Cursor::count(post, o)?);
        }
        if let Some(o) = p_off {
            ip += u64::from(Cursor::count(post, o)?);
        }
    }

    let raw_str: String = word.lower.iter().collect();
    let joined_str: String = word.joined.iter().collect();
    let has_distinct_joined = !word.joined.is_empty() && word.joined != word.lower;

    if !force_routes {
        let pfx = base.pfx().ok_or(QueryErr::Corrupt)?;
        for form_bytes in [
            raw_str.as_bytes(),
            if has_distinct_joined {
                joined_str.as_bytes()
            } else {
                &[]
            },
        ] {
            if !form_bytes.is_empty() && form_bytes.len() <= 2 {
                if let Some(pe) = pfx.get(form_bytes) {
                    if pe.s_postings > cap {
                        return Ok(WordNames {
                            offs: Vec::new(),
                            s: pe.s_postings,
                            dense: true,
                            i_off,
                            p_off,
                            ip,
                        });
                    }
                }
            }
        }
    }

    let mut offs: Vec<u64> = Vec::new();
    let mut s = 0u64;
    let mut dense = false;
    let cursor_cap = bounds.cursors as usize;
    let forms: [Option<(&str, &[char])>; 2] = [
        (!raw_str.is_empty()).then_some((raw_str.as_str(), word.lower.as_slice())),
        has_distinct_joined.then_some((joined_str.as_str(), word.joined.as_slice())),
    ];
    let mut key_buf = Vec::with_capacity(64);
    'forms: for form in forms.into_iter().flatten() {
        let (form_s, form_chars) = form;
        key_buf.clear();
        key_buf.push(b's');
        key_buf.extend_from_slice(form_s.as_bytes());
        dict.for_each_prefix(&key_buf, |_, off| {
            s += u64::from(Cursor::count(post, off)?);
            offs.push(off);
            if !force_routes && (s > cap || offs.len() > cursor_cap) {
                dense = true;
                return Ok(false);
            }
            Ok(true)
        })?;
        if dense {
            break 'forms;
        }
        key_buf.clear();
        key_buf.push(b's');
        for &c in form_chars.iter().take(form_chars.len().saturating_sub(1)) {
            let mut b = [0u8; 4];
            key_buf.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            if let Some(off) = dict.get(&key_buf) {
                s += u64::from(Cursor::count(post, off)?);
                offs.push(off);
                if !force_routes && (s > cap || offs.len() > cursor_cap) {
                    dense = true;
                    break 'forms;
                }
            }
        }
    }
    if !dense && word.joined.is_empty() {
        let mut mk = Vec::with_capacity(1 + MARKER.len());
        mk.push(b's');
        mk.extend_from_slice(MARKER.as_bytes());
        if let Some(off) = dict.get(&mk) {
            s += u64::from(Cursor::count(post, off)?);
            offs.push(off);
            if !force_routes && (s > cap || offs.len() > cursor_cap) {
                dense = true;
            }
        }
    }
    if !dense {
        offs.sort_unstable();
        offs.dedup();
    }
    Ok(WordNames {
        offs,
        s,
        dense,
        i_off,
        p_off,
        ip,
    })
}

/// 64-entry, 16-byte-per-slot change-entry folder cache (1 KB total, no path strings;
/// SECTION-F13B 6.1): caches `only_in` (bit 31) and per-word tail hits (bits 0..31).
#[derive(Clone, Copy)]
#[repr(C)]
struct MultiFolderSlot {
    key: u64,
    asked: u32,
    hit: u32,
}

const _: () = assert!(std::mem::size_of::<MultiFolderSlot>() == 16);

struct MultiFolderCache {
    slots: [MultiFolderSlot; 64],
    buf: String,
}

impl MultiFolderCache {
    fn new() -> Self {
        MultiFolderCache {
            slots: [MultiFolderSlot {
                key: u64::MAX,
                asked: 0,
                hit: 0,
            }; 64],
            buf: String::new(),
        }
    }

    #[inline]
    fn slot_idx(folder: u64) -> usize {
        (folder.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize
    }

    /// Checks whether `word_idx` matches one of `folder`'s last two tail components.
    fn tail_hit(
        &mut self,
        folder: u64,
        word_idx: usize,
        word: &Word,
        unit: &UnitView,
        base: &BaseView<'_>,
        mount_prev: Option<&str>,
        mount_last: Option<&str>,
        under: &Cell<Option<(u32, u64, u64)>>,
    ) -> bool {
        let idx = Self::slot_idx(folder);
        if self.slots[idx].key != folder {
            self.slots[idx] = MultiFolderSlot {
                key: folder,
                asked: 0,
                hit: 0,
            };
        }
        if word_idx < 31 {
            let bit = 1u32 << word_idx;
            if self.slots[idx].asked & bit != 0 {
                return self.slots[idx].hit & bit != 0;
            }
            let ok = change_folder_tail_matches(
                folder, word, unit, base, mount_prev, mount_last, under,
            );
            self.slots[idx].asked |= bit;
            if ok {
                self.slots[idx].hit |= bit;
            }
            ok
        } else {
            change_folder_tail_matches(folder, word, unit, base, mount_prev, mount_last, under)
        }
    }

    /// Checks `only_in` for `folder`, caching in bit 31 of the 16-byte slot.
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
        let idx = Self::slot_idx(folder);
        if self.slots[idx].key != folder {
            self.slots[idx] = MultiFolderSlot {
                key: folder,
                asked: 0,
                hit: 0,
            };
        }
        let bit = 1u32 << 31;
        if self.slots[idx].asked & bit != 0 {
            return self.slots[idx].hit & bit != 0;
        }
        self.buf.clear();
        self.buf.push_str(&unit.mount);
        if let Some(parts) = unit.tree.path(base, folder) {
            for p in parts {
                self.buf.push('\\');
                self.buf.push_str(&String::from_utf8_lossy(&p));
            }
        }
        let s = settled_folder(&self.buf);
        let ok = only_in.contains_folder_path(&s);
        self.slots[idx].asked |= bit;
        if ok {
            self.slots[idx].hit |= bit;
        }
        ok
    }
}

/// Checks if `word` begins a word of one of the last two tail components of `folder` (climbing at
/// most 2 steps in `tree`, falling back to `mount_last` / `mount_prev`).
fn change_folder_tail_matches(
    folder: u64,
    word: &Word,
    unit: &UnitView,
    base: &BaseView<'_>,
    mount_prev: Option<&str>,
    mount_last: Option<&str>,
    under: &Cell<Option<(u32, u64, u64)>>,
) -> bool {
    if folder == unit.tree.root {
        return mount_last.is_some_and(|c| judging(under, || word.begins_in(c)))
            || mount_prev.is_some_and(|c| judging(under, || word.begins_in(c)));
    }
    let Some((p1, n1, _)) = unit.tree.place_and_kind(base, folder) else {
        return false;
    };
    if let Some(s1) = text(n1) {
        if judging(under, || word.begins_in(s1)) {
            return true;
        }
    }
    if p1 == unit.tree.root {
        return mount_last.is_some_and(|c| judging(under, || word.begins_in(c)));
    }
    let Some((_, n2, _)) = unit.tree.place_and_kind(base, p1) else {
        return false;
    };
    if let Some(s2) = text(n2) {
        if judging(under, || word.begins_in(s2)) {
            return true;
        }
    }
    false
}

/// True when `build.rs` emitted `f` terms for both `ord` and its parent (when `ord > 0`), so
/// `MultiRun::fmask(ord)` is a valid superset for change entries placed in `HERE` folder `ord`.
/// Folders that were empty or non-answering (`Refused` / `Probe`) in the base have no `f` terms.
#[inline]
fn folder_has_base_f_terms(base: &BaseView<'_>, ord: u32) -> bool {
    if ord == 0 {
        return true;
    }
    if base.child_count(ord) == 0 {
        return false;
    }
    let Some(r1) = base.folder_entry(ord) else {
        return false;
    };
    if !base.entry(r1).kind.answers() {
        return false;
    }
    let Some((p1, _)) = base.folder_parent(ord) else {
        return false;
    };
    if p1 == 0 {
        return true;
    }
    let Some(r2) = base.folder_entry(p1) else {
        return false;
    };
    base.entry(r2).kind.answers()
}

/// Checks if `word` begins a word of one of the last two tail components of base folder `ord`.
#[inline]
fn base_folder_tail_matches(
    ord: u32,
    word: &Word,
    base: &BaseView<'_>,
    mount_prev: Option<&str>,
    mount_last: Option<&str>,
    under: &Cell<Option<(u32, u64, u64)>>,
) -> bool {
    if ord == 0 {
        return mount_last.is_some_and(|c| judging(under, || word.begins_in(c)))
            || mount_prev.is_some_and(|c| judging(under, || word.begins_in(c)));
    }
    let Some((p1, n1)) = base.folder_parent(ord) else {
        return false;
    };
    if let Some(s1) = text(n1) {
        if judging(under, || word.begins_in(s1)) {
            return true;
        }
    }
    if p1 == 0 {
        return mount_last.is_some_and(|c| judging(under, || word.begins_in(c)));
    }
    let Some((_, n2)) = base.folder_parent(p1) else {
        return false;
    };
    if let Some(s2) = text(n2) {
        if judging(under, || word.begins_in(s2)) {
            return true;
        }
    }
    false
}

struct MultiRun<'a, F> {
    value: &'a Published,
    unit: &'a UnitView,
    base: BaseView<'a>,
    list: &'a [u8],
    slots: &'a [u8],
    paths: &'a PublishedPaths<'a>,
    fq: &'a FileQuery,
    word_strs: Vec<&'a str>,
    filters: &'a Filters,
    fast_facts: FastFacts,
    path_pred: LazyPathPred,
    only_in: &'a OnlyIn,
    multi_letters: Vec<char>,
    mount_prev: Option<&'a str>,
    mount_last: Option<&'a str>,
    bounds: SearchBounds,
    under: &'a Cell<Option<(u32, u64, u64)>>,
    stop: &'a mut dyn FnMut() -> bool,
    judge_word: &'a mut F,
    work: &'a mut SearchWork,
    unit_work: &'a mut UnitWork,
    stop_tick: u32,
    full_mask: u64,
    sets: Vec<(usize, FolderBits<'a>)>,
    open_mask: u64,
    ext_open: bool,
    m11_limit: Option<u64>,
    route_read: u64,
    m11_tripped: bool,
}

impl<'a, F> MultiRun<'a, F>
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

    #[inline]
    fn fmask(&self, ord: u32) -> u64 {
        let mut m = self.open_mask;
        for (i, bits) in &self.sets {
            if bits.get(ord) {
                m |= 1u64 << i;
            }
        }
        m
    }

    #[inline]
    fn names_mask(&self, sig: (u64, u64, u64)) -> u64 {
        let mut m = 0u64;
        for (i, w) in self.fq.words.iter().enumerate() {
            if w.sig.passes(sig) {
                m |= 1u64 << i;
            }
        }
        m
    }

    #[inline]
    fn filter(&self, sig: (u64, u64, u64), fm_fn: impl FnOnce() -> u64) -> Option<u64> {
        let nm = self.names_mask(sig);
        if nm == self.full_mask
            || (nm != 0 && (nm | fm_fn()) == self.full_mask)
            || self.fq.whole.sig.passes(sig)
        {
            Some(nm)
        } else {
            None
        }
    }

    #[inline]
    fn ext_miss(&self, class: MatchClass, is_dir: bool, name: &str) -> bool {
        !(class == MatchClass::TitleWord
            && !is_dir
            && judging(self.under, || {
                self.word_strs.iter().any(|ws| has_extension(name, ws))
            }))
    }

    /// Evaluates `FileQuery::class` for a survivor using `nm` (signature passes) and `fm` (folder
    /// superset bits), asking `tail` only for words short of `TitleWord` whose `fm` bit is set.
    #[allow(clippy::too_many_arguments)]
    fn eval_class(
        &mut self,
        name: &str,
        is_dir: bool,
        demoted: bool,
        metric: u32,
        is_base: bool,
        word: u32,
        sig: (u64, u64, u64),
        nm: u64,
        fm: u64,
        top: &Top,
        mut tail: impl FnMut(usize, &Word) -> bool,
    ) -> Option<MatchClass> {
        self.work.class_tests += 1;
        if self.fq.whole.sig.passes(sig) && judging(self.under, || self.fq.whole.is_exact(name)) {
            return Some(MatchClass::ExactTitle);
        }
        let mut worst = MatchClass::ExactTitle;
        let mut any = false;
        let mut short: [Option<MatchClass>; 64] = [None; 64];
        let mut need = 0u64;
        for (i, w) in self.fq.words.iter().enumerate() {
            let c = if (nm >> i) & 1 != 0 {
                judging(self.under, || (self.judge_word)(w, name))
            } else {
                None
            };
            any |= c.is_some();
            match c {
                Some(c) if c <= MatchClass::TitleWord => worst = worst.max(c),
                other => {
                    if (fm >> i) & 1 == 0 {
                        worst = worst.max(other?);
                    } else {
                        short[i] = other;
                        need |= 1u64 << i;
                    }
                }
            }
        }
        if !any {
            return None;
        }
        let bound = if need != 0 {
            worst.max(MatchClass::TitleWord)
        } else {
            worst
        };
        let bound_miss = self.ext_miss(bound, is_dir, name);
        let bound_key = RankKey {
            class: Some(bound),
            demoted,
            ext_miss: bound_miss,
            metric,
        };
        if top.beaten_in_strict_unit(self.unit.unit, bound_key, is_base, word) {
            return None;
        }
        let mut read_tail = false;
        while need != 0 {
            let i = need.trailing_zeros() as usize;
            need &= need - 1;
            read_tail = true;
            let c = if tail(i, &self.fq.words[i]) {
                MatchClass::TitleWord
            } else {
                short[i]?
            };
            worst = worst.max(c);
        }
        if read_tail {
            self.work.tails += 1;
        }
        Some(worst)
    }

    /// Evaluates one base entry that passed its floor (and filter unless `exact`).
    fn eval_base_entry(&mut self, rank: u32, fm_hint: Option<u64>, exact: bool, top: &mut Top) {
        let sig = self.base.sig(rank);
        let nm = if exact {
            self.names_mask(sig)
        } else {
            self.work.sig_tests += 1;
            match self.filter(sig, || {
                fm_hint.unwrap_or_else(|| self.fmask(self.base.entry_folder(rank)))
            }) {
                Some(nm) => nm,
                None => return,
            }
        };
        self.eval_base_survivor(rank, sig, nm, fm_hint, exact, top);
    }

    /// Evaluates one base entry that has ALREADY passed the signature+tail filter (`nm`).
    fn eval_base_survivor(
        &mut self,
        rank: u32,
        sig: (u64, u64, u64),
        nm: u64,
        fm_hint: Option<u64>,
        exact: bool,
        top: &mut Top,
    ) {
        self.work.filter_passes += 1;
        if !self.unit.tree.answers(&self.base, rank) {
            return;
        }
        if self.only_in.active && !self.only_in.contains_prank(self.base.prank(rank)) {
            return;
        }
        let e = self.base.entry(rank);
        let ord = e.folder;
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
            let paths = self.paths;
            let unit_id = self.unit.unit;
            let base = self.base;
            if !self
                .path_pred
                .allows_base_marked(&base, ord, sig, name, self.work, || {
                    paths.base_path(unit_id, &base, rank)
                })
            {
                return;
            }
        }
        if !self.multi_letters.is_empty() {
            let ok = judging(self.under, || {
                self.multi_letters.iter().any(|&l| has_word_start(name, l))
            });
            if !ok {
                return;
            }
        }
        let demoted = e.demoted();
        let metric = order::chars(e.name) as u32;
        let word = (u32::from(demoted) << 31) | rank;
        let fm = if exact {
            self.full_mask
        } else {
            fm_hint.unwrap_or_else(|| self.fmask(ord))
        };
        let base = self.base;
        let mount_prev = self.mount_prev;
        let mount_last = self.mount_last;
        let under = self.under;
        let class = self.eval_class(
            name,
            is_dir,
            demoted,
            metric,
            true,
            word,
            sig,
            nm,
            fm,
            top,
            |_, w| base_folder_tail_matches(ord, w, &base, mount_prev, mount_last, under),
        );
        let Some(class) = class else {
            return;
        };
        let ext_miss = self.ext_miss(class, is_dir, name);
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

    /// Scans change entries of this unit sequentially in slot order (hardware-prefetched, keeping
    /// sibling entries in the same folder adjacent for 99%+ 64-folder cache hit rate).
    fn scan_changes(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let total_slots = self.slots.len() / 68;
        if total_slots == 0 {
            return Ok(());
        }
        let mut fcache = MultiFolderCache::new();
        let n_words = self.fq.words.len();
        let every = self.bounds.every.max(1);
        let mut tick = 0u32;
        let mut unit_changes = 0u64;
        let mut sig_tests = 0u64;
        let mut last_folder: u64 = u64::MAX;
        let mut last_here_fm: Option<u64> = None;
        let unit_id = self.unit.unit;
        let full_mask = self.full_mask;
        let whole_sig = self.fq.whole.sig.clone();
        let two_sigs = (n_words == 2)
            .then(|| (self.fq.words[0].sig.clone(), self.fq.words[1].sig.clone()));

        for (s_idx, sl) in self.slots.chunks_exact(68).enumerate() {
            let s = s_idx as u32;
            let record = u64::from_le_bytes(sl[36..44].try_into().expect("eight"));
            if record == 0 {
                continue;
            }
            let u = u32::from_le_bytes(sl[24..28].try_into().expect("four"));
            if u != unit_id {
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
            sig_tests += 1;

            let s0 = u64::from_le_bytes(sl[0..8].try_into().expect("eight"));
            let s1 = u64::from_le_bytes(sl[8..16].try_into().expect("eight"));
            let s2 = u64::from_le_bytes(sl[16..24].try_into().expect("eight"));
            let sig = (s0, s1, s2);
            let nm = if let Some((ref w0, ref w1)) = two_sigs {
                u64::from(w0.passes(sig)) | (u64::from(w1.passes(sig)) << 1)
            } else {
                self.names_mask(sig)
            };
            let whole = if nm == full_mask {
                false
            } else {
                whole_sig.passes(sig)
            };
            if nm == 0 && !whole {
                continue;
            }

            if self.fast_facts.has_any {
                let slot_kib = u32::from_le_bytes(sl[48..52].try_into().expect("four"));
                let raw_t = u32::from_le_bytes(sl[52..56].try_into().expect("four"));
                let xh = u32::from_le_bytes(sl[56..60].try_into().expect("four"));
                if !self.fast_facts.slot_allows(slot_kib, raw_t, xh) {
                    continue;
                }
            }

            let folder = u64::from_le_bytes(sl[28..36].try_into().expect("eight"));
            if folder != last_folder {
                last_folder = folder;
                last_here_fm = self
                    .base
                    .ordinal(folder)
                    .filter(|&ord| {
                        self.unit.tree.state_of(ord) & HERE != 0
                            && folder_has_base_f_terms(&self.base, ord)
                    })
                    .map(|ord| self.fmask(ord));
            }
            if nm != full_mask && !whole {
                if let Some(fm) = last_here_fm {
                    // O(1) superset filter using cached post-spread folder bit mask!
                    if (nm | fm) != full_mask {
                        continue;
                    }
                } else {
                    let mut missing = self.full_mask & !nm;
                    let mut ok = true;
                    while missing != 0 {
                        let wi = missing.trailing_zeros() as usize;
                        missing &= missing - 1;
                        if !fcache.tail_hit(
                            folder,
                            wi,
                            &self.fq.words[wi],
                            self.unit,
                            &self.base,
                            self.mount_prev,
                            self.mount_last,
                            self.under,
                        ) {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        continue;
                    }
                }
            }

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
                let xh = u32::from_le_bytes(sl[56..60].try_into().expect("four"));
                let ok = judging(self.under, || {
                    self.fast_facts
                        .allows(self.filters, is_dir, kib, entry.time, xh, name)
                });
                if !ok {
                    continue;
                }
            }
            if !self.multi_letters.is_empty() {
                let ok = judging(self.under, || {
                    self.multi_letters.iter().any(|&l| has_word_start(name, l))
                });
                if !ok {
                    continue;
                }
            }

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
            let metric = order::chars(entry.name) as u32;
            self.work.filter_passes += 1;

            // Compute exact folder tail bitmask for `eval_class` from cache (no extra allocations).
            let mut fm = 0u64;
            for wi in 0..n_words {
                if fcache.tail_hit(
                    folder,
                    wi,
                    &self.fq.words[wi],
                    self.unit,
                    &self.base,
                    self.mount_prev,
                    self.mount_last,
                    self.under,
                ) {
                    fm |= 1u64 << wi;
                }
            }
            let class = self.eval_class(
                name,
                is_dir,
                demoted,
                metric,
                false,
                rank_word,
                sig,
                nm,
                fm,
                top,
                |wi, _| (fm >> wi) & 1 != 0,
            );
            let Some(class) = class else {
                continue;
            };
            let ext_miss = self.ext_miss(class, is_dir, name);
            let key = RankKey {
                class: Some(class),
                demoted,
                ext_miss,
                metric,
            };
            if !self.path_pred.is_empty() {
                if top.beaten_in_strict_unit(self.unit.unit, key, false, rank_word) {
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
        self.work.change_read += unit_changes;
        self.work.sig_tests += sig_tests;
        self.unit_work.change_read += unit_changes;
        self.unit_work.unit_changes = unit_changes;
        Ok(())
    }

    /// Merges posting lists `offs` in ascending rank order, cutting on `(floor, demoted, miss, len)`.
    fn names_route(
        &mut self,
        offs: &[u64],
        floor: MatchClass,
        miss: bool,
        top: &mut Top,
    ) -> Result<(), QueryErr> {
        if offs.is_empty() || self.m11_tripped {
            return Ok(());
        }
        let post = self.base.post_bytes();
        let mut cursors: Vec<Cursor> = Vec::with_capacity(offs.len());
        let mut heap: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::with_capacity(offs.len());
        for (idx, &off) in offs.iter().enumerate() {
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
            if let Some(lim) = self.m11_limit {
                if self.route_read >= lim {
                    self.m11_tripped = true;
                    break;
                }
            }
            let e = self.base.entry(rank);
            let dem = e.demoted();
            let len = (order::chars(e.name) as u32).min(255);
            let floor_key = RankKey {
                class: Some(floor),
                demoted: dem,
                ext_miss: miss,
                metric: len,
            };
            if top.beaten_in_strict_unit(
                self.unit.unit,
                floor_key,
                true,
                (u32::from(dem) << 31) | rank,
            ) {
                break;
            }
            self.route_read += 1;
            self.work.base_read += 1;
            self.unit_work.base_read += 1;
            self.eval_base_entry(rank, None, false, top);
        }
        Ok(())
    }

    /// Reads the direct children of every set folder in word `word_idx`'s bit set (`B`).
    fn blocks_route(
        &mut self,
        word_idx: usize,
        floor: MatchClass,
        miss: bool,
        top: &mut Top,
    ) -> Result<(), QueryErr> {
        if self.m11_tripped {
            return Ok(());
        }
        let Some(set_pos) = self.sets.iter().position(|(i, _)| *i == word_idx) else {
            return Ok(());
        };
        let folders = self.base.folders();
        let base = self.base;
        // Walk set folder ordinals without cloning the bit set.
        let mut ord = 0u32;
        while ord < folders {
            let is_set = self.sets[set_pos].1.get(ord);
            if !is_set {
                // Skip 64-bit zero words quickly for Owned sets.
                if let FolderBits::Owned(ref words) = self.sets[set_pos].1 {
                    if ord & 63 == 0 && words.get((ord >> 6) as usize) == Some(&0) {
                        ord += 64;
                        continue;
                    }
                } else if let FolderBits::Stored(bytes) = self.sets[set_pos].1 {
                    if ord & 7 == 0 && bytes.get((ord >> 3) as usize) == Some(&0) {
                        ord += 8;
                        continue;
                    }
                }
                ord += 1;
                continue;
            }
            let fm = self.fmask(ord);
            let items = base.items(ord);
            for at in 0..items.len() / 4 {
                let item = BaseView::item(items, at);
                if item & SUB != 0 {
                    continue;
                }
                let rank = item;
                self.check_stop()?;
                if let Some(lim) = self.m11_limit {
                    if self.route_read >= lim {
                        self.m11_tripped = true;
                        return Ok(());
                    }
                }
                let e = base.entry(rank);
                let dem = e.demoted();
                let len = (order::chars(e.name) as u32).min(255);
                let floor_key = RankKey {
                    class: Some(floor),
                    demoted: dem,
                    ext_miss: miss,
                    metric: len,
                };
                self.route_read += 1;
                self.work.base_read += 1;
                self.unit_work.base_read += 1;
                if top.beaten_in_strict_unit(
                    self.unit.unit,
                    floor_key,
                    true,
                    (u32::from(dem) << 31) | rank,
                ) {
                    continue;
                }
                self.eval_base_entry(rank, Some(fm), false, top);
            }
            ord += 1;
        }
        Ok(())
    }

    /// Bucket-by-bucket rank-order pass with the every-word filter and M6 / floor cut.
    fn run_pass(&mut self, floor: MatchClass, top: &mut Top) -> Result<(), QueryErr> {
        let miss = floor != MatchClass::TitleWord || !self.ext_open;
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
                class: Some(floor),
                demoted,
                ext_miss: miss,
                metric: len,
            };
            if top.beaten_by_key(bucket_floor) {
                break 'buckets;
            }
            let every = self.bounds.every.max(1);
            let mut rank = lo;
            while rank < hi {
                if let Some(lim) = self.m11_limit {
                    if self.route_read >= lim {
                        self.m11_tripped = true;
                        ran_full_pass = false;
                        break 'buckets;
                    }
                }
                let mut chunk_end = (rank + every).min(hi);
                if let Some(lim) = self.m11_limit {
                    let rem = lim.saturating_sub(self.route_read).min(u64::from(u32::MAX)) as u32;
                    chunk_end = chunk_end.min(rank.saturating_add(rem.max(1)));
                }
                if judging(self.under, || (self.stop)()) {
                    return Err(QueryErr::Stopped);
                }
                let mut hit_stop = false;
                for r in rank..chunk_end {
                    self.route_read += 1;
                    self.work.pass_entries += 1;
                    self.work.base_read += 1;
                    self.unit_work.base_read += 1;
                    let sig = self.base.sig(r);
                    let Some(nm) = self.filter(sig, || self.fmask(self.base.entry_folder(r))) else {
                        continue;
                    };
                    if len < 255
                        && top.beaten_in_strict_unit(
                            self.unit.unit,
                            bucket_floor,
                            true,
                            (u32::from(demoted) << 31) | r,
                        )
                    {
                        hit_stop = true;
                        break;
                    }
                    self.eval_base_survivor(r, sig, nm, None, false, top);
                }
                if hit_stop {
                    break;
                }
                rank = chunk_end;
            }
        }
        if ran_full_pass {
            self.unit_work.ran_pass_or_side = true;
        }
        Ok(())
    }
}

/// Searches one strict unit for a several-words (`2..=64` words) query with no `path:` operator.
#[allow(clippy::too_many_arguments)]
pub(super) fn search_strict_several<F>(
    value: &Published,
    unit: &UnitView,
    store: &dyn Storage,
    slots: &[u8],
    _rank_order: &[u8],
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
    let n_words = fq.words.len();
    debug_assert!((2..=64).contains(&n_words));

    let base = unit.base.view(store)?;
    let list = match unit.list {
        Some(map) => store.mapped(map)?,
        None => &[],
    };
    let dict = Dict::open(base.terms_bytes(), base.header.terms)?;
    let post = base.post_bytes();
    let only_in = OnlyIn::resolve(only_in_raw, &unit.mount, &base, &unit.tree);
    let word_strs: Vec<&str> = fq.text.split_whitespace().collect();
    let multi_letters: Vec<char> = if bucket {
        let keys: Vec<char> = word_strs
            .iter()
            .filter_map(|w| judging(under, || bucket_key(w)))
            .collect();
        if keys.len() == word_strs.len() {
            keys
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let (mount_prev, mount_last) = mount_tail(&unit.mount);

    let mut unit_work = UnitWork::default();

    // 1. Precompute folder bit sets (up to `bounds.bit_sets` = 8, fewest folders first; § 2.1).
    let mut ready_sets: Vec<(u64, usize, FolderBits<'_>)> = Vec::with_capacity(n_words);
    let mut open_mask = 0u64;
    for (i, w) in fq.words.iter().enumerate() {
        if judging(under, || stop()) {
            return Err(QueryErr::Stopped);
        }
        match build_word_folders(
            &base,
            &dict,
            w,
            mount_prev,
            mount_last,
            bounds,
            under,
            work,
            &mut unit_work,
        )? {
            WordFolders::Empty => {}
            WordFolders::Capped => open_mask |= 1u64 << i,
            WordFolders::Bits(cnt, bits) => ready_sets.push((cnt, i, bits)),
        }
    }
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
    ready_sets.sort_by_key(|(cnt, _, _)| *cnt);
    let max_sets = (bounds.bit_sets as usize).saturating_sub(path_pred.bit_sets_used());
    let mut sets: Vec<(usize, FolderBits<'_>)> = Vec::with_capacity(ready_sets.len().min(max_sets));
    for (idx, (_, word_idx, bits)) in ready_sets.into_iter().enumerate() {
        if idx < max_sets {
            sets.push((word_idx, bits));
        } else {
            open_mask |= 1u64 << word_idx;
        }
    }

    // 2. Count operator sides (if any).
    let has_side_inputs = !filters.asked_for_nothing() || only_in.active;
    let sides = if has_side_inputs {
        Some(count_sides(
            &base,
            &unit.tree,
            &dict,
            filters,
            unit.time_bias,
            &only_in,
        )?)
    } else {
        None
    };
    let smallest_side = sides.as_ref().and_then(|s| s.list.first().copied());
    let small_side = bounds.force != ForceRoute::Pass
        && smallest_side.is_some_and(|(cnt, _)| cnt <= u64::from(bounds.side_cap));

    // 3. Extension-open check across all words (D314).
    let mut distinct_ext_words: Vec<String> = Vec::with_capacity(word_strs.len());
    let mut ext_open = false;
    for &ws in &word_strs {
        let low = ws.to_ascii_lowercase();
        if distinct_ext_words.contains(&low) {
            continue;
        }
        let mut xk = Vec::with_capacity(1 + low.len());
        xk.push(b'x');
        xk.extend_from_slice(low.as_bytes());
        if let Some(off) = dict.get(&xk) {
            let cnt = Cursor::count(post, off)?;
            if u64::from(cnt) > u64::from(bounds.seed_cap) && bounds.force != ForceRoute::Routes {
                ext_open = true;
            }
        }
        distinct_ext_words.push(low);
    }

    // 4. Plan Stage 1 and Stage 2 drivers (when not small side and not ForceRoute::Pass).
    let entries = base.entries();
    let cap = u64::from(entries) / u64::from(bounds.route_share.max(1));
    let dense_cap = u64::from(bounds.dense);
    let force_routes = bounds.force == ForceRoute::Routes;

    let mut word_names: Vec<Option<WordNames>> = Vec::new();
    let mut stage1: Option<(u64, usize)> = None;
    let mut stage2: Option<(u64, usize)> = None;

    if entries > 0 && !small_side && bounds.force != ForceRoute::Pass {
        word_names.reserve(n_words);
        let name_cap = if force_routes {
            u64::MAX
        } else {
            cap.min(dense_cap)
        };
        for (i, w) in fq.words.iter().enumerate() {
            // A word in `open_mask` names folders without a bit set -> its blocks are unknown, so
            // it MUST NEVER drive Stage 1 or Stage 2 (SECTION-F13B 2.1).
            if (open_mask >> i) & 1 != 0 {
                word_names.push(None);
                continue;
            }
            let wn = collect_word_names(&base, &dict, w, name_cap, bounds)?;
            if !wn.dense || force_routes {
                // Count exact block entries `B` for word `i` (capped early at `cap`).
                let mut block_entries = 0u64;
                if let Some((_, bits)) = sets.iter().find(|(wi, _)| *wi == i) {
                    bits.for_each_set::<QueryErr>(base.folders(), |ord| {
                        block_entries += base.child_count(ord) as u64;
                        Ok(force_routes || block_entries <= cap)
                    })?;
                }
                let cost1 = wn.s + block_entries;
                if force_routes || (cost1 <= cap && wn.s <= dense_cap) {
                    if stage1.is_none_or(|(best, _)| cost1 < best) {
                        stage1 = Some((cost1, i));
                    }
                }
                let cost2 = wn.s + wn.ip + block_entries;
                if force_routes || (cost2 <= cap && wn.s + wn.ip <= dense_cap) {
                    if stage2.is_none_or(|(best, _)| cost2 < best) {
                        stage2 = Some((cost2, i));
                    }
                }
            }
            word_names.push(Some(wn));
        }
    }

    let full_mask = if n_words == 64 {
        u64::MAX
    } else {
        (1u64 << n_words) - 1
    };
    let m11_budget = if !small_side && bounds.force == ForceRoute::None {
        smallest_side.map(|(cnt, kind)| {
            (cnt, kind, cnt.saturating_mul(u64::from(bounds.budget)))
        })
    } else {
        None
    };

    let mut run = MultiRun {
        value,
        unit,
        base,
        list,
        slots,
        paths,
        fq,
        word_strs,
        filters,
        fast_facts,
        path_pred,
        only_in: &only_in,
        multi_letters,
        mount_prev,
        mount_last,
        bounds,
        under,
        stop,
        judge_word,
        work,
        unit_work: &mut unit_work,
        stop_tick: 0,
        full_mask,
        sets,
        open_mask,
        ext_open,
        m11_limit: m11_budget.map(|(_, _, lim)| lim),
        route_read: 0,
        m11_tripped: false,
    };

    // Always scan change entries first.
    run.scan_changes(top)?;
    if entries == 0 {
        if bounds.force == ForceRoute::None {
            unit_work.assert_bound(entries, bounds);
        }
        return Ok(());
    }

    // Small side drives directly.
    if small_side {
        if let Some((_, kind)) = smallest_side {
            run.unit_work.ran_pass_or_side = true;
            let sides_ref = sides.as_ref().expect("some");
            let mut dummy_work = SearchWork::default();
            stream_side(
                &base,
                &unit.tree,
                sides_ref,
                &only_in,
                kind,
                &mut dummy_work,
                |rank, _, _| {
                    run.check_stop()?;
                    run.work.side_read += 1;
                    run.work.base_read += 1;
                    run.unit_work.base_read += 1;
                    run.eval_base_entry(rank, None, false, top);
                    Ok(true)
                },
            )?;
            run.work.postings += dummy_work.postings;
        }
        if bounds.force == ForceRoute::None {
            unit_work.assert_bound(entries, bounds);
        }
        return Ok(());
    }

    // Step 1: Exact (`w` of whole text, plus `w` of word 0 when `repeat`, plus `b"n"`).
    let mut exact_forms: Vec<&[char]> = vec![&fq.whole.joined];
    if fq.repeat && fq.words[0].joined != fq.whole.joined {
        exact_forms.push(&fq.words[0].joined);
    }
    let mut wk = Vec::with_capacity(64);
    for form in exact_forms {
        wk.clear();
        wk.push(b'w');
        for &c in form {
            let mut b = [0u8; 4];
            wk.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
        }
        if let Some(off) = dict.get(&wk) {
            let mut cur = Cursor::open(post, off)?;
            while let Some(rank) = cur.try_next(post)? {
                run.check_stop()?;
                run.work.postings += 1;
                let e = base.entry(rank);
                let dem = e.demoted();
                let len = (order::chars(e.name) as u32).min(255);
                let floor = RankKey {
                    class: Some(MatchClass::ExactTitle),
                    demoted: dem,
                    ext_miss: true,
                    metric: len,
                };
                if top.beaten_in_strict_unit(
                    unit.unit,
                    floor,
                    true,
                    (u32::from(dem) << 31) | rank,
                ) {
                    break;
                }
                run.work.exact += 1;
                run.work.base_read += 1;
                run.unit_work.exact += 1;
                run.unit_work.base_read += 1;
                run.eval_base_entry(rank, None, true, top);
            }
        }
    }
    if let Some(off) = dict.get(b"n") {
        let mut cur = Cursor::open(post, off)?;
        while let Some(rank) = cur.try_next(post)? {
            run.check_stop()?;
            run.work.postings += 1;
            run.work.exact += 1;
            run.work.base_read += 1;
            run.unit_work.exact += 1;
            run.unit_work.base_read += 1;
            run.eval_base_entry(rank, None, true, top);
        }
    }

    // Step 2: Extension seeds for every distinct word (D314).
    for low in &distinct_ext_words {
        let mut xk = Vec::with_capacity(1 + low.len());
        xk.push(b'x');
        xk.extend_from_slice(low.as_bytes());
        if let Some(off) = dict.get(&xk) {
            let cnt = Cursor::count(post, off)?;
            if u64::from(cnt) <= u64::from(bounds.seed_cap) || force_routes {
                let mut cur = Cursor::open(post, off)?;
                while let Some(tpos) = cur.try_next(post)? {
                    run.check_stop()?;
                    run.work.postings += 1;
                    run.work.seeds += 1;
                    run.work.base_read += 1;
                    run.unit_work.seeds += 1;
                    run.unit_work.base_read += 1;
                    let rank = base.time_rank(tpos);
                    run.eval_base_entry(rank, None, false, top);
                }
            }
        }
    }

    // Early exit if Step 1 + Step 2 already beat every remaining unseen `TitleWord`.
    if !top.beaten_by_key(RankKey {
        class: Some(MatchClass::TitleWord),
        demoted: false,
        ext_miss: !ext_open,
        metric: 0,
    }) {
        // Step 3 / Stage 1, Step 4 / Stage 2, Step 5 / Pass.
        match stage1 {
            None => {
                run.run_pass(MatchClass::TitleWord, top)?;
            }
            Some((_, i)) => {
                let miss = !ext_open;
                let offs = &word_names[i].as_ref().expect("driver").offs;
                run.names_route(offs, MatchClass::TitleWord, miss, top)?;
                run.blocks_route(i, MatchClass::TitleWord, miss, top)?;
                run.unit_work.ran_stage_before_pass = true;

                // If not full of word matches (or better), continue to Stage 2 / Pass at
                // `TitleWordStarts` floor (every `ExactTitle` and `TitleWord` was already seen!).
                let need_lower = !run.m11_tripped
                    && !top.beaten_by_key(RankKey {
                        class: Some(MatchClass::TitleWordStarts),
                        demoted: false,
                        ext_miss: true,
                        metric: 0,
                    });
                if need_lower {
                    match stage2 {
                        None => {
                            run.run_pass(MatchClass::TitleWordStarts, top)?;
                        }
                        Some((_, j)) => {
                            let wn_j = word_names[j].as_ref().expect("driver2");
                            if j != i {
                                run.names_route(&wn_j.offs, MatchClass::TitleWordStarts, true, top)?;
                                run.blocks_route(j, MatchClass::TitleWordStarts, true, top)?;
                            }
                            if let Some(ioff) = wn_j.i_off {
                                if !top.beaten_by_key(RankKey {
                                    class: Some(MatchClass::TitleWordStarts),
                                    demoted: false,
                                    ext_miss: true,
                                    metric: 0,
                                }) {
                                    run.names_route(
                                        &[ioff],
                                        MatchClass::TitleWordStarts,
                                        true,
                                        top,
                                    )?;
                                }
                            }
                            if let Some(poff) = wn_j.p_off {
                                if !top.beaten_by_key(RankKey {
                                    class: Some(MatchClass::TitleSubsequence),
                                    demoted: false,
                                    ext_miss: true,
                                    metric: 0,
                                }) {
                                    run.names_route(
                                        &[poff],
                                        MatchClass::TitleSubsequence,
                                        true,
                                        top,
                                    )?;
                                }
                            }
                            // Stage 1 + Stage 2 together read at most 2 * (entries / route_share)
                            // <= entries (for route_share >= 2).
                            run.unit_work.ran_pass_or_side = true;
                        }
                    }
                }
            }
        }
    }

    // M11 fallback if routes exceeded `side * budget`.
    if run.m11_tripped {
        if let Some((cnt, kind, _)) = m11_budget {
            run.unit_work.ran_pass_or_side = false;
            run.unit_work.ran_stage_before_pass = false;
            run.unit_work.m11_fallback_allowance =
                cnt.saturating_mul(u64::from(bounds.budget) + 1);
            let sides_ref = sides.as_ref().expect("some");
            let mut dummy_work = SearchWork::default();
            stream_side(
                &base,
                &unit.tree,
                sides_ref,
                &only_in,
                kind,
                &mut dummy_work,
                |rank, _, _| {
                    run.check_stop()?;
                    run.work.side_read += 1;
                    run.work.base_read += 1;
                    run.unit_work.base_read += 1;
                    run.eval_base_entry(rank, None, false, top);
                    Ok(true)
                },
            )?;
            run.work.postings += dummy_work.postings;
        }
    }

    // 3.4 read-bound assertion when running with unforced bounds.
    if bounds.force == ForceRoute::None {
        unit_work.assert_bound(entries, bounds);
    }
    Ok(())
}
