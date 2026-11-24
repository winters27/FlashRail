//! The windows of design 11.4, computed from the model's own operations and the fake platform's
//! states as the generator scheduled them, never from an index. They are a record, and no check
//! reads them (D227): the harness holds the index exact at each quiet rest and to simple
//! invariants between them, and a failure's report prints the windows open at its step.
//!
//! | Window | What it records | Ends |
//! | --- | --- | --- |
//! | in flight | where an operation of the step reached | the step's rest |
//! | busy | a folder the fake holds busy or failing | it frees and a wake runs, or a quiet step |
//! | absent unit | a unit away | it returns and its catch-up rests, or a quiet step |
//! | disk full | the disk refusing writes, and where operations reached since it filled | space returns and a wake runs, or a quiet step |
//! | access regained without a record | a folder made readable with no security record | the next start's first crawl rests |
//!
//! A busy window is held on the fake's own key for the folder, so it follows the folder wherever
//! it moves and never merges with another folder's window on the same path.

use std::collections::BTreeSet;

use super::history::Reach;
use super::model::{Row, UnitId};
use crate::scope::{folded, within};

/// The fake's key for a folder: what the fake holds busy.
pub type FakeKey = u128;

/// One open window.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Window {
    /// The step's operations reached here.
    InFlight(Reach),
    /// A folder (its fake key, its folded path now) held busy or failing since `since`, the step
    /// it went busy.
    Busy {
        unit: UnitId,
        key: FakeKey,
        folder: String,
        since: u64,
    },
    Absent {
        unit: UnitId,
    },
    /// The disk filled at step `since`; every operation from then is in flight.
    DiskFull {
        since: u64,
    },
    /// A refused folder became readable with no security record.
    Regained {
        unit: UnitId,
        folder: String,
    },
}

/// What the windows depend on, as the harness logs it: every one of these is decided by the
/// generator or the harness, none by an index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A step began.
    Step(u64),
    /// The step is quiet (D227): every busy hold, absent unit and full disk ends at its start.
    QuietStep,
    /// An operation of the step reached here.
    Touched(Reach),
    /// The fake holds the folder with `key`, now at `folder`, busy (or failing) until step
    /// `until`; emitted only when the fake did hold one.
    Busy {
        unit: UnitId,
        key: FakeKey,
        folder: String,
        until: u64,
    },
    /// A unit went away until step `until`.
    Gone { unit: UnitId, until: u64 },
    /// The disk is full until step `until`.
    Full { until: u64 },
    /// A refused folder became readable with no security record.
    Regained { unit: UnitId, folder: String },
    /// A folder moved: the windows held on it, or below it, follow it, since the fake holds a
    /// folder by its key wherever it goes.
    Moved {
        unit: UnitId,
        from: String,
        to: String,
    },
    /// The index was started again.
    Start,
    /// The step's index ran to rest: windows whose end is a rest close now.
    Rest,
}

/// One busy window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub unit: UnitId,
    pub key: FakeKey,
    /// The folder's path now, folded, and as written (for finding it in a tree whose folders
    /// may compare names exactly).
    pub folder: String,
    pub written: String,
    /// Every path (folded) the folder had since the last rest, its current one included: inside
    /// a step an answer may still place it at any of them (the in-flight window's "any path it
    /// had"), with its children at any version the busy window keeps.
    pub paths: Vec<String>,
    pub since: u64,
    pub until: u64,
}

/// How many names below `folder` (folded) `row` is, 1 for its own children; `None` when it is
/// not below it.
fn depth_below(folder: &str, row: &Row) -> Option<usize> {
    let path = folded(&row.path);
    if path == folder || !within(&path, folder) {
        return None;
    }
    Some(path[folder.len() + 1..].split('\\').count())
}

impl Held {
    /// How many names below the folder's path now `row` is (1 for its own children), or `None`
    /// when it is not below it.
    pub fn depth(&self, row: &Row) -> Option<usize> {
        (row.unit == self.unit)
            .then(|| depth_below(&self.folder, row))
            .flatten()
    }

    /// The folded path of `row` below the folder's path now.
    pub fn below(&self, row: &Row) -> Option<String> {
        self.depth(row)
            .map(|_| folded(&row.path)[self.folder.len() + 1..].to_string())
    }

    /// `row`'s depth and folded path below any path the folder had since the last rest.
    pub fn below_any(&self, row: &Row) -> Option<(usize, String)> {
        if row.unit != self.unit {
            return None;
        }
        self.paths.iter().find_map(|folder| {
            depth_below(folder, row)
                .map(|depth| (depth, folded(&row.path)[folder.len() + 1..].to_string()))
        })
    }
}

/// The windows open now, from the events so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Windows {
    step: u64,
    in_flight: BTreeSet<Reach>,
    busy: Vec<Held>,
    gone: Vec<(UnitId, u64)>,
    full: Option<(u64, u64)>,
    full_reach: BTreeSet<Reach>,
    regained: BTreeSet<(UnitId, String)>,
    /// Regained windows a start ends when its first crawl rests.
    regained_until_rest: BTreeSet<(UnitId, String)>,
}

impl Windows {
    /// The windows after `events`, replayed from nothing.
    pub fn replay(events: &[Event]) -> Self {
        let mut windows = Self::default();
        for event in events {
            windows.see(event);
        }
        windows
    }

    pub fn step(&self) -> u64 {
        self.step
    }

    pub fn see(&mut self, event: &Event) {
        match event {
            Event::Step(step) => self.step = *step,
            // A unit declared gone at the step opens its window again with its own event.
            Event::QuietStep => {
                self.busy.clear();
                self.gone.clear();
                self.full = None;
                self.full_reach.clear();
            }
            Event::Touched(reach) => {
                self.in_flight.insert(reach.clone());
                if self.full.is_some() {
                    self.full_reach.insert(reach.clone());
                }
            }
            Event::Busy {
                unit,
                key,
                folder,
                until,
            } => {
                let at = folded(folder);
                match self
                    .busy
                    .iter_mut()
                    .find(|held| held.unit == *unit && held.key == *key)
                {
                    Some(held) => {
                        held.until = held.until.max(*until);
                        if !held.paths.contains(&at) {
                            held.paths.push(at.clone());
                        }
                        held.folder = at;
                        held.written = folder.clone();
                    }
                    None => self.busy.push(Held {
                        unit: *unit,
                        key: *key,
                        folder: at.clone(),
                        written: folder.clone(),
                        paths: vec![at],
                        since: self.step,
                        until: *until,
                    }),
                }
            }
            Event::Gone { unit, until } => {
                match self.gone.iter_mut().find(|(one, _)| one == unit) {
                    Some(held) => held.1 = held.1.max(*until),
                    None => self.gone.push((*unit, *until)),
                }
            }
            Event::Full { until } => {
                self.full = Some(match self.full {
                    Some((since, was)) => (since, was.max(*until)),
                    None => (self.step, *until),
                });
                // What the step changed before the disk filled cannot be committed either.
                let step_so_far: Vec<Reach> = self.in_flight.iter().cloned().collect();
                self.full_reach.extend(step_so_far);
            }
            Event::Regained { unit, folder } => {
                self.regained.insert((*unit, folded(folder)));
            }
            Event::Moved { unit, from, to } => {
                let (written_from, written_to) = (from.as_str(), to.as_str());
                let (from, to) = (folded(from), folded(to));
                for held in &mut self.busy {
                    if held.unit == *unit && within(&held.folder, &from) {
                        held.folder = format!("{to}{}", &held.folder[from.len()..]);
                        if !held.paths.contains(&held.folder) {
                            held.paths.push(held.folder.clone());
                        }
                        let tail = held.written.get(written_from.len()..).unwrap_or("");
                        held.written = format!("{written_to}{tail}");
                    }
                }
                let moved = |folder: &String| -> Option<String> {
                    within(folder, &from).then(|| format!("{to}{}", &folder[from.len()..]))
                };
                for set in [&mut self.regained, &mut self.regained_until_rest] {
                    let regained: Vec<(UnitId, String)> = set
                        .iter()
                        .filter(|(held, _)| held == unit)
                        .filter_map(|(held, folder)| moved(folder).map(|new| (*held, new)))
                        .collect();
                    set.extend(regained);
                }
            }
            // A start re-lists every refused folder in its first crawl, so the window lasts
            // until that crawl rests; one regained after the start waits for the next.
            Event::Start => {
                let regained = std::mem::take(&mut self.regained);
                self.regained_until_rest.extend(regained);
            }
            Event::Rest => {
                self.in_flight.clear();
                let step = self.step;
                self.busy.retain(|held| held.until > step);
                for held in &mut self.busy {
                    held.paths = vec![held.folder.clone()];
                }
                // The start's crawl lists every refused folder again, except one that is busy:
                // its window lasts until it can be listed.
                let busy: BTreeSet<(UnitId, String)> = self
                    .busy
                    .iter()
                    .map(|held| (held.unit, held.folder.clone()))
                    .collect();
                self.regained_until_rest
                    .retain(|regained| busy.contains(regained));
                self.gone.retain(|(_, until)| *until > step);
                if self.full.is_some_and(|(_, until)| until <= step) {
                    self.full = None;
                    self.full_reach.clear();
                }
            }
        }
    }

    /// Every window open now, in one order.
    pub fn open(&self) -> Vec<Window> {
        let mut out: Vec<Window> = self
            .in_flight
            .iter()
            .cloned()
            .map(Window::InFlight)
            .collect();
        for held in &self.busy {
            out.push(Window::Busy {
                unit: held.unit,
                key: held.key,
                folder: held.folder.clone(),
                since: held.since,
            });
        }
        for (unit, _) in &self.gone {
            out.push(Window::Absent { unit: *unit });
        }
        if let Some((since, _)) = self.full {
            out.push(Window::DiskFull { since });
            out.extend(self.full_reach.iter().cloned().map(Window::InFlight));
        }
        for (unit, folder) in self.regained.iter().chain(&self.regained_until_rest) {
            out.push(Window::Regained {
                unit: *unit,
                folder: folder.clone(),
            });
        }
        out.sort();
        out.dedup();
        out
    }

    /// Whether an operation of the step reached the row.
    pub fn in_flight_covers(&self, row: &Row) -> bool {
        self.in_flight.iter().any(|reach| reach.covers(row))
    }

    /// Whether the disk is full and an operation since it filled reached the row.
    pub fn full_covers(&self, row: &Row) -> bool {
        self.full.is_some() && self.full_reach.iter().any(|reach| reach.covers(row))
    }

    pub fn full(&self) -> bool {
        self.full.is_some()
    }

    /// Whether the row lies strictly below a folder regained without a record.
    pub fn regained_covers(&self, row: &Row) -> bool {
        let path = folded(&row.path);
        self.regained
            .iter()
            .chain(&self.regained_until_rest)
            .any(|(unit, folder)| *unit == row.unit && within(&path, folder) && path != *folder)
    }

    /// The busy windows open now.
    pub fn busy(&self) -> &[Held] {
        &self.busy
    }

    /// The busy windows the row lies below now.
    pub fn busy_over<'a>(&'a self, row: &'a Row) -> impl Iterator<Item = &'a Held> + 'a {
        self.busy.iter().filter(|held| held.depth(row).is_some())
    }

    /// The busy windows the row lies below at any path their folder had since the last rest,
    /// with its depth and path below that one.
    pub fn busy_over_any<'a>(
        &'a self,
        row: &'a Row,
    ) -> impl Iterator<Item = (&'a Held, usize, String)> + 'a {
        self.busy.iter().filter_map(|held| {
            held.below_any(row)
                .map(|(depth, below)| (held, depth, below))
        })
    }

    pub fn absent(&self, unit: UnitId) -> bool {
        self.gone.iter().any(|(one, _)| *one == unit)
    }

    /// Whether any absent-unit window is open.
    pub fn any_absent(&self) -> bool {
        !self.gone.is_empty()
    }
}
