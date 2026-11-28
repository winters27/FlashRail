//! What a publish hands the search side, and the search side itself (design 4.2, 7).
//!
//! After each batch the writer derives each unit's current tree and hands the search side one
//! value naming the base `n` and list `k` it came from, with the folder state, the dead bits,
//! the places of the folders with records and the change entries. The search side maps the pair
//! before it uses the value, brings its scan array up to date (entries that stopped answering
//! leave, new ones are anchored in the base's rank and time orders, O(changed entries)), and
//! answers.
//!
//! Its answers walk the current tree from each named root, as today's walk does, and judge and
//! order them as `Catalog::search_at` does, the path built as a string: H, the routes over the
//! base (card F1.3), replaces the walk and keeps the order.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use flashrail_match::filters::operators_at;
use flashrail_match::matcher::{key as bucket_key, matches, word_starts, MatchClass};
use flashrail_match::scope::SYSTEM;

use super::base::{Base, SUB};
use super::order;
use super::records::{text, Kind};
use super::tree::{Changed, Tree, NOWHERE};
use crate::platform::{MapId, Storage};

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

/// The scan array's entry: the signature column (24 bytes), the name's place, the facts, the
/// extension hash, its folder's record index and two anchors (40 bytes), and its time-order
/// index (4 bytes).
pub const SCAN_ENTRY: u64 = 68;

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

/// One change entry in the scan array.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Scanned {
    kib: u32,
    time: u32,
    kind: Kind,
    rank_anchor: u32,
    time_anchor: u32,
}

/// What the writer and the search side share: the value published and not yet mapped, the
/// value mapped, and the scan array. In the product the search thread holds its own half; here
/// one thread runs both, as the harness drives them.
#[derive(Default)]
pub struct Shared {
    /// The newest value the writer handed over.
    pub pending: Option<Arc<Published>>,
    /// The value the search side mapped and answers from.
    pub mapped: Option<Arc<Published>>,
    scan: HashMap<(u32, u64, Vec<u8>), Scanned>,
    /// The scan array's capacity, in entries: shrunk to its live size at a switch or a rewrite.
    pub scan_capacity: u64,
    pub anchoring: Anchoring,
    rows: Option<(u64, Rc<Vec<Row>>)>,
    /// Each query's answer at its widest asked limit, for the value mapped: a shorter limit's
    /// answer is its prefix, since the order is total.
    answers: HashMap<(String, Vec<String>, u32, bool), (usize, Rc<Vec<Row>>)>,
}

impl Shared {
    /// The scan array's bytes as its mapped file would allocate them.
    pub fn scan_bytes(&self) -> u64 {
        self.scan_capacity.max(self.scan.len() as u64) * SCAN_ENTRY
    }

    pub fn scan_len(&self) -> usize {
        self.scan.len()
    }

    /// Shrinks the scan array to its live size (design 6.3).
    pub fn shrink(&mut self) {
        self.scan_capacity = self.scan.len() as u64;
    }

    /// The search side takes the pending value: its pair is mapped (the writer mapped it before
    /// handing it over), so it brings its scan array up to date and answers from it.
    pub fn adopt(&mut self) {
        let Some(value) = self.pending.take() else {
            return;
        };
        let mut wanted: HashSet<(u32, u64, Vec<u8>)> = HashSet::new();
        for unit in &value.units {
            let mut descended: HashMap<u64, Option<(u32, usize)>> = HashMap::new();
            for change in &unit.tree.changes {
                let id = (unit.unit, change.folder, change.entry.name.clone());
                wanted.insert(id.clone());
                let same = self.scan.get(&id).is_some_and(|had| {
                    had.kib == change.entry.kib
                        && had.time == change.entry.time
                        && had.kind == change.entry.kind
                });
                if same {
                    continue;
                }
                let anchors = anchor(
                    &unit.base,
                    &unit.tree,
                    change,
                    &mut descended,
                    &mut self.anchoring,
                );
                self.anchoring.anchored += 1;
                self.scan.insert(
                    id,
                    Scanned {
                        kib: change.entry.kib,
                        time: change.entry.time,
                        kind: change.entry.kind,
                        rank_anchor: anchors.0,
                        time_anchor: anchors.1,
                    },
                );
            }
        }
        let before = self.scan.len();
        self.scan.retain(|id, _| wanted.contains(id));
        self.anchoring.left += (before - self.scan.len()) as u64;
        self.scan_capacity = self.scan_capacity.max(self.scan.len() as u64);
        self.mapped = Some(value);
        self.rows = None;
        self.answers.clear();
    }
}

/// The position of a path among the base's entries in path byte order, from the tree: one
/// binary search of byte-ordered keys per folder level, no path built (design 4.2, anchors).
/// The descent to `folder` is done once a folder and kept in `descended`.
fn anchor(
    base: &Base,
    tree: &Tree,
    change: &Changed,
    descended: &mut HashMap<u64, Option<(u32, usize)>>,
    work: &mut Anchoring,
) -> (u32, u32) {
    let at = *descended.entry(change.folder).or_insert_with(|| {
        work.descents += 1;
        let names = tree.path(base, change.folder).unwrap_or_default();
        // Down through the base by the folder's path, as far as the base holds it.
        let mut ordinal = 0u32;
        for name in &names {
            work.key_searches += 1;
            match find_key(base, ordinal, name, true) {
                (_, Some(next)) => ordinal = next,
                (_, None) => return None,
            }
        }
        Some((ordinal, names.len()))
    });
    let position = match at {
        Some((ordinal, _)) => {
            work.key_searches += 1;
            let (at, _) = find_key(base, ordinal, &change.entry.name, false);
            let items = base.items(ordinal);
            match (at < items.len() / 4).then(|| Base::item(items, at)) {
                Some(item) if item & SUB != 0 => base.sub(item & !SUB).0,
                Some(item) => base.prank(item),
                None => base.sub(ordinal).1,
            }
        }
        // The folder lies where the base holds nothing: its place is past its deepest base
        // ancestor's block; ties among change entries break by their paths.
        None => 0,
    };
    let demoted = false;
    let chars = order::chars(&change.entry.name);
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
    let rank_anchor = lo;
    let mine = order::time_key(demoted, change.entry.time, position);
    let (mut lo, mut hi) = (0, base.header.tdemoted);
    work.order_searches += 1;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let rank = base.time_rank(mid);
        let entry = base.entry(rank);
        if order::time_key(entry.demoted(), entry.time, base.prank(rank)) < mine {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (rank_anchor, lo)
}

/// The first of a folder's path keys at or past `(name, sub)`, and the child folder when that
/// key is exactly `name\`.
fn find_key(base: &Base, ordinal: u32, name: &[u8], sub: bool) -> (usize, Option<u32>) {
    let items = base.items(ordinal);
    let count = items.len() / 4;
    let (mut lo, mut hi) = (0, count);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let (key, key_sub) = base.item_key(Base::item(items, mid));
        if order::key_cmp(key, key_sub, name, sub) == std::cmp::Ordering::Less {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let child = (lo < count)
        .then(|| Base::item(items, lo))
        .filter(|item| item & SUB != 0 && sub && base.item_key(*item).0 == name)
        .map(|item| item & !SUB);
    (lo, child)
}

/// The search side.
pub struct Search {
    pub shared: Rc<RefCell<Shared>>,
}

/// An entry the walk meets: its name, kind and facts, and the folder it opens when it is one.
struct Met<'a> {
    name: std::borrow::Cow<'a, [u8]>,
    kind: Kind,
    kib: u32,
    time: u32,
    folder: Option<u64>,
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
        let rows = Rc::new(walk(&value));
        shared.rows = Some((value.generation, rows.clone()));
        Some(rows)
    }

    /// What `query` answers, best first, at most `limit`, judged and ordered as
    /// `Catalog::search_at` does with `now` as the clock and `only_in` as `files.onlyIn`.
    pub fn query(
        &self,
        store: &dyn Storage,
        query: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
        bucket: bool,
    ) -> Vec<Row> {
        let value = self.shared.borrow().mapped.clone();
        let Some(value) = value else {
            return Vec::new();
        };
        if !Self::readable(&value, store) {
            return Vec::new();
        }
        let key = (query.to_string(), only_in.to_vec(), now, bucket);
        if let Some((widest, all)) = self.shared.borrow().answers.get(&key) {
            if *widest >= limit || all.len() < *widest {
                return all.iter().take(limit).cloned().collect();
            }
        }
        // Each entry judged by its name and facts before its path is built: only the rows that
        // can answer are made, then ordered as `search_at` orders them.
        let judge = Judge::new(query, only_in, now, bucket);
        let mut by_root: Vec<Vec<Row>> = vec![Vec::new(); value.roots.len()];
        visit(&value, &mut |at, seen| {
            if judge.passes(seen) {
                by_root[at].push(seen.row());
            }
        });
        let candidates = first_roots_first(by_root);
        let widest = limit.max(200);
        let all = Rc::new(answer(&candidates, query, widest, only_in, now, bucket));
        let out = all.iter().take(limit).cloned().collect();
        self.shared.borrow_mut().answers.insert(key, (widest, all));
        out
    }
}

/// One entry the walk meets: its unit, its folder's path as written, its name, and the facts a
/// row of it shows.
struct Seen<'a> {
    unit: u32,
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

/// Each named root's walk of the current tree, every answering entry handed to `each` with
/// the index of its root. Only a folder's path is built on the way down.
fn visit(value: &Published, each: &mut dyn FnMut(usize, &Seen<'_>)) {
    for (at_root, root) in value.roots.iter().enumerate() {
        let Some(unit) = value
            .units
            .iter()
            .find(|unit| unit.unit == root.unit && unit.present)
        else {
            continue;
        };
        let changes = changes_by_folder(&unit.tree);
        let prefix = root.written.trim_end_matches(['\\', '/']).to_string();
        // (folder, its path as written, its depth below the root, demoted)
        let mut stack: Vec<(u64, String, u32, bool)> = vec![(root.key, prefix, 0, false)];
        let mut guard: HashSet<u64> = HashSet::new();
        while let Some((folder, path, depth, demoted)) = stack.pop() {
            if !guard.insert(folder) {
                continue;
            }
            for met in content(unit, &changes, folder) {
                if !met.kind.answers() {
                    continue;
                }
                let Some(name) = text(&met.name) else {
                    continue;
                };
                let mut row_demoted = demoted;
                if depth == 0 && SYSTEM.contains(&name) {
                    if value.drop_system {
                        continue;
                    }
                    row_demoted = true;
                }
                let seen = Seen {
                    unit: unit.unit,
                    folder: &path,
                    name,
                    is_dir: matches!(met.kind, Kind::Folder | Kind::Partial),
                    kib: if met.kind == Kind::File { met.kib } else { 0 },
                    time: met.time,
                    demoted: row_demoted,
                };
                each(at_root, &seen);
                if let Some(child) = met.folder {
                    stack.push((child, seen.path(), depth + 1, row_demoted));
                }
            }
        }
    }
}

/// Every row of a value. A path an earlier root's walk answered is not answered again by a
/// later root's, as today's walk keeps the first; inside one walk nothing is folded together, so
/// an entry answering twice shows twice.
fn walk(value: &Published) -> Vec<Row> {
    let mut by_root: Vec<Vec<Row>> = vec![Vec::new(); value.roots.len()];
    visit(value, &mut |at, seen| by_root[at].push(seen.row()));
    first_roots_first(by_root)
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

fn changes_by_folder(tree: &Tree) -> HashMap<u64, Vec<&Changed>> {
    let mut out: HashMap<u64, Vec<&Changed>> = HashMap::new();
    for change in &tree.changes {
        out.entry(change.folder).or_default().push(change);
    }
    out
}

/// What a placed folder answers: its base children alive, and its change entries; each folder
/// among them that is placed here, to walk.
fn content<'a>(
    unit: &'a UnitView,
    changes: &HashMap<u64, Vec<&'a Changed>>,
    folder: u64,
) -> Vec<Met<'a>> {
    let base = &*unit.base;
    let tree = &*unit.tree;
    let mut out = Vec::new();
    let placed_here = |key: u64, name: &[u8]| -> bool {
        tree.place_of(base, key)
            .is_some_and(|(parent, own)| parent == folder && own == name)
            && tree.usable(base, key)
    };
    if let Some(ordinal) = base.ordinal(folder) {
        if tree.state_of(ordinal) != NOWHERE && !tree.placed.get(&folder).is_some_and(|place| !place.at_base) {
            let items = base.items(ordinal);
            let mut subs: HashMap<&[u8], u32> = HashMap::new();
            for at in 0..items.len() / 4 {
                let item = Base::item(items, at);
                if item & SUB != 0 {
                    let child = item & !SUB;
                    if let Some((_, name)) = base.folder_parent(child) {
                        subs.insert(name, child);
                    }
                }
            }
            for at in 0..items.len() / 4 {
                let item = Base::item(items, at);
                if item & SUB != 0 || tree.is_dead(item) {
                    continue;
                }
                let entry = base.entry(item);
                let folder_key = (entry.kind == Kind::Folder)
                    .then(|| subs.get(entry.name).map(|child| base.folder_key(*child)))
                    .flatten()
                    .filter(|key| placed_here(*key, entry.name));
                out.push(Met {
                    name: std::borrow::Cow::Borrowed(entry.name),
                    kind: entry.kind,
                    kib: entry.kib,
                    time: entry.time,
                    folder: folder_key,
                });
            }
        }
    }
    for change in changes.get(&folder).into_iter().flatten() {
        let entry = &change.entry;
        let folder_key = (entry.kind == Kind::Folder)
            .then_some(entry.key)
            .filter(|key| placed_here(*key, &entry.name));
        out.push(Met {
            name: std::borrow::Cow::Borrowed(entry.name.as_slice()),
            kind: entry.kind,
            kib: entry.kib,
            time: entry.time,
            folder: folder_key,
        });
    }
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
    needle: Vec<char>,
    bucket: bool,
}

impl Judge {
    fn new(query: &str, only_in: &[String], now: u32, bucket: bool) -> Self {
        let (asked, filters) = operators_at(query, now);
        let text = asked.trim().to_string();
        let filtering = !filters.asked_for_nothing();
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
            letter: if text.is_empty() {
                None
            } else {
                bucket_key(&text)
            },
            needle: text.to_lowercase().chars().collect(),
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
            }
        }
        if self.filtering
            && !self
                .filters
                .allows(seen.is_dir, seen.kib, seen.time, seen.name)
        {
            return false;
        }
        if !self.inside.is_empty() {
            let path = settled(&seen.path());
            if !self
                .inside
                .iter()
                .any(|folder| path.starts_with(folder.as_str()))
            {
                return false;
            }
        }
        self.needle.is_empty() || matches(&self.needle, seen.name).is_some()
    }
}

/// Today's `catalog::settled`.
pub fn settled(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// What `query` answers among `rows`, as `Catalog::search_at` does: judged by today's
/// `matches` with the bucket rule, filtered, then the `limit`-th by (class, demoted, length or
/// age) and everything tied with it, ordered by the path string.
pub fn answer(
    rows: &[Row],
    query: &str,
    limit: usize,
    only_in: &[String],
    now: u32,
    bucket: bool,
) -> Vec<Row> {
    let (asked, filters) = operators_at(query, now);
    let query = asked.trim();
    let filtering = !filters.asked_for_nothing();
    if query.is_empty() && !filtering {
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
    let letter = if query.is_empty() {
        None
    } else {
        bucket_key(query)
    };
    let needle: Vec<char> = query.to_lowercase().chars().collect();
    let mut scored: Vec<((Option<MatchClass>, bool, usize), &Row)> = Vec::new();
    for row in rows {
        let name = row.name();
        if bucket {
            if let Some(letter) = letter {
                if !word_starts(name).contains(&letter) {
                    continue;
                }
            }
        }
        if filtering && !filters.allows(row.is_dir, row.kib, row.time, name) {
            continue;
        }
        if !inside.is_empty() {
            let path = settled(&row.path);
            if !inside.iter().any(|folder| path.starts_with(folder.as_str())) {
                continue;
            }
        }
        let length = name.chars().count();
        if needle.is_empty() {
            let rank = match filters.content() {
                Some(_) => (u32::MAX - row.time) as usize,
                None => length,
            };
            scored.push(((None, row.demoted, rank), row));
            continue;
        }
        if let Some(class) = matches(&needle, name) {
            scored.push(((Some(class), row.demoted, length), row));
        }
    }
    if limit == 0 {
        return Vec::new();
    }
    let order = |a: &((Option<MatchClass>, bool, usize), &Row),
                 b: &((Option<MatchClass>, bool, usize), &Row)| {
        a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path))
    };
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit - 1, order);
        scored.truncate(limit);
    }
    scored.sort_by(order);
    scored.into_iter().map(|(_, row)| row.clone()).collect()
}
