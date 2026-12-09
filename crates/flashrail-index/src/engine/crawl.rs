//! The crawl (SECTION-SCOPE 3.2, 4.2's follower row): what a deep or compare listing lists, in
//! chunks, and what each listing hands the batch.
//!
//! - **One judge per listing.** The batch judges every listing by its chain and cuts a Way
//!   folder's. The crawl applies the follower's own filters and never the scope: an excluded
//!   folder's entry is handed like any other. `scope::step` decides only what is listed next (a
//!   Full or Way child) and which filtered folder is kept as a `Chain` (one that is, or leads to,
//!   a named root).
//! - **The filters are the model's walk**, as `ignore` 0.4.33 reads the rule files: `.ignore`
//!   everywhere; `.gitignore` and a repository's exclude up to the nearest folder holding `.git`
//!   or `.jj`, and only inside a repository; the global excludes inside any repository; then the
//!   hidden and dot names unless a rule admits them; then `NOISE` by exact name. A rule-named
//!   child they drop is kept as a `Rule` entry. Each of the three is a person's switch, on by
//!   default (`Filters.skips`, D332): with the rules off no rule file is read, and a kind
//!   switched off is kept as any other entry. The noise names are the junk names by default
//!   (`junk_names`: `NOISE` but `.git`, which the hidden switch alone decides).
//! - **Chunks** end at `Bounds.chunk_folders` listings or `Bounds.chunk_ms` after the first, by
//!   `EngineIo::clock_now_ms`; a wake's own targets are always listed whole. A chunk is one
//!   batch: `CrawlState::apply` once it lands, `rollback` when it does not.
//! - **The probe**: a folder on a named root's way that lists nothing opens the next name by
//!   path.
//! - **Repositories met**: each read of a folder's rule files tells the follower
//!   (`RuleCache::take_met`) what a `.git` there gave (what its exclude was read through, and its
//!   bytes) or that it holds none, so the follower follows the inputs no listing sees and lets go
//!   of a repository whose `.git` went.
//!
//! Nothing here writes: the follower hands a chunk's listings to `Index::batch`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use flashrail_match::rules::{self, Env, Reader};
use flashrail_match::scope::{folded, junk_names, Skips};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;

use super::index::{guarded, Bounds, Index, Listed};
use super::records::{self, Entry, Header, Kind};
use super::scope::{start, step, Context, Role, StoredScope};
use super::tree::same_name;
use crate::platform::{
    Child, ChildKind, EngineIo, Lister, Listing, Outcome, Point, Probed, Storage, StoreError,
    Target, UnitId,
};

/// The follower's filters besides the rule files: the junk names as the core holds them now
/// (`junk_names`, `NOISE` but `.git`, by default), and the person's switches over what is
/// skipped (D332). The names' version is the scope's (`Scope.noise_version`); a change of the
/// names or of a switch crawls each unit whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filters {
    /// The noise names, each compared exactly, as the walk compares them.
    pub noise: Vec<String>,
    /// Which kinds are skipped; with `rules` off no rule file is read.
    pub skips: Skips,
}

impl Default for Filters {
    fn default() -> Self {
        Filters {
            noise: junk_names(),
            skips: Skips::default(),
        }
    }
}

// ------------------------------------------------------------------ the rule files

/// Joins a Windows path component with `\`, avoiding mixed separators on non-Windows hosts.
fn win_join(folder: &Path, name: &str) -> PathBuf {
    let s = folder.to_string_lossy();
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

/// A rule file's matcher rooted at `root`, as `GitignoreBuilder::add` reads a file: line by line,
/// a BOM taken off the first, a line that is not UTF-8 ending the read.
fn matcher(root: &Path, bytes: &[u8]) -> Gitignore {
    let root_norm = ignore_path(root);
    let mut builder = GitignoreBuilder::new(root_norm.as_ref());
    let mut first = true;
    for raw in bytes.split(|&byte| byte == b'\n') {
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
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// One folder's rule files as the walk reads them in a folder it enters (the model's `DirRules`):
/// the path it was read at, the bytes of its `.ignore`, its `.gitignore` and a repository's
/// exclude, and whether it holds `.git` or `.jj`. What a rule cache keeps at rest; the matchers are
/// built from it on use (`Built`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    path: PathBuf,
    ignore: Option<Vec<u8>>,
    gitignore: Option<Vec<u8>>,
    exclude: Option<Vec<u8>>,
    has_git: bool,
    /// The paths its exclude is read through (`rules::exclude_chain`), empty where it holds no
    /// `.git`: what the follower learns a repository by.
    chain: Vec<PathBuf>,
}

impl Rules {
    /// A folder's rules from their bytes; `None` for a folder that holds none.
    fn of(
        path: PathBuf,
        ignore: Option<Vec<u8>>,
        gitignore: Option<Vec<u8>>,
        exclude: Option<Vec<u8>>,
        has_git: bool,
        chain: Vec<PathBuf>,
    ) -> Option<Arc<Rules>> {
        if ignore.is_none() && gitignore.is_none() && exclude.is_none() && !has_git {
            return None;
        }
        Some(Arc::new(Rules {
            path,
            ignore,
            gitignore,
            exclude,
            has_git,
            chain,
        }))
    }

    /// The folder's path, mount first, as it was read there.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The paths its exclude is read through; empty where it holds no `.git`.
    pub fn chain(&self) -> &[PathBuf] {
        &self.chain
    }

    /// Its exclude's bytes, when it has one.
    pub fn exclude(&self) -> Option<&[u8]> {
        self.exclude.as_deref()
    }
}

/// A folder's matchers, built from its `Rules` rooted at the path it is met at now, mount first:
/// what a chain holds while a unit's queues run. A rule cache drops them at `settle`.
#[derive(Clone, Debug)]
pub struct Built {
    /// The rules it was built from, and the path it is rooted at.
    from: Arc<Rules>,
    path: PathBuf,
    ignore: Option<Gitignore>,
    gitignore: Option<Gitignore>,
    exclude: Option<Gitignore>,
    has_git: bool,
}

impl Built {
    fn of(rules: &Arc<Rules>, path: &Path) -> Arc<Built> {
        let build = |bytes: &Option<Vec<u8>>| bytes.as_ref().map(|bytes| matcher(path, bytes));
        Arc::new(Built {
            from: rules.clone(),
            path: path.to_path_buf(),
            ignore: build(&rules.ignore),
            gitignore: build(&rules.gitignore),
            exclude: build(&rules.exclude),
            has_git: rules.has_git,
        })
    }
}

/// What the rule files say of an entry at `path` (`ignore`'s `matched_ignore` over the folders
/// above it that hold any, nearest last): `.ignore` wherever it is; a `.gitignore` and a
/// repository's exclude only up to the nearest folder holding `.git` or `.jj`, and only inside a
/// repository; the global excludes inside any repository.
fn verdict(chain: &[Arc<Built>], global: &Gitignore, path: &Path, is_dir: bool) -> Match<()> {
    let path_norm = ignore_path(path);
    let path = path_norm.as_ref();
    let any_git = chain.iter().any(|dir| dir.has_git);
    let (mut m_ignore, mut m_gi, mut m_ex) = (Match::None, Match::None, Match::None);
    let mut saw_git = false;
    for dir in chain.iter().rev() {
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
        global.matched(path, is_dir).map(|_| ())
    } else {
        Match::None
    };
    m_ignore.or(m_gi).or(m_ex).or(m_global)
}

/// Whether the follower's filters drop the entry `name` of the folder at `folder`, in the walk's
/// order: a rule says ignore; or no rule speaks and it is hidden or its name starts with a dot; or
/// its name is noise. A chain that holds no folder's rules says nothing, and with the rules off
/// `take` hands none. The hidden and noise kinds go only while their switch is on (D332).
fn filtered(
    chain: &[Arc<Built>],
    global: &Gitignore,
    filters: &Filters,
    folder: &Path,
    name: &str,
    is_dir: bool,
    hidden: bool,
) -> bool {
    let verdict = if chain.is_empty() {
        Match::None
    } else {
        verdict(chain, global, &win_join(folder, name), is_dir)
    };
    if verdict.is_ignore() {
        return true;
    }
    if filters.skips.hidden && verdict.is_none() && (hidden || name.starts_with('.')) {
        return true;
    }
    filters.skips.junk && filters.noise.iter().any(|noise| noise == name)
}

/// Which of the names the walk reads in every folder `name` is, as its folder compares names: only
/// a name of 3, 4, 7 or 10 units that starts with a dot can be one.
fn rule_name(name: &[u16], case: bool) -> Option<&'static str> {
    if name.first() != Some(&0x2E) || !matches!(name.len(), 3 | 4 | 7 | 10) {
        return None;
    }
    let text = String::from_utf16(name).ok()?;
    rules::RULE_NAMES.iter().copied().find(|want| {
        if case {
            text == *want
        } else {
            folded(&text) == folded(want)
        }
    })
}

/// The rule files' reader over a platform's lister: a path, mount first, in the deepest unit whose
/// mount starts it, `.` and `..` as the OS resolves them (the model's `locate`), each name as its
/// folder compares names.
pub struct OnDisk<'a, P: Lister> {
    lister: RefCell<&'a mut P>,
    mounts: &'a [(UnitId, String)],
}

impl<'a, P: Lister> OnDisk<'a, P> {
    pub fn new(lister: &'a mut P, mounts: &'a [(UnitId, String)]) -> Self {
        OnDisk {
            lister: RefCell::new(lister),
            mounts,
        }
    }

    /// The unit, the folder and the name a path names; `None` outside every unit, or at a unit's
    /// root or above it.
    pub fn locate(&self, path: &Path) -> Option<(UnitId, Vec<Vec<u16>>, Vec<u16>)> {
        let text = path.to_str()?.replace('/', "\\");
        let parts: Vec<&str> = text.split('\\').filter(|part| !part.is_empty()).collect();
        let mut best: Option<(UnitId, usize)> = None;
        for (unit, mount) in self.mounts {
            let mount: Vec<&str> = mount
                .split(['\\', '/'])
                .filter(|part| !part.is_empty())
                .collect();
            if mount.is_empty() {
                continue;
            }
            if mount.len() <= parts.len()
                && mount
                    .iter()
                    .zip(&parts)
                    .all(|(one, two)| folded(one) == folded(two))
                && best.is_none_or(|(_, deepest)| mount.len() > deepest)
            {
                best = Some((*unit, mount.len()));
            }
        }
        let (unit, skip) = best?;
        let mut names: Vec<Vec<u16>> = Vec::new();
        for part in &parts[skip..] {
            match *part {
                "." => {}
                ".." => {
                    names.pop()?;
                }
                name => names.push(name.encode_utf16().collect()),
            }
        }
        let last = names.pop()?;
        Some((unit, names, last))
    }
}

impl<P: Lister> Reader for OnDisk<'_, P> {
    fn kind(&self, path: &Path) -> Option<rules::Kind> {
        let (unit, folder, name) = self.locate(path)?;
        let folder = Target::Path(folder);
        let mut guard = self.lister.borrow_mut();
        let lister: &mut P = &mut **guard;
        if lister.read(unit, &folder, &name).is_some() {
            return Some(rules::Kind::File);
        }
        match lister.probe(unit, &folder, &name) {
            Probed::Gone(_) => None,
            _ => Some(rules::Kind::Folder),
        }
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        let (unit, folder, name) = self.locate(path)?;
        let mut guard = self.lister.borrow_mut();
        let lister: &mut P = &mut **guard;
        lister.read(unit, &Target::Path(folder), &name)
    }
}

/// What the global excludes are built from (the model's `global_matcher`): the configs
/// `rules::global` read and the file the first of them to name `core.excludesFile` names, else
/// `$XDG_CONFIG_HOME\git\ignore`; and that file's bytes when it is a file. Two equal reads build
/// the same excludes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalRead {
    pub inputs: rules::Global,
    pub bytes: Option<Vec<u8>>,
}

impl GlobalRead {
    pub fn of(env: &Env, reader: &impl Reader) -> Self {
        let inputs = rules::global(env, reader);
        let bytes = inputs.excludes.as_ref().and_then(|path| {
            reader
                .read(path)
                .filter(|_| reader.kind(path) == Some(rules::Kind::File))
        });
        GlobalRead { inputs, bytes }
    }

    /// The excludes rooted at `cwd`; empty when there is no file.
    pub fn rules(&self, cwd: &Path) -> Gitignore {
        match &self.bytes {
            Some(bytes) => matcher(cwd, bytes),
            None => Gitignore::empty(),
        }
    }
}

/// The global excludes as the walk reads them (the model's `global_matcher`), rooted at `cwd`;
/// empty when there is none or it is no file.
pub fn global_rules(env: &Env, cwd: &Path, reader: &impl Reader) -> Gitignore {
    GlobalRead::of(env, reader).rules(cwd)
}

/// A repository's exclude as the model reads it: the paths `rules::exclude_chain` names from
/// `folder`, and the last one's bytes when it is `info\exclude` and a file.
pub fn exclude_read(folder: &Path, reader: &impl Reader) -> (Vec<PathBuf>, Option<Vec<u8>>) {
    let chain = rules::exclude_chain(folder, reader);
    let bytes = chain
        .last()
        .filter(|last| last.ends_with("info/exclude") || last.ends_with("info\\exclude"))
        .filter(|last| reader.kind(last) == Some(rules::Kind::File))
        .and_then(|last| reader.read(last));
    (chain, bytes)
}

/// A repository's exclude read through the platform's lister: what it is read through, and its
/// bytes.
fn exclude_of<P: Lister>(
    io: &mut P,
    site: &Site<'_>,
    folder: &Path,
) -> (Vec<PathBuf>, Option<Vec<u8>>) {
    let reader = OnDisk::new(&mut *io, site.mounts);
    exclude_read(folder, &reader)
}

/// A listed folder's rule files: each read by name where its listing holds one, the exclude through
/// `rules::exclude_chain` where it holds `.git`. `None` when it holds none. Of two names one, the
/// first listed.
fn rules_listed<P: Lister>(
    io: &mut P,
    site: &Site<'_>,
    key: u64,
    path: &Path,
    children: &[Child],
    case: bool,
) -> Option<Arc<Rules>> {
    let mut found: HashMap<&'static str, &Child> = HashMap::new();
    for child in children {
        if let Some(name) = rule_name(&child.name, case) {
            found.entry(name).or_insert(child);
        }
    }
    if found.is_empty() {
        return None;
    }
    let folder = Target::Key(u128::from(key));
    let mut file = |name: &str| -> Option<Vec<u8>> {
        let child = found
            .get(name)
            .filter(|child| child.kind == ChildKind::File)?;
        io.read(site.unit, &folder, &child.name)
    };
    let ignore = file(".ignore");
    let gitignore = file(".gitignore");
    let has_git = found.contains_key(".git") || found.contains_key(".jj");
    let (chain, exclude) = if found.contains_key(".git") {
        exclude_of(io, site, path)
    } else {
        (Vec::new(), None)
    };
    Rules::of(path.to_path_buf(), ignore, gitignore, exclude, has_git, chain)
}

/// A folder's rule files read by name, its listing not at hand (the model reads every folder above
/// a walk's root so): `.ignore` and `.gitignore` when each is a file, `.git` and `.jj` when each is
/// there at all.
fn rules_read<P: Lister>(
    io: &mut P,
    site: &Site<'_>,
    folder: &Target,
    path: &Path,
) -> Option<Arc<Rules>> {
    let file = |io: &mut P, name: &str| -> Option<Vec<u8>> {
        let name: Vec<u16> = name.encode_utf16().collect();
        io.read(site.unit, folder, &name)
    };
    let there = |io: &mut P, name: &str| -> bool {
        let name: Vec<u16> = name.encode_utf16().collect();
        io.read(site.unit, folder, &name).is_some()
            || !matches!(io.probe(site.unit, folder, &name), Probed::Gone(_))
    };
    let ignore = file(io, ".ignore");
    let gitignore = file(io, ".gitignore");
    let git = there(io, ".git");
    let jj = there(io, ".jj");
    let (chain, exclude) = if git {
        exclude_of(io, site, path)
    } else {
        (Vec::new(), None)
    };
    Rules::of(path.to_path_buf(), ignore, gitignore, exclude, git || jj, chain)
}

/// The rule files of the folders a unit's crawl has met, by key, `None` for one that holds none,
/// and the global excludes. A cache, never a truth: a folder's entry is replaced at each of its
/// listings, and the `None`s go when it holds more than `RULES_HELD` entries and at `settle`. At
/// rest it holds each folder's `Rules` (its path, bytes and `.git` bit) and no matcher: matchers
/// are built on use and dropped at `settle`.
pub struct RuleCache {
    global: Arc<Gitignore>,
    /// The matchers built since the last `settle`, by key.
    built: HashMap<u64, Arc<Built>>,
    dirs: HashMap<u64, Option<Arc<Rules>>>,
    /// The folders whose rule files were read since the follower last took them (`take_met`),
    /// each with its `Rules` when they hold a repository's exclude chain, else `None`: a
    /// repository is met, or a folder is read with no `.git`.
    met: Vec<(u64, Option<Arc<Rules>>)>,
}

/// Entries past which a rule cache forgets the folders that hold no rule file (about 2.2 MB of
/// table at 65,537 entries).
pub const RULES_HELD: usize = 65_536;

/// Entries past which a rule cache at rest forgets the folders that hold no rule file (about
/// 140 KB of table at 4,096 entries).
pub const RULES_RESTING: usize = 4_096;

impl RuleCache {
    pub fn new(global: Gitignore) -> Self {
        RuleCache {
            global: Arc::new(global),
            built: HashMap::new(),
            dirs: HashMap::new(),
            met: Vec::new(),
        }
    }

    /// Maximum compiled rule-matcher DFAs kept in `built` at once; active DFS ancestors stay
    /// pinned in `Carried.chain`, so evicting `built` past this cap keeps private RAM bounded
    /// across volumes with hundreds of repositories (F1.7 S5a).
    const BUILT_CAP: usize = 64;

    /// A folder's matchers at `path`: the ones built since the last `settle` when built from the
    /// same rules at the same path, else built now and kept until it.
    fn matchers(&mut self, key: u64, rules: &Arc<Rules>, path: &Path) -> Arc<Built> {
        let held = self
            .built
            .get(&key)
            .filter(|built| built.path.as_path() == path && built.from == *rules);
        if let Some(built) = held {
            return built.clone();
        }
        let built = Built::of(rules, path);
        if self.built.len() >= Self::BUILT_CAP {
            self.built = HashMap::new();
        }
        self.built.insert(key, built.clone());
        built
    }

    /// Records a folder's rule files, snapshots its pre-chunk entry once into `undo` for
    /// transactional rollback, and tells the follower whether they hold a repository's.
    fn note(
        &mut self,
        key: u64,
        rules: Option<Arc<Rules>>,
        undo: &mut HashMap<u64, Option<Option<Arc<Rules>>>>,
    ) {
        undo.entry(key)
            .or_insert_with(|| self.dirs.get(&key).cloned());
        let repository = rules.as_ref().filter(|found| !found.chain.is_empty()).cloned();
        self.met.push((key, repository));
        self.dirs.insert(key, rules);
        if self.dirs.len() > RULES_HELD {
            self.dirs.retain(|_, rules| rules.is_some());
        }
    }

    /// Reverts every `dirs` entry modified during `outcome` back to its pre-chunk state and drops
    /// any compiled matchers for those keys, so a retried chunk (after `DiskFull`, a mid-chunk
    /// error, or a vanishing root) re-detects rule-file changes cleanly (V5 seed 1026).
    pub fn rollback(&mut self, outcome: &ChunkOutcome) {
        for (&key, prior) in &outcome.cache_undo {
            match prior {
                Some(was) => {
                    self.dirs.insert(key, was.clone());
                }
                None => {
                    self.dirs.remove(&key);
                }
            }
            self.built.remove(&key);
        }
        if self.met.len() > outcome.met_before {
            self.met.truncate(outcome.met_before);
        }
    }

    /// Forgets a folder's rule files: a file they were read from changed outside its listing.
    pub fn forget(&mut self, key: u64) {
        self.dirs.remove(&key);
        self.built.remove(&key);
    }

    /// Forgets the folders that hold none, and every matcher: the unit's queues went idle.
    pub fn settle(&mut self) {
        self.dirs.retain(|_, rules| rules.is_some());
        self.dirs.shrink_to_fit();
        self.built = HashMap::new();
    }

    /// Lets every matcher go and keeps each folder's entry, those that hold no rule file too, up
    /// to `RULES_RESTING` entries: the follower's unit is idle, and the next record's listing
    /// reads nothing by name for the folders above it (CHECK-DELTA-C5B B2).
    pub fn rest(&mut self) {
        self.built = HashMap::new();
        if self.dirs.len() > RULES_RESTING {
            self.dirs.retain(|_, rules| rules.is_some());
            self.dirs.shrink_to_fit();
        }
    }

    /// How many folders it holds an entry of.
    pub fn held(&self) -> usize {
        self.dirs.len()
    }

    /// The folders whose rule files it read since the last call, in the order read, each with its
    /// `Rules` when they hold a repository's exclude chain, else `None`.
    pub fn take_met(&mut self) -> Vec<(u64, Option<Arc<Rules>>)> {
        std::mem::take(&mut self.met)
    }

    /// How many folders' matchers it holds built.
    pub fn built(&self) -> usize {
        self.built.len()
    }
}

// ------------------------------------------------------------------ the queues

/// Folders in an order, each once (SECTION-SCOPE 3.2: a set beside the deque).
#[derive(Clone, Debug, Default)]
pub struct Queue {
    order: VecDeque<u64>,
    held: HashSet<u64>,
}

impl Queue {
    /// Queues a folder last; one queued already stays where it is.
    pub fn push(&mut self, key: u64) {
        if self.held.insert(key) {
            self.order.push_back(key);
        }
    }

    /// Queues a folder first; one queued already stays where it is.
    fn push_front(&mut self, key: u64) {
        if self.held.insert(key) {
            self.order.push_front(key);
        }
    }

    /// Takes the first folder; an empty queue keeps no room at rest.
    fn pop(&mut self) -> Option<u64> {
        let key = self.order.pop_front()?;
        self.held.remove(&key);
        if self.order.is_empty() {
            *self = Queue::default();
        }
        Some(key)
    }

    fn clear(&mut self) {
        self.order = VecDeque::new();
        self.held = HashSet::new();
    }

    pub fn contains(&self, key: u64) -> bool {
        self.held.contains(&key)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The folders, in their order.
    pub fn keys(&self) -> impl Iterator<Item = u64> + '_ {
        self.order.iter().copied()
    }

    /// Keeps the folders `keep` answers true of (3.4: one a publish leaves Shut goes).
    pub fn retain(&mut self, mut keep: impl FnMut(u64) -> bool) {
        self.order.retain(|key| keep(*key));
        self.held = self.order.iter().copied().collect();
    }
}

/// One unit's crawl queues.
#[derive(Clone, Debug, Default)]
pub struct CrawlState {
    /// Deep listings: owed folders, records that ask for a subtree, and what they find.
    pub deep: Queue,
    /// The whole unit's compare crawl (a gap, an overflow, a version change, a withdrawal).
    pub compare: Queue,
    /// Whether a compare crawl runs: set at its start, cleared once its queue empties.
    comparing: bool,
}

impl CrawlState {
    /// Queues a folder's deep listing.
    pub fn push_deep(&mut self, key: u64) {
        self.deep.push(key);
    }

    /// Starts a compare crawl of the whole unit from its root. It replaces the deep queue, whose
    /// folders it lists anyway: a deep listing ends here.
    pub fn start_compare(&mut self, root: u64) {
        self.deep.clear();
        self.compare.clear();
        self.compare.push(root);
        self.comparing = true;
    }

    /// Whether a deep listing runs: what `Index::set_deep` is told after every change of this
    /// state (D323).
    pub fn deep_running(&self) -> bool {
        !self.deep.is_empty()
    }

    pub fn comparing(&self) -> bool {
        self.comparing
    }

    /// Whether a compare crawl still runs once `outcome`'s batch lands: what that batch's `COMMIT`
    /// keeps as its crawl flag.
    pub fn comparing_after(&self, outcome: &ChunkOutcome) -> bool {
        let found = outcome
            .found
            .iter()
            .any(|(origin, _)| *origin == Origin::Compare);
        self.comparing && (found || !self.compare.is_empty())
    }

    /// Whether the deep queue holds a folder once `outcome`'s batch lands: what that batch's
    /// `COMMIT` keeps a rule change's deep listing by (D329).
    pub fn deep_after(&self, outcome: &ChunkOutcome) -> bool {
        let found = outcome
            .found
            .iter()
            .any(|(origin, _)| *origin != Origin::Compare);
        found || !self.deep.is_empty()
    }

    pub fn is_idle(&self) -> bool {
        self.deep.is_empty() && self.compare.is_empty()
    }

    /// Whether a folder waits in either queue (3.4's row 4).
    pub fn queued(&self, key: u64) -> bool {
        self.deep.contains(key) || self.compare.contains(key)
    }

    /// A chunk's batch landed: what it found and did not list goes first in its queue, in the
    /// order found. Answers whether the compare crawl ended with it.
    pub fn apply(&mut self, outcome: &ChunkOutcome) -> bool {
        for (origin, key) in outcome.found.iter().rev() {
            match origin {
                Origin::Compare => self.compare.push_front(*key),
                _ => self.deep.push_front(*key),
            }
        }
        let ended = self.comparing && self.compare.is_empty();
        if ended {
            self.comparing = false;
        }
        ended
    }

    /// A chunk's batch did not land: what it took goes back first, in its order. Nothing it found
    /// is kept: listing what it took again finds it again.
    pub fn rollback(&mut self, outcome: &ChunkOutcome) {
        for (origin, key) in outcome.popped.iter().rev() {
            match origin {
                Origin::Compare => self.compare.push_front(*key),
                _ => self.deep.push_front(*key),
            }
        }
    }
}

/// Where a listed folder came from: its children go where it came from, a wake's to the deep queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Wake,
    Deep,
    Compare,
}

/// What one chunk listed, applied after its batch lands (STORAGE-M3).
#[derive(Clone, Debug, Default)]
pub struct ChunkOutcome {
    /// One a listing, in the order listed, as the batch takes them.
    pub listings: Vec<Listed>,
    /// Folders that answered busy or failing, and whether their subtree is owed with them.
    pub busy: Vec<(u64, bool)>,
    /// Targets by path that answered busy or failing, and whether deep: a path-addressed unit's
    /// listing may report no key, so they are listed again by path.
    pub busy_paths: Vec<(Target, bool)>,
    /// Folders whose listing was refused.
    pub refused: Vec<u64>,
    /// Folders that listed (listed, refused or a placeholder), with whether deep.
    pub resolved: Vec<(u64, bool)>,
    /// Targets that answered gone: each one's parent is listed (5.1).
    pub gone: Vec<Target>,
    /// Whether a listing failed or was gone: the unit's root is checked before the batch (5.1).
    pub any_failed: bool,
    /// Folders listed with `origin == Origin::Wake && deep` (rule-file changes, deep pending
    /// retries, `CREATE`/`RENAME_NEW`, watch deep wakes), kept durable in `COMMIT.pending` until
    /// the unit's deep queue empties (D329, V5 seed 204).
    pub deep_roots: Vec<u64>,
    /// What the chunk took from the queues, for `rollback`.
    popped: Vec<(Origin, u64)>,
    /// Folders found and not listed, for `apply`.
    found: Vec<(Origin, u64)>,
    /// Folders a listing in this chunk dropped by the follower's filters and kept for no way, by
    /// key and by path: the chunk lists none of them (a folder a record made, `.git` or
    /// `node_modules`, is not crawled only to be dropped).
    skipped: HashSet<Target>,
    /// Pre-chunk `RuleCache::dirs` snapshot for each key first mutated during this chunk, plus
    /// `RuleCache::met.len()` at chunk start, for `RuleCache::rollback` (V5 seed 1026).
    cache_undo: HashMap<u64, Option<Option<Arc<Rules>>>>,
    met_before: usize,
}

/// The unit a chunk lists.
#[derive(Clone, Copy, Debug)]
pub struct Site<'a> {
    pub unit: UnitId,
    /// Its root folder's key.
    pub root: u64,
    /// Its mount as its rows begin (`C:`): the rule files' paths start with it.
    pub mount: &'a str,
    /// Every unit's mount: a worktree's exclude may lie in another unit.
    pub mounts: &'a [(UnitId, String)],
    /// Its chunks' `chunk_folders` and `chunk_ms`.
    pub bounds: Bounds,
}

/// What a folder's listing in this chunk handed its child: the parent's key, the child's name
/// there, the child's context, and the rules of every folder down to the parent.
struct Carried {
    parent: u64,
    name: Vec<u16>,
    context: Context,
    chain: Rc<Vec<Arc<Built>>>,
}

/// A folder to list in this chunk.
struct Item {
    target: Target,
    origin: Origin,
    deep: bool,
    carried: Option<Carried>,
}

impl Item {
    fn queued(key: u64, origin: Origin) -> Self {
        Item {
            target: Target::Key(u128::from(key)),
            origin,
            deep: true,
            carried: None,
        }
    }
}

// ------------------------------------------------------------------ a chunk

/// One chunk of `site.unit`'s listings (SECTION-SCOPE 3.2): every one of `wake` (the folders a
/// wake's records name, each deep or not), then depth first each listed folder's children, the
/// deep queue's and the compare queue's, until `Bounds.chunk_folders` listings or `chunk_ms` after
/// the first. A stamp is taken before each listing. A store that does not read puts back what the
/// chunk took before its error is returned.
pub fn step_chunk<P: EngineIo + Lister>(
    io: &mut P,
    index: &mut Index,
    site: &Site<'_>,
    crawl: &mut CrawlState,
    cache: &mut RuleCache,
    filters: &Filters,
    wake: Vec<(Target, bool)>,
) -> Result<ChunkOutcome, StoreError> {
    let mut out = ChunkOutcome {
        met_before: cache.met.len(),
        ..ChunkOutcome::default()
    };
    match chunk(io, index, site, crawl, cache, filters, wake, &mut out) {
        Ok(()) => Ok(out),
        Err(error) => {
            crawl.rollback(&out);
            cache.rollback(&out);
            Err(error)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn chunk<P: EngineIo + Lister>(
    io: &mut P,
    index: &mut Index,
    site: &Site<'_>,
    crawl: &mut CrawlState,
    cache: &mut RuleCache,
    filters: &Filters,
    wake: Vec<(Target, bool)>,
    out: &mut ChunkOutcome,
) -> Result<(), StoreError> {
    let Some(scope) = index.unit_scope(site.unit) else {
        return Ok(());
    };
    let mut wake: VecDeque<Item> = wake
        .into_iter()
        .map(|(target, deep)| Item {
            target,
            origin: Origin::Wake,
            deep,
            carried: None,
        })
        .collect();
    // A watch record that names a folder by an 8.3 alias is listed by the long name its parent's
    // listing in this chunk reports for it (design 5.2): its parent is asked first, by depth.
    // Each alias those listings report, by the parent's path, only while such a record is asked.
    // When that parent lists empty (a placeholder, link, or refused folder) on a named root's
    // way, no `Child::short` is reported, so its probed children are listed under the alias
    // wake's `deep` flag (D342, seed 788).
    let mut alias_parents: Vec<(Vec<Vec<u16>>, bool)> = Vec::new();
    for item in &wake {
        if let Target::Path(names) = &item.target {
            if let Some((last, above)) = names.split_last() {
                if last.contains(&u16::from(b'~')) {
                    if let Some((_, deep)) = alias_parents
                        .iter_mut()
                        .find(|(parent, _)| same_path_folded(parent, above))
                    {
                        *deep |= item.deep;
                    } else {
                        alias_parents.push((above.to_vec(), item.deep));
                    }
                }
            }
        }
    }
    let alias_asked = !alias_parents.is_empty();
    let mut aliases: Vec<(Vec<Vec<u16>>, Vec<u16>, Vec<u16>)> = Vec::new();
    let mut busy_parents: Vec<Vec<Vec<u16>>> = Vec::new();
    let mut stack: Vec<Item> = Vec::new();
    // Each folder listed in this chunk, whether deep, and the `rules_gen` it was judged under:
    // one listed deep under the current rules is not listed again, but any folder whose cached
    // rules change later in the same chunk bumps `rules_gen` so descendants listed earlier in the
    // chunk are judged again under the new rules (D342, seed 464).
    let mut listed: HashMap<u64, (bool, u64)> = HashMap::new();
    let mut rules_gen: u64 = 0;
    let mut first: Option<u64> = None;
    let mut count: u32 = 0;
    let workers = io.list_workers();
    loop {
        if wake.is_empty() && !alias_asked && workers > 1 && !stack.is_empty() {
            let elapsed = first.map(|at| io.clock_now_ms().saturating_sub(at));
            let spent = count >= site.bounds.chunk_folders
                || elapsed.is_some_and(|ms| ms >= site.bounds.chunk_ms);
            if spent {
                break;
            }
            let remaining = (site.bounds.chunk_folders - count) as usize;
            let batch_max = (workers * 16).min(remaining);
            let mut batch: Vec<Item> = Vec::with_capacity(batch_max);
            let mut batch_keys: HashSet<u64> = HashSet::new();
            while batch.len() < batch_max {
                let Some(item) = stack.pop() else {
                    break;
                };
                if out.skipped.contains(&item.target) {
                    continue;
                }
                if let Target::Key(key) = &item.target {
                    let key = *key as u64;
                    if listed
                        .get(&key)
                        .is_some_and(|&(was, gen)| gen == rules_gen && (was || !item.deep))
                    {
                        continue;
                    }
                    if !batch_keys.insert(key) {
                        stack.push(item);
                        break;
                    }
                }
                batch.push(item);
            }
            if batch.is_empty() {
                continue;
            }
            if first.is_none() {
                first = Some(io.clock_now_ms());
            }
            count += batch.len() as u32;
            let targets: Vec<Target> = batch.iter().map(|it| it.target.clone()).collect();
            let first_stamp = index.reserve_stamps(site.unit, batch.len() as u64);
            let listings = io.list_batch(site.unit, &targets);
            for (offset, (item, listing)) in batch.into_iter().zip(listings).enumerate() {
                if out.skipped.contains(&item.target) {
                    continue;
                }
                io.reach(Point::CrawlListingThenAppend);
                take(
                    io,
                    index,
                    site,
                    &scope,
                    cache,
                    filters,
                    &alias_parents,
                    item,
                    listing,
                    first_stamp + offset as u64,
                    &mut stack,
                    &mut listed,
                    &mut rules_gen,
                    out,
                )?;
            }
            continue;
        }
        let item = match wake.pop_front() {
            Some(item) => item,
            None => {
                let elapsed = first.map(|at| io.clock_now_ms().saturating_sub(at));
                let spent = count >= site.bounds.chunk_folders
                    || elapsed.is_some_and(|ms| ms >= site.bounds.chunk_ms);
                if spent {
                    break;
                }
                if let Some(item) = stack.pop() {
                    item
                } else if let Some(key) = crawl.deep.pop() {
                    out.popped.push((Origin::Deep, key));
                    Item::queued(key, Origin::Deep)
                } else if let Some(key) = crawl.compare.pop() {
                    out.popped.push((Origin::Compare, key));
                    Item::queued(key, Origin::Compare)
                } else {
                    break;
                }
            }
        };
        // A folder its parent's listing in this chunk dropped is not listed: the filters said so,
        // the same call that left it out of its parent's entries.
        if out.skipped.contains(&item.target) {
            continue;
        }
        if let Target::Key(key) = &item.target {
            let key = *key as u64;
            if listed
                .get(&key)
                .is_some_and(|&(was, gen)| gen == rules_gen && (was || !item.deep))
            {
                continue;
            }
        }
        if first.is_none() {
            first = Some(io.clock_now_ms());
        }
        let (item, did_expand) = expanded(&aliases, item);
        // When an alias's parent was `Busy` or `Failed` earlier in this chunk, its listing did not
        // populate `aliases`, so asking `io.list` for the unexpanded 8.3 alias would return `Gone`
        // and discard it forever. Defer the matched `Busy` parent (never a `Gone` case-sensitive
        // sibling) and the alias child to `out.busy_paths` until the parent frees (V5 seeds 2824
        // and 14).
        if !did_expand && !busy_parents.is_empty() {
            if let Target::Path(names) = &item.target {
                if let Some((last, above)) = names.split_last() {
                    let parent_gone = out
                        .gone
                        .iter()
                        .any(|t| matches!(t, Target::Path(p) if p.as_slice() == above));
                    let matched = if last.contains(&u16::from(b'~')) && !parent_gone {
                        busy_parents
                            .iter()
                            .find(|p| p.as_slice() == above)
                            .or_else(|| busy_parents.iter().find(|p| same_path_folded(p, above)))
                            .cloned()
                    } else {
                        None
                    };
                    if let Some(busy_parent) = matched {
                        out.any_failed = true;
                        let parent_target = Target::Path(busy_parent);
                        if !out.busy_paths.iter().any(|(t, _)| t == &parent_target) {
                            out.busy_paths.push((parent_target, false));
                        }
                        if !busy_parents.iter().any(|p| p == names) {
                            busy_parents.push(names.clone());
                        }
                        out.busy_paths.push((item.target, item.deep));
                        continue;
                    }
                }
            }
        }
        count += 1;
        let stamp = index.take_stamp(site.unit);
        let listing = io.list(site.unit, &item.target);
        if alias_asked {
            if matches!(listing.outcome, Outcome::Busy | Outcome::Failed(_)) {
                let path = if !listing.path.is_empty() {
                    Some(listing.path.clone())
                } else if let Target::Path(names) = &item.target {
                    Some(names.clone())
                } else if matches!(item.target, Target::Key(key) if key as u64 == site.root) {
                    Some(Vec::new())
                } else {
                    None
                };
                if let Some(path) = path {
                    if !busy_parents.iter().any(|p| p == &path) {
                        busy_parents.push(path);
                    }
                }
            }
            aliases.extend(listing.children.iter().filter_map(|child| {
                let short = child.short.as_ref()?;
                Some((listing.path.clone(), short.clone(), child.name.clone()))
            }));
        }
        io.reach(Point::CrawlListingThenAppend);
        take(
            io,
            index,
            site,
            &scope,
            cache,
            filters,
            &alias_parents,
            item,
            listing,
            stamp,
            &mut stack,
            &mut listed,
            &mut rules_gen,
            out,
        )?;
    }
    for item in stack.into_iter().rev() {
        if let Target::Key(key) = item.target {
            out.found.push((item.origin, key as u64));
        }
    }
    Ok(())
}

fn same_path_folded(one: &[Vec<u16>], two: &[Vec<u16>]) -> bool {
    one.len() == two.len()
        && one
            .iter()
            .zip(two)
            .all(|(a, b)| same_name(false, &records::wtf8(a), &records::wtf8(b)))
}

/// An item whose path ends in an alias a listing of its parent reported: the same item by the
/// long name (design 5.2), plus whether an alias expansion occurred. Names are compared folded,
/// as a watch spells them.
fn expanded(aliases: &[(Vec<Vec<u16>>, Vec<u16>, Vec<u16>)], item: Item) -> (Item, bool) {
    let Target::Path(names) = &item.target else {
        return (item, false);
    };
    let Some((last, above)) = names.split_last() else {
        return (item, false);
    };
    let found = aliases.iter().find(|(parent, short, _)| {
        same_name(false, &records::wtf8(short), &records::wtf8(last))
            && same_path_folded(parent, above)
    });
    match found {
        Some((parent, _, name)) => (
            Item {
                target: Target::Path([parent.as_slice(), std::slice::from_ref(name)].concat()),
                ..item
            },
            true,
        ),
        None => (item, false),
    }
}

/// One listing of a chunk: what it hands the batch, and, when deep, its children to list next.
#[allow(clippy::too_many_arguments)]
fn take<P: EngineIo + Lister>(
    io: &mut P,
    index: &Index,
    site: &Site<'_>,
    scope: &StoredScope,
    cache: &mut RuleCache,
    filters: &Filters,
    alias_parents: &[(Vec<Vec<u16>>, bool)],
    item: Item,
    listing: Listing,
    stamp: u64,
    stack: &mut Vec<Item>,
    listed: &mut HashMap<u64, (bool, u64)>,
    rules_gen: &mut u64,
    out: &mut ChunkOutcome,
) -> Result<(), StoreError> {
    let Item {
        target,
        origin,
        deep,
        carried,
    } = item;
    let by_key = match &target {
        Target::Key(key) => Some(*key as u64),
        Target::Path(_) => None,
    };
    let key = listing.key.map(|key| key as u64).or(by_key);
    let outcome = match listing.outcome {
        Outcome::Busy | Outcome::Failed(_) => {
            out.any_failed = true;
            let by_path = matches!(target, Target::Path(_));
            if by_path {
                out.busy_paths.push((target, deep));
            } else {
                out.busy.extend(key.map(|key| (key, deep)));
            }
            return Ok(());
        }
        Outcome::Gone(_) => {
            out.any_failed = true;
            out.gone.push(target);
            return Ok(());
        }
        Outcome::Refused => records::Outcome::Refused,
        Outcome::Partial => records::Outcome::Partial,
        Outcome::Listed => records::Outcome::Listed,
    };
    let Some(key) = key else {
        return Ok(());
    };
    if outcome == records::Outcome::Refused {
        out.refused.push(key);
    }
    let earlier = listed
        .get(&key)
        .filter(|(_, gen)| *gen == *rules_gen)
        .is_some_and(|(was, _)| *was);
    listed.insert(key, (deep || earlier, *rules_gen));

    // The folder's own word on where it is; the unit's root has none.
    let root = key == site.root;
    let names: Vec<Vec<u16>> = if root { Vec::new() } else { listing.path.clone() };
    let (parent, own_name) = match (&listing.parent, root) {
        (Some((parent, name)), false) => (*parent as u64, records::wtf8(name)),
        _ => (0, Vec::new()),
    };
    let spelled: Vec<Vec<u8>> = names.iter().map(|name| records::wtf8(name)).collect();
    let mut header = Header {
        key,
        parent,
        name: own_name,
        path: records::join_path(&spelled),
        time: listing.time,
        hidden: false,
        outcome,
        case_sensitive: listing.case_sensitive,
        stamp,
    };
    // The batch moves only the time of the folder's entry in its parent (D330). Where the folder
    // is now another kind, or hidden otherwise, than that entry holds, the record that changed it
    // asks the parent's listing, which moves all of them: this listing hands no time, so the row
    // stays one version of the folder until then (seed 129).
    if own_differs(index, io.stored(), site.unit, &header, &listing)? {
        header.time = 0;
    }

    // Its context and the rules above it: as its parent's listing in this chunk handed them, else
    // as the batch would judge it, else by its path alone.
    let carried = carried.filter(|carried| {
        listing.parent.as_ref().is_some_and(|(parent, name)| {
            *parent as u64 == carried.parent && *name == carried.name
        })
    });
    // With the rules off (D332) no rule file is read, above the folder or in it.
    let rules = filters.skips.rules;
    let (context, above) = match carried {
        Some(carried) => (carried.context, carried.chain),
        None => {
            let way = index.way_of(io.stored(), site.unit, &out.listings, &header)?;
            let chain = match &way {
                _ if !rules => Vec::new(),
                Some((_, keys)) => chain_above(io, site, cache, keys, &names, &mut out.cache_undo),
                None => chain_by_path(io, site, &names),
            };
            let context = match way {
                Some((context, _)) => context,
                None => walked(scope, &names),
            };
            (context, Rc::new(chain))
        }
    };
    let path = path_of(site.mount, &names);
    let case = listing.case_sensitive;
    let leads: Vec<usize> = context.leads().collect();
    let empty = listing.children.is_empty();
    // A folder that lists nothing has rules that matter only when something below it is judged:
    // a named root's way.
    let own = if !rules {
        None
    } else if !empty {
        rules_listed(io, site, key, &path, &listing.children, case)
    } else if !leads.is_empty() {
        rules_read(io, site, &Target::Key(u128::from(key)), &path)
    } else {
        None
    };
    // A folder that lists nothing reads its rule files by name, so no rule-named child shows
    // that they changed: the rules the cache held of it before this listing stand in for its
    // content (C5c21.9 finding 1: an `.ignore` written in a placeholder on a named root's way).
    let by_name = rules && empty && !leads.is_empty();
    let read_moved = by_name
        && match cache.dirs.get(&key) {
            Some(was) => *was != own,
            None => own.is_some(),
        };
    let cache_moved = rules
        && (!empty || !leads.is_empty())
        && match cache.dirs.get(&key) {
            Some(was) => *was != own,
            None => own.is_some(),
        };
    if !empty || !leads.is_empty() {
        cache.note(key, own.clone(), &mut out.cache_undo);
    }
    if cache_moved {
        *rules_gen += 1;
        out.skipped.clear();
        listed.insert(key, (deep || earlier, *rules_gen));
    }
    let mut chain = above;
    if let Some(own) = &own {
        let built = cache.matchers(key, own, &path);
        Rc::make_mut(&mut chain).push(built);
    }
    // A record's listing whose rule files changed lists its folder deep, the rules on.
    let moved = rules
        && !deep
        && origin == Origin::Wake
        && (read_moved
            || rules_moved(index, io.stored(), site.unit, key, &listing.children, case)?);
    if moved {
        listed.insert(key, (true, *rules_gen));
    }
    let deep = deep || moved;
    if origin == Origin::Wake && deep {
        out.deep_roots.push(key);
    }
    out.resolved.push((key, deep));
    let below = if origin == Origin::Compare {
        Origin::Compare
    } else {
        Origin::Deep
    };

    let mut entries: Vec<Entry> = Vec::with_capacity(listing.children.len());
    let mut next: Vec<Item> = Vec::new();
    for child in &listing.children {
        let keyed = match child.kind {
            ChildKind::File => None,
            ChildKind::Folder => Some(Kind::Folder),
            ChildKind::Link => Some(Kind::Link),
            ChildKind::Partial => Some(Kind::Partial),
        };
        let child_key = match (keyed, child.key) {
            (Some(_), None) => continue,
            (_, found) => found.map_or(0, |found| found as u64),
        };
        let spelled = records::wtf8(&child.name);
        let is_dir = matches!(child.kind, ChildKind::Folder | ChildKind::Partial);
        // A name neither walk spells (an unpaired surrogate) is no row: dropped as a filtered one.
        let dropped = records::text(&spelled).is_none_or(|text| {
            filtered(&chain, &cache.global, filters, &path, text, is_dir, child.hidden)
        });
        if dropped && keyed.is_some() && !kept_for_a_way(scope, &context, case, &spelled) {
            out.skipped.insert(Target::Key(u128::from(child_key)));
            let mut below = names.clone();
            below.push(child.name.clone());
            out.skipped.insert(Target::Path(below));
        }
        let kind = match (dropped, keyed) {
            (false, Some(kind)) => kind,
            (false, None) => Kind::File,
            (true, Some(_)) if kept_for_a_way(scope, &context, case, &spelled) => Kind::Chain,
            (true, _) if rule_name(&child.name, case).is_some() => Kind::Rule,
            (true, _) => continue,
        };
        let (kib, time) = match kind {
            Kind::File => (child.kib, child.time),
            Kind::Rule if child.kind == ChildKind::File => (child.kib, child.time),
            Kind::Rule => (0, 0),
            _ => (0, child.time),
        };
        entries.push(Entry {
            name: spelled.clone(),
            kind,
            hidden: child.hidden,
            kib,
            time,
            key: if kind.keyed() { child_key } else { 0 },
        });
        if deep && kind.keyed() && child_key != key {
            let judged = step(&scope.scope, &scope.dates, &context, case, &spelled, kind);
            if judged.context.role != Role::Shut {
                next.push(Item {
                    target: Target::Key(u128::from(child_key)),
                    origin: below,
                    deep: true,
                    carried: Some(Carried {
                        parent: key,
                        name: child.name.clone(),
                        context: judged.context,
                        chain: chain.clone(),
                    }),
                });
            }
        }
    }

    // The probe (3.2): a folder on a root's way that lists nothing opens each next name once.
    if empty && !leads.is_empty() {
        let alias_deep = alias_parents
            .iter()
            .find(|(parent, _)| {
                parent.len() == names.len()
                    && parent.iter().zip(&names).all(|(a, b)| {
                        same_name(false, &records::wtf8(a), &records::wtf8(b))
                    })
            })
            .map(|(_, deep)| *deep);
        let depth = names.len();
        let mut asked: Vec<&[u8]> = Vec::new();
        for at in leads {
            let Some(next_name) = scope.scope.roots.get(at).and_then(|root| root.names.get(depth))
            else {
                continue;
            };
            if asked.iter().any(|one| same_name(case, one, next_name)) {
                continue;
            }
            asked.push(next_name.as_slice());
            let wanted = records::units(next_name);
            match io.probe(site.unit, &Target::Key(u128::from(key)), &wanted) {
                Probed::Opened {
                    key: found,
                    path: there,
                } => {
                    // Opened elsewhere (a link's target reports its own place) is gone.
                    let here = there.len() == names.len() + 1
                        && names
                            .iter()
                            .chain(std::iter::once(&wanted))
                            .zip(&there)
                            .all(|(one, two)| {
                                same_name(false, &records::wtf8(one), &records::wtf8(two))
                            });
                    let Some(last) = there.last().filter(|_| here) else {
                        continue;
                    };
                    let spelled = records::wtf8(last);
                    let found = found as u64;
                    entries.push(Entry {
                        name: spelled.clone(),
                        kind: Kind::Chain,
                        hidden: false,
                        kib: 0,
                        time: 0,
                        key: found,
                    });
                    if (deep || alias_deep.is_some()) && found != key {
                        let judged =
                            step(&scope.scope, &scope.dates, &context, case, &spelled, Kind::Chain);
                        if judged.context.role != Role::Shut {
                            next.push(Item {
                                target: Target::Key(u128::from(found)),
                                origin: if deep { below } else { Origin::Wake },
                                deep: deep || alias_deep.unwrap_or(false),
                                carried: Some(Carried {
                                    parent: key,
                                    name: last.clone(),
                                    context: judged.context,
                                    chain: chain.clone(),
                                }),
                            });
                        }
                    }
                }
                Probed::Gone(_) => {}
                Probed::Refused => entries.push(probe_entry(next_name, 1)),
                Probed::Busy | Probed::Failed(_) => {
                    // The way goes on through what the folder held, as an open would give it: a
                    // folder that lists nothing shows no row below it, so a held folder is a
                    // `Chain`, its key kept and its facts dropped. The busy name's key is not
                    // known, so the folder stays pending in its place and is listed again, with
                    // this probe, once the name frees.
                    out.busy.push((key, deep));
                    let had = held_entry(index, io.stored(), site.unit, key, next_name, case)?;
                    entries.push(match had {
                        Some(had) if had.kind.keyed() => Entry {
                            kind: Kind::Chain,
                            hidden: false,
                            kib: 0,
                            time: 0,
                            ..had
                        },
                        Some(had) if had.kind == Kind::Probe => had,
                        _ => probe_entry(next_name, 0),
                    });
                }
            }
        }
    }

    entries.sort_by(|one, two| one.name.cmp(&two.name));
    entries.dedup_by(|one, two| one.name == two.name);
    out.listings.push(Listed { header, entries });
    stack.extend(next.into_iter().rev());
    Ok(())
}

/// Whether a filtered folder is kept for a way: `step` makes it, as a `Chain`, Full or Way.
fn kept_for_a_way(scope: &StoredScope, parent: &Context, case: bool, name: &[u8]) -> bool {
    step(&scope.scope, &scope.dates, parent, case, name, Kind::Chain).context.role != Role::Shut
}

/// A folder's path, mount first, as the model spells a walk's places: `C:\`, then each name.
fn path_of(mount: &str, names: &[Vec<u16>]) -> PathBuf {
    let mut path = format!("{mount}\\");
    for name in names {
        if !path.ends_with('\\') {
            path.push('\\');
        }
        path.push_str(&String::from_utf16_lossy(name));
    }
    PathBuf::from(path)
}

/// The rules above a folder, from the unit's root down, `above` the folders' keys and `names` the
/// folder's path: each from the cache, read by name where the cache holds nothing of it.
fn chain_above<P: Lister>(
    io: &mut P,
    site: &Site<'_>,
    cache: &mut RuleCache,
    above: &[u64],
    names: &[Vec<u16>],
    cache_undo: &mut HashMap<u64, Option<Option<Arc<Rules>>>>,
) -> Vec<Arc<Built>> {
    let mut chain = Vec::new();
    for (depth, key) in above.iter().enumerate() {
        let Some(spelled) = names.get(..depth) else {
            break;
        };
        let path = path_of(site.mount, spelled);
        let found = match cache.dirs.get(key) {
            Some(found) => found.clone(),
            None => {
                let found = rules_read(io, site, &Target::Key(u128::from(*key)), &path);
                cache.note(*key, found.clone(), cache_undo);
                found
            }
        };
        if let Some(found) = found {
            chain.push(cache.matchers(*key, &found, &path));
        }
    }
    chain
}

/// The rules above a folder the index cannot place, each folder read by its path, its matchers
/// kept by nothing.
fn chain_by_path<P: Lister>(io: &mut P, site: &Site<'_>, names: &[Vec<u16>]) -> Vec<Arc<Built>> {
    let mut chain = Vec::new();
    for depth in 0..names.len() {
        let above = names[..depth].to_vec();
        let path = path_of(site.mount, &above);
        if let Some(found) = rules_read(io, site, &Target::Path(above), &path) {
            chain.push(Built::of(&found, &path));
        }
    }
    chain
}

/// A folder's context by its path alone, each name a folder compared folded: what the crawl takes
/// of a listing the index cannot place yet.
fn walked(scope: &StoredScope, names: &[Vec<u16>]) -> Context {
    let mut context = start(&scope.scope, &scope.dates);
    for name in names {
        if context.role == Role::Shut {
            break;
        }
        let spelled = records::wtf8(name);
        context = step(&scope.scope, &scope.dates, &context, false, &spelled, Kind::Folder).context;
    }
    context
}

/// Whether a folder's rule-named children (each one's name, a file's size and time, a folder's 0
/// and 0) differ from what the index holds of it: what below it is admitted may have changed. A
/// folder the index holds nothing of has nothing to differ from.
fn rules_moved(
    index: &Index,
    io: &dyn Storage,
    unit: u32,
    key: u64,
    children: &[Child],
    case: bool,
) -> Result<bool, StoreError> {
    let Some(tables) = index.tables(unit) else {
        return Ok(false);
    };
    let Some(held) = guarded(|| Ok(tables.read(io)?.content(key)))?.flatten() else {
        return Ok(false);
    };
    let mut now: Vec<(&str, u32, u32)> = children
        .iter()
        .filter_map(|child| {
            let name = rule_name(&child.name, case)?;
            Some(if child.kind == ChildKind::File {
                (name, child.kib, child.time)
            } else {
                (name, 0, 0)
            })
        })
        .collect();
    let mut was: Vec<(&str, u32, u32)> = held
        .iter()
        .filter_map(|entry| {
            let name = rule_name(&records::units(&entry.name), case)?;
            Some(if matches!(entry.kind, Kind::File | Kind::Rule) {
                (name, entry.kib, entry.time)
            } else {
                (name, 0, 0)
            })
        })
        .collect();
    now.sort();
    was.sort();
    Ok(now != was)
}

/// The entry a folder's content holds under `name`, as the folder compares names.
fn held_entry(
    index: &Index,
    io: &dyn Storage,
    unit: u32,
    key: u64,
    name: &[u8],
    case: bool,
) -> Result<Option<Entry>, StoreError> {
    let Some(tables) = index.tables(unit) else {
        return Ok(None);
    };
    let held = guarded(|| Ok(tables.read(io)?.content(key)))?.flatten();
    Ok(held.and_then(|content| {
        content
            .into_iter()
            .find(|entry| same_name(case, &entry.name, name))
    }))
}

/// Whether the entry a folder's parent holds for it is of another kind, or hidden otherwise, than
/// the folder's own attributes say: an entry the batch's D330 move would give the listing's time
/// and keep the rest of.
fn own_differs(
    index: &Index,
    io: &dyn Storage,
    unit: u32,
    header: &Header,
    listing: &Listing,
) -> Result<bool, StoreError> {
    if header.parent == 0 {
        return Ok(false);
    }
    let Some(tables) = index.tables(unit) else {
        return Ok(false);
    };
    let held = guarded(|| Ok(tables.read(io)?.child(header.parent, &header.name)))?.flatten();
    Ok(held.is_some_and(|entry| {
        matches!(entry.kind, Kind::Folder | Kind::Link | Kind::Partial)
            && entry.key == header.key
            && (entry.hidden != listing.hidden
                || listing.kind
                    != Some(match entry.kind {
                        Kind::Link => ChildKind::Link,
                        Kind::Partial => ChildKind::Partial,
                        _ => ChildKind::Folder,
                    }))
    }))
}

/// A `Probe` entry: the next name of a root's way, no key, `kib` 1 when its open was refused.
fn probe_entry(name: &[u8], refused: u32) -> Entry {
    Entry {
        name: name.to_vec(),
        kind: Kind::Probe,
        hidden: false,
        kib: refused,
        time: 0,
        key: 0,
    }
}
