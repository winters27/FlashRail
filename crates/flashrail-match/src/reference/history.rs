//! What the model held since the last rest check (design 11.1, 11.4): the rows of every
//! version of `entries()` an index could have observed, which entry each row was, what the
//! step's operations touched, and when each row entered and left the admitted set.
//!
//! A version is recorded when something reads the disk after a change (`observe`), never per
//! change: a version no read happened in cannot have been seen by any index, so the union of
//! the observed versions is the union of every row an index could legally answer.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::model::{Ident, Model, Row, UnitId};
use crate::scope::{folded, within};

/// Where an operation reached, as tightly as the design's "path, ancestor, scope" wording says
/// (card F1.1b, M4): an entry and everything below it, one row alone (a folder whose time moved),
/// or everything (the noise list and the default exclusions).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reach {
    /// A path (folded) and all below it, in one unit.
    Below(UnitId, String),
    /// One path (folded) alone, in one unit.
    Exact(UnitId, String),
    /// Every unit.
    All,
}

impl Reach {
    pub fn covers(&self, row: &Row) -> bool {
        match self {
            Reach::All => true,
            Reach::Below(unit, prefix) => *unit == row.unit && within(&folded(&row.path), prefix),
            Reach::Exact(unit, path) => *unit == row.unit && folded(&row.path) == *path,
        }
    }
}

/// Rows seen, and for each entry every path and every set of facts it had: what "any path and
/// facts it had" (11.4) allows, matched entry by entry (card F1.1b, m3), so a path of one entry
/// and the facts of another with the same name never combine.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    rows: HashSet<Row>,
    paths: HashMap<(UnitId, String), Vec<Ident>>,
    facts: HashSet<(UnitId, Ident, bool, u32, u32)>,
}

impl Seen {
    pub fn add(&mut self, row: &Row, ident: &Ident) {
        self.rows.insert(row.clone());
        let at = self.paths.entry((row.unit, folded(&row.path))).or_default();
        if !at.contains(ident) {
            at.push(ident.clone());
        }
        self.facts
            .insert((row.unit, ident.clone(), row.is_dir, row.kib, row.time));
    }

    pub fn extend(&mut self, other: &Seen) {
        self.rows.extend(other.rows.iter().cloned());
        for (path, idents) in &other.paths {
            let at = self.paths.entry(path.clone()).or_default();
            for ident in idents {
                if !at.contains(ident) {
                    at.push(ident.clone());
                }
            }
        }
        self.facts.extend(other.facts.iter().cloned());
    }

    /// Whether this exact row was seen.
    pub fn contains(&self, row: &Row) -> bool {
        self.rows.contains(row)
    }

    /// Whether one entry had this path and these facts, at one version or at two.
    pub fn had(&self, row: &Row) -> bool {
        self.rows.contains(row)
            || self
                .paths
                .get(&(row.unit, folded(&row.path)))
                .is_some_and(|idents| {
                    idents.iter().any(|ident| {
                        self.facts.contains(&(
                            row.unit,
                            ident.clone(),
                            row.is_dir,
                            row.kib,
                            row.time,
                        ))
                    })
                })
    }

    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter()
    }
}

/// When a row was admitted: how many times it entered since tracking began, the version it
/// first entered at, the version it last left at, and whether it is admitted now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presence {
    pub entries: u32,
    pub first_in: u64,
    pub last_out: Option<u64>,
    pub present: bool,
}

impl Presence {
    /// Admitted once, without a gap, since tracking began.
    pub fn single(&self) -> bool {
        self.entries == 1
    }
}

#[derive(Clone, Debug, Default)]
pub struct History {
    /// The rows at the last rest check.
    pub rest: Vec<Row>,
    /// Which entry each row of the last rest check was.
    pub rest_keyed: Vec<(Row, Ident)>,
    /// Every row of every observed version since, the rest's included.
    pub seen: Seen,
    /// Where the operations since the last rest reached.
    pub touched: Vec<Reach>,
    prefixes: HashSet<(UnitId, String)>,
    exact: HashSet<(UnitId, String)>,
    all: bool,
    dirty: bool,
    /// The units a change since the last read reached, or every unit.
    dirty_units: BTreeSet<UnitId>,
    dirty_all: bool,
    /// The last version observed, unit by unit (with which entry each row was).
    latest: HashMap<UnitId, HashMap<Row, Ident>>,
    /// Versions observed so far, counted.
    pub version: u64,
    /// Each row's admission since tracking last began.
    pub presence: HashMap<Row, Presence>,
}

impl History {
    /// A history starting at a rest of `model`.
    pub fn at_rest(model: &Model) -> Self {
        let mut history = Self::default();
        history.rest_at(model, model.entries_keyed(), true);
        history
    }

    /// A change was applied; the next read records a version.
    pub fn changed(&mut self, reach: impl IntoIterator<Item = Reach>) {
        for one in reach {
            match &one {
                Reach::All => {
                    self.all = true;
                    self.dirty_all = true;
                }
                Reach::Below(unit, prefix) => {
                    self.prefixes.insert((*unit, prefix.clone()));
                    self.dirty_units.insert(*unit);
                }
                Reach::Exact(unit, path) => {
                    self.exact.insert((*unit, path.clone()));
                    self.dirty_units.insert(*unit);
                }
            }
            self.touched.push(one);
        }
        self.dirty = true;
    }

    /// Whether any operation since the last rest reached everything (the noise list or the
    /// default exclusions changed).
    pub fn reached_all(&self) -> bool {
        self.all
    }

    /// Takes `rows` (every admitted row of the given units) as the version now.
    fn record(&mut self, units: &[UnitId], rows: &[(Row, Ident)]) {
        self.version += 1;
        let version = self.version;
        let mut by_unit: HashMap<UnitId, HashMap<Row, Ident>> =
            units.iter().map(|unit| (*unit, HashMap::new())).collect();
        for (row, ident) in rows {
            by_unit
                .entry(row.unit)
                .or_default()
                .insert(row.clone(), ident.clone());
            self.seen.add(row, ident);
        }
        for (unit, now) in by_unit {
            let was = self.latest.remove(&unit).unwrap_or_default();
            for (row, ident) in &now {
                match was.get(row) {
                    None => match self.presence.get_mut(row) {
                        Some(presence) => {
                            if !presence.present {
                                presence.entries += 1;
                                presence.present = true;
                            }
                        }
                        None => {
                            self.presence.insert(
                                row.clone(),
                                Presence {
                                    entries: 1,
                                    first_in: version,
                                    last_out: None,
                                    present: true,
                                },
                            );
                        }
                    },
                    Some(prev) if prev != ident => {
                        // A different entry (`Ident`) now produces the same row (e.g. two
                        // folders with identical child rows swapped places atomically): the
                        // previous entry left and this entry entered at `version` (V5 seed 4747).
                        match self.presence.get_mut(row) {
                            Some(presence) => {
                                presence.entries += 1;
                                presence.last_out = Some(version);
                                presence.present = true;
                            }
                            None => {
                                self.presence.insert(
                                    row.clone(),
                                    Presence {
                                        entries: 1,
                                        first_in: version,
                                        last_out: None,
                                        present: true,
                                    },
                                );
                            }
                        }
                    }
                    Some(_) => {}
                }
            }
            for row in was.keys() {
                if !now.contains_key(row) {
                    if let Some(presence) = self.presence.get_mut(row) {
                        presence.present = false;
                        presence.last_out = Some(version);
                    }
                }
            }
            self.latest.insert(unit, now);
        }
    }

    /// Something read the disk: record the current version if it changed since, and hand
    /// back its rows (with which entry each is) when it did. Only the units a change reached
    /// are worked out again: the rest of the version is the one already recorded (a change that
    /// reaches across units, a rule input or the scope, reaches every unit).
    pub fn observe(&mut self, model: &Model) -> Option<Vec<(Row, Ident)>> {
        if !self.dirty {
            return None;
        }
        let units: Vec<UnitId> = if self.dirty_all {
            model.units.iter().map(|unit| unit.id).collect()
        } else {
            self.dirty_units.iter().copied().collect()
        };
        let rows = if self.dirty_all {
            model.entries_keyed()
        } else {
            model.entries_keyed_of(&self.dirty_units)
        };
        self.record(&units, &rows);
        self.dirty = false;
        self.dirty_all = false;
        self.dirty_units.clear();
        Some(rows)
    }

    /// Whether an operation since the last rest touched the row: one lookup a component of
    /// its folded path, and one for the path itself.
    pub fn touched(&self, row: &Row) -> bool {
        if self.touched.is_empty() {
            return false;
        }
        if self.all {
            return true;
        }
        let path = folded(&row.path);
        if self.exact.contains(&(row.unit, path.clone())) {
            return true;
        }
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

    /// A rest check passed at `rows` (the model's version now, with which entry each is): the
    /// history starts again from it. Presence starts again too when `restart_presence`, and
    /// otherwise carries on through this version.
    pub fn rest_at(&mut self, model: &Model, rows: Vec<(Row, Ident)>, restart_presence: bool) {
        let units: Vec<UnitId> = model.units.iter().map(|unit| unit.id).collect();
        self.record(&units, &rows);
        let version = self.version;
        if restart_presence {
            self.presence = rows
                .iter()
                .map(|(row, _)| {
                    (
                        row.clone(),
                        Presence {
                            entries: 1,
                            first_in: version,
                            last_out: None,
                            present: true,
                        },
                    )
                })
                .collect();
        }
        let mut seen = Seen::default();
        for (row, ident) in &rows {
            seen.add(row, ident);
        }
        self.seen = seen;
        self.rest = rows.iter().map(|(row, _)| row.clone()).collect();
        self.rest_keyed = rows;
        self.touched.clear();
        self.prefixes.clear();
        self.exact.clear();
        self.all = false;
        self.dirty = false;
        self.dirty_all = false;
        self.dirty_units.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_tracks_ident_replacement_with_identical_row() {
        let row = Row {
            unit: 0,
            path: "C:\\app\\.gitignore".into(),
            is_dir: false,
            kib: 1,
            time: 1_791_525_051,
            demoted: false,
        };
        let name: Vec<u16> = ".gitignore".encode_utf16().collect();
        let ident_a: Ident = (922, name.clone());
        let ident_b: Ident = (905, name);

        let mut history = History::default();
        history.record(&[0], &[(row.clone(), ident_a.clone())]);
        let p1 = history.presence[&row];
        assert_eq!(p1.entries, 1);
        assert_eq!(p1.first_in, 1);
        assert_eq!(p1.last_out, None);
        assert!(p1.present);
        assert!(p1.single());

        // Same `Ident` on a later observation keeps `entries == 1`, `last_out == None`.
        history.record(&[0], &[(row.clone(), ident_a)]);
        let p2 = history.presence[&row];
        assert_eq!(p2.entries, 1);
        assert_eq!(p2.last_out, None);
        assert!(p2.present);
        assert!(p2.single());

        // A different `Ident` producing the identical `Row` records departure + re-entry.
        history.record(&[0], &[(row.clone(), ident_b)]);
        let p3 = history.presence[&row];
        assert_eq!(p3.entries, 2);
        assert_eq!(p3.last_out, Some(3));
        assert!(p3.present);
        assert!(!p3.single());
    }
}
