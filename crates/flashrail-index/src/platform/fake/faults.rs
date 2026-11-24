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
