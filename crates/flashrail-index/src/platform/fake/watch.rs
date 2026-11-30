//! The fake root watch of a journal-less unit (design 5.2, 11.2): unit-relative paths, actions,
//! the entry's 8.3 alias in place of its long last name sometimes (the alias the disk assigned
//! it in its folder, `volume::short_name`), and an overflow past its buffer. It records only
//! while armed: a change before the arm is in no record. It never expands an alias: the index
//! does that through the parent's listing.

use crate::platform::{Change, Changed, Cursor, Gap, Reasons, Target};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WatchAction {
    Added,
    Removed,
    Modified,
    RenamedOld,
    RenamedNew,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchRecord {
    pub path: Vec<Vec<u16>>,
    pub action: WatchAction,
    pub folder: bool,
}

#[derive(Clone, Debug)]
pub struct Watch {
    pub armed: bool,
    pub records: Vec<WatchRecord>,
    pub capacity: usize,
    pub overflowed: bool,
    /// Overflows so far.
    pub overflows: u64,
}

impl Watch {
    pub fn new(capacity: usize) -> Self {
        Self {
            armed: false,
            records: Vec::new(),
            capacity,
            overflowed: false,
            overflows: 0,
        }
    }

    pub fn arm(&mut self) {
        self.armed = true;
    }

    pub fn disarm(&mut self) {
        self.armed = false;
        self.records.clear();
    }

    /// Records a change at `path`, its last name already the alias when the record names it so.
    pub fn push(&mut self, path: Vec<Vec<u16>>, action: WatchAction, folder: bool) {
        if !self.armed {
            return;
        }
        self.records.push(WatchRecord {
            path,
            action,
            folder,
        });
        if self.records.len() > self.capacity {
            self.overflow();
        }
    }

    /// The buffer overflows: every record of it is lost.
    pub fn overflow(&mut self) {
        self.overflowed = true;
        self.overflows += 1;
        self.records.clear();
    }

    /// The next answer: an overflow, up to `budget` records, or caught up. A watch names paths
    /// and no file references, and its `Modified` does not say what changed: `DATA`.
    pub fn step(&mut self, budget: usize) -> Change {
        if self.overflowed {
            self.overflowed = false;
            self.armed = false;
            return Change::Gap(Gap::Overflow);
        }
        if self.records.is_empty() {
            return Change::Caught(Cursor::default());
        }
        let take = budget.min(self.records.len());
        let mut records = Vec::new();
        for record in self.records.drain(..take) {
            let mut parent = record.path.clone();
            parent.pop();
            records.push(Changed {
                parent: Target::Path(parent),
                own: record.folder.then_some(Target::Path(record.path)),
                file: None,
                reasons: match record.action {
                    WatchAction::Added => Reasons::CREATE,
                    WatchAction::Removed => Reasons::DELETE,
                    WatchAction::Modified => Reasons::DATA,
                    WatchAction::RenamedOld => Reasons::RENAME_OLD,
                    WatchAction::RenamedNew => Reasons::RENAME_NEW,
                },
            });
        }
        Change::Records {
            records,
            through: Cursor::default(),
        }
    }
}
