//! The reference model (design 11.1): units of plain trees, the scope, today's walk rules over
//! them, and today's search over what they admit.
//!
//! It shares no code with the index beyond this crate: no base, no change list, no liveness,
//! no anchors, no path order. `entries()` applies today's rules as `catalog.rs` and the
//! `ignore` crate apply them (`walker_of`, `Ignore::matched_ignore`), `answers()` judges and
//! orders as `Catalog::search_at` does, the path built as a string. `model_equals_today`
//! (flashrail-core's `tests/model_today.rs`) holds both equal to today's catalog on trees
//! written to disk.
//!
//! Three rules are the file index's, not today's catalog's, because today's catalog has no
//! way to meet them and the design states them: a folder with a recall bit (a cloud
//! placeholder) is a row that is never entered; a folder with a reparse bit is a row that is
//! not a folder and is never entered (today's walk yields a junction that way); a refused
//! folder is a row with nothing below it (today's walk yields it and cannot read it).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;

use super::names::{same_name, Name};
use crate::filters::{operators_at, operators_zoned};
use crate::matcher::{
    ext_word_preferred, key, matches, matches_file, path_tail, word_starts, MatchClass,
};
use crate::rules::{self, Env, Reader};
use crate::scope::{folded, Folded, Skips, SYSTEM};

pub type UnitId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    File,
    Folder,
}

/// One entry of a unit's tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub name: Name,
    pub kind: Kind,
    /// Kibibytes rounded up; 0 for a folder.
    pub kib: u32,
    /// Last written, in seconds. A folder's moves on every add, remove and rename inside it.
    pub time: u32,
    pub hidden: bool,
    /// A cloud placeholder: a row, never entered.
    pub recall: bool,
    /// A name surrogate (a junction or a link): a row that is not a folder, never entered.
    pub reparse: bool,
    /// A folder whose listing is refused: a row with nothing below it.
    pub refused: bool,
    pub case_sensitive: bool,
    /// A folder's key: new at every create, kept by a rename.
    pub key: u64,
    /// A file's link group: files with the same nonzero group are one file under two names.
    pub link: u64,
    /// A file's bytes, kept for the files the rules read.
    pub content: Vec<u8>,
    pub children: Vec<Node>,
    /// The children by name, once there are more than [`INDEXED`] of them.
    pub names: NameIndex,
}

/// How many children a folder holds before its lookups go through a [`NameIndex`].
pub const INDEXED: usize = 256;

/// A wide folder's children by name: built at the first lookup past [`INDEXED`] children, kept
/// current by [`Node::push_child`] and dropped by [`Node::remove_child`], so a lookup is one
/// hash probe and an operation that adds 65,536 entries to one folder stays linear. It is a
/// cache, never compared, cloned or printed. It is built again whenever the number of children
/// is not the one it was built for, which catches a push made straight onto `children`; a change
/// that keeps the number (a rename in place) must go through `remove_child` and `push_child`, as
/// every change [`Model::apply`] makes does.
#[derive(Default)]
pub struct NameIndex(std::cell::RefCell<Option<Names>>);

struct Names {
    len: usize,
    exact: HashMap<Vec<u16>, usize>,
    upcased: HashMap<Vec<u16>, usize>,
}

impl NameIndex {
    /// The first child with `name`: as written, or by the upcase table when `upcased`.
    fn find(&self, children: &[Node], name: &Name, upcased: bool) -> Option<usize> {
        let mut held = self.0.borrow_mut();
        if held
            .as_ref()
            .is_none_or(|names| names.len != children.len())
        {
            let mut names = Names {
                len: 0,
                exact: HashMap::with_capacity(children.len()),
                upcased: HashMap::with_capacity(children.len()),
            };
            for child in children {
                names.add(&child.name);
            }
            *held = Some(names);
        }
        let names = held.as_ref().expect("built");
        if upcased {
            names.upcased.get(&name.upcased()).copied()
        } else {
            names.exact.get(name.units()).copied()
        }
    }

    /// A child named `name` was added at position `at`.
    fn pushed(&self, at: usize, name: &Name) {
        let mut held = self.0.borrow_mut();
        match held.as_mut() {
            Some(names) if names.len == at => names.add(name),
            _ => *held = None,
        }
    }

    fn clear(&self) {
        *self.0.borrow_mut() = None;
    }
}

impl Names {
    fn add(&mut self, name: &Name) {
        self.exact.entry(name.units().to_vec()).or_insert(self.len);
        self.upcased.entry(name.upcased()).or_insert(self.len);
        self.len += 1;
    }
}

impl Clone for NameIndex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for NameIndex {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for NameIndex {}

impl std::fmt::Debug for NameIndex {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("..")
    }
}

impl Node {
    pub fn file(name: Name, kib: u32, time: u32) -> Self {
        Self {
            name,
            kind: Kind::File,
            kib,
            time,
            hidden: false,
            recall: false,
            reparse: false,
            refused: false,
            case_sensitive: false,
            key: 0,
            link: 0,
            content: Vec::new(),
            children: Vec::new(),
            names: NameIndex::default(),
        }
    }

    pub fn folder(name: Name, key: u64, time: u32) -> Self {
        Self {
            kind: Kind::Folder,
            key,
            ..Self::file(name, 0, time)
        }
    }

    /// The child named `name` as this folder compares names: exactly in a case-sensitive
    /// folder, by the upcase table otherwise.
    pub fn child(&self, name: &Name) -> Option<usize> {
        if self.children.len() > INDEXED {
            return self.names.find(&self.children, name, !self.case_sensitive);
        }
        self.children.iter().position(|child| {
            if self.case_sensitive {
                child.name == *name
            } else {
                same_name(&child.name, name)
            }
        })
    }

    /// The child with exactly this name.
    pub fn exact(&self, name: &Name) -> Option<usize> {
        if self.children.len() > INDEXED {
            return self.names.find(&self.children, name, false);
        }
        self.children.iter().position(|child| child.name == *name)
    }

    /// Adds a child last, keeping the name index current.
    pub fn push_child(&mut self, child: Node) {
        self.names.pushed(self.children.len(), &child.name);
        self.children.push(child);
    }

    /// Removes the child at `index`; the name index is built again at the next lookup.
    pub fn remove_child(&mut self, index: usize) -> Node {
        self.names.clear();
        self.children.remove(index)
    }

    /// Whether the walk enters it: a folder that is not a link.
    pub fn walked_as_folder(&self) -> bool {
        self.kind == Kind::Folder && !self.reparse
    }

    pub fn count(&self) -> usize {
        1 + self.children.iter().map(Node::count).sum::<usize>()
    }
}

/// How a unit tells the index about changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Journal,
    Watch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    pub id: UnitId,
    /// Where the unit's root is, as a path: `C:` for a volume, a folder for a fixture. No
    /// trailing separator.
    pub mount: String,
    pub source: Source,
    pub present: bool,
    /// FAT local-to-UTC bias in seconds (0 for NTFS and exFAT; SECTION-F13B 6.7).
    pub time_bias: i32,
    pub root: Node,
}

/// What the system folders do: today's catalog drops them where a root begins; the file
/// index admits them and ranks them after everything else (design 5.3, 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemRule {
    Drop,
    Demote,
}

/// What the file sources cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    /// The named roots, as written.
    pub roots: Vec<String>,
    /// The excluded folders, already expanded.
    pub excluded: Vec<String>,
    /// `NOISE` at its version.
    pub noise: Vec<String>,
    /// The person's switches over what is skipped (D332).
    pub skips: Skips,
    pub noise_version: u32,
    pub defaults_version: u32,
    pub system: SystemRule,
    /// Where the global rules are found, in the model's own paths.
    pub env: Env,
    /// The folder the global excludes file is read relative to (today: the process's current
    /// folder). Only anchored global patterns read it.
    pub cwd: PathBuf,
    /// Today's bucket rule: a name is judged only when one of its words starts with the
    /// query's first letter or digit (`catalog::key`, `word_starts`).
    pub bucket: bool,
}

impl Scope {
    pub fn today(roots: Vec<String>, excluded: Vec<String>, env: Env, cwd: PathBuf) -> Self {
        Self {
            roots,
            excluded,
            noise: crate::scope::NOISE
                .iter()
                .map(|name| name.to_string())
                .collect(),
            skips: Skips::default(),
            noise_version: 1,
            defaults_version: 1,
            system: SystemRule::Drop,
            env,
            cwd,
            bucket: true,
        }
    }
}

/// One admitted entry, as an answer reports it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Row {
    pub unit: UnitId,
    pub path: String,
    pub is_dir: bool,
    pub kib: u32,
    pub time: u32,
    pub demoted: bool,
}

impl Row {
    pub fn name(&self) -> &str {
        self.path.rsplit(['\\', '/']).next().unwrap_or(&self.path)
    }
}

/// The disk and the scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub units: Vec<Unit>,
    pub scope: Scope,
    /// The key the next folder created takes: one counter, started above every key the trees
    /// held when the model was made, so no key is ever used twice and a folder found by key is
    /// never a deleted one's successor.
    pub next_key: u64,
}

/// A path inside a unit: the names from its root.
pub type Rel = Vec<Name>;

/// Which entry a row is, across versions: a folder by its key (`(key, [])`), a file by its
/// folder's key and its exact name. Files have no identity but their name in their folder
/// (design 3.2), so a file renamed is another entry.
pub type Ident = (u64, Vec<u16>);

/// Joins a Windows path component with `\`, matching Windows `Path::join` on every host OS.
fn win_join(base: &Path, name: &str) -> PathBuf {
    let s = base.to_string_lossy();
    let mut out = String::with_capacity(s.len() + 1 + name.len());
    out.push_str(&s);
    if !out.ends_with('\\') && !out.ends_with('/') {
        out.push('\\');
    }
    out.push_str(name);
    PathBuf::from(out)
}

/// Normalizes Windows `\` separators to `/` for `ignore::gitignore` on non-Windows hosts.
#[cfg(windows)]
fn ignore_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    std::borrow::Cow::Borrowed(path)
}

#[cfg(not(windows))]
fn ignore_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    let s = path.to_string_lossy();
    if s.contains('\\') {
        std::borrow::Cow::Owned(PathBuf::from(s.replace('\\', "/")))
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

impl Model {
    pub fn new(units: Vec<Unit>, scope: Scope) -> Self {
        let mut model = Self {
            units,
            scope,
            next_key: 0,
        };
        model.next_key = model.highest_key() + 1;
        model
    }

    fn highest_key(&self) -> u64 {
        fn most(node: &Node) -> u64 {
            node.children
                .iter()
                .map(most)
                .max()
                .unwrap_or(0)
                .max(node.key)
        }
        self.units
            .iter()
            .map(|unit| most(&unit.root))
            .max()
            .unwrap_or(0)
    }

    pub fn unit(&self, id: UnitId) -> Option<&Unit> {
        self.units.iter().find(|unit| unit.id == id)
    }

    pub fn unit_mut(&mut self, id: UnitId) -> Option<&mut Unit> {
        self.units.iter_mut().find(|unit| unit.id == id)
    }

    /// The node at `rel` in unit `id`, by exact names.
    pub fn node(&self, id: UnitId, rel: &[Name]) -> Option<&Node> {
        let mut at = &self.unit(id)?.root;
        for name in rel {
            at = &at.children[at.exact(name)?];
        }
        Some(at)
    }

    pub fn node_mut(&mut self, id: UnitId, rel: &[Name]) -> Option<&mut Node> {
        let mut at = &mut self.unit_mut(id)?.root;
        for name in rel {
            let index = at.exact(name)?;
            at = &mut at.children[index];
        }
        Some(at)
    }

    /// The unit and the path inside it that a written path names, resolving each name as its
    /// folder compares names.
    pub fn locate(&self, path: &Path) -> Option<(UnitId, Rel)> {
        let text = path.to_str()?.replace('/', "\\");
        let parts: Vec<&str> = text.split('\\').filter(|part| !part.is_empty()).collect();
        let mut best: Option<(&Unit, usize)> = None;
        for unit in &self.units {
            let mount: Vec<&str> = unit
                .mount
                .split(['\\', '/'])
                .filter(|part| !part.is_empty())
                .collect();
            if mount.len() <= parts.len()
                && mount
                    .iter()
                    .zip(&parts)
                    .all(|(one, two)| folded(one) == folded(two))
                && best.is_none_or(|(_, deepest)| mount.len() > deepest)
            {
                best = Some((unit, mount.len()));
            }
        }
        let (unit, skip) = best?;
        // `.` and `..` as the OS resolves them (a worktree's `commondir` is `../..`).
        let mut resolved: Vec<&str> = Vec::new();
        for part in &parts[skip..] {
            match *part {
                "." => {}
                ".." => {
                    resolved.pop()?;
                }
                name => resolved.push(name),
            }
        }
        let mut rel = Vec::new();
        let mut at = &unit.root;
        for part in &resolved {
            let index = at.child(&Name::new(part))?;
            at = &at.children[index];
            rel.push(at.name.clone());
        }
        Some((unit.id, rel))
    }

    /// The written path of `rel` in unit `id`.
    pub fn path_of(&self, id: UnitId, rel: &[Name]) -> Option<String> {
        let unit = self.unit(id)?;
        let mut path = format!("{}\\", unit.mount);
        for name in rel {
            if !path.ends_with('\\') {
                path.push('\\');
            }
            path.push_str(&name.to_str()?);
        }
        Some(path.trim_end_matches('\\').to_string())
    }

    /// The path of `rel`, spelled even where a name is not valid Unicode
    /// ([`Name::spelled`]): equal to [`Model::path_of`] wherever that has one.
    pub fn spelled_path(&self, id: UnitId, rel: &[Name]) -> Option<String> {
        let unit = self.unit(id)?;
        let mut path = format!("{}\\", unit.mount);
        for name in rel {
            if !path.ends_with('\\') {
                path.push('\\');
            }
            path.push_str(&name.spelled());
        }
        Some(path.trim_end_matches('\\').to_string())
    }

    // -------------------------------------------------------------- what is admitted

    /// Every entry the scope admits, by today's rules, each once, sorted.
    pub fn entries(&self) -> Vec<Row> {
        let mut out = Vec::new();
        self.entries_where(|_| true, &mut |row, _, _| out.push(row));
        out.sort();
        out
    }

    /// The entries of the given units alone: the rows a change inside them can have changed.
    pub fn entries_of(&self, units: &BTreeSet<UnitId>) -> Vec<Row> {
        let mut out = Vec::new();
        self.entries_where(|unit| units.contains(&unit), &mut |row, _, _| out.push(row));
        out.sort();
        out
    }

    /// [`Model::entries`] with which entry each row is.
    pub fn entries_keyed(&self) -> Vec<(Row, Ident)> {
        self.keyed_where(|_| true)
    }

    /// [`Model::entries_of`] with which entry each row is.
    pub fn entries_keyed_of(&self, units: &BTreeSet<UnitId>) -> Vec<(Row, Ident)> {
        self.keyed_where(|unit| units.contains(&unit))
    }

    fn keyed_where(&self, wanted: impl Fn(UnitId) -> bool) -> Vec<(Row, Ident)> {
        let mut out = Vec::new();
        self.entries_where(wanted, &mut |row, folder, child| {
            let ident = if child.kind == Kind::Folder {
                (child.key, Vec::new())
            } else {
                (folder.key, child.name.units().to_vec())
            };
            out.push((row, ident));
        });
        out.sort();
        out
    }

    /// Hands `out` every admitted entry once, with its folder and its own node.
    fn entries_where(
        &self,
        wanted: impl Fn(UnitId) -> bool,
        out: &mut dyn FnMut(Row, &Node, &Node),
    ) {
        let mut cache = Matchers::default();
        let global = self.global_matcher(&mut cache);
        let left_out = Folded::new(
            &self
                .scope
                .roots
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>(),
            &self
                .scope
                .excluded
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>(),
        );
        let mut seen = BTreeSet::new();
        for root in &self.scope.roots {
            let Some((id, rel)) = self.locate(Path::new(root)) else {
                continue;
            };
            let unit = self.unit(id).expect("located");
            if !unit.present || !wanted(id) {
                continue;
            }
            // The folders above the root, from the unit's root down: the walk reads them as
            // absolute parents, by their canonical paths.
            let mut nodes: Vec<(&Node, PathBuf)> = Vec::new();
            let mut at = &unit.root;
            let mut canon = PathBuf::from(format!("{}\\", unit.mount));
            nodes.push((at, canon.clone()));
            let mut ok = true;
            for name in &rel {
                let (Some(index), Some(text)) = (at.exact(name), name.to_str()) else {
                    ok = false;
                    break;
                };
                at = &at.children[index];
                canon = win_join(&canon, &text);
                nodes.push((at, canon.clone()));
            }
            // A named root that is a link or a placeholder is never entered either (design
            // revision 6 3.8); today's walk would follow a root link, and no fixture holds one.
            if !ok || at.kind != Kind::Folder || at.refused || at.reparse || at.recall {
                continue;
            }
            let mut chain: Vec<DirRules> = nodes[..nodes.len() - 1]
                .iter()
                .map(|(node, path)| self.dir_rules(node, path, true, &mut cache))
                .collect();
            // The root itself is never a result; the walk starts at it as written.
            let start = PathBuf::from(root);
            chain.push(self.dir_rules(at, &start, false, &mut cache));
            let walk = Walk {
                model: self,
                unit: id,
                global: &global,
                left_out: &left_out,
            };
            let place = Place {
                written: start.clone(),
                canon,
            };
            walk.below(
                at,
                &place,
                1,
                false,
                &mut chain,
                &mut cache,
                &mut |row, folder, child| {
                    if seen.insert((row.unit, row.path.clone())) {
                        out(row, folder, child);
                    }
                },
            );
        }
    }

    /// Every entry of every unit as a row, whatever the scope admits: what a listing of its
    /// folder reports, for the busy window's "any version of its children" (11.4).
    pub fn all_rows(&self) -> Vec<Row> {
        fn visit(node: &Node, unit: UnitId, time_bias: i32, path: &Path, out: &mut Vec<Row>) {
            for child in &node.children {
                let Some(name) = child.name.to_str() else {
                    continue;
                };
                let at = win_join(path, &name);
                let is_dir = child.walked_as_folder();
                if let Some(text) = at.to_str() {
                    let time = (i64::from(child.time) + i64::from(time_bias))
                        .clamp(0, i64::from(u32::MAX)) as u32;
                    out.push(Row {
                        unit,
                        path: text.to_string(),
                        is_dir,
                        kib: if child.kind == Kind::File && !child.reparse {
                            child.kib
                        } else {
                            0
                        },
                        time,
                        demoted: false,
                    });
                }
                visit(child, unit, time_bias, &at, out);
            }
        }
        let mut out = Vec::new();
        for unit in &self.units {
            visit(
                &unit.root,
                unit.id,
                unit.time_bias,
                &PathBuf::from(format!("{}\\", unit.mount)),
                &mut out,
            );
        }
        out
    }

    fn global_matcher(&self, cache: &mut Matchers) -> Gitignore {
        let reader = ModelReader { model: self };
        match rules::global(&self.scope.env, &reader).excludes {
            Some(path) => match reader.read(&path) {
                Some(bytes) if reader.kind(&path) == Some(rules::Kind::File) => {
                    cache.get(&self.scope.cwd, &bytes)
                }
                _ => Gitignore::empty(),
            },
            None => Gitignore::empty(),
        }
    }

    fn dir_rules(
        &self,
        node: &Node,
        path: &Path,
        absolute: bool,
        cache: &mut Matchers,
    ) -> DirRules {
        // One pass over the children for the four names the walk reads in every folder, each
        // compared as the folder compares names. Only names that start with a dot can be one.
        let (mut ignore, mut gitignore, mut git, mut jj) = (None, None, None, None);
        for child in &node.children {
            let units = child.name.units();
            if units.first() != Some(&0x2E) || !matches!(units.len(), 3 | 4 | 7 | 10) {
                continue;
            }
            for (want, slot) in [
                (".ignore", &mut ignore),
                (".gitignore", &mut gitignore),
                (".git", &mut git),
                (".jj", &mut jj),
            ] {
                let target = Name::new(want);
                let found = if node.case_sensitive {
                    child.name == target
                } else {
                    same_name(&child.name, &target)
                };
                if found && slot.is_none() {
                    *slot = Some(child);
                }
            }
        }
        fn rule_file(child: Option<&Node>) -> Option<&Node> {
            child.filter(|child| child.kind == Kind::File)
        }
        let ignore = rule_file(ignore).map(|child| cache.get(path, &child.content));
        let gitignore = rule_file(gitignore).map(|child| cache.get(path, &child.content));
        let has_git = git.is_some() || jj.is_some();
        let exclude = if git.is_some() {
            let reader = ModelReader { model: self };
            rules::exclude_chain(path, &reader)
                .last()
                .filter(|last| last.ends_with("info/exclude") || last.ends_with("info\\exclude"))
                .and_then(|last| {
                    (reader.kind(last) == Some(rules::Kind::File))
                        .then(|| reader.read(last))
                        .flatten()
                })
                .map(|bytes| cache.get(path, &bytes))
        } else {
            None
        };
        DirRules {
            ignore,
            gitignore,
            exclude,
            has_git,
            absolute,
        }
    }

    // -------------------------------------------------------------- what answers

    /// What `query` answers, best first, at most `limit`, under the D309 (b) file matcher,
    /// operators and ranking with `now` as the clock (UTC offset 0) and `only_in` as
    /// `files.onlyIn`.
    pub fn answers(&self, query: &str, limit: usize, only_in: &[String], now: u32) -> Vec<Row> {
        answer_file(
            &self.entries(),
            query,
            limit,
            only_in,
            now,
            0,
            self.scope.bucket,
        )
    }
}

// ------------------------------------------------------------------ changing it

/// One of the person's switches over what is skipped (D332).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Skip {
    /// "Follow .gitignore and .ignore rules".
    Rules,
    /// "Skip common junk folders": the names in `NOISE`.
    Junk,
    /// "Skip hidden files and folders": the hidden attribute and dot names.
    Hidden,
}

impl Skip {
    pub const ALL: [Skip; 3] = [Skip::Rules, Skip::Junk, Skip::Hidden];

    /// Its switch in `skips`.
    pub fn of(self, skips: &mut Skips) -> &mut bool {
        match self {
            Skip::Rules => &mut skips.rules,
            Skip::Junk => &mut skips.junk,
            Skip::Hidden => &mut skips.hidden,
        }
    }

    /// Whether it is on in `skips`.
    pub fn on(self, mut skips: Skips) -> bool {
        *self.of(&mut skips)
    }
}

/// One change to the disk or the scope, the vocabulary every operation of the generator is
/// written in. Paths are exact names from the unit's root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A new file or folder; a folder takes a new key.
    Create {
        unit: UnitId,
        parent: Rel,
        name: Name,
        kind: Kind,
        kib: u32,
        hidden: bool,
        content: Vec<u8>,
    },
    /// A second name for an existing file, in another folder or the same.
    Link {
        unit: UnitId,
        from: Rel,
        parent: Rel,
        name: Name,
    },
    /// A file's data rewritten in place: new size and time, through any of its names.
    Write {
        unit: UnitId,
        path: Rel,
        kib: u32,
    },
    /// A file's write time moved and nothing else.
    Touch {
        unit: UnitId,
        path: Rel,
    },
    /// A file's bytes replaced (the files the rules read).
    Content {
        unit: UnitId,
        path: Rel,
        content: Vec<u8>,
    },
    /// A rename or a move inside one unit; a file already at the target is replaced, as a
    /// save by rename does.
    Rename {
        unit: UnitId,
        from: Rel,
        parent: Rel,
        name: Name,
    },
    /// A file or a whole subtree removed.
    Delete {
        unit: UnitId,
        path: Rel,
    },
    Hidden {
        unit: UnitId,
        path: Rel,
        on: bool,
    },
    Recall {
        unit: UnitId,
        path: Rel,
        on: bool,
    },
    Reparse {
        unit: UnitId,
        path: Rel,
        on: bool,
    },
    Refused {
        unit: UnitId,
        path: Rel,
        on: bool,
    },
    /// A folder's case-sensitive flag; clearing it is refused while it holds a case pair.
    CaseSensitive {
        unit: UnitId,
        path: Rel,
        on: bool,
    },
    /// A unit gone or back.
    Present {
        unit: UnitId,
        on: bool,
    },
    AddRoot(String),
    RemoveRoot(String),
    AddExclusion(String),
    RemoveExclusion(String),
    AddNoise(String),
    RemoveNoise(String),
    /// The default exclusions' version moves.
    DefaultsBump,
    /// A switch over what is skipped set on or off (D332).
    Skip { which: Skip, on: bool },
}

/// Why an action could not be applied; the disk is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub &'static str);

impl Model {
    /// A new folder key: above every key the trees held when the model was made, and never one
    /// handed out before.
    fn take_key(&mut self) -> u64 {
        if self.next_key == 0 {
            self.next_key = self.highest_key() + 1;
        }
        let key = self.next_key;
        self.next_key += 1;
        key
    }

    fn next_link(&self) -> u64 {
        fn most(node: &Node) -> u64 {
            node.children
                .iter()
                .map(most)
                .max()
                .unwrap_or(0)
                .max(node.link)
        }
        self.units
            .iter()
            .map(|unit| most(&unit.root))
            .max()
            .unwrap_or(0)
            + 1
    }

    /// Applies one action at time `at`, or refuses it and changes nothing.
    pub fn apply(&mut self, action: &Action, at: u32) -> Result<(), Refused> {
        match action {
            Action::Create {
                unit,
                parent,
                name,
                kind,
                kib,
                hidden,
                content,
            } => {
                if self.folder(*unit, parent)?.child(name).is_some() {
                    return Err(Refused("the name is taken"));
                }
                let key = if *kind == Kind::Folder {
                    self.take_key()
                } else {
                    0
                };
                let folder = self.folder_mut(*unit, parent)?;
                let mut node = match kind {
                    Kind::File => Node::file(name.clone(), *kib, at),
                    Kind::Folder => Node::folder(name.clone(), key, at),
                };
                node.hidden = *hidden;
                node.content = content.clone();
                folder.push_child(node);
                // A write through a junction modifies its target, not the junction (D331).
                if !folder.reparse {
                    folder.time = at;
                }
            }
            Action::Link {
                unit,
                from,
                parent,
                name,
            } => {
                let source = self
                    .node(*unit, from)
                    .ok_or(Refused("no such file"))?
                    .clone();
                if source.kind != Kind::File {
                    return Err(Refused("a folder has no second name"));
                }
                let link = if source.link != 0 {
                    source.link
                } else {
                    self.next_link()
                };
                self.node_mut(*unit, from).expect("found").link = link;
                let folder = self.folder_mut(*unit, parent)?;
                if folder.child(name).is_some() {
                    return Err(Refused("the name is taken"));
                }
                let mut node = source;
                node.name = name.clone();
                node.link = link;
                node.hidden = false;
                folder.push_child(node);
                // A write through a junction modifies its target, not the junction (D331).
                if !folder.reparse {
                    folder.time = at;
                }
            }
            Action::Write { unit, path, kib } => {
                let node = self.node(*unit, path).ok_or(Refused("no such file"))?;
                if node.kind != Kind::File {
                    return Err(Refused("not a file"));
                }
                let link = node.link;
                if link == 0 {
                    let node = self.node_mut(*unit, path).expect("found");
                    node.kib = *kib;
                    node.time = at;
                } else {
                    let unit = self.unit_mut(*unit).expect("found");
                    fn every(node: &mut Node, link: u64, kib: u32, at: u32) {
                        if node.link == link {
                            node.kib = kib;
                            node.time = at;
                        }
                        for child in &mut node.children {
                            every(child, link, kib, at);
                        }
                    }
                    every(&mut unit.root, link, *kib, at);
                }
            }
            Action::Touch { unit, path } => {
                let node = self.node_mut(*unit, path).ok_or(Refused("no such entry"))?;
                if node.kind != Kind::File {
                    return Err(Refused("not a file"));
                }
                node.time = at;
            }
            Action::Content {
                unit,
                path,
                content,
            } => {
                let node = self.node_mut(*unit, path).ok_or(Refused("no such file"))?;
                if node.kind != Kind::File {
                    return Err(Refused("not a file"));
                }
                node.content = content.clone();
                node.kib = (content.len() as u32).div_ceil(1024);
                node.time = at;
            }
            Action::Rename {
                unit,
                from,
                parent,
                name,
            } => {
                let (Some((last, above)), true) = (from.split_last(), !from.is_empty()) else {
                    return Err(Refused("the root cannot move"));
                };
                if parent.len() >= from.len() && parent[..from.len()] == from[..] {
                    return Err(Refused("a folder cannot move into itself"));
                }
                let moving = self.node(*unit, from).ok_or(Refused("no such entry"))?;
                let moving_kind = moving.kind;
                let target = self.folder(*unit, parent)?;
                let taken = target.child(name);
                let same_entry = above == &parent[..]
                    && taken.is_some_and(|index| target.children[index].name == *last);
                if let Some(index) = taken {
                    let there = &target.children[index];
                    if !same_entry && (there.kind != Kind::File || moving_kind != Kind::File) {
                        return Err(Refused("the target is taken"));
                    }
                }
                let source = self.folder_mut(*unit, above)?;
                let index = source.exact(last).expect("found");
                let mut node = source.remove_child(index);
                if !source.reparse {
                    source.time = at;
                }
                let target = self.folder_mut(*unit, parent).expect("checked");
                if !same_entry {
                    if let Some(index) = target.child(name) {
                        target.remove_child(index);
                    }
                }
                node.name = name.clone();
                target.push_child(node);
                if !target.reparse {
                    target.time = at;
                }
            }
            Action::Delete { unit, path } => {
                let Some((last, above)) = path.split_last() else {
                    return Err(Refused("the root cannot go"));
                };
                let folder = self.folder_mut(*unit, above)?;
                let index = folder.exact(last).ok_or(Refused("no such entry"))?;
                folder.remove_child(index);
                // A write through a junction modifies its target, not the junction (D331).
                if !folder.reparse {
                    folder.time = at;
                }
            }
            Action::Hidden { unit, path, on } => {
                self.node_mut(*unit, path)
                    .ok_or(Refused("no such entry"))?
                    .hidden = *on;
            }
            Action::Recall { unit, path, on } => {
                let node = self.node_mut(*unit, path).ok_or(Refused("no such entry"))?;
                if node.kind != Kind::Folder {
                    return Err(Refused("not a folder"));
                }
                node.recall = *on;
            }
            Action::Reparse { unit, path, on } => {
                if path.is_empty() {
                    return Err(Refused("the root"));
                }
                let node = self.node_mut(*unit, path).ok_or(Refused("no such entry"))?;
                if node.kind != Kind::Folder {
                    return Err(Refused("not a folder"));
                }
                node.reparse = *on;
            }
            Action::Refused { unit, path, on } => {
                let node = self.node_mut(*unit, path).ok_or(Refused("no such entry"))?;
                if node.kind != Kind::Folder {
                    return Err(Refused("not a folder"));
                }
                node.refused = *on;
            }
            Action::CaseSensitive { unit, path, on } => {
                let node = self.node_mut(*unit, path).ok_or(Refused("no such entry"))?;
                if node.kind != Kind::Folder {
                    return Err(Refused("not a folder"));
                }
                // Two names are one to a folder that is not case-sensitive when their upcased
                // units are equal: one pass over a set, however wide the folder.
                if !on {
                    let mut upcased = std::collections::HashSet::with_capacity(node.children.len());
                    if !node
                        .children
                        .iter()
                        .all(|child| upcased.insert(child.name.upcased()))
                    {
                        return Err(Refused("a case pair is in it"));
                    }
                }
                node.case_sensitive = *on;
            }
            Action::Present { unit, on } => {
                self.unit_mut(*unit).ok_or(Refused("no such unit"))?.present = *on;
            }
            Action::AddRoot(root) => {
                if self.scope.roots.contains(root) {
                    return Err(Refused("already a root"));
                }
                self.scope.roots.push(root.clone());
            }
            Action::RemoveRoot(root) => {
                let index = self
                    .scope
                    .roots
                    .iter()
                    .position(|one| one == root)
                    .ok_or(Refused("not a root"))?;
                self.scope.roots.remove(index);
            }
            Action::AddExclusion(folder) => {
                if self.scope.excluded.contains(folder) {
                    return Err(Refused("already excluded"));
                }
                self.scope.excluded.push(folder.clone());
            }
            Action::RemoveExclusion(folder) => {
                let index = self
                    .scope
                    .excluded
                    .iter()
                    .position(|one| one == folder)
                    .ok_or(Refused("not excluded"))?;
                self.scope.excluded.remove(index);
            }
            Action::AddNoise(name) => {
                if self.scope.noise.contains(name) {
                    return Err(Refused("already noise"));
                }
                self.scope.noise.push(name.clone());
                self.scope.noise_version += 1;
            }
            Action::RemoveNoise(name) => {
                let index = self
                    .scope
                    .noise
                    .iter()
                    .position(|one| one == name)
                    .ok_or(Refused("not noise"))?;
                self.scope.noise.remove(index);
                self.scope.noise_version += 1;
            }
            Action::DefaultsBump => self.scope.defaults_version += 1,
            Action::Skip { which, on } => {
                let switch = which.of(&mut self.scope.skips);
                if *switch == *on {
                    return Err(Refused("already so"));
                }
                *switch = *on;
            }
        }
        Ok(())
    }

    fn folder(&self, unit: UnitId, path: &[Name]) -> Result<&Node, Refused> {
        let node = self.node(unit, path).ok_or(Refused("no such folder"))?;
        if node.kind != Kind::Folder {
            return Err(Refused("not a folder"));
        }
        Ok(node)
    }

    fn folder_mut(&mut self, unit: UnitId, path: &[Name]) -> Result<&mut Node, Refused> {
        let node = self.node_mut(unit, path).ok_or(Refused("no such folder"))?;
        if node.kind != Kind::Folder {
            return Err(Refused("not a folder"));
        }
        Ok(node)
    }
}

/// Rows with each name's bucket letters and length worked out once, for many queries.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    pub rows: Vec<Row>,
    lengths: Vec<usize>,
    /// Each name's lowercase characters as `match_name` can meet them: the lowercase
    /// string's and each character's own first lowercase; ASCII as a mask, the rest listed.
    ascii: Vec<u128>,
    other: Vec<Vec<char>>,
    /// Each path as `in:` compares it (`settled`).
    settled: Vec<String>,
    /// The rows under each bucket letter (a letter that begins a word of the name).
    by_letter: HashMap<char, Vec<usize>>,
}

impl Prepared {
    pub fn new(rows: Vec<Row>) -> Self {
        let words: Vec<Vec<char>> = rows.iter().map(|row| word_starts(row.name())).collect();
        let mut by_letter: HashMap<char, Vec<usize>> = HashMap::new();
        for (at, starts) in words.iter().enumerate() {
            for &letter in starts {
                by_letter.entry(letter).or_default().push(at);
            }
        }
        let lengths = rows.iter().map(|row| row.name().chars().count()).collect();
        let settled_paths = rows.iter().map(|row| settled(&row.path)).collect();
        let mut ascii = Vec::with_capacity(rows.len());
        let mut other = Vec::with_capacity(rows.len());
        for row in &rows {
            let (mask, rest) = lowered(row.name());
            ascii.push(mask);
            other.push(rest);
        }
        Self {
            rows,
            lengths,
            ascii,
            other,
            settled: settled_paths,
            by_letter,
        }
    }
}

fn lowered(name: &str) -> (u128, Vec<char>) {
    let mut mask = 0u128;
    let mut rest = Vec::new();
    let mut put = |c: char| {
        if c.is_ascii() {
            mask |= 1u128 << (c as u32);
        } else if !rest.contains(&c) {
            rest.push(c);
        }
    };
    for c in name.to_lowercase().chars() {
        put(c);
    }
    for c in name.chars() {
        put(c.to_lowercase().next().unwrap_or(c));
    }
    (mask, rest)
}

/// Legacy `Catalog::search_at` parity entrypoint (used by `flashrail-core/tests/reference_today.rs`
/// until card F1.6 retires `Catalog`).
pub fn answer(
    rows: &[Row],
    query: &str,
    limit: usize,
    only_in: &[String],
    now: u32,
    bucket: bool,
) -> Vec<Row> {
    answer_legacy_prepared(
        &Prepared::new(rows.to_vec()),
        query,
        limit,
        only_in,
        now,
        bucket,
    )
}

fn answer_legacy_prepared(
    prepared: &Prepared,
    query: &str,
    limit: usize,
    only_in: &[String],
    now: u32,
    bucket: bool,
) -> Vec<Row> {
    let (asked, filters) = operators_at(query, now);
    let query = asked.trim();
    let filtering = !filters.asked_for_nothing();
    if query.is_empty() && !filtering {
        return Vec::new();
    }
    let inside: Vec<String> = only_in
        .iter()
        .map(|folder| folder.trim())
        .filter(|folder| !folder.is_empty())
        .map(|folder| {
            let mut settled = settled(folder);
            settled.push('\\');
            settled
        })
        .collect();
    let letter = if query.is_empty() { None } else { key(query) };
    let needle: Vec<char> = query.to_lowercase().chars().collect();
    let mut needle_ascii = 0u128;
    let mut needle_other = Vec::new();
    for &c in &needle {
        if matches!(c, '-' | '.' | '\'' | '\u{2019}') {
            continue;
        }
        if c.is_ascii() {
            needle_ascii |= 1u128 << (c as u32);
        } else {
            needle_other.push(c);
        }
    }
    let mut scored: Vec<((Option<MatchClass>, bool, usize), &Row)> = Vec::new();
    // With the bucket rule, only the rows under the query's letter are judged at all.
    let all: Vec<usize>;
    let judged: &[usize] = match (bucket, letter) {
        (true, Some(letter)) => prepared.by_letter.get(&letter).map_or(&[], Vec::as_slice),
        _ => {
            all = (0..prepared.rows.len()).collect();
            &all
        }
    };
    for &at in judged {
        let row = &prepared.rows[at];
        let name = row.name();
        if filtering && !filters.allows(row.is_dir, row.kib, row.time, name) {
            continue;
        }
        if !inside.is_empty() {
            let path = &prepared.settled[at];
            if !inside
                .iter()
                .any(|folder| path.starts_with(folder.as_str()))
            {
                continue;
            }
        }
        if needle.is_empty() {
            let rank = match filters.content() {
                Some(_) => (u32::MAX - row.time) as usize,
                None => prepared.lengths[at],
            };
            scored.push(((None, row.demoted, rank), row));
            continue;
        }
        // Every class of `match_name` needs each needle character outside the joining marks
        // among the name's lowercase characters (`match_parity` reads the same rule), so a
        // name without one is no match and is not judged.
        if needle_ascii & !prepared.ascii[at] != 0
            || needle_other.iter().any(|c| !prepared.other[at].contains(c))
        {
            continue;
        }
        if let Some(class) = matches(&needle, name) {
            scored.push(((Some(class), row.demoted, prepared.lengths[at]), row));
        }
    }
    if limit == 0 {
        return Vec::new();
    }
    // Today's way: the `limit`-th by rank and everything tied with it, then the path string.
    let order = |a: &((Option<MatchClass>, bool, usize), &Row),
                 b: &((Option<MatchClass>, bool, usize), &Row)| {
        a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path))
    };
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit - 1, order);
        scored.truncate(limit);
    }
    scored.sort_by(order);
    scored.into_iter().map(|(_, row)| row.clone()).collect()
}

/// What `query` answers among `rows` under the D309 (b) file matcher, operators and ranking.
pub fn answer_file(
    rows: &[Row],
    query: &str,
    limit: usize,
    only_in: &[String],
    now: u32,
    offset_secs: i32,
    bucket: bool,
) -> Vec<Row> {
    answer_prepared(
        &Prepared::new(rows.to_vec()),
        query,
        limit,
        only_in,
        now,
        offset_secs,
        bucket,
    )
}

/// D309 (b) reference model over prepared rows (the oracle for `flashrail-index`).
pub fn answer_prepared(
    prepared: &Prepared,
    query: &str,
    limit: usize,
    only_in: &[String],
    now: u32,
    offset_secs: i32,
    bucket: bool,
) -> Vec<Row> {
    let (asked, filters) = operators_zoned(query, now, offset_secs);
    let query = asked.trim();
    let filtering = !filters.asked_for_nothing();
    if query.is_empty() && !filtering {
        return Vec::new();
    }
    if limit == 0 {
        return Vec::new();
    }
    let inside: Vec<String> = only_in
        .iter()
        .map(|folder| folder.trim())
        .filter(|folder| !folder.is_empty())
        .map(|folder| {
            let mut settled = settled(folder);
            settled.push('\\');
            settled
        })
        .collect();
    let words: Vec<&str> = query.split_whitespace().collect();
    let single_word = words.len() == 1;
    let letter = if single_word { key(words[0]) } else { None };
    let mut needle_ascii = 0u128;
    let mut needle_other = Vec::new();
    if single_word {
        for c in words[0].to_lowercase().chars() {
            if matches!(c, '-' | '.' | '\'' | '\u{2019}') {
                continue;
            }
            if c.is_ascii() {
                needle_ascii |= 1u128 << (c as u32);
            } else {
                needle_other.push(c);
            }
        }
    }
    // When every word has a bucket key, at least one word must match `name`, so `name` must start
    // a word with one of those keys.
    let multi_letters: Vec<char> = if words.len() >= 2 && bucket {
        let keys: Vec<char> = words.iter().filter_map(|w| key(w)).collect();
        if keys.len() == words.len() {
            keys
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    // With the bucket rule, only the rows under the query's letter are judged at all.
    let all: Vec<usize>;
    let judged: &[usize] = match (bucket, letter) {
        (true, Some(letter)) => prepared.by_letter.get(&letter).map_or(&[], Vec::as_slice),
        _ => {
            all = (0..prepared.rows.len()).collect();
            &all
        }
    };

    let mut scored: Vec<((Option<MatchClass>, bool, bool, usize), &Row)> = Vec::new();
    for &at in judged {
        let row = &prepared.rows[at];
        let name = row.name();
        let settled_path = &prepared.settled[at];
        if filtering && !filters.allows_file(row.is_dir, row.kib, row.time, name, settled_path) {
            continue;
        }
        if !inside.is_empty()
            && !inside
                .iter()
                .any(|folder| settled_path.starts_with(folder.as_str()))
        {
            continue;
        }
        if words.is_empty() {
            let rank = if filters.sorts_newest_first() {
                (u32::MAX - row.time) as usize
            } else {
                prepared.lengths[at]
            };
            scored.push(((None, row.demoted, false, rank), row));
            continue;
        }
        if single_word {
            // Every class of `match_name` needs each needle character outside the joining marks
            // among the name's lowercase characters (`match_parity` reads the same rule), so a
            // name without one is no match and is not judged.
            if needle_ascii & !prepared.ascii[at] != 0
                || needle_other.iter().any(|c| !prepared.other[at].contains(c))
            {
                continue;
            }
        } else if !multi_letters.is_empty() {
            let starts = word_starts(name);
            if !multi_letters.iter().any(|l| starts.contains(l)) {
                continue;
            }
        }
        let tail = if single_word {
            Vec::new()
        } else {
            path_tail(&row.path)
        };
        if let Some(class) = matches_file(query, name, &tail) {
            let ext_miss = !ext_word_preferred(class, row.is_dir, name, &words);
            scored.push(((Some(class), row.demoted, ext_miss, prepared.lengths[at]), row));
        }
    }
    let order = |a: &((Option<MatchClass>, bool, bool, usize), &Row),
                 b: &((Option<MatchClass>, bool, bool, usize), &Row)| {
        a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path))
    };
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit - 1, order);
        scored.truncate(limit);
    }
    scored.sort_by(order);
    scored.into_iter().map(|(_, row)| row.clone()).collect()
}

/// Today's `catalog::settled`.
pub fn settled(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

// ------------------------------------------------------------------ today's walk

/// One folder's rule matchers, as `ignore`'s `IgnoreInner` holds them.
struct DirRules {
    ignore: Option<Gitignore>,
    gitignore: Option<Gitignore>,
    exclude: Option<Gitignore>,
    has_git: bool,
    /// A folder above the root: matched against the entry's canonical path.
    absolute: bool,
}

/// Where an entry is: as the walk spells it (the root as written, then names) and as the
/// folders above the root are matched against it (the unit's own spelling).
struct Place {
    written: PathBuf,
    canon: PathBuf,
}

thread_local! {
    /// Every matcher this thread built, by folder path and bytes: the same rule file is judged
    /// again at every derivation, and building a matcher compiles a glob set.
    static BUILT: std::cell::RefCell<HashMap<(PathBuf, Vec<u8>), Gitignore>> = std::cell::RefCell::new(HashMap::new());
}

/// Matchers built once per folder path and bytes, since building one compiles a glob set.
#[derive(Default)]
struct Matchers;

impl Matchers {
    fn get(&mut self, root: &Path, bytes: &[u8]) -> Gitignore {
        BUILT.with(|built| {
            let mut built = built.borrow_mut();
            // A bound, so a long run of changing rule files cannot grow it without end.
            if built.len() > 4096 {
                built.clear();
            }
            built
                .entry((root.to_path_buf(), bytes.to_vec()))
                .or_insert_with(|| {
                    let root_norm = ignore_path(root);
                    let mut builder = GitignoreBuilder::new(root_norm.as_ref());
                    // As `GitignoreBuilder::add` reads a file: `BufRead::lines`, a BOM taken off
                    // the first line, a line that is not UTF-8 ending the read.
                    let mut first = true;
                    for raw in bytes.split(|&b| b == b'\n') {
                        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
                        let Ok(line) = std::str::from_utf8(raw) else {
                            break;
                        };
                        let line = if first {
                            line.trim_start_matches('\u{feff}')
                        } else {
                            line
                        };
                        first = false;
                        let _ = builder.add_line(None, line);
                    }
                    // `lines` yields nothing after a final newline.
                    builder.build().unwrap_or_else(|_| Gitignore::empty())
                })
                .clone()
        })
    }
}

struct Walk<'a> {
    model: &'a Model,
    unit: UnitId,
    global: &'a Gitignore,
    left_out: &'a Folded,
}

impl Walk<'_> {
    /// `ignore`'s `matched_ignore` over the chain of folders, nearest last.
    fn matched(&self, chain: &[DirRules], place: &Place, is_dir: bool) -> Match<()> {
        let any_git = chain.iter().any(|dir| dir.has_git);
        let (mut m_ignore, mut m_gi, mut m_ex) = (Match::None, Match::None, Match::None);
        let mut saw_git = false;
        let canon_norm = ignore_path(&place.canon);
        let written_norm = ignore_path(&place.written);
        for dir in chain.iter().rev() {
            let path: &Path = if dir.absolute {
                canon_norm.as_ref()
            } else {
                written_norm.as_ref()
            };
            if m_ignore.is_none() {
                if let Some(matcher) = &dir.ignore {
                    m_ignore = matcher.matched(path, is_dir).map(|_| ());
                }
            }
            if any_git && !saw_git && m_gi.is_none() {
                if let Some(matcher) = &dir.gitignore {
                    m_gi = matcher.matched(path, is_dir).map(|_| ());
                }
            }
            if any_git && !saw_git && m_ex.is_none() {
                if let Some(matcher) = &dir.exclude {
                    m_ex = matcher.matched(path, is_dir).map(|_| ());
                }
            }
            saw_git = saw_git || dir.has_git;
        }
        let m_global = if any_git {
            self.global.matched(written_norm.as_ref(), is_dir).map(|_| ())
        } else {
            Match::None
        };
        m_ignore.or(m_gi).or(m_ex).or(m_global)
    }

    #[allow(clippy::too_many_arguments)]
    fn below(
        &self,
        folder: &Node,
        place: &Place,
        depth: usize,
        demoted: bool,
        chain: &mut Vec<DirRules>,
        cache: &mut Matchers,
        out: &mut impl FnMut(Row, &Node, &Node),
    ) {
        let scope = &self.model.scope;
        for child in &folder.children {
            let Some(name) = child.name.to_str() else {
                continue;
            };
            let here = Place {
                written: win_join(&place.written, &name),
                canon: win_join(&place.canon, &name),
            };
            let at = &here.written;
            let is_dir = child.walked_as_folder();
            // Each kind is a switch over what is skipped (D332): off, walked as any other entry.
            let verdict = if scope.skips.rules {
                self.matched(chain, &here, is_dir)
            } else {
                Match::None
            };
            if verdict.is_ignore() {
                continue;
            }
            if scope.skips.hidden && verdict.is_none() && (child.hidden || name.starts_with('.')) {
                continue;
            }
            if scope.skips.junk && scope.noise.iter().any(|noise| *noise == name) {
                continue;
            }
            if is_dir && self.left_out.excludes(at) {
                continue;
            }
            let mut demoted = demoted;
            if depth == 1 && SYSTEM.contains(&name.as_str()) {
                match scope.system {
                    SystemRule::Drop => continue,
                    SystemRule::Demote => demoted = true,
                }
            }
            let Some(text) = at.to_str() else {
                continue;
            };
            let time_bias = self.model.unit(self.unit).map_or(0, |u| u.time_bias);
            let time = (i64::from(child.time) + i64::from(time_bias))
                .clamp(0, i64::from(u32::MAX)) as u32;
            out(
                Row {
                    unit: self.unit,
                    path: text.to_string(),
                    is_dir,
                    kib: if child.kind == Kind::File && !child.reparse {
                        child.kib
                    } else {
                        0
                    },
                    time,
                    demoted,
                },
                folder,
                child,
            );
            if is_dir && !child.recall && !child.refused {
                chain.push(self.model.dir_rules(child, at, false, cache));
                self.below(child, &here, depth + 1, demoted, chain, cache, out);
                chain.pop();
            }
        }
    }
}

/// The rules' reader over the model's own trees: a path resolves by each folder's own name
/// comparison, as the OS resolves `dir.join(".gitignore")`.
pub struct ModelReader<'a> {
    pub model: &'a Model,
}

impl Reader for ModelReader<'_> {
    fn kind(&self, path: &Path) -> Option<rules::Kind> {
        let (id, rel) = self.model.locate(path)?;
        let node = self.model.node(id, &rel)?;
        if !self.model.unit(id)?.present {
            return None;
        }
        Some(match node.kind {
            Kind::File => rules::Kind::File,
            Kind::Folder => rules::Kind::Folder,
        })
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        let (id, rel) = self.model.locate(path)?;
        let node = self.model.node(id, &rel)?;
        (node.kind == Kind::File && self.model.unit(id)?.present).then(|| node.content.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `SystemRule::Demote` the system folders and everything below them are admitted and
    /// rank after every other row of the same match class (design 3.3's (demoted, length,
    /// prank)), however short their names; with `Drop` they are not admitted at all.
    #[test]
    fn system_rows_rank_after_every_other_row_of_their_class() {
        let t = 1_790_000_000;
        let folder = |name: &str, key: u64, children: Vec<Node>| {
            let mut node = Node::folder(Name::new(name), key, t);
            node.children = children;
            node
        };
        let file = |name: &str| Node::file(Name::new(name), 1, t);
        let root = folder(
            "",
            1,
            vec![
                folder("Windows", 2, vec![file("note.md"), file("notes.txt")]),
                folder(
                    "Program Files",
                    3,
                    vec![folder("App", 4, vec![file("note.txt")])],
                ),
                folder("Users", 5, vec![file("notes.txt"), file("notes.log")]),
                file("notebook.txt"),
            ],
        );
        let units = vec![Unit {
            id: 0,
            mount: "C:".into(),
            source: Source::Journal,
            present: true,
            time_bias: 0,
            root,
        }];
        let mut scope = Scope::today(
            vec!["C:\\".into()],
            Vec::new(),
            Env::default(),
            PathBuf::from("C:\\"),
        );
        scope.system = SystemRule::Demote;
        let model = Model::new(units, scope);
        let order: Vec<(String, bool)> = model
            .answers("note", 200, &[], t)
            .into_iter()
            .map(|row| (row.path, row.demoted))
            .collect();
        let want = [
            ("C:\\Users\\notes.log", false),
            ("C:\\Users\\notes.txt", false),
            ("C:\\notebook.txt", false),
            ("C:\\Windows\\note.md", true),
            ("C:\\Program Files\\App\\note.txt", true),
            ("C:\\Windows\\notes.txt", true),
        ];
        let want: Vec<(String, bool)> = want
            .iter()
            .map(|(path, demoted)| (path.to_string(), *demoted))
            .collect();
        assert_eq!(order, want);

        let mut dropped = model.clone();
        dropped.scope.system = SystemRule::Drop;
        let paths: Vec<String> = dropped
            .answers("note", 200, &[], t)
            .into_iter()
            .map(|row| row.path)
            .collect();
        assert_eq!(
            paths,
            [
                "C:\\Users\\notes.log",
                "C:\\Users\\notes.txt",
                "C:\\notebook.txt"
            ]
        );
    }

    #[test]
    fn type_only_queries_sort_newest_first() {
        let rows = vec![
            Row {
                unit: 0,
                path: r"C:\Users\old.gif".into(),
                is_dir: false,
                kib: 10,
                time: 1_000,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Users\very_long_recent_animation.gif".into(),
                is_dir: false,
                kib: 10,
                time: 2_000,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Windows\newer_system.gif".into(),
                is_dir: false,
                kib: 10,
                time: 3_000,
                demoted: true,
            },
        ];

        let expected = vec![
            r"C:\Users\very_long_recent_animation.gif".to_string(),
            r"C:\Users\old.gif".to_string(),
            r"C:\Windows\newer_system.gif".to_string(),
        ];

        for query in [".gif", "*.gif", "ext:gif", "kind:image", "kind:photos"] {
            let got: Vec<String> = answer_file(&rows, query, 20, &[], 5_000, 0, true)
                .into_iter()
                .map(|row| row.path)
                .collect();
            assert_eq!(got, expected, "{query:?}");
        }
    }

    #[test]
    fn word_matching_extension_prefers_real_file_of_that_ext() {
        let rows = vec![
            Row {
                unit: 0,
                path: r"C:\Users\gif".into(),
                is_dir: true,
                kib: 0,
                time: 100,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Users\gif_notes.txt".into(),
                is_dir: false,
                kib: 1,
                time: 100,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Users\funny_cat_animation.gif".into(),
                is_dir: false,
                kib: 1,
                time: 100,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Windows\a.gif".into(),
                is_dir: false,
                kib: 1,
                time: 100,
                demoted: true,
            },
            // D314: one- and two-letter words also prefer matching extensions.
            Row {
                unit: 0,
                path: r"C:\Users\hi.txt".into(),
                is_dir: false,
                kib: 1,
                time: 100,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Users\platform_config.h".into(),
                is_dir: false,
                kib: 1,
                time: 100,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Users\py_doc.txt".into(),
                is_dir: false,
                kib: 1,
                time: 100,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Users\automation_script.py".into(),
                is_dir: false,
                kib: 1,
                time: 100,
                demoted: false,
            },
        ];

        let gif_order: Vec<String> = answer_file(&rows, "gif", 20, &[], 500, 0, true)
            .into_iter()
            .map(|row| row.path)
            .collect();
        assert_eq!(
            gif_order,
            vec![
                r"C:\Users\gif",
                r"C:\Users\funny_cat_animation.gif",
                r"C:\Users\gif_notes.txt",
                r"C:\Windows\a.gif",
            ]
        );

        let h_order: Vec<String> = answer_file(&rows, "h", 20, &[], 500, 0, true)
            .into_iter()
            .map(|row| row.path)
            .collect();
        assert_eq!(
            h_order,
            vec![r"C:\Users\platform_config.h", r"C:\Users\hi.txt"]
        );

        let py_order: Vec<String> = answer_file(&rows, "py", 20, &[], 500, 0, true)
            .into_iter()
            .map(|row| row.path)
            .collect();
        assert_eq!(
            py_order,
            vec![r"C:\Users\automation_script.py", r"C:\Users\py_doc.txt"]
        );
    }

    #[test]
    fn calendar_date_answers_in_local_offset() {
        let base_utc = 1_787_356_800u32; // 2026-08-22 00:00:00 UTC
        let rows = vec![
            Row {
                unit: 0,
                path: r"C:\Users\early.txt".into(),
                is_dir: false,
                kib: 1,
                time: base_utc + 7 * 3_600, // 2026-08-22 07:00 UTC (Aug 21 23:00 UTC-8)
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Users\late.txt".into(),
                is_dir: false,
                kib: 1,
                time: base_utc + 25 * 3_600, // 2026-08-23 01:00 UTC (Aug 22 17:00 UTC-8)
                demoted: false,
            },
        ];

        let local: Vec<String> =
            answer_file(&rows, "date:2026-08-22", 20, &[], base_utc + 86_400, -28_800, true)
                .into_iter()
                .map(|row| row.path)
                .collect();
        assert_eq!(local, vec![r"C:\Users\late.txt"]);

        let utc: Vec<String> =
            answer_file(&rows, "date:2026-08-22", 20, &[], base_utc + 86_400, 0, true)
                .into_iter()
                .map(|row| row.path)
                .collect();
        assert_eq!(utc, vec![r"C:\Users\early.txt"]);
    }
}
