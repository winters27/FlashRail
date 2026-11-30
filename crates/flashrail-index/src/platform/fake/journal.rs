//! The fake change journal (design 11.2): keys, parents and reasons, no names, and a capacity
//! whose overflow drops the oldest records, which a cursor below the first record then reads
//! as a gap (revision 6 3.9.1). A roll back (a volume restored under the same journal id) hands
//! the same USNs to new records, which a cursor's fingerprint then reads as a gap (5.1).

use std::collections::VecDeque;

use crate::platform::{Change, Changed, Cursor, Fingerprint, FolderKey, Gap, Reasons, Target};

/// The reasons as a Windows record's bits carry them.
fn bits(reasons: Reasons) -> u32 {
    let mut out = 0;
    for (reason, bit) in [
        (Reasons::CREATE, 0x100),
        (Reasons::DELETE, 0x200),
        (Reasons::RENAME_OLD, 0x1000),
        (Reasons::RENAME_NEW, 0x2000),
        (Reasons::DATA, 0x2),
        (Reasons::BASIC, 0x8000),
        (Reasons::SECURITY, 0x800),
    ] {
        if reasons.any(reason) {
            out |= bit;
        }
    }
    out
}

/// One record: the parent's key, the entry's own key when it is a folder, its file reference,
/// and the other folders a data change of a multi-link file names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub usn: u64,
    pub parent: FolderKey,
    pub own: FolderKey,
    pub folder: bool,
    pub reasons: Reasons,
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
            reason: bits(self.reasons),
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
        reasons: Reasons,
        links: Vec<FolderKey>,
        file_ref: u128,
        time: u32,
    ) {
        self.records.push_back(Record {
            usn: self.next,
            parent,
            own,
            folder,
            reasons,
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

    /// The folders that held a link to `file` when its records were written: each record's
    /// parent and the other folders its data records named, each once. None when the journal
    /// holds no record of it.
    pub fn links_of(&self, file: u128) -> Vec<FolderKey> {
        let mut out = Vec::new();
        for record in &self.records {
            if record.folder || record.file_ref != file {
                continue;
            }
            for folder in std::iter::once(&record.parent).chain(&record.links) {
                if !out.contains(folder) {
                    out.push(*folder);
                }
            }
        }
        out
    }

    /// The cursor's next answer: a gap, up to `budget` records with the cursor just past them,
    /// or caught up.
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
        let mut records = Vec::new();
        let from = cursor.usn;
        for record in self.records.iter().filter(|record| record.usn >= from) {
            if records.len() == budget {
                break;
            }
            records.push(Changed {
                parent: Target::Key(record.parent),
                own: record.folder.then_some(Target::Key(record.own)),
                file: (!record.folder).then_some(record.file_ref),
                reasons: record.reasons,
            });
            cursor.usn = record.usn + 1;
            cursor.fingerprint = Some(record.fingerprint());
        }
        if records.is_empty() {
            cursor.usn = self.next;
            return Change::Caught(*cursor);
        }
        Change::Records {
            records,
            through: *cursor,
        }
    }
}
