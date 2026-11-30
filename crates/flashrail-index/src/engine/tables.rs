//! The writer's tables (design 4.1): for each folder with records, its newest header and its
//! content as a difference from its base content (each name added, changed or removed, with
//! where its bytes live); every folder's content stamp, and so the known set. Built at open by
//! replaying the list over the base, updated at every append.
//!
//! A folder's content is its base children with its records' differences applied in list order
//! (design 4.2). A base folder with no record answers from the base alone and costs nothing
//! here, so a wide folder with one changed file holds one name, never its width (M10).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::base::{Base, BaseView, SUB};
use super::records::{difference, join_path, same_facts, Entry, Header, Kind, Outcome, Repl};
use super::tree::Tree;
use crate::platform::{Storage, StoreError};

/// One name of a folder's content that differs from its base content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The entry now, or `None` when the name was removed.
    pub entry: Option<Entry>,
    /// The base entry it replaces or removes.
    pub base: Option<u32>,
    /// The record whose bytes hold it.
    pub at: u64,
}

/// A folder with records.
#[derive(Clone, Debug)]
pub struct Folder {
    pub header: Header,
    /// Where its newest record starts.
    pub at: u64,
    /// Its base ordinal, when the base holds it.
    pub ordinal: Option<u32>,
    pub overlay: BTreeMap<Vec<u8>, Change>,
}

/// One unit's tables.
#[derive(Clone, Debug)]
pub struct Tables {
    pub unit: u32,
    pub base: Arc<Base>,
    pub folders: HashMap<u64, Folder>,
    /// Each folder's content stamp: the newest listing of it accepted since the start, equal or
    /// not (design 4.1). Every key here, in the base or in a record, is known.
    pub stamps: HashMap<u64, u64>,
    /// The stamp counter at the snapshot the base was made at.
    pub floor: u64,
}

impl Tables {
    pub fn new(unit: u32, base: Arc<Base>, floor: u64) -> Self {
        Tables {
            unit,
            base,
            folders: HashMap::new(),
            stamps: HashMap::new(),
            floor,
        }
    }

    /// The tables with their base's files where `io` maps them.
    pub fn read<'a>(&'a self, io: &'a dyn Storage) -> Result<Read<'a>, StoreError> {
        Ok(Read {
            tables: self,
            base: self.base.view(io)?,
        })
    }
}

impl BaseView<'_> {
    /// A base folder's children as entries, each with its rank, in exact-name order.
    pub fn base_children(&self, ordinal: u32) -> Vec<(u32, Entry)> {
        let base = self;
        let items = base.items(ordinal);
        let count = items.len() / 4;
        // A keyed child's key is its subtree's folder key.
        let mut keys: HashMap<&[u8], u64> = HashMap::new();
        for at in 0..count {
            let item = BaseView::item(items, at);
            if item & SUB != 0 {
                let child = item & !SUB;
                if let Some((_, name)) = base.folder_parent(child) {
                    keys.insert(name, base.folder_key(child));
                }
            }
        }
        let mut out = Vec::with_capacity(count);
        for at in 0..count {
            let item = BaseView::item(items, at);
            if item & SUB != 0 {
                continue;
            }
            let entry = base.entry(item);
            out.push((
                item,
                Entry {
                    name: entry.name.to_vec(),
                    kind: entry.kind,
                    hidden: entry.hidden(),
                    kib: entry.kib,
                    time: entry.time,
                    key: if entry.kind.keyed() {
                        keys.get(entry.name).copied().unwrap_or(0)
                    } else {
                        0
                    },
                },
            ));
        }
        out
    }

    /// The base entry of a folder with exactly `name`: its rank and the entry.
    pub fn base_child(&self, ordinal: u32, name: &[u8]) -> Option<(u32, Entry)> {
        let base = self;
        let rank = base.child(ordinal, name)?;
        let entry = base.entry(rank);
        let key = if entry.kind.keyed() {
            self.base_child_key(ordinal, name).unwrap_or(0)
        } else {
            0
        };
        Some((
            rank,
            Entry {
                name: entry.name.to_vec(),
                kind: entry.kind,
                hidden: entry.hidden(),
                kib: entry.kib,
                time: entry.time,
                key,
            },
        ))
    }

    /// The key of a base folder's keyed child `name`: its subtree's folder, by one binary search
    /// of the folder's path keys.
    pub fn base_child_key(&self, ordinal: u32, name: &[u8]) -> Option<u64> {
        let base = self;
        let items = base.items(ordinal);
        let count = items.len() / 4;
        let (mut lo, mut hi) = (0, count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (key, sub) = base.item_key(BaseView::item(items, mid));
            if super::order::key_cmp(key, sub, name, true) == std::cmp::Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let item = (lo < count).then(|| BaseView::item(items, lo))?;
        (item & SUB != 0 && base.item_key(item).0 == name).then(|| base.folder_key(item & !SUB))
    }
}

/// A unit's tables over its base's files. It borrows the store, so nothing is written while it
/// lives, and its reads do not fail.
pub struct Read<'a> {
    pub tables: &'a Tables,
    pub base: BaseView<'a>,
}

impl std::ops::Deref for Read<'_> {
    type Target = Tables;

    fn deref(&self) -> &Tables {
        self.tables
    }
}

impl Read<'_> {
    /// The base's own header of a base folder: its base parent and name, its path, its facts.
    pub fn base_header(&self, ordinal: u32) -> Header {
        let base = &self.base;
        let mut names = Vec::new();
        let mut at = ordinal;
        while let Some((parent, name)) = base.folder_parent(at) {
            names.push(name.to_vec());
            at = parent;
        }
        names.reverse();
        let (outcome, case_sensitive) = base.folder_facts(ordinal);
        let (parent, name, time, hidden) = match base.folder_entry(ordinal) {
            Some(rank) => {
                let entry = base.entry(rank);
                (
                    base.folder_key(entry.folder),
                    entry.name.to_vec(),
                    entry.time,
                    entry.hidden(),
                )
            }
            None => (0, Vec::new(), 0, false),
        };
        Header {
            key: base.folder_key(ordinal),
            parent,
            name,
            path: join_path(&names),
            time,
            hidden,
            outcome,
            case_sensitive,
            stamp: self.floor,
        }
    }

    /// A folder's newest header: its newest record's, or the base's.
    pub fn header(&self, key: u64) -> Option<Header> {
        if let Some(folder) = self.folders.get(&key) {
            return Some(folder.header.clone());
        }
        self.base.ordinal(key).map(|ordinal| self.base_header(ordinal))
    }

    /// A folder's pointer (design 4.2): its parent's key and its exact name, from its newest
    /// record, else its base parent and base name.
    pub fn pointer(&self, key: u64) -> Option<(u64, Vec<u8>)> {
        if let Some(folder) = self.folders.get(&key) {
            return Some((folder.header.parent, folder.header.name.clone()));
        }
        let ordinal = self.base.ordinal(key)?;
        let (parent, name) = self.base.folder_parent(ordinal)?;
        Some((self.base.folder_key(parent), name.to_vec()))
    }

    /// A folder's content now, in exact-name order: `None` when it has none (never listed).
    pub fn content(&self, key: u64) -> Option<Vec<Entry>> {
        let folder = self.folders.get(&key);
        let ordinal = folder
            .map_or_else(|| self.base.ordinal(key), |folder| folder.ordinal);
        if folder.is_none() && ordinal.is_none() {
            return None;
        }
        let mut out: BTreeMap<Vec<u8>, Entry> = BTreeMap::new();
        if let Some(ordinal) = ordinal {
            for (_, entry) in self.base.base_children(ordinal) {
                out.insert(entry.name.clone(), entry);
            }
        }
        if let Some(folder) = folder {
            for (name, change) in &folder.overlay {
                match &change.entry {
                    Some(entry) => {
                        out.insert(name.clone(), entry.clone());
                    }
                    None => {
                        out.remove(name);
                    }
                }
            }
        }
        Some(out.into_values().collect())
    }

    /// The entry of a folder's content with exactly `name`.
    pub fn child(&self, key: u64, name: &[u8]) -> Option<Entry> {
        let folder = self.folders.get(&key);
        if let Some(change) = folder.and_then(|folder| folder.overlay.get(name)) {
            return change.entry.clone();
        }
        let ordinal = folder.map_or_else(|| self.base.ordinal(key), |folder| folder.ordinal)?;
        self.base.base_child(ordinal, name).map(|(_, entry)| entry)
    }
}

impl Tables {
    /// The content stamp of a folder: its newest accepted listing's, else its newest record's,
    /// else the floor (design 4.1).
    pub fn content_stamp(&self, key: u64) -> u64 {
        self.stamps
            .get(&key)
            .copied()
            .or_else(|| self.folders.get(&key).map(|folder| folder.header.stamp))
            .unwrap_or(self.floor)
    }
}

impl Read<'_> {
    /// What appending a listing of a folder would write: `None` when the listing is older than
    /// the folder's content, or equal to it in every name and fact and in where it says the
    /// folder is (an equal re-list appends nothing, S15). Each step of the merge of the listing
    /// with the content is counted in `steps`.
    pub fn prepare(&self, header: &Header, entries: &[Entry], steps: &mut u64) -> Option<Repl> {
        if header.stamp <= self.content_stamp(header.key) && self.known(header.key) {
            return None;
        }
        let old = self.content(header.key);
        let (changed, removed) = match &old {
            Some(old) => difference(old.iter(), entries, steps),
            None => {
                *steps += entries.len() as u64;
                (entries.to_vec(), Vec::new())
            }
        };
        let same_header = self
            .header(header.key)
            .is_some_and(|was| was.same_place(header));
        if old.is_some() && same_header && changed.is_empty() && removed.is_empty() {
            return None;
        }
        Some(Repl {
            header: header.clone(),
            whole: old.is_none(),
            changed,
            removed,
            total: entries.len() as u32,
            dates: Vec::new(),
        })
    }

    /// Whether the key is known: in the base, in a record, or stamped by a listing.
    pub fn known(&self, key: u64) -> bool {
        self.folders.contains_key(&key)
            || self.stamps.contains_key(&key)
            || self.base.ordinal(key).is_some()
    }
}

impl Tables {
    /// Applies a record appended (or replayed) at `at`, over the view of their base.
    pub fn apply(&mut self, base: &BaseView<'_>, repl: &Repl, at: u64) {
        let key = repl.header.key;
        let ordinal = self
            .folders
            .get(&key)
            .map_or_else(|| base.ordinal(key), |folder| folder.ordinal);
        let mut overlay = self
            .folders
            .remove(&key)
            .map(|folder| folder.overlay)
            .unwrap_or_default();
        if repl.whole {
            // No content before: every base child is gone unless the record holds it.
            overlay.clear();
            if let Some(ordinal) = ordinal {
                for (rank, entry) in base.base_children(ordinal) {
                    overlay.insert(
                        entry.name.clone(),
                        Change {
                            entry: None,
                            base: Some(rank),
                            at,
                        },
                    );
                }
            }
        }
        for entry in &repl.changed {
            let base = ordinal.and_then(|ordinal| base.base_child(ordinal, &entry.name));
            match base {
                Some((_, was)) if same_facts(&was, entry) => {
                    overlay.remove(&entry.name);
                }
                Some((rank, _)) => {
                    overlay.insert(
                        entry.name.clone(),
                        Change {
                            entry: Some(entry.clone()),
                            base: Some(rank),
                            at,
                        },
                    );
                }
                None => {
                    overlay.insert(
                        entry.name.clone(),
                        Change {
                            entry: Some(entry.clone()),
                            base: None,
                            at,
                        },
                    );
                }
            }
        }
        for name in &repl.removed {
            let base = ordinal.and_then(|ordinal| base.child(ordinal, name));
            match base {
                Some(rank) => {
                    overlay.insert(
                        name.clone(),
                        Change {
                            entry: None,
                            base: Some(rank),
                            at,
                        },
                    );
                }
                None => {
                    overlay.remove(name);
                }
            }
        }
        self.stamps.insert(key, repl.header.stamp);
        self.folders.insert(
            key,
            Folder {
                header: repl.header.clone(),
                at,
                ordinal,
                overlay,
            },
        );
    }
}

impl Read<'_> {
    /// The bytes a list rewrite would write for this unit's folders (design 4.1, live bytes):
    /// each record [`Read::kept`] writes.
    pub fn live_bytes(&self, tree: &Tree) -> u64 {
        self.folders
            .keys()
            .filter_map(|key| self.kept(tree, *key))
            .map(|repl| repl.encoded_len() as u64)
            .sum()
    }

    /// What a list rewrite writes for a folder with records (design 4.1, 6.1). While the tree
    /// reaches it (placed, or unlisted), its record rebased onto the base, or nothing when that
    /// equals its base. A folder the base holds that the tree no longer reaches would fall back
    /// to its base place, base copy and all, without a record: it keeps a header-only `unlisted`
    /// marker there, as the merge writes one, so wherever a listing names it next it is
    /// unlisted. A folder only the records held is left out.
    pub fn kept(&self, tree: &Tree, key: u64) -> Option<Repl> {
        if tree.reaches(&self.base, key) {
            return self.rebased(key);
        }
        let ordinal = self.folders.get(&key)?.ordinal?;
        let mut header = self.base_header(ordinal);
        header.outcome = Outcome::Unlisted;
        header.stamp = self.content_stamp(key);
        Some(Repl {
            header,
            whole: false,
            changed: Vec::new(),
            removed: Vec::new(),
            total: self.base.child_count(ordinal) as u32,
            dates: Vec::new(),
        })
    }
}

impl Tables {
    /// Carries `from`'s content stamps into these tables for the keys `keep` admits, each the
    /// newer of the two: a record written again carries its own start stamp, and an equal
    /// listing accepted after it is newer (design 4.1).
    pub fn carry_stamps(&mut self, from: &HashMap<u64, u64>, keep: impl Fn(u64) -> bool) {
        for (&key, &stamp) in from {
            if keep(key) {
                let held = self.stamps.entry(key).or_insert(stamp);
                *held = (*held).max(stamp);
            }
        }
    }
}

impl Read<'_> {
    /// A folder's record rebased onto the base: its difference from its base content and its
    /// newest header, or `None` when it equals its base (design 6.1, the rewrite).
    pub fn rebased(&self, key: u64) -> Option<Repl> {
        let folder = self.folders.get(&key)?;
        let base_header = folder.ordinal.map(|ordinal| self.base_header(ordinal));
        let equal_header = base_header
            .as_ref()
            .is_some_and(|base| base.same_place(&folder.header));
        if folder.ordinal.is_some() && folder.overlay.is_empty() && equal_header {
            return None;
        }
        let mut changed = Vec::new();
        let mut removed = Vec::new();
        for (name, change) in &folder.overlay {
            match &change.entry {
                Some(entry) => changed.push(entry.clone()),
                None => removed.push(name.clone()),
            }
        }
        let total = self.content(key).map_or(0, |content| content.len()) as u32;
        Some(Repl {
            header: folder.header.clone(),
            whole: folder.ordinal.is_none(),
            changed,
            removed,
            total,
            dates: Vec::new(),
        })
    }
}

impl Tables {
    /// A folder's content without the names the base holds unchanged: its overlay's entries,
    /// each with where its bytes live.
    pub fn overlay(&self, key: u64) -> impl Iterator<Item = (&Vec<u8>, &Change)> {
        self.folders
            .get(&key)
            .into_iter()
            .flat_map(|folder| folder.overlay.iter())
    }
}

impl Read<'_> {
    /// How a folder's newest listing ended.
    pub fn header_outcome(&self, key: u64) -> Option<Outcome> {
        match self.folders.get(&key) {
            Some(folder) => Some(folder.header.outcome),
            None => self
                .base
                .ordinal(key)
                .map(|ordinal| self.base.folder_facts(ordinal).0),
        }
    }

    /// Whether a folder's newest listing ended listed.
    pub fn listed(&self, key: u64) -> bool {
        match self.folders.get(&key) {
            Some(folder) => folder.header.outcome == Outcome::Listed,
            None => self
                .base
                .ordinal(key)
                .is_some_and(|ordinal| self.base.folder_facts(ordinal).0 == Outcome::Listed),
        }
    }

    /// Whether an entry of a folder's content names `child` as a placed folder.
    pub fn lists(&self, folder: u64, name: &[u8], child: u64) -> bool {
        self.child(folder, name)
            .is_some_and(|entry| entry.kind.placed() && entry.key == child)
    }
}

impl Tables {
    /// The bytes these tables hold, as a mapped temporary file would allocate them: 16 bytes a
    /// known key, 32 a changed name plus its name (design 6.2), the headers' paths.
    pub fn bytes(&self) -> u64 {
        let changed: u64 = self
            .folders
            .values()
            .map(|folder| {
                48 + folder.header.path.len() as u64
                    + folder
                        .overlay
                        .keys()
                        .map(|name| 32 + name.len() as u64)
                        .sum::<u64>()
            })
            .sum();
        16 * self.stamps.len() as u64 + changed
    }
}

/// Whether the name is a kind that places a folder.
pub fn places(kind: Kind) -> bool {
    kind.placed()
}
