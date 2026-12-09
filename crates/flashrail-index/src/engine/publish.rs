//! What a publish hands the search side, and the search side itself (design 4.2, 7).
//!
//! After each batch the writer derives each unit's current tree and hands the search side one
//! value naming the base `n` and list `k` it came from, with the folder state, the dead bits and
//! the places of the folders with records. The search side maps the pair before it uses the
//! value, brings its scan array up to date (entries that stopped answering leave, new ones are
//! anchored in the base's rank and time orders, and are all it writes), and answers.
//!
//! Its answers are the base entries alive by the design's liveness (their folder at its base
//! place, their dead bit clear) and the change entries, below each named root, judged and
//! ordered as `Catalog::search_at` does with the path built as a string: H, the routes over the
//! base (card F1.3), replaces the full pass and keeps the order.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, RwLock};

use flashrail_match::matcher::MatchClass;
use flashrail_match::scope::SYSTEM;

use super::base::{Base, BaseView, F_DEMOTED, SUB};
use super::index::{guarded, SearchBounds};
use super::order;
use super::records::{text, EntryIn, Kind};
pub use super::scan::SCAN_ENTRY;
use super::scan::{entries, stale, Next, Scan};
use super::scope::{step, Context as Rule, Dates, UnitScope};
use super::search::sides::to_utc;
use super::search::{query_published, SearchWork, Stopped};
use super::tree::{Tree, HERE};
use crate::platform::{MapId, Storage, StoreError};

/// A named root as the search walks it: its unit, its folder's key, and its spelling as
/// written, which every row below it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootAt {
    pub unit: u32,
    pub key: u64,
    pub written: String,
}

/// One unit of a publish.
#[derive(Clone, Debug)]
pub struct UnitView {
    pub unit: u32,
    /// Display mount path without trailing separator (`C:`, `C:\Sub`).
    pub mount: String,
    pub n: u64,
    pub k: u64,
    pub present: bool,
    pub base: Arc<Base>,
    pub tree: Arc<Tree>,
    /// The mappings of the pair it names: every base file and the list.
    pub maps: Vec<MapId>,
    /// The list's, when it has one.
    pub list: Option<MapId>,
    /// The unit's scope and table at this publish, which the walk's `step` reads.
    pub scope: UnitScope,
    pub dates: Dates,
    /// Whether the base's bits, demotion, hashes and root spellings match this publish
    /// (SECTION-F13B 1).
    pub strict: bool,
    /// FAT local-to-UTC bias in seconds (0 for NTFS and exFAT; SECTION-F13B 6.7).
    pub time_bias: i32,
}

impl UnitView {
    /// Its list's bytes.
    fn list<'a>(&self, store: &'a dyn Storage) -> Result<&'a [u8], StoreError> {
        match self.list {
            Some(map) => store.mapped(map),
            None => Ok(&[]),
        }
    }
}

/// A publish (design 4.2).
#[derive(Clone, Debug)]
pub struct Published {
    pub generation: u64,
    pub units: Vec<UnitView>,
    pub roots: Vec<RootAt>,
    /// The system folders at depth one below a root: demoted, or left out.
    pub drop_system: bool,
}

/// Borrowed view of one indexed entry handed to [`Search::query_filtered_with_snapshot`]'s
/// `accept` predicate so rejected entries allocate zero strings (F1.7).
///
/// Contract: when [`Search::query_filtered_with_snapshot`] is called with `need_folder == false`
/// and both `only_in` and query operators are empty, the fast sequential pass only populates
/// `unit`, `name`, and `is_dir` on `Candidate` (leaving `folder` empty and `kib`/`time`/`demoted`
/// as placeholders) and resolves the full folder path, facts, ownership, and demotion only on
/// matches; `accept` must be pure and only inspect `unit`/`name`/`is_dir` in that mode.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub unit: u32,
    pub folder: &'a str,
    pub name: &'a str,
    pub is_dir: bool,
    pub kib: u32,
    pub time: u32,
    pub demoted: bool,
}

impl Candidate<'_> {
    /// Allocates the entry's full `folder\name` path on demand (only needed when matching on the
    /// full path, e.g. `match_path`).
    pub fn path(&self) -> String {
        if self.folder.is_empty() {
            self.name.to_string()
        } else {
            format!("{}\\{}", self.folder, self.name)
        }
    }
}

/// One row, as an answer reports it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Row {
    pub unit: u32,
    pub path: String,
    pub is_dir: bool,
    pub kib: u32,
    pub time: u32,
    pub demoted: bool,
}

impl Row {
    pub fn name(&self) -> &str {
        self.path.rsplit(['\\', '/']).next().unwrap_or(&self.path)
    }
}

/// What the search side's upkeep cost, for the gates (S11, design 4.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Anchoring {
    /// Tree descents: one a folder with records whose entries were anchored.
    pub descents: u64,
    /// Binary searches of a folder's path keys, one a level of a descent and one an entry.
    pub key_searches: u64,
    /// Binary searches of the rank and time orders: two an entry.
    pub order_searches: u64,
    /// Entries anchored.
    pub anchored: u64,
    /// Entries that left.
    pub left: u64,
}

/// A query as it was asked, its limit aside.
type Asked = (String, Vec<String>, u32, i32, bool);

/// How many queries' answers are kept (S2).
pub const ANSWERS: usize = 64;

/// What the writer and the search side share: the value published and not yet mapped, the
/// value mapped, and the scan array. In the product the search thread holds its own half; here
/// one thread runs both, as the harness drives them.
pub struct Shared {
    /// The newest value the writer handed over.
    pub pending: Option<Arc<Published>>,
    /// The value the search side mapped and answers from.
    pub mapped: Option<Arc<Published>>,
    /// What the pending value changes of the scan array.
    pub next: Option<Next>,
    /// The scan array of the value mapped.
    pub scan: Scan,
    /// Search thresholds carried from [`super::index::Bounds`] (SECTION-F13B 6.8).
    pub search_bounds: SearchBounds,
    /// Units whose bytes did not decode for a query, tagged with the `(unit, n, k)` pair that
    /// failed: `heal` withdraws the unit only while that pair is still current (SECTION-F13B 6.9).
    pub sick: BTreeSet<(u32, u64, u64)>,
    pub anchoring: Anchoring,
    rows: Option<(u64, Arc<Vec<Row>>)>,
    /// The last queries' answers, each at its asked limit (SECTION-F13B 6.7; replaces MERGED
    /// 19709 / C4a3c 7.7 & 7.17 `max(limit, 200)`): a shorter limit's answer is its prefix, a
    /// wider ask queries again unless the cached answer already had fewer rows than its limit.
    answers: VecDeque<(Asked, usize, Arc<Vec<Row>>)>,
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            pending: None,
            mapped: None,
            next: None,
            scan: Scan::default(),
            search_bounds: SearchBounds::FULL,
            sick: BTreeSet::new(),
            anchoring: Anchoring::default(),
            rows: None,
            answers: VecDeque::new(),
        }
    }
}

impl Shared {
    /// The bytes the scan array's files take.
    pub fn scan_bytes(&self, store: &dyn Storage) -> u64 {
        self.scan.bytes(store)
    }

    /// Shrinks the scan array to its live size (design 6.3).
    pub fn shrink(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        self.scan.shrink(io)
    }

    /// The launcher hid: what it was answered from memory goes (S2).
    pub fn hide(&mut self) {
        self.rows = None;
        self.answers = VecDeque::new();
    }

    /// How many entries of a folder the scan array holds.
    pub fn changed_in(&self, store: &dyn Storage, unit: u32, folder: u64) -> usize {
        let Some(view) = self
            .mapped
            .iter()
            .flat_map(|value| &value.units)
            .find(|view| view.unit == unit)
        else {
            return 0;
        };
        match (
            self.scan.view(store),
            view.list(store),
            view.base.view(store),
        ) {
            (Ok(slots), Ok(list), Ok(base)) => entries(slots, unit, list, base)
                .filter(|(at, _)| *at == folder)
                .count(),
            _ => 0,
        }
    }

    /// The search side takes the pending value: its pair is mapped (the writer mapped it before
    /// handing it over), so it brings its scan array up to date and answers from it. A store that
    /// does not read leaves it pending.
    pub fn adopt(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        let Some(value) = self.pending.clone() else {
            return Ok(());
        };
        for unit in &value.units {
            unit.base.view(&*io)?;
        }
        if let Some(next) = self.next.take() {
            let work = next.work;
            let left = self.scan.take(io, next)?;
            self.anchoring.descents += work.descents;
            self.anchoring.key_searches += work.key_searches;
            self.anchoring.order_searches += work.order_searches;
            self.anchoring.anchored += work.anchored;
            self.anchoring.left += left as u64;
        }
        self.pending = None;
        self.mapped = Some(value);
        self.rows = None;
        self.answers.clear();
        Ok(())
    }
}

/// The governing first root of a placed folder in settings order (SECTION-F13B 6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstRoot {
    pub written: u16,
    pub root_key: u64,
    /// `None` when `folder == root_key` (depth 0: entry's own name tests `SYSTEM`);
    /// `Some(true)` when the component directly below `root_key` on the way to `folder` is in
    /// `SYSTEM`; `Some(false)` otherwise.
    pub below_system: Option<bool>,
}

/// Climbs from `folder` to `tree.root`, then walks down through `ordinary` steps to find the
/// answering root of smallest settings index that enters `folder` (SECTION-F13B 6.2).
pub fn first_root(
    base: &BaseView<'_>,
    tree: &Tree,
    scope: &UnitScope,
    dates: &Dates,
    folder: u64,
) -> Option<FirstRoot> {
    let mut chain: Vec<(u64, &[u8], u64, Kind)> = Vec::new();
    let mut at = folder;
    while at != tree.root {
        let (parent, name, kind) = tree.place_and_kind(base, at)?;
        chain.push((parent, name, at, kind));
        at = parent;
        if chain.len() > 4096 {
            return None;
        }
    }
    let root_written =
        |key: u64| -> Option<u16> { tree.roots.iter().find(|(_, k)| *k == key).map(|(w, _)| *w) };
    let mut active: Vec<(FirstRoot, bool)> = Vec::new();
    if let Some(written) = root_written(tree.root) {
        active.push((
            FirstRoot {
                written,
                root_key: tree.root,
                below_system: None,
            },
            false,
        ));
    }
    let mut ctx = super::scope::start(scope, dates);
    for &(parent, name, child, kind) in chain.iter().rev() {
        let parent_blind = !tree.is_current(base, parent);
        if parent_blind {
            for (_, saw_blind) in &mut active {
                *saw_blind = true;
            }
        }
        let case = tree.case_of(base, parent);
        let judged = step(scope, dates, &ctx, case, name, kind);
        if !judged.ordinary {
            active.clear();
        } else {
            // An outer root crossing a blind parent cannot trust its stale `kind` to claim an
            // active named root ahead of that root's own walk (Seed 82).
            if root_written(child).is_some() {
                active.retain(|&(_, saw_blind)| !saw_blind);
            }
            let is_sys = text(name).is_some_and(|n| SYSTEM.contains(&n));
            for (fr, _) in &mut active {
                if fr.below_system.is_none() {
                    fr.below_system = Some(is_sys);
                }
            }
        }
        ctx = judged.context;
        if let Some(written) = root_written(child) {
            active.push((
                FirstRoot {
                    written,
                    root_key: child,
                    below_system: None,
                },
                false,
            ));
        }
    }
    active
        .into_iter()
        .map(|(fr, _)| fr)
        .filter(|fr| !(scope.drop_system && fr.below_system == Some(true)))
        .min_by_key(|fr| fr.written)
}

/// Whether `entry_name` inside a folder governed by `fr` is demoted (SECTION-F13B 6.2).
pub fn demoted_of(fr: Option<FirstRoot>, drop_system: bool, entry_name: &[u8]) -> bool {
    if drop_system {
        return false;
    }
    match fr {
        Some(FirstRoot {
            below_system: Some(d),
            ..
        }) => d,
        Some(FirstRoot {
            below_system: None, ..
        }) => text(entry_name).is_some_and(|n| SYSTEM.contains(&n)),
        None => false,
    }
}

/// Returns `(entered, via_blind)` for a named root `key`:
/// - `entered`: whether an enclosing active root reaches `key` via an all-ordinary `Kind::Folder`
///   chain (matching `build.rs`'s `entered_roots` for `roots_hash`, independent of transient
///   parent blindness so rebuild marks never livelock).
/// - `via_blind`: whether that chain crossed a blind/non-current parent (forcing `unit.strict =
///   false` at publish so loose order honors the Seed 82 blind-parent rule without triggering a
///   rebuild).
pub(super) fn root_entered(
    base: &BaseView<'_>,
    tree: &Tree,
    scope: &UnitScope,
    dates: &Dates,
    key: u64,
) -> (bool, bool) {
    if key == tree.root {
        return (false, false);
    }
    let mut chain: Vec<(u64, &[u8], u64, Kind)> = Vec::new();
    let mut at = key;
    while at != tree.root {
        let Some((parent, name, kind)) = tree.place_and_kind(base, at) else {
            return (false, false);
        };
        chain.push((parent, name, at, kind));
        at = parent;
        if chain.len() > 4096 {
            return (false, false);
        }
    }
    let mut ctx = super::scope::start(scope, dates);
    let mut has_outer = tree.roots.iter().any(|&(_, k)| k == tree.root);
    let mut saw_blind = false;
    for &(parent, name, child, kind) in chain.iter().rev() {
        if has_outer && !tree.is_current(base, parent) {
            saw_blind = true;
        }
        let case = tree.case_of(base, parent);
        let judged = step(scope, dates, &ctx, case, name, kind);
        let entered_here = has_outer && kind == Kind::Folder && judged.ordinary;
        if child == key {
            return (entered_here, entered_here && saw_blind);
        }
        if !entered_here {
            has_outer = false;
            saw_blind = false;
        }
        // A named root along the chain starts a fresh outer root even when its own entry was not
        // entered as ordinary (e.g. a root below an excluded folder), matching `build.rs`.
        if tree.roots.iter().any(|&(_, k)| k == child) {
            has_outer = true;
            saw_blind = false;
        }
        ctx = judged.context;
    }
    (false, false)
}

/// Cached per-folder descent result for [`anchor`].
#[derive(Clone, Copy, Debug)]
pub struct FolderAnchor {
    pos: FolderPos,
    first_root: Option<FirstRoot>,
}

#[derive(Clone, Copy, Debug)]
enum FolderPos {
    Held(u32),
    Missing(u32),
}

/// Exact lower-bound rank and time anchor words `(d << 31 | count)` of a change entry
/// (SECTION-F13B 6.2): descends the base by `folder`'s components through `kids.bin`'s byte
/// order; for a folder missing from the base, uses the exact insertion point of `name\` in its
/// deepest base ancestor; demotion follows [`first_root`].
#[allow(clippy::too_many_arguments)]
pub fn anchor(
    base: &BaseView<'_>,
    tree: &Tree,
    scope: &UnitScope,
    dates: &Dates,
    drop_system: bool,
    folder: u64,
    entry: &EntryIn<'_>,
    descended: &mut HashMap<u64, FolderAnchor>,
    work: &mut Anchoring,
) -> (u32, u32) {
    let fa = *descended.entry(folder).or_insert_with(|| {
        work.descents += 1;
        let names = tree.path(base, folder).unwrap_or_default();
        let mut ordinal = 0u32;
        let mut pos = FolderPos::Held(0);
        let mut held = true;
        for name in &names {
            work.key_searches += 1;
            let (at, child) = find_key(base, ordinal, name, true);
            if let Some(next) = child {
                ordinal = next;
            } else {
                let items = base.items(ordinal);
                let insert_pos = match (at < items.len() / 4).then(|| BaseView::item(items, at)) {
                    Some(item) if item & SUB != 0 => base.sub(item & !SUB).0,
                    Some(item) => base.prank(item),
                    None => base.sub(ordinal).1,
                };
                pos = FolderPos::Missing(insert_pos);
                held = false;
                break;
            }
        }
        if held {
            pos = FolderPos::Held(ordinal);
        }
        let fr = first_root(base, tree, scope, dates, folder);
        FolderAnchor {
            pos,
            first_root: fr,
        }
    });
    let position = match fa.pos {
        FolderPos::Held(ordinal) => {
            work.key_searches += 1;
            let (at, _) = find_key(base, ordinal, entry.name, false);
            let items = base.items(ordinal);
            match (at < items.len() / 4).then(|| BaseView::item(items, at)) {
                Some(item) if item & SUB != 0 => base.sub(item & !SUB).0,
                Some(item) => base.prank(item),
                None => base.sub(ordinal).1,
            }
        }
        FolderPos::Missing(insert_pos) => insert_pos,
    };
    let demoted = demoted_of(fa.first_root, drop_system, entry.name);
    let d_bit = if demoted { 1u32 << 31 } else { 0 };
    let chars = order::chars(entry.name);
    let bucket = order::bucket(demoted, chars);
    let (mut lo, mut hi) = (base.bucket_start(bucket), base.bucket_start(bucket + 1));
    work.order_searches += 1;
    while lo < hi {
        let mid = (lo + hi) / 2;
        if base.prank(mid) < position {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let rank_anchor = d_bit | lo;
    let mine = order::time_key(demoted, entry.time, position);
    let (mut lo, mut hi) = if demoted {
        (base.header.tdemoted, base.entries())
    } else {
        (0, base.header.tdemoted)
    };
    work.order_searches += 1;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let rank = base.time_rank(mid);
        let held = base.entry(rank);
        if order::time_key(held.demoted(), held.time, base.prank(rank)) < mine {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (rank_anchor, d_bit | lo)
}

/// The first of a folder's path keys at or past `(name, sub)`, and the child folder when that
/// key is exactly `name\`.
fn find_key(base: &BaseView<'_>, ordinal: u32, name: &[u8], sub: bool) -> (usize, Option<u32>) {
    let items = base.items(ordinal);
    let count = items.len() / 4;
    let (mut lo, mut hi) = (0, count);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let (key, key_sub) = base.item_key(BaseView::item(items, mid));
        if order::key_cmp(key, key_sub, name, sub) == std::cmp::Ordering::Less {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let child = (lo < count)
        .then(|| BaseView::item(items, lo))
        .filter(|item| item & SUB != 0 && sub && base.item_key(*item).0 == name)
        .map(|item| item & !SUB);
    (lo, child)
}

/// The search side (`Send + Sync + Clone` so `flashrail-index-search` queries concurrently
/// against the writer's published snapshots without blocking crawls or rebuilds).
#[derive(Clone)]
pub struct Search {
    pub shared: Arc<RwLock<Shared>>,
}

impl Search {
    /// Whether every mapping of the value still reads: a stopped process maps nothing.
    fn readable(value: &Published, store: &dyn Storage) -> bool {
        value
            .units
            .iter()
            .flat_map(|unit| unit.maps.iter())
            .all(|map| store.view_at(*map, 0, 0).is_ok())
    }

    /// Every row the mapped value answers, or `None` before the first publish (or once its
    /// process stopped).
    pub fn rows(&self, store: &dyn Storage) -> Option<Arc<Vec<Row>>> {
        let mut shared = self.shared.write().unwrap_or_else(|e| e.into_inner());
        let value = shared.mapped.clone()?;
        if !Self::readable(&value, store) {
            return None;
        }
        if let Some((generation, rows)) = &shared.rows {
            if *generation == value.generation {
                return Some(rows.clone());
            }
        }
        let rows = {
            let slots = shared.scan.view(store).ok()?;
            let under: Cell<Option<(u32, u64, u64)>> = Cell::new(None);
            let Some(rows) = guarded(|| walk(&value, store, slots, &under)).ok()? else {
                shared.sick.extend(under.get());
                return None;
            };
            Arc::new(rows)
        };
        shared.rows = Some((value.generation, rows.clone()));
        Some(rows)
    }

    /// What `query` answers, best first, at most `limit`, under the D309 (b) file matcher,
    /// operators and ranking with `now` as the clock, `offset_secs` as the local UTC offset and
    /// `only_in` as `files.onlyIn`.
    #[allow(clippy::too_many_arguments)]
    pub fn query(
        &self,
        store: &dyn Storage,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        offset_secs: i32,
        bucket: bool,
    ) -> Vec<Row> {
        self.query_with_stop(
            store,
            query,
            only_in,
            limit,
            now,
            offset_secs,
            bucket,
            &mut || false,
        )
        .unwrap_or_default()
    }

    /// Same as [`Self::query`], checking `stop` periodically and returning `Err(Stopped)` without
    /// caching if cancelled (SECTION-F13B 6.7).
    #[allow(clippy::too_many_arguments)]
    pub fn query_with_stop(
        &self,
        store: &dyn Storage,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        offset_secs: i32,
        bucket: bool,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Vec<Row>, Stopped> {
        self.query_with_store_fn(
            |run| run(store),
            query,
            only_in,
            limit,
            now,
            offset_secs,
            bucket,
            stop,
        )
    }

    /// Cross-thread query entry point enforcing strict lock order `shared.read() -> make_snapshot()`
    /// so the map snapshot always matches the published generation and scan array, and verifying
    /// generation before inserting cached answers (F1.6 C2).
    #[allow(clippy::too_many_arguments)]
    pub fn query_with_snapshot<S, F>(
        &self,
        make_snapshot: F,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        offset_secs: i32,
        bucket: bool,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Vec<Row>, Stopped>
    where
        S: Storage,
        F: FnOnce() -> S,
    {
        self.query_with_store_fn(
            |run| {
                let snap = make_snapshot();
                run(&snap)
            },
            query,
            only_in,
            limit,
            now,
            offset_secs,
            bucket,
            stop,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn query_with_store_fn<R>(
        &self,
        with_store: R,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        offset_secs: i32,
        bucket: bool,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Vec<Row>, Stopped>
    where
        R: FnOnce(
            &mut dyn FnMut(&dyn Storage) -> Result<(Vec<Row>, SearchWork), Stopped>,
        ) -> Result<(Vec<Row>, SearchWork), Stopped>,
    {
        let key = (
            query.to_string(),
            only_in.to_vec(),
            now,
            offset_secs,
            bucket,
        );
        let mut sick = BTreeSet::new();
        let (value_gen, result) = {
            let shared = self.shared.read().unwrap_or_else(|e| e.into_inner());
            let Some(value) = shared.mapped.clone() else {
                return Ok(Vec::new());
            };
            if let Some((_, asked_limit, all)) =
                shared.answers.iter().find(|(asked, _, _)| *asked == key)
            {
                if *asked_limit >= limit || all.len() < *asked_limit {
                    return Ok(all.iter().take(limit).cloned().collect());
                }
            }
            let bounds = shared.search_bounds;
            let value_gen = value.generation;
            let res = with_store(&mut |store| {
                if !Self::readable(&value, store) {
                    return Ok((Vec::new(), SearchWork::default()));
                }
                query_published(
                    &value,
                    &shared.scan,
                    store,
                    bounds,
                    query,
                    only_in,
                    limit,
                    now,
                    offset_secs,
                    bucket,
                    stop,
                    &mut |w, name| w.class(name),
                    &mut sick,
                )
            });
            (value_gen, res)
        };
        let had_sick = !sick.is_empty();
        if had_sick {
            self.shared
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .sick
                .extend(sick);
        }
        let (rows, _) = result?;
        let all = Arc::new(rows);
        let out = all.as_ref().clone();
        if limit > 0 && !had_sick {
            let mut shared = self.shared.write().unwrap_or_else(|e| e.into_inner());
            // Re-check generation after re-acquiring write lock so stale results never poison
            // a newer publish's answer cache (F1.6 C2).
            if shared
                .mapped
                .as_ref()
                .is_some_and(|m| m.generation == value_gen)
            {
                shared.answers.retain(|(asked, _, _)| *asked != key);
                if shared.answers.len() >= ANSWERS {
                    shared.answers.pop_front();
                }
                shared.answers.push_back((key, limit, all));
            }
        }
        Ok(out)
    }

    /// Bounded-memory filtered scan for optional Settings match modes (`match_path`, `match_case`,
    /// `regex`) and directory-only queries, applying `only_in` (once per folder), `accept` on
    /// borrowed [`Candidate`], and `operators_zoned` filters with zero per-entry heap allocations
    /// on rejected entries, checking `stop` every 1,024 entries (F1.6 M5, F1.7).
    ///
    /// When `need_folder` is `false` (i.e. `!match_path`) and both `only_in` and operators are
    /// empty, takes a fast sequential `nodes.bin`/`names.bin` pass that only populates `unit`,
    /// `name`, and `is_dir` on [`Candidate`] inside `accept` (which must be pure) and resolves
    /// folder paths, facts, ownership, and demotion lazily only for matching entries.
    #[allow(clippy::too_many_arguments)]
    pub fn query_filtered_with_snapshot<S, F, A>(
        &self,
        make_snapshot: F,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        offset_secs: i32,
        dirs_only: bool,
        need_folder: bool,
        stop: &mut dyn FnMut() -> bool,
        mut accept: A,
    ) -> Result<Vec<Row>, Stopped>
    where
        S: Storage,
        F: FnOnce() -> S,
        A: FnMut(&str, &Candidate<'_>) -> Option<(MatchClass, usize)>,
    {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let (asked_cow, filters) =
            flashrail_match::filters::operators_zoned(query, now, offset_secs);
        let asked = asked_cow.trim();
        let filtering = !filters.asked_for_nothing();
        if asked.is_empty() && !filtering && !dirs_only {
            return Ok(Vec::new());
        }
        let inside: Vec<String> = only_in
            .iter()
            .map(|folder| folder.trim())
            .filter(|folder| !folder.is_empty())
            .map(|folder| {
                let mut s = settled(folder);
                s.push('\\');
                s
            })
            .collect();
        let newest_first = filters.sorts_newest_first();
        let key_cmp =
            |a: &(MatchClass, bool, usize, u32, Row), b: &(MatchClass, bool, usize, u32, Row)| {
                let base = a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1));
                if newest_first {
                    base.then_with(|| b.3.cmp(&a.3))
                        .then_with(|| a.2.cmp(&b.2))
                        .then_with(|| a.4.path.cmp(&b.4.path))
                } else {
                    base.then_with(|| a.2.cmp(&b.2))
                        .then_with(|| a.4.path.cmp(&b.4.path))
                }
            };
        let mut sick_unit: Option<(u32, u64, u64)> = None;
        let out = {
            let shared = self.shared.read().unwrap_or_else(|e| e.into_inner());
            let Some(value) = shared.mapped.clone() else {
                return Ok(Vec::new());
            };
            let snap = make_snapshot();
            if !Self::readable(&value, &snap) {
                return Ok(Vec::new());
            }
            let Ok(slots) = shared.scan.view(&snap) else {
                return Ok(Vec::new());
            };
            let under: Cell<Option<(u32, u64, u64)>> = Cell::new(None);
            let mut top: Vec<(MatchClass, bool, usize, u32, Row)> = Vec::with_capacity(limit + 1);
            let mut visited = 0usize;
            let mut stopped = false;
            let push_top = |top: &mut Vec<(MatchClass, bool, usize, u32, Row)>,
                            class: MatchClass,
                            len: usize,
                            row: Row| {
                let item = (class, row.demoted, len, row.time, row);
                if top.len() < limit {
                    top.push(item);
                    if top.len() == limit {
                        top.sort_by(key_cmp);
                    }
                } else if let Some(worst) = top.last() {
                    if key_cmp(&item, worst) == std::cmp::Ordering::Less {
                        let pos = top
                            .binary_search_by(|existing| key_cmp(existing, &item))
                            .unwrap_or_else(|p| p);
                        top.insert(pos, item);
                        top.truncate(limit);
                    }
                }
            };
            let res = if !need_folder && inside.is_empty() && !filtering {
                guarded(|| {
                    let mut seen_root_keys: HashSet<(u32, u64)> = HashSet::new();
                    for root in &value.roots {
                        if !seen_root_keys.insert((root.unit, root.key)) {
                            continue;
                        }
                        let Some(unit) = value
                            .units
                            .iter()
                            .find(|u| u.unit == root.unit && u.present)
                        else {
                            continue;
                        };
                        under.set(Some((unit.unit, unit.n, unit.k)));
                        let base = unit.base.view(&snap)?;
                        let base = &base;
                        let list = unit.list(&snap)?;
                        let tree = &*unit.tree;
                        let (scope, dates) = (&unit.scope, &unit.dates);
                        let Some(rule) = tree.context_of(base, scope, dates, root.key) else {
                            continue;
                        };
                        let check_owner = tree.roots.len() > 1;
                        let mut contexts: HashMap<u64, Option<Context>> = HashMap::new();
                        contexts.insert(
                            root.key,
                            Some(Context {
                                path: root.written.trim_end_matches(['\\', '/']).to_string(),
                                depth: 0,
                                demoted: false,
                                saw_blind: false,
                                rule,
                            }),
                        );
                        let mut resolve_folder = |key: u64| -> Option<Context> {
                            let mut chain: Vec<(u64, u64, Vec<u8>)> = Vec::new();
                            let mut at = key;
                            while !contexts.contains_key(&at) {
                                let Some((parent, name)) = tree.place_of(base, at) else {
                                    contexts.insert(at, None);
                                    break;
                                };
                                if parent == 0 || chain.len() > 4096 {
                                    contexts.insert(at, None);
                                    break;
                                }
                                chain.push((at, parent, name));
                                at = parent;
                            }
                            while let Some((folder, parent, name)) = chain.pop() {
                                let above = contexts.get(&parent).cloned().flatten();
                                let entered = above.and_then(|above| {
                                    let saw_blind =
                                        above.saw_blind || !tree.is_current(base, parent);
                                    if saw_blind && tree.roots.iter().any(|&(_, k)| k == folder) {
                                        return None;
                                    }
                                    let kind = tree.kind_of(base, folder)?;
                                    let case = tree.case_of(base, parent);
                                    let judged =
                                        step(scope, dates, &above.rule, case, &name, kind);
                                    if !judged.ordinary {
                                        return None;
                                    }
                                    let name = text(&name)?;
                                    let system = above.depth == 0 && SYSTEM.contains(&name);
                                    Some(Context {
                                        path: format!("{}\\{name}", above.path),
                                        depth: above.depth + 1,
                                        demoted: above.demoted || system,
                                        saw_blind,
                                        rule: judged.context,
                                    })
                                });
                                contexts.insert(folder, entered);
                            }
                            let ctx = contexts.get(&key).cloned().flatten()?;
                            if check_owner {
                                let fr = first_root(base, tree, scope, dates, key)?;
                                if fr.root_key != root.key {
                                    return None;
                                }
                            }
                            Some(ctx)
                        };

                        for rank in 0..base.entries() {
                            visited += 1;
                            if visited & 1023 == 0 && stop() {
                                stopped = true;
                                return Ok(());
                            }
                            let (folder_ord, name_bytes, kind, flags) = base.entry_node(rank);
                            if !tree.answers_node(folder_ord, kind, rank) {
                                continue;
                            }
                            let is_dir = matches!(kind, Kind::Folder | Kind::Partial);
                            if dirs_only && !is_dir {
                                continue;
                            }
                            let Some(name) = text(name_bytes) else {
                                continue;
                            };
                            let cand = Candidate {
                                unit: unit.unit,
                                folder: "",
                                name,
                                is_dir,
                                kib: 0,
                                time: 0,
                                demoted: (flags & F_DEMOTED) != 0,
                            };
                            let Some((class, len)) = accept(asked, &cand) else {
                                continue;
                            };
                            let folder_key = base.folder_key(folder_ord);
                            let Some(above) = resolve_folder(folder_key) else {
                                continue;
                            };
                            let full = base.entry(rank);
                            let demoted =
                                above.demoted || (above.depth == 0 && SYSTEM.contains(&name));
                            let row = Row {
                                unit: unit.unit,
                                path: format!("{}\\{name}", above.path),
                                is_dir,
                                kib: if kind == Kind::File { full.kib } else { 0 },
                                time: to_utc(full.time, unit.time_bias),
                                demoted,
                            };
                            push_top(&mut top, class, len, row);
                        }

                        for (folder, entry) in entries(slots, unit.unit, list, *base) {
                            visited += 1;
                            if visited & 1023 == 0 && stop() {
                                stopped = true;
                                return Ok(());
                            }
                            if !entry.kind.answers() {
                                continue;
                            }
                            let is_dir = matches!(entry.kind, Kind::Folder | Kind::Partial);
                            if dirs_only && !is_dir {
                                continue;
                            }
                            let Some(name) = text(entry.name) else {
                                continue;
                            };
                            let cand = Candidate {
                                unit: unit.unit,
                                folder: "",
                                name,
                                is_dir,
                                kib: if entry.kind == Kind::File { entry.kib } else { 0 },
                                time: to_utc(entry.time, unit.time_bias),
                                demoted: false,
                            };
                            let Some((class, len)) = accept(asked, &cand) else {
                                continue;
                            };
                            let Some(above) = resolve_folder(folder) else {
                                continue;
                            };
                            let demoted =
                                above.demoted || (above.depth == 0 && SYSTEM.contains(&name));
                            let row = Row {
                                unit: unit.unit,
                                path: format!("{}\\{name}", above.path),
                                is_dir,
                                kib: cand.kib,
                                time: cand.time,
                                demoted,
                            };
                            push_top(&mut top, class, len, row);
                        }
                    }
                    Ok(())
                })
            } else {
                let need_folder_settled = !inside.is_empty() || filtering;
                let mut last_folder_raw = String::new();
                let mut last_folder_valid = false;
                let mut folder_settled_slash = String::new();
                let mut folder_inside_ok = true;
                let mut settled_path_buf = String::new();
                guarded(|| {
                    visit_stoppable(&value, &snap, slots, &under, true, &mut |_at_root, seen| {
                        visited += 1;
                        if visited & 1023 == 0 && stop() {
                            stopped = true;
                            return false;
                        }
                        if dirs_only && !seen.is_dir {
                            return true;
                        }
                        if need_folder_settled
                            && (!last_folder_valid || last_folder_raw.as_str() != seen.folder)
                        {
                            last_folder_raw.clear();
                            last_folder_raw.push_str(seen.folder);
                            last_folder_valid = true;
                            folder_settled_slash = settled_folder(seen.folder);
                            folder_settled_slash.push('\\');
                            folder_inside_ok = inside.is_empty()
                                || inside
                                    .iter()
                                    .any(|prefix| folder_settled_slash.starts_with(prefix));
                        }
                        if !inside.is_empty() && !folder_inside_ok {
                            return true;
                        }
                        let cand = Candidate {
                            unit: seen.unit,
                            folder: seen.folder,
                            name: seen.name,
                            is_dir: seen.is_dir,
                            kib: seen.kib,
                            time: seen.time,
                            demoted: seen.demoted,
                        };
                        let Some((class, len)) = accept(asked, &cand) else {
                            return true;
                        };
                        if filtering {
                            settled_path_buf.clear();
                            settled_path_buf.push_str(&folder_settled_slash);
                            for ch in seen.name.chars() {
                                if ch == '/' {
                                    settled_path_buf.push('\\');
                                } else {
                                    for lc in ch.to_lowercase() {
                                        settled_path_buf.push(lc);
                                    }
                                }
                            }
                            let trimmed_len = settled_path_buf
                                .trim_end()
                                .trim_end_matches('\\')
                                .len();
                            settled_path_buf.truncate(trimmed_len);
                            if !filters.allows_file(
                                seen.is_dir,
                                seen.kib,
                                seen.time,
                                seen.name,
                                &settled_path_buf,
                            ) {
                                return true;
                            }
                        }
                        push_top(&mut top, class, len, seen.row());
                        true
                    })
                })
            };
            if stopped {
                return Err(Stopped);
            }
            match res {
                Ok(Some(())) => {
                    top.sort_by(|a, b| {
                        let base = a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1));
                        if newest_first {
                            base.then_with(|| b.3.cmp(&a.3))
                                .then_with(|| a.2.cmp(&b.2))
                                .then_with(|| a.4.path.cmp(&b.4.path))
                        } else {
                            base.then_with(|| a.2.cmp(&b.2))
                                .then_with(|| a.4.path.cmp(&b.4.path))
                        }
                    });
                    top.into_iter().map(|(_, _, _, _, r)| r).collect()
                }
                Ok(None) => {
                    sick_unit = under.get();
                    Vec::new()
                }
                Err(_) => Vec::new(),
            }
        };
        if let Some(unit) = sick_unit {
            self.shared
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .sick
                .insert(unit);
        }
        Ok(out)
    }

    /// Runs `query` uncached and returns both the rows and [`SearchWork`] counters (SECTION-F13B
    /// 3.4, 5.1).
    #[allow(clippy::too_many_arguments)]
    pub fn query_work(
        &self,
        store: &dyn Storage,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        offset_secs: i32,
        bucket: bool,
    ) -> (Vec<Row>, SearchWork) {
        let mut sick = BTreeSet::new();
        let result = {
            let shared = self.shared.read().unwrap_or_else(|e| e.into_inner());
            let Some(value) = shared.mapped.clone() else {
                return (Vec::new(), SearchWork::default());
            };
            if !Self::readable(&value, store) {
                return (Vec::new(), SearchWork::default());
            }
            let bounds = shared.search_bounds;
            query_published(
                &value,
                &shared.scan,
                store,
                bounds,
                query,
                only_in,
                limit,
                now,
                offset_secs,
                bucket,
                &mut || false,
                &mut |w, name| w.class(name),
                &mut sick,
            )
        };
        if !sick.is_empty() {
            self.shared
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .sick
                .extend(sick);
        }
        result.unwrap_or_else(|_| (Vec::new(), SearchWork::default()))
    }

    /// Runs `query` uncached with a custom word-class judge hook (for testing judge-panic blame
    /// isolation in SECTION-F13B 6.9 / 10).
    #[allow(clippy::too_many_arguments)]
    pub fn query_with_judge<F>(
        &self,
        store: &dyn Storage,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        offset_secs: i32,
        bucket: bool,
        mut judge_word: F,
    ) -> Vec<Row>
    where
        F: FnMut(&flashrail_match::prepared::Word, &str) -> Option<MatchClass>,
    {
        let mut sick = BTreeSet::new();
        let result = {
            let shared = self.shared.read().unwrap_or_else(|e| e.into_inner());
            let Some(value) = shared.mapped.clone() else {
                return Vec::new();
            };
            if !Self::readable(&value, store) {
                return Vec::new();
            }
            let bounds = shared.search_bounds;
            query_published(
                &value,
                &shared.scan,
                store,
                bounds,
                query,
                only_in,
                limit,
                now,
                offset_secs,
                bucket,
                &mut || false,
                &mut judge_word,
                &mut sick,
            )
        };
        if !sick.is_empty() {
            self.shared
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .sick
                .extend(sick);
        }
        result.map(|(rows, _)| rows).unwrap_or_default()
    }

    /// Whether the store answers, by the design's liveness alone (design 7, S24), exactly what
    /// the walk hands: every base entry whose folder is not placed nowhere and whose dead bit is
    /// clear, and every change entry, of a kind that answers, in a present unit. The walk keeps
    /// rules of its own on top (it enters only folders, by names it can spell, below a named
    /// root, without the dropped system folders) and card F1.3's search keeps none of them, so
    /// an entry the liveness answers and the walk hides is one that search would answer.
    pub fn liveness(&self, store: &dyn Storage) -> Result<(), String> {
        let under: Cell<Option<(u32, u64, u64)>> = Cell::new(None);
        let read = {
            let shared = self.shared.read().unwrap_or_else(|e| e.into_inner());
            let Some(value) = shared.mapped.clone() else {
                return Ok(());
            };
            shared
                .scan
                .view(store)
                .and_then(|slots| guarded(|| liveness_of(&value, store, slots, &under)))
        };
        match read {
            Ok(Some(answer)) => answer,
            Ok(None) => {
                self.shared
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .sick
                    .extend(under.get());
                Err(format!("a unit does not decode: {:?}", under.get()))
            }
            Err(error) => Err(format!("the store does not read: {error:?}")),
        }
    }
}

/// An entry by its unit, its folder's key and its exact name.
type Answered = (u32, u64, Vec<u8>);

/// See [`Search::liveness`].
fn liveness_of(
    value: &Published,
    store: &dyn Storage,
    slots: &[u8],
    under: &Cell<Option<(u32, u64, u64)>>,
) -> Result<Result<(), String>, StoreError> {
    let mut walked: HashSet<Answered> = HashSet::new();
    visit(value, store, slots, under, &mut |_, seen| {
        walked.insert((seen.unit, seen.key, seen.name.as_bytes().to_vec()));
    })?;
    let mut live: HashSet<Answered> = HashSet::new();
    for unit in value.units.iter().filter(|unit| unit.present) {
        under.set(Some((unit.unit, unit.n, unit.k)));
        let base = unit.base.view(store)?;
        let tree = &*unit.tree;
        for rank in 0..base.entries() {
            if tree.answers(&base, rank) {
                let entry = base.entry(rank);
                live.insert((
                    unit.unit,
                    base.folder_key(entry.folder),
                    entry.name.to_vec(),
                ));
            }
        }
        let list = unit.list(store)?;
        for (folder, entry) in entries(slots, unit.unit, list, base) {
            if entry.kind.answers() {
                live.insert((unit.unit, folder, entry.name.to_vec()));
            }
        }
        let wrong = stale(slots, unit.unit, list, base);
        if wrong > 0 {
            return Ok(Err(format!(
                "{wrong} slots of the scan array are not what their entries are"
            )));
        }
    }
    let mut hidden: Vec<&Answered> = live.difference(&walked).collect();
    let mut extra: Vec<&Answered> = walked.difference(&live).collect();
    if hidden.is_empty() && extra.is_empty() {
        return Ok(Ok(()));
    }
    hidden.sort();
    extra.sort();
    let named = |items: &[&Answered]| -> String {
        items
            .iter()
            .take(5)
            .map(|(unit, folder, name)| {
                format!(
                    "{} in folder {folder} of unit {unit} at {}",
                    String::from_utf8_lossy(name),
                    chain_of(value, store, slots, *unit, *folder)
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    Ok(Err(format!(
        "{} entries answer by liveness and the walk hides them ({}); the walk hands {} entries liveness does not ({})",
        hidden.len(),
        named(&hidden),
        extra.len(),
        named(&extra)
    )))
}

/// Where a folder is, for a report: each folder from the unit's root down to it, by its name
/// and the kind its parent's answering content gives it.
fn chain_of(
    value: &Published,
    store: &dyn Storage,
    slots: &[u8],
    unit: u32,
    folder: u64,
) -> String {
    let Some(view) = value.units.iter().find(|view| view.unit == unit) else {
        return "no such unit".into();
    };
    let (base, list) = match (view.base.view(store), view.list(store)) {
        (Ok(base), Ok(list)) => (base, list),
        (Err(error), _) | (_, Err(error)) => return format!("the store does not read: {error:?}"),
    };
    let base = &base;
    let tree = &*view.tree;
    // The kinds are the tree's: the scan and the list are not read for a report.
    let _ = (slots, list);
    let mut parts = Vec::new();
    let mut at = folder;
    while at != tree.root && parts.len() < 64 {
        let Some((parent, name)) = tree.place_of(base, at) else {
            parts.push(format!("{at} (placed nowhere)"));
            break;
        };
        let kind = tree.kind_of(base, at);
        parts.push(format!("{} ({kind:?})", String::from_utf8_lossy(&name)));
        at = parent;
    }
    parts.reverse();
    parts.join("\\")
}

/// One entry the walk meets: its unit, its folder's path as written, its name, and the facts a
/// row of it shows.
struct Seen<'a> {
    unit: u32,
    /// Its folder's key.
    key: u64,
    folder: &'a str,
    name: &'a str,
    is_dir: bool,
    kib: u32,
    time: u32,
    demoted: bool,
}

impl Seen<'_> {
    fn path(&self) -> String {
        format!("{}\\{}", self.folder, self.name)
    }

    fn row(&self) -> Row {
        Row {
            unit: self.unit,
            path: self.path(),
            is_dir: self.is_dir,
            kib: self.kib,
            time: self.time,
            demoted: self.demoted,
        }
    }
}

/// Where a root's walk enters a folder: its path as written, its depth below the root, and
/// whether its entries inherit demotion.
#[derive(Clone)]
struct Context {
    path: String,
    depth: u32,
    demoted: bool,
    saw_blind: bool,
    /// The scope's context of the folder.
    rule: Rule,
}

/// Each named root's entries, handed to `each` with the index of its root, by the design's own
/// liveness (4.2, S24): a base entry answers when its folder is at its base place and its dead
/// bit is clear, a change entry by being one; either answers below a root when every folder
/// from the root down to it is a placed folder entered as a folder. Only folders' paths are
/// built.
fn visit(
    value: &Published,
    store: &dyn Storage,
    slots: &[u8],
    under: &Cell<Option<(u32, u64, u64)>>,
    each: &mut dyn FnMut(usize, &Seen<'_>),
) -> Result<(), StoreError> {
    visit_stoppable(value, store, slots, under, false, &mut |at, seen| {
        each(at, seen);
        true
    })
}

fn visit_stoppable(
    value: &Published,
    store: &dyn Storage,
    slots: &[u8],
    under: &Cell<Option<(u32, u64, u64)>>,
    first_root_only: bool,
    each: &mut dyn FnMut(usize, &Seen<'_>) -> bool,
) -> Result<(), StoreError> {
    let mut seen_root_keys: HashSet<(u32, u64)> = HashSet::new();
    for (at_root, root) in value.roots.iter().enumerate() {
        if first_root_only && !seen_root_keys.insert((root.unit, root.key)) {
            continue;
        }
        let Some(unit) = value
            .units
            .iter()
            .find(|unit| unit.unit == root.unit && unit.present)
        else {
            continue;
        };
        under.set(Some((unit.unit, unit.n, unit.k)));
        let base = unit.base.view(store)?;
        let base = &base;
        let list = unit.list(store)?;
        let tree = &*unit.tree;
        let (scope, dates) = (&unit.scope, &unit.dates);
        let Some(rule) = tree.context_of(base, scope, dates, root.key) else {
            continue;
        };
        let mut contexts: HashMap<u64, Option<Context>> = HashMap::new();
        contexts.insert(
            root.key,
            Some(Context {
                path: root.written.trim_end_matches(['\\', '/']).to_string(),
                depth: 0,
                demoted: false,
                saw_blind: false,
                rule,
            }),
        );
        let mut context = |key: u64| -> Option<Context> {
            // The folders up to one whose context is known, then down again.
            let mut chain: Vec<(u64, u64, Vec<u8>)> = Vec::new();
            let mut at = key;
            while !contexts.contains_key(&at) {
                let Some((parent, name)) = tree.place_of(base, at) else {
                    contexts.insert(at, None);
                    break;
                };
                if parent == 0 || chain.len() > 4096 {
                    contexts.insert(at, None);
                    break;
                }
                chain.push((at, parent, name));
                at = parent;
            }
            while let Some((folder, parent, name)) = chain.pop() {
                let above = contexts.get(&parent).cloned().flatten();
                let entered = above.and_then(|above| {
                    let saw_blind = above.saw_blind || !tree.is_current(base, parent);
                    // An outer root crossing a blind parent cannot trust its stale `kind` to claim
                    // an active named root ahead of that root's own walk (Seed 82).
                    if saw_blind && tree.roots.iter().any(|&(_, k)| k == folder) {
                        return None;
                    }
                    // Entered by `ordinary`, never by a kind (4.2).
                    let kind = tree.kind_of(base, folder)?;
                    let case = tree.case_of(base, parent);
                    let judged = step(scope, dates, &above.rule, case, &name, kind);
                    if !judged.ordinary {
                        return None;
                    }
                    let name = text(&name)?;
                    let system = above.depth == 0 && SYSTEM.contains(&name);
                    Some(Context {
                        path: format!("{}\\{name}", above.path),
                        depth: above.depth + 1,
                        demoted: above.demoted || system,
                        saw_blind,
                        rule: judged.context,
                    })
                });
                contexts.insert(folder, entered);
            }
            contexts.get(&key).cloned().flatten()
        };
        let mut hand = |folder: u64,
                        name: &[u8],
                        kind: Kind,
                        kib: u32,
                        time: u32,
                        above: &Context|
         -> bool {
            if !kind.answers() {
                return true;
            }
            let Some(name) = text(name) else {
                return true;
            };
            // A dropped system folder's entries are dead (4.1); a system name the scope keeps is
            // demoted at a root's own depth.
            let demoted = above.demoted || (above.depth == 0 && SYSTEM.contains(&name));
            each(
                at_root,
                &Seen {
                    unit: unit.unit,
                    key: folder,
                    folder: &above.path,
                    name,
                    is_dir: matches!(kind, Kind::Folder | Kind::Partial),
                    kib: if kind == Kind::File { kib } else { 0 },
                    time: to_utc(time, unit.time_bias),
                    demoted,
                },
            )
        };
        // Every context the walk below can ask for, worked out first. When `first_root_only` is
        // set on a multi-root unit, each folder is owned exclusively by its governing `first_root`
        // (preserving first-root demotion and eliminating nested/case-variant duplicates in O(1)
        // extra memory per entry, F1.6 Round 2 M4).
        let check_owner = first_root_only && tree.roots.len() > 1;
        let mut owned_context = |key: u64| -> Option<Context> {
            let ctx = context(key)?;
            if check_owner {
                let fr = first_root(base, tree, scope, dates, key)?;
                if fr.root_key != root.key {
                    return None;
                }
            }
            Some(ctx)
        };
        let folder_count = base.folders() as usize;
        let mut base_known: Vec<Option<(u64, Context)>> = Vec::with_capacity(folder_count);
        for ordinal in 0..base.folders() {
            if tree.state_of(ordinal) & HERE != 0 {
                let key = base.folder_key(ordinal);
                base_known.push(owned_context(key).map(|ctx| (key, ctx)));
            } else {
                base_known.push(None);
            }
        }
        let mut list_known: HashMap<u64, Option<Context>> = HashMap::new();
        for (folder, _) in entries(slots, unit.unit, list, *base) {
            list_known
                .entry(folder)
                .or_insert_with(|| owned_context(folder));
        }
        for rank in 0..base.entries() {
            let entry = base.entry(rank);
            if !tree.answers(base, rank) {
                continue;
            }
            let Some((folder, ref above)) = base_known[entry.folder as usize] else {
                continue;
            };
            if !hand(folder, entry.name, entry.kind, entry.kib, entry.time, above) {
                return Ok(());
            }
        }
        for (folder, entry) in entries(slots, unit.unit, list, *base) {
            let Some(Some(above)) = list_known.get(&folder) else {
                continue;
            };
            if !hand(
                folder, entry.name, entry.kind, entry.kib, entry.time, above,
            ) {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Every row of a value. A path an earlier root's walk answered is not answered again by a
/// later root's, as today's walk keeps the first; inside one walk nothing is folded together, so
/// an entry answering twice shows twice.
fn walk(
    value: &Published,
    store: &dyn Storage,
    slots: &[u8],
    under: &Cell<Option<(u32, u64, u64)>>,
) -> Result<Vec<Row>, StoreError> {
    let mut by_root: Vec<Vec<Row>> = vec![Vec::new(); value.roots.len()];
    visit(value, store, slots, under, &mut |at, seen| {
        by_root[at].push(seen.row())
    })?;
    Ok(first_roots_first(by_root))
}

/// Rows of each root in turn, a path a root before answered left out.
fn first_roots_first(by_root: Vec<Vec<Row>>) -> Vec<Row> {
    let mut out = Vec::new();
    let mut seen: HashSet<(u32, String)> = HashSet::new();
    for rows in by_root {
        let kept: Vec<Row> = rows
            .into_iter()
            .filter(|row| !seen.contains(&(row.unit, row.path.clone())))
            .collect();
        for row in &kept {
            seen.insert((row.unit, row.path.clone()));
        }
        out.extend(kept);
    }
    out.sort();
    out
}

/// Today's `catalog::settled`.
pub fn settled(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Settles a folder prefix before appending `\child`: trims leading whitespace and trailing `\`
/// without stripping trailing whitespace from the folder's final component (Seed 63).
pub fn settled_folder(path: &str) -> String {
    path.trim_start()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}
