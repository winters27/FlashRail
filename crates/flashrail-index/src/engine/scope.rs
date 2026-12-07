//! A unit's scope as its list holds it (the `SCOPE` record): the settings resolved to the unit,
//! the dates of paths, the versions it was last crawled under, and what waits for a rebuild.
//!
//! Two scopes are equal when their roots (as written, in order), their exclusions (a set) and
//! their system bit are, however the settings spelled or ordered the exclusions.
//!
//! [`start`] and [`step`] are the one rule of what a scope does with an entry, a name at a time
//! from the unit's root down; [`dates_after`] is what a change of scope dates.

use std::collections::{BTreeMap, BTreeSet};

use flashrail_match::scope::{folded, Skips, SYSTEM};

use super::index::Scope;
use super::records::{self, frame, Kind, Reader, KIND_SCOPE};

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

    /// The node of `name` (folded) below `node`; the unit's root is node 0.
    fn child(&self, node: u32, name: &str) -> Option<u32> {
        self.nodes[node as usize].children.get(name).copied()
    }

    /// Whether the set holds the path at `node`.
    fn holds(&self, node: u32) -> bool {
        self.nodes[node as usize].excluded
    }

    /// Whether the set holds `path`.
    fn has(&self, path: &[String]) -> bool {
        path.iter()
            .try_fold(0, |node, name| self.child(node, name))
            .is_some_and(|node| self.holds(node))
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

    /// One typed root at the unit's root and nothing excluded: the whole unit.
    pub fn whole() -> Self {
        UnitScope {
            roots: vec![RootPath {
                names: Vec::new(),
                clears: true,
                written: 0,
            }],
            excluded: Trie::default(),
            drop_system: false,
        }
    }
}

/// One path's dates (folded names from the unit's root). When `written` is `Some`, this entry
/// applies only to folders matching those exact written components under each ancestor's
/// `case_sensitive` flag (`same_name(case, name, want)`), keeping a case-sensitive sibling's
/// `since` untouched when a new case-variant root is added or upgraded (V5 seed 727).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dated {
    pub path: Vec<String>,
    pub written: Option<Vec<Vec<u8>>>,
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
    /// The switches over what is skipped it was last crawled whole under (D332).
    pub skips: Skips,
    /// When a changed digest began to wait for a rebuild, 0 for none.
    pub digest_time: u64,
    /// The fingerprint of the global excludes it was last crawled whole under (D334): the
    /// `crc32` of their bytes, 0 for none.
    pub global: u32,
    /// The exclude-chain fingerprint of each known repository on this unit, by folder key
    /// (D329 item 2). Written only when non-empty.
    pub repos: BTreeMap<u64, u32>,
}

const DROP_SYSTEM: u8 = 1;
const ROOT_EXCLUDED: u8 = 2;
/// A switch the unit was last crawled whole with off (D332), a flag each: a `SCOPE` with every
/// switch on is the bytes it was before the switches.
const RULES_OFF: u8 = 4;
const JUNK_OFF: u8 = 8;
const HIDDEN_OFF: u8 = 16;
/// A global excludes fingerprint follows the digest's time (D334): a `SCOPE` crawled under none
/// is the bytes it was before the fingerprint.
const GLOBAL: u8 = 32;
/// Per-repository exclude digests follow `purge` (D329 item 2): omitted when empty.
const REPOS: u8 = 64;
/// Each `Dated` entry carries a 1-byte tag (`0` none, `1` + raw path) for `Dated::written`
/// (V5 seed 727): omitted when every `Dated` has `written: None`.
const DATED_WRITTEN: u8 = 128;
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
        let has_written = self.dates.entries.iter().any(|dated| dated.written.is_some());
        body.push(
            if scope.drop_system { DROP_SYSTEM } else { 0 }
                | if scope.excluded.root() { ROOT_EXCLUDED } else { 0 }
                | if self.skips.rules { 0 } else { RULES_OFF }
                | if self.skips.junk { 0 } else { JUNK_OFF }
                | if self.skips.hidden { 0 } else { HIDDEN_OFF }
                | if self.global == 0 { 0 } else { GLOBAL }
                | if self.repos.is_empty() { 0 } else { REPOS }
                | if has_written { DATED_WRITTEN } else { 0 },
        );
        body.extend(self.noise_version.to_le_bytes());
        body.extend(self.defaults_version.to_le_bytes());
        body.extend(self.digest_time.to_le_bytes());
        if self.global != 0 {
            body.extend(self.global.to_le_bytes());
        }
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
            if has_written {
                match &dated.written {
                    Some(written) => {
                        body.push(1);
                        put_path(&mut body, written);
                    }
                    None => body.push(0),
                }
            }
        }
        body.extend((self.purge.len() as u16).to_le_bytes());
        for purge in &self.purge {
            body.extend(purge.stamp.to_le_bytes());
            body.extend(purge.time.to_le_bytes());
            put_path(&mut body, &purge.path);
        }
        if !self.repos.is_empty() {
            body.extend((self.repos.len() as u32).to_le_bytes());
            for (&key, &digest) in &self.repos {
                body.extend(key.to_le_bytes());
                body.extend(digest.to_le_bytes());
            }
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
        let known = DROP_SYSTEM
            | ROOT_EXCLUDED
            | RULES_OFF
            | JUNK_OFF
            | HIDDEN_OFF
            | GLOBAL
            | REPOS
            | DATED_WRITTEN;
        if flags & !known != 0 {
            return None;
        }
        let noise_version = at.u32()?;
        let defaults_version = at.u32()?;
        let digest_time = at.u64()?;
        let global = if flags & GLOBAL != 0 { at.u32()? } else { 0 };
        // A fingerprint of 0 is written as none: one flagged and 0 is not what this writes.
        if flags & GLOBAL != 0 && global == 0 {
            return None;
        }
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
        let has_written = flags & DATED_WRITTEN != 0;
        let mut any_written = false;
        let mut dates = Dates::default();
        for _ in 0..at.u16()? {
            let since = at.u64()?;
            let marked = at.u64()?;
            let path = folded_path(&mut at)?;
            let written = if has_written {
                match at.u8()? {
                    0 => None,
                    1 => {
                        any_written = true;
                        Some(raw_path(&mut at)?)
                    }
                    _ => return None,
                }
            } else {
                None
            };
            dates.entries.push(Dated {
                path,
                written,
                since,
                marked,
            });
        }
        if has_written && !any_written {
            return None;
        }
        let mut purge = Vec::new();
        for _ in 0..at.u16()? {
            purge.push(Purge {
                stamp: at.u64()?,
                time: at.u64()?,
                path: folded_path(&mut at)?,
            });
        }
        let mut repos = BTreeMap::new();
        if flags & REPOS != 0 {
            let count = at.u32()?;
            if count == 0 {
                return None;
            }
            let mut prev: Option<u64> = None;
            for _ in 0..count {
                let key = at.u64()?;
                let digest = at.u32()?;
                if prev.is_some_and(|was| key <= was) {
                    return None;
                }
                prev = Some(key);
                repos.insert(key, digest);
            }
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
            skips: Skips {
                rules: flags & RULES_OFF == 0,
                junk: flags & JUNK_OFF == 0,
                hidden: flags & HIDDEN_OFF == 0,
            },
            digest_time,
            global,
            repos,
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

/// Whether the folder `child` in the folder whose names from the unit's root are `above` is one
/// of `scope`'s roots, by names alone (SECTION-SCOPE 2.1): each name of `above` folded, the child's
/// exactly where its folder compares names exactly (`case`). A name that is not Unicode is no
/// root's.
pub fn named_by_names(scope: &UnitScope, above: &[Vec<u8>], case: bool, child: &[u8]) -> bool {
    let Some(last) = records::text(child) else {
        return false;
    };
    let Some(path) = above
        .iter()
        .map(|name| records::text(name).map(folded))
        .collect::<Option<Vec<String>>>()
    else {
        return false;
    };
    scope.roots.iter().any(|root| {
        root.names.len() == path.len() + 1
            && root
                .names
                .iter()
                .zip(&path)
                .all(|(name, upper)| records::text(name).is_some_and(|name| folded(name) == *upper))
            && records::text(&root.names[path.len()]).is_some_and(|name| {
                if case {
                    name == last
                } else {
                    folded(name) == folded(last)
                }
            })
    })
}

// ------------------------------------------------------------------ the one rule

/// What a scope makes of a placed folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Its content answers.
    Full,
    /// It leads to a named root, and answers nothing itself.
    Way,
    /// Nothing at or below it is in the scope.
    Shut,
}

/// A set of indexes. An empty one holds no memory, and its last word is never 0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathSet(Vec<u64>);

impl PathSet {
    fn insert(&mut self, at: usize) {
        let word = at / 64;
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1 << (at % 64);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(word, bits)| {
            (0..64)
                .filter(move |bit| (*bits >> *bit) & 1 != 0)
                .map(move |bit| word * 64 + bit)
        })
    }
}

/// Where a walk from a unit's root stands: what [`step`] needs of the folders above a child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub role: Role,
    /// Full only by being a named root: no other root's walk enters it. True for the unit's root.
    pub top: bool,
    /// Its node in the exclusions, while any lies at or below it.
    node: Option<u32>,
    /// The roots with names left here, as the folders above compared them.
    roots: PathSet,
    /// The clearing roots with names left here, folded, as exclusions are.
    near: PathSet,
    /// The carried paths with names left here.
    carried: PathSet,
    depth: u16,
}

impl Context {
    /// A plain folder's context at `depth`: Full, not `top`, no exclusion at or below it, no
    /// root or carried path through it. What `step` makes of an ordinary folder below one.
    pub fn plain(depth: u16) -> Context {
        Context {
            role: Role::Full,
            top: false,
            node: None,
            roots: PathSet::default(),
            near: PathSet::default(),
            carried: PathSet::default(),
            depth,
        }
    }

    /// The roots with names left below this folder, by their index in the unit's scope.
    pub fn leads(&self) -> impl Iterator<Item = usize> + '_ {
        self.roots.iter()
    }
}

/// What [`step`] says of an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judged {
    /// The context below it, when it is a folder.
    pub context: Context,
    /// It answers as a row of its parent, when its parent's content answers.
    pub shows: bool,
    /// It is ordinary content of its parent.
    pub ordinary: bool,
    /// The roots it is.
    pub named: PathSet,
    /// It is entered from any placed parent: a named root, a way to one, or a carried path at or
    /// below it.
    pub passes: bool,
}

impl Judged {
    /// An entry no walk shows or enters.
    fn shut(depth: u16) -> Self {
        Judged {
            context: Context {
                role: Role::Shut,
                top: false,
                node: None,
                roots: PathSet::default(),
                near: PathSet::default(),
                carried: PathSet::default(),
                depth,
            },
            shows: false,
            ordinary: false,
            named: PathSet::default(),
            passes: false,
        }
    }
}

fn folded_names(root: &RootPath) -> Vec<String> {
    root.names
        .iter()
        .map(|name| folded(&String::from_utf8_lossy(name)))
        .collect()
}

/// The context of a unit's root. A typed root there is Full whatever excludes it, an implicit one
/// when nothing does; a unit whose roots are all below its root is a way to them, and one that no
/// root reaches is Shut.
pub fn start(scope: &UnitScope, dates: &Dates) -> Context {
    let shut = scope.excluded.root();
    let here = |clears: bool| {
        scope
            .roots
            .iter()
            .any(|root| root.names.is_empty() && (root.clears || !clears))
    };
    let mut roots = PathSet::default();
    let mut near = PathSet::default();
    for (at, root) in scope.roots.iter().enumerate() {
        if root.names.is_empty() {
            continue;
        }
        roots.insert(at);
        if root.clears {
            near.insert(at);
        }
    }
    // A carried path: not a named root now, and followed as one until its newest scope change.
    let named_folded: BTreeSet<Vec<String>> = scope.roots.iter().map(folded_names).collect();
    let named_written: BTreeSet<&[Vec<u8>]> = scope
        .roots
        .iter()
        .map(|root| root.names.as_slice())
        .collect();
    let mut carried = PathSet::default();
    for (at, dated) in dates.entries.iter().enumerate() {
        let is_named = match dated.written.as_deref() {
            Some(written) => named_written.contains(written),
            None => named_folded.contains(&dated.path),
        };
        if dated.since < dated.marked && !dated.path.is_empty() && !is_named {
            carried.insert(at);
        }
    }
    let role = if here(true) || (here(false) && !shut) {
        Role::Full
    } else if !roots.is_empty() {
        Role::Way
    } else {
        Role::Shut
    };
    Context {
        role,
        top: role == Role::Full,
        node: Some(0),
        roots,
        near,
        carried,
        depth: 0,
    }
}

/// What the scope makes of the entry `name` of a folder whose context is `parent`, which compares
/// names exactly when `parent_case`. `dates` is the table [`start`] read.
pub fn step(
    scope: &UnitScope,
    dates: &Dates,
    parent: &Context,
    parent_case: bool,
    name: &[u8],
    kind: Kind,
) -> Judged {
    let depth = parent.depth + 1;
    // The walk shows no row for a name that is not Unicode, and enters none.
    let Some(spelled) = records::text(name) else {
        return Judged::shut(depth);
    };
    let at_depth = usize::from(parent.depth);
    let upper = folded(spelled);
    let folds = |other: &[u8]| records::text(other).is_some_and(|other| folded(other) == upper);
    let same = |other: &[u8]| {
        if parent_case {
            other == name
        } else {
            folds(other)
        }
    };

    let mut named = PathSet::default();
    let mut leads = PathSet::default();
    for at in parent.roots.iter() {
        let names = &scope.roots[at].names;
        if same(&names[at_depth]) {
            if names.len() == at_depth + 1 {
                named.insert(at);
            } else {
                leads.insert(at);
            }
        }
    }
    let mut near = PathSet::default();
    let mut cleared = false;
    for at in parent.near.iter() {
        let names = &scope.roots[at].names;
        if folds(&names[at_depth]) {
            if names.len() == at_depth + 1 {
                cleared = true;
            } else {
                near.insert(at);
            }
        }
    }
    let mut carried = PathSet::default();
    let mut is_carried = false;
    for at in parent.carried.iter() {
        let entry = &dates.entries[at];
        let matches = entry
            .written
            .as_deref()
            .and_then(|written| written.get(at_depth))
            .map_or(entry.path[at_depth] == upper, |want| same(want));
        if matches {
            is_carried = true;
            if entry.path.len() > at_depth + 1 {
                carried.insert(at);
            }
        }
    }
    let node = parent
        .node
        .and_then(|node| scope.excluded.child(node, &upper));
    let excluded = node.is_some_and(|node| scope.excluded.holds(node)) && !cleared;

    let full = parent.role == Role::Full;
    let dropped = scope.drop_system && parent.top && SYSTEM.contains(&spelled);
    let ordinary = full
        && kind != Kind::Chain
        && !dropped
        && !(excluded && matches!(kind, Kind::Folder | Kind::Partial));
    let opens = named.iter().any(|at| scope.roots[at].clears) || (!named.is_empty() && !excluded);
    let role = if (kind == Kind::Folder && ordinary)
        || (matches!(kind, Kind::Folder | Kind::Chain) && opens)
    {
        Role::Full
    } else if !leads.is_empty() && kind.placed() {
        Role::Way
    } else {
        Role::Shut
    };
    let passes = role != Role::Shut && (!named.is_empty() || !leads.is_empty() || is_carried);
    Judged {
        shows: ordinary && kind.answers(),
        ordinary,
        named,
        passes,
        context: Context {
            role,
            top: role == Role::Full && !ordinary,
            node,
            roots: leads,
            near,
            carried,
            depth,
        },
    }
}

// ------------------------------------------------------------------ a change of scope

/// A scope's marks by folded path.
struct Marks<'a> {
    scope: &'a UnitScope,
    /// Each named root (folded path), and whether one there clears.
    roots: BTreeMap<Vec<String>, bool>,
    /// Exact written root name spellings per folded path, so adding or removing a second
    /// case-variant spelling under a `case_sensitive` folder marks the path touched even when
    /// another spelling of the same folded path already existed (V5 seed 202). `clears` stays on
    /// `roots` alone so flipping `clears` on a child root does not touch its parent's `below`.
    written: BTreeMap<Vec<String>, BTreeSet<Vec<Vec<u8>>>>,
}

impl<'a> Marks<'a> {
    fn of(scope: &'a UnitScope) -> Self {
        let mut roots = BTreeMap::new();
        let mut written: BTreeMap<Vec<String>, BTreeSet<Vec<Vec<u8>>>> = BTreeMap::new();
        for root in &scope.roots {
            let key = folded_names(root);
            *roots.entry(key.clone()).or_insert(false) |= root.clears;
            written.entry(key).or_default().insert(root.names.clone());
        }
        Marks {
            scope,
            roots,
            written,
        }
    }

    /// The marks at exactly `path`: a root and whether it clears, and an exclusion.
    fn at(&self, path: &[String]) -> (Option<bool>, bool) {
        (
            self.roots.get(path).copied(),
            self.scope.excluded.has(path),
        )
    }

    /// The written root spellings at exactly `path`.
    fn written_at(&self, path: &[String]) -> Option<&BTreeSet<Vec<Vec<u8>>>> {
        self.written.get(path)
    }

    /// The roots below `path`.
    fn below(&self, path: &[String]) -> Vec<&Vec<String>> {
        self.roots
            .keys()
            .filter(|root| root.len() > path.len() && root.starts_with(path))
            .collect()
    }

    /// The written root spellings below `path`, paired with their folded path.
    fn below_written(
        &self,
        path: &[String],
    ) -> Vec<(&Vec<String>, &BTreeSet<Vec<Vec<u8>>>)> {
        self.written
            .iter()
            .filter(|(root, _)| root.len() > path.len() && root.starts_with(path))
            .collect()
    }

    /// Whether `self` has a written root spelling at `path` that `other` does not.
    fn lost_written(&self, path: &[String], other: &Marks<'_>) -> bool {
        let Some(before) = self.written.get(path) else {
            return false;
        };
        let after = other.written.get(path);
        before
            .iter()
            .any(|names| after.is_none_or(|set| !set.contains(names)))
    }

    /// What the scope does with `path` by its names alone: Full when the last mark at or above it
    /// is a root (at one path an exclusion wins over a root that does not clear), Way when it is
    /// not and a root lies below, else nothing.
    fn used(&self, path: &[String]) -> Option<Role> {
        for len in (0..=path.len()).rev() {
            match self.at(&path[..len]) {
                (Some(true), _) | (Some(false), false) => return Some(Role::Full),
                (_, true) => break,
                (None, false) => {}
            }
        }
        (!self.below(path).is_empty()).then_some(Role::Way)
    }

    /// Whether `path` is a system child of a root while those are dropped.
    fn dropped(&self, path: &[String]) -> bool {
        self.scope.drop_system
            && path.split_last().is_some_and(|(name, above)| {
                self.roots.contains_key(above) && SYSTEM.iter().any(|one| folded(one) == *name)
            })
    }
}

/// The dates after the unit's scope went from `old` to `new` at `stamp`. `placed` answers, for a
/// folded path, the role and the date the tree under `old` gives the folder there, and `None` for
/// one it does not place. A path keeps its date where its folder was followed as what it is now;
/// any other that the change touched is dated `stamp`.
pub fn dates_after(
    old: &UnitScope,
    new: &UnitScope,
    dates: &Dates,
    placed: &dyn Fn(&[String]) -> Option<(Role, u64)>,
    stamp: u64,
) -> Dates {
    let all = |path: &[String]| {
        (
            placed(path)
                .into_iter()
                .map(|(role, since)| (Vec::new(), role, since))
                .collect(),
            false,
        )
    };
    dates_after_placed(old, new, dates, &all, stamp)
}

/// Like [`dates_after`], taking `placed_all` which returns every placed folder at folded `path`
/// paired with its exact on-disk name components, role, and date under `old`, plus whether any
/// ancestor along `path` had `case_sensitive == true`.
///
/// On ordinary case-insensitive paths (`!case_sensitive`), emits one folded `Dated` entry just
/// like [`dates_after`]. Under a `case_sensitive` ancestor, keeps the folded baseline at `stamp`
/// (so unplaced or previously-`Shut` case-variant siblings are dated `stamp`, V5 seed 202) and
/// emits exact-written overrides for every already-placed sibling that stays current (V5 seeds
/// 25, 727).
pub fn dates_after_placed(
    old: &UnitScope,
    new: &UnitScope,
    dates: &Dates,
    placed_all: &dyn Fn(&[String]) -> (Vec<(Vec<Vec<u8>>, Role, u64)>, bool),
    stamp: u64,
) -> Dates {
    let (before, after) = (Marks::of(old), Marks::of(new));
    let touched = |path: &[String]| {
        (0..=path.len()).any(|len| {
            let prefix = &path[..len];
            before.at(prefix) != after.at(prefix)
                || before.written_at(prefix) != after.written_at(prefix)
        }) || before.below_written(path) != after.below_written(path)
            || before.dropped(path) != after.dropped(path)
    };
    let mut paths: BTreeSet<Vec<String>> = dates
        .entries
        .iter()
        .map(|dated| dated.path.clone())
        .collect();
    for marks in [&before, &after] {
        for root in marks.roots.keys() {
            for len in 0..=root.len() {
                paths.insert(root[..len].to_vec());
            }
            let system = old.drop_system != new.drop_system
                || ((old.drop_system || new.drop_system) && touched(root));
            if system {
                for name in SYSTEM {
                    let mut path = root.clone();
                    path.push(folded(name));
                    paths.insert(path);
                }
            }
        }
        paths.extend(marks.scope.excluded.paths());
    }
    let keep = |found: Option<(Role, u64)>, used: Role| match found {
        Some((Role::Full, since)) => Some(since),
        Some((Role::Way, since)) if used == Role::Way => Some(since),
        _ => None,
    };
    let mut out = Dates::default();
    for path in paths {
        let Some(used) = after.used(&path) else {
            continue;
        };
        if !touched(&path) {
            out.entries.extend(
                dates
                    .entries
                    .iter()
                    .filter(|dated| dated.path == path)
                    .cloned(),
            );
            continue;
        }
        let (found, case_sensitive) = placed_all(&path);
        if !case_sensitive {
            let since = found
                .into_iter()
                .filter_map(|(_, role, since)| keep(Some((role, since)), used))
                .min()
                .unwrap_or(stamp);
            out.entries.push(Dated {
                path,
                written: None,
                since,
                marked: stamp,
            });
            continue;
        }
        out.entries.push(Dated {
            path: path.clone(),
            written: None,
            since: stamp,
            marked: stamp,
        });
        for (names, role, since) in found {
            if let Some(kept) = keep(Some((role, since)), used) {
                if kept < stamp {
                    out.entries.push(Dated {
                        path: path.clone(),
                        written: Some(names),
                        since: kept,
                        marked: stamp,
                    });
                }
            }
        }
    }
    out.entries
        .sort_by(|a, b| (&a.path, &a.written).cmp(&(&b.path, &b.written)));
    out
}

/// The paths a change of scope from `old` to `new` takes out of Full (6.1's purge): each
/// exclusion of `new` and each root of `old` that `old` follows Full and `new` does not.
pub fn purge_paths(old: &UnitScope, new: &UnitScope) -> Vec<Vec<String>> {
    let (before, after) = (Marks::of(old), Marks::of(new));
    let mut paths: BTreeSet<Vec<String>> = new.excluded.paths().into_iter().collect();
    paths.extend(before.roots.keys().cloned());
    paths
        .into_iter()
        .filter(|path| {
            before.used(path) == Some(Role::Full)
                && (after.used(path) != Some(Role::Full) || before.lost_written(path, &after))
        })
        .collect()
}

/// Whether `scope` follows `path` Full by its marks alone: a purge entry there goes (6.1).
pub fn opens(scope: &UnitScope, path: &[String]) -> bool {
    Marks::of(scope).used(path) == Some(Role::Full)
}
