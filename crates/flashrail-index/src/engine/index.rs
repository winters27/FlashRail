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

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use flashrail_match::scope::{folded, within, Predicate};

use super::base::{self, Base, Mapping};
use super::build::{self, FolderContent, Live, Plan};
use super::publish::{Published, RootAt, Search, Shared, UnitView};
use super::records::{self, text, Commit, Entry, Header, Kind, ListHeader, Record, Repl, HEADER};
use super::scope::{in_force, StoredScope};
use super::storage::{self, Current, Deletes, Replace};
use super::tables::{Read, Tables};
use super::tree::{current_tree, kept_on_the_way, Tree, Work};
use crate::platform::{Cursor, EngineIo, MapId, Point, Storage, StoreError};

mod health;

pub(super) use health::guarded;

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
    /// Pending folders past which the unit is crawled now.
    pub pending: usize,
    /// A crawl's chunk ends at this many folders or this long after its first listing, whichever
    /// comes first.
    pub chunk_folders: u32,
    pub chunk_ms: u64,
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
        pending: 1_024,
        chunk_folders: 4_096,
        chunk_ms: 1_000,
    };
}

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
    /// The furthest byte an append has written in this process: what lies between `end` and it
    /// may be whole records of a failed one.
    ragged: u64,
}

impl Unit {
    fn list(&self) -> String {
        storage::list_name(self.meta.id, self.n, self.k)
    }

    fn commit(&self) -> Commit {
        Commit {
            cursor: self.cursor,
            stamps: self.counter,
            flags: 0,
            since: 0,
            pending: Vec::new(),
        }
    }
}

/// The index of every unit.
pub struct Index {
    bounds: Bounds,
    scope: Scope,
    predicate: Predicate,
    units: BTreeMap<u32, Unit>,
    shared: Rc<RefCell<Shared>>,
    deletes: Deletes,
    job: Option<Job>,
    /// A switch or a rewrite whose `CURRENT` a holder refused: retried at each batch.
    waiting: bool,
    /// A job step the store refused: retried at a wake that happens anyway.
    blocked: bool,
    blocked_by: Option<StoreError>,
    /// The new base a rebuild read back and checked, kept for its switch and every retry of it.
    built: Option<Arc<Base>>,
    /// The folders each unit still owes an `unlisted` marker for, by key: those at or below a
    /// removed exclusion when it went. Written at the scope change, else first in the unit's next
    /// append.
    owed: BTreeMap<u32, BTreeSet<u64>>,
    /// Units whose bytes did not decode, withdrawn at the next call.
    sick: BTreeSet<u32>,
    /// Units withdrawn that nobody was told of yet.
    withdrawn: Vec<u32>,
    generation: u64,
    /// Maps of pairs no longer published, unmapped and deleted once the search side lets go.
    retired: Vec<(Vec<Mapping>, Vec<String>)>,
    /// Rebuild tries made in this process: each try's scratch names carry its number.
    attempts: u32,
    pub replace: Replace,
    pub counts: Counts,
}

/// The base as the merge's tree reads it: each usable folder's content, without the entries of
/// folders placed somewhere else (design 6.1).
struct LiveTree<'a> {
    tables: &'a Tables,
    tree: &'a Tree,
}

impl Live for LiveTree<'_> {
    fn content(
        &mut self,
        io: &dyn Storage,
        key: u64,
    ) -> Result<Option<FolderContent>, StoreError> {
        Ok(self.usable(&self.tables.read(io)?, key))
    }
}

impl LiveTree<'_> {
    fn usable(&self, tables: &Read<'_>, key: u64) -> Option<FolderContent> {
        let base = &tables.base;
        if !self.tree.usable(base, key) {
            return None;
        }
        let header = tables.header(key)?;
        // On the way (behind a link, a placeholder or a chain, and no named root), its chains
        // and rule files alone (design 3.8).
        let chains_only = self.tree.chains_only(key);
        let entries = tables
            .content(key)?
            .into_iter()
            .filter(|entry| !chains_only || kept_on_the_way(entry.kind))
            .filter(|entry| {
                !entry.kind.placed()
                    || self
                        .tree
                        .place_of(base, entry.key)
                        .is_none_or(|(parent, name)| parent == key && name == entry.name)
            })
            .collect();
        Some(FolderContent {
            outcome: header.outcome,
            case_sensitive: header.case_sensitive,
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
    let was = was.read(io)?;
    fresh.carry_stamps(was.stamps.iter(), |key| keep(&view, key));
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

fn written_roots(scope: &Scope) -> Vec<String> {
    scope.roots.clone()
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
        io.storage().lock(owner)?;
        let mut index = Index {
            bounds,
            predicate: Predicate::new(&scope.roots, &scope.excluded),
            scope,
            units: BTreeMap::new(),
            shared: Rc::new(RefCell::new(Shared::default())),
            deletes: Deletes::default(),
            job: None,
            waiting: false,
            blocked: false,
            blocked_by: None,
            built: None,
            owed: BTreeMap::new(),
            sick: BTreeSet::new(),
            withdrawn: Vec::new(),
            generation: 0,
            retired: Vec::new(),
            attempts: 0,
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
        let stored: HashSet<u32> = files.iter().filter_map(|file| storage::unit_of(file)).collect();
        let mut currents = Vec::new();
        for id in stored {
            let Some(current) = storage::read_current(io.stored(), id) else {
                continue;
            };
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
                });
            // The replay and one derivation decode every structure the tree walks: a pair that
            // makes them panic is withdrawn as a corrupt one is (its files deleted below), and
            // the unit starts again empty.
            let root = meta.root;
            type Whole = (Tables, u64, Commit, StoredScope);
            let base = Arc::new(base);
            let store = io.stored();
            let decode = || -> Result<Option<Whole>, StoreError> {
                let view = base.view(store)?;
                let mut tables = Tables::new(id, base.clone(), header.floor);
                let (records, end) = records::replay(&bytes);
                let mut last = header.last.clone();
                let mut stored: Option<StoredScope> = None;
                for (at, record) in &records {
                    match record {
                        Record::Repl(repl) => {
                            if !tables.replay(&view, &bytes, repl, *at) {
                                return Ok(None);
                            }
                        }
                        Record::Scope(scope) => stored = Some(scope.clone()),
                        Record::Commit(commit) => last = commit.clone(),
                    }
                }
                // A list whose scope is not known, with no `SCOPE` before its last `COMMIT`, is
                // withdrawn as a corrupt one is.
                let Some(stored) = stored else {
                    return Ok(None);
                };
                {
                    let Some(read) = tables.over(view, &bytes) else {
                        return Ok(None);
                    };
                    let mut work = Work::default();
                    let _ = current_tree(&read, root, &[], &mut work);
                }
                Ok(Some((tables, end, last, stored)))
            };
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode));
            let (tables, end, last, stored) = match decoded {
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
                    tree: Arc::new(Tree::default()),
                    list_mapped: 0,
                    scope_len: stored.encode().len() as u64,
                    stored: Some(stored),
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
                        ragged: 0,
                    },
                );
            }
        }
        index.publish(io)
    }

    pub fn search(&self) -> Search {
        Search {
            shared: self.shared.clone(),
        }
    }

    pub fn shared(&self) -> Rc<RefCell<Shared>> {
        self.shared.clone()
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
        self.blocked.then_some(self.blocked_by.unwrap_or(StoreError::Refused))
    }

    /// Whether no job is mid-way and no switch waits (D227's quiet, the index's half).
    pub fn settled(&self) -> bool {
        self.job.is_none() && !self.waiting
    }

    /// Whether a job can take its next step now: it asks for a wake. A step the store refused
    /// and a switch waiting for a holder wait for a wake that happens anyway.
    pub fn wants_a_step(&self) -> bool {
        self.job.is_some() && !self.waiting && !self.blocked
    }

    /// Derivation's word: units arriving, going, or new.
    pub fn set_units(&mut self, io: &mut dyn EngineIo, metas: Vec<UnitMeta>) -> Result<(), StoreError> {
        self.heal(io)?;
        let mut changed = false;
        for meta in metas {
            match self.units.get_mut(&meta.id) {
                Some(unit) => {
                    if unit.meta != meta {
                        unit.meta = meta;
                        changed = true;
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
                            ragged: 0,
                        },
                    );
                    changed = true;
                }
            }
        }
        // A unit gone leaves the search set at once: membership is not a list write (8).
        if changed {
            self.publish(io)?;
        }
        Ok(())
    }

    /// The core's new settings: the predicate the next listings are judged by, and the roots
    /// rows are spelled from (published at once).
    pub fn set_scope(&mut self, io: &mut dyn EngineIo, scope: Scope) -> Result<(), StoreError> {
        self.heal(io)?;
        if scope == self.scope {
            return Ok(());
        }
        let opened: Vec<String> = self
            .scope
            .excluded
            .iter()
            .filter(|old| !scope.excluded.contains(old))
            .map(|old| folded(old))
            .collect();
        self.predicate = Predicate::new(&scope.roots, &scope.excluded);
        self.scope = scope;
        if !opened.is_empty() {
            // The folders owed are those at or below a removed exclusion now, by key: one
            // renamed out of it later is still owed, and its listing is written whole.
            let ids: Vec<u32> = self.units.keys().copied().collect();
            for id in ids {
                let held = guarded(|| self.held_below(io.stored(), id, &opened))?;
                let Some(keys) = held else {
                    self.sick.insert(id);
                    continue;
                };
                if !keys.is_empty() {
                    self.owed.entry(id).or_default().extend(keys);
                }
            }
            // A refused write leaves them owed: they go first in the unit's next append.
            if let Err(StoreError::Stopped) = self.mark_owed(io) {
                return Err(StoreError::Stopped);
            }
        }
        self.publish(io)
    }

    /// A removed (or narrowed) exclusion marks owed every folder the store holds at or below it
    /// (revision 6 3.8): a header-only `unlisted` marker at its base place, or, for a folder only
    /// records hold, an `unlisted` record with no content. When a listing names it again it is
    /// unlisted, with no usable content, until its own listing comes, so nothing it held from
    /// before the exclusion answers (design 4.2). A unit's markers leave `owed` once appended;
    /// one the store refuses here goes with the unit's next append (`unit_batch`).
    fn mark_owed(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        let ids: Vec<u32> = self.owed.keys().copied().collect();
        for id in ids {
            let Some(repls) = guarded(|| self.owed_markers(io.stored(), id))? else {
                self.sick.insert(id);
                continue;
            };
            if !repls.is_empty() {
                self.append(io, id, &repls, None)?;
            }
            self.owed.remove(&id);
        }
        Ok(())
    }

    /// The folders a unit's store holds at or below any of `opened` (folded paths), by the paths
    /// it holds for them now, the unit's root aside.
    fn held_below(
        &self,
        io: &dyn Storage,
        id: u32,
        opened: &[String],
    ) -> Result<Vec<u64>, StoreError> {
        let Some(unit) = self.units.get(&id) else {
            return Ok(Vec::new());
        };
        if !unit.made {
            return Ok(Vec::new());
        }
        let tables = unit.tables.read(io)?;
        let base = &tables.base;
        let mut keys: Vec<u64> = (0..base.folders()).map(|ordinal| base.folder_key(ordinal)).collect();
        keys.extend(tables.folders.keys());
        keys.sort_unstable();
        keys.dedup();
        Ok(keys
            .into_iter()
            .filter(|key| *key != unit.meta.root)
            .filter(|key| {
                tables.header(*key).is_some_and(|header| {
                    let here = folded(&format!(
                        "{}\\{}",
                        unit.meta.mount,
                        String::from_utf8_lossy(&header.path)
                    ));
                    opened.iter().any(|open| within(&here, open))
                })
            })
            .collect())
    }

    /// The markers a unit owes for its removed exclusions, each stamped now: a header-only
    /// `unlisted` marker at its base place for a base folder, an `unlisted` record with no
    /// content for a folder only records hold.
    fn owed_markers(&mut self, io: &dyn Storage, id: u32) -> Result<Vec<Repl>, StoreError> {
        let Some(keys) = self.owed.get(&id).cloned() else {
            return Ok(Vec::new());
        };
        let owed: Vec<(Header, Option<u32>)> = {
            let Some(unit) = self.units.get(&id) else {
                return Ok(Vec::new());
            };
            let tables = unit.tables.read(io)?;
            let base = &tables.base;
            keys.iter()
                .filter_map(|key| match base.ordinal(*key) {
                    Some(ordinal) => Some((
                        tables.base_header(ordinal),
                        Some(base.child_count(ordinal) as u32),
                    )),
                    None => tables.folders.get(key).map(|folder| (folder.header.owned(), None)),
                })
                .collect()
        };
        if owed.is_empty() {
            return Ok(Vec::new());
        }
        let stamp = self.take_stamp(id);
        Ok(owed
            .into_iter()
            .map(|(mut header, total)| {
                header.outcome = records::Outcome::Unlisted;
                header.stamp = stamp;
                Repl {
                    header,
                    // A folder only records hold keeps no content.
                    whole: total.is_none(),
                    changed: Vec::new(),
                    removed: Vec::new(),
                    total: total.unwrap_or(0),
                    dates: Vec::new(),
                }
            })
            .collect())
    }

    /// Whether a unit still owes a marker for this folder.
    fn owes(&self, id: u32, key: u64) -> bool {
        self.owed.get(&id).is_some_and(|keys| keys.contains(&key))
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// A listing's children as its content keeps them: a folder child the scope excludes is
    /// left out, or kept as a chain when a named root lies below it (design 3.8, 8). A folder
    /// whose own path the scope excludes (a chain on a named root's path) keeps only its folder
    /// children on the way to a named root, a named root itself included, as chains, and its
    /// rule files: nothing else of it answers.
    fn judged(&self, unit: &UnitMeta, header: &Header, entries: &[Entry]) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::with_capacity(entries.len());
        let mut path = vec![unit.mount.clone()];
        for name in header.names() {
            path.push(String::from_utf8_lossy(&name).into_owned());
        }
        let roots: Vec<String> = self.scope.roots.iter().map(|root| folded(root)).collect();
        let excluded_here = self
            .predicate
            .excludes_components(path.iter().map(String::as_str));
        for entry in entries {
            if out.last().is_some_and(|last: &Entry| last.name == entry.name) {
                continue;
            }
            let mut entry = entry.clone();
            if entry.kind == Kind::Link {
                // A link is an entry, not a folder: an exclusion of its own path leaves it, and
                // in an excluded folder it is left out, unless a named root lies below it, when
                // it is the chain to that root.
                if excluded_here {
                    let name = String::from_utf8_lossy(&entry.name).into_owned();
                    let mut whole = path.join("\\");
                    whole.push('\\');
                    whole.push_str(&name);
                    let here = folded(&whole);
                    if roots.iter().any(|root| within(root, &here) && root != &here) {
                        entry.kind = Kind::Chain;
                    } else {
                        continue;
                    }
                }
            } else if matches!(entry.kind, Kind::Folder | Kind::Partial | Kind::Chain) {
                let name = String::from_utf8_lossy(&entry.name).into_owned();
                let excluded = self.predicate.excludes_components(
                    path.iter()
                        .map(String::as_str)
                        .chain(std::iter::once(name.as_str())),
                );
                if excluded || excluded_here {
                    let mut whole = path.join("\\");
                    whole.push('\\');
                    whole.push_str(&name);
                    let here = folded(&whole);
                    let on_the_way = roots
                        .iter()
                        .any(|root| within(root, &here) && (excluded_here || root != &here));
                    if on_the_way {
                        entry.kind = Kind::Chain;
                    } else {
                        continue;
                    }
                }
            } else if excluded_here && entry.kind != Kind::Rule {
                continue;
            }
            out.push(entry);
        }
        out
    }

    /// The scope a unit's next record is appended under, as its `SCOPE` says it.
    fn scope_of(&self, id: u32) -> StoredScope {
        let mounts: Vec<(u32, &str)> = self
            .units
            .values()
            .map(|unit| (unit.meta.id, unit.meta.mount.as_str()))
            .collect();
        in_force(&self.scope, &mounts, id, self.units[&id].stored.as_ref())
    }

    /// Makes a unit's folder: its first base (its root alone), a list of its `SCOPE` alone, and
    /// `CURRENT`.
    fn make(&mut self, io: &mut dyn EngineIo, id: u32) -> Result<(), StoreError> {
        if self.units[&id].made {
            return Ok(());
        }
        let scope = self.scope_of(id);
        let unit = &self.units[&id];
        let (root, commit, n) = (unit.meta.root, unit.commit(), unit.n);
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
        storage::install(
            io.storage(),
            Current {
                unit: id,
                base: n,
                list: 0,
                absent_since: 0,
            },
            Replace::Handle,
        )?;
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.made = true;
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
        self.heal(io)?;
        let mut changed = false;
        let mut failure = None;
        for batch in batches {
            match self.unit_batch(io, batch) {
                Ok(appended) => changed |= appended,
                Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if changed {
            self.publish(io)?;
        }
        self.after_batch(io)?;
        match failure {
            Some(error) => {
                // A store that refused the batch refuses the job's writes too: its next step
                // waits for a wake that happens anyway, as the batch does.
                if self.job.is_some() {
                    self.blocked = true;
                    self.blocked_by = Some(error);
                }
                Err(error)
            }
            None => Ok(changed),
        }
    }

    fn unit_batch(&mut self, io: &mut dyn EngineIo, batch: UnitBatch) -> Result<bool, StoreError> {
        let id = batch.unit;
        if !self.units.contains_key(&id) {
            return Ok(false);
        }
        let meta = self.units[&id].meta.clone();
        // Markers a removed exclusion still owes go first in this unit's next append, stamped
        // before its listings.
        let Some(markers) = guarded(|| self.owed_markers(io.stored(), id))? else {
            return self.withdraw(io, id);
        };
        let mut repls: Vec<Repl> = Vec::new();
        let mut stamped: Vec<(u64, u64)> = Vec::new();
        for mut listed in batch.listings {
            if listed.header.stamp == 0 {
                listed.header.stamp = self.take_stamp(id);
            }
            let entries = self.judged(&meta, &listed.header, &listed.entries);
            let owes = self.owes(id, listed.header.key);
            let unit = &self.units[&id];
            let mut steps = 0;
            let prepared = guarded(|| {
                let tables = unit.tables.read(io.stored())?;
                let newer = listed.header.stamp > tables.content_stamp(listed.header.key);
                let repl = if owes && (newer || !tables.known(listed.header.key)) {
                    // A folder its marker will make unlisted is written whole, equal or not, so
                    // the marker never outlives its own listing.
                    steps += entries.len() as u64;
                    Some(Repl {
                        total: entries.len() as u32,
                        header: listed.header.clone(),
                        whole: true,
                        changed: entries,
                        removed: Vec::new(),
                        dates: Vec::new(),
                    })
                } else {
                    tables.prepare(&listed.header, &entries, &mut steps)
                };
                Ok((repl, newer))
            })?;
            let Some((repl, newer)) = prepared else {
                return self.withdraw(io, id);
            };
            self.counts.merge_steps += steps;
            match repl {
                Some(repl) => repls.push(repl),
                None if newer => stamped.push((listed.header.key, listed.header.stamp)),
                None => {}
            }
        }
        // Equal listings move only their folders' content stamps (kept in the known set).
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.tables.stamp(io.storage(), &stamped)?;
        if repls.is_empty() {
            if let Some(cursor) = batch.cursor {
                // Nothing to append: the cursor is committed with the next batch that appends.
                let _ = cursor;
            }
            return Ok(false);
        }
        let all: Vec<Repl> = markers.into_iter().chain(repls).collect();
        self.append(io, id, &all, batch.cursor)?;
        self.owed.remove(&id);
        Ok(true)
    }

    /// Appends `repls` to a unit's list, an owed `SCOPE` first, then one `COMMIT` carrying
    /// `cursor` (else the unit's last) and one flush, and applies them to its tables (design
    /// 4.1). The tables' room and the list's mapping are there before anything is written.
    fn append(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        repls: &[Repl],
        cursor: Option<Cursor>,
    ) -> Result<(), StoreError> {
        self.make(io, id)?;
        let scope = self.scope_of(id);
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
        let mut commit = Commit {
            cursor,
            stamps: unit.counter,
            flags: 0,
            since: 0,
            pending: Vec::new(),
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
        if owed {
            unit.scope_len = opening.len() as u64;
            unit.stored = Some(scope);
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
        match unit.tables.apply(io.storage(), &placed) {
            Ok(()) => Ok(()),
            Err(StoreError::Stopped) => Err(StoreError::Stopped),
            Err(_) => match guarded(|| self.reload(io, id)) {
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
            let list = was.list.get(..unit.end as usize).ok_or(StoreError::Missing)?;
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
            self.job = self.due(io.stored())?;
        }
        Ok(())
    }

    /// The job the bounds make due, if any (design 4.1).
    fn due(&mut self, io: &dyn Storage) -> Result<Option<Job>, StoreError> {
        for (id, unit) in &self.units {
            if !unit.made {
                continue;
            }
            let changed = unit.tree.changed;
            let dead = unit.tree.dead_count;
            // A unit's first base: its list holds entries and its base none (S6b).
            let first = unit.tables.base.entries() == 0 && changed > 0;
            if first || changed >= self.bounds.cap || dead >= self.bounds.dead {
                return Ok(Some(Job::Rebuild {
                    unit: *id,
                    step: 0,
                    snapshot: 0,
                    floor: 0,
                }));
            }
            let read = guarded(|| Ok(unit.tables.read(io)?.live_bytes(&unit.tree)))?;
            let Some(live) = read else {
                self.sick.insert(*id);
                continue;
            };
            let superseded = (unit.end - HEADER as u64 - unit.scope_len).saturating_sub(live);
            if superseded >= self.bounds.rewrite_floor.max(live) {
                return Ok(Some(Job::Rewrite { unit: *id, step: 0 }));
            }
        }
        Ok(None)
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

    /// Memory went Critical: a rebuild not yet at its switch is abandoned, its files deleted;
    /// it stays due (design 6.1).
    pub fn abandon(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        if let Some(Job::Rebuild { unit, step, .. }) = self.job.clone() {
            if step < 3 && !self.waiting {
                let n = self.units[&unit].n + 1;
                for file in build::files_of(unit, n) {
                    self.deletes.add(file);
                }
                self.deletes.add(storage::list_name(unit, n, 0));
                self.let_job_go(io)?;
                self.deletes.retry(io.storage())?;
            }
        }
        Ok(())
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
        self.blocked = false;
        self.retire(io)?;
        self.deletes.retry(io.storage())?;
        if self.waiting {
            self.waiting = false;
            self.step_job(io)?;
        }
        Ok(())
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

    fn step_rebuild(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        step: u32,
        snapshot: u64,
        floor: u64,
    ) -> Result<(), StoreError> {
        match step {
            0 => {
                // The merge: the tree at L, written as the new base.
                self.deletes.retry(io.storage())?;
                self.attempts += 1;
                let roots = self.root_keys(io.stored(), id)?;
                // The new base's floor is a stamp of its own: every listing stamped before the
                // snapshot is below it and every one after above it, so a listing taken next is
                // newer than the base even when none came between this step and the switch.
                let floor = self.take_stamp(id);
                let digest = self.scope_of(id).scope.digest();
                let unit = &self.units[&id];
                let n = unit.n + 1;
                let snapshot = unit.end;
                self.deletes.forgive(&build::files_of(id, n));
                let plan = Plan {
                    unit: id,
                    n,
                    root: unit.meta.root,
                    roots,
                    demote_system: !self.scope.drop_system,
                    noise_version: self.scope.noise_version,
                    defaults_version: self.scope.defaults_version,
                    digest,
                    run_bytes: self.bounds.run_bytes,
                    attempt: self.attempts,
                    mem_check_bytes: self.bounds.mem_check_bytes,
                };
                let mut live = LiveTree {
                    tables: &unit.tables,
                    tree: &unit.tree,
                };
                build::build(io.storage(), &plan, &mut live)?;
                self.counts.rebuilds += 1;
                self.job = Some(Job::Rebuild {
                    unit: id,
                    step: 1,
                    snapshot,
                    floor,
                });
                io.reach(Point::InsideRebuild(0));
            }
            1 => {
                let n = self.units[&id].n + 1;
                build::flush(io.storage(), id, n)?;
                self.job = Some(Job::Rebuild {
                    unit: id,
                    step: 2,
                    snapshot,
                    floor,
                });
                io.reach(Point::InsideRebuild(1));
            }
            2 => {
                let n = self.units[&id].n + 1;
                // The new base's first open: every file's CRC checked, once; the switch and each
                // of its retries take this base as opened here.
                let opened = {
                    let (store, faults) = io.storage_and_faults();
                    Base::open_mapped(store, faults, id, n, true)?
                };
                let Some(base) = opened else {
                    // A base that does not read back is withdrawn; the rebuild stays due.
                    for file in build::files_of(id, n) {
                        self.deletes.add(file);
                    }
                    self.job = None;
                    return Ok(());
                };
                self.counts.crc_bytes += base.checked;
                self.built = Some(Arc::new(base));
                self.job = Some(Job::Rebuild {
                    unit: id,
                    step: 3,
                    snapshot,
                    floor,
                });
                io.reach(Point::InsideRebuild(2));
            }
            _ => self.switch(io, id, snapshot, floor)?,
        }
        Ok(())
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
        self.counts.switch_tries += 1;
        let n = self.units[&id].n + 1;
        let Some(new_base) = self.built.clone() else {
            self.job = None;
            return Ok(());
        };
        let unit = &self.units[&id];
        let mut fresh = Tables::new(id, new_base.clone(), floor);
        let derived = guarded(|| {
        let mut tail: Vec<Repl> = Vec::new();
        let was = unit.tables.read(io.stored())?;
        let new = fresh.read(io.stored())?;
        let mut keys: Vec<u64> = was.folders.keys().collect();
        keys.sort_unstable();
        for key in keys {
            let Some(folder) = was.folders.get(&key) else {
                continue;
            };
            // Records written after L.
            if folder.at < snapshot {
                continue;
            }
            if !unit.tree.reaches(&was.base, key) {
                // A folder the new base holds that the tree no longer reaches keeps an
                // `unlisted` marker at its base place there, so wherever a listing names it
                // next it is unlisted (4.2, 6.1); one the new base does not hold is left out.
                if let Some(ordinal) = new.base.ordinal(key) {
                    let mut header = new.base_header(ordinal);
                    header.outcome = records::Outcome::Unlisted;
                    header.stamp = folder.header.stamp;
                    tail.push(Repl {
                        header,
                        whole: false,
                        changed: Vec::new(),
                        removed: Vec::new(),
                        total: new.base.child_count(ordinal) as u32,
                        dates: Vec::new(),
                    });
                }
                continue;
            }
            let now = was.content(key).unwrap_or_default();
            let mut steps = 0;
            let (whole, changed, removed) = match new.content(key) {
                Some(old) => {
                    let (changed, removed) = records::difference(old.iter(), &now, &mut steps);
                    (false, changed, removed)
                }
                None => (true, now.clone(), Vec::new()),
            };
            tail.push(Repl {
                header: folder.header.owned(),
                whole,
                changed,
                removed,
                total: now.len() as u32,
                dates: Vec::new(),
            });
        }
        Ok(tail)
        })?;
        let Some(tail) = derived else {
            return self.withdraw(io, id);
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
        let scope = self.scope_of(id);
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
        io.reach(Point::InsideSwitch(0));
        match storage::install(
            io.storage(),
            Current {
                unit: id,
                base: n,
                list: 0,
                absent_since: 0,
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
        unit.stored = Some(scope);
        unit.ragged = 0;
        let mut gone = build::files_of(id, old.0);
        gone.push(storage::list_name(id, old.0, old.1));
        self.job = None;
        self.waiting = false;
        self.built = None;
        self.publish_retiring(io, old_maps, gone)?;
        old_tables.close(io.storage())?;
        let unit = self.units.get_mut(&id).expect("a known unit");
        unit.tables.settle(io.storage())?;
        io.reach(Point::InsideSwitch(2));
        self.shared.borrow_mut().shrink(io.storage())?;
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

    fn step_rewrite(&mut self, io: &mut dyn EngineIo, id: u32, step: u32) -> Result<(), StoreError> {
        let scope = self.scope_of(id);
        let unit = &self.units[&id];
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
                .filter_map(|key| tables.kept(&unit.tree, *key))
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
                let n = self.units[&id].n;
                match storage::install(
                    io.storage(),
                    Current {
                        unit: id,
                        base: n,
                        list: k,
                        absent_since: 0,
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
                unit.stored = Some(scope);
                unit.ragged = 0;
                let n = unit.n;
                self.job = None;
                self.waiting = false;
                let gone = vec![storage::list_name(id, n, old)];
                self.publish_retiring(io, old_maps, gone)?;
                old_tables.close(io.storage())?;
                let unit = self.units.get_mut(&id).expect("a known unit");
                unit.tables.settle(io.storage())?;
                io.reach(Point::InsideRewrite(2));
                self.shared.borrow_mut().shrink(io.storage())?;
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
        if self.shared.borrow().pending.is_some() {
            return Ok(());
        }
        let used: HashSet<MapId> = self
            .shared
            .borrow()
            .mapped
            .iter()
            .flat_map(|value| value.units.iter().flat_map(|unit| unit.maps.clone()))
            .collect();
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

    /// The keys of the folders that are named roots in a unit.
    fn root_keys(&self, io: &dyn Storage, id: u32) -> Result<HashSet<u64>, StoreError> {
        let Ok(roots) = self.locate_roots(io)? else {
            return Err(StoreError::Missing);
        };
        Ok(roots
            .into_iter()
            .filter(|root| root.unit == id)
            .map(|root| root.key)
            .collect())
    }

    /// Each named root's folder (design 3.8): its unit by the longest mount path, then each name
    /// looked up in the placed folder's content as that folder compares names (exactly in a
    /// case-sensitive one). A root that is not a placed folder with usable content, or whose
    /// listing was refused, answers nothing.
    /// Each unit's named roots, as their names below the unit's root: a root's unit is the one
    /// whose mount is the deepest that starts its path, as `locate_roots` finds it.
    fn named_paths(&self) -> HashMap<u32, Vec<Vec<String>>> {
        let mut out: HashMap<u32, Vec<Vec<String>>> = HashMap::new();
        for written in written_roots(&self.scope) {
            let text_path = written.replace('/', "\\");
            let parts: Vec<&str> = text_path.split('\\').filter(|part| !part.is_empty()).collect();
            let mut best: Option<(u32, usize)> = None;
            for unit in self.units.values() {
                let mount: Vec<&str> = unit
                    .meta
                    .mount
                    .split(['\\', '/'])
                    .filter(|part| !part.is_empty())
                    .collect();
                if mount.len() <= parts.len()
                    && mount
                        .iter()
                        .zip(&parts)
                        .all(|(one, two)| folded(one) == folded(two))
                    && best.is_none_or(|(_, deepest)| mount.len() > deepest)
                    && !mount.is_empty()
                {
                    best = Some((unit.meta.id, mount.len()));
                }
            }
            if let Some((unit, skip)) = best {
                out.entry(unit)
                    .or_default()
                    .push(parts[skip..].iter().map(|part| part.to_string()).collect());
            }
        }
        out
    }

    /// Every named root's folder, or the unit whose bytes did not decode on the way to one.
    fn locate_roots(&self, io: &dyn Storage) -> Result<Result<Vec<RootAt>, u32>, StoreError> {
        let mut out = Vec::new();
        for written in written_roots(&self.scope) {
            let text_path = written.replace('/', "\\");
            let parts: Vec<&str> = text_path.split('\\').filter(|part| !part.is_empty()).collect();
            let mut best: Option<(&Unit, usize)> = None;
            for unit in self.units.values() {
                let mount: Vec<&str> = unit
                    .meta
                    .mount
                    .split(['\\', '/'])
                    .filter(|part| !part.is_empty())
                    .collect();
                if mount.len() <= parts.len()
                    && mount
                        .iter()
                        .zip(&parts)
                        .all(|(one, two)| folded(one) == folded(two))
                    && best.is_none_or(|(_, deepest)| mount.len() > deepest)
                    && !mount.is_empty()
                {
                    best = Some((unit, mount.len()));
                }
            }
            let Some((unit, skip)) = best else {
                continue;
            };
            match guarded(|| Self::root_key(io, unit, &parts[skip..]))? {
                Some(Some(key)) => out.push(RootAt {
                    unit: unit.meta.id,
                    key,
                    written,
                }),
                Some(None) => {}
                None => return Ok(Err(unit.meta.id)),
            }
        }
        Ok(Ok(out))
    }

    /// The folder a named root is, by its names below the unit's root, when it is one that
    /// answers.
    fn root_key(io: &dyn Storage, unit: &Unit, parts: &[&str]) -> Result<Option<u64>, StoreError> {
            let tables = unit.tables.read(io)?;
            let tree = &unit.tree;
            let base = &tables.base;
            let mut at = unit.meta.root;
            let mut ok = true;
            let mut last_kind = Kind::Folder;
            for part in parts {
                let case = tables.header(at).is_some_and(|header| header.case_sensitive);
                let Some(content) = tables.content(at) else {
                    ok = false;
                    break;
                };
                let want = folded(part);
                let found = content.iter().find(|entry| {
                    entry.kind.placed()
                        && text(&entry.name).is_some_and(|name| {
                            if case {
                                name == *part
                            } else {
                                folded(name) == want
                            }
                        })
                        && tree
                            .place_of(base, entry.key)
                            .is_some_and(|(parent, name)| parent == at && name == entry.name)
                });
                match found {
                    Some(entry) => {
                        at = entry.key;
                        last_kind = entry.kind;
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            // A root that is a link or a placeholder is never entered (revision 6 3.8).
            if !ok || !matches!(last_kind, Kind::Folder | Kind::Chain) || !tree.usable(base, at) {
                return Ok(None);
            }
            if tables
                .header(at)
                .is_some_and(|header| header.outcome != records::Outcome::Listed)
            {
                return Ok(None);
            }
            Ok(Some(at))
    }

    /// Derives every unit's current tree and hands the search side a value naming each pair,
    /// mapped first (design 4.2).
    fn publish(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        let mut units = Vec::new();
        // A unit whose bytes do not decode is withdrawn, and the rest is worked out again.
        let (next, roots) = loop {
            let named = self.named_paths();
            let mut next = self.shared.borrow().scan.begin();
            let mut sick = None;
            for unit in self.units.values_mut() {
                let mut work = Work::default();
                let paths = named.get(&unit.meta.id).map_or(&[][..], Vec::as_slice);
                let derived = guarded(|| {
                    let tables = unit.tables.read(io.stored())?;
                    let (tree, changes) = current_tree(&tables, unit.meta.root, paths, &mut work);
                    let pair = (unit.n, unit.k);
                    self.shared.borrow().scan.unit(
                        io.stored(),
                        &mut next,
                        unit.meta.id,
                        pair,
                        &tables,
                        &tree,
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
            if sick.is_none() {
                match self.locate_roots(io.stored())? {
                    Ok(roots) => break (next, roots),
                    Err(id) => sick = Some(id),
                }
            }
            if let Some(id) = sick {
                self.quarantine(io, id)?;
            }
        };
        for unit in self.units.values_mut() {
            let mut maps: Vec<MapId> = unit
                .tables
                .base
                .maps()
                .into_iter()
                .map(|(map, _)| map)
                .collect();
            maps.extend(unit.tables.list.map(|(map, _)| map));
            units.push(UnitView {
                unit: unit.meta.id,
                n: unit.n,
                k: unit.k,
                present: unit.meta.present,
                base: unit.tables.base.clone(),
                tree: unit.tree.clone(),
                maps,
                list: unit.tables.list.map(|(map, _)| map),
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
            let mut shared = self.shared.borrow_mut();
            shared.pending = Some(value);
            shared.next = Some(next);
        }
        io.reach(Point::PublishThenMap);
        self.shared.borrow_mut().adopt(io.storage())
    }

    /// The launcher hid: the answers it kept go.
    pub fn hide(&mut self) {
        self.shared.borrow_mut().hide();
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
        parts.scan = self.shared.borrow().scan_bytes(io.stored());
        Ok(parts)
    }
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
