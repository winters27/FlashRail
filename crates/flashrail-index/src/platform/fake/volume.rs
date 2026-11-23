//! The fake disk: units of trees with NTFS's habits (design 11.2). A folder's time moves on
//! every add, remove and rename inside it; a folder deleted and recreated under one name is a
//! new key; a case-sensitive flag clears with no record; hide, unhide, recall and reparse
//! changes write basic-info records only; a unit that goes fails its root handle from that
//! moment, even after it returns, and its listings fail with a code drawn from 2, 3, 21 and
//! 1167.

use super::journal::{Journal, Reason};
use super::watch::{Watch, WatchAction};
use crate::platform::{FolderKey, SourceKind, UnitId, UnitInfo, Volumes};

/// One entry of the fake disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeNode {
    pub name: Vec<u16>,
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

    pub fn add_unit(&mut self, id: UnitId, mount: &str, source: SourceKind, root: FakeNode) {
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

    /// Holds a folder busy (or failing) until `until`.
    pub fn hold_busy(&mut self, unit: UnitId, path: &[Vec<u16>], until: u64, failing: bool) {
        let Some(key) = self
            .node(unit, path)
            .filter(|node| node.folder)
            .map(|node| node.key)
        else {
            return;
        };
        if let Some(unit) = self.unit_mut(unit) {
            unit.busy.push((key, until, failing));
        }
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

    fn record(
        &mut self,
        unit: UnitId,
        parent: &[Vec<u16>],
        own: Option<&[Vec<u16>]>,
        reason: Reason,
    ) {
        let parent_key = self.node(unit, parent).map(|node| node.key).unwrap_or(0);
        let (own_key, folder, name) = match own {
            Some(path) => match self.node(unit, path) {
                Some(node) => (
                    if node.folder { node.key } else { 0 },
                    node.folder,
                    node.name.clone(),
                ),
                None => (0, false, Vec::new()),
            },
            None => (0, false, Vec::new()),
        };
        let watch_path: Vec<Vec<u16>> = match own {
            Some(path) => path.to_vec(),
            None => parent.to_vec(),
        };
        let _ = name;
        let short = self.random() % 4 == 0;
        let Some(fake) = self.unit_mut(unit) else {
            return;
        };
        match fake.source {
            SourceKind::Journal => {
                fake.journal
                    .push(parent_key, own_key, folder, reason, Vec::new())
            }
            SourceKind::Watch => {
                let action = match reason {
                    Reason::Create => WatchAction::Added,
                    Reason::Delete => WatchAction::Removed,
                    Reason::RenameOld => WatchAction::RenamedOld,
                    Reason::RenameNew => WatchAction::RenamedNew,
                    _ => WatchAction::Modified,
                };
                fake.watch.push(watch_path, action, folder, short);
            }
        }
    }

    fn touch_folder(&mut self, unit: UnitId, path: &[Vec<u16>], at: u32) {
        if let Some(node) = self.node_mut(unit, path) {
            node.time = at;
        }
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
                let Some(dir) = self.node_mut(*unit, parent).filter(|node| node.folder) else {
                    return false;
                };
                if dir.child(name).is_some() {
                    return false;
                }
                let mut node = FakeNode::new(name.clone(), *folder, key);
                node.kib = *kib;
                node.time = at;
                node.hidden = *hidden;
                node.content = content.clone();
                dir.children.push(node);
                dir.time = at;
                let own: Vec<Vec<u16>> = [parent.as_slice(), &[name.clone()]].concat();
                self.record(*unit, parent, Some(&own), Reason::Create);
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
                if self
                    .node(*unit, parent)
                    .is_none_or(|dir| !dir.folder || dir.child(name).is_some())
                {
                    return false;
                }
                self.node_mut(*unit, from).expect("found").link = link;
                let dir = self.node_mut(*unit, parent).expect("checked");
                let mut node = source;
                node.name = name.clone();
                node.link = link;
                node.hidden = false;
                dir.children.push(node);
                dir.time = at;
                let own: Vec<Vec<u16>> = [parent.as_slice(), &[name.clone()]].concat();
                self.record(*unit, parent, Some(&own), Reason::Create);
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
                let (_, above) = path.split_last().expect("a file has a parent");
                let others: Vec<FolderKey> = folders
                    .iter()
                    .filter(|folder| folder.as_slice() != above)
                    .filter_map(|folder| self.node(*unit, folder).map(|node| node.key))
                    .collect();
                let parent_key = self.node(*unit, above).map(|node| node.key).unwrap_or(0);
                let fake = self.unit_mut(*unit).expect("found");
                match fake.source {
                    SourceKind::Journal => {
                        fake.journal
                            .push(parent_key, 0, false, Reason::Data, others)
                    }
                    SourceKind::Watch => {
                        fake.watch
                            .push(path.clone(), WatchAction::Modified, false, false);
                        for folder in folders
                            .into_iter()
                            .filter(|folder| folder.as_slice() != above)
                        {
                            fake.watch.push(folder, WatchAction::Modified, true, false);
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
                self.record(*unit, above, Some(path), Reason::Data);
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
                self.record(*unit, above, Some(from), Reason::RenameOld);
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
                node.name = name.clone();
                target.children.push(node);
                target.time = at;
                let own: Vec<Vec<u16>> = [parent.as_slice(), &[name.clone()]].concat();
                self.record(*unit, parent, Some(&own), Reason::RenameNew);
            }
            FsOp::Delete { unit, path } => {
                let Some((last, above)) = path.split_last() else {
                    return false;
                };
                if self.node(*unit, path).is_none() {
                    return false;
                }
                self.record(*unit, above, Some(path), Reason::Delete);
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
                    self.record(*unit, above, Some(path), Reason::Basic);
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
                        self.record(*unit, above, Some(path), Reason::Security);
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
