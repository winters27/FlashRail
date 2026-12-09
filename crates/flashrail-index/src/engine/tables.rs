//! The writer's tables (design 4.1): for each folder with records, where its newest record is
//! and its content as a difference from its base content (each name added, changed or removed,
//! with where its bytes live); every folder's content stamp, and so the known set. Built at open
//! by replaying the list over the base, updated at every append.
//!
//! A folder's content is its base children with its records' differences applied in list order
//! (design 4.2). A base folder with no record answers from the base alone and costs nothing
//! here, so a wide folder with one changed file holds one name, never its width (M10).
//!
//! Four delete-on-close files a unit, mapped, none of them read after the process:
//!
//! | File | Holds |
//! | --- | --- |
//! | `t-folders-<n>.tmp` | 24 bytes a folder with records, hashed by key |
//! | `t-overlay-<n>.tmp` | 40 bytes a name that differs, a trie a folder by the name's hash |
//! | `t-stamps-<n>.tmp` | 16 bytes a stamped key, hashed |
//! | `t-dates-<n>.tmp` | 24 bytes a keyed child dated `placed` or `entered`, hashed |
//!
//! A table is in memory while it is built and while its file cannot be made.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use flashrail_match::scope::folded;

use super::base::{Base, BaseView, Mapping, SUB};
use super::records::{
    difference, entered, join_path, repl_changed_count, repl_changed_entries, repl_changed_find,
    repl_changed_owned, repl_entry_at, repl_entry_in, repl_entry_name_at, repl_head_at,
    repl_item_offsets, repl_removed_name_at, same_facts, text, Entry, EntryIn, HeadRef, Header,
    Kind, Outcome, Repl,
};
use super::tree::Tree;
use crate::platform::{MapId, Storage, StoreError};

/// A folder's slot: its key inverted, its newest record's offset, its base ordinal, the root of
/// its trie (a node's index and one, 0 for none).
const FOLDER: usize = 24;
/// A stamp's slot: its key inverted, the stamp.
const STAMP: usize = 16;
/// A dated child's slot: its key inverted, `placed`, `entered`.
const DATED: usize = 24;
/// A node: four children, the name's hash, its item's offset in its record, the record's offset,
/// a base rank, what it is.
const NODE: usize = 40;
const NONE: u32 = u32::MAX;
/// Sentinel stored in a folder slot's `root` word when `ordinal.is_none()` and the folder's
/// complete content lives contiguously in its newest `REPL` record at `folder.at` (zero nodes in
/// `t-overlay`, F1.7).
const WHOLE_IN_LIST: u32 = u32::MAX;

/// A node's name is an entry's, a removed name's, or a base entry's.
const ENTRY: u32 = 0;
const REMOVED: u32 = 1;
const BASE: u32 = 2;
const SOURCE: u32 = 3;
/// The name differs from its base content. A node without it says nothing.
const LIVE: u32 = 4;

pub(super) fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

pub(super) fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// What must decode. A caller's guard takes its unit away when it does not.
pub(super) fn sound<T>(value: Option<T>, what: &str) -> T {
    match value {
        Some(value) => value,
        None => panic!("{what} does not decode"),
    }
}

fn some(value: u32) -> Option<u32> {
    (value != NONE).then_some(value)
}

pub(super) fn mixed(word: u64) -> u64 {
    let word = word.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    word ^ (word >> 32)
}

fn hash_of(name: &[u8]) -> u64 {
    let hash = name.iter().fold(0xCBF2_9CE4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01B3)
    });
    mixed(hash)
}

/// The slot of `key` among `count` (a power of two, or none), and whether it holds it; `word`
/// answers a slot's first word. `None` when there is no slot to give.
fn probe(count: usize, key: u64, word: impl Fn(usize) -> u64) -> Option<(usize, bool)> {
    let mark = !key;
    let mut at = mixed(key) as usize;
    for _ in 0..count {
        at &= count - 1;
        match word(at) {
            0 => return Some((at, false)),
            held if held == mark => return Some((at, true)),
            _ => at += 1,
        }
    }
    None
}

// ------------------------------------------------------------------ what a reader sees

/// Hashed slots.
#[derive(Clone, Copy, Debug)]
struct Slots<'a> {
    bytes: &'a [u8],
    stride: usize,
}

impl<'a> Slots<'a> {
    fn count(&self) -> usize {
        self.bytes.len() / self.stride
    }

    fn slot(&self, at: usize) -> &'a [u8] {
        self.bytes
            .get(at * self.stride..(at + 1) * self.stride)
            .unwrap_or(&[])
    }

    fn word(&self, at: usize) -> u64 {
        u64_at(self.slot(at), 0).unwrap_or(0)
    }

    fn get(&self, key: u64) -> Option<&'a [u8]> {
        match probe(self.count(), key, |at| self.word(at)) {
            Some((at, true)) => Some(self.slot(at)),
            _ => None,
        }
    }

    fn held(self) -> impl Iterator<Item = &'a [u8]> + 'a {
        (0..self.count())
            .map(move |at| self.slot(at))
            .filter(|slot| u64_at(slot, 0).unwrap_or(0) != 0)
    }
}

/// Each folder's content stamp: the newest listing of it accepted since the start, equal or not
/// (design 4.1). Every key here, in the base or in a record, is known.
#[derive(Clone, Copy, Debug)]
pub struct Stamps<'a>(Slots<'a>);

impl<'a> Stamps<'a> {
    pub fn get(&self, key: u64) -> Option<u64> {
        u64_at(self.0.get(key)?, 8)
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, u64)> + 'a {
        self.0
            .held()
            .filter_map(|slot| Some((!u64_at(slot, 0)?, u64_at(slot, 8)?)))
    }
}

/// Each keyed child's newest `placed` and `entered` stamps (SECTION-SCOPE 2.1), from every record
/// that dated it; 0 for one never set.
#[derive(Clone, Copy, Debug)]
pub struct ChildDates<'a>(Slots<'a>);

impl<'a> ChildDates<'a> {
    pub fn get(&self, key: u64) -> Option<(u64, u64)> {
        let slot = self.0.get(key)?;
        Some((u64_at(slot, 8)?, u64_at(slot, 16)?))
    }

    /// Whether the table has no slot at all.
    pub fn is_empty(&self) -> bool {
        self.0.count() == 0
    }

    /// Each dated child: its key, `placed` and `entered`.
    pub fn iter(&self) -> impl Iterator<Item = (u64, u64, u64)> + 'a {
        self.0
            .held()
            .filter_map(|slot| Some((!u64_at(slot, 0)?, u64_at(slot, 8)?, u64_at(slot, 16)?)))
    }
}

/// A folder with records.
#[derive(Clone, Copy, Debug)]
pub struct Folder<'a> {
    /// Its newest record's, where it lies.
    pub header: HeadRef<'a>,
    /// Where its newest record starts.
    pub at: u64,
    /// Its base ordinal, when the base holds it.
    pub ordinal: Option<u32>,
    root: u32,
}

/// The folders with records.
#[derive(Clone, Copy, Debug)]
pub struct Folders<'a> {
    slots: Slots<'a>,
    list: &'a [u8],
}

impl<'a> Folders<'a> {
    fn folder(&self, slot: &[u8]) -> Option<Folder<'a>> {
        let at = u64_at(slot, 8)?;
        Some(Folder {
            header: sound(repl_head_at(self.list, at), "a folder's record"),
            at,
            ordinal: some(u32_at(slot, 16)?),
            root: u32_at(slot, 20)?,
        })
    }

    pub fn get(&self, key: &u64) -> Option<Folder<'a>> {
        self.folder(self.slots.get(*key)?)
    }

    pub fn contains_key(&self, key: &u64) -> bool {
        self.slots.get(*key).is_some()
    }

    pub fn keys(&self) -> impl Iterator<Item = u64> + 'a {
        self.slots.held().filter_map(|slot| Some(!u64_at(slot, 0)?))
    }

    pub fn values(&self) -> impl Iterator<Item = Folder<'a>> + 'a {
        let folders = *self;
        self.slots
            .held()
            .filter_map(move |slot| folders.folder(slot))
    }
}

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

/// A name of a folder that differs from its base content, where its bytes lie: its entry now, or
/// none when it was removed, and the record and the item in it that say so.
#[derive(Clone, Copy, Debug)]
pub struct Differs<'a> {
    pub name: &'a [u8],
    pub at: u64,
    pub item: u32,
    pub entry: Option<EntryIn<'a>>,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    child: [u32; 4],
    hash: u32,
    item: u32,
    at: u64,
    base: u32,
    what: u32,
}

impl Node {
    fn encode(&self) -> [u8; NODE] {
        let mut out = [0u8; NODE];
        for (at, child) in self.child.iter().enumerate() {
            out[at * 4..at * 4 + 4].copy_from_slice(&child.to_le_bytes());
        }
        out[16..20].copy_from_slice(&self.hash.to_le_bytes());
        out[20..24].copy_from_slice(&self.item.to_le_bytes());
        out[24..32].copy_from_slice(&self.at.to_le_bytes());
        out[32..36].copy_from_slice(&self.base.to_le_bytes());
        out[36..40].copy_from_slice(&self.what.to_le_bytes());
        out
    }

    fn read(nodes: &[u8], index: u32) -> Option<Node> {
        let at = index as usize * NODE;
        let bytes = nodes.get(at..at + NODE)?;
        Some(Node {
            child: [
                u32_at(bytes, 0)?,
                u32_at(bytes, 4)?,
                u32_at(bytes, 8)?,
                u32_at(bytes, 12)?,
            ],
            hash: u32_at(bytes, 16)?,
            item: u32_at(bytes, 20)?,
            at: u64_at(bytes, 24)?,
            base: u32_at(bytes, 32)?,
            what: u32_at(bytes, 36)?,
        })
    }

    fn live(&self) -> bool {
        self.what & LIVE != 0
    }

    fn name<'a>(&self, list: &'a [u8], base: &BaseView<'a>) -> Option<&'a [u8]> {
        match self.what & SOURCE {
            ENTRY => repl_entry_name_at(list, self.at, self.item),
            REMOVED => repl_removed_name_at(list, self.at, self.item),
            _ => (self.base < base.entries()).then(|| base.entry(self.base).name),
        }
    }

    fn change(&self, list: &[u8]) -> Option<Change> {
        let entry = match self.what & SOURCE {
            ENTRY => Some(repl_entry_at(list, self.at, self.item)?.0),
            _ => None,
        };
        Some(Change {
            entry,
            base: some(self.base),
            at: self.at,
        })
    }
}

/// Where a name is in a folder's trie: its node, or the place a new one hangs from (a node and
/// its child's place, none for the root).
enum Seek {
    Found(u32, Node),
    Absent(Option<(u32, usize)>),
}

fn seek<'a>(
    root: u32,
    name: &[u8],
    limit: usize,
    node: impl Fn(u32) -> Option<Node>,
    named: impl Fn(&Node) -> Option<&'a [u8]>,
) -> Option<Seek> {
    let hash = hash_of(name);
    let mut path = hash;
    let mut at = root;
    let mut from = None;
    for _ in 0..=limit {
        if at == 0 {
            return Some(Seek::Absent(from));
        }
        let index = at - 1;
        let here = node(index)?;
        if here.hash == hash as u32 && named(&here).is_some_and(|held| held == name) {
            return Some(Seek::Found(index, here));
        }
        let turn = (path >> 62) as usize;
        path <<= 2;
        from = Some((index, turn));
        at = here.child[turn];
    }
    None
}

/// A unit's tables over its base's and its list's bytes. It borrows the store, so nothing is
/// written while it lives, and its reads do not fail: what does not decode is absent.
#[derive(Clone, Copy, Debug)]
pub struct Read<'a> {
    pub base: BaseView<'a>,
    pub list: &'a [u8],
    /// The stamp counter at the snapshot the base was made at.
    pub floor: u64,
    pub folders: Folders<'a>,
    pub stamps: Stamps<'a>,
    pub dates: ChildDates<'a>,
    nodes: &'a [u8],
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

impl<'a> Read<'a> {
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
            return Some(folder.header.owned());
        }
        self.base.ordinal(key).map(|ordinal| self.base_header(ordinal))
    }

    /// A folder's pointer (design 4.2): its parent's key and its exact name, from its newest
    /// record, else its base parent and base name.
    pub fn pointer(&self, key: u64) -> Option<(u64, Vec<u8>)> {
        if let Some(folder) = self.folders.get(&key) {
            return Some((folder.header.parent, folder.header.name.to_vec()));
        }
        let ordinal = self.base.ordinal(key)?;
        let (parent, name) = self.base.folder_parent(ordinal)?;
        Some((self.base.folder_key(parent), name.to_vec()))
    }

    /// Each node of a folder's trie.
    fn each(&self, root: u32, each: &mut dyn FnMut(&Node)) {
        if root == 0 || root == WHOLE_IN_LIST {
            return;
        }
        let mut stack = vec![root];
        let mut left = self.nodes.len() / NODE;
        while let Some(at) = stack.pop() {
            if at == 0 || left == 0 {
                continue;
            }
            left -= 1;
            let node = sound(Node::read(self.nodes, at - 1), "a node");
            each(&node);
            stack.extend(node.child);
        }
    }

    /// A folder's content without the names the base holds unchanged: each name that differs, in
    /// exact-name order, with where its bytes live.
    pub fn overlay(&self, key: u64) -> Vec<(&'a [u8], Change)> {
        let mut out = Vec::new();
        if let Some(folder) = self.folders.get(&key) {
            if folder.root == WHOLE_IN_LIST {
                let entries = sound(
                    repl_changed_entries(self.list, folder.at),
                    "a whole folder's entries",
                );
                out.reserve(entries.len());
                for (_, e) in entries {
                    out.push((
                        e.name,
                        Change {
                            entry: Some(Entry {
                                name: e.name.to_vec(),
                                kind: e.kind,
                                hidden: e.hidden,
                                kib: e.kib,
                                time: e.time,
                                key: e.key,
                            }),
                            base: None,
                            at: folder.at,
                        },
                    ));
                }
                if !out.windows(2).all(|w| w[0].0 <= w[1].0) {
                    out.sort_by(|a, b| a.0.cmp(b.0));
                }
                return out;
            }
            self.each(folder.root, &mut |node| {
                if node.live() {
                    let name = sound(node.name(self.list, &self.base), "a name");
                    out.push((name, sound(node.change(self.list), "an entry")));
                }
            });
        }
        out.sort_by(|a, b| a.0.cmp(b.0));
        out
    }

    /// The same names, where their bytes lie.
    pub fn differs(&self, key: u64) -> Vec<Differs<'a>> {
        let mut out = Vec::new();
        if let Some(folder) = self.folders.get(&key) {
            if folder.root == WHOLE_IN_LIST {
                let entries = sound(
                    repl_changed_entries(self.list, folder.at),
                    "a whole folder's entries",
                );
                out.reserve(entries.len());
                for (item, entry) in entries {
                    out.push(Differs {
                        name: entry.name,
                        at: folder.at,
                        item,
                        entry: Some(entry),
                    });
                }
                if !out.windows(2).all(|w| w[0].name <= w[1].name) {
                    out.sort_by(|a, b| a.name.cmp(b.name));
                }
                return out;
            }
            self.each(folder.root, &mut |node| {
                if !node.live() {
                    return;
                }
                let name = sound(node.name(self.list, &self.base), "a name");
                let entry = (node.what & SOURCE == ENTRY).then(|| {
                    sound(repl_entry_in(self.list, node.at, node.item), "an entry")
                });
                out.push(Differs {
                    name,
                    at: node.at,
                    item: node.item,
                    entry,
                });
            });
        }
        out.sort_by(|a, b| a.name.cmp(b.name));
        out
    }

    /// The base ranks a folder's records replace or remove.
    pub fn ranks(&self, folder: &Folder<'_>) -> Vec<u32> {
        if folder.root == WHOLE_IN_LIST {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.each(folder.root, &mut |node| {
            if node.live() {
                out.extend(some(node.base));
            }
        });
        out
    }

    /// A name of a folder that differs from its base content.
    fn changed(&self, folder: &Folder<'_>, name: &[u8]) -> Option<Change> {
        if folder.root == WHOLE_IN_LIST {
            let entry = sound(
                repl_changed_find(self.list, folder.at, name),
                "a whole folder's entries",
            )?;
            return Some(Change {
                entry: Some(entry),
                base: None,
                at: folder.at,
            });
        }
        let found = seek(
            folder.root,
            name,
            self.nodes.len() / NODE,
            |at| Node::read(self.nodes, at),
            |node| node.name(self.list, &self.base),
        );
        match sound(found, "a folder's names") {
            Seek::Found(_, node) if node.live() => Some(sound(node.change(self.list), "an entry")),
            _ => None,
        }
    }

    /// A folder's content now, in exact-name order: `None` when it has none (never listed).
    pub fn content(&self, key: u64) -> Option<Vec<Entry>> {
        let folder = self.folders.get(&key);
        let ordinal = folder.map_or_else(|| self.base.ordinal(key), |folder| folder.ordinal);
        if folder.is_none() && ordinal.is_none() {
            return None;
        }
        if let Some(folder) = folder {
            if folder.root == WHOLE_IN_LIST {
                let mut entries = sound(
                    repl_changed_owned(self.list, folder.at),
                    "a whole folder's entries",
                );
                if !entries.windows(2).all(|w| w[0].name <= w[1].name) {
                    entries.sort_by(|a, b| a.name.cmp(&b.name));
                }
                return Some(entries);
            }
        }
        let mut out: BTreeMap<Vec<u8>, Entry> = BTreeMap::new();
        if let Some(ordinal) = ordinal {
            for (_, entry) in self.base.base_children(ordinal) {
                out.insert(entry.name.clone(), entry);
            }
        }
        for (name, change) in self.overlay(key) {
            match change.entry {
                Some(entry) => {
                    out.insert(name.to_vec(), entry);
                }
                None => {
                    out.remove(name);
                }
            }
        }
        Some(out.into_values().collect())
    }

    /// The entry of a folder's content with exactly `name`.
    pub fn child(&self, key: u64, name: &[u8]) -> Option<Entry> {
        let folder = self.folders.get(&key);
        if let Some(change) = folder.and_then(|folder| self.changed(&folder, name)) {
            return change.entry;
        }
        let ordinal = folder.map_or_else(|| self.base.ordinal(key), |folder| folder.ordinal)?;
        self.base.base_child(ordinal, name).map(|(_, entry)| entry)
    }

    /// The content stamp of a folder: its newest accepted listing's, else its newest record's,
    /// else the floor (design 4.1).
    pub fn content_stamp(&self, key: u64) -> u64 {
        self.stamps
            .get(key)
            .or_else(|| self.folders.get(&key).map(|folder| folder.header.stamp))
            .unwrap_or(self.floor)
    }

    /// What appending a listing of a folder would write: `None` when the listing is older than
    /// the folder's content, or equal to it in every name and fact and in where it says the
    /// folder is (an equal re-list appends nothing, S15). Each keyed child it places or enters is
    /// dated with the listing's stamp (SECTION-SCOPE 2.1); `named` answers whether the child of
    /// a name is a named root, by names alone. Each step of the merge of the listing with the
    /// content is counted in `steps`.
    pub fn prepare(
        &self,
        header: &Header,
        entries: &[Entry],
        named: &dyn Fn(&[u8]) -> bool,
        steps: &mut u64,
    ) -> Option<Repl> {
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
        let dates = dated(old.as_deref(), &changed, header, named);
        Some(Repl {
            header: header.clone(),
            whole: old.is_none(),
            changed,
            removed,
            total: entries.len() as u32,
            dates,
        })
    }

    /// Whether the key is known: in the base, in a record, or stamped by a listing.
    pub fn known(&self, key: u64) -> bool {
        self.folders.contains_key(&key)
            || self.stamps.get(key).is_some()
            || self.base.ordinal(key).is_some()
    }

    /// The bytes a list rewrite would write for this unit's folders (design 4.1, live bytes):
    /// each record [`Read::rewritten`] writes.
    pub fn live_bytes(&self, tree: &Tree) -> u64 {
        self.folders
            .keys()
            .filter_map(|key| self.rewritten(tree, key))
            .map(|repl| repl.encoded_len() as u64)
            .sum()
    }

    /// What a list rewrite writes for a folder with records (SECTION-SCOPE 2.5). With nothing
    /// owed, its record rebased with every stamp cleared, nothing for one equal to its base; with
    /// a debt, every record kept with its stamps, one equal to its base as its header alone. A
    /// folder the tree neither places nor owes keeps, where the base holds it, an `Unlisted`
    /// marker with its own record's parent, name and path, so a climb by pointers follows its last
    /// word; one only the records held is left out.
    pub fn rewritten(&self, tree: &Tree, key: u64) -> Option<Repl> {
        let folder = self.folders.get(&key)?;
        if !tree.is_placed(&self.base, key) && !tree.owes(key) {
            let ordinal = folder.ordinal?;
            let stamp = if tree.owed.is_empty() {
                self.floor
            } else {
                folder.header.stamp
            };
            let header = Header {
                outcome: Outcome::Unlisted,
                stamp,
                ..folder.header.owned()
            };
            return Some(Repl {
                header,
                whole: false,
                changed: Vec::new(),
                removed: Vec::new(),
                total: self.base.child_count(ordinal) as u32,
                dates: Vec::new(),
            });
        }
        if tree.owed.is_empty() {
            return self.rebased(self, u64::MAX, key);
        }
        Some(self.rebased(self, self.floor, key).unwrap_or_else(|| Repl {
            header: folder.header.owned(),
            whole: false,
            changed: Vec::new(),
            removed: Vec::new(),
            total: self.content(key).map_or(0, |content| content.len()) as u32,
            dates: Vec::new(),
        }))
    }

    /// A folder's record rebased onto `onto`'s base (SECTION-SCOPE 2.5, the one function the
    /// rewrite, the switch's tail and the live bytes use): its difference from that base's content
    /// for the folder, every keyed child dated above `floor` even when its facts equal the base's,
    /// those dates, and its newest header. `None` when that is nothing and the header is the
    /// base's.
    pub fn rebased(&self, onto: &Read<'_>, floor: u64, key: u64) -> Option<Repl> {
        let header = self.header(key)?;
        let now = self.content(key).unwrap_or_default();
        let ordinal = onto.base.ordinal(key);
        let mut steps = 0;
        let (whole, mut changed, removed) = match ordinal {
            Some(ordinal) => {
                let old: Vec<Entry> = onto
                    .base
                    .base_children(ordinal)
                    .into_iter()
                    .map(|(_, entry)| entry)
                    .collect();
                let (changed, removed) = difference(old.iter(), &now, &mut steps);
                (false, changed, removed)
            }
            None => (true, now.clone(), Vec::new()),
        };
        let above = |key: u64| {
            let (placed, entered) = self.dates.get(key).unwrap_or((0, 0));
            let kept = |stamp: u64| if stamp > floor { stamp } else { 0 };
            (kept(placed), kept(entered))
        };
        let held: HashSet<Vec<u8>> = changed.iter().map(|entry| entry.name.clone()).collect();
        for entry in &now {
            if entry.kind.keyed()
                && entry.key != 0
                && above(entry.key) != (0, 0)
                && !held.contains(&entry.name)
            {
                changed.push(entry.clone());
            }
        }
        changed.sort_by(|a, b| a.name.cmp(&b.name));
        let dates: Vec<(u32, u64, u64)> = changed
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind.keyed() && entry.key != 0)
            .filter_map(|(at, entry)| {
                let (placed, entered) = above(entry.key);
                ((placed, entered) != (0, 0)).then_some((at as u32, placed, entered))
            })
            .collect();
        let equal_header =
            ordinal.is_some_and(|ordinal| onto.base_header(ordinal).same_place(&header));
        if !whole && changed.is_empty() && removed.is_empty() && equal_header {
            return None;
        }
        Some(Repl {
            header,
            whole,
            changed,
            removed,
            total: now.len() as u32,
            dates,
        })
    }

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
        self.header_outcome(key) == Some(Outcome::Listed)
    }

    /// Whether an entry of a folder's content names `child` as a placed folder.
    pub fn lists(&self, folder: u64, name: &[u8], child: u64) -> bool {
        self.child(folder, name)
            .is_some_and(|entry| entry.kind.placed() && entry.key == child)
    }
}

/// The dates a listing sets on its keyed children (SECTION-SCOPE 2.1), as `Repl::dates` holds
/// them: `placed` where the content before did not list the key under the name, names compared
/// as the folder compares them (`header.case_sensitive`); `entered` where the key's kind there,
/// under that name else under any, makes it entered now. Only an entry of `changed` can be
/// either: an entry that is not has the same name, kind and key as before.
pub fn dated(
    old: Option<&[Entry]>,
    changed: &[Entry],
    header: &Header,
    named: &dyn Fn(&[u8]) -> bool,
) -> Vec<(u32, u64, u64)> {
    let same = |one: &[u8], two: &[u8]| {
        one == two
            || (!header.case_sensitive
                && matches!((text(one), text(two)), (Some(one), Some(two)) if folded(one) == folded(two)))
    };
    let mut held: HashMap<u64, Vec<&Entry>> = HashMap::new();
    if changed.iter().any(|entry| entry.kind.keyed()) {
        for was in old.unwrap_or(&[]) {
            if was.kind.keyed() && was.key != 0 {
                held.entry(was.key).or_default().push(was);
            }
        }
    }
    let mut out = Vec::new();
    for (at, entry) in changed.iter().enumerate() {
        if !entry.kind.keyed() || entry.key == 0 {
            continue;
        }
        let there = held.get(&entry.key).map_or(&[][..], Vec::as_slice);
        let same_name = there.iter().find(|was| same(&was.name, &entry.name));
        let placed = if same_name.is_some() { 0 } else { header.stamp };
        let was = same_name.or(there.first());
        let entered_now = was.is_some_and(|was| entered(was.kind, entry.kind, named(&entry.name)));
        let entered_at = if entered_now { header.stamp } else { 0 };
        if (placed, entered_at) != (0, 0) {
            out.push((at as u32, placed, entered_at));
        }
    }
    out
}

// ------------------------------------------------------------------ what a record changes

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Folders,
    Overlay,
    Stamps,
    Dates,
}

/// Bytes to put in a table.
#[derive(Debug)]
struct Put {
    table: Which,
    at: usize,
    bytes: Vec<u8>,
}

/// What records changed: the bytes to put, and how many slots and nodes they are more.
#[derive(Debug, Default)]
struct Done {
    puts: Vec<Put>,
    folders: usize,
    stamps: usize,
    dates: usize,
    nodes: usize,
}

/// Slots as puts, neighbors in one.
fn runs<const N: usize>(table: Which, slots: &BTreeMap<usize, [u8; N]>, out: &mut Vec<Put>) {
    let first = out.len();
    for (at, bytes) in slots {
        match out[first..].last_mut() {
            Some(put) if put.at + put.bytes.len() == at * N => put.bytes.extend(bytes),
            _ => out.push(Put {
                table,
                at: at * N,
                bytes: bytes.to_vec(),
            }),
        }
    }
}

/// Records worked out over the tables' bytes, each over the ones before it, with nothing written.
struct Draft<'a> {
    read: Read<'a>,
    folders: BTreeMap<usize, [u8; FOLDER]>,
    stamps: BTreeMap<usize, [u8; STAMP]>,
    dates: BTreeMap<usize, [u8; DATED]>,
    nodes: BTreeMap<usize, Node>,
    /// The nodes there are, and were.
    next: usize,
    used: usize,
    more: Done,
}

impl<'a> Draft<'a> {
    fn new(read: Read<'a>, used: usize) -> Self {
        Draft {
            read,
            folders: BTreeMap::new(),
            stamps: BTreeMap::new(),
            dates: BTreeMap::new(),
            nodes: BTreeMap::new(),
            next: used,
            used,
            more: Done::default(),
        }
    }

    fn node(&self, index: u32) -> Option<Node> {
        self.nodes
            .get(&(index as usize))
            .copied()
            .or_else(|| Node::read(self.read.nodes, index))
    }

    fn seek(&self, root: u32, name: &[u8]) -> Option<Seek> {
        let read = &self.read;
        seek(
            root,
            name,
            read.nodes.len() / NODE,
            |at| self.node(at),
            |node| node.name(read.list, &read.base),
        )
    }

    /// The name differs, as `node` says (its children aside).
    fn set(&mut self, root: &mut u32, name: &[u8], node: Node) -> Option<()> {
        match self.seek(*root, name)? {
            Seek::Found(index, was) => {
                let node = Node {
                    child: was.child,
                    ..node
                };
                self.nodes.insert(index as usize, node);
            }
            Seek::Absent(from) => {
                let index = self.next;
                if (index + 1) * NODE > self.read.nodes.len() {
                    return None;
                }
                self.next += 1;
                self.nodes.insert(index, node);
                let held = index as u32 + 1;
                match from {
                    None => *root = held,
                    Some((parent, turn)) => {
                        let mut above = self.node(parent)?;
                        above.child[turn] = held;
                        self.nodes.insert(parent as usize, above);
                    }
                }
            }
        }
        Some(())
    }

    /// The name is as its base content has it.
    fn gone(&mut self, root: u32, name: &[u8]) -> Option<()> {
        if let Seek::Found(index, mut node) = self.seek(root, name)? {
            node.what &= !LIVE;
            self.nodes.insert(index as usize, node);
        }
        Some(())
    }

    fn stamp(&mut self, key: u64, stamp: u64) -> Option<()> {
        let slots = self.read.stamps.0;
        let (at, held) = probe(slots.count(), key, |at| match self.stamps.get(&at) {
            Some(slot) => u64_at(slot, 0).unwrap_or(0),
            None => slots.word(at),
        })?;
        let mut slot = [0u8; STAMP];
        slot[..8].copy_from_slice(&(!key).to_le_bytes());
        slot[8..].copy_from_slice(&stamp.to_le_bytes());
        self.stamps.insert(at, slot);
        self.more.stamps += usize::from(!held);
        Some(())
    }

    /// A child's dates, each the newer of the two.
    fn date(&mut self, key: u64, placed: u64, entered: u64) -> Option<()> {
        let slots = self.read.dates.0;
        let (at, held) = probe(slots.count(), key, |at| match self.dates.get(&at) {
            Some(slot) => u64_at(slot, 0).unwrap_or(0),
            None => slots.word(at),
        })?;
        let (was_placed, was_entered) = if held {
            let was = match self.dates.get(&at) {
                Some(slot) => &slot[..],
                None => slots.slot(at),
            };
            (u64_at(was, 8).unwrap_or(0), u64_at(was, 16).unwrap_or(0))
        } else {
            (0, 0)
        };
        let mut slot = [0u8; DATED];
        slot[..8].copy_from_slice(&(!key).to_le_bytes());
        slot[8..16].copy_from_slice(&placed.max(was_placed).to_le_bytes());
        slot[16..].copy_from_slice(&entered.max(was_entered).to_le_bytes());
        self.dates.insert(at, slot);
        self.more.dates += usize::from(!held);
        Some(())
    }

    /// A record appended (or replayed) at `at`. `None` when its bytes or a table's room are not
    /// there.
    fn repl(&mut self, repl: &Repl, at: u64) -> Option<()> {
        let key = repl.header.key;
        let base = self.read.base;
        let slots = self.read.folders.slots;
        let (place, held) = probe(slots.count(), key, |at| match self.folders.get(&at) {
            Some(slot) => u64_at(slot, 0).unwrap_or(0),
            None => slots.word(at),
        })?;
        let (prev_at, ordinal, mut root) = if held {
            let slot = match self.folders.get(&place) {
                Some(slot) => &slot[..],
                None => slots.slot(place),
            };
            (u64_at(slot, 8)?, some(u32_at(slot, 16)?), u32_at(slot, 20)?)
        } else {
            (0, base.ordinal(key), 0)
        };
        if ordinal.is_none() && repl.whole && repl.removed.is_empty() {
            if repl_changed_count(self.read.list, at)? != repl.changed.len() {
                return None;
            }
            root = if repl.changed.is_empty() {
                0
            } else {
                WHOLE_IN_LIST
            };
        } else {
            let (entries, names, _) = repl_item_offsets(self.read.list, at)?;
            if (entries.len(), names.len()) != (repl.changed.len(), repl.removed.len()) {
                return None;
            }
            let node = |name: &[u8], what: u32, base: Option<u32>, item: u32| Node {
                child: [0; 4],
                hash: hash_of(name) as u32,
                item,
                at,
                base: base.unwrap_or(NONE),
                what: what | LIVE,
            };
            if repl.whole {
                // No content before: every base child is gone unless the record holds it.
                root = 0;
                if let Some(ordinal) = ordinal {
                    for rank in base.children(ordinal) {
                        let name = base.entry(rank).name;
                        self.set(&mut root, name, node(name, BASE, Some(rank), 0))?;
                    }
                }
            } else if root == WHOLE_IN_LIST {
                // Materialize the previous whole-in-list folder into the overlay before applying
                // an incremental delta to it.
                let prev_entries = repl_changed_entries(self.read.list, prev_at)?;
                root = 0;
                for (prev_item, prev_entry) in prev_entries {
                    let made = Node {
                        child: [0; 4],
                        hash: hash_of(prev_entry.name) as u32,
                        item: prev_item,
                        at: prev_at,
                        base: NONE,
                        what: ENTRY | LIVE,
                    };
                    self.set(&mut root, prev_entry.name, made)?;
                }
            }
            for (entry, item) in repl.changed.iter().zip(entries) {
                let was = ordinal.and_then(|ordinal| base.base_child(ordinal, &entry.name));
                match was {
                    Some((_, was)) if same_facts(&was, entry) => self.gone(root, &entry.name)?,
                    was => {
                        let rank = was.map(|(rank, _)| rank);
                        let made = node(&entry.name, ENTRY, rank, item);
                        self.set(&mut root, &entry.name, made)?;
                    }
                }
            }
            for (name, item) in repl.removed.iter().zip(names) {
                match ordinal.and_then(|ordinal| base.child(ordinal, name)) {
                    Some(rank) => {
                        let made = node(name, REMOVED, Some(rank), item);
                        self.set(&mut root, name, made)?;
                    }
                    None => self.gone(root, name)?,
                }
            }
        }
        let mut slot = [0u8; FOLDER];
        slot[..8].copy_from_slice(&(!key).to_le_bytes());
        slot[8..16].copy_from_slice(&at.to_le_bytes());
        slot[16..20].copy_from_slice(&ordinal.unwrap_or(NONE).to_le_bytes());
        slot[20..].copy_from_slice(&root.to_le_bytes());
        self.folders.insert(place, slot);
        self.more.folders += usize::from(!held);
        for &(index, placed, entered) in &repl.dates {
            let child = repl.changed.get(index as usize)?;
            if child.key != 0 {
                self.date(child.key, placed, entered)?;
            }
        }
        self.stamp(key, repl.header.stamp)
    }

    fn finish(self) -> Done {
        let mut done = self.more;
        done.nodes = self.next - self.used;
        let nodes: BTreeMap<usize, [u8; NODE]> = self
            .nodes
            .iter()
            .map(|(at, node)| (*at, node.encode()))
            .collect();
        runs(Which::Overlay, &nodes, &mut done.puts);
        runs(Which::Stamps, &self.stamps, &mut done.puts);
        runs(Which::Dates, &self.dates, &mut done.puts);
        runs(Which::Folders, &self.folders, &mut done.puts);
        done
    }
}

// ------------------------------------------------------------------ where a table is

#[derive(Debug)]
enum Bytes {
    Held(Vec<u8>),
    /// A delete-on-close file, all of it mapped.
    Mapped { file: String, map: MapId },
}

#[derive(Debug)]
pub(super) struct Table {
    /// Its file's name, up to its number.
    name: String,
    stride: usize,
    hashed: bool,
    pub(super) used: usize,
    /// The slots or nodes there is room for.
    pub(super) cap: usize,
    /// Those its file reached, mapped or not: it is never made shorter.
    reached: usize,
    bytes: Bytes,
    /// Bytes written to its files.
    written: u64,
}

/// Closes a table's file, which deletes it.
fn closed(io: &mut dyn Storage, bytes: Bytes) -> Result<(), StoreError> {
    let Bytes::Mapped { file, map } = bytes else {
        return Ok(());
    };
    io.unmap(map);
    match io.close(&file) {
        Ok(()) | Err(StoreError::Missing) => Ok(()),
        Err(error) => Err(error),
    }
}

/// A new table file holding `bytes`, mapped.
fn made(
    io: &mut dyn Storage,
    name: &str,
    bytes: &[u8],
) -> Result<(String, MapId), StoreError> {
    let mut number = 0u32;
    let file = loop {
        let file = format!("{name}-{number}.tmp");
        if !io.exists(&file) {
            break file;
        }
        number += 1;
    };
    io.create(&file, true)?;
    let mapped = match io.write(&file, 0, bytes) {
        Ok(()) => io.map(&file, true),
        Err(error) => Err(error),
    };
    match mapped {
        Ok(map) => Ok((file, map)),
        Err(error) => {
            match io.close(&file) {
                Err(StoreError::Stopped) => Err(StoreError::Stopped),
                _ => Err(error),
            }
        }
    }
}

impl Table {
    pub(super) fn new(name: String, stride: usize, hashed: bool) -> Self {
        Table {
            name,
            stride,
            hashed,
            used: 0,
            cap: 0,
            reached: 0,
            bytes: Bytes::Held(Vec::new()),
            written: 0,
        }
    }

    pub(super) fn view<'a>(&'a self, io: &'a dyn Storage) -> Result<&'a [u8], StoreError> {
        match &self.bytes {
            Bytes::Held(held) => Ok(held),
            Bytes::Mapped { map, .. } => io.mapped(*map),
        }
    }

    /// The room it needs for `more`, when it has not got it.
    fn wanted(&self, more: usize) -> Option<usize> {
        let need = self.used + more;
        if self.hashed {
            (need * 4 > self.cap * 3).then(|| (need * 4 / 3 + 1).next_power_of_two().max(64))
        } else {
            (need > self.cap).then(|| need.max(self.cap + self.cap / 2).max(512))
        }
    }

    /// Its bytes `was` in room for `slots`.
    fn grown(&self, was: &[u8], slots: usize) -> Vec<u8> {
        let mut out = vec![0u8; slots * self.stride];
        if !self.hashed {
            out[..was.len()].copy_from_slice(was);
            return out;
        }
        for slot in was.chunks_exact(self.stride) {
            let word = u64_at(slot, 0).unwrap_or(0);
            if word == 0 {
                continue;
            }
            let free = probe(slots, !word, |at| {
                u64_at(&out, at * self.stride).unwrap_or(0)
            });
            if let Some((at, _)) = free {
                out[at * self.stride..(at + 1) * self.stride].copy_from_slice(slot);
            }
        }
        out
    }

    /// Room for `more`, and its file when it can be made.
    fn reserve(&mut self, io: &mut dyn Storage, more: usize) -> Result<(), StoreError> {
        if let Some(slots) = self.wanted(more) {
            let pool = match &self.bytes {
                Bytes::Mapped { file, map } if !self.hashed => Some((file.clone(), *map)),
                _ => None,
            };
            if let Some((file, old)) = pool {
                let slots = slots.max(self.reached);
                io.set_len(&file, (slots * self.stride) as u64)?;
                self.reached = slots;
                let map = io.map(&file, true)?;
                io.unmap(old);
                self.bytes = Bytes::Mapped { file, map };
                self.cap = slots;
            } else {
                let grown = self.grown(self.view(&*io)?, slots);
                if matches!(self.bytes, Bytes::Held(_)) {
                    self.bytes = Bytes::Held(grown);
                    self.cap = slots;
                } else {
                    // A file it cannot have leaves it in memory, grown.
                    let bytes = match made(io, &self.name, &grown) {
                        Ok((file, map)) => {
                            self.written += grown.len() as u64;
                            Bytes::Mapped { file, map }
                        }
                        Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                        Err(_) => Bytes::Held(grown),
                    };
                    let old = std::mem::replace(&mut self.bytes, bytes);
                    self.cap = slots;
                    closed(io, old)?;
                }
            }
        }
        self.settle(io)
    }

    /// Room for `more`, in memory when its file cannot give it.
    pub(super) fn reserve_or_hold(
        &mut self,
        io: &mut dyn Storage,
        more: usize,
    ) -> Result<(), StoreError> {
        match self.reserve(io, more) {
            Ok(()) => Ok(()),
            Err(StoreError::Stopped) => Err(StoreError::Stopped),
            Err(_) => {
                let slots = self.wanted(more).unwrap_or(self.cap);
                let grown = self.grown(self.view(&*io)?, slots);
                let old = std::mem::replace(&mut self.bytes, Bytes::Held(grown));
                self.cap = slots;
                closed(io, old)
            }
        }
    }

    /// Puts bytes it has room for. A put that fails moves it to memory, every one applied.
    pub(super) fn put_or_hold(
        &mut self,
        io: &mut dyn Storage,
        puts: &[(usize, Vec<u8>)],
    ) -> Result<(), StoreError> {
        for (at, bytes) in puts {
            match self.put(io, *at, bytes) {
                Ok(()) => {}
                Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                Err(_) => {
                    // Each put is whole, so all of them over some of them is right.
                    let mut held = self.view(&*io)?.to_vec();
                    for (at, bytes) in puts {
                        held[*at..at + bytes.len()].copy_from_slice(bytes);
                    }
                    let old = std::mem::replace(&mut self.bytes, Bytes::Held(held));
                    return closed(io, old);
                }
            }
        }
        Ok(())
    }

    /// It holds `bytes` and nothing else, in a new file when one can be made.
    pub(super) fn reset(&mut self, io: &mut dyn Storage, bytes: Vec<u8>) -> Result<(), StoreError> {
        self.cap = bytes.len() / self.stride;
        let old = std::mem::replace(&mut self.bytes, Bytes::Held(bytes));
        closed(io, old)?;
        self.settle(io)
    }

    /// The bytes it holds: its file's by its allocated size.
    pub(super) fn allocated(&self, io: &dyn Storage) -> u64 {
        match &self.bytes {
            Bytes::Held(held) => held.len() as u64,
            Bytes::Mapped { file, .. } => io.allocated(file).unwrap_or(0),
        }
    }

    /// Moves it to its file. One that cannot be made leaves it in memory.
    fn settle(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        let Bytes::Held(held) = &self.bytes else {
            return Ok(());
        };
        if held.is_empty() {
            return Ok(());
        }
        match made(io, &self.name, held) {
            Ok((file, map)) => {
                self.written += held.len() as u64;
                self.reached = self.cap;
                self.bytes = Bytes::Mapped { file, map };
                Ok(())
            }
            Err(StoreError::Stopped) => Err(StoreError::Stopped),
            Err(_) => Ok(()),
        }
    }

    /// Room for `more` in memory.
    fn room(&mut self, more: usize) {
        if let (Some(slots), Bytes::Held(held)) = (self.wanted(more), &self.bytes) {
            let grown = self.grown(held, slots);
            self.bytes = Bytes::Held(grown);
            self.cap = slots;
        }
    }

    fn hold(&mut self, at: usize, bytes: &[u8]) {
        if let Bytes::Held(held) = &mut self.bytes {
            held[at..at + bytes.len()].copy_from_slice(bytes);
        }
    }

    fn put(&mut self, io: &mut dyn Storage, at: usize, bytes: &[u8]) -> Result<(), StoreError> {
        if let Bytes::Mapped { file, .. } = &self.bytes {
            io.write(file, at as u64, bytes)?;
            self.written += bytes.len() as u64;
        } else {
            self.hold(at, bytes);
        }
        Ok(())
    }

    pub(super) fn written(&self) -> u64 {
        self.written
    }

    pub(super) fn mapped(&self) -> bool {
        matches!(self.bytes, Bytes::Mapped { .. })
    }
}

/// One unit's tables.
#[derive(Debug)]
pub struct Tables {
    pub unit: u32,
    pub base: Arc<Base>,
    /// The stamp counter at the snapshot the base was made at.
    pub floor: u64,
    /// The mapping of the list its records are in: the caller's, never closed here.
    pub list: Option<Mapping>,
    folders: Table,
    overlay: Table,
    stamps: Table,
    /// Each keyed child's `placed` and `entered`.
    dates: Table,
}

impl Tables {
    pub fn new(unit: u32, base: Arc<Base>, floor: u64) -> Self {
        Tables {
            unit,
            base,
            floor,
            list: None,
            folders: Table::new(format!("{unit}\\t-folders"), FOLDER, true),
            overlay: Table::new(format!("{unit}\\t-overlay"), NODE, false),
            stamps: Table::new(format!("{unit}\\t-stamps"), STAMP, true),
            dates: Table::new(format!("{unit}\\t-dates"), DATED, true),
        }
    }

    fn reading<'a>(
        &self,
        base: BaseView<'a>,
        list: &'a [u8],
        folders: &'a [u8],
        stamps: &'a [u8],
        dates: &'a [u8],
        nodes: &'a [u8],
    ) -> Read<'a> {
        Read {
            base,
            list,
            floor: self.floor,
            folders: Folders {
                slots: Slots {
                    bytes: folders,
                    stride: FOLDER,
                },
                list,
            },
            stamps: Stamps(Slots {
                bytes: stamps,
                stride: STAMP,
            }),
            dates: ChildDates(Slots {
                bytes: dates,
                stride: DATED,
            }),
            nodes,
        }
    }

    /// The tables with their base's, their list's and their own files where `io` maps them.
    pub fn read<'a>(&'a self, io: &'a dyn Storage) -> Result<Read<'a>, StoreError> {
        let list: &'a [u8] = match self.list {
            Some((map, _)) => io.mapped(map)?,
            None => &[],
        };
        Ok(self.reading(
            self.base.view(io)?,
            list,
            self.folders.view(io)?,
            self.stamps.view(io)?,
            self.dates.view(io)?,
            self.overlay.view(io)?,
        ))
    }

    /// The tables over these bytes of their base and their list, while they are all in memory.
    pub fn over<'a>(&'a self, base: BaseView<'a>, list: &'a [u8]) -> Option<Read<'a>> {
        let (Bytes::Held(folders), Bytes::Held(stamps), Bytes::Held(dates), Bytes::Held(nodes)) = (
            &self.folders.bytes,
            &self.stamps.bytes,
            &self.dates.bytes,
            &self.overlay.bytes,
        ) else {
            return None;
        };
        Some(self.reading(base, list, folders, stamps, dates, nodes))
    }

    fn tables(&mut self) -> [&mut Table; 4] {
        [
            &mut self.folders,
            &mut self.overlay,
            &mut self.stamps,
            &mut self.dates,
        ]
    }

    fn table(&mut self, which: Which) -> &mut Table {
        match which {
            Which::Folders => &mut self.folders,
            Which::Overlay => &mut self.overlay,
            Which::Stamps => &mut self.stamps,
            Which::Dates => &mut self.dates,
        }
    }

    /// The nodes records can need at most: zero for a whole non-base folder stored directly in
    /// the list (`WHOLE_IN_LIST`), else one per changed/removed entry plus any materialized base
    /// or prior whole-in-list children.
    fn nodes_of(base: &BaseView<'_>, repl: &Repl, prior_whole: usize) -> usize {
        let ordinal = base.ordinal(repl.header.key);
        if ordinal.is_none() && repl.whole && repl.removed.is_empty() {
            return 0;
        }
        let whole = match (repl.whole, ordinal) {
            (true, Some(ordinal)) => base.child_count(ordinal),
            _ => 0,
        };
        let materialize = if repl.whole { 0 } else { prior_whole };
        repl.changed.len() + repl.removed.len() + whole + materialize
    }

    /// Whether all four tables currently reside in memory (not yet settled to mapped temp files).
    pub fn in_memory(&self) -> bool {
        matches!(
            (
                &self.folders.bytes,
                &self.overlay.bytes,
                &self.stamps.bytes,
                &self.dates.bytes
            ),
            (
                Bytes::Held(_),
                Bytes::Held(_),
                Bytes::Held(_),
                Bytes::Held(_)
            )
        )
    }

    /// Total heap bytes currently held by in-memory tables.
    pub fn held_bytes(&self) -> usize {
        let len = |t: &Table| match &t.bytes {
            Bytes::Held(b) => b.len(),
            Bytes::Mapped { .. } => 0,
        };
        len(&self.folders) + len(&self.overlay) + len(&self.stamps) + len(&self.dates)
    }

    /// Room for records about to be appended, taken before the list is written: what follows
    /// their `COMMIT` overwrites bytes the files have (design 4.1, a failed append).
    pub fn reserve_for(&mut self, io: &mut dyn Storage, repls: &[Repl]) -> Result<(), StoreError> {
        let nodes = {
            let read = self.read(&*io)?;
            let mut whole_in_batch: HashMap<u64, usize> = HashMap::new();
            let mut total = 0usize;
            for repl in repls {
                let key = repl.header.key;
                let prior_whole = if let Some(&cnt) = whole_in_batch.get(&key) {
                    cnt
                } else {
                    read.folders
                        .get(&key)
                        .filter(|f| f.root == WHOLE_IN_LIST)
                        .and_then(|f| repl_changed_count(read.list, f.at))
                        .unwrap_or(0)
                };
                total += Self::nodes_of(&read.base, repl, prior_whole);
                if read.base.ordinal(key).is_none() && repl.whole && repl.removed.is_empty() {
                    whole_in_batch.insert(key, repl.changed.len());
                } else {
                    whole_in_batch.insert(key, 0);
                }
            }
            total
        };
        let dated = repls.iter().map(|repl| repl.dates.len()).sum();
        self.folders.reserve(io, repls.len())?;
        self.stamps.reserve(io, repls.len())?;
        self.dates.reserve(io, dated)?;
        self.overlay.reserve(io, nodes)
    }

    fn put(&mut self, io: &mut dyn Storage, done: Done) -> Result<(), StoreError> {
        for put in &done.puts {
            self.table(put.table).put(io, put.at, &put.bytes)?;
        }
        self.folders.used += done.folders;
        self.stamps.used += done.stamps;
        self.dates.used += done.dates;
        self.overlay.used += done.nodes;
        Ok(())
    }

    /// Applies records appended to the list, each at its offset. An error leaves them half
    /// applied: the caller builds the tables again from the list.
    pub fn apply(
        &mut self,
        io: &mut dyn Storage,
        repls: &[(u64, &Repl)],
    ) -> Result<(), StoreError> {
        let done = {
            let mut draft = Draft::new(self.read(&*io)?, self.overlay.used);
            for (at, repl) in repls {
                draft.repl(repl, *at).ok_or(StoreError::Missing)?;
            }
            draft.finish()
        };
        self.put(io, done)
    }

    /// Takes the stamps of listings accepted equal.
    pub fn stamp(
        &mut self,
        io: &mut dyn Storage,
        stamps: &[(u64, u64)],
    ) -> Result<(), StoreError> {
        if stamps.is_empty() {
            return Ok(());
        }
        self.stamps.reserve(io, stamps.len())?;
        let done = {
            let mut draft = Draft::new(self.read(&*io)?, self.overlay.used);
            for (key, stamp) in stamps {
                draft.stamp(*key, *stamp).ok_or(StoreError::Missing)?;
            }
            draft.finish()
        };
        self.put(io, done)
    }

    /// Applies a record of a list being replayed, in memory. `false` when it is not where `list`
    /// says it is, or a table is not in memory.
    pub fn replay(&mut self, base: &BaseView<'_>, list: &[u8], repl: &Repl, at: u64) -> bool {
        let prior_whole = self
            .over(*base, list)
            .and_then(|read| read.folders.get(&repl.header.key))
            .filter(|f| f.root == WHOLE_IN_LIST)
            .and_then(|f| repl_changed_count(list, f.at))
            .unwrap_or(0);
        self.folders.room(1);
        self.stamps.room(1);
        self.dates.room(repl.dates.len());
        self.overlay.room(Self::nodes_of(base, repl, prior_whole));
        let done = {
            let Some(read) = self.over(*base, list) else {
                return false;
            };
            let mut draft = Draft::new(read, self.overlay.used);
            if draft.repl(repl, at).is_none() {
                return false;
            }
            draft.finish()
        };
        for put in &done.puts {
            self.table(put.table).hold(put.at, &put.bytes);
        }
        self.folders.used += done.folders;
        self.stamps.used += done.stamps;
        self.dates.used += done.dates;
        self.overlay.used += done.nodes;
        true
    }

    /// Applies a batch of replayed records in memory using one shared [`Draft`] so thousands of
    /// folders replay without per-record `HashMap`/`BTreeMap` churn (F1.7 S5a/S6b).
    pub fn replay_batch(
        &mut self,
        base: &BaseView<'_>,
        list: &[u8],
        repls: &[(u64, &Repl)],
    ) -> bool {
        if repls.is_empty() {
            return true;
        }
        let nodes = {
            let Some(read) = self.over(*base, list) else {
                return false;
            };
            let mut whole_in_batch: HashMap<u64, usize> = HashMap::new();
            let mut total = 0usize;
            for &(_, repl) in repls {
                let key = repl.header.key;
                let prior_whole = if let Some(&cnt) = whole_in_batch.get(&key) {
                    cnt
                } else {
                    read.folders
                        .get(&key)
                        .filter(|f| f.root == WHOLE_IN_LIST)
                        .and_then(|f| repl_changed_count(list, f.at))
                        .unwrap_or(0)
                };
                total += Self::nodes_of(base, repl, prior_whole);
                if base.ordinal(key).is_none() && repl.whole && repl.removed.is_empty() {
                    whole_in_batch.insert(key, repl.changed.len());
                } else {
                    whole_in_batch.insert(key, 0);
                }
            }
            total
        };
        let dated: usize = repls.iter().map(|(_, repl)| repl.dates.len()).sum();
        self.folders.room(repls.len());
        self.stamps.room(repls.len());
        self.dates.room(dated);
        self.overlay.room(nodes);
        let done = {
            let Some(read) = self.over(*base, list) else {
                return false;
            };
            let mut draft = Draft::new(read, self.overlay.used);
            for &(at, repl) in repls {
                if draft.repl(repl, at).is_none() {
                    return false;
                }
            }
            draft.finish()
        };
        for put in &done.puts {
            self.table(put.table).hold(put.at, &put.bytes);
        }
        self.folders.used += done.folders;
        self.stamps.used += done.stamps;
        self.dates.used += done.dates;
        self.overlay.used += done.nodes;
        true
    }

    /// Carries `from`'s content stamps into these tables, in memory, for the keys `keep` admits,
    /// each the newer of the two: a record written again carries its own start stamp, and an
    /// equal listing accepted after it is newer (design 4.1).
    pub fn carry_stamps(
        &mut self,
        from: impl Iterator<Item = (u64, u64)>,
        keep: impl Fn(u64) -> bool,
    ) {
        for (key, stamp) in from {
            if !keep(key) {
                continue;
            }
            self.stamps.room(1);
            let Bytes::Held(held) = &mut self.stamps.bytes else {
                return;
            };
            let slots = held.len() / STAMP;
            let found = probe(slots, key, |at| u64_at(held, at * STAMP).unwrap_or(0));
            let Some((at, known)) = found else {
                return;
            };
            let at = at * STAMP;
            let was = if known { u64_at(held, at + 8).unwrap_or(0) } else { 0 };
            held[at..at + 8].copy_from_slice(&(!key).to_le_bytes());
            held[at + 8..at + STAMP].copy_from_slice(&stamp.max(was).to_le_bytes());
            self.stamps.used += usize::from(!known);
        }
    }

    /// Moves the tables to their files. One whose file cannot be made stays in memory.
    pub fn settle(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        for table in self.tables() {
            table.settle(io)?;
        }
        Ok(())
    }

    /// Closes their files, which deletes them, and leaves the tables empty.
    pub fn close(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        let mut out = Ok(());
        for table in self.tables() {
            let bytes = std::mem::replace(&mut table.bytes, Bytes::Held(Vec::new()));
            table.used = 0;
            table.cap = 0;
            let ended = closed(io, bytes);
            if out.is_ok() {
                out = ended;
            }
        }
        out
    }

    /// How many folders have records.
    pub fn records(&self) -> usize {
        self.folders.used
    }

    /// How many keys have a stamp.
    pub fn stamped(&self) -> usize {
        self.stamps.used
    }

    /// How many keyed children are dated.
    pub fn dated(&self) -> usize {
        self.dates.used
    }

    /// How many of their files are mapped.
    pub fn maps_held(&self) -> usize {
        [&self.folders, &self.overlay, &self.stamps, &self.dates]
            .iter()
            .filter(|table| table.mapped())
            .count()
    }

    /// The bytes ever written to these tables' files.
    pub fn written(&self) -> u64 {
        self.folders.written + self.overlay.written + self.stamps.written + self.dates.written
    }

    /// The bytes these tables hold: each file's by its allocated size.
    pub fn bytes(&self, io: &dyn Storage) -> u64 {
        [&self.folders, &self.overlay, &self.stamps, &self.dates]
            .iter()
            .map(|table| table.allocated(io))
            .sum()
    }
}

/// Whether the name is a kind that places a folder.
pub fn places(kind: Kind) -> bool {
    kind.placed()
}
