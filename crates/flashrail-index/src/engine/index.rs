//! The index (design 4, 6, 9): one writer over each unit's base and change list, its batches,
//! its publishes, and its two jobs, the rebuild with its switch and the list rewrite, each run a
//! step at a time so an operation can land between any two of their steps.
//!
//! A follower hands each batch's listings in (card F1.2b builds the follower; until then the
//! harness stubs it). For each listing the index applies the scope predicate to its children,
//! takes a stamp, and appends a `REPL` of its difference only when it is newer than the
//! folder's content and differs from it; then one `COMMIT` and one flush, and only then the
//! publish (design 4.1: a publish never runs ahead of a flushed `COMMIT`). A failed append
//! leaves the tables, the cursor and the publish at the last `COMMIT`, and the next append
//! writes over what it left: a mapped list cannot be truncated (1224), and a replay counts only
//! records a `COMMIT` follows.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use flashrail_match::scope::folded;

use super::base::{self, Base, Mapping};
use super::build::{self, FolderContent, Live};
use super::memory::{MemoryState, Rules, State};
use super::publish::{Published, RootAt, Search, Shared, UnitView};
use super::records::{
    self, Commit, Entry, Header, Kind, ListHeader, Outcome, Record, Repl, HEADER,
};
use super::retry::RetryState;
use super::scope::{
    dates_after_placed, in_force, named_by_names, opens, purge_paths, resolve, start, step,
    Context, Dated, Dates, Purge, Role, StoredScope,
};
use super::storage::{self, Current, Deletes, Replace};
use super::tables::{Read, Tables};
use super::tree::{current_tree, held_at, placed_all, same_name, Tree, Work};
use crate::platform::{Cursor, EngineIo, MapId, Point, Storage, StoreError};

mod health;
mod rebuild;

pub(super) use health::guarded;

/// Forces a specific search route in harness tests (SECTION-F13B 6.8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ForceRoute {
    #[default]
    None,
    Routes,
    Pass,
}

/// Search thresholds carried by [`Bounds`] (SECTION-F13B 6.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchBounds {
    pub route_share: u32,
    pub side_cap: u32,
    pub seed_cap: u32,
    pub folder_check: u32,
    pub folder_terms: u32,
    pub dense: u32,
    pub cursors: u32,
    pub bit_sets: u32,
    pub gather_share: u32,
    pub budget: u32,
    pub every: u32,
    pub force: ForceRoute,
}

impl SearchBounds {
    pub const FULL: SearchBounds = SearchBounds {
        route_share: 8,
        side_cap: 16_384,
        seed_cap: 16_384,
        folder_check: 4_096,
        folder_terms: 4_096,
        dense: 65_536,
        cursors: 4_096,
        bit_sets: 8,
        gather_share: 8,
        budget: 8,
        every: 4_096,
        force: ForceRoute::None,
    };
}

/// What makes a job due (design 4.1, D219: none of them holds anything).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    /// Changed entries at which a rebuild falls due (the cap).
    pub cap: u64,
    /// Dead base entries at which a rebuild falls due.
    pub dead: u64,
    /// The priority point.
    pub priority: u64,
    /// A rewrite falls due when superseded bytes reach the larger of this and the live bytes.
    pub rewrite_floor: u64,
    /// The list grows in steps of this many bytes (1 MB).
    pub growth: u64,
    /// The run size of the build's sorts (8 MB Calm, 1 MB Pressure).
    pub run_bytes: usize,
    /// The bytes a build writes between two readings of the memory state inside a step.
    pub mem_check_bytes: u64,
    /// The folders, or the records before them, one step of a build takes.
    pub build_folders: usize,
    /// Pending folders past which the unit is crawled now.
    pub pending: usize,
    /// A crawl's chunk ends at this many folders or this long after its first listing, whichever
    /// comes first.
    pub chunk_folders: u32,
    pub chunk_ms: u64,
    /// Dead plus hidden entries at which a unit is marked for a rebuild (SECTION-SCOPE 4.1, 6.1).
    pub marked: u64,
    /// Header-only records at which a unit that owes, its deep listing idle, is marked (2.5).
    pub kept: u64,
    /// Header-only records at which a rebuild falls due while a deep listing pays (D323).
    pub paid: u64,
    /// Search thresholds (SECTION-F13B 6.8).
    pub search: SearchBounds,
}

impl Bounds {
    pub const FULL: Bounds = Bounds {
        cap: 65_536,
        dead: 65_536,
        priority: 131_072,
        rewrite_floor: 4 << 20,
        growth: 1 << 20,
        run_bytes: 8 << 20,
        mem_check_bytes: 64 << 20,
        build_folders: 4_096,
        pending: 1_024,
        chunk_folders: 4_096,
        chunk_ms: 1_000,
        marked: 65_536,
        kept: 4_096,
        paid: 32_768,
        search: SearchBounds::FULL,
    };
}

/// A marked rebuild starts no sooner than this after its unit's last scope change (6.2).
const MARK_QUIET_MS: u64 = 60_000;
/// The person idle this long starts a hidden or kept mark (6.2).
const MARK_IDLE: Duration = Duration::from_secs(5 * 60);
/// A hidden or kept mark this old starts without the idle (6.2).
const MARK_WAIT_MS: u64 = 24 * 60 * 60 * 1_000;
/// An absent unit stored this long is swept at open (R7 6.1, C6).
pub const ABSENT_SWEEP_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

/// What the scope says the index needs: the named roots and exclusions as written (the
/// predicate, and the spellings rows show), what the system folders do, and the versions a base
/// records (design 3.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub roots: Vec<String>,
    /// Roots nobody typed, walked after `roots`: they clear no exclusion.
    pub implicit: Vec<String>,
    pub excluded: Vec<String>,
    pub drop_system: bool,
    pub noise_version: u32,
    pub defaults_version: u32,
}

/// A unit as derivation found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitMeta {
    pub id: u32,
    /// The display mount path rows begin with (`C:`).
    pub mount: String,
    pub root: u64,
    pub present: bool,
    /// FAT local-to-UTC bias in seconds (0 for NTFS and exFAT; SECTION-F13B 6.7).
    pub time_bias: i32,
}

/// One folder's listing, as the follower hands it: what the folder says of itself (its stamp
/// 0 to take one now), and its children, the follower's filters applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub header: Header,
    pub entries: Vec<Entry>,
}

/// One unit's part of a batch: its listings and the cursor its `COMMIT` may carry once they are
/// all appended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitBatch {
    pub unit: u32,
    pub listings: Vec<Listed>,
    pub cursor: Option<Cursor>,
}

/// Per-unit outcome of [`Index::batch_kept`]: which units committed to disk (`committed`), whether
/// any unit appended bytes (`appended`), and the first non-`Stopped` store error (`error`), so
/// `Engine::wake_inner` lands already-committed units instead of undoing them under partial
/// `DiskFull` failure (V5 seed 217).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchOutcome {
    pub appended: bool,
    pub committed: Vec<u32>,
    pub error: Option<StoreError>,
}

/// What a unit's `COMMIT` keeps besides its cursor and stamp counter (SECTION-SCOPE 1.3, R7 5.1):
/// the crawl flag, the read cursor's USN when the compare crawl began, and the pending set. A
/// scope-only append repeats the last durable one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub flags: u8,
    pub since: u64,
    pub pending: Vec<(u64, bool)>,
}

/// A step-wise job (design 6.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Rebuild {
        unit: u32,
        step: u32,
        /// The list's length at its last `COMMIT` when the merge began (L), and the stamp
        /// counter then.
        snapshot: u64,
        floor: u64,
    },
    Rewrite {
        unit: u32,
        step: u32,
    },
}

/// What the index counted, for the gates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Steps of the merge of listings with content.
    pub merge_steps: u64,
    pub repls: u64,
    pub commits: u64,
    pub flushes: u64,
    pub bytes: u64,
    pub tree: Work,
    pub rebuilds: u64,
    pub switch_tries: u64,
    pub installs: u64,
    pub rewrites: u64,
    /// Bytes of base files whose CRCs were checked: a new base's, once, at its read-back after
    /// its build; never an installed base's at open.
    pub crc_bytes: u64,
    /// Tables built again from their list: a write of theirs failed past its `COMMIT`.
    pub reloads: u64,
    /// Units withdrawn because their bytes did not decode.
    pub quarantined: u64,
    /// `live_bytes` scans run by `due()` (C4A4 b8).
    pub live_checks: u64,
}

struct Unit {
    meta: UnitMeta,
    /// Whether its folder holds a `CURRENT`.
    made: bool,
    n: u64,
    k: u64,
    tables: Tables,
    /// Where the last `COMMIT` ends: the next append starts here.
    end: u64,
    /// The list file's length: it grows in steps.
    len: u64,
    cursor: Option<Cursor>,
    /// The next stamp.
    counter: u64,
    tree: Arc<Tree>,
    /// The list's length when its mapping (its tables') was made: a mapping covers that length
    /// and never more, so a growth past it maps the list again.
    list_mapped: u64,
    /// What the list's last `SCOPE` says, and its bytes; `None` for a unit with no list yet.
    stored: Option<StoredScope>,
    scope_len: u64,
    /// The scope and table in force (SECTION-SCOPE 1.3): the next append writes it first where
    /// it is not `stored`, and the tree is derived under it.
    scope: StoredScope,
    /// Header-only records in its list (D323, 2.5).
    header_only: u64,
    /// Whether its deep listing runs (D323).
    paying: bool,
    /// Whether its compare crawl is currently running (F1.7 S6b/S5a: defer initial base until
    /// initial compare finishes so one complete base is built instead of throwaway mid-crawl bases).
    comparing: bool,
    /// Approximate changed entries appended since the last successful `publish()` while hidden
    /// initial compare deferral is active, so the 2.5M safety ceiling stays live (F1.7 M3).
    deferred_entries: u64,
    /// When its scope last changed, by the clock (6.2's 60 s).
    scope_changed_ms: u64,
    /// When this process first saw its hidden, kept and hash marks (SECTION-SCOPE 6.1, F1.3b 6.4).
    hidden_since: Option<u64>,
    kept_since: Option<u64>,
    hash_since: Option<u64>,
    /// The furthest byte an append has written in this process: what lies between `end` and it
    /// may be whole records of a failed one.
    ragged: u64,
    /// What its last durable `COMMIT` kept besides its cursor (SECTION-SCOPE 1.3).
    kept: Kept,
    /// Milliseconds since the epoch when the unit went absent, 0 while present (C6).
    absent_since: u64,
}

impl Unit {
    fn list(&self) -> String {
        storage::list_name(self.meta.id, self.n, self.k)
    }

    fn commit(&self) -> Commit {
        Commit {
            cursor: self.cursor,
            stamps: self.counter,
            flags: self.kept.flags,
            since: self.kept.since,
            pending: self.kept.pending.clone(),
        }
    }
}

/// The index of every unit.
pub struct Index {
    bounds: Bounds,
    scope: Scope,
    units: BTreeMap<u32, Unit>,
    shared: Arc<RwLock<Shared>>,
    deletes: Deletes,
    job: Option<Job>,
    /// A switch or a rewrite whose `CURRENT` a holder refused: retried at each batch.
    waiting: bool,
    /// A job step the store refused: retried at a wake that happens anyway.
    blocked: bool,
    blocked_by: Option<StoreError>,
    /// The build under way.
    building: Option<rebuild::Building>,
    /// The new base a rebuild read back and checked, kept for its switch and every retry of it.
    built: Option<Arc<Base>>,
    /// Per current folder, child keys stripped from `built` by `place_of` at `L`, kept for the
    /// switch and every retry of it so `switch` carries them in the new tail (V5 seed 2334).
    built_trimmed: HashMap<u64, HashSet<u64>>,
    /// Each unit's rebuilds that ended without an install, until one installs.
    retries: BTreeMap<u32, RetryState>,
    /// The one memory state, and how long a due rebuild waited for it last.
    memory: Arc<MemoryState>,
    memory_wait_ms: u64,
    /// When memory's wait over a rebuild the bounds made due ends (`next_wake`).
    memory_until: Option<u64>,
    /// Units whose bytes did not decode, withdrawn at the next call.
    sick: BTreeSet<u32>,
    /// Units withdrawn that nobody was told of yet.
    withdrawn: Vec<u32>,
    generation: u64,
    /// Maps of pairs no longer published, unmapped and deleted once the search side lets go.
    retired: Vec<(Vec<Mapping>, Vec<String>)>,
    /// Rebuild tries made in this process: each try's scratch names carry its number.
    attempts: u32,
    /// Whether the launcher shows: a marked rebuild waits while it does (6.2).
    shown: bool,
    /// Whether an initial-crawl batch deferred `publish()` while hidden so intermediate chunks
    /// don't re-scan and re-sort the full change log on every chunk (F1.7 S6b).
    publish_deferred: bool,
    /// Whether the rebuild under way was started by a mark: abandoned for memory, it arms no
    /// timer, and the mark starts it again at a wake that happens anyway (6.2).
    marked_job: bool,
    pub replace: Replace,
    pub counts: Counts,
}

/// The base as the merge's tree reads it (SECTION-SCOPE 2.5): each placed folder's content by
/// its currency, under the scope and table at `L`.
struct LiveTree<'a> {
    tables: &'a Tables,
    tree: &'a Tree,
    scope: &'a StoredScope,
    /// `kept_of` the tables and the tree, worked out at the build's first read.
    kept: &'a mut Option<HashMap<u64, u64>>,
    /// Per current folder, child keys stripped from `new_base` by `place_of` (V5 seed 2334).
    trimmed: &'a mut HashMap<u64, HashSet<u64>>,
    /// One-entry DFS parent cache for `Live::enters` so consecutive children of the same parent
    /// skip re-walking to root on every entry (F1.7).
    last_enter: Option<(u64, super::scope::Context, bool)>,
}

impl Live for LiveTree<'_> {
    fn content(&mut self, io: &dyn Storage, key: u64) -> Result<Option<FolderContent>, StoreError> {
        let tables = self.tables.read(io)?;
        if self.kept.is_none() {
            *self.kept = Some(kept_of(&tables, self.tree));
        }
        Ok(self.live(&tables, key))
    }

    fn enters(
        &mut self,
        io: &dyn Storage,
        parent: u64,
        name: &[u8],
        kind: Kind,
    ) -> Result<bool, StoreError> {
        let scope = &self.scope.scope;
        let dates = &self.scope.dates;
        if let Some((cached_parent, ref ctx, case)) = self.last_enter {
            if cached_parent == parent {
                return Ok(step(scope, dates, ctx, case, name, kind).ordinary);
            }
        }
        let tables = self.tables.read(io)?;
        let base = &tables.base;
        let Some(ctx) = self.tree.context_of(base, scope, dates, parent) else {
            return Ok(false);
        };
        let case = self.tree.case_of(base, parent);
        let ordinary = step(scope, dates, &ctx, case, name, kind).ordinary;
        self.last_enter = Some((parent, ctx, case));
        Ok(ordinary)
    }
}

/// Whether an unplaced child entry `(parent, name, child)` is already disproven by `child`'s own
/// strictly newer listing header (including `Outcome::Unlisted` with `parent != 0`), matching
/// `tree.rs` Step 4 and Step 5 (V5 seeds 2015, 158, 940, and 4525).
fn disproven_unplaced(tables: &Read<'_>, parent: u64, case: bool, name: &[u8], child: u64) -> bool {
    if child == 0 {
        return false;
    }
    let durable = tables
        .folders
        .get(&parent)
        .map_or(tables.floor, |folder| folder.header.stamp);
    tables.folders.get(&child).is_some_and(|record| {
        record.header.parent != 0
            && record.header.stamp > durable
            && !(record.header.parent == parent && same_name(case, record.header.name, name))
    })
}

/// Each folder the tree places nowhere that more than one current folder lists, with the one
/// whose content is newest (the higher key on a tie): a folder has one parent, so the build
/// writes it there alone, as a publish answers it there alone (`current_tree`'s step 6; seed 56:
/// an excluded `Octo` moved from `Documents` into `MobileSync`, and a rebuild before `Documents`
/// listed again wrote it in both). Only a folder with records lists a key away from its base
/// place, so those are walked, each key's base place beside them.
fn kept_of(tables: &Read<'_>, tree: &Tree) -> HashMap<u64, u64> {
    let base = &tables.base;
    let mut holders: HashMap<u64, Vec<(u64, u64)>> = HashMap::new();
    for folder in tables.folders.values() {
        let key = folder.header.key;
        if !tree.is_current(base, key) {
            continue;
        }
        let case = tree.case_of(base, key);
        for entry in tables.content(key).unwrap_or_default() {
            if entry.kind.placed()
                && !tree.is_placed(base, entry.key)
                && !disproven_unplaced(tables, key, case, &entry.name, entry.key)
            {
                holders
                    .entry(entry.key)
                    .or_default()
                    .push((tables.content_stamp(key), key));
            }
        }
    }
    let mut kept = HashMap::new();
    for (key, mut held) in holders {
        let place = base
            .ordinal(key)
            .and_then(|ordinal| base.folder_parent(ordinal));
        if let Some((parent, name)) = place {
            let parent = base.folder_key(parent);
            let case = tree.case_of(base, parent);
            let listed = tree.is_current(base, parent)
                && tables.lists(parent, name, key)
                && !disproven_unplaced(tables, parent, case, name, key);
            if listed && held.iter().all(|(_, at)| *at != parent) {
                held.push((tables.content_stamp(parent), parent));
            }
        }
        if held.len() > 1 {
            if let Some((_, at)) = held.into_iter().max() {
                kept.insert(key, at);
            }
        }
    }
    kept
}

impl LiveTree<'_> {
    /// A current folder: its content but the children placed elsewhere. A blind one: `Unlisted`,
    /// with its passing children, its probes and its rule files. One placed nowhere, or Shut:
    /// `None`, which the build writes `Unlisted` and empty.
    fn live(&mut self, tables: &Read<'_>, key: u64) -> Option<FolderContent> {
        let base = &tables.base;
        if !self.tree.is_placed(base, key) {
            return None;
        }
        let content = tables.content(key).unwrap_or_default();
        let case = self.tree.case_of(base, key);
        if self.tree.is_current(base, key) {
            let header = tables.header(key)?;
            let mut entries = Vec::with_capacity(content.len());
            for entry in content {
                if !entry.kind.placed() {
                    entries.push(entry);
                    continue;
                }
                match self.tree.place_of(base, entry.key) {
                    Some((parent, name)) if parent == key && name == entry.name => {
                        entries.push(entry);
                    }
                    Some(_) => {
                        // Track `place_of`-stripped entries (never `kept_of`-stripped entries) so
                        // `Index::switch` preserves them in the tail until the stale holder clears
                        // (V5 seed 2334).
                        self.trimmed.entry(key).or_default().insert(entry.key);
                    }
                    None => {
                        let keep = !disproven_unplaced(tables, key, case, &entry.name, entry.key)
                            && self
                                .kept
                                .as_ref()
                                .and_then(|kept| kept.get(&entry.key))
                                .is_none_or(|at| *at == key);
                        if keep {
                            entries.push(entry);
                        }
                    }
                }
            }
            return Some(FolderContent {
                outcome: header.outcome,
                case_sensitive: header.case_sensitive,
                entries,
            });
        }
        let here = |entry: &Entry| {
            !entry.kind.placed()
                || match self.tree.place_of(base, entry.key) {
                    Some((parent, name)) => parent == key && name == entry.name,
                    None => {
                        !disproven_unplaced(tables, key, case, &entry.name, entry.key)
                            && self
                                .kept
                                .as_ref()
                                .and_then(|kept| kept.get(&entry.key))
                                .is_none_or(|at| *at == key)
                    }
                }
        };
        let scope = &self.scope.scope;
        let dates = &self.scope.dates;
        let context = self.tree.context_of(base, scope, dates, key)?;
        let entries = content
            .into_iter()
            .filter(|entry| kept_in_a_way(self.scope, Some(&context), case, entry))
            .filter(|entry| here(entry))
            .collect();
        Some(FolderContent {
            outcome: Outcome::Unlisted,
            case_sensitive: case,
            entries,
        })
    }
}

/// Unmaps what nobody reads, its ranges cleared.
fn forget(io: &mut dyn EngineIo, maps: &[Mapping]) {
    let (store, faults) = io.storage_and_faults();
    base::unmap(maps, store, faults);
}

/// Unmaps a base nobody reads, its ranges cleared.
fn let_go(io: &mut dyn EngineIo, gone: &Base) {
    forget(io, &gone.maps());
}

/// A list's mapping, with its range.
fn mapped_list(io: &mut dyn EngineIo, file: &str) -> Result<Mapping, StoreError> {
    let (store, faults) = io.storage_and_faults();
    let map = store.map(file, true)?;
    let place = store
        .mapped(map)
        .map(|bytes| (bytes.as_ptr() as usize, bytes.len()));
    match place {
        Ok((start, len)) => Ok((map, faults.and_then(|faults| faults.register(start, len)))),
        Err(error) => {
            store.unmap(map);
            Err(error)
        }
    }
}

/// Lays a list just written over `fresh`, in memory, over its base and its mapping, with the
/// stamps of `was` that `keep` admits.
fn replay_list(
    io: &dyn Storage,
    fresh: &mut Tables,
    written: &[(u64, Repl)],
    was: &Tables,
    keep: impl Fn(&base::BaseView<'_>, u64) -> bool,
) -> Result<(), StoreError> {
    let base = fresh.base.clone();
    let view = base.view(io)?;
    let list = match fresh.list {
        Some((map, _)) => io.mapped(map)?,
        None => &[],
    };
    for (at, repl) in written {
        if !fresh.replay(&view, list, repl, *at) {
            return Err(StoreError::Missing);
        }
    }
    // A stamp is carried only where it is newer than what the new tables answer for its key: a
    // listing at or below the new floor is older than every content the new base holds, and a
    // record written again answers its own (S9: a crawl's stamps end with its switch).
    let was = was.read(io)?;
    let newer: Vec<(u64, u64)> = {
        let read = fresh.over(view, list).ok_or(StoreError::Missing)?;
        was.stamps
            .iter()
            .filter(|(key, stamp)| keep(&view, *key) && *stamp > read.content_stamp(*key))
            .collect()
    };
    fresh.carry_stamps(newer.into_iter(), |_| true);
    Ok(())
}

/// Maps a unit's list at its length now. The mapping it had goes once the search side let go.
fn map_list(
    io: &mut dyn EngineIo,
    unit: &mut Unit,
    retired: &mut Vec<(Vec<Mapping>, Vec<String>)>,
) -> Result<(), StoreError> {
    if unit.tables.list.is_some() && unit.len <= unit.list_mapped {
        return Ok(());
    }
    let mapped = mapped_list(io, &unit.list())?;
    if let Some(old) = unit.tables.list.replace(mapped) {
        retired.push((vec![old], Vec::new()));
    }
    unit.list_mapped = unit.len;
    Ok(())
}

/// A folder's record with no difference: its header alone.
fn header_alone(header: Header, total: u32) -> Repl {
    Repl {
        header,
        whole: false,
        changed: Vec::new(),
        removed: Vec::new(),
        total,
        dates: Vec::new(),
    }
}

/// Whether a record is its header alone.
fn header_only(repl: &Repl) -> bool {
    !repl.whole && repl.changed.is_empty() && repl.removed.is_empty()
}

/// A listing's children with each name once.
fn distinct(entries: &[Entry]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::with_capacity(entries.len());
    for entry in entries {
        if out.last().is_some_and(|last| last.name == entry.name) {
            continue;
        }
        out.push(entry.clone());
    }
    out
}

/// What a Way or blind folder keeps of its content (SECTION-SCOPE 4): its probes, its rule files
/// (a rule-named entry of any kind, so one a rule admits as a file is kept too) and, where its
/// context is known, the children that pass.
fn kept_in_a_way(
    scope: &StoredScope,
    context: Option<&Context>,
    case: bool,
    entry: &Entry,
) -> bool {
    matches!(entry.kind, Kind::Probe | Kind::Rule)
        || flashrail_match::rules::RULE_NAMES
            .iter()
            .any(|rule| same_name(case, &entry.name, rule.as_bytes()))
        || context.is_some_and(|context| {
            step(
                &scope.scope,
                &scope.dates,
                context,
                case,
                &entry.name,
                entry.kind,
            )
            .passes
        })
}

/// A Way folder's listing as the batch stores it (SECTION-SCOPE 4): what a Way folder keeps.
fn cut(scope: &StoredScope, context: &Context, case: bool, entries: &[Entry]) -> Vec<Entry> {
    distinct(entries)
        .into_iter()
        .filter(|entry| kept_in_a_way(scope, Some(context), case, entry))
        .collect()
}

/// The role of a listing's folder by its chain of pointers to the unit's root (SECTION-SCOPE 4):
/// its own parent and name, then each folder's newest listing in this batch, else its record's
/// pointer, else its base place; each step's kind from its parent's content where that holds the
/// key (its listing in this batch, else the tables), else a folder; each name compared as its
/// parent compares names. `None`, unknown, when a step is not known, the chain does not reach the
/// root, or it does not spell the listing's own path but for case. A chain that meets Shut stops
/// there. With them, the keys of the folders above it, from the unit's root down.
fn role_of(
    tables: &Read<'_>,
    root: u64,
    scope: &StoredScope,
    listings: &[Listed],
    by_key: Option<&HashMap<u64, usize>>,
    header: &Header,
) -> Option<(Role, Context, Vec<u64>)> {
    let newest = |key: u64| match by_key {
        Some(map) => map.get(&key).map(|&idx| &listings[idx]),
        None => listings
            .iter()
            .rev()
            .find(|listed| listed.header.key == key),
    };
    let mut steps: Vec<(u64, Vec<u8>, u64)> = Vec::new();
    let mut at = header.key;
    let mut pointer = Some((header.parent, header.name.clone()));
    while at != root {
        let (parent, name) = pointer?;
        steps.push((parent, name, at));
        if steps.len() > 4096 {
            return None;
        }
        at = parent;
        pointer = match newest(at) {
            Some(listed) => Some((listed.header.parent, listed.header.name.clone())),
            None => tables.pointer(at),
        };
    }
    steps.reverse();
    let names = header.names();
    if names.len() != steps.len()
        || !names
            .iter()
            .zip(&steps)
            .all(|(one, (_, two, _))| same_name(false, one, two))
    {
        return None;
    }
    let mut context = start(&scope.scope, &scope.dates);
    for (parent, name, child) in &steps {
        let (case, kind) = match newest(*parent) {
            Some(listed) => (
                listed.header.case_sensitive,
                listed
                    .entries
                    .iter()
                    .find(|entry| entry.key == *child && entry.name == *name)
                    .map(|entry| entry.kind),
            ),
            None => (
                tables
                    .header(*parent)
                    .is_some_and(|header| header.case_sensitive),
                tables
                    .child(*parent, name)
                    .filter(|entry| entry.key == *child)
                    .map(|entry| entry.kind),
            ),
        };
        let kind = kind.unwrap_or(Kind::Folder);
        context = step(&scope.scope, &scope.dates, &context, case, name, kind).context;
        if context.role == Role::Shut {
            break;
        }
    }
    let above: Vec<u64> = steps.iter().map(|(parent, _, _)| *parent).collect();
    Some((context.role, context, above))
}

/// A listing whose path walks to Shut (SECTION-SCOPE 3.2): dropped when the index holds no content
/// for the folder and does not owe it, or holds content as new; else written header-only as
/// `Unlisted` with the listing's own parent, name and path, unless its newest word says that
/// already.
fn shut_listing(tables: &Read<'_>, tree: &Tree, header: &Header) -> Option<Repl> {
    let key = header.key;
    let content = tables.content(key);
    if content.is_none() && !tree.owes(key) {
        return None;
    }
    if tables.known(key) && header.stamp <= tables.content_stamp(key) {
        return None;
    }
    let said = tables.header(key).is_some_and(|was| {
        was.outcome == Outcome::Unlisted
            && was.parent == header.parent
            && was.name == header.name
            && was.path == header.path
    });
    if said {
        return None;
    }
    let header = Header {
        outcome: Outcome::Unlisted,
        ..header.clone()
    };
    let total = content.as_ref().map_or(0, |content| content.len()) as u32;
    Some(Repl {
        whole: content.is_none(),
        ..header_alone(header, total)
    })
}

/// A tail record at or below the new floor of a folder the old tree did not hold current (a
/// listing in flight across the snapshot, SECTION-SCOPE 2.5): `Unlisted`, with its passing
/// children, its probes and its rule files, as a difference from the new base.
fn unlisted_passing(
    was: &Read<'_>,
    onto: &Read<'_>,
    tree: &Tree,
    scope: &StoredScope,
    key: u64,
) -> Option<Repl> {
    let folder = was.folders.get(&key)?;
    let context = tree.context_of(&was.base, &scope.scope, &scope.dates, key);
    let case = folder.header.case_sensitive;
    let now: Vec<Entry> = was
        .content(key)
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| kept_in_a_way(scope, context.as_ref(), case, entry))
        .collect();
    let mut steps = 0;
    let (whole, changed, removed) = match onto.base.ordinal(key) {
        Some(ordinal) => {
            let old: Vec<Entry> = onto
                .base
                .base_children(ordinal)
                .into_iter()
                .map(|(_, entry)| entry)
                .collect();
            let (changed, removed) = records::difference(old.iter(), &now, &mut steps);
            (false, changed, removed)
        }
        None => (true, now.clone(), Vec::new()),
    };
    let header = Header {
        outcome: Outcome::Unlisted,
        ..folder.header.owned()
    };
    Some(Repl {
        header,
        whole,
        changed,
        removed,
        total: now.len() as u32,
        dates: Vec::new(),
    })
}

/// The table the switch's list carries (SECTION-SCOPE 2.5), by the new tree derived over the new
/// base and the tail in memory (plus any unpaid `ways` / `shut_dates` debts from `old_tree` whose
/// `current == true` folder was baked into `new_base`, inflating `durable()` to `floor`, V5 seed
/// 422): an entry goes when both its stamps are at or below the new floor and, for a carried path,
/// every folder above it is current in the new tree; a root whose way or dated `Partial`/`Link`
/// child is still owed is bumped to `marked`, a stamp above the floor.
fn switch_dates(
    io: &dyn Storage,
    base: &Arc<Base>,
    floor: u64,
    scope: &StoredScope,
    root: u64,
    old_tree: &Tree,
    tail: &[Repl],
    marked: u64,
) -> Result<Dates, StoreError> {
    let mut list = vec![0u8; HEADER];
    let mut placed = Vec::with_capacity(tail.len());
    for repl in tail {
        placed.push(list.len() as u64);
        list.extend(repl.encode());
    }
    let mut dry = Tables::new(0, base.clone(), floor);
    let view = base.view(io)?;
    for (at, repl) in placed.iter().zip(tail) {
        if !dry.replay(&view, &list, repl, *at) {
            return Err(StoreError::Missing);
        }
    }
    let read = dry.over(view, &list).ok_or(StoreError::Missing)?;
    let (tree, _) = current_tree(
        &read,
        root,
        &scope.scope,
        &scope.dates,
        &mut Work::default(),
    );
    let folded_path = |names: &[Vec<u8>]| -> Vec<String> {
        names
            .iter()
            .map(|name| folded(&String::from_utf8_lossy(name)))
            .collect()
    };
    let named_folded: HashSet<Vec<String>> = scope
        .scope
        .roots
        .iter()
        .map(|root| folded_path(&root.names))
        .collect();
    let named_written: HashSet<&[Vec<u8>]> = scope
        .scope
        .roots
        .iter()
        .map(|root| root.names.as_slice())
        .collect();
    // Union unpaid dated `Partial`/`Link` debts from `old_tree` (before `floor` inflated
    // `durable(parent)` on baked `current == true` folders) and `tree`.
    let mut shut_dates: Vec<u16> = old_tree
        .shut_dates
        .iter()
        .chain(&tree.shut_dates)
        .copied()
        .collect();
    shut_dates.sort_unstable();
    shut_dates.dedup();
    let shut_paths: HashSet<&[String]> = shut_dates
        .iter()
        .filter_map(|&at| scope.dates.entries.get(usize::from(at)))
        .map(|entry| entry.path.as_slice())
        .collect();
    let mut out = Dates::default();
    for (idx, entry) in scope.dates.entries.iter().enumerate() {
        let is_shut = shut_dates.binary_search(&(idx as u16)).is_ok();
        if is_shut {
            out.entries.push(Dated {
                since: entry.since.max(marked),
                marked: entry.marked.max(marked),
                ..entry.clone()
            });
            continue;
        }
        let low = entry.since <= floor && entry.marked <= floor;
        let keep_sibling_written =
            entry.written.is_some() && shut_paths.contains(entry.path.as_slice());
        let is_named = match entry.written.as_deref() {
            Some(written) => named_written.contains(written),
            None => named_folded.contains(&entry.path),
        };
        let carried = entry.since < entry.marked && !is_named;
        if !low
            || keep_sibling_written
            || (carried && !tree.path_current(&read, &entry.path, entry.written.as_deref()))
        {
            out.entries.push(entry.clone());
        }
    }
    // Union unpaid way debts from `old_tree` (before `floor` inflated `durable(folder)` on baked
    // `current == true` folders, V5 seed 422) and `tree`.
    let mut ways: Vec<u16> = old_tree.ways.iter().chain(&tree.ways).copied().collect();
    ways.sort_unstable();
    ways.dedup();
    for at in ways {
        let root_names = &scope.scope.roots[usize::from(at)].names;
        let path = folded_path(root_names);
        let mut bumped = false;
        for entry in &mut out.entries {
            if entry.path == path
                && entry
                    .written
                    .as_ref()
                    .is_none_or(|written| written == root_names)
            {
                entry.marked = entry.marked.max(marked);
                bumped = true;
            }
        }
        if !bumped {
            let since = scope
                .dates
                .entries
                .iter()
                .find(|entry| entry.path == path && entry.written.is_none())
                .map_or(0, |entry| entry.since);
            out.entries.push(Dated {
                path,
                written: None,
                since,
                marked,
            });
        }
    }
    out.entries
        .sort_by(|a, b| (&a.path, &a.written).cmp(&(&b.path, &b.written)));
    Ok(out)
}

impl Index {
    /// Opens the data folder as process `owner` (design 6.1, at open): takes `LOCK` before
    /// anything else, reads each unit's `CURRENT` and the pair it names, deletes every other
    /// file, replays each list up to its last `COMMIT`, zeroes what follows it, and publishes the
    /// durable state.
    pub fn open(
        io: &mut dyn EngineIo,
        owner: u32,
        scope: Scope,
        bounds: Bounds,
        metas: Vec<UnitMeta>,
    ) -> Result<Index, StoreError> {
        Self::open_with_memory(
            io,
            owner,
            scope,
            bounds,
            metas,
            Arc::new(MemoryState::new(Rules::Windows)),
        )
    }

    /// Opens the index sharing `memory` with the core (design 9, F1.6).
    pub fn open_with_memory(
        io: &mut dyn EngineIo,
        owner: u32,
        scope: Scope,
        bounds: Bounds,
        metas: Vec<UnitMeta>,
        memory: Arc<MemoryState>,
    ) -> Result<Index, StoreError> {
        io.storage().lock(owner)?;
        let mut shared = Shared::default();
        shared.search_bounds = bounds.search;
        let mut index = Index {
            bounds,
            scope,
            units: BTreeMap::new(),
            shared: Arc::new(RwLock::new(shared)),
            deletes: Deletes::default(),
            job: None,
            waiting: false,
            blocked: false,
            blocked_by: None,
            building: None,
            built: None,
            built_trimmed: HashMap::new(),
            retries: BTreeMap::new(),
            memory,
            memory_wait_ms: 0,
            memory_until: None,
            sick: BTreeSet::new(),
            withdrawn: Vec::new(),
            generation: 0,
            retired: Vec::new(),
            attempts: 0,
            shown: false,
            publish_deferred: false,
            marked_job: false,
            replace: Replace::Handle,
            counts: Counts::default(),
        };
        match index.load(io, metas) {
            Ok(()) => Ok(index),
            Err(error) => Err(index.leave(io, error)),
        }
    }

    /// What [`Index::open`] does once it holds the lock.
    fn load(&mut self, io: &mut dyn EngineIo, metas: Vec<UnitMeta>) -> Result<(), StoreError> {
        let index = self;
        let files = io.stored().files();
        let stored: HashSet<u32> = files
            .iter()
            .filter_map(|file| storage::unit_of(file))
            .collect();
        let now = io.clock_now_ms();
        let mut currents = Vec::new();
        for id in stored {
            let Some(mut current) = storage::read_current(io.stored(), id) else {
                continue;
            };
            let present = metas.iter().any(|meta| meta.id == id && meta.present);
            // An absent unit whose stored `absent_since` is at least 30 days old is swept
            // whole by `storage::unnamed` below (R7 6.1, C6).
            if !present
                && current.absent_since > 0
                && now >= current.absent_since
                && now - current.absent_since >= ABSENT_SWEEP_MS
            {
                continue;
            }
            // Lengths and the header's CRC only: the files' CRCs were checked at the base's
            // first open, before `CURRENT` named it (design 3.3).
            let opened = {
                let (store, faults) = io.storage_and_faults();
                Base::open_mapped(store, faults, id, current.base, false)?
            };
            let Some(base) = opened else {
                continue;
            };
            index.counts.crc_bytes += base.checked;
            let list = storage::list_name(id, current.base, current.list);
            let bytes = match io.stored().read(&list) {
                Ok(bytes) => Some(bytes),
                Err(StoreError::Stopped) => {
                    let_go(io, &base);
                    return Err(StoreError::Stopped);
                }
                Err(_) => None,
            };
            let listed = bytes.and_then(|bytes| Some((ListHeader::decode(&bytes)?, bytes)));
            let Some((header, bytes)) = listed else {
                let_go(io, &base);
                continue;
            };
            let meta = metas
                .iter()
                .find(|meta| meta.id == id)
                .cloned()
                .unwrap_or(UnitMeta {
                    id,
                    mount: String::new(),
                    root: base.header.root,
                    present: false,
                    time_bias: 0,
                });
            // The replay and one derivation decode every structure the tree walks: a pair that
            // makes them panic is withdrawn as a corrupt one is (its files deleted below), and
            // the unit starts again empty.
            let root = meta.root;
            type Whole = (Tables, u64, Commit, StoredScope, Tree, u64);
            let base = Arc::new(base);
            let store = io.stored();
            let decode = || -> Result<Option<Whole>, StoreError> {
                let view = base.view(store)?;
                let mut tables = Tables::new(id, base.clone(), header.floor);
                let (records, end) = records::replay(&bytes);
                let mut last = header.last.clone();
                // The newest durable `SCOPE` before the last valid `COMMIT` stands across a stop
                // even with no intervening `REPL` or moved `COMMIT`: SECTION-SCOPE 1.4's undone
                // rule is superseded under D318 (D342, seeds 576 and 639).
                let mut stored: Option<StoredScope> = None;
                let mut alone = 0u64;
                for (at, record) in &records {
                    match record {
                        Record::Repl(repl) => {
                            if !tables.replay(&view, &bytes, repl, *at) {
                                return Ok(None);
                            }
                            if header_only(repl) {
                                alone += 1;
                            }
                        }
                        Record::Scope(scope) => {
                            stored = Some(scope.clone());
                        }
                        Record::Commit(commit) => {
                            last = commit.clone();
                        }
                    }
                }
                // A list whose scope is not known, with no `SCOPE` before its last `COMMIT`, is
                // withdrawn as a corrupt one is.
                let Some(stored) = stored else {
                    return Ok(None);
                };
                // T0: one derivation under the newest durable scope, the unit's tree until the
                // first publish.
                let tree = {
                    let Some(read) = tables.over(view, &bytes) else {
                        return Ok(None);
                    };
                    let mut work = Work::default();
                    current_tree(&read, root, &stored.scope, &stored.dates, &mut work).0
                };
                Ok(Some((tables, end, last, stored, tree, alone)))
            };
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode));
            let (tables, end, last, stored, tree, alone) = match decoded {
                Ok(Ok(Some(whole))) => whole,
                Ok(Err(error)) => {
                    let_go(io, &base);
                    return Err(error);
                }
                Ok(Ok(None)) | Err(_) => {
                    let_go(io, &base);
                    continue;
                }
            };
            let wanted_absent = if meta.present {
                0
            } else if current.absent_since > 0 {
                current.absent_since
            } else {
                now
            };
            if wanted_absent != current.absent_since {
                current.absent_since = wanted_absent;
                match storage::install(io.storage(), current, index.replace) {
                    Ok(()) => {}
                    Err(StoreError::Stopped) => {
                        let_go(io, &base);
                        return Err(StoreError::Stopped);
                    }
                    Err(_) => {}
                }
            }
            currents.push(current);
            index.units.insert(
                id,
                Unit {
                    meta,
                    made: true,
                    n: current.base,
                    k: current.list,
                    tables,
                    end,
                    len: bytes.len() as u64,
                    cursor: last.cursor,
                    // The stamp counter restarts above the last durable `COMMIT`'s, above the
                    // floor, so no listing after an open reads as older than its base, and above
                    // every stamp its scope names.
                    counter: (last.stamps + 1)
                        .max(header.floor + 1)
                        .max(stored.newest_stamp() + 1),
                    tree: Arc::new(tree),
                    list_mapped: 0,
                    scope_len: stored.encode().len() as u64,
                    scope: stored.clone(),
                    stored: Some(stored),
                    header_only: alone,
                    kept: Kept {
                        flags: last.flags,
                        since: last.since,
                        pending: last.pending.clone(),
                    },
                    absent_since: current.absent_since,
                    paying: false,
                    comparing: false,
                    deferred_entries: 0,
                    scope_changed_ms: 0,
                    hidden_since: None,
                    kept_since: None,
                    hash_since: None,
                    ragged: 0,
                },
            );
            // What follows the last `COMMIT` is zeroed and flushed before the first append.
            if bytes[end as usize..].iter().any(|&byte| byte != 0) {
                let zeros = vec![0u8; bytes.len() - end as usize];
                io.storage().write(&list, end, &zeros)?;
                io.storage().flush(&list)?;
            }
            let unit = index.units.get_mut(&id).expect("a known unit");
            map_list(io, unit, &mut index.retired)?;
        }
        for file in storage::unnamed(io.stored(), &currents) {
            index.deletes.add(file);
        }
        index.deletes.retry(io.storage())?;
        // Past the sweep, which would take their files.
        for unit in index.units.values_mut() {
            unit.tables.settle(io.storage())?;
        }
        for meta in metas {
            if !index.units.contains_key(&meta.id) {
                let base = Arc::new(Base::empty(meta.id, meta.root));
                index.units.insert(
                    meta.id,
                    Unit {
                        tables: Tables::new(meta.id, base, 0),
                        meta,
                        made: false,
                        n: 0,
                        k: 0,
                        end: HEADER as u64,
                        len: 0,
                        cursor: None,
                        counter: 1,
                        tree: Arc::new(Tree::default()),
                        list_mapped: 0,
                        stored: None,
                        scope_len: 0,
                        scope: StoredScope::default(),
                        header_only: 0,
                        kept: Kept::default(),
                        absent_since: 0,
                        paying: false,
                        comparing: false,
                        deferred_entries: 0,
                        scope_changed_ms: 0,
                        hidden_since: None,
                        kept_since: None,
                        hash_since: None,
                        ragged: 0,
                    },
                );
            }
        }
        // 1.4 at open: the settings against each unit's effective scope. Where an effective
        // `SCOPE` is not the last, or an append the store refused left one owed, it is written
        // now.
        index.rescope(io)?;
        let owed: Vec<u32> = index
            .units
            .iter()
            .filter(|(_, unit)| unit.made && unit.stored.as_ref() != Some(&unit.scope))
            .map(|(id, _)| *id)
            .collect();
        for id in owed {
            if let Err(StoreError::Stopped) = index.append(io, id, &[], None, None, None, None) {
                return Err(StoreError::Stopped);
            }
        }
        index.publish(io)
    }

    pub fn search(&self) -> Search {
        Search {
            shared: self.shared.clone(),
        }
    }

    pub fn shared(&self) -> Arc<RwLock<Shared>> {
        self.shared.clone()
    }

    /// The shared memory hysteresis state (design 9, F1.6).
    pub fn memory(&self) -> &Arc<MemoryState> {
        &self.memory
    }

    /// Current published snapshot generation (0 before the first publish).
    pub fn published_generation(&self) -> u64 {
        self.generation
    }

    /// Whether the launcher is currently shown.
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Shrinks the scan array to its live size (F1.6 pressure/critical trim).
    pub fn shrink_scan(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        self.shared
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .shrink(io.storage())
    }

    /// Each unit's durable cursor: where its last `COMMIT` left the follower.
    pub fn cursor(&self, unit: u32) -> Option<Cursor> {
        self.units.get(&unit).and_then(|unit| unit.cursor)
    }

    /// Takes a stamp of a unit before a listing's first read (design 4.1).
    pub fn take_stamp(&mut self, unit: u32) -> u64 {
        let unit = self.units.get_mut(&unit).expect("a known unit");
        let stamp = unit.counter;
        unit.counter += 1;
        stamp
    }

    pub fn units(&self) -> Vec<u32> {
        self.units.keys().copied().collect()
    }

    pub fn tables(&self, unit: u32) -> Option<&Tables> {
        self.units.get(&unit).map(|unit| &unit.tables)
    }

    pub fn tree(&self, unit: u32) -> Option<Arc<Tree>> {
        self.units.get(&unit).map(|unit| unit.tree.clone())
    }

    /// A unit's pair: base `n`, list `k`, and where its last `COMMIT` ends.
    pub fn pair(&self, unit: u32) -> Option<(u64, u64, u64)> {
        self.units.get(&unit).map(|unit| (unit.n, unit.k, unit.end))
    }

    pub fn job(&self) -> Option<&Job> {
        self.job.as_ref()
    }

    /// The unit a job runs on: the running job's, else the one a job asked for now would take.
    pub fn job_unit(&self) -> Option<u32> {
        match &self.job {
            Some(Job::Rebuild { unit, .. } | Job::Rewrite { unit, .. }) => Some(*unit),
            None => self.busiest(),
        }
    }

    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// Whether a job's next step waits for a wake that happens anyway, and why.
    pub fn blocked(&self) -> Option<StoreError> {
        self.blocked
            .then_some(self.blocked_by.unwrap_or(StoreError::Refused))
    }

    /// Whether no job is mid-way, no switch waits, and no initial-crawl publish is deferred
    /// (D227's quiet, the index's half).
    pub fn settled(&self) -> bool {
        self.job.is_none() && !self.waiting && !self.publish_deferred
    }

    /// Whether a job can take its next step now: it asks for a wake. A step the store refused
    /// and a switch waiting for a holder wait for a wake that happens anyway.
    pub fn wants_a_step(&self) -> bool {
        self.job.is_some() && !self.waiting && !self.blocked
    }

    /// Derivation's word: units arriving, going, or new.
    pub fn set_units(
        &mut self,
        io: &mut dyn EngineIo,
        metas: Vec<UnitMeta>,
    ) -> Result<(), StoreError> {
        self.heal(io)?;
        if self.publish_deferred {
            self.publish(io)?;
        }
        let now = io.clock_now_ms();
        let mut changed = false;
        let mut mark_current: Vec<Current> = Vec::new();
        for meta in metas {
            match self.units.get_mut(&meta.id) {
                Some(unit) => {
                    let was_present = unit.meta.present;
                    if unit.meta != meta {
                        unit.meta = meta.clone();
                        changed = true;
                    }
                    if unit.made {
                        if was_present && !meta.present && unit.absent_since == 0 && now > 0 {
                            unit.absent_since = now;
                            mark_current.push(Current {
                                unit: meta.id,
                                base: unit.n,
                                list: unit.k,
                                absent_since: now,
                            });
                        } else if !was_present && meta.present && unit.absent_since != 0 {
                            unit.absent_since = 0;
                            mark_current.push(Current {
                                unit: meta.id,
                                base: unit.n,
                                list: unit.k,
                                absent_since: 0,
                            });
                        }
                    }
                }
                None => {
                    let base = Arc::new(Base::empty(meta.id, meta.root));
                    self.units.insert(
                        meta.id,
                        Unit {
                            tables: Tables::new(meta.id, base, 0),
                            meta,
                            made: false,
                            n: 0,
                            k: 0,
                            end: HEADER as u64,
                            len: 0,
                            cursor: None,
                            counter: 1,
                            tree: Arc::new(Tree::default()),
                            list_mapped: 0,
                            stored: None,
                            scope_len: 0,
                            scope: StoredScope::default(),
                            header_only: 0,
                            kept: Kept::default(),
                            absent_since: 0,
                            paying: false,
                            comparing: false,
                            deferred_entries: 0,
                            scope_changed_ms: 0,
                            hidden_since: None,
                            kept_since: None,
                            hash_since: None,
                            ragged: 0,
                        },
                    );
                    changed = true;
                }
            }
        }
        for current in mark_current {
            match storage::install(io.storage(), current, self.replace) {
                Ok(()) => {}
                Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                Err(_) => {}
            }
        }
        // A drive letter or a mount that changed is a change of scope (1.1), handed with the
        // units it came with (1.4).
        let rescoped = self.rescope(io)?;
        // A unit gone leaves the search set at once: membership is not a list write (8).
        if changed || rescoped {
            self.publish(io)?;
        }
        Ok(())
    }

    /// The core's new settings (SECTION-SCOPE 1.4): each unit's scope compared with the one in
    /// force, a table made and appended where it changed, then one publish.
    pub fn set_scope(&mut self, io: &mut dyn EngineIo, scope: Scope) -> Result<(), StoreError> {
        self.heal(io)?;
        if self.publish_deferred {
            self.publish(io)?;
        }
        if scope == self.scope {
            return Ok(());
        }
        self.scope = scope;
        self.rescope(io)?;
        self.publish(io)
    }

    /// The compare of SECTION-SCOPE 1.4 for every unit: the settings resolved to it against the
    /// scope in force. A unit with no list takes the new scope as it is. A unit with one where they
    /// differ takes a stamp, makes its table from its published tree and the new scope (2.3) and
    /// appends its `SCOPE` and a `COMMIT`; one the store refuses stays owed and goes first in the
    /// unit's next append. A unit whose bytes do not decode is named sick. Answers whether any
    /// unit's scope changed.
    fn rescope(&mut self, io: &mut dyn EngineIo) -> Result<bool, StoreError> {
        let mounts: Vec<(u32, String)> = self
            .units
            .values()
            .map(|unit| (unit.meta.id, unit.meta.mount.clone()))
            .collect();
        let mounts: Vec<(u32, &str)> = mounts
            .iter()
            .map(|(id, mount)| (*id, mount.as_str()))
            .collect();
        let ids: Vec<u32> = self.units.keys().copied().collect();
        let mut changed = false;
        for id in ids {
            let Some(resolved) = resolve(&self.scope, &mounts, id) else {
                continue;
            };
            let unit = self.units.get_mut(&id).expect("a known unit");
            if !unit.made {
                let fresh = in_force(&self.scope, &mounts, id, None);
                changed |= fresh != unit.scope;
                unit.scope = fresh;
                continue;
            }
            if resolved == unit.scope.scope {
                // Equal: which of the settings' roots each is may still have moved.
                unit.scope.scope = resolved;
                continue;
            }
            let stamp = self.take_stamp(id);
            let now = io.clock_now_ms();
            let unit = &self.units[&id];
            let made = guarded(|| {
                let tables = unit.tables.read(io.stored())?;
                let old = &unit.scope;
                let placed =
                    |path: &[String]| placed_all(&unit.tree, &tables, &old.scope, &old.dates, path);
                let dates = dates_after_placed(&old.scope, &resolved, &old.dates, &placed, stamp);
                // 6.1: a purge entry goes where the change opens its path again, and comes for
                // each path it takes out of Full over what the store may hold.
                let mut purge: Vec<Purge> = old
                    .purge
                    .iter()
                    .filter(|purge| !opens(&resolved, &purge.path))
                    .cloned()
                    .collect();
                for path in purge_paths(&old.scope, &resolved) {
                    if !purge.iter().any(|purge| purge.path == path)
                        && held_at(&unit.tree, &tables, &path)
                    {
                        purge.push(Purge {
                            path,
                            stamp,
                            time: now,
                        });
                    }
                }
                Ok((dates, purge))
            })?;
            let Some((dates, purge)) = made else {
                self.sick.insert(id);
                continue;
            };
            let unit = self.units.get_mut(&id).expect("a known unit");
            let digest_time = if resolved.digest() != unit.scope.scope.digest() {
                now
            } else {
                unit.scope.digest_time
            };
            unit.scope = StoredScope {
                scope: resolved,
                dates,
                purge,
                digest_time,
                ..unit.scope.clone()
            };
            unit.scope_changed_ms = now;
            changed = true;
            if let Err(StoreError::Stopped) = self.append(io, id, &[], None, None, None, None) {
                return Err(StoreError::Stopped);
            }
        }
        Ok(changed)
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// The follower's word on a unit's deep listing (D323): while it runs a rebuild falls due at
    /// `Bounds.paid` header-only records, no rewrite is asked, and no mark starts.
    pub fn set_deep(&mut self, unit: u32, running: bool) {
        if let Some(unit) = self.units.get_mut(&unit) {
            unit.paying = running;
        }
    }

    /// The follower's word on whether a unit's compare crawl is running (F1.7): while an initial
    /// compare crawl is actively populating an empty base, building throwaway mid-crawl bases is
    /// deferred until the compare completes (or hits the 2.5M-entry safety ceiling).
    pub fn set_comparing(&mut self, unit: u32, running: bool) {
        if let Some(unit) = self.units.get_mut(&unit) {
            unit.comparing = running;
        }
    }

    /// Whether any deferred initial-crawl publish should flush now: launcher became visible, no
    /// unit is still in its initial compare crawl, or any present unit is now `bound_due`
    /// (preventing multi-volume stale-tree rebuild snapshots, F1.7 C1).
    fn should_flush_deferred(&self) -> bool {
        self.publish_deferred
            && (self.shown
                || !self
                    .units
                    .values()
                    .any(|u| u.comparing && u.tables.base.entries() == 0)
                || self
                    .units
                    .iter()
                    .any(|(&id, u)| u.made && u.meta.present && self.bound_due(id)))
    }

    /// Checks whether a job is now due when none is currently queued (e.g. immediately after a
    /// compare crawl finishes and flips `unit.comparing` to `false`). Flushes any deferred
    /// initial-crawl publish first once flush conditions hold so `unit.tree` is fresh before
    /// `due()` or `begin()` reads it (F1.7 C1/C2).
    pub fn check_due(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        if self.should_flush_deferred() {
            self.publish(io)?;
        }
        if self.job.is_none() {
            self.job = self.due(io)?;
        }
        Ok(())
    }

    /// The launcher shows: a marked rebuild does not start while it does (6.2).
    pub fn show(&mut self) {
        self.shown = true;
    }

    /// Whether the follower told the index that a unit's deep listing runs (D323).
    pub fn deep_running(&self, unit: u32) -> bool {
        self.units.get(&unit).is_some_and(|unit| unit.paying)
    }

    /// What a unit's last durable `COMMIT` kept besides its cursor (SECTION-SCOPE 1.3).
    pub fn kept(&self, unit: u32) -> Option<Kept> {
        self.units.get(&unit).map(|unit| unit.kept.clone())
    }

    /// When the index asks to be woken, for every unit at once (SECTION-SCOPE 6.2, C4A4 b6): now
    /// while a job can take a step; else the earliest end of a wait over a rebuild the bounds made
    /// due (its backoff, else memory's wait). A mark, a blocked step and a waiting switch ask for
    /// none: they go on at a wake that happens anyway.
    pub fn next_wake(&self, now: u64) -> Option<u64> {
        if self.wants_a_step() {
            return Some(now);
        }
        if self.job.is_some() {
            return None;
        }
        let memory = self.memory_until.filter(|at| *at > now);
        self.units
            .iter()
            .filter(|(id, unit)| unit.made && unit.meta.present && self.bound_due(**id))
            .filter_map(|(id, _)| {
                let state = self.retries.get(id);
                let backoff = state.and_then(|state| state.next_rebuild_ms);
                backoff.filter(|at| *at > now).or(memory)
            })
            .min()
    }

    /// Whether the bounds make a unit's rebuild due (design 4.1, D323): its first base (its list
    /// holds entries and its base none, S6b), the cap, the dead bits, or a paid region while its
    /// deep listing runs. Such a rebuild does not wait for a mark's start.
    fn bound_due(&self, id: u32) -> bool {
        let unit = &self.units[&id];
        let changed = unit.tree.changed;
        let approx_changed = changed.saturating_add(unit.deferred_entries);
        if unit.comparing && unit.tables.base.entries() == 0 && approx_changed < 2_500_000 {
            return false;
        }
        let first = unit.tables.base.entries() == 0 && approx_changed > 0;
        let paid = unit.paying && unit.header_only >= self.bounds.paid;
        first
            || approx_changed >= self.bounds.cap
            || unit.tree.dead_count >= self.bounds.dead
            || paid
    }

    /// The scope and table in force in a unit (SECTION-SCOPE 1.3).
    pub fn unit_scope(&self, unit: u32) -> Option<StoredScope> {
        self.units.get(&unit).map(|unit| unit.scope.clone())
    }

    /// Where a listed folder stands as a batch holding `listings` so far judges it
    /// (SECTION-SCOPE 4): its context, and the keys of the folders above it from the unit's root
    /// down. `None` when that is unknown, or the unit is not known or its bytes do not decode.
    pub fn way_of(
        &self,
        io: &dyn Storage,
        unit: u32,
        listings: &[Listed],
        header: &Header,
    ) -> Result<Option<(Context, Vec<u64>)>, StoreError> {
        let Some(unit) = self.units.get(&unit) else {
            return Ok(None);
        };
        let found = guarded(|| {
            let tables = unit.tables.read(io)?;
            Ok(role_of(
                &tables,
                unit.meta.root,
                &unit.scope,
                listings,
                None,
                header,
            ))
        })?;
        Ok(found.flatten().map(|(_, context, above)| (context, above)))
    }

    /// Reserves `n` stamps of a unit and answers the first, 0 for a unit it does not know: a
    /// follower that stamps its listings as it reads them takes them in that order.
    pub fn reserve_stamps(&mut self, unit: u32, n: u64) -> u64 {
        let Some(unit) = self.units.get_mut(&unit) else {
            return 0;
        };
        let first = unit.counter;
        unit.counter += n;
        first
    }

    /// The scope a unit's next record is appended under: the one in force.
    fn scope_of(&self, id: u32) -> StoredScope {
        self.units[&id].scope.clone()
    }

    /// Makes a unit's folder: its first base (its root alone), a list of its `SCOPE` alone, and
    /// `CURRENT`.
    fn make(&mut self, io: &mut dyn EngineIo, id: u32) -> Result<(), StoreError> {
        if self.units[&id].made {
            return Ok(());
        }
        let scope = self.scope_of(id);
        let unit = &self.units[&id];
        let (root, commit, n, present) = (unit.meta.root, unit.commit(), unit.n, unit.meta.present);
        let list = storage::list_name(id, n, 0);
        self.deletes.forgive(&build::files_of(id, n));
        self.deletes.forgive(std::slice::from_ref(&list));
        build::write_empty(io.storage(), id, n, root, scope.scope.digest())?;
        build::flush(io.storage(), id, n)?;
        let header = ListHeader {
            unit: id,
            base: n,
            list: 0,
            floor: 0,
            last: commit.clone(),
        };
        let (_, end, len) = self.write_list(io, &list, &header, &scope, &[], commit)?;
        let absent_since = if present { 0 } else { io.clock_now_ms() };
        storage::install(
            io.storage(),
            Current {
                unit: id,
                base: n,
                list: 0,
                absent_since,
            },
            Replace::Handle,
        )?;
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.made = true;
        unit.absent_since = absent_since;
        unit.end = end;
        unit.len = len;
        unit.scope_len = scope.encode().len() as u64;
        unit.stored = Some(scope);
        Ok(())
    }

    /// One batch (design 4.1): each unit's listings appended as `REPL`s of their differences,
    /// then one `COMMIT` and one flush, then the publish. A unit with no difference writes
    /// nothing. An error leaves the units it reached at their last `COMMIT`; the follower does
    /// the batch again at a wake that happens anyway.
    pub fn batch(
        &mut self,
        io: &mut dyn EngineIo,
        batches: Vec<UnitBatch>,
    ) -> Result<bool, StoreError> {
        let outcome = self.batch_kept(io, batches, &BTreeMap::new())?;
        match outcome.error {
            Some(error) => Err(error),
            None => Ok(outcome.appended),
        }
    }

    /// [`Index::batch`], with what each unit's `COMMIT` keeps (`kept`, by unit), whether that
    /// `COMMIT` is written when the unit's listings append no `REPL`, and when its compare crawl
    /// ends with this batch, the switches (D332) and global-excludes fingerprint (D334) it was
    /// listed under (applied to the unit's scope only once the flush lands, D342). A unit not in
    /// `kept` repeats what its last kept. Returns [`BatchOutcome`] so a partial multi-unit failure
    /// still reports every unit whose `unit_batch` already committed (V5 seed 217).
    pub fn batch_kept(
        &mut self,
        io: &mut dyn EngineIo,
        batches: Vec<UnitBatch>,
        kept: &BTreeMap<
            u32,
            (
                Kept,
                bool,
                Option<(flashrail_match::scope::Skips, u32)>,
                Option<BTreeMap<u64, u32>>,
            ),
        >,
    ) -> Result<BatchOutcome, StoreError> {
        match self.heal(io) {
            Ok(()) => {}
            Err(StoreError::Stopped) => return Err(StoreError::Stopped),
            Err(error) => {
                return Ok(BatchOutcome {
                    appended: false,
                    committed: Vec::new(),
                    error: Some(error),
                });
            }
        }
        let mut changed = false;
        let mut committed = Vec::with_capacity(batches.len());
        let mut failure = None;
        for batch in batches {
            let unit = batch.unit;
            match self.unit_batch(io, batch, kept.get(&unit)) {
                Ok(appended) => {
                    changed |= appended;
                    committed.push(unit);
                }
                Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if changed {
            // During a large hidden initial compare crawl (after Chunk 1 has already published
            // for S6a), skip redundant intermediate `publish()` passes that would re-walk and
            // re-sort the growing change log on every chunk; flush immediately on crawl end or
            // `summon()` (F1.7 S6b).
            let defer_publish = !self.shown
                && !committed.is_empty()
                && committed.iter().all(|id| {
                    let u = &self.units[id];
                    u.comparing
                        && u.tables.base.entries() == 0
                        && u.tree.changed > 0
                        && u.tree.changed.saturating_add(u.deferred_entries) < 2_500_000
                        && u.tables.records() >= 4_096
                        && kept
                            .get(id)
                            .is_none_or(|(_, _, crawled, _)| crawled.is_none())
                });
            if defer_publish {
                self.publish_deferred = true;
            } else {
                match self.publish(io) {
                    Ok(()) => {}
                    Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                    Err(error) => {
                        self.publish_deferred = true;
                        failure.get_or_insert(error);
                    }
                }
            }
        }
        match self.after_batch(io) {
            Ok(()) => {}
            Err(StoreError::Stopped) => return Err(StoreError::Stopped),
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            // A store that refused the batch refuses the job's writes too: its next step
            // waits for a wake that happens anyway, as the batch does.
            if self.job.is_some() {
                self.blocked = true;
                self.blocked_by = Some(error);
            }
        } else if changed {
            // The store took this batch's writes: a job it refused goes on. A batch that
            // wrote nothing says nothing of the store, and leaves the job waiting.
            self.blocked = false;
        }
        Ok(BatchOutcome {
            appended: changed,
            committed,
            error: failure,
        })
    }

    fn unit_batch(
        &mut self,
        io: &mut dyn EngineIo,
        batch: UnitBatch,
        kept: Option<&(
            Kept,
            bool,
            Option<(flashrail_match::scope::Skips, u32)>,
            Option<BTreeMap<u64, u32>>,
        )>,
    ) -> Result<bool, StoreError> {
        let id = batch.unit;
        if !self.units.contains_key(&id) {
            return Ok(false);
        }
        let mut listings = batch.listings;
        // A folder's parent is stamped before it (2.4): stamps not handed are taken by path
        // depth, in the batch's order at each depth.
        let mut order: Vec<usize> = (0..listings.len())
            .filter(|at| listings[*at].header.stamp == 0)
            .collect();
        order.sort_by_key(|at| listings[*at].header.names().len());
        for at in order {
            listings[at].header.stamp = self.take_stamp(id);
        }
        // A folder listed more than once in a batch is what its newest listing says: each is
        // prepared against the content before the batch, so an older one's change would outlive
        // a newer one that undoes it (seed 153).
        let mut newest: HashMap<u64, u64> = HashMap::new();
        for listed in &listings {
            let stamp = newest
                .entry(listed.header.key)
                .or_insert(listed.header.stamp);
            *stamp = (*stamp).max(listed.header.stamp);
        }
        listings.retain(|listed| newest[&listed.header.key] == listed.header.stamp);
        let by_key: HashMap<u64, usize> = listings
            .iter()
            .enumerate()
            .map(|(i, listed)| (listed.header.key, i))
            .collect();
        let unit = &self.units[&id];
        let (scope, tree, root) = (&unit.scope, &unit.tree, unit.meta.root);
        let mut steps = 0;
        let prepared = guarded(|| {
            let tables = unit.tables.read(io.stored())?;
            let mut repls: Vec<Repl> = Vec::new();
            let mut stamped: Vec<(u64, u64)> = Vec::new();
            for listed in &listings {
                let header = &listed.header;
                let key = header.key;
                let newer = header.stamp > tables.content_stamp(key);
                let entries = match role_of(&tables, root, scope, &listings, Some(&by_key), header) {
                    Some((Role::Shut, ..)) => {
                        repls.extend(shut_listing(&tables, tree, header));
                        continue;
                    }
                    Some((Role::Way, context, _)) => {
                        cut(scope, &context, header.case_sensitive, &listed.entries)
                    }
                    _ => distinct(&listed.entries),
                };
                let names = header.names();
                let case = header.case_sensitive;
                let named = |child: &[u8]| named_by_names(&scope.scope, &names, case, child);
                match tables.prepare(header, &entries, &named, &mut steps) {
                    Some(repl) => repls.push(repl),
                    // The payment (3.2): an equal listing of a folder the last publish owed, or
                    // did not hold current, is written, its header alone.
                    None if newer && (tree.owes(key) || !tree.is_current(&tables.base, key)) => {
                        repls.push(header_alone(header.clone(), entries.len() as u32));
                    }
                    None if newer => stamped.push((key, header.stamp)),
                    None => {}
                }
            }
            // A folder's own time lives in its parent's entry (D330). Where a listing's time
            // differs from the entry its current parent holds for it, and the parent is not
            // listed in this batch, that entry takes the listing's time: a record of the parent
            // under its own newest header, so its stamp and its currency do not move. A time of 0
            // is none (a listing built by hand, or one whose folder's kind or hidden bit is not
            // its entry's, `crawl::own_differs`); an entry that does not show keeps its own.
            let in_batch: HashSet<u64> = listings.iter().map(|listed| listed.header.key).collect();
            let mut moved: BTreeMap<u64, Vec<Entry>> = BTreeMap::new();
            for listed in &listings {
                let header = &listed.header;
                let parent = header.parent;
                if header.time == 0 || parent == 0 || in_batch.contains(&parent) {
                    continue;
                }
                if !tree.is_current(&tables.base, parent) {
                    continue;
                }
                // Do not hybridize a child's post-rename mtime onto a parent whose placed path
                // disagrees with `header.path` under each ancestor's actual `case_of` (skips
                // non-case renames and case-sensitive ancestor renames while preserving D330
                // across case-insensitive ancestor case-renames; V5 seeds 58, 1100).
                if !tree.matches_child_path(&tables.base, parent, &header.name, &header.path) {
                    continue;
                }
                let held = tables.child(parent, &header.name).filter(|entry| {
                    matches!(entry.kind, Kind::Folder | Kind::Link | Kind::Partial)
                        && entry.key == header.key
                        && entry.time != header.time
                });
                if let Some(entry) = held {
                    let changed = moved.entry(parent).or_default();
                    changed.push(Entry {
                        time: header.time,
                        ..entry
                    });
                }
            }
            for (parent, mut changed) in moved {
                let (Some(header), Some(content)) = (tables.header(parent), tables.content(parent))
                else {
                    continue;
                };
                changed.sort_by(|one, two| one.name.cmp(&two.name));
                repls.push(Repl {
                    header,
                    whole: false,
                    changed,
                    removed: Vec::new(),
                    total: content.len() as u32,
                    dates: Vec::new(),
                });
            }
            Ok((repls, stamped))
        })?;
        let Some((repls, stamped)) = prepared else {
            return self.withdraw(io, id);
        };
        self.counts.merge_steps += steps;
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.tables.stamp(io.storage(), &stamped)?;
        // A batch that appends no `REPL` writes a `COMMIT` alone only when its follower says so.
        let forced = kept.is_some_and(|(_, force, _, _)| *force);
        if repls.is_empty() && !forced {
            return Ok(false);
        }
        self.append(
            io,
            id,
            &repls,
            batch.cursor,
            kept.map(|(kept, _, _, _)| kept),
            kept.and_then(|(_, _, crawled, _)| *crawled),
            kept.and_then(|(_, _, _, repos)| repos.as_ref()),
        )?;
        Ok(!repls.is_empty())
    }

    /// Appends `repls` to a unit's list, an owed `SCOPE` first, then one `COMMIT` carrying
    /// `cursor` (else the unit's last) and `kept` (else what its last kept: a scope-only append
    /// repeats it, SECTION-SCOPE 1.3) and one flush, and applies them to its tables (design 4.1).
    /// When `crawled` is set (the batch ends a compare crawl), its versions, switches and global
    /// fingerprint go into the `SCOPE` written here and take effect in `unit.scope` only after the
    /// flush succeeds (D342); likewise `repos` carries updated per-repository exclude digests
    /// (D329 item 2). The tables' room and the list's mapping are there before anything is
    /// written.
    #[allow(clippy::too_many_arguments)]
    fn append(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        repls: &[Repl],
        cursor: Option<Cursor>,
        kept: Option<&Kept>,
        crawled: Option<(flashrail_match::scope::Skips, u32)>,
        repos: Option<&BTreeMap<u64, u32>>,
    ) -> Result<(), StoreError> {
        self.make(io, id)?;
        let mut scope = self.scope_of(id);
        if let Some((skips, global)) = crawled {
            scope.noise_version = self.scope.noise_version;
            scope.defaults_version = self.scope.defaults_version;
            scope.skips = skips;
            scope.global = global;
        }
        if let Some(repos) = repos {
            scope.repos = repos.clone();
        }
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.tables.reserve_for(io.storage(), repls)?;
        let list = unit.list();
        // A `SCOPE` is owed whenever the last one is not the scope these are appended under.
        let owed = unit.stored.as_ref() != Some(&scope);
        let opening = if owed { scope.encode() } else { Vec::new() };
        let start = unit.end;
        let mut bytes: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut at = start + opening.len() as u64;
        for repl in repls {
            let encoded = repl.encode();
            bytes.push((at, encoded.clone()));
            at += encoded.len() as u64;
        }
        let cursor = cursor.or(unit.cursor);
        let kept = kept.cloned().unwrap_or_else(|| unit.kept.clone());
        let mut commit = Commit {
            cursor,
            stamps: unit.counter,
            flags: kept.flags,
            since: kept.since,
            pending: kept.pending.clone(),
        }
        .encode();
        let end = at + commit.len() as u64;
        // The file grows in steps, never doubling (design 4.1).
        if end > unit.len {
            let step = self.bounds.growth.max(1);
            let len = end.div_ceil(step) * step;
            io.storage().set_len(&list, len)?;
            unit.len = len;
        }
        map_list(io, unit, &mut self.retired)?;
        // What a failed append left past the end is never read as records that follow: the length
        // word there is 0. Fewer than four bytes to the file's end hold no frame.
        if end < unit.ragged {
            let room = (unit.len - end).min(4) as usize;
            commit.extend(&[0u8; 4][..room]);
        }
        unit.ragged = unit.ragged.max(end);
        if owed {
            io.storage().write(&list, start, &opening)?;
        }
        for (offset, record) in &bytes {
            io.storage().write(&list, *offset, record)?;
        }
        io.reach(Point::BeforeCommit);
        io.storage().write(&list, at, &commit)?;
        io.storage().flush(&list)?;
        // Durable: it stands whatever follows, and the tables follow.
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.end = end;
        unit.cursor = cursor;
        unit.kept = kept;
        if crawled.is_some() {
            unit.scope.noise_version = scope.noise_version;
            unit.scope.defaults_version = scope.defaults_version;
            unit.scope.skips = scope.skips;
            unit.scope.global = scope.global;
        }
        if let Some(repos) = repos {
            unit.scope.repos = repos.clone();
        }
        if owed {
            unit.scope_len = opening.len() as u64;
            unit.stored = Some(scope);
        }
        unit.header_only += repls.iter().filter(|repl| header_only(repl)).count() as u64;
        if unit.tables.base.entries() == 0 {
            let added: u64 = repls.iter().map(|repl| repl.changed.len() as u64).sum();
            unit.deferred_entries = unit.deferred_entries.saturating_add(added);
        }
        self.counts.repls += repls.len() as u64;
        self.counts.commits += 1;
        self.counts.flushes += 1;
        self.counts.bytes += end - start;
        let placed: Vec<(u64, &Repl)> = bytes
            .iter()
            .zip(repls)
            .map(|((offset, _), repl)| (*offset, repl))
            .collect();
        match guarded(|| unit.tables.apply(io.storage(), &placed)) {
            Ok(Some(())) => Ok(()),
            Err(StoreError::Stopped) => Err(StoreError::Stopped),
            Ok(None) | Err(_) => match guarded(|| self.reload(io, id)) {
                Ok(Some(())) => Ok(()),
                Err(StoreError::Stopped) => Err(StoreError::Stopped),
                Ok(None) | Err(_) => self.withdraw(io, id),
            },
        }
    }

    /// Builds a unit's tables again from its list up to its last `COMMIT`, in memory, then moves
    /// them to files of their own: a table's write failed past a `COMMIT`. The stamps of equal
    /// listings, which no list holds, are carried.
    fn reload(&mut self, io: &mut dyn EngineIo, id: u32) -> Result<(), StoreError> {
        let unit = self.units.get_mut(&id).expect("a known unit");
        let mut fresh = Tables::new(id, unit.tables.base.clone(), unit.tables.floor);
        {
            let was = unit.tables.read(io.stored())?;
            let list = was
                .list
                .get(..unit.end as usize)
                .ok_or(StoreError::Missing)?;
            let (records, end) = records::replay(list);
            if end != unit.end {
                return Err(StoreError::Missing);
            }
            for (at, record) in &records {
                if let Record::Repl(repl) = record {
                    if !fresh.replay(&was.base, list, repl, *at) {
                        return Err(StoreError::Missing);
                    }
                }
            }
            fresh.carry_stamps(was.stamps.iter(), |_| true);
        }
        fresh.list = unit.tables.list;
        let mut half = std::mem::replace(&mut unit.tables, fresh);
        self.counts.reloads += 1;
        half.close(io.storage())?;
        unit.tables.settle(io.storage())
    }

    /// After every batch: the deletes and a waiting switch are retried, and a job falls due at
    /// the bounds.
    fn after_batch(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        self.retire(io)?;
        self.deletes.retry(io.storage())?;
        if self.waiting {
            self.waiting = false;
            self.step_job(io)?;
        }
        if self.job.is_none() {
            self.job = self.due(io)?;
        }
        Ok(())
    }

    /// The job the bounds or a mark make due, if any (design 4.1, SECTION-SCOPE 6.2, D323). A
    /// rebuild that may not begin holds nothing else up. While the launcher shows, no rewrite is
    /// asked, as no marked rebuild starts: the live bytes its test reads cost a walk of every
    /// folder with records, and a shown launcher wakes the index at every change; the first wake
    /// after the hide asks it.
    fn due(&mut self, io: &mut dyn EngineIo) -> Result<Option<Job>, StoreError> {
        let ids: Vec<u32> = self.units.keys().copied().collect();
        let rebuild = |unit: u32| Job::Rebuild {
            unit,
            step: 0,
            snapshot: 0,
            floor: 0,
        };
        for id in ids {
            let unit = &self.units[&id];
            if !unit.made {
                continue;
            }
            if self.bound_due(id) {
                if self.may_begin(io, id) {
                    self.marked_job = false;
                    return Ok(Some(rebuild(id)));
                }
                // A held due rebuild skips `live_bytes` (C4A4 b8).
                continue;
            }
            // A mark has read memory Calm itself: it asks the rest alone, and its rebuild never
            // arms the timer (6.2).
            if self.starts_marked(io, id) && self.may_begin_but_memory(&*io, id) {
                self.marked_job = true;
                return Ok(Some(rebuild(id)));
            }
            let unit = &self.units[&id];
            // While a deep listing or compare crawl runs, no rewrite is asked: its test reads
            // every folder with records (D323, F1.7).
            if unit.paying || unit.comparing || self.shown {
                continue;
            }
            self.counts.live_checks += 1;
            let read = guarded(|| Ok(unit.tables.read(io.stored())?.live_bytes(&unit.tree)))?;
            let Some(live) = read else {
                self.sick.insert(id);
                continue;
            };
            let superseded = (unit.end - HEADER as u64 - unit.scope_len).saturating_sub(live);
            if superseded >= self.bounds.rewrite_floor.max(live) {
                return Ok(Some(Job::Rewrite { unit: id, step: 0 }));
            }
        }
        Ok(None)
    }

    /// Whether a marked unit's rebuild starts at this wake (SECTION-SCOPE 6.1, 6.2, D325). A unit
    /// is marked by a purge entry, by a digest unlike its built base's, by `Bounds.marked` dead and
    /// hidden entries, or by `Bounds.kept` header-only records while it owes and no deep listing
    /// runs. It is startable when present, no deep listing runs, its last scope change is 60 s
    /// old, the launcher is hidden, battery saver is off and memory is Calm. A purge or digest
    /// mark then starts when nothing is full screen; a hidden or kept mark when nothing is full
    /// screen and the person has been idle 5 minutes, or 24 hours have passed since this process
    /// first saw it (a time in the future counts as passed). `full_screen` and `idle_for` are
    /// asked of a marked, startable unit alone.
    fn starts_marked(&mut self, io: &mut dyn EngineIo, id: u32) -> bool {
        let now = io.clock_now_ms();
        let bounds = self.bounds;
        let unit = self.units.get_mut(&id).expect("a known unit");
        let hidden = unit.tree.dead_count + unit.tree.hidden >= bounds.marked;
        let kept = unit.header_only >= bounds.kept && !unit.tree.owed.is_empty() && !unit.paying;
        let base = &unit.tables.base;
        let roots_hash = if let Ok(view) = base.view(io.stored()) {
            base::roots_hash(unit.tree.roots.iter().map(|&(_, key)| {
                let (entered, _) = super::publish::root_entered(
                    &view,
                    &unit.tree,
                    &unit.scope.scope,
                    &unit.scope.dates,
                    key,
                );
                (key, entered)
            }))
        } else {
            base.header.roots_hash
        };
        let hash_diff = base.entries() > 0
            && (base.header.roots_hash != roots_hash
                || base.header.system_hash != base::system_hash());
        let (was_hidden, was_kept, was_hash) =
            (unit.hidden_since, unit.kept_since, unit.hash_since);
        unit.hidden_since = hidden.then_some(was_hidden.unwrap_or(now));
        unit.kept_since = kept.then_some(was_kept.unwrap_or(now));
        unit.hash_since = hash_diff.then_some(was_hash.unwrap_or(now));
        let at_once = !unit.scope.purge.is_empty()
            || (base.entries() > 0 && base.header.digest != unit.scope.scope.digest());
        let waits = unit
            .hidden_since
            .into_iter()
            .chain(unit.kept_since)
            .chain(unit.hash_since)
            .min();
        if !at_once && waits.is_none() {
            return false;
        }
        let quiet = now.saturating_sub(unit.scope_changed_ms) >= MARK_QUIET_MS;
        if !unit.meta.present || unit.paying || !quiet || self.shown || io.power_saver() {
            return false;
        }
        let state = {
            let (_, probe) = io.storage_and_memory();
            self.memory.read(probe)
        };
        if state != State::Calm || io.full_screen() {
            return false;
        }
        if at_once {
            return true;
        }
        let since = waits.unwrap_or(now);
        since > now || now - since >= MARK_WAIT_MS || io.idle_for() >= MARK_IDLE
    }

    /// The unit with the most folders with records, for a job asked for by the caller.
    fn busiest(&self) -> Option<u32> {
        self.units
            .iter()
            .filter(|(_, unit)| unit.made)
            .max_by_key(|(id, unit)| (unit.tables.records(), std::cmp::Reverse(**id)))
            .map(|(id, _)| *id)
    }

    /// Starts a rebuild (`rebuild`) or a rewrite, unless a job runs; a rewrite never runs while
    /// a rebuild does (design 6.1).
    pub fn start(&mut self, rebuild: bool) {
        if self.job.is_some() {
            return;
        }
        let Some(unit) = self.busiest() else {
            return;
        };
        self.marked_job = false;
        self.job = Some(if rebuild {
            Job::Rebuild {
                unit,
                step: 0,
                snapshot: 0,
                floor: 0,
            }
        } else {
            Job::Rewrite { unit, step: 0 }
        });
    }

    /// One step of the job, if one runs. A refusal by the store blocks it until a wake that
    /// happens anyway; a stop is passed on.
    pub fn step(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        self.heal(io)?;
        if self.job.is_none() || self.waiting {
            return Ok(());
        }
        match self.step_job(io) {
            Ok(()) => {
                self.blocked = false;
                Ok(())
            }
            Err(StoreError::Stopped) => Err(StoreError::Stopped),
            Err(error) => {
                // A step that withdrew its unit left no job to block.
                self.blocked = self.job.is_some();
                self.blocked_by = Some(error);
                Err(error)
            }
        }
    }

    /// A wake that happens anyway: a blocked step and a waiting switch try again.
    pub fn retry(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        self.heal(io)?;
        if self.should_flush_deferred() {
            self.publish(io)?;
        }
        self.blocked = false;
        self.after_batch(io)
    }

    fn step_job(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        let Some(job) = self.job.clone() else {
            return Ok(());
        };
        match job {
            Job::Rebuild {
                unit: id,
                step,
                snapshot,
                floor,
            } => self.step_rebuild(io, id, step, snapshot, floor),
            Job::Rewrite { unit: id, step } => self.step_rewrite(io, id, step),
        }
    }

    /// The switch (design 6.1): the tail rebased onto the new base as `changes-<n+1>-0.log`,
    /// flushed; `CURRENT` replaced by handle and flushed; the publish; the old pair deleted once
    /// the search side unmapped it. A refusal keeps the new pair and retries both steps at each
    /// following batch.
    fn switch(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        snapshot: u64,
        floor: u64,
    ) -> Result<(), StoreError> {
        // Mandatory flush barrier (F1.7 Round 2 C1): `switch()` reads `unit.tree` to decide
        // which post-snapshot folders survive into `tail`. Flush any deferred publish first and
        // abort cleanly if `publish()` quarantined unit `id` and cleared `self.job`.
        if self.publish_deferred {
            self.publish(io)?;
            if !self.units.get(&id).is_some_and(|u| u.made) || self.job.is_none() {
                return Ok(());
            }
        }
        self.counts.switch_tries += 1;
        let n = self.units[&id].n + 1;
        let Some(new_base) = self.built.clone() else {
            self.job = None;
            return Ok(());
        };
        let marked = self.take_stamp(id);
        let unit = &self.units[&id];
        let mut fresh = Tables::new(id, new_base.clone(), floor);
        let derived = guarded(|| {
            let mut tail: Vec<Repl> = Vec::new();
            let was = unit.tables.read(io.stored())?;
            let new = fresh.read(io.stored())?;
            let (tree, scope) = (&unit.tree, &unit.scope);
            let mut keys: Vec<u64> = was
                .folders
                .keys()
                .chain(self.built_trimmed.keys().copied())
                .collect();
            keys.sort_unstable();
            keys.dedup();
            for key in keys {
                let folder = was.folders.get(&key);
                // Records written after L. For a current folder whose snapshot content had a
                // child stripped from `new_base` by `place_of`, carry those trimmed entries into
                // the tail so `held_twice` and the child survive until the stale holder re-lists
                // (V5 seed 2334).
                let after_snapshot = folder.is_some_and(|folder| folder.at >= snapshot);
                if !after_snapshot {
                    if let Some(trimmed) = self.built_trimmed.get(&key) {
                        if tree.is_placed(&was.base, key) && tree.is_current(&was.base, key) {
                            if let Some(ordinal) = new.base.ordinal(key) {
                                if let Some(mut repl) = was.rebased(&new, floor, key) {
                                    repl.changed.retain(|entry| trimmed.contains(&entry.key));
                                    repl.removed.clear();
                                    repl.dates.clear();
                                    if !repl.changed.is_empty() {
                                        repl.header.stamp = repl.header.stamp.max(floor);
                                        repl.total = new.base.child_count(ordinal) as u32
                                            + repl.changed.len() as u32;
                                        tail.push(repl);
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }
                let Some(folder) = folder else {
                    continue;
                };
                if !tree.is_placed(&was.base, key) && !tree.owes(key) {
                    // Unreached: a folder the new base holds keeps an `Unlisted` marker with its
                    // own record's parent, name and path, so a climb by pointers follows its last
                    // word (2.5); one the new base does not hold is left out.
                    if let Some(ordinal) = new.base.ordinal(key) {
                        let header = Header {
                            outcome: Outcome::Unlisted,
                            ..folder.header.owned()
                        };
                        tail.push(header_alone(header, new.base.child_count(ordinal) as u32));
                    }
                    continue;
                }
                if folder.header.stamp <= floor && !tree.is_current(&was.base, key) {
                    // A listing in flight across the snapshot of a folder that was blind.
                    tail.extend(unlisted_passing(&was, &new, tree, scope, key));
                    continue;
                }
                // Its difference from the new base, every child dated above the new floor kept
                // with its dates; one equal to the new base keeps its header alone where its
                // stamp is above the floor.
                match was.rebased(&new, floor, key) {
                    Some(repl) => tail.push(repl),
                    None if folder.header.stamp > floor => tail.push(header_alone(
                        folder.header.owned(),
                        was.content(key).map_or(0, |content| content.len()) as u32,
                    )),
                    None => {}
                }
            }
            Ok(tail)
        })?;
        let Some(tail) = derived else {
            return self.withdraw(io, id);
        };
        // The table the new list carries, by the new tree over the new base and the tail.
        let unit = &self.units[&id];
        let dates = guarded(|| {
            switch_dates(
                io.stored(),
                &new_base,
                floor,
                &unit.scope,
                unit.meta.root,
                &unit.tree,
                &tail,
                marked,
            )
        })?;
        let Some(dates) = dates else {
            return self.withdraw(io, id);
        };
        // A purge entry goes with a switch whose floor is above its stamp (6.1).
        let purge: Vec<Purge> = unit
            .scope
            .purge
            .iter()
            .filter(|purge| purge.stamp > floor)
            .cloned()
            .collect();
        let scope = StoredScope {
            dates,
            purge,
            ..unit.scope.clone()
        };
        // A folder in neither the new base nor the tail (the tree did not place it at the
        // snapshot, or it no longer reaches it and the new base does not hold it) leaves the
        // known set too, as a reopen of the new pair would leave it, so the follower lists it
        // again when a parent's listing places it.
        let carried: HashSet<u64> = tail.iter().map(|repl| repl.header.key).collect();
        let list = storage::list_name(id, n, 0);
        let header = ListHeader {
            unit: id,
            base: n,
            list: 0,
            floor,
            last: unit.commit(),
        };
        let commit = unit.commit();
        let written = self.write_list(io, &list, &header, &scope, &tail, commit)?;
        // Before `CURRENT` names it: the new pair's tables are built, and only swapped in after.
        let mapped = mapped_list(io, &list)?;
        fresh.list = Some(mapped);
        let built = {
            let was = &self.units[&id].tables;
            let replayed = guarded(|| {
                replay_list(io.stored(), &mut fresh, &written.0, was, |view, key| {
                    carried.contains(&key) || view.ordinal(key).is_some()
                })
            });
            replayed.and_then(|done| done.ok_or(StoreError::Missing))
        };
        if let Err(error) = built {
            forget(io, &[mapped]);
            return Err(error);
        }
        let absent_since = self.units[&id].absent_since;
        io.reach(Point::InsideSwitch(0));
        match storage::install(
            io.storage(),
            Current {
                unit: id,
                base: n,
                list: 0,
                absent_since,
            },
            self.replace,
        ) {
            Ok(()) => {}
            Err(StoreError::Sharing | StoreError::Refused) => {
                forget(io, &[mapped]);
                self.waiting = true;
                return Ok(());
            }
            Err(error) => {
                forget(io, &[mapped]);
                return Err(error);
            }
        }
        self.counts.installs += 1;
        io.reach(Point::InsideSwitch(1));
        // The new pair: its tables replayed from the list just written.
        let unit = self.units.get_mut(&id).expect("a known unit");
        let old = (unit.n, unit.k);
        let mut old_maps = unit.tables.base.maps();
        old_maps.extend(unit.tables.list);
        let mut old_tables = std::mem::replace(&mut unit.tables, fresh);
        unit.n = n;
        unit.k = 0;
        unit.end = written.1;
        unit.len = written.2;
        unit.list_mapped = written.2;
        unit.scope_len = scope.encode().len() as u64;
        unit.scope = scope.clone();
        unit.stored = Some(scope);
        unit.ragged = 0;
        unit.header_only = written
            .0
            .iter()
            .filter(|(_, repl)| header_only(repl))
            .count() as u64;
        let mut gone = build::files_of(id, old.0);
        gone.push(storage::list_name(id, old.0, old.1));
        self.job = None;
        self.waiting = false;
        self.built = None;
        self.built_trimmed = HashMap::new();
        self.retries.remove(&id);
        self.publish_retiring(io, old_maps, gone)?;
        old_tables.close(io.storage())?;
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.tables.settle(io.storage())?;
        io.reach(Point::InsideSwitch(2));
        self.shared
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .shrink(io.storage())?;
        self.retire(io)?;
        self.deletes.retry(io.storage())?;
        Ok(())
    }

    /// Writes a list: its header, its unit's `SCOPE`, its records, one `COMMIT`, in one write,
    /// flushed. Answers each record's offset, where the `COMMIT` ends and the file's length.
    #[allow(clippy::type_complexity)]
    fn write_list(
        &mut self,
        io: &mut dyn EngineIo,
        list: &str,
        header: &ListHeader,
        scope: &StoredScope,
        repls: &[Repl],
        commit: Commit,
    ) -> Result<(Vec<(u64, Repl)>, u64, u64), StoreError> {
        let mut bytes = header.encode();
        bytes.extend(scope.encode());
        let mut placed = Vec::with_capacity(repls.len());
        for repl in repls {
            placed.push((bytes.len() as u64, repl.clone()));
            bytes.extend(repl.encode());
        }
        bytes.extend(commit.encode());
        let end = bytes.len() as u64;
        let step = self.bounds.growth.max(1);
        let len = end.div_ceil(step) * step;
        io.storage().create(list, false)?;
        io.storage().write(list, 0, &bytes)?;
        if len > end {
            io.storage().set_len(list, len)?;
        }
        io.storage().flush(list)?;
        Ok((placed, end, len))
    }

    fn step_rewrite(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        step: u32,
    ) -> Result<(), StoreError> {
        if self.publish_deferred {
            self.publish(io)?;
            if !self.units.get(&id).is_some_and(|u| u.made) || self.job.is_none() {
                return Ok(());
            }
        }
        let unit = &self.units[&id];
        // With nothing owed the rewrite clears every date with every stamp (2.5).
        let scope = if unit.tree.owed.is_empty() {
            StoredScope {
                dates: Dates::default(),
                ..self.scope_of(id)
            }
        } else {
            self.scope_of(id)
        };
        let k = unit.k + 1;
        let list = storage::list_name(id, unit.n, k);
        // Every folder with records the tree still reaches, rebased onto the same base (one
        // equal to its base left out); a base-held one it no longer reaches as an `unlisted`
        // marker at its base place; one only the records held left out.
        let derived = guarded(|| {
            let tables = unit.tables.read(io.stored())?;
            let mut keys: Vec<u64> = tables.folders.keys().collect();
            keys.sort_unstable();
            let repls: Vec<Repl> = keys
                .iter()
                .filter_map(|key| tables.rewritten(&unit.tree, *key))
                .collect();
            Ok(repls)
        })?;
        let Some(repls) = derived else {
            return self.withdraw(io, id);
        };
        self.deletes.forgive(std::slice::from_ref(&list));
        let unit = &self.units[&id];
        let header = ListHeader {
            unit: id,
            base: unit.n,
            list: k,
            floor: unit.tables.floor,
            last: unit.commit(),
        };
        let commit = unit.commit();
        match step {
            0 => {
                self.write_list(io, &list, &header, &scope, &repls, commit)?;
                self.job = Some(Job::Rewrite { unit: id, step: 1 });
                io.reach(Point::InsideRewrite(0));
            }
            _ => {
                // Batches may have appended since step 0: the file is written again whole.
                let written = self.write_list(io, &list, &header, &scope, &repls, commit)?;
                let mapped = mapped_list(io, &list)?;
                let mut fresh = {
                    let was = &self.units[&id].tables;
                    Tables::new(id, was.base.clone(), was.floor)
                };
                fresh.list = Some(mapped);
                // The stamps of the folders it wrote and of the base's: a folder left out leaves
                // the known set with its records.
                let kept: HashSet<u64> =
                    written.0.iter().map(|(_, repl)| repl.header.key).collect();
                let built = {
                    let was = &self.units[&id].tables;
                    let replayed = guarded(|| {
                        replay_list(io.stored(), &mut fresh, &written.0, was, |view, key| {
                            kept.contains(&key) || view.ordinal(key).is_some()
                        })
                    });
                    replayed.and_then(|done| done.ok_or(StoreError::Missing))
                };
                if let Err(error) = built {
                    forget(io, &[mapped]);
                    return Err(error);
                }
                io.reach(Point::InsideRewrite(1));
                let (n, absent_since) = (self.units[&id].n, self.units[&id].absent_since);
                match storage::install(
                    io.storage(),
                    Current {
                        unit: id,
                        base: n,
                        list: k,
                        absent_since,
                    },
                    self.replace,
                ) {
                    Ok(()) => {}
                    Err(StoreError::Sharing | StoreError::Refused) => {
                        forget(io, &[mapped]);
                        self.waiting = true;
                        return Ok(());
                    }
                    Err(error) => {
                        forget(io, &[mapped]);
                        return Err(error);
                    }
                }
                self.counts.installs += 1;
                self.counts.rewrites += 1;
                let unit = self.units.get_mut(&id).expect("a known unit");
                let old = unit.k;
                let old_maps: Vec<Mapping> = unit.tables.list.into_iter().collect();
                let mut old_tables = std::mem::replace(&mut unit.tables, fresh);
                unit.k = k;
                unit.end = written.1;
                unit.len = written.2;
                unit.list_mapped = written.2;
                unit.scope_len = scope.encode().len() as u64;
                unit.scope = scope.clone();
                unit.stored = Some(scope);
                unit.ragged = 0;
                unit.header_only = written
                    .0
                    .iter()
                    .filter(|(_, repl)| header_only(repl))
                    .count() as u64;
                let n = unit.n;
                self.job = None;
                self.waiting = false;
                let gone = vec![storage::list_name(id, n, old)];
                self.publish_retiring(io, old_maps, gone)?;
                old_tables.close(io.storage())?;
                let unit = self.units.get_mut(&id).expect("a known unit");
                unit.tables.settle(io.storage())?;
                io.reach(Point::InsideRewrite(2));
                self.shared
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .shrink(io.storage())?;
                self.retire(io)?;
                self.deletes.retry(io.storage())?;
            }
        }
        Ok(())
    }

    /// Publishes, and queues `old_maps` (what the unit no longer names) and `gone` (the files)
    /// for their end once the search side has let go of them.
    fn publish_retiring(
        &mut self,
        io: &mut dyn EngineIo,
        old_maps: Vec<Mapping>,
        gone: Vec<String>,
    ) -> Result<(), StoreError> {
        self.retired.push((old_maps, gone));
        self.publish(io)
    }

    /// Unmaps every retired pair the search side no longer answers from, and deletes it. One it
    /// still names waits.
    fn retire(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        let used: HashSet<MapId> = {
            let shared = self.shared.read().unwrap_or_else(|e| e.into_inner());
            if shared.pending.is_some() {
                return Ok(());
            }
            shared
                .mapped
                .iter()
                .flat_map(|value| value.units.iter().flat_map(|unit| unit.maps.clone()))
                .collect()
        };
        for (maps, files) in std::mem::take(&mut self.retired) {
            if maps.iter().any(|(map, _)| used.contains(map)) {
                self.retired.push((maps, files));
                continue;
            }
            forget(io, &maps);
            for file in files {
                self.deletes.add(file);
            }
        }
        Ok(())
    }

    /// Derives every unit's current tree and hands the search side a value naming each pair,
    /// mapped first (design 4.2).
    fn publish(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        let mut units = Vec::new();
        // A unit whose bytes do not decode is withdrawn, and the rest is worked out again.
        let prev_mapped = self
            .shared
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mapped
            .clone();
        let next = loop {
            let (next, sick) = {
                let shared = self.shared.read().unwrap_or_else(|e| e.into_inner());
                let mut next = shared.scan.begin();
                let mut sick = None;
                for unit in self.units.values_mut() {
                    let mut work = Work::default();
                    let scope = &unit.scope;
                    let old = prev_mapped.as_ref().and_then(|mapped| {
                        mapped
                            .units
                            .iter()
                            .find(|u| u.unit == unit.meta.id)
                            .map(|u| super::scan::OldUnit {
                                pair: (u.n, u.k),
                                tree: &u.tree,
                                scope: &u.scope,
                                dates: &u.dates,
                                drop_system: mapped.drop_system,
                            })
                    });
                    let derived = guarded(|| {
                        let tables = unit.tables.read(io.stored())?;
                        let (tree, changes) = current_tree(
                            &tables,
                            unit.meta.root,
                            &scope.scope,
                            &scope.dates,
                            &mut work,
                        );
                        let pair = (unit.n, unit.k);
                        shared.scan.unit(
                            io.stored(),
                            &mut next,
                            unit.meta.id,
                            pair,
                            &tables,
                            &tree,
                            &scope.scope,
                            &scope.dates,
                            self.scope.drop_system,
                            old,
                            &changes,
                        )?;
                        Ok(tree)
                    })?;
                    let Some(tree) = derived else {
                        sick = Some(unit.meta.id);
                        break;
                    };
                    unit.tree = Arc::new(tree);
                    self.counts.tree.folders += work.folders;
                    self.counts.tree.names += work.names;
                }
                (next, sick)
            };
            match sick {
                None => break next,
                Some(id) => self.quarantine(io, id)?,
            }
        };
        // Each unit's answering roots in the settings' order: the first that enters an entry
        // spells it (4.2).
        let typed = self.scope.roots.len();
        let mut roots: Vec<(u16, RootAt)> = Vec::new();
        for unit in self.units.values() {
            for &(written, key) in &unit.tree.roots {
                let spelled = match (written as usize).checked_sub(typed) {
                    None => self.scope.roots.get(written as usize).cloned(),
                    Some(at) => self.scope.implicit.get(at).cloned(),
                };
                roots.push((
                    written,
                    RootAt {
                        unit: unit.meta.id,
                        key,
                        written: spelled.unwrap_or_default(),
                    },
                ));
            }
        }
        roots.sort_by_key(|(written, _)| *written);
        let roots: Vec<RootAt> = roots.into_iter().map(|(_, root)| root).collect();
        let system_hash = base::system_hash();
        for unit in self.units.values_mut() {
            let mut maps: Vec<MapId> = unit
                .tables
                .base
                .maps()
                .into_iter()
                .map(|(map, _)| map)
                .collect();
            maps.extend(unit.tables.list.map(|(map, _)| map));
            let base = &unit.tables.base;
            let view = base.view(io.stored()).ok();
            let mut any_blind_root = false;
            let roots_hash = view.as_ref().map(|v| {
                base::roots_hash(unit.tree.roots.iter().map(|&(_, key)| {
                    let (entered, via_blind) = super::publish::root_entered(
                        v,
                        &unit.tree,
                        &unit.scope.scope,
                        &unit.scope.dates,
                        key,
                    );
                    any_blind_root |= via_blind;
                    (key, entered)
                }))
            });
            let mut strict = base.header.digest == unit.scope.scope.digest()
                && base.header.noise_version == self.scope.noise_version
                && base.header.defaults_version == self.scope.defaults_version
                && base.header.system_hash == system_hash
                && roots_hash == Some(base.header.roots_hash)
                && !any_blind_root;
            if strict {
                if let Some(view) = view {
                    let mount = unit.meta.mount.trim_end_matches(['\\', '/']);
                    for root in roots.iter().filter(|r| r.unit == unit.meta.id) {
                        let Some(mut ord) = view.ordinal(root.key) else {
                            strict = false;
                            break;
                        };
                        let mut comps: Vec<&[u8]> = Vec::new();
                        while ord != 0 {
                            if unit.tree.state_of(ord) & super::tree::HERE == 0 {
                                strict = false;
                                break;
                            }
                            let Some((par, name)) = view.folder_parent(ord) else {
                                strict = false;
                                break;
                            };
                            comps.push(name);
                            ord = par;
                        }
                        if !strict {
                            break;
                        }
                        comps.reverse();
                        let mut expected = Vec::from(mount.as_bytes());
                        for comp in comps {
                            expected.push(b'\\');
                            expected.extend_from_slice(comp);
                        }
                        let spelled = root.written.trim_end_matches(['\\', '/']).as_bytes();
                        if expected != spelled {
                            strict = false;
                            break;
                        }
                    }
                } else {
                    strict = false;
                }
            }
            units.push(UnitView {
                unit: unit.meta.id,
                mount: unit.meta.mount.trim_end_matches(['\\', '/']).to_string(),
                n: unit.n,
                k: unit.k,
                present: unit.meta.present,
                base: unit.tables.base.clone(),
                tree: unit.tree.clone(),
                maps,
                list: unit.tables.list.map(|(map, _)| map),
                scope: unit.scope.scope.clone(),
                dates: unit.scope.dates.clone(),
                strict,
                time_bias: unit.meta.time_bias,
            });
        }
        self.generation += 1;
        let value = Arc::new(Published {
            generation: self.generation,
            units,
            roots,
            drop_system: self.scope.drop_system,
        });
        {
            let mut shared = self.shared.write().unwrap_or_else(|e| e.into_inner());
            shared.pending = Some(value);
            shared.next = Some(next);
        }
        io.reach(Point::PublishThenMap);
        self.shared
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .adopt(io.storage())?;
        self.publish_deferred = false;
        for unit in self.units.values_mut() {
            unit.deferred_entries = 0;
        }
        Ok(())
    }

    /// The launcher hid: the answers it kept go, and a marked rebuild may start (6.2).
    pub fn hide(&mut self) {
        self.shown = false;
        self.shared
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .hide();
    }

    /// Drops the search answer cache under memory pressure without mutating `shown`, so a
    /// `Critical` trim while the launcher is visible cannot start a marked rebuild (F1.6).
    pub fn clear_search_cache(&mut self) {
        self.shared
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .hide();
    }

    /// What the index holds along a unit-relative path, for a failure's report: each folder's
    /// key, where the tree places it, its newest header and its content's differences.
    pub fn describe(&self, io: &dyn Storage, unit: u32, names: &[Vec<u8>]) -> String {
        let Some(unit) = self.units.get(&unit) else {
            return "no such unit".into();
        };
        let tables = match unit.tables.read(io) {
            Ok(tables) => tables,
            Err(error) => return format!("the store does not read: {error:?}"),
        };
        let base = &tables.base;
        let mut out = format!("pair ({}, {}) end {}", unit.n, unit.k, unit.end);
        let mut at = unit.meta.root;
        for depth in 0..=names.len() {
            let ordinal = base.ordinal(at);
            let state = ordinal.map(|ordinal| unit.tree.state_of(ordinal));
            let record = tables.folders.get(&at).map(|folder| {
                (
                    String::from_utf8_lossy(folder.header.path).into_owned(),
                    folder.header.parent,
                    folder.header.stamp,
                    folder.at,
                    tables
                        .overlay(at)
                        .iter()
                        .map(|(name, change)| {
                            format!(
                                "{}={:?}",
                                String::from_utf8_lossy(name),
                                change.entry.as_ref().map(|entry| (entry.kib, entry.time))
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            });
            out.push_str(&format!(
                "\n    key {at}: base ordinal {ordinal:?} state {state:?} placed {:?} record {record:?}",
                unit.tree.placed.get(at)
            ));
            let Some(name) = names.get(depth) else {
                break;
            };
            let Some(entry) = tables.child(at, name) else {
                out.push_str(&format!("\n    no child {}", String::from_utf8_lossy(name)));
                break;
            };
            out.push_str(&format!(
                "\n    child {} {:?} kib {} time {} key {}",
                String::from_utf8_lossy(name),
                entry.kind,
                entry.kib,
                entry.time,
                entry.key
            ));
            if entry.key == 0 {
                break;
            }
            at = entry.key;
        }
        out
    }

    /// Bytes of each part, as the gates count them (design 6.2): the base files and the list by
    /// their allocated sizes, the writer's tables and the scan array by what their mapped files
    /// would allocate.
    pub fn parts(&self, io: &dyn EngineIo) -> Result<Parts, StoreError> {
        let mut parts = Parts::default();
        for unit in self.units.values() {
            if !unit.made {
                continue;
            }
            for file in build::files_of(unit.meta.id, unit.n) {
                parts.base += io.stored().allocated(&file).unwrap_or(0);
            }
            parts.list += io.stored().allocated(&unit.list()).unwrap_or(0);
            parts.tables += unit.tables.bytes(io.stored());
            parts.live += unit.tables.read(io.stored())?.live_bytes(&unit.tree);
            parts.changed += unit.tree.changed;
            parts.base_entries += u64::from(unit.tables.base.entries());
            parts.base_folders += u64::from(unit.tables.base.folders());
            parts.private += unit.tree.private_bytes();
            parts.folders_with_records += unit.tables.records() as u64;
        }
        parts.scan = self
            .shared
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .scan_bytes(io.stored());
        Ok(parts)
    }

    /// The entries the index answers from and the private bytes of its publish, from what it
    /// holds in memory: no file of the store is opened or read, so it costs the same at every
    /// wake however long the change tail grows. The equal fields of [`Index::parts`].
    pub fn tally(&self) -> Tally {
        let mut tally = Tally::default();
        for unit in self.units.values().filter(|unit| unit.made) {
            tally.entries += u64::from(unit.tables.base.entries()) + unit.tree.changed;
            tally.private += unit.tree.private_bytes();
        }
        tally
    }
}

/// [`Index::tally`]: the entries, base and changed, and the private bytes of the publish.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub entries: u64,
    pub private: u64,
}

/// The parts of the index's size (design 6.2), and the counts the rates are taken over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub base: u64,
    pub list: u64,
    pub tables: u64,
    pub scan: u64,
    /// The private bytes of the publish: folder state, dead bits, places of folders with
    /// records.
    pub private: u64,
    pub live: u64,
    pub changed: u64,
    pub base_entries: u64,
    pub base_folders: u64,
    pub folders_with_records: u64,
}

/// The `Header` a follower hands for a folder: its own word on where it is, with no stamp yet.
pub fn header(
    key: u64,
    parent: u64,
    name: &[u8],
    path: &[Vec<u8>],
    outcome: records::Outcome,
    case_sensitive: bool,
) -> Header {
    Header {
        key,
        parent,
        name: name.to_vec(),
        path: records::join_path(path),
        time: 0,
        hidden: false,
        outcome,
        case_sensitive,
        stamp: 0,
    }
}
