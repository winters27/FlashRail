//! A unit whose bytes do not decode (design 9): withdrawn, and the rest of the index goes on.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use super::super::base::Base;
use super::super::build;
use super::super::records::HEADER;
use super::super::storage;
use super::super::tables::Tables;
use super::super::tree::Tree;
use super::{forget, let_go, Index, Job, Kept};
use crate::platform::{EngineIo, StoreError};

/// What `work` answers, `None` when it panicked: bytes it decoded are not what they should be.
pub(in crate::engine) fn guarded<T>(
    work: impl FnOnce() -> Result<T, StoreError>,
) -> Result<Option<T>, StoreError> {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(done) => done.map(Some),
        Err(_) => Ok(None),
    }
}

impl Index {
    /// Withdraws a unit: it is as if it were never made, its pair goes, and its folders are to be
    /// listed again. One never made answers `Missing`: nothing of it was read.
    pub(super) fn quarantine(&mut self, io: &mut dyn EngineIo, id: u32) -> Result<(), StoreError> {
        let Some(unit) = self.units.get(&id).filter(|unit| unit.made) else {
            return Err(StoreError::Missing);
        };
        let (n, k) = (unit.n, unit.k);
        let mut files = build::files_of(id, n);
        files.push(storage::list_name(id, n, k));
        let ours = matches!(
            &self.job,
            Some(Job::Rebuild { unit, .. } | Job::Rewrite { unit, .. }) if *unit == id
        );
        if ours {
            self.let_job_go(io)?;
            files.extend(build::files_of(id, n + 1));
            files.push(storage::list_name(id, n + 1, 0));
            files.push(storage::list_name(id, n, k + 1));
        }
        let unit = self.units.get_mut(&id).expect("a known unit");
        let base = Arc::new(Base::empty(id, unit.meta.root));
        let mut old = std::mem::replace(&mut unit.tables, Tables::new(id, base, 0));
        unit.made = false;
        // Past a base a rebuild may have half written.
        unit.n = n + 2;
        unit.k = 0;
        unit.end = HEADER as u64;
        unit.len = 0;
        unit.list_mapped = 0;
        unit.cursor = None;
        unit.tree = Arc::new(Tree::default());
        unit.stored = None;
        unit.scope_len = 0;
        // Its folders are listed again whole: no date of its old content stands. A deep listing
        // of it ends with it.
        unit.scope.dates = Default::default();
        unit.header_only = 0;
        unit.paying = false;
        unit.comparing = false;
        unit.deferred_entries = 0;
        unit.kept = Kept::default();
        unit.hidden_since = None;
        unit.kept_since = None;
        unit.hash_since = None;
        unit.ragged = 0;
        let mut maps = old.base.maps();
        maps.extend(old.list.take());
        self.retired.push((maps, files));
        self.retries.remove(&id);
        self.withdrawn.push(id);
        self.counts.quarantined += 1;
        old.close(io.storage())
    }

    /// The running job's memory and mappings go. Its files are the caller's.
    pub(crate) fn let_job_go(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        if let Some(built) = self.built.take() {
            let_go(io, &built);
        }
        self.built_trimmed.clear();
        self.job = None;
        self.waiting = false;
        self.blocked = false;
        match self.building.take() {
            Some(mut building) => building.close(io),
            None => Ok(()),
        }
    }

    /// Withdraws a unit in the middle of a call: it is published so, and the call answers
    /// `Missing`.
    pub(super) fn withdraw<T>(&mut self, io: &mut dyn EngineIo, id: u32) -> Result<T, StoreError> {
        self.quarantine(io, id)?;
        self.publish(io)?;
        Err(StoreError::Missing)
    }

    /// Withdraws the units a reader could not read since the last call. A reader's `(unit, n, k)`
    /// report withdraws the unit only while `(n, k)` is still its current pair (SECTION-F13B 6.9).
    pub(super) fn heal(&mut self, io: &mut dyn EngineIo) -> Result<(), StoreError> {
        let mut sick = std::mem::take(&mut self.sick);
        let shared_sick =
            std::mem::take(&mut self.shared.write().unwrap_or_else(|e| e.into_inner()).sick);
        for (id, n, k) in shared_sick {
            if self
                .units
                .get(&id)
                .is_some_and(|unit| unit.made && unit.n == n && unit.k == k)
            {
                sick.insert(id);
            }
        }
        let mut went = false;
        for id in sick {
            if self.units.get(&id).is_some_and(|unit| unit.made) {
                self.quarantine(io, id)?;
                went = true;
            }
        }
        if went {
            self.publish(io)?;
        }
        Ok(())
    }

    /// The units withdrawn since it was last asked: each to be listed again whole.
    pub fn take_withdrawn(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.withdrawn)
    }

    /// Lets go of everything an open that fails holds. Answers what the open answers: its own
    /// error, or the stop that came meanwhile.
    pub(super) fn leave(&mut self, io: &mut dyn EngineIo, error: StoreError) -> StoreError {
        let mut out = error;
        for unit in self.units.values_mut() {
            let mut maps = unit.tables.base.maps();
            maps.extend(unit.tables.list.take());
            forget(io, &maps);
            if let Err(StoreError::Stopped) = unit.tables.close(io.storage()) {
                out = StoreError::Stopped;
            }
        }
        for (maps, _) in std::mem::take(&mut self.retired) {
            forget(io, &maps);
        }
        out
    }
}
