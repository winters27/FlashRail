//! `current_tree` (design 4.2, F1-D63): what answers, derived from contents and each folder's
//! own newest listing alone, never from positions, by one function run at every publish, at
//! open and by the merge.
//!
//! - A folder's **pointer** is its newest record's parent and name, else its base parent and
//!   base name.
//! - A folder is **placed** at `p\name` when its pointer names a placed folder at `p` whose
//!   usable content lists it with that key, that exact name and a placed kind; a unit's root is
//!   placed at its root.
//! - A placed folder's content is **usable** when its newest record's path is `p\name`, or,
//!   with no record, when it is at its **base place** (its pointer is its base parent and base
//!   name, that parent is at its base place, and its outcome is listed).
//! - A folder is **unlisted** when usable content lists it and it is placed nowhere, or it is
//!   placed with no usable content.
//! - A base entry answers when its folder is at its base place and its **dead bit** is clear:
//!   set when its folder's content removed or changed it, or when it is a folder placed
//!   somewhere else.
//! - A **change entry** is every entry of a placed folder's usable content that differs from
//!   its base entry, or every entry when the folder is not at its base place; a child folder's
//!   entry only when that folder is placed there or nowhere.
//!
//! A base folder at its base place with no record costs its state byte alone: the walk reads
//! the base's folders in ordinal order (parents first) and the names of folders with records,
//! never a base folder's children.

use std::collections::{HashMap, HashSet, VecDeque};

use super::base::BaseView;
use flashrail_match::scope::folded;

use super::records::{join_path, text, Entry, Kind, Outcome};
use super::tables::{Change, Read};

/// A base folder's state, one byte (design 4.2).
pub const NOWHERE: u8 = 0;
pub const AT_BASE: u8 = 1;
pub const AT_BASE_WITH_RECORDS: u8 = 2;

/// Where a placed folder is. A base folder at its base place with no record has none: its state
/// byte and the base say it all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place<'a> {
    /// Its parent's key, 0 for the root.
    pub parent: u64,
    pub name: &'a [u8],
    /// The kind its parent's content gives it; a named root reached through a chain entry is
    /// placed as a folder.
    pub kind: Kind,
    /// Whether its content is usable there.
    pub usable: bool,
    /// Whether it is at its base place.
    pub at_base: bool,
}

const USABLE: u8 = 1;
const AT_PLACE: u8 = 2;

/// A placed folder as it is held: 24 bytes, its name in the arena (S1).
#[derive(Clone, Copy, Debug)]
struct Placed {
    key: u64,
    parent: u64,
    name: u32,
    len: u16,
    kind: u8,
    flags: u8,
}

/// Every placed folder but the base's at their base place with no record: while a tree is
/// derived in the order they came, once sealed by key, each vector as long as what it holds.
#[derive(Clone, Debug, Default)]
pub struct Places {
    list: Vec<Placed>,
    names: Vec<u8>,
    /// Each key's slot, until it is sealed.
    at: HashMap<u64, u32>,
    sealed: bool,
}

impl Places {
    fn place(&self, placed: &Placed) -> Place<'_> {
        let from = placed.name as usize;
        Place {
            parent: placed.parent,
            name: &self.names[from..from + usize::from(placed.len)],
            kind: Kind::from_byte(placed.kind).unwrap_or(Kind::Folder),
            usable: placed.flags & USABLE != 0,
            at_base: placed.flags & AT_PLACE != 0,
        }
    }

    pub fn get(&self, key: u64) -> Option<Place<'_>> {
        let at = if self.sealed {
            self.list.binary_search_by_key(&key, |placed| placed.key).ok()?
        } else {
            *self.at.get(&key)? as usize
        };
        Some(self.place(&self.list[at]))
    }

    fn insert(&mut self, key: u64, place: Place<'_>) {
        let placed = Placed {
            key,
            parent: place.parent,
            name: self.names.len() as u32,
            len: place.name.len() as u16,
            kind: place.kind as u8,
            flags: if place.usable { USABLE } else { 0 }
                | if place.at_base { AT_PLACE } else { 0 },
        };
        self.names.extend(place.name);
        match self.at.get(&key) {
            Some(at) => self.list[*at as usize] = placed,
            None => {
                self.at.insert(key, self.list.len() as u32);
                self.list.push(placed);
            }
        }
    }

    /// Every folder is placed: by key from here on, no byte over.
    fn seal(&mut self) {
        self.list.sort_unstable_by_key(|placed| placed.key);
        self.list.shrink_to_fit();
        self.names.shrink_to_fit();
        self.at = HashMap::new();
        self.sealed = true;
    }

    /// Each folder's key and place, by key once sealed.
    pub fn iter(&self) -> impl Iterator<Item = (u64, Place<'_>)> + '_ {
        self.list.iter().map(move |placed| (placed.key, self.place(placed)))
    }

    /// The bytes they hold.
    pub fn bytes(&self) -> u64 {
        (self.list.capacity() * std::mem::size_of::<Placed>() + self.names.capacity()) as u64
    }
}

/// Where a change entry's name lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// In the record at this offset of the list.
    Record(u64),
    /// In the base, at this rank.
    Base(u32),
}

/// An entry that answers from the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub folder: u64,
    pub entry: Entry,
    pub source: Source,
}

/// One unit's current tree.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub root: u64,
    /// Every placed folder but the base's at their base place with no record.
    pub placed: Places,
    /// One byte a base folder.
    pub state: Vec<u8>,
    /// One bit a base entry.
    pub dead: Vec<u64>,
    pub dead_count: u64,
    pub unlisted: Vec<u64>,
    pub changes: Vec<Changed>,
}

impl Tree {
    pub fn is_dead(&self, rank: u32) -> bool {
        self.dead
            .get(rank as usize / 64)
            .is_some_and(|word| word & (1 << (rank % 64)) != 0)
    }

    fn kill(&mut self, rank: u32) {
        let word = &mut self.dead[rank as usize / 64];
        let bit = 1u64 << (rank % 64);
        if *word & bit == 0 {
            *word |= bit;
            self.dead_count += 1;
        }
    }

    pub fn state_of(&self, ordinal: u32) -> u8 {
        self.state.get(ordinal as usize).copied().unwrap_or(NOWHERE)
    }

    /// Whether a folder is placed, and where: its parent and name (none for the root).
    pub fn place_of(&self, base: &BaseView<'_>, key: u64) -> Option<(u64, Vec<u8>)> {
        if let Some(place) = self.placed.get(key) {
            return Some((place.parent, place.name.to_vec()));
        }
        let ordinal = base.ordinal(key)?;
        if self.state_of(ordinal) == NOWHERE {
            return None;
        }
        match base.folder_parent(ordinal) {
            Some((parent, name)) => Some((base.folder_key(parent), name.to_vec())),
            None => Some((0, Vec::new())),
        }
    }

    pub fn is_placed(&self, base: &BaseView<'_>, key: u64) -> bool {
        self.place_of(base, key).is_some()
    }

    /// Whether the tree still reaches a folder: placed, or unlisted (a usable content lists it
    /// and it is placed nowhere). A folder with records it does not reach answers nothing and no
    /// content lists it: a rewrite and a switch leave out a folder only the records held, with
    /// its stamp, and write an `unlisted` marker at its base place for one the base holds, so a
    /// later listing that names it again makes it unlisted, and it is listed again.
    pub fn reaches(&self, base: &BaseView<'_>, key: u64) -> bool {
        self.is_placed(base, key) || self.unlisted.binary_search(&key).is_ok()
    }

    /// Whether a placed folder is behind a link, a placeholder or a chain entry and is no named
    /// root: placed only for its chains, on the way to a named root below it, and nothing else of
    /// it answers (design 3.8, "reachable, never answering"; 4.2).
    pub fn chains_only(&self, key: u64) -> bool {
        self.placed.get(key).is_some_and(|place| on_the_way(place.kind))
    }

    /// Whether a placed folder's content is usable where it is.
    pub fn usable(&self, base: &BaseView<'_>, key: u64) -> bool {
        match self.placed.get(key) {
            Some(place) => place.usable,
            None => base
                .ordinal(key)
                .is_some_and(|ordinal| self.state_of(ordinal) != NOWHERE),
        }
    }

    /// A placed folder's path, its names from the unit's root.
    pub fn path(&self, base: &BaseView<'_>, key: u64) -> Option<Vec<Vec<u8>>> {
        let mut names = Vec::new();
        let mut at = key;
        let mut guard = 0;
        while at != self.root {
            let (parent, name) = self.place_of(base, at)?;
            names.push(name);
            at = parent;
            guard += 1;
            if guard > 4096 {
                return None;
            }
        }
        names.reverse();
        Some(names)
    }

    /// The private bytes of the publish: the folder state, the dead bits, and the place of each
    /// folder with records or not at its base place (design S1).
    pub fn private_bytes(&self) -> u64 {
        self.state.capacity() as u64
            + self.dead.capacity() as u64 * 8
            + self.placed.bytes()
    }
}

/// What it cost, for the gates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Base folders whose state was read.
    pub folders: u64,
    /// Names of folders with records looked at.
    pub names: u64,
}

/// Whether a folder placed through an entry of this kind holds its chains alone.
fn on_the_way(kind: Kind) -> bool {
    matches!(kind, Kind::Link | Kind::Partial | Kind::Chain)
}

/// What a folder on the way keeps of its content: its chains, and its rule files, which answer
/// nothing.
pub fn kept_on_the_way(kind: Kind) -> bool {
    matches!(kind, Kind::Chain | Kind::Rule)
}

/// Whether the folder `name` in `parent` is one of the unit's named roots, its names below the
/// unit's root matched as `locate_roots` matches them: exactly in a case-sensitive folder,
/// folded elsewhere.
fn is_named(
    tree: &Tree,
    tables: &Read<'_>,
    base: &BaseView<'_>,
    parent: u64,
    name: &[u8],
    named: &[Vec<String>],
) -> bool {
    if named.is_empty() {
        return false;
    }
    // Each name from the unit's root down, with the folder it is in.
    let mut steps: Vec<(u64, Vec<u8>)> = vec![(parent, name.to_vec())];
    let mut at = parent;
    while at != tree.root {
        let Some((up, own)) = tree.place_of(base, at) else {
            return false;
        };
        steps.push((up, own));
        at = up;
        if steps.len() > 4096 {
            return false;
        }
    }
    steps.reverse();
    named.iter().any(|parts| {
        parts.len() == steps.len()
            && parts.iter().zip(&steps).all(|(part, (above, own))| {
                let Some(own) = text(own) else {
                    return false;
                };
                if tables.header(*above).is_some_and(|header| header.case_sensitive) {
                    own == part.as_str()
                } else {
                    folded(own) == folded(part)
                }
            })
    })
}

/// The current tree of `tables` with `root` as the unit's root and `named` as its named roots'
/// names below it.
pub fn current_tree(tables: &Read<'_>, root: u64, named: &[Vec<String>], work: &mut Work) -> Tree {
    let base = &tables.base;
    let folders = base.folders() as usize;
    let mut tree = Tree {
        root,
        placed: Places::default(),
        state: vec![NOWHERE; folders],
        dead: vec![0; (base.entries() as usize).div_ceil(64)],
        ..Tree::default()
    };
    let mut queue: VecDeque<u64> = VecDeque::new();
    let mut listed_nowhere: HashSet<u64> = HashSet::new();

    // 1. Base folders at their base place, parents first (ordinals run depth first).
    for ordinal in 0..folders as u32 {
        work.folders += 1;
        let key = base.folder_key(ordinal);
        let record = tables.folders.get(&key);
        // The kind its parent's content gives it now: its parent's record's, else the base's.
        let mut through = Kind::Folder;
        let at_base = match base.folder_parent(ordinal) {
            None => key == root,
            Some((parent, name)) => {
                let parent_key = base.folder_key(parent);
                let kind = base
                    .folder_entry(ordinal)
                    .map_or(Kind::File, |rank| base.entry(rank).kind);
                through = if tables.folders.contains_key(&parent_key) {
                    tables.child(parent_key, name).map_or(kind, |entry| entry.kind)
                } else {
                    kind
                };
                // Its base parent is at its base place and lists it there: a parent with no
                // record lists it in its base content by construction. Behind a link or a
                // placeholder only a chain entry is on the way.
                let listed = tree.state_of(parent) != NOWHERE
                    && kind.placed()
                    && (!tree.chains_only(parent_key) || through == Kind::Chain)
                    && (!tables.folders.contains_key(&parent_key)
                        || tables.lists(parent_key, name, key));
                // A named root on a chain holds its content: it is placed as a folder.
                if listed
                    && through == Kind::Chain
                    && is_named(&tree, tables, base, parent_key, name, named)
                {
                    through = Kind::Folder;
                }
                let pointed = tables
                    .pointer(key)
                    .is_some_and(|(at, own)| at == parent_key && own == name);
                // Placed with its content, whatever its listing's outcome but `unlisted`: a
                // refused folder or a placeholder holds no content but the chain entries on a
                // named root's path below it.
                let unlisted = tables.header_outcome(key) == Some(Outcome::Unlisted);
                if listed && pointed && unlisted {
                    // Written `unlisted` (the merge's, design 6.1): placed at its base place with
                    // no usable content, so it stays unlisted after the switch and its deep
                    // re-list goes on. Its own entry answers in its parent; its state byte stays
                    // NOWHERE, so none of its base entries does.
                    tree.placed.insert(
                        key,
                        Place {
                            parent: parent_key,
                            name,
                            kind: through,
                            usable: false,
                            at_base: true,
                        },
                    );
                    continue;
                }
                if listed && !pointed {
                    // Its base parent's content lists it while it says it is somewhere else: it
                    // is unlisted unless step 2 places it there.
                    listed_nowhere.insert(key);
                }
                listed && pointed
            }
        };
        if !at_base {
            continue;
        }
        let (parent, name) = base
            .folder_parent(ordinal)
            .map_or((0, Vec::new()), |(parent, name)| {
                (base.folder_key(parent), name.to_vec())
            });
        let Some(record) = record else {
            tree.state[ordinal as usize] = AT_BASE;
            if on_the_way(through) {
                // Its place keeps the kind, so its chains alone are on the way (step 4 kills the
                // rest of its base content).
                tree.placed.insert(
                    key,
                    Place {
                        parent,
                        name: &name,
                        kind: through,
                        usable: true,
                        at_base: true,
                    },
                );
            }
            continue;
        };
        tree.state[ordinal as usize] = AT_BASE_WITH_RECORDS;
        // Its content is usable when its newest record was listed here.
        let usable = record.header.path == tables.base_header(ordinal).path
            && record.header.outcome != Outcome::Unlisted;
        tree.placed.insert(
            key,
            Place {
                parent,
                name: &name,
                kind: through,
                usable,
                at_base: true,
            },
        );
        if usable {
            queue.push_back(key);
        }
    }

    // 2. The rest, from every placed folder whose usable content is not the base's alone: a
    // folder with records at its base place offers its changed names, any other placed folder
    // with usable content the whole of its content.
    if !tree.is_placed(base, root) {
        // The unit's root is not at its base place: its root changed, or the base is empty.
        let usable = tables.folders.get(&root).is_some_and(|record| {
            record.header.path.is_empty() && record.header.outcome != Outcome::Unlisted
        });
        tree.placed.insert(
            root,
            Place {
                parent: 0,
                name: &[],
                kind: Kind::Folder,
                usable,
                at_base: false,
            },
        );
        if usable {
            queue.push_back(root);
        }
    }
    while let Some(folder) = queue.pop_front() {
        let at_base = tree.placed.get(folder).is_some_and(|place| place.at_base);
        let children: Vec<Entry> = if at_base {
            tables
                .overlay(folder)
                .into_iter()
                .filter_map(|(_, change)| change.entry)
                .collect()
        } else {
            tables.content(folder).unwrap_or_default()
        };
        let path = tree
            .path(base, folder)
            .map(|names| join_path(&names))
            .unwrap_or_default();
        let chains_only = tree.chains_only(folder);
        for child in children {
            work.names += 1;
            if !child.kind.placed() || child.key == 0 || child.key == folder {
                continue;
            }
            if chains_only && child.kind != Kind::Chain {
                continue;
            }
            if tree.is_placed(base, child.key) {
                continue;
            }
            let pointed = tables
                .pointer(child.key)
                .is_some_and(|(at, name)| at == folder && name == child.name);
            if !pointed {
                listed_nowhere.insert(child.key);
                continue;
            }
            let mut child_path = path.clone();
            if !child_path.is_empty() {
                child_path.push(b'\\');
            }
            child_path.extend(&child.name);
            let usable = tables.folders.get(&child.key).is_some_and(|record| {
                record.header.path == child_path && record.header.outcome != Outcome::Unlisted
            });
            // A named root on a chain holds its content: it is placed as a folder.
            let kind = if child.kind == Kind::Chain
                && is_named(&tree, tables, base, folder, &child.name, named)
            {
                Kind::Folder
            } else {
                child.kind
            };
            tree.placed.insert(
                child.key,
                Place {
                    parent: folder,
                    name: &child.name,
                    kind,
                    usable,
                    at_base: false,
                },
            );
            if usable {
                queue.push_back(child.key);
            }
        }
    }

    tree.placed.seal();

    // 3. Unlisted folders: placed with no usable content, or listed and placed nowhere.
    for (key, place) in tree.placed.iter() {
        if !place.usable {
            tree.unlisted.push(key);
        }
    }
    for key in listed_nowhere {
        if !tree.is_placed(base, key) {
            tree.unlisted.push(key);
        }
    }
    tree.unlisted.sort_unstable();

    // 4. Dead bits: what each base folder with records at its base place removed or changed,
    // and every base folder entry whose folder is placed somewhere else.
    let mut kills = Vec::new();
    for folder in tables.folders.values() {
        let Some(ordinal) = folder.ordinal else {
            continue;
        };
        if tree.state_of(ordinal) != AT_BASE_WITH_RECORDS {
            continue;
        }
        kills.extend(tables.ranks(&folder));
    }
    for (key, place) in tree.placed.iter() {
        if place.at_base {
            continue;
        }
        let Some(ordinal) = base.ordinal(key) else {
            continue;
        };
        let Some((parent, _)) = base.folder_parent(ordinal) else {
            continue;
        };
        if tree.state_of(parent) != NOWHERE {
            if let Some(rank) = base.folder_entry(ordinal) {
                kills.push(rank);
            }
        }
    }
    // A folder on the way (behind a link, a placeholder or a chain, and no named root) at its
    // base place: nothing of its base content answers but its chains and rule files, which
    // answer nothing.
    for (key, place) in tree.placed.iter() {
        if !place.at_base || !on_the_way(place.kind) {
            continue;
        }
        let Some(ordinal) = base.ordinal(key) else {
            continue;
        };
        if tree.state_of(ordinal) == NOWHERE {
            continue;
        }
        for (rank, entry) in base.base_children(ordinal) {
            if !kept_on_the_way(entry.kind) {
                kills.push(rank);
            }
        }
    }
    for rank in kills {
        tree.kill(rank);
    }

    // 5. Change entries, none from a folder on the way.
    let usable: Vec<(u64, bool)> = tree
        .placed
        .iter()
        .filter(|(_, place)| place.usable && !on_the_way(place.kind))
        .map(|(key, place)| (key, place.at_base))
        .collect();
    for (folder, at_base) in usable {
        let mut entries: Vec<(Entry, Source)> = Vec::new();
        if at_base {
            for (_, change) in tables.overlay(folder) {
                if let Some(entry) = &change.entry {
                    entries.push((entry.clone(), Source::Record(change.at)));
                }
            }
        } else {
            let ordinal = tables
                .folders
                .get(&folder)
                .and_then(|record| record.ordinal)
                .or_else(|| base.ordinal(folder));
            let overlay: HashMap<&[u8], Change> = tables.overlay(folder).into_iter().collect();
            if let Some(ordinal) = ordinal {
                for (rank, entry) in base.base_children(ordinal) {
                    if !overlay.contains_key(entry.name.as_slice()) {
                        entries.push((entry, Source::Base(rank)));
                    }
                }
            }
            for change in overlay.values() {
                if let Some(entry) = &change.entry {
                    entries.push((entry.clone(), Source::Record(change.at)));
                }
            }
        }
        for (entry, source) in entries {
            if !entry.kind.answers() {
                continue;
            }
            if entry.kind.placed() {
                // A child folder answers here only when it is placed here or nowhere.
                if let Some((parent, name)) = tree.place_of(base, entry.key) {
                    if parent != folder || name != entry.name {
                        continue;
                    }
                }
            }
            tree.changes.push(Changed {
                folder,
                entry,
                source,
            });
        }
    }

    // 6. A folder placed nowhere (no listing of its own placed it yet) answers once: in the
    // newest listing that holds it, by its holder's content stamp (a rewrite and a switch write
    // records again in key order, so their offsets say nothing of age), then a record before
    // the base. Its base entry dies when a record holds it, as it would once its own listing
    // placed it.
    let mut newest: HashMap<u64, ((u64, u64), usize)> = HashMap::new();
    for (at, change) in tree.changes.iter().enumerate() {
        let key = change.entry.key;
        if !change.entry.kind.placed() || key == 0 || tree.place_of(base, key).is_some() {
            continue;
        }
        let when = (
            tables.content_stamp(change.folder),
            match change.source {
                Source::Record(offset) => offset + 1,
                Source::Base(_) => 0,
            },
        );
        newest
            .entry(key)
            .and_modify(|best| {
                if when > best.0 {
                    *best = (when, at);
                }
            })
            .or_insert((when, at));
    }
    if !newest.is_empty() {
        let keep: HashSet<usize> = newest.values().map(|(_, at)| *at).collect();
        let mut at = 0;
        tree.changes.retain(|change| {
            let here = at;
            at += 1;
            !change.entry.kind.placed()
                || !newest.contains_key(&change.entry.key)
                || keep.contains(&here)
        });
        for (key, (when, _)) in &newest {
            if when.1 > 0 {
                if let Some(rank) = base.ordinal(*key).and_then(|ordinal| base.folder_entry(ordinal)) {
                    tree.kill(rank);
                }
            }
        }
    }
    tree.changes.sort_by(|a, b| {
        a.folder
            .cmp(&b.folder)
            .then_with(|| a.entry.name.cmp(&b.entry.name))
    });
    tree
}
