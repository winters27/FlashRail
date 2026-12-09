//! `current_tree` (SECTION-SCOPE 2.2, 4): what answers, derived from contents, each folder's own
//! newest listing, the dates its parent's listings put on its entry, and the unit's scope and
//! table of dates, by one function run at every publish, at open, at a scope change and at the
//! switch.
//!
//! - A folder's **pointer** is its newest record's parent and name, else its base parent and base
//!   name. A folder is **placed** in `p` when its pointer names `p` and a name `p` compares equal
//!   to its entry's, `p`'s content lists it with that key, and the walk enters it: from a placed
//!   parent that is Full and current, every child whose role is not Shut; from any other, every
//!   child that passes. The unit's root is placed at its root. A place takes the parent's
//!   spelling (5.2).
//! - A placed folder is **current** when it has content, its outcome is not `Unlisted`, its path
//!   is its place's but for case, and its newest record's stamp (else the floor) is at least its
//!   `since` (2.2). One that is not is **blind**.
//! - A base folder's state byte: `HERE` at its base place, `CURRENT`, `ANSWERS` (Full and current
//!   there), `CHECK` (one of its base entries is dead). A base entry answers when its kind
//!   answers, its folder `ANSWERS` and, under `CHECK`, its dead bit is clear (4.1).
//! - A **change entry** is an entry that shows, of a placed folder that is Full and current, where
//!   it differs from its base entry or the folder is not at its base place; a child folder's
//!   entry only when that folder is placed there or nowhere.
//! - `owed` holds each blind folder, each folder a current folder lists that is placed nowhere,
//!   each placeholder whose row shows in a Full, current folder while its pointer names another
//!   place (listed alone, D335), and each current folder a named root's walk or a newer word
//!   below it waits on (3.1).
//!
//! A base folder on the fast path (a plain parent, and no date above the floor on the way) costs
//! its state byte and one lookup of its entry's dates.

use std::collections::{HashMap, HashSet, VecDeque};

use flashrail_match::scope::folded;

use super::base::BaseView;
use super::records::{join_path, split_path, text, Entry, Kind, Outcome};
use super::scan::{Changed, Source};
use super::scope::{self, Context, Dates, Role, UnitScope};
use super::tables::{ChildDates, Read};

/// A base folder's state, one byte (SECTION-SCOPE 4.1).
pub const NOWHERE: u8 = 0;
/// Placed at its base place.
pub const HERE: u8 = 1;
/// Full and current there: its base entries answer.
pub const ANSWERS: u8 = 2;
/// One of its base entries is dead.
pub const CHECK: u8 = 4;
/// Current there.
pub const CURRENT: u8 = 8;
/// On the walk's fast path: its context is plain and nothing on its way is dated above the floor.
const PLAIN: u8 = 16;

/// Where a placed folder is. A base folder at its base place with no record, whose parent's
/// content gives it its base entry's kind, has none: its state byte and the base say it all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place<'a> {
    /// Its parent's key, 0 for the root.
    pub parent: u64,
    /// Its name as its parent spells it.
    pub name: &'a [u8],
    /// The kind its parent's content gives it.
    pub kind: Kind,
    /// Whether it is current (2.2).
    pub current: bool,
    /// Whether its role is Full.
    pub full: bool,
    /// Whether it is at its base place.
    pub at_base: bool,
    /// Whether its content compares names exactly.
    pub case: bool,
}

const IS_CURRENT: u8 = 1;
const AT_PLACE: u8 = 2;
const IS_FULL: u8 = 4;
const IS_CASE: u8 = 8;

/// A placed folder as it is held: 24 bytes, its name in the arena (S1).
#[derive(Clone, Copy, Debug)]
struct Placed {
    key: u64,
    parent: u64,
    name: u32,
    len: u16,
    kind: u8,
    flags: u8,
}

/// Every placed folder but the base's at their base place with no record and their base kind:
/// while a tree is derived in the order they came, once sealed by key, each vector as long as what
/// it holds.
#[derive(Clone, Debug, Default)]
pub struct Places {
    list: Vec<Placed>,
    names: Vec<u8>,
    /// Each key's slot, until it is sealed.
    at: HashMap<u64, u32>,
    sealed: bool,
}

impl Places {
    fn place(&self, placed: &Placed) -> Place<'_> {
        let from = placed.name as usize;
        Place {
            parent: placed.parent,
            name: &self.names[from..from + usize::from(placed.len)],
            kind: Kind::from_byte(placed.kind).unwrap_or(Kind::Folder),
            current: placed.flags & IS_CURRENT != 0,
            full: placed.flags & IS_FULL != 0,
            at_base: placed.flags & AT_PLACE != 0,
            case: placed.flags & IS_CASE != 0,
        }
    }

    pub fn get(&self, key: u64) -> Option<Place<'_>> {
        let at = if self.sealed {
            self.list.binary_search_by_key(&key, |placed| placed.key).ok()?
        } else {
            *self.at.get(&key)? as usize
        };
        Some(self.place(&self.list[at]))
    }

    fn insert(&mut self, key: u64, place: Place<'_>) {
        let placed = Placed {
            key,
            parent: place.parent,
            name: self.names.len() as u32,
            len: place.name.len() as u16,
            kind: place.kind as u8,
            flags: if place.current { IS_CURRENT } else { 0 }
                | if place.at_base { AT_PLACE } else { 0 }
                | if place.full { IS_FULL } else { 0 }
                | if place.case { IS_CASE } else { 0 },
        };
        self.names.extend(place.name);
        match self.at.get(&key) {
            Some(at) => self.list[*at as usize] = placed,
            None => {
                self.at.insert(key, self.list.len() as u32);
                self.list.push(placed);
            }
        }
    }

    /// Every folder is placed: by key from here on, no byte over.
    fn seal(&mut self) {
        self.list.sort_unstable_by_key(|placed| placed.key);
        self.list.shrink_to_fit();
        self.names.shrink_to_fit();
        self.at = HashMap::new();
        self.sealed = true;
    }

    /// Each folder's key and place, by key once sealed.
    pub fn iter(&self) -> impl Iterator<Item = (u64, Place<'_>)> + '_ {
        self.list.iter().map(move |placed| (placed.key, self.place(placed)))
    }

    /// The bytes they hold.
    pub fn bytes(&self) -> u64 {
        (self.list.capacity() * std::mem::size_of::<Placed>() + self.names.capacity()) as u64
    }
}

/// Why a folder is owed (SECTION-SCOPE 3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Debt {
    /// Placed and not current: a deep listing.
    Blind,
    /// A current folder lists it and it is placed nowhere: a deep listing.
    Nowhere,
    /// Placed and current, and a named root's walk or a newer word below waits on it: a listing
    /// of it alone.
    Look,
}

/// One unit's current tree.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub root: u64,
    /// Every placed folder but the base's at their base place with no record and their base kind.
    pub placed: Places,
    /// One byte a base folder.
    pub state: Vec<u8>,
    /// One bit a base entry.
    pub dead: Vec<u64>,
    /// Dead bits a rebuild lowers: entries changed, removed or placed elsewhere.
    pub dead_count: u64,
    /// Dead bits of entries that do not show in a Full folder (the excluded folders' own, the
    /// dropped system folders'): counted apart, since no rebuild lowers them.
    pub shown_dead: u64,
    /// The keys owed a listing (3.1), sorted, as long as what it holds.
    pub owed: Vec<u64>,
    /// Each named folder that is placed, by key, sorted.
    pub named: Vec<u64>,
    /// The named roots that answer (current, their newest listing `Listed`): which of the
    /// settings' roots each is, and its folder's key, in the settings' order.
    pub roots: Vec<(u16, u64)>,
    /// The roots (their index in the unit's scope) whose walk owes a `look` on its way.
    pub ways: Vec<u16>,
    /// Indices into `scope.dates.entries` whose `Kind::Partial` / `Kind::Link` `Shut` child
    /// currently makes its `current == true` parent owe a listing (`durable(at) < child.since`),
    /// so `switch_dates` preserves and bumps them past `floor` across a rebuild (V5 seed 422).
    pub shut_dates: Vec<u16>,
    /// Placed, current Full parents holding a showing `Partial` placeholder (`(partial_key,
    /// parent_key)`), sorted, so `Look::placeholder` finds a placeholder with no pointer of its
    /// own (V5 seed 59).
    pub partials: Vec<(u64, u64)>,
    /// Base entries below base folders that are Shut, absent from a current parent or placed
    /// elsewhere, and below everything under them in the base (4.1).
    pub hidden: u64,
    /// How many entries answer from the list.
    pub changed: u64,
}

impl Tree {
    pub fn is_dead(&self, rank: u32) -> bool {
        self.dead
            .get(rank as usize / 64)
            .is_some_and(|word| word & (1 << (rank % 64)) != 0)
    }

    fn kill(&mut self, rank: u32) {
        let word = &mut self.dead[rank as usize / 64];
        let bit = 1u64 << (rank % 64);
        if *word & bit == 0 {
            *word |= bit;
            self.dead_count += 1;
        }
    }

    fn kill_shown(&mut self, rank: u32) {
        let word = &mut self.dead[rank as usize / 64];
        let bit = 1u64 << (rank % 64);
        if *word & bit == 0 {
            *word |= bit;
            self.shown_dead += 1;
        }
    }

    pub fn state_of(&self, ordinal: u32) -> u8 {
        self.state.get(ordinal as usize).copied().unwrap_or(NOWHERE)
    }

    /// Whether a folder is placed, and where: its parent and name (none for the root).
    pub fn place_of(&self, base: &BaseView<'_>, key: u64) -> Option<(u64, Vec<u8>)> {
        if let Some(place) = self.placed.get(key) {
            return Some((place.parent, place.name.to_vec()));
        }
        let ordinal = base.ordinal(key)?;
        if self.state_of(ordinal) & HERE == 0 {
            return None;
        }
        match base.folder_parent(ordinal) {
            Some((parent, name)) => Some((base.folder_key(parent), name.to_vec())),
            None => Some((0, Vec::new())),
        }
    }

    /// Zero-allocation lookup of a placed folder's parent key, name bytes and kind (used by
    /// 6.3 chain comparison without allocating per folder).
    pub fn place_and_kind<'a>(
        &'a self,
        base: &BaseView<'a>,
        key: u64,
    ) -> Option<(u64, &'a [u8], Kind)> {
        if let Some(place) = self.placed.get(key) {
            return Some((place.parent, place.name, place.kind));
        }
        let ordinal = base.ordinal(key)?;
        if self.state_of(ordinal) & HERE == 0 {
            return None;
        }
        match base.folder_entry(ordinal) {
            Some(rank) => {
                let entry = base.entry(rank);
                Some((base.folder_key(entry.folder), entry.name, entry.kind))
            }
            None => Some((0, &[], Kind::Folder)),
        }
    }

    pub fn is_placed(&self, base: &BaseView<'_>, key: u64) -> bool {
        self.place_of(base, key).is_some()
    }

    /// Whether a placed folder is current (2.2).
    pub fn is_current(&self, base: &BaseView<'_>, key: u64) -> bool {
        match self.placed.get(key) {
            Some(place) => place.current,
            None => base
                .ordinal(key)
                .is_some_and(|ordinal| self.state_of(ordinal) & CURRENT != 0),
        }
    }

    /// The kind a placed folder's parent's content gives it.
    pub fn kind_of(&self, base: &BaseView<'_>, key: u64) -> Option<Kind> {
        if let Some(place) = self.placed.get(key) {
            return Some(place.kind);
        }
        let ordinal = base.ordinal(key)?;
        if self.state_of(ordinal) & HERE == 0 {
            return None;
        }
        let rank = base.folder_entry(ordinal)?;
        Some(base.entry(rank).kind)
    }

    /// Whether a folder's content compares names exactly.
    pub fn case_of(&self, base: &BaseView<'_>, key: u64) -> bool {
        match self.placed.get(key) {
            Some(place) => place.case,
            None => base
                .ordinal(key)
                .is_some_and(|ordinal| base.folder_facts(ordinal).1),
        }
    }

    /// Whether a base entry answers (4.1): its kind answers, its folder `ANSWERS`, and where its
    /// folder is `CHECK` its dead bit is clear.
    pub fn answers(&self, base: &BaseView<'_>, rank: u32) -> bool {
        let entry = base.entry(rank);
        self.answers_node(entry.folder, entry.kind, rank)
    }

    /// Same as [`Self::answers`] using pre-decoded `(folder, kind)` from `BaseView::entry_node`
    /// so fast filtered scans skip reading `facts.bin` on non-matching entries (F1.7).
    #[inline]
    pub fn answers_node(&self, folder: u32, kind: Kind, rank: u32) -> bool {
        let state = self.state_of(folder);
        kind.answers() && state & ANSWERS != 0 && (state & CHECK == 0 || !self.is_dead(rank))
    }

    /// Whether a folder is owed a listing.
    pub fn owes(&self, key: u64) -> bool {
        self.owed.binary_search(&key).is_ok()
    }

    /// Placed, current Full parents that hold `key` as a showing `Partial` placeholder without
    /// requiring `key` to have its own pointer (V5 seed 59).
    pub fn partial_parents(&self, key: u64) -> impl Iterator<Item = u64> + '_ {
        let start = self.partials.partition_point(|(k, _)| *k < key);
        self.partials[start..]
            .iter()
            .take_while(move |(k, _)| *k == key)
            .map(|(_, parent)| *parent)
    }

    /// Why a folder is owed, when it is.
    pub fn debt(&self, base: &BaseView<'_>, key: u64) -> Option<Debt> {
        if !self.owes(key) {
            return None;
        }
        Some(if !self.is_placed(base, key) {
            Debt::Nowhere
        } else if self.is_current(base, key) {
            Debt::Look
        } else {
            Debt::Blind
        })
    }

    /// A placed folder's path, its names from the unit's root.
    pub fn path(&self, base: &BaseView<'_>, key: u64) -> Option<Vec<Vec<u8>>> {
        let mut names = Vec::new();
        let mut at = key;
        let mut guard = 0;
        while at != self.root {
            let (parent, name) = self.place_of(base, at)?;
            names.push(name);
            at = parent;
            guard += 1;
            if guard > 4096 {
                return None;
            }
        }
        names.reverse();
        Some(names)
    }

    /// Whether `header_path` matches a placed folder `parent`'s path plus `name`, comparing each
    /// placed ancestor name the way its own parent compares names (`case_of`, matching § 5.3
    /// currency: skips non-case renames and case-sensitive ancestor renames while allowing
    /// case-only renames under case-insensitive ancestors; V5 seeds 58, 1100).
    pub fn matches_child_path(
        &self,
        base: &BaseView<'_>,
        parent: u64,
        name: &[u8],
        header_path: &[u8],
    ) -> bool {
        let mut chain: Vec<(bool, Vec<u8>)> = Vec::new();
        let mut at = parent;
        let mut guard = 0;
        while at != self.root {
            let Some((above, own)) = self.place_of(base, at) else {
                return false;
            };
            chain.push((self.case_of(base, above), own));
            at = above;
            guard += 1;
            if guard > 4096 {
                return false;
            }
        }
        chain.reverse();
        let parts = split_path(header_path);
        if parts.len() != chain.len() + 1 {
            return false;
        }
        chain
            .iter()
            .zip(&parts[..chain.len()])
            .all(|((case, own), got)| same_name(*case, own, got))
            && parts[chain.len()] == name
    }

    /// The scope's context of a placed folder (4): `step` from the unit's root down its places,
    /// each name with the kind its parent gives it, compared as its parent compares names.
    pub fn context_of(
        &self,
        base: &BaseView<'_>,
        scope: &UnitScope,
        dates: &Dates,
        key: u64,
    ) -> Option<Context> {
        let mut chain: Vec<(u64, Vec<u8>, u64)> = Vec::new();
        let mut at = key;
        while at != self.root {
            let (parent, name) = self.place_of(base, at)?;
            chain.push((parent, name, at));
            at = parent;
            if chain.len() > 4096 {
                return None;
            }
        }
        let mut context = scope::start(scope, dates);
        for (parent, name, child) in chain.iter().rev() {
            let kind = self.kind_of(base, *child)?;
            let case = self.case_of(base, *parent);
            context = scope::step(scope, dates, &context, case, name, kind).context;
        }
        Some(context)
    }

    /// Whether every folder above the one at `path` (folded names from the unit's root, narrowed
    /// by `written` when exact case matters under a `case_sensitive` ancestor) is placed and
    /// current: the unit's root and each folder on the way (2.5's clearing of a carried path).
    pub fn path_current(
        &self,
        tables: &Read<'_>,
        path: &[String],
        written: Option<&[Vec<u8>]>,
    ) -> bool {
        let base = &tables.base;
        let mut frontier = vec![self.root];
        for (depth, upper) in path
            .iter()
            .take(path.len().saturating_sub(1))
            .enumerate()
        {
            let want = written.and_then(|names| names.get(depth));
            let mut next = Vec::new();
            for at in frontier {
                if !self.is_current(base, at) {
                    return false;
                }
                let Some(content) = tables.content(at) else {
                    return false;
                };
                let case = self.case_of(base, at);
                for entry in content {
                    if entry.kind.placed()
                        && text(&entry.name).is_some_and(|name| folded(name) == *upper)
                        && want.is_none_or(|name| same_name(case, &entry.name, name))
                        && self
                            .place_of(base, entry.key)
                            .is_some_and(|(parent, name)| parent == at && name == entry.name)
                    {
                        next.push(entry.key);
                    }
                }
            }
            if next.is_empty() {
                return false;
            }
            frontier = next;
        }
        frontier.into_iter().all(|at| self.is_current(base, at))
    }

    /// The private bytes of the publish: the folder state, the dead bits, and the place of each
    /// folder with records or not at its base place (design S1).
    pub fn private_bytes(&self) -> u64 {
        self.state.capacity() as u64
            + self.dead.capacity() as u64 * 8
            + self.placed.bytes()
    }
}

/// What it cost, for the gates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Base folders whose state was read.
    pub folders: u64,
    /// Names of folders with records looked at.
    pub names: u64,
}

/// Whether two names are one as a folder compares them: exactly when `case`, else folded.
pub fn same_name(case: bool, one: &[u8], two: &[u8]) -> bool {
    one == two
        || (!case
            && matches!((text(one), text(two)), (Some(one), Some(two)) if folded(one) == folded(two)))
}

/// Whether a path a record holds is its place's, each name equal but for case (5.3).
fn same_path(one: &[u8], two: &[u8]) -> bool {
    if one == two {
        return true;
    }
    let (one, two) = (split_path(one), split_path(two));
    one.len() == two.len() && one.iter().zip(&two).all(|(one, two)| same_name(false, one, two))
}

const NONE: u32 = u32::MAX;

/// What a folder off the fast path hands its children.
#[derive(Clone, Copy, Debug)]
struct Walk {
    reach: u64,
    full: u64,
    /// Its context's index in `Rule::ctxs`, NONE when plain.
    ctx: u32,
    /// The table entries with names left below it (an index into `Rule::dated`), NONE for none.
    dated: u32,
    depth: u16,
}

impl Walk {
    /// A plain folder's walk where its own was not kept (the fast path). Its depth is 1, never 0:
    /// depth 0's context is the unit root's, with its roots, its exclusions and `top`, and a plain
    /// context reads the same at every other depth.
    const PLAIN: Walk = Walk {
        reach: 0,
        full: 0,
        ctx: NONE,
        dated: NONE,
        depth: 1,
    };

    fn plain(&self) -> bool {
        self.ctx == NONE && self.dated == NONE
    }
}

/// What `step` and 2.2 make of a child.
struct Child {
    walk: Walk,
    role: Role,
    passes: bool,
    /// Whether its row shows in a Full parent.
    shows: bool,
    /// The roots it is, by their index in the unit's scope.
    named: Vec<usize>,
    since: u64,
    fast: bool,
}

/// The rule over one derivation: the scope and its table, the dates on entries, and the store of
/// what each folder off the fast path hands its children.
struct Rule<'a> {
    scope: &'a UnitScope,
    dates: &'a Dates,
    stamps: ChildDates<'a>,
    floor: u64,
    ctxs: Vec<Context>,
    dated: Vec<Vec<u32>>,
    walks: HashMap<u64, Walk>,
}

impl<'a> Rule<'a> {
    fn new(scope: &'a UnitScope, dates: &'a Dates, stamps: ChildDates<'a>, floor: u64) -> Self {
        let start = scope::start(scope, dates);
        Rule {
            scope,
            dates,
            stamps,
            floor,
            ctxs: vec![start],
            dated: Vec::new(),
            walks: HashMap::new(),
        }
    }

    /// The unit's root's walk: its table entry's date, every other entry a candidate below it.
    fn root(&mut self) -> Walk {
        let since = self
            .dates
            .entries
            .iter()
            .find(|dated| dated.path.is_empty())
            .map_or(0, |dated| dated.since);
        let all: Vec<u32> = (0..self.dates.entries.len() as u32)
            .filter(|at| !self.dates.entries[*at as usize].path.is_empty())
            .collect();
        let dated = if all.is_empty() {
            NONE
        } else {
            self.dated.push(all);
            self.dated.len() as u32 - 1
        };
        Walk {
            reach: 0,
            full: since,
            ctx: 0,
            dated,
            depth: 0,
        }
    }

    /// The plain context at `depth`, by its fields (`Context::plain`): Full, not `top`, nothing
    /// excluded, named or carried at or below it. It is the same whatever the unit's root is, so
    /// a folder below a named root takes the fast path when the unit's root is no root. Depth 0
    /// is the unit's root's own and never plain.
    fn plain_at(&self, depth: u16) -> Context {
        Context::plain(depth.max(1))
    }

    fn walk_of(&self, state: u8, key: u64) -> Walk {
        if state & PLAIN != 0 {
            return Walk::PLAIN;
        }
        self.walks.get(&key).copied().unwrap_or(Walk::PLAIN)
    }

    fn context(&mut self, walk: &Walk) -> Context {
        if walk.ctx == NONE {
            self.plain_at(walk.depth)
        } else {
            self.ctxs[walk.ctx as usize].clone()
        }
    }

    /// Whether a folder's context leads to a named root below it.
    fn leads(&self, walk: &Walk) -> bool {
        walk.ctx != NONE && self.ctxs[walk.ctx as usize].leads().next().is_some()
    }

    /// 2.2 and 4 for the entry `name` of kind `kind` and key `key` of a folder whose walk is
    /// `parent` and which compares names exactly when `case`.
    fn child(&mut self, parent: &Walk, case: bool, name: &[u8], kind: Kind, key: u64) -> Child {
        let (placed, entered) = if key == 0 {
            (0, 0)
        } else {
            self.stamps.get(key).unwrap_or((0, 0))
        };
        if parent.plain() && parent.reach.max(parent.full).max(placed).max(entered) <= self.floor {
            // A plain parent: a folder is Full and plain, anything else is never entered (and
            // every kind that answers shows, which the change entries read as plain).
            let role = if kind == Kind::Folder {
                Role::Full
            } else {
                Role::Shut
            };
            return Child {
                walk: Walk {
                    depth: parent.depth + 1,
                    ..Walk::PLAIN
                },
                role,
                passes: false,
                shows: kind.answers(),
                named: Vec::new(),
                since: 0,
                fast: true,
            };
        }
        let parent_ctx = self.context(parent);
        let judged = scope::step(self.scope, self.dates, &parent_ctx, case, name, kind);
        let depth = parent.depth + 1;
        let mut folded_table: Option<(u64, u64)> = None;
        let mut written_table: Option<(u64, u64)> = None;
        let mut dated = NONE;
        if parent.dated != NONE {
            let upper = text(name).map(folded);
            let mut below = Vec::new();
            for &at in &self.dated[parent.dated as usize] {
                let entry = &self.dates.entries[at as usize];
                if upper.is_some() && entry.path.get(usize::from(parent.depth)) == upper.as_ref() {
                    if let Some(written) = entry.written.as_deref() {
                        let Some(want) = written.get(usize::from(parent.depth)) else {
                            continue;
                        };
                        if !same_name(case, name, want) {
                            continue;
                        }
                    }
                    if entry.path.len() == usize::from(depth) {
                        let slot = if entry.written.is_some() {
                            &mut written_table
                        } else {
                            &mut folded_table
                        };
                        *slot = Some(match *slot {
                            Some((since, marked)) => {
                                (since.max(entry.since), marked.max(entry.marked))
                            }
                            None => (entry.since, entry.marked),
                        });
                    } else {
                        below.push(at);
                    }
                }
            }
            if !below.is_empty() {
                self.dated.push(below);
                dated = self.dated.len() as u32 - 1;
            }
        }
        let table = written_table.or(folded_table);
        let reach = parent.reach.max(placed);
        let own = parent.full.max(entered);
        let full = if !judged.named.is_empty() {
            table.map_or(0, |(since, _)| since).max(entered)
        } else {
            match table {
                Some((since, marked)) if own <= marked => since,
                _ => own,
            }
        };
        let since = reach.max(full);
        // No context is kept for a Shut child: it is never entered.
        let ctx = if judged.context.role == Role::Shut || judged.context == self.plain_at(depth) {
            NONE
        } else {
            self.ctxs.push(judged.context.clone());
            self.ctxs.len() as u32 - 1
        };
        Child {
            walk: Walk {
                reach,
                full,
                ctx,
                dated,
                depth,
            },
            role: judged.context.role,
            passes: judged.passes,
            shows: judged.shows,
            named: judged.named.iter().collect(),
            since,
            fast: false,
        }
    }
}

/// Every placed folder at folded `path` (from the unit's root), paired with its exact on-disk
/// name components, its role, and its date under `scope` and `dates`, plus whether any ancestor
/// along `path` had `case_sensitive == true`: what a change of scope dates by (2.3's `T0`, V5
/// seeds 202, 25, 727).
pub fn placed_all(
    tree: &Tree,
    tables: &Read<'_>,
    scope: &UnitScope,
    dates: &Dates,
    path: &[String],
) -> (Vec<(Vec<Vec<u8>>, Role, u64)>, bool) {
    let base = &tables.base;
    if !tree.is_placed(base, tree.root) {
        return (Vec::new(), false);
    }
    let mut rule = Rule::new(scope, dates, tables.dates, tables.floor);
    let walk = rule.root();
    let role = rule.ctxs[0].role;
    let since = walk.reach.max(walk.full);
    let mut frontier: Vec<(u64, Walk, Role, u64, Vec<Vec<u8>>)> =
        vec![(tree.root, walk, role, since, Vec::new())];
    let mut case_sensitive = false;
    for upper in path {
        let mut next = Vec::new();
        for (at, walk, _, _, names) in frontier {
            let case = tree.case_of(base, at);
            case_sensitive |= case;
            let Some(content) = tables.content(at) else {
                continue;
            };
            for entry in content {
                if entry.kind.placed()
                    && entry.key != 0
                    && text(&entry.name).is_some_and(|name| folded(name) == *upper)
                    && tree
                        .place_of(base, entry.key)
                        .is_some_and(|(parent, name)| parent == at && name == entry.name)
                {
                    let child = rule.child(&walk, case, &entry.name, entry.kind, entry.key);
                    let mut child_names = names.clone();
                    child_names.push(entry.name);
                    next.push((entry.key, child.walk, child.role, child.since, child_names));
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    let found = frontier
        .into_iter()
        .map(|(_, _, role, since, names)| (names, role, since))
        .collect();
    (found, case_sensitive)
}

/// Whether the store may hold content at `path` (folded names from the unit's root), for a purge
/// (6.1): the tree places a folder there with content, or places none and no current folder above
/// says it is absent (a parent blind or owed, whose base may hold it). Walks every matching placed
/// branch under `case_sensitive` ancestors.
pub fn held_at(tree: &Tree, tables: &Read<'_>, path: &[String]) -> bool {
    let base = &tables.base;
    let mut frontier = vec![tree.root];
    for upper in path {
        let mut next = Vec::new();
        for at in frontier {
            let Some(content) = tables.content(at) else {
                if !tree.is_current(base, at) {
                    return true;
                }
                continue;
            };
            let mut matched = false;
            for entry in content {
                if entry.kind.placed()
                    && text(&entry.name).is_some_and(|name| folded(name) == *upper)
                {
                    matched = true;
                    let here = tree
                        .place_of(base, entry.key)
                        .is_some_and(|(parent, name)| parent == at && name == entry.name);
                    if !here {
                        return true;
                    }
                    next.push(entry.key);
                }
            }
            if !matched && !tree.is_current(base, at) {
                return true;
            }
        }
        if next.is_empty() {
            return false;
        }
        frontier = next;
    }
    frontier.into_iter().any(|at| tables.content(at).is_some())
}

/// The current tree of `tables` with `root` as the unit's root under `scope` and its table
/// `dates`, and its change entries, by their folders' keys and their names.
pub fn current_tree(
    tables: &Read<'_>,
    root: u64,
    scope: &UnitScope,
    dates: &Dates,
    work: &mut Work,
) -> (Tree, Vec<Changed>) {
    let base = &tables.base;
    let floor = tables.floor;
    let folders = base.folders() as usize;
    let mut rule = Rule::new(scope, dates, tables.dates, floor);
    let root_walk = rule.root();
    let root_role = rule.ctxs[0].role;
    let root_since = root_walk.reach.max(root_walk.full);
    rule.walks.insert(root, root_walk);
    let mut tree = Tree {
        root,
        placed: Places::default(),
        state: vec![NOWHERE; folders],
        dead: vec![0; (base.entries() as usize).div_ceil(64)],
        ..Tree::default()
    };
    let durable = |key: u64| {
        tables
            .folders
            .get(&key)
            .map_or(floor, |folder| folder.header.stamp)
    };
    let mut queue: VecDeque<u64> = VecDeque::new();
    // Folders a current folder lists that say they are elsewhere: that folder, and the name it
    // lists them by.
    let mut listed_nowhere: HashMap<u64, (u64, Vec<u8>)> = HashMap::new();
    // Current folders that list a folder the tree placed in another folder: that folder, and the
    // one the tree placed it in (D339).
    let mut held_twice: Vec<(u64, u64)> = Vec::new();
    // Current folders that list a folder the tree did not place as it met it: that folder, and
    // the one that lists it (D340).
    let mut held_nowhere: Vec<(u64, u64)> = Vec::new();
    let mut owed: Vec<u64> = Vec::new();
    // Placed folders whose context leads to a named root below them, for the way debts.
    let mut leading: Vec<u64> = Vec::new();
    // Base ordinals `step` shut from a placed parent, for the hidden entries.
    let mut shut: Vec<u64> = vec![0; folders.div_ceil(64)];

    // 1. Base folders at their base place, parents first (ordinals run depth first).
    for ordinal in 0..folders as u32 {
        work.folders += 1;
        let key = base.folder_key(ordinal);
        let record = tables.folders.get(&key);
        let Some((parent, name)) = base.folder_parent(ordinal) else {
            if key != root {
                continue;
            }
            // The unit's root, at its base place.
            let (outcome, case) = match record {
                Some(record) if !record.header.path.is_empty() => {
                    (Outcome::Unlisted, record.header.case_sensitive)
                }
                Some(record) => (record.header.outcome, record.header.case_sensitive),
                None => base.folder_facts(ordinal),
            };
            let current = outcome != Outcome::Unlisted && durable(key) >= root_since;
            let mut state = HERE;
            if current {
                state |= CURRENT;
                if root_role == Role::Full {
                    state |= ANSWERS;
                }
            }
            tree.state[ordinal as usize] = state;
            // Placed with a record only, as every base folder at its base place: with none its
            // state byte and the base answer for it, and its content is the base's alone (S1).
            if record.is_some() {
                tree.placed.insert(
                    key,
                    Place {
                        parent: 0,
                        name: &[],
                        kind: Kind::Folder,
                        current,
                        full: root_role == Role::Full,
                        at_base: true,
                        case,
                    },
                );
                queue.push_back(key);
            }
            if !current {
                owed.push(key);
            }
            continue;
        };
        let parent_state = tree.state_of(parent);
        if parent_state & HERE == 0 {
            continue;
        }
        let parent_key = base.folder_key(parent);
        let base_kind = base
            .folder_entry(ordinal)
            .map_or(Kind::File, |rank| base.entry(rank).kind);
        let parent_records = tables.folders.contains_key(&parent_key);
        let through = if parent_records {
            tables.child(parent_key, name).map_or(base_kind, |entry| entry.kind)
        } else {
            base_kind
        };
        // Its base parent lists it there: one with no record does by construction.
        let listed =
            base_kind.placed() && (!parent_records || tables.lists(parent_key, name, key));
        if !listed {
            continue;
        }
        let parent_walk = rule.walk_of(parent_state, parent_key);
        let open = parent_state & ANSWERS != 0;
        // A parent that is not Full and current enters what passes, and nothing passes below a
        // plain context.
        if !open && parent_walk.plain() {
            continue;
        }
        let case = tree.case_of(base, parent_key);
        let child = rule.child(&parent_walk, case, name, through, key);
        if child.role == Role::Shut {
            shut[ordinal as usize / 64] |= 1 << (ordinal % 64);
        }
        let entered = if open {
            child.role != Role::Shut
        } else {
            child.passes
        };
        if !entered {
            if through == Kind::Partial
                && open
                && child.shows
                && tables.folders.contains_key(&key)
            {
                tree.partials.push((key, parent_key));
            }
            continue;
        }
        let pointed = tables
            .pointer(key)
            .is_some_and(|(at, own)| at == parent_key && same_name(case, &own, name));
        if !pointed {
            if parent_state & CURRENT != 0 {
                listed_nowhere.insert(key, (parent_key, name.to_vec()));
            }
            continue;
        }
        let (outcome, path_ok, case_here) = match record {
            None => {
                let (outcome, case_here) = base.folder_facts(ordinal);
                (outcome, true, case_here)
            }
            Some(record) => (
                record.header.outcome,
                same_path(record.header.path, &tables.base_header(ordinal).path),
                record.header.case_sensitive,
            ),
        };
        let current = outcome != Outcome::Unlisted && path_ok && durable(key) >= child.since;
        let full = child.role == Role::Full;
        let mut state = HERE;
        if current {
            state |= CURRENT;
            if full {
                state |= ANSWERS;
            }
        }
        if child.fast {
            state |= PLAIN;
        } else {
            rule.walks.insert(key, child.walk);
        }
        tree.state[ordinal as usize] = state;
        if record.is_some() || through != base_kind {
            tree.placed.insert(
                key,
                Place {
                    parent: parent_key,
                    name,
                    kind: through,
                    current,
                    full,
                    at_base: true,
                    case: case_here,
                },
            );
        }
        if record.is_some() {
            queue.push_back(key);
        }
        if !current {
            owed.push(key);
        }
        if !child.named.is_empty() {
            tree.named.push(key);
            // A blind `Full` named root still spells its current carried descendants (SECTION-SCOPE
            // 4.2 / 5.1, K13 `start=9 ops=[20, 2, 3]`); its own entries stay silent since `ANSWERS`
            // is clear while `!current`.
            if full && matches!(outcome, Outcome::Listed | Outcome::Unlisted) {
                tree.roots
                    .extend(child.named.iter().map(|at| (scope.roots[*at].written, key)));
            }
        }
        if rule.leads(&child.walk) {
            leading.push(key);
        }
    }

    // 2. The rest, from every placed folder whose content is not the base's alone: a folder with
    // records at its base place offers its changed names, any other placed folder the whole of
    // its content.
    if !tree.is_placed(base, root) {
        // The unit's root is not at its base place: its root changed, or the base is empty.
        let record = tables.folders.get(&root);
        let current = record.is_some_and(|record| {
            record.header.path.is_empty() && record.header.outcome != Outcome::Unlisted
        }) && durable(root) >= root_since;
        let case = record.is_some_and(|record| record.header.case_sensitive);
        tree.placed.insert(
            root,
            Place {
                parent: 0,
                name: &[],
                kind: Kind::Folder,
                current,
                full: root_role == Role::Full,
                at_base: false,
                case,
            },
        );
        if !current {
            owed.push(root);
        }
        queue.push_back(root);
    }
    // The unit's root as a named root, and as the first step of every root's way.
    let root_can_spell = root_role == Role::Full
        && matches!(
            tables.header_outcome(root),
            Some(Outcome::Listed | Outcome::Unlisted)
        );
    for path in &scope.roots {
        if path.names.is_empty() {
            tree.named.push(root);
            if root_can_spell {
                tree.roots.push((path.written, root));
            }
        }
    }
    if rule.leads(&root_walk) {
        leading.push(root);
    }
    while let Some(folder) = queue.pop_front() {
        let Some(place) = tree.placed.get(folder) else {
            continue;
        };
        let (at_base, current, case) = (place.at_base, place.current, place.case);
        let open = current && place.full;
        let walk = match base.ordinal(folder) {
            Some(ordinal) if at_base => rule.walk_of(tree.state_of(ordinal), folder),
            _ => rule.walks.get(&folder).copied().unwrap_or(Walk::PLAIN),
        };
        if !open && walk.plain() {
            continue;
        }
        let children: Vec<Entry> = if at_base {
            tables
                .overlay(folder)
                .into_iter()
                .filter_map(|(_, change)| change.entry)
                .collect()
        } else {
            tables.content(folder).unwrap_or_default()
        };
        let path = tree
            .path(base, folder)
            .map(|names| join_path(&names))
            .unwrap_or_default();
        for entry in children {
            work.names += 1;
            if !entry.kind.placed() || entry.key == 0 || entry.key == folder {
                continue;
            }
            if let Some((parent, _)) = tree.place_of(base, entry.key) {
                if current && parent != folder {
                    held_twice.push((folder, parent));
                }
                continue;
            }
            let child = rule.child(&walk, case, &entry.name, entry.kind, entry.key);
            let entered = if open {
                child.role != Role::Shut
            } else {
                child.passes
            };
            let pointed = |key: u64| {
                tables
                    .pointer(key)
                    .is_some_and(|(at, name)| at == folder && same_name(case, &name, &entry.name))
            };
            if !entered {
                if entry.kind == Kind::Partial && open && child.shows {
                    tree.partials.push((entry.key, folder));
                }
                // A placeholder whose row shows here, whose pointer names another place, is owed
                // a listing of itself alone: its own word gives the pointer this place, and the
                // records in it are kept from then on (D335).
                let moved = entry.kind == Kind::Partial
                    && tables.pointer(entry.key).is_some()
                    && !pointed(entry.key);
                if open && child.shows && moved {
                    listed_nowhere.insert(entry.key, (folder, entry.name.clone()));
                }
                if current {
                    held_nowhere.push((entry.key, folder));
                }
                continue;
            }
            let pointed = pointed(entry.key);
            if !pointed {
                if current {
                    listed_nowhere.insert(entry.key, (folder, entry.name.clone()));
                    held_nowhere.push((entry.key, folder));
                }
                continue;
            }
            let mut child_path = path.clone();
            if !child_path.is_empty() {
                child_path.push(b'\\');
            }
            child_path.extend(&entry.name);
            let (has, outcome, path_ok, case_here) =
                match (tables.folders.get(&entry.key), base.ordinal(entry.key)) {
                    (Some(record), _) => (
                        true,
                        record.header.outcome,
                        same_path(record.header.path, &child_path),
                        record.header.case_sensitive,
                    ),
                    (None, Some(ordinal)) => {
                        let (outcome, case_here) = base.folder_facts(ordinal);
                        let path_ok = same_path(&tables.base_header(ordinal).path, &child_path);
                        (true, outcome, path_ok, case_here)
                    }
                    (None, None) => (false, Outcome::Unlisted, false, false),
                };
            let current_here = has
                && outcome != Outcome::Unlisted
                && path_ok
                && durable(entry.key) >= child.since;
            let full = child.role == Role::Full;
            rule.walks.insert(entry.key, child.walk);
            tree.placed.insert(
                entry.key,
                Place {
                    parent: folder,
                    name: &entry.name,
                    kind: entry.kind,
                    current: current_here,
                    full,
                    at_base: false,
                    case: case_here,
                },
            );
            if !current_here {
                owed.push(entry.key);
            }
            if !child.named.is_empty() {
                tree.named.push(entry.key);
                if full && matches!(outcome, Outcome::Listed | Outcome::Unlisted) {
                    tree.roots.extend(
                        child.named.iter().map(|at| (scope.roots[*at].written, entry.key)),
                    );
                }
            }
            if rule.leads(&child.walk) {
                leading.push(entry.key);
            }
            queue.push_back(entry.key);
        }
    }

    tree.placed.seal();

    // 3. What is owed (3.1): the blind (above), the folders placed nowhere, and the current
    // folders a root's way or a newer word below waits on.
    for (key, (lister, _)) in &listed_nowhere {
        match tree.place_of(base, *key) {
            None => owed.push(*key),
            Some((parent, _)) if parent != *lister => held_twice.push((*lister, parent)),
            Some(_) => {}
        }
    }
    // A folder has one parent: one that two current folders list, the tree placing it in one,
    // owes a listing of each (D339). Moved while its old parent's records were lost (a busy
    // folder, a journal gap), the stale one lists it until it lists again.
    for (lister, parent) in held_twice {
        if tree.is_current(base, lister) && tree.is_current(base, parent) {
            owed.push(lister);
            owed.push(parent);
        }
    }
    // A folder placed nowhere that more than one current folder lists (its base parent among them
    // while it still lists it by its base name) answers in the newest listing alone (step 6), and
    // a rebuild writes it there alone (`kept_of`). Every other holder owes a listing: its listing
    // is stale, and would answer the folder again once the newest holder drops it (D340; seed 56:
    // `Octo`, never entered, moved from `Documents` into `MobileSync`). Its next listing ends it.
    let mut holders: HashMap<u64, Vec<(u64, u64)>> = HashMap::new();
    for (key, holder) in held_nowhere {
        if !tree.is_placed(base, key) {
            holders
                .entry(key)
                .or_default()
                .push((tables.content_stamp(holder), holder));
        }
    }
    for (key, mut held) in holders {
        let place = base.ordinal(key).and_then(|ordinal| base.folder_parent(ordinal));
        if let Some((parent, name)) = place {
            let parent = base.folder_key(parent);
            let listed = tree.is_current(base, parent) && tables.lists(parent, name, key);
            if listed && held.iter().all(|(_, at)| *at != parent) {
                held.push((tables.content_stamp(parent), parent));
            }
        }
        if let Some(newest) = held.iter().max().copied() {
            owed.extend(held.iter().filter(|one| **one != newest).map(|(_, at)| *at));
        }
    }
    // A folder placed nowhere whose own listing names a current parent that does not list it,
    // and is newer than that parent's listing, owes the parent a listing: the parent's is the
    // stale one (seed 211: a rebuild wrote `Taxes` in the old parent alone, and the newer
    // listing that held it lost it; seed 670: a `Partial` placeholder whose own listing writes
    // `Outcome::Unlisted` under its new parent after a rebuild dropped it there). A listing of
    // the parent newer than the record ends it. A child `step` shuts under `parent` (such as a
    // Shut listing under a Way parent whose cut content drops it) is ignored: listing `parent`
    // would not enter or keep it (K13 `start=1 ops=[14, 2, 0]`).
    for folder in tables.folders.values() {
        let header = &folder.header;
        let (key, parent) = (header.key, header.parent);
        if key == root || parent == 0 || tree.is_placed(base, key) {
            continue;
        }
        if !tree.is_current(base, parent)
            || header.stamp <= durable(parent)
            || tables.lists(parent, header.name, key)
        {
            continue;
        }
        let parent_walk = match base.ordinal(parent) {
            Some(ordinal) if tree.state_of(ordinal) & HERE != 0 => {
                rule.walk_of(tree.state_of(ordinal), parent)
            }
            _ => rule.walks.get(&parent).copied().unwrap_or(Walk::PLAIN),
        };
        let case = tree.case_of(base, parent);
        if rule
            .child(&parent_walk, case, header.name, Kind::Folder, key)
            .role
            != Role::Shut
        {
            owed.push(parent);
        }
    }
    // A way: the walk of a root stops at a current folder that is older than the root's mark, or
    // holds a probe of the next name.
    for &folder in &leading {
        if !tree.is_current(base, folder) {
            continue;
        }
        let walk = rule.walks.get(&folder).copied().unwrap_or(Walk::PLAIN);
        if walk.ctx == NONE {
            continue;
        }
        let context = rule.ctxs[walk.ctx as usize].clone();
        let case = tree.case_of(base, folder);
        let content = tables.content(folder).unwrap_or_default();
        for at in context.leads() {
            let root_path = &scope.roots[at];
            let Some(next) = root_path.names.get(usize::from(walk.depth)) else {
                continue;
            };
            let goes_on = content.iter().any(|entry| {
                entry.kind.placed()
                    && same_name(case, &entry.name, next)
                    && tree
                        .place_of(base, entry.key)
                        .is_some_and(|(parent, name)| parent == folder && name == entry.name)
            });
            if goes_on {
                continue;
            }
            let upper: Vec<String> = root_path
                .names
                .iter()
                .map(|name| folded(&String::from_utf8_lossy(name)))
                .collect();
            let marked = dates
                .entries
                .iter()
                .find(|dated| {
                    dated.path == upper
                        && dated.written.as_deref() == Some(root_path.names.as_slice())
                })
                .or_else(|| {
                    dates
                        .entries
                        .iter()
                        .find(|dated| dated.path == upper && dated.written.is_none())
                })
                .map_or(0, |dated| dated.marked);
            // A refused `Probe` (`kib == 1`) is no debt (SECTION-SCOPE 3.2, D329 item 1, K21):
            // it rests and is asked once at each open by `refused_of`.
            let probed = content.iter().any(|entry| {
                entry.kind == Kind::Probe && entry.kib == 0 && same_name(case, &entry.name, next)
            });
            if durable(folder) < marked || probed {
                owed.push(folder);
                tree.ways.push(at as u16);
            }
        }
    }
    // A disagreement: a blind or nowhere child whose newer record says it is elsewhere makes the
    // listing of the folder that holds it the stale one; that folder's own record may say so of
    // its parent in turn.
    let mut asked: HashSet<u64> = owed.iter().copied().collect();
    let mut climb: Vec<(u64, u64, Vec<u8>)> = Vec::new();
    for (key, (lister, name)) in &listed_nowhere {
        if !tree.is_placed(base, *key) {
            climb.push((*key, *lister, name.clone()));
        }
    }
    for (key, place) in tree.placed.iter() {
        if !place.current && key != root {
            climb.push((key, place.parent, place.name.to_vec()));
        }
    }
    let mut guard = 0u32;
    while let Some((child, lister, name)) = climb.pop() {
        guard += 1;
        if guard > 1 << 20 {
            break;
        }
        let Some(record) = tables.folders.get(&child) else {
            continue;
        };
        if record.header.parent == 0 || record.header.stamp <= durable(lister) {
            continue;
        }
        let mut here = tree
            .path(base, lister)
            .map(|names| join_path(&names))
            .unwrap_or_default();
        if !here.is_empty() {
            here.push(b'\\');
        }
        here.extend(&name);
        let case = tree.case_of(base, lister);
        let agrees = record.header.parent == lister
            && same_name(case, record.header.name, &name)
            && same_path(record.header.path, &here);
        if agrees || !asked.insert(lister) {
            continue;
        }
        owed.push(lister);
        if lister != root {
            if let Some((parent, own)) = tree.place_of(base, lister) {
                climb.push((lister, parent, own));
            }
        }
    }
    // A placeholder or link whose path is dated (an exclusion removed, or a root's scope moved)
    // is never entered by step 1 or 2, so its parent's entry for it (its own time, kind, or
    // presence) may predate the exclusion while records on it were dropped (D342, seed 990).
    // When its parent is open and older than the child's date, the parent owes a listing alone.
    for (dated_at, dated) in dates.entries.iter().enumerate() {
        let Some((last, above)) = dated.path.split_last() else {
            continue;
        };
        if !tree.is_placed(base, root) {
            continue;
        }
        let mut walk_rule = Rule::new(scope, dates, tables.dates, floor);
        let start_walk = walk_rule.root();
        let start_role = walk_rule.ctxs[0].role;
        let mut frontier = vec![(root, start_walk, start_role)];
        for (depth, upper) in above.iter().enumerate() {
            let want = dated.written.as_deref().and_then(|names| names.get(depth));
            let mut next = Vec::new();
            for (at, walk, _) in frontier {
                let case = tree.case_of(base, at);
                let Some(content) = tables.content(at) else {
                    continue;
                };
                for entry in content {
                    if entry.kind.placed()
                        && entry.key != 0
                        && text(&entry.name).is_some_and(|name| folded(name) == *upper)
                        && want.is_none_or(|name| same_name(case, &entry.name, name))
                        && tree
                            .place_of(base, entry.key)
                            .is_some_and(|(parent, name)| parent == at && name == entry.name)
                    {
                        let child = walk_rule.child(&walk, case, &entry.name, entry.kind, entry.key);
                        next.push((entry.key, child.walk, child.role));
                    }
                }
            }
            frontier = next;
            if frontier.is_empty() {
                break;
            }
        }
        let leaf_want = dated
            .written
            .as_deref()
            .and_then(|names| names.get(above.len()));
        for (at, walk, role) in frontier {
            if role != Role::Full || !tree.is_current(base, at) {
                continue;
            }
            let case = tree.case_of(base, at);
            let Some(content) = tables.content(at) else {
                continue;
            };
            for entry in content {
                if !matches!(entry.kind, Kind::Partial | Kind::Link)
                    || !text(&entry.name).is_some_and(|name| folded(name) == *last)
                    || !leaf_want.is_none_or(|name| same_name(case, &entry.name, name))
                {
                    continue;
                }
                let child = walk_rule.child(&walk, case, &entry.name, entry.kind, entry.key);
                if child.shows && child.role == Role::Shut && durable(at) < child.since {
                    owed.push(at);
                    tree.shut_dates.push(dated_at as u16);
                }
            }
        }
    }
    owed.sort_unstable();
    owed.dedup();
    owed.shrink_to_fit();
    tree.owed = owed;
    tree.named.sort_unstable();
    tree.named.dedup();
    tree.roots.sort_unstable();
    tree.roots.dedup();
    tree.ways.sort_unstable();
    tree.ways.dedup();
    tree.shut_dates.sort_unstable();
    tree.shut_dates.dedup();
    tree.shut_dates.shrink_to_fit();
    tree.partials.sort_unstable();
    tree.partials.dedup();
    tree.partials.shrink_to_fit();

    // 4. Dead bits: what each base folder with records at its base place removed or changed, and
    // every base folder entry whose folder is placed somewhere else.
    let mut kills = Vec::new();
    for folder in tables.folders.values() {
        let Some(ordinal) = folder.ordinal else {
            continue;
        };
        if tree.state_of(ordinal) & HERE == 0 {
            continue;
        }
        kills.extend(tables.ranks(&folder));
    }
    for (key, place) in tree.placed.iter() {
        if place.at_base {
            continue;
        }
        let Some(ordinal) = base.ordinal(key) else {
            continue;
        };
        let Some((parent, _)) = base.folder_parent(ordinal) else {
            continue;
        };
        if tree.state_of(parent) & HERE != 0 {
            if let Some(rank) = base.folder_entry(ordinal) {
                kills.push(rank);
            }
        }
    }
    // An unplaced folder whose own strictly newer listing header (including header-only
    // `Outcome::Unlisted` records from `shut_listing` / `unlisted_passing`, which still carry the
    // folder's live `parent` and `name`) disproves its base parent/name must not resurrect its
    // stale base entry (V5 seeds 2015 and 158).
    for record in tables.folders.values() {
        let key = record.header.key;
        if record.header.parent == 0 || tree.is_placed(base, key) {
            continue;
        }
        let Some(ordinal) = base.ordinal(key) else {
            continue;
        };
        let Some((parent, name)) = base.folder_parent(ordinal) else {
            continue;
        };
        if tree.state_of(parent) & HERE == 0 {
            continue;
        }
        let parent_key = base.folder_key(parent);
        if record.header.stamp > durable(parent_key)
            && !(record.header.parent == parent_key
                && same_name(tree.case_of(base, parent_key), record.header.name, name))
        {
            if let Some(rank) = base.folder_entry(ordinal) {
                kills.push(rank);
            }
        }
    }
    for rank in kills {
        tree.kill(rank);
    }
    // A base entry that does not show in a Full, current folder (an excluded folder's own entry, a
    // dropped system folder's): dead, counted apart.
    let mut unshown = Vec::new();
    for ordinal in 0..folders as u32 {
        let state = tree.state_of(ordinal);
        if state & ANSWERS == 0 || state & PLAIN != 0 {
            continue;
        }
        let key = base.folder_key(ordinal);
        let walk = rule.walk_of(state, key);
        if walk.plain() {
            continue;
        }
        let context = rule.context(&walk);
        let case = tree.case_of(base, key);
        for rank in base.children(ordinal) {
            let entry = base.entry(rank);
            if entry.kind.answers()
                && !tree.is_dead(rank)
                && !scope::step(scope, dates, &context, case, entry.name, entry.kind).shows
            {
                unshown.push(rank);
            }
        }
    }
    for rank in unshown {
        tree.kill_shown(rank);
    }

    // 5. Change entries: of each placed folder that is Full and current, its entries that show.
    let open: Vec<(u64, bool)> = tree
        .placed
        .iter()
        .filter(|(_, place)| place.current && place.full)
        .map(|(key, place)| (key, place.at_base))
        .collect();
    let mut changes: Vec<Changed> = Vec::new();
    // The folders among them that are placed nowhere: where each is, its key, and how new what
    // holds it is.
    let mut unplaced: Vec<(usize, u64, (u64, u64))> = Vec::new();
    for (folder, at_base) in open {
        let walk = match base.ordinal(folder) {
            Some(ordinal) if at_base => rule.walk_of(tree.state_of(ordinal), folder),
            _ => rule.walks.get(&folder).copied().unwrap_or(Walk::PLAIN),
        };
        let context = (!walk.plain()).then(|| rule.context(&walk));
        let case = tree.case_of(base, folder);
        let differs = tables.differs(folder);
        let ordinal = tables
            .folders
            .get(&folder)
            .and_then(|record| record.ordinal)
            .or_else(|| base.ordinal(folder));
        let children = match ordinal {
            Some(ordinal) if !at_base => base.base_children(ordinal),
            _ => Vec::new(),
        };
        let mut entries: Vec<(&[u8], Kind, u64, Source)> = Vec::new();
        for (rank, entry) in &children {
            let name = entry.name.as_slice();
            if differs.binary_search_by(|one| one.name.cmp(name)).is_err() {
                entries.push((name, entry.kind, entry.key, Source::Base(*rank)));
            }
        }
        for one in &differs {
            if let Some(entry) = &one.entry {
                let source = Source::Record {
                    at: one.at,
                    item: one.item,
                };
                entries.push((one.name, entry.kind, entry.key, source));
            }
        }
        entries.sort_by(|a, b| a.0.cmp(b.0));
        for (name, kind, key, source) in entries {
            if !kind.answers() {
                continue;
            }
            let shows = match &context {
                Some(context) => scope::step(scope, dates, context, case, name, kind).shows,
                None => true,
            };
            if !shows {
                continue;
            }
            if kind.placed() {
                // A child folder answers here only when it is placed here or nowhere.
                match tree.place_of(base, key) {
                    Some((parent, own)) if parent != folder || own != name => continue,
                    Some(_) => {}
                    None if key == 0 => {}
                    None => {
                        // Suppress an unplaced folder entry when the folder's own strictly newer
                        // listing header (including `Outcome::Unlisted` with `parent != 0`)
                        // disproves `(folder, name)` (V5 seeds 2015 and 158).
                        if tables.folders.get(&key).is_some_and(|record| {
                            record.header.parent != 0
                                && record.header.stamp > durable(folder)
                                && !(record.header.parent == folder
                                    && same_name(case, record.header.name, name))
                        }) {
                            continue;
                        }
                        let record = match source {
                            Source::Record { at, .. } => at + 1,
                            Source::Base(_) => 0,
                        };
                        let when = (tables.content_stamp(folder), record);
                        unplaced.push((changes.len(), key, when));
                    }
                }
            }
            changes.push(Changed { folder, source });
        }
    }

    // 6. A folder placed nowhere (no listing of its own placed it yet) answers once: in the
    // newest listing that holds it, by its holder's content stamp (a rewrite and a switch write
    // records again in key order, so their offsets say nothing of age), then a record before
    // the base. Its base entry dies when a record holds it, as it would once its own listing
    // placed it.
    let mut newest: HashMap<u64, ((u64, u64), usize)> = HashMap::new();
    for &(at, key, when) in &unplaced {
        newest
            .entry(key)
            .and_modify(|best| {
                if when > best.0 {
                    *best = (when, at);
                }
            })
            .or_insert((when, at));
    }
    if !newest.is_empty() {
        let left: HashSet<usize> = unplaced
            .iter()
            .filter(|(at, key, _)| newest[key].1 != *at)
            .map(|(at, _, _)| *at)
            .collect();
        let mut at = 0;
        changes.retain(|_| {
            let here = at;
            at += 1;
            !left.contains(&here)
        });
        for (key, (when, _)) in &newest {
            if when.1 > 0 {
                if let Some(rank) = base.ordinal(*key).and_then(|ordinal| base.folder_entry(ordinal)) {
                    tree.kill(rank);
                }
            }
        }
    }

    // 7. CHECK: each base folder with a dead entry.
    let mut checked = Vec::new();
    for (at, word) in tree.dead.iter().enumerate() {
        let mut bits = *word;
        while bits != 0 {
            let bit = bits.trailing_zeros();
            bits &= bits - 1;
            checked.push(base.entry((at * 64) as u32 + bit).folder);
        }
    }
    for folder in checked {
        if let Some(state) = tree.state.get_mut(folder as usize) {
            *state |= CHECK;
        }
    }

    // 8. Hidden entries (4.1): below each base folder that is Shut, absent from a current parent
    // or placed elsewhere, and below everything under it in the base. What is only below a blind
    // folder will come back and is not counted.
    fn bit(set: &[u64], at: u32) -> bool {
        set[at as usize / 64] >> (at % 64) & 1 != 0
    }
    let mut gone = vec![0u64; folders.div_ceil(64)];
    for ordinal in 0..folders as u32 {
        if tree.state_of(ordinal) & HERE != 0 {
            continue;
        }
        let Some((parent, _)) = base.folder_parent(ordinal) else {
            continue;
        };
        let parent_state = tree.state_of(parent);
        let hidden = bit(&gone, parent)
            || tree.placed.get(base.folder_key(ordinal)).is_some()
            || (parent_state & HERE != 0
                && (parent_state & CURRENT != 0 || bit(&shut, ordinal)));
        if hidden {
            gone[ordinal as usize / 64] |= 1 << (ordinal % 64);
            tree.hidden += base.child_count(ordinal) as u64;
        }
    }
    tree.changed = changes.len() as u64;
    (tree, changes)
}
