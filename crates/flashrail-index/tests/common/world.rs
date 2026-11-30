//! The reference model's world as the fake disk holds it, and the model's actions as the fake's
//! changes.

use std::collections::HashMap;

use flashrail_index::platform::fake::volume::{Disk, FakeNode, FsOp};
use flashrail_index::platform::{SourceKind, UnitId};
use flashrail_match::reference::model::{Action, Kind, Model, Node, Source};
use flashrail_match::reference::names::Name;

/// The fake's tree for a model node, and each folder's (model key, fake key).
pub fn to_fake(node: &Node, disk: &mut Disk, keys: &mut Vec<(u64, u128)>) -> FakeNode {
    let key = if node.kind == Kind::Folder {
        let key = disk.key();
        keys.push((node.key, key));
        key
    } else {
        0
    };
    FakeNode {
        name: node.name.units().to_vec(),
        short: None,
        folder: node.kind == Kind::Folder,
        kib: node.kib,
        time: node.time,
        hidden: node.hidden,
        recall: node.recall,
        reparse: node.reparse,
        refused: node.refused,
        case_sensitive: node.case_sensitive,
        key,
        link: node.link,
        content: node.content.clone(),
        children: node
            .children
            .iter()
            .map(|child| to_fake(child, disk, keys))
            .collect(),
        names: Default::default(),
    }
}

/// Each folder's fake key by its model key, and back.
#[derive(Clone, Debug, Default)]
pub struct KeyMap {
    pub fake: HashMap<(UnitId, u64), u128>,
    pub model: HashMap<(UnitId, u128), u64>,
}

impl KeyMap {
    pub fn pair(&mut self, unit: UnitId, model: u64, fake: u128) {
        self.fake.insert((unit, model), fake);
        self.model.insert((unit, fake), model);
    }
}

/// The fake disk for a world, and the keys of its folders.
pub fn fake_of(model: &Model, disk: &mut Disk) -> KeyMap {
    let mut map = KeyMap::default();
    for unit in &model.units {
        let mut keys = Vec::new();
        let root = to_fake(&unit.root, disk, &mut keys);
        for (model_key, fake_key) in keys {
            map.pair(unit.id, model_key, fake_key);
        }
        let source = if unit.source == Source::Journal {
            SourceKind::Journal
        } else {
            SourceKind::Watch
        };
        disk.add_unit(unit.id, &unit.mount, source, root);
    }
    map
}

pub fn names(rel: &[Name]) -> Vec<Vec<u16>> {
    rel.iter().map(|name| name.units().to_vec()).collect()
}

/// The fake's change for a model action; `None` for the scope's own changes.
pub fn fs_op(action: &Action, security_record: bool) -> Option<FsOp> {
    Some(match action {
        Action::Create {
            unit,
            parent,
            name,
            kind,
            kib,
            hidden,
            content,
        } => FsOp::Create {
            unit: *unit,
            parent: names(parent),
            name: name.units().to_vec(),
            folder: *kind == Kind::Folder,
            kib: *kib,
            hidden: *hidden,
            content: content.clone(),
        },
        Action::Link {
            unit,
            from,
            parent,
            name,
        } => FsOp::Link {
            unit: *unit,
            from: names(from),
            parent: names(parent),
            name: name.units().to_vec(),
        },
        Action::Write { unit, path, kib } => FsOp::Write {
            unit: *unit,
            path: names(path),
            kib: *kib,
        },
        Action::Touch { unit, path } => FsOp::Touch {
            unit: *unit,
            path: names(path),
        },
        Action::Content {
            unit,
            path,
            content,
        } => FsOp::Content {
            unit: *unit,
            path: names(path),
            content: content.clone(),
        },
        Action::Rename {
            unit,
            from,
            parent,
            name,
        } => FsOp::Rename {
            unit: *unit,
            from: names(from),
            parent: names(parent),
            name: name.units().to_vec(),
        },
        Action::Delete { unit, path } => FsOp::Delete {
            unit: *unit,
            path: names(path),
        },
        Action::Hidden { unit, path, on } => FsOp::Hidden {
            unit: *unit,
            path: names(path),
            on: *on,
        },
        Action::Recall { unit, path, on } => FsOp::Recall {
            unit: *unit,
            path: names(path),
            on: *on,
        },
        Action::Reparse { unit, path, on } => FsOp::Reparse {
            unit: *unit,
            path: names(path),
            on: *on,
        },
        Action::Refused { unit, path, on } => FsOp::Refused {
            unit: *unit,
            path: names(path),
            on: *on,
            // The change that refuses a folder is an ACL change, which always writes its
            // security record; only access regained may come without one (11.3, 11.4).
            record: security_record || *on,
        },
        Action::CaseSensitive { unit, path, on } => FsOp::CaseSensitive {
            unit: *unit,
            path: names(path),
            on: *on,
        },
        Action::Present { unit, on } => FsOp::Present {
            unit: *unit,
            on: *on,
        },
        _ => return None,
    })
}
