//! A unit's scope as its list holds it (the `SCOPE` record): the settings resolved to the unit,
//! the dates of paths, the versions it was last crawled under, and what waits for a rebuild.
//!
//! Two scopes are equal when their roots (as written, in order), their exclusions (a set) and
//! their system bit are, however the settings spelled or ordered the exclusions.

use std::collections::BTreeMap;

use flashrail_match::scope::folded;

use super::index::Scope;
use super::records::{frame, Reader, KIND_SCOPE};

/// A named root in a unit.
#[derive(Clone, Debug, Default, Eq)]
pub struct RootPath {
    /// Its names below the unit's root, as written; none for the unit's root itself.
    pub names: Vec<Vec<u8>>,
    /// Whether it clears an exclusion at or above it: a typed root does, an implicit one not.
    pub clears: bool,
    /// Which of the settings' roots it is, the implicit ones after the typed. Not stored and not
    /// compared.
    pub written: u16,
}

impl PartialEq for RootPath {
    fn eq(&self, other: &Self) -> bool {
        self.names == other.names && self.clears == other.clears
    }
}

/// A set of folded paths below a unit's root, read a name at a time. Built from the sorted set,
/// so two tries of one set are equal node by node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trie {
    nodes: Vec<TrieNode>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TrieNode {
    children: BTreeMap<String, u32>,
    excluded: bool,
}

impl Default for Trie {
    fn default() -> Self {
        Trie::of(Vec::new())
    }
}

impl Trie {
    pub fn of(mut paths: Vec<Vec<String>>) -> Self {
        paths.sort();
        paths.dedup();
        let mut nodes = vec![TrieNode::default()];
        for path in paths {
            let mut at = 0;
            for name in path {
                at = match nodes[at].children.get(&name) {
                    Some(&next) => next as usize,
                    None => {
                        let next = nodes.len();
                        nodes.push(TrieNode::default());
                        nodes[at].children.insert(name, next as u32);
                        next
                    }
                };
            }
            nodes[at].excluded = true;
        }
        Trie { nodes }
    }

    /// Whether the unit's root itself is excluded.
    pub fn root(&self) -> bool {
        self.nodes[0].excluded
    }

    /// The set, sorted; the unit's root is the empty path.
    pub fn paths(&self) -> Vec<Vec<String>> {
        fn visit(nodes: &[TrieNode], at: usize, path: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
            if nodes[at].excluded {
                out.push(path.clone());
            }
            for (name, &next) in &nodes[at].children {
                path.push(name.clone());
                visit(nodes, next as usize, path, out);
                path.pop();
            }
        }
        let mut out = Vec::new();
        visit(&self.nodes, 0, &mut Vec::new(), &mut out);
        out
    }
}

/// The settings resolved to one unit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitScope {
    pub roots: Vec<RootPath>,
    pub excluded: Trie,
    pub drop_system: bool,
}

impl UnitScope {
    /// What a base is built under that its entries' demotion depends on: FNV-1a 64 over each
    /// root's clearing byte and folded names, then the system bit. An exclusion does not move it.
    pub fn digest(&self) -> u64 {
        let mut hash = 0xCBF2_9CE4_8422_2325u64;
        let mut add = |bytes: &[u8]| {
            for &byte in bytes {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        for root in &self.roots {
            add(&[u8::from(root.clears)]);
            for name in &root.names {
                add(folded(&String::from_utf8_lossy(name)).as_bytes());
                add(&[0]);
            }
        }
        add(&[u8::from(self.drop_system)]);
        hash
    }
}

/// One path's dates (folded names from the unit's root).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dated {
    pub path: Vec<String>,
    /// Content at or below with an older durable stamp is from a time it was not followed.
    pub since: u64,
    /// The last scope change that touched a mark at or above the path, or the roots below it.
    pub marked: u64,
}

/// Every dated path, sorted by path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dates {
    pub entries: Vec<Dated>,
}

/// An added exclusion that waits for a rebuild.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Purge {
    pub path: Vec<String>,
    pub stamp: u64,
    pub time: u64,
}

/// What a `SCOPE` record holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredScope {
    pub scope: UnitScope,
    pub dates: Dates,
    pub purge: Vec<Purge>,
    /// The versions the unit was last crawled whole under.
    pub noise_version: u32,
    pub defaults_version: u32,
    /// When a changed digest began to wait for a rebuild, 0 for none.
    pub digest_time: u64,
}

const DROP_SYSTEM: u8 = 1;
const ROOT_EXCLUDED: u8 = 2;
const CLEARS: u8 = 1;

fn put_path<N: AsRef<[u8]>>(out: &mut Vec<u8>, names: &[N]) {
    out.extend((names.len() as u16).to_le_bytes());
    for name in names {
        let name = name.as_ref();
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(name);
    }
}

fn raw_path(at: &mut Reader<'_>) -> Option<Vec<Vec<u8>>> {
    let count = at.u16()?;
    let mut out = Vec::new();
    for _ in 0..count {
        let len = at.u16()? as usize;
        out.push(at.bytes(len)?.to_vec());
    }
    Some(out)
}

fn folded_path(at: &mut Reader<'_>) -> Option<Vec<String>> {
    raw_path(at)?
        .into_iter()
        .map(|name| String::from_utf8(name).ok())
        .collect()
}

impl StoredScope {
    /// The framed record.
    pub fn encode(&self) -> Vec<u8> {
        let scope = &self.scope;
        let mut body = vec![KIND_SCOPE, 0];
        body.push(
            if scope.drop_system { DROP_SYSTEM } else { 0 }
                | if scope.excluded.root() { ROOT_EXCLUDED } else { 0 },
        );
        body.extend(self.noise_version.to_le_bytes());
        body.extend(self.defaults_version.to_le_bytes());
        body.extend(self.digest_time.to_le_bytes());
        body.extend((scope.roots.len() as u16).to_le_bytes());
        for root in &scope.roots {
            body.push(if root.clears { CLEARS } else { 0 });
            put_path(&mut body, &root.names);
        }
        let excluded: Vec<Vec<String>> = scope
            .excluded
            .paths()
            .into_iter()
            .filter(|path| !path.is_empty())
            .collect();
        body.extend((excluded.len() as u16).to_le_bytes());
        for path in &excluded {
            put_path(&mut body, path);
        }
        body.extend((self.dates.entries.len() as u16).to_le_bytes());
        for dated in &self.dates.entries {
            body.extend(dated.since.to_le_bytes());
            body.extend(dated.marked.to_le_bytes());
            put_path(&mut body, &dated.path);
        }
        body.extend((self.purge.len() as u16).to_le_bytes());
        for purge in &self.purge {
            body.extend(purge.stamp.to_le_bytes());
            body.extend(purge.time.to_le_bytes());
            put_path(&mut body, &purge.path);
        }
        frame(&body)
    }

    /// The record's body after its kind; `None` when any part of it is not what this version
    /// writes, which ends a replay as a bad CRC does.
    pub fn decode(body: &[u8]) -> Option<Self> {
        let mut at = Reader { bytes: body, at: 0 };
        if at.u8()? != 0 {
            return None;
        }
        let flags = at.u8()?;
        if flags & !(DROP_SYSTEM | ROOT_EXCLUDED) != 0 {
            return None;
        }
        let noise_version = at.u32()?;
        let defaults_version = at.u32()?;
        let digest_time = at.u64()?;
        let mut roots = Vec::new();
        for _ in 0..at.u16()? {
            let root = at.u8()?;
            if root & !CLEARS != 0 {
                return None;
            }
            roots.push(RootPath {
                names: raw_path(&mut at)?,
                clears: root & CLEARS != 0,
                written: 0,
            });
        }
        let mut excluded = Vec::new();
        if flags & ROOT_EXCLUDED != 0 {
            excluded.push(Vec::new());
        }
        for _ in 0..at.u16()? {
            excluded.push(folded_path(&mut at)?);
        }
        let mut dates = Dates::default();
        for _ in 0..at.u16()? {
            dates.entries.push(Dated {
                since: at.u64()?,
                marked: at.u64()?,
                path: folded_path(&mut at)?,
            });
        }
        let mut purge = Vec::new();
        for _ in 0..at.u16()? {
            purge.push(Purge {
                stamp: at.u64()?,
                time: at.u64()?,
                path: folded_path(&mut at)?,
            });
        }
        if at.at != body.len() {
            return None;
        }
        Some(StoredScope {
            scope: UnitScope {
                roots,
                excluded: Trie::of(excluded),
                drop_system: flags & DROP_SYSTEM != 0,
            },
            dates,
            purge,
            noise_version,
            defaults_version,
            digest_time,
        })
    }

    /// The newest stamp it names: an open's counter starts above it.
    pub fn newest_stamp(&self) -> u64 {
        let dates = self
            .dates
            .entries
            .iter()
            .map(|dated| dated.since.max(dated.marked));
        let purge = self.purge.iter().map(|purge| purge.stamp);
        dates.chain(purge).max().unwrap_or(0)
    }
}

fn parts(path: &str) -> Vec<&str> {
    path.split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect()
}

/// Whether `path` is at or below `mount`, name by name as Windows compares them.
fn starts(path: &[&str], mount: &[&str]) -> bool {
    mount.len() <= path.len()
        && mount
            .iter()
            .zip(path)
            .all(|(one, two)| folded(one) == folded(two))
}

/// The settings as they fall in unit `id`: a root or an exclusion belongs to the deepest mount
/// that starts it (the first such unit), and an exclusion at or above the unit's mount excludes
/// its root. `None` when the unit has no mount. The paths come already spelled; nothing is looked
/// up.
pub fn resolve(scope: &Scope, mounts: &[(u32, &str)], id: u32) -> Option<UnitScope> {
    let mounts: Vec<(u32, Vec<&str>)> = mounts
        .iter()
        .map(|(unit, mount)| (*unit, parts(mount)))
        .filter(|(_, mount)| !mount.is_empty())
        .collect();
    let own = mounts
        .iter()
        .find(|(unit, _)| *unit == id)
        .map(|(_, mount)| mount.clone())?;
    let home = |path: &[&str]| -> Option<u32> {
        let mut best: Option<(u32, usize)> = None;
        for (unit, mount) in &mounts {
            if starts(path, mount) && best.is_none_or(|(_, deepest)| mount.len() > deepest) {
                best = Some((*unit, mount.len()));
            }
        }
        best.map(|(unit, _)| unit)
    };
    let mut roots = Vec::new();
    let typed = scope.roots.iter().map(|root| (root, true));
    let implicit = scope.implicit.iter().map(|root| (root, false));
    for (at, (written, clears)) in typed.chain(implicit).enumerate() {
        let path = parts(written);
        if home(&path) == Some(id) {
            roots.push(RootPath {
                names: path[own.len()..]
                    .iter()
                    .map(|name| name.as_bytes().to_vec())
                    .collect(),
                clears,
                written: at as u16,
            });
        }
    }
    let mut excluded = Vec::new();
    for written in &scope.excluded {
        let path = parts(written);
        if path.is_empty() {
            continue;
        }
        if starts(&own, &path) {
            excluded.push(Vec::new());
        } else if home(&path) == Some(id) {
            excluded.push(path[own.len()..].iter().map(|name| folded(name)).collect());
        }
    }
    Some(UnitScope {
        roots,
        excluded: Trie::of(excluded),
        drop_system: scope.drop_system,
    })
}

/// What a unit's next append is made under: the settings resolved to it, over what its list last
/// said. A unit with no mount keeps the scope it has. The versions are the crawl's, never the
/// settings': a resolve keeps them, and a list's first `SCOPE` takes the settings'.
pub fn in_force(
    scope: &Scope,
    mounts: &[(u32, &str)],
    id: u32,
    stored: Option<&StoredScope>,
) -> StoredScope {
    let resolved = resolve(scope, mounts, id);
    match stored {
        Some(stored) => StoredScope {
            scope: resolved.unwrap_or_else(|| stored.scope.clone()),
            ..stored.clone()
        },
        None => StoredScope {
            scope: resolved.unwrap_or_default(),
            noise_version: scope.noise_version,
            defaults_version: scope.defaults_version,
            ..StoredScope::default()
        },
    }
}
