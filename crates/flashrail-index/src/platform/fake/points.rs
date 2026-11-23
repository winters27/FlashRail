//! In-step points (design 11.2): the fake holds a queue of pending operations and applies
//! each at the named point the generator picked. Record reads and listings reach their points
//! inside the fake's own calls; every other point is reached by the index saying so
//! (`Fake::reach`), so any operation can land between any two steps of a job.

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
}

/// An operation waiting for its point: it changes the disk (and, in the harness, the model).
pub type Pending = Box<dyn FnOnce(&mut Disk)>;

#[derive(Default)]
pub struct Points {
    queue: Vec<(Point, Pending)>,
    /// Points of this kind are not waited for: their operations apply when queued. The
    /// sabotage `in_step_points_reach_the_index` must turn red on.
    pub ignoring: Option<Point>,
    /// How many operations each kind of point applied.
    pub applied: Vec<(Point, u32)>,
}

impl Points {
    /// Queues `pending` for `point`; hands it back when the point is ignored, to apply now.
    pub fn push(&mut self, point: Point, pending: Pending) -> Option<Pending> {
        if self
            .ignoring
            .is_some_and(|ignored| ignored.same_kind(point))
        {
            return Some(pending);
        }
        self.queue.push((point, pending));
        None
    }

    /// The operations waiting at `point`, in the order they were queued.
    pub fn take(&mut self, point: Point) -> Vec<Pending> {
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
            match self.applied.iter_mut().find(|(at, _)| at.same_kind(point)) {
                Some(count) => count.1 += out.len() as u32,
                None => self.applied.push((point, out.len() as u32)),
            }
        }
        out
    }

    /// Every operation still waiting: their points never came this step.
    pub fn drain(&mut self) -> Vec<Pending> {
        self.queue.drain(..).map(|(_, pending)| pending).collect()
    }

    pub fn waiting(&self) -> usize {
        self.queue.len()
    }
}
