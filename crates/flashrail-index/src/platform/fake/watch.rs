//! The fake root watch of a journal-less unit (design 5.2, 11.2): unit-relative paths,
//! actions, a short (8.3) alias in place of a long last name sometimes, and an overflow past
//! its buffer. It records only while armed: a change before the arm is in no record.

use crate::platform::{Change, Cursor, Gap, Target};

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
}

/// An 8.3 alias of a long name: its first six letters or digits, `~1`, and its extension's
/// first three.
pub fn short_alias(name: &[u16]) -> Vec<u16> {
    let text = String::from_utf16_lossy(name);
    let (stem, ext) = match text.rfind('.') {
        Some(dot) if dot > 0 => (&text[..dot], &text[dot + 1..]),
        _ => (text.as_str(), ""),
    };
    let stem: String = stem
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect::<String>()
        .to_uppercase();
    let ext: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(3)
        .collect::<String>()
        .to_uppercase();
    let alias = if ext.is_empty() {
        format!("{stem}~1")
    } else {
        format!("{stem}~1.{ext}")
    };
    alias.encode_utf16().collect()
}

impl Watch {
    pub fn new(capacity: usize) -> Self {
        Self {
            armed: false,
            records: Vec::new(),
            capacity,
            overflowed: false,
        }
    }

    pub fn arm(&mut self) {
        self.armed = true;
    }

    pub fn disarm(&mut self) {
        self.armed = false;
        self.records.clear();
    }

    pub fn push(
        &mut self,
        mut path: Vec<Vec<u16>>,
        action: WatchAction,
        folder: bool,
        short: bool,
    ) {
        if !self.armed {
            return;
        }
        if short {
            if let Some(last) = path.last_mut() {
                if last.len() > 12 || String::from_utf16_lossy(last).contains(' ') {
                    *last = short_alias(last);
                }
            }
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
        self.records.clear();
    }

    /// The next answer: an overflow, the folders of up to `budget` records (each record's
    /// folder, and the entry itself, deep, when a record names a folder entry), or caught up.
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
        let mut folders = Vec::new();
        for record in self.records.drain(..take) {
            let mut parent = record.path.clone();
            parent.pop();
            folders.push((Target::Path(parent), false));
            if record.folder && record.action != WatchAction::Modified {
                folders.push((Target::Path(record.path), true));
            }
        }
        Change::Folders(folders)
    }
}
