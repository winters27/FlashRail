//! The fake change journal (design 11.2): keys, parents and reasons, no names, and a capacity
//! whose overflow drops the oldest records, which a cursor below the first record then reads
//! as a gap (revision 6 3.9.1).

use std::collections::VecDeque;

use crate::platform::{Change, Cursor, FolderKey, Gap, Target};

/// Why a record was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    Create,
    Delete,
    RenameOld,
    RenameNew,
    Data,
    Basic,
    Security,
}

/// One record: the parent's key, the entry's own key when it is a folder, and the other
/// folders a data change of a multi-link file names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub usn: u64,
    pub parent: FolderKey,
    pub own: FolderKey,
    pub folder: bool,
    pub reason: Reason,
    pub links: Vec<FolderKey>,
}

#[derive(Clone, Debug)]
pub struct Journal {
    pub id: u64,
    pub records: VecDeque<Record>,
    /// The first USN still held.
    pub first: u64,
    /// The USN the next record takes.
    pub next: u64,
    pub capacity: usize,
    /// When false the journal keeps every record (the sabotage `fake_journal_gaps` turns
    /// red on).
    pub drops: bool,
}

impl Journal {
    pub fn new(id: u64, capacity: usize) -> Self {
        Self {
            id,
            records: VecDeque::new(),
            first: 1,
            next: 1,
            capacity,
            drops: true,
        }
    }

    pub fn push(
        &mut self,
        parent: FolderKey,
        own: FolderKey,
        folder: bool,
        reason: Reason,
        links: Vec<FolderKey>,
    ) {
        self.records.push_back(Record {
            usn: self.next,
            parent,
            own,
            folder,
            reason,
            links,
        });
        self.next += 1;
        while self.drops && self.records.len() > self.capacity {
            self.records.pop_front();
            self.first = self.records.front().map_or(self.next, |record| record.usn);
        }
    }

    /// Every record dropped at once: the journal truncated.
    pub fn truncate(&mut self) {
        if self.drops {
            self.records.clear();
            self.first = self.next;
        }
    }

    /// The journal deleted and created again: a new id.
    pub fn recreate(&mut self) {
        self.id += 1000;
        self.records.clear();
        self.first = self.next;
    }

    /// The cursor's next answer: a gap, the folders of up to `budget` records (each record's
    /// parent; its own key, deep, for a folder created or renamed in; every other link folder
    /// of a data change), or caught up.
    pub fn step(&self, cursor: &mut Cursor, budget: usize) -> Change {
        if cursor.journal != self.id {
            return Change::Gap(Gap::Recreated);
        }
        if cursor.usn < self.first {
            return Change::Gap(Gap::Lost);
        }
        if cursor.usn > self.next {
            return Change::Gap(Gap::Reused);
        }
        let mut folders = Vec::new();
        let mut taken = 0;
        let from = cursor.usn;
        for record in self.records.iter().filter(|record| record.usn >= from) {
            if taken == budget {
                break;
            }
            folders.push((Target::Key(record.parent), false));
            if record.folder && matches!(record.reason, Reason::Create | Reason::RenameNew) {
                folders.push((Target::Key(record.own), true));
            }
            if record.folder && matches!(record.reason, Reason::Basic | Reason::Security) {
                folders.push((Target::Key(record.own), false));
            }
            for link in &record.links {
                folders.push((Target::Key(*link), false));
            }
            cursor.usn = record.usn + 1;
            taken += 1;
        }
        if taken == 0 {
            cursor.usn = self.next;
            return Change::Caught(*cursor);
        }
        Change::Folders(folders)
    }
}
