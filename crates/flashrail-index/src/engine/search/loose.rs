//! Loose-order search over a unit whose scope digest, answering roots hash, `SYSTEM` hash or root
//! spelling differs from its base header (SECTION-F13B 6.6).
//!
//! Also handles queries with `> 64` words on any unit so the old walk is retired as a route.
//!
//! Three rules distinguish loose order from strict order:
//! 1. Cuts use `(class, false, miss, length)` inside EACH part of the rank order (`0..demoted`
//!    and `demoted..entries`, each walked once to its own cut), and each part of `time.bin`
//!    (`0..tdemoted` and `tdemoted..entries`) independently; `size.bin` and the change list are
//!    read whole.
//! 2. No anchor, base `demoted` bit or `prank` is compared. Surviving candidates walk their folder
//!    chain (cached in a 64-folder cache) to compute all entering roots in settings order, exact
//!    displayed path, demotion, `only_in`, `path:` and `path_tail`, deduplicated by exact path per
//!    folder and keyed in `Top` by `(entry, root)`.
//! 3. Folder marks (`path:`) and folder tail bit sets (several words) are unions over all answering
//!    roots' spellings, so they are always sound supersets.

use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use flashrail_match::derive::MARKER;
use flashrail_match::filters::{has_extension, Filters};
use flashrail_match::matcher::{key as bucket_key, path_tail, MatchClass};
use flashrail_match::prepared::{FileQuery, Word};
use flashrail_match::scope::SYSTEM;

use super::super::base::{BaseView, SUB};
use super::super::index::{ForceRoute, SearchBounds};
use super::super::order;
use super::super::publish::{settled, settled_folder, Published, Row, UnitView};
use super::super::records::{text, Kind};
use super::super::scan;
use super::super::scope::{step, Context as Rule};
use super::super::terms::{Cursor, Dict};
use super::super::tree::ANSWERS;
use super::one::{has_word_start, judging};
use super::path::{contains_lower, ends_with_lower, eq_lower, split_frag, starts_with_lower, FragSig};
use super::several::{mount_tail, spread_folder_bits};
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

/// One answering root of this unit in settings order.
struct LooseRoot {
    idx: u16,
    key: u64,
    written: String,
    written_lower: String,
    rule: Rule,
    base_ord: Option<u32>,
}

/// One root's resolved path reaching a specific folder (deduplicated by exact `folder_path`).
#[derive(Clone)]
struct FolderRootHit {
    root_idx: u16,
    folder_path: String,
    depth: u32,
    folder_demoted: bool,
    only_in_ok: bool,
}

#[derive(Clone)]
struct CachedFolder {
    key: u64,
    hits: Vec<FolderRootHit>,
}

impl CachedFolder {
    fn empty() -> Self {
        CachedFolder {
            key: u64::MAX,
            hits: Vec::new(),
        }
    }
}

/// 64-entry direct-mapped cache from `folder_key` to its entering root spellings (deduplicated
/// by exact `folder_path` in settings order).
struct LooseFolderCache {
    slots: Vec<CachedFolder>,
    last: CachedFolder,
}

impl LooseFolderCache {
    fn new() -> Self {
        LooseFolderCache {
            slots: vec![CachedFolder::empty(); 64],
            last: CachedFolder::empty(),
        }
    }

    #[inline]
    fn idx(folder: u64) -> usize {
        ((folder.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 58) as usize
    }

    fn lookup(
        &mut self,
        folder: u64,
        unit: &UnitView,
        base: &BaseView<'_>,
        roots: &[LooseRoot],
        only_in_prefixes: &[String],
    ) -> &[FolderRootHit] {
        if self.last.key == folder {
            return &self.last.hits;
        }
        let slot_i = Self::idx(folder);
        if self.slots[slot_i].key == folder {
            self.last = self.slots[slot_i].clone();
            return &self.last.hits;
        }

        // Climb once from `folder` up to `unit.tree.root` (or `0`), recording `(child, parent, name)`.
        let mut chain: Vec<(u64, u64, Vec<u8>)> = Vec::new();
        let mut cur = folder;
        while cur != 0 && chain.len() <= 4096 {
            let Some((parent, name)) = unit.tree.place_of(base, cur) else {
                break;
            };
            if parent == 0 {
                break;
            }
            chain.push((cur, parent, name));
            cur = parent;
        }

        let mut hits: Vec<FolderRootHit> = Vec::new();
        for root in roots {
            let start_pos = if root.key == folder {
                Some(0usize)
            } else {
                chain
                    .iter()
                    .position(|&(_, parent, _)| parent == root.key)
                    .map(|p| p + 1)
            };
            let Some(steps) = start_pos else {
                continue;
            };
            let mut rule = root.rule.clone();
            let mut path = root.written.clone();
            let mut depth = 0u32;
            let mut demoted = false;
            let mut saw_blind = false;
            let mut ok = true;
            for &(step_key, step_parent, ref step_name) in chain[..steps].iter().rev() {
                if !unit.tree.is_current(base, step_parent) {
                    saw_blind = true;
                }
                // An outer root crossing a blind parent cannot trust its stale `kind` to claim an
                // active named root ahead of that root's own walk (Seed 82).
                if saw_blind && unit.tree.roots.iter().any(|&(_, k)| k == step_key) {
                    ok = false;
                    break;
                }
                let Some(kind) = unit.tree.kind_of(base, step_key) else {
                    ok = false;
                    break;
                };
                let case = unit.tree.case_of(base, step_parent);
                let judged = step(&unit.scope, &unit.dates, &rule, case, step_name, kind);
                if !judged.ordinary {
                    ok = false;
                    break;
                }
                let Some(name_s) = text(step_name) else {
                    ok = false;
                    break;
                };
                if depth == 0 && SYSTEM.contains(&name_s) {
                    demoted = true;
                }
                path.push('\\');
                path.push_str(name_s);
                depth += 1;
                rule = judged.context;
            }
            if !ok {
                continue;
            }
            // Settings-order dedup by exact displayed folder path (matches `first_roots_first`).
            if hits.iter().any(|h| h.folder_path == path) {
                continue;
            }
            let only_in_ok = if only_in_prefixes.is_empty() {
                true
            } else {
                let s = settled_folder(&path);
                only_in_prefixes.iter().any(|pfx| {
                    let trimmed = pfx.trim_end_matches('\\');
                    s == trimmed || s.starts_with(pfx.as_str())
                })
            };
            hits.push(FolderRootHit {
                root_idx: root.idx,
                folder_path: path,
                depth,
                folder_demoted: demoted,
                only_in_ok,
            });
        }

        let entry = CachedFolder { key: folder, hits };
        self.slots[slot_i] = entry.clone();
        self.last = entry;
        &self.last.hits
    }
}

/// Union `PathMark` across all roots' spellings for one fragment in loose order (6.6 item 3).
struct UnionPathMark {
    head: Option<String>,
    last: String,
    sig: FragSig,
    marked: Vec<u64>,
    headend: Vec<u64>,
    s1: u64,
    heads: u64,
}

fn loose_path_ends_with(
    base: &BaseView<'_>,
    roots: &[LooseRoot],
    mut ord: u32,
    mut head: &str,
) -> bool {
    loop {
        if roots
            .iter()
            .any(|r| r.base_ord == Some(ord) && r.written_lower.ends_with(head))
        {
            return true;
        }
        if ord == 0 {
            return false;
        }
        let own = base
            .folder_entry(ord)
            .and_then(|r| text(base.entry(r).name))
            .unwrap_or("");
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
                let Some(rank) = base.folder_entry(ord) else {
                    return false;
                };
                ord = base.entry_folder(rank);
                head = h;
            }
            None => return ends_with_lower(own_s, head),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_union_path_mark(
    base: &BaseView<'_>,
    unit: &UnitView,
    roots: &[LooseRoot],
    frag: &str,
    bounds: SearchBounds,
    under: &Cell<Option<(u32, u64, u64)>>,
    stop: &mut dyn FnMut() -> bool,
    work: &mut SearchWork,
) -> Result<UnionPathMark, QueryErr> {
    let folders = base.folders();
    let word_len = (folders as usize).div_ceil(64).max(1);
    let (head, head_tail, last) = split_frag(frag);
    let mut marked = vec![0u64; word_len];
    let mut headend = if head.is_some() {
        vec![0u64; word_len]
    } else {
        Vec::new()
    };
    let sig = FragSig::new(frag);
    let every = bounds.every.max(1);
    let mut tick = 0u32;
    let mut s1_acc = 0i64;
    let mut heads_acc = 0i64;

    // Seed any base folder ordinal that is itself a root with a matching `written_lower`.
    for r in roots {
        if let Some(ord) = r.base_ord {
            if r.written_lower.contains(frag) {
                set_bit(&mut marked, ord);
            }
            if let Some(h) = head.as_deref() {
                if r.written_lower.ends_with(h) {
                    set_bit(&mut headend, ord);
                }
            }
        }
    }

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

        if ord > 0 {
            let par_marked = par.is_some_and(|p| get_bit(&marked, p));
            if head.is_none() {
                if par_marked {
                    set_bit(&mut marked, ord);
                } else if !get_bit(&marked, ord) {
                    if let Some(rank) = own_rank {
                        if sig.passes(base.sig(rank)) {
                            let own = text(base.entry(rank).name).unwrap_or("");
                            if contains_lower(own, frag) {
                                set_bit(&mut marked, ord);
                            }
                        }
                    }
                }
            } else {
                let own = own_rank
                    .and_then(|r| text(base.entry(r).name))
                    .unwrap_or("");
                let own_cow = if own.contains('/') {
                    std::borrow::Cow::Owned(own.replace('/', "\\"))
                } else {
                    std::borrow::Cow::Borrowed(own)
                };
                let own_s = own_cow.as_ref();
                if let Some(h) = head.as_deref() {
                    if !get_bit(&headend, ord)
                        && ends_with_lower(own_s, &head_tail)
                        && loose_path_ends_with(base, roots, ord, h)
                    {
                        set_bit(&mut headend, ord);
                    }
                }
                if par_marked
                    || (par.is_some_and(|p| get_bit(&headend, p))
                        && starts_with_lower(own_s, &last))
                {
                    set_bit(&mut marked, ord);
                }
            }
        }

        let ans = unit.tree.state_of(ord) & ANSWERS != 0;
        let cur_m = get_bit(&marked, ord);
        let cur_a = cur_m && ans;
        let par_a =
            par.is_some_and(|p| get_bit(&marked, p) && (unit.tree.state_of(p) & ANSWERS != 0));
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
                    heads_acc -= 1;
                }
            }
        }
    }

    Ok(UnionPathMark {
        head,
        last,
        sig,
        marked,
        headend,
        s1: s1_acc.max(0) as u64,
        heads: heads_acc.max(0) as u64,
    })
}

/// Zero-copy or owned post-spread union folder bit set for one word on a loose unit.
enum LooseWordBits<'a> {
    Stored(&'a [u8]),
    Owned(Vec<u64>),
}

impl LooseWordBits<'_> {
    #[inline]
    fn get(&self, ord: u32) -> bool {
        let i = ord as usize;
        match self {
            LooseWordBits::Stored(bytes) => {
                let b = i >> 3;
                b < bytes.len() && (bytes[b] & (1u8 << (i & 7))) != 0
            }
            LooseWordBits::Owned(words) => {
                let w = i >> 6;
                w < words.len() && (words[w] & (1u64 << (i & 63))) != 0
            }
        }
    }

    fn for_each_set<E>(
        &self,
        folders: u32,
        mut f: impl FnMut(u32) -> Result<bool, E>,
    ) -> Result<bool, E> {
        match self {
            LooseWordBits::Owned(words) => {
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
            LooseWordBits::Stored(bytes) => {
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

enum LooseWordFolders<'a> {
    Empty,
    Capped,
    Bits(u64, LooseWordBits<'a>),
}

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

/// Computes post-spread union folder bits for one word across all roots' spellings (6.6 item 3).
#[allow(clippy::too_many_arguments)]
fn build_loose_word_folders<'a>(
    base: &BaseView<'a>,
    dict: &Dict<'a>,
    word: &Word,
    roots: &[LooseRoot],
    bounds: SearchBounds,
    under: &Cell<Option<(u32, u64, u64)>>,
    work: &mut SearchWork,
    unit_work: &mut UnitWork,
) -> Result<LooseWordFolders<'a>, QueryErr> {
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
                        return Ok(LooseWordFolders::Capped);
                    }
                }
            } else {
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
                return Ok(LooseWordFolders::Capped);
            }
        }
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

    if word.joined.is_empty() {
        let mut mk = Vec::with_capacity(1 + MARKER.len());
        mk.push(b'f');
        mk.extend_from_slice(MARKER.as_bytes());
        if let Some(off) = dict.get(&mk) {
            sure_offs.push(off);
        }
    }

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

    // Union over all roots' spellings: `r_last` spreads 2 levels from `ord_r`, `r_prev` hits `ord_r`.
    let mut root_last_ords: Vec<u32> = Vec::new();
    let mut root_prev_ords: Vec<u32> = Vec::new();
    for r in roots {
        let Some(ord_r) = r.base_ord else {
            continue;
        };
        let (r_prev, r_last) = mount_tail(&r.written);
        if r_last.is_some_and(|c| judging(under, || word.begins_in(c))) {
            root_last_ords.push(ord_r);
        }
        if r_prev.is_some_and(|c| judging(under, || word.begins_in(c))) {
            root_prev_ords.push(ord_r);
        }
    }

    let mut sure_count = 0u64;
    for &off in &sure_offs {
        sure_count += u64::from(Cursor::count(post, off)?);
    }
    let mut maybe_count = 0u64;
    for &off in &maybe_offs {
        maybe_count += u64::from(Cursor::count(post, off)?);
    }
    let extra_own =
        sure_count + maybe_count + non_aligned_ords.len() as u64 + root_last_ords.len() as u64;

    if stored_slices.is_empty() && extra_own == 0 && root_prev_ords.is_empty() {
        return Ok(LooseWordFolders::Empty);
    }
    if stored_slices.len() == 1 && extra_own == 0 && root_prev_ords.is_empty() {
        let slice = stored_slices[0];
        let approx: u64 = slice.iter().map(|&b| u64::from(b.count_ones())).sum();
        return Ok(LooseWordFolders::Bits(approx, LooseWordBits::Stored(slice)));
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
        for ord in root_last_ords {
            set_bit(&mut own, ord);
        }
        spread_folder_bits(base, &mut own);
    }
    for ord in root_prev_ords {
        set_bit(&mut own, ord);
    }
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
    let total_set: u64 = own.iter().map(|w| u64::from(w.count_ones())).sum();
    if total_set == 0 {
        return Ok(LooseWordFolders::Empty);
    }
    Ok(LooseWordFolders::Bits(total_set, LooseWordBits::Owned(own)))
}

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
    work: &mut SearchWork,
) -> Result<WordNames, QueryErr> {
    let post = base.post_bytes();
    let pfx = base.pfx().ok_or(QueryErr::Corrupt)?;
    let force_routes = bounds.force == ForceRoute::Routes;

    let raw_str: String = word.lower.iter().collect();
    let joined_str: String = word.joined.iter().collect();
    let has_distinct_joined = !word.joined.is_empty() && word.joined != word.lower;

    let mut i_off = None;
    let mut p_off = None;
    let mut ip = 0u64;
    if word.lower.len() >= 2 {
        let mut two = String::with_capacity(8);
        two.push(word.lower[0]);
        two.push(word.lower[1]);
        let mut ik = Vec::with_capacity(1 + two.len());
        ik.push(b'i');
        ik.extend_from_slice(two.as_bytes());
        if let Some(off) = dict.get(&ik) {
            i_off = Some(off);
            ip += u64::from(Cursor::count(post, off)?);
        }
        let mut pk = Vec::with_capacity(1 + two.len());
        pk.push(b'p');
        pk.extend_from_slice(two.as_bytes());
        if let Some(off) = dict.get(&pk) {
            p_off = Some(off);
            ip += u64::from(Cursor::count(post, off)?);
        }
    }

    if !force_routes {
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
    let mut key_buf = Vec::with_capacity(64);

    let forms: [Option<(&str, &[char])>; 2] = [
        (!raw_str.is_empty()).then_some((raw_str.as_str(), word.lower.as_slice())),
        has_distinct_joined.then_some((joined_str.as_str(), word.joined.as_slice())),
    ];
    'forms: for form in forms.into_iter().flatten() {
        let (form_s, form_chars) = form;
        key_buf.clear();
        key_buf.push(b's');
        key_buf.extend_from_slice(form_s.as_bytes());
        dict.for_each_prefix(&key_buf, |_, off| {
            let cnt = u64::from(Cursor::count(post, off)?);
            s += cnt;
            offs.push(off);
            if !force_routes && (offs.len() > cursor_cap || s > cap) {
                dense = true;
                return Ok(false);
            }
            Ok(true)
        })?;
        if dense {
            break 'forms;
        }
        // Proper prefixes of `form` (e.g. `s` term `"s"` for `"sa"` matching `"s-ARO1166.txt"`).
        key_buf.clear();
        key_buf.push(b's');
        for &c in form_chars.iter().take(form_chars.len().saturating_sub(1)) {
            let mut b = [0u8; 4];
            key_buf.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            if let Some(off) = dict.get(&key_buf) {
                s += u64::from(Cursor::count(post, off)?);
                offs.push(off);
                if !force_routes && (offs.len() > cursor_cap || s > cap) {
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
        }
    }
    if !dense {
        if let Some(off) = dict.get(b"n") {
            s += u64::from(Cursor::count(post, off)?);
            offs.push(off);
        }
        offs.sort_unstable();
        offs.dedup();
    } else {
        offs.clear();
    }
    let _ = work;
    Ok(WordNames {
        offs,
        s,
        dense,
        i_off,
        p_off,
        ip,
    })
}

struct LooseRun<'a, F> {
    unit: &'a UnitView,
    base: BaseView<'a>,
    list_bytes: &'a [u8],
    slots: &'a [u8],
    paths: &'a PublishedPaths<'a>,
    fq: &'a FileQuery,
    word_strs: Vec<&'a str>,
    filters: &'a Filters,
    fast_facts: FastFacts,
    only_in_prefixes: Vec<String>,
    roots: Vec<LooseRoot>,
    fcache: LooseFolderCache,
    newest: bool,
    bucket_letter: Option<char>,
    multi_letters: Vec<char>,
    bounds: SearchBounds,
    under: &'a Cell<Option<(u32, u64, u64)>>,
    stop: &'a mut dyn FnMut() -> bool,
    judge_word: &'a mut F,
    work: &'a mut SearchWork,
    unit_work: UnitWork,
    stop_tick: u32,
    word_path_marks: Vec<UnionPathMark>,
}

impl<'a, F> LooseRun<'a, F>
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

    /// Evaluates one candidate (base or change) across all roots reaching its folder, re-checking
    /// `only_in`, `path:`, `path_tail` and `demoted` on each root's actual displayed path.
    #[allow(clippy::too_many_arguments)]
    fn eval_entry(
        &mut self,
        id: u64,
        folder_key: u64,
        name: &str,
        is_dir: bool,
        kib: u32,
        raw_time: u32,
        xh: u32,
        top: &mut Top,
    ) {
        if self.fast_facts.has_any {
            let ok = judging(self.under, || {
                self.fast_facts
                    .allows(self.filters, is_dir, kib, raw_time, xh, name)
            });
            if !ok {
                return;
            }
        }
        if let Some(letter) = self.bucket_letter {
            let ok = judging(self.under, || has_word_start(name, letter));
            if !ok {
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

        let utc_time = to_utc(raw_time, self.unit.time_bias);
        let name_len = name.chars().count() as u32;
        let n_words = self.fq.words.len();

        // Pre-judge single-word or no-name queries BEFORE touching the folder cache!
        let (pre_class, pre_ext_miss, pre_metric) = if n_words == 0 {
            let metric = if self.newest {
                u32::MAX - utc_time
            } else {
                name_len
            };
            if top.beaten_by_key(RankKey {
                class: None,
                demoted: false,
                ext_miss: false,
                metric,
            }) {
                return;
            }
            (None, false, metric)
        } else if n_words == 1 {
            self.work.class_tests += 1;
            let Some(class) = judging(self.under, || (self.judge_word)(&self.fq.words[0], name))
            else {
                return;
            };
            let ext_miss = !(class == MatchClass::TitleWord
                && !is_dir
                && judging(self.under, || has_extension(name, &self.fq.text)));
            if top.beaten_by_key(RankKey {
                class: Some(class),
                demoted: false,
                ext_miss,
                metric: name_len,
            }) {
                return;
            }
            (Some(class), ext_miss, name_len)
        } else {
            (None, false, name_len)
        };

        let hits_len = self
            .fcache
            .lookup(
                folder_key,
                self.unit,
                &self.base,
                &self.roots,
                &self.only_in_prefixes,
            )
            .len();
        if hits_len == 0 {
            return;
        }
        let has_paths = !self.filters.paths().is_empty();

        for hi in 0..hits_len {
            let (root_idx, only_in_ok, depth, folder_demoted) = {
                let h = &self.fcache.last.hits[hi];
                (h.root_idx, h.only_in_ok, h.depth, h.folder_demoted)
            };
            if !only_in_ok {
                continue;
            }
            let demoted = folder_demoted || (depth == 0 && SYSTEM.contains(&name));
            if n_words <= 1
                && top.beaten_by_key(RankKey {
                    class: pre_class,
                    demoted,
                    ext_miss: pre_ext_miss,
                    metric: pre_metric,
                })
            {
                continue;
            }
            let display_path = {
                let fp = &self.fcache.last.hits[hi].folder_path;
                let mut s = String::with_capacity(fp.len() + 1 + name.len());
                s.push_str(fp);
                s.push('\\');
                s.push_str(name);
                s
            };
            if has_paths {
                let sp = settled(&display_path);
                if !self
                    .filters
                    .paths()
                    .iter()
                    .all(|f| sp.contains(f.as_str()))
                {
                    continue;
                }
            }
            let (class_opt, ext_miss, metric) = if n_words <= 1 {
                (pre_class, pre_ext_miss, pre_metric)
            } else {
                let tail = path_tail(&display_path);
                self.work.class_tests += 1;
                let class = judging(self.under, || {
                    self.fq
                        .class(name, |w| tail.iter().any(|c| w.begins_in(c)))
                });
                let Some(class) = class else {
                    continue;
                };
                let ext_miss = !(class == MatchClass::TitleWord
                    && !is_dir
                    && judging(self.under, || {
                        self.word_strs.iter().any(|ws| has_extension(name, ws))
                    }));
                (Some(class), ext_miss, name_len)
            };
            let key = RankKey {
                class: class_opt,
                demoted,
                ext_miss,
                metric,
            };
            if top.beaten_by_key(key) {
                continue;
            }
            self.work.filter_passes += 1;
            let row = Row {
                unit: self.unit.unit,
                path: display_path.clone(),
                is_dir,
                kib,
                time: utc_time,
                demoted,
            };
            top.offer(
                TopEntry {
                    key,
                    unit: self.unit.unit,
                    strict_word: None,
                    is_base: false,
                    item: TopItem::Loose {
                        id,
                        root: root_idx,
                        row,
                    },
                    path: Some(display_path),
                },
                self.paths,
            );
        }
    }

    #[inline]
    fn eval_base(&mut self, rank: u32, top: &mut Top) {
        if !self.unit.tree.answers(&self.base, rank) {
            return;
        }
        if !self.word_path_marks.is_empty() {
            let ord = self.base.entry_folder(rank);
            let mut sig_opt: Option<(u64, u64, u64)> = None;
            for m in &self.word_path_marks {
                if get_bit(&m.marked, ord) {
                    continue;
                }
                if m.head.is_some() {
                    if !get_bit(&m.headend, ord) {
                        return;
                    }
                } else {
                    let sig = *sig_opt.get_or_insert_with(|| self.base.sig(rank));
                    if !m.sig.passes(sig) {
                        return;
                    }
                }
            }
        }
        let e = self.base.entry(rank);
        let Some(name) = text(e.name) else {
            return;
        };
        let is_dir = matches!(e.kind, Kind::Folder | Kind::Partial);
        let kib = if e.kind == Kind::File { e.kib } else { 0 };
        let xh = self.base.xh(rank);
        let folder_key = self.base.folder_key(e.folder);
        self.eval_entry(u64::from(rank), folder_key, name, is_dir, kib, e.time, xh, top);
    }

    /// Reads the loose unit's change list WHOLE in slot order (SECTION-F13B 6.2).
    fn scan_changes_whole(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let total_slots = self.slots.len() / 68;
        if total_slots == 0 {
            return Ok(());
        }
        let n_words = self.fq.words.len();
        let every = self.bounds.every.max(1);
        let mut tick = 0u32;
        let mut unit_changes = 0u64;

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

            // Slot facts pre-check.
            let kib_slot = u32::from_le_bytes(sl[48..52].try_into().expect("four"));
            let raw_time = u32::from_le_bytes(sl[52..56].try_into().expect("four"));
            let xh = u32::from_le_bytes(sl[56..60].try_into().expect("four"));
            if self.fast_facts.has_any && !self.fast_facts.slot_allows(kib_slot, raw_time, xh) {
                continue;
            }

            // Signature pre-check for named queries.
            if n_words >= 1 {
                let sig = (
                    u64::from_le_bytes(sl[0..8].try_into().expect("eight")),
                    u64::from_le_bytes(sl[8..16].try_into().expect("eight")),
                    u64::from_le_bytes(sl[16..24].try_into().expect("eight")),
                );
                self.work.sig_tests += 1;
                if n_words == 1 {
                    if !self.fq.words[0].sig.passes(sig) {
                        continue;
                    }
                } else if !self.fq.whole.sig.passes(sig)
                    && !self.fq.words.iter().any(|w| w.sig.passes(sig))
                {
                    continue;
                }
            }

            let folder = u64::from_le_bytes(sl[28..36].try_into().expect("eight"));
            let item = u32::from_le_bytes(sl[44..48].try_into().expect("four"));
            let Some(entry) = scan::entry_at(self.list_bytes, &self.base, record, item) else {
                return Err(QueryErr::Corrupt);
            };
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
            let id = (1u64 << 32) | u64::from(s);
            self.eval_entry(id, folder, name, is_dir, kib, entry.time, xh, top);
        }
        self.unit_work.unit_changes = unit_changes;
        Ok(())
    }

    /// Streams a counted side (`Ext`, `Time`, `Size`) on a loose unit.
    /// For `newest && Ext|Time`, cuts each time part (`< tdemoted` and `>= tdemoted`) independently
    /// with `demoted = false`.
    fn run_side(
        &mut self,
        sides: &super::sides::Sides,
        side: SideKind,
        budget: Option<u64>,
        top: &mut Top,
    ) -> Result<bool, QueryErr> {
        let base = self.base;
        let tree = &self.unit.tree;
        let empty_only_in = OnlyIn::default();
        let tdem = base.header.tdemoted;
        let ordered = self.newest && matches!(side, SideKind::Ext | SideKind::Time);
        let mut part0_beaten = false;
        let mut read = 0u64;
        let mut hit_budget = false;
        let mut dummy_work = SearchWork::default();

        stream_side(
            &base,
            tree,
            sides,
            &empty_only_in,
            side,
            &mut dummy_work,
            |rank, tpos_opt, _| {
                if let Some(lim) = budget {
                    if read >= lim {
                        hit_budget = true;
                        return Ok(false);
                    }
                }
                if ordered {
                    if let Some(tpos) = tpos_opt {
                        if tpos < tdem && part0_beaten {
                            return Ok(true);
                        }
                        if top.is_full() {
                            let utc_time = to_utc(base.entry(rank).time, self.unit.time_bias);
                            let key = RankKey {
                                class: None,
                                demoted: false,
                                ext_miss: false,
                                metric: u32::MAX - utc_time,
                            };
                            if top.beaten_by_key(key) {
                                if tpos < tdem {
                                    part0_beaten = true;
                                    return Ok(true);
                                }
                                return Ok(false);
                            }
                        }
                    }
                }
                self.check_stop()?;
                read += 1;
                self.work.base_read += 1;
                self.unit_work.base_read += 1;
                if self.fq.words.len() == 1 {
                    self.work.sig_tests += 1;
                    if !self.fq.words[0].sig.passes(base.sig(rank)) {
                        return Ok(true);
                    }
                } else if self.fq.words.len() >= 2 {
                    let sig = base.sig(rank);
                    self.work.sig_tests += 1;
                    if !self.fq.whole.sig.passes(sig)
                        && !self.fq.words.iter().any(|w| w.sig.passes(sig))
                    {
                        return Ok(true);
                    }
                }
                self.eval_base(rank, top);
                Ok(true)
            },
        )?;
        self.work.postings += dummy_work.postings;
        self.work.side_read += dummy_work.side_read;
        Ok(!hit_budget)
    }

    /// 2-part rank/time pass for no-name queries without `path:`.
    fn run_no_name_pass(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        let entries = self.base.entries();
        let every = self.bounds.every.max(1);
        if self.newest {
            let tdem = self.base.header.tdemoted;
            for (start, end) in [(0u32, tdem), (tdem, entries)] {
                let mut tpos = start;
                'part: while tpos < end {
                    let chunk_end = tpos.saturating_add(every).min(end);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while tpos < chunk_end {
                        let rank = self.base.time_rank(tpos);
                        if top.is_full() {
                            let utc_time =
                                to_utc(self.base.entry(rank).time, self.unit.time_bias);
                            if top.beaten_by_key(RankKey {
                                class: None,
                                demoted: false,
                                ext_miss: false,
                                metric: u32::MAX - utc_time,
                            }) {
                                break 'part;
                            }
                        }
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        self.eval_base(rank, top);
                        tpos += 1;
                    }
                }
            }
        } else {
            for part_off in [0usize, 256usize] {
                for len in 0..256usize {
                    if top.beaten_by_key(RankKey {
                        class: None,
                        demoted: false,
                        ext_miss: false,
                        metric: len as u32,
                    }) {
                        break;
                    }
                    let from = self.base.bucket_start(part_off + len);
                    let to = self.base.bucket_start(part_off + len + 1);
                    let mut rank = from;
                    while rank < to {
                        let chunk_end = rank.saturating_add(every).min(to);
                        if judging(self.under, || (self.stop)()) {
                            return Err(QueryErr::Stopped);
                        }
                        while rank < chunk_end {
                            self.work.base_read += 1;
                            self.work.pass_entries += 1;
                            self.unit_work.base_read += 1;
                            self.eval_base(rank, top);
                            rank += 1;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Runs no-name `path:` over union `PathMark`s with 2-part cuts.
    fn run_loose_path(&mut self, dict: &Dict<'_>, top: &mut Top) -> Result<(), QueryErr> {
        let entries = self.base.entries();
        let n = u64::from(entries);
        let share = u64::from(self.bounds.route_share.max(1));
        let eighth = n / share;

        let mut marks: Vec<UnionPathMark> = Vec::new();
        let mut used_sets = 0usize;
        let max_sets = self.bounds.bit_sets as usize;
        for frag in self.filters.paths() {
            let needed = if frag.contains('\\') { 2 } else { 1 };
            if used_sets + needed <= max_sets {
                let m = build_union_path_mark(
                    &self.base,
                    self.unit,
                    &self.roots,
                    frag,
                    self.bounds,
                    self.under,
                    self.stop,
                    self.work,
                )?;
                used_sets += needed;
                marks.push(m);
            }
        }

        if self.bounds.force == ForceRoute::Pass || marks.is_empty() {
            self.unit_work.ran_pass_or_side = true;
            return self.run_no_name_pass(top);
        }

        let drive = marks
            .iter()
            .enumerate()
            .min_by_key(|(_, m)| m.s1)
            .map_or(0, |(i, _)| i);
        let empty_only_in = OnlyIn::default();
        let sides = count_sides(
            &self.base,
            &self.unit.tree,
            dict,
            self.filters,
            self.unit.time_bias,
            &empty_only_in,
        )?;
        let s1 = marks[drive].s1;
        let heads = marks[drive].heads;
        let sep = marks[drive].head.is_some();
        let small = sides.list.first().copied();
        let ordered = |s: SideKind| self.newest && matches!(s, SideKind::Ext | SideKind::Time);
        let force_routes = self.bounds.force == ForceRoute::Routes;

        let take_small_side = match small {
            Some((c, _)) if c.saturating_mul(share) <= n => true,
            Some((c, _)) if force_routes && c <= s1 => true,
            _ => false,
        };

        if take_small_side {
            let (_, s) = small.expect("some");
            self.unit_work.ran_pass_or_side = true;
            self.run_side(&sides, s, None, top)?;
            return Ok(());
        }

        if s1 <= eighth || force_routes {
            if sep && heads <= eighth {
                self.unit_work.ran_pass_or_side = true;
                self.run_union_gather(&marks[drive], top)?;
                self.run_union_heads(&marks[drive], top)?;
            } else {
                self.unit_work.ran_stage_before_pass = true;
                self.unit_work.ran_pass_or_side = true;
                self.run_union_gather(&marks[drive], top)?;
                self.run_union_s2(&marks[drive], top)?;
            }
            return Ok(());
        }

        if let Some(&(_, ord_side)) = sides.list.iter().find(|&&(_, s)| ordered(s)) {
            self.unit_work.ran_pass_or_side = true;
            let done = self.run_side(&sides, ord_side, Some(eighth), top)?;
            if !done {
                self.unit_work.ran_stage_before_pass = true;
                self.run_union_both(&marks[drive], false, top)?;
            }
            return Ok(());
        }

        self.unit_work.ran_pass_or_side = true;
        let ran_heads = sep && heads <= eighth;
        if ran_heads {
            self.unit_work.ran_stage_before_pass = true;
            self.run_union_heads(&marks[drive], top)?;
        }
        self.run_union_both(&marks[drive], ran_heads, top)
    }

    fn run_union_gather(&mut self, m: &UnionPathMark, top: &mut Top) -> Result<(), QueryErr> {
        let base = self.base;
        let folders = base.folders();
        for (wi, &word) in m.marked.iter().enumerate() {
            let mut bits = word;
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
                    self.eval_base(item, top);
                }
            }
        }
        Ok(())
    }

    fn run_union_heads(&mut self, m: &UnionPathMark, top: &mut Top) -> Result<(), QueryErr> {
        let base = self.base;
        let folders = base.folders();
        for wi in 0..m.headend.len() {
            let mut bits = m.headend[wi] & !m.marked[wi];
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
                    if let Some(name) = text(e.name) {
                        let trimmed = name.trim_end().trim_end_matches('\\');
                        if trimmed.is_empty()
                            || name.contains('/')
                            || starts_with_lower(trimmed, &m.last)
                        {
                            self.eval_base(item, top);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn run_union_s2(&mut self, m: &UnionPathMark, top: &mut Top) -> Result<(), QueryErr> {
        let sep = m.head.is_some();
        let sig = m.sig;
        let entries = self.base.entries();
        let every = self.bounds.every.max(1);
        if !self.newest {
            for part_off in [0usize, 256usize] {
                for len in 0..256usize {
                    if top.beaten_by_key(RankKey {
                        class: None,
                        demoted: false,
                        ext_miss: false,
                        metric: len as u32,
                    }) {
                        break;
                    }
                    let from = self.base.bucket_start(part_off + len);
                    let to = self.base.bucket_start(part_off + len + 1);
                    let mut rank = from;
                    while rank < to {
                        let chunk_end = rank.saturating_add(every).min(to);
                        if judging(self.under, || (self.stop)()) {
                            return Err(QueryErr::Stopped);
                        }
                        while rank < chunk_end {
                            self.work.base_read += 1;
                            self.work.pass_entries += 1;
                            self.unit_work.base_read += 1;
                            if !sep {
                                self.work.sig_tests += 1;
                                if sig.passes(self.base.sig(rank)) {
                                    self.work.s2_sig_passes += 1;
                                    let fo = self.base.entry_folder(rank);
                                    if !get_bit(&m.marked, fo) {
                                        self.eval_base(rank, top);
                                    }
                                }
                            } else {
                                let fo = self.base.entry_folder(rank);
                                if !get_bit(&m.marked, fo) && get_bit(&m.headend, fo) {
                                    self.work.s2_sig_passes += 1;
                                    self.eval_base(rank, top);
                                }
                            }
                            rank += 1;
                        }
                    }
                }
            }
            return Ok(());
        }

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
                        if !get_bit(&m.marked, fo) {
                            self.eval_base(rank, top);
                        }
                    }
                    rank += 1;
                }
            }
        } else {
            let tdem = self.base.header.tdemoted;
            for (start, end) in [(0u32, tdem), (tdem, entries)] {
                let mut tpos = start;
                'part: while tpos < end {
                    let chunk_end = tpos.saturating_add(every).min(end);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while tpos < chunk_end {
                        let rank = self.base.time_rank(tpos);
                        if top.is_full() {
                            let utc_time =
                                to_utc(self.base.entry(rank).time, self.unit.time_bias);
                            if top.beaten_by_key(RankKey {
                                class: None,
                                demoted: false,
                                ext_miss: false,
                                metric: u32::MAX - utc_time,
                            }) {
                                break 'part;
                            }
                        }
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        let fo = self.base.entry_folder(rank);
                        if !get_bit(&m.marked, fo) && get_bit(&m.headend, fo) {
                            self.work.s2_sig_passes += 1;
                            self.eval_base(rank, top);
                        }
                        tpos += 1;
                    }
                }
            }
        }
        Ok(())
    }

    fn run_union_both(
        &mut self,
        m: &UnionPathMark,
        skip_headend: bool,
        top: &mut Top,
    ) -> Result<(), QueryErr> {
        let sep = m.head.is_some();
        let sig = m.sig;
        let entries = self.base.entries();
        let every = self.bounds.every.max(1);
        if !self.newest {
            for part_off in [0usize, 256usize] {
                for len in 0..256usize {
                    if top.beaten_by_key(RankKey {
                        class: None,
                        demoted: false,
                        ext_miss: false,
                        metric: len as u32,
                    }) {
                        break;
                    }
                    let from = self.base.bucket_start(part_off + len);
                    let to = self.base.bucket_start(part_off + len + 1);
                    let mut rank = from;
                    while rank < to {
                        let chunk_end = rank.saturating_add(every).min(to);
                        if judging(self.under, || (self.stop)()) {
                            return Err(QueryErr::Stopped);
                        }
                        while rank < chunk_end {
                            self.work.base_read += 1;
                            self.work.pass_entries += 1;
                            self.unit_work.base_read += 1;
                            let fo = self.base.entry_folder(rank);
                            if get_bit(&m.marked, fo) {
                                self.eval_base(rank, top);
                            } else if !sep {
                                self.work.sig_tests += 1;
                                if sig.passes(self.base.sig(rank)) {
                                    self.eval_base(rank, top);
                                }
                            } else if !skip_headend && get_bit(&m.headend, fo) {
                                self.eval_base(rank, top);
                            }
                            rank += 1;
                        }
                    }
                }
            }
        } else {
            let tdem = self.base.header.tdemoted;
            for (start, end) in [(0u32, tdem), (tdem, entries)] {
                let mut tpos = start;
                'part: while tpos < end {
                    let chunk_end = tpos.saturating_add(every).min(end);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while tpos < chunk_end {
                        let rank = self.base.time_rank(tpos);
                        if top.is_full() {
                            let utc_time =
                                to_utc(self.base.entry(rank).time, self.unit.time_bias);
                            if top.beaten_by_key(RankKey {
                                class: None,
                                demoted: false,
                                ext_miss: false,
                                metric: u32::MAX - utc_time,
                            }) {
                                break 'part;
                            }
                        }
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        let fo = self.base.entry_folder(rank);
                        if get_bit(&m.marked, fo) {
                            self.eval_base(rank, top);
                        } else if !sep {
                            self.work.sig_tests += 1;
                            if sig.passes(self.base.sig(rank)) {
                                self.eval_base(rank, top);
                            }
                        } else if !skip_headend && get_bit(&m.headend, fo) {
                            self.eval_base(rank, top);
                        }
                        tpos += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// Merges sorted rank posting lists with independent 2-part cuts using `demoted = false`.
    fn merge_postings_two_parts(
        &mut self,
        offs: &[u64],
        floor: MatchClass,
        floor_miss: bool,
        check_sig: impl Fn((u64, u64, u64), u32) -> bool,
        top: &mut Top,
    ) -> Result<(), QueryErr> {
        if offs.is_empty() {
            return Ok(());
        }
        let post = self.base.post_bytes();
        let demoted_start = self.base.bucket_start(256);
        let mut cursors: Vec<Cursor> = Vec::with_capacity(offs.len());
        let mut heap: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::with_capacity(offs.len());
        for (i, &off) in offs.iter().enumerate() {
            let mut cur = Cursor::open(post, off)?;
            if let Some(r) = cur.try_next(post)? {
                self.work.postings += 1;
                heap.push(Reverse((r, i)));
            }
            cursors.push(cur);
        }
        let mut last: Option<u32> = None;
        let mut part0_beaten = false;
        while let Some(Reverse((rank, idx))) = heap.pop() {
            if let Some(next) = cursors[idx].try_next(post)? {
                self.work.postings += 1;
                heap.push(Reverse((next, idx)));
            }
            if last == Some(rank) {
                continue;
            }
            last = Some(rank);
            if rank < demoted_start && part0_beaten {
                continue;
            }
            self.check_stop()?;
            if top.is_full() {
                let len = order::chars(self.base.entry(rank).name) as u32;
                let key = RankKey {
                    class: Some(floor),
                    demoted: false,
                    ext_miss: floor_miss,
                    metric: len,
                };
                if top.beaten_by_key(key) {
                    if rank < demoted_start {
                        part0_beaten = true;
                        continue;
                    }
                    break;
                }
            }
            self.work.base_read += 1;
            self.unit_work.base_read += 1;
            let sig = self.base.sig(rank);
            self.work.sig_tests += 1;
            if check_sig(sig, rank) {
                self.eval_base(rank, top);
            }
        }
        Ok(())
    }

    /// Runs a 1-word query on a loose unit with 2-part cuts (6.6).
    fn run_loose_one(&mut self, dict: &Dict<'_>, top: &mut Top) -> Result<(), QueryErr> {
        let w = &self.fq.words[0];
        let post = self.base.post_bytes();
        let empty_only_in = OnlyIn::default();
        let sides = if !self.filters.asked_for_nothing() {
            Some(count_sides(
                &self.base,
                &self.unit.tree,
                dict,
                self.filters,
                self.unit.time_bias,
                &empty_only_in,
            )?)
        } else {
            None
        };
        if self.bounds.force != ForceRoute::Pass {
            if let Some((cnt, kind)) = sides.as_ref().and_then(|s| s.list.first().copied()) {
                if cnt <= u64::from(self.bounds.side_cap) {
                    self.unit_work.ran_pass_or_side = true;
                    self.run_side(sides.as_ref().expect("some"), kind, None, top)?;
                    return Ok(());
                }
            }
        }

        // Exact postings (`w` + `b"n"`).
        let exact_str: String = w.joined.iter().collect();
        let mut exact_offs: Vec<u64> = Vec::new();
        if !exact_str.is_empty() {
            let mut wk = Vec::with_capacity(1 + exact_str.len());
            wk.push(b'w');
            wk.extend_from_slice(exact_str.as_bytes());
            if let Some(off) = dict.get(&wk) {
                exact_offs.push(off);
            }
        }
        if let Some(off) = dict.get(b"n") {
            exact_offs.push(off);
        }
        for off in exact_offs {
            let mut cur = Cursor::open(post, off)?;
            while let Some(rank) = cur.try_next(post)? {
                self.check_stop()?;
                self.work.postings += 1;
                self.work.exact += 1;
                self.work.base_read += 1;
                self.unit_work.exact += 1;
                self.unit_work.base_read += 1;
                self.eval_base(rank, top);
            }
        }

        // Extension seeds (D314).
        let mut ext_open = false;
        let ext_low = self.fq.text.to_ascii_lowercase();
        if !ext_low.is_empty() {
            let mut xk = Vec::with_capacity(1 + ext_low.len());
            xk.push(b'x');
            xk.extend_from_slice(ext_low.as_bytes());
            if let Some(off) = dict.get(&xk) {
                let cnt = u64::from(Cursor::count(post, off)?);
                if cnt <= u64::from(self.bounds.seed_cap) {
                    let mut cur = Cursor::open(post, off)?;
                    while let Some(tpos) = cur.try_next(post)? {
                        self.check_stop()?;
                        let rank = self.base.time_rank(tpos);
                        self.work.postings += 1;
                        self.work.seeds += 1;
                        self.work.base_read += 1;
                        self.unit_work.seeds += 1;
                        self.unit_work.base_read += 1;
                        self.work.sig_tests += 1;
                        if w.sig.passes(self.base.sig(rank)) {
                            self.eval_base(rank, top);
                        }
                    }
                } else if self.bounds.force != ForceRoute::Routes {
                    ext_open = true;
                }
            }
        }

        if self.bounds.force != ForceRoute::Pass {
            let wn = collect_word_names(
                &self.base,
                dict,
                w,
                u64::from(self.bounds.dense),
                self.bounds,
                self.work,
            )?;
            let total_counted = wn.s + wn.ip;
            let entries = u64::from(self.base.entries());
            let use_routes = self.bounds.force == ForceRoute::Routes
                || (!wn.dense
                    && total_counted <= entries / u64::from(self.bounds.route_share.max(1)));
            if use_routes {
                self.unit_work.one_word_counted = total_counted;
                let wsig = w.sig.clone();
                self.merge_postings_two_parts(
                    &wn.offs,
                    MatchClass::TitleWord,
                    !ext_open,
                    |sig, _| wsig.passes(sig),
                    top,
                )?;
                if let Some(off) = wn.i_off {
                    self.merge_postings_two_parts(
                        &[off],
                        MatchClass::TitleWordStarts,
                        true,
                        |sig, _| wsig.passes(sig),
                        top,
                    )?;
                }
                if let Some(off) = wn.p_off {
                    self.merge_postings_two_parts(
                        &[off],
                        MatchClass::TitleSubsequence,
                        true,
                        |sig, _| wsig.passes(sig),
                        top,
                    )?;
                }
                return Ok(());
            }
        }

        // 2-part rank pass with `demoted = false` cuts!
        self.unit_work.ran_pass_or_side = true;
        let word_chars = w.lower.len() as u32;
        let every = self.bounds.every.max(1);
        let wsig = w.sig.clone();
        for part_off in [0usize, 256usize] {
            for len in 0..256usize {
                let b_idx = part_off + len;
                let maxmarks = self.base.maxmarks(b_idx);
                let can_exact = (len as u32) <= word_chars.saturating_add(maxmarks);
                if !can_exact
                    && top.beaten_by_key(RankKey {
                        class: Some(MatchClass::TitleWord),
                        demoted: false,
                        ext_miss: !ext_open,
                        metric: len as u32,
                    })
                {
                    break;
                }
                let from = self.base.bucket_start(b_idx);
                let to = self.base.bucket_start(b_idx + 1);
                let mut rank = from;
                while rank < to {
                    let chunk_end = rank.saturating_add(every).min(to);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while rank < chunk_end {
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        self.work.sig_tests += 1;
                        if wsig.passes(self.base.sig(rank)) {
                            self.eval_base(rank, top);
                        }
                        rank += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// Runs a multi-word query (`2..=64` words) on a loose unit with union folder bits and
    /// 2-part cuts (6.6).
    fn run_loose_several(&mut self, dict: &Dict<'_>, top: &mut Top) -> Result<(), QueryErr> {
        let entries = self.base.entries();
        let n_words = self.fq.words.len();
        let full_mask: u64 = if n_words == 64 {
            u64::MAX
        } else {
            (1u64 << n_words) - 1
        };

        // Union folder bit sets across all roots' spellings (up to `bounds.bit_sets`).
        let mut ready_sets: Vec<(u64, usize, LooseWordBits<'_>)> = Vec::new();
        let mut open_mask = 0u64;
        for (i, w) in self.fq.words.iter().enumerate() {
            match build_loose_word_folders(
                &self.base,
                dict,
                w,
                &self.roots,
                self.bounds,
                self.under,
                self.work,
                &mut self.unit_work,
            )? {
                LooseWordFolders::Empty => {}
                LooseWordFolders::Capped => open_mask |= 1u64 << i,
                LooseWordFolders::Bits(cnt, bits) => ready_sets.push((cnt, i, bits)),
            }
        }
        ready_sets.sort_by_key(|(cnt, _, _)| *cnt);
        let max_sets = self.bounds.bit_sets as usize;
        let mut sets: Vec<(usize, LooseWordBits<'_>)> =
            Vec::with_capacity(ready_sets.len().min(max_sets));
        for (idx, (_, wi, bits)) in ready_sets.into_iter().enumerate() {
            if idx < max_sets {
                sets.push((wi, bits));
            } else {
                open_mask |= 1u64 << wi;
            }
        }

        let empty_only_in = OnlyIn::default();
        let sides = if !self.filters.asked_for_nothing() {
            Some(count_sides(
                &self.base,
                &self.unit.tree,
                dict,
                self.filters,
                self.unit.time_bias,
                &empty_only_in,
            )?)
        } else {
            None
        };
        if self.bounds.force != ForceRoute::Pass {
            if let Some((cnt, kind)) = sides.as_ref().and_then(|s| s.list.first().copied()) {
                if cnt <= u64::from(self.bounds.side_cap) {
                    self.unit_work.ran_pass_or_side = true;
                    self.run_side(sides.as_ref().expect("some"), kind, None, top)?;
                    return Ok(());
                }
            }
        }

        // Exact postings (`w` whole + repeat + `b"n"`).
        let post = self.base.post_bytes();
        let mut exact_offs: Vec<u64> = Vec::new();
        let whole_j: String = self.fq.whole.joined.iter().collect();
        if !whole_j.is_empty() {
            let mut wk = Vec::with_capacity(1 + whole_j.len());
            wk.push(b'w');
            wk.extend_from_slice(whole_j.as_bytes());
            if let Some(off) = dict.get(&wk) {
                exact_offs.push(off);
            }
        }
        if let Some(first_j) = self.fq.words.first().map(|w| &w.joined) {
            if !first_j.is_empty() && self.fq.words.iter().all(|w| &w.joined == first_j) {
                let mut wk = Vec::with_capacity(1 + first_j.len() * 4);
                wk.push(b'w');
                let s: String = first_j.iter().collect();
                wk.extend_from_slice(s.as_bytes());
                if let Some(off) = dict.get(&wk) {
                    exact_offs.push(off);
                }
            }
        }
        if let Some(off) = dict.get(b"n") {
            exact_offs.push(off);
        }
        exact_offs.sort_unstable();
        exact_offs.dedup();
        for off in exact_offs {
            let mut cur = Cursor::open(post, off)?;
            while let Some(rank) = cur.try_next(post)? {
                self.check_stop()?;
                self.work.postings += 1;
                self.work.exact += 1;
                self.work.base_read += 1;
                self.unit_work.exact += 1;
                self.unit_work.base_read += 1;
                self.eval_base(rank, top);
            }
        }

        // Extension seeds (D314).
        let mut ext_open = false;
        let mut seen_ext: Vec<String> = Vec::new();
        for wi in 0..self.word_strs.len() {
            let low = self.word_strs[wi].to_ascii_lowercase();
            if seen_ext.contains(&low) {
                continue;
            }
            seen_ext.push(low.clone());
            let mut xk = Vec::with_capacity(1 + low.len());
            xk.push(b'x');
            xk.extend_from_slice(low.as_bytes());
            if let Some(off) = dict.get(&xk) {
                let cnt = u64::from(Cursor::count(post, off)?);
                if cnt <= u64::from(self.bounds.seed_cap) {
                    let mut cur = Cursor::open(post, off)?;
                    while let Some(tpos) = cur.try_next(post)? {
                        self.check_stop()?;
                        let rank = self.base.time_rank(tpos);
                        self.work.postings += 1;
                        self.work.seeds += 1;
                        self.work.base_read += 1;
                        self.unit_work.seeds += 1;
                        self.unit_work.base_read += 1;
                        self.eval_base(rank, top);
                    }
                } else if self.bounds.force != ForceRoute::Routes {
                    ext_open = true;
                }
            }
        }

        let base = self.base;
        let fq = self.fq;
        let filter_sig = |sig: (u64, u64, u64), rank: u32| -> bool {
            let mut nm = 0u64;
            for (i, w) in fq.words.iter().enumerate() {
                if w.sig.passes(sig) {
                    nm |= 1u64 << i;
                }
            }
            if nm == full_mask || fq.whole.sig.passes(sig) {
                return true;
            }
            if nm == 0 {
                return false;
            }
            let ord = base.entry_folder(rank);
            let mut fm = open_mask;
            for (i, bits) in &sets {
                if bits.get(ord) {
                    fm |= 1u64 << i;
                }
            }
            (nm | fm) == full_mask
        };

        // Try Stage 1 + Stage 2 driven by smallest `s + B` word when under `entries / route_share`.
        let share = u64::from(self.bounds.route_share.max(1));
        let budget = u64::from(entries) / share;
        if self.bounds.force != ForceRoute::Pass {
            let mut best_driver: Option<(u64, usize, WordNames)> = None;
            for (wi, w) in self.fq.words.iter().enumerate() {
                if (open_mask >> wi) & 1 != 0 {
                    continue;
                }
                let wn = collect_word_names(
                    &self.base,
                    dict,
                    w,
                    u64::from(self.bounds.dense),
                    self.bounds,
                    self.work,
                )?;
                if wn.dense {
                    continue;
                }
                let b_entries = sets
                    .iter()
                    .find(|(idx, _)| *idx == wi)
                    .map_or(0u64, |(_, bits)| {
                        let mut acc = 0u64;
                        let _ = bits.for_each_set::<()>(self.base.folders(), |ord| {
                            if self.unit.tree.state_of(ord) & ANSWERS != 0 {
                                acc += (self.base.items(ord).len() / 4) as u64;
                            }
                            Ok(true)
                        });
                        acc
                    });
                let total = wn.s + wn.ip + b_entries;
                if self.bounds.force == ForceRoute::Routes || total <= budget {
                    if best_driver.as_ref().is_none_or(|(c, _, _)| total < *c) {
                        best_driver = Some((total, wi, wn));
                    }
                }
            }
            if let Some((_, wi, wn)) = best_driver {
                self.unit_work.ran_pass_or_side = true;
                self.merge_postings_two_parts(
                    &wn.offs,
                    MatchClass::TitleWord,
                    !ext_open,
                    filter_sig,
                    top,
                )?;
                if let Some((_, bits)) = sets.iter().find(|(idx, _)| *idx == wi) {
                    let folders = base.folders();
                    let tree = &self.unit.tree;
                    bits.for_each_set::<QueryErr>(folders, |ord| {
                        if tree.state_of(ord) & ANSWERS != 0 {
                            let items = base.items(ord);
                            for at in 0..items.len() / 4 {
                                let item = BaseView::item(items, at);
                                if item & SUB == 0 {
                                    self.check_stop()?;
                                    self.work.base_read += 1;
                                    self.unit_work.base_read += 1;
                                    let sig = base.sig(item);
                                    self.work.sig_tests += 1;
                                    if filter_sig(sig, item) {
                                        self.eval_base(item, top);
                                    }
                                }
                            }
                        }
                        Ok(true)
                    })?;
                }
                if let Some(off) = wn.i_off {
                    self.merge_postings_two_parts(
                        &[off],
                        MatchClass::TitleWordStarts,
                        true,
                        filter_sig,
                        top,
                    )?;
                }
                if let Some(off) = wn.p_off {
                    self.merge_postings_two_parts(
                        &[off],
                        MatchClass::TitleSubsequence,
                        true,
                        filter_sig,
                        top,
                    )?;
                }
                return Ok(());
            }
        }

        // 2-part rank pass with union folder bits + `demoted = false` cut!
        self.unit_work.ran_pass_or_side = true;
        let whole_chars = self.fq.whole.lower.len() as u32;
        let every = self.bounds.every.max(1);
        for part_off in [0usize, 256usize] {
            for len in 0..256usize {
                let b_idx = part_off + len;
                let maxmarks = self.base.maxmarks(b_idx);
                let can_exact = (len as u32) <= whole_chars.saturating_add(maxmarks);
                if !can_exact
                    && top.beaten_by_key(RankKey {
                        class: Some(MatchClass::TitleWord),
                        demoted: false,
                        ext_miss: !ext_open,
                        metric: len as u32,
                    })
                {
                    break;
                }
                let from = self.base.bucket_start(b_idx);
                let to = self.base.bucket_start(b_idx + 1);
                let mut rank = from;
                while rank < to {
                    let chunk_end = rank.saturating_add(every).min(to);
                    if judging(self.under, || (self.stop)()) {
                        return Err(QueryErr::Stopped);
                    }
                    while rank < chunk_end {
                        self.work.base_read += 1;
                        self.work.pass_entries += 1;
                        self.unit_work.base_read += 1;
                        let sig = base.sig(rank);
                        self.work.sig_tests += 1;
                        if filter_sig(sig, rank) {
                            self.eval_base(rank, top);
                        }
                        rank += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// Fallback 2-part pass for queries with `> 64` words (rare edge case, replaces walk).
    fn run_many_words_pass(&mut self, top: &mut Top) -> Result<(), QueryErr> {
        self.unit_work.ran_pass_or_side = true;
        let every = self.bounds.every.max(1);
        let entries = self.base.entries();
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
                let sig = self.base.sig(rank);
                self.work.sig_tests += 1;
                if self.fq.whole.sig.passes(sig)
                    || self.fq.words.iter().any(|w| w.sig.passes(sig))
                {
                    self.eval_base(rank, top);
                }
                rank += 1;
            }
        }
        Ok(())
    }
}

/// Runs a loose-order (or `> 64`-word) search over one unit (SECTION-F13B 6.6).
#[allow(clippy::too_many_arguments)]
pub(super) fn search_loose<F>(
    value: &Published,
    unit: &UnitView,
    store: &dyn Storage,
    slots: &[u8],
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
    let list_bytes = match unit.list {
        Some(map) => store.mapped(map)?,
        None => &[],
    };
    let fast_facts = FastFacts::new(filters, unit.time_bias);
    if fast_facts.impossible {
        return Ok(());
    }

    // Collect answering roots for this unit in settings order.
    let mut roots: Vec<LooseRoot> = Vec::new();
    for (idx, r) in value.roots.iter().enumerate() {
        if r.unit != unit.unit {
            continue;
        }
        let Some(rule) = unit
            .tree
            .context_of(&base, &unit.scope, &unit.dates, r.key)
        else {
            continue;
        };
        let written = r.written.trim_end_matches(['\\', '/']).to_string();
        let written_lower = settled_folder(&written);
        let base_ord = base.ordinal(r.key);
        roots.push(LooseRoot {
            idx: idx as u16,
            key: r.key,
            written,
            written_lower,
            rule,
            base_ord,
        });
    }
    if roots.is_empty() {
        return Ok(());
    }

    let only_in_prefixes: Vec<String> = only_in_raw
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut p = settled(s);
            p.push('\\');
            p
        })
        .collect();
    let newest = fq.words.is_empty() && filters.sorts_newest_first();
    let word_strs: Vec<&str> = fq.text.split_whitespace().collect();
    let bucket_letter = if bucket && fq.words.len() == 1 {
        judging(under, || bucket_key(&fq.text))
    } else {
        None
    };
    let multi_letters = if bucket && fq.words.len() >= 2 {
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

    let mut run = LooseRun {
        unit,
        base,
        list_bytes,
        slots,
        paths,
        fq,
        word_strs,
        filters,
        fast_facts,
        only_in_prefixes,
        roots,
        fcache: LooseFolderCache::new(),
        newest,
        bucket_letter,
        multi_letters,
        bounds,
        under,
        stop,
        judge_word,
        work,
        unit_work: UnitWork::default(),
        stop_tick: 0,
        word_path_marks: Vec::new(),
    };

    // Always read the change list whole first.
    run.scan_changes_whole(top)?;

    if base.entries() > 0 {
        let dict = Dict::open(base.terms_bytes(), base.header.terms)?;
        if fq.words.is_empty() {
            if !filters.paths().is_empty() {
                run.run_loose_path(&dict, top)?;
            } else {
                let empty_only_in = OnlyIn::default();
                let sides = count_sides(
                    &base,
                    &unit.tree,
                    &dict,
                    filters,
                    unit.time_bias,
                    &empty_only_in,
                )?;
                let n = u64::from(base.entries());
                let share = u64::from(bounds.route_share.max(1));
                let small = sides.list.first().copied();
                if bounds.force != ForceRoute::Pass
                    && small.is_some_and(|(c, _)| c.saturating_mul(share) <= n)
                {
                    let (_, s) = small.expect("some");
                    run.unit_work.ran_pass_or_side = true;
                    run.run_side(&sides, s, None, top)?;
                } else {
                    run.unit_work.ran_pass_or_side = true;
                    run.run_no_name_pass(top)?;
                }
            }
        } else {
            // Precompute union `path:` superset marks for words + `path:` so dense words like
            // `"a path:sill"` skip non-matching folders before folder-chain lookup / path build.
            if !filters.paths().is_empty() {
                let mut used = 0usize;
                // Keep room inside `bounds.bit_sets` for multi-word folder bit sets too.
                let path_cap = if fq.words.len() == 1 {
                    bounds.bit_sets as usize
                } else {
                    (bounds.bit_sets as usize).min(4)
                };
                for frag in filters.paths() {
                    let need = if frag.contains('\\') { 2 } else { 1 };
                    if used + need <= path_cap {
                        let m = build_union_path_mark(
                            &run.base,
                            run.unit,
                            &run.roots,
                            frag,
                            run.bounds,
                            run.under,
                            run.stop,
                            run.work,
                        )?;
                        used += need;
                        run.word_path_marks.push(m);
                    }
                }
            }
            if fq.words.len() == 1 {
                run.run_loose_one(&dict, top)?;
            } else if fq.words.len() <= 64 {
                run.run_loose_several(&dict, top)?;
            } else {
                run.run_many_words_pass(top)?;
            }
        }
    }

    if bounds.force == ForceRoute::None {
        run.unit_work.assert_bound(base.entries(), bounds);
    }
    Ok(())
}
