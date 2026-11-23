//! The windows the design allows (design 11.4), computed from the model's own operations and
//! the fake platform's states as the generator scheduled them, never from an index.
//!
//! | Window | Allows | Ends |
//! | --- | --- | --- |
//! | in flight | an entry an operation of the step touched may be missing, or answer with any path and facts it had since the last rest | the step's rest |
//! | busy | rows at or below a folder held busy may be any version since it last rested free; entries below it created since may be missing | it frees and a wake runs |
//! | absent unit | every row of the unit is missing; none answers | it returns and its catch-up rests |
//! | disk full | every change since the disk filled is in flight | space returns and a wake runs |
//! | access regained without a record | the subtree of a folder made readable with no security record may be missing | the next start's first crawl rests |
//!
//! The busy window covers the folder's whole subtree, not only its direct rows: a child
//! deleted while its parent is busy fails its own listing with "gone", and the design writes
//! a removal only from a successful listing of the parent (5.1), so the child's rows stay
//! until the parent frees.

use std::collections::BTreeSet;

use super::history::Reach;
use super::model::{Row, UnitId};
use crate::scope::{folded, within};

/// One open window.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Window {
    /// The step's operations reached here.
    InFlight(Reach),
    /// A folder (folded path) held busy or failing since `since`, the step it went busy.
    Busy {
        unit: UnitId,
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
    /// An operation of the step reached here.
    Touched(Reach),
    /// The fake holds a folder busy (or failing) until step `until`.
    Busy {
        unit: UnitId,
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

/// The windows open now, from the events so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Windows {
    step: u64,
    in_flight: BTreeSet<Reach>,
    busy: Vec<(UnitId, String, u64, u64)>,
    gone: Vec<(UnitId, u64)>,
    full: Option<(u64, u64)>,
    full_reach: BTreeSet<Reach>,
    regained: BTreeSet<(UnitId, String)>,
    /// Regained windows a start ends when its first crawl rests.
    regained_until_rest: BTreeSet<(UnitId, String)>,
    /// Each busy folder's written spelling, by its folded one.
    written: std::collections::BTreeMap<(UnitId, String), String>,
}

impl Windows {
    /// The windows after `events`, replayed from nothing: what `windows_come_from_the_model`
    /// holds equal to the harness's own run.
    pub fn replay(events: &[Event]) -> Self {
        let mut windows = Self::default();
        for event in events {
            windows.see(event);
        }
        windows
    }

    pub fn see(&mut self, event: &Event) {
        match event {
            Event::Step(step) => self.step = *step,
            Event::Touched(reach) => {
                self.in_flight.insert(reach.clone());
                if self.full.is_some() {
                    self.full_reach.insert(reach.clone());
                }
            }
            Event::Busy {
                unit,
                folder,
                until,
            } => {
                let spelled = folder.clone();
                let folder = folded(folder);
                self.written.insert((*unit, folder.clone()), spelled);
                match self
                    .busy
                    .iter_mut()
                    .find(|(one, path, _, _)| one == unit && *path == folder)
                {
                    Some(held) => held.3 = held.3.max(*until),
                    None => self.busy.push((*unit, folder, self.step, *until)),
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
                let (written_from, written_to) = (from.clone(), to.clone());
                let (from, to) = (folded(from), folded(to));
                let respelled: Vec<((UnitId, String), String)> = self
                    .written
                    .iter()
                    .filter(|((held, folder), _)| held == unit && within(folder, &from))
                    .map(|((held, folder), spelled)| {
                        let tail = spelled.get(written_from.len()..).unwrap_or("").to_string();
                        (
                            (*held, format!("{to}{}", &folder[from.len()..])),
                            format!("{written_to}{tail}"),
                        )
                    })
                    .collect();
                self.written.extend(respelled);
                let moved = |folder: &String| -> Option<String> {
                    within(folder, &from).then(|| format!("{to}{}", &folder[from.len()..]))
                };
                let mut added = Vec::new();
                for (held, folder, since, until) in &self.busy {
                    if held == unit {
                        if let Some(new) = moved(folder) {
                            added.push((*held, new, *since, *until));
                        }
                    }
                }
                // A window already at the new path (a swap moves one folder onto another's old
                // name) holds until the later of the two, from the earlier.
                for one in added {
                    match self
                        .busy
                        .iter_mut()
                        .find(|(held, folder, _, _)| *held == one.0 && *folder == one.1)
                    {
                        Some(there) => {
                            there.2 = there.2.min(one.2);
                            there.3 = there.3.max(one.3);
                        }
                        None => self.busy.push(one),
                    }
                }
                self.keep_written();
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
                self.regained_until_rest.clear();
                self.in_flight.clear();
                let step = self.step;
                self.busy.retain(|(_, _, _, until)| *until > step);
                self.keep_written();
                self.gone.retain(|(_, until)| *until > step);
                if self.full.is_some_and(|(_, until)| until <= step) {
                    self.full = None;
                    self.full_reach.clear();
                }
            }
        }
    }

    /// Keeps the written spellings of the busy windows open now, and no others: a folder
    /// moved again and again would otherwise leave a spelling at every path it passed.
    fn keep_written(&mut self) {
        let open: BTreeSet<(UnitId, String)> = self
            .busy
            .iter()
            .map(|(unit, folder, _, _)| (*unit, folder.clone()))
            .collect();
        self.written.retain(|key, _| open.contains(key));
    }

    /// Every window open now, in one order.
    pub fn open(&self) -> Vec<Window> {
        let mut out: Vec<Window> = self
            .in_flight
            .iter()
            .cloned()
            .map(Window::InFlight)
            .collect();
        for (unit, folder, since, _) in &self.busy {
            out.push(Window::Busy {
                unit: *unit,
                folder: folder.clone(),
                since: *since,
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

    /// Whether `row` may be missing now.
    pub fn may_miss(&self, row: &Row) -> bool {
        self.in_flight.iter().any(|reach| reach.covers(row))
            || self.full.is_some() && self.full_reach.iter().any(|reach| reach.covers(row))
            || self.under_busy(row)
            || self.absent(row.unit)
            || self
                .regained
                .iter()
                .chain(&self.regained_until_rest)
                .any(|(unit, folder)| {
                    *unit == row.unit
                        && within(&folded(&row.path), folder)
                        && folded(&row.path) != *folder
                })
    }

    /// Whether `row` may answer with any version it had since the last rest (in flight) or
    /// since its busy folder last rested free (busy).
    pub fn may_be_stale(&self, row: &Row) -> bool {
        self.in_flight.iter().any(|reach| reach.covers(row))
            || self.full.is_some() && self.full_reach.iter().any(|reach| reach.covers(row))
            || self.under_busy(row)
    }

    /// Whether `row` lies at or below a busy folder.
    pub fn under_busy(&self, row: &Row) -> bool {
        let path = folded(&row.path);
        self.busy.iter().any(|(unit, folder, _, _)| {
            *unit == row.unit && within(&path, folder) && path != *folder
        })
    }

    /// Each busy folder: its unit and its folded path.
    pub fn busy_folders(&self) -> Vec<(UnitId, String)> {
        self.busy
            .iter()
            .map(|(unit, folder, _, _)| (*unit, folder.clone()))
            .collect()
    }

    /// Each busy folder as it was written, for finding it in a tree whose folders may compare
    /// names exactly.
    pub fn busy_written(&self) -> Vec<(UnitId, String)> {
        self.busy
            .iter()
            .map(|(unit, folder, _, _)| {
                (
                    *unit,
                    self.written
                        .get(&(*unit, folder.clone()))
                        .cloned()
                        .unwrap_or_else(|| folder.clone()),
                )
            })
            .collect()
    }

    pub fn absent(&self, unit: UnitId) -> bool {
        self.gone.iter().any(|(one, _)| *one == unit)
    }

    /// Whether any window but in flight is open: at rest, only these excuse a difference.
    pub fn any_at_rest(&self) -> bool {
        !self.busy.is_empty()
            || !self.gone.is_empty()
            || self.full.is_some()
            || !self.regained.is_empty()
            || !self.regained_until_rest.is_empty()
    }
}
