//! The follower (SECTION-SCOPE 3; SECTION-F12B 4.1, re-cut): what each wake reads, judges, lists
//! and appends for every unit, and when the index asks to be woken.
//!
//! - **Records first.** Each present unit's change source gives up to `RECORD_BUDGET` records a
//!   wake. Each is judged by 3.4's climb before anything is opened (`Look::keeps`; a watch record
//!   by its path, `Look::walk`), and what is kept is listed in the same wake, whole, so the batch
//!   that lands with those listings carries the cursor past the records.
//! - **What is owed** (`Tree.owed`) is asked after every publish, once a stretch: a blind or
//!   nowhere folder by a deep listing, a `look` by a listing of it alone. A key below a folder a
//!   queue holds is left to that listing, unmarked, unless it is on a root's way; a unit listed
//!   whole asks nothing until its crawl ends.
//! - **The pending set** holds the folders that answered busy or failing: tried again on wakes
//!   that happen anyway, once a summon, kept with their `deep` bit in each `COMMIT`. What the
//!   last publish leaves Shut leaves it, but a folder the tree owes and a placeholder whose row
//!   shows stay, whatever their pointer's place says.
//! - **A batch that appends no `REPL`** writes a `COMMIT` alone only when the crawl flag or the
//!   pending set changed, or the launcher is hidden and the journal ran `HIDDEN_CURSOR_ADVANCE`
//!   past the durable cursor (STORAGE-M11).
//! - **One timer** for every unit: at the end of each call, the earliest of the index's ask
//!   (`Index::next_wake`) and a withdrawn unit's held re-crawl, else none.
//! - `Index::set_deep` is told after every change of a unit's queues (D323).
//! - **Rule inputs no listing sees** (C5a.9 findings 2 and 3): the folders a repository's exclude
//!   is read through, learned by probe as the crawl meets the repository, and the folders the
//!   global inputs lie in, learned at open. A record there reads them again, and so does a gap,
//!   whose lost records may have been there: a repository whose exclude reads otherwise is
//!   listed deep, and global inputs that read otherwise crawl every unit whole (R7 5.3). A
//!   repository read at a unit's start lists deep at its first record whatever it reads: its
//!   exclude may have changed before the stop. A probe that answers busy, refused or failed
//!   keeps the key learned before; a folder never learned is probed again at each wake that
//!   happens anyway, and its input read again once it opens (D334).
//! - **Refused folders** are asked once at each start of a unit (R7 5.1, K21).
//! - **A rule change's deep listing** keeps its folder as a pending deep key in every `COMMIT`
//!   until the unit's deep queue empties, and goes on after a stop (D329).
//! - **The switches** (D332): a flip crawls every present unit whole, and a unit away when it
//!   returns; each unit's `SCOPE` keeps the switches it was last crawled whole under, so a flip a
//!   stop cut short is crawled at the next open. With the rules off nothing reads a rule file or
//!   follows a repository or a global input.
//! - **The global excludes' fingerprint** (D334): each unit's `SCOPE` keeps the one it was last
//!   crawled whole under, so global inputs changed before a stop crawl the unit at the next
//!   open; their change is read before the wake's batch, which keeps the crawl flag it starts.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use flashrail_match::rules::Env;
use ignore::gitignore::Gitignore;

use super::crawl::{
    exclude_read, step_chunk, ChunkOutcome, CrawlState, Filters, GlobalRead, OnDisk, RuleCache,
    Site,
};
use super::index::{guarded, BatchOutcome, Bounds, Index, Kept, Scope, UnitBatch, UnitMeta};
use super::pending::PendingSet;
use super::publish::Search;
use super::records::{self, Entry, Kind, Outcome, COMMIT_CRAWL};
use super::retry::REBUILD_BACKOFF_MS;
use super::scope::{start, step, Context, Role, StoredScope};
use super::tables::Read;
use super::tree::{same_name, Debt, Tree};
use crate::platform::{
    Arm, Change, ChangeSource, Changed, Cursor, EngineIo, Lister, Point, Probed, Reasons,
    SourceKind, Storage, StoreError, Target, UnitId, UnitInfo, Volumes,
};

/// Records read from a unit's change source in one wake.
pub const RECORD_BUDGET: usize = 256;

/// How far the journal may run past the durable cursor, the launcher hidden, before a `COMMIT`
/// with no `REPL` carries it (STORAGE-M11).
pub const HIDDEN_CURSOR_ADVANCE: u64 = 1 << 20;

/// Folders a climb passes at most: a longer pointer chain is a cycle.
const CLIMB_LIMIT: usize = 4096;

/// What a wake did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Woke {
    /// Nothing waits now.
    Idle,
    /// It worked, or work waits now: the caller wakes it again.
    Worked,
    /// The process stopped.
    Died,
}

/// The platform the follower runs over.
pub trait Platform: EngineIo + Volumes + Lister + ChangeSource {}
impl<T: EngineIo + Volumes + Lister + ChangeSource> Platform for T {}

/// What the follower filters by besides the scope (SECTION-SCOPE 3.2): the noise names and the
/// person's switches (D332), and where the global excludes are found.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub filters: Filters,
    pub env: Env,
    /// The folder the global excludes are rooted at.
    pub cwd: PathBuf,
}

/// One unit's follower.
struct Follow {
    info: UnitInfo,
    crawl: CrawlState,
    cache: RuleCache,
    pending: PendingSet,
    /// The owed keys asked in their stretch of being owed, with the debt kind asked
    /// (SECTION-SCOPE 3.2, D25): a change of debt kind (e.g. `Look` to `Blind` after a scope
    /// change) begins a new ask.
    asked: HashMap<u64, Debt>,
    /// Where the source's reads reached: ahead of the durable cursor until a batch carries it.
    read: Option<Cursor>,
    /// Listings owed at the next wake, each with whether deep: a `look`, a gone folder's parent
    /// (5.1), what a refused batch listed (a watch's records are not read twice).
    owed: Vec<(Target, bool)>,
    /// The read cursor's USN when the compare crawl began: its `COMMIT`s' `since`.
    since: u64,
    /// Targets by path that answered busy or failing, each with whether deep: listed again at
    /// each wake that happens anyway, never asking for one (CHECK-DELTA-C5B B5).
    busy_paths: Vec<(Target, bool)>,
    /// Withdrawals in this process, and when a held re-crawl starts (C4A4 a2).
    withdrawals: u32,
    recrawl_at: Option<u64>,
    /// Folders whose deep listing a rule change started, kept in each `COMMIT` as pending `deep`
    /// keys until the unit's deep queue empties (D329).
    deep_owed: BTreeSet<u64>,
}

/// What a unit's part of a wake listed.
struct Chunk {
    /// The wake's own targets, each with whether deep.
    wake: Vec<(Target, bool)>,
    outcome: ChunkOutcome,
    /// Whether its source answered records or a gap.
    heard: bool,
}

/// Phase-1 result of reading one present unit's change source before any unit lists folders
/// (V5 seed 868: lets `reglobal` refresh `self.global` and every unit's `RuleCache` before any
/// other unit runs `step_chunk`).
struct ReadUnit {
    id: UnitId,
    heard: bool,
    asks: Vec<(Target, bool)>,
}

/// What an owed key asks now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// Nothing yet: a folder above it waits in a queue, whose listing reaches it.
    Wait,
    /// A deep listing.
    Deep,
    /// A listing of it alone.
    Alone,
}

/// The follower and its index.
pub struct Engine {
    pub index: Index,
    units: BTreeMap<UnitId, Follow>,
    /// Every unit's mount: a worktree's exclude may lie in another unit.
    mounts: Vec<(UnitId, String)>,
    inputs: Inputs,
    global: Gitignore,
    /// What `global` was built from: what a record in a folder a global input lies in is compared
    /// with.
    global_read: GlobalRead,
    /// Whether a record in this wake named a folder a global input lies in.
    global_heard: bool,
    /// The repositories the crawl met, by unit and key.
    repos: HashMap<(UnitId, u64), Repo>,
    /// The folders that hold a rule input no listing sees.
    watched: Vec<Watched>,
    /// Such folders whose probe answered busy, refused or failed with no key learned before
    /// (D334): probed again at each wake that happens anyway.
    unlearned: Vec<Unlearned>,
    /// Target folders that probed `Found::Gone` (missing or blocked behind a `case_sensitive`
    /// ancestor whose `CaseFlagClear` emits no journal record; V5 seed 26): checked against
    /// unplaced or matching-path records on their unit so creating an input inside a silently
    /// recovered folder is still heard with zero probes on normal indexed edits.
    missing: Vec<Missing>,
    bounds: Bounds,
    shown: bool,
}

/// What a repository's exclude was last read through, and its bytes.
struct Repo {
    /// The repository's folder, mount first, as the crawl read it.
    path: PathBuf,
    chain: Vec<PathBuf>,
    exclude: Option<Vec<u8>>,
    /// Read at a unit's start (D330) and by no record since: what the index listed may have been
    /// read through an older exclude, whose change's record the stop left unread, so a record
    /// there lists the repository deep whatever it reads.
    seeded: bool,
}

/// A folder that holds a rule input no listing sees: its unit, its key (what a journal record
/// names it by), its names below the unit's root (what a watch record names it by), and the
/// repository whose exclude is read through it, `None` for a global input's.
struct Watched {
    unit: UnitId,
    key: u64,
    names: Vec<Vec<u16>>,
    repo: Option<(UnitId, u64)>,
    /// A folder between `.git` and a folder that holds an input (`.git`, `.git\worktrees`):
    /// matched by a record that names it as its own folder alone (moved, renamed, deleted), never
    /// as a parent, which every git command's writes in `.git` name (CHECK-DELTA-C5-3 m1).
    own_only: bool,
}

/// A folder a rule input lies in, before its key is known: `Watched` but the key.
struct Unlearned {
    unit: UnitId,
    names: Vec<Vec<u16>>,
    repo: Option<(UnitId, u64)>,
    own_only: bool,
}

impl Unlearned {
    fn at(self, key: u64) -> Watched {
        Watched {
            unit: self.unit,
            key,
            names: self.names,
            repo: self.repo,
            own_only: self.own_only,
        }
    }
}

/// A target rule-input folder that probed `Found::Gone`.
struct Missing {
    unit: UnitId,
    names: Vec<Vec<u16>>,
    repo: Option<(UnitId, u64)>,
}

/// What a probe says of a folder a rule input lies in.
enum Found {
    /// Opened: its key.
    Key(u64),
    /// Not there.
    Gone,
    /// Busy, refused or failed: there, perhaps, its key not known now.
    Unknown,
}

impl Engine {
    /// Opens the index over the units derivation finds (SECTION-SCOPE 1.4), reads the global
    /// excludes, starts each present unit (`arrive`), and learns by probe the folders the global
    /// inputs lie in. Each unit's pending set comes back from its last `COMMIT`, due now; what the
    /// first publish owes is asked.
    pub fn open<P: Platform>(
        io: &mut P,
        owner: u32,
        scope: Scope,
        inputs: Inputs,
        bounds: Bounds,
    ) -> Result<Engine, StoreError> {
        Self::open_with_memory(
            io,
            owner,
            scope,
            inputs,
            bounds,
            std::sync::Arc::new(super::memory::MemoryState::new(
                super::memory::Rules::Windows,
            )),
        )
    }

    /// Opens the engine sharing `memory` with the core (design 9, F1.6).
    pub fn open_with_memory<P: Platform>(
        io: &mut P,
        owner: u32,
        scope: Scope,
        inputs: Inputs,
        bounds: Bounds,
        memory: std::sync::Arc<super::memory::MemoryState>,
    ) -> Result<Engine, StoreError> {
        let derived = io.derive();
        let index = Index::open_with_memory(io, owner, scope, bounds, metas_of(&derived), memory)?;
        let mounts = mounts_of(&derived);
        let global_read = global_of(io, &mounts, &inputs);
        let global = global_read.rules(&inputs.cwd);
        let mut engine = Engine {
            index,
            units: BTreeMap::new(),
            mounts,
            inputs,
            global,
            global_read,
            global_heard: false,
            repos: HashMap::new(),
            watched: Vec::new(),
            unlearned: Vec::new(),
            missing: Vec::new(),
            bounds,
            shown: false,
        };
        let now = io.clock_now_ms();
        for info in derived {
            let id = info.id;
            let present = info.present;
            let mut follow = engine.follow(info);
            if let Some(kept) = engine.index.kept(id) {
                follow.pending.restore_keys(&kept.pending, now);
                // A deep listing a stop cut short runs again, kept until it ends (D329).
                let deep = kept.pending.iter().filter(|(_, deep)| *deep);
                follow.deep_owed.extend(deep.map(|(key, _)| *key));
            }
            engine.units.insert(id, follow);
            if present {
                engine.arrive(io, id)?;
            }
        }
        engine.learn_global(io);
        engine.sync_owed(io.stored())?;
        engine.arm_timer(io);
        Ok(engine)
    }

    pub fn search(&self) -> Search {
        self.index.search()
    }

    /// The shared memory hysteresis state (design 9, F1.6).
    pub fn memory(&self) -> &std::sync::Arc<super::memory::MemoryState> {
        self.index.memory()
    }

    /// Clean shutdown inside `SHUTDOWN_BOUND` (design 9, F1.6 M6): abandons any open shown window,
    /// commits each unit's applied cursor ONLY when no owed/unfinished crawl work sits behind it
    /// (one flush per moved unit), then abandons any in-flight `Rebuild` or `Rewrite` without
    /// waiting on listings.
    pub fn flush_for_quit<P: Platform>(&mut self, io: &mut P) {
        self.shown = false;
        self.index.hide();
        let mut batches: Vec<UnitBatch> = Vec::new();
        let mut kept = BTreeMap::new();
        for (&id, follow) in &self.units {
            if !follow.info.present
                || !follow.owed.is_empty()
                || !follow.busy_paths.is_empty()
                || !follow.crawl.is_idle()
            {
                continue;
            }
            let Some(applied) = follow.read else {
                continue;
            };
            if self.index.cursor(id) == Some(applied) {
                continue;
            }
            let mut k = self.index.kept(id).unwrap_or_default();
            k.pending = follow.pending.encode_keys();
            kept.insert(id, (k, true, None, None));
            batches.push(UnitBatch {
                unit: id,
                listings: Vec::new(),
                cursor: Some(applied),
            });
        }
        if !batches.is_empty() {
            let _ = self.index.batch_kept(io, batches, &kept);
        }
        let _ = self.index.let_job_go(io);
    }

    /// Whether nothing waits: no job mid-way and no switch waiting, and every present unit's
    /// queues idle with nothing owed a wake.
    pub fn settled(&self) -> bool {
        self.index.settled()
            && self.units.values().all(|follow| {
                !follow.info.present || (follow.crawl.is_idle() && follow.owed.is_empty())
            })
    }

    /// A unit's crawl queues.
    pub fn crawl(&self, unit: UnitId) -> Option<&CrawlState> {
        self.units.get(&unit).map(|follow| &follow.crawl)
    }

    /// A unit's pending set.
    pub fn pending(&self, unit: UnitId) -> Option<&PendingSet> {
        self.units.get(&unit).map(|follow| &follow.pending)
    }

    /// The launcher shows: every pending folder is tried at the next wake (one try a summon), the
    /// sources arm for it, a marked rebuild does not start, and a refused step or a waiting switch
    /// tries again.
    pub fn summon<P: Platform>(&mut self, io: &mut P) -> Result<(), StoreError> {
        self.shown = true;
        self.index.show();
        let now = io.clock_now_ms();
        for (id, follow) in self.units.iter_mut() {
            follow.pending.summoned(now);
            if follow.info.present {
                io.arm(*id, Arm::Shown);
            }
        }
        let retried = self.index.retry(io);
        self.arm_timer(io);
        // Every pending folder is due now, and any unlearned rule-input folder may have freed:
        // the wake that tries them is asked for now (CHECK-DELTA-C5B B3, D342).
        let due = !self.unlearned.is_empty()
            || self
                .units
                .values()
                .any(|follow| follow.info.present && !follow.pending.due(now).is_empty());
        if due {
            io.set_retry_timer(Some(now));
        }
        retried
    }

    /// Memory went Critical (the core's word): a rebuild not yet at its switch is abandoned, and
    /// step 8 asks the one timer again for every unit, so another unit's earlier wait stands
    /// (C4A4 b6, CHECK-DELTA-C5B B4).
    pub fn abandon<P: Platform>(&mut self, io: &mut P) -> Result<(), StoreError> {
        let abandoned = self.index.abandon(io);
        self.arm_timer(io);
        abandoned
    }

    /// Battery saver turned on or off (the core's word, at `PowerSource::changed`): a wake that
    /// happens anyway for the index, so a rebuild battery saver held may begin, then step 8.
    pub fn power_changed<P: Platform>(&mut self, io: &mut P) -> Result<(), StoreError> {
        let retried = self.index.retry(io);
        self.arm_timer(io);
        retried
    }

    /// The launcher hid: the sources arm for it, and a marked rebuild may start (6.2).
    pub fn hide<P: Platform>(&mut self, io: &mut P) {
        self.shown = false;
        self.index.hide();
        for (id, follow) in &self.units {
            if follow.info.present {
                io.arm(*id, Arm::Hidden);
            }
        }
    }

    /// The core's new settings, noise names and switches (SECTION-SCOPE 1.4, 3.5, D332): the index
    /// compares and publishes, and nothing is crawled for it but where the noise names or a switch
    /// changed, which crawls every present unit whole, or a unit was last crawled whole under other
    /// versions or switches, which crawls that unit whole (R7 5.3). A flip of the rules lets go of
    /// what they followed first (`rerule`). What the publish leaves Shut leaves the queues and the
    /// pending set (3.4), and its debts are asked.
    pub fn apply_scope<P: Platform>(
        &mut self,
        io: &mut P,
        scope: Scope,
        filters: Filters,
    ) -> Result<(), StoreError> {
        let renoised = filters != self.inputs.filters;
        let reruled = filters.skips.rules != self.inputs.filters.skips.rules;
        self.inputs.filters = filters;
        if reruled {
            self.rerule(io);
        }
        self.index.set_scope(io, scope)?;
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let stale = self.stale_versions(id);
            let Some(follow) = self.units.get_mut(&id) else {
                continue;
            };
            if !follow.info.present {
                continue;
            }
            if renoised || (stale && !follow.crawl.comparing()) {
                compare(&mut self.index, follow);
            }
            // A scope change can create a brand-new `Debt::Look`/`Debt::Walk` on a folder that
            // still carries a stale `follow.asked` mark from an earlier in-flight listing or
            // pending retry (V5 seed 422); clear non-`Nowhere` marks so `sync_owed` re-asks it.
            follow.asked.retain(|_, debt| *debt == Debt::Nowhere);
            prune(&self.index, io.stored(), follow, true)?;
            told(&mut self.index, follow);
        }
        self.sync_owed(io.stored())?;
        self.arm_timer(io);
        Ok(())
    }

    /// Derivation's word, at a device event or when a unit's root died under a listing: the index
    /// takes the units (1.4). A unit that arrives starts (`arrive`); one that goes drops its
    /// queues, its asked set, what it owed a wake and its read cursor (3.2), and its deep listing
    /// ends.
    pub fn volumes_changed<P: Platform>(&mut self, io: &mut P) -> Result<(), StoreError> {
        let derived = io.derive();
        let derived_ids: HashSet<UnitId> = derived.iter().map(|info| info.id).collect();
        let departed_ids: Vec<UnitId> = self
            .units
            .iter()
            .filter_map(|(&id, follow)| {
                (follow.info.present && !derived_ids.contains(&id)).then_some(id)
            })
            .collect();
        let mut metas = metas_of(&derived);
        for &id in &departed_ids {
            if let Some(follow) = self.units.get(&id) {
                let mut absent = follow.info.clone();
                absent.present = false;
                absent.display.clear();
                absent.mounts.clear();
                metas.extend(metas_of(&[absent]));
            }
        }
        self.index.set_units(io, metas)?;
        self.mounts = mounts_of(&derived);
        for id in departed_ids {
            if let Some(follow) = self.units.get_mut(&id) {
                follow.info.present = false;
                follow.info.display.clear();
                follow.info.mounts.clear();
                follow.crawl = CrawlState::default();
                follow.asked.clear();
                follow.owed.clear();
                follow.busy_paths.clear();
                follow.read = None;
                told(&mut self.index, follow);
            }
            self.forget_unit(id);
        }
        for info in derived {
            let id = info.id;
            let present = info.present;
            let was = self
                .units
                .get(&id)
                .is_some_and(|follow| follow.info.present);
            match self.units.get_mut(&id) {
                Some(follow) => follow.info = info,
                None => {
                    let follow = self.follow(info);
                    self.units.insert(id, follow);
                }
            }
            if present && !was {
                self.arrive(io, id)?;
            }
            if was && !present {
                if let Some(follow) = self.units.get_mut(&id) {
                    follow.crawl = CrawlState::default();
                    follow.asked.clear();
                    follow.owed.clear();
                    follow.busy_paths.clear();
                    follow.read = None;
                    told(&mut self.index, follow);
                }
                self.forget_unit(id);
            }
        }
        self.sync_owed(io.stored())?;
        self.arm_timer(io);
        Ok(())
    }

    /// One wake (SECTION-F12B 4.1, re-cut), then the timer. A store that refused the batch leaves
    /// it to a wake that happens anyway.
    pub fn wake<P: Platform>(&mut self, io: &mut P) -> Woke {
        let woke = match self.wake_inner(io) {
            Ok(true) => Woke::Worked,
            Ok(false) => Woke::Idle,
            Err(StoreError::Stopped) => return Woke::Died,
            Err(_) => Woke::Idle,
        };
        self.arm_timer(io);
        woke
    }

    fn wake_inner<P: Platform>(&mut self, io: &mut P) -> Result<bool, StoreError> {
        // A wake that happens anyway: a refused step and a waiting switch try again, and a job
        // falls due. A store that still refuses waits for the next one.
        if let Err(StoreError::Stopped) = self.index.retry(io) {
            return Err(StoreError::Stopped);
        }
        let now = io.clock_now_ms();
        let mut worked = self.withdrawn(now);
        worked |= self.sync_owed(io.stored())?;
        // A folder a rule input lies in that no probe opened yet is probed again (D334).
        self.relearn(io);
        io.begin_batch();
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        // Phase 1: read change sources and judge records across all present units before any unit
        // lists a folder.
        let mut read_units: Vec<ReadUnit> = Vec::new();
        for id in ids {
            match self.unit_read(io, id, now) {
                Ok(Some(ru)) => read_units.push(ru),
                Ok(None) => {}
                Err(error) => {
                    self.undo_reads(io, read_units);
                    return Err(error);
                }
            }
        }
        // Phase 2: refresh global rules before any unit runs `step_chunk`, so a global excludes
        // change heard on one unit (e.g. `C:`) never leaves another unit (e.g. returning `D:`)
        // listing folders with stale `self.global` (D334, V5 seed 868).
        if std::mem::take(&mut self.global_heard) {
            worked |= self.reglobal(io);
        }
        // Phase 3: run each unit's listing chunk with fresh `follow.cache`.
        let mut chunks: Vec<(UnitId, Chunk)> = Vec::new();
        let mut lost = false;
        let mut remaining = read_units.into_iter();
        while let Some(ru) = remaining.next() {
            let id = ru.id;
            match self.unit_list(io, ru, now, &mut lost) {
                Ok(Some(chunk)) => {
                    worked |= chunk.heard || !chunk.outcome.listings.is_empty();
                    chunks.push((id, chunk));
                }
                Ok(None) => {}
                Err(error) => {
                    self.undo(io, chunks);
                    self.undo_reads(io, remaining.collect());
                    return Err(error);
                }
            }
        }
        // What the listings met of repositories, before the batch: a deep listing it starts is
        // kept by that batch's `COMMIT` (D329).
        self.learn(io);
        // One batch for every unit (design 4.1): each `COMMIT` keeps what the unit's pending set
        // and crawl flag will be once it lands.
        let mut batches: Vec<UnitBatch> = Vec::new();
        let mut kept: BTreeMap<
            UnitId,
            (
                Kept,
                bool,
                Option<(flashrail_match::scope::Skips, u32)>,
                Option<BTreeMap<u64, u32>>,
            ),
        > = BTreeMap::new();
        let mut after: BTreeMap<UnitId, (PendingSet, bool, Vec<u64>, Vec<(u64, bool)>)> =
            BTreeMap::new();
        for (id, chunk) in &mut chunks {
            let id = *id;
            let follow = &self.units[&id];
            let mut pending = follow.pending.clone();
            let outcome = &chunk.outcome;
            // A shallow listing must not clear a pending entry that still owes a deep walk, nor
            // drop an entry whose own probe answered busy in this same chunk (D342, seed 749).
            for (key, deep) in &outcome.resolved {
                let still_busy = outcome.busy.iter().any(|(busy, _)| busy == key);
                let needs_deep = !*deep && pending.get(*key).is_some_and(|entry| entry.deep);
                if !still_busy && !needs_deep {
                    pending.resolve(*key);
                }
            }
            for target in &outcome.gone {
                if let Target::Key(key) = target {
                    pending.resolve(*key as u64);
                }
            }
            for key in &outcome.refused {
                let still_busy = outcome.busy.iter().any(|(busy, _)| busy == key);
                let resolved_deep = outcome.resolved.iter().any(|(at, deep)| at == key && *deep);
                let needs_deep =
                    !resolved_deep && pending.get(*key).is_some_and(|entry| entry.deep);
                if !still_busy && !needs_deep {
                    pending.mark_refused(*key);
                }
            }
            let mut overflowed = false;
            for (key, deep) in &outcome.busy {
                overflowed |= pending.mark_busy(*key, *deep, now);
            }
            // Detect placed, previously-listed folders whose `case_sensitive` flag flipped in
            // this chunk (`true -> false` or `false -> true`): flipping `case_sensitive` can
            // expose case-folded named roots whose children `cut()` previously stripped out of
            // `Way` listings, or promote `Way -> Full` (V5 seed 754). Persist them in
            // `COMMIT.pending` in this same batch so a crash right after `COMMIT` still recrawls
            // their subtrees; guard on `tree.is_placed` + `outcome != Unlisted` to never trigger
            // on unlisted or `Shut` folders.
            let mut flipped_deep: Vec<(u64, bool)> = Vec::new();
            if !outcome.listings.is_empty() {
                if let (Some(tables), Some(tree)) = (self.index.tables(id), self.index.tree(id)) {
                    let mut last_case: BTreeMap<u64, bool> = BTreeMap::new();
                    for listed in &outcome.listings {
                        last_case.insert(listed.header.key, listed.header.case_sensitive);
                    }
                    let _ = guarded(|| {
                        let read = tables.read(io.stored())?;
                        for (key, new_case) in last_case {
                            if tree.is_placed(&read.base, key)
                                && read.header(key).is_some_and(|header| {
                                    header.outcome != Outcome::Unlisted
                                        && header.case_sensitive != new_case
                                })
                            {
                                flipped_deep.push((key, new_case));
                            }
                        }
                        Ok(())
                    });
                }
            }
            // Past `Bounds.pending` the unit is crawled whole: its `COMMIT` keeps the crawl flag
            // and no key (R7 5.1). Keep `deep_over` separate from `comparing`/`overflowed` so
            // merging `deep_roots` past `bounds.pending` persists `COMMIT_CRAWL` for crash
            // recovery without re-triggering an in-memory `compare()` loop (V5 seed 4).
            let pending_over = pending.len() > self.bounds.pending;
            let mut deep_over = false;
            let deep_after = follow.crawl.deep_after(outcome) || !flipped_deep.is_empty();
            let keys = if pending_over {
                Vec::new()
            } else if deep_after {
                // Any deep wake listing (rule change, deep pending retry, CREATE/RENAME_NEW, or
                // `case_sensitive` flip) stays durable in `COMMIT.pending` until the unit's deep
                // queue empties (D329, V5 seeds 204, 754).
                let roots = follow
                    .deep_owed
                    .iter()
                    .chain(&outcome.deep_roots)
                    .copied()
                    .chain(flipped_deep.iter().map(|(key, _)| *key));
                let merged = with_deep(pending.encode_keys(), roots);
                if merged.len() > self.bounds.pending {
                    deep_over = true;
                    Vec::new()
                } else {
                    merged
                }
            } else {
                pending.encode_keys()
            };
            let comparing = pending_over || follow.crawl.comparing_after(outcome);
            let keep_crawl = comparing || deep_over;
            let keep = Kept {
                flags: if keep_crawl { COMMIT_CRAWL } else { 0 },
                since: if keep_crawl { follow.since } else { 0 },
                pending: keys,
            };
            let durable = self.index.kept(id).unwrap_or_default();
            let far = !self.shown
                && matches!(
                    (self.index.cursor(id), follow.read),
                    (Some(was), Some(read))
                        if was.journal == read.journal
                            && read.usn.saturating_sub(was.usn) >= HIDDEN_CURSOR_ADVANCE
                );
            // A compare crawl that ends with this batch: its `SCOPE` takes the versions in force
            // and the switches it was listed under (D332), and the batch is appended even when its
            // listings change no row and its `COMMIT` keeps what the last one kept, so that
            // `SCOPE` is durable (CHECK-DELTA-C5-3 C1). They take effect only once the batch
            // flushes, never on a refused write (D342, seed 459).
            let ends = follow.crawl.comparing() && !comparing;
            let repos = if !comparing && !deep_after {
                let current_repos: BTreeMap<u64, u32> = self
                    .repos
                    .iter()
                    .filter(|((unit, _), _)| *unit == id)
                    .map(|((_, key), repo)| {
                        (*key, repo_fingerprint(&repo.chain, repo.exclude.as_deref()))
                    })
                    .collect();
                let stored_repos = self
                    .index
                    .unit_scope(id)
                    .map(|s| s.repos)
                    .unwrap_or_default();
                (current_repos != stored_repos).then_some(current_repos)
            } else {
                None
            };
            let force = keep != durable || far || ends || repos.is_some();
            let crawled = ends.then(|| (self.inputs.filters.skips, fingerprint(&self.global_read)));
            let listings = std::mem::take(&mut chunk.outcome.listings);
            // A folder listed before its own parent in this chunk is placed after its listing: if
            // it stays owed, its stretch begins again (D331 item 3's second guard). So does an
            // asked folder a listing in this chunk names, its own listing in an earlier chunk: the
            // parent's listing may place it anew, after its own (seed 44: `~d20.md` listed while
            // `$Recycle.Bin` was busy, whose listing a chunk later placed it under its new name).
            // A listing whose probe on a named root's way answered busy or failing names nothing
            // new: it hands back what its folder held under that name, and its folder is listed
            // again once the name frees (seed 157: a gone folder it handed back was asked again at
            // every wake).
            let at: HashMap<u64, usize> = listings
                .iter()
                .enumerate()
                .map(|(n, listed)| (listed.header.key, n))
                .collect();
            let probed_busy: HashSet<u64> =
                chunk.outcome.busy.iter().map(|(key, _)| *key).collect();
            let named = listings
                .iter()
                .filter(|listed| !probed_busy.contains(&listed.header.key))
                .flat_map(|listed| &listed.entries)
                .filter(|entry| entry.kind.placed() && follow.asked.contains_key(&entry.key))
                .map(|entry| entry.key);
            let early: Vec<u64> = listings
                .iter()
                .enumerate()
                .filter(|(n, listed)| {
                    at.get(&listed.header.parent)
                        .is_some_and(|parent| parent > n)
                })
                .map(|(_, listed)| listed.header.key)
                .chain(named)
                .collect();
            if !listings.is_empty() || force {
                batches.push(UnitBatch {
                    unit: id,
                    listings,
                    cursor: follow.read,
                });
                kept.insert(id, (keep, force, crawled, repos));
            }
            after.insert(id, (pending, overflowed, early, flipped_deep));
        }
        // Snapshot any listed folder whose `case_sensitive` flag flipped before `batch_kept`
        // overwrites its header: a `watched` strict ancestor (`own_only: true`) or `missing`
        // prefix flipping `case_sensitive` (e.g. `CasePair` on `C:\Users`, V5 seed 145) changes
        // whether global/repo exclude paths resolve through it even when records only named it as
        // `parent`. Zero extra probes when no folder flipped `case_sensitive`.
        let mut case_flipped: Vec<(UnitId, u64, Vec<Vec<u16>>)> = Vec::new();
        for batch in &batches {
            let Some(tables) = self.index.tables(batch.unit) else {
                continue;
            };
            let _ = guarded(|| {
                let read = tables.read(io.stored())?;
                for listed in &batch.listings {
                    let prev = read
                        .header(listed.header.key)
                        .is_some_and(|header| header.case_sensitive);
                    if listed.header.case_sensitive != prev {
                        let names: Vec<Vec<u16>> = listed
                            .header
                            .names()
                            .into_iter()
                            .map(|part| String::from_utf8_lossy(&part).encode_utf16().collect())
                            .collect();
                        case_flipped.push((batch.unit, listed.header.key, names));
                    }
                }
                Ok(())
            });
        }
        // If a listed folder's `case_sensitive` flip affects a watched/missing global exclude
        // path AND actually changes the read global rules, refresh `self.global` and undo this
        // batch before committing so no other unit persists listings filtered by stale global
        // rules (V5 seeds 145, 868).
        if !case_flipped.is_empty() {
            let flipped_global = case_flipped.iter().any(|(unit, key, names)| {
                self.watched.iter().any(|watched| {
                    watched.repo.is_none()
                        && watched.unit == *unit
                        && (watched.key == *key || same_names(names, &watched.names))
                }) || self.missing.iter().any(|missing| {
                    missing.repo.is_none()
                        && missing.unit == *unit
                        && (same_names(names, &missing.names)
                            || (names.len() < missing.names.len()
                                && same_names(names, &missing.names[..names.len()])))
                })
            });
            if flipped_global && self.reglobal(io) {
                self.undo(io, chunks);
                if lost {
                    self.volumes_changed(io)?;
                }
                return Ok(true);
            }
        }
        let batched: HashSet<UnitId> = batches.iter().map(|batch| batch.unit).collect();
        let outcome = if batches.is_empty() {
            BatchOutcome::default()
        } else {
            self.index.batch_kept(io, batches, &kept)?
        };
        worked |= outcome.appended;
        let mut undone: Vec<(UnitId, Chunk)> = Vec::new();
        for (id, chunk) in chunks {
            if !batched.contains(&id) || outcome.committed.contains(&id) {
                if let Some((pending, overflowed, early, flipped_deep)) = after.remove(&id) {
                    self.landed(
                        io.stored(),
                        id,
                        chunk,
                        pending,
                        overflowed,
                        early,
                        flipped_deep,
                    )?;
                }
            } else {
                undone.push((id, chunk));
            }
        }
        if !undone.is_empty() {
            self.undo(io, undone);
        }
        if !case_flipped.is_empty() {
            let mut flipped_repos: Vec<(UnitId, u64)> = Vec::new();
            for (unit, key, names) in &case_flipped {
                if !outcome.committed.contains(unit) {
                    continue;
                }
                for watched in &self.watched {
                    if watched.unit == *unit
                        && (watched.key == *key || same_names(names, &watched.names))
                    {
                        if let Some(repo) = watched.repo {
                            if !flipped_repos.contains(&repo) {
                                flipped_repos.push(repo);
                            }
                        }
                    }
                }
                for missing in &self.missing {
                    if missing.unit == *unit
                        && (same_names(names, &missing.names)
                            || (names.len() < missing.names.len()
                                && same_names(names, &missing.names[..names.len()])))
                    {
                        if let Some(repo) = missing.repo {
                            if !flipped_repos.contains(&repo) {
                                flipped_repos.push(repo);
                            }
                        }
                    }
                }
            }
            if !flipped_repos.is_empty() {
                self.reread(io, flipped_repos);
                worked = true;
            }
        }
        if let Some(error) = outcome.error {
            return Err(error);
        }
        if lost {
            self.volumes_changed(io)?;
            worked = true;
        }
        // If a compare crawl just finished on this wake, promote its due rebuild immediately.
        if !self.index.wants_a_step() {
            match self.index.check_due(io) {
                Ok(()) => {}
                Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                Err(_) => {}
            }
        }
        // A job's step (design 6.1), one a wake: the timer asks for the next.
        if self.index.wants_a_step() {
            match self.index.step(io) {
                Ok(()) => worked = true,
                Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                Err(_) => {}
            }
        }
        worked |= self.withdrawn(now);
        worked |= self.sync_owed(io.stored())?;
        let waits = self.units.values().any(|follow| {
            follow.info.present && (!follow.crawl.is_idle() || !follow.owed.is_empty())
        });
        Ok(worked || waits)
    }

    /// Phase 1 of a wake for one present unit: read its change source, arm it (before any
    /// listing, so a change made while listings run has a record: H3; a watch that overflowed is
    /// armed again here, ORDER M13), check rule watches (including unlisted `own_only` strict
    /// ancestors), and judge its records into `asks`.
    fn unit_read<P: Platform>(
        &mut self,
        io: &mut P,
        id: UnitId,
        now: u64,
    ) -> Result<Option<ReadUnit>, StoreError> {
        let mode = self.mode();
        let Some(follow) = self.units.get_mut(&id) else {
            return Ok(None);
        };
        if !follow.info.present {
            return Ok(None);
        }
        if follow.recrawl_at.is_some_and(|at| at <= now) {
            follow.recrawl_at = None;
            compare(&mut self.index, follow);
        }
        let mut heard = true;
        let records = match io.step(id, RECORD_BUDGET) {
            Change::Records { records, through } => {
                follow.read = Some(through);
                records
            }
            Change::Caught(cursor) => {
                follow.read = Some(cursor);
                heard = false;
                Vec::new()
            }
            // History was lost: the source starts again at its end and the unit is listed whole,
            // and the global inputs are read again before any unit lists, as a record in a folder
            // they lie in would have them read: such a record may be among what was lost.
            Change::Gap(_) => {
                io.resume(id, None);
                follow.read = None;
                compare(&mut self.index, follow);
                self.global_heard = true;
                Vec::new()
            }
            Change::Unavailable(_) => {
                heard = false;
                Vec::new()
            }
        };
        io.arm(id, mode);
        // The rule inputs no listing sees, before the records are judged: a repository read
        // otherwise is listed in this chunk.
        let (mut repos, mut global) = self.heard(id, &records);
        if !records.is_empty() && self.missing.iter().any(|m| m.unit == id) {
            self.heard_missing(io, id, &records, &mut repos, &mut global);
        }
        self.global_heard |= global;
        self.reread(io, repos);
        let asks = match self.judged(io, id, &records) {
            Ok(asks) => asks,
            Err(error) => {
                let durable = self.index.cursor(id);
                if let Some(follow) = self.units.get_mut(&id) {
                    io.resume(id, durable);
                    follow.read = durable;
                    told(&mut self.index, follow);
                }
                return Err(error);
            }
        };
        // An unlisted watched strict ancestor (`own_only: true`, e.g. `.config` or `.git`) is
        // never listed by `asks`, so a `CasePair` flipping its `case_sensitive` flag while only
        // naming it as `record.parent` is invisible to `case_flipped` (V5 seed 684). Check only
        // `record.parent` targets that match an `own_only` watch on `id` and will not be listed.
        if !records.is_empty() {
            let (mut unlisted_repos, mut unlisted_global) = (Vec::new(), false);
            let follow_ref = self.units.get(&id);
            for record in &records {
                let will_list = asks.iter().any(|(target, _)| *target == record.parent)
                    || match &record.parent {
                        Target::Key(key) => follow_ref.is_some_and(|f| {
                            let k = *key as u64;
                            f.crawl.queued(k) || f.pending.get(k).is_some()
                        }),
                        Target::Path(_) => false,
                    };
                if will_list {
                    continue;
                }
                for watched in self
                    .watched
                    .iter()
                    .filter(|watched| watched.unit == id && watched.own_only)
                {
                    let named = match &record.parent {
                        Target::Key(key) => *key as u64 == watched.key,
                        Target::Path(names) => same_names(names, &watched.names),
                    };
                    if !named {
                        continue;
                    }
                    match watched.repo {
                        Some(repo) if !unlisted_repos.contains(&repo) => unlisted_repos.push(repo),
                        Some(_) => {}
                        None => unlisted_global = true,
                    }
                }
            }
            self.global_heard |= unlisted_global;
            if !unlisted_repos.is_empty() {
                self.reread_if_changed(io, unlisted_repos);
            }
        }
        Ok(Some(ReadUnit { id, heard, asks }))
    }

    /// Phase 3 of a wake for one present unit: merge `asks`, due retries, and owed targets, sort
    /// parents first by pointer depth, and run one chunk of `step_chunk` with fresh `follow.cache`.
    /// `None` for a unit whose root died under a failed listing (`lost` is set).
    fn unit_list<P: Platform>(
        &mut self,
        io: &mut P,
        ru: ReadUnit,
        now: u64,
        lost: &mut bool,
    ) -> Result<Option<Chunk>, StoreError> {
        let ReadUnit { id, heard, asks } = ru;
        let Some(follow) = self.units.get_mut(&id) else {
            return Ok(None);
        };
        for (target, deep) in &asks {
            if let Target::Key(key) = target {
                follow.pending.changed(*key as u64, *deep, now);
            }
        }
        let mut wake = std::mem::take(&mut follow.owed);
        wake.extend(std::mem::take(&mut follow.busy_paths));
        wake.extend(asks);
        let due = follow.pending.due(now);
        wake.extend(
            due.into_iter()
                .map(|(key, deep)| (Target::Key(u128::from(key)), deep)),
        );
        let mut wake = merged(wake);
        // Parents first, by pointer depth (D331 item 3): a folder's rule files are read before its
        // descendants' listings, and an owed folder is not paid by a listing stamped before its
        // parent's. A path by its names; a key the index does not know, last.
        let depths = match self.index.tables(id) {
            Some(tables) => guarded(|| {
                let read = tables.read(io.stored())?;
                let depths: Vec<usize> = wake
                    .iter()
                    .map(|(target, _)| depth_of(&read, target))
                    .collect();
                Ok(depths)
            }),
            None => Ok(None),
        };
        let depths = match depths {
            Ok(depths) => depths,
            Err(error) => {
                let durable = self.index.cursor(id);
                if let Some(follow) = self.units.get_mut(&id) {
                    follow.owed = wake;
                    io.resume(id, durable);
                    follow.read = durable;
                    told(&mut self.index, follow);
                }
                return Err(error);
            }
        };
        if let Some(depths) = depths {
            let mut ordered: Vec<(usize, (Target, bool))> = depths.into_iter().zip(wake).collect();
            ordered.sort_by_key(|(depth, _)| *depth);
            wake = ordered.into_iter().map(|(_, item)| item).collect();
        }
        if wake.is_empty() && follow.crawl.is_idle() {
            return Ok(Some(Chunk {
                wake,
                outcome: ChunkOutcome::default(),
                heard,
            }));
        }
        let site = Site {
            unit: id,
            root: follow.info.root as u64,
            mount: &follow.info.display,
            mounts: &self.mounts,
            bounds: self.bounds,
        };
        let chunked = step_chunk(
            io,
            &mut self.index,
            &site,
            &mut follow.crawl,
            &mut follow.cache,
            &self.inputs.filters,
            wake.clone(),
        );
        let outcome = match chunked {
            Ok(outcome) => outcome,
            Err(error) => {
                let durable = self.index.cursor(id);
                if let Some(follow) = self.units.get_mut(&id) {
                    follow.owed = wake;
                    io.resume(id, durable);
                    follow.read = durable;
                    told(&mut self.index, follow);
                }
                return Err(error);
            }
        };
        if outcome.any_failed && !io.root_alive(id) {
            // The unit went under its listings (5.1): nothing of the chunk is appended, and the
            // units are derived again.
            follow.crawl.rollback(&outcome);
            follow.cache.rollback(&outcome);
            follow.owed = wake;
            told(&mut self.index, follow);
            *lost = true;
            return Ok(None);
        }
        // A watch unit's listings done, where an arm after them would come (design 11.2, an
        // operation between list and arm): the watch was armed before any listing, so an
        // operation that lands here has a record.
        if follow.info.source == SourceKind::Watch {
            io.reach(Point::ListThenArm);
        }
        Ok(Some(Chunk {
            wake,
            outcome,
            heard,
        }))
    }

    /// What a unit's records ask, judged before anything is opened (3.4, 3.6): the folders to
    /// list, each with whether deep, the folders holding another link of a kept `DATA` record's
    /// file among them (one open a file).
    fn judged<P: Platform>(
        &self,
        io: &mut P,
        id: UnitId,
        records: &[Changed],
    ) -> Result<Vec<(Target, bool)>, StoreError> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let (Some(follow), Some(tables), Some(tree), Some(scope)) = (
            self.units.get(&id),
            self.index.tables(id),
            self.index.tree(id),
            self.index.unit_scope(id),
        ) else {
            return Ok(Vec::new());
        };
        let queued = |key: u64| follow.crawl.queued(key) || follow.pending.get(key).is_some();
        let has_work = !follow.crawl.is_idle()
            || !follow.pending.is_empty()
            || !follow.owed.is_empty()
            || !follow.busy_paths.is_empty()
            || self.global_heard;
        let watch = follow.info.source == SourceKind::Watch;
        let first = guarded(|| {
            let read = tables.read(io.stored())?;
            let look = Look {
                read: &read,
                tree: &tree,
                scope: &scope,
            };
            Ok(look.asks(records, &queued, has_work, self.global_heard, watch))
        })?;
        let Some((mut asks, mut files)) = first else {
            return Ok(Vec::new());
        };
        // One open a file, however many of its records came (CHECK-DELTA-C5B B6).
        files.sort_unstable();
        files.dedup();
        let mut linked: Vec<u64> = Vec::new();
        for file in files {
            linked.extend(io.links(id, file).into_iter().map(|key| key as u64));
        }
        if linked.is_empty() {
            return Ok(asks);
        }
        let kept = guarded(|| {
            let read = tables.read(io.stored())?;
            let look = Look {
                read: &read,
                tree: &tree,
                scope: &scope,
            };
            Ok(linked
                .iter()
                .copied()
                .filter(|key| look.keeps(*key, &queued))
                .collect::<Vec<u64>>())
        })?;
        let folders = kept.unwrap_or_default().into_iter();
        asks.extend(folders.map(|key| (Target::Key(u128::from(key)), false)));
        Ok(asks)
    }

    /// A unit's chunk landed: its queues take what it found, its pending set what it met (a
    /// pending overflow crawls the unit whole), a gone folder's parent is owed a listing (5.1),
    /// and what the publish leaves Shut leaves the pending set and the deep queue (3.4). A folder
    /// listed before its parent in the chunk (`early`) leaves the asked set: its stretch of being
    /// owed begins again if its parent's listing left it blind.
    #[allow(clippy::too_many_arguments)]
    fn landed(
        &mut self,
        store: &dyn Storage,
        id: UnitId,
        chunk: Chunk,
        pending: PendingSet,
        overflowed: bool,
        early: Vec<u64>,
        flipped_deep: Vec<(u64, bool)>,
    ) -> Result<(), StoreError> {
        let parents = self.parents_of(store, id, &chunk.outcome.gone)?;
        // Verify each `case_sensitive`-flipped folder actually persisted the new flag (excluding
        // any folder whose header was dropped as `Shut`/`Unlisted`) before queuing a deep recrawl.
        let mut confirmed_deep: Vec<u64> = Vec::new();
        if !flipped_deep.is_empty() {
            if let Some(tables) = self.index.tables(id) {
                let _ = guarded(|| {
                    let read = tables.read(store)?;
                    for (key, new_case) in flipped_deep {
                        if read.header(key).is_some_and(|header| {
                            header.outcome != Outcome::Unlisted && header.case_sensitive == new_case
                        }) {
                            confirmed_deep.push(key);
                        }
                    }
                    Ok(())
                });
            }
        }
        let Some(follow) = self.units.get_mut(&id) else {
            return Ok(());
        };
        follow.crawl.apply(&chunk.outcome);
        follow.pending = pending;
        follow.asked.retain(|key, _| !early.contains(key));
        if overflowed && !follow.crawl.comparing() {
            compare(&mut self.index, follow);
        }
        for &key in &confirmed_deep {
            follow.crawl.push_deep(key);
        }
        follow
            .busy_paths
            .extend(chunk.outcome.busy_paths.iter().cloned());
        follow
            .owed
            .extend(parents.into_iter().map(|target| (target, false)));
        prune(&self.index, store, follow, false)?;
        // Any deep wake listing (rule change, deep pending retry, CREATE/RENAME_NEW, or
        // `case_sensitive` flip) stays in `deep_owed` until the unit's deep queue empties
        // (D329, V5 seeds 204, 754).
        if follow.crawl.deep_running() {
            follow
                .deep_owed
                .extend(chunk.outcome.deep_roots.iter().copied());
            follow.deep_owed.extend(confirmed_deep);
        } else {
            follow.deep_owed.clear();
        }
        told(&mut self.index, follow);
        Ok(())
    }

    /// A batch the store refused, or a chunk that failed: each chunk puts back what it took, its
    /// wake's listings are owed again, and each source goes back to its durable cursor; the batch
    /// is done again at a wake that happens anyway (design 4.1).
    fn undo<P: Platform>(&mut self, io: &mut P, chunks: Vec<(UnitId, Chunk)>) {
        for (id, chunk) in chunks {
            let durable = self.index.cursor(id);
            let Some(follow) = self.units.get_mut(&id) else {
                continue;
            };
            follow.crawl.rollback(&chunk.outcome);
            follow.cache.rollback(&chunk.outcome);
            let promoted: Vec<(Target, bool)> = chunk
                .outcome
                .deep_roots
                .iter()
                .map(|&key| (Target::Key(u128::from(key)), true))
                .collect();
            let owed = std::mem::take(&mut follow.owed);
            follow.owed = merged([chunk.wake, promoted, owed].concat());
            io.resume(id, durable);
            follow.read = durable;
            told(&mut self.index, follow);
        }
    }

    /// Rewinds units that finished Phase 1 (`unit_read`) when an error stops the wake before
    /// Phase 3 lists them.
    fn undo_reads<P: Platform>(&mut self, io: &mut P, reads: Vec<ReadUnit>) {
        for ru in reads {
            let durable = self.index.cursor(ru.id);
            let Some(follow) = self.units.get_mut(&ru.id) else {
                continue;
            };
            let owed = std::mem::take(&mut follow.owed);
            follow.owed = merged([ru.asks, owed].concat());
            io.resume(ru.id, durable);
            follow.read = durable;
            told(&mut self.index, follow);
        }
    }

    /// The folders to list for targets that answered gone: each one's parent (5.1), by its
    /// pointer, or by its path.
    fn parents_of(
        &self,
        store: &dyn Storage,
        id: UnitId,
        gone: &[Target],
    ) -> Result<Vec<Target>, StoreError> {
        let mut out = Vec::new();
        for target in gone {
            match target {
                Target::Path(names) => {
                    if let Some((_, above)) = names.split_last() {
                        out.push(Target::Path(above.to_vec()));
                    }
                }
                Target::Key(key) => {
                    let Some(tables) = self.index.tables(id) else {
                        continue;
                    };
                    let key = *key as u64;
                    // Walk the `tables.pointer` chain to verify it is acyclic before queueing
                    // `first`: two folders that swapped parent/child roles before both were
                    // deleted can form a pointer cycle (`a <-> b`) that would otherwise bounce
                    // `Gone -> parents_of -> Gone` forever (V5 seed 1257).
                    let parent = guarded(|| {
                        let read = tables.read(store)?;
                        let Some((first, _)) = read.pointer(key).filter(|(p, _)| *p != 0) else {
                            return Ok(None);
                        };
                        let mut seen: HashSet<u64> = HashSet::from([key]);
                        if !seen.insert(first) {
                            return Ok(None);
                        }
                        let mut at = first;
                        while let Some((above, _)) = read.pointer(at) {
                            if above == 0 {
                                break;
                            }
                            if !seen.insert(above) || seen.len() > CLIMB_LIMIT {
                                return Ok(None);
                            }
                            at = above;
                        }
                        Ok(Some(first))
                    })?
                    .flatten();
                    if let Some(parent) = parent {
                        out.push(Target::Key(u128::from(parent)));
                    }
                }
            }
        }
        Ok(out)
    }

    /// SECTION-SCOPE 3.2's ask, after a publish: each key a present unit owes that was not asked
    /// in this stretch is asked, a `look` by a listing of it alone, a blind or nowhere one by a
    /// deep listing; one a queued folder above it will reach waits, unmarked. A unit being listed
    /// whole asks nothing yet. A key no longer owed ends its stretch. Answers whether anything was
    /// asked.
    fn sync_owed(&mut self, store: &dyn Storage) -> Result<bool, StoreError> {
        let mut asked = false;
        for (id, follow) in self.units.iter_mut() {
            if !follow.info.present {
                continue;
            }
            let Some(tree) = self.index.tree(*id) else {
                continue;
            };
            follow.asked.retain(|key, _| tree.owes(*key));
            if follow.crawl.comparing() || tree.owed.is_empty() {
                continue;
            }
            let (Some(tables), Some(scope)) = (self.index.tables(*id), self.index.unit_scope(*id))
            else {
                continue;
            };
            let crawl = &follow.crawl;
            let asked_map = &follow.asked;
            let found = guarded(|| {
                let read = tables.read(store)?;
                let look = Look {
                    read: &read,
                    tree: &tree,
                    scope: &scope,
                };
                let mut out = Vec::new();
                for &key in &tree.owed {
                    let Some(debt) = tree.debt(&read.base, key) else {
                        continue;
                    };
                    if asked_map.get(&key) == Some(&debt) {
                        continue;
                    }
                    out.push((key, debt, look.ask(key, crawl)));
                }
                Ok(out)
            })?;
            for (key, debt, ask) in found.unwrap_or_default() {
                match ask {
                    Ask::Wait => {
                        follow.asked.remove(&key);
                    }
                    // A folder the pending set holds is listed again by its retry, once its busy
                    // name may have freed: a listing now reads the same busy name (seed 675).
                    Ask::Alone if follow.pending.get(key).is_some() => {
                        follow.asked.remove(&key);
                    }
                    Ask::Deep => {
                        follow.crawl.push_deep(key);
                        follow.asked.insert(key, debt);
                        asked = true;
                    }
                    Ask::Alone => {
                        follow.owed.push((Target::Key(u128::from(key)), false));
                        follow.asked.insert(key, debt);
                        asked = true;
                    }
                }
            }
            told(&mut self.index, follow);
        }
        Ok(asked)
    }

    /// The units the index withdrew are listed again whole: at once the first time in this
    /// process, and after `REBUILD_BACKOFF_MS` each time after (C4A4 a2); their pending and asked
    /// sets go with them. Answers whether any was.
    fn withdrawn(&mut self, now: u64) -> bool {
        let ids = self.index.take_withdrawn();
        for id in &ids {
            self.forget_unit(*id);
            let Some(follow) = self.units.get_mut(id) else {
                continue;
            };
            follow.withdrawals += 1;
            follow.pending = PendingSet::new(self.bounds.pending);
            follow.asked.clear();
            if follow.withdrawals == 1 {
                compare(&mut self.index, follow);
            } else {
                let at = (follow.withdrawals as usize - 2).min(REBUILD_BACKOFF_MS.len() - 1);
                follow.recrawl_at = Some(now + REBUILD_BACKOFF_MS[at]);
                follow.crawl = Default::default();
                told(&mut self.index, follow);
            }
        }
        !ids.is_empty()
    }

    /// A present unit starts: its source resumes at its durable cursor and is armed. It is listed
    /// whole when it has no cursor, is a watch unit (a watch replays nothing), its last `COMMIT`
    /// says a compare crawl ran, or it was last crawled whole under other versions or switches
    /// (R7 5.3, D332). Otherwise each placed refused folder it holds is owed a listing of it
    /// alone, asked once at each start (R7 5.1, K21), a rule change's deep listing its absence
    /// cut short goes on (D329; after a stop the pending set lists it), and, the rules on, every
    /// repository the index holds is followed from now (D330).
    fn arrive<P: Platform>(&mut self, io: &mut P, id: UnitId) -> Result<(), StoreError> {
        let cursor = self.index.cursor(id);
        let crawling = self
            .index
            .kept(id)
            .is_some_and(|kept| kept.flags & COMMIT_CRAWL != 0);
        let stale = self.stale_versions(id);
        let mode = self.mode();
        let Some(follow) = self.units.get_mut(&id) else {
            return Ok(());
        };
        io.resume(id, cursor);
        follow.read = cursor;
        let watch = follow.info.source == SourceKind::Watch;
        if cursor.is_none() || crawling || watch || stale {
            compare(&mut self.index, follow);
        }
        let whole = follow.crawl.comparing();
        let mount = follow.info.display.clone();
        io.arm(id, mode);
        if !whole {
            let refused = refused_of(&self.index, io.stored(), id)?;
            if let Some(follow) = self.units.get_mut(&id) {
                let asks = refused
                    .into_iter()
                    .map(|key| (Target::Key(u128::from(key)), false));
                follow.owed.extend(asks);
                let cut: Vec<u64> = follow
                    .deep_owed
                    .iter()
                    .copied()
                    .filter(|key| follow.pending.get(*key).is_none())
                    .collect();
                for key in cut {
                    follow.crawl.push_deep(key);
                }
                told(&mut self.index, follow);
            }
            // The repositories the index holds: a listing would meet each only when something
            // in it changes, so each is read once now (D330). With the rules off none is
            // followed, and the base is not passed over for them (D332).
            if self.inputs.filters.skips.rules {
                for (key, names) in repositories_of(&self.index, io.stored(), id)? {
                    self.seed(io, (id, key), &mount, &names);
                }
            }
        }
        Ok(())
    }

    fn follow(&self, info: UnitInfo) -> Follow {
        Follow {
            info,
            crawl: CrawlState::default(),
            cache: RuleCache::new(self.global.clone()),
            pending: PendingSet::new(self.bounds.pending),
            asked: HashMap::new(),
            read: None,
            owed: Vec::new(),
            since: 0,
            busy_paths: Vec::new(),
            withdrawals: 0,
            recrawl_at: None,
            deep_owed: BTreeSet::new(),
        }
    }

    /// Whether a unit was last crawled whole under other versions than the scope's (R7 5.3),
    /// other switches than the follower's (D332), or other global excludes than the follower
    /// read (D334): those changed before a stop whose record no batch had acted on.
    fn stale_versions(&self, id: UnitId) -> bool {
        let scope = self.index.scope();
        let skips = self.inputs.filters.skips;
        let global = fingerprint(&self.global_read);
        self.index.unit_scope(id).is_some_and(|stored| {
            stored.noise_version != scope.noise_version
                || stored.defaults_version != scope.defaults_version
                || stored.skips != skips
                || stored.global != global
        })
    }

    fn mode(&self) -> Arm {
        if self.shown {
            Arm::Shown
        } else {
            Arm::Hidden
        }
    }

    /// Step 8 (SECTION-SCOPE 6.2, C4A4 b6): the one timer, for every unit at once, at the
    /// earliest of the index's ask and each present unit's held re-crawl; none when nothing waits
    /// for a time.
    fn arm_timer<P: Platform>(&self, io: &mut P) {
        let now = io.clock_now_ms();
        let held = self
            .units
            .values()
            .filter(|follow| follow.info.present)
            .filter_map(|follow| follow.recrawl_at);
        let at = self.index.next_wake(now).into_iter().chain(held).min();
        io.set_retry_timer(at);
    }

    /// Which rule inputs no listing sees a unit's records may have changed (C5a.9 findings 2 and
    /// 3): the repositories whose exclude is read through a folder a record names as its parent
    /// or its own folder (by key on a journal unit, by path on a watch unit), or a folder between
    /// `.git` and one as its own folder alone, each once, and whether one names a folder a global
    /// input lies in.
    fn heard(&self, id: UnitId, records: &[Changed]) -> (Vec<(UnitId, u64)>, bool) {
        let mut repos: Vec<(UnitId, u64)> = Vec::new();
        let mut global = false;
        for record in records {
            let own = record.own.as_ref().map(|own| (own, true));
            for (target, is_own) in std::iter::once((&record.parent, false)).chain(own) {
                let matched = self
                    .watched
                    .iter()
                    .filter(|watched| watched.unit == id && (is_own || !watched.own_only));
                for watched in matched {
                    let named = match target {
                        Target::Key(key) => *key as u64 == watched.key,
                        Target::Path(names) => same_names(names, &watched.names),
                    };
                    if !named {
                        continue;
                    }
                    match watched.repo {
                        Some(repo) if !repos.contains(&repo) => repos.push(repo),
                        Some(_) => {}
                        None => global = true,
                    }
                }
            }
        }
        (repos, global)
    }

    /// When a target rule-input folder probed `Found::Gone`, an NTFS `CaseFlagClear` on a
    /// `case_sensitive` ancestor emits no journal record, so a later write inside the now-reachable
    /// folder names a folder key not in `self.watched` (V5 seed 26). Checks `records` on `id`
    /// against `self.missing`: triggers only for unplaced folders (e.g. hidden `.config\git`) or
    /// placed folders whose path case-folds equal to a missing target, keeping normal indexed edits
    /// at zero probes.
    fn heard_missing<P: Platform>(
        &self,
        io: &mut P,
        id: UnitId,
        records: &[Changed],
        repos: &mut Vec<(UnitId, u64)>,
        global: &mut bool,
    ) {
        let missing_here: Vec<&Missing> = self.missing.iter().filter(|m| m.unit == id).collect();
        if missing_here.is_empty() {
            return;
        }
        let tree = self.index.tree(id);
        let tables = self.index.tables(id);
        let note = |m: &Missing, repos: &mut Vec<(UnitId, u64)>, global: &mut bool| match m.repo {
            Some(repo) if !repos.contains(&repo) => repos.push(repo),
            Some(_) => {}
            None => *global = true,
        };
        let matches_missing = |names: &[Vec<u16>], m: &Missing| {
            same_names(names, &m.names)
                || (!names.is_empty()
                    && names.len() < m.names.len()
                    && same_names(names, &m.names[..names.len()]))
        };
        let mut hit_unplaced = false;
        let _ = guarded(|| {
            let read = match tables {
                Some(t) => Some(t.read(io.stored())?),
                None => None,
            };
            for record in records {
                let own = record.own.as_ref();
                for target in std::iter::once(&record.parent).chain(own) {
                    match target {
                        Target::Path(names) => {
                            for m in &missing_here {
                                if matches_missing(names, m) {
                                    note(m, repos, global);
                                }
                            }
                        }
                        Target::Key(key) => {
                            let key = *key as u64;
                            let placed = read
                                .as_ref()
                                .zip(tree.as_ref())
                                .is_some_and(|(r, tr)| tr.is_placed(&r.base, key));
                            if !placed {
                                hit_unplaced = true;
                            } else if let Some((r, tr)) = read.as_ref().zip(tree.as_ref()) {
                                if let Some(parts) = tr.path(&r.base, key) {
                                    let utf16: Vec<Vec<u16>> = parts
                                        .iter()
                                        .map(|p| {
                                            String::from_utf8_lossy(p).encode_utf16().collect()
                                        })
                                        .collect();
                                    for m in &missing_here {
                                        if matches_missing(&utf16, m) {
                                            note(m, repos, global);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        });
        if hit_unplaced {
            for m in &missing_here {
                note(m, repos, global);
            }
        }
    }

    /// The repositories a record may have changed the exclude of are read again (R7 5.3): one
    /// that reads otherwise, or was read at a start and by no record since (`seeded`), forgets
    /// its rule files, which a wake's own listing inside it would read first, and is listed deep.
    fn reread<P: Platform>(&mut self, io: &mut P, repos: Vec<(UnitId, u64)>) {
        for at in repos {
            let Some(path) = self.repos.get(&at).map(|repo| repo.path.clone()) else {
                continue;
            };
            let read = {
                let reader = OnDisk::new(&mut *io, &self.mounts);
                exclude_read(&path, &reader)
            };
            if read.0.is_empty() {
                // No `.git` there now: no exclude to follow, and the folder's own listing reads
                // its rules again (C5a's P14).
                self.let_go(at);
                continue;
            }
            let seeded = self.repos.get(&at).is_some_and(|repo| repo.seeded);
            let chain = read.0.clone();
            let changed = self.repo_read(io, at, path.clone(), read, false);
            if changed || seeded {
                self.deep(at, true);
            } else {
                // Even when the exclude reads the same, advance fallback watches into any newly
                // created/reachable folder along the chain (e.g. `mkdir .git\info`).
                self.watch_repo(io, at, &path, &chain);
            }
        }
    }

    /// Like [`Engine::reread`], for records whose parent is an unlisted `own_only` watched
    /// ancestor (e.g. `.git`, V5 seed 684): starts a deep crawl only when the exclude bytes or
    /// chain actually changed (or `.git` vanished), preserving `repo.seeded` on no-op writes such
    /// as `.git/index.lock` so routine git activity after open does not trigger spurious crawls.
    fn reread_if_changed<P: Platform>(&mut self, io: &mut P, repos: Vec<(UnitId, u64)>) {
        for at in repos {
            let Some((path, seeded)) = self
                .repos
                .get(&at)
                .map(|repo| (repo.path.clone(), repo.seeded))
            else {
                continue;
            };
            let read = {
                let reader = OnDisk::new(&mut *io, &self.mounts);
                exclude_read(&path, &reader)
            };
            if read.0.is_empty() {
                self.let_go(at);
                self.deep(at, true);
                continue;
            }
            let chain = read.0.clone();
            let changed = self.repo_read(io, at, path.clone(), read, seeded);
            if changed {
                if let Some(repo) = self.repos.get_mut(&at) {
                    repo.seeded = false;
                }
                self.deep(at, true);
            } else {
                self.watch_repo(io, at, &path, &chain);
            }
        }
    }

    /// Follows a repository the index holds at a unit's start (D330): its exclude read once at
    /// its path, mount first, as a listing that met it would read it. A name that is not
    /// Unicode spells no path, and that repository waits for a listing.
    fn seed<P: Platform>(&mut self, io: &mut P, at: (UnitId, u64), mount: &str, names: &[Vec<u8>]) {
        let mut s = format!("{mount}\\");
        for name in names {
            let Some(text) = records::text(name) else {
                return;
            };
            if !s.ends_with('\\') {
                s.push('\\');
            }
            s.push_str(text);
        }
        let path = PathBuf::from(s);
        let read = {
            let reader = OnDisk::new(&mut *io, &self.mounts);
            exclude_read(&path, &reader)
        };
        let stored = self
            .index
            .unit_scope(at.0)
            .and_then(|scope| scope.repos.get(&at.1).copied());
        if read.0.is_empty() {
            if stored.is_some() {
                self.deep(at, true);
            }
            return;
        }
        let digest = repo_fingerprint(&read.0, read.1.as_deref());
        let changed = self.repo_read(io, at, path, read, true);
        if changed || stored != Some(digest) {
            self.deep(at, true);
        }
    }

    /// Lets go of a unit's repositories and the folders their excludes are read through, as the
    /// unit goes or is withdrawn: its next start or crawl learns them again. A global input's
    /// folder stays: the inputs are learned at open and at their change alone.
    fn forget_unit(&mut self, id: UnitId) {
        self.repos.retain(|at, _| at.0 != id);
        self.watched
            .retain(|watched| watched.repo.is_none_or(|at| at.0 != id));
        self.unlearned
            .retain(|wanted| wanted.repo.is_none_or(|at| at.0 != id));
    }

    /// Lets go of a repository that holds no `.git` now, and of the folders its exclude was read
    /// through; one not followed costs one lookup.
    fn let_go(&mut self, at: (UnitId, u64)) {
        if self.repos.remove(&at).is_some() {
            self.watched.retain(|watched| watched.repo != Some(at));
            self.unlearned.retain(|wanted| wanted.repo != Some(at));
            self.missing.retain(|m| m.repo != Some(at));
        }
    }

    /// How many repositories' excludes the follower follows.
    pub fn repositories(&self) -> usize {
        self.repos.len()
    }

    /// What each unit's listings met since the last batch (`RuleCache::take_met`): a repository
    /// met for the first time is kept and the folders its exclude is read through are learned;
    /// one whose exclude reads otherwise than it did is listed deep; a repository whose own
    /// folder's rule files now hold no `.git` (renamed away, as Explorer's delete does) is let go
    /// (D331 item 4).
    fn learn<P: Platform>(&mut self, io: &mut P) {
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let Some(follow) = self.units.get_mut(&id) else {
                continue;
            };
            let met = follow.cache.take_met();
            for (key, rules) in met {
                let Some(rules) = rules else {
                    self.let_go((id, key));
                    continue;
                };
                let read = (
                    rules.chain().to_vec(),
                    rules.exclude().map(|bytes| bytes.to_vec()),
                );
                // A listing that meets a seeded repository keeps it seeded: one of its folder alone
                // lists no row below it again.
                let seeded = self.repos.get(&(id, key)).is_some_and(|repo| repo.seeded);
                if self.repo_read(io, (id, key), rules.path().to_path_buf(), read, seeded) {
                    self.deep((id, key), false);
                }
            }
        }
    }

    /// Keeps what a repository's exclude was read through and its bytes, with its folder's path
    /// and whether it is `seeded`; when they are new or differ, the folders it is read through
    /// are learned again. Answers whether a repository it knew reads otherwise now.
    fn repo_read<P: Platform>(
        &mut self,
        io: &mut P,
        at: (UnitId, u64),
        path: PathBuf,
        read: (Vec<PathBuf>, Option<Vec<u8>>),
        seeded: bool,
    ) -> bool {
        let (chain, exclude) = read;
        let known = self
            .repos
            .get(&at)
            .map(|repo| repo.chain == chain && repo.exclude == exclude);
        if known != Some(true) {
            self.watch_repo(io, at, &path, &chain);
        }
        self.repos.insert(
            at,
            Repo {
                path,
                chain,
                exclude,
                seeded,
            },
        );
        known == Some(false)
    }

    /// Learns by probe the folders a repository's exclude is read through (`chain`), each once,
    /// in place of those learned before, falling back to the nearest existing ancestor when a
    /// folder does not exist yet, then watching strict ancestors above each learned folder with
    /// `own_only: true` (CHECK-DELTA-C5-3 m1, seed 195, V5 seed 26). Its own folder is skipped:
    /// its records list it, and its listing reads the chain again.
    fn watch_repo<P: Platform>(
        &mut self,
        io: &mut P,
        at: (UnitId, u64),
        path: &Path,
        chain: &[PathBuf],
    ) {
        let (before, others): (Vec<Watched>, Vec<Watched>) = std::mem::take(&mut self.watched)
            .into_iter()
            .partition(|watched| watched.repo == Some(at));
        self.watched = others;
        self.unlearned.retain(|wanted| wanted.repo != Some(at));
        self.missing.retain(|m| m.repo != Some(at));
        let own =
            OnDisk::new(&mut *io, &self.mounts)
                .locate(path)
                .map(|(unit, mut names, last)| {
                    names.push(last);
                    (unit, names)
                });
        self.learn_files(io, &before, chain, Some(at), own.as_ref());
    }

    /// Learns by probe the folders the global inputs lie in (each config `rules::global` read,
    /// and the excludes file), falling back to the nearest existing ancestor when a target folder
    /// is missing or unreachable (V5 seed 26) and watching strict ancestors with `own_only: true`.
    /// Inputs outside every unit are not followed.
    fn learn_global<P: Platform>(&mut self, io: &mut P) {
        let (others, before): (Vec<Watched>, Vec<Watched>) = std::mem::take(&mut self.watched)
            .into_iter()
            .partition(|watched| watched.repo.is_some());
        self.watched = others;
        self.unlearned.retain(|wanted| wanted.repo.is_some());
        self.missing.retain(|m| m.repo.is_some());
        let inputs = &self.global_read.inputs;
        let files: Vec<PathBuf> = inputs
            .configs
            .iter()
            .chain(&inputs.excludes)
            .cloned()
            .collect();
        self.learn_files(io, &before, &files, None, None);
    }

    /// Shared two-pass learner for `watch_repo` and `learn_global`:
    /// 1. For each input file's parent folder, probes the folder itself and walks up on
    ///    `Found::Gone` to the nearest existing ancestor, watching it with `own_only: false` so
    ///    creating/renaming/case-flipping inside it is heard.
    /// 2. Watches every strict ancestor above each learned folder with `own_only: true` so moving,
    ///    renaming, deleting, or changing case-sensitivity on an ancestor is heard without noise
    ///    from unrelated sibling files.
    fn learn_files<P: Platform>(
        &mut self,
        io: &mut P,
        before: &[Watched],
        files: &[PathBuf],
        repo: Option<(UnitId, u64)>,
        own: Option<&(UnitId, Vec<Vec<u16>>)>,
    ) {
        let mut learned: Vec<Watched> = Vec::new();
        let mut probed: Vec<(UnitId, Vec<Vec<u16>>)> = Vec::new();
        let mut there: Vec<(UnitId, Vec<Vec<u16>>)> = Vec::new();
        let is_own = |unit: UnitId, names: &[Vec<u16>]| {
            own.is_some_and(|(one, held)| *one == unit && held.as_slice() == names)
        };
        let is_probed = |probed: &[(UnitId, Vec<Vec<u16>>)], unit: UnitId, names: &[Vec<u16>]| {
            probed
                .iter()
                .any(|(one, held)| *one == unit && held.as_slice() == names)
        };

        for file in files {
            let Some((unit, names, _)) = OnDisk::new(&mut *io, &self.mounts).locate(file) else {
                continue;
            };
            for len in (0..=names.len()).rev() {
                let prefix = &names[..len];
                if is_own(unit, prefix) {
                    break;
                }
                if is_probed(&probed, unit, prefix) {
                    // Already probed with `own_only: false`; if it was found, we're covered.
                    if there
                        .iter()
                        .any(|(one, held)| *one == unit && held.as_slice() == prefix)
                    {
                        break;
                    }
                    continue;
                }
                probed.push((unit, prefix.to_vec()));
                let wanted = Unlearned {
                    unit,
                    names: prefix.to_vec(),
                    repo,
                    own_only: false,
                };
                if self.learn_one(io, before, wanted, &mut learned) {
                    if len < names.len() {
                        self.missing.push(Missing {
                            unit,
                            names: names.clone(),
                            repo,
                        });
                    }
                    there.push((unit, prefix.to_vec()));
                    break;
                }
            }
        }

        for (unit, names) in &there {
            for len in 0..names.len() {
                let anc = &names[..len];
                if is_own(*unit, anc) || is_probed(&probed, *unit, anc) {
                    continue;
                }
                probed.push((*unit, anc.to_vec()));
                let wanted = Unlearned {
                    unit: *unit,
                    names: anc.to_vec(),
                    repo,
                    own_only: true,
                };
                self.learn_one(io, before, wanted, &mut learned);
            }
        }
        self.watched.extend(learned);
    }

    /// Learns one folder a rule input lies in, into `learned` (D334): one its probe opened by its
    /// key now; one busy, refused or failed by the key learned before under the same names
    /// (`before`), else it is probed again at each wake that happens anyway (`relearn`); one gone
    /// not at all. Answers whether it may be there.
    fn learn_one<P: Platform>(
        &mut self,
        io: &mut P,
        before: &[Watched],
        wanted: Unlearned,
        learned: &mut Vec<Watched>,
    ) -> bool {
        match self.key_of(io, wanted.unit, &wanted.names) {
            Found::Key(key) => {
                learned.push(wanted.at(key));
                true
            }
            Found::Gone => false,
            Found::Unknown => {
                let old = before
                    .iter()
                    .find(|one| one.unit == wanted.unit && one.names == wanted.names)
                    .or_else(|| {
                        before.iter().find(|one| {
                            one.unit == wanted.unit && same_names(&one.names, &wanted.names)
                        })
                    });
                match old {
                    Some(old) => learned.push(wanted.at(old.key)),
                    None => self.unlearned.push(wanted),
                }
                true
            }
        }
    }

    /// The folders a rule input lies in that no probe has opened are probed again, at a wake
    /// that happens anyway (D334): one that opens is learned, and its repository is read again,
    /// or the global inputs are (`global_heard`), since a record there went unheard; one gone is
    /// let go and its repository or the global inputs are read again too, since its removal or
    /// case-rename went unheard (D342, seed 631); one still busy, refused or failed waits for
    /// the next wake.
    fn relearn<P: Platform>(&mut self, io: &mut P) {
        if self.unlearned.is_empty() {
            return;
        }
        let mut repos: Vec<(UnitId, u64)> = Vec::new();
        for wanted in std::mem::take(&mut self.unlearned) {
            match self.key_of(io, wanted.unit, &wanted.names) {
                Found::Key(key) => {
                    match wanted.repo {
                        Some(at) if !repos.contains(&at) => repos.push(at),
                        Some(_) => {}
                        None => self.global_heard = true,
                    }
                    self.watched.push(wanted.at(key));
                }
                Found::Gone => match wanted.repo {
                    Some(at) if !repos.contains(&at) => repos.push(at),
                    Some(_) => {}
                    None => self.global_heard = true,
                },
                Found::Unknown => self.unlearned.push(wanted),
            }
        }
        self.reread(io, repos);
    }

    /// What a probe says of the folder at `names` below a unit's root: the root's own key, else
    /// what `Lister::probe` answers.
    fn key_of<P: Platform>(&self, io: &mut P, unit: UnitId, names: &[Vec<u16>]) -> Found {
        let Some((last, above)) = names.split_last() else {
            return match self.units.get(&unit) {
                Some(follow) => Found::Key(follow.info.root as u64),
                None => Found::Gone,
            };
        };
        match io.probe(unit, &Target::Path(above.to_vec()), last) {
            Probed::Opened { key, .. } => Found::Key(key as u64),
            Probed::Gone(_) => Found::Gone,
            Probed::Refused | Probed::Busy | Probed::Failed(_) => Found::Unknown,
        }
    }

    /// Lists a repository deep in its unit, when present (R7 5.3), its rule files forgotten
    /// first when `forget`; the listing is kept in each `COMMIT` until it ends (D329).
    fn deep(&mut self, at: (UnitId, u64), forget: bool) {
        let Some(follow) = self
            .units
            .get_mut(&at.0)
            .filter(|follow| follow.info.present)
        else {
            return;
        };
        if forget {
            follow.cache.forget(at.1);
        }
        follow.crawl.push_deep(at.1);
        follow.deep_owed.insert(at.1);
        told(&mut self.index, follow);
    }

    /// A record named a folder a global input lies in: the inputs are read again. Only when they
    /// read otherwise than what the global excludes were built from is the global built again,
    /// the folders learned again, every unit's rule cache made new with it, and every unit
    /// crawled whole (R7 5.3; an absent one when it returns). Answers whether they read
    /// otherwise.
    fn reglobal<P: Platform>(&mut self, io: &mut P) -> bool {
        let read = {
            let reader = OnDisk::new(&mut *io, &self.mounts);
            GlobalRead::of(&self.inputs.env, &reader)
        };
        if read == self.global_read {
            // Still re-learn global watches so fallback ancestor watches advance into newly
            // created or newly reachable folders (e.g. `mkdir .config\git` or `CaseFlagClear`;
            // V5 seed 26) without triggering a compare crawl.
            self.learn_global(io);
            return false;
        }
        self.global = read.rules(&self.inputs.cwd);
        self.global_read = read;
        self.learn_global(io);
        for follow in self.units.values_mut() {
            follow.cache = RuleCache::new(self.global.clone());
            compare(&mut self.index, follow);
        }
        true
    }

    /// The rules switch flipped (D332): every repository and every folder a rule input lies in
    /// is let go, the global inputs are read again (none with the rules off) and their folders
    /// learned, and every unit's rule cache is made new. The compare crawl the flip starts meets
    /// the repositories again by listing.
    fn rerule<P: Platform>(&mut self, io: &mut P) {
        self.repos.clear();
        self.watched.clear();
        self.unlearned.clear();
        self.missing.clear();
        self.global_read = global_of(io, &self.mounts, &self.inputs);
        self.global = self.global_read.rules(&self.inputs.cwd);
        self.learn_global(io);
        for follow in self.units.values_mut() {
            follow.cache = RuleCache::new(self.global.clone());
        }
    }
}

/// The global inputs as `inputs` has them read: none with the rules off (D332), which reads
/// nothing.
fn global_of<P: Platform>(io: &mut P, mounts: &[(UnitId, String)], inputs: &Inputs) -> GlobalRead {
    if !inputs.filters.skips.rules {
        return GlobalRead::default();
    }
    let reader = OnDisk::new(&mut *io, mounts);
    GlobalRead::of(&inputs.env, &reader)
}

/// What a unit's `SCOPE` keeps of the global excludes it was crawled whole under (D334): the
/// `crc32` of their bytes, 0 for none (the rules off read none).
fn fingerprint(read: &GlobalRead) -> u32 {
    read.bytes.as_deref().map_or(0, records::crc32)
}

/// The durable digest of a repository's exclude chain and exclude bytes (D329 item 2).
fn repo_fingerprint(chain: &[PathBuf], exclude: Option<&[u8]>) -> u32 {
    let mut bytes = Vec::new();
    for path in chain {
        let text = path.to_string_lossy();
        bytes.extend((text.len() as u32).to_le_bytes());
        bytes.extend(text.as_bytes());
    }
    match exclude {
        Some(data) => {
            bytes.push(1);
            bytes.extend(data);
        }
        None => bytes.push(0),
    }
    records::crc32(&bytes)
}

/// Starts a unit's compare crawl from its root: its deep queue goes with it, which ends a deep
/// listing, and the crawl's `COMMIT`s keep the read cursor's USN now.
fn compare(index: &mut Index, follow: &mut Follow) {
    follow.since = follow.read.map_or(0, |cursor| cursor.usn);
    follow.crawl.start_compare(follow.info.root as u64);
    told(index, follow);
}

/// Tells the index whether a unit's deep listing or compare crawl runs (D323, F1.7), and lets
/// its rule cache forget the folders that hold none once both queues are idle.
fn told(index: &mut Index, follow: &mut Follow) {
    index.set_deep(follow.info.id, follow.crawl.deep_running());
    index.set_comparing(follow.info.id, follow.crawl.comparing());
    if follow.crawl.is_idle() {
        follow.cache.rest();
    }
}

/// What the last publish leaves Shut leaves a unit's sets (3.4): a pending or deep-queued key
/// whose climb from its pointer's folder meets Shut; the compare queue's too when `all` (a scope
/// change). Between scope changes a compare queue's key is judged by the listing that takes it.
fn prune(
    index: &Index,
    store: &dyn Storage,
    follow: &mut Follow,
    all: bool,
) -> Result<(), StoreError> {
    let id = follow.info.id;
    let (Some(tables), Some(tree), Some(scope)) =
        (index.tables(id), index.tree(id), index.unit_scope(id))
    else {
        return Ok(());
    };
    let pending: Vec<u64> = follow
        .pending
        .encode_keys()
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    let deep: Vec<u64> = follow.crawl.deep.keys().collect();
    let whole: Vec<u64> = if all {
        follow.crawl.compare.keys().collect()
    } else {
        Vec::new()
    };
    if pending.is_empty() && deep.is_empty() && whole.is_empty() {
        return Ok(());
    }
    let found = guarded(|| {
        let read = tables.read(store)?;
        let look = Look {
            read: &read,
            tree: &tree,
            scope: &scope,
        };
        let shut = |keys: &[u64]| -> HashSet<u64> {
            keys.iter().copied().filter(|key| look.shut(*key)).collect()
        };
        Ok((shut(&pending), shut(&deep), shut(&whole)))
    })?;
    let Some((pending, deep, whole)) = found else {
        return Ok(());
    };
    if !pending.is_empty() {
        follow.pending.prune(|key| !pending.contains(&key));
    }
    if !deep.is_empty() {
        follow.crawl.deep.retain(|key| !deep.contains(&key));
    }
    if !whole.is_empty() {
        follow.crawl.compare.retain(|key| !whole.contains(&key));
    }
    Ok(())
}

/// How deep a wake's target lies, for parents first (D331 item 3): a path by its names; a key by
/// the pointers above it to the unit's root; a key the index does not know, last.
fn depth_of(read: &Read<'_>, target: &Target) -> usize {
    match target {
        Target::Path(names) => names.len(),
        Target::Key(key) => {
            let mut at = *key as u64;
            if read.header(at).is_none() {
                return usize::MAX;
            }
            let mut hops = 0;
            while let Some((parent, _)) = read.pointer(at) {
                if parent == 0 || hops >= CLIMB_LIMIT {
                    break;
                }
                at = parent;
                hops += 1;
            }
            hops
        }
    }
}

/// Targets each once, in the order first asked, deep when any asked deep.
fn merged(targets: Vec<(Target, bool)>) -> Vec<(Target, bool)> {
    let mut at: HashMap<Target, usize> = HashMap::new();
    let mut out: Vec<(Target, bool)> = Vec::new();
    for (target, deep) in targets {
        match at.get(&target) {
            Some(found) => out[*found].1 |= deep,
            None => {
                at.insert(target.clone(), out.len());
                out.push((target, deep));
            }
        }
    }
    out
}

fn metas_of(derived: &[UnitInfo]) -> Vec<UnitMeta> {
    derived
        .iter()
        .map(|info| UnitMeta {
            id: info.id,
            mount: info.display.clone(),
            root: info.root as u64,
            present: info.present,
            time_bias: info.time_bias,
        })
        .collect()
}

fn mounts_of(derived: &[UnitInfo]) -> Vec<(UnitId, String)> {
    derived
        .iter()
        .map(|info| (info.id, info.display.clone()))
        .collect()
}

/// A pending set's keys (`(key, deep)`, in key order) with each of `roots` kept deep, in key order.
fn with_deep(keys: Vec<(u64, bool)>, roots: impl Iterator<Item = u64>) -> Vec<(u64, bool)> {
    let mut all: BTreeMap<u64, bool> = keys.into_iter().collect();
    for root in roots {
        all.insert(root, true);
    }
    all.into_iter().collect()
}

/// Whether two paths below a unit's root name one folder, each name compared folded.
fn same_names(one: &[Vec<u16>], two: &[Vec<u16>]) -> bool {
    one.len() == two.len()
        && one
            .iter()
            .zip(two)
            .all(|(a, b)| same_name(false, &records::wtf8(a), &records::wtf8(b)))
}

/// The placed folders of a unit whose newest header says `Refused` (SECTION-SCOPE 3.2, R7 5.1) or
/// `case_sensitive == true` (NTFS `CaseFlagClear` emits no journal record, V5 seed 194), plus
/// placed folders on a named root's way holding a refused `Probe` (`kib == 1`, D329 item 1, K21):
/// a folder with records by its newest record, every other by its base header, in key order.
fn refused_of(index: &Index, store: &dyn Storage, id: UnitId) -> Result<Vec<u64>, StoreError> {
    let (Some(tables), Some(tree), Some(scope)) =
        (index.tables(id), index.tree(id), index.unit_scope(id))
    else {
        return Ok(Vec::new());
    };
    let found = guarded(|| {
        let read = tables.read(store)?;
        let base = &read.base;
        let mut out: Vec<u64> = read
            .folders
            .values()
            .filter(|folder| {
                folder.header.outcome == Outcome::Refused || folder.header.case_sensitive
            })
            .map(|folder| folder.header.key)
            .collect();
        for ordinal in 0..base.folders() {
            let (outcome, case_sensitive) = base.folder_facts(ordinal);
            if outcome != Outcome::Refused && !case_sensitive {
                continue;
            }
            let key = base.folder_key(ordinal);
            if !read.folders.contains_key(&key) {
                out.push(key);
            }
        }
        for root_path in &scope.scope.roots {
            let mut at = tree.root;
            for next in &root_path.names {
                if !tree.is_placed(base, at) {
                    break;
                }
                let case = tree.case_of(base, at);
                let Some(content) = read.content(at) else {
                    break;
                };
                if content.iter().any(|entry| {
                    entry.kind == Kind::Probe
                        && entry.kib == 1
                        && same_name(case, &entry.name, next)
                }) {
                    out.push(at);
                    break;
                }
                let child = content.into_iter().find(|entry| {
                    entry.kind.placed()
                        && same_name(case, &entry.name, next)
                        && tree
                            .place_of(base, entry.key)
                            .is_some_and(|(parent, name)| parent == at && name == entry.name)
                });
                match child {
                    Some(entry) => at = entry.key,
                    None => break,
                }
            }
        }
        out.retain(|key| tree.is_placed(base, *key));
        out.sort_unstable();
        out.dedup();
        Ok(out)
    })?;
    Ok(found.unwrap_or_default())
}

/// The placed folders of a unit whose content holds an entry named `.git` as the folder compares
/// names, each with its names below the unit's root, in key order: the repositories the index
/// holds (D330). An entry of any kind a listing reads as `.git` counts, as the listing's rule
/// files read it (`crawl::rules_listed`): a `Rule`, a `Folder` or `File` a rule admits, and a
/// `Chain` kept for a named root below it (seed 89); a `Probe` is no listing's. Also includes
/// previously persisted repo keys from `unit_scope.repos` and any `Link`/`Partial`/`Refused`
/// folder on a named root's way (whose listing is empty and reads `.git/info/exclude` directly via
/// `rules_read` without storing a `.git` child, V5 seed 682).
fn repositories_of(
    index: &Index,
    store: &dyn Storage,
    id: UnitId,
) -> Result<Vec<(u64, Vec<Vec<u8>>)>, StoreError> {
    let (Some(tables), Some(tree)) = (index.tables(id), index.tree(id)) else {
        return Ok(Vec::new());
    };
    let scope = index.unit_scope(id);
    let found = guarded(|| {
        let read = tables.read(store)?;
        let base = &read.base;
        let git = |kind: Kind| kind != Kind::Probe;
        let mut keys: Vec<u64> = read
            .folders
            .keys()
            .filter(|key| {
                let case = read
                    .folders
                    .get(key)
                    .is_some_and(|folder| folder.header.case_sensitive);
                git_spellings(case)
                    .any(|name| read.child(*key, &name).is_some_and(|entry| git(entry.kind)))
            })
            .collect();
        let folders = base.folders();
        for ordinal in 0..folders {
            let key = base.folder_key(ordinal);
            if read.folders.contains_key(&key) {
                continue;
            }
            let case = base.folder_facts(ordinal).1;
            let held = git_spellings(case).any(|name| {
                base.child(ordinal, &name)
                    .is_some_and(|rank| git(base.entry(rank).kind))
            });
            if held {
                keys.push(key);
            }
        }
        if let Some(scope) = &scope {
            keys.extend(scope.repos.keys().copied());
            for root_path in &scope.scope.roots {
                let mut at = tree.root;
                for next in &root_path.names {
                    if !tree.is_placed(base, at) {
                        break;
                    }
                    let non_listed =
                        matches!(tree.kind_of(base, at), Some(Kind::Link | Kind::Partial))
                            || read
                                .header(at)
                                .is_some_and(|header| header.outcome != Outcome::Listed);
                    if non_listed {
                        keys.push(at);
                    }
                    let case = tree.case_of(base, at);
                    let Some(content) = read.content(at) else {
                        break;
                    };
                    let child = content.into_iter().find(|entry| {
                        entry.kind.placed()
                            && same_name(case, &entry.name, next)
                            && tree
                                .place_of(base, entry.key)
                                .is_some_and(|(parent, name)| parent == at && name == entry.name)
                    });
                    match child {
                        Some(entry) => at = entry.key,
                        None => break,
                    }
                }
            }
        }
        keys.sort_unstable();
        keys.dedup();
        Ok(keys
            .into_iter()
            .filter_map(|key| tree.path(base, key).map(|names| (key, names)))
            .collect::<Vec<(u64, Vec<Vec<u8>>)>>())
    })?;
    Ok(found.unwrap_or_default())
}

/// The spellings of `.git` a folder takes for it: `.git` alone where it compares names exactly,
/// else each of its eight in upper and lower case, `.git` first (seed 39: `app\.GIT`).
fn git_spellings(case: bool) -> impl Iterator<Item = [u8; 4]> {
    let count: u8 = if case { 1 } else { 8 };
    (0..count).map(|mask| {
        let mut name = *b".git";
        for (at, byte) in name[1..].iter_mut().enumerate() {
            if mask & (1 << at) != 0 {
                byte.make_ascii_uppercase();
            }
        }
        name
    })
}

/// What 3.4's climb reads: a unit's tables, its published tree, and its scope and table.
struct Look<'a, 'b> {
    read: &'a Read<'b>,
    tree: &'a Tree,
    scope: &'a StoredScope,
}

impl Look<'_, '_> {
    fn placed(&self, key: u64) -> bool {
        self.tree.is_placed(&self.read.base, key)
    }

    /// The entry of `child` in `parent`'s content: under its pointer's name, else any name.
    fn held(&self, parent: u64, child: u64) -> Option<Entry> {
        let named = self
            .read
            .pointer(child)
            .and_then(|(_, name)| self.read.child(parent, &name));
        if let Some(entry) = named.filter(|entry| entry.kind.keyed() && entry.key == child) {
            return Some(entry);
        }
        let content = self.read.content(parent)?;
        content
            .into_iter()
            .find(|entry| entry.kind.keyed() && entry.key == child)
    }

    /// Whether `step` from the placed folder `at` down the climbed keys `down` (`at`'s child
    /// last) meets Shut, each name and kind as the content that holds the key gives them, else
    /// the pointer's name and `Folder` (3.4's row 2).
    fn shut_below(&self, at: u64, down: &[u64]) -> bool {
        let base = &self.read.base;
        let (scope, dates) = (&self.scope.scope, &self.scope.dates);
        let Some(mut context) = self.tree.context_of(base, scope, dates, at) else {
            return false;
        };
        let mut parent = at;
        for child in down.iter().rev() {
            let (name, kind) = match self.held(parent, *child) {
                Some(entry) => (entry.name, entry.kind),
                None => match self.read.pointer(*child) {
                    Some((_, name)) => (name, Kind::Folder),
                    None => return false,
                },
            };
            let case = self
                .read
                .header(parent)
                .is_some_and(|header| header.case_sensitive);
            context = step(scope, dates, &context, case, &name, kind).context;
            if context.role == Role::Shut {
                return true;
            }
            parent = *child;
        }
        false
    }

    /// 3.4's climb from `key`: whether a record that names it is kept. At each key, the first row
    /// that holds: a placed `key` is kept (row 4); at a placed folder above it, a Shut step down
    /// drops it (2), a current folder that does not hold the next key down drops it (3), and
    /// otherwise it is kept (4); a folder placed nowhere that is owed, queued or pending keeps it
    /// (4); one with no record and no base place, or met twice, drops it (5). Row 1 never holds
    /// here: F1.2b reads its records before it lists.
    fn keeps(&self, key: u64, queued: &dyn Fn(u64) -> bool) -> bool {
        let base = &self.read.base;
        let mut down: Vec<u64> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut at = key;
        loop {
            if !seen.insert(at) || seen.len() > CLIMB_LIMIT {
                return false;
            }
            if self.placed(at) {
                let Some(&next) = down.last() else {
                    return true;
                };
                if self.shut_below(at, &down) {
                    return false;
                }
                return !(self.tree.is_current(base, at) && self.held(at, next).is_none());
            }
            if self.tree.owes(at) || queued(at) {
                return true;
            }
            let Some((parent, _)) = self.read.pointer(at) else {
                return false;
            };
            down.push(at);
            at = parent;
        }
    }

    /// Whether what the content says of `key` may change before its folder lists: `global_heard`
    /// is set (Phase 2 `reglobal` is about to re-evaluate global rules); `key`, or any folder on
    /// its pointer chain up to `root`, is in `changed`, or is placed and owed or queued for a
    /// listing; or the pointer chain stops before `root` (unknown/never-listed, disproven
    /// pre-move pointer, or cyclic) while this unit still has work, a reshaping record in this
    /// batch, or an owed listing in the tree (V5 seeds 2709 and 5974).
    fn changed_above(
        &self,
        key: u64,
        changed: &HashSet<u64>,
        queued: &dyn Fn(u64) -> bool,
        has_work: bool,
        global_heard: bool,
    ) -> bool {
        if global_heard {
            return true;
        }
        let any_work = has_work || !changed.is_empty() || !self.tree.owed.is_empty();
        let mut seen: HashSet<u64> = HashSet::from([key]);
        let mut at = key;
        loop {
            if changed.contains(&at) {
                return true;
            }
            if self.placed(at) && (self.tree.owes(at) || queued(at)) {
                return true;
            }
            if at == self.tree.root {
                return false;
            }
            let Some((parent, _)) = self.read.pointer(at) else {
                return any_work;
            };
            if parent == 0 {
                return any_work;
            }
            // A disproven pre-move pointer (`parent` is placed and current without holding `at`)
            // tells nothing about where `at` actually lives now; treat it like `pointer == None`
            // (V5 seed 5974).
            if self.placed(parent)
                && self.tree.is_current(&self.read.base, parent)
                && self.held(parent, at).is_none()
            {
                return any_work;
            }
            if !seen.insert(parent) || seen.len() > CLIMB_LIMIT {
                return any_work;
            }
            at = parent;
        }
    }

    /// Whether the last publish leaves a pending or queued key Shut (3.4): the climb from its
    /// pointer's folder meets a placed folder whose steps down to it meet Shut. A placed key is
    /// not, nor one with no pointer; nor one the tree owes, which a current folder lists where
    /// its pointer does not say (3.1); nor a placeholder whose row shows, whose listing alone
    /// moves its row's time (D331 item 1).
    fn shut(&self, key: u64) -> bool {
        if self.placed(key) || self.tree.owes(key) || self.placeholder(key) {
            return false;
        }
        let mut down: Vec<u64> = vec![key];
        let mut seen: HashSet<u64> = HashSet::from([key]);
        let mut at = key;
        loop {
            let Some((parent, _)) = self.read.pointer(at) else {
                return false;
            };
            if !seen.insert(parent) || seen.len() > CLIMB_LIMIT {
                return false;
            }
            if self.placed(parent) {
                return self.shut_below(parent, &down);
            }
            down.push(parent);
            at = parent;
        }
    }

    /// What an owed key asks now (3.2): a `look` a listing of it alone; a blind or nowhere one a
    /// deep listing, unless a folder above it on its pointer chain waits in a queue and the key is
    /// not on a root's way (that listing reaches it; what is above a way may never list).
    fn ask(&self, key: u64, crawl: &CrawlState) -> Ask {
        match self.tree.debt(&self.read.base, key) {
            None => Ask::Wait,
            Some(Debt::Look) => Ask::Alone,
            Some(_) => {
                if self.on_a_way(key) {
                    return Ask::Deep;
                }
                let mut seen: HashSet<u64> = HashSet::from([key]);
                let mut at = key;
                while let Some((parent, _)) = self.read.pointer(at) {
                    if !seen.insert(parent) || seen.len() > CLIMB_LIMIT {
                        break;
                    }
                    if crawl.queued(parent) {
                        return Ask::Wait;
                    }
                    at = parent;
                }
                Ask::Deep
            }
        }
    }

    /// Whether a folder is on a root's way: its context, or for one placed nowhere its pointer's
    /// folder's stepped by its name as a folder, is Way or leads to a named root.
    fn on_a_way(&self, key: u64) -> bool {
        let base = &self.read.base;
        let (scope, dates) = (&self.scope.scope, &self.scope.dates);
        let context = match self.tree.context_of(base, scope, dates, key) {
            Some(context) => Some(context),
            None => self.read.pointer(key).and_then(|(parent, name)| {
                let above = self.tree.context_of(base, scope, dates, parent)?;
                let case = self
                    .read
                    .header(parent)
                    .is_some_and(|header| header.case_sensitive);
                Some(step(scope, dates, &above, case, &name, Kind::Folder).context)
            }),
        };
        context.is_some_and(|context| context.role == Role::Way || context.leads().next().is_some())
    }

    /// What records ask (3.4, 3.6), each judged by itself: the folders to list, each with whether
    /// deep, and the files whose other links a kept `DATA` record asks for.
    fn asks(
        &self,
        records: &[Changed],
        queued: &dyn Fn(u64) -> bool,
        has_work: bool,
        global_heard: bool,
        watch: bool,
    ) -> (Vec<(Target, bool)>, Vec<u128>) {
        let mut out: Vec<(Target, bool)> = Vec::new();
        let mut files: Vec<u128> = Vec::new();
        // The folders a record of these changed in their own kind, attributes, access or place:
        // the content that judges a record below one is older than the records (seed 27).
        let reshaped = Reasons::BASIC
            .with(Reasons::SECURITY)
            .with(Reasons::CREATE)
            .with(Reasons::RENAME_NEW);
        let changed: HashSet<u64> = records
            .iter()
            .filter(|record| record.reasons.any(reshaped))
            .filter_map(|record| match record.own {
                Some(Target::Key(own)) => Some(own as u64),
                _ => None,
            })
            .collect();
        for record in records {
            let reasons = record.reasons;
            // A set that holds `CREATE` or `RENAME_NEW` is deep whatever else it holds; `DELETE`
            // and `RENAME_OLD` ask nothing of the entry's own folder; `BASIC` or `SECURITY` list
            // it alone, and so does a watch's `DATA`, which does not say what changed.
            let deep = reasons.deep();
            let gone = reasons.any(Reasons::DELETE.with(Reasons::RENAME_OLD));
            let flags = Reasons::BASIC.with(Reasons::SECURITY);
            let alone =
                !deep && !gone && (reasons.any(flags) || (watch && reasons.any(Reasons::DATA)));
            match (&record.parent, &record.own) {
                (Target::Key(parent), own) => {
                    let parent = *parent as u64;
                    if !self.keeps(parent, queued) {
                        // A placeholder whose child changed is listed alone: one open, no
                        // enumeration, no recall; its own time moves its entry (D331 item 1, D330).
                        if self.placeholder(parent) {
                            out.push((record.parent.clone(), false));
                        }
                        // A file written below a folder these records changed, or one a listing
                        // still owed will judge again, may be admitted now: its other names'
                        // folders are asked, as for a kept record.
                        if reasons.any(Reasons::DATA)
                            && self.changed_above(parent, &changed, queued, has_work, global_heard)
                        {
                            files.extend(record.file);
                        }
                        continue;
                    }
                    out.push((record.parent.clone(), false));
                    if let Some(Target::Key(own)) = own {
                        let own = *own as u64;
                        let unknown = self.read.header(own).is_none();
                        let asked = (deep && (unknown || self.keeps(own, queued)))
                            || (alone && !unknown && self.keeps(own, queued));
                        if asked {
                            out.push((Target::Key(u128::from(own)), deep));
                        }
                    }
                    if reasons.any(Reasons::DATA) {
                        files.extend(record.file);
                    }
                }
                (Target::Path(names), own) => {
                    let Some((target, reached)) = self.walk(names) else {
                        continue;
                    };
                    out.push((target, false));
                    let (Some((at, context)), Some(Target::Path(own))) = (reached, own) else {
                        continue;
                    };
                    let Some(last) = own.last().filter(|_| deep || alone) else {
                        continue;
                    };
                    match self.child_named(at, last) {
                        Some(entry) => {
                            let case = self.tree.case_of(&self.read.base, at);
                            let (scope, dates) = (&self.scope.scope, &self.scope.dates);
                            let judged =
                                step(scope, dates, &context, case, &entry.name, entry.kind);
                            if judged.context.role != Role::Shut {
                                out.push((Target::Path(own.clone()), deep));
                            }
                        }
                        None if deep => out.push((Target::Path(own.clone()), true)),
                        // A folder's own change named by an 8.3 alias its parent does not hold:
                        // its parent's listing does not show what changed (its refusal, its
                        // attributes), so it is listed alone, by the path the open expands.
                        None if last.contains(&u16::from(b'~')) => {
                            out.push((Target::Path(own.clone()), false));
                        }
                        None => {}
                    }
                }
            }
        }
        (out, files)
    }

    /// A watch record's folder by its path (3.6), walked down from the unit's root through the
    /// content of each placed folder: a Shut step drops the record, and so does a current folder
    /// that holds no such name, unless the name may be an 8.3 alias (it holds `~`), which that
    /// folder's listing expands; a folder that is not current is listed itself. Answers the
    /// folder to list and, when the walk reached it by its path, its key and context.
    fn walk(&self, names: &[Vec<u16>]) -> Option<(Target, Option<(u64, Context)>)> {
        let base = &self.read.base;
        let (scope, dates) = (&self.scope.scope, &self.scope.dates);
        let mut context = start(scope, dates);
        if context.role == Role::Shut {
            return None;
        }
        let whole = Target::Path(names.to_vec());
        let mut at = self.tree.root;
        for (depth, name) in names.iter().enumerate() {
            if !self.placed(at) {
                return Some((whole, None));
            }
            if !self.tree.is_current(base, at) {
                return Some((Target::Key(u128::from(at)), None));
            }
            let Some(entry) = self.child_named(at, name) else {
                let alias = name.contains(&u16::from(b'~'));
                return alias.then_some((whole, None));
            };
            let case = self.tree.case_of(base, at);
            let judged = step(scope, dates, &context, case, &entry.name, entry.kind);
            context = judged.context;
            if context.role == Role::Shut || !entry.kind.keyed() {
                // A placeholder whose child changed is listed alone by its path: one open, no
                // enumeration, no recall; its own time moves its row (D331 item 1, D330).
                let placeholder =
                    entry.kind == Kind::Partial && judged.shows && depth + 1 == names.len();
                return placeholder.then_some((whole, None));
            }
            at = entry.key;
        }
        Some((whole, Some((at, context))))
    }

    /// Whether `key` is a placeholder whose row shows (D331 item 1): a placed, current parent
    /// holds it as `Partial`, and the step to it shows. Checks `key`'s own pointer first, then
    /// `Tree::partials` so a placeholder never listed as a folder (or dropped by an earlier
    /// rebuild and re-seen in a `REPL`) still updates its own time on child records (V5 seed 59).
    fn placeholder(&self, key: u64) -> bool {
        let check = |parent: u64| -> bool {
            let base = &self.read.base;
            if !self.placed(parent) || !self.tree.is_current(base, parent) {
                return false;
            }
            let held = self
                .held(parent, key)
                .filter(|entry| entry.kind == Kind::Partial);
            let Some(entry) = held else {
                return false;
            };
            let (scope, dates) = (&self.scope.scope, &self.scope.dates);
            let Some(context) = self.tree.context_of(base, scope, dates, parent) else {
                return false;
            };
            let case = self
                .read
                .header(parent)
                .is_some_and(|header| header.case_sensitive);
            step(scope, dates, &context, case, &entry.name, entry.kind).shows
        };
        if let Some((parent, _)) = self.read.pointer(key) {
            if check(parent) {
                return true;
            }
        }
        self.tree.partial_parents(key).any(check)
    }

    /// The entry of a folder's content named `name` as the folder compares names.
    fn child_named(&self, key: u64, name: &[u16]) -> Option<Entry> {
        let spelled = records::wtf8(name);
        if let Some(entry) = self.read.child(key, &spelled) {
            return Some(entry);
        }
        let case = self.tree.case_of(&self.read.base, key);
        let content = self.read.content(key)?;
        content
            .into_iter()
            .find(|entry| same_name(case, &entry.name, &spelled))
    }
}
