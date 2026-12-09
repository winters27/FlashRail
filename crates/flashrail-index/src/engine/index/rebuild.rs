//! The rebuild (design 6.1): begun at `L`, built a step at a time over tables of its own with
//! batches between, flushed, read back, and handed to the switch.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::super::base::{self, Base, Mapping};
use super::super::build::{self, BuildJob, Plan, Progress};
use super::super::memory::State;
use super::super::records::{records_from, Record, Repl, HEADER};
use super::super::retry::{End, RetryState};
use super::super::scope::StoredScope;
use super::super::storage;
use super::super::tables::Tables;
use super::super::tree::Tree;
use super::{forget, guarded, mapped_list, Index, Job, LiveTree};
use crate::platform::{EngineIo, Point, StoreError};

/// The first wait for the memory state, and the longest.
const MEMORY_WAIT_MS: (u64, u64) = (5_000, 5 * 60 * 1_000);

/// A build under way, over the state of its unit at `L`.
pub(super) struct Building {
    job: BuildJob,
    /// The unit's tables at `L`, replayed up to `at`.
    tables: Tables,
    /// The tree at `L`.
    tree: Arc<Tree>,
    /// The scope and table at `L`.
    scope: StoredScope,
    /// The list, mapped for this build.
    list: Mapping,
    at: u64,
    upto: u64,
    /// The folders the build writes in one holder alone (`kept_of`), once the snapshot is in.
    kept: Option<HashMap<u64, u64>>,
    /// Per current folder, child keys stripped from `new_base` by `place_of` because another
    /// (stale) holder still placed them at `L` (V5 seed 2334).
    trimmed: HashMap<u64, HashSet<u64>>,
}

impl Building {
    /// Lets go of everything it holds.
    pub(super) fn close(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        let released = self.job.release(io.storage());
        let closed = self.tables.close(io.storage());
        forget(io, &[self.list]);
        released.and(closed)
    }

    pub(super) fn run_bytes(&self) -> usize {
        self.job.run_bytes()
    }
}

/// How far a step came.
enum Went {
    More,
    Built,
    Ended(End),
}

impl Index {
    pub(super) fn step_rebuild(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        step: u32,
        snapshot: u64,
        floor: u64,
    ) -> Result<(), StoreError> {
        let next = |step: u32| {
            Some(Job::Rebuild {
                unit: id,
                step,
                snapshot,
                floor,
            })
        };
        match step {
            0 => self.begin(io, id)?,
            1 => return self.step_build(io, id, next(2)),
            2 => {
                let n = self.units[&id].n + 1;
                match build::flush(io.storage(), id, n) {
                    Ok(()) => {
                        self.job = next(3);
                        io.reach(Point::InsideRebuild(3));
                    }
                    Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                    Err(error) => {
                        self.end_rebuild(io, id, End::Store)?;
                        return Err(error);
                    }
                }
            }
            3 => {
                let n = self.units[&id].n + 1;
                // The new base's first open: every file's CRC checked, once; the switch and each
                // of its retries take this base as opened here.
                let opened = {
                    let (store, faults) = io.storage_and_faults();
                    Base::open_mapped(store, faults, id, n, true)?
                };
                let Some(base) = opened else {
                    return self.end_rebuild(io, id, End::Failed);
                };
                self.counts.crc_bytes += base.checked;
                self.built = Some(Arc::new(base));
                self.job = next(4);
                io.reach(Point::InsideRebuild(4));
            }
            _ => self.switch(io, id, snapshot, floor)?,
        }
        Ok(())
    }

    /// Begins a rebuild at `L`, the unit's end now.
    fn begin(&mut self, io: &mut dyn EngineIo, id: u32) -> Result<(), StoreError> {
        // Mandatory flush barrier (F1.7 C1 / Round 2 M1): never snapshot a stale deferred
        // `unit.tree` alongside the full list offset `unit.end`, and stop cleanly if `publish()`
        // quarantined unit `id` and cleared `self.job`.
        if self.publish_deferred {
            self.publish(io)?;
            if !self.units.get(&id).is_some_and(|u| u.made) || self.job.is_none() {
                return Ok(());
            }
        }
        self.deletes.retry(io.storage())?;
        let unit = &self.units[&id];
        let entries = u64::from(unit.tables.base.entries()) + unit.tree.changed;
        let now = io.clock_now_ms();
        let free = io.stored().free_space();
        let state = self.retries.entry(id).or_default();
        if !state.precheck(entries, free, now) {
            self.job = None;
            return Ok(());
        }
        let run_bytes = state.run_bytes(self.bounds.run_bytes);
        io.set_retry_timer(None);
        self.memory_wait_ms = 0;
        self.memory_until = None;
        self.attempts += 1;
        // The demotion follows the roots that answer at L (1.1, F1.3b 6.4), in settings order.
        let roots: Vec<u64> = self.units[&id]
            .tree
            .roots
            .iter()
            .map(|(_, key)| *key)
            .collect();
        // The new base's floor is a stamp of its own: every listing stamped before the snapshot is
        // below it and every one after above it, so a listing taken next is newer than the base
        // even when none came between this step and the switch.
        let floor = self.take_stamp(id);
        let digest = self.scope_of(id).scope.digest();
        let unit = &self.units[&id];
        let (n, snapshot) = (unit.n + 1, unit.end);
        let plan = Plan {
            unit: id,
            n,
            root: unit.meta.root,
            roots,
            demote_system: !self.scope.drop_system,
            system_hash: base::system_hash(),
            noise_version: self.scope.noise_version,
            defaults_version: self.scope.defaults_version,
            digest,
            run_bytes,
            attempt: self.attempts,
            mem_check_bytes: self.bounds.mem_check_bytes,
        };
        let list = mapped_list(io, &unit.list())?;
        let mut tables = Tables::new(id, unit.tables.base.clone(), unit.tables.floor);
        tables.list = Some(list);
        self.deletes.forgive(&build::files_of(id, n));
        self.deletes.forgive(&[storage::list_name(id, n, 0)]);
        self.built_trimmed.clear();
        self.building = Some(Building {
            job: BuildJob::new(plan),
            tables,
            tree: unit.tree.clone(),
            scope: unit.scope.clone(),
            list,
            at: HEADER as u64,
            upto: snapshot,
            kept: None,
            trimmed: HashMap::new(),
        });
        self.job = Some(Job::Rebuild {
            unit: id,
            step: 1,
            snapshot,
            floor,
        });
        io.reach(Point::InsideRebuild(0));
        Ok(())
    }

    /// One chunk of the snapshot's replay, or one step of the build.
    fn step_build(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        built: Option<Job>,
    ) -> Result<(), StoreError> {
        let Some(mut building) = self.building.take() else {
            self.job = None;
            return Ok(());
        };
        match self.advance(io, id, &mut building) {
            Ok(Went::More) => {
                self.building = Some(building);
                io.reach(Point::InsideRebuild(1));
                Ok(())
            }
            Ok(Went::Built) => {
                self.built_trimmed = std::mem::take(&mut building.trimmed);
                building.close(io)?;
                self.counts.rebuilds += 1;
                self.job = built;
                io.reach(Point::InsideRebuild(2));
                Ok(())
            }
            Ok(Went::Ended(why)) => {
                building.close(io)?;
                self.end_rebuild(io, id, why)
            }
            Err(StoreError::Stopped) => Err(StoreError::Stopped),
            Err(error) => {
                building.close(io)?;
                self.end_rebuild(io, id, End::Store)?;
                Err(error)
            }
        }
    }

    fn advance(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        building: &mut Building,
    ) -> Result<Went, StoreError> {
        let folders = self.bounds.build_folders.max(1);
        if building.at < building.upto {
            // Replay `folders` records in bounded 128-record sub-batches so `records_from`
            // never holds hundreds of thousands of decoded `Entry` vectors (~32+ MB) from wide
            // directories in private heap at once, and settle the snapshot tables to
            // delete-on-close mapped files the moment replay ends so their private heap is
            // released before `BuildJob::Walk` begins (F1.7 S5a).
            const IN_MEM_REPLAY_CAP: usize = 20 * 1024 * 1024;
            let mut remaining = folders;
            while remaining > 0 && building.at < building.upto {
                let take = remaining.min(128);
                let (from, upto) = (building.at, building.upto);
                let read = guarded(|| {
                    let list = io.stored().mapped(building.list.0)?;
                    Ok(records_from(list, from, upto, take))
                })?;
                let Some((records, next)) = read.flatten() else {
                    self.sick.insert(id);
                    return Ok(Went::Ended(End::Failed));
                };
                let (mut at, mut repls): (Vec<u64>, Vec<Repl>) = (Vec::new(), Vec::new());
                for (offset, record) in records {
                    if let Record::Repl(repl) = record {
                        at.push(offset);
                        repls.push(repl);
                    }
                }
                let placed: Vec<(u64, &Repl)> = at.iter().copied().zip(&repls).collect();
                let applied = if building.tables.in_memory()
                    && building.tables.held_bytes() <= IN_MEM_REPLAY_CAP
                {
                    guarded(|| {
                        let base = building.tables.base.clone();
                        let base_view = base.view(io.stored())?;
                        let list = io.stored().mapped(building.list.0)?;
                        if !building.tables.replay_batch(&base_view, list, &placed) {
                            return Err(StoreError::Missing);
                        }
                        Ok(())
                    })?
                } else {
                    if building.tables.in_memory() {
                        building.tables.settle(io.storage())?;
                    }
                    guarded(|| {
                        building.tables.reserve_for(io.storage(), &repls)?;
                        building.tables.apply(io.storage(), &placed)
                    })?
                };
                if applied.is_none() {
                    return Ok(Went::Ended(End::Failed));
                }
                building.at = next;
                remaining -= take;
            }
            if building.at >= building.upto && building.tables.in_memory() {
                building.tables.settle(io.storage())?;
            }
            return Ok(Went::More);
        }
        let went = {
            let mut live = LiveTree {
                tables: &building.tables,
                tree: &building.tree,
                scope: &building.scope,
                kept: &mut building.kept,
                trimmed: &mut building.trimmed,
                last_enter: None,
            };
            let job = &mut building.job;
            let memory = &self.memory;
            let (store, probe) = io.storage_and_memory();
            guarded(|| job.step(store, &mut live, &mut || memory.read(probe), folders))?
        };
        if matches!(went, Some(Progress::Working)) && building.job.past_walk() {
            building.kept = None;
            building.tables.close(io.storage())?;
        }
        Ok(match went {
            None => Went::Ended(End::Failed),
            Some(Progress::Working) => Went::More,
            Some(Progress::Abandoned) => Went::Ended(End::Memory),
            Some(Progress::Done(..)) => Went::Built,
        })
    }

    /// A rebuild ends without an install: what it holds and what it wrote goes, and the next
    /// waits.
    pub(super) fn end_rebuild(
        &mut self,
        io: &mut dyn EngineIo,
        id: u32,
        why: End,
    ) -> Result<(), StoreError> {
        let n = self.units[&id].n + 1;
        for file in build::files_of(id, n) {
            self.deletes.add(file);
        }
        self.deletes.add(storage::list_name(id, n, 0));
        self.let_job_go(io)?;
        let now = io.clock_now_ms();
        let state = self.retries.entry(id).or_default();
        state.ended(why, now);
        // A rebuild a mark started arms no timer: the mark starts it again at a wake that happens
        // anyway (SECTION-SCOPE 6.2).
        if why == End::Memory && !self.marked_job {
            io.set_retry_timer(state.next_rebuild_ms);
        }
        self.marked_job = false;
        self.deletes.retry(io.storage())
    }

    /// Memory went Critical: a rebuild not yet at its switch is abandoned, its files deleted; it
    /// stays due (design 6.1).
    pub fn abandon(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        match self.job {
            Some(Job::Rebuild { unit, step, .. }) if step < 4 && !self.waiting => {
                self.end_rebuild(io, unit, End::Memory)
            }
            _ => Ok(()),
        }
    }

    /// Whether a rebuild the bounds make due may begin now: its unit is here, no wait is over it,
    /// power allows it, and memory is not Critical, which sets the one timer.
    pub(super) fn may_begin(&mut self, io: &mut dyn EngineIo, id: u32) -> bool {
        if !self.may_begin_but_memory(&*io, id) {
            return false;
        }
        let now = io.clock_now_ms();
        let state = {
            let (_, probe) = io.storage_and_memory();
            self.memory.read(probe)
        };
        if state != State::Critical {
            return true;
        }
        let (first, longest) = MEMORY_WAIT_MS;
        self.memory_wait_ms = (self.memory_wait_ms * 2).clamp(first, longest);
        self.memory_until = Some(now + self.memory_wait_ms);
        io.set_retry_timer(self.memory_until);
        false
    }

    /// Whether nothing but memory holds a unit's rebuild: the unit is here, no wait is over it,
    /// and power allows it. A mark asks this alone: it read memory Calm itself (SECTION-SCOPE 6.2).
    pub(super) fn may_begin_but_memory(&self, io: &dyn EngineIo, id: u32) -> bool {
        let unit = &self.units[&id];
        let now = io.clock_now_ms();
        let waits = self
            .retries
            .get(&id)
            .is_some_and(|state| !state.may_rebuild(now));
        let saving = unit.tree.changed < self.bounds.priority && io.power_saver();
        unit.meta.present && !waits && !saving
    }

    /// A unit's rebuilds that did not install.
    pub fn retry_state(&self, unit: u32) -> RetryState {
        self.retries.get(&unit).cloned().unwrap_or_default()
    }

    /// The run size of the build under way.
    pub fn run_bytes(&self) -> Option<usize> {
        self.building.as_ref().map(Building::run_bytes)
    }
}
