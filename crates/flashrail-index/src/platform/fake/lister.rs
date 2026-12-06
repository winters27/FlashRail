//! The fake lister (design 11.2): every listing in a shuffled order, and an operation
//! queued inside listing k between entry j and j + 1 applied right there, so the entries
//! already returned show the old state and the later ones the new. The order is a hidden
//! total order drawn per listing, as an enumeration's index order is: an entry renamed from
//! behind the cursor to ahead of it appears twice, one renamed the other way not at all.
//!
//! A path is resolved by real names only, as each folder compares them: an 8.3 alias in a
//! watch record is the index's to expand through the parent's listing (`Child::short`,
//! design 5.2), never the fake's.

use super::points::Point;
use super::volume::FakeNode;
use super::Fake;
use crate::platform::{
    Child, ChildKind, FolderKey, Lister, Listing, Outcome, Points as _, Probed, Target, UnitId,
};

/// One call of the lister, as it was answered: what `Fake::calls` holds, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Called {
    List {
        unit: UnitId,
        target: Target,
        /// The listed folder's key, when the listing reached it.
        key: Option<FolderKey>,
        outcome: Outcome,
    },
    Read {
        unit: UnitId,
        folder: Target,
        /// The key of `folder`, when it is there.
        key: Option<FolderKey>,
        name: Vec<u16>,
        found: bool,
    },
    Probe {
        unit: UnitId,
        folder: Target,
        /// The key of `folder`, when it is there.
        key: Option<FolderKey>,
        name: Vec<u16>,
        answer: Probed,
    },
    Links {
        unit: UnitId,
        file: u128,
        folders: Vec<FolderKey>,
    },
}

/// Where a listing's hidden order puts a name.
fn place(salt: u64, name: &[u16]) -> (u64, Vec<u16>) {
    let mut hash = salt ^ 0xCBF2_9CE4_8422_2325;
    for &unit in name {
        let up = match unit {
            0x61..=0x7A => unit - 0x20,
            0..=0x7F => unit,
            _ => flashrail_match::scope::upcase(unit),
        };
        hash ^= u64::from(up);
        hash = hash.wrapping_mul(0x0100_0000_01B3);
    }
    (hash, name.to_vec())
}

fn child_of(node: &FakeNode) -> Child {
    let kind = match (node.folder, node.reparse, node.recall) {
        (false, _, _) => ChildKind::File,
        (true, true, _) => ChildKind::Link,
        (true, false, true) => ChildKind::Partial,
        (true, false, false) => ChildKind::Folder,
    };
    Child {
        name: node.name.clone(),
        short: node.short.clone(),
        kind,
        kib: node.kib,
        time: node.time,
        hidden: node.hidden,
        key: node.folder.then_some(node.key),
    }
}

impl Fake {
    /// The folder a target names now: its path and key.
    fn resolve(&self, unit: UnitId, target: &Target) -> Option<(Vec<Vec<u16>>, FolderKey)> {
        let fake = self.disk.unit(unit)?;
        match target {
            Target::Key(key) => {
                let path = self.path_of_key(unit, *key)?;
                let node = self
                    .disk
                    .node(unit, &path)
                    .filter(|node| node.key == *key && node.folder)?;
                Some((path, node.key))
            }
            Target::Path(names) => {
                let mut at = &fake.root;
                let mut path = Vec::new();
                for name in names {
                    let index = at.child(name)?;
                    at = &at.children[index];
                    path.push(at.name.clone());
                }
                at.folder.then_some((path, at.key))
            }
        }
    }

    fn listing_of(
        &self,
        unit: UnitId,
        path: &[Vec<u16>],
        outcome: Outcome,
        children: Vec<Child>,
    ) -> Listing {
        let node = self.disk.node(unit, path);
        let parent = path.split_last().and_then(|(name, above)| {
            self.disk
                .node(unit, above)
                .map(|folder| (folder.key, name.clone()))
        });
        Listing {
            key: node.map(|node| node.key),
            path: path.to_vec(),
            parent,
            outcome,
            case_sensitive: node.is_some_and(|node| node.case_sensitive),
            children,
            time: node.map_or(0, |node| node.time),
            kind: node.map(|node| child_of(node).kind),
            hidden: node.is_some_and(|node| node.hidden),
        }
    }
}

impl Fake {
    fn list_now(&mut self, unit: UnitId, target: &Target) -> Listing {
        self.observe();
        let listing = self.listings;
        self.listings += 1;
        let gone = |code: u32| Listing {
            key: None,
            path: Vec::new(),
            parent: None,
            outcome: Outcome::Gone(code),
            case_sensitive: false,
            children: Vec::new(),
            time: 0,
            kind: None,
            hidden: false,
        };
        if !self.disk.unit(unit).is_some_and(|fake| fake.present) {
            let code = self.disk.gone_code();
            return gone(code);
        }
        let Some((path, key)) = self.resolve(unit, target) else {
            return gone(2);
        };
        if let Some(failing) = self.disk.busy(unit, key) {
            let outcome = if failing {
                Outcome::Failed(1392)
            } else {
                Outcome::Busy
            };
            return self.listing_of(unit, &path, outcome, Vec::new());
        }
        let node = self.disk.node(unit, &path).expect("resolved");
        if node.refused {
            return self.listing_of(unit, &path, Outcome::Refused, Vec::new());
        }
        if node.reparse {
            return self.listing_of(unit, &path, Outcome::Listed, Vec::new());
        }
        if node.recall {
            return self.listing_of(unit, &path, Outcome::Partial, Vec::new());
        }
        let salt = self.disk.random();
        let mut cursor: Option<(u64, Vec<u16>)> = None;
        let mut out = Vec::new();
        let mut entry = 0u32;
        // The folder's entries after the cursor in the hidden order, read again only when an
        // operation changed the disk inside the listing.
        let mut ahead: std::collections::VecDeque<((u64, Vec<u16>), Child)> =
            std::collections::VecDeque::new();
        let mut read_at = None;
        loop {
            if read_at != Some(self.disk.changes) && (self.rereads || read_at.is_none()) {
                read_at = Some(self.disk.changes);
                let Some((now_path, _)) = self.resolve(unit, &Target::Key(key)) else {
                    break;
                };
                let Some(node) = self.disk.node(unit, &now_path) else {
                    break;
                };
                let mut next: Vec<((u64, Vec<u16>), Child)> = node
                    .children
                    .iter()
                    .map(|child| (place(salt, &child.name), child_of(child)))
                    .filter(|(at, _)| cursor.as_ref().is_none_or(|cursor| at > cursor))
                    .collect();
                next.sort_by(|a, b| a.0.cmp(&b.0));
                ahead = next.into();
            }
            let Some((at, child)) = ahead.pop_front() else {
                break;
            };
            out.push(child);
            cursor = Some(at);
            self.reach(Point::InsideListing { listing, entry });
            entry += 1;
        }
        let path = self
            .resolve(unit, &Target::Key(key))
            .map(|(path, _)| path)
            .unwrap_or(path);
        self.widest = self.widest.max(out.len() as u32);
        self.listing_of(unit, &path, Outcome::Listed, out)
    }

    fn read_now(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Option<Vec<u8>> {
        self.observe();
        if !self.disk.unit(unit)?.present {
            return None;
        }
        let (path, _) = self.resolve(unit, folder)?;
        let node = self.disk.node(unit, &path)?;
        let child = &node.children[node.child(name)?];
        (!child.folder).then(|| child.content.clone())
    }

    /// Opens a folder by path for its attributes: no refused listing stands in the way, its own
    /// or its parent's (Windows bypasses traverse checking for every user by default), nor its
    /// parent's hold, and a placeholder is opened without a recall. A refused open
    /// (`Probed::Refused`) is never drawn by the generator; tests can request one via
    /// `Fake::probe_refused`.
    fn probe_now(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Probed {
        self.observe();
        if !self.disk.unit(unit).is_some_and(|fake| fake.present) {
            return Probed::Gone(self.disk.gone_code());
        }
        let Some((mut path, _)) = self.resolve(unit, folder) else {
            return Probed::Gone(3);
        };
        let above = self.disk.node(unit, &path).expect("resolved");
        let Some(node) = above
            .child(name)
            .map(|at| &above.children[at])
            .filter(|node| node.folder)
        else {
            return Probed::Gone(2);
        };
        let (key, own) = (node.key, node.name.clone());
        if self.probe_refused.contains(&(unit, key)) {
            return Probed::Refused;
        }
        if let Some(failing) = self.disk.busy(unit, key) {
            return if failing {
                Probed::Failed(1392)
            } else {
                Probed::Busy
            };
        }
        path.push(own);
        let path = self.elsewhere.get(&(unit, key)).cloned().unwrap_or(path);
        Probed::Opened { key, path }
    }

    fn links_now(&mut self, unit: UnitId, file: u128) -> Vec<FolderKey> {
        self.observe();
        self.disk
            .unit(unit)
            .filter(|fake| fake.present)
            .map(|fake| fake.journal.links_of(file))
            .unwrap_or_default()
    }

    /// Logs a call, when a test asked for the log.
    fn log(&mut self, call: impl FnOnce(&Fake) -> Called) {
        if self.calls.is_none() {
            return;
        }
        let call = call(&*self);
        if let Some(calls) = self.calls.as_mut() {
            calls.push(call);
        }
    }

    fn key_of(&self, unit: UnitId, folder: &Target) -> Option<FolderKey> {
        self.disk.unit(unit).filter(|fake| fake.present)?;
        self.resolve(unit, folder).map(|(_, key)| key)
    }
}

impl Lister for Fake {
    fn list(&mut self, unit: UnitId, target: &Target) -> Listing {
        let listing = self.list_now(unit, target);
        self.log(|_| Called::List {
            unit,
            target: target.clone(),
            key: listing.key,
            outcome: listing.outcome,
        });
        listing
    }

    fn read(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Option<Vec<u8>> {
        let bytes = self.read_now(unit, folder, name);
        self.log(|fake| Called::Read {
            unit,
            folder: folder.clone(),
            key: fake.key_of(unit, folder),
            name: name.to_vec(),
            found: bytes.is_some(),
        });
        bytes
    }

    fn links(&mut self, unit: UnitId, file: u128) -> Vec<FolderKey> {
        let folders = self.links_now(unit, file);
        self.log(|_| Called::Links {
            unit,
            file,
            folders: folders.clone(),
        });
        folders
    }

    fn probe(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Probed {
        let answer = self.probe_now(unit, folder, name);
        self.log(|fake| Called::Probe {
            unit,
            folder: folder.clone(),
            key: fake.key_of(unit, folder),
            name: name.to_vec(),
            answer: answer.clone(),
        });
        answer
    }
}
