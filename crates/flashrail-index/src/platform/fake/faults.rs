//! A fake of the in-page error handler (design 9): ranges registered and cleared, and a fault the
//! harness raises inside one of them, left as the breadcrumb a reader then finds.

use crate::platform::{MappingFaults, RangeId};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FakeFaults {
    /// Each registered range: its id, start and length.
    pub ranges: Vec<(RangeId, usize, usize)>,
    next: RangeId,
    last: Option<(RangeId, u32)>,
}

impl FakeFaults {
    /// An in-page error at `at` with `status`: the breadcrumb names the range holding it, and a
    /// fault outside every range leaves none (the handler passes it on).
    pub fn fault(&mut self, at: usize, status: u32) -> bool {
        let hit = self
            .ranges
            .iter()
            .find(|(_, start, len)| (*start..start + len).contains(&at))
            .map(|(id, _, _)| *id);
        if let Some(id) = hit {
            self.last = Some((id, status));
        }
        hit.is_some()
    }

    /// An in-page error with `status` inside a registered range, the range and the offset in it
    /// picked by `pick`; `false` when no range is registered, so nothing was raised.
    pub fn fault_in_a_range(&mut self, pick: u32, status: u32) -> bool {
        if self.ranges.is_empty() {
            return false;
        }
        let pick = pick as usize;
        let (_, start, len) = self.ranges[pick % self.ranges.len()];
        self.fault(start + (pick / self.ranges.len()) % len, status)
    }

    /// How many ranges were ever registered.
    pub fn registered(&self) -> RangeId {
        self.next
    }

    /// The process ended: its handler went with it, and every range it knew.
    pub fn process_ended(&mut self) {
        self.ranges.clear();
        self.last = None;
    }
}

impl MappingFaults for FakeFaults {
    fn register(&mut self, start: usize, len: usize) -> Option<RangeId> {
        if len == 0 {
            return None;
        }
        self.next += 1;
        self.ranges.push((self.next, start, len));
        Some(self.next)
    }

    fn clear(&mut self, range: RangeId) {
        self.ranges.retain(|(id, _, _)| *id != range);
        if self.last.is_some_and(|(id, _)| id == range) {
            self.last = None;
        }
    }

    fn breadcrumb(&self) -> Option<(RangeId, u32)> {
        self.last
    }
}
