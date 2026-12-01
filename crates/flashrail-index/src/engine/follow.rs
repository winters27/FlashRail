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
//!   that happen anyway, once a summon, kept with their `deep` bit in each `COMMIT`.
//! - **A batch that appends no `REPL`** writes a `COMMIT` alone only when the crawl flag or the
//!   pending set changed, or the launcher is hidden and the journal ran `HIDDEN_CURSOR_ADVANCE`
//!   past the durable cursor (STORAGE-M11).
//! - **One timer** for every unit: at the end of each call, the earliest of the index's ask
//!   (`Index::next_wake`) and a withdrawn unit's held re-crawl, else none.
//! - `Index::set_deep` is told after every change of a unit's queues (D323).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use flashrail_match::rules::Env;
use ignore::gitignore::Gitignore;

use super::crawl::{
    global_rules, step_chunk, ChunkOutcome, CrawlState, Filters, OnDisk, RuleCache, Site,
};
use super::index::{guarded, Bounds, Index, Kept, Scope, UnitBatch, UnitMeta};
use super::pending::PendingSet;
use super::publish::Search;
use super::records::{self, Entry, Kind, COMMIT_CRAWL};
use super::retry::REBUILD_BACKOFF_MS;
use super::scope::{start, step, Context, Role, StoredScope};
use super::tables::Read;
use super::tree::{same_name, Debt, Tree};
use crate::platform::{
    Arm, Change, ChangeSource, Changed, Cursor, EngineIo, Lister, Reasons, SourceKind, Storage,
    StoreError, Target, UnitId, UnitInfo, Volumes,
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

/// What the follower filters by besides the scope (SECTION-SCOPE 3.2): the noise names, and
/// where the global excludes are found.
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
    /// The owed keys asked in their stretch of being owed (SECTION-SCOPE 3.2, D25).
    asked: HashSet<u64>,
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
}

/// What a unit's part of a wake listed.
struct Chunk {
    /// The wake's own targets, each with whether deep.
    wake: Vec<(Target, bool)>,
    outcome: ChunkOutcome,
    /// Whether its source answered records or a gap.
    heard: bool,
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
    bounds: Bounds,
    shown: bool,
}

impl Engine {
    /// Opens the index over the units derivation finds (SECTION-SCOPE 1.4), reads the global
    /// excludes, and starts each present unit (`arrive`). Each unit's pending set comes back from
    /// its last `COMMIT`, due now; what the first publish owes is asked.
    pub fn open<P: Platform>(
        io: &mut P,
        owner: u32,
        scope: Scope,
        inputs: Inputs,
        bounds: Bounds,
    ) -> Result<Engine, StoreError> {
        let derived = io.derive();
        let index = Index::open(io, owner, scope, bounds, metas_of(&derived))?;
        let mounts = mounts_of(&derived);
        let global = {
            let reader = OnDisk::new(&mut *io, &mounts);
            global_rules(&inputs.env, &inputs.cwd, &reader)
        };
        let mut engine = Engine {
            index,
            units: BTreeMap::new(),
            mounts,
            inputs,
            global,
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
            }
            engine.units.insert(id, follow);
            if present {
                engine.arrive(io, id);
            }
        }
        engine.sync_owed(io.stored())?;
        engine.arm_timer(io);
        Ok(engine)
    }

    pub fn search(&self) -> Search {
        self.index.search()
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
        // Every pending folder is due now: the wake that tries them is asked for now
        // (CHECK-DELTA-C5B B3).
        let due = self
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

    /// The core's new settings and noise names (SECTION-SCOPE 1.4, 3.5): the index compares and
    /// publishes, and nothing is crawled for it but where the noise names changed or a unit was
    /// last crawled whole under other versions, which crawls that unit whole (R7 5.3). What the
    /// publish leaves Shut leaves the queues and the pending set (3.4), and its debts are asked.
    pub fn apply_scope<P: Platform>(
        &mut self,
        io: &mut P,
        scope: Scope,
        filters: Filters,
    ) -> Result<(), StoreError> {
        let renoised = filters != self.inputs.filters;
        self.inputs.filters = filters;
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
        self.index.set_units(io, metas_of(&derived))?;
        self.mounts = mounts_of(&derived);
        for info in derived {
            let id = info.id;
            let present = info.present;
            let was = self.units.get(&id).is_some_and(|follow| follow.info.present);
            match self.units.get_mut(&id) {
                Some(follow) => follow.info = info,
                None => {
                    let follow = self.follow(info);
                    self.units.insert(id, follow);
                }
            }
            if present && !was {
                self.arrive(io, id);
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
        io.begin_batch();
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        let mut chunks: Vec<(UnitId, Chunk)> = Vec::new();
        let mut lost = false;
        for id in ids {
            match self.unit_chunk(io, id, now, &mut lost) {
                Ok(Some(chunk)) => {
                    worked |= chunk.heard || !chunk.outcome.listings.is_empty();
                    chunks.push((id, chunk));
                }
                Ok(None) => {}
                Err(error) => {
                    self.undo(io, chunks);
                    return Err(error);
                }
            }
        }
        // One batch for every unit (design 4.1): each `COMMIT` keeps what the unit's pending set
        // and crawl flag will be once it lands.
        let mut batches: Vec<UnitBatch> = Vec::new();
        let mut kept: BTreeMap<UnitId, (Kept, bool)> = BTreeMap::new();
        let mut after: BTreeMap<UnitId, (PendingSet, bool, Vec<u64>)> = BTreeMap::new();
        for (id, chunk) in &mut chunks {
            let id = *id;
            let follow = &self.units[&id];
            let mut pending = follow.pending.clone();
            let outcome = &chunk.outcome;
            for key in &outcome.resolved {
                pending.resolve(*key);
            }
            for target in &outcome.gone {
                if let Target::Key(key) = target {
                    pending.resolve(*key as u64);
                }
            }
            for key in &outcome.refused {
                pending.mark_refused(*key);
            }
            let mut overflowed = false;
            for (key, deep) in &outcome.busy {
                overflowed |= pending.mark_busy(*key, *deep, now);
            }
            // Past `Bounds.pending` the unit is crawled whole: its `COMMIT` keeps the crawl flag
            // and no key (R7 5.1).
            let over = pending.len() > self.bounds.pending;
            let comparing = over || follow.crawl.comparing_after(outcome);
            let keys = if over {
                Vec::new()
            } else {
                pending.encode_keys()
            };
            let keep = Kept {
                flags: if comparing { COMMIT_CRAWL } else { 0 },
                since: if comparing { follow.since } else { 0 },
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
            let force = keep != durable || far;
            // A compare crawl that ends with this batch: its `SCOPE` takes the versions in force.
            if follow.crawl.comparing() && !comparing {
                self.index.crawled_whole(id);
            }
            let listings = std::mem::take(&mut chunk.outcome.listings);
            // A folder listed before its own parent in this chunk is placed after its listing: if
            // it stays owed, its stretch begins again (D331 item 3's second guard).
            let at: HashMap<u64, usize> = listings
                .iter()
                .enumerate()
                .map(|(n, listed)| (listed.header.key, n))
                .collect();
            let early: Vec<u64> = listings
                .iter()
                .enumerate()
                .filter(|(n, listed)| at.get(&listed.header.parent).is_some_and(|parent| parent > n))
                .map(|(_, listed)| listed.header.key)
                .collect();
            if !listings.is_empty() || force {
                batches.push(UnitBatch {
                    unit: id,
                    listings,
                    cursor: follow.read,
                });
                kept.insert(id, (keep, force));
            }
            after.insert(id, (pending, overflowed, early));
        }
        let landed = if batches.is_empty() {
            Ok(false)
        } else {
            self.index.batch_kept(io, batches, &kept)
        };
        match landed {
            Ok(appended) => {
                worked |= appended;
                for (id, chunk) in chunks {
                    if let Some((pending, overflowed, early)) = after.remove(&id) {
                        self.landed(io.stored(), id, chunk, pending, overflowed, early)?;
                    }
                }
            }
            Err(StoreError::Stopped) => return Err(StoreError::Stopped),
            Err(error) => {
                self.undo(io, chunks);
                return Err(error);
            }
        }
        if lost {
            self.volumes_changed(io)?;
            worked = true;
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

    /// One present unit's part of a wake up to its batch: its source read, then armed (before any
    /// listing, so a change made while they run has a record: H3; a watch that overflowed is armed
    /// again here, ORDER M13); its records judged; then one chunk of the wake's own listings (what
    /// the records asked, each due retry, what the last wake left owed) and of the queues. `None`
    /// for a unit absent, and for one whose root died under a failed listing (`lost` is set).
    fn unit_chunk<P: Platform>(
        &mut self,
        io: &mut P,
        id: UnitId,
        now: u64,
        lost: &mut bool,
    ) -> Result<Option<Chunk>, StoreError> {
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
            // History was lost: the source starts again at its end and the unit is listed whole.
            Change::Gap(_) => {
                io.resume(id, None);
                follow.read = None;
                compare(&mut self.index, follow);
                Vec::new()
            }
            Change::Unavailable(_) => {
                heard = false;
                Vec::new()
            }
        };
        io.arm(id, mode);
        let asks = self.judged(io, id, &records)?;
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
        wake.extend(due.into_iter().map(|(key, deep)| (Target::Key(u128::from(key)), deep)));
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
                follow.owed = wake;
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
                follow.owed = wake;
                told(&mut self.index, follow);
                return Err(error);
            }
        };
        if outcome.any_failed && !io.root_alive(id) {
            // The unit went under its listings (5.1): nothing of the chunk is appended, and the
            // units are derived again.
            follow.crawl.rollback(&outcome);
            follow.owed = wake;
            told(&mut self.index, follow);
            *lost = true;
            return Ok(None);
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
        let watch = follow.info.source == SourceKind::Watch;
        let first = guarded(|| {
            let read = tables.read(io.stored())?;
            let look = Look {
                read: &read,
                tree: &tree,
                scope: &scope,
            };
            Ok(look.asks(records, &queued, watch))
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
    fn landed(
        &mut self,
        store: &dyn Storage,
        id: UnitId,
        chunk: Chunk,
        pending: PendingSet,
        overflowed: bool,
        early: Vec<u64>,
    ) -> Result<(), StoreError> {
        let parents = self.parents_of(store, id, &chunk.outcome.gone)?;
        let Some(follow) = self.units.get_mut(&id) else {
            return Ok(());
        };
        follow.crawl.apply(&chunk.outcome);
        follow.pending = pending;
        follow.asked.retain(|key| !early.contains(key));
        if overflowed && !follow.crawl.comparing() {
            compare(&mut self.index, follow);
        }
        follow.busy_paths.extend(chunk.outcome.busy_paths.iter().cloned());
        follow.owed.extend(parents.into_iter().map(|target| (target, false)));
        prune(&self.index, store, follow, false)?;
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
            let owed = std::mem::take(&mut follow.owed);
            follow.owed = merged([chunk.wake, owed].concat());
            io.resume(id, durable);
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
                    let pointer = guarded(|| Ok(tables.read(store)?.pointer(key)))?.flatten();
                    if let Some((parent, _)) = pointer.filter(|(parent, _)| *parent != 0) {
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
            follow.asked.retain(|key| tree.owes(*key));
            if follow.crawl.comparing() {
                continue;
            }
            let fresh: Vec<u64> = tree
                .owed
                .iter()
                .copied()
                .filter(|key| !follow.asked.contains(key))
                .collect();
            if fresh.is_empty() {
                continue;
            }
            let (Some(tables), Some(scope)) = (self.index.tables(*id), self.index.unit_scope(*id))
            else {
                continue;
            };
            let crawl = &follow.crawl;
            let found = guarded(|| {
                let read = tables.read(store)?;
                let look = Look {
                    read: &read,
                    tree: &tree,
                    scope: &scope,
                };
                Ok(fresh
                    .iter()
                    .map(|key| (*key, look.ask(*key, crawl)))
                    .collect::<Vec<(u64, Ask)>>())
            })?;
            for (key, ask) in found.unwrap_or_default() {
                match ask {
                    Ask::Wait => {}
                    Ask::Deep => {
                        follow.crawl.push_deep(key);
                        follow.asked.insert(key);
                        asked = true;
                    }
                    Ask::Alone => {
                        follow.owed.push((Target::Key(u128::from(key)), false));
                        follow.asked.insert(key);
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
    /// says a compare crawl ran, or it was last crawled whole under other versions (R7 5.3).
    fn arrive<P: Platform>(&mut self, io: &mut P, id: UnitId) {
        let cursor = self.index.cursor(id);
        let crawling = self
            .index
            .kept(id)
            .is_some_and(|kept| kept.flags & COMMIT_CRAWL != 0);
        let stale = self.stale_versions(id);
        let mode = self.mode();
        let Some(follow) = self.units.get_mut(&id) else {
            return;
        };
        io.resume(id, cursor);
        follow.read = cursor;
        let watch = follow.info.source == SourceKind::Watch;
        if cursor.is_none() || crawling || watch || stale {
            compare(&mut self.index, follow);
        }
        io.arm(id, mode);
    }

    fn follow(&self, info: UnitInfo) -> Follow {
        Follow {
            info,
            crawl: CrawlState::default(),
            cache: RuleCache::new(self.global.clone()),
            pending: PendingSet::new(self.bounds.pending),
            asked: HashSet::new(),
            read: None,
            owed: Vec::new(),
            since: 0,
            busy_paths: Vec::new(),
            withdrawals: 0,
            recrawl_at: None,
        }
    }

    /// Whether a unit was last crawled whole under other versions than the scope's (R7 5.3).
    fn stale_versions(&self, id: UnitId) -> bool {
        let scope = self.index.scope();
        self.index.unit_scope(id).is_some_and(|stored| {
            stored.noise_version != scope.noise_version
                || stored.defaults_version != scope.defaults_version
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
}

/// Starts a unit's compare crawl from its root: its deep queue goes with it, which ends a deep
/// listing, and the crawl's `COMMIT`s keep the read cursor's USN now.
fn compare(index: &mut Index, follow: &mut Follow) {
    follow.since = follow.read.map_or(0, |cursor| cursor.usn);
    follow.crawl.start_compare(follow.info.root as u64);
    told(index, follow);
}

/// Tells the index whether a unit's deep listing runs (D323), and lets its rule cache forget the
/// folders that hold none once both queues are idle.
fn told(index: &mut Index, follow: &mut Follow) {
    index.set_deep(follow.info.id, follow.crawl.deep_running());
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
        })
        .collect()
}

fn mounts_of(derived: &[UnitInfo]) -> Vec<(UnitId, String)> {
    derived
        .iter()
        .map(|info| (info.id, info.display.clone()))
        .collect()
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

    /// Whether the last publish leaves a pending or queued key Shut (3.4): the climb from its
    /// pointer's folder meets a placed folder whose steps down to it meet Shut. A placed key, and
    /// one with no pointer, is not.
    fn shut(&self, key: u64) -> bool {
        if self.placed(key) {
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
        context.is_some_and(|context| {
            context.role == Role::Way || context.leads().next().is_some()
        })
    }

    /// What records ask (3.4, 3.6), each judged by itself: the folders to list, each with whether
    /// deep, and the files whose other links a kept `DATA` record asks for.
    fn asks(
        &self,
        records: &[Changed],
        queued: &dyn Fn(u64) -> bool,
        watch: bool,
    ) -> (Vec<(Target, bool)>, Vec<u128>) {
        let mut out: Vec<(Target, bool)> = Vec::new();
        let mut files: Vec<u128> = Vec::new();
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
                            let judged = step(scope, dates, &context, case, &entry.name, entry.kind);
                            if judged.context.role != Role::Shut {
                                out.push((Target::Path(own.clone()), deep));
                            }
                        }
                        None if deep => out.push((Target::Path(own.clone()), true)),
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

    /// Whether `key` is a placeholder whose row shows (D331 item 1): its placed, current parent
    /// holds it as `Partial`, and the step to it shows. A placeholder no pointer names (never a
    /// folder the index listed) is not found.
    fn placeholder(&self, key: u64) -> bool {
        let base = &self.read.base;
        let Some((parent, _)) = self.read.pointer(key) else {
            return false;
        };
        if !self.placed(parent) || !self.tree.is_current(base, parent) {
            return false;
        }
        let held = self.held(parent, key).filter(|entry| entry.kind == Kind::Partial);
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
