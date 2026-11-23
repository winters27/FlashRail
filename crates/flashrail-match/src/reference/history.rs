//! What the model held since the last rest check (design 11.1, 11.4): the rows of every
//! version of `entries()` an index could have observed, and what the step's operations
//! touched.
//!
//! A version is recorded when something reads the disk after a change (`observe`), never per
//! change: a version no read happened in cannot have been seen by any index, so the union of
//! the observed versions is the union of every row an index could legally answer.

use std::collections::HashSet;

use super::model::{Model, Row, UnitId};
use crate::scope::{folded, within};

/// Where an operation reached: a folder or file and everything below it, or everything.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reach {
    /// A path (folded) and all below it, in one unit.
    Below(UnitId, String),
    /// Every unit (a global rule, the noise list).
    All,
}

impl Reach {
    pub fn covers(&self, row: &Row) -> bool {
        match self {
            Reach::All => true,
            Reach::Below(unit, prefix) => *unit == row.unit && within(&folded(&row.path), prefix),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct History {
    /// The rows at the last rest check.
    pub rest: Vec<Row>,
    /// Every row of every observed version since, the rest's included.
    pub seen: HashSet<Row>,
    /// Where the operations since the last rest reached.
    pub touched: Vec<Reach>,
    prefixes: HashSet<(UnitId, String)>,
    all: bool,
    dirty: bool,
}

impl History {
    /// A history starting at a rest of `model`.
    pub fn at_rest(model: &Model) -> Self {
        let rest = model.entries();
        Self {
            seen: rest.iter().cloned().collect(),
            rest,
            touched: Vec::new(),
            prefixes: HashSet::new(),
            all: false,
            dirty: false,
        }
    }

    /// A change was applied; the next read records a version.
    pub fn changed(&mut self, reach: impl IntoIterator<Item = Reach>) {
        for one in reach {
            match &one {
                Reach::All => self.all = true,
                Reach::Below(unit, prefix) => {
                    self.prefixes.insert((*unit, prefix.clone()));
                }
            }
            self.touched.push(one);
        }
        self.dirty = true;
    }

    /// Something read the disk: record the current version if it changed since, and hand
    /// back its rows when it did.
    pub fn observe(&mut self, model: &Model) -> Option<Vec<Row>> {
        if !self.dirty {
            return None;
        }
        let rows = model.entries();
        self.seen.extend(rows.iter().cloned());
        self.dirty = false;
        Some(rows)
    }

    /// Whether an operation since the last rest touched the row: one lookup a component of
    /// its folded path.
    pub fn touched(&self, row: &Row) -> bool {
        if self.touched.is_empty() {
            return false;
        }
        if self.all {
            return true;
        }
        let path = folded(&row.path);
        let prefixes = &self.prefixes;
        let mut end = 0;
        loop {
            let next = path[end..].find('\\').map(|at| end + at);
            let prefix = match next {
                Some(at) => &path[..at],
                None => path.as_str(),
            };
            if prefixes.contains(&(row.unit, prefix.to_string())) {
                return true;
            }
            match next {
                Some(at) => end = at + 1,
                None => return false,
            }
        }
    }

    /// A rest check passed: the history starts again from it.
    pub fn rest(&mut self, model: &Model) {
        *self = Self::at_rest(model);
    }

    /// The same, from the rows the rest check already worked out.
    pub fn rest_at(&mut self, rows: Vec<Row>) {
        *self = Self {
            seen: rows.iter().cloned().collect(),
            rest: rows,
            ..Self::default()
        };
    }
}
