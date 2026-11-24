//! The fake disk: units of trees with NTFS's habits (design 11.2). A folder's time moves on
//! every add, remove and rename inside it; a folder deleted and recreated under one name is a
//! new key; a case-sensitive flag clears with no record; hide, unhide, recall and reparse
//! changes write basic-info records only; a subtree deleted writes one record for each entry,
//! deepest first, each naming its own parent, then the folder's own; an entry whose name is not
//! 8.3 gets an alias in its folder as NTFS assigns them (`~1` to `~4`, then a hash); a unit that
//! goes fails its root handle from that moment, even after it returns, and its listings fail
//! with a code drawn from 2, 3, 21 and 1167.

use super::journal::{Journal, Reason};
use super::watch::{Watch, WatchAction};
use crate::platform::{FolderKey, SourceKind, UnitId, UnitInfo, Volumes};

/// One entry of the fake disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeNode {
    pub name: Vec<u16>,
    /// The 8.3 alias NTFS assigned it in its folder, when its name is not 8.3 itself.
    pub short: Option<Vec<u16>>,
    pub folder: bool,
    pub kib: u32,
    pub time: u32,
    pub hidden: bool,
    pub recall: bool,
    pub reparse: bool,
    pub refused: bool,
    pub case_sensitive: bool,
    pub key: FolderKey,
    pub link: u64,
    pub content: Vec<u8>,
    pub children: Vec<FakeNode>,
}

impl FakeNode {
    pub fn new(name: Vec<u16>, folder: bool, key: FolderKey) -> Self {
        Self {
            name,
            short: None,
            folder,
            kib: 0,
            time: 0,
            hidden: false,
            recall: false,
            reparse: false,
            refused: false,
            case_sensitive: false,
            key,
            link: 0,
            content: Vec::new(),
            children: Vec::new(),
        }
    }

    /// The child named `name` as this folder compares names.
    pub fn child(&self, name: &[u16]) -> Option<usize> {
        self.children.iter().position(|child| {
            if self.case_sensitive {
                child.name == name
            } else {
                same(&child.name, name)
            }
        })
    }

    pub fn exact(&self, name: &[u16]) -> Option<usize> {
        self.children.iter().position(|child| child.name == name)
    }

    /// The path of the folder with `key` below this one, and the node.
    pub fn find(&self, key: FolderKey, path: &mut Vec<Vec<u16>>) -> Option<&FakeNode> {
        if self.key == key && self.folder {
            return Some(self);
        }
        for child in &self.children {
            if child.folder {
                path.push(child.name.clone());
                if let Some(found) = child.find(key, path) {
                    return Some(found);
                }
                path.pop();
            }
        }
        None
    }
}

/// NTFS's name equality: unit by unit through the upcase table.
pub fn same(one: &[u16], two: &[u16]) -> bool {
    let up = |unit: u16| match unit {
        0x61..=0x7A => unit - 0x20,
        0..=0x7F => unit,
        _ => flashrail_match::scope::upcase(unit),
    };
    one.len() == two.len() && one.iter().zip(two).all(|(a, b)| up(*a) == up(*b))
}

/// The characters an 8.3 name may hold beside letters and digits.
const SHORT_EXTRA: &str = "$%'-_@~`!(){}^#&";

fn short_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || SHORT_EXTRA.contains(c)
}

/// Whether a name is already 8.3 (in any case), so NTFS gives it no alias.
pub fn is_short(name: &[u16]) -> bool {
    let Ok(text) = String::from_utf16(name) else {
        return false;
    };
    let (base, ext) = match text.rfind('.') {
        Some(dot) => (&text[..dot], Some(&text[dot + 1..])),
        None => (text.as_str(), None),
    };
    let fits =
        |part: &str, most: usize| part.chars().count() <= most && part.chars().all(short_char);
    !base.is_empty() && fits(base, 8) && ext.is_none_or(|ext| !ext.is_empty() && fits(ext, 3))
}

/// The alias NTFS gives `name` in a folder whose names and aliases are `taken`: the base's
/// first six valid characters upper-cased, `~1` to `~4`, the extension's first three; past four,
/// the base's first two, four hex digits of a hash of the name, then `~1` on.
pub fn short_name(name: &[u16], taken: &[Vec<u16>]) -> Option<Vec<u16>> {
    if is_short(name) {
        return None;
    }
    let text = String::from_utf16_lossy(name);
    let (base, ext) = match text.rfind('.') {
        Some(dot) if dot > 0 => (&text[..dot], &text[dot + 1..]),
        _ => (text.as_str(), ""),
    };
    let clean = |part: &str| -> String {
        part.chars()
            .filter(|c| *c != ' ' && *c != '.')
            .map(|c| {
                if short_char(c) {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut stem = clean(base);
    if stem.is_empty() {
        stem.push('_');
    }
    let ext: String = clean(ext).chars().take(3).collect();
    let dotted = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    let free = |candidate: &str| {
        let units: Vec<u16> = candidate.encode_utf16().collect();
        !taken.iter().any(|one| same(one, &units))
    };
    for n in 1..=4 {
        let candidate = format!("{}~{n}{dotted}", stem.chars().take(6).collect::<String>());
        if free(&candidate) {
            return Some(candidate.encode_utf16().collect());
        }
    }
    let mut hash = 0x811C_9DC5u32;
    for &unit in name {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let hex = format!("{:04X}", (hash ^ (hash >> 16)) & 0xFFFF);
    let prefix: String = stem.chars().take(2).collect();
    for n in 1..100 {
        let candidate = format!("{prefix}{hex}~{n}{dotted}");
        if free(&candidate) {
            return Some(candidate.encode_utf16().collect());
        }
    }
    None
}

/// One unit of the fake disk.
#[derive(Clone, Debug)]
pub struct FakeUnit {
    pub id: UnitId,
    pub mount: String,
    pub source: SourceKind,
    pub present: bool,
    /// Bumped when the unit goes: a root handle of an older generation fails.
    pub generation: u32,
    pub root: FakeNode,
    pub journal: Journal,
    pub watch: Watch,
    /// Folders answering busy (32) or failing until a step.
    pub busy: Vec<(FolderKey, u64, bool)>,
}

/// A change to the fake disk, written as the model's actions are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FsOp {
    Create {
        unit: UnitId,
        parent: Vec<Vec<u16>>,
        name: Vec<u16>,
        folder: bool,
        kib: u32,
        hidden: bool,
        content: Vec<u8>,
    },
    Link {
        unit: UnitId,
        from: Vec<Vec<u16>>,
        parent: Vec<Vec<u16>>,
        name: Vec<u16>,
    },
    Write {
        unit: UnitId,
        path: Vec<Vec<u16>>,
        kib: u32,
    },
    Touch {
        unit: UnitId,
        path: Vec<Vec<u16>>,
    },
    Content {
        unit: UnitId,
        path: Vec<Vec<u16>>,
        content: Vec<u8>,
    },
    Rename {
        unit: UnitId,
        from: Vec<Vec<u16>>,
        parent: Vec<Vec<u16>>,
        name: Vec<u16>,
    },
    Delete {
        unit: UnitId,
        path: Vec<Vec<u16>>,
    },
    Hidden {
        unit: UnitId,
        path: Vec<Vec<u16>>,
        on: bool,
    },
    Recall {
        unit: UnitId,
        path: Vec<Vec<u16>>,
        on: bool,
    },
    Reparse {
        unit: UnitId,
        path: Vec<Vec<u16>>,
        on: bool,
    },
    /// A folder's listing refused or allowed; `record` writes a security-change record.
    Refused {
        unit: UnitId,
        path: Vec<Vec<u16>>,
        on: bool,
        record: bool,
    },
    CaseSensitive {
        unit: UnitId,
        path: Vec<Vec<u16>>,
        on: bool,
    },
    Present {
        unit: UnitId,
        on: bool,
    },
}

/// The fake disk.
#[derive(Clone, Debug)]
pub struct Disk {
    pub units: Vec<FakeUnit>,
    next_key: FolderKey,
    /// The harness's step, for busy folders.
    pub step: u64,
    rng: u64,
    /// The generation of each unit's root handle the index opened at derivation.
    opened: Vec<(UnitId, u32)>,
    /// How many changes were applied, so a reader knows the disk moved under it.
    pub changes: u64,
    /// When false a folder is never held busy or failing (a harness toy's flaw reached only
    /// through busy folders goes green).
    pub holds_busy: bool,
    /// When false a subtree delete writes one record for its top folder only (the sabotage
    /// `fake_subtree_delete_writes_every_entry` turns red on).
    pub per_entry: bool,
    /// When false every alias is `~1` whatever the folder holds (the sabotage
    /// `fake_aliases_are_per_folder` turns red on).
    pub per_folder_aliases: bool,
}

impl Disk {
    pub fn new(seed: u64) -> Self {
        Self {
            units: Vec::new(),
            next_key: 0x1_0000_0000,
            step: 0,
            rng: seed.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1,
            opened: Vec::new(),
            changes: 0,
            holds_busy: true,
            per_entry: true,
            per_folder_aliases: true,
        }
    }

    pub fn random(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    /// A new folder key: a file reference with a sequence number never used before.
    pub fn key(&mut self) -> FolderKey {
        self.next_key += 1;
        self.next_key
    }

    pub fn add_unit(&mut self, id: UnitId, mount: &str, source: SourceKind, mut root: FakeNode) {
        self.assign_aliases(&mut root);
        self.units.push(FakeUnit {
            id,
            mount: mount.to_string(),
            source,
            present: true,
            generation: 1,
            root,
            journal: Journal::new(u64::from(id) + 1, 4_096),
            watch: Watch::new(256),
            busy: Vec::new(),
        });
    }

    /// Every alias of a tree, each folder's children in their order.
    fn assign_aliases(&self, node: &mut FakeNode) {
        let mut taken: Vec<Vec<u16>> = node
            .children
            .iter()
            .map(|child| child.name.clone())
            .collect();
        for child in &mut node.children {
            child.short = self.alias(&child.name, &taken);
            taken.extend(child.short.clone());
        }
        for child in &mut node.children {
            self.assign_aliases(child);
        }
    }

    fn alias(&self, name: &[u16], taken: &[Vec<u16>]) -> Option<Vec<u16>> {
        if self.per_folder_aliases {
            short_name(name, taken)
        } else {
            short_name(name, &[])
        }
    }

    /// The alias a new entry named `name` takes in `folder`.
    fn alias_in(&self, folder: &FakeNode, name: &[u16]) -> Option<Vec<u16>> {
        let taken: Vec<Vec<u16>> = folder
            .children
            .iter()
            .flat_map(|child| std::iter::once(child.name.clone()).chain(child.short.clone()))
            .collect();
        self.alias(name, &taken)
    }

    pub fn unit(&self, id: UnitId) -> Option<&FakeUnit> {
        self.units.iter().find(|unit| unit.id == id)
    }

    pub fn unit_mut(&mut self, id: UnitId) -> Option<&mut FakeUnit> {
        self.units.iter_mut().find(|unit| unit.id == id)
    }

    pub fn node(&self, unit: UnitId, path: &[Vec<u16>]) -> Option<&FakeNode> {
        let mut at = &self.unit(unit)?.root;
        for name in path {
            at = &at.children[at.exact(name)?];
        }
        Some(at)
    }

    fn node_mut(&mut self, unit: UnitId, path: &[Vec<u16>]) -> Option<&mut FakeNode> {
        let mut at = &mut self.unit_mut(unit)?.root;
        for name in path {
            let index = at.exact(name)?;
            at = &mut at.children[index];
        }
        Some(at)
    }

    /// The path of the folder with `key` in `unit` now, walking the tree.
    pub fn find_key(&self, unit: UnitId, key: FolderKey) -> Option<Vec<Vec<u16>>> {
        let mut path = Vec::new();
        self.unit(unit)?.root.find(key, &mut path).map(|_| path)
    }

    /// Holds a folder busy (or failing) until `until`, and answers its key; `None` when no
    /// folder is at the path (an earlier change moved or deleted it), so nothing is held.
    pub fn hold_busy(
        &mut self,
        unit: UnitId,
        path: &[Vec<u16>],
        until: u64,
        failing: bool,
    ) -> Option<FolderKey> {
        if !self.holds_busy {
            return None;
        }
        let key = self
            .node(unit, path)
            .filter(|node| node.folder)
            .map(|node| node.key)?;
        let fake = self.unit_mut(unit)?;
        if !fake.present {
            return None;
        }
        fake.busy.push((key, until, failing));
        Some(key)
    }

    /// Whether a folder answers busy now, and whether it is failing rather than busy.
    pub fn busy(&self, unit: UnitId, key: FolderKey) -> Option<bool> {
        self.unit(unit)?
            .busy
            .iter()
            .filter(|(held, until, _)| *held == key && *until > self.step)
            .map(|(_, _, failing)| *failing)
            .next()
    }

    /// Writes the record NTFS (or a root watch) writes for a change to `own` (an entry's path)
    /// in `parent`, at `at`.
    fn record(
        &mut self,
        unit: UnitId,
        parent: &[Vec<u16>],
        own: Option<&[Vec<u16>]>,
        reason: Reason,
        at: u32,
    ) {
        let parent_key = self.node(unit, parent).map(|node| node.key).unwrap_or(0);
        let (own_key, folder, name, short) = match own.and_then(|path| self.node(unit, path)) {
            Some(node) => (
                if node.folder { node.key } else { 0 },
                node.folder,
                node.name.clone(),
                node.short.clone(),
            ),
            None => (0, false, Vec::new(), None),
        };
        // A file's reference: stable for its name in its folder, which is all a fingerprint
        // needs to tell one record from another at the same USN.
        let file_ref = if folder {
            own_key
        } else {
            let mut hash = parent_key ^ 0xCBF2_9CE4_8422_2325;
            for &unit in &name {
                hash ^= u128::from(unit);
                hash = hash.wrapping_mul(0x0100_0000_01B3);
            }
            hash
        };
        let mut watch_path: Vec<Vec<u16>> = match own {
            Some(path) => path.to_vec(),
            None => parent.to_vec(),
        };
        // A watch record names the entry by its alias one time in four, when it has one.
        if own.is_some() && self.random() % 4 == 0 {
            if let (Some(short), Some(last)) = (short, watch_path.last_mut()) {
                *last = short;
            }
        }
        let Some(fake) = self.unit_mut(unit) else {
            return;
        };
        match fake.source {
            SourceKind::Journal => fake.journal.push(
                parent_key,
                own_key,
                folder,
                reason,
                Vec::new(),
                file_ref,
                at,
            ),
            SourceKind::Watch => {
                let action = match reason {
                    Reason::Create => WatchAction::Added,
                    Reason::Delete => WatchAction::Removed,
                    Reason::RenameOld => WatchAction::RenamedOld,
                    Reason::RenameNew => WatchAction::RenamedNew,
                    _ => WatchAction::Modified,
                };
                fake.watch.push(watch_path, action, folder);
            }
        }
    }

    /// The paths of every entry below `path`, deepest first, each before its folder.
    fn below_deepest_first(&self, unit: UnitId, path: &[Vec<u16>]) -> Vec<Vec<Vec<u16>>> {
        fn visit(node: &FakeNode, path: &mut Vec<Vec<u16>>, out: &mut Vec<Vec<Vec<u16>>>) {
            for child in &node.children {
                path.push(child.name.clone());
                visit(child, path, out);
                out.push(path.clone());
                path.pop();
            }
        }
        let mut out = Vec::new();
        if let Some(node) = self.node(unit, path) {
            visit(node, &mut path.to_vec(), &mut out);
        }
        out
    }

    /// Applies one change at time `at`, as the model does, writing the records NTFS (or a
    /// root watch) would; `false` when refused, with nothing changed.
    pub fn apply(&mut self, op: &FsOp, at: u32) -> bool {
        self.changes += 1;
        match op {
            FsOp::Create {
                unit,
                parent,
                name,
                folder,
                kib,
                hidden,
                content,
            } => {
                let key = if *folder { self.key() } else { 0 };
                let Some(dir) = self.node(*unit, parent).filter(|node| node.folder) else {
                    return false;
                };
                if dir.child(name).is_some() {
                    return false;
                }
                let short = self.alias_in(dir, name);
                let dir = self.node_mut(*unit, parent).expect("checked");
                let mut node = FakeNode::new(name.clone(), *folder, key);
                node.short = short;
                node.kib = *kib;
                node.time = at;
                node.hidden = *hidden;
                node.content = content.clone();
                dir.children.push(node);
                dir.time = at;
                let own: Vec<Vec<u16>> = [parent.as_slice(), &[name.clone()]].concat();
                self.record(*unit, parent, Some(&own), Reason::Create, at);
            }
            FsOp::Link {
                unit,
                from,
                parent,
                name,
            } => {
                let Some(source) = self.node(*unit, from).filter(|node| !node.folder).cloned()
                else {
                    return false;
                };
                let link = if source.link != 0 {
                    source.link
                } else {
                    self.random() | 1
                };
                let Some(dir) = self
                    .node(*unit, parent)
                    .filter(|dir| dir.folder && dir.child(name).is_none())
                else {
                    return false;
                };
                let short = self.alias_in(dir, name);
                self.node_mut(*unit, from).expect("found").link = link;
                let dir = self.node_mut(*unit, parent).expect("checked");
                let mut node = source;
                node.name = name.clone();
                node.short = short;
                node.link = link;
                node.hidden = false;
                dir.children.push(node);
                dir.time = at;
                let own: Vec<Vec<u16>> = [parent.as_slice(), &[name.clone()]].concat();
                self.record(*unit, parent, Some(&own), Reason::Create, at);
            }
            FsOp::Write { unit, path, kib } => {
                let Some(node) = self.node(*unit, path).filter(|node| !node.folder) else {
                    return false;
                };
                let link = node.link;
                let mut folders: Vec<Vec<Vec<u16>>> = Vec::new();
                if link == 0 {
                    let node = self.node_mut(*unit, path).expect("found");
                    node.kib = *kib;
                    node.time = at;
                } else {
                    fn every(
                        node: &mut FakeNode,
                        link: u64,
                        kib: u32,
                        at: u32,
                        path: &mut Vec<Vec<u16>>,
                        folders: &mut Vec<Vec<Vec<u16>>>,
                    ) {
                        for child in &mut node.children {
                            if child.link == link {
                                child.kib = kib;
                                child.time = at;
                                folders.push(path.clone());
                            }
                            if child.folder {
                                path.push(child.name.clone());
                                every(child, link, kib, at, path, folders);
                                path.pop();
                            }
                        }
                    }
                    let root = &mut self.unit_mut(*unit).expect("found").root;
                    every(root, link, *kib, at, &mut Vec::new(), &mut folders);
                }
                let (name, above) = path.split_last().expect("a file has a parent");
                let others: Vec<FolderKey> = folders
                    .iter()
                    .filter(|folder| folder.as_slice() != above)
                    .filter_map(|folder| self.node(*unit, folder).map(|node| node.key))
                    .collect();
                let parent_key = self.node(*unit, above).map(|node| node.key).unwrap_or(0);
                let mut file_ref = parent_key ^ 0xCBF2_9CE4_8422_2325;
                for &one in name {
                    file_ref ^= u128::from(one);
                    file_ref = file_ref.wrapping_mul(0x0100_0000_01B3);
                }
                let fake = self.unit_mut(*unit).expect("found");
                match fake.source {
                    SourceKind::Journal => {
                        fake.journal
                            .push(parent_key, 0, false, Reason::Data, others, file_ref, at)
                    }
                    SourceKind::Watch => {
                        fake.watch.push(path.clone(), WatchAction::Modified, false);
                        for folder in folders
                            .into_iter()
                            .filter(|folder| folder.as_slice() != above)
                        {
                            fake.watch.push(folder, WatchAction::Modified, true);
                        }
                    }
                }
            }
            FsOp::Touch { unit, path } | FsOp::Content { unit, path, .. } => {
                let Some(node) = self.node_mut(*unit, path).filter(|node| !node.folder) else {
                    return false;
                };
                node.time = at;
                if let FsOp::Content { content, .. } = op {
                    node.content = content.clone();
                    node.kib = (content.len() as u32).div_ceil(1024);
                }
                let (_, above) = path.split_last().expect("a file has a parent");
                self.record(*unit, above, Some(path), Reason::Data, at);
            }
            FsOp::Rename {
                unit,
                from,
                parent,
                name,
            } => {
                let Some((last, above)) = from.split_last() else {
                    return false;
                };
                if parent.len() >= from.len() && parent[..from.len()] == from[..] {
                    return false;
                }
                let Some(moving) = self.node(*unit, from) else {
                    return false;
                };
                let moving_folder = moving.folder;
                let Some(target) = self.node(*unit, parent).filter(|node| node.folder) else {
                    return false;
                };
                let taken = target.child(name);
                let same_entry = above == &parent[..]
                    && taken.is_some_and(|index| target.children[index].name == *last);
                if let Some(index) = taken {
                    if !same_entry && (target.children[index].folder || moving_folder) {
                        return false;
                    }
                }
                self.record(*unit, above, Some(from), Reason::RenameOld, at);
                let source = self.node_mut(*unit, above).expect("found");
                let index = source.exact(last).expect("found");
                let mut node = source.children.remove(index);
                source.time = at;
                let target = self.node_mut(*unit, parent).expect("checked");
                if !same_entry {
                    if let Some(index) = target.child(name) {
                        target.children.remove(index);
                    }
                }
                // The new name takes a new alias in its folder, the old one freed.
                let target = self.node(*unit, parent).expect("checked");
                node.short = self.alias_in(target, name);
                node.name = name.clone();
                let target = self.node_mut(*unit, parent).expect("checked");
                target.children.push(node);
                target.time = at;
                let own: Vec<Vec<u16>> = [parent.as_slice(), &[name.clone()]].concat();
                self.record(*unit, parent, Some(&own), Reason::RenameNew, at);
            }
            FsOp::Delete { unit, path } => {
                let Some((last, above)) = path.split_last() else {
                    return false;
                };
                if self.node(*unit, path).is_none() {
                    return false;
                }
                // NTFS removes a subtree entry by entry, children before their folder, each
                // record naming its own parent.
                if self.per_entry {
                    for entry in self.below_deepest_first(*unit, path) {
                        let (_, folder) = entry.split_last().expect("below the folder");
                        self.record(*unit, folder, Some(&entry), Reason::Delete, at);
                    }
                }
                self.record(*unit, above, Some(path), Reason::Delete, at);
                let dir = self.node_mut(*unit, above).expect("found");
                let index = dir.exact(last).expect("found");
                dir.children.remove(index);
                dir.time = at;
            }
            FsOp::Hidden { unit, path, on }
            | FsOp::Recall { unit, path, on }
            | FsOp::Reparse { unit, path, on } => {
                let Some(node) = self.node_mut(*unit, path) else {
                    return false;
                };
                match op {
                    FsOp::Hidden { .. } => node.hidden = *on,
                    FsOp::Recall { .. } if node.folder => node.recall = *on,
                    FsOp::Reparse { .. } if node.folder && !path.is_empty() => node.reparse = *on,
                    _ => return false,
                }
                if let Some((_, above)) = path.split_last() {
                    self.record(*unit, above, Some(path), Reason::Basic, at);
                }
            }
            FsOp::Refused {
                unit,
                path,
                on,
                record,
            } => {
                let Some(node) = self.node_mut(*unit, path).filter(|node| node.folder) else {
                    return false;
                };
                node.refused = *on;
                if *record {
                    if let Some((_, above)) = path.split_last() {
                        self.record(*unit, above, Some(path), Reason::Security, at);
                    }
                }
            }
            FsOp::CaseSensitive { unit, path, on } => {
                let Some(node) = self.node_mut(*unit, path).filter(|node| node.folder) else {
                    return false;
                };
                if !on {
                    for (at, one) in node.children.iter().enumerate() {
                        if node.children[at + 1..]
                            .iter()
                            .any(|two| same(&one.name, &two.name))
                        {
                            return false;
                        }
                    }
                }
                // No record: the flag changes with none (design 3.2).
                node.case_sensitive = *on;
            }
            FsOp::Present { unit, on } => {
                let Some(fake) = self.unit_mut(*unit) else {
                    return false;
                };
                if fake.present && !on {
                    fake.generation += 1;
                    fake.watch.disarm();
                }
                fake.present = *on;
            }
        }
        true
    }

    /// The code a vanishing unit's listing fails with.
    pub fn gone_code(&mut self) -> u32 {
        [2, 3, 21, 1167][(self.random() % 4) as usize]
    }
}

impl Volumes for Disk {
    fn derive(&mut self) -> Vec<UnitInfo> {
        let mut out = Vec::new();
        for unit in &self.units {
            out.push(UnitInfo {
                id: unit.id,
                mounts: vec![unit.mount.clone()],
                display: unit.mount.clone(),
                fs: if unit.source == SourceKind::Journal {
                    "NTFS".into()
                } else {
                    "exFAT".into()
                },
                fixed: unit.source == SourceKind::Journal,
                addressing: if unit.source == SourceKind::Journal {
                    crate::platform::Addressing::Key
                } else {
                    crate::platform::Addressing::Path
                },
                source: unit.source,
                present: unit.present,
                root: unit.root.key,
            });
        }
        self.opened = self
            .units
            .iter()
            .filter(|unit| unit.present)
            .map(|unit| (unit.id, unit.generation))
            .collect();
        out
    }

    fn root_alive(&mut self, unit: UnitId) -> bool {
        let Some(fake) = self.unit(unit) else {
            return false;
        };
        fake.present && self.opened.contains(&(unit, fake.generation))
    }
}
