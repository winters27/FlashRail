//! The fake change journal (design 11.2): keys, parents and reasons, no names, and a capacity
//! whose overflow drops the oldest records, which a cursor below the first record then reads
//! as a gap (revision 6 3.9.1). A roll back (a volume restored under the same journal id) hands
//! the same USNs to new records, which a cursor's fingerprint then reads as a gap (5.1).

use std::collections::VecDeque;

use crate::platform::{Change, Cursor, Fingerprint, FolderKey, Gap, Target};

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

impl Reason {
    /// The reason as the record's bits carry it.
    pub fn bits(self) -> u32 {
        match self {
            Reason::Create => 0x100,
            Reason::Delete => 0x200,
            Reason::RenameOld => 0x1000,
            Reason::RenameNew => 0x2000,
            Reason::Data => 0x2,
            Reason::Basic => 0x8000,
            Reason::Security => 0x800,
        }
    }
}

/// One record: the parent's key, the entry's own key when it is a folder, its file reference,
/// and the other folders a data change of a multi-link file names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub usn: u64,
    pub parent: FolderKey,
    pub own: FolderKey,
    pub folder: bool,
    pub reason: Reason,
    pub links: Vec<FolderKey>,
    /// The entry's file reference: a folder's key, a file's own id.
    pub file_ref: u128,
    /// When it was written, in seconds.
    pub time: u32,
}

impl Record {
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint {
            usn: self.usn,
            file_ref: self.file_ref,
            reason: self.reason.bits(),
            time: self.time,
        }
    }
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
    /// Records dropped past the capacity so far.
    pub dropped: u64,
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
            dropped: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        parent: FolderKey,
        own: FolderKey,
        folder: bool,
        reason: Reason,
        links: Vec<FolderKey>,
        file_ref: u128,
        time: u32,
    ) {
        self.records.push_back(Record {
            usn: self.next,
            parent,
            own,
            folder,
            reason,
            links,
            file_ref,
            time,
        });
        self.next += 1;
        while self.drops && self.records.len() > self.capacity {
            self.records.pop_front();
            self.dropped += 1;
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

    /// The volume restored to an earlier state under the same journal id: the last `count`
    /// records are gone and the next records take their USNs again.
    pub fn roll_back(&mut self, count: usize) {
        for _ in 0..count.min(self.records.len()) {
            if let Some(record) = self.records.pop_back() {
                self.next = record.usn;
            }
        }
        self.first = self.first.min(self.next);
    }

    /// The cursor's next answer: a gap, the folders of up to `budget` records (each record's
    /// parent; its own key, deep, for a folder created or renamed in; every other link folder
    /// of a data change) with the cursor just past them, or caught up.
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
        // The record the cursor stands after is gone while the cursor stands at the first record
        // kept: a restore that reused the cursor's USNs and a truncation after it look like no
        // change at all, so it is a gap (design 5.1).
        if cursor.usn == self.first && cursor.fingerprint.is_some_and(|seen| seen.usn < self.first) {
            return Change::Gap(Gap::Reused);
        }
        // The record the cursor stands after, when the journal still holds it, must be the
        // one the cursor saw.
        if let Some(seen) = cursor.fingerprint {
            if let Some(now) = self.records.iter().find(|record| record.usn == seen.usn) {
                if now.fingerprint() != seen {
                    return Change::Gap(Gap::Reused);
                }
            }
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
            cursor.fingerprint = Some(record.fingerprint());
            taken += 1;
        }
        if taken == 0 {
            cursor.usn = self.next;
            return Change::Caught(*cursor);
        }
        Change::Folders {
            folders,
            through: *cursor,
        }
    }
}
