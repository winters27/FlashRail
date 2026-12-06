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

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use flashrail_match::filters::operators_zoned;
use flashrail_match::matcher::{
    ext_word_preferred, key as bucket_key, matches_file, path_tail, word_starts, MatchClass,
};
use flashrail_match::scope::SYSTEM;

use super::base::{Base, BaseView, SUB};
use super::index::guarded;
use super::order;
use super::records::{text, EntryIn, Kind};
pub use super::scan::SCAN_ENTRY;
use super::scan::{entries, stale, Next, Scan};
use super::scope::{step, Context as Rule, Dates, UnitScope};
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
#[derive(Default)]
pub struct Shared {
    /// The newest value the writer handed over.
    pub pending: Option<Arc<Published>>,
    /// The value the search side mapped and answers from.
    pub mapped: Option<Arc<Published>>,
    /// What the pending value changes of the scan array.
    pub next: Option<Next>,
    /// The scan array of the value mapped.
    pub scan: Scan,
    /// Units whose bytes did not decode for a query, tagged with the `(unit, n, k)` pair that
    /// failed: `heal` withdraws the unit only while that pair is still current (SECTION-F13B 6.9).
    pub sick: BTreeSet<(u32, u64, u64)>,
    pub anchoring: Anchoring,
    rows: Option<(u64, Rc<Vec<Row>>)>,
    /// The last queries' answers, each at its widest asked limit, for the value mapped: a shorter
    /// limit's answer is its prefix, since the order is total. The oldest goes first.
    answers: VecDeque<(Asked, usize, Rc<Vec<Row>>)>,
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
        match (self.scan.view(store), view.list(store), view.base.view(store)) {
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
    let root_written = |key: u64| -> Option<u16> {
        tree.roots
            .iter()
            .find(|(_, k)| *k == key)
            .map(|(w, _)| *w)
    };
    let mut active: Vec<FirstRoot> = Vec::new();
    if let Some(written) = root_written(tree.root) {
        active.push(FirstRoot {
            written,
            root_key: tree.root,
            below_system: None,
        });
    }
    let mut ctx = super::scope::start(scope, dates);
    for &(parent, name, child, kind) in chain.iter().rev() {
        let case = tree.case_of(base, parent);
        let judged = step(scope, dates, &ctx, case, name, kind);
        if !judged.ordinary {
            active.clear();
        } else {
            let is_sys = text(name).is_some_and(|n| SYSTEM.contains(&n));
            for fr in &mut active {
                if fr.below_system.is_none() {
                    fr.below_system = Some(is_sys);
                }
            }
        }
        ctx = judged.context;
        if let Some(written) = root_written(child) {
            active.push(FirstRoot {
                written,
                root_key: child,
                below_system: None,
            });
        }
    }
    active
        .into_iter()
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
            below_system: None,
            ..
        }) => text(entry_name).is_some_and(|n| SYSTEM.contains(&n)),
        None => false,
    }
}

/// Whether a named root `key` is entered as an ordinary folder by its parent's walk
/// (SECTION-F13B 6.2, 6.3 part 2).
pub(super) fn root_entered(
    base: &BaseView<'_>,
    tree: &Tree,
    scope: &UnitScope,
    dates: &Dates,
    key: u64,
) -> bool {
    if key == tree.root {
        return false;
    }
    let mut chain: Vec<(u64, &[u8], u64, Kind)> = Vec::new();
    let mut at = key;
    while at != tree.root {
        let Some((parent, name, kind)) = tree.place_and_kind(base, at) else {
            return false;
        };
        chain.push((parent, name, at, kind));
        at = parent;
        if chain.len() > 4096 {
            return false;
        }
    }
    let mut ctx = super::scope::start(scope, dates);
    let mut last_ordinary = false;
    for &(parent, name, _, kind) in chain.iter().rev() {
        let case = tree.case_of(base, parent);
        let judged = step(scope, dates, &ctx, case, name, kind);
        last_ordinary = judged.ordinary;
        ctx = judged.context;
    }
    last_ordinary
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

/// The search side.
pub struct Search {
    pub shared: Rc<RefCell<Shared>>,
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
    pub fn rows(&self, store: &dyn Storage) -> Option<Rc<Vec<Row>>> {
        let mut shared = self.shared.borrow_mut();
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
            Rc::new(rows)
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
        let value = self.shared.borrow().mapped.clone();
        let Some(value) = value else {
            return Vec::new();
        };
        if !Self::readable(&value, store) {
            return Vec::new();
        }
        let key = (query.to_string(), only_in.to_vec(), now, offset_secs, bucket);
        let held = {
            let shared = self.shared.borrow();
            let held = shared.answers.iter().find(|(asked, _, _)| *asked == key);
            held.map(|(_, widest, all)| (*widest, all.clone()))
        };
        if let Some((widest, all)) = held {
            if widest >= limit || all.len() < widest {
                return all.iter().take(limit).cloned().collect();
            }
        }
        // Each entry judged by its name and facts before its path is built: only the rows that
        // can answer are made, then ordered under the D309 (b) ranking rules.
        let judge = Judge::new(query, only_in, now, offset_secs, bucket);
        let mut by_root: Vec<Vec<Row>> = vec![Vec::new(); value.roots.len()];
        let under: Cell<Option<(u32, u64, u64)>> = Cell::new(None);
        let read = {
            let shared = self.shared.borrow();
            let Ok(slots) = shared.scan.view(store) else {
                return Vec::new();
            };
            guarded(|| {
                visit(&value, store, slots, &under, &mut |at, seen| {
                    // A panic of the judge is no unit's bytes.
                    let was = under.get();
                    under.set(None);
                    if judge.passes(seen) {
                        by_root[at].push(seen.row());
                    }
                    under.set(was);
                })
            })
        };
        match read {
            Ok(Some(())) => {}
            Ok(None) => {
                self.shared.borrow_mut().sick.extend(under.get());
                return Vec::new();
            }
            Err(_) => return Vec::new(),
        }
        let candidates = first_roots_first(by_root);
        let widest = limit.max(200);
        let all = Rc::new(answer(
            &candidates,
            query,
            widest,
            only_in,
            now,
            offset_secs,
            bucket,
        ));
        let out = all.iter().take(limit).cloned().collect();
        let answers = &mut self.shared.borrow_mut().answers;
        answers.retain(|(asked, _, _)| *asked != key);
        if answers.len() >= ANSWERS {
            answers.pop_front();
        }
        answers.push_back((key, widest, all));
        out
    }

    /// Whether the store answers, by the design's liveness alone (design 7, S24), exactly what
    /// the walk hands: every base entry whose folder is not placed nowhere and whose dead bit is
    /// clear, and every change entry, of a kind that answers, in a present unit. The walk keeps
    /// rules of its own on top (it enters only folders, by names it can spell, below a named
    /// root, without the dropped system folders) and card F1.3's search keeps none of them, so
    /// an entry the liveness answers and the walk hides is one that search would answer.
    pub fn liveness(&self, store: &dyn Storage) -> Result<(), String> {
        let value = self.shared.borrow().mapped.clone();
        let Some(value) = value else {
            return Ok(());
        };
        let under: Cell<Option<(u32, u64, u64)>> = Cell::new(None);
        let read = {
            let shared = self.shared.borrow();
            shared
                .scan
                .view(store)
                .and_then(|slots| guarded(|| liveness_of(&value, store, slots, &under)))
        };
        match read {
            Ok(Some(answer)) => answer,
            Ok(None) => {
                self.shared.borrow_mut().sick.extend(under.get());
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
                live.insert((unit.unit, base.folder_key(entry.folder), entry.name.to_vec()));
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
            return Ok(Err(format!("{wrong} slots of the scan array are not what their entries are")));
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
    for (at_root, root) in value.roots.iter().enumerate() {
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
        let changes: HashMap<(u64, &[u8]), Kind> = entries(slots, unit.unit, list, *base)
            .map(|(folder, entry)| ((folder, entry.name), entry.kind))
            .collect();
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
                        context: &dyn Fn(u64) -> Option<Context>| {
            if !kind.answers() {
                return;
            }
            let Some(above) = context(folder) else {
                return;
            };
            let Some(name) = text(name) else {
                return;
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
                    time,
                    demoted,
                },
            );
        };
        // Every context the walk below can ask for, worked out first.
        let mut known: HashMap<u64, Option<Context>> = HashMap::new();
        for ordinal in 0..base.folders() {
            if tree.state_of(ordinal) & HERE != 0 {
                let key = base.folder_key(ordinal);
                known.insert(key, context(key));
            }
        }
        for (folder, _) in changes.keys() {
            known.entry(*folder).or_insert_with(|| context(*folder));
        }
        let lookup = |key: u64| known.get(&key).cloned().flatten();
        for rank in 0..base.entries() {
            let entry = base.entry(rank);
            if !tree.answers(base, rank) {
                continue;
            }
            hand(
                base.folder_key(entry.folder),
                entry.name,
                entry.kind,
                entry.kib,
                entry.time,
                &lookup,
            );
        }
        for (folder, entry) in entries(slots, unit.unit, list, *base) {
            hand(
                folder,
                entry.name,
                entry.kind,
                entry.kib,
                entry.time,
                &lookup,
            );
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
    visit(value, store, slots, under, &mut |at, seen| by_root[at].push(seen.row()))?;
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

/// Whether an entry can answer a query at all: its bucket letter, its facts, its folder and
/// its name, judged as [`answer`] judges them.
struct Judge {
    filters: flashrail_match::filters::Filters,
    filtering: bool,
    nothing: bool,
    inside: Vec<String>,
    letter: Option<char>,
    multi_letters: Vec<char>,
    text: String,
    word_count: usize,
    bucket: bool,
}

impl Judge {
    fn new(query: &str, only_in: &[String], now: u32, offset_secs: i32, bucket: bool) -> Self {
        let (asked, filters) = operators_zoned(query, now, offset_secs);
        let text = asked.trim().to_string();
        let filtering = !filters.asked_for_nothing();
        let words: Vec<&str> = text.split_whitespace().collect();
        let word_count = words.len();
        let letter = if word_count == 1 {
            bucket_key(words[0])
        } else {
            None
        };
        let multi_letters = if word_count >= 2 && bucket {
            let keys: Vec<char> = words.iter().filter_map(|w| bucket_key(w)).collect();
            if keys.len() == word_count {
                keys
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        Judge {
            nothing: text.is_empty() && !filtering,
            inside: only_in
                .iter()
                .map(|folder| folder.trim())
                .filter(|folder| !folder.is_empty())
                .map(|folder| {
                    let mut settled = settled(folder);
                    settled.push('\\');
                    settled
                })
                .collect(),
            letter,
            multi_letters,
            text,
            word_count,
            filters,
            filtering,
            bucket,
        }
    }

    fn passes(&self, seen: &Seen<'_>) -> bool {
        if self.nothing {
            return false;
        }
        if self.bucket {
            if let Some(letter) = self.letter {
                if !word_starts(seen.name).contains(&letter) {
                    return false;
                }
            } else if !self.multi_letters.is_empty() {
                let starts = word_starts(seen.name);
                if !self.multi_letters.iter().any(|l| starts.contains(l)) {
                    return false;
                }
            }
        }
        let need_path = !self.filters.paths().is_empty() || !self.inside.is_empty();
        let settled_path = need_path.then(|| settled(&seen.path()));
        if self.filtering {
            let allowed = match settled_path.as_deref() {
                Some(path) => self
                    .filters
                    .allows_file(seen.is_dir, seen.kib, seen.time, seen.name, path),
                None => self
                    .filters
                    .allows(seen.is_dir, seen.kib, seen.time, seen.name),
            };
            if !allowed {
                return false;
            }
        }
        if !self.inside.is_empty() {
            let path = settled_path.as_deref().expect("settled above");
            if !self
                .inside
                .iter()
                .any(|folder| path.starts_with(folder.as_str()))
            {
                return false;
            }
        }
        if self.word_count == 0 {
            return true;
        }
        if self.word_count == 1 {
            matches_file(&self.text, seen.name, &[]).is_some()
        } else {
            let full = seen.path();
            let tail = path_tail(&full);
            matches_file(&self.text, seen.name, &tail).is_some()
        }
    }
}

/// Today's `catalog::settled`.
pub fn settled(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// What `query` answers among `rows` under the D309 (b) file matcher, operators and ranking:
/// judged by `matches_file` with the bucket rule, filtered by `allows_file`, then the `limit`-th
/// by `(class, demoted, ext_miss, length or age)` and everything tied with it, ordered by the
/// path string.
#[allow(clippy::too_many_arguments)]
pub fn answer(
    rows: &[Row],
    query: &str,
    limit: usize,
    only_in: &[String],
    now: u32,
    offset_secs: i32,
    bucket: bool,
) -> Vec<Row> {
    let (asked, filters) = operators_zoned(query, now, offset_secs);
    let query = asked.trim();
    let filtering = !filters.asked_for_nothing();
    if query.is_empty() && !filtering {
        return Vec::new();
    }
    if limit == 0 {
        return Vec::new();
    }
    let inside: Vec<String> = only_in
        .iter()
        .map(|folder| folder.trim())
        .filter(|folder| !folder.is_empty())
        .map(|folder| {
            let mut settled = settled(folder);
            settled.push('\\');
            settled
        })
        .collect();
    let words: Vec<&str> = query.split_whitespace().collect();
    let single_word = words.len() == 1;
    let letter = if single_word {
        bucket_key(words[0])
    } else {
        None
    };
    let multi_letters: Vec<char> = if words.len() >= 2 && bucket {
        let keys: Vec<char> = words.iter().filter_map(|w| bucket_key(w)).collect();
        if keys.len() == words.len() {
            keys
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let mut scored: Vec<((Option<MatchClass>, bool, bool, usize), &Row)> = Vec::new();
    for row in rows {
        let name = row.name();
        if bucket {
            if let Some(letter) = letter {
                if !word_starts(name).contains(&letter) {
                    continue;
                }
            } else if !multi_letters.is_empty() {
                let starts = word_starts(name);
                if !multi_letters.iter().any(|l| starts.contains(l)) {
                    continue;
                }
            }
        }
        let settled_path = if filtering || !inside.is_empty() {
            Some(settled(&row.path))
        } else {
            None
        };
        if filtering
            && !filters.allows_file(
                row.is_dir,
                row.kib,
                row.time,
                name,
                settled_path.as_deref().expect("settled above"),
            )
        {
            continue;
        }
        if !inside.is_empty() {
            let path = settled_path.as_deref().expect("settled above");
            if !inside.iter().any(|folder| path.starts_with(folder.as_str())) {
                continue;
            }
        }
        let length = name.chars().count();
        if words.is_empty() {
            let rank = if filters.sorts_newest_first() {
                (u32::MAX - row.time) as usize
            } else {
                length
            };
            scored.push(((None, row.demoted, false, rank), row));
            continue;
        }
        let tail = if single_word {
            Vec::new()
        } else {
            path_tail(&row.path)
        };
        if let Some(class) = matches_file(query, name, &tail) {
            let ext_miss = !ext_word_preferred(class, row.is_dir, name, &words);
            scored.push(((Some(class), row.demoted, ext_miss, length), row));
        }
    }
    let order = |a: &((Option<MatchClass>, bool, bool, usize), &Row),
                 b: &((Option<MatchClass>, bool, bool, usize), &Row)| {
        a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path))
    };
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit - 1, order);
        scored.truncate(limit);
    }
    scored.sort_by(order);
    scored.into_iter().map(|(_, row)| row.clone()).collect()
}
