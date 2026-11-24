//! In-step points (design 11.2): the fake holds a queue of pending operations and applies each
//! at the named point the generator picked. Record reads and listings reach their points inside
//! the fake's own calls; every other point is reached by the index saying so (`Fake::reach`), so
//! any operation can land between any two steps of a job.
//!
//! What applied where is counted, `take` (the index reached the point) apart from `drain` (its
//! point never came and the harness applied it at rest), so a gate can hold that the index
//! announced every kind of point it is meant to (card F1.1b, M8).

use std::collections::BTreeMap;

use super::faults::FakeFaults;
use super::volume::Disk;

/// A named point inside the index's work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Point {
    AfterRecordRead(u32),
    InsideListing { listing: u32, entry: u32 },
    CrawlListingThenAppend,
    ListThenArm,
    BeforeCommit,
    InsideRebuild(u32),
    InsideSwitch(u32),
    InsideRewrite(u32),
    PublishThenMap,
}

impl Point {
    /// The same point whatever its numbers, for `ignoring`.
    pub fn same_kind(self, other: Point) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }

    /// The point with its numbers set to 0: one key per kind.
    pub fn kind(self) -> Point {
        match self {
            Point::AfterRecordRead(_) => Point::AfterRecordRead(0),
            Point::InsideListing { .. } => Point::InsideListing {
                listing: 0,
                entry: 0,
            },
            Point::InsideRebuild(_) => Point::InsideRebuild(0),
            Point::InsideSwitch(_) => Point::InsideSwitch(0),
            Point::InsideRewrite(_) => Point::InsideRewrite(0),
            other => other,
        }
    }

    /// Every kind, as [`Point::kind`] keys them.
    pub const KINDS: [Point; 9] = [
        Point::AfterRecordRead(0),
        Point::InsideListing {
            listing: 0,
            entry: 0,
        },
        Point::CrawlListingThenAppend,
        Point::ListThenArm,
        Point::BeforeCommit,
        Point::InsideRebuild(0),
        Point::InsideSwitch(0),
        Point::InsideRewrite(0),
        Point::PublishThenMap,
    ];
}

/// An operation waiting for its point: it changes the disk (and, in the harness, the model), or
/// raises an in-page error inside a range the index registered.
pub type Pending = Box<dyn FnOnce(&mut Disk, &mut FakeFaults)>;

#[derive(Default)]
pub struct Points {
    queue: Vec<(Point, Pending)>,
    /// Points of these kinds are not waited for: their operations apply when queued. The
    /// sabotage `in_step_points_reach_the_index` turns on, every kind but a toy's own at once.
    pub ignoring: Vec<Point>,
    /// How many operations each kind of point applied when the index reached it.
    pub applied: BTreeMap<Point, u32>,
    /// The same, by the exact point, for the job steps (`InsideRebuild(k)` for each `k`).
    pub applied_exact: BTreeMap<Point, u32>,
    /// How many operations applied at rest because their point never came.
    pub drained: u32,
}

impl Points {
    /// Queues `pending` for `point`; hands it back when the point is ignored, to apply now.
    pub fn push(&mut self, point: Point, pending: Pending) -> Option<Pending> {
        if self.ignoring.iter().any(|ignored| ignored.same_kind(point)) {
            return Some(pending);
        }
        self.queue.push((point, pending));
        None
    }

    /// The operations waiting at `point`, in the order they were queued.
    pub fn take(&mut self, point: Point) -> Vec<Pending> {
        if self.queue.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut kept = Vec::new();
        for (at, pending) in self.queue.drain(..) {
            if at == point {
                out.push(pending);
            } else {
                kept.push((at, pending));
            }
        }
        self.queue = kept;
        if !out.is_empty() {
            *self.applied.entry(point.kind()).or_default() += out.len() as u32;
            *self.applied_exact.entry(point).or_default() += out.len() as u32;
        }
        out
    }

    /// Every operation still waiting: their points never came this step.
    pub fn drain(&mut self) -> Vec<Pending> {
        self.drained += self.queue.len() as u32;
        self.queue.drain(..).map(|(_, pending)| pending).collect()
    }

    pub fn waiting(&self) -> usize {
        self.queue.len()
    }
}
